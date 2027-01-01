//! macOS `NSApplication` (Accessory mode), vector template `NSStatusItem` menu bar icon & rich menu,
//! Carbon global hotkey (`⌘⇧V`), smart click-outside / keyboard monitors, and 0.5s clipboard watcher.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::path::Path;
use std::ptr::NonNull;
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::Instant;

use block2::RcBlock;
use glaze_core::icons::GlazeIcon;
use glaze_core::link_preview::is_safe_public_preview_url;
use glaze_core::model::{ClipFilter, ClipKind};
use glaze_core::theme::{GlazeTheme, PanelEdge};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Sel};
use objc2::{define_class, msg_send, sel, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSControlStateValueOff, NSControlStateValueOn,
    NSEvent, NSEventMask, NSEventType, NSMenu, NSMenuItem, NSStatusBar, NSStatusItem,
    NSVariableStatusItemLength,
};
use objc2_foundation::{NSObject, NSObjectProtocol, NSString, NSTimer};

use crate::control::LocalControl;
use crate::controller::AppController;
use crate::link_fetcher::{LinkFetchJob, LinkPreviewFetcher};
use crate::mac::autostart;
use crate::mac::detail_window::{
    handle_auxiliary_key_event, is_auxiliary_window_open, open_unlock_vault_window,
};
use crate::mac::http::MacHttpTransport;
use crate::mac::icons::icon_template_nsimage;
use crate::mac::panel::{
    apply_theme_and_layout, evict_thumbnail_cache, handle_panel_flags_changed,
    handle_panel_key_event, hide_panel, install_controller, install_panel_ui, is_panel_visible,
    refresh_strip, toggle_panel, trigger_copy_feedback, with_controller,
};
use crate::mac::settings_window::{
    is_settings_window_open, open_settings_window, refresh_settings_window,
};
use crate::sync_engine::{SyncEngine, SyncStatusSnapshot};
use crate::updater::{UpdateEvent, UpdateManager, UpdateState};

thread_local! {
    static PAUSE_ITEM: RefCell<Option<Retained<NSMenuItem>>> = const { RefCell::new(None) };
    static PIN_ITEM: RefCell<Option<Retained<NSMenuItem>>> = const { RefCell::new(None) };
    static LOGIN_ITEM: RefCell<Option<Retained<NSMenuItem>>> = const { RefCell::new(None) };
    static VAULT_ITEM: RefCell<Option<Retained<NSMenuItem>>> = const { RefCell::new(None) };
    static UPDATE_ITEM: RefCell<Option<Retained<NSMenuItem>>> = const { RefCell::new(None) };
    static LAST_CHANGE_TOKEN: Cell<u64> = const { Cell::new(0) };
    static LAST_SYNC_DIRTY_GEN: Cell<u64> = const { Cell::new(0) };
    static SYNC_ENGINE: RefCell<Option<SyncEngine>> = const { RefCell::new(None) };
    static LOCAL_CONTROL: RefCell<Option<LocalControl>> = const { RefCell::new(None) };
    static UPDATE_MANAGER: RefCell<Option<UpdateManager>> = const { RefCell::new(None) };
}

/// Returns the live signed updater state for macOS Settings & menu bar UI.
pub fn update_state() -> UpdateState {
    UPDATE_MANAGER.with(|slot| {
        slot.borrow()
            .as_ref()
            .map(UpdateManager::state)
            .unwrap_or_default()
    })
}

/// Triggers an immediate signed GitHub Releases update check.
pub fn trigger_check_updates() {
    UPDATE_MANAGER.with(|slot| {
        if let Some(mgr) = slot.borrow().as_ref() {
            mgr.check_now();
        }
    });
}

/// Downloads, verifies, and installs the currently available update on macOS.
pub fn trigger_install_update() {
    UPDATE_MANAGER.with(|slot| {
        if let Some(mgr) = slot.borrow().as_ref() {
            mgr.install_available_update();
        }
    });
}

/// Returns the live Tailscale Auto-Sync status snapshot for `Settings → Sync & Updates`.
pub fn sync_status() -> SyncStatusSnapshot {
    SYNC_ENGINE.with(|slot| {
        slot.borrow()
            .as_ref()
            .map(SyncEngine::status)
            .unwrap_or_default()
    })
}

