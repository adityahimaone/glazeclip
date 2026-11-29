//! Non-activating 4-edge Liquid Glass `GlazePanel` (`NSPanel`), flush screen-edge docking,
//! borderless vector chrome bar, PastePal 1:1 keyboard/auto-scroll/menu flow,
//! spring slide-in animation, and tactile Core Graphics + AppKit card renderer.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ptr::NonNull;
use std::time::Instant;

use block2::RcBlock;
use glaze_core::classify::CodeLanguage;
use glaze_core::glass::{accent_for_kind, contrast_ratio};
use glaze_core::highlight::{tokenize, TokenKind};
use glaze_core::icons::GlazeIcon;
use glaze_core::model::{ClipKind, Rgba};
use glaze_core::theme::{
    format_byte_size, GlazeTheme, PanelEdge, PanelFrameMode, ShelfDensity, ThemePalette,
};
use glaze_core::transform::TextTransform;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, ProtocolObject, Sel};
use objc2::{define_class, msg_send, sel, AnyThread, ClassType, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSAttributedStringNSStringDrawing, NSBackingStoreType, NSColor, NSCompositingOperation,
    NSControlTextEditingDelegate, NSEvent, NSEventModifierFlags, NSFont, NSFontAttributeName,
    NSForegroundColorAttributeName, NSGraphicsContext, NSImage, NSLineBreakMode, NSMenu,
    NSMenuItem, NSMutableParagraphStyle, NSPanel, NSParagraphStyleAttributeName, NSScreen,
    NSStringDrawing, NSText, NSTextAlignment, NSTextField, NSTextFieldDelegate, NSTrackingArea,
    NSTrackingAreaOptions, NSView, NSWindowCollectionBehavior, NSWindowStyleMask, NSWorkspace,
};
use objc2_core_foundation::{CFRetained, CGFloat, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGContext, CGMutablePath};
use objc2_foundation::{
    NSDictionary, NSMutableAttributedString, NSNotification, NSObject, NSObjectProtocol, NSPoint,
    NSRange, NSRect, NSSize, NSString, NSTimer,
};

use crate::controller::{ActiveTab, AppController};
use crate::mac::glass::{
    create_themed_glass_view_for_edge, system_is_dark, system_reduce_motion,
    system_reduce_transparency,
};
use crate::mac::icons::{colored_dot_nsimage, draw_icon, icon_template_nsimage};
use crate::mac::settings_window::{open_settings_window, refresh_settings_window};

pub const PANEL_WIDTH: f64 = 720.0;
pub const PANEL_HEIGHT: f64 = 296.0;
const CHROME_H_HORIZ: CGFloat = 46.0;
const CHROME_H_VERT: CGFloat = 76.0;
const CARD_GAP: CGFloat = 12.0;
const CARD_PADDING: CGFloat = 12.0;
const BANNER_HEIGHT: CGFloat = 40.0;
const AUTO_SCROLL_MARGIN: CGFloat = 16.0;

/// Exact macOS ANSI virtual keycodes for top-row digits `1` through `9`.
/// Note: macOS keycodes are NOT sequential (`5` is `23`, `6` is `22`, `7` is `26`, `8` is `28`, `9` is `25`).
const DIGIT_KEYCODES: [u16; 9] = [18, 19, 20, 21, 23, 22, 26, 28, 25];

struct PanelUiHandles {
    panel: Retained<GlazePanel>,
    glass_view: Retained<NSView>,
    search_field: Retained<NSTextField>,
    strip_view: Retained<CardStripView>,
    _search_delegate: Retained<SearchFieldDelegate>,
    _ctx_target: Retained<CardContextMenuTarget>,
}

#[derive(Clone)]
enum ChromeAction {
    SelectTab(ActiveTab),
    CreatePinboard,
    ToggleSearch,
    CycleFilter,
    TogglePin,
    CycleEdge,
    ToggleFrameStyle,
    OpenSettings,
    SaveSecretToVault,
    CleanCardUrl(usize),
    OpenCardMenu(usize, CGRect),
    SelectAndPasteCard(usize),
}

struct HitBox {
    rect: CGRect,
    action: ChromeAction,
}

thread_local! {
    static SHARED_CTRL: RefCell<Option<AppController>> = const { RefCell::new(None) };
    static PANEL_UI: RefCell<Option<PanelUiHandles>> = const { RefCell::new(None) };
    static SCROLL_OFFSET: Cell<f64> = const { Cell::new(0.0) };
    static HOVER_POINT: Cell<Option<(f64, f64)>> = const { Cell::new(None) };
    static HOVER_CARD_IDX: Cell<Option<usize>> = const { Cell::new(None) };
    static HOVER_HIT_IDX: Cell<Option<usize>> = const { Cell::new(None) };
    static CONTEXT_CARD_IDX: Cell<Option<usize>> = const { Cell::new(None) };
    static HIT_BOXES: RefCell<Vec<HitBox>> = const { RefCell::new(Vec::new()) };
    static SLIDE_TIMER: RefCell<Option<Retained<NSTimer>>> = const { RefCell::new(None) };

    // Main-thread icon & thumbnail caches
    static APP_ICON_CACHE: RefCell<HashMap<String, Option<Retained<NSImage>>>> = RefCell::new(HashMap::new());
    static THUMB_CACHE: RefCell<HashMap<String, Option<Retained<NSImage>>>> = RefCell::new(HashMap::new());
    static FILE_ICON_CACHE: RefCell<HashMap<String, Option<Retained<NSImage>>>> = RefCell::new(HashMap::new());
}

/// Installs the `AppController` into the main-thread UI state slot.
pub fn install_controller(ctrl: AppController) {
    SHARED_CTRL.with(|slot| {
        *slot.borrow_mut() = Some(ctrl);
    });
}

/// Runs a closure with mutable access to the main-thread `AppController`.
pub fn with_controller<R>(f: impl FnOnce(&mut AppController) -> R) -> Option<R> {
    SHARED_CTRL.with(|slot| slot.borrow_mut().as_mut().map(f))
}

/// Registers the live panel UI handles on the main thread.
pub fn install_panel_ui(mtm: MainThreadMarker, dark_mode: bool) {
    let (panel, glass_view, search_field, strip_view, search_delegate, ctx_target) =
        GlazePanel::create_with_parts(mtm, dark_mode);
    panel.orderOut(None);
    PANEL_UI.with(|slot| {
        *slot.borrow_mut() = Some(PanelUiHandles {
            panel,
            glass_view,
            search_field,
            strip_view,
            _search_delegate: search_delegate,
            _ctx_target: ctx_target,
        });
    });
    apply_theme_and_layout();
}

/// Computes the exact 4-edge panel `NSRect` on the active screen.
///
/// - When `dock_margin == 0.0` (default `Glass` & flush-docked themes):
///   - `Bottom`: flush to `screen.frame().origin.y` (very bottom pixel), full screen width.
///   - `Top`: flush right under menu bar (`vis.origin.y + vis.size.height - h`), full screen width.
///   - `Left`: flush to `screen.frame().origin.x`, full `vis.size.height`.
///   - `Right`: flush to `screen.frame().origin.x + screen.frame().size.width - w`, full `vis.size.height`.
/// - When `dock_margin > 0.0` (`Pill` / `FloatingDeck`): floats `dock_margin` (12pt) inset from screen edge.
pub fn compute_panel_frame(
    mtm: MainThreadMarker,
    edge: PanelEdge,
    dock_margin: f32,
    density: ShelfDensity,
) -> NSRect {
    let (full, vis) = NSScreen::mainScreen(mtm)
        .map(|s| (s.frame(), s.visibleFrame()))
        .unwrap_or_else(|| {
            let r = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(1440.0, 900.0));
            (r, r)
        });
    let margin = f64::from(dock_margin);

    if margin <= 0.0 {
        match edge {
            PanelEdge::Bottom => {
                let h = f64::from(density.horizontal_panel_height());
                let w = full.size.width.max(480.0);
                NSRect::new(
                    NSPoint::new(full.origin.x, full.origin.y),
                    NSSize::new(w, h),
                )
            }
            PanelEdge::Top => {
                let h = f64::from(density.horizontal_panel_height());
                let w = full.size.width.max(480.0);
                NSRect::new(
                    NSPoint::new(full.origin.x, vis.origin.y + vis.size.height - h),
                    NSSize::new(w, h),
                )
            }
            PanelEdge::Left => {
                let w = f64::from(density.vertical_panel_width());
                let top = vis.origin.y + vis.size.height;
                let h = (top - full.origin.y).max(360.0);
                NSRect::new(
                    NSPoint::new(full.origin.x, full.origin.y),
                    NSSize::new(w, h),
                )
            }
            PanelEdge::Right => {
                let w = f64::from(density.vertical_panel_width());
                let top = vis.origin.y + vis.size.height;
                let h = (top - full.origin.y).max(360.0);
                NSRect::new(
                    NSPoint::new(full.origin.x + full.size.width - w, full.origin.y),
                    NSSize::new(w, h),
                )
            }
        }
    } else {
        match edge {
            PanelEdge::Bottom => {
                let h = f64::from(density.horizontal_panel_height());
                let w = (vis.size.width - margin * 2.0).max(480.0);
                NSRect::new(
                    NSPoint::new(vis.origin.x + margin, vis.origin.y + margin),
                    NSSize::new(w, h),
                )
            }
            PanelEdge::Top => {
                let h = f64::from(density.horizontal_panel_height());
                let w = (vis.size.width - margin * 2.0).max(480.0);
                NSRect::new(
                    NSPoint::new(
                        vis.origin.x + margin,
                        vis.origin.y + vis.size.height - h - margin,
                    ),
                    NSSize::new(w, h),
                )
            }
            PanelEdge::Left => {
                let w = f64::from(density.vertical_panel_width());
                let h = (vis.size.height - margin * 2.0).max(360.0);
                NSRect::new(
                    NSPoint::new(vis.origin.x + margin, vis.origin.y + margin),
                    NSSize::new(w, h),
                )
            }
            PanelEdge::Right => {
                let w = f64::from(density.vertical_panel_width());
                let h = (vis.size.height - margin * 2.0).max(360.0);
                NSRect::new(
                    NSPoint::new(
                        vis.origin.x + vis.size.width - w - margin,
                        vis.origin.y + margin,
                    ),
                    NSSize::new(w, h),
                )
            }
        }
    }
}

/// Default bottom strip frame helper used by `create_panel_layout_smoke_test`.
pub fn default_bottom_strip_frame(mtm: MainThreadMarker) -> NSRect {
    compute_panel_frame(mtm, PanelEdge::Bottom, 0.0, ShelfDensity::Comfortable)
}

/// Applies the current theme, appearance, directional edge geometry, and search field layout live.
pub fn apply_theme_and_layout() {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let sys_dark = system_is_dark(mtm);
    let reduce_trans = system_reduce_transparency();
    let reduce_mot = system_reduce_motion();

    let params = with_controller(|ctrl| {
        ctrl.reduce_transparency = reduce_trans;
        ctrl.reduce_motion = reduce_mot;
        (
            ctrl.palette(sys_dark),
            ctrl.settings.panel_edge,
            ctrl.settings.density,
            ctrl.search_expanded || !ctrl.search_query.is_empty(),
        )
    });

    let Some((palette, edge, density, show_search)) = params else {
        return;
    };

    let target_frame = compute_panel_frame(mtm, edge, palette.dock_margin, density);
    let content_rect = NSRect::new(
        NSPoint::new(0.0, 0.0),
        NSSize::new(target_frame.size.width, target_frame.size.height),
    );

    PANEL_UI.with(|slot| {
        if let Some(ui) = slot.borrow_mut().as_mut() {
            ui.panel.setFrame_display(target_frame, true);
            ui.panel.setHasShadow(true);
            let (new_glass, _kind) =
                create_themed_glass_view_for_edge(mtm, content_rect, &palette, edge);

            // Re-parent strip_view and search_field into the new themed glass container
            ui.strip_view.setFrame(content_rect);
            new_glass.addSubview(&ui.strip_view);

            let search_rect = compute_search_field_rect(edge, content_rect.size);
            ui.search_field.setFrame(search_rect);
            ui.search_field.setHidden(!show_search);
            ui.search_field
                .setTextColor(Some(&rgba_to_nscolor(palette.text_primary.to_f32_array())));
            new_glass.addSubview(&ui.search_field);

            ui.panel.setContentView(Some(&new_glass));
            ui.glass_view = new_glass;
            ui.strip_view.setNeedsDisplay(true);
        }
    });
}

fn compute_search_field_rect(edge: PanelEdge, size: NSSize) -> NSRect {
    if edge.is_horizontal() {
        // Right side of chrome bar, just left of the 6 borderless toolbar icons (~220pt wide)
        let w = 210.0f64.min((size.width * 0.28).max(130.0));
        let x = (size.width - w - 224.0).max(260.0);
        // NSView non-flipped coordinates inside glass_view: top is size.height
        NSRect::new(NSPoint::new(x, size.height - 35.0), NSSize::new(w, 24.0))
    } else {
        // Row 2 left side of the 76pt vertical header, leaving room for toolbar icons
        let w = (size.width - 216.0).max(96.0);
        NSRect::new(NSPoint::new(12.0, size.height - 68.0), NSSize::new(w, 24.0))
    }
}

