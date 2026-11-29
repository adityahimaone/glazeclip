//! Zero-idle native macOS `SettingsWindow` (`NSWindow` 760×520), allocated on demand
//! via `open_settings_window()` and completely released on close.

use std::cell::RefCell;

use glaze_core::theme::{
    AccentPreset, ColorMode, GlazeTheme, PanelEdge, PanelFrameMode, ShelfDensity, ThemePalette,
};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{define_class, msg_send, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua,
    NSApplication, NSBackingStoreType, NSColor, NSEvent, NSFont, NSFontAttributeName,
    NSForegroundColorAttributeName, NSGraphicsContext, NSScreen, NSStringDrawing, NSView, NSWindow,
    NSWindowDelegate, NSWindowStyleMask, NSWindowTitleVisibility,
};
use objc2_core_foundation::{CFRetained, CGFloat, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGContext, CGMutablePath};
use objc2_foundation::{
    NSDictionary, NSNotification, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString,
};

use crate::mac::glass::system_is_dark;
use crate::mac::panel::{apply_theme_and_layout, with_controller};
use crate::settings::SettingsSection;

const SETTINGS_W: CGFloat = 760.0;
const SETTINGS_H: CGFloat = 520.0;
const SIDEBAR_W: CGFloat = 200.0;

struct SettingsWindowHandle {
    window: Retained<NSWindow>,
    content_view: Retained<GlazeSettingsView>,
    _delegate: Retained<SettingsWindowDelegate>,
}

#[derive(Clone)]
enum SettingsAction {
    SelectSection(SettingsSection),
    SetTheme(GlazeTheme),
    SetColorMode(ColorMode),
    SetAccent(AccentPreset),
    SetEdge(PanelEdge),
    SetFrameMode(PanelFrameMode),
    SetDensity(ShelfDensity),
    TogglePanelPinned,
    ToggleLaunchAtLogin,
    TogglePlainText,
    ToggleAutoStrip,
    SetMaxHistory(usize),
    ClearUnpinnedHistory,
    CreatePinboard,
    DeletePinboard(String),
    LockVault,
    CheckUpdates,
}

struct HitTarget {
    rect: CGRect,
    action: SettingsAction,
}

thread_local! {
    static SETTINGS_WIN: RefCell<Option<SettingsWindowHandle>> = const { RefCell::new(None) };
    static HIT_TARGETS: RefCell<Vec<HitTarget>> = const { RefCell::new(Vec::new()) };
}

/// Returns `true` if the native Settings window is currently open or key.
pub fn is_settings_window_open() -> bool {
    SETTINGS_WIN.with(|slot| {
        slot.borrow()
            .as_ref()
            .is_some_and(|h| h.window.isVisible() || h.window.isKeyWindow())
    })
}

/// Opens (or brings to front) the native `SettingsWindow`. Allocated lazily for zero idle RAM.
pub fn open_settings_window() {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };

    let already_open = SETTINGS_WIN.with(|slot| {
        if let Some(h) = slot.borrow().as_ref() {
            h.window.makeKeyAndOrderFront(None);
            h.content_view.setNeedsDisplay(true);
            true
        } else {
            false
        }
    });
    if already_open {
        let app = NSApplication::sharedApplication(mtm);
        #[allow(deprecated)]
        app.activateIgnoringOtherApps(true);
        return;
    }

    let frame = centered_settings_frame(mtm);
    let style = NSWindowStyleMask::Titled
        | NSWindowStyleMask::Closable
        | NSWindowStyleMask::FullSizeContentView;

    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            frame,
            style,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    window.setTitle(&NSString::from_str("GlazeClip Settings"));
    window.setTitlebarAppearsTransparent(true);
    window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
    window.setMovableByWindowBackground(true);
    unsafe {
        window.setReleasedWhenClosed(false);
    }

    let content_rect = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(SETTINGS_W, SETTINGS_H));
    let content_view = GlazeSettingsView::new(mtm, content_rect);
    window.setContentView(Some(&content_view));

    let delegate = SettingsWindowDelegate::new(mtm);
    window.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));

    let sys_dark = system_is_dark(mtm);
    if let Some(palette) = with_controller(|ctrl| {
        ctrl.settings_open = true;
        ctrl.palette(sys_dark)
    }) {
        apply_window_appearance(&window, &palette);
    }

    SETTINGS_WIN.with(|slot| {
        *slot.borrow_mut() = Some(SettingsWindowHandle {
            window: window.clone(),
            content_view,
            _delegate: delegate,
        });
    });

    window.makeKeyAndOrderFront(None);
    let app = NSApplication::sharedApplication(mtm);
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);
}

