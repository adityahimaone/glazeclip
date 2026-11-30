//! Native macOS LaunchAgent manager for "Launch at Login" (ADR-037).
//!
//! Writes and manages `~/Library/LaunchAgents/com.glazeclip.app.plist`, which works reliably
//! across both ad-hoc signed and Developer-ID notarized macOS `.app` bundles.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// LaunchAgent label for GlazeClip.
pub const LAUNCH_AGENT_LABEL: &str = "com.glazeclip.app";

/// Returns `~/Library/LaunchAgents/com.glazeclip.app.plist`.
pub fn launch_agent_plist_path() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    Some(
        PathBuf::from(home)
            .join("Library")
            .join("LaunchAgents")
            .join(format!("{LAUNCH_AGENT_LABEL}.plist")),
    )
}

/// Returns whether the LaunchAgent plist is currently installed on disk.
pub fn is_launch_at_login_enabled() -> bool {
    launch_agent_plist_path().is_some_and(|p| p.exists())
}

/// Resolves the best stable executable path to place in `ProgramArguments`.
///
/// Prefers `/Applications/GlazeClip.app/Contents/MacOS/glazeclip` whenever the app is
/// installed in `/Applications` or currently running from a transient `/Volumes/*` DMG.
pub fn resolve_launch_executable(current_exe: &Path, applications_exe: &Path) -> PathBuf {
    let cur_str = current_exe.to_string_lossy();
    if cur_str.starts_with("/Volumes/") && applications_exe.exists() {
        return applications_exe.to_path_buf();
    }
    if cur_str.starts_with("/Applications/") {
        return current_exe.to_path_buf();
    }
    if applications_exe.exists() {
        return applications_exe.to_path_buf();
    }
    current_exe.to_path_buf()
}

/// Renders the LaunchAgent XML plist for `exe_path`.
pub fn render_launch_agent_plist(exe_path: &Path) -> String {
    let escaped = xml_escape(&exe_path.to_string_lossy());
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{LAUNCH_AGENT_LABEL}</string>
    <key>ProgramArguments</key>
    <array>
        <string>{escaped}</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <false/>
    <key>ProcessType</key>
    <string>Interactive</string>
    <key>LimitLoadToSessionType</key>
    <string>Aqua</string>
    <key>AssociatedBundleIdentifiers</key>
    <array>
        <string>{LAUNCH_AGENT_LABEL}</string>
    </array>
</dict>
</plist>
"#
    )
}

/// Enables or disables macOS Launch at Login via `~/Library/LaunchAgents/com.glazeclip.app.plist`.
pub fn set_launch_at_login(enabled: bool) -> Result<(), String> {
    let plist_path =
        launch_agent_plist_path().ok_or_else(|| "HOME directory unavailable".to_string())?;
    let current_exe = std::env::current_exe()
        .map_err(|e| format!("failed to resolve current executable: {e}"))?;
    let applications_exe = PathBuf::from("/Applications/GlazeClip.app/Contents/MacOS/glazeclip");
    let target_exe = resolve_launch_executable(&current_exe, &applications_exe);

    apply_launch_agent_state(&plist_path, &target_exe, enabled, true)
}

fn apply_launch_agent_state(
    plist_path: &Path,
    target_exe: &Path,
    enabled: bool,
    run_launchctl: bool,
) -> Result<(), String> {
    if enabled {
        if let Some(parent) = plist_path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create LaunchAgents dir: {e}"))?;
        }
        let xml = render_launch_agent_plist(target_exe);
        fs::write(plist_path, xml)
            .map_err(|e| format!("failed to write LaunchAgent plist: {e}"))?;

        if run_launchctl {
            let domain = gui_domain();
            // Best-effort unload prior registration before loading updated plist.
            let _ = Command::new("/bin/launchctl")
                .args(["bootout", &domain])
                .arg(plist_path)
                .output();
            let _ = Command::new("/bin/launchctl")
                .args(["bootstrap", &domain])
                .arg(plist_path)
                .output();
        }
    } else {
        if run_launchctl && plist_path.exists() {
            let domain = gui_domain();
            let _ = Command::new("/bin/launchctl")
                .args(["bootout", &domain])
                .arg(plist_path)
                .output();
        }
        if plist_path.exists() {
            fs::remove_file(plist_path)
                .map_err(|e| format!("failed to remove LaunchAgent plist: {e}"))?;
        }
    }
    Ok(())
}

fn gui_domain() -> String {
    let uid = unsafe { getuid() };
    format!("gui/{uid}")
}

extern "C" {
    fn getuid() -> u32;
}

fn xml_escape(input: &str) -> String {
    input
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_valid_launch_agent_plist_with_escaped_path() {
        let xml = render_launch_agent_plist(Path::new(
            "/Applications/Glaze & Clip.app/Contents/MacOS/glazeclip",
        ));
        assert!(xml.contains("<string>com.glazeclip.app</string>"));
        assert!(xml.contains("Glaze &amp; Clip.app/Contents/MacOS/glazeclip"));
        assert!(xml.contains("<key>RunAtLoad</key>"));
        assert!(xml.contains("<string>Aqua</string>"));
    }

    #[test]
    fn avoids_transient_volumes_dmg_path_when_installed_in_applications() {
        let tmp =
            std::env::temp_dir().join(format!("glazeclip-autostart-test-{}", std::process::id()));
        let _ = fs::create_dir_all(&tmp);
        let fake_app = tmp.join("glazeclip");
        fs::write(&fake_app, b"bin").unwrap();

        let resolved = resolve_launch_executable(
            Path::new("/Volumes/GlazeClip/GlazeClip.app/Contents/MacOS/glazeclip"),
            &fake_app,
        );
        assert_eq!(resolved, fake_app);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn enable_and_disable_writes_and_removes_plist_cleanly() {
        let tmp =
            std::env::temp_dir().join(format!("glazeclip-autostart-io-{}", std::process::id()));
        let plist = tmp.join("com.glazeclip.app.plist");
        let exe = Path::new("/Applications/GlazeClip.app/Contents/MacOS/glazeclip");

        apply_launch_agent_state(&plist, exe, true, false).unwrap();
        assert!(plist.exists());
        let body = fs::read_to_string(&plist).unwrap();
        assert!(body.contains("/Applications/GlazeClip.app/Contents/MacOS/glazeclip"));

        apply_launch_agent_state(&plist, exe, false, false).unwrap();
        assert!(!plist.exists());

        let _ = fs::remove_dir_all(&tmp);
    }
}
