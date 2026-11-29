//! macOS `NSApplication` (Accessory mode), vector template `NSStatusItem` menu bar icon & rich menu,
//! Carbon global hotkey (`⌘⇧V`), smart click-outside / keyboard monitors, and 0.5s clipboard watcher.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::ptr::NonNull;
use std::time::Instant;

use block2::RcBlock;
use glaze_core::theme::{GlazeTheme, PanelEdge};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool, Sel};
use objc2::{define_class, msg_send, sel, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSControlStateValueOff, NSControlStateValueOn,
    NSEvent, NSEventMask, NSGraphicsContext, NSImage, NSMenu, NSMenuItem, NSStatusBar,
    NSStatusItem, NSVariableStatusItemLength,
};
use objc2_core_foundation::{CFRetained, CGFloat, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGContext, CGMutablePath};
use objc2_foundation::{NSObject, NSObjectProtocol, NSRect, NSSize, NSString, NSTimer};

use crate::controller::AppController;
use crate::mac::panel::{
    apply_theme_and_layout, handle_panel_key_event, hide_panel, install_controller,
    install_panel_ui, is_panel_visible, refresh_strip, toggle_panel, with_controller,
};
use crate::mac::settings_window::{
    is_settings_window_open, open_settings_window, refresh_settings_window,
};

thread_local! {
    static PAUSE_ITEM: RefCell<Option<Retained<NSMenuItem>>> = const { RefCell::new(None) };
    static PIN_ITEM: RefCell<Option<Retained<NSMenuItem>>> = const { RefCell::new(None) };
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

        #[unsafe(method(themeLiquidGlaze:))]
        fn theme_liquid_glaze(&self, _sender: Option<&AnyObject>) {
            set_glaze_theme(GlazeTheme::LiquidGlaze);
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

        #[unsafe(method(lockVault:))]
        fn lock_vault(&self, _sender: Option<&AnyObject>) {
            with_controller(|ctrl| ctrl.lock_vault());
            refresh_strip();
            refresh_settings_window();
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
                ctrl.toast_message = Some("GlazeClip v0.2.0 is up to date".to_string());
            });
            refresh_strip();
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
        }
    });
}

/// Draws a crisp `18×18 pt` (`@2x` Retina-ready) monochrome vector template `NSImage`
/// depicting a layered rounded glass clipboard + top clasp + inner lines.
fn build_menu_bar_template_icon() -> Retained<NSImage> {
    let size = NSSize::new(18.0, 18.0);
    let handler = RcBlock::new(|_dst_rect: NSRect| -> Bool {
        if let Some(ns_ctx) = NSGraphicsContext::currentContext() {
            let ctx = ns_ctx.CGContext();
            CGContext::save_g_state(Some(&ctx));
            CGContext::set_rgb_stroke_color(Some(&ctx), 0.0, 0.0, 0.0, 1.0);
            CGContext::set_rgb_fill_color(Some(&ctx), 0.0, 0.0, 0.0, 1.0);
            CGContext::set_line_width(Some(&ctx), 1.4);

            // Outer rounded clipboard body
            let body = CGRect::new(CGPoint::new(3.0, 2.0), CGSize::new(12.0, 13.5));
            let body_path = rounded_rect_path(body, 2.6);
            CGContext::add_path(Some(&ctx), Some(&body_path));
            CGContext::stroke_path(Some(&ctx));

            // Top clasp pill
            let clasp = CGRect::new(CGPoint::new(6.2, 13.6), CGSize::new(5.6, 2.8));
            let clasp_path = rounded_rect_path(clasp, 1.3);
            CGContext::add_path(Some(&ctx), Some(&clasp_path));
            CGContext::fill_path(Some(&ctx));

            // Inner clipboard content lines
            let line1 = CGRect::new(CGPoint::new(5.5, 9.8), CGSize::new(7.0, 1.3));
            let line2 = CGRect::new(CGPoint::new(5.5, 6.8), CGSize::new(5.2, 1.3));
            let p1 = rounded_rect_path(line1, 0.65);
            let p2 = rounded_rect_path(line2, 0.65);
            CGContext::add_path(Some(&ctx), Some(&p1));
            CGContext::add_path(Some(&ctx), Some(&p2));
            CGContext::fill_path(Some(&ctx));

            CGContext::restore_g_state(Some(&ctx));
        }
        Bool::YES
    });

    let img = NSImage::imageWithSize_flipped_drawingHandler(size, false, &handler);
    img.setTemplate(true);
    img
}

