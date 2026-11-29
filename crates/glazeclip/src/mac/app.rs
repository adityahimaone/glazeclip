//! macOS `NSApplication` (Accessory mode) + `NSStatusItem` menu bar icon & menu.

use objc2::rc::Retained;
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSMenu, NSMenuItem, NSStatusBar, NSStatusItem,
    NSVariableStatusItemLength,
};
use objc2_foundation::NSString;

use crate::controller::AppController;
use crate::mac::panel::{install_controller, GlazePanel};

/// Builds the `NSStatusItem` menu bar icon and menu items.
pub fn build_status_item(mtm: MainThreadMarker) -> Retained<NSStatusItem> {
    let status_bar = NSStatusBar::systemStatusBar();
    let item = status_bar.statusItemWithLength(NSVariableStatusItemLength);
    if let Some(button) = item.button(mtm) {
        button.setTitle(&NSString::from_str("GC"));
    }

    let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("GlazeClip"));

    let entries = [
        ("Open Panel (⌘⇧V)", ""),
        ("Pause Recording", ""),
        ("Lock Vault", ""),
        ("Sync Now", ""),
        ("Check Updates", ""),
        ("Launch at Login", ""),
        ("Quit GlazeClip", "q"),
    ];

    for (title, key_equiv) in entries {
        let menu_item = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str(title),
                None,
                &NSString::from_str(key_equiv),
            )
        };
        menu.addItem(&menu_item);
    }

    item.setMenu(Some(&menu));
    item
}

/// Runs the native macOS AppKit event loop in `NSApplicationActivationPolicy::Accessory` mode.
pub fn run_app(controller: AppController) -> Result<(), String> {
    let mtm = MainThreadMarker::new()
        .ok_or_else(|| "macOS AppKit must run on the main thread".to_string())?;

    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);

    let dark_mode = controller.dark_mode_override.unwrap_or(true);
    install_controller(controller);

    let _status_item = build_status_item(mtm);
    let panel = GlazePanel::create(mtm, dark_mode);
    panel.orderFrontRegardless();

    app.run();
    Ok(())
}
