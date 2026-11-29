//! GlazeClip native desktop clipboard manager binary entry point.

pub mod controller;
pub mod link_fetcher;
pub mod self_test;
pub mod settings;

#[cfg(target_os = "macos")]
pub mod mac;

#[cfg(windows)]
pub mod win;

use std::path::PathBuf;

fn default_data_dir() -> PathBuf {
    if let Ok(home) = std::env::var("HOME") {
        PathBuf::from(home)
            .join("Library")
            .join("Application Support")
            .join("GlazeClip")
    } else if let Ok(appdata) = std::env::var("LOCALAPPDATA") {
        PathBuf::from(appdata).join("GlazeClip")
    } else {
        std::env::temp_dir().join("GlazeClip")
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--self-test") {
        if let Err(err) = self_test::run_self_test() {
            eprintln!("SELF_TEST_FAILED: {err}");
            std::process::exit(1);
        }
        return;
    }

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