/// Shows the non-activating Liquid Glass panel with a 140ms spring slide-in (or instant if Reduce Motion).
pub fn show_panel() {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let sys_dark = system_is_dark(mtm);
    let (edge, dock_margin, density, reduce_motion) = with_controller(|ctrl| {
        ctrl.panel_visible = true;
        let _ = ctrl.refresh_visible_clips();
        let pal = ctrl.palette(sys_dark);
        (
            ctrl.settings.panel_edge,
            pal.dock_margin,
            ctrl.settings.density,
            ctrl.reduce_motion || system_reduce_motion(),
        )
    })
    .unwrap_or((PanelEdge::Bottom, 0.0, ShelfDensity::Comfortable, false));

    apply_theme_and_layout();
    let target = compute_panel_frame(mtm, edge, dock_margin, density);

    if reduce_motion {
        PANEL_UI.with(|slot| {
            if let Some(ui) = slot.borrow().as_ref() {
                ui.panel.setAlphaValue(1.0);
                ui.panel.setFrame_display(target, true);
                ui.panel.orderFrontRegardless();
                ui.panel.makeKeyWindow();
                ui.strip_view.setNeedsDisplay(true);
            }
        });
        return;
    }

    // Spring slide-in from edge.slide_vector(24.0) -> (0, 0) over 140ms
    let (dx, dy) = edge.slide_vector(24.0);
    let start_frame = NSRect::new(
        NSPoint::new(
            target.origin.x + f64::from(dx),
            target.origin.y - f64::from(dy),
        ),
        target.size,
    );

    PANEL_UI.with(|slot| {
        if let Some(ui) = slot.borrow().as_ref() {
            ui.panel.setAlphaValue(0.0);
            ui.panel.setFrame_display(start_frame, true);
            ui.panel.orderFrontRegardless();
            ui.panel.makeKeyWindow();
            ui.strip_view.setNeedsDisplay(true);
        }
    });

    SLIDE_TIMER.with(|slot| {
        if let Some(old) = slot.borrow_mut().take() {
            old.invalidate();
        }
    });

    let start_time = Instant::now();
    let block = RcBlock::new(move |timer: NonNull<NSTimer>| {
        let elapsed = start_time.elapsed().as_secs_f64();
        let raw_t = (elapsed / 0.14).clamp(0.0, 1.0);
        let eased = 1.0 - (1.0 - raw_t).powi(3);
        let cur_frame = NSRect::new(
            NSPoint::new(
                start_frame.origin.x + (target.origin.x - start_frame.origin.x) * eased,
                start_frame.origin.y + (target.origin.y - start_frame.origin.y) * eased,
            ),
            target.size,
        );
        PANEL_UI.with(|slot| {
            if let Some(ui) = slot.borrow().as_ref() {
                ui.panel.setFrame_display(cur_frame, true);
                ui.panel.setAlphaValue(eased);
            }
        });
        if raw_t >= 1.0 {
            unsafe { timer.as_ref().invalidate() };
            SLIDE_TIMER.with(|slot| {
                *slot.borrow_mut() = None;
            });
        }
    });

    let timer =
        unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(0.016, true, &block) };
    SLIDE_TIMER.with(|slot| {
        *slot.borrow_mut() = Some(timer);
    });
}

/// Hides the Liquid Glass panel and closes Quick Look if open.
pub fn hide_panel() {
    let close_ql = with_controller(|ctrl| {
        ctrl.panel_visible = false;
        let was_ql = ctrl.quick_look_open;
        ctrl.quick_look_open = false;
        was_ql
    })
    .unwrap_or(false);

    if close_ql {
        close_native_quick_look();
    }

    SLIDE_TIMER.with(|slot| {
        if let Some(old) = slot.borrow_mut().take() {
            old.invalidate();
        }
    });

    PANEL_UI.with(|slot| {
        if let Some(ui) = slot.borrow().as_ref() {
            ui.panel.orderOut(None);
        }
    });
}

/// Toggles panel visibility.
pub fn toggle_panel() {
    if is_panel_visible() {
        hide_panel();
    } else {
        show_panel();
    }
}

/// Returns whether the panel window is currently visible on screen.
pub fn is_panel_visible() -> bool {
    PANEL_UI.with(|slot| {
        slot.borrow()
            .as_ref()
            .is_some_and(|ui| ui.panel.isVisible())
    })
}

/// Repaints the card strip if the panel is currently visible.
pub fn refresh_strip() {
    PANEL_UI.with(|slot| {
        if let Some(ui) = slot.borrow().as_ref() {
            if ui.panel.isVisible() {
                ui.strip_view.setNeedsDisplay(true);
            }
        }
    });
}

/// Expands and focuses the search bar (`⌘F`), making the panel key so typing starts immediately.
pub fn expand_and_focus_search() {
    let edge = with_controller(|ctrl| {
        ctrl.search_expanded = true;
        ctrl.settings.panel_edge
    })
    .unwrap_or(PanelEdge::Bottom);
    PANEL_UI.with(|slot| {
        if let Some(ui) = slot.borrow().as_ref() {
            let rect = compute_search_field_rect(edge, ui.glass_view.bounds().size);
            ui.search_field.setFrame(rect);
            ui.search_field.setHidden(false);
            ui.panel.makeKeyWindow();
            ui.panel.makeFirstResponder(Some(&ui.search_field));
            ui.strip_view.setNeedsDisplay(true);
        }
    });
}

/// Clears the native search field text.
pub fn clear_search_field() {
    PANEL_UI.with(|slot| {
        if let Some(ui) = slot.borrow().as_ref() {
            ui.search_field.setStringValue(&NSString::from_str(""));
        }
    });
}

/// Returns true if the native search field currently has non-empty text.
pub fn search_field_has_text() -> bool {
    PANEL_UI.with(|slot| {
        slot.borrow()
            .as_ref()
            .is_some_and(|ui| !ui.search_field.stringValue().to_string().is_empty())
    })
}

/// Returns true if the search field (or its active field editor `NSText`) currently has keyboard focus.
fn is_search_field_focused() -> bool {
    PANEL_UI.with(|slot| {
        let binding = slot.borrow();
        let Some(ui) = binding.as_ref() else {
            return false;
        };
        if ui.search_field.isHidden() {
            return false;
        }
        let Some(resp) = ui.panel.firstResponder() else {
            return false;
        };
        let resp_ptr: *const AnyObject = Retained::as_ptr(&resp).cast();
        let field_ptr: *const AnyObject = Retained::as_ptr(&ui.search_field).cast();
        if resp_ptr == field_ptr {
            return true;
        }
        // When an NSTextField is being edited, the window's field editor (NSTextView / NSText) is firstResponder.
        resp.isKindOfClass(NSText::class())
    })
}

/// Adjusts `SCROLL_OFFSET` so the currently selected card is cleanly visible with `16pt` margin.
pub fn ensure_selected_visible() {
    let view_info = PANEL_UI.with(|slot| {
        slot.borrow().as_ref().map(|ui| {
            let b = ui.strip_view.bounds();
            (b.size.width, b.size.height)
        })
    });
    let Some((vw, vh)) = view_info else {
        return;
    };

    let layout = with_controller(|ctrl| {
        let edge = ctrl.settings.panel_edge;
        let density = ctrl.settings.density;
        let has_banner = ctrl.ephemeral_secret.is_some();
        (
            edge.is_horizontal(),
            density,
            ctrl.selected_index,
            ctrl.visible_clips.len(),
            has_banner,
        )
    });
    let Some((is_horiz, density, selected, count, has_banner)) = layout else {
        return;
    };
    if count == 0 {
        SCROLL_OFFSET.set(0.0);
        return;
    }

    let mut scroll = SCROLL_OFFSET.get();
    if is_horiz {
        let (cw_f32, _) = density.horizontal_card_size();
        let cw = f64::from(cw_f32);
        let step = cw + CARD_GAP;
        let card_left = 14.0 + selected as f64 * step;
        let card_right = card_left + cw;
        let max_scroll = (14.0 + count as f64 * step + 14.0 - vw).max(0.0);

        if card_left - scroll < AUTO_SCROLL_MARGIN {
            scroll = (card_left - AUTO_SCROLL_MARGIN).max(0.0);
        } else if card_right - scroll > vw - AUTO_SCROLL_MARGIN {
            scroll = (card_right - (vw - AUTO_SCROLL_MARGIN)).min(max_scroll);
        }
        scroll = scroll.clamp(0.0, max_scroll);
    } else {
        let ch = f64::from(density.vertical_card_height());
        let step = ch + CARD_GAP;
        let content_top = CHROME_H_VERT
            + 6.0
            + if has_banner {
                BANNER_HEIGHT + 10.0
            } else {
                0.0
            };
        let viewport_h = (vh - content_top).max(120.0);
        let card_top = selected as f64 * step;
        let card_bottom = card_top + ch;
        let max_scroll = (count as f64 * step + 14.0 - viewport_h).max(0.0);

        if card_top - scroll < AUTO_SCROLL_MARGIN {
            scroll = (card_top - AUTO_SCROLL_MARGIN).max(0.0);
        } else if card_bottom - scroll > viewport_h - AUTO_SCROLL_MARGIN {
            scroll = (card_bottom - (viewport_h - AUTO_SCROLL_MARGIN)).min(max_scroll);
        }
        scroll = scroll.clamp(0.0, max_scroll);
    }

    SCROLL_OFFSET.set(scroll);
}

/// Handles 1:1 PastePal keyboard shortcuts intercepted by the local event monitor.
pub fn handle_panel_key_event(event: &NSEvent) -> bool {
    if !is_panel_visible() {
        return false;
    }

    let key_code = event.keyCode();
    let mods = event.modifierFlags();
    let cmd = mods.contains(NSEventModifierFlags::Command);
    let shift = mods.contains(NSEventModifierFlags::Shift);
    let search_focused = is_search_field_focused();
    let search_empty = !search_field_has_text();

    // ⌘1–⌘9 (exact macOS ANSI keycode mapping!) -> instant newest-order paste
    if cmd {
        if let Some(slot) = DIGIT_KEYCODES.iter().position(|&kc| kc == key_code) {
            let backend = glaze_clipboard::native_backend();
            let should_hide = with_controller(|ctrl| {
                let ok = ctrl
                    .paste_clip_by_index(slot, shift, backend.as_ref())
                    .is_ok();
                ok && ctrl.should_hide_after_paste()
            })
            .unwrap_or(false);
            if should_hide {
                hide_panel();
            } else {
                ensure_selected_visible();
                refresh_strip();
            }
            return true;
        }
    }

    match key_code {
        // ⌘, (43) -> Open Advanced settings
        43 if cmd => {
            open_settings_window();
            true
        }
        // ⌘P (35) -> Toggle Keep Panel Pinned
        35 if cmd => {
            with_controller(|ctrl| {
                ctrl.toggle_panel_pinned();
            });
            refresh_strip();
            refresh_settings_window();
            true
        }
        // ⌘F (3) -> Expand & focus search immediately
        3 if cmd => {
            expand_and_focus_search();
            true
        }
        // ⌘C (8) / ⇧⌘C -> Copy selected clip without pasting or closing (when search not focused or empty)
        8 if cmd && (!search_focused || search_empty) => {
            let backend = glaze_clipboard::native_backend();
            with_controller(|ctrl| {
                let idx = ctrl.selected_index;
                let _ = ctrl.copy_clip_by_index(idx, shift, backend.as_ref());
            });
            refresh_strip();
            true
        }
        // ⌘L (37) -> Toggle pin / lock on selected clip
        37 if cmd => {
            with_controller(|ctrl| {
                let idx = ctrl.selected_index;
                let _ = ctrl.toggle_pin_by_index(idx);
            });
            refresh_strip();
            true
        }
        // ⌘[ (33) -> Previous tab
        33 if cmd => {
            with_controller(|ctrl| {
                let _ = ctrl.cycle_tab_prev();
            });
            SCROLL_OFFSET.set(0.0);
            refresh_strip();
            true
        }
        // ⌘] (30) -> Next tab
        30 if cmd => {
            with_controller(|ctrl| {
                let _ = ctrl.cycle_tab_next();
            });
            SCROLL_OFFSET.set(0.0);
            refresh_strip();
            true
        }
        // Tab (48) / ⇧Tab -> Cycle tabs forward / backward
        48 => {
            with_controller(|ctrl| {
                if shift {
                    let _ = ctrl.cycle_tab_prev();
                } else {
                    let _ = ctrl.cycle_tab_next();
                }
            });
            SCROLL_OFFSET.set(0.0);
            refresh_strip();
            true
        }
        // Home (115) or ⌘← (123 + Cmd) -> Jump to newest clip & scroll to 0
        115 => {
            with_controller(|ctrl| ctrl.select_first());
            SCROLL_OFFSET.set(0.0);
            refresh_strip();
            true
        }
        123 if cmd && (!search_focused || search_empty) => {
            with_controller(|ctrl| ctrl.select_first());
            SCROLL_OFFSET.set(0.0);
            refresh_strip();
            true
        }
        // ⌫ Backspace (51) when search empty -> delete selected clip
        51 if search_empty => {
            with_controller(|ctrl| {
                let idx = ctrl.selected_index;
                let _ = ctrl.delete_clip_by_index(idx);
            });
            ensure_selected_visible();
            refresh_strip();
            true
        }
        // Esc (53) -> cascade: close Quick Look -> clear search -> collapse search -> hide
        53 => {
            let outcome = with_controller(|ctrl| {
                let was_ql = ctrl.quick_look_open;
                let had_query = !ctrl.search_query.is_empty();
                let _ = ctrl.handle_escape();
                (was_ql, had_query, ctrl.search_expanded, !ctrl.panel_visible)
            });
            if let Some((was_ql, had_query, search_expanded, hide)) = outcome {
                if was_ql {
                    close_native_quick_look();
                }
                if had_query {
                    clear_search_field();
                }
                if !search_expanded {
                    PANEL_UI.with(|slot| {
                        if let Some(ui) = slot.borrow().as_ref() {
                            ui.search_field.setHidden(true);
                            ui.panel.makeFirstResponder(Some(&ui.strip_view));
                        }
                    });
                }
                if hide {
                    hide_panel();
                } else {
                    refresh_strip();
                }
            } else {
                hide_panel();
            }
            true
        }
        // Return / Enter (36) -> paste selected clip (hide only if !panel_pinned)
        36 => {
            let backend = glaze_clipboard::native_backend();
            let should_hide = with_controller(|ctrl| {
                let idx = ctrl.selected_index;
                let ok = ctrl
                    .paste_clip_by_index(idx, shift, backend.as_ref())
                    .is_ok();
                ok && ctrl.should_hide_after_paste()
            })
            .unwrap_or(false);
            if should_hide {
                hide_panel();
            } else {
                refresh_strip();
            }
            true
        }
        // Space (49) when search NOT focused -> Quick Look
        49 if !search_focused => {
            with_controller(|ctrl| ctrl.toggle_quick_look());
            toggle_native_quick_look();
            refresh_strip();
            true
        }
        // Left (123) / Up (126) -> previous card + auto-scroll
        123 | 126 if !search_focused || search_empty => {
            with_controller(|ctrl| ctrl.select_prev());
            ensure_selected_visible();
            refresh_strip();
            true
        }
        // Right (124) / Down (125) -> next card + auto-scroll
        124 | 125 if !search_focused || search_empty => {
            with_controller(|ctrl| ctrl.select_next());
            ensure_selected_visible();
            refresh_strip();
            true
        }
        // ⌘⇧V (9) -> hide panel
        9 if cmd && shift => {
            hide_panel();
            true
        }
        // ⌘Z (6) -> undo delete when search empty
        6 if cmd && search_empty => {
            with_controller(|ctrl| {
                let _ = ctrl.undo_delete();
            });
            ensure_selected_visible();
            refresh_strip();
            true
        }
        _ => false,
    }
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "GlazeSearchFieldDelegate"]
    pub struct SearchFieldDelegate;

    unsafe impl NSObjectProtocol for SearchFieldDelegate {}

    unsafe impl NSControlTextEditingDelegate for SearchFieldDelegate {
        #[unsafe(method(controlTextDidChange:))]
        fn control_text_did_change(&self, _notification: &NSNotification) {
            let query = PANEL_UI.with(|slot| {
                slot.borrow()
                    .as_ref()
                    .map(|ui| ui.search_field.stringValue().to_string())
                    .unwrap_or_default()
            });
            with_controller(|ctrl| {
                let _ = ctrl.set_search_query(query);
            });
            SCROLL_OFFSET.set(0.0);
            refresh_strip();
        }
    }

    unsafe impl NSTextFieldDelegate for SearchFieldDelegate {}
);

