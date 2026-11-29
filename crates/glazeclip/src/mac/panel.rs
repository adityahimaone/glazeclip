//! Non-activating 4-edge Liquid Glass `GlazePanel` (`NSPanel`), adaptive unified chrome bar,
//! spring slide-in animation, and tactile Core Graphics + AppKit card renderer.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ptr::NonNull;
use std::time::Instant;

use block2::RcBlock;
use glaze_core::classify::CodeLanguage;
use glaze_core::glass::{accent_for_kind, contrast_ratio};
use glaze_core::highlight::{tokenize, TokenKind};
use glaze_core::model::{ClipKind, Rgba};
use glaze_core::theme::{
    format_byte_size, format_relative_time, PanelEdge, PanelFrameMode, ShelfDensity, ThemePalette,
};
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, ProtocolObject};
use objc2::{define_class, msg_send, sel, AnyThread, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSAttributedStringNSStringDrawing, NSBackingStoreType, NSColor, NSCompositingOperation,
    NSControlTextEditingDelegate, NSEvent, NSEventModifierFlags, NSFloatingWindowLevel, NSFont,
    NSFontAttributeName, NSForegroundColorAttributeName, NSGraphicsContext, NSImage, NSMenu,
    NSMenuItem, NSPanel, NSScreen, NSStringDrawing, NSTextField, NSTextFieldDelegate,
    NSTrackingArea, NSTrackingAreaOptions, NSView, NSWindowCollectionBehavior, NSWindowStyleMask,
    NSWorkspace,
};
use objc2_core_foundation::{CFRetained, CGFloat, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGContext, CGMutablePath};
use objc2_foundation::{
    NSDictionary, NSMutableAttributedString, NSNotification, NSObject, NSObjectProtocol, NSPoint,
    NSRange, NSRect, NSSize, NSString, NSTimer,
};

use crate::controller::{ActiveTab, AppController};
use crate::mac::glass::{
    create_themed_glass_view, system_is_dark, system_reduce_motion, system_reduce_transparency,
};
use crate::mac::settings_window::{open_settings_window, refresh_settings_window};

pub const PANEL_WIDTH: f64 = 720.0;
pub const PANEL_HEIGHT: f64 = 296.0;
const CHROME_H_HORIZ: CGFloat = 44.0;
const CHROME_H_VERT: CGFloat = 76.0;
const CARD_GAP: CGFloat = 12.0;
const CARD_PADDING: CGFloat = 12.0;
const BANNER_HEIGHT: CGFloat = 44.0;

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
    OpenSettings,
    SaveSecretToVault,
    ToggleCardPin(usize),
    CleanCardUrl(usize),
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
    static HOVER_CARD_IDX: Cell<Option<usize>> = const { Cell::new(None) };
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

/// Computes the exact 4-edge panel `NSRect` on the active screen's `visibleFrame()`.
pub fn compute_panel_frame(
    mtm: MainThreadMarker,
    edge: PanelEdge,
    frame_mode: PanelFrameMode,
    density: ShelfDensity,
) -> NSRect {
    let vis = NSScreen::mainScreen(mtm)
        .map(|s| s.visibleFrame())
        .unwrap_or_else(|| NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(1440.0, 900.0)));
    let margin = f64::from(frame_mode.margin());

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

/// Legacy default bottom strip frame helper used by `create_panel_layout_smoke_test`.
pub fn default_bottom_strip_frame(mtm: MainThreadMarker) -> NSRect {
    compute_panel_frame(
        mtm,
        PanelEdge::Bottom,
        PanelFrameMode::FloatingDeck,
        ShelfDensity::Comfortable,
    )
}

