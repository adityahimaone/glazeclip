//! Native macOS AppKit + Core Graphics + Core Text + Liquid Glass UI layer.

pub mod app;
pub mod autostart;
pub mod detail_window;
pub mod glass;
pub mod http;
pub mod icons;
pub mod keychain;
pub mod panel;
pub mod settings_window;

use std::mem;

use objc2::MainThreadMarker;

use crate::controller::AppController;
use crate::mac::glass::detect_glass_kind;
use crate::mac::panel::default_bottom_strip_frame;

pub use http::MacHttpTransport;
pub use keychain::MacSecretStore;

/// Launches the native macOS menu-bar app.
pub fn run(controller: AppController) -> Result<(), String> {
    app::run_app(controller)
}

/// Returns the runtime-detected macOS glass class name (`NSGlassEffectView` on macOS 26+).
pub fn detect_glass_surface() -> &'static str {
    detect_glass_kind().as_str()
}

/// Verifies panel geometry/layout creation on macOS without entering `NSApp.run()`.
/// Returns `((width, height), creation_elapsed_ms)` after AppKit bootstrap.
pub fn create_panel_layout_smoke_test() -> Result<((f64, f64), f64), String> {
    let mtm = MainThreadMarker::new()
        .ok_or_else(|| "panel smoke test must run on main thread".to_string())?;
    let _app = objc2_app_kit::NSApplication::sharedApplication(mtm);
    let _screen = objc2_app_kit::NSScreen::mainScreen(mtm);
    let _font = objc2_app_kit::NSFont::systemFontOfSize(12.5);
    let t0 = std::time::Instant::now();
    let frame = default_bottom_strip_frame(mtm);
    let _panel = panel::GlazePanel::create(mtm, true);
    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    Ok(((frame.size.width, frame.size.height), elapsed_ms))
}

/// Measures current process resident memory (RSS) in bytes via `mach_task_basic_info`.
pub fn process_rss_bytes() -> u64 {
    #[repr(C)]
    struct MachTaskBasicInfo {
        virtual_size: u64,
        resident_size: u64,
        resident_size_max: u64,
        user_time: [u32; 2],
        system_time: [u32; 2],
        policy: i32,
        suspend_count: i32,
    }

    const MACH_TASK_BASIC_INFO: u32 = 20;

    extern "C" {
        fn mach_task_self() -> u32;
        fn task_info(
            target_task: u32,
            flavor: u32,
            task_info_out: *mut MachTaskBasicInfo,
            task_info_out_cnt: *mut u32,
        ) -> i32;
    }

    unsafe {
        let mut info: MachTaskBasicInfo = mem::zeroed();
        let mut count = (mem::size_of::<MachTaskBasicInfo>() / mem::size_of::<u32>()) as u32;
        let kr = task_info(
            mach_task_self(),
            MACH_TASK_BASIC_INFO,
            &mut info,
            &mut count,
        );
        if kr == 0 {
            info.resident_size
        } else {
            0
        }
    }
}