impl SearchFieldDelegate {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        unsafe { msg_send![Self::alloc(mtm), init] }
    }
}

define_class!(
    /// Target for dual-trigger PastePal card action dropdown (`Gear` click & right-click).
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "GlazeCardContextMenuTarget"]
    struct CardContextMenuTarget;

    unsafe impl NSObjectProtocol for CardContextMenuTarget {}

    impl CardContextMenuTarget {
        #[unsafe(method(ctxCopy:))]
        fn ctx_copy(&self, _sender: Option<&AnyObject>) {
            copy_context_card(false);
        }

        #[unsafe(method(ctxCopyPlain:))]
        fn ctx_copy_plain(&self, _sender: Option<&AnyObject>) {
            copy_context_card(true);
        }

        #[unsafe(method(ctxPaste:))]
        fn ctx_paste(&self, _sender: Option<&AnyObject>) {
            paste_context_card(false);
        }

        #[unsafe(method(ctxPastePlain:))]
        fn ctx_paste_plain(&self, _sender: Option<&AnyObject>) {
            paste_context_card(true);
        }

        #[unsafe(method(ctxView:))]
        fn ctx_view(&self, _sender: Option<&AnyObject>) {
            if let Some(idx) = CONTEXT_CARD_IDX.get() {
                with_controller(|ctrl| {
                    ctrl.selected_index = idx;
                    ctrl.toggle_quick_look();
                });
                toggle_native_quick_look();
                refresh_strip();
            }
        }

        #[unsafe(method(ctxViewPlain:))]
        fn ctx_view_plain(&self, _sender: Option<&AnyObject>) {
            if let Some(idx) = CONTEXT_CARD_IDX.get() {
                with_controller(|ctrl| {
                    ctrl.selected_index = idx;
                    ctrl.toast_message = Some("Viewing as Plain Text".to_string());
                    ctrl.toggle_quick_look();
                });
                toggle_native_quick_look();
                refresh_strip();
            }
        }

        #[unsafe(method(ctxTogglePin:))]
        fn ctx_toggle_pin(&self, _sender: Option<&AnyObject>) {
            if let Some(idx) = CONTEXT_CARD_IDX.get() {
                with_controller(|ctrl| {
                    let _ = ctrl.toggle_pin_by_index(idx);
                });
                refresh_strip();
            }
        }

        #[unsafe(method(ctxAddToPinboard:))]
        fn ctx_add_to_pinboard(&self, sender: Option<&AnyObject>) {
            let Some(sender) = sender else { return };
            let tag: isize = unsafe { msg_send![sender, tag] };
            if tag < 0 {
                return;
            }
            let col_idx = tag as usize;
            if let Some(card_idx) = CONTEXT_CARD_IDX.get() {
                with_controller(|ctrl| {
                    if let Some(col_id) = ctrl
                        .collections
                        .get(col_idx)
                        .map(|c| c.collection.id.clone())
                    {
                        let _ = ctrl.add_clip_by_index_to_collection(card_idx, &col_id);
                    }
                });
                refresh_strip();
            }
        }

        #[unsafe(method(ctxNewCollectionAndAdd:))]
        fn ctx_new_collection_and_add(&self, _sender: Option<&AnyObject>) {
            if let Some(card_idx) = CONTEXT_CARD_IDX.get() {
                with_controller(|ctrl| {
                    if let Ok(col_id) = ctrl.create_quick_pinboard() {
                        let _ = ctrl.add_clip_by_index_to_collection(card_idx, &col_id);
                    }
                });
                refresh_strip();
                refresh_settings_window();
            }
        }

        #[unsafe(method(ctxTransformStripUrl:))]
        fn ctx_transform_strip_url(&self, _sender: Option<&AnyObject>) {
            transform_context_card(TextTransform::StripTrackingUrl);
        }

        #[unsafe(method(ctxTransformTrim:))]
        fn ctx_transform_trim(&self, _sender: Option<&AnyObject>) {
            transform_context_card(TextTransform::TrimWhitespace);
        }

        #[unsafe(method(ctxTransformUpper:))]
        fn ctx_transform_upper(&self, _sender: Option<&AnyObject>) {
            transform_context_card(TextTransform::Uppercase);
        }

        #[unsafe(method(ctxTransformLower:))]
        fn ctx_transform_lower(&self, _sender: Option<&AnyObject>) {
            transform_context_card(TextTransform::Lowercase);
        }

        #[unsafe(method(ctxSaveVault:))]
        fn ctx_save_vault(&self, _sender: Option<&AnyObject>) {
            if let Some(idx) = CONTEXT_CARD_IDX.get() {
                with_controller(|ctrl| {
                    let _ = ctrl.save_clip_to_vault(idx);
                });
                refresh_strip();
            }
        }

        #[unsafe(method(ctxDelete:))]
        fn ctx_delete(&self, _sender: Option<&AnyObject>) {
            if let Some(idx) = CONTEXT_CARD_IDX.get() {
                with_controller(|ctrl| {
                    let _ = ctrl.delete_clip_by_index(idx);
                });
                ensure_selected_visible();
                refresh_strip();
            }
        }
    }
);

impl CardContextMenuTarget {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        unsafe { msg_send![Self::alloc(mtm), init] }
    }
}

fn copy_context_card(force_plain: bool) {
    let Some(idx) = CONTEXT_CARD_IDX.get() else {
        return;
    };
    let backend = glaze_clipboard::native_backend();
    with_controller(|ctrl| {
        let shift = force_plain ^ ctrl.always_plain_text;
        let _ = ctrl.copy_clip_by_index(idx, shift, backend.as_ref());
    });
    refresh_strip();
}

fn paste_context_card(force_plain: bool) {
    let Some(idx) = CONTEXT_CARD_IDX.get() else {
        return;
    };
    let backend = glaze_clipboard::native_backend();
    let should_hide = with_controller(|ctrl| {
        let shift = force_plain ^ ctrl.always_plain_text;
        let ok = ctrl
            .paste_clip_by_index(idx, shift, backend.as_ref())
            .is_ok();
        ok && ctrl.should_hide_after_paste()
    })
    .unwrap_or(false);
    if should_hide {
        hide_panel();
    } else {
        refresh_strip();
    }
}

fn transform_context_card(transform: TextTransform) {
    let Some(idx) = CONTEXT_CARD_IDX.get() else {
        return;
    };
    let backend = glaze_clipboard::native_backend();
    with_controller(|ctrl| {
        let _ = ctrl.apply_transform_by_index(idx, transform, backend.as_ref());
    });
    refresh_strip();
}

/// Builds the full PastePal 1:1 native `NSMenu` for clip `idx`, with monochrome vector
/// template icons on every row.
fn build_card_action_menu(
    mtm: MainThreadMarker,
    idx: usize,
    target: &CardContextMenuTarget,
) -> Option<Retained<NSMenu>> {
    CONTEXT_CARD_IDX.set(Some(idx));

    let info = with_controller(|ctrl| {
        ctrl.selected_index = idx;
        let clip = ctrl.visible_clips.get(idx)?;
        let collections: Vec<(String, String)> = ctrl
            .collections
            .iter()
            .map(|c| {
                (
                    c.collection.name.clone(),
                    c.collection
                        .color_hex
                        .clone()
                        .unwrap_or_else(|| "#0A84FF".to_string()),
                )
            })
            .collect();
        Some((clip.clip.pinned, collections))
    })
    .flatten()?;

    let (is_pinned, collections) = info;
    let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("Card"));
    let icon_sz = 15.0;

    let make_item = |title: &str,
                     action: Option<Sel>,
                     key: &str,
                     mask: NSEventModifierFlags,
                     icon: GlazeIcon|
     -> Retained<NSMenuItem> {
        let item = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str(title),
                action,
                &NSString::from_str(key),
            )
        };
        if !key.is_empty() {
            item.setKeyEquivalentModifierMask(mask);
        }
        item.setImage(Some(&icon_template_nsimage(icon, icon_sz)));
        if action.is_some() {
            unsafe { item.setTarget(Some(target)) };
        }
        item
    };

    // Copy & Paste group
    menu.addItem(&make_item(
        "Copy",
        Some(sel!(ctxCopy:)),
        "c",
        NSEventModifierFlags::Command,
        GlazeIcon::Copy,
    ));
    menu.addItem(&make_item(
        "Copy as Plain Text",
        Some(sel!(ctxCopyPlain:)),
        "c",
        NSEventModifierFlags::Command | NSEventModifierFlags::Shift,
        GlazeIcon::PlainText,
    ));
    menu.addItem(&make_item(
        "Paste",
        Some(sel!(ctxPaste:)),
        "\r",
        NSEventModifierFlags::empty(),
        GlazeIcon::Paste,
    ));
    menu.addItem(&make_item(
        "Paste as Plain Text",
        Some(sel!(ctxPastePlain:)),
        "\r",
        NSEventModifierFlags::Shift,
        GlazeIcon::PlainText,
    ));

    menu.addItem(&NSMenuItem::separatorItem(mtm));

    // Add to collection submenu
    let col_parent = make_item(
        "Add to collection",
        None,
        "",
        NSEventModifierFlags::empty(),
        GlazeIcon::Folder,
    );
    let col_sub = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("Collections"));
    for (ci, (name, color_hex)) in collections.iter().enumerate() {
        let sub_item = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str(name),
                Some(sel!(ctxAddToPinboard:)),
                &NSString::from_str(""),
            )
        };
        sub_item.setTag(ci as isize);
        sub_item.setImage(Some(&colored_dot_nsimage(parse_hex_color(color_hex), 12.0)));
        unsafe { sub_item.setTarget(Some(target)) };
        col_sub.addItem(&sub_item);
    }
    if !collections.is_empty() {
        col_sub.addItem(&NSMenuItem::separatorItem(mtm));
    }
    let new_col_item = make_item(
        "New Collection",
        Some(sel!(ctxNewCollectionAndAdd:)),
        "",
        NSEventModifierFlags::empty(),
        GlazeIcon::Plus,
    );
    col_sub.addItem(&new_col_item);
    col_parent.setSubmenu(Some(&col_sub));
    menu.addItem(&col_parent);

    menu.addItem(&NSMenuItem::separatorItem(mtm));

    // View / Pin / Transform / Vault group
    menu.addItem(&make_item(
        "View",
        Some(sel!(ctxView:)),
        " ",
        NSEventModifierFlags::empty(),
        GlazeIcon::View,
    ));
    menu.addItem(&make_item(
        "View as Plain Text",
        Some(sel!(ctxViewPlain:)),
        " ",
        NSEventModifierFlags::Shift,
        GlazeIcon::PlainText,
    ));
    menu.addItem(&make_item(
        if is_pinned {
            "Unpin / Unlock"
        } else {
            "Pin / Lock"
        },
        Some(sel!(ctxTogglePin:)),
        "l",
        NSEventModifierFlags::Command,
        if is_pinned {
            GlazeIcon::PinFill
        } else {
            GlazeIcon::Pin
        },
    ));

    let transform_parent = make_item(
        "Transform",
        None,
        "",
        NSEventModifierFlags::empty(),
        GlazeIcon::Transform,
    );
    let tf_sub = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("Transform"));
    tf_sub.addItem(&make_item(
        "Strip Tracking URL",
        Some(sel!(ctxTransformStripUrl:)),
        "",
        NSEventModifierFlags::empty(),
        GlazeIcon::Link,
    ));
    tf_sub.addItem(&make_item(
        "Trim Whitespace",
        Some(sel!(ctxTransformTrim:)),
        "",
        NSEventModifierFlags::empty(),
        GlazeIcon::Sparkles,
    ));
    tf_sub.addItem(&make_item(
        "UPPERCASE",
        Some(sel!(ctxTransformUpper:)),
        "",
        NSEventModifierFlags::empty(),
        GlazeIcon::Edit,
    ));
    tf_sub.addItem(&make_item(
        "lowercase",
        Some(sel!(ctxTransformLower:)),
        "",
        NSEventModifierFlags::empty(),
        GlazeIcon::Edit,
    ));
    transform_parent.setSubmenu(Some(&tf_sub));
    menu.addItem(&transform_parent);

    menu.addItem(&make_item(
        "Save to Vault",
        Some(sel!(ctxSaveVault:)),
        "",
        NSEventModifierFlags::empty(),
        GlazeIcon::Lock,
    ));

    menu.addItem(&NSMenuItem::separatorItem(mtm));

    menu.addItem(&make_item(
        "Delete",
        Some(sel!(ctxDelete:)),
        "\u{0008}",
        NSEventModifierFlags::empty(),
        GlazeIcon::Trash,
    ));

    Some(menu)
}