/// Enables or disables live Tailscale Auto-Sync in the running background engine.
pub fn set_tailscale_sync_enabled(enabled: bool) {
    SYNC_ENGINE.with(|slot| {
        if let Some(engine) = slot.borrow().as_ref() {
            engine.set_enabled(enabled);
        }
    });
}

/// Triggers an immediate Tailscale peer discovery and bidirectional sync pass.
pub fn trigger_sync_now() {
    SYNC_ENGINE.with(|slot| {
        if let Some(engine) = slot.borrow().as_ref() {
            engine.sync_now();
        }
    });
}

define_class!(
    /// Objective-C target handling all `NSStatusItem` menu actions so every item is enabled.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "GlazeMenuTarget"]
    pub struct GlazeMenuTarget;

    unsafe impl NSObjectProtocol for GlazeMenuTarget {}

    impl GlazeMenuTarget {
        #[unsafe(method(openPanel:))]
        fn open_panel(&self, _sender: Option<&AnyObject>) {
            toggle_panel();
        }

        #[unsafe(method(toggleKeepPinned:))]
        fn toggle_keep_pinned(&self, _sender: Option<&AnyObject>) {
            let pinned = with_controller(|ctrl| ctrl.toggle_panel_pinned()).unwrap_or(false);
            sync_pin_menu_state(pinned);
            refresh_strip();
            refresh_settings_window();
        }

        #[unsafe(method(dockBottom:))]
        fn dock_bottom(&self, _sender: Option<&AnyObject>) {
            set_dock_edge(PanelEdge::Bottom);
        }

        #[unsafe(method(dockLeft:))]
        fn dock_left(&self, _sender: Option<&AnyObject>) {
            set_dock_edge(PanelEdge::Left);
        }

        #[unsafe(method(dockTop:))]
        fn dock_top(&self, _sender: Option<&AnyObject>) {
            set_dock_edge(PanelEdge::Top);
        }

        #[unsafe(method(dockRight:))]
        fn dock_right(&self, _sender: Option<&AnyObject>) {
            set_dock_edge(PanelEdge::Right);
        }

        #[unsafe(method(themeGlass:))]
        fn theme_glass(&self, _sender: Option<&AnyObject>) {
            set_glaze_theme(GlazeTheme::LiquidGlaze);
        }

        #[unsafe(method(themePill:))]
        fn theme_pill(&self, _sender: Option<&AnyObject>) {
            set_glaze_theme(GlazeTheme::Pill);
        }

        #[unsafe(method(themeObsidianCeramic:))]
        fn theme_obsidian_ceramic(&self, _sender: Option<&AnyObject>) {
            set_glaze_theme(GlazeTheme::ObsidianCeramic);
        }

        #[unsafe(method(themeAlabasterStudio:))]
        fn theme_alabaster_studio(&self, _sender: Option<&AnyObject>) {
            set_glaze_theme(GlazeTheme::AlabasterStudio);
        }

        #[unsafe(method(themeTokyoDusk:))]
        fn theme_tokyo_dusk(&self, _sender: Option<&AnyObject>) {
            set_glaze_theme(GlazeTheme::TokyoDusk);
        }

        #[unsafe(method(openSettings:))]
        fn open_settings(&self, _sender: Option<&AnyObject>) {
            open_settings_window();
        }

        #[unsafe(method(togglePause:))]
        fn toggle_pause(&self, _sender: Option<&AnyObject>) {
            let paused = with_controller(|ctrl| {
                ctrl.policy.paused = !ctrl.policy.paused;
                ctrl.policy.paused
            })
            .unwrap_or(false);
            PAUSE_ITEM.with(|slot| {
                if let Some(item) = slot.borrow().as_ref() {
                    let label = if paused {
                        "Resume Recording"
                    } else {
                        "Pause Recording"
                    };
                    item.setTitle(&NSString::from_str(label));
                }
            });
        }

        #[unsafe(method(toggleLaunchAtLogin:))]
        fn toggle_launch_at_login(&self, _sender: Option<&AnyObject>) {
            let next = with_controller(|ctrl| !ctrl.settings.launch_at_login).unwrap_or(true);
            match autostart::set_launch_at_login(next) {
                Ok(()) => {
                    with_controller(|ctrl| ctrl.set_launch_at_login(next));
                    sync_login_menu_state(next);
                    trigger_copy_feedback(
                        None,
                        Some(if next {
                            "Launch at Login enabled"
                        } else {
                            "Launch at Login disabled"
                        }),
                    );
                }
                Err(e) => {
                    trigger_copy_feedback(None, Some(&format!("Launch at Login failed: {e}")));
                }
            }
            refresh_settings_window();
        }

        #[unsafe(method(lockVault:))]
        fn lock_vault(&self, _sender: Option<&AnyObject>) {
            let is_locked = with_controller(|ctrl| ctrl.vault_session.is_locked()).unwrap_or(true);
            if is_locked {
                open_unlock_vault_window();
            } else {
                with_controller(|ctrl| ctrl.lock_vault());
                sync_vault_menu_state(true);
                trigger_copy_feedback(None, Some("Vault locked"));
                refresh_strip();
                refresh_settings_window();
            }
        }

        #[unsafe(method(syncNow:))]
        fn sync_now(&self, _sender: Option<&AnyObject>) {
            trigger_sync_now();
            with_controller(|ctrl| {
                let _ = ctrl.refresh_visible_clips();
            });
            trigger_copy_feedback(None, Some("Syncing Tailscale devices…"));
            refresh_strip();
        }

        #[unsafe(method(checkUpdates:))]
        fn check_updates(&self, _sender: Option<&AnyObject>) {
            match update_state() {
                UpdateState::Available { .. } => {
                    trigger_install_update();
                }
                UpdateState::Checking
                | UpdateState::Downloading { .. }
                | UpdateState::Installing { .. } => {}
                _ => {
                    trigger_check_updates();
                    trigger_copy_feedback(None, Some("Checking GitHub for updates…"));
                }
            }
            refresh_strip();
            refresh_settings_window();
        }

        #[unsafe(method(quitApp:))]
        fn quit_app(&self, _sender: Option<&AnyObject>) {
            if let Some(mtm) = MainThreadMarker::new() {
                NSApplication::sharedApplication(mtm).terminate(None);
            }
        }
    }
);

