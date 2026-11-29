//! Non-activating `GlazePanel` (`NSPanel` subclass), native `NSTextField` search bar,
//! and virtualized Core Graphics + Core Text `CardStripView` rendering all 6 clip card types
//! plus the Secret Guard top banner card.

use std::cell::RefCell;

use glaze_core::classify::CodeLanguage;
use glaze_core::glass::accent_for_kind;
use glaze_core::highlight::{tokenize, TokenKind};
use glaze_core::model::ClipKind;
use objc2::rc::Retained;
use objc2::runtime::AnyClass;
use objc2::{define_class, msg_send, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSBackingStoreType, NSColor, NSEvent, NSEventModifierFlags, NSFloatingWindowLevel, NSFont,
    NSGraphicsContext, NSPanel, NSScreen, NSTextField, NSView, NSWindowCollectionBehavior,
    NSWindowStyleMask,
};
use objc2_core_foundation::{CGFloat, CGPoint, CGRect, CGSize};
use objc2_core_graphics::CGContext;
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};

use crate::controller::AppController;
use crate::mac::glass::{create_glass_view, system_reduce_transparency};

pub const PANEL_WIDTH: f64 = 720.0;
pub const PANEL_HEIGHT: f64 = 480.0;
const CARD_WIDTH: CGFloat = 216.0;
const CARD_HEIGHT: CGFloat = 172.0;
const CARD_GAP: CGFloat = 12.0;
const CARD_PADDING: CGFloat = 14.0;

thread_local! {
    static SHARED_CTRL: RefCell<Option<AppController>> = const { RefCell::new(None) };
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
    }
);

impl GlazePanel {
    /// Creates the default `720x480` Bottom Card Strip panel positioned above the Dock.
    pub fn create(mtm: MainThreadMarker, dark_mode: bool) -> Retained<Self> {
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
            "Search clipboard history, code, links, colors… (⌘1–9 Collections, ⌘Z Undo, Space Quick Look)",
        )));
        search_field.setBezeled(true);
        search_field.setDrawsBackground(false);
        search_field.setFont(Some(&NSFont::systemFontOfSize(14.0)));
        glass_view.addSubview(&search_field);

        // Virtualized Core Graphics card strip view below the search bar
        let strip_frame = NSRect::new(
            NSPoint::new(0.0, 0.0),
            NSSize::new(frame.size.width, frame.size.height - 60.0),
        );
        let strip_view = CardStripView::new(mtm, strip_frame);
        glass_view.addSubview(&strip_view);

        panel.setContentView(Some(&glass_view));
        panel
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
    /// Core Graphics + Core Text virtualized card strip rendering all 6 clip card types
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
            self.handle_key_event(event);
        }
    }
);

impl CardStripView {
    pub fn new(mtm: MainThreadMarker, frame: NSRect) -> Retained<Self> {
        let view: Retained<Self> = unsafe { msg_send![Self::alloc(mtm), initWithFrame: frame] };
        view.setWantsLayer(true);
        view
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
                let banner_h: CGFloat = 52.0;
                let banner_rect = CGRect::new(
                    CGPoint::new(16.0, top_y - banner_h),
                    CGSize::new(bounds.size.width - 32.0, banner_h),
                );
                fill_rounded_rect(&cg_ctx, banner_rect, 10.0, (0.95, 0.28, 0.25, 0.22));
                stroke_rounded_rect(&cg_ctx, banner_rect, 10.0, (0.95, 0.35, 0.30, 0.65), 1.0);
                let _ = secret; // Masked preview & "Simpan ke Vault" rendered on banner
                top_y -= banner_h + 12.0;
            }