define_class!(
    #[unsafe(super(NSPanel))]
    #[thread_kind = MainThreadOnly]
    #[name = "GlazePanel"]
    pub struct GlazePanel;

    impl GlazePanel {
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key_window(&self) -> bool {
            true
        }

        #[unsafe(method(canBecomeMainWindow))]
        fn can_become_main_window(&self) -> bool {
            false
        }

        /// Override AppKit's automatic frame clamping so flush-docked panels can sit
        /// cleanly at `screen.frame().origin.y` without macOS pushing the bottom dock upward.
        #[unsafe(method(constrainFrameRect:toScreen:))]
        fn constrain_frame_rect(
            &self,
            frame_rect: NSRect,
            _screen: Option<&NSScreen>,
        ) -> NSRect {
            frame_rect
        }

        #[unsafe(method(cancelOperation:))]
        fn cancel_operation(&self, _sender: Option<&AnyObject>) {
            hide_panel();
        }
    }
);

impl GlazePanel {
    /// Creates the default panel (used by smoke tests; `defer: true` for `< 100 ms` boot).
    pub fn create(mtm: MainThreadMarker, dark_mode: bool) -> Retained<Self> {
        let (panel, _, _, _, _, _) = Self::create_with_parts(mtm, dark_mode);
        panel
    }

    #[allow(clippy::type_complexity)]
    fn create_with_parts(
        mtm: MainThreadMarker,
        dark_mode: bool,
    ) -> (
        Retained<Self>,
        Retained<NSView>,
        Retained<NSTextField>,
        Retained<CardStripView>,
        Retained<SearchFieldDelegate>,
        Retained<CardContextMenuTarget>,
    ) {
        let frame = default_bottom_strip_frame(mtm);
        let style = NSWindowStyleMask::NonactivatingPanel
            | NSWindowStyleMask::FullSizeContentView
            | NSWindowStyleMask::Borderless;

        let panel: Retained<Self> = unsafe {
            msg_send![
                Self::alloc(mtm),
                initWithContentRect: frame,
                styleMask: style,
                backing: NSBackingStoreType::Buffered,
                defer: true
            ]
        };

        // Above macOS Dock (kCGDockWindowLevel = 20) and menu bar (24), below popup menus (101).
        const GLAZE_PANEL_LEVEL: isize = 27;
        panel.setLevel(GLAZE_PANEL_LEVEL);
        panel.setOpaque(false);
        panel.setBackgroundColor(Some(&NSColor::clearColor()));
        panel.setHasShadow(true);
        panel.setHidesOnDeactivate(false);
        panel.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::FullScreenAuxiliary
                | NSWindowCollectionBehavior::Stationary,
        );

        let content_rect = NSRect::new(
            NSPoint::new(0.0, 0.0),
            NSSize::new(frame.size.width, frame.size.height),
        );
        let palette = ThemePalette::resolve_for_edge(
            GlazeTheme::LiquidGlaze,
            if dark_mode {
                glaze_core::theme::ColorMode::Dark
            } else {
                glaze_core::theme::ColorMode::Light
            },
            glaze_core::theme::AccentPreset::Cyan,
            dark_mode,
            system_reduce_transparency(),
            PanelEdge::Bottom,
            PanelFrameMode::FlushDocked,
        );
        let (glass_view, _kind) =
            create_themed_glass_view_for_edge(mtm, content_rect, &palette, PanelEdge::Bottom);

        let strip_view = CardStripView::new(mtm, content_rect);
        glass_view.addSubview(&strip_view);

        let search_frame = compute_search_field_rect(PanelEdge::Bottom, content_rect.size);
        let search_field = NSTextField::initWithFrame(NSTextField::alloc(mtm), search_frame);
        search_field.setPlaceholderString(Some(&NSString::from_str("Search clips…")));
        search_field.setBezeled(true);
        search_field.setDrawsBackground(false);
        search_field.setFont(Some(&NSFont::systemFontOfSize(12.5)));
        search_field.setHidden(true);
        let search_delegate = SearchFieldDelegate::new(mtm);
        unsafe {
            search_field.setDelegate(Some(ProtocolObject::from_ref(&*search_delegate)));
        }
        glass_view.addSubview(&search_field);

        panel.setContentView(Some(&glass_view));
        let ctx_target = CardContextMenuTarget::new(mtm);
        (
            panel,
            glass_view,
            search_field,
            strip_view,
            search_delegate,
            ctx_target,
        )
    }
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "GlazeCardStripView"]
    pub struct CardStripView;

    impl CardStripView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, dirty_rect: NSRect) {
            self.paint_all(dirty_rect);
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            let _ = handle_panel_key_event(event);
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            self.handle_mouse_down(event);
        }

        #[unsafe(method(rightMouseDown:))]
        fn right_mouse_down(&self, event: &NSEvent) {
            self.handle_right_mouse_down(event);
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, event: &NSEvent) {
            self.handle_mouse_moved(event);
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            let had_hover = HOVER_POINT.get().is_some()
                || HOVER_CARD_IDX.get().is_some()
                || HOVER_HIT_IDX.get().is_some();
            HOVER_POINT.set(None);
            HOVER_CARD_IDX.set(None);
            HOVER_HIT_IDX.set(None);
            if had_hover {
                self.setNeedsDisplay(true);
            }
        }

        #[unsafe(method(scrollWheel:))]
        fn scroll_wheel(&self, event: &NSEvent) {
            let is_horiz =
                with_controller(|c| c.settings.panel_edge.is_horizontal()).unwrap_or(true);
            let dx = event.scrollingDeltaX();
            let dy = event.scrollingDeltaY();
            let delta = if is_horiz {
                if dx.abs() > dy.abs() { dx } else { dy }
            } else {
                dy
            };
            let next = (SCROLL_OFFSET.get() - delta).max(0.0);
            SCROLL_OFFSET.set(next);
            self.setNeedsDisplay(true);
        }
    }
);