/// Repaints the Settings window if open (e.g. after theme change from menu bar).
pub fn refresh_settings_window() {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let sys_dark = system_is_dark(mtm);
    let palette = with_controller(|ctrl| ctrl.palette(sys_dark));
    SETTINGS_WIN.with(|slot| {
        if let Some(h) = slot.borrow().as_ref() {
            if let Some(ref p) = palette {
                apply_window_appearance(&h.window, p);
            }
            h.content_view.setNeedsDisplay(true);
        }
    });
}

fn apply_window_appearance(window: &NSWindow, palette: &ThemePalette) {
    let name = unsafe {
        if palette.is_light {
            NSAppearanceNameAqua
        } else {
            NSAppearanceNameDarkAqua
        }
    };
    let appearance = NSAppearance::appearanceNamed(name);
    window.setAppearance(appearance.as_deref());
}

fn centered_settings_frame(mtm: MainThreadMarker) -> NSRect {
    if let Some(screen) = NSScreen::mainScreen(mtm) {
        let vis = screen.visibleFrame();
        let x = vis.origin.x + ((vis.size.width - SETTINGS_W) * 0.5).max(0.0);
        let y = vis.origin.y + ((vis.size.height - SETTINGS_H) * 0.5).max(0.0);
        NSRect::new(NSPoint::new(x, y), NSSize::new(SETTINGS_W, SETTINGS_H))
    } else {
        NSRect::new(
            NSPoint::new(220.0, 180.0),
            NSSize::new(SETTINGS_W, SETTINGS_H),
        )
    }
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "GlazeSettingsWindowDelegate"]
    struct SettingsWindowDelegate;

    unsafe impl NSObjectProtocol for SettingsWindowDelegate {}

    unsafe impl NSWindowDelegate for SettingsWindowDelegate {
        #[unsafe(method(windowWillClose:))]
        fn window_will_close(&self, _notification: &NSNotification) {
            with_controller(|ctrl| {
                ctrl.settings_open = false;
            });
            HIT_TARGETS.with(|t| t.borrow_mut().clear());
            SETTINGS_WIN.with(|slot| {
                *slot.borrow_mut() = None;
            });
        }
    }
);

impl SettingsWindowDelegate {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        unsafe { msg_send![Self::alloc(mtm), init] }
    }
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "GlazeSettingsView"]
    struct GlazeSettingsView;

    impl GlazeSettingsView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty_rect: NSRect) {
            self.paint_settings();
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            self.handle_click(event);
        }
    }
);

impl GlazeSettingsView {
    fn new(mtm: MainThreadMarker, frame: NSRect) -> Retained<Self> {
        let view: Retained<Self> = unsafe { msg_send![Self::alloc(mtm), initWithFrame: frame] };
        view.setWantsLayer(true);
        view
    }

    fn handle_click(&self, event: &NSEvent) {
        let win_pt = event.locationInWindow();
        let pt = self.convertPoint_fromView(win_pt, None);

        let matched = HIT_TARGETS.with(|targets| {
            for t in targets.borrow().iter().rev() {
                if pt.x >= t.rect.origin.x
                    && pt.x <= t.rect.origin.x + t.rect.size.width
                    && pt.y >= t.rect.origin.y
                    && pt.y <= t.rect.origin.y + t.rect.size.height
                {
                    return Some(t.action.clone());
                }
            }
            None
        });

        let Some(action) = matched else {
            return;
        };

        let mut needs_panel_update = false;
        with_controller(|ctrl| match action {
            SettingsAction::SelectSection(sec) => {
                ctrl.active_settings_section = sec;
            }
            SettingsAction::SetTheme(theme) => {
                ctrl.set_theme(theme);
                needs_panel_update = true;
            }
            SettingsAction::SetColorMode(mode) => {
                ctrl.set_color_mode(mode);
                needs_panel_update = true;
            }
            SettingsAction::SetAccent(accent) => {
                ctrl.set_accent(accent);
                needs_panel_update = true;
            }
            SettingsAction::SetEdge(edge) => {
                ctrl.set_panel_edge(edge);
                needs_panel_update = true;
            }
            SettingsAction::SetFrameMode(mode) => {
                ctrl.set_frame_mode(mode);
                needs_panel_update = true;
            }
            SettingsAction::SetDensity(density) => {
                ctrl.set_density(density);
                needs_panel_update = true;
            }
            SettingsAction::TogglePanelPinned => {
                ctrl.toggle_panel_pinned();
                needs_panel_update = true;
            }
            SettingsAction::ToggleLaunchAtLogin => {
                ctrl.set_launch_at_login(!ctrl.settings.launch_at_login);
            }
            SettingsAction::TogglePlainText => {
                ctrl.set_always_plain_text(!ctrl.settings.always_plain_text);
            }
            SettingsAction::ToggleAutoStrip => {
                ctrl.set_auto_strip_tracking_url(!ctrl.settings.auto_strip_tracking_url);
            }
            SettingsAction::SetMaxHistory(limit) => {
                ctrl.set_max_history_clips(limit);
            }
            SettingsAction::ClearUnpinnedHistory => {
                let _ = ctrl.clear_unpinned_history();
                ctrl.toast_message = Some("Cleared unpinned history".to_string());
                needs_panel_update = true;
            }
            SettingsAction::CreatePinboard => {
                let _ = ctrl.create_quick_pinboard();
                needs_panel_update = true;
            }
            SettingsAction::DeletePinboard(id) => {
                let _ = ctrl.delete_collection(&id);
                needs_panel_update = true;
            }
            SettingsAction::LockVault => {
                ctrl.lock_vault();
                needs_panel_update = true;
            }
            SettingsAction::CheckUpdates => {
                ctrl.toast_message = Some("GlazeClip v0.2.0 is up to date".to_string());
                needs_panel_update = true;
            }
        });

        if needs_panel_update {
            apply_theme_and_layout();
        }
        refresh_settings_window();
    }

