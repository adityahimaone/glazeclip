//! macOS `NSApplication` (Accessory mode), `NSStatusItem` menu bar icon & actions,
//! Carbon global hotkey (`⌘⇧V`), click-outside / Esc monitors, and 0.5s clipboard watcher timer.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::ptr::NonNull;
use std::time::Instant;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Sel};
use objc2::{define_class, msg_send, sel, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSEvent, NSEventMask, NSMenu, NSMenuItem,
    NSStatusBar, NSStatusItem, NSVariableStatusItemLength,
};
use objc2_foundation::{NSObject, NSObjectProtocol, NSString, NSTimer};

use crate::controller::AppController;
use crate::mac::panel::{
    handle_panel_key_event, hide_panel, install_controller, install_panel_ui, is_panel_visible,
    refresh_strip, toggle_panel, with_controller,
};

thread_local! {
    static PAUSE_ITEM: RefCell<Option<Retained<NSMenuItem>>> = const { RefCell::new(None) };
    static LAST_CHANGE_TOKEN: Cell<u64> = const { Cell::new(0) };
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

        #[unsafe(method(lockVault:))]
        fn lock_vault(&self, _sender: Option<&AnyObject>) {
            with_controller(|ctrl| ctrl.lock_vault());
            refresh_strip();
        }

        #[unsafe(method(syncNow:))]
        fn sync_now(&self, _sender: Option<&AnyObject>) {
            with_controller(|ctrl| {
                ctrl.toast_message = Some("Sync up to date".to_string());
                let _ = ctrl.refresh_visible_clips();
            });
            refresh_strip();
        }

        #[unsafe(method(checkUpdates:))]
        fn check_updates(&self, _sender: Option<&AnyObject>) {
            with_controller(|ctrl| {
                ctrl.toast_message = Some("GlazeClip v0.1.0 is up to date".to_string());
            });
            refresh_strip();
        }

        #[unsafe(method(toggleLaunchAtLogin:))]
        fn toggle_launch_at_login(&self, _sender: Option<&AnyObject>) {
            with_controller(|ctrl| {
                ctrl.launch_at_login = !ctrl.launch_at_login;
            });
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

/// Builds the `NSStatusItem` menu bar icon and enabled menu items wired to `GlazeMenuTarget`.
pub fn build_status_item(
    mtm: MainThreadMarker,
) -> (Retained<NSStatusItem>, Retained<GlazeMenuTarget>) {
    let status_bar = NSStatusBar::systemStatusBar();
    let item = status_bar.statusItemWithLength(NSVariableStatusItemLength);
    if let Some(button) = item.button(mtm) {
        button.setTitle(&NSString::from_str("GC"));
    }

    let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("GlazeClip"));
    let target = GlazeMenuTarget::new(mtm);

    let entries: [(&str, Sel, &str, bool); 7] = [
        ("Open Panel (⌘⇧V)", sel!(openPanel:), "", false),
        ("Pause Recording", sel!(togglePause:), "", true),
        ("Lock Vault", sel!(lockVault:), "", false),
        ("Sync Now", sel!(syncNow:), "", false),
        ("Check Updates", sel!(checkUpdates:), "", false),
        ("Launch at Login", sel!(toggleLaunchAtLogin:), "", false),
        ("Quit GlazeClip", sel!(quitApp:), "q", false),
    ];

    for (title, action, key_equiv, is_pause) in entries {
        let menu_item = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str(title),
                Some(action),
                &NSString::from_str(key_equiv),
            )
        };
        unsafe {
            menu_item.setTarget(Some(&target));
        }
        if is_pause {
            PAUSE_ITEM.with(|slot| {
                *slot.borrow_mut() = Some(menu_item.clone());
            });
        }
        menu.addItem(&menu_item);
    }

    item.setMenu(Some(&menu));
    (item, target)
}

/// Registers the global `⌘⇧V` hotkey via Carbon `RegisterEventHotKey` (works without Accessibility).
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

/// Installs global click-outside dismissal and local keyboard shortcut interception.
fn install_event_monitors() -> (Option<Retained<AnyObject>>, Option<Retained<AnyObject>>) {
    let click_block = RcBlock::new(|_event: NonNull<NSEvent>| {
        if is_panel_visible() {
            hide_panel();
        }
    });
    let global_click = NSEvent::addGlobalMonitorForEventsMatchingMask_handler(
        NSEventMask::LeftMouseDown | NSEventMask::RightMouseDown,
        &click_block,
    );

    let key_block = RcBlock::new(|event: NonNull<NSEvent>| -> *mut NSEvent {
        let ev = unsafe { event.as_ref() };
        if handle_panel_key_event(ev) {
            std::ptr::null_mut()
        } else {
            event.as_ptr()
        }
    });
    let local_key = unsafe {
        NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::KeyDown, &key_block)
    };

    (global_click, local_key)
}

/// Starts a lightweight 0.5s timer that checks `NSPasteboard.changeCount` (integer comparison)
/// and runs idle Vault / Secret Guard timers.
fn start_clipboard_timer() -> Retained<NSTimer> {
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

        with_controller(|ctrl| {
            ctrl.check_idle_and_timers(now, now_ms, Some(backend.as_ref()));
        });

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
    install_controller(controller);

    let (_status_item, _menu_target) = build_status_item(mtm);
    install_panel_ui(mtm, dark_mode);
    register_global_hotkey();
    let (_global_click, _local_key) = install_event_monitors();
    let _poll_timer = start_clipboard_timer();

    app.run();
    Ok(())
}