impl GlazeMenuTarget {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        unsafe { msg_send![Self::alloc(mtm), init] }
    }
}

fn set_dock_edge(edge: PanelEdge) {
    with_controller(|ctrl| ctrl.set_panel_edge(edge));
    apply_theme_and_layout();
    refresh_settings_window();
}

fn set_glaze_theme(theme: GlazeTheme) {
    with_controller(|ctrl| ctrl.set_theme(theme));
    apply_theme_and_layout();
    refresh_settings_window();
}

fn sync_pin_menu_state(pinned: bool) {
    PIN_ITEM.with(|slot| {
        if let Some(item) = slot.borrow().as_ref() {
            item.setState(if pinned {
                NSControlStateValueOn
            } else {
                NSControlStateValueOff
            });
            item.setImage(Some(&icon_template_nsimage(
                if pinned {
                    GlazeIcon::PinFill
                } else {
                    GlazeIcon::Pin
                },
                15.0,
            )));
        }
    });
}

fn sync_login_menu_state(enabled: bool) {
    LOGIN_ITEM.with(|slot| {
        if let Some(item) = slot.borrow().as_ref() {
            item.setState(if enabled {
                NSControlStateValueOn
            } else {
                NSControlStateValueOff
            });
        }
    });
}

fn sync_update_menu_state(state: &UpdateState) {
    UPDATE_ITEM.with(|slot| {
        if let Some(item) = slot.borrow().as_ref() {
            let title = match state {
                UpdateState::Available { version, .. } => format!("Update to v{version}…"),
                UpdateState::Checking => "Checking for Updates…".to_string(),
                UpdateState::Downloading { version } => format!("Downloading v{version}…"),
                UpdateState::Installing { version } => format!("Installing v{version}…"),
                _ => "Check for Updates…".to_string(),
            };
            item.setTitle(&NSString::from_str(&title));
        }
    });
}

fn sync_vault_menu_state(locked: bool) {
    VAULT_ITEM.with(|slot| {
        if let Some(item) = slot.borrow().as_ref() {
            let title = if locked {
                "Unlock Vault…"
            } else {
                "Lock Vault"
            };
            item.setTitle(&NSString::from_str(title));
            item.setImage(Some(&icon_template_nsimage(
                if locked {
                    GlazeIcon::Lock
                } else {
                    GlazeIcon::Unlock
                },
                15.0,
            )));
        }
    });
}

