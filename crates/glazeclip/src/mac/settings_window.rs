//! Oyenza-grade native macOS `Advanced settings` window (`840×580`, `SIDEBAR_W = 220`, `PAD = 28`),
//! allocated lazily on demand via `open_settings_window()` and completely released on close.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ptr::NonNull;
use std::time::Instant;

use block2::RcBlock;
use glaze_core::icons::GlazeIcon;
use glaze_core::model::Rgba;
use glaze_core::spring::{SpringConfig, SpringState};
use glaze_core::theme::{
    AccentPreset, ColorMode, GlazeTheme, PanelEdge, PanelFrameMode, SettingsSurfaces, ShelfDensity,
    ThemePalette,
};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{define_class, msg_send, AnyThread, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua,
    NSApplication, NSBackingStoreType, NSColor, NSEvent, NSFont, NSFontAttributeName,
    NSForegroundColorAttributeName, NSGraphicsContext, NSLineBreakMode, NSMutableParagraphStyle,
    NSParagraphStyleAttributeName, NSScreen, NSStringDrawing, NSTextAlignment, NSTrackingArea,
    NSTrackingAreaOptions, NSView, NSWindow, NSWindowDelegate, NSWindowStyleMask,
    NSWindowTitleVisibility,
};
use objc2_core_foundation::{CFRetained, CGFloat, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGContext, CGMutablePath};
use objc2_foundation::{
    NSDictionary, NSNotification, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString,
    NSTimer,
};

use crate::mac::detail_window::open_rename_pinboard_window;
use crate::mac::glass::{system_is_dark, system_reduce_motion};
use crate::mac::icons::{draw_brand_icon, draw_icon, next_pinboard_color, pinboard_icon_from_name};
use crate::mac::panel::{apply_theme_and_layout, refresh_strip, with_controller};
use crate::settings::SettingsSection;

const SETTINGS_W: CGFloat = 840.0;
const SETTINGS_H: CGFloat = 580.0;
const SIDEBAR_W: CGFloat = 220.0;
const PAD: CGFloat = 28.0;
const CONTENT_TOP: CGFloat = 68.0;

const NAV_H: CGFloat = 32.0;
const NAV_GAP: CGFloat = 2.0;
const NAV_TILE: CGFloat = 22.0;

const GROUP_R: CGFloat = 10.0;
const GROUP_TITLE_H: CGFloat = 22.0;
const GROUP_GAP: CGFloat = 18.0;
const ROW_H: CGFloat = 42.0;
const ROW_H_SUB: CGFloat = 54.0;
const ROW_PAD: CGFloat = 14.0;

const SWITCH_W: CGFloat = 36.0;
const SWITCH_H: CGFloat = 20.0;
const SWITCH_KNOB: CGFloat = 16.0;

const THEME_COLS: usize = 3;
const THEME_CARD_H: CGFloat = 154.0;
const THEME_PREVIEW_H: CGFloat = 74.0;
const THEME_GAP: CGFloat = 12.0;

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
    ToggleAlwaysShowShortcuts,
    ToggleFetchLinkPreviews,
    ToggleHaptics,
    ToggleLocalControl,
    SetMaxHistory(usize),
    ClearUnpinnedHistory,
    CreatePinboard,
    RenamePinboard(String, String),
    CyclePinboardColor(String),
    MovePinboard(String, i32),
    DeletePinboard(String),
    UnlockVault,
    BiometricUnlockVault,
    GenerateRecoveryPasskey,
    ClearKeychainPasskey,
    ToggleMaskVaultSecrets,
    LockVault,
    ToggleTailscaleAutoSync,
    ToggleUniversalClipboard,
    SyncNow,
    CheckUpdates,
    InstallUpdate,
}

struct HitTarget {
    rect: CGRect,
    action: SettingsAction,
}

thread_local! {
    static SETTINGS_WIN: RefCell<Option<SettingsWindowHandle>> = const { RefCell::new(None) };
    static HIT_TARGETS: RefCell<Vec<HitTarget>> = const { RefCell::new(Vec::new()) };
    static HOVER_PT: Cell<Option<(f64, f64)>> = const { Cell::new(None) };
    static HOVER_HIT_IDX: Cell<Option<usize>> = const { Cell::new(None) };
    static CONTENT_SCROLL: Cell<f64> = const { Cell::new(0.0) };
    static MAX_CONTENT_SCROLL: Cell<f64> = const { Cell::new(0.0) };
    static SWITCH_SPRINGS: RefCell<HashMap<&'static str, SpringState>> = RefCell::new(HashMap::new());
    static SETTINGS_ANIM_TIMER: RefCell<Option<Retained<NSTimer>>> = const { RefCell::new(None) };
    static SETTINGS_LAST_TICK: Cell<Option<Instant>> = const { Cell::new(None) };
}

fn switch_spring_value(switch_id: &'static str, on: bool) -> f64 {
    let desired = if on { 1.0_f32 } else { 0.0_f32 };
    let (val, should_wake) = SWITCH_SPRINGS.with(|map| {
        let mut m = map.borrow_mut();
        let entry = m
            .entry(switch_id)
            .or_insert_with(|| SpringState::new(desired));
        let mut wake = false;
        if (entry.target - desired).abs() > 0.01 {
            entry.set_target(desired);
            wake = true;
        }
        (entry.value.clamp(0.0, 1.0) as f64, wake)
    });
    if should_wake {
        wake_settings_anim_driver();
    }
    val
}

fn stop_settings_anim_driver() {
    SETTINGS_ANIM_TIMER.with(|slot| {
        if let Some(t) = slot.borrow_mut().take() {
            t.invalidate();
        }
    });
    SETTINGS_LAST_TICK.set(None);
}

fn wake_settings_anim_driver() {
    let running = SETTINGS_ANIM_TIMER.with(|slot| slot.borrow().is_some());
    if running {
        return;
    }
    SETTINGS_LAST_TICK.set(Some(Instant::now()));

    let block = RcBlock::new(move |timer: NonNull<NSTimer>| {
        let now = Instant::now();
        let dt = SETTINGS_LAST_TICK
            .get()
            .map(|prev| now.duration_since(prev).as_secs_f32())
            .unwrap_or(1.0 / 120.0)
            .clamp(0.001, 0.033);
        SETTINGS_LAST_TICK.set(Some(now));

        let rm = system_reduce_motion() || with_controller(|c| c.reduce_motion).unwrap_or(false);

        let any_moving = SWITCH_SPRINGS.with(|map| {
            let mut moving = false;
            for sp in map.borrow_mut().values_mut() {
                if sp.step(dt, SpringConfig::SNAPPY, rm) {
                    moving = true;
                }
            }
            moving
        });

        let open = SETTINGS_WIN.with(|slot| {
            if let Some(h) = slot.borrow().as_ref() {
                h.content_view.setNeedsDisplay(true);
                true
            } else {
                false
            }
        });

        if !any_moving || !open {
            unsafe { timer.as_ref().invalidate() };
            SETTINGS_ANIM_TIMER.with(|slot| {
                *slot.borrow_mut() = None;
            });
            SETTINGS_LAST_TICK.set(None);
        }
    });

    let timer =
        unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(1.0 / 120.0, true, &block) };
    SETTINGS_ANIM_TIMER.with(|slot| {
        *slot.borrow_mut() = Some(timer);
    });
}

/// Returns `true` if the native Settings window is currently open or key.
pub fn is_settings_window_open() -> bool {
    SETTINGS_WIN.with(|slot| {
        slot.borrow()
            .as_ref()
            .is_some_and(|h| h.window.isVisible() || h.window.isKeyWindow())
    })
}

/// Opens (or brings to front) the native `Advanced settings` window. Allocated lazily for zero idle RAM.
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

    CONTENT_SCROLL.set(0.0);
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
    window.setTitle(&NSString::from_str("Advanced settings"));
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
            stop_settings_anim_driver();
            SWITCH_SPRINGS.with(|m| m.borrow_mut().clear());
            with_controller(|ctrl| {
                ctrl.settings_open = false;
            });
            HIT_TARGETS.with(|t| t.borrow_mut().clear());
            HOVER_PT.set(None);
            HOVER_HIT_IDX.set(None);
            CONTENT_SCROLL.set(0.0);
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

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, event: &NSEvent) {
            self.handle_mouse_moved(event);
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            if HOVER_PT.get().is_some() || HOVER_HIT_IDX.get().is_some() {
                HOVER_PT.set(None);
                HOVER_HIT_IDX.set(None);
                self.setNeedsDisplay(true);
            }
        }

        #[unsafe(method(scrollWheel:))]
        fn scroll_wheel(&self, event: &NSEvent) {
            let max_scroll = MAX_CONTENT_SCROLL.get();
            if max_scroll <= 0.0 {
                return;
            }
            let next = (CONTENT_SCROLL.get() - event.scrollingDeltaY()).clamp(0.0, max_scroll);
            if (next - CONTENT_SCROLL.get()).abs() > 0.2 {
                CONTENT_SCROLL.set(next);
                self.setNeedsDisplay(true);
            }
        }
    }
);

impl GlazeSettingsView {
    fn new(mtm: MainThreadMarker, frame: NSRect) -> Retained<Self> {
        let view: Retained<Self> = unsafe { msg_send![Self::alloc(mtm), initWithFrame: frame] };
        view.setWantsLayer(true);
        let opts = NSTrackingAreaOptions::MouseMoved
            | NSTrackingAreaOptions::MouseEnteredAndExited
            | NSTrackingAreaOptions::ActiveInKeyWindow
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
        HOVER_PT.set(Some((pt.x, pt.y)));

        let idx = HIT_TARGETS.with(|targets| {
            for (i, t) in targets.borrow().iter().enumerate().rev() {
                if point_in_rect(pt, t.rect) {
                    return Some(i);
                }
            }
            None
        });
        if idx != HOVER_HIT_IDX.get() {
            HOVER_HIT_IDX.set(idx);
            self.setNeedsDisplay(true);
        }
    }