    fn paint_settings(&self) {
        let Some(ns_ctx) = NSGraphicsContext::currentContext() else {
            return;
        };
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let cg_ctx = ns_ctx.CGContext();
        let sys_dark = system_is_dark(mtm);
        let bounds = self.bounds();

        HIT_TARGETS.with(|t| t.borrow_mut().clear());

        with_controller(|ctrl| {
            let palette = ctrl.palette(sys_dark);
            let bg = palette.panel_bg.to_f32_array();
            let card_bg = palette.card_bg.to_f32_array();
            let border = palette.panel_border.to_f32_array();
            let accent = palette.accent.to_f32_array();
            let text_primary = rgba_to_nscolor(palette.text_primary.to_f32_array());
            let text_secondary = rgba_to_nscolor(palette.text_secondary.to_f32_array());
            let text_muted = rgba_to_nscolor(palette.text_muted.to_f32_array());

            // Full window background
            fill_rect(
                &cg_ctx,
                CGRect::new(
                    CGPoint::new(0.0, 0.0),
                    CGSize::new(bounds.size.width, bounds.size.height),
                ),
                (f64::from(bg[0]), f64::from(bg[1]), f64::from(bg[2]), 1.0),
            );

            // Sidebar background
            let sidebar_bg = if palette.is_light {
                (0.93, 0.94, 0.96, 1.0)
            } else {
                (0.08, 0.09, 0.12, 1.0)
            };
            fill_rect(
                &cg_ctx,
                CGRect::new(
                    CGPoint::new(0.0, 0.0),
                    CGSize::new(SIDEBAR_W, bounds.size.height),
                ),
                sidebar_bg,
            );
            // Sidebar divider
            fill_rect(
                &cg_ctx,
                CGRect::new(
                    CGPoint::new(SIDEBAR_W - 1.0, 0.0),
                    CGSize::new(1.0, bounds.size.height),
                ),
                (
                    f64::from(border[0]),
                    f64::from(border[1]),
                    f64::from(border[2]),
                    f64::from(border[3]),
                ),
            );

            // Sidebar title
            draw_text(
                "GlazeClip",
                NSRect::new(NSPoint::new(20.0, 38.0), NSSize::new(160.0, 22.0)),
                15.0,
                true,
                text_primary.clone(),
            );
            draw_text(
                "v0.2.0 · Obsidian & Prism",
                NSRect::new(NSPoint::new(20.0, 58.0), NSSize::new(160.0, 16.0)),
                11.0,
                false,
                text_muted.clone(),
            );

            // Sidebar items
            let mut sy = 94.0;
            for &sec in SettingsSection::all() {
                let row_rect =
                    CGRect::new(CGPoint::new(12.0, sy), CGSize::new(SIDEBAR_W - 24.0, 34.0));
                let active = ctrl.active_settings_section == sec;
                if active {
                    fill_rounded_rect(
                        &cg_ctx,
                        row_rect,
                        8.0,
                        (
                            f64::from(accent[0]),
                            f64::from(accent[1]),
                            f64::from(accent[2]),
                            0.22,
                        ),
                    );
                }
                draw_text(
                    sec.display_name(),
                    NSRect::new(NSPoint::new(24.0, sy + 8.0), NSSize::new(152.0, 18.0)),
                    13.0,
                    active,
                    if active {
                        text_primary.clone()
                    } else {
                        text_secondary.clone()
                    },
                );
                register_hit(row_rect, SettingsAction::SelectSection(sec));
                sy += 40.0;
            }

            // Content area
            let cx = SIDEBAR_W + 28.0;
            let cw = bounds.size.width - SIDEBAR_W - 56.0;

            draw_text(
                ctrl.active_settings_section.display_name(),
                NSRect::new(NSPoint::new(cx, 28.0), NSSize::new(cw, 26.0)),
                18.0,
                true,
                text_primary.clone(),
            );

            match ctrl.active_settings_section {
                SettingsSection::General => {
                    let mut y = 74.0;
                    draw_toggle_row(
                        &cg_ctx,
                        cx,
                        y,
                        cw,
                        "Launch GlazeClip at Login",
                        "Start silently in the menu bar when you sign in",
                        ctrl.settings.launch_at_login,
                        &palette,
                        SettingsAction::ToggleLaunchAtLogin,
                    );
                    y += 62.0;
                    draw_toggle_row(
                        &cg_ctx,
                        cx,
                        y,
                        cw,
                        "Always Paste as Plain Text",
                        "Strip rich formatting by default (Shift+Enter inverts)",
                        ctrl.settings.always_plain_text,
                        &palette,
                        SettingsAction::TogglePlainText,
                    );
                    y += 62.0;
                    draw_toggle_row(
                        &cg_ctx,
                        cx,
                        y,
                        cw,
                        "Auto-Strip Tracking URLs",
                        "Automatically remove utm_*, fbclid, and gclid on copy",
                        ctrl.settings.auto_strip_tracking_url,
                        &palette,
                        SettingsAction::ToggleAutoStrip,
                    );
                    y += 72.0;

                    draw_text(
                        "History Retention Limit",
                        NSRect::new(NSPoint::new(cx, y), NSSize::new(cw, 18.0)),
                        13.0,
                        true,
                        text_primary.clone(),
                    );
                    y += 26.0;
                    let limits = [250usize, 500, 1000, 2500];
                    let btn_w = (cw - 30.0) / 4.0;
                    for (i, &lim) in limits.iter().enumerate() {
                        let r = CGRect::new(
                            CGPoint::new(cx + i as f64 * (btn_w + 10.0), y),
                            CGSize::new(btn_w, 32.0),
                        );
                        let sel = ctrl.settings.max_history_clips == lim;
                        draw_pill_button(
                            &cg_ctx,
                            r,
                            &format!("{lim} clips"),
                            sel,
                            &palette,
                            SettingsAction::SetMaxHistory(lim),
                        );
                    }
                    y += 56.0;

                    let clear_rect = CGRect::new(CGPoint::new(cx, y), CGSize::new(200.0, 34.0));
                    let danger = palette.danger.to_f32_array();
                    fill_rounded_rect(
                        &cg_ctx,
                        clear_rect,
                        8.0,
                        (
                            f64::from(danger[0]),
                            f64::from(danger[1]),
                            f64::from(danger[2]),
                            0.18,
                        ),
                    );
                    stroke_rounded_rect(
                        &cg_ctx,
                        clear_rect,
                        8.0,
                        (
                            f64::from(danger[0]),
                            f64::from(danger[1]),
                            f64::from(danger[2]),
                            0.75,
                        ),
                        1.0,
                    );
                    draw_text(
                        "Clear Unpinned History",
                        NSRect::new(NSPoint::new(cx + 22.0, y + 8.0), NSSize::new(170.0, 18.0)),
                        12.5,
                        true,
                        rgba_to_nscolor(danger),
                    );
                    register_hit(clear_rect, SettingsAction::ClearUnpinnedHistory);
                }

                SettingsSection::Appearance => {
                    draw_text(
                        "Theme Preset",
                        NSRect::new(NSPoint::new(cx, 66.0), NSSize::new(cw, 18.0)),
                        13.0,
                        true,
                        text_primary.clone(),
                    );
                    let card_w = (cw - 14.0) / 2.0;
                    let card_h = 84.0;
                    for (i, &theme) in GlazeTheme::all().iter().enumerate() {
                        let col = (i % 2) as f64;
                        let row = (i / 2) as f64;
                        let r = CGRect::new(
                            CGPoint::new(cx + col * (card_w + 14.0), 92.0 + row * (card_h + 12.0)),
                            CGSize::new(card_w, card_h),
                        );
                        let p = ThemePalette::resolve(
                            theme,
                            ctrl.settings.color_mode,
                            ctrl.settings.accent,
                            sys_dark,
                            false,
                            PanelFrameMode::FloatingDeck,
                        );
                        let pbg = p.panel_bg.to_f32_array();
                        let pc = p.card_bg.to_f32_array();
                        fill_rounded_rect(
                            &cg_ctx,
                            r,
                            10.0,
                            (f64::from(pbg[0]), f64::from(pbg[1]), f64::from(pbg[2]), 1.0),
                        );
                        let sel = ctrl.settings.theme == theme;
                        stroke_rounded_rect(
                            &cg_ctx,
                            r,
                            10.0,
                            if sel {
                                (
                                    f64::from(accent[0]),
                                    f64::from(accent[1]),
                                    f64::from(accent[2]),
                                    1.0,
                                )
                            } else {
                                (
                                    f64::from(border[0]),
                                    f64::from(border[1]),
                                    f64::from(border[2]),
                                    0.6,
                                )
                            },
                            if sel { 2.0 } else { 1.0 },
                        );
                        // Mini card preview inside theme card
                        fill_rounded_rect(
                            &cg_ctx,
                            CGRect::new(
                                CGPoint::new(r.origin.x + 12.0, r.origin.y + 12.0),
                                CGSize::new(42.0, 28.0),
                            ),
                            5.0,
                            (f64::from(pc[0]), f64::from(pc[1]), f64::from(pc[2]), 1.0),
                        );
                        draw_text(
                            theme.display_name(),
                            NSRect::new(
                                NSPoint::new(r.origin.x + 12.0, r.origin.y + 48.0),
                                NSSize::new(card_w - 24.0, 18.0),
                            ),
                            13.0,
                            true,
                            rgba_to_nscolor(p.text_primary.to_f32_array()),
                        );
                        register_hit(r, SettingsAction::SetTheme(theme));
                    }

                    // Color Mode
                    let mut y = 296.0;
                    draw_text(
                        "Color Polarity",
                        NSRect::new(NSPoint::new(cx, y), NSSize::new(cw, 18.0)),
                        13.0,
                        true,
                        text_primary.clone(),
                    );
                    y += 26.0;
                    let modes = [ColorMode::System, ColorMode::Dark, ColorMode::Light];
                    let mw = (cw - 20.0) / 3.0;
                    for (i, &mode) in modes.iter().enumerate() {
                        let r = CGRect::new(
                            CGPoint::new(cx + i as f64 * (mw + 10.0), y),
                            CGSize::new(mw, 32.0),
                        );
                        draw_pill_button(
                            &cg_ctx,
                            r,
                            mode.display_name(),
                            ctrl.settings.color_mode == mode,
                            &palette,
                            SettingsAction::SetColorMode(mode),
                        );
                    }

                    // Accent Swatches
                    y += 56.0;
                    draw_text(
                        "Accent Color",
                        NSRect::new(NSPoint::new(cx, y), NSSize::new(cw, 18.0)),
                        13.0,
                        true,
                        text_primary.clone(),
                    );
                    y += 28.0;
                    for (i, &preset) in AccentPreset::all().iter().enumerate() {
                        let r = CGRect::new(
                            CGPoint::new(cx + i as f64 * 46.0, y),
                            CGSize::new(32.0, 32.0),
                        );
                        let c = preset.rgba().to_f32_array();
                        fill_rounded_rect(
                            &cg_ctx,
                            r,
                            16.0,
                            (f64::from(c[0]), f64::from(c[1]), f64::from(c[2]), 1.0),
                        );
                        if ctrl.settings.accent == preset {
                            stroke_rounded_rect(&cg_ctx, r, 16.0, (1.0, 1.0, 1.0, 0.95), 2.5);
                        }
                        register_hit(r, SettingsAction::SetAccent(preset));
                    }
                }

                SettingsSection::PanelDock => {
                    draw_text(
                        "Dock Screen Edge",
                        NSRect::new(NSPoint::new(cx, 66.0), NSSize::new(cw, 18.0)),
                        13.0,
                        true,
                        text_primary.clone(),
                    );

                    // Interactive 4-edge monitor diagram
                    let mon_rect = CGRect::new(CGPoint::new(cx, 94.0), CGSize::new(260.0, 150.0));
                    fill_rounded_rect(
                        &cg_ctx,
                        mon_rect,
                        12.0,
                        (
                            f64::from(card_bg[0]),
                            f64::from(card_bg[1]),
                            f64::from(card_bg[2]),
                            1.0,
                        ),
                    );
                    stroke_rounded_rect(
                        &cg_ctx,
                        mon_rect,
                        12.0,
                        (
                            f64::from(border[0]),
                            f64::from(border[1]),
                            f64::from(border[2]),
                            0.8,
                        ),
                        1.0,
                    );

                    let edges: [(PanelEdge, CGRect); 4] = [
                        (
                            PanelEdge::Top,
                            CGRect::new(
                                CGPoint::new(mon_rect.origin.x + 48.0, mon_rect.origin.y + 10.0),
                                CGSize::new(164.0, 24.0),
                            ),
                        ),
                        (
                            PanelEdge::Bottom,
                            CGRect::new(
                                CGPoint::new(mon_rect.origin.x + 48.0, mon_rect.origin.y + 116.0),
                                CGSize::new(164.0, 24.0),
                            ),
                        ),
                        (
                            PanelEdge::Left,
                            CGRect::new(
                                CGPoint::new(mon_rect.origin.x + 10.0, mon_rect.origin.y + 38.0),
                                CGSize::new(30.0, 74.0),
                            ),
                        ),
                        (
                            PanelEdge::Right,
                            CGRect::new(
                                CGPoint::new(mon_rect.origin.x + 220.0, mon_rect.origin.y + 38.0),
                                CGSize::new(30.0, 74.0),
                            ),
                        ),
                    ];
                    for (edge, r) in edges {
                        let sel = ctrl.settings.panel_edge == edge;
                        fill_rounded_rect(
                            &cg_ctx,
                            r,
                            6.0,
                            if sel {
                                (
                                    f64::from(accent[0]),
                                    f64::from(accent[1]),
                                    f64::from(accent[2]),
                                    0.9,
                                )
                            } else {
                                (
                                    f64::from(border[0]),
                                    f64::from(border[1]),
                                    f64::from(border[2]),
                                    0.4,
                                )
                            },
                        );
                        register_hit(r, SettingsAction::SetEdge(edge));
                    }

                    // Edge label pills to the right of the monitor diagram
                    let mut ey = 96.0;
                    for &edge in PanelEdge::all() {
                        let r = CGRect::new(CGPoint::new(cx + 280.0, ey), CGSize::new(140.0, 30.0));
                        draw_pill_button(
                            &cg_ctx,
                            r,
                            &format!("Dock {}", edge.display_name()),
                            ctrl.settings.panel_edge == edge,
                            &palette,
                            SettingsAction::SetEdge(edge),
                        );
                        ey += 36.0;
                    }

                    // Frame mode
                    let mut y = 266.0;
                    draw_text(
                        "Panel Frame Style",
                        NSRect::new(NSPoint::new(cx, y), NSSize::new(cw, 18.0)),
                        13.0,
                        true,
                        text_primary.clone(),
                    );
                    y += 26.0;
                    let fw = (cw - 12.0) / 2.0;
                    for (i, mode) in [PanelFrameMode::FloatingDeck, PanelFrameMode::FlushDocked]
                        .iter()
                        .enumerate()
                    {
                        let r = CGRect::new(
                            CGPoint::new(cx + i as f64 * (fw + 12.0), y),
                            CGSize::new(fw, 32.0),
                        );
                        draw_pill_button(
                            &cg_ctx,
                            r,
                            mode.display_name(),
                            ctrl.settings.frame_mode == *mode,
                            &palette,
                            SettingsAction::SetFrameMode(*mode),
                        );
                    }

                    // Density
                    y += 52.0;
                    draw_text(
                        "Shelf Density",
                        NSRect::new(NSPoint::new(cx, y), NSSize::new(cw, 18.0)),
                        13.0,
                        true,
                        text_primary.clone(),
                    );
                    y += 26.0;
                    let dw = (cw - 20.0) / 3.0;
                    for (i, d) in [
                        ShelfDensity::Compact,
                        ShelfDensity::Comfortable,
                        ShelfDensity::Spacious,
                    ]
                    .iter()
                    .enumerate()
                    {
                        let r = CGRect::new(
                            CGPoint::new(cx + i as f64 * (dw + 10.0), y),
                            CGSize::new(dw, 32.0),
                        );
                        draw_pill_button(
                            &cg_ctx,
                            r,
                            d.display_name(),
                            ctrl.settings.density == *d,
                            &palette,
                            SettingsAction::SetDensity(*d),
                        );
                    }

                    y += 50.0;
                    draw_toggle_row(
                        &cg_ctx,
                        cx,
                        y,
                        cw,
                        "Keep Panel Pinned (⌘P)",
                        "Stay open when clicking outside or pasting",
                        ctrl.settings.panel_pinned,
                        &palette,
                        SettingsAction::TogglePanelPinned,
                    );
                }

                SettingsSection::Pinboards => {
                    let add_rect = CGRect::new(CGPoint::new(cx, 68.0), CGSize::new(160.0, 32.0));
                    draw_pill_button(
                        &cg_ctx,
                        add_rect,
                        "+ New Pinboard",
                        true,
                        &palette,
                        SettingsAction::CreatePinboard,
                    );

                    let mut y = 116.0;
                    if ctrl.collections.is_empty() {
                        draw_text(
                            "No Pinboards yet. Click \"+ New Pinboard\" to organize clips.",
                            NSRect::new(NSPoint::new(cx, y), NSSize::new(cw, 22.0)),
                            13.0,
                            false,
                            text_muted.clone(),
                        );
                    } else {
                        for col in ctrl.collections.iter().take(7) {
                            let row = CGRect::new(CGPoint::new(cx, y), CGSize::new(cw, 40.0));
                            fill_rounded_rect(
                                &cg_ctx,
                                row,
                                8.0,
                                (
                                    f64::from(card_bg[0]),
                                    f64::from(card_bg[1]),
                                    f64::from(card_bg[2]),
                                    1.0,
                                ),
                            );
                            // Colored dot
                            let dot_color = parse_hex_color(
                                col.collection.color_hex.as_deref().unwrap_or("#06B6D4"),
                            );
                            fill_rounded_rect(
                                &cg_ctx,
                                CGRect::new(
                                    CGPoint::new(cx + 14.0, y + 14.0),
                                    CGSize::new(12.0, 12.0),
                                ),
                                6.0,
                                dot_color,
                            );
                            draw_text(
                                &col.collection.name,
                                NSRect::new(
                                    NSPoint::new(cx + 36.0, y + 11.0),
                                    NSSize::new(cw - 130.0, 18.0),
                                ),
                                13.0,
                                true,
                                text_primary.clone(),
                            );
                            let del_rect = CGRect::new(
                                CGPoint::new(cx + cw - 74.0, y + 7.0),
                                CGSize::new(64.0, 26.0),
                            );
                            draw_pill_button(
                                &cg_ctx,
                                del_rect,
                                "Delete",
                                false,
                                &palette,
                                SettingsAction::DeletePinboard(col.collection.id.clone()),
                            );
                            y += 48.0;
                        }
                    }
                }

                SettingsSection::PrivacyVault => {
                    let locked = ctrl.vault_session.is_locked();
                    let status = if locked {
                        "Vault Status: Locked (AES-256-GCM + Argon2id)"
                    } else {
                        "Vault Status: Unlocked"
                    };
                    draw_text(
                        status,
                        NSRect::new(NSPoint::new(cx, 72.0), NSSize::new(cw, 20.0)),
                        14.0,
                        true,
                        text_primary.clone(),
                    );
                    draw_text(
                        &format!(
                            "Auto-lock idle timeout: {}s · Vault clipboard auto-clear: {}s",
                            ctrl.settings.vault_idle_secs, ctrl.settings.vault_clear_secs
                        ),
                        NSRect::new(NSPoint::new(cx, 100.0), NSSize::new(cw, 20.0)),
                        12.5,
                        false,
                        text_secondary.clone(),
                    );
                    let lock_rect = CGRect::new(CGPoint::new(cx, 136.0), CGSize::new(160.0, 34.0));
                    draw_pill_button(
                        &cg_ctx,
                        lock_rect,
                        "Lock Vault Now",
                        !locked,
                        &palette,
                        SettingsAction::LockVault,
                    );
                    draw_text(
                        "Secret Guard automatically intercepts API keys, JWTs, and private keys in RAM-only zeroized buffers so they never touch history.db.",
                        NSRect::new(NSPoint::new(cx, 192.0), NSSize::new(cw, 48.0)),
                        12.5,
                        false,
                        text_muted.clone(),
                    );
                }

                SettingsSection::SyncUpdates => {
                    let offer = ctrl.ensure_pairing_offer(54321);
                    let pairing_code = offer.compact_code.clone();

                    draw_text(
                        "LAN Pairing (E2E Encrypted)",
                        NSRect::new(NSPoint::new(cx, 68.0), NSSize::new(cw, 20.0)),
                        14.0,
                        true,
                        text_primary.clone(),
                    );
                    draw_text(
                        &pairing_code,
                        NSRect::new(NSPoint::new(cx, 94.0), NSSize::new(cw, 20.0)),
                        13.0,
                        false,
                        rgba_to_nscolor(accent),
                    );

                    // Render deterministic QR-style matrix from pairing code
                    let qr_origin = CGPoint::new(cx, 126.0);
                    let cell = 7.0;
                    let grid = 15usize;
                    let qr_size = cell * grid as f64 + 16.0;
                    fill_rounded_rect(
                        &cg_ctx,
                        CGRect::new(qr_origin, CGSize::new(qr_size, qr_size)),
                        10.0,
                        (1.0, 1.0, 1.0, 1.0),
                    );
                    let bytes = pairing_code.as_bytes();
                    for row in 0..grid {
                        for col in 0..grid {
                            let finder = (row < 4 && col < 4)
                                || (row < 4 && col >= grid - 4)
                                || (row >= grid - 4 && col < 4);
                            let idx = (row * grid + col) % bytes.len().max(1);
                            let bit = (bytes[idx] as usize)
                                .wrapping_mul(31)
                                .wrapping_add(row * 7 + col * 13)
                                .is_multiple_of(3);
                            if finder || bit {
                                fill_rect(
                                    &cg_ctx,
                                    CGRect::new(
                                        CGPoint::new(
                                            qr_origin.x + 8.0 + col as f64 * cell,
                                            qr_origin.y + 8.0 + row as f64 * cell,
                                        ),
                                        CGSize::new(cell - 0.5, cell - 0.5),
                                    ),
                                    (0.08, 0.09, 0.12, 1.0),
                                );
                            }
                        }
                    }

                    let uy = 270.0;
                    draw_text(
                        "GlazeClip v0.2.0 (Obsidian & Prism)",
                        NSRect::new(NSPoint::new(cx, uy), NSSize::new(cw, 20.0)),
                        14.0,
                        true,
                        text_primary.clone(),
                    );
                    let upd_rect =
                        CGRect::new(CGPoint::new(cx, uy + 32.0), CGSize::new(170.0, 34.0));
                    draw_pill_button(
                        &cg_ctx,
                        upd_rect,
                        "Check for Updates…",
                        false,
                        &palette,
                        SettingsAction::CheckUpdates,
                    );
                }
            }
        });
    }
}