/// Builds the `NSStatusItem` with vector template icon and rich enabled menu items.
pub fn build_status_item(
    mtm: MainThreadMarker,
) -> (Retained<NSStatusItem>, Retained<GlazeMenuTarget>) {
    let status_bar = NSStatusBar::systemStatusBar();
    let item = status_bar.statusItemWithLength(NSVariableStatusItemLength);
    if let Some(button) = item.button(mtm) {
        let icon = icon_template_nsimage(GlazeIcon::Paste, 18.0);
        button.setImage(Some(&icon));
        button.setTitle(&NSString::from_str(""));
    }

    let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("GlazeClip"));
    let target = GlazeMenuTarget::new(mtm);

    let add = |title: &str, action: Sel, key: &str, icon: GlazeIcon| -> Retained<NSMenuItem> {
        let mi = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str(title),
                Some(action),
                &NSString::from_str(key),
            )
        };
        mi.setImage(Some(&icon_template_nsimage(icon, 15.0)));
        unsafe { mi.setTarget(Some(&target)) };
        menu.addItem(&mi);
        mi
    };

    add(
        "Open GlazeClip (⌘⇧V)",
        sel!(openPanel:),
        "",
        GlazeIcon::Clock,
    );
    let is_pinned = with_controller(|c| c.settings.panel_pinned).unwrap_or(false);
    let pin_item = add(
        "Keep Panel Pinned (⌘P)",
        sel!(toggleKeepPinned:),
        "",
        if is_pinned {
            GlazeIcon::PinFill
        } else {
            GlazeIcon::Pin
        },
    );
    pin_item.setState(if is_pinned {
        NSControlStateValueOn
    } else {
        NSControlStateValueOff
    });
    PIN_ITEM.with(|slot| *slot.borrow_mut() = Some(pin_item));

    menu.addItem(&NSMenuItem::separatorItem(mtm));
    add("Dock Bottom", sel!(dockBottom:), "", GlazeIcon::Dock);
    add("Dock Left", sel!(dockLeft:), "", GlazeIcon::MoveArrows);
    add("Dock Top", sel!(dockTop:), "", GlazeIcon::MoveArrows);
    add("Dock Right", sel!(dockRight:), "", GlazeIcon::MoveArrows);

    menu.addItem(&NSMenuItem::separatorItem(mtm));
    add("Theme: Glass", sel!(themeGlass:), "", GlazeIcon::Eye);
    add("Theme: Pill", sel!(themePill:), "", GlazeIcon::WindowFrame);
    add(
        "Theme: Obsidian Ceramic",
        sel!(themeObsidianCeramic:),
        "",
        GlazeIcon::Palette,
    );
    add(
        "Theme: Alabaster Studio",
        sel!(themeAlabasterStudio:),
        "",
        GlazeIcon::Palette,
    );
    add(
        "Theme: Tokyo Dusk",
        sel!(themeTokyoDusk:),
        "",
        GlazeIcon::Palette,
    );

    menu.addItem(&NSMenuItem::separatorItem(mtm));
    add(
        "Advanced settings… (⌘,)",
        sel!(openSettings:),
        ",",
        GlazeIcon::Gear,
    );
    let login_item = add(
        "Launch at Login",
        sel!(toggleLaunchAtLogin:),
        "",
        GlazeIcon::Clock,
    );
    let login_on = with_controller(|c| c.settings.launch_at_login).unwrap_or(false)
        || autostart::is_launch_at_login_enabled();
    login_item.setState(if login_on {
        NSControlStateValueOn
    } else {
        NSControlStateValueOff
    });
    LOGIN_ITEM.with(|slot| *slot.borrow_mut() = Some(login_item));

    let pause_item = add("Pause Recording", sel!(togglePause:), "", GlazeIcon::Shield);
    PAUSE_ITEM.with(|slot| *slot.borrow_mut() = Some(pause_item));
    let vault_item = add("Unlock Vault…", sel!(lockVault:), "", GlazeIcon::Lock);
    VAULT_ITEM.with(|slot| *slot.borrow_mut() = Some(vault_item));
    add("Sync Now", sel!(syncNow:), "", GlazeIcon::Sync);
    let update_item = add(
        "Check for Updates…",
        sel!(checkUpdates:),
        "",
        GlazeIcon::Download,
    );
    UPDATE_ITEM.with(|slot| *slot.borrow_mut() = Some(update_item));

    menu.addItem(&NSMenuItem::separatorItem(mtm));
    add("Quit GlazeClip (⌘Q)", sel!(quitApp:), "q", GlazeIcon::Info);

    item.setMenu(Some(&menu));
    (item, target)
}