    fn handle_click(&self, event: &NSEvent) {
        let win_pt = event.locationInWindow();
        let pt = self.convertPoint_fromView(win_pt, None);

        let matched = HIT_TARGETS.with(|targets| {
            for t in targets.borrow().iter().rev() {
                if point_in_rect(pt, t.rect) {
                    return Some(t.action.clone());
                }
            }
            None
        });

        let Some(action) = matched else {
            return;
        };

        let mut needs_panel_update = false;
        let mut needs_strip_refresh = false;
        let mut open_rename: Option<(String, String)> = None;
        let mut open_vault_unlock = false;
        let mut trigger_bio_unlock = false;
        let mut generated_recovery: Option<zeroize::Zeroizing<String>> = None;
        with_controller(|ctrl| match action {
            SettingsAction::SelectSection(sec) => {
                if ctrl.active_settings_section != sec {
                    ctrl.active_settings_section = sec;
                    CONTENT_SCROLL.set(0.0);
                }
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
                let next = !ctrl.settings.launch_at_login;
                match crate::mac::autostart::set_launch_at_login(next) {
                    Ok(()) => {
                        ctrl.set_launch_at_login(next);
                        ctrl.toast_message = Some(if next {
                            "Launch at Login enabled".to_string()
                        } else {
                            "Launch at Login disabled".to_string()
                        });
                    }
                    Err(e) => {
                        ctrl.toast_message = Some(format!("Launch at Login failed: {e}"));
                    }
                }
                needs_strip_refresh = true;
            }
            SettingsAction::TogglePlainText => {
                ctrl.set_always_plain_text(!ctrl.settings.always_plain_text);
            }
            SettingsAction::ToggleAutoStrip => {
                ctrl.set_auto_strip_tracking_url(!ctrl.settings.auto_strip_tracking_url);
            }
            SettingsAction::ToggleAlwaysShowShortcuts => {
                ctrl.set_always_show_shortcuts(!ctrl.settings.always_show_shortcuts);
                needs_strip_refresh = true;
            }
            SettingsAction::ToggleFetchLinkPreviews => {
                ctrl.set_fetch_link_previews(!ctrl.settings.fetch_link_previews);
            }
            SettingsAction::ToggleLocalControl => {
                ctrl.set_allow_local_control(!ctrl.settings.allow_local_control);
            }
            SettingsAction::ToggleHaptics => {
                ctrl.set_haptics_enabled(!ctrl.settings.haptics_enabled);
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
            SettingsAction::RenamePinboard(id, cur_name) => {
                open_rename = Some((id, cur_name));
            }
            SettingsAction::CyclePinboardColor(id) => {
                let cur = ctrl
                    .collections
                    .iter()
                    .find(|c| c.collection.id == id)
                    .and_then(|c| c.collection.color_hex.clone());
                let next = next_pinboard_color(cur.as_deref());
                let _ = ctrl.set_collection_style(&id, Some(next), None);
                needs_strip_refresh = true;
            }
            SettingsAction::MovePinboard(id, delta) => {
                let _ = ctrl.reorder_collection(&id, delta);
                needs_strip_refresh = true;
            }
            SettingsAction::DeletePinboard(id) => {
                let _ = ctrl.delete_collection(&id);
                needs_panel_update = true;
            }
            SettingsAction::UnlockVault => {
                open_vault_unlock = true;
            }
            SettingsAction::BiometricUnlockVault => {
                trigger_bio_unlock = true;
            }
            SettingsAction::GenerateRecoveryPasskey => {
                if ctrl.vault_session.is_locked() {
                    open_vault_unlock = true;
                } else {
                    match ctrl.generate_and_store_recovery_passkey() {
                        Ok(pk) => generated_recovery = Some(pk),
                        Err(e) => {
                            ctrl.toast_message = Some(e);
                            needs_strip_refresh = true;
                        }
                    }
                }
            }
            SettingsAction::ClearKeychainPasskey => {
                use glaze_crypto::OsSecretStore;
                let _ = crate::mac::keychain::MacSecretStore::new().clear_master_key();
                ctrl.toast_message = Some("Cleared Touch ID / Keychain key".to_string());
                needs_strip_refresh = true;
            }
            SettingsAction::ToggleMaskVaultSecrets => {
                ctrl.set_mask_vault_secrets(!ctrl.settings.mask_vault_secrets);
                needs_strip_refresh = true;
            }
            SettingsAction::LockVault => {
                ctrl.lock_vault();
                needs_panel_update = true;
            }
            SettingsAction::ToggleTailscaleAutoSync => {
                let next = !ctrl.settings.tailscale_auto_sync;
                ctrl.set_tailscale_auto_sync(next);
                crate::mac::app::set_tailscale_sync_enabled(next);
                ctrl.toast_message = Some(if next {
                    "Tailscale Auto-Sync enabled".to_string()
                } else {
                    "Tailscale Auto-Sync paused".to_string()
                });
                needs_strip_refresh = true;
            }
            SettingsAction::ToggleUniversalClipboard => {
                let next = !ctrl.settings.universal_clipboard;
                ctrl.set_universal_clipboard(next);
                ctrl.toast_message = Some(if next {
                    "Universal Clipboard enabled".to_string()
                } else {
                    "Universal Clipboard disabled".to_string()
                });
                needs_strip_refresh = true;
            }
            SettingsAction::SyncNow => {
                crate::mac::app::trigger_sync_now();
                ctrl.toast_message = Some("Syncing Tailscale devices…".to_string());
                needs_strip_refresh = true;
            }
            SettingsAction::CheckUpdates => {
                crate::mac::app::trigger_check_updates();
                ctrl.toast_message = Some("Checking GitHub for updates…".to_string());
                needs_strip_refresh = true;
            }
            SettingsAction::InstallUpdate => {
                crate::mac::app::trigger_install_update();
                needs_strip_refresh = true;
            }
        });

        if open_vault_unlock {
            crate::mac::detail_window::open_unlock_vault_window();
        }
        if trigger_bio_unlock {
            crate::mac::detail_window::trigger_biometric_vault_unlock();
        }
        if let Some(pk) = generated_recovery {
            crate::mac::detail_window::open_recovery_passkey_window(pk);
        }
        if let Some((id, name)) = open_rename {
            open_rename_pinboard_window(id, name);
        }
        if needs_panel_update {
            apply_theme_and_layout();
        } else if needs_strip_refresh {
            refresh_strip();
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
        let hover_pt = HOVER_PT.get().map(|(x, y)| NSPoint::new(x, y));

        HIT_TARGETS.with(|t| t.borrow_mut().clear());

        with_controller(|ctrl| {
            let palette = ctrl.palette(sys_dark);
            let is_light = palette.is_light;
            let sf = SettingsSurfaces::for_appearance(is_light);

            // 1. Window ground + Sidebar background + 1px divider rule
            fill_rect(
                &cg_ctx,
                CGRect::new(
                    CGPoint::new(0.0, 0.0),
                    CGSize::new(bounds.size.width, bounds.size.height),
                ),
                rgba_tuple(sf.ground),
            );
            fill_rect(
                &cg_ctx,
                CGRect::new(
                    CGPoint::new(0.0, 0.0),
                    CGSize::new(SIDEBAR_W, bounds.size.height),
                ),
                rgba_tuple(sf.sidebar),
            );
            fill_rect(
                &cg_ctx,
                CGRect::new(
                    CGPoint::new(SIDEBAR_W - 1.0, 0.0),
                    CGSize::new(1.0, bounds.size.height),
                ),
                rgba_tuple(sf.rule),
            );

            // 2. Sidebar (Oyenza Studio layout: 22×22 icon + "Advanced settings", colored tiles, About at bottom)
            paint_sidebar(&cg_ctx, ctrl, bounds.size.height, &sf, is_light, hover_pt);

            // 3. Content header
            let cx = SIDEBAR_W + PAD;
            let cw = bounds.size.width - SIDEBAR_W - PAD * 2.0;
            draw_text_styled(
                ctrl.active_settings_section.display_name(),
                NSRect::new(NSPoint::new(cx, 22.0), NSSize::new(cw, 30.0)),
                22.0,
                true,
                false,
                NSTextAlignment::Left,
                rgba_ns(sf.text_primary),
            );

            // 4. Clipped scrollable content region
            let view_rect = CGRect::new(
                CGPoint::new(SIDEBAR_W + 1.0, CONTENT_TOP),
                CGSize::new(
                    bounds.size.width - SIDEBAR_W - 1.0,
                    bounds.size.height - CONTENT_TOP,
                ),
            );
            let scroll = CONTENT_SCROLL.get();
            if scroll > 0.5 {
                fill_rect(
                    &cg_ctx,
                    CGRect::new(
                        CGPoint::new(SIDEBAR_W + 1.0, CONTENT_TOP),
                        CGSize::new(bounds.size.width - SIDEBAR_W - 1.0, 1.0),
                    ),
                    rgba_tuple(sf.rule),
                );
            }

            CGContext::save_g_state(Some(&cg_ctx));
            CGContext::clip_to_rect(Some(&cg_ctx), view_rect);

            let start_y = CONTENT_TOP + 6.0 - scroll;
            let end_y = match ctrl.active_settings_section {
                SettingsSection::General => {
                    paint_general_section(&cg_ctx, ctrl, cx, start_y, cw, &sf, is_light, hover_pt)
                }
                SettingsSection::Appearance => paint_appearance_section(
                    &cg_ctx, ctrl, cx, start_y, cw, &sf, is_light, hover_pt,
                ),
                SettingsSection::PanelDock => paint_panel_dock_section(
                    &cg_ctx, ctrl, cx, start_y, cw, &sf, is_light, hover_pt,
                ),
                SettingsSection::Pinboards => {
                    paint_pinboards_section(&cg_ctx, ctrl, cx, start_y, cw, &sf, is_light, hover_pt)
                }
                SettingsSection::PrivacyVault => paint_privacy_vault_section(
                    &cg_ctx, ctrl, cx, start_y, cw, &sf, is_light, hover_pt,
                ),
                SettingsSection::SyncUpdates => paint_sync_updates_section(
                    &cg_ctx, ctrl, cx, start_y, cw, &sf, is_light, hover_pt,
                ),
                SettingsSection::About => paint_about_section(&cg_ctx, cx, start_y, cw, &sf),
            };

            CGContext::restore_g_state(Some(&cg_ctx));

            let content_h = (end_y + scroll) - (CONTENT_TOP + 6.0);
            let max_scroll = (content_h - view_rect.size.height + 24.0).max(0.0);
            MAX_CONTENT_SCROLL.set(max_scroll);
            if scroll > max_scroll {
                CONTENT_SCROLL.set(max_scroll);
            }
        });
    }
}

fn paint_sidebar(
    ctx: &CGContext,
    ctrl: &crate::controller::AppController,
    win_h: CGFloat,
    sf: &SettingsSurfaces,
    is_light: bool,
    hover_pt: Option<NSPoint>,
) {
    // Top header below macOS traffic lights: 22×22 GlazeClip app icon + bold "Advanced settings"
    let top_y = 38.0;
    let icon_rect = CGRect::new(CGPoint::new(18.0, top_y), CGSize::new(22.0, 22.0));
    draw_brand_icon(ctx, icon_rect);
    draw_text_styled(
        "Advanced settings",
        NSRect::new(
            NSPoint::new(48.0, top_y + 2.0),
            NSSize::new(SIDEBAR_W - 60.0, 20.0),
        ),
        14.0,
        true,
        false,
        NSTextAlignment::Left,
        rgba_ns(sf.text_primary),
    );

    // Main sidebar sections (6 items)
    let mut sy = 76.0;
    for &sec in SettingsSection::sidebar_main() {
        let row = CGRect::new(CGPoint::new(10.0, sy), CGSize::new(SIDEBAR_W - 20.0, NAV_H));
        paint_sidebar_row(
            ctx,
            row,
            sec,
            ctrl.active_settings_section == sec,
            hover_pt.is_some_and(|p| point_in_rect(p, row)),
            sf,
            is_light,
        );
        sy += NAV_H + NAV_GAP;
    }

    // Bottom-pinned About row
    let about_row = CGRect::new(
        CGPoint::new(10.0, win_h - 14.0 - NAV_H),
        CGSize::new(SIDEBAR_W - 20.0, NAV_H),
    );
    paint_sidebar_row(
        ctx,
        about_row,
        SettingsSection::About,
        ctrl.active_settings_section == SettingsSection::About,
        hover_pt.is_some_and(|p| point_in_rect(p, about_row)),
        sf,
        is_light,
    );
}

fn paint_sidebar_row(
    ctx: &CGContext,
    row: CGRect,
    sec: SettingsSection,
    active: bool,
    hovered: bool,
    sf: &SettingsSurfaces,
    is_light: bool,
) {
    if active {
        let sel_bg = if is_light {
            (0.0, 0.0, 0.0, 0.09)
        } else {
            (1.0, 1.0, 1.0, 0.12)
        };
        fill_rounded_rect(ctx, row, 8.0, sel_bg);
    } else if hovered {
        let hov_bg = if is_light {
            (0.0, 0.0, 0.0, 0.045)
        } else {
            (1.0, 1.0, 1.0, 0.055)
        };
        fill_rounded_rect(ctx, row, 8.0, hov_bg);
    }

    // 22×22 macOS System Settings rounded colored icon tile with crisp white vector glyph
    let tile = CGRect::new(
        CGPoint::new(row.origin.x + 8.0, row.origin.y + (NAV_H - NAV_TILE) * 0.5),
        CGSize::new(NAV_TILE, NAV_TILE),
    );
    fill_rounded_rect(ctx, tile, 6.0, rgba_tuple(sec.badge_color()));
    let glyph = CGRect::new(
        CGPoint::new(tile.origin.x + 4.0, tile.origin.y + 4.0),
        CGSize::new(14.0, 14.0),
    );
    draw_icon(ctx, sec.icon(), glyph, (1.0, 1.0, 1.0, 0.98));

    let tx = tile.origin.x + tile.size.width + 10.0;
    let color = if active {
        rgba_ns(sf.text_primary)
    } else {
        rgba_ns(sf.text_secondary)
    };
    draw_text_styled(
        sec.display_name(),
        NSRect::new(
            NSPoint::new(tx, row.origin.y + 7.5),
            NSSize::new(row.origin.x + row.size.width - tx - 6.0, 18.0),
        ),
        13.0,
        active,
        false,
        NSTextAlignment::Left,
        color,
    );

    register_hit(row, SettingsAction::SelectSection(sec));
}

#[allow(clippy::too_many_arguments)]
fn paint_general_section(
    ctx: &CGContext,
    ctrl: &crate::controller::AppController,
    x: CGFloat,
    mut y: CGFloat,
    w: CGFloat,
    sf: &SettingsSurfaces,
    is_light: bool,
    hover_pt: Option<NSPoint>,
) -> CGFloat {
    // 1. Top hero card: 44×44 GlazeClip icon + bold "GlazeClip" + "Version 0.3.0" + right-aligned blue "Check now"
    let hero = CGRect::new(CGPoint::new(x, y), CGSize::new(w, 72.0));
    fill_rounded_rect(ctx, hero, GROUP_R, rgba_tuple(sf.group));
    draw_brand_icon(
        ctx,
        CGRect::new(CGPoint::new(x + ROW_PAD, y + 14.0), CGSize::new(44.0, 44.0)),
    );
    draw_text_styled(
        "GlazeClip",
        NSRect::new(
            NSPoint::new(x + 70.0, y + 17.0),
            NSSize::new(w - 200.0, 20.0),
        ),
        15.0,
        true,
        false,
        NSTextAlignment::Left,
        rgba_ns(sf.text_primary),
    );
    let upd_st = crate::mac::app::update_state();
    let (hero_sub, hero_btn_label, hero_btn_w, hero_action) = match &upd_st {
        crate::updater::UpdateState::Available { version, .. } => (
            format!(
                "Version {} · Update v{version} ready on GitHub",
                crate::updater::CURRENT_APP_VERSION
            ),
            format!("Update v{version}"),
            116.0,
            SettingsAction::InstallUpdate,
        ),
        crate::updater::UpdateState::Checking => (
            format!(
                "Version {} · Checking GitHub…",
                crate::updater::CURRENT_APP_VERSION
            ),
            "Checking…".to_string(),
            98.0,
            SettingsAction::CheckUpdates,
        ),
        crate::updater::UpdateState::Downloading { version } => (
            format!("Downloading & verifying v{version}…"),
            "Downloading…".to_string(),
            112.0,
            SettingsAction::InstallUpdate,
        ),
        crate::updater::UpdateState::Installing { version } => (
            format!("Installing v{version} & restarting…"),
            "Installing…".to_string(),
            104.0,
            SettingsAction::InstallUpdate,
        ),
        crate::updater::UpdateState::UpToDate { current } => (
            format!("Version {current} · Up to date"),
            "Check now".to_string(),
            96.0,
            SettingsAction::CheckUpdates,
        ),
        crate::updater::UpdateState::Error { message } => (
            message.clone(),
            "Retry".to_string(),
            84.0,
            SettingsAction::CheckUpdates,
        ),
        crate::updater::UpdateState::Idle => (
            format!("Version {}", crate::updater::CURRENT_APP_VERSION),
            "Check now".to_string(),
            96.0,
            SettingsAction::CheckUpdates,
        ),
    };
    draw_text_styled(
        &hero_sub,
        NSRect::new(
            NSPoint::new(x + 70.0, y + 38.0),
            NSSize::new((w - 86.0 - hero_btn_w).max(120.0), 17.0),
        ),
        12.0,
        false,
        true,
        NSTextAlignment::Left,
        rgba_ns(sf.text_muted),
    );
    let check_btn = CGRect::new(
        CGPoint::new(x + w - ROW_PAD - hero_btn_w, y + 22.0),
        CGSize::new(hero_btn_w, 28.0),
    );
    draw_accent_button(
        ctx,
        check_btn,
        &hero_btn_label,
        sf,
        hover_pt.is_some_and(|p| point_in_rect(p, check_btn)),
        hero_action,
    );
    y += 72.0 + GROUP_GAP;

    // 2. Startup & clipboard grouped card (7 spring toggle rows + history limit picker)
    y = draw_group_caption(ctx, x, y, w, "Behavior", sf);
    let card_h = ROW_H_SUB * 7.0 + ROW_H_SUB;
    let card = CGRect::new(CGPoint::new(x, y), CGSize::new(w, card_h));
    fill_rounded_rect(ctx, card, GROUP_R, rgba_tuple(sf.group));

    let rows: [(&'static str, &str, &str, bool, SettingsAction); 7] = [
        (
            "launch_at_login",
            "Start at login",
            "Opens GlazeClip silently in the menu bar when you log in",
            ctrl.settings.launch_at_login,
            SettingsAction::ToggleLaunchAtLogin,
        ),
        (
            "plain_text",
            "Paste as plain text",
            "Strips rich formatting by default (Shift+Return inverts)",
            ctrl.settings.always_plain_text,
            SettingsAction::TogglePlainText,
        ),
        (
            "auto_strip",
            "Auto-strip tracking URLs",
            "Removes utm_*, fbclid, and gclid parameters on copy",
            ctrl.settings.auto_strip_tracking_url,
            SettingsAction::ToggleAutoStrip,
        ),
        (
            "panel_pinned_general",
            "Keep panel pinned",
            "Keeps the shelf open when clicking outside or pasting (⌘P)",
            ctrl.settings.panel_pinned,
            SettingsAction::TogglePanelPinned,
        ),
        (
            "always_show_shortcuts",
            "Always show ⌘1–⌘9 badges",
            "Keep quick-paste shortcut numbers visible without holding ⌘",
            ctrl.settings.always_show_shortcuts,
            SettingsAction::ToggleAlwaysShowShortcuts,
        ),
        (
            "fetch_link_previews",
            "Fetch rich Link previews (public HTTPS)",
            "Downloads Open Graph titles, thumbnails, and favicons safely",
            ctrl.settings.fetch_link_previews,
            SettingsAction::ToggleFetchLinkPreviews,
        ),
        (
            "haptics_enabled",
            "Trackpad Haptic feedback",
            "Subtle tactile Force Touch tap on copy, paste, and actions",
            ctrl.settings.haptics_enabled,
            SettingsAction::ToggleHaptics,
        ),
    ];

    let mut ry = y;
    for (i, (id, title, sub, on, action)) in rows.into_iter().enumerate() {
        if i > 0 {
            draw_row_divider(ctx, x, ry, w, sf);
        }
        draw_switch_row(
            ctx,
            CGRect::new(CGPoint::new(x, ry), CGSize::new(w, ROW_H_SUB)),
            id,
            title,
            Some(sub),
            on,
            sf,
            is_light,
            hover_pt,
            action,
        );
        ry += ROW_H_SUB;
    }

    // History limit row with segmented pill picker inside the same grouped card
    draw_row_divider(ctx, x, ry, w, sf);
    let lim_row = CGRect::new(CGPoint::new(x, ry), CGSize::new(w, ROW_H_SUB));
    draw_row_labels(
        lim_row,
        "History limit",
        Some("Maximum unpinned clips kept in local SQLite history"),
        230.0,
        sf,
    );
    let limits = [250usize, 500, 1000, 2500];
    let labels = ["250", "500", "1000", "2500"];
    let sel_lim = limits
        .iter()
        .position(|&l| l == ctrl.settings.max_history_clips);
    let picker_w = 216.0;
    let picker_r = CGRect::new(
        CGPoint::new(x + w - ROW_PAD - picker_w, ry + (ROW_H_SUB - 26.0) * 0.5),
        CGSize::new(picker_w, 26.0),
    );
    draw_segmented_picker(
        ctx,
        picker_r,
        &labels,
        sel_lim,
        sf,
        is_light,
        hover_pt,
        |idx| SettingsAction::SetMaxHistory(limits[idx]),
    );
    y += card_h + GROUP_GAP;

    // 3. Maintenance group
    y = draw_group_caption(ctx, x, y, w, "Maintenance", sf);
    let maint = CGRect::new(CGPoint::new(x, y), CGSize::new(w, ROW_H_SUB));
    fill_rounded_rect(ctx, maint, GROUP_R, rgba_tuple(sf.group));
    draw_row_labels(
        maint,
        "Clear unpinned history",
        Some("Removes unpinned clips not assigned to any Pinboard"),
        130.0,
        sf,
    );
    let clr_r = CGRect::new(
        CGPoint::new(x + w - ROW_PAD - 104.0, y + (ROW_H_SUB - 28.0) * 0.5),
        CGSize::new(104.0, 28.0),
    );
    draw_danger_button(
        ctx,
        clr_r,
        "Clear history",
        hover_pt.is_some_and(|p| point_in_rect(p, clr_r)),
        SettingsAction::ClearUnpinnedHistory,
    );
    y + ROW_H_SUB + 12.0
}

#[allow(clippy::too_many_arguments)]
fn paint_appearance_section(
    ctx: &CGContext,
    ctrl: &crate::controller::AppController,
    x: CGFloat,
    mut y: CGFloat,
    w: CGFloat,
    sf: &SettingsSurfaces,
    is_light: bool,
    hover_pt: Option<NSPoint>,
) -> CGFloat {
    // 1. 3-column Visual Theme Preview Cards (Oyenza Studio exact grid)
    y = draw_group_caption(ctx, x, y, w, "Theme", sf);
    let themes = GlazeTheme::all();
    let cols = THEME_COLS as f64;
    let card_w = ((w - (cols - 1.0) * THEME_GAP) / cols).floor();
    let rows = themes.len().div_ceil(THEME_COLS);

    for (i, &theme) in themes.iter().enumerate() {
        let col = (i % THEME_COLS) as f64;
        let row = (i / THEME_COLS) as f64;
        let card = CGRect::new(
            CGPoint::new(
                x + col * (card_w + THEME_GAP),
                y + row * (THEME_CARD_H + THEME_GAP),
            ),
            CGSize::new(card_w, THEME_CARD_H),
        );
        let active = ctrl.settings.theme == theme;
        let hovered = hover_pt.is_some_and(|p| point_in_rect(p, card));

        fill_rounded_rect(
            ctx,
            card,
            GROUP_R,
            rgba_tuple(if hovered && !active {
                sf.hover
            } else {
                sf.group
            }),
        );
        if active {
            stroke_rounded_rect(
                ctx,
                CGRect::new(
                    CGPoint::new(card.origin.x + 1.0, card.origin.y + 1.0),
                    CGSize::new(card.size.width - 2.0, card.size.height - 2.0),
                ),
                GROUP_R - 1.0,
                rgba_tuple(sf.blue),
                2.0,
            );
        } else {
            stroke_rounded_rect(ctx, card, GROUP_R, rgba_tuple(sf.edge), 1.0);
        }

        // Miniature desktop + GlazeClip panel preview
        let screen = CGRect::new(
            CGPoint::new(card.origin.x + 10.0, card.origin.y + 10.0),
            CGSize::new(card.size.width - 20.0, THEME_PREVIEW_H),
        );
        paint_theme_mini_preview(ctx, theme, screen, sf);

        let tx = card.origin.x + 12.0;
        let ty = screen.origin.y + screen.size.height + 10.0;
        let title_w = card.size.width - 24.0 - if active { 22.0 } else { 0.0 };
        draw_text_styled(
            theme.display_name(),
            NSRect::new(NSPoint::new(tx, ty), NSSize::new(title_w, 18.0)),
            13.0,
            true,
            false,
            NSTextAlignment::Left,
            rgba_ns(sf.text_primary),
        );

        // Blue circular checkmark badge when active
        if active {
            let dot = CGRect::new(
                CGPoint::new(card.origin.x + card.size.width - 26.0, ty + 1.0),
                CGSize::new(16.0, 16.0),
            );
            fill_rounded_rect(ctx, dot, 8.0, rgba_tuple(sf.blue));
            draw_icon(
                ctx,
                GlazeIcon::Check,
                CGRect::new(
                    CGPoint::new(dot.origin.x + 3.0, dot.origin.y + 3.0),
                    CGSize::new(10.0, 10.0),
                ),
                (1.0, 1.0, 1.0, 1.0),
            );
        }

        // Subtitle wrapped neatly inside card
        draw_wrapped_text(
            theme.subtitle(),
            NSRect::new(
                NSPoint::new(tx, ty + 20.0),
                NSSize::new(card.size.width - 24.0, 34.0),
            ),
            11.0,
            rgba_ns(sf.text_muted),
        );

        register_hit(card, SettingsAction::SetTheme(theme));
    }

    y += rows as f64 * THEME_CARD_H + (rows.saturating_sub(1) as f64) * THEME_GAP + GROUP_GAP;

    // 2. Grouped card: Color mode, Accent dots, Shelf density
    y = draw_group_caption(ctx, x, y, w, "Colors & Density", sf);
    let group_h = ROW_H * 3.0;
    let group = CGRect::new(CGPoint::new(x, y), CGSize::new(w, group_h));
    fill_rounded_rect(ctx, group, GROUP_R, rgba_tuple(sf.group));

    // Row 1: Color mode (System | Dark | Light)
    let mut ry = y;
    let r1 = CGRect::new(CGPoint::new(x, ry), CGSize::new(w, ROW_H));
    draw_row_labels(r1, "Color mode", None, 210.0, sf);
    let modes = [ColorMode::System, ColorMode::Dark, ColorMode::Light];
    let mode_names = ["System", "Dark", "Light"];
    let sel_mode = modes.iter().position(|&m| m == ctrl.settings.color_mode);
    draw_segmented_picker(
        ctx,
        CGRect::new(
            CGPoint::new(x + w - ROW_PAD - 196.0, ry + (ROW_H - 26.0) * 0.5),
            CGSize::new(196.0, 26.0),
        ),
        &mode_names,
        sel_mode,
        sf,
        is_light,
        hover_pt,
        |idx| SettingsAction::SetColorMode(modes[idx]),
    );
    ry += ROW_H;

    // Row 2: Accent color dots
    draw_row_divider(ctx, x, ry, w, sf);
    let r2 = CGRect::new(CGPoint::new(x, ry), CGSize::new(w, ROW_H));
    draw_row_labels(r2, "Accent", None, 220.0, sf);
    let accents = AccentPreset::all();
    let dot_sz = 20.0;
    let dot_gap = 8.0;
    let total_dots_w = accents.len() as f64 * dot_sz + (accents.len() - 1) as f64 * dot_gap;
    let mut dx = x + w - ROW_PAD - total_dots_w;
    let dy = ry + (ROW_H - dot_sz) * 0.5;
    for &preset in accents {
        let dr = CGRect::new(CGPoint::new(dx, dy), CGSize::new(dot_sz, dot_sz));
        fill_rounded_rect(ctx, dr, dot_sz * 0.5, rgba_tuple(preset.rgba()));
        if ctrl.settings.accent == preset {
            stroke_rounded_rect(
                ctx,
                CGRect::new(
                    CGPoint::new(dx - 2.0, dy - 2.0),
                    CGSize::new(dot_sz + 4.0, dot_sz + 4.0),
                ),
                (dot_sz + 4.0) * 0.5,
                rgba_tuple(sf.blue),
                1.8,
            );
            fill_rounded_rect(
                ctx,
                CGRect::new(CGPoint::new(dx + 7.0, dy + 7.0), CGSize::new(6.0, 6.0)),
                3.0,
                (1.0, 1.0, 1.0, 0.96),
            );
        }
        register_hit(dr, SettingsAction::SetAccent(preset));
        dx += dot_sz + dot_gap;
    }
    ry += ROW_H;

    // Row 3: Shelf density (Compact | Comfortable | Spacious)
    draw_row_divider(ctx, x, ry, w, sf);
    let r3 = CGRect::new(CGPoint::new(x, ry), CGSize::new(w, ROW_H));
    draw_row_labels(r3, "Shelf density", None, 250.0, sf);
    let densities = [
        ShelfDensity::Compact,
        ShelfDensity::Comfortable,
        ShelfDensity::Spacious,
    ];
    let density_names = ["Compact", "Comfortable", "Spacious"];
    let sel_dens = densities.iter().position(|&d| d == ctrl.settings.density);
    draw_segmented_picker(
        ctx,
        CGRect::new(
            CGPoint::new(x + w - ROW_PAD - 246.0, ry + (ROW_H - 26.0) * 0.5),
            CGSize::new(246.0, 26.0),
        ),
        &density_names,
        sel_dens,
        sf,
        is_light,
        hover_pt,
        |idx| SettingsAction::SetDensity(densities[idx]),
    );

    y + group_h + 12.0
}

/// Paints a miniature desktop wallpaper (`#3B4A7A`) and GlazeClip panel preview inside `screen`.
fn paint_theme_mini_preview(
    ctx: &CGContext,
    theme: GlazeTheme,
    screen: CGRect,
    sf: &SettingsSurfaces,
) {
    CGContext::save_g_state(Some(ctx));
    let clip = rounded_rect_path(screen, 7.0);
    CGContext::add_path(Some(ctx), Some(&clip));
    CGContext::clip(Some(ctx));

    // Wallpaper sky + lower horizon band (Oyenza signature `#3B4A7A` + `#56679C`)
    fill_rect(ctx, screen, rgba_tuple(sf.wallpaper));
    fill_rect(
        ctx,
        CGRect::new(
            CGPoint::new(screen.origin.x, screen.origin.y + screen.size.height * 0.52),
            CGSize::new(screen.size.width, screen.size.height * 0.48),
        ),
        (
            0x56 as f64 / 255.0,
            0x67 as f64 / 255.0,
            0x9C as f64 / 255.0,
            1.0,
        ),
    );

    // Subtle macOS menu bar strip at top of mini screen
    fill_rect(
        ctx,
        CGRect::new(
            CGPoint::new(screen.origin.x, screen.origin.y),
            CGSize::new(screen.size.width, 7.0),
        ),
        (0.0, 0.0, 0.0, 0.25),
    );

    let (panel_rect, panel_r, panel_bg, panel_border, card_bg) = match theme {
        GlazeTheme::LiquidGlaze => (
            // Flush to bottom edge, rounded top corners only (oversized bottom clipped by screen)
            CGRect::new(
                CGPoint::new(screen.origin.x, screen.origin.y + screen.size.height - 28.0),
                CGSize::new(screen.size.width, 36.0),
            ),
            7.0,
            (0.95, 0.97, 1.0, 0.30),
            (1.0, 1.0, 1.0, 0.46),
            (1.0, 1.0, 1.0, 0.34),
        ),
        GlazeTheme::Pill => {
            // Soft drop shadow beneath floating pill
            let pr = CGRect::new(
                CGPoint::new(
                    screen.origin.x + 8.0,
                    screen.origin.y + screen.size.height - 32.0,
                ),
                CGSize::new(screen.size.width - 16.0, 26.0),
            );
            fill_rounded_rect(
                ctx,
                CGRect::new(CGPoint::new(pr.origin.x, pr.origin.y + 2.0), pr.size),
                8.0,
                (0.0, 0.0, 0.0, 0.32),
            );
            (
                pr,
                8.0,
                (0.11, 0.12, 0.16, 0.86),
                (1.0, 1.0, 1.0, 0.34),
                (1.0, 1.0, 1.0, 0.16),
            )
        }
        GlazeTheme::ObsidianCeramic => (
            CGRect::new(
                CGPoint::new(screen.origin.x, screen.origin.y + screen.size.height - 28.0),
                CGSize::new(screen.size.width, 36.0),
            ),
            7.0,
            (0.06, 0.07, 0.08, 0.96),
            (1.0, 1.0, 1.0, 0.18),
            (0.14, 0.15, 0.18, 1.0),
        ),
        GlazeTheme::AlabasterStudio => (
            CGRect::new(
                CGPoint::new(screen.origin.x, screen.origin.y + screen.size.height - 28.0),
                CGSize::new(screen.size.width, 36.0),
            ),
            7.0,
            (0.97, 0.96, 0.94, 0.98),
            (0.12, 0.10, 0.09, 0.18),
            (1.0, 1.0, 1.0, 1.0),
        ),
        GlazeTheme::TokyoDusk => (
            CGRect::new(
                CGPoint::new(screen.origin.x, screen.origin.y + screen.size.height - 28.0),
                CGSize::new(screen.size.width, 36.0),
            ),
            7.0,
            (0.11, 0.12, 0.22, 0.88),
            (0.65, 0.71, 0.99, 0.36),
            (0.20, 0.23, 0.38, 0.90),
        ),
    };

    fill_rounded_rect(ctx, panel_rect, panel_r, panel_bg);
    stroke_rounded_rect(ctx, panel_rect, panel_r, panel_border, 1.0);

    // 3 miniature clipboard cards inside the mini panel
    let card_gap = 4.0;
    let inner_x = panel_rect.origin.x + 6.0;
    let inner_w = panel_rect.size.width - 12.0;
    let mini_cw = (inner_w - card_gap * 2.0) / 3.0;
    let mini_ch = if theme == GlazeTheme::Pill {
        15.0
    } else {
        17.0
    };
    let mini_y = panel_rect.origin.y + 6.0;
    for i in 0..3 {
        let cr = CGRect::new(
            CGPoint::new(inner_x + i as f64 * (mini_cw + card_gap), mini_y),
            CGSize::new(mini_cw, mini_ch),
        );
        fill_rounded_rect(ctx, cr, 3.0, card_bg);
        if i == 0 {
            stroke_rounded_rect(ctx, cr, 3.0, rgba_tuple(sf.blue), 1.0);
        }
    }

    CGContext::restore_g_state(Some(ctx));
}

#[allow(clippy::too_many_arguments)]
fn paint_panel_dock_section(
    ctx: &CGContext,
    ctrl: &crate::controller::AppController,
    x: CGFloat,
    mut y: CGFloat,
    w: CGFloat,
    sf: &SettingsSurfaces,
    is_light: bool,
    hover_pt: Option<NSPoint>,
) -> CGFloat {
    y = draw_group_caption(ctx, x, y, w, "Screen Edge", sf);
    let card_h = 176.0;
    let card = CGRect::new(CGPoint::new(x, y), CGSize::new(w, card_h));
    fill_rounded_rect(ctx, card, GROUP_R, rgba_tuple(sf.group));

    // Interactive 4-edge monitor diagram on left
    let mon = CGRect::new(CGPoint::new(x + 16.0, y + 16.0), CGSize::new(250.0, 144.0));
    fill_rounded_rect(ctx, mon, 10.0, rgba_tuple(sf.wallpaper));
    stroke_rounded_rect(ctx, mon, 10.0, rgba_tuple(sf.edge), 1.0);

    let is_pill = matches!(ctrl.settings.theme, GlazeTheme::Pill)
        || matches!(ctrl.settings.frame_mode, PanelFrameMode::FloatingDeck);
    let pad = if is_pill { 8.0 } else { 0.0 };
    let edge_rects: [(PanelEdge, CGRect); 4] = [
        (
            PanelEdge::Top,
            CGRect::new(
                CGPoint::new(mon.origin.x + 36.0, mon.origin.y + pad),
                CGSize::new(mon.size.width - 72.0, 22.0),
            ),
        ),
        (
            PanelEdge::Bottom,
            CGRect::new(
                CGPoint::new(
                    mon.origin.x + 36.0,
                    mon.origin.y + mon.size.height - 22.0 - pad,
                ),
                CGSize::new(mon.size.width - 72.0, 22.0),
            ),
        ),
        (
            PanelEdge::Left,
            CGRect::new(
                CGPoint::new(mon.origin.x + pad, mon.origin.y + 28.0),
                CGSize::new(26.0, mon.size.height - 56.0),
            ),
        ),
        (
            PanelEdge::Right,
            CGRect::new(
                CGPoint::new(
                    mon.origin.x + mon.size.width - 26.0 - pad,
                    mon.origin.y + 28.0,
                ),
                CGSize::new(26.0, mon.size.height - 56.0),
            ),
        ),
    ];
    for (edge, r) in edge_rects {
        let sel = ctrl.settings.panel_edge == edge;
        let fill = if sel {
            rgba_tuple(sf.blue)
        } else {
            (1.0, 1.0, 1.0, 0.22)
        };
        fill_rounded_rect(ctx, r, 6.0, fill);
        register_hit(r, SettingsAction::SetEdge(edge));
    }

    // Right side of diagram: 4 clean selectable edge rows
    let rx = mon.origin.x + mon.size.width + 20.0;
    let rw = (x + w - ROW_PAD - rx).max(140.0);
    let mut ey = y + 18.0;
    for &edge in PanelEdge::all() {
        let er = CGRect::new(CGPoint::new(rx, ey), CGSize::new(rw, 30.0));
        let sel = ctrl.settings.panel_edge == edge;
        let hov = hover_pt.is_some_and(|p| point_in_rect(p, er));
        if sel {
            fill_rounded_rect(ctx, er, 7.0, rgba_tuple(sf.blue));
        } else if hov {
            fill_rounded_rect(ctx, er, 7.0, rgba_tuple(sf.hover));
        } else {
            fill_rounded_rect(
                ctx,
                er,
                7.0,
                if is_light {
                    (0.0, 0.0, 0.0, 0.05)
                } else {
                    (1.0, 1.0, 1.0, 0.06)
                },
            );
        }
        draw_text_styled(
            &format!("Dock {}", edge.display_name()),
            NSRect::new(
                NSPoint::new(er.origin.x + 12.0, er.origin.y + 7.0),
                NSSize::new(er.size.width - 24.0, 16.0),
            ),
            12.5,
            sel,
            false,
            NSTextAlignment::Left,
            if sel {
                NSColor::whiteColor()
            } else {
                rgba_ns(sf.text_primary)
            },
        );
        register_hit(er, SettingsAction::SetEdge(edge));
        ey += 36.0;
    }

    y += card_h + GROUP_GAP;

    // Frame style, density, and pinned switch grouped card
    y = draw_group_caption(ctx, x, y, w, "Dock Geometry & Pinning", sf);
    let gh = ROW_H + ROW_H + ROW_H_SUB;
    fill_rounded_rect(
        ctx,
        CGRect::new(CGPoint::new(x, y), CGSize::new(w, gh)),
        GROUP_R,
        rgba_tuple(sf.group),
    );

    let mut ry = y;
    let r1 = CGRect::new(CGPoint::new(x, ry), CGSize::new(w, ROW_H));
    draw_row_labels(r1, "Frame mode", None, 240.0, sf);
    let frames = [PanelFrameMode::FlushDocked, PanelFrameMode::FloatingDeck];
    let frame_names = ["Flush Docked", "Floating Deck"];
    let sel_frame = frames.iter().position(|&f| f == ctrl.settings.frame_mode);
    draw_segmented_picker(
        ctx,
        CGRect::new(
            CGPoint::new(x + w - ROW_PAD - 224.0, ry + (ROW_H - 26.0) * 0.5),
            CGSize::new(224.0, 26.0),
        ),
        &frame_names,
        sel_frame,
        sf,
        is_light,
        hover_pt,
        |idx| SettingsAction::SetFrameMode(frames[idx]),
    );
    ry += ROW_H;

    draw_row_divider(ctx, x, ry, w, sf);
    let r2 = CGRect::new(CGPoint::new(x, ry), CGSize::new(w, ROW_H));
    draw_row_labels(r2, "Shelf density", None, 250.0, sf);
    let densities = [
        ShelfDensity::Compact,
        ShelfDensity::Comfortable,
        ShelfDensity::Spacious,
    ];
    let density_names = ["Compact", "Comfortable", "Spacious"];
    let sel_dens = densities.iter().position(|&d| d == ctrl.settings.density);
    draw_segmented_picker(
        ctx,
        CGRect::new(
            CGPoint::new(x + w - ROW_PAD - 246.0, ry + (ROW_H - 26.0) * 0.5),
            CGSize::new(246.0, 26.0),
        ),
        &density_names,
        sel_dens,
        sf,
        is_light,
        hover_pt,
        |idx| SettingsAction::SetDensity(densities[idx]),
    );
    ry += ROW_H;

    draw_row_divider(ctx, x, ry, w, sf);
    draw_switch_row(
        ctx,
        CGRect::new(CGPoint::new(x, ry), CGSize::new(w, ROW_H_SUB)),
        "panel_pinned_dock",
        "Keep panel pinned (⌘P)",
        Some("Stay open when clicking outside or pasting a clip"),
        ctrl.settings.panel_pinned,
        sf,
        is_light,
        hover_pt,
        SettingsAction::TogglePanelPinned,
    );

    y + gh + 12.0
}

#[allow(clippy::too_many_arguments)]
fn paint_pinboards_section(
    ctx: &CGContext,
    ctrl: &crate::controller::AppController,
    x: CGFloat,
    mut y: CGFloat,
    w: CGFloat,
    sf: &SettingsSurfaces,
    is_light: bool,
    hover_pt: Option<NSPoint>,
) -> CGFloat {
    let add_r = CGRect::new(CGPoint::new(x, y), CGSize::new(142.0, 30.0));
    draw_accent_button(
        ctx,
        add_r,
        "New Pinboard",
        sf,
        hover_pt.is_some_and(|p| point_in_rect(p, add_r)),
        SettingsAction::CreatePinboard,
    );
    y += 44.0;

    y = draw_group_caption(ctx, x, y, w, "Collections", sf);
    if ctrl.collections.is_empty() {
        let empty_card = CGRect::new(CGPoint::new(x, y), CGSize::new(w, 60.0));
        fill_rounded_rect(ctx, empty_card, GROUP_R, rgba_tuple(sf.group));
        draw_text_styled(
            "No Pinboards yet. Create one to organize snippets and screenshots.",
            NSRect::new(
                NSPoint::new(x + ROW_PAD, y + 21.0),
                NSSize::new(w - ROW_PAD * 2.0, 18.0),
            ),
            12.5,
            false,
            false,
            NSTextAlignment::Left,
            rgba_ns(sf.text_muted),
        );
        return y + 72.0;
    }

    let count = ctrl.collections.len();
    let card_h = count as f64 * ROW_H;
    fill_rounded_rect(
        ctx,
        CGRect::new(CGPoint::new(x, y), CGSize::new(w, card_h)),
        GROUP_R,
        rgba_tuple(sf.group),
    );

    let mut ry = y;
    for (i, col) in ctrl.collections.iter().enumerate() {
        if i > 0 {
            draw_row_divider(ctx, x, ry, w, sf);
        }
        let col_id = col.collection.id.clone();
        let col_name = col.collection.name.clone();
        let dot = parse_hex_color(col.collection.color_hex.as_deref().unwrap_or("#0A84FF"));

        // Clickable color swatch dot (cycles through 8 Pinboard swatch colors)
        let dot_hit = CGRect::new(
            CGPoint::new(x + ROW_PAD - 2.0, ry + (ROW_H - 22.0) * 0.5),
            CGSize::new(22.0, 22.0),
        );
        if hover_pt.is_some_and(|p| point_in_rect(p, dot_hit)) {
            fill_rounded_rect(ctx, dot_hit, 11.0, rgba_tuple(sf.hover));
        }
        fill_rounded_rect(
            ctx,
            CGRect::new(
                CGPoint::new(dot_hit.origin.x + 5.0, dot_hit.origin.y + 5.0),
                CGSize::new(12.0, 12.0),
            ),
            6.0,
            dot,
        );
        register_hit(dot_hit, SettingsAction::CyclePinboardColor(col_id.clone()));

        // Pinboard icon badge
        let ic = pinboard_icon_from_name(col.collection.icon.as_deref());
        draw_icon(
            ctx,
            ic,
            CGRect::new(
                CGPoint::new(x + ROW_PAD + 24.0, ry + (ROW_H - 14.0) * 0.5),
                CGSize::new(14.0, 14.0),
            ),
            dot,
        );

        // Pinboard name
        draw_text_styled(
            &col_name,
            NSRect::new(
                NSPoint::new(x + ROW_PAD + 44.0, ry + 12.0),
                NSSize::new((w - 290.0).max(90.0), 18.0),
            ),
            13.0,
            false,
            false,
            NSTextAlignment::Left,
            rgba_ns(sf.text_primary),
        );

        // Right action cluster: Rename | Up | Down | Delete
        let btn_y = ry + (ROW_H - 24.0) * 0.5;
        let del_r = CGRect::new(
            CGPoint::new(x + w - ROW_PAD - 62.0, btn_y),
            CGSize::new(62.0, 24.0),
        );
        draw_danger_button(
            ctx,
            del_r,
            "Delete",
            hover_pt.is_some_and(|p| point_in_rect(p, del_r)),
            SettingsAction::DeletePinboard(col_id.clone()),
        );

        let down_r = CGRect::new(
            CGPoint::new(del_r.origin.x - 6.0 - 44.0, btn_y),
            CGSize::new(44.0, 24.0),
        );
        if i + 1 < count {
            draw_subtle_button(
                ctx,
                down_r,
                "Down",
                sf,
                is_light,
                hover_pt.is_some_and(|p| point_in_rect(p, down_r)),
                SettingsAction::MovePinboard(col_id.clone(), 1),
            );
        }

        let up_r = CGRect::new(
            CGPoint::new(down_r.origin.x - 4.0 - 34.0, btn_y),
            CGSize::new(34.0, 24.0),
        );
        if i > 0 {
            draw_subtle_button(
                ctx,
                up_r,
                "Up",
                sf,
                is_light,
                hover_pt.is_some_and(|p| point_in_rect(p, up_r)),
                SettingsAction::MovePinboard(col_id.clone(), -1),
            );
        }

        let ren_r = CGRect::new(
            CGPoint::new(up_r.origin.x - 6.0 - 62.0, btn_y),
            CGSize::new(62.0, 24.0),
        );
        draw_subtle_button(
            ctx,
            ren_r,
            "Rename",
            sf,
            is_light,
            hover_pt.is_some_and(|p| point_in_rect(p, ren_r)),
            SettingsAction::RenamePinboard(col_id, col_name),
        );

        ry += ROW_H;
    }

    y + card_h + 12.0
}

#[allow(clippy::too_many_arguments)]
fn paint_privacy_vault_section(
    ctx: &CGContext,
    ctrl: &crate::controller::AppController,
    x: CGFloat,
    mut y: CGFloat,
    w: CGFloat,
    sf: &SettingsSurfaces,
    is_light: bool,
    hover_pt: Option<NSPoint>,
) -> CGFloat {
    let locked = ctrl.vault_session.is_locked();
    y = draw_group_caption(ctx, x, y, w, "Encrypted Vault", sf);
    let hero = CGRect::new(CGPoint::new(x, y), CGSize::new(w, 68.0));
    fill_rounded_rect(ctx, hero, GROUP_R, rgba_tuple(sf.group));

    let badge = CGRect::new(CGPoint::new(x + ROW_PAD, y + 16.0), CGSize::new(36.0, 36.0));
    let badge_color = if locked {
        (0.19, 0.82, 0.35, 1.0)
    } else {
        rgba_tuple(sf.blue)
    };
    fill_rounded_rect(ctx, badge, 9.0, badge_color);
    draw_icon(
        ctx,
        if locked {
            GlazeIcon::Lock
        } else {
            GlazeIcon::Unlock
        },
        CGRect::new(
            CGPoint::new(badge.origin.x + 8.0, badge.origin.y + 8.0),
            CGSize::new(20.0, 20.0),
        ),
        (1.0, 1.0, 1.0, 1.0),
    );

    draw_text_styled(
        if locked {
            "Vault is Locked"
        } else {
            "Vault is Unlocked"
        },
        NSRect::new(
            NSPoint::new(x + 62.0, y + 16.0),
            NSSize::new(w - 200.0, 18.0),
        ),
        14.0,
        true,
        false,
        NSTextAlignment::Left,
        rgba_ns(sf.text_primary),
    );
    draw_text_styled(
        "Argon2id key derivation · XChaCha20-Poly1305 item encryption",
        NSRect::new(
            NSPoint::new(x + 62.0, y + 36.0),
            NSSize::new(w - 200.0, 16.0),
        ),
        11.5,
        false,
        false,
        NSTextAlignment::Left,
        rgba_ns(sf.text_muted),
    );

    let lock_btn = CGRect::new(
        CGPoint::new(x + w - ROW_PAD - 116.0, y + 20.0),
        CGSize::new(116.0, 28.0),
    );
    draw_accent_button(
        ctx,
        lock_btn,
        if locked { "Unlock Vault" } else { "Lock Vault" },
        sf,
        hover_pt.is_some_and(|p| point_in_rect(p, lock_btn)),
        if locked {
            SettingsAction::UnlockVault
        } else {
            SettingsAction::LockVault
        },
    );
    y += 68.0 + GROUP_GAP;

    // Passkey & Biometric Unlock card (ADR-040)
    y = draw_group_caption(ctx, x, y, w, "Passkey & Biometric Unlock", sf);
    let pk_h = ROW_H_SUB * 2.0;
    fill_rounded_rect(
        ctx,
        CGRect::new(CGPoint::new(x, y), CGSize::new(w, pk_h)),
        GROUP_R,
        rgba_tuple(sf.group),
    );
    let bio_label = crate::mac::keychain::biometry_label();
    let has_kc = crate::mac::keychain::MacSecretStore::new().has_keychain_entry();
    let has_rec = ctrl.has_recovery_passkey();

    let row1 = CGRect::new(CGPoint::new(x, y), CGSize::new(w, ROW_H_SUB));
    draw_row_labels(
        row1,
        &format!("{bio_label} / System Passcode"),
        Some(if has_kc {
            "Enrolled in macOS Keychain — one-tap biometric unlock ready"
        } else {
            "Unlock Vault once with Keychain enabled to enroll biometric passkey"
        }),
        148.0,
        sf,
    );
    let bio_btn = CGRect::new(
        CGPoint::new(x + w - ROW_PAD - 134.0, y + (ROW_H_SUB - 28.0) * 0.5),
        CGSize::new(134.0, 28.0),
    );
    if has_kc && locked {
        draw_accent_button(
            ctx,
            bio_btn,
            &format!("Use {bio_label}"),
            sf,
            hover_pt.is_some_and(|p| point_in_rect(p, bio_btn)),
            SettingsAction::BiometricUnlockVault,
        );
    } else if has_kc {
        draw_accent_button(
            ctx,
            bio_btn,
            "Clear Keychain",
            sf,
            hover_pt.is_some_and(|p| point_in_rect(p, bio_btn)),
            SettingsAction::ClearKeychainPasskey,
        );
    } else {
        draw_accent_button(
            ctx,
            bio_btn,
            "Enroll Now",
            sf,
            hover_pt.is_some_and(|p| point_in_rect(p, bio_btn)),
            SettingsAction::UnlockVault,
        );
    }

    let row2_y = y + ROW_H_SUB;
    draw_row_divider(ctx, x, row2_y, w, sf);
    let row2 = CGRect::new(CGPoint::new(x, row2_y), CGSize::new(w, ROW_H_SUB));
    draw_row_labels(
        row2,
        "Offline Recovery Passkey",
        Some(if has_rec {
            "Active (glaze-pk-…) — enter directly in Unlock Vault as passphrase backup"
        } else {
            "Generate a 256-bit glaze-pk-… key to save in Apple Passwords / 1Password"
        }),
        148.0,
        sf,
    );
    let rec_btn = CGRect::new(
        CGPoint::new(x + w - ROW_PAD - 134.0, row2_y + (ROW_H_SUB - 28.0) * 0.5),
        CGSize::new(134.0, 28.0),
    );
    draw_accent_button(
        ctx,
        rec_btn,
        if locked {
            "Unlock First"
        } else if has_rec {
            "Rotate Passkey"
        } else {
            "Generate Passkey"
        },
        sf,
        hover_pt.is_some_and(|p| point_in_rect(p, rec_btn)),
        SettingsAction::GenerateRecoveryPasskey,
    );
    y += pk_h + GROUP_GAP;

    // Security policy card
    y = draw_group_caption(ctx, x, y, w, "Secret Guard & Auto-Lock", sf);
    let card_h = ROW_H_SUB + ROW_H * 2.0 + ROW_H_SUB;
    fill_rounded_rect(
        ctx,
        CGRect::new(CGPoint::new(x, y), CGSize::new(w, card_h)),
        GROUP_R,
        rgba_tuple(sf.group),
    );

    let mut ry = y;
    draw_switch_row(
        ctx,
        CGRect::new(CGPoint::new(x, ry), CGSize::new(w, ROW_H_SUB)),
        "mask_vault_secrets",
        "Mask Vault secrets by default",
        Some("Hide unlocked secrets behind •••• until revealed via Eye icon (auto-remasks on lock/hide)"),
        ctrl.settings.mask_vault_secrets,
        sf,
        is_light,
        hover_pt,
        SettingsAction::ToggleMaskVaultSecrets,
    );
    ry += ROW_H_SUB;
    draw_row_divider(ctx, x, ry, w, sf);
    draw_info_row(
        CGRect::new(CGPoint::new(x, ry), CGSize::new(w, ROW_H)),
        "Vault idle auto-lock",
        &format!("{} seconds", ctrl.settings.vault_idle_secs),
        sf,
    );
    ry += ROW_H;
    draw_row_divider(ctx, x, ry, w, sf);
    draw_info_row(
        CGRect::new(CGPoint::new(x, ry), CGSize::new(w, ROW_H)),
        "Secret clipboard auto-clear",
        &format!("{} seconds", ctrl.settings.vault_clear_secs),
        sf,
    );
    ry += ROW_H;
    draw_row_divider(ctx, x, ry, w, sf);
    draw_row_labels(
        CGRect::new(CGPoint::new(x, ry), CGSize::new(w, ROW_H_SUB)),
        "RAM-only Secret Guard",
        Some("API keys, JWTs, and private keys stay in zeroized memory and never touch history.db"),
        20.0,
        sf,
    );
    y += card_h + GROUP_GAP;

    // Local control (ADR-044)
    y = draw_group_caption(ctx, x, y, w, "Other apps", sf);
    let row = CGRect::new(CGPoint::new(x, y), CGSize::new(w, ROW_H_SUB));
    fill_rounded_rect(ctx, row, GROUP_R, rgba_tuple(sf.group));
    draw_switch_row(
        ctx,
        row,
        "allow_local_control",
        "Let other apps pin and copy clips",
        Some("Only apps of your user on this Mac, such as Orbit. They cannot read clips or the Vault"),
        ctrl.settings.allow_local_control,
        sf,
        is_light,
        hover_pt,
        SettingsAction::ToggleLocalControl,
    );

    y + ROW_H_SUB + 12.0
}

#[allow(clippy::too_many_arguments)]
fn paint_sync_updates_section(
    ctx: &CGContext,
    ctrl: &mut crate::controller::AppController,
    x: CGFloat,
    mut y: CGFloat,
    w: CGFloat,
    sf: &SettingsSurfaces,
    is_light: bool,
    hover_pt: Option<NSPoint>,
) -> CGFloat {
    let sync_st = crate::mac::app::sync_status();
    let now_ms = crate::controller::AppController::now_ms();

    // 1. Tailscale Zero-Config Auto-Sync card (ADR-042)
    y = draw_group_caption(ctx, x, y, w, "Tailscale Zero-Config Sync", sf);
    let peer_rows = sync_st.peers.len().max(1);
    let ts_card_h = ROW_H_SUB * 3.0 + ROW_H * peer_rows as f64;
    fill_rounded_rect(
        ctx,
        CGRect::new(CGPoint::new(x, y), CGSize::new(w, ts_card_h)),
        GROUP_R,
        rgba_tuple(sf.group),
    );

    let mut ry = y;
    // Row 1: Tailscale Live Status + Sync Now button
    let status_dot_color = if sync_st.tailscale_running {
        (0.19, 0.82, 0.35, 1.0)
    } else {
        (0.56, 0.56, 0.58, 0.85)
    };
    fill_rounded_rect(
        ctx,
        CGRect::new(
            CGPoint::new(x + ROW_PAD, ry + (ROW_H_SUB - 10.0) * 0.5),
            CGSize::new(10.0, 10.0),
        ),
        5.0,
        status_dot_color,
    );
    let status_title = if let Some(ref ip) = sync_st.self_ip {
        format!("Tailscale Connected · {ip}")
    } else {
        "Tailscale Not Detected".to_string()
    };
    let status_sub = if sync_st.tailscale_running {
        let online_cnt = sync_st.peers.iter().filter(|p| p.online).count();
        if online_cnt == 0 {
            format!(
                "{} · No other Mac/Windows devices online right now",
                sync_st.self_host
            )
        } else {
            format!(
                "{} · {} same-account desktop {} online",
                sync_st.self_host,
                online_cnt,
                if online_cnt == 1 { "device" } else { "devices" }
            )
        }
    } else {
        "Sign in to the same Tailscale account on Mac & Windows for zero-config sync".to_string()
    };
    draw_text_styled(
        &status_title,
        NSRect::new(
            NSPoint::new(x + ROW_PAD + 18.0, ry + 10.0),
            NSSize::new((w - 156.0).max(120.0), 17.0),
        ),
        13.0,
        true,
        false,
        NSTextAlignment::Left,
        rgba_ns(sf.text_primary),
    );
    draw_text_styled(
        &status_sub,
        NSRect::new(
            NSPoint::new(x + ROW_PAD + 18.0, ry + 29.0),
            NSSize::new((w - 156.0).max(120.0), 15.0),
        ),
        11.0,
        false,
        false,
        NSTextAlignment::Left,
        rgba_ns(sf.text_muted),
    );
    let sync_btn = CGRect::new(
        CGPoint::new(x + w - ROW_PAD - 96.0, ry + (ROW_H_SUB - 28.0) * 0.5),
        CGSize::new(96.0, 28.0),
    );
    draw_accent_button(
        ctx,
        sync_btn,
        "Sync Now",
        sf,
        hover_pt.is_some_and(|p| point_in_rect(p, sync_btn)),
        SettingsAction::SyncNow,
    );
    ry += ROW_H_SUB;

    // Row 2: Auto-Sync over Tailscale switch
    draw_row_divider(ctx, x, ry, w, sf);
    draw_switch_row(
        ctx,
        CGRect::new(CGPoint::new(x, ry), CGSize::new(w, ROW_H_SUB)),
        "tailscale_auto_sync",
        "Auto-Sync over Tailscale",
        Some("Zero-config encrypted sync for clips, images & Pinboards (Vault never syncs)"),
        ctrl.settings.tailscale_auto_sync,
        sf,
        is_light,
        hover_pt,
        SettingsAction::ToggleTailscaleAutoSync,
    );
    ry += ROW_H_SUB;

    // Row 3: Universal Clipboard switch
    draw_row_divider(ctx, x, ry, w, sf);
    draw_switch_row(
        ctx,
        CGRect::new(CGPoint::new(x, ry), CGSize::new(w, ROW_H_SUB)),
        "universal_clipboard",
        "Universal Clipboard",
        Some("Auto-copy incoming synced clips to your OS clipboard for instant ⌘V / Ctrl+V"),
        ctrl.settings.universal_clipboard,
        sf,
        is_light,
        hover_pt,
        SettingsAction::ToggleUniversalClipboard,
    );
    ry += ROW_H_SUB;

    // Row 4+: Live Discovered Same-Account Desktop Peers
    if sync_st.peers.is_empty() {
        draw_row_divider(ctx, x, ry, w, sf);
        draw_info_row(
            CGRect::new(CGPoint::new(x, ry), CGSize::new(w, ROW_H)),
            "Same-account devices",
            "Waiting for another Mac or Windows device on Tailscale",
            sf,
        );
    } else {
        for peer in &sync_st.peers {
            draw_row_divider(ctx, x, ry, w, sf);
            let origin = crate::controller::ClipOriginOs::from_os_str(&peer.os);
            let icon_tint = if peer.online {
                rgba_tuple(sf.blue)
            } else {
                rgba_tuple(sf.text_muted)
            };
            draw_icon(
                ctx,
                origin.icon(),
                CGRect::new(
                    CGPoint::new(x + ROW_PAD, ry + (ROW_H - 15.0) * 0.5),
                    CGSize::new(15.0, 15.0),
                ),
                icon_tint,
            );
            let peer_title = format!("{}  ·  {}", peer.host_name, peer.ip);
            draw_text_styled(
                &peer_title,
                NSRect::new(
                    NSPoint::new(x + ROW_PAD + 24.0, ry + 12.0),
                    NSSize::new((w - 210.0).max(120.0), 18.0),
                ),
                12.5,
                false,
                true,
                NSTextAlignment::Left,
                rgba_ns(sf.text_primary),
            );
            let badge_text = if let Some(ts) = peer.last_sync_at_ms {
                format!(
                    "Synced {}",
                    glaze_core::theme::format_relative_time(ts, now_ms)
                )
            } else if peer.online {
                "Online · Ready".to_string()
            } else {
                "Offline".to_string()
            };
            let badge_color = if peer.last_sync_at_ms.is_some() || peer.online {
                NSColor::colorWithSRGBRed_green_blue_alpha(0.19, 0.82, 0.35, 1.0)
            } else {
                rgba_ns(sf.text_muted)
            };
            draw_text_styled(
                &badge_text,
                NSRect::new(
                    NSPoint::new(x + w - ROW_PAD - 150.0, ry + 12.5),
                    NSSize::new(150.0, 17.0),
                ),
                11.5,
                true,
                true,
                NSTextAlignment::Right,
                badge_color,
            );
            ry += ROW_H;
        }
    }
    y += ts_card_h + GROUP_GAP;

    // 2. Manual LAN Peer Pairing fallback card (Noise XX E2E)
    let offer = ctrl.ensure_pairing_offer(glaze_sync::DEFAULT_SYNC_PORT);
    let pairing_code = offer.compact_code.clone();
    let pin = offer.pin.clone();

    y = draw_group_caption(ctx, x, y, w, "LAN Manual Pairing (Optional)", sf);
    let pair_h = 152.0;
    fill_rounded_rect(
        ctx,
        CGRect::new(CGPoint::new(x, y), CGSize::new(w, pair_h)),
        GROUP_R,
        rgba_tuple(sf.group),
    );

    // Deterministic QR matrix on white card
    let qr_origin = CGPoint::new(x + 16.0, y + 16.0);
    let cell = 6.5;
    let grid = 15usize;
    let qr_size = cell * grid as f64 + 16.0;
    fill_rounded_rect(
        ctx,
        CGRect::new(qr_origin, CGSize::new(qr_size, qr_size)),
        9.0,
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
                    ctx,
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

    let tx = qr_origin.x + qr_size + 18.0;
    let tw = (x + w - ROW_PAD - tx).max(160.0);
    draw_text_styled(
        "Pair another Mac or Windows device",
        NSRect::new(NSPoint::new(tx, y + 20.0), NSSize::new(tw, 19.0)),
        14.0,
        true,
        false,
        NSTextAlignment::Left,
        rgba_ns(sf.text_primary),
    );
    draw_text_styled(
        "IP:Port#PIN",
        NSRect::new(NSPoint::new(tx, y + 48.0), NSSize::new(tw, 15.0)),
        11.0,
        true,
        false,
        NSTextAlignment::Left,
        rgba_ns(sf.text_muted),
    );
    draw_text_styled(
        &pairing_code,
        NSRect::new(NSPoint::new(tx, y + 66.0), NSSize::new(tw, 18.0)),
        13.0,
        true,
        true,
        NSTextAlignment::Left,
        rgba_ns(sf.blue),
    );
    draw_text_styled(
        &format!("6-digit verification PIN: {pin}"),
        NSRect::new(NSPoint::new(tx, y + 92.0), NSSize::new(tw, 16.0)),
        12.0,
        false,
        true,
        NSTextAlignment::Left,
        rgba_ns(sf.text_secondary),
    );
    draw_wrapped_text(
        "Zero cloud servers: deltas sync directly over encrypted LAN sessions.",
        NSRect::new(NSPoint::new(tx, y + 114.0), NSSize::new(tw, 28.0)),
        11.0,
        rgba_ns(sf.text_muted),
    );
    y += pair_h + GROUP_GAP;

    // Software Updates card (live Ed25519 GitHub Releases updater, ADR-043)
    let upd_st = crate::mac::app::update_state();
    let (upd_title, upd_sub, upd_btn_lbl, upd_btn_w, upd_action) = match &upd_st {
        crate::updater::UpdateState::Available { version, .. } => (
            format!("GlazeClip v{version} Available"),
            "Ed25519 signature verified — click to download, swap & restart".to_string(),
            format!("Update v{version}"),
            118.0,
            SettingsAction::InstallUpdate,
        ),
        crate::updater::UpdateState::Checking => (
            format!("GlazeClip v{}", crate::updater::CURRENT_APP_VERSION),
            "Checking GitHub Releases for signed updates…".to_string(),
            "Checking…".to_string(),
            98.0,
            SettingsAction::CheckUpdates,
        ),
        crate::updater::UpdateState::Downloading { version } => (
            format!("Downloading v{version}…"),
            "Verifying SHA-256 digest before installing".to_string(),
            "Downloading…".to_string(),
            114.0,
            SettingsAction::InstallUpdate,
        ),
        crate::updater::UpdateState::Installing { version } => (
            format!("Installing v{version}…"),
            "Verifying code signature, swapping bundle & relaunching".to_string(),
            "Installing…".to_string(),
            106.0,
            SettingsAction::InstallUpdate,
        ),
        crate::updater::UpdateState::UpToDate { current } => (
            format!("GlazeClip v{current}"),
            "Up to date · Ed25519 signed GitHub Releases".to_string(),
            "Check now".to_string(),
            96.0,
            SettingsAction::CheckUpdates,
        ),
        crate::updater::UpdateState::Error { message } => (
            format!("GlazeClip v{}", crate::updater::CURRENT_APP_VERSION),
            message.clone(),
            "Retry".to_string(),
            84.0,
            SettingsAction::CheckUpdates,
        ),
        crate::updater::UpdateState::Idle => (
            format!("GlazeClip v{}", crate::updater::CURRENT_APP_VERSION),
            "Ed25519 signed release verification via GitHub".to_string(),
            "Check now".to_string(),
            96.0,
            SettingsAction::CheckUpdates,
        ),
    };
    y = draw_group_caption(ctx, x, y, w, "Updates", sf);
    let upd = CGRect::new(CGPoint::new(x, y), CGSize::new(w, ROW_H_SUB));
    fill_rounded_rect(ctx, upd, GROUP_R, rgba_tuple(sf.group));
    draw_row_labels(upd, &upd_title, Some(&upd_sub), upd_btn_w + 28.0, sf);
    let btn = CGRect::new(
        CGPoint::new(x + w - ROW_PAD - upd_btn_w, y + (ROW_H_SUB - 28.0) * 0.5),
        CGSize::new(upd_btn_w, 28.0),
    );
    draw_accent_button(
        ctx,
        btn,
        &upd_btn_lbl,
        sf,
        hover_pt.is_some_and(|p| point_in_rect(p, btn)),
        upd_action,
    );

    y + ROW_H_SUB + 12.0
}

fn paint_about_section(
    ctx: &CGContext,
    x: CGFloat,
    mut y: CGFloat,
    w: CGFloat,
    sf: &SettingsSurfaces,
) -> CGFloat {
    let hero = CGRect::new(CGPoint::new(x, y), CGSize::new(w, 94.0));
    fill_rounded_rect(ctx, hero, GROUP_R, rgba_tuple(sf.group));
    draw_brand_icon(
        ctx,
        CGRect::new(CGPoint::new(x + 18.0, y + 19.0), CGSize::new(56.0, 56.0)),
    );
    draw_text_styled(
        "GlazeClip",
        NSRect::new(
            NSPoint::new(x + 88.0, y + 20.0),
            NSSize::new(w - 108.0, 22.0),
        ),
        17.0,
        true,
        false,
        NSTextAlignment::Left,
        rgba_ns(sf.text_primary),
    );
    draw_text_styled(
        "Version 0.4.12 · Windows Cursor, Search & UI Polish",
        NSRect::new(
            NSPoint::new(x + 88.0, y + 43.0),
            NSSize::new(w - 108.0, 16.0),
        ),
        12.0,
        false,
        true,
        NSTextAlignment::Left,
        rgba_ns(sf.text_secondary),
    );
    draw_text_styled(
        "Native Liquid Glass clipboard manager and encrypted secret vault.",
        NSRect::new(
            NSPoint::new(x + 88.0, y + 62.0),
            NSSize::new(w - 108.0, 16.0),
        ),
        11.5,
        false,
        false,
        NSTextAlignment::Left,
        rgba_ns(sf.text_muted),
    );
    y += 94.0 + GROUP_GAP;

    y = draw_group_caption(ctx, x, y, w, "Technical Details", sf);
    let rows = [
        ("UI Engine", "Native AppKit + Core Graphics + Liquid Glass"),
        ("Search & Storage", "SQLite FTS5 + Content-addressed Blobs"),
        ("Vault Crypto", "Argon2id + XChaCha20-Poly1305"),
        ("LAN Sync", "Noise XX End-to-End Encrypted TCP"),
        ("License", "MIT License"),
    ];
    let card_h = rows.len() as f64 * ROW_H;
    fill_rounded_rect(
        ctx,
        CGRect::new(CGPoint::new(x, y), CGSize::new(w, card_h)),
        GROUP_R,
        rgba_tuple(sf.group),
    );
    let mut ry = y;
    for (i, (k, v)) in rows.into_iter().enumerate() {
        if i > 0 {
            draw_row_divider(ctx, x, ry, w, sf);
        }
        draw_info_row(
            CGRect::new(CGPoint::new(x, ry), CGSize::new(w, ROW_H)),
            k,
            v,
            sf,
        );
        ry += ROW_H;
    }

    y + card_h + 12.0
}

// -----------------------------------------------------------------------------
// Oyenza-grade reusable controls (grouped rows, capsule switches, segmented pickers)
// -----------------------------------------------------------------------------

fn draw_group_caption(
    ctx: &CGContext,
    x: CGFloat,
    y: CGFloat,
    w: CGFloat,
    caption: &str,
    sf: &SettingsSurfaces,
) -> CGFloat {
    let _ = ctx;
    draw_text_styled(
        caption,
        NSRect::new(
            NSPoint::new(x + 2.0, y),
            NSSize::new(w - 4.0, GROUP_TITLE_H - 4.0),
        ),
        11.5,
        true,
        false,
        NSTextAlignment::Left,
        rgba_ns(sf.text_muted),
    );
    y + GROUP_TITLE_H
}

fn draw_row_divider(ctx: &CGContext, x: CGFloat, y: CGFloat, w: CGFloat, sf: &SettingsSurfaces) {
    fill_rect(
        ctx,
        CGRect::new(CGPoint::new(x + ROW_PAD, y), CGSize::new(w - ROW_PAD, 1.0)),
        rgba_tuple(sf.rule),
    );
}

fn draw_row_labels(
    row: CGRect,
    title: &str,
    subtitle: Option<&str>,
    right_reserve: CGFloat,
    sf: &SettingsSurfaces,
) {
    let tw = (row.size.width - ROW_PAD * 2.0 - right_reserve).max(80.0);
    if let Some(sub) = subtitle {
        let cy = row.origin.y + row.size.height * 0.5;
        draw_text_styled(
            title,
            NSRect::new(
                NSPoint::new(row.origin.x + ROW_PAD, cy - 17.5),
                NSSize::new(tw, 18.0),
            ),
            13.0,
            true,
            false,
            NSTextAlignment::Left,
            rgba_ns(sf.text_primary),
        );
        draw_text_styled(
            sub,
            NSRect::new(
                NSPoint::new(row.origin.x + ROW_PAD, cy + 2.0),
                NSSize::new(tw, 16.0),
            ),
            11.5,
            false,
            false,
            NSTextAlignment::Left,
            rgba_ns(sf.text_muted),
        );
    } else {
        draw_text_styled(
            title,
            NSRect::new(
                NSPoint::new(
                    row.origin.x + ROW_PAD,
                    row.origin.y + (row.size.height - 17.0) * 0.5,
                ),
                NSSize::new(tw, 18.0),
            ),
            13.0,
            false,
            false,
            NSTextAlignment::Left,
            rgba_ns(sf.text_primary),
        );
    }
}

fn draw_info_row(row: CGRect, label: &str, value: &str, sf: &SettingsSurfaces) {
    let cy = row.origin.y + (row.size.height - 17.0) * 0.5;
    draw_text_styled(
        label,
        NSRect::new(
            NSPoint::new(row.origin.x + ROW_PAD, cy),
            NSSize::new(190.0, 18.0),
        ),
        13.0,
        false,
        false,
        NSTextAlignment::Left,
        rgba_ns(sf.text_primary),
    );
    draw_text_styled(
        value,
        NSRect::new(
            NSPoint::new(row.origin.x + 210.0, cy),
            NSSize::new(row.size.width - 210.0 - ROW_PAD, 18.0),
        ),
        12.5,
        false,
        true,
        NSTextAlignment::Right,
        rgba_ns(sf.text_muted),
    );
}

/// Draws a full clickable row with a `120ms` `SNAPPY` spring-animated Apple capsule switch
/// (`36×20`, white `16×16` knob with smooth track crossfade).
#[allow(clippy::too_many_arguments)]
fn draw_switch_row(
    ctx: &CGContext,
    row: CGRect,
    switch_id: &'static str,
    title: &str,
    subtitle: Option<&str>,
    on: bool,
    sf: &SettingsSurfaces,
    is_light: bool,
    hover_pt: Option<NSPoint>,
    action: SettingsAction,
) {
    if hover_pt.is_some_and(|p| point_in_rect(p, row)) {
        let wash = if is_light {
            (0.0, 0.0, 0.0, 0.03)
        } else {
            (1.0, 1.0, 1.0, 0.04)
        };
        fill_rect(ctx, row, wash);
    }

    draw_row_labels(row, title, subtitle, SWITCH_W + 16.0, sf);

    let t = switch_spring_value(switch_id, on);
    let sw = CGRect::new(
        CGPoint::new(
            row.origin.x + row.size.width - ROW_PAD - SWITCH_W,
            row.origin.y + (row.size.height - SWITCH_H) * 0.5,
        ),
        CGSize::new(SWITCH_W, SWITCH_H),
    );
    let off_track = if is_light {
        (0.0, 0.0, 0.0, 0.16)
    } else {
        (1.0, 1.0, 1.0, 0.18)
    };
    let on_track = rgba_tuple(sf.blue);
    let track = (
        off_track.0 + (on_track.0 - off_track.0) * t,
        off_track.1 + (on_track.1 - off_track.1) * t,
        off_track.2 + (on_track.2 - off_track.2) * t,
        off_track.3 + (on_track.3 - off_track.3) * t,
    );
    fill_rounded_rect(ctx, sw, SWITCH_H * 0.5, track);

    let inset = (SWITCH_H - SWITCH_KNOB) * 0.5;
    let travel = sw.size.width - inset * 2.0 - SWITCH_KNOB;
    let knob_x = sw.origin.x + inset + travel * t;
    let knob = CGRect::new(
        CGPoint::new(knob_x, sw.origin.y + inset),
        CGSize::new(SWITCH_KNOB, SWITCH_KNOB),
    );
    if is_light {
        let shadow = CGRect::new(CGPoint::new(knob.origin.x, knob.origin.y + 0.8), knob.size);
        fill_rounded_rect(ctx, shadow, SWITCH_KNOB * 0.5, (0.0, 0.0, 0.0, 0.14));
    }
    fill_rounded_rect(ctx, knob, SWITCH_KNOB * 0.5, (1.0, 1.0, 1.0, 1.0));

    register_hit(row, action);
}

#[allow(clippy::too_many_arguments)]
fn draw_subtle_button(
    ctx: &CGContext,
    rect: CGRect,
    label: &str,
    sf: &SettingsSurfaces,
    is_light: bool,
    hovered: bool,
    action: SettingsAction,
) {
    let bg = if is_light {
        (0.0, 0.0, 0.0, if hovered { 0.10 } else { 0.055 })
    } else {
        (1.0, 1.0, 1.0, if hovered { 0.14 } else { 0.08 })
    };
    fill_rounded_rect(ctx, rect, rect.size.height * 0.5, bg);
    draw_text_styled(
        label,
        NSRect::new(
            NSPoint::new(
                rect.origin.x + 4.0,
                rect.origin.y + (rect.size.height - 14.0) * 0.5,
            ),
            NSSize::new(rect.size.width - 8.0, 15.0),
        ),
        11.5,
        true,
        false,
        NSTextAlignment::Center,
        rgba_ns(sf.text_primary),
    );
    register_hit(rect, action);
}

#[allow(clippy::too_many_arguments)]
fn draw_segmented_picker(
    ctx: &CGContext,
    rect: CGRect,
    labels: &[&str],
    selected: Option<usize>,
    sf: &SettingsSurfaces,
    is_light: bool,
    hover_pt: Option<NSPoint>,
    make_action: impl Fn(usize) -> SettingsAction,
) {
    if labels.is_empty() {
        return;
    }
    let track_bg = if is_light {
        (0.0, 0.0, 0.0, 0.06)
    } else {
        (1.0, 1.0, 1.0, 0.08)
    };
    fill_rounded_rect(ctx, rect, rect.size.height * 0.5, track_bg);

    let inset = 2.0;
    let seg_w = (rect.size.width - inset * 2.0) / labels.len() as f64;
    let seg_h = rect.size.height - inset * 2.0;
    for (i, label) in labels.iter().enumerate() {
        let cell = CGRect::new(
            CGPoint::new(
                rect.origin.x + inset + i as f64 * seg_w,
                rect.origin.y + inset,
            ),
            CGSize::new(seg_w, seg_h),
        );
        let active = selected == Some(i);
        let hovered = hover_pt.is_some_and(|p| point_in_rect(p, cell));
        if active {
            let pill_bg = if is_light {
                (1.0, 1.0, 1.0, 0.96)
            } else {
                (1.0, 1.0, 1.0, 0.18)
            };
            fill_rounded_rect(ctx, cell, seg_h * 0.5, pill_bg);
        } else if hovered {
            let hov = if is_light {
                (0.0, 0.0, 0.0, 0.04)
            } else {
                (1.0, 1.0, 1.0, 0.06)
            };
            fill_rounded_rect(ctx, cell, seg_h * 0.5, hov);
        }
        draw_text_styled(
            label,
            NSRect::new(
                NSPoint::new(cell.origin.x + 2.0, cell.origin.y + (seg_h - 14.0) * 0.5),
                NSSize::new(cell.size.width - 4.0, 15.0),
            ),
            11.5,
            active,
            true,
            NSTextAlignment::Center,
            if active {
                rgba_ns(sf.text_primary)
            } else {
                rgba_ns(sf.text_secondary)
            },
        );
        register_hit(cell, make_action(i));
    }
}

fn draw_accent_button(
    ctx: &CGContext,
    rect: CGRect,
    label: &str,
    sf: &SettingsSurfaces,
    hovered: bool,
    action: SettingsAction,
) {
    let mut c = rgba_tuple(sf.blue);
    if hovered {
        c.0 = (c.0 + 0.06).min(1.0);
        c.1 = (c.1 + 0.06).min(1.0);
        c.2 = (c.2 + 0.06).min(1.0);
    }
    fill_rounded_rect(ctx, rect, rect.size.height * 0.5, c);
    draw_text_styled(
        label,
        NSRect::new(
            NSPoint::new(
                rect.origin.x + 8.0,
                rect.origin.y + (rect.size.height - 15.0) * 0.5,
            ),
            NSSize::new(rect.size.width - 16.0, 16.0),
        ),
        12.0,
        true,
        false,
        NSTextAlignment::Center,
        NSColor::whiteColor(),
    );
    register_hit(rect, action);
}

fn draw_danger_button(
    ctx: &CGContext,
    rect: CGRect,
    label: &str,
    hovered: bool,
    action: SettingsAction,
) {
    let bg_a = if hovered { 0.24 } else { 0.15 };
    fill_rounded_rect(ctx, rect, rect.size.height * 0.5, (0.94, 0.27, 0.27, bg_a));
    draw_text_styled(
        label,
        NSRect::new(
            NSPoint::new(
                rect.origin.x + 6.0,
                rect.origin.y + (rect.size.height - 15.0) * 0.5,
            ),
            NSSize::new(rect.size.width - 12.0, 16.0),
        ),
        12.0,
        true,
        false,
        NSTextAlignment::Center,
        NSColor::colorWithSRGBRed_green_blue_alpha(0.96, 0.30, 0.30, 1.0),
    );
    register_hit(rect, action);
}

// -----------------------------------------------------------------------------
// Low-level drawing helpers
// -----------------------------------------------------------------------------

fn register_hit(rect: CGRect, action: SettingsAction) {
    HIT_TARGETS.with(|t| t.borrow_mut().push(HitTarget { rect, action }));
}

fn point_in_rect(pt: NSPoint, rect: CGRect) -> bool {
    pt.x >= rect.origin.x
        && pt.x <= rect.origin.x + rect.size.width
        && pt.y >= rect.origin.y
        && pt.y <= rect.origin.y + rect.size.height
}

fn rgba_tuple(c: Rgba) -> (f64, f64, f64, f64) {
    let a = c.to_f32_array();
    (
        f64::from(a[0]),
        f64::from(a[1]),
        f64::from(a[2]),
        f64::from(a[3]),
    )
}

fn rgba_ns(c: Rgba) -> Retained<NSColor> {
    let a = c.to_f32_array();
    NSColor::colorWithSRGBRed_green_blue_alpha(
        f64::from(a[0]),
        f64::from(a[1]),
        f64::from(a[2]),
        f64::from(a[3]),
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

fn draw_wrapped_text(text: &str, rect: NSRect, size: f64, color: Retained<NSColor>) {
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