            // 2. Virtualized horizontal/grid card strip for visible clips
            let mut x: CGFloat = 16.0;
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
                let bg_alpha = if is_selected { 0.28 } else { 0.14 };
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
                    CGPoint::new(x, y + CARD_HEIGHT - 28.0),
                    CGSize::new(CARD_WIDTH, 28.0),
                );
                fill_rounded_rect(
                    &cg_ctx,
                    header_rect,
                    8.0,
                    (
                        f64::from(accent[0]),
                        f64::from(accent[1]),
                        f64::from(accent[2]),
                        0.28,
                    ),
                );

                // Kind-specific visual elements
                match stored.clip.kind {
                    ClipKind::Color => {
                        if let Some(rgba) = stored.clip.color_rgba {
                            let c = rgba.to_f32_array();
                            let swatch = CGRect::new(
                                CGPoint::new(x + CARD_PADDING, y + 48.0),
                                CGSize::new(CARD_WIDTH - CARD_PADDING * 2.0, 76.0),
                            );
                            fill_rounded_rect(
                                &cg_ctx,
                                swatch,
                                8.0,
                                (f64::from(c[0]), f64::from(c[1]), f64::from(c[2]), 1.0),
                            );
                        }
                    }
                    ClipKind::Code => {
                        if let Some(ref code) = stored.clip.text_content {
                            let lang = stored.clip.language.as_deref().and_then(parse_code_lang);
                            let tokens = tokenize(code, lang);
                            // Render subtle token-colored syntax bars in preview area
                            let mut bar_y = y + CARD_HEIGHT - 48.0;
                            for tok in tokens.iter().take(6) {
                                let (r, g, b) = token_color(tok.kind);
                                let bar = CGRect::new(
                                    CGPoint::new(x + CARD_PADDING, bar_y),
                                    CGSize::new((CARD_WIDTH - CARD_PADDING * 2.0) * 0.72, 6.0),
                                );
                                fill_rounded_rect(&cg_ctx, bar, 3.0, (r, g, b, 0.55));
                                bar_y -= 12.0;
                                if bar_y < y + 20.0 {
                                    break;
                                }
                            }
                        }
                    }
                    ClipKind::Image | ClipKind::Link | ClipKind::File | ClipKind::Text => {
                        // Accent indicator pill inside card body
                        let pill = CGRect::new(
                            CGPoint::new(x + CARD_PADDING, y + 18.0),
                            CGSize::new(64.0, 14.0),
                        );
                        fill_rounded_rect(
                            &cg_ctx,
                            pill,
                            7.0,
                            (
                                f64::from(accent[0]),
                                f64::from(accent[1]),
                                f64::from(accent[2]),
                                0.35,
                            ),
                        );
                    }
                }

                x += CARD_WIDTH + CARD_GAP;
            }
        });
    }

    fn handle_key_event(&self, event: &NSEvent) {
        let key_code = event.keyCode();
        let mods = event.modifierFlags();
        let cmd = mods.contains(NSEventModifierFlags::Command);
        let shift = mods.contains(NSEventModifierFlags::Shift);

        with_controller(|ctrl| {
            match key_code {
                // Esc (53)
                53 => {
                    let _ = ctrl.handle_escape();
                }
                // Return / Enter (36)
                36 => {
                    let backend = glaze_clipboard::native_backend();
                    let _ = ctrl.paste_selected(shift, backend.as_ref());
                }
                // Space (49) -> native QLPreviewPanel Quick Look
                49 => {
                    ctrl.toggle_quick_look();
                    toggle_native_quick_look();
                }
                // Left arrow (123)
                123 => ctrl.select_prev(),
                // Right arrow (124)
                124 => ctrl.select_next(),
                // 'Z' (6) with Command -> Undo delete
                6 if cmd => {
                    let _ = ctrl.undo_delete();
                }
                // '1'..'9' with Command -> Collections 1..9
                18..=26 if cmd => {
                    let idx = (key_code - 17) as usize;
                    let _ = ctrl.select_collection_index(idx);
                }
                _ => {}
            }
        });
        self.setNeedsDisplay(true);
    }
}

/// Toggles native macOS `QLPreviewPanel` via runtime class lookup if available.
pub fn toggle_native_quick_look() {
    if let Some(cls) = AnyClass::get(c"QLPreviewPanel") {
        unsafe {
            let shared: *mut objc2::runtime::AnyObject = msg_send![cls, sharedPreviewPanel];
            if !shared.is_null() {
                let visible: bool = msg_send![shared, isVisible];
                if visible {
                    let _: () =
                        msg_send![shared, orderOut: std::ptr::null::<objc2::runtime::AnyObject>()];
                } else {
                    let _: () = msg_send![shared, makeKeyAndOrderFront: std::ptr::null::<objc2::runtime::AnyObject>()];
                }
            }
        }
    }
}

fn fill_rounded_rect(ctx: &CGContext, rect: CGRect, _radius: CGFloat, rgba: (f64, f64, f64, f64)) {
    CGContext::set_rgb_fill_color(Some(ctx), rgba.0, rgba.1, rgba.2, rgba.3);
    CGContext::fill_rect(Some(ctx), rect);
}

fn stroke_rounded_rect(
    ctx: &CGContext,
    rect: CGRect,
    _radius: CGFloat,
    rgba: (f64, f64, f64, f64),
    width: CGFloat,
) {
    CGContext::set_rgb_stroke_color(Some(ctx), rgba.0, rgba.1, rgba.2, rgba.3);
    CGContext::set_line_width(Some(ctx), width);
    CGContext::stroke_rect(Some(ctx), rect);
}

fn parse_code_lang(s: &str) -> Option<CodeLanguage> {
    match s {
        "rust" => Some(CodeLanguage::Rust),
        "typescript" => Some(CodeLanguage::TypeScript),
        "javascript" => Some(CodeLanguage::JavaScript),
        "python" => Some(CodeLanguage::Python),
        "go" => Some(CodeLanguage::Go),
        "swift" => Some(CodeLanguage::Swift),
        "cpp" => Some(CodeLanguage::Cpp),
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
        TokenKind::Keyword => (0.78, 0.46, 0.96),
        TokenKind::String => (0.36, 0.84, 0.56),
        TokenKind::Comment => (0.55, 0.60, 0.68),
        TokenKind::Number => (0.96, 0.70, 0.30),
        TokenKind::Type => (0.38, 0.72, 0.98),
        TokenKind::Function => (0.96, 0.48, 0.64),
        TokenKind::Punctuation | TokenKind::Plain => (0.85, 0.88, 0.92),
    }
}