/// Registers the global `⌘⇧V` hotkey via Carbon `RegisterEventHotKey`.
fn register_global_hotkey() {
    #[repr(C)]
    struct EventTypeSpec {
        event_class: u32,
        event_kind: u32,
    }
    #[repr(C)]
    struct EventHotKeyID {
        signature: u32,
        id: u32,
    }

    type EventHandlerCallRef = *mut c_void;
    type EventRef = *mut c_void;
    type EventTargetRef = *mut c_void;
    type EventHotKeyRef = *mut c_void;
    type EventHandlerRef = *mut c_void;

    const K_EVENT_CLASS_KEYBOARD: u32 = u32::from_be_bytes(*b"keyb");
    const K_EVENT_HOT_KEY_PRESSED: u32 = 5;
    const K_VK_ANSI_V: u32 = 9;
    const CMD_KEY: u32 = 1 << 8;
    const SHIFT_KEY: u32 = 1 << 9;

    extern "C" fn hotkey_callback(
        _next: EventHandlerCallRef,
        _event: EventRef,
        _user_data: *mut c_void,
    ) -> i32 {
        toggle_panel();
        0
    }

    extern "C" {
        fn GetApplicationEventTarget() -> EventTargetRef;
        fn InstallEventHandler(
            in_target: EventTargetRef,
            in_handler: extern "C" fn(EventHandlerCallRef, EventRef, *mut c_void) -> i32,
            in_num_types: u32,
            in_list: *const EventTypeSpec,
            in_user_data: *mut c_void,
            out_ref: *mut EventHandlerRef,
        ) -> i32;
        fn RegisterEventHotKey(
            in_hot_key_code: u32,
            in_hot_key_modifiers: u32,
            in_hot_key_id: EventHotKeyID,
            in_target: EventTargetRef,
            in_options: u32,
            out_ref: *mut EventHotKeyRef,
        ) -> i32;
    }

    unsafe {
        let spec = EventTypeSpec {
            event_class: K_EVENT_CLASS_KEYBOARD,
            event_kind: K_EVENT_HOT_KEY_PRESSED,
        };
        let target = GetApplicationEventTarget();
        let mut handler_ref: EventHandlerRef = std::ptr::null_mut();
        let _ = InstallEventHandler(
            target,
            hotkey_callback,
            1,
            &spec,
            std::ptr::null_mut(),
            &mut handler_ref,
        );
        let key_id = EventHotKeyID {
            signature: u32::from_be_bytes(*b"GLZC"),
            id: 1,
        };
        let mut hotkey_ref: EventHotKeyRef = std::ptr::null_mut();
        let _ = RegisterEventHotKey(
            K_VK_ANSI_V,
            CMD_KEY | SHIFT_KEY,
            key_id,
            target,
            0,
            &mut hotkey_ref,
        );
    }
}

/// Installs global click-outside dismissal (respecting `panel_pinned`, `SettingsWindow`,
/// and auxiliary Detail/Edit/Rename windows), global `FlagsChanged` monitor for dynamic `⌘`
/// badge reveal, and local `KeyDown | FlagsChanged` monitor.
#[allow(clippy::type_complexity)]
fn install_event_monitors() -> (
    Option<Retained<AnyObject>>,
    Option<Retained<AnyObject>>,
    Option<Retained<AnyObject>>,
) {
    let click_block = RcBlock::new(|_event: NonNull<NSEvent>| {
        if !is_panel_visible() {
            return;
        }
        if is_settings_window_open() || is_auxiliary_window_open() {
            return;
        }
        let pinned = with_controller(|ctrl| ctrl.settings.panel_pinned).unwrap_or(false);
        if !pinned {
            hide_panel();
        }
    });
    let global_click = NSEvent::addGlobalMonitorForEventsMatchingMask_handler(
        NSEventMask::LeftMouseDown | NSEventMask::RightMouseDown,
        &click_block,
    );

    let global_flags_block = RcBlock::new(|event: NonNull<NSEvent>| {
        let ev = unsafe { event.as_ref() };
        handle_panel_flags_changed(ev);
    });
    let global_flags = NSEvent::addGlobalMonitorForEventsMatchingMask_handler(
        NSEventMask::FlagsChanged,
        &global_flags_block,
    );

    let key_block = RcBlock::new(|event: NonNull<NSEvent>| -> *mut NSEvent {
        let ev = unsafe { event.as_ref() };
        if ev.r#type() == NSEventType::FlagsChanged {
            handle_panel_flags_changed(ev);
            return event.as_ptr();
        }
        if handle_auxiliary_key_event(ev) {
            return std::ptr::null_mut();
        }
        if handle_panel_key_event(ev) {
            std::ptr::null_mut()
        } else {
            event.as_ptr()
        }
    });
    let local_key = unsafe {
        NSEvent::addLocalMonitorForEventsMatchingMask_handler(
            NSEventMask::KeyDown | NSEventMask::FlagsChanged,
            &key_block,
        )
    };

    (global_click, global_flags, local_key)
}