impl CardStripView {
    pub fn new(mtm: MainThreadMarker, frame: NSRect) -> Retained<Self> {
        let view: Retained<Self> = unsafe { msg_send![Self::alloc(mtm), initWithFrame: frame] };
        view.setWantsLayer(true);
        let opts = NSTrackingAreaOptions::MouseMoved
            | NSTrackingAreaOptions::MouseEnteredAndExited
            | NSTrackingAreaOptions::ActiveAlways
            | NSTrackingAreaOptions::InVisibleRect;
        let area = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(
                NSTrackingArea::alloc(),
                frame,
                opts,
                Some(&view),
                None,
            )
        };
        view.addTrackingArea(&area);
        view
    }

    fn handle_mouse_moved(&self, event: &NSEvent) {
        let win_pt = event.locationInWindow();
        let pt = self.convertPoint_fromView(win_pt, None);
        HOVER_POINT.set(Some((pt.x, pt.y)));

        let (hovered_hit, hovered_card) = HIT_BOXES.with(|boxes| {
            let mut hit_idx = None;
            let mut card_idx = None;
            for (i, b) in boxes.borrow().iter().enumerate().rev() {
                if point_in_rect(pt, b.rect) {
                    if hit_idx.is_none() {
                        hit_idx = Some(i);
                    }
                    match b.action {
                        ChromeAction::SelectAndPasteCard(idx)
                        | ChromeAction::OpenCardMenu(idx, _)
                        | ChromeAction::CleanCardUrl(idx)
                            if card_idx.is_none() =>
                        {
                            card_idx = Some(idx);
                        }
                        _ => {}
                    }
                }
            }
            (hit_idx, card_idx)
        });

        if hovered_hit != HOVER_HIT_IDX.get() || hovered_card != HOVER_CARD_IDX.get() {
            HOVER_HIT_IDX.set(hovered_hit);
            HOVER_CARD_IDX.set(hovered_card);
            self.setNeedsDisplay(true);
        }
    }

    fn handle_mouse_down(&self, event: &NSEvent) {
        let win_pt = event.locationInWindow();
        let pt = self.convertPoint_fromView(win_pt, None);
        let shift = event.modifierFlags().contains(NSEventModifierFlags::Shift);

        let action = HIT_BOXES.with(|boxes| {
            for b in boxes.borrow().iter().rev() {
                if point_in_rect(pt, b.rect) {
                    return Some(b.action.clone());
                }
            }
            None
        });

        let Some(action) = action else {
            return;
        };

        match action {
            ChromeAction::SelectTab(tab) => {
                with_controller(|ctrl| {
                    let _ = ctrl.set_tab(tab);
                });
                SCROLL_OFFSET.set(0.0);
                self.setNeedsDisplay(true);
            }
            ChromeAction::CreatePinboard => {
                with_controller(|ctrl| {
                    let _ = ctrl.create_quick_pinboard();
                });
                self.setNeedsDisplay(true);
                refresh_settings_window();
            }
            ChromeAction::ToggleSearch => {
                let expanded = with_controller(|ctrl| {
                    ctrl.search_expanded = !ctrl.search_expanded;
                    ctrl.search_expanded
                })
                .unwrap_or(false);
                if expanded {
                    expand_and_focus_search();
                } else {
                    clear_search_field();
                    with_controller(|ctrl| {
                        let _ = ctrl.set_search_query(String::new());
                    });
                    PANEL_UI.with(|slot| {
                        if let Some(ui) = slot.borrow().as_ref() {
                            ui.search_field.setHidden(true);
                            ui.panel.makeFirstResponder(Some(&ui.strip_view));
                        }
                    });
                    self.setNeedsDisplay(true);
                }
            }
            ChromeAction::CycleFilter => {
                with_controller(|ctrl| {
                    ctrl.cycle_kind_filter();
                });
                SCROLL_OFFSET.set(0.0);
                self.setNeedsDisplay(true);
            }
            ChromeAction::TogglePin => {
                with_controller(|ctrl| {
                    ctrl.toggle_panel_pinned();
                });
                self.setNeedsDisplay(true);
                refresh_settings_window();
            }
            ChromeAction::CycleEdge => {
                with_controller(|ctrl| {
                    ctrl.cycle_panel_edge();
                });
                SCROLL_OFFSET.set(0.0);
                apply_theme_and_layout();
                refresh_settings_window();
            }
            ChromeAction::ToggleFrameStyle => {
                with_controller(|ctrl| match ctrl.settings.theme {
                    GlazeTheme::LiquidGlaze => ctrl.set_theme(GlazeTheme::Pill),
                    GlazeTheme::Pill => ctrl.set_theme(GlazeTheme::LiquidGlaze),
                    _ => {
                        let next = match ctrl.settings.frame_mode {
                            PanelFrameMode::FlushDocked => PanelFrameMode::FloatingDeck,
                            PanelFrameMode::FloatingDeck => PanelFrameMode::FlushDocked,
                        };
                        ctrl.set_frame_mode(next);
                    }
                });
                apply_theme_and_layout();
                refresh_settings_window();
            }
            ChromeAction::OpenSettings => {
                open_settings_window();
            }
            ChromeAction::SaveSecretToVault => {
                with_controller(|ctrl| {
                    let _ = ctrl.save_ephemeral_secret_to_vault();
                });
                self.setNeedsDisplay(true);
            }
            ChromeAction::CleanCardUrl(idx) => {
                with_controller(|ctrl| {
                    ctrl.selected_index = idx;
                    let _ = ctrl.strip_selected_url();
                });
                self.setNeedsDisplay(true);
            }
            ChromeAction::OpenCardMenu(idx, gear_rect) => {
                let Some(mtm) = MainThreadMarker::new() else {
                    return;
                };
                self.setNeedsDisplay(true);
                PANEL_UI.with(|slot| {
                    let binding = slot.borrow();
                    let Some(ui) = binding.as_ref() else {
                        return;
                    };
                    if let Some(menu) = build_card_action_menu(mtm, idx, &ui._ctx_target) {
                        let loc = NSPoint::new(
                            gear_rect.origin.x,
                            gear_rect.origin.y + gear_rect.size.height + 2.0,
                        );
                        menu.popUpMenuPositioningItem_atLocation_inView(None, loc, Some(self));
                    }
                });
            }
            ChromeAction::SelectAndPasteCard(idx) => {
                let backend = glaze_clipboard::native_backend();
                let should_hide = with_controller(|ctrl| {
                    if idx < ctrl.visible_clips.len() {
                        let ok = ctrl
                            .paste_clip_by_index(idx, shift, backend.as_ref())
                            .is_ok();
                        ok && ctrl.should_hide_after_paste()
                    } else {
                        false
                    }
                })
                .unwrap_or(false);
                if should_hide {
                    hide_panel();
                } else {
                    self.setNeedsDisplay(true);
                }
            }
        }
    }

    fn handle_right_mouse_down(&self, event: &NSEvent) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let win_pt = event.locationInWindow();
        let pt = self.convertPoint_fromView(win_pt, None);

        let card_idx = HIT_BOXES.with(|boxes| {
            for b in boxes.borrow().iter().rev() {
                if point_in_rect(pt, b.rect) {
                    match b.action {
                        ChromeAction::SelectAndPasteCard(idx)
                        | ChromeAction::OpenCardMenu(idx, _)
                        | ChromeAction::CleanCardUrl(idx) => return Some(idx),
                        _ => {}
                    }
                }
            }
            None
        });

        let Some(idx) = card_idx else {
            return;
        };

        PANEL_UI.with(|slot| {
            let binding = slot.borrow();
            let Some(ui) = binding.as_ref() else {
                return;
            };
            if let Some(menu) = build_card_action_menu(mtm, idx, &ui._ctx_target) {
                NSMenu::popUpContextMenu_withEvent_forView(&menu, event, self);
            }
        });
    }

    fn paint_all(&self, dirty_rect: NSRect) {
        let Some(ns_ctx) = NSGraphicsContext::currentContext() else {
            return;
        };
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let cg_ctx = ns_ctx.CGContext();
        let sys_dark = system_is_dark(mtm);
        let bounds = self.bounds();
        let hover_pt = HOVER_POINT.get().map(|(x, y)| NSPoint::new(x, y));

        HIT_BOXES.with(|b| b.borrow_mut().clear());

        with_controller(|ctrl| {
            let palette = ctrl.palette(sys_dark);
            let edge = ctrl.settings.panel_edge;
            let density = ctrl.settings.density;
            let is_horiz = edge.is_horizontal();
            let chrome_h = if is_horiz {
                CHROME_H_HORIZ
            } else {
                CHROME_H_VERT
            };

            // Subtle specular inner-edge highlight rim (respecting flush vs floating geometry)
            let spec = palette.specular_rim.to_f32_array();
            let rim_rgba = (
                f64::from(spec[0]),
                f64::from(spec[1]),
                f64::from(spec[2]),
                f64::from(spec[3]) * 0.75,
            );
            let r_inset = f64::from(palette.panel_radius);
            match edge {
                PanelEdge::Bottom => fill_rect(
                    &cg_ctx,
                    CGRect::new(
                        CGPoint::new(r_inset, 0.0),
                        CGSize::new((bounds.size.width - r_inset * 2.0).max(0.0), 1.0),
                    ),
                    rim_rgba,
                ),
                PanelEdge::Top => fill_rect(
                    &cg_ctx,
                    CGRect::new(
                        CGPoint::new(r_inset, bounds.size.height - 1.0),
                        CGSize::new((bounds.size.width - r_inset * 2.0).max(0.0), 1.0),
                    ),
                    rim_rgba,
                ),
                PanelEdge::Left => fill_rect(
                    &cg_ctx,
                    CGRect::new(
                        CGPoint::new(bounds.size.width - 1.0, r_inset),
                        CGSize::new(1.0, (bounds.size.height - r_inset * 2.0).max(0.0)),
                    ),
                    rim_rgba,
                ),
                PanelEdge::Right => fill_rect(
                    &cg_ctx,
                    CGRect::new(
                        CGPoint::new(0.0, r_inset),
                        CGSize::new(1.0, (bounds.size.height - r_inset * 2.0).max(0.0)),
                    ),
                    rim_rgba,
                ),
            }

            // 1. Borderless Vector Chrome Toolbar
            paint_chrome_bar(
                &cg_ctx,
                ctrl,
                &palette,
                bounds.size.width,
                is_horiz,
                hover_pt,
            );

            let mut content_top = chrome_h + 4.0;

            // 2. Secret Guard top banner (vector Shield icon, zero emoji)
            if let Some(ref secret) = ctrl.ephemeral_secret {
                let banner_rect = CGRect::new(
                    CGPoint::new(14.0, content_top),
                    CGSize::new(bounds.size.width - 28.0, BANNER_HEIGHT),
                );
                fill_rounded_rect(&cg_ctx, banner_rect, 10.0, (0.95, 0.28, 0.25, 0.20));
                stroke_rounded_rect(&cg_ctx, banner_rect, 10.0, (0.95, 0.35, 0.30, 0.65), 1.0);
                draw_icon(
                    &cg_ctx,
                    GlazeIcon::Shield,
                    CGRect::new(
                        CGPoint::new(24.0, content_top + 12.0),
                        CGSize::new(16.0, 16.0),
                    ),
                    (0.98, 0.42, 0.38, 1.0),
                );
                let label = format!(
                    "Secret Guard ({:?}) · {} — Click to Save to Vault",
                    secret.kind, secret.masked_preview
                );
                draw_text_styled(
                    &label,
                    NSRect::new(
                        NSPoint::new(46.0, content_top + 11.0),
                        NSSize::new((bounds.size.width - 68.0).max(60.0), 18.0),
                    ),
                    12.0,
                    true,
                    false,
                    NSTextAlignment::Left,
                    rgba_to_nscolor(palette.text_primary.to_f32_array()),
                );
                register_hit(banner_rect, ChromeAction::SaveSecretToVault);
                content_top += BANNER_HEIGHT + 8.0;
            }

            // 3. Empty state
            if ctrl.visible_clips.is_empty() {
                let msg = if ctrl.active_tab == ActiveTab::Vault {
                    if ctrl.vault_session.is_locked() {
                        "Vault is locked — unlock in Advanced settings to view encrypted secrets"
                    } else {
                        "Vault is empty"
                    }
                } else if ctrl.search_query.is_empty() {
                    "No clips yet — copy anything (⌘C) and press ⌘⇧V"
                } else {
                    "No clips match your search"
                };
                draw_text_styled(
                    msg,
                    NSRect::new(
                        NSPoint::new(20.0, content_top + 44.0),
                        NSSize::new(bounds.size.width - 40.0, 24.0),
                    ),
                    13.0,
                    false,
                    false,
                    NSTextAlignment::Left,
                    rgba_to_nscolor(palette.text_muted.to_f32_array()),
                );
                paint_toast(&cg_ctx, ctrl, &palette, bounds.size);
                return;
            }

            // 4. Tactile Cards (Horizontal strip OR Vertical stack)
            let now_ms = AppController::now_ms();
            let scroll = SCROLL_OFFSET.get();
            let hovered_card = HOVER_CARD_IDX.get();

            if is_horiz {
                let (cw, ch) = density.horizontal_card_size();
                let cw = f64::from(cw);
                let ch = f64::from(ch).min((bounds.size.height - content_top - 12.0).max(120.0));
                let mut x = 14.0 - scroll;

                for (idx, stored) in ctrl.visible_clips.iter().enumerate() {
                    let card_rect = CGRect::new(CGPoint::new(x, content_top), CGSize::new(cw, ch));
                    if card_rect.origin.x + card_rect.size.width < dirty_rect.origin.x {
                        x += cw + CARD_GAP;
                        continue;
                    }
                    if card_rect.origin.x > dirty_rect.origin.x + dirty_rect.size.width {
                        break;
                    }
                    paint_card(
                        &cg_ctx,
                        card_rect,
                        idx,
                        stored,
                        idx == ctrl.selected_index,
                        hovered_card == Some(idx),
                        hover_pt,
                        &palette,
                        now_ms,
                    );
                    x += cw + CARD_GAP;
                }
            } else {
                let cw = (bounds.size.width - 28.0).max(200.0);
                let ch = f64::from(density.vertical_card_height());
                let mut y = content_top - scroll;

                for (idx, stored) in ctrl.visible_clips.iter().enumerate() {
                    let card_rect = CGRect::new(CGPoint::new(14.0, y), CGSize::new(cw, ch));
                    if card_rect.origin.y + card_rect.size.height < content_top {
                        y += ch + CARD_GAP;
                        continue;
                    }
                    if card_rect.origin.y > bounds.size.height {
                        break;
                    }
                    paint_card(
                        &cg_ctx,
                        card_rect,
                        idx,
                        stored,
                        idx == ctrl.selected_index,
                        hovered_card == Some(idx),
                        hover_pt,
                        &palette,
                        now_ms,
                    );
                    y += ch + CARD_GAP;
                }
            }

            // 5. Crisp subtle toast pill (when toast_message is present)
            paint_toast(&cg_ctx, ctrl, &palette, bounds.size);
        });
    }
}

fn active_blue(is_light: bool) -> (f64, f64, f64, f64) {
    if is_light {
        (0.0, 122.0 / 255.0, 1.0, 1.0) // #007AFF
    } else {
        (10.0 / 255.0, 132.0 / 255.0, 1.0, 1.0) // #0A84FF
    }
}

fn hover_wash_rgba(is_light: bool) -> (f64, f64, f64, f64) {
    if is_light {
        (0.0, 0.0, 0.0, 0.07)
    } else {
        (1.0, 1.0, 1.0, 0.10)
    }
}

fn icon_default_rgba(palette: &ThemePalette) -> (f64, f64, f64, f64) {
    let s = palette.text_secondary.to_f32_array();
    (f64::from(s[0]), f64::from(s[1]), f64::from(s[2]), 0.92)
}

/// Draws a pure borderless toolbar icon (`16×16` centered inside `rect`, typically `30×30`).
/// NO border outline and NO rectangular button box: ONLY a subtle soft rounded hover wash
/// when hovered, and blue/accent tint when active.
#[allow(clippy::too_many_arguments)]
fn draw_borderless_icon_button(
    ctx: &CGContext,
    rect: CGRect,
    icon: GlazeIcon,
    icon_size: CGFloat,
    active: bool,
    hovered: bool,
    palette: &ThemePalette,
) {
    if hovered {
        fill_rounded_rect(ctx, rect, 7.0, hover_wash_rgba(palette.is_light));
    }
    let tint = if active {
        active_blue(palette.is_light)
    } else if hovered {
        let p = palette.text_primary.to_f32_array();
        (f64::from(p[0]), f64::from(p[1]), f64::from(p[2]), 1.0)
    } else {
        icon_default_rgba(palette)
    };
    let icon_rect = CGRect::new(
        CGPoint::new(
            rect.origin.x + (rect.size.width - icon_size) * 0.5,
            rect.origin.y + (rect.size.height - icon_size) * 0.5,
        ),
        CGSize::new(icon_size, icon_size),
    );
    draw_icon(ctx, icon, icon_rect, tint);
}