/// Applies the current theme, appearance, edge geometry, and search field layout live.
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
            ctrl.settings.frame_mode,
            ctrl.settings.density,
            ctrl.search_expanded || !ctrl.search_query.is_empty(),
        )
    });

    let Some((palette, edge, frame_mode, density, show_search)) = params else {
        return;
    };

    let target_frame = compute_panel_frame(mtm, edge, frame_mode, density);
    let content_rect = NSRect::new(
        NSPoint::new(0.0, 0.0),
        NSSize::new(target_frame.size.width, target_frame.size.height),
    );

    PANEL_UI.with(|slot| {
        if let Some(ui) = slot.borrow_mut().as_mut() {
            ui.panel.setFrame_display(target_frame, true);
            let (new_glass, _kind) = create_themed_glass_view(mtm, content_rect, &palette);

            // Re-parent strip_view and search_field into the new themed glass view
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
        // Placed in the top chrome bar to the left of the right-cluster pills
        let w = 220.0f64.min((size.width * 0.30).max(140.0));
        let x = (size.width - w - 186.0).max(260.0);
        // NSView default (non-flipped) coordinates inside glass_view: top is size.height
        NSRect::new(NSPoint::new(x, size.height - 34.0), NSSize::new(w, 24.0))
    } else {
        // Row 2 of the 76pt vertical chrome bar
        NSRect::new(
            NSPoint::new(12.0, size.height - 68.0),
            NSSize::new((size.width - 24.0).max(120.0), 24.0),
        )
    }
}

/// Shows the non-activating Liquid Glass panel with a 140ms spring slide-in (or instant if Reduce Motion).
pub fn show_panel() {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let (edge, frame_mode, density, reduce_motion) = with_controller(|ctrl| {
        ctrl.panel_visible = true;
        let _ = ctrl.refresh_visible_clips();
        (
            ctrl.settings.panel_edge,
            ctrl.settings.frame_mode,
            ctrl.settings.density,
            ctrl.reduce_motion || system_reduce_motion(),
        )
    })
    .unwrap_or((
        PanelEdge::Bottom,
        PanelFrameMode::FloatingDeck,
        ShelfDensity::Comfortable,
        false,
    ));

    apply_theme_and_layout();
    let target = compute_panel_frame(mtm, edge, frame_mode, density);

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

    // Cancel any previous slide timer
    SLIDE_TIMER.with(|slot| {
        if let Some(old) = slot.borrow_mut().take() {
            old.invalidate();
        }
    });

    let start_time = Instant::now();
    let block = RcBlock::new(move |timer: NonNull<NSTimer>| {
        let elapsed = start_time.elapsed().as_secs_f64();
        let raw_t = (elapsed / 0.14).clamp(0.0, 1.0);
        // Smooth ease-out cubic spring curve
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

/// Expands and focuses the search bar.
pub fn expand_and_focus_search() {
    with_controller(|ctrl| {
        ctrl.search_expanded = true;
    });
    PANEL_UI.with(|slot| {
        if let Some(ui) = slot.borrow().as_ref() {
            ui.search_field.setHidden(false);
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

/// Handles keyboard shortcuts intercepted by the local event monitor.
pub fn handle_panel_key_event(event: &NSEvent) -> bool {
    if !is_panel_visible() {
        return false;
    }

    let key_code = event.keyCode();
    let mods = event.modifierFlags();
    let cmd = mods.contains(NSEventModifierFlags::Command);
    let shift = mods.contains(NSEventModifierFlags::Shift);

    match key_code {
        // ⌘, (43) -> Open Settings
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
        // ⌘F (3) -> Expand & focus search
        3 if cmd => {
            expand_and_focus_search();
            true
        }
        // ⌫ Backspace (51) when search empty -> delete selected clip
        51 if !search_field_has_text() => {
            with_controller(|ctrl| {
                let _ = ctrl.delete_selected();
            });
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
                let ok = ctrl.paste_selected(shift, backend.as_ref()).is_ok();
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
        // Space (49) -> Quick Look when search empty
        49 if !search_field_has_text() => {
            with_controller(|ctrl| ctrl.toggle_quick_look());
            toggle_native_quick_look();
            refresh_strip();
            true
        }
        // Left (123) / Up (126) -> previous card
        123 | 126 if !search_field_has_text() => {
            with_controller(|ctrl| ctrl.select_prev());
            refresh_strip();
            true
        }
        // Right (124) / Down (125) -> next card
        124 | 125 if !search_field_has_text() => {
            with_controller(|ctrl| ctrl.select_next());
            refresh_strip();
            true
        }
        // ⌘⇧V (9) -> hide panel
        9 if cmd && shift => {
            hide_panel();
            true
        }
        // ⌘Z (6) -> undo delete when search empty
        6 if cmd && !search_field_has_text() => {
            with_controller(|ctrl| {
                let _ = ctrl.undo_delete();
            });
            refresh_strip();
            true
        }
        // ⌘1..9 -> switch History / Pinboards
        18..=26 if cmd => {
            let idx = (key_code - 17) as usize;
            with_controller(|ctrl| {
                if idx == 1 {
                    let _ = ctrl.set_tab(ActiveTab::History);
                } else {
                    let _ = ctrl.select_collection_index(idx - 1);
                }
            });
            SCROLL_OFFSET.set(0.0);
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
    /// Target for right-click `NSMenu` context menu actions on clipboard cards.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "GlazeCardContextMenuTarget"]
    struct CardContextMenuTarget;

    unsafe impl NSObjectProtocol for CardContextMenuTarget {}

    impl CardContextMenuTarget {
        #[unsafe(method(ctxPaste:))]
        fn ctx_paste(&self, _sender: Option<&AnyObject>) {
            paste_context_card(false);
        }

        #[unsafe(method(ctxPastePlain:))]
        fn ctx_paste_plain(&self, _sender: Option<&AnyObject>) {
            paste_context_card(true);
        }

        #[unsafe(method(ctxTogglePin:))]
        fn ctx_toggle_pin(&self, _sender: Option<&AnyObject>) {
            if let Some(idx) = CONTEXT_CARD_IDX.get() {
                with_controller(|ctrl| {
                    ctrl.selected_index = idx;
                    let _ = ctrl.toggle_pin();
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
                    if let (Some(col), Some(clip)) = (
                        ctrl.collections.get(col_idx).cloned(),
                        ctrl.visible_clips.get(card_idx).cloned(),
                    ) {
                        let _ = ctrl.add_to_collection(&col.collection.id, &clip.clip.id);
                    }
                });
                refresh_strip();
            }
        }

        #[unsafe(method(ctxStripUrl:))]
        fn ctx_strip_url(&self, _sender: Option<&AnyObject>) {
            if let Some(idx) = CONTEXT_CARD_IDX.get() {
                with_controller(|ctrl| {
                    ctrl.selected_index = idx;
                    let _ = ctrl.strip_selected_url();
                });
                refresh_strip();
            }
        }

        #[unsafe(method(ctxSaveVault:))]
        fn ctx_save_vault(&self, _sender: Option<&AnyObject>) {
            with_controller(|ctrl| {
                let _ = ctrl.save_ephemeral_secret_to_vault();
            });
            refresh_strip();
        }

        #[unsafe(method(ctxDelete:))]
        fn ctx_delete(&self, _sender: Option<&AnyObject>) {
            if let Some(idx) = CONTEXT_CARD_IDX.get() {
                with_controller(|ctrl| {
                    ctrl.selected_index = idx;
                    let _ = ctrl.delete_selected();
                });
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

fn paste_context_card(force_plain: bool) {
    let Some(idx) = CONTEXT_CARD_IDX.get() else {
        return;
    };
    let backend = glaze_clipboard::native_backend();
    let should_hide = with_controller(|ctrl| {
        ctrl.selected_index = idx;
        let shift = force_plain ^ ctrl.always_plain_text;
        let ok = ctrl.paste_selected(shift, backend.as_ref()).is_ok();
        ok && ctrl.should_hide_after_paste()
    })
    .unwrap_or(false);
    if should_hide {
        hide_panel();
    } else {
        refresh_strip();
    }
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

        #[unsafe(method(cancelOperation:))]
        fn cancel_operation(&self, _sender: Option<&AnyObject>) {
            hide_panel();
        }
    }
);

impl GlazePanel {
    /// Creates the default panel (used by smoke tests).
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

        panel.setLevel(NSFloatingWindowLevel);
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
        let palette = ThemePalette::resolve(
            glaze_core::theme::GlazeTheme::LiquidGlaze,
            if dark_mode {
                glaze_core::theme::ColorMode::Dark
            } else {
                glaze_core::theme::ColorMode::Light
            },
            glaze_core::theme::AccentPreset::Cyan,
            dark_mode,
            system_reduce_transparency(),
            PanelFrameMode::FloatingDeck,
        );
        let (glass_view, _kind) = create_themed_glass_view(mtm, content_rect, &palette);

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
            if HOVER_CARD_IDX.get().is_some() {
                HOVER_CARD_IDX.set(None);
                self.setNeedsDisplay(true);
            }
        }

        #[unsafe(method(scrollWheel:))]
        fn scroll_wheel(&self, event: &NSEvent) {
            let is_horiz = with_controller(|c| c.settings.panel_edge.is_horizontal()).unwrap_or(true);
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
        let hovered = HIT_BOXES.with(|boxes| {
            for b in boxes.borrow().iter().rev() {
                if point_in_rect(pt, b.rect) {
                    if let ChromeAction::SelectAndPasteCard(idx) = b.action {
                        return Some(idx);
                    }
                }
            }
            None
        });
        if hovered != HOVER_CARD_IDX.get() {
            HOVER_CARD_IDX.set(hovered);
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
            ChromeAction::OpenSettings => {
                open_settings_window();
            }
            ChromeAction::SaveSecretToVault => {
                with_controller(|ctrl| {
                    let _ = ctrl.save_ephemeral_secret_to_vault();
                });
                self.setNeedsDisplay(true);
            }
            ChromeAction::ToggleCardPin(idx) => {
                with_controller(|ctrl| {
                    ctrl.selected_index = idx;
                    let _ = ctrl.toggle_pin();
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
            ChromeAction::SelectAndPasteCard(idx) => {
                let backend = glaze_clipboard::native_backend();
                let should_hide = with_controller(|ctrl| {
                    if idx < ctrl.visible_clips.len() {
                        ctrl.selected_index = idx;
                        let ok = ctrl.paste_selected(shift, backend.as_ref()).is_ok();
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
                    if let ChromeAction::SelectAndPasteCard(idx) = b.action {
                        return Some(idx);
                    }
                }
            }
            None
        });

        let Some(idx) = card_idx else {
            return;
        };
        CONTEXT_CARD_IDX.set(Some(idx));

        let info = with_controller(|ctrl| {
            ctrl.selected_index = idx;
            let clip = ctrl.visible_clips.get(idx)?;
            let collections: Vec<String> = ctrl
                .collections
                .iter()
                .map(|c| c.collection.name.clone())
                .collect();
            Some((
                clip.clip.pinned,
                clip.clip.kind == ClipKind::Link,
                collections,
            ))
        })
        .flatten();

        let Some((is_pinned, is_link, collections)) = info else {
            return;
        };

        PANEL_UI.with(|slot| {
            let binding = slot.borrow();
            let Some(ui) = binding.as_ref() else {
                return;
            };
            let target = &ui._ctx_target;
            let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("Card"));

            let add_item = |title: &str, action: objc2::runtime::Sel| {
                let item = unsafe {
                    NSMenuItem::initWithTitle_action_keyEquivalent(
                        NSMenuItem::alloc(mtm),
                        &NSString::from_str(title),
                        Some(action),
                        &NSString::from_str(""),
                    )
                };
                unsafe { item.setTarget(Some(target)) };
                menu.addItem(&item);
            };

            add_item("Paste", sel!(ctxPaste:));
            add_item("Paste as Plain Text", sel!(ctxPastePlain:));
            menu.addItem(&NSMenuItem::separatorItem(mtm));
            add_item(if is_pinned { "Unpin" } else { "Pin" }, sel!(ctxTogglePin:));

            if !collections.is_empty() {
                let pb_parent = unsafe {
                    NSMenuItem::initWithTitle_action_keyEquivalent(
                        NSMenuItem::alloc(mtm),
                        &NSString::from_str("Add to Pinboard"),
                        None,
                        &NSString::from_str(""),
                    )
                };
                let sub =
                    NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("Pinboards"));
                for (ci, name) in collections.iter().enumerate() {
                    let sub_item = unsafe {
                        NSMenuItem::initWithTitle_action_keyEquivalent(
                            NSMenuItem::alloc(mtm),
                            &NSString::from_str(name),
                            Some(sel!(ctxAddToPinboard:)),
                            &NSString::from_str(""),
                        )
                    };
                    sub_item.setTag(ci as isize);
                    unsafe { sub_item.setTarget(Some(target)) };
                    sub.addItem(&sub_item);
                }
                pb_parent.setSubmenu(Some(&sub));
                menu.addItem(&pb_parent);
            }

            if is_link {
                add_item("Strip Tracking URL", sel!(ctxStripUrl:));
            }
            add_item("Save to Vault", sel!(ctxSaveVault:));
            menu.addItem(&NSMenuItem::separatorItem(mtm));
            add_item("Delete", sel!(ctxDelete:));

            NSMenu::popUpContextMenu_withEvent_forView(&menu, event, self);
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

            // Top specular highlight rim
            let spec = palette.specular_rim.to_f32_array();
            fill_rect(
                &cg_ctx,
                CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(bounds.size.width, 1.0)),
                (
                    f64::from(spec[0]),
                    f64::from(spec[1]),
                    f64::from(spec[2]),
                    f64::from(spec[3]),
                ),
            );

            // 1. Adaptive Unified Chrome Bar
            paint_chrome_bar(&cg_ctx, ctrl, &palette, bounds.size.width, is_horiz);

            let mut content_top = chrome_h + 6.0;

            // 2. Secret Guard top banner
            if let Some(ref secret) = ctrl.ephemeral_secret {
                let banner_rect = CGRect::new(
                    CGPoint::new(14.0, content_top),
                    CGSize::new(bounds.size.width - 28.0, BANNER_HEIGHT),
                );
                fill_rounded_rect(&cg_ctx, banner_rect, 10.0, (0.95, 0.28, 0.25, 0.22));
                stroke_rounded_rect(&cg_ctx, banner_rect, 10.0, (0.95, 0.35, 0.30, 0.7), 1.0);
                let label = format!(
                    "Secret Guard ({:?}) · {} — Click to Save to Vault",
                    secret.kind, secret.masked_preview
                );
                draw_text(
                    &label,
                    NSRect::new(
                        NSPoint::new(26.0, content_top + 13.0),
                        NSSize::new(bounds.size.width - 52.0, 18.0),
                    ),
                    12.5,
                    true,
                    rgba_to_nscolor(palette.text_primary.to_f32_array()),
                );
                register_hit(banner_rect, ChromeAction::SaveSecretToVault);
                content_top += BANNER_HEIGHT + 10.0;
            }

            // 3. Empty state
            if ctrl.visible_clips.is_empty() {
                let msg = if ctrl.active_tab == ActiveTab::Vault {
                    if ctrl.vault_session.is_locked() {
                        "Vault is locked — unlock in Settings to view encrypted secrets"
                    } else {
                        "Vault is empty"
                    }
                } else if ctrl.search_query.is_empty() {
                    "No clips yet — copy anything (⌘C) and press ⌘⇧V"
                } else {
                    "No clips match your search"
                };
                draw_text(
                    msg,
                    NSRect::new(
                        NSPoint::new(20.0, content_top + 40.0),
                        NSSize::new(bounds.size.width - 40.0, 24.0),
                    ),
                    13.5,
                    false,
                    rgba_to_nscolor(palette.text_muted.to_f32_array()),
                );
                return;
            }

            // 4. Tactile Cards (Horizontal strip OR Vertical stack)
            let now_ms = AppController::now_ms();
            let scroll = SCROLL_OFFSET.get();
            let hovered = HOVER_CARD_IDX.get();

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
                        hovered == Some(idx),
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
                        hovered == Some(idx),
                        &palette,
                        now_ms,
                    );
                    y += ch + CARD_GAP;
                }
            }
        });
    }
}

fn paint_chrome_bar(
    ctx: &CGContext,
    ctrl: &AppController,
    palette: &ThemePalette,
    width: f64,
    is_horiz: bool,
) {
    let mut lx = 14.0;
    let ly = 8.0;

    // Left cluster: History, ★ Favorites, Pinboards, +, 🔒 Vault
    let tabs: Vec<(String, ActiveTab, Option<&str>)> = {
        let mut v = vec![
            ("History".to_string(), ActiveTab::History, None),
            ("★ Favorites".to_string(), ActiveTab::Favorites, None),
        ];
        for col in ctrl.collections.iter().take(4) {
            v.push((
                col.collection.name.clone(),
                ActiveTab::Collection(col.collection.id.clone()),
                col.collection.color_hex.as_deref(),
            ));
        }
        v
    };

    for (label, tab, dot_hex) in tabs {
        let w = (label.len() as f64 * 7.2 + if dot_hex.is_some() { 30.0 } else { 20.0 })
            .clamp(54.0, 120.0);
        if lx + w > width - 190.0 && is_horiz {
            break;
        }
        let r = CGRect::new(CGPoint::new(lx, ly), CGSize::new(w, 26.0));
        let active = ctrl.active_tab == tab;
        draw_chrome_pill(ctx, r, &label, active, dot_hex, palette);
        register_hit(r, ChromeAction::SelectTab(tab));
        lx += w + 6.0;
    }

    // + New Pinboard pill
    let plus_r = CGRect::new(CGPoint::new(lx, ly), CGSize::new(26.0, 26.0));
    draw_chrome_pill(ctx, plus_r, "+", false, None, palette);
    register_hit(plus_r, ChromeAction::CreatePinboard);
    lx += 32.0;

    // 🔒 Vault pill
    let vault_r = CGRect::new(CGPoint::new(lx, ly), CGSize::new(66.0, 26.0));
    if lx + 66.0 < width - 160.0 || !is_horiz {
        draw_chrome_pill(
            ctx,
            vault_r,
            "🔒 Vault",
            ctrl.active_tab == ActiveTab::Vault,
            None,
            palette,
        );
        register_hit(vault_r, ChromeAction::SelectTab(ActiveTab::Vault));
    }

    // Right cluster: 🔍 Search, Filter, 📌 Pin, ✥ Edge, ⚙️ Settings
    let ry = if is_horiz { 8.0 } else { 42.0 };
    let mut rx = width - 14.0;

    // ⚙️ Settings
    rx -= 28.0;
    let set_r = CGRect::new(CGPoint::new(rx, ry), CGSize::new(28.0, 26.0));
    draw_chrome_pill(ctx, set_r, "⚙", false, None, palette);
    register_hit(set_r, ChromeAction::OpenSettings);

    // ✥ Edge switcher
    rx -= 34.0;
    let edge_r = CGRect::new(CGPoint::new(rx, ry), CGSize::new(28.0, 26.0));
    draw_chrome_pill(ctx, edge_r, "✥", false, None, palette);
    register_hit(edge_r, ChromeAction::CycleEdge);

    // 📌 Pin toggle
    rx -= 34.0;
    let pin_r = CGRect::new(CGPoint::new(rx, ry), CGSize::new(28.0, 26.0));
    draw_chrome_pill(ctx, pin_r, "📌", ctrl.settings.panel_pinned, None, palette);
    register_hit(pin_r, ChromeAction::TogglePin);

    // Filter pill
    let filter_label = match ctrl.filter.kind {
        None => "All",
        Some(k) => k.as_str(),
    };
    let fw = (filter_label.len() as f64 * 7.5 + 18.0).max(40.0);
    rx -= fw + 6.0;
    let filt_r = CGRect::new(CGPoint::new(rx, ry), CGSize::new(fw, 26.0));
    draw_chrome_pill(
        ctx,
        filt_r,
        filter_label,
        ctrl.filter.kind.is_some(),
        None,
        palette,
    );
    register_hit(filt_r, ChromeAction::CycleFilter);

    // 🔍 Search toggle
    rx -= 34.0;
    let srch_r = CGRect::new(CGPoint::new(rx, ry), CGSize::new(28.0, 26.0));
    draw_chrome_pill(
        ctx,
        srch_r,
        "🔍",
        ctrl.search_expanded || !ctrl.search_query.is_empty(),
        None,
        palette,
    );
    register_hit(srch_r, ChromeAction::ToggleSearch);
}

fn draw_chrome_pill(
    ctx: &CGContext,
    rect: CGRect,
    label: &str,
    active: bool,
    dot_hex: Option<&str>,
    palette: &ThemePalette,
) {
    let accent = palette.accent.to_f32_array();
    let pill = if active {
        [accent[0], accent[1], accent[2], 0.28]
    } else {
        palette.chrome_pill_bg.to_f32_array()
    };
    fill_rounded_rect(
        ctx,
        rect,
        8.0,
        (
            f64::from(pill[0]),
            f64::from(pill[1]),
            f64::from(pill[2]),
            f64::from(pill[3]),
        ),
    );
    if active {
        stroke_rounded_rect(
            ctx,
            rect,
            8.0,
            (
                f64::from(accent[0]),
                f64::from(accent[1]),
                f64::from(accent[2]),
                0.85,
            ),
            1.0,
        );
    }

    let mut tx = rect.origin.x + 8.0;
    if let Some(hex) = dot_hex {
        let dot = parse_hex_color(hex);
        fill_rounded_rect(
            ctx,
            CGRect::new(
                CGPoint::new(rect.origin.x + 8.0, rect.origin.y + 9.0),
                CGSize::new(8.0, 8.0),
            ),
            4.0,
            dot,
        );
        tx += 12.0;
    }

    draw_text(
        label,
        NSRect::new(
            NSPoint::new(tx, rect.origin.y + 5.0),
            NSSize::new(
                (rect.size.width - (tx - rect.origin.x) - 4.0).max(16.0),
                16.0,
            ),
        ),
        11.5,
        active,
        rgba_to_nscolor(palette.text_primary.to_f32_array()),
    );
}

#[allow(clippy::too_many_arguments)]
fn paint_card(
    ctx: &CGContext,
    rect: CGRect,
    idx: usize,
    stored: &glaze_storage::StoredClip,
    is_selected: bool,
    is_hovered: bool,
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
        palette.accent.to_f32_array()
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
            if is_selected {
                0.95
            } else {
                f64::from(border[3])
            },
        ),
        if is_selected { 1.8 } else { 1.0 },
    );

    // Top specular highlight line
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
            f64::from(spec[3]) * 0.7,
        ),
    );

    // Register base card hit box first (so pin/clean buttons on top win hit-testing)
    register_hit(rect, ChromeAction::SelectAndPasteCard(idx));

    let text_primary = rgba_to_nscolor(palette.text_primary.to_f32_array());
    let text_secondary = rgba_to_nscolor(palette.text_secondary.to_f32_array());
    let text_muted = rgba_to_nscolor(palette.text_muted.to_f32_array());

    // Header row: 18x18 source app icon + app name + relative time + clickable ★ pin
    let hx = rect.origin.x + CARD_PADDING;
    let hy = rect.origin.y + 10.0;
    let mut title_x = hx;

    if let Some(ref bundle_id) = stored.clip.source_bundle_id {
        if let Some(icon) = cached_app_icon(bundle_id) {
            draw_nsimage(
                &icon,
                NSRect::new(NSPoint::new(hx, hy), NSSize::new(18.0, 18.0)),
            );
            title_x += 23.0;
        }
    }

    let app_name = stored
        .clip
        .source_app
        .as_deref()
        .unwrap_or(stored.clip.kind.as_str());
    draw_text(
        app_name,
        NSRect::new(
            NSPoint::new(title_x, hy + 1.0),
            NSSize::new(
                (rect.size.width - (title_x - rect.origin.x) - 82.0).max(40.0),
                16.0,
            ),
        ),
        11.5,
        true,
        text_secondary.clone(),
    );

    // Top-right relative timestamp
    let rel_time = format_relative_time(stored.clip.created_at_ms, now_ms);
    draw_text(
        &rel_time,
        NSRect::new(
            NSPoint::new(rect.origin.x + rect.size.width - 78.0, hy + 1.0),
            NSSize::new(50.0, 16.0),
        ),
        10.5,
        false,
        text_muted.clone(),
    );

    // Clickable ★ pin button
    let pin_rect = CGRect::new(
        CGPoint::new(rect.origin.x + rect.size.width - 26.0, hy - 1.0),
        CGSize::new(20.0, 20.0),
    );
    let star_color = if stored.clip.pinned {
        rgba_to_nscolor(palette.accent.to_f32_array())
    } else {
        text_muted.clone()
    };
    draw_text(
        if stored.clip.pinned { "★" } else { "☆" },
        NSRect::new(
            NSPoint::new(pin_rect.origin.x + 3.0, pin_rect.origin.y + 1.0),
            NSSize::new(16.0, 16.0),
        ),
        12.5,
        stored.clip.pinned,
        star_color,
    );
    register_hit(pin_rect, ChromeAction::ToggleCardPin(idx));

    // Body area
    let body_y = hy + 24.0;
    let body_h = (rect.size.height - 62.0).max(40.0);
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
                draw_text(
                    &stored.clip.preview,
                    NSRect::new(NSPoint::new(hx, body_y), NSSize::new(body_w, body_h)),
                    12.0,
                    false,
                    text_primary.clone(),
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
                draw_text(
                    &stored.clip.preview,
                    NSRect::new(NSPoint::new(hx, body_y), NSSize::new(body_w, body_h)),
                    11.5,
                    false,
                    text_primary.clone(),
                );
            }
        }
        ClipKind::Color => {
            if let Some(rgba) = stored.clip.color_rgba {
                let c = rgba.to_f32_array();
                let swatch = CGRect::new(
                    CGPoint::new(hx, body_y),
                    CGSize::new(body_w, (body_h - 24.0).max(36.0)),
                );
                fill_rounded_rect(
                    ctx,
                    swatch,
                    inner_r,
                    (f64::from(c[0]), f64::from(c[1]), f64::from(c[2]), 1.0),
                );
                // WCAG contrast badge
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
                let badge_text_color = if ratio_white >= ratio_black {
                    NSColor::whiteColor()
                } else {
                    NSColor::blackColor()
                };
                draw_text(
                    badge,
                    NSRect::new(
                        NSPoint::new(swatch.origin.x + 8.0, swatch.origin.y + 6.0),
                        NSSize::new(64.0, 16.0),
                    ),
                    10.5,
                    true,
                    badge_text_color,
                );
            }
            let hex = stored
                .clip
                .color_hex
                .as_deref()
                .unwrap_or(&stored.clip.preview);
            draw_text(
                hex,
                NSRect::new(
                    NSPoint::new(hx, body_y + (body_h - 20.0).max(38.0)),
                    NSSize::new(body_w, 18.0),
                ),
                12.5,
                true,
                text_primary.clone(),
            );
        }
        ClipKind::Link => {
            let domain = stored.clip.domain.as_deref().unwrap_or("Link");
            draw_text(
                domain,
                NSRect::new(NSPoint::new(hx, body_y), NSSize::new(body_w - 68.0, 18.0)),
                12.5,
                true,
                rgba_to_nscolor(palette.accent.to_f32_array()),
            );
            // Clickable Clean URL badge
            let clean_rect = CGRect::new(
                CGPoint::new(hx + body_w - 64.0, body_y - 1.0),
                CGSize::new(64.0, 18.0),
            );
            let acc = palette.accent.to_f32_array();
            fill_rounded_rect(
                ctx,
                clean_rect,
                5.0,
                (f64::from(acc[0]), f64::from(acc[1]), f64::from(acc[2]), 0.2),
            );
            draw_text(
                "Clean URL",
                NSRect::new(
                    NSPoint::new(clean_rect.origin.x + 6.0, clean_rect.origin.y + 2.0),
                    NSSize::new(56.0, 14.0),
                ),
                9.5,
                true,
                rgba_to_nscolor(acc),
            );
            register_hit(clean_rect, ChromeAction::CleanCardUrl(idx));

            draw_text(
                &stored.clip.preview,
                NSRect::new(
                    NSPoint::new(hx, body_y + 22.0),
                    NSSize::new(body_w, (body_h - 22.0).max(24.0)),
                ),
                11.5,
                false,
                text_primary.clone(),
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
            draw_text(
                &stored.clip.preview,
                NSRect::new(
                    NSPoint::new(hx + 40.0, body_y + 4.0),
                    NSSize::new((body_w - 40.0).max(40.0), body_h - 4.0),
                ),
                12.0,
                false,
                text_primary.clone(),
            );
        }
        ClipKind::Text => {
            draw_text(
                &stored.clip.preview,
                NSRect::new(NSPoint::new(hx, body_y), NSSize::new(body_w, body_h)),
                12.5,
                false,
                text_primary.clone(),
            );
        }
    }

    // Footer: kind badge + tabular metrics
    let footer_y = rect.origin.y + rect.size.height - 22.0;
    let kind_accent = accent_for_kind(stored.clip.kind).to_f32_array();
    fill_rounded_rect(
        ctx,
        CGRect::new(CGPoint::new(hx, footer_y + 4.0), CGSize::new(6.0, 6.0)),
        3.0,
        (
            f64::from(kind_accent[0]),
            f64::from(kind_accent[1]),
            f64::from(kind_accent[2]),
            1.0,
        ),
    );
    let metrics = format_card_metrics(stored);
    draw_text(
        &metrics,
        NSRect::new(
            NSPoint::new(hx + 12.0, footer_y),
            NSSize::new(body_w - 12.0, 15.0),
        ),
        10.5,
        false,
        text_muted,
    );
}

fn format_card_metrics(stored: &glaze_storage::StoredClip) -> String {
    match stored.clip.kind {
        ClipKind::Image => {
            if let (Some(w), Some(h)) = (stored.clip.image_width, stored.clip.image_height) {
                format!(
                    "Image · {w} × {h} · {}",
                    format_byte_size(stored.clip.byte_size)
                )
            } else {
                format!("Image · {}", format_byte_size(stored.clip.byte_size))
            }
        }
        ClipKind::Code => {
            let lang = stored.clip.language.as_deref().unwrap_or("Code");
            let lines = stored
                .clip
                .text_content
                .as_deref()
                .map(|t| t.lines().count())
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
            format!("Text · {chars} chars")
        }
        ClipKind::Link => format!("Link · {}", format_byte_size(stored.clip.byte_size)),
        ClipKind::Color => "Color".to_string(),
        ClipKind::File => format!("{} file(s)", stored.clip.file_paths.len().max(1)),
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
    (0.02, 0.71, 0.83, 1.0)
}

fn draw_text(text: &str, rect: NSRect, size: f64, bold: bool, color: Retained<NSColor>) {
    let font = if bold {
        NSFont::boldSystemFontOfSize(size)
    } else {
        NSFont::systemFontOfSize(size)
    };
    let ns_str = NSString::from_str(text);
    unsafe {
        let keys = [NSFontAttributeName, NSForegroundColorAttributeName];
        let vals: [&AnyObject; 2] = [&*font, &*color];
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