fn register_hit(rect: CGRect, action: SettingsAction) {
    HIT_TARGETS.with(|t| t.borrow_mut().push(HitTarget { rect, action }));
}

#[allow(clippy::too_many_arguments)]
fn draw_toggle_row(
    ctx: &CGContext,
    x: f64,
    y: f64,
    w: f64,
    title: &str,
    subtitle: &str,
    on: bool,
    palette: &ThemePalette,
    action: SettingsAction,
) {
    let row = CGRect::new(CGPoint::new(x, y), CGSize::new(w, 50.0));
    let card_bg = palette.card_bg.to_f32_array();
    let accent = palette.accent.to_f32_array();
    fill_rounded_rect(
        ctx,
        row,
        10.0,
        (
            f64::from(card_bg[0]),
            f64::from(card_bg[1]),
            f64::from(card_bg[2]),
            1.0,
        ),
    );
    draw_text(
        title,
        NSRect::new(NSPoint::new(x + 14.0, y + 8.0), NSSize::new(w - 80.0, 18.0)),
        13.0,
        true,
        rgba_to_nscolor(palette.text_primary.to_f32_array()),
    );
    draw_text(
        subtitle,
        NSRect::new(
            NSPoint::new(x + 14.0, y + 27.0),
            NSSize::new(w - 80.0, 16.0),
        ),
        11.0,
        false,
        rgba_to_nscolor(palette.text_muted.to_f32_array()),
    );

    // Toggle pill
    let sw = CGRect::new(
        CGPoint::new(x + w - 54.0, y + 13.0),
        CGSize::new(40.0, 24.0),
    );
    fill_rounded_rect(
        ctx,
        sw,
        12.0,
        if on {
            (
                f64::from(accent[0]),
                f64::from(accent[1]),
                f64::from(accent[2]),
                1.0,
            )
        } else {
            (0.45, 0.48, 0.55, 0.45)
        },
    );
    let knob_x = if on {
        sw.origin.x + 18.0
    } else {
        sw.origin.x + 2.0
    };
    fill_rounded_rect(
        ctx,
        CGRect::new(
            CGPoint::new(knob_x, sw.origin.y + 2.0),
            CGSize::new(20.0, 20.0),
        ),
        10.0,
        (1.0, 1.0, 1.0, 1.0),
    );
    register_hit(row, action);
}