/// Draws a left-cluster navigation pill (solid blue `#0A84FF` pill when active; borderless with
/// subtle hover wash when inactive — zero outline boxes).
#[allow(clippy::too_many_arguments)]
fn draw_nav_tab_pill(
    ctx: &CGContext,
    rect: CGRect,
    label: Option<&str>,
    icon: Option<GlazeIcon>,
    dot_hex: Option<&str>,
    active: bool,
    hovered: bool,
    palette: &ThemePalette,
) {
    let radius = rect.size.height * 0.5;
    if active {
        fill_rounded_rect(ctx, rect, radius, active_blue(palette.is_light));
    } else if hovered {
        fill_rounded_rect(ctx, rect, radius, hover_wash_rgba(palette.is_light));
    }

    let content_rgba = if active {
        (1.0, 1.0, 1.0, 1.0)
    } else {
        let c = palette.text_primary.to_f32_array();
        (f64::from(c[0]), f64::from(c[1]), f64::from(c[2]), 0.88)
    };

    let mut x = rect.origin.x + 10.0;
    if let Some(ic) = icon {
        let sz = 14.0;
        let icon_x = if label.is_none() {
            rect.origin.x + (rect.size.width - sz) * 0.5
        } else {
            x
        };
        let ir = CGRect::new(
            CGPoint::new(icon_x, rect.origin.y + (rect.size.height - sz) * 0.5),
            CGSize::new(sz, sz),
        );
        draw_icon(ctx, ic, ir, content_rgba);
        x += sz + 6.0;
    } else if let Some(hex) = dot_hex {
        let dot = if active {
            (1.0, 1.0, 1.0, 0.92)
        } else {
            parse_hex_color(hex)
        };
        fill_rounded_rect(
            ctx,
            CGRect::new(
                CGPoint::new(x, rect.origin.y + (rect.size.height - 7.0) * 0.5),
                CGSize::new(7.0, 7.0),
            ),
            3.5,
            dot,
        );
        x += 12.0;
    }

    if let Some(text) = label {
        let color = NSColor::colorWithSRGBRed_green_blue_alpha(
            content_rgba.0,
            content_rgba.1,
            content_rgba.2,
            content_rgba.3,
        );
        draw_text_styled(
            text,
            NSRect::new(
                NSPoint::new(x, rect.origin.y + (rect.size.height - 15.0) * 0.5),
                NSSize::new((rect.origin.x + rect.size.width - x - 6.0).max(12.0), 16.0),
            ),
            12.0,
            active,
            false,
            NSTextAlignment::Left,
            color,
        );
    }
}

fn paint_chrome_bar(
    ctx: &CGContext,
    ctrl: &AppController,
    palette: &ThemePalette,
    width: f64,
    is_horiz: bool,
    hover_pt: Option<NSPoint>,
) {
    let is_hovered = |r: CGRect| hover_pt.is_some_and(|pt| point_in_rect(pt, r));

    // --- Left Cluster: Clock (History), Star (Favorites), Pinboards, Plus, Lock/Unlock (Vault) ---
    let mut lx = 14.0;
    let ly = 8.0;
    let pill_h = 28.0;
    let left_limit = if is_horiz {
        width - 236.0
    } else {
        width - 78.0
    };

    // 1. History (Clock + "History", active blue pill like PastePal)
    let hist_w = if is_horiz { 84.0 } else { 78.0 };
    let hist_r = CGRect::new(CGPoint::new(lx, ly), CGSize::new(hist_w, pill_h));
    draw_nav_tab_pill(
        ctx,
        hist_r,
        Some("History"),
        Some(GlazeIcon::Clock),
        None,
        ctrl.active_tab == ActiveTab::History,
        is_hovered(hist_r),
        palette,
    );
    register_hit(hist_r, ChromeAction::SelectTab(ActiveTab::History));
    lx += hist_w + 4.0;

    // 2. Favorites (Star / StarFill)
    let fav_active = ctrl.active_tab == ActiveTab::Favorites;
    let (fav_w, fav_label) = if is_horiz {
        (92.0, Some("Favorites"))
    } else {
        (32.0, None)
    };
    let fav_r = CGRect::new(CGPoint::new(lx, ly), CGSize::new(fav_w, pill_h));
    draw_nav_tab_pill(
        ctx,
        fav_r,
        fav_label,
        Some(if fav_active {
            GlazeIcon::StarFill
        } else {
            GlazeIcon::Star
        }),
        None,
        fav_active,
        is_hovered(fav_r),
        palette,
    );
    register_hit(fav_r, ChromeAction::SelectTab(ActiveTab::Favorites));
    lx += fav_w + 4.0;

    // 3. Colored-dot Pinboard pills
    let max_pinboards = if is_horiz { 5 } else { 2 };
    for col in ctrl.collections.iter().take(max_pinboards) {
        let w = (col.collection.name.chars().count() as f64 * 6.8 + 30.0).clamp(62.0, 124.0);
        if lx + w > left_limit {
            break;
        }
        let r = CGRect::new(CGPoint::new(lx, ly), CGSize::new(w, pill_h));
        let tab = ActiveTab::Collection(col.collection.id.clone());
        draw_nav_tab_pill(
            ctx,
            r,
            Some(&col.collection.name),
            None,
            Some(col.collection.color_hex.as_deref().unwrap_or("#0A84FF")),
            ctrl.active_tab == tab,
            is_hovered(r),
            palette,
        );
        register_hit(r, ChromeAction::SelectTab(tab));
        lx += w + 4.0;
    }

    // 4. Borderless Plus (+) icon
    let plus_r = CGRect::new(CGPoint::new(lx, ly - 1.0), CGSize::new(30.0, 30.0));
    if lx + 30.0 <= width - 44.0 {
        draw_borderless_icon_button(
            ctx,
            plus_r,
            GlazeIcon::Plus,
            15.0,
            false,
            is_hovered(plus_r),
            palette,
        );
        register_hit(plus_r, ChromeAction::CreatePinboard);
        lx += 32.0;
    }

    // 5. Borderless Lock / Unlock (Vault) icon
    let vault_r = CGRect::new(CGPoint::new(lx, ly - 1.0), CGSize::new(30.0, 30.0));
    if lx + 30.0 <= width - 12.0 {
        let vault_icon = if ctrl.vault_session.is_locked() {
            GlazeIcon::Lock
        } else {
            GlazeIcon::Unlock
        };
        draw_borderless_icon_button(
            ctx,
            vault_r,
            vault_icon,
            15.0,
            ctrl.active_tab == ActiveTab::Vault,
            is_hovered(vault_r),
            palette,
        );
        register_hit(vault_r, ChromeAction::SelectTab(ActiveTab::Vault));
    }

    // --- Right Cluster: Search, Filter ChevronDown, Pin/PinFill, MoveArrows, WindowFrame, Gear ---
    // Pure 16×16 vector icons inside 30×30 borderless hit areas (NO boxes / NO outlines).
    let ry = if is_horiz { 7.0 } else { 41.0 };
    let mut rx = width - 12.0;
    let btn_sz = 30.0;
    let gap = 2.0;

    // 1. Gear (Advanced settings)
    rx -= btn_sz;
    let gear_r = CGRect::new(CGPoint::new(rx, ry), CGSize::new(btn_sz, btn_sz));
    draw_borderless_icon_button(
        ctx,
        gear_r,
        GlazeIcon::Gear,
        16.0,
        false,
        is_hovered(gear_r),
        palette,
    );
    register_hit(gear_r, ChromeAction::OpenSettings);

    // 2. WindowFrame (toggle Glass FlushDocked <-> Pill FloatingDeck)
    rx -= btn_sz + gap;
    let frame_r = CGRect::new(CGPoint::new(rx, ry), CGSize::new(btn_sz, btn_sz));
    let is_floating = palette.dock_margin > 0.0;
    draw_borderless_icon_button(
        ctx,
        frame_r,
        GlazeIcon::WindowFrame,
        16.0,
        is_floating,
        is_hovered(frame_r),
        palette,
    );
    register_hit(frame_r, ChromeAction::ToggleFrameStyle);

    // 3. MoveArrows (cycle screen edge)
    rx -= btn_sz + gap;
    let edge_r = CGRect::new(CGPoint::new(rx, ry), CGSize::new(btn_sz, btn_sz));
    draw_borderless_icon_button(
        ctx,
        edge_r,
        GlazeIcon::MoveArrows,
        16.0,
        false,
        is_hovered(edge_r),
        palette,
    );
    register_hit(edge_r, ChromeAction::CycleEdge);

    // 4. Pin / PinFill (Keep panel pinned)
    rx -= btn_sz + gap;
    let pin_r = CGRect::new(CGPoint::new(rx, ry), CGSize::new(btn_sz, btn_sz));
    draw_borderless_icon_button(
        ctx,
        pin_r,
        if ctrl.settings.panel_pinned {
            GlazeIcon::PinFill
        } else {
            GlazeIcon::Pin
        },
        16.0,
        ctrl.settings.panel_pinned,
        is_hovered(pin_r),
        palette,
    );
    register_hit(pin_r, ChromeAction::TogglePin);

    // 5. Filter ChevronDown (shows subtle active filter label only when filtered)
    if let Some(kind) = ctrl.filter.kind {
        let lbl = kind.as_str();
        let fw = (lbl.len() as f64 * 6.8 + 26.0).max(52.0);
        rx -= fw + gap;
        let filt_r = CGRect::new(CGPoint::new(rx, ry), CGSize::new(fw, btn_sz));
        if is_hovered(filt_r) {
            fill_rounded_rect(ctx, filt_r, 7.0, hover_wash_rgba(palette.is_light));
        }
        let blue = active_blue(palette.is_light);
        draw_text_styled(
            lbl,
            NSRect::new(
                NSPoint::new(filt_r.origin.x + 6.0, filt_r.origin.y + 7.0),
                NSSize::new(fw - 22.0, 16.0),
            ),
            11.5,
            true,
            false,
            NSTextAlignment::Left,
            NSColor::colorWithSRGBRed_green_blue_alpha(blue.0, blue.1, blue.2, blue.3),
        );
        draw_icon(
            ctx,
            GlazeIcon::ChevronDown,
            CGRect::new(
                CGPoint::new(filt_r.origin.x + fw - 17.0, filt_r.origin.y + 8.0),
                CGSize::new(13.0, 13.0),
            ),
            blue,
        );
        register_hit(filt_r, ChromeAction::CycleFilter);
    } else {
        rx -= btn_sz + gap;
        let filt_r = CGRect::new(CGPoint::new(rx, ry), CGSize::new(btn_sz, btn_sz));
        draw_borderless_icon_button(
            ctx,
            filt_r,
            GlazeIcon::ChevronDown,
            15.0,
            false,
            is_hovered(filt_r),
            palette,
        );
        register_hit(filt_r, ChromeAction::CycleFilter);
    }

    // 6. Search icon
    rx -= btn_sz + gap;
    let srch_r = CGRect::new(CGPoint::new(rx, ry), CGSize::new(btn_sz, btn_sz));
    draw_borderless_icon_button(
        ctx,
        srch_r,
        GlazeIcon::Search,
        16.0,
        ctrl.search_expanded || !ctrl.search_query.is_empty(),
        is_hovered(srch_r),
        palette,
    );
    register_hit(srch_r, ChromeAction::ToggleSearch);
}

