//! GlazeClip native desktop clipboard manager binary entry point.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

pub mod control;
pub mod controller;
pub mod link_fetcher;
pub mod self_test;
pub mod settings;
pub mod sync_engine;
pub mod updater;

#[cfg(target_os = "macos")]
pub mod mac;

#[cfg(windows)]
pub mod win;

use std::path::PathBuf;

fn default_data_dir() -> PathBuf {
    #[cfg(windows)]
    {
        if let Ok(appdata) = std::env::var("APPDATA") {
            return PathBuf::from(appdata).join("GlazeClip");
        }
        if let Ok(local_appdata) = std::env::var("LOCALAPPDATA") {
            return PathBuf::from(local_appdata).join("GlazeClip");
        }
        std::env::temp_dir().join("GlazeClip")
    }
    #[cfg(not(windows))]
    {
        if let Ok(home) = std::env::var("HOME") {
            PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join("GlazeClip")
        } else {
            std::env::temp_dir().join("GlazeClip")
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--self-test") {
        #[cfg(windows)]
        win::attach_parent_console();
        if let Err(err) = self_test::run_self_test() {
            eprintln!("SELF_TEST_FAILED: {err}");
            std::process::exit(1);
        }
        return;
    }

    #[cfg(windows)]
    let _instance_guard = match win::acquire_single_instance() {
        Some(guard) => guard,
        None => return,
    };

    let data_dir = default_data_dir();
    let controller = match controller::AppController::open(&data_dir) {
        Ok(c) => c,
        Err(err) => {
            eprintln!("GlazeClip startup error: {err}");
            std::process::exit(1);
        }
    };

    #[cfg(target_os = "macos")]
    let res = mac::run(controller);

    #[cfg(windows)]
    let res = win::run(controller);

    #[cfg(not(any(target_os = "macos", windows)))]
    let res: Result<(), String> = {
        let _ = controller;
        Err("Unsupported platform".to_string())
    };

    if let Err(err) = res {
        eprintln!("GlazeClip runtime error: {err}");
        std::process::exit(1);
    }
}