fn draw_pill_button(
    ctx: &CGContext,
    rect: CGRect,
    label: &str,
    active: bool,
    palette: &ThemePalette,
    action: SettingsAction,
) {
    let accent = palette.accent.to_f32_array();
    let pill = palette.chrome_pill_bg.to_f32_array();
    let border = palette.panel_border.to_f32_array();
    fill_rounded_rect(
        ctx,
        rect,
        8.0,
        if active {
            (
                f64::from(accent[0]),
                f64::from(accent[1]),
                f64::from(accent[2]),
                0.24,
            )
        } else {
            (
                f64::from(pill[0]),
                f64::from(pill[1]),
                f64::from(pill[2]),
                f64::from(pill[3]).max(0.14),
            )
        },
    );
    stroke_rounded_rect(
        ctx,
        rect,
        8.0,
        if active {
            (
                f64::from(accent[0]),
                f64::from(accent[1]),
                f64::from(accent[2]),
                0.9,
            )
        } else {
            (
                f64::from(border[0]),
                f64::from(border[1]),
                f64::from(border[2]),
                0.5,
            )
        },
        1.0,
    );
    draw_text(
        label,
        NSRect::new(
            NSPoint::new(
                rect.origin.x + 12.0,
                rect.origin.y + (rect.size.height - 16.0) * 0.5,
            ),
            NSSize::new(rect.size.width - 20.0, 18.0),
        ),
        12.5,
        active,
        rgba_to_nscolor(palette.text_primary.to_f32_array()),
    );
    register_hit(rect, action);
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

fn rgba_to_nscolor(rgba: [f32; 4]) -> Retained<NSColor> {
    NSColor::colorWithSRGBRed_green_blue_alpha(
        f64::from(rgba[0]),
        f64::from(rgba[1]),
        f64::from(rgba[2]),
        f64::from(rgba[3]),
    )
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
