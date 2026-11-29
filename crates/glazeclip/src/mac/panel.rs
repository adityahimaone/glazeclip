//! Non-activating `GlazePanel` (`NSPanel` subclass), native `NSTextField` search bar,
//! and virtualized Core Graphics + AppKit text `CardStripView` rendering all 6 clip card types
//! plus the Secret Guard top banner card.

use std::cell::{Cell, RefCell};

use glaze_core::classify::CodeLanguage;
use glaze_core::glass::accent_for_kind;
use glaze_core::highlight::{tokenize, TokenKind};
use glaze_core::model::ClipKind;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, ProtocolObject};
use objc2::{define_class, msg_send, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSBackingStoreType, NSColor, NSControlTextEditingDelegate, NSEvent, NSEventModifierFlags,
    NSFloatingWindowLevel, NSFont, NSFontAttributeName, NSForegroundColorAttributeName,
    NSGraphicsContext, NSPanel, NSScreen, NSStringDrawing, NSTextField, NSTextFieldDelegate,
    NSView, NSWindowCollectionBehavior, NSWindowStyleMask,
};
use objc2_core_foundation::{CFRetained, CGFloat, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGContext, CGMutablePath};
use objc2_foundation::{
    NSDictionary, NSNotification, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString,
};

use crate::controller::AppController;
use crate::mac::glass::{create_glass_view, system_reduce_transparency};

pub const PANEL_WIDTH: f64 = 720.0;
pub const PANEL_HEIGHT: f64 = 480.0;
const CARD_WIDTH: CGFloat = 216.0;
const CARD_HEIGHT: CGFloat = 176.0;
const CARD_GAP: CGFloat = 12.0;
const CARD_PADDING: CGFloat = 14.0;
const BANNER_HEIGHT: CGFloat = 52.0;

struct PanelUiHandles {
    panel: Retained<GlazePanel>,
    search_field: Retained<NSTextField>,
    strip_view: Retained<CardStripView>,
    _search_delegate: Retained<SearchFieldDelegate>,
}