#[allow(clippy::too_many_arguments)]
fn paint_card(
    ctx: &CGContext,
    rect: CGRect,
    idx: usize,
    stored: &glaze_storage::StoredClip,
    is_selected: bool,
    is_hovered: bool,
    hover_pt: Option<NSPoint>,
    palette: &ThemePalette,
    now_ms: i64,
) {
    let radius = f64::from(palette.card_radius);
    let inner_r = f64::from(palette.inner_radius);
    let bg = if is_selected {
        palette.card_selected_bg.to_f32_array()
    } else if is_hovered {
        palette.card_hover_bg.to_f32_array()
    } else {
        palette.card_bg.to_f32_array()
    };
    let border = if is_selected {
        let b = active_blue(palette.is_light);
        [b.0 as f32, b.1 as f32, b.2 as f32, 0.95]
    } else {
        palette.card_border.to_f32_array()
    };

    fill_rounded_rect(
        ctx,
        rect,
        radius,
        (
            f64::from(bg[0]),
            f64::from(bg[1]),
            f64::from(bg[2]),
            f64::from(bg[3]),
        ),
    );
    stroke_rounded_rect(
        ctx,
        rect,
        radius,
        (
            f64::from(border[0]),
            f64::from(border[1]),
            f64::from(border[2]),
            f64::from(border[3]),
        ),
        if is_selected { 1.8 } else { 1.0 },
    );

    // Subtle top specular highlight rim
    let spec = palette.specular_rim.to_f32_array();
    fill_rect(
        ctx,
        CGRect::new(
            CGPoint::new(rect.origin.x + radius, rect.origin.y + 0.5),
            CGSize::new((rect.size.width - radius * 2.0).max(0.0), 1.0),
        ),
        (
            f64::from(spec[0]),
            f64::from(spec[1]),
            f64::from(spec[2]),
            f64::from(spec[3]) * 0.55,
        ),
    );

    // Base card hit box first (so bottom-right Gear & Clean URL buttons on top win hit-testing)
    register_hit(rect, ChromeAction::SelectAndPasteCard(idx));

    let text_primary = rgba_to_nscolor(palette.text_primary.to_f32_array());
    let text_secondary = rgba_to_nscolor(palette.text_secondary.to_f32_array());
    let text_muted = rgba_to_nscolor(palette.text_muted.to_f32_array());
    let blue = active_blue(palette.is_light);
    let blue_ns = NSColor::colorWithSRGBRed_green_blue_alpha(blue.0, blue.1, blue.2, blue.3);

    // --- Card Header: 18×18 Source App Icon + blue ⌘1..⌘9 badge + App Name + right-aligned tabular time ---
    let hx = rect.origin.x + CARD_PADDING;
    let hy = rect.origin.y + 10.0;
    let mut cur_x = hx;

    let drew_app_icon = stored
        .clip
        .source_bundle_id
        .as_deref()
        .and_then(cached_app_icon)
        .map(|icon| {
            draw_nsimage(
                &icon,
                NSRect::new(NSPoint::new(cur_x, hy), NSSize::new(18.0, 18.0)),
            );
            cur_x += 23.0;
        })
        .is_some();

    if !drew_app_icon {
        let ka = accent_for_kind(stored.clip.kind).to_f32_array();
        draw_icon(
            ctx,
            kind_vector_icon(stored.clip.kind),
            CGRect::new(CGPoint::new(cur_x, hy + 1.0), CGSize::new(16.0, 16.0)),
            (f64::from(ka[0]), f64::from(ka[1]), f64::from(ka[2]), 0.92),
        );
        cur_x += 21.0;
    }

    // Blue shortcut badge ⌘1..⌘9 on cards 0..9
    if idx < 9 {
        let badge = format!("⌘{}", idx + 1);
        draw_text_styled(
            &badge,
            NSRect::new(NSPoint::new(cur_x, hy + 1.5), NSSize::new(26.0, 16.0)),
            11.5,
            true,
            true,
            NSTextAlignment::Left,
            blue_ns.clone(),
        );
        cur_x += 25.0;
    }

    // Right-aligned tabular relative timestamp ("4 min ago", "1 hr ago")
    let rel_time = format_card_relative_time(stored.clip.created_at_ms, now_ms);
    let time_w = 64.0;
    let time_x = rect.origin.x + rect.size.width - CARD_PADDING - time_w;
    draw_text_styled(
        &rel_time,
        NSRect::new(NSPoint::new(time_x, hy + 2.0), NSSize::new(time_w, 15.0)),
        10.5,
        false,
        true,
        NSTextAlignment::Right,
        text_muted.clone(),
    );

    // Crisp vector PinFill indicator if pinned (sits cleanly left of timestamp)
    let mut right_edge = time_x - 4.0;
    if stored.clip.pinned {
        let pin_sz = 11.0;
        right_edge -= pin_sz + 3.0;
        draw_icon(
            ctx,
            GlazeIcon::PinFill,
            CGRect::new(
                CGPoint::new(right_edge + 2.0, hy + 3.5),
                CGSize::new(pin_sz, pin_sz),
            ),
            blue,
        );
    }

    // Source app name (if space remains between shortcut badge and timestamp)
    let app_name = stored
        .clip
        .source_app
        .as_deref()
        .unwrap_or(stored.clip.kind.as_str());
    let name_w = right_edge - cur_x - 2.0;
    if name_w >= 26.0 {
        draw_text_styled(
            app_name,
            NSRect::new(NSPoint::new(cur_x, hy + 1.5), NSSize::new(name_w, 16.0)),
            11.5,
            false,
            false,
            NSTextAlignment::Left,
            text_secondary,
        );
    }

    // --- Card Body ---
    let body_y = hy + 24.0;
    let body_h = (rect.size.height - 66.0).max(38.0);
    let body_w = rect.size.width - CARD_PADDING * 2.0;

    match stored.clip.kind {
        ClipKind::Image => {
            let img_rect = CGRect::new(CGPoint::new(hx, body_y), CGSize::new(body_w, body_h));
            let path = stored
                .thumb_path
                .as_deref()
                .or(stored.raw_blob_path.as_deref())
                .or(stored.blob_path.as_deref());
            if let Some(img) = path.and_then(cached_thumbnail) {
                CGContext::save_g_state(Some(ctx));
                let clip_path = rounded_rect_path(img_rect, inner_r);
                CGContext::add_path(Some(ctx), Some(&clip_path));
                CGContext::clip(Some(ctx));
                draw_nsimage(
                    &img,
                    NSRect::new(
                        NSPoint::new(img_rect.origin.x, img_rect.origin.y),
                        NSSize::new(img_rect.size.width, img_rect.size.height),
                    ),
                );
                CGContext::restore_g_state(Some(ctx));
                let ib = palette.image_inner_border.to_f32_array();
                stroke_rounded_rect(
                    ctx,
                    img_rect,
                    inner_r,
                    (
                        f64::from(ib[0]),
                        f64::from(ib[1]),
                        f64::from(ib[2]),
                        f64::from(ib[3]),
                    ),
                    1.0,
                );
            } else {
                draw_multiline_text(
                    &stored.clip.preview,
                    NSRect::new(NSPoint::new(hx, body_y), NSSize::new(body_w, body_h)),
                    12.0,
                    text_primary,
                );
            }
        }
        ClipKind::Code => {
            if let Some(ref code) = stored.clip.text_content {
                let lang = stored.clip.language.as_deref().and_then(parse_code_lang);
                draw_syntax_code(
                    code,
                    lang,
                    NSRect::new(NSPoint::new(hx, body_y), NSSize::new(body_w, body_h)),
                    palette.is_light,
                );
            } else {
                draw_multiline_text(
                    &stored.clip.preview,
                    NSRect::new(NSPoint::new(hx, body_y), NSSize::new(body_w, body_h)),
                    11.5,
                    text_primary,
                );
            }
        }
        ClipKind::Color => {
            if let Some(rgba) = stored.clip.color_rgba {
                let c = rgba.to_f32_array();
                let swatch = CGRect::new(
                    CGPoint::new(hx, body_y),
                    CGSize::new(body_w, (body_h - 22.0).max(34.0)),
                );
                fill_rounded_rect(
                    ctx,
                    swatch,
                    inner_r,
                    (f64::from(c[0]), f64::from(c[1]), f64::from(c[2]), 1.0),
                );
                let ratio_white = contrast_ratio(Rgba::rgb(255, 255, 255), rgba);
                let ratio_black = contrast_ratio(Rgba::rgb(0, 0, 0), rgba);
                let best = ratio_white.max(ratio_black);
                let badge = if best >= 7.0 {
                    "AAA"
                } else if best >= 4.5 {
                    "AA"
                } else {
                    "AA Large"
                };
                let badge_color = if ratio_white >= ratio_black {
                    NSColor::whiteColor()
                } else {
                    NSColor::blackColor()
                };
                draw_text_styled(
                    badge,
                    NSRect::new(
                        NSPoint::new(swatch.origin.x + 8.0, swatch.origin.y + 6.0),
                        NSSize::new(64.0, 15.0),
                    ),
                    10.5,
                    true,
                    false,
                    NSTextAlignment::Left,
                    badge_color,
                );
            }
            let hex = stored
                .clip
                .color_hex
                .as_deref()
                .unwrap_or(&stored.clip.preview);
            draw_text_styled(
                hex,
                NSRect::new(
                    NSPoint::new(hx, body_y + (body_h - 18.0).max(36.0)),
                    NSSize::new(body_w, 18.0),
                ),
                12.5,
                true,
                true,
                NSTextAlignment::Left,
                text_primary,
            );
        }
        ClipKind::Link => {
            let domain = stored.clip.domain.as_deref().unwrap_or("Link");
            draw_text_styled(
                domain,
                NSRect::new(
                    NSPoint::new(hx, body_y),
                    NSSize::new((body_w - 66.0).max(40.0), 17.0),
                ),
                12.0,
                true,
                false,
                NSTextAlignment::Left,
                blue_ns,
            );
            let clean_rect = CGRect::new(
                CGPoint::new(hx + body_w - 62.0, body_y - 1.0),
                CGSize::new(62.0, 18.0),
            );
            fill_rounded_rect(ctx, clean_rect, 5.0, (blue.0, blue.1, blue.2, 0.16));
            draw_text_styled(
                "Clean URL",
                NSRect::new(
                    NSPoint::new(clean_rect.origin.x + 4.0, clean_rect.origin.y + 2.0),
                    NSSize::new(54.0, 14.0),
                ),
                9.5,
                true,
                false,
                NSTextAlignment::Center,
                NSColor::colorWithSRGBRed_green_blue_alpha(blue.0, blue.1, blue.2, 1.0),
            );
            register_hit(clean_rect, ChromeAction::CleanCardUrl(idx));

            draw_multiline_text(
                &stored.clip.preview,
                NSRect::new(
                    NSPoint::new(hx, body_y + 21.0),
                    NSSize::new(body_w, (body_h - 21.0).max(20.0)),
                ),
                11.5,
                text_primary,
            );
        }
        ClipKind::File => {
            if let Some(first_path) = stored.clip.file_paths.first() {
                if let Some(icon) = cached_file_icon(first_path) {
                    draw_nsimage(
                        &icon,
                        NSRect::new(NSPoint::new(hx, body_y + 4.0), NSSize::new(32.0, 32.0)),
                    );
                }
            }
            draw_multiline_text(
                &stored.clip.preview,
                NSRect::new(
                    NSPoint::new(hx + 40.0, body_y + 4.0),
                    NSSize::new((body_w - 40.0).max(40.0), body_h - 4.0),
                ),
                12.0,
                text_primary,
            );
        }
        ClipKind::Text => {
            draw_multiline_text(
                &stored.clip.preview,
                NSRect::new(NSPoint::new(hx, body_y), NSSize::new(body_w, body_h)),
                12.5,
                text_primary,
            );
        }
    }

    // --- Card Footer: Left vector kind icon + tabular metric; bottom-right borderless Gear ---
    let footer_y = rect.origin.y + rect.size.height - 24.0;
    let show_gear = is_selected || is_hovered;
    let gear_reserve = if show_gear { 26.0 } else { 0.0 };

    let muted_arr = palette.text_muted.to_f32_array();
    draw_icon(
        ctx,
        kind_vector_icon(stored.clip.kind),
        CGRect::new(CGPoint::new(hx, footer_y + 2.0), CGSize::new(13.0, 13.0)),
        (
            f64::from(muted_arr[0]),
            f64::from(muted_arr[1]),
            f64::from(muted_arr[2]),
            0.9,
        ),
    );

    let metrics = format_card_metrics(stored);
    draw_text_styled(
        &metrics,
        NSRect::new(
            NSPoint::new(hx + 18.0, footer_y + 1.5),
            NSSize::new((body_w - 18.0 - gear_reserve).max(32.0), 15.0),
        ),
        10.5,
        false,
        true,
        NSTextAlignment::Left,
        text_muted,
    );

    // Bottom-right borderless Gear icon (15×15 inside 24×24 hit area) on selected or hovered card
    if show_gear {
        let gear_rect = CGRect::new(
            CGPoint::new(
                rect.origin.x + rect.size.width - CARD_PADDING - 20.0,
                footer_y - 3.0,
            ),
            CGSize::new(24.0, 24.0),
        );
        let gear_hovered = hover_pt.is_some_and(|pt| point_in_rect(pt, gear_rect));
        draw_borderless_icon_button(
            ctx,
            gear_rect,
            GlazeIcon::Gear,
            15.0,
            false,
            gear_hovered,
            palette,
        );
        register_hit(gear_rect, ChromeAction::OpenCardMenu(idx, gear_rect));
    }
}

fn paint_toast(ctx: &CGContext, ctrl: &AppController, palette: &ThemePalette, size: NSSize) {
    let Some(ref msg) = ctrl.toast_message else {
        return;
    };
    if msg.is_empty() {
        return;
    }
    let tw = (msg.chars().count() as f64 * 6.8 + 26.0).clamp(110.0, (size.width - 40.0).max(110.0));
    let th = 26.0;
    let rect = CGRect::new(
        CGPoint::new((size.width - tw) * 0.5, size.height - th - 8.0),
        CGSize::new(tw, th),
    );
    let bg = if palette.is_light {
        (0.11, 0.12, 0.14, 0.90)
    } else {
        (0.16, 0.17, 0.20, 0.94)
    };
    fill_rounded_rect(ctx, rect, th * 0.5, bg);
    stroke_rounded_rect(ctx, rect, th * 0.5, (1.0, 1.0, 1.0, 0.14), 1.0);
    draw_text_styled(
        msg,
        NSRect::new(
            NSPoint::new(rect.origin.x + 10.0, rect.origin.y + 5.0),
            NSSize::new(tw - 20.0, 16.0),
        ),
        11.5,
        true,
        false,
        NSTextAlignment::Center,
        NSColor::whiteColor(),
    );
}

fn kind_vector_icon(kind: ClipKind) -> GlazeIcon {
    match kind {
        ClipKind::Image => GlazeIcon::Image,
        ClipKind::Link => GlazeIcon::Link,
        ClipKind::Code => GlazeIcon::Code,
        ClipKind::File => GlazeIcon::File,
        ClipKind::Color => GlazeIcon::Palette,
        ClipKind::Text => GlazeIcon::PlainText,
    }
}

fn format_card_relative_time(created_ms: i64, now_ms: i64) -> String {
    let diff_ms = now_ms.saturating_sub(created_ms);
    if diff_ms < 60_000 {
        return "Just now".to_string();
    }
    let minutes = diff_ms / 60_000;
    if minutes < 60 {
        return format!("{minutes} min ago");
    }
    let hours = minutes / 60;
    if hours < 24 {
        return if hours == 1 {
            "1 hr ago".to_string()
        } else {
            format!("{hours} hrs ago")
        };
    }
    let days = hours / 24;
    if days == 1 {
        "1 day ago".to_string()
    } else {
        format!("{days} days ago")
    }
}