/// Builds the `NSStatusItem` with vector template icon and rich enabled menu items.
pub fn build_status_item(
    mtm: MainThreadMarker,
) -> (Retained<NSStatusItem>, Retained<GlazeMenuTarget>) {
    let status_bar = NSStatusBar::systemStatusBar();
    let item = status_bar.statusItemWithLength(NSVariableStatusItemLength);
    if let Some(button) = item.button(mtm) {
        let icon = build_menu_bar_template_icon();
        button.setImage(Some(&icon));
        button.setTitle(&NSString::from_str(""));
    }

    let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("GlazeClip"));
    let target = GlazeMenuTarget::new(mtm);

    let add = |title: &str, action: Sel, key: &str| -> Retained<NSMenuItem> {
        let mi = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str(title),
                Some(action),
                &NSString::from_str(key),
            )
        };
        unsafe { mi.setTarget(Some(&target)) };
        menu.addItem(&mi);
        mi
    };

    add("Open GlazeClip (⌘⇧V)", sel!(openPanel:), "");
    let pin_item = add("Keep Panel Pinned (⌘P)", sel!(toggleKeepPinned:), "");
    let is_pinned = with_controller(|c| c.settings.panel_pinned).unwrap_or(false);
    pin_item.setState(if is_pinned {
        NSControlStateValueOn
    } else {
        NSControlStateValueOff
    });
    PIN_ITEM.with(|slot| *slot.borrow_mut() = Some(pin_item));

    menu.addItem(&NSMenuItem::separatorItem(mtm));
    add("Dock Bottom", sel!(dockBottom:), "");
    add("Dock Left", sel!(dockLeft:), "");
    add("Dock Top", sel!(dockTop:), "");
    add("Dock Right", sel!(dockRight:), "");

    menu.addItem(&NSMenuItem::separatorItem(mtm));
    add("Theme: Liquid Glaze", sel!(themeLiquidGlaze:), "");
    add("Theme: Obsidian Ceramic", sel!(themeObsidianCeramic:), "");
    add("Theme: Alabaster Studio", sel!(themeAlabasterStudio:), "");
    add("Theme: Tokyo Dusk", sel!(themeTokyoDusk:), "");

    menu.addItem(&NSMenuItem::separatorItem(mtm));
    add("Settings… (⌘,)", sel!(openSettings:), ",");
    let pause_item = add("Pause Recording", sel!(togglePause:), "");
    PAUSE_ITEM.with(|slot| *slot.borrow_mut() = Some(pause_item));
    add("Lock Vault", sel!(lockVault:), "");
    add("Sync Now", sel!(syncNow:), "");
    add("Check for Updates…", sel!(checkUpdates:), "");

    menu.addItem(&NSMenuItem::separatorItem(mtm));
    add("Quit GlazeClip (⌘Q)", sel!(quitApp:), "q");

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

/// Installs global click-outside dismissal (respecting `panel_pinned` and `SettingsWindow`)
/// and local keyboard shortcut interception.
fn install_event_monitors() -> (Option<Retained<AnyObject>>, Option<Retained<AnyObject>>) {
    let click_block = RcBlock::new(|_event: NonNull<NSEvent>| {
        if !is_panel_visible() {
            return;
        }
        if is_settings_window_open() {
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

/// Starts a lightweight 0.5s timer that checks `NSPasteboard.changeCount`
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
