//! Platform install staging helpers for macOS and Windows (pure Rust command builders & swap plans).

use std::path::{Path, PathBuf};

/// Pure-Rust description of an external platform command to execute during install staging.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandSpec {
    pub program: String,
    pub args: Vec<String>,
}

/// Atomic swap plan for replacing a running macOS `.app` bundle using `renamex_np(..., RENAME_SWAP)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MacOsSwapPlan {
    pub current_app: PathBuf,
    pub staged_app: PathBuf,
    pub backup_app: PathBuf,
    pub uses_renamex_np_swap: bool,
}

/// Builds `hdiutil attach -nobrowse -readonly <dmg_path>` for mounting a macOS update DMG.
pub fn macos_attach_dmg_cmd(dmg_path: &Path) -> CommandSpec {
    CommandSpec {
        program: "/usr/bin/hdiutil".to_string(),
        args: vec![
            "attach".to_string(),
            "-nobrowse".to_string(),
            "-readonly".to_string(),
            dmg_path.to_string_lossy().into_owned(),
        ],
    }
}

/// Builds `ditto <src_app> <dst_app>` for preserving resource forks and permissions when copying `.app`.
pub fn macos_ditto_copy_cmd(src_app: &Path, dst_app: &Path) -> CommandSpec {
    CommandSpec {
        program: "/usr/bin/ditto".to_string(),
        args: vec![
            src_app.to_string_lossy().into_owned(),
            dst_app.to_string_lossy().into_owned(),
        ],
    }
}

/// Builds `codesign --verify --deep --strict <app_path>` to verify the staged macOS app bundle.
pub fn macos_codesign_verify_cmd(app_path: &Path) -> CommandSpec {
    CommandSpec {
        program: "/usr/bin/codesign".to_string(),
        args: vec![
            "--verify".to_string(),
            "--deep".to_string(),
            "--strict".to_string(),
            app_path.to_string_lossy().into_owned(),
        ],
    }
}

/// Produces an atomic `renamex_np` swap plan for replacing `current_app` with `staged_app`.
pub fn macos_swap_plan(current_app: &Path, staged_app: &Path) -> MacOsSwapPlan {
    let backup_app = current_app.with_extension("app.prev");
    MacOsSwapPlan {
        current_app: current_app.to_path_buf(),
        staged_app: staged_app.to_path_buf(),
        backup_app,
        uses_renamex_np_swap: true,
    }
}

/// Builds the Windows silent installer command (`<installer> /S /reopen`), preserving `%APPDATA%\GlazeClip`.
pub fn windows_silent_install_cmd(installer_path: &Path) -> CommandSpec {
    CommandSpec {
        program: installer_path.to_string_lossy().into_owned(),
        args: vec!["/S".to_string(), "/reopen".to_string()],
    }
}