struct ThumbUpgradeResult {
    clip_id: String,
    old_thumb_path: Option<String>,
    new_thumb_path: String,
}

/// Starts a lightweight 0.5s timer that checks `NSPasteboard.changeCount`,
/// drains/applies background `LinkPreviewFetcher` jobs and Retina thumbnail upgrades,
/// and runs idle Vault / Secret Guard timers.
fn start_clipboard_timer(
    fetcher: LinkPreviewFetcher,
    thumb_upgrade_rx: Option<Receiver<ThumbUpgradeResult>>,
) -> Retained<NSTimer> {
    let backend = glaze_clipboard::native_backend();
    LAST_CHANGE_TOKEN.set(backend.change_token());

    let block = RcBlock::new(move |_timer: NonNull<NSTimer>| {
        let now = Instant::now();
        let now_ms = AppController::now_ms();
        let tok = backend.change_token();
        let mut changed = false;

        if tok != LAST_CHANGE_TOKEN.get() {
            LAST_CHANGE_TOKEN.set(tok);
            if let Some(payload) = backend.read_current() {
                with_controller(|ctrl| {
                    let _ = ctrl.ingest_clipboard_payload(&payload, now);
                });
                changed = true;
            }
        }

        // Hand off newly queued public HTTPS links to the background LinkPreviewFetcher
        let pending_jobs =
            with_controller(|ctrl| ctrl.drain_pending_link_jobs()).unwrap_or_default();
        for job in pending_jobs {
            fetcher.enqueue(job);
        }

        // Apply any completed link preview metadata & refresh strip live
        while let Some(res) = fetcher.poll_result() {
            if let Some(ref og_path) = res.og_thumb_path {
                evict_thumbnail_cache(og_path);
            }
            if let Some(ref fav_path) = res.favicon_path {
                evict_thumbnail_cache(fav_path);
            }
            let applied =
                with_controller(|ctrl| ctrl.apply_link_preview_result(res).unwrap_or(false))
                    .unwrap_or(false);
            if applied {
                changed = true;
            }
        }

        // Apply any completed legacy <=320px -> 640px Retina thumbnail upgrades
        if let Some(ref rx) = thumb_upgrade_rx {
            while let Ok(upgraded) = rx.try_recv() {
                if let Some(ref old) = upgraded.old_thumb_path {
                    evict_thumbnail_cache(old);
                }
                evict_thumbnail_cache(&upgraded.new_thumb_path);
                with_controller(|ctrl| {
                    let _ = ctrl.history.update_clip_link_metadata(
                        &upgraded.clip_id,
                        None,
                        None,
                        Some(&upgraded.new_thumb_path),
                        None,
                    );
                    let _ = ctrl.refresh_visible_clips();
                });
                changed = true;
            }
        }

        // Local control (ADR-044). A copy it makes must not be captured again.
        let controlled = LOCAL_CONTROL.with(|slot| {
            with_controller(|ctrl| {
                ctrl.poll_local_control(&mut slot.borrow_mut(), backend.as_ref())
            })
        });
        if controlled == Some(true) {
            LAST_CHANGE_TOKEN.set(backend.change_token());
            changed = true;
        }

        with_controller(|ctrl| {
            ctrl.check_idle_and_timers(now, now_ms, Some(backend.as_ref()));
            sync_vault_menu_state(ctrl.vault_session.is_locked());
            sync_login_menu_state(ctrl.settings.launch_at_login);
        });

        // Push newly captured / edited / deleted local clips over Tailscale immediately
        let cur_dirty = with_controller(|ctrl| ctrl.sync_dirty_gen).unwrap_or(0);
        if cur_dirty != LAST_SYNC_DIRTY_GEN.get() {
            LAST_SYNC_DIRTY_GEN.set(cur_dirty);
            SYNC_ENGINE.with(|slot| {
                if let Some(engine) = slot.borrow().as_ref() {
                    engine.notify_local_change();
                }
            });
        }

        // Drain incoming remote Tailscale sync batches and apply via AppController
        let incoming_batches = SYNC_ENGINE.with(|slot| {
            slot.borrow()
                .as_ref()
                .map(SyncEngine::drain_incoming)
                .unwrap_or_default()
        });
        let mut synced_toast: Option<String> = None;
        for batch in incoming_batches {
            let applied = with_controller(|ctrl| {
                ctrl.apply_remote_sync_batch(
                    &batch.changes,
                    Some(&batch.peer),
                    Some(backend.as_ref()),
                )
                .ok()
                .flatten()
                .map(|(origin, count)| (origin, count, ctrl.toast_message.clone()))
            })
            .flatten();
            if let Some((_, count, toast)) = applied {
                changed = true;
                // Refresh change token immediately so Universal Clipboard write isn't re-captured
                LAST_CHANGE_TOKEN.set(backend.change_token());
                if count > 0 {
                    synced_toast = toast;
                }
            }
        }
        if synced_toast.is_some() {
            if let Some(msg) = synced_toast {
                trigger_copy_feedback(None, Some(&msg));
            }
            refresh_settings_window();
        }

        // Drain signed GitHub Releases updater events (ADR-043)
        let upd_events = UPDATE_MANAGER.with(|slot| {
            slot.borrow()
                .as_ref()
                .map(UpdateManager::drain_events)
                .unwrap_or_default()
        });
        let mut exit_for_update = false;
        let mut upd_ui_changed = false;
        for ev in upd_events {
            match ev {
                UpdateEvent::StateChanged(st) => {
                    sync_update_menu_state(&st);
                    upd_ui_changed = true;
                }
                UpdateEvent::Toast(msg) => {
                    with_controller(|ctrl| {
                        ctrl.toast_message = Some(msg.clone());
                    });
                    trigger_copy_feedback(None, Some(&msg));
                    upd_ui_changed = true;
                }
                UpdateEvent::ReadyToExitForInstall => {
                    exit_for_update = true;
                }
            }
        }
        if upd_ui_changed {
            refresh_settings_window();
        }
        if exit_for_update {
            if let Some(mtm) = MainThreadMarker::new() {
                NSApplication::sharedApplication(mtm).terminate(None);
            }
            return;
        }

        if changed {
            refresh_strip();
        }
    });

    unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(0.5, true, &block) }
}