thread_local! {
    static SHARED_CTRL: RefCell<Option<AppController>> = const { RefCell::new(None) };
    static PANEL_UI: RefCell<Option<PanelUiHandles>> = const { RefCell::new(None) };
    static SCROLL_X: Cell<f64> = const { Cell::new(0.0) };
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

/// Registers the live panel UI handles on the main thread so menu items, global hotkeys,
/// click-outside monitors, and Esc handlers can show, hide, and repaint the panel.
pub fn install_panel_ui(mtm: MainThreadMarker, dark_mode: bool) {
    let (panel, search_field, strip_view, search_delegate) =
        GlazePanel::create_with_parts(mtm, dark_mode);
    // Start hidden in the menu bar — only open on ⌘⇧V or menu click.
    panel.orderOut(None);
    PANEL_UI.with(|slot| {
        *slot.borrow_mut() = Some(PanelUiHandles {
            panel,
            search_field,
            strip_view,
            _search_delegate: search_delegate,
        });
    });
}

/// Shows the non-activating Liquid Glass panel without stealing app activation.
pub fn show_panel() {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    with_controller(|ctrl| {
        ctrl.panel_visible = true;
        let _ = ctrl.refresh_visible_clips();
    });
    PANEL_UI.with(|slot| {
        if let Some(ui) = slot.borrow().as_ref() {
            let frame = default_bottom_strip_frame(mtm);
            ui.panel.setFrame_display(frame, true);
            ui.strip_view.setNeedsDisplay(true);
            ui.panel.orderFrontRegardless();
            ui.panel.makeKeyWindow();
        }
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

    PANEL_UI.with(|slot| {
        if let Some(ui) = slot.borrow().as_ref() {
            ui.panel.orderOut(None);
        }
    });
}

/// Toggles panel visibility.
pub fn toggle_panel() {
    let is_visible = PANEL_UI.with(|slot| {
        slot.borrow()
            .as_ref()
            .is_some_and(|ui| ui.panel.isVisible())
    });
    if is_visible {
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

/// Clears the native search field text and controller search query.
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

/// Handles keyboard shortcuts intercepted by the local event monitor (works even while
/// `NSTextField` is focused). Returns `true` if the event was consumed.
pub fn handle_panel_key_event(event: &NSEvent) -> bool {
    if !is_panel_visible() {
        return false;
    }

    let key_code = event.keyCode();
    let mods = event.modifierFlags();
    let cmd = mods.contains(NSEventModifierFlags::Command);
    let shift = mods.contains(NSEventModifierFlags::Shift);

    match key_code {
        // Esc (53) -> cascade: close Quick Look -> clear search -> hide panel
        53 => {
            let should_hide = with_controller(|ctrl| {
                let was_ql = ctrl.quick_look_open;
                let had_query = !ctrl.search_query.is_empty();
                let _ = ctrl.handle_escape();
                (was_ql, had_query, !ctrl.panel_visible)
            });
            if let Some((was_ql, had_query, hide)) = should_hide {
                if was_ql {
                    close_native_quick_look();
                }
                if had_query {
                    clear_search_field();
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
        // Return / Enter (36) -> copy & direct auto-paste selected clip, then hide panel
        36 => {
            let backend = glaze_clipboard::native_backend();
            let pasted = with_controller(|ctrl| ctrl.paste_selected(shift, backend.as_ref()))
                .and_then(Result::ok)
                .is_some();
            if pasted {
                hide_panel();
            }
            true
        }
        // Space (49) -> Quick Look only when search field is empty
        49 if !search_field_has_text() => {
            with_controller(|ctrl| ctrl.toggle_quick_look());
            toggle_native_quick_look();
            refresh_strip();
            true
        }
        // Left arrow (123)
        123 if !search_field_has_text() => {
            with_controller(|ctrl| ctrl.select_prev());
            refresh_strip();
            true
        }
        // Right arrow (124)
        124 if !search_field_has_text() => {
            with_controller(|ctrl| ctrl.select_next());
            refresh_strip();
            true
        }
        // Cmd+Shift+V (9) -> toggle panel closed
        9 if cmd && shift => {
            hide_panel();
            true
        }
        // Cmd+Z (6) -> Undo delete (only when search field is empty so normal text undo still works)
        6 if cmd && !search_field_has_text() => {
            with_controller(|ctrl| {
                let _ = ctrl.undo_delete();
            });
            refresh_strip();
            true
        }
        // Cmd+1..9 -> switch History / Favorites / Collections
        18..=26 if cmd => {
            let idx = (key_code - 17) as usize;
            with_controller(|ctrl| {
                let _ = ctrl.select_collection_index(idx);
            });
            refresh_strip();
            true
        }
        _ => false,
    }
}

define_class!(
    /// Delegate for `NSTextField` so typing updates live FTS5 + fuzzy search immediately.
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
            SCROLL_X.set(0.0);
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
    /// Non-activating floating panel that accepts keyboard input without stealing focus
    /// from the frontmost application.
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
    /// Creates the default `720x480` Bottom Card Strip panel positioned above the Dock.
    pub fn create(mtm: MainThreadMarker, dark_mode: bool) -> Retained<Self> {
        let (panel, _, _, _) = Self::create_with_parts(mtm, dark_mode);
        panel
    }

    fn create_with_parts(
        mtm: MainThreadMarker,
        dark_mode: bool,
    ) -> (
        Retained<Self>,
        Retained<NSTextField>,
        Retained<CardStripView>,
        Retained<SearchFieldDelegate>,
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
                defer: false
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
        let reduce_transparency = system_reduce_transparency();
        let (glass_view, _kind) =
            create_glass_view(mtm, content_rect, dark_mode, reduce_transparency);

        // Native NSTextField search bar at the top of the panel
        let search_frame = NSRect::new(
            NSPoint::new(16.0, frame.size.height - 52.0),
            NSSize::new(frame.size.width - 32.0, 32.0),
        );
        let search_field = NSTextField::initWithFrame(NSTextField::alloc(mtm), search_frame);
        search_field.setPlaceholderString(Some(&NSString::from_str(
            "Search clipboard history, code, links, colors… (Esc close, Enter paste, ⌘1–9 tabs)",
        )));
        search_field.setBezeled(true);
        search_field.setDrawsBackground(false);
        search_field.setFont(Some(&NSFont::systemFontOfSize(14.0)));
        let search_delegate = SearchFieldDelegate::new(mtm);
        unsafe {
            search_field.setDelegate(Some(ProtocolObject::from_ref(&*search_delegate)));
        }
        glass_view.addSubview(&search_field);

        // Virtualized Core Graphics card strip view below the search bar
        let strip_frame = NSRect::new(
            NSPoint::new(0.0, 0.0),
            NSSize::new(frame.size.width, frame.size.height - 60.0),
        );
        let strip_view = CardStripView::new(mtm, strip_frame);
        glass_view.addSubview(&strip_view);

        panel.setContentView(Some(&glass_view));
        (panel, search_field, strip_view, search_delegate)
    }
}

/// Computes the default `720x480` Bottom Card Strip frame centered horizontally on the main screen.
pub fn default_bottom_strip_frame(mtm: MainThreadMarker) -> NSRect {
    if let Some(screen) = NSScreen::mainScreen(mtm) {
        let visible = screen.visibleFrame();
        let x = visible.origin.x + ((visible.size.width - PANEL_WIDTH) * 0.5).max(0.0);
        let y = visible.origin.y + 18.0;
        NSRect::new(NSPoint::new(x, y), NSSize::new(PANEL_WIDTH, PANEL_HEIGHT))
    } else {
        NSRect::new(
            NSPoint::new(120.0, 64.0),
            NSSize::new(PANEL_WIDTH, PANEL_HEIGHT),
        )
    }
}

define_class!(
    /// Core Graphics + AppKit text virtualized card strip rendering all 6 clip card types
    /// and the Secret Guard top banner card.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "GlazeCardStripView"]
    pub struct CardStripView;

    impl CardStripView {
        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, dirty_rect: NSRect) {
            self.paint_cards(dirty_rect);
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            let _ = handle_panel_key_event(event);
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            self.handle_mouse_down(event);
        }

        #[unsafe(method(scrollWheel:))]
        fn scroll_wheel(&self, event: &NSEvent) {
            let dx = event.scrollingDeltaX();
            let dy = event.scrollingDeltaY();
            let delta = if dx.abs() > dy.abs() { dx } else { dy };
            let next = (SCROLL_X.get() - delta).max(0.0);
            SCROLL_X.set(next);
            self.setNeedsDisplay(true);
        }
    }
);

impl CardStripView {
    pub fn new(mtm: MainThreadMarker, frame: NSRect) -> Retained<Self> {
        let view: Retained<Self> = unsafe { msg_send![Self::alloc(mtm), initWithFrame: frame] };
        view.setWantsLayer(true);
        view
    }

    fn handle_mouse_down(&self, event: &NSEvent) {
        let win_pt = event.locationInWindow();
        let pt = self.convertPoint_fromView(win_pt, None);
        let bounds = self.bounds();
        let shift = event.modifierFlags().contains(NSEventModifierFlags::Shift);

        let mut top_y = bounds.size.height - 14.0;
        let has_secret = with_controller(|ctrl| ctrl.ephemeral_secret.is_some()).unwrap_or(false);
        if has_secret {
            let banner_bottom = top_y - BANNER_HEIGHT;
            if pt.y >= banner_bottom && pt.y <= top_y {
                with_controller(|ctrl| {
                    let _ = ctrl.save_ephemeral_secret_to_vault();
                });
                self.setNeedsDisplay(true);
                return;
            }
            top_y -= BANNER_HEIGHT + 12.0;
        }

        let card_y = (top_y - CARD_HEIGHT).max(16.0);
        if pt.y < card_y || pt.y > card_y + CARD_HEIGHT {
            return;
        }

        let content_x = pt.x + SCROLL_X.get() - 16.0;
        if content_x < 0.0 {
            return;
        }
        let stride = CARD_WIDTH + CARD_GAP;
        let idx = (content_x / stride) as usize;
        let in_card = content_x - (idx as f64 * stride);
        if in_card > CARD_WIDTH {
            return;
        }

        let backend = glaze_clipboard::native_backend();
        let pasted = with_controller(|ctrl| {
            if idx < ctrl.visible_clips.len() {
                ctrl.selected_index = idx;
                ctrl.paste_selected(shift, backend.as_ref()).is_ok()
            } else {
                false
            }
        })
        .unwrap_or(false);

        if pasted {
            hide_panel();
        } else {
            self.setNeedsDisplay(true);
        }
    }

    fn paint_cards(&self, dirty_rect: NSRect) {
        let Some(ns_ctx) = NSGraphicsContext::currentContext() else {
            return;
        };
        let cg_ctx = ns_ctx.CGContext();

        with_controller(|ctrl| {
            let bounds = self.bounds();
            let mut top_y = bounds.size.height - 14.0;

            // 1. Secret Guard top banner card (ADR-006: RAM-only masked preview + Simpan ke Vault)
            if let Some(ref secret) = ctrl.ephemeral_secret {
                let banner_rect = CGRect::new(
                    CGPoint::new(16.0, top_y - BANNER_HEIGHT),
                    CGSize::new(bounds.size.width - 32.0, BANNER_HEIGHT),
                );
                fill_rounded_rect(&cg_ctx, banner_rect, 10.0, (0.95, 0.28, 0.25, 0.22));
                stroke_rounded_rect(&cg_ctx, banner_rect, 10.0, (0.95, 0.35, 0.30, 0.65), 1.0);
                let label = format!(
                    "Secret Guard ({:?}) · {} — Click to Save to Vault",
                    secret.kind, secret.masked_preview
                );
                draw_text(
                    &label,
                    NSRect::new(
                        NSPoint::new(28.0, top_y - BANNER_HEIGHT + 16.0),
                        NSSize::new(bounds.size.width - 56.0, 22.0),
                    ),
                    13.0,
                    true,
                    NSColor::whiteColor(),
                );
                top_y -= BANNER_HEIGHT + 12.0;
            }

            // Empty state hint
            if ctrl.visible_clips.is_empty() {
                let msg = if ctrl.search_query.is_empty() {
                    "No clips yet — copy anything (⌘C) and press ⌘⇧V to paste"
                } else {
                    "No clips match your search"
                };
                draw_text(
                    msg,
                    NSRect::new(
                        NSPoint::new(24.0, (bounds.size.height * 0.45).max(40.0)),
                        NSSize::new(bounds.size.width - 48.0, 28.0),
                    ),
                    14.0,
                    false,
                    NSColor::secondaryLabelColor(),
                );
                return;
            }

            // 2. Virtualized horizontal card strip for visible clips
            let mut x: CGFloat = 16.0 - SCROLL_X.get();
            let y: CGFloat = (top_y - CARD_HEIGHT).max(16.0);

            for (idx, stored) in ctrl.visible_clips.iter().enumerate() {
                let card_rect =
                    CGRect::new(CGPoint::new(x, y), CGSize::new(CARD_WIDTH, CARD_HEIGHT));

                // Virtualization culling against dirty_rect
                if card_rect.origin.x + card_rect.size.width < dirty_rect.origin.x {
                    x += CARD_WIDTH + CARD_GAP;
                    continue;
                }
                if card_rect.origin.x > dirty_rect.origin.x + dirty_rect.size.width {
                    break;
                }

                let is_selected = idx == ctrl.selected_index;
                let accent = accent_for_kind(stored.clip.kind).to_f32_array();

                // Card surface
                let bg_alpha = if is_selected { 0.24 } else { 0.12 };
                fill_rounded_rect(&cg_ctx, card_rect, 12.0, (1.0, 1.0, 1.0, bg_alpha));
                stroke_rounded_rect(
                    &cg_ctx,
                    card_rect,
                    12.0,
                    if is_selected {
                        (
                            f64::from(accent[0]),
                            f64::from(accent[1]),
                            f64::from(accent[2]),
                            0.95,
                        )
                    } else {
                        (1.0, 1.0, 1.0, 0.18)
                    },
                    if is_selected { 2.0 } else { 1.0 },
                );

                // Top kind accent header strip
                let header_rect = CGRect::new(
                    CGPoint::new(x, y + CARD_HEIGHT - 30.0),
                    CGSize::new(CARD_WIDTH, 30.0),
                );
                fill_rounded_rect(
                    &cg_ctx,
                    header_rect,
                    10.0,
                    (
                        f64::from(accent[0]),
                        f64::from(accent[1]),
                        f64::from(accent[2]),
                        0.32,
                    ),
                );

                let kind_badge = match stored.clip.kind {
                    ClipKind::Code => stored
                        .clip
                        .language
                        .as_deref()
                        .unwrap_or("CODE")
                        .to_uppercase(),
                    other => other.as_str().to_uppercase(),
                };
                let app_label = stored.clip.source_app.as_deref().unwrap_or("");
                let header_text = if app_label.is_empty() {
                    kind_badge
                } else {
                    format!("{kind_badge} · {app_label}")
                };
                draw_text(
                    &header_text,
                    NSRect::new(
                        NSPoint::new(x + CARD_PADDING, y + CARD_HEIGHT - 25.0),
                        NSSize::new(CARD_WIDTH - CARD_PADDING * 2.0, 18.0),
                    ),
                    11.0,
                    true,
                    NSColor::whiteColor(),
                );

                // Kind-specific visual elements + preview text
                match stored.clip.kind {
                    ClipKind::Color => {
                        if let Some(rgba) = stored.clip.color_rgba {
                            let c = rgba.to_f32_array();
                            let swatch = CGRect::new(
                                CGPoint::new(x + CARD_PADDING, y + 54.0),
                                CGSize::new(CARD_WIDTH - CARD_PADDING * 2.0, 74.0),
                            );
                            fill_rounded_rect(
                                &cg_ctx,
                                swatch,
                                8.0,
                                (f64::from(c[0]), f64::from(c[1]), f64::from(c[2]), 1.0),
                            );
                        }
                        draw_text(
                            &stored.clip.preview,
                            NSRect::new(
                                NSPoint::new(x + CARD_PADDING, y + 16.0),
                                NSSize::new(CARD_WIDTH - CARD_PADDING * 2.0, 26.0),
                            ),
                            13.0,
                            true,
                            NSColor::whiteColor(),
                        );
                    }
                    ClipKind::Code => {
                        if let Some(ref code) = stored.clip.text_content {
                            let lang = stored.clip.language.as_deref().and_then(parse_code_lang);
                            let tokens = tokenize(code, lang);
                            let mut bar_x = x + CARD_PADDING;
                            for tok in tokens.iter().take(5) {
                                let (r, g, b) = token_color(tok.kind);
                                let dot = CGRect::new(
                                    CGPoint::new(bar_x, y + 14.0),
                                    CGSize::new(24.0, 5.0),
                                );
                                fill_rounded_rect(&cg_ctx, dot, 2.5, (r, g, b, 0.8));
                                bar_x += 30.0;
                            }
                        }
                        draw_text(
                            &stored.clip.preview,
                            NSRect::new(
                                NSPoint::new(x + CARD_PADDING, y + 28.0),
                                NSSize::new(CARD_WIDTH - CARD_PADDING * 2.0, CARD_HEIGHT - 68.0),
                            ),
                            11.5,
                            false,
                            NSColor::whiteColor(),
                        );
                    }
                    ClipKind::Image | ClipKind::Link | ClipKind::File | ClipKind::Text => {
                        let body = &stored.clip.preview;
                        draw_text(
                            body,
                            NSRect::new(
                                NSPoint::new(x + CARD_PADDING, y + 22.0),
                                NSSize::new(CARD_WIDTH - CARD_PADDING * 2.0, CARD_HEIGHT - 62.0),
                            ),
                            12.5,
                            false,
                            NSColor::whiteColor(),
                        );
                    }
                }

                x += CARD_WIDTH + CARD_GAP;
            }
        });
    }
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

fn parse_code_lang(s: &str) -> Option<CodeLanguage> {
    match s {
        "rust" => Some(CodeLanguage::Rust),
        "typescript" => Some(CodeLanguage::TypeScript),
        "javascript" => Some(CodeLanguage::JavaScript),
        "python" => Some(CodeLanguage::Python),
        "go" => Some(CodeLanguage::Go),
        "swift" => Some(CodeLanguage::Swift),
        "c" | "cpp" | "c/c++" => Some(CodeLanguage::Cpp),
        "sql" => Some(CodeLanguage::Sql),
        "json" => Some(CodeLanguage::Json),
        "shell" => Some(CodeLanguage::Shell),
        "html" => Some(CodeLanguage::Html),
        "css" => Some(CodeLanguage::Css),
        _ => None,
    }
}

fn token_color(kind: TokenKind) -> (f64, f64, f64) {
    match kind {
        TokenKind::Keyword => (0.78, 0.52, 0.98),
        TokenKind::String => (0.48, 0.85, 0.56),
        TokenKind::Comment => (0.55, 0.58, 0.64),
        TokenKind::Number => (0.98, 0.72, 0.36),
        TokenKind::Type => (0.38, 0.78, 0.98),
        TokenKind::Function => (0.44, 0.68, 0.98),
        TokenKind::Punctuation | TokenKind::Plain => (0.86, 0.88, 0.92),
    }
}