fn format_card_metrics(stored: &glaze_storage::StoredClip) -> String {
    match stored.clip.kind {
        ClipKind::Image => {
            if let (Some(w), Some(h)) = (stored.clip.image_width, stored.clip.image_height) {
                format!("{w} × {h}")
            } else {
                format_byte_size(stored.clip.byte_size)
            }
        }
        ClipKind::Code => {
            let lang = stored
                .clip
                .language
                .as_deref()
                .unwrap_or("code")
                .to_ascii_lowercase();
            let lines = stored
                .clip
                .text_content
                .as_deref()
                .map(|t| t.lines().count().max(1))
                .unwrap_or(1);
            format!("{lang} · {lines} lines")
        }
        ClipKind::Text => {
            let chars = stored
                .clip
                .text_content
                .as_deref()
                .map(|t| t.chars().count())
                .unwrap_or(0);
            if chars == 1 {
                "1 character".to_string()
            } else {
                format!("{chars} characters")
            }
        }
        ClipKind::Link => stored
            .clip
            .domain
            .clone()
            .unwrap_or_else(|| format_byte_size(stored.clip.byte_size)),
        ClipKind::Color => stored
            .clip
            .color_hex
            .clone()
            .unwrap_or_else(|| "Color".to_string()),
        ClipKind::File => {
            let n = stored.clip.file_paths.len().max(1);
            if n == 1 {
                "1 file".to_string()
            } else {
                format!("{n} files")
            }
        }
    }
}

fn cached_app_icon(bundle_id: &str) -> Option<Retained<NSImage>> {
    APP_ICON_CACHE.with(|cache| {
        if let Some(existing) = cache.borrow().get(bundle_id) {
            return existing.clone();
        }
        let ws = NSWorkspace::sharedWorkspace();
        let icon = ws
            .URLForApplicationWithBundleIdentifier(&NSString::from_str(bundle_id))
            .and_then(|url| url.path())
            .map(|path| ws.iconForFile(&path));
        cache
            .borrow_mut()
            .insert(bundle_id.to_string(), icon.clone());
        icon
    })
}

fn cached_thumbnail(path: &str) -> Option<Retained<NSImage>> {
    THUMB_CACHE.with(|cache| {
        if let Some(existing) = cache.borrow().get(path) {
            return existing.clone();
        }
        let img = NSImage::initWithContentsOfFile(NSImage::alloc(), &NSString::from_str(path));
        cache.borrow_mut().insert(path.to_string(), img.clone());
        img
    })
}

fn cached_file_icon(path: &str) -> Option<Retained<NSImage>> {
    FILE_ICON_CACHE.with(|cache| {
        if let Some(existing) = cache.borrow().get(path) {
            return existing.clone();
        }
        let ws = NSWorkspace::sharedWorkspace();
        let icon = Some(ws.iconForFile(&NSString::from_str(path)));
        cache.borrow_mut().insert(path.to_string(), icon.clone());
        icon
    })
}

fn draw_nsimage(img: &NSImage, rect: NSRect) {
    let zero = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(0.0, 0.0));
    unsafe {
        img.drawInRect_fromRect_operation_fraction_respectFlipped_hints(
            rect,
            zero,
            NSCompositingOperation::SourceOver,
            1.0,
            true,
            None,
        );
    }
}

fn draw_syntax_code(code: &str, lang: Option<CodeLanguage>, rect: NSRect, is_light: bool) {
    let snippet: String = code.chars().take(280).collect();
    let tokens = tokenize(&snippet, lang);
    let font = NSFont::monospacedSystemFontOfSize_weight(11.0, 0.0);
    let attr_str = NSMutableAttributedString::new();

    for tok in tokens {
        let Some(slice) = snippet.get(tok.start..tok.end) else {
            continue;
        };
        let (r, g, b) = token_color(tok.kind, is_light);
        let color = NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, 1.0);
        let ns_piece = NSString::from_str(slice);
        let len = ns_piece.length();
        let piece = NSMutableAttributedString::initWithString(
            NSMutableAttributedString::alloc(),
            &ns_piece,
        );
        unsafe {
            let keys = [NSFontAttributeName, NSForegroundColorAttributeName];
            let vals: [&AnyObject; 2] = [&*font, &*color];
            let attrs = NSDictionary::from_slices(&keys, &vals);
            piece.setAttributes_range(Some(&attrs), NSRange::new(0, len));
        }
        attr_str.appendAttributedString(&piece);
    }

    attr_str.drawInRect(rect);
}

/// Toggles native macOS `QLPreviewPanel` via runtime class lookup if available.
pub fn toggle_native_quick_look() {
    if let Some(cls) = AnyClass::get(c"QLPreviewPanel") {
        unsafe {
            let shared: *mut AnyObject = msg_send![cls, sharedPreviewPanel];
            if !shared.is_null() {
                let visible: bool = msg_send![shared, isVisible];
                if visible {
                    let _: () = msg_send![shared, orderOut: std::ptr::null::<AnyObject>()];
                } else {
                    let _: () =
                        msg_send![shared, makeKeyAndOrderFront: std::ptr::null::<AnyObject>()];
                }
            }
        }
    }
}

/// Closes native macOS `QLPreviewPanel` if it is currently visible.
pub fn close_native_quick_look() {
    if let Some(cls) = AnyClass::get(c"QLPreviewPanel") {
        unsafe {
            let shared: *mut AnyObject = msg_send![cls, sharedPreviewPanel];
            if !shared.is_null() {
                let visible: bool = msg_send![shared, isVisible];
                if visible {
                    let _: () = msg_send![shared, orderOut: std::ptr::null::<AnyObject>()];
                }
            }
        }
    }
}

fn register_hit(rect: CGRect, action: ChromeAction) {
    HIT_BOXES.with(|b| b.borrow_mut().push(HitBox { rect, action }));
}

fn point_in_rect(pt: NSPoint, rect: CGRect) -> bool {
    pt.x >= rect.origin.x
        && pt.x <= rect.origin.x + rect.size.width
        && pt.y >= rect.origin.y
        && pt.y <= rect.origin.y + rect.size.height
}

fn rgba_to_nscolor(rgba: [f32; 4]) -> Retained<NSColor> {
    NSColor::colorWithSRGBRed_green_blue_alpha(
        f64::from(rgba[0]),
        f64::from(rgba[1]),
        f64::from(rgba[2]),
        f64::from(rgba[3]),
    )
}

fn parse_hex_color(hex: &str) -> (f64, f64, f64, f64) {
    let h = hex.trim_start_matches('#');
    if h.len() == 6 {
        if let (Ok(r), Ok(g), Ok(b)) = (
            u8::from_str_radix(&h[0..2], 16),
            u8::from_str_radix(&h[2..4], 16),
            u8::from_str_radix(&h[4..6], 16),
        ) {
            return (
                f64::from(r) / 255.0,
                f64::from(g) / 255.0,
                f64::from(b) / 255.0,
                1.0,
            );
        }
    }
    (0.04, 0.52, 1.0, 1.0)
}

fn draw_text_styled(
    text: &str,
    rect: NSRect,
    size: f64,
    bold: bool,
    tabular: bool,
    alignment: NSTextAlignment,
    color: Retained<NSColor>,
) {
    let font = if tabular {
        NSFont::monospacedDigitSystemFontOfSize_weight(size, if bold { 0.3 } else { 0.0 })
    } else if bold {
        NSFont::boldSystemFontOfSize(size)
    } else {
        NSFont::systemFontOfSize(size)
    };
    let para = NSMutableParagraphStyle::new();
    para.setAlignment(alignment);
    para.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    let ns_str = NSString::from_str(text);
    unsafe {
        let keys = [
            NSFontAttributeName,
            NSForegroundColorAttributeName,
            NSParagraphStyleAttributeName,
        ];
        let vals: [&AnyObject; 3] = [&*font, &*color, &*para];
        let attrs = NSDictionary::from_slices(&keys, &vals);
        ns_str.drawInRect_withAttributes(rect, Some(&attrs));
    }
}

fn draw_multiline_text(text: &str, rect: NSRect, size: f64, color: Retained<NSColor>) {
    let font = NSFont::systemFontOfSize(size);
    let para = NSMutableParagraphStyle::new();
    para.setLineBreakMode(NSLineBreakMode::ByWordWrapping);
    let ns_str = NSString::from_str(text);
    unsafe {
        let keys = [
            NSFontAttributeName,
            NSForegroundColorAttributeName,
            NSParagraphStyleAttributeName,
        ];
        let vals: [&AnyObject; 3] = [&*font, &*color, &*para];
        let attrs = NSDictionary::from_slices(&keys, &vals);
        ns_str.drawInRect_withAttributes(rect, Some(&attrs));
    }
}

fn fill_rect(ctx: &CGContext, rect: CGRect, rgba: (f64, f64, f64, f64)) {
    CGContext::save_g_state(Some(ctx));
    CGContext::set_rgb_fill_color(Some(ctx), rgba.0, rgba.1, rgba.2, rgba.3);
    CGContext::fill_rect(Some(ctx), rect);
    CGContext::restore_g_state(Some(ctx));
}

fn rounded_rect_path(rect: CGRect, radius: CGFloat) -> CFRetained<CGMutablePath> {
    let r = radius
        .min(rect.size.width * 0.5)
        .min(rect.size.height * 0.5);
    let path = CGMutablePath::new();
    let min_x = rect.origin.x;
    let max_x = rect.origin.x + rect.size.width;
    let min_y = rect.origin.y;
    let max_y = rect.origin.y + rect.size.height;

    unsafe {
        CGMutablePath::move_to_point(Some(&path), std::ptr::null(), min_x + r, min_y);
        CGMutablePath::add_arc_to_point(
            Some(&path),
            std::ptr::null(),
            max_x,
            min_y,
            max_x,
            max_y,
            r,
        );
        CGMutablePath::add_arc_to_point(
            Some(&path),
            std::ptr::null(),
            max_x,
            max_y,
            min_x,
            max_y,
            r,
        );
        CGMutablePath::add_arc_to_point(
            Some(&path),
            std::ptr::null(),
            min_x,
            max_y,
            min_x,
            min_y,
            r,
        );
        CGMutablePath::add_arc_to_point(
            Some(&path),
            std::ptr::null(),
            min_x,
            min_y,
            max_x,
            min_y,
            r,
        );
    }
    CGMutablePath::close_subpath(Some(&path));
    path
}

fn fill_rounded_rect(ctx: &CGContext, rect: CGRect, radius: CGFloat, rgba: (f64, f64, f64, f64)) {
    let path = rounded_rect_path(rect, radius);
    CGContext::save_g_state(Some(ctx));
    CGContext::set_rgb_fill_color(Some(ctx), rgba.0, rgba.1, rgba.2, rgba.3);
    CGContext::add_path(Some(ctx), Some(&path));
    CGContext::fill_path(Some(ctx));
    CGContext::restore_g_state(Some(ctx));
}

fn stroke_rounded_rect(
    ctx: &CGContext,
    rect: CGRect,
    radius: CGFloat,
    rgba: (f64, f64, f64, f64),
    width: CGFloat,
) {
    let path = rounded_rect_path(rect, radius);
    CGContext::save_g_state(Some(ctx));
    CGContext::set_rgb_stroke_color(Some(ctx), rgba.0, rgba.1, rgba.2, rgba.3);
    CGContext::set_line_width(Some(ctx), width);
    CGContext::add_path(Some(ctx), Some(&path));
    CGContext::stroke_path(Some(ctx));
    CGContext::restore_g_state(Some(ctx));
}

fn parse_code_lang(name: &str) -> Option<CodeLanguage> {
    match name {
        "Rust" => Some(CodeLanguage::Rust),
        "TypeScript" => Some(CodeLanguage::TypeScript),
        "JavaScript" => Some(CodeLanguage::JavaScript),
        "Python" => Some(CodeLanguage::Python),
        "Go" => Some(CodeLanguage::Go),
        "SQL" => Some(CodeLanguage::Sql),
        "JSON" => Some(CodeLanguage::Json),
        "Shell" => Some(CodeLanguage::Shell),
        "Swift" => Some(CodeLanguage::Swift),
        "HTML" => Some(CodeLanguage::Html),
        "CSS" => Some(CodeLanguage::Css),
        _ => None,
    }
}

fn token_color(kind: TokenKind, is_light: bool) -> (f64, f64, f64) {
    if is_light {
        match kind {
            TokenKind::Keyword => (0.55, 0.22, 0.82),
            TokenKind::String => (0.08, 0.52, 0.28),
            TokenKind::Number => (0.76, 0.36, 0.06),
            TokenKind::Comment => (0.45, 0.49, 0.56),
            TokenKind::Type => (0.08, 0.44, 0.72),
            TokenKind::Function => (0.14, 0.38, 0.85),
            _ => (0.12, 0.14, 0.18),
        }
    } else {
        match kind {
            TokenKind::Keyword => (0.78, 0.56, 0.98),
            TokenKind::String => (0.52, 0.88, 0.64),
            TokenKind::Number => (0.98, 0.74, 0.42),
            TokenKind::Comment => (0.56, 0.60, 0.68),
            TokenKind::Type => (0.48, 0.82, 0.96),
            TokenKind::Function => (0.55, 0.76, 1.0),
            _ => (0.92, 0.94, 0.97),
        }
    }
}