/// Runs the native macOS AppKit event loop in `NSApplicationActivationPolicy::Accessory` mode.
pub fn run_app(controller: AppController) -> Result<(), String> {
    let mtm = MainThreadMarker::new()
        .ok_or_else(|| "macOS AppKit must run on the main thread".to_string())?;

    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);

    let dark_mode = controller.dark_mode_override.unwrap_or(true);
    let thumbs_dir = controller.data_dir.join("thumbs");
    let fetch_links_on_boot = controller.settings.fetch_link_previews;
    let fetcher = LinkPreviewFetcher::new(Box::new(MacHttpTransport::new()), thumbs_dir);

    // Start Zero-Config Tailscale Auto-Sync Engine (ADR-042)
    let sync_data_dir = controller.data_dir.clone();
    let sync_device_id = controller.device_id.clone();
    let sync_secret = controller.device_identity.secret_key_b64u();
    let sync_enabled = controller.settings.tailscale_auto_sync;
    if let Ok(engine) = SyncEngine::start(sync_data_dir, sync_device_id, sync_secret, sync_enabled)
    {
        SYNC_ENGINE.with(|slot| *slot.borrow_mut() = Some(engine));
    }

    // Start Signed GitHub Releases Auto-Updater (ADR-043)
    if let Ok(mgr) = UpdateManager::start(
        controller.data_dir.clone(),
        Box::new(MacHttpTransport::new()),
    ) {
        UPDATE_MANAGER.with(|slot| *slot.borrow_mut() = Some(mgr));
    }

    install_controller(controller);

    // On startup, backfill up to 16 recent public HTTPS link clips missing an OG thumbnail
    // (even if link_title was previously populated without an OG image).
    if fetch_links_on_boot {
        let backfill: Vec<LinkFetchJob> = with_controller(|ctrl| {
            let filter = ClipFilter {
                kind: Some(ClipKind::Link),
                ..ClipFilter::default()
            };
            ctrl.history
                .search_clips("", &filter, 64)
                .unwrap_or_default()
                .into_iter()
                .filter(|c| c.thumb_path.is_none())
                .filter_map(|c| {
                    let url = c.clip.text_content?.trim().to_string();
                    if is_safe_public_preview_url(&url) {
                        Some(LinkFetchJob {
                            clip_id: c.clip.id,
                            content_hash: c.clip.content_hash,
                            url,
                        })
                    } else {
                        None
                    }
                })
                .take(16)
                .collect()
        })
        .unwrap_or_default();
        fetcher.enqueue_all(backfill);
    }

    // One-shot startup pass: transparently upgrade recent Image clips with missing or
    // legacy <=320px thumbnails to 640px Retina area-averaged PNGs on a background thread
    // that exits immediately upon completion (0% idle CPU).
    let thumb_upgrade_rx = {
        let (blobs_opt, jobs) = with_controller(|ctrl| {
            let filter = ClipFilter {
                kind: Some(ClipKind::Image),
                ..ClipFilter::default()
            };
            let jobs: Vec<(String, String, String, Option<String>)> = ctrl
                .history
                .search_clips("", &filter, 32)
                .unwrap_or_default()
                .into_iter()
                .filter_map(|stored| {
                    let raw_path = stored
                        .raw_blob_path
                        .as_deref()
                        .or(stored.blob_path.as_deref())?;
                    if !Path::new(raw_path).is_file() {
                        return None;
                    }
                    let needs_upgrade = match stored.thumb_path.as_deref() {
                        None => true,
                        Some(tp) => {
                            let p = Path::new(tp);
                            !p.is_file() || glaze_storage::thumbnail_is_low_res(p)
                        }
                    };
                    if needs_upgrade {
                        Some((
                            stored.clip.id,
                            stored.clip.content_hash,
                            raw_path.to_string(),
                            stored.thumb_path,
                        ))
                    } else {
                        None
                    }
                })
                .collect();
            (Some(ctrl.blobs.clone()), jobs)
        })
        .unwrap_or((None, Vec::new()));

        if let (Some(blobs), false) = (blobs_opt, jobs.is_empty()) {
            let (tx, rx) = mpsc::channel::<ThumbUpgradeResult>();
            let _ = thread::Builder::new()
                .name("glaze-thumb-upgrade".to_string())
                .spawn(move || {
                    for (clip_id, content_hash, raw_path, old_thumb_path) in jobs {
                        let Ok(raw_bytes) = std::fs::read(&raw_path) else {
                            continue;
                        };
                        let old_dims = old_thumb_path
                            .as_deref()
                            .and_then(|tp| glaze_storage::read_png_dimensions(Path::new(tp)));
                        if let Ok((upgraded_path, tw, th)) =
                            blobs.ensure_retina_thumbnail_png(&content_hash, &raw_bytes)
                        {
                            let new_thumb_path = upgraded_path.to_string_lossy().into_owned();
                            let changed_path =
                                old_thumb_path.as_deref() != Some(new_thumb_path.as_str());
                            let changed_dims = old_dims != Some((tw, th));
                            if (changed_path || changed_dims)
                                && tx
                                    .send(ThumbUpgradeResult {
                                        clip_id,
                                        old_thumb_path,
                                        new_thumb_path,
                                    })
                                    .is_err()
                            {
                                break;
                            }
                        }
                    }
                });
            Some(rx)
        } else {
            None
        }
    };

    // Reconcile persisted Launch at Login setting with ~/Library/LaunchAgents plist on boot
    let want_login = with_controller(|ctrl| ctrl.settings.launch_at_login).unwrap_or(false);
    if want_login && !autostart::is_launch_at_login_enabled() {
        let _ = autostart::set_launch_at_login(true);
    }

    let (_status_item, _menu_target) = build_status_item(mtm);
    install_panel_ui(mtm, dark_mode);
    register_global_hotkey();
    let (_global_click, _global_flags, _local_key) = install_event_monitors();
    let _poll_timer = start_clipboard_timer(fetcher, thumb_upgrade_rx);

    app.run();
    Ok(())
}
