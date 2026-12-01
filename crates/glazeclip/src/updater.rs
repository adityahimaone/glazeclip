//! Cross-platform signed GitHub Releases updater manager & native self-installers (ADR-043).
//!
//! Runs a single `Condvar`-parked background worker thread (0% idle CPU) that:
//! - Checks `https://github.com/adityahimaone/glazeclip/releases/latest/download/latest.json`
//!   2 minutes after launch and hourly thereafter (persisting `last_check_epoch_s` in `update.json`),
//!   or immediately when the user clicks **Check now**.
//! - Cryptographically verifies the Ed25519 `SignedEnvelope` against the embedded keyring before
//!   parsing JSON, rejects downgrades, and validates `https://` URLs.
//! - On one-click **Update to vX.Y.Z**, downloads the platform artifact (`.dmg` on macOS,
//!   `-setup.exe` on Windows) into `<data_dir>/updates/`, verifies exact byte `size` and `sha256`,
//!   executes the native self-installer (macOS atomic `.app` swap or Windows NSIS `/S /reopen`),
//!   and signals the UI thread to exit cleanly for relaunch.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use glaze_updater::{
    DownloadAsset, HttpTransport, ManifestCheckResult, PublicKeyRing, UpdateScheduler,
    CHECK_EVERY_S, DEFAULT_MANIFEST_URL, FIRST_CHECK_S,
};

/// Current running GlazeClip semantic version (sourced directly from `Cargo.toml`).
pub const CURRENT_APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Live state of the background GitHub Releases updater.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum UpdateState {
    #[default]
    Idle,
    Checking,
    UpToDate {
        current: String,
    },
    Available {
        version: String,
        headline: String,
        notes_url: String,
        asset: DownloadAsset,
    },
    Downloading {
        version: String,
    },
    Installing {
        version: String,
    },
    Error {
        message: String,
    },
}

/// Events emitted from the updater background worker to the UI thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateEvent {
    StateChanged(UpdateState),
    Toast(String),
    ReadyToExitForInstall,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InstallOutcome {
    ExitForRelaunch,
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    OpenedDmgFallback,
}

struct WorkerCmdState {
    manual_check: bool,
    install_requested: bool,
    shutdown: bool,
}

struct SharedUpdaterState {
    data_dir: PathBuf,
    manifest_url: String,
    current_version: String,
    keys: PublicKeyRing,
    state: Mutex<UpdateState>,
    last_check_epoch_s: Mutex<Option<u64>>,
    cmd_lock: Mutex<WorkerCmdState>,
    cmd_cvar: Condvar,
    event_tx: Mutex<Sender<UpdateEvent>>,
}

/// Cross-platform background updater manager owned by macOS and Windows frontends.
pub struct UpdateManager {
    shared: Arc<SharedUpdaterState>,
    event_rx: Receiver<UpdateEvent>,
    _worker: Option<JoinHandle<()>>,
}

impl UpdateManager {
    /// Starts the zero-idle updater worker using the embedded Ed25519 keyring and GitHub Releases URL.
    pub fn start(
        data_dir: PathBuf,
        transport: Box<dyn HttpTransport + Send + Sync>,
    ) -> Result<Self, String> {
        let keys = PublicKeyRing::load_embedded()
            .map_err(|e| format!("failed to load embedded updater keys: {e}"))?;
        Self::start_with_config(
            data_dir,
            DEFAULT_MANIFEST_URL.to_string(),
            CURRENT_APP_VERSION.to_string(),
            keys,
            transport,
            true,
        )
    }

    /// Starts an `UpdateManager` with explicit manifest URL, version, and keyring (used by tests).
    pub fn start_with_config(
        data_dir: PathBuf,
        manifest_url: String,
        current_version: String,
        keys: PublicKeyRing,
        transport: Box<dyn HttpTransport + Send + Sync>,
        enable_auto_schedule: bool,
    ) -> Result<Self, String> {
        let update_json = data_dir.join("update.json");
        let initial_last_check = UpdateScheduler::open(update_json)
            .ok()
            .and_then(|s| s.memory().last_check_epoch_s);

        let (tx, rx) = mpsc::channel();
        let shared = Arc::new(SharedUpdaterState {
            data_dir,
            manifest_url,
            current_version,
            keys,
            state: Mutex::new(UpdateState::Idle),
            last_check_epoch_s: Mutex::new(initial_last_check),
            cmd_lock: Mutex::new(WorkerCmdState {
                manual_check: false,
                install_requested: false,
                shutdown: false,
            }),
            cmd_cvar: Condvar::new(),
            event_tx: Mutex::new(tx),
        });

        let worker_shared = Arc::clone(&shared);
        let worker = thread::Builder::new()
            .name("glaze-updater".to_string())
            .spawn(move || run_updater_worker(worker_shared, transport, enable_auto_schedule))
            .ok();

        Ok(Self {
            shared,
            event_rx: rx,
            _worker: worker,
        })
    }

    /// Triggers an immediate manual update check against GitHub Releases.
    pub fn check_now(&self) {
        if let Ok(mut cmd) = self.shared.cmd_lock.lock() {
            cmd.manual_check = true;
            self.shared.cmd_cvar.notify_all();
        }
    }

    /// Downloads, verifies, and installs the currently available update, then signals clean exit.
    pub fn install_available_update(&self) {
        if let Ok(mut cmd) = self.shared.cmd_lock.lock() {
            cmd.install_requested = true;
            self.shared.cmd_cvar.notify_all();
        }
    }

    /// Returns a cloned snapshot of the current [`UpdateState`].
    pub fn state(&self) -> UpdateState {
        self.shared
            .state
            .lock()
            .map(|s| s.clone())
            .unwrap_or_default()
    }

    /// Returns the last successful check Unix timestamp (seconds), if any.
    pub fn last_check_epoch_s(&self) -> Option<u64> {
        self.shared.last_check_epoch_s.lock().ok().and_then(|g| *g)
    }

    /// Drains all pending [`UpdateEvent`]s for the UI thread.
    pub fn drain_events(&self) -> Vec<UpdateEvent> {
        let mut out = Vec::new();
        while let Ok(ev) = self.event_rx.try_recv() {
            out.push(ev);
        }
        out
    }
}

impl Drop for UpdateManager {
    fn drop(&mut self) {
        if let Ok(mut cmd) = self.shared.cmd_lock.lock() {
            cmd.shutdown = true;
            self.shared.cmd_cvar.notify_all();
        }
    }
}

fn now_epoch_s() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn set_state(shared: &SharedUpdaterState, next: UpdateState) {
    if let Ok(mut st) = shared.state.lock() {
        *st = next.clone();
    }
    if let Ok(tx) = shared.event_tx.lock() {
        let _ = tx.send(UpdateEvent::StateChanged(next));
    }
}

fn emit_toast(shared: &SharedUpdaterState, msg: impl Into<String>) {
    if let Ok(tx) = shared.event_tx.lock() {
        let _ = tx.send(UpdateEvent::Toast(msg.into()));
    }
}

fn emit_exit_for_install(shared: &SharedUpdaterState) {
    if let Ok(tx) = shared.event_tx.lock() {
        let _ = tx.send(UpdateEvent::ReadyToExitForInstall);
    }
}

fn run_updater_worker(
    shared: Arc<SharedUpdaterState>,
    transport: Box<dyn HttpTransport + Send + Sync>,
    enable_auto_schedule: bool,
) {
    let app_started_s = now_epoch_s();

    loop {
        let (run_check, is_manual, run_install) = {
            let Ok(mut cmd) = shared.cmd_lock.lock() else {
                return;
            };
            loop {
                if cmd.shutdown {
                    return;
                }
                if cmd.install_requested {
                    cmd.install_requested = false;
                    break (false, true, true);
                }
                if cmd.manual_check {
                    cmd.manual_check = false;
                    break (true, true, false);
                }

                if !enable_auto_schedule {
                    cmd = shared.cmd_cvar.wait(cmd).unwrap_or_else(|e| e.into_inner());
                    continue;
                }

                let now_s = now_epoch_s();
                let last_s = shared.last_check_epoch_s.lock().ok().and_then(|g| *g);
                let first_due = app_started_s.saturating_add(FIRST_CHECK_S);
                let next_due = match last_s {
                    None => first_due,
                    Some(prev) => first_due.max(prev.saturating_add(CHECK_EVERY_S)),
                };

                if now_s >= next_due {
                    break (true, false, false);
                }

                let wait_secs = next_due.saturating_sub(now_s).max(1);
                let (guard, timeout) = shared
                    .cmd_cvar
                    .wait_timeout(cmd, Duration::from_secs(wait_secs))
                    .unwrap_or_else(|e| e.into_inner());
                cmd = guard;
                if cmd.shutdown {
                    return;
                }
                if timeout.timed_out() && !cmd.manual_check && !cmd.install_requested {
                    break (true, false, false);
                }
            }
        };

        if run_check {
            perform_check(&shared, transport.as_ref(), is_manual);
        } else if run_install {
            perform_download_and_install(&shared, transport.as_ref());
        }
    }
}

fn perform_check(shared: &SharedUpdaterState, transport: &dyn HttpTransport, is_manual: bool) {
    let prev_state = shared.state.lock().map(|s| s.clone()).unwrap_or_default();
    // Don't interrupt an active download or install
    if matches!(
        prev_state,
        UpdateState::Downloading { .. } | UpdateState::Installing { .. }
    ) {
        return;
    }

    if is_manual {
        set_state(shared, UpdateState::Checking);
    }

    let mem_path = shared.data_dir.join("update.json");
    let Ok(mut scheduler) = UpdateScheduler::open(mem_path) else {
        if is_manual {
            let msg = "Could not open update state file".to_string();
            set_state(
                shared,
                UpdateState::Error {
                    message: msg.clone(),
                },
            );
            emit_toast(shared, msg);
        }
        return;
    };

    let now_s = now_epoch_s();
    match scheduler.check_status_now(
        transport,
        &shared.manifest_url,
        &shared.keys,
        &shared.current_version,
        now_s,
    ) {
        Ok(ManifestCheckResult::UpdateAvailable(payload)) => {
            if let Ok(mut lc) = shared.last_check_epoch_s.lock() {
                *lc = Some(now_s);
            }
            let asset_opt = if cfg!(target_os = "macos") {
                payload.mac.clone()
            } else if cfg!(windows) {
                payload.windows.clone()
            } else {
                None
            };
            if let Some(asset) = asset_opt {
                let version = payload.version.clone();
                set_state(
                    shared,
                    UpdateState::Available {
                        version: version.clone(),
                        headline: payload.headline,
                        notes_url: payload.notes_url,
                        asset,
                    },
                );
                emit_toast(shared, format!("Update available: GlazeClip v{version}"));
            } else if is_manual {
                set_state(
                    shared,
                    UpdateState::UpToDate {
                        current: shared.current_version.clone(),
                    },
                );
                emit_toast(
                    shared,
                    format!("GlazeClip v{} is up to date", shared.current_version),
                );
            }
        }
        Ok(ManifestCheckResult::UpToDate { current, .. }) => {
            if let Ok(mut lc) = shared.last_check_epoch_s.lock() {
                *lc = Some(now_s);
            }
            set_state(
                shared,
                UpdateState::UpToDate {
                    current: current.clone(),
                },
            );
            if is_manual {
                emit_toast(shared, format!("GlazeClip v{current} is up to date"));
            }
        }
        Err(err) => {
            if is_manual {
                let friendly = format_friendly_update_error(&err.to_string());
                set_state(
                    shared,
                    UpdateState::Error {
                        message: friendly.clone(),
                    },
                );
                emit_toast(shared, friendly);
            } else {
                // Silent background check stays unobtrusive on offline laptops
                set_state(shared, prev_state);
            }
        }
    }
}

fn perform_download_and_install(shared: &SharedUpdaterState, transport: &dyn HttpTransport) {
    let available = shared.state.lock().ok().and_then(|s| match &*s {
        UpdateState::Available { version, asset, .. } => Some((version.clone(), asset.clone())),
        _ => None,
    });
    let Some((version, asset)) = available else {
        // Nothing cached yet — run a fresh check first
        perform_check(shared, transport, true);
        return;
    };

    set_state(
        shared,
        UpdateState::Downloading {
            version: version.clone(),
        },
    );
    emit_toast(shared, format!("Downloading GlazeClip v{version}…"));

    let mem_path = shared.data_dir.join("update.json");
    let mut scheduler = match UpdateScheduler::open(mem_path) {
        Ok(s) => s,
        Err(e) => {
            let msg = format!("Updater init failed: {e}");
            set_state(
                shared,
                UpdateState::Error {
                    message: msg.clone(),
                },
            );
            emit_toast(shared, msg);
            return;
        }
    };

    let updates_dir = shared.data_dir.join("updates");
    let filename = if cfg!(windows) {
        format!("GlazeClip-v{version}-x64-setup.exe")
    } else {
        format!("GlazeClip-v{version}-universal.dmg")
    };

    let staged_path =
        match scheduler.download_and_verify(transport, &asset, &updates_dir, &filename) {
            Ok(p) => p,
            Err(e) => {
                let msg = format!("Update download failed: {e}");
                set_state(
                    shared,
                    UpdateState::Error {
                        message: msg.clone(),
                    },
                );
                emit_toast(shared, msg);
                return;
            }
        };

    // Consume install_on_start before running installer (prevents crash-install loops)
    let _ = scheduler.take_install_on_start();

    set_state(
        shared,
        UpdateState::Installing {
            version: version.clone(),
        },
    );
    emit_toast(shared, format!("Installing GlazeClip v{version}…"));

    match execute_platform_install(&staged_path) {
        Ok(InstallOutcome::ExitForRelaunch) => {
            emit_exit_for_install(shared);
        }
        Ok(InstallOutcome::OpenedDmgFallback) => {
            set_state(
                shared,
                UpdateState::UpToDate {
                    current: version.clone(),
                },
            );
            emit_toast(
                shared,
                format!("Opened verified GlazeClip v{version} installer"),
            );
        }
        Err(e) => {
            let msg = format!("Self-update failed: {e}");
            set_state(
                shared,
                UpdateState::Error {
                    message: msg.clone(),
                },
            );
            emit_toast(shared, msg);
        }
    }
}

fn format_friendly_update_error(raw: &str) -> String {
    if raw.contains("404") || raw.contains("HTTP status 404") {
        "No signed release manifest found yet".to_string()
    } else if raw.contains("signature") || raw.contains("key id") {
        "Release signature verification failed".to_string()
    } else if raw.contains("timed out") || raw.contains("offline") || raw.contains("resolve") {
        "Update check failed (check internet connection)".to_string()
    } else {
        format!("Update check failed: {raw}")
    }
}

/// Resolves the enclosing `.app` bundle directory for a macOS binary path
/// (e.g. `/Applications/GlazeClip.app/Contents/MacOS/glazeclip` -> `/Applications/GlazeClip.app`).
pub fn find_enclosing_app_bundle(exe_path: &Path) -> Option<PathBuf> {
    for anc in exe_path.ancestors() {
        if anc
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("app"))
        {
            return Some(anc.to_path_buf());
        }
    }
    None
}

/// Extracts the mounted volume path from `hdiutil attach -nobrowse -readonly -plist` XML stdout.
pub fn parse_hdiutil_mount_point(plist_xml: &str) -> Option<PathBuf> {
    let key = "<key>mount-point</key>";
    let idx = plist_xml.find(key)?;
    let after = &plist_xml[idx + key.len()..];
    let start_tag = "<string>";
    let end_tag = "</string>";
    let s = after.find(start_tag)? + start_tag.len();
    let rest = &after[s..];
    let e = rest.find(end_tag)?;
    let path = rest[..e].trim();
    if path.is_empty() {
        None
    } else {
        Some(PathBuf::from(path))
    }
}

#[cfg(target_os = "macos")]
fn execute_platform_install(dmg_path: &Path) -> Result<InstallOutcome, String> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    use std::process::Command;

    let current_exe = std::env::current_exe().map_err(|e| format!("current_exe failed: {e}"))?;
    let Some(current_app) = find_enclosing_app_bundle(&current_exe) else {
        // Running as a bare cargo binary outside a .app bundle — open verified DMG instead
        let _ = Command::new("/usr/bin/open").arg(dmg_path).spawn();
        return Ok(InstallOutcome::OpenedDmgFallback);
    };

    let Some(parent_dir) = current_app.parent() else {
        let _ = Command::new("/usr/bin/open").arg(dmg_path).spawn();
        return Ok(InstallOutcome::OpenedDmgFallback);
    };

    // Check if parent directory is writable (if running inside read-only /Volumes DMG, open DMG)
    let probe = parent_dir.join(format!(".glazeclip-update-probe-{}", std::process::id()));
    if std::fs::write(&probe, b"ok").is_err() {
        let _ = Command::new("/usr/bin/open").arg(dmg_path).spawn();
        return Ok(InstallOutcome::OpenedDmgFallback);
    }
    let _ = std::fs::remove_file(&probe);

    // 1. Mount verified DMG silently with plist output
    let attach = Command::new("/usr/bin/hdiutil")
        .args(["attach", "-nobrowse", "-readonly", "-plist"])
        .arg(dmg_path)
        .output()
        .map_err(|e| format!("hdiutil attach failed: {e}"))?;
    if !attach.status.success() {
        return Err(format!(
            "hdiutil attach exited with {}: {}",
            attach.status,
            String::from_utf8_lossy(&attach.stderr).trim()
        ));
    }
    let plist_xml = String::from_utf8_lossy(&attach.stdout);
    let mount_point = parse_hdiutil_mount_point(&plist_xml)
        .ok_or_else(|| "could not locate DMG mount-point".to_string())?;

    // Guard guarantees the DMG is always detached even on error
    struct DetachGuard(PathBuf);
    impl Drop for DetachGuard {
        fn drop(&mut self) {
            let _ = Command::new("/usr/bin/hdiutil")
                .args(["detach", "-force"])
                .arg(&self.0)
                .output();
        }
    }
    let _detach = DetachGuard(mount_point.clone());

    let src_app = mount_point.join("GlazeClip.app");
    if !src_app.is_dir() {
        return Err("GlazeClip.app not found inside update DMG".to_string());
    }

    // 2. Copy new bundle into sibling staging path on the SAME filesystem (enables atomic swap)
    let staged_app = parent_dir.join(".GlazeClip.update.app");
    if staged_app.exists() {
        let _ = std::fs::remove_dir_all(&staged_app);
    }
    let ditto = Command::new("/usr/bin/ditto")
        .arg(&src_app)
        .arg(&staged_app)
        .output()
        .map_err(|e| format!("ditto failed: {e}"))?;
    if !ditto.status.success() {
        let _ = std::fs::remove_dir_all(&staged_app);
        return Err(format!(
            "ditto failed: {}",
            String::from_utf8_lossy(&ditto.stderr).trim()
        ));
    }

    // 3. Strip com.apple.quarantine on the SHA-256 + Ed25519 verified staged bundle
    let _ = Command::new("/usr/bin/xattr")
        .args(["-dr", "com.apple.quarantine"])
        .arg(&staged_app)
        .output();

    // 4. Verify bundle signature before swapping
    let verify = Command::new("/usr/bin/codesign")
        .args(["--verify", "--deep", "--strict"])
        .arg(&staged_app)
        .output()
        .map_err(|e| format!("codesign verify failed: {e}"))?;
    if !verify.status.success() {
        let _ = std::fs::remove_dir_all(&staged_app);
        return Err(format!(
            "staged bundle failed codesign verification: {}",
            String::from_utf8_lossy(&verify.stderr).trim()
        ));
    }

    // 5. Atomic RENAME_SWAP via macOS renamex_np (falls back to sibling backup swap if needed)
    unsafe extern "C" {
        fn renamex_np(
            from: *const std::ffi::c_char,
            to: *const std::ffi::c_char,
            flags: std::ffi::c_uint,
        ) -> std::ffi::c_int;
    }
    const RENAME_SWAP: std::ffi::c_uint = 0x0000_0002;

    let c_staged = CString::new(staged_app.as_os_str().as_bytes())
        .map_err(|_| "invalid staged path".to_string())?;
    let c_current = CString::new(current_app.as_os_str().as_bytes())
        .map_err(|_| "invalid current app path".to_string())?;

    let swap_rc = unsafe { renamex_np(c_staged.as_ptr(), c_current.as_ptr(), RENAME_SWAP) };
    if swap_rc == 0 {
        // Old bundle now lives at `staged_app` — remove it cleanly
        let _ = std::fs::remove_dir_all(&staged_app);
    } else {
        // Fallback: move old bundle aside, move staged into place, then clean up backup
        let backup = parent_dir.join(".GlazeClip.prev.app");
        if backup.exists() {
            let _ = std::fs::remove_dir_all(&backup);
        }
        std::fs::rename(&current_app, &backup).map_err(|e| format!("backup move failed: {e}"))?;
        if let Err(e) = std::fs::rename(&staged_app, &current_app) {
            let _ = std::fs::rename(&backup, &current_app);
            return Err(format!("swap move failed: {e}"));
        }
        let _ = std::fs::remove_dir_all(&backup);
    }

    // Detach DMG before relaunching and clean up staged DMG file
    drop(_detach);
    let _ = std::fs::remove_file(dmg_path);

    // 6. Spawn detached relaunch after short pause so current process exits cleanly first
    let _ = Command::new("/bin/sh")
        .args(["-c", "sleep 0.6 && /usr/bin/open -n \"$1\"", "_"])
        .arg(&current_app)
        .spawn();

    Ok(InstallOutcome::ExitForRelaunch)
}

#[cfg(windows)]
fn execute_platform_install(setup_exe: &Path) -> Result<InstallOutcome, String> {
    use std::os::windows::process::CommandExt;
    use std::process::Command;

    const DETACHED_PROCESS: u32 = 0x0000_0008;
    let spec = glaze_updater::windows_silent_install_cmd(setup_exe);
    Command::new(&spec.program)
        .args(&spec.args)
        .creation_flags(DETACHED_PROCESS)
        .spawn()
        .map_err(|e| format!("failed to launch Windows NSIS updater: {e}"))?;

    Ok(InstallOutcome::ExitForRelaunch)
}

#[cfg(not(any(target_os = "macos", windows)))]
fn execute_platform_install(_path: &Path) -> Result<InstallOutcome, String> {
    Err("Self-update is only supported on macOS and Windows".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::engine::general_purpose::STANDARD as BASE64_STD;
    use base64::Engine as _;
    use ed25519_dalek::{Signer, SigningKey};
    use glaze_updater::{sha256_hex, ReleasePayload, SignedEnvelope};
    use std::collections::HashMap;

    struct MockHttp {
        responses: HashMap<String, (u16, Vec<u8>)>,
    }

    impl HttpTransport for MockHttp {
        fn get_bytes(
            &self,
            url: &str,
            _timeout: Duration,
            _max_bytes: usize,
        ) -> Result<(u16, Vec<u8>), String> {
            self.responses
                .get(url)
                .cloned()
                .ok_or_else(|| format!("404 {url}"))
        }
    }

    #[test]
    fn finds_enclosing_macos_app_bundle_and_parses_hdiutil_plist() {
        let exe = Path::new("/Applications/GlazeClip.app/Contents/MacOS/glazeclip");
        assert_eq!(
            find_enclosing_app_bundle(exe),
            Some(PathBuf::from("/Applications/GlazeClip.app"))
        );
        let dev = Path::new("/Users/dev/glazeclip/target/release/glazeclip");
        assert_eq!(find_enclosing_app_bundle(dev), None);

        let sample_plist = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict><key>system-entities</key><array>
<dict><key>dev-entry</key><string>/dev/disk5s1</string><key>mount-point</key><string>/Volumes/GlazeClip 0.4.10</string></dict>
</array></dict></plist>"#;
        assert_eq!(
            parse_hdiutil_mount_point(sample_plist),
            Some(PathBuf::from("/Volumes/GlazeClip 0.4.10"))
        );
    }

    #[test]
    fn update_manager_checks_signed_github_manifest_for_newer_version() {
        let tmp = std::env::temp_dir().join(format!(
            "glazeclip_updater_mgr_test_{}_{}",
            std::process::id(),
            now_epoch_s()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();

        let sk = SigningKey::from_bytes(&[42u8; 32]);
        let mut ring = PublicKeyRing::new();
        ring.insert("abcdef0123456789".to_string(), sk.verifying_key());

        let dmg_bytes = b"fake-universal-dmg-payload";
        let exe_bytes = b"fake-nsis-setup-payload";
        let payload = ReleasePayload {
            schema: 1,
            version: "0.5.0".to_string(),
            headline: "GlazeClip v0.5.0".to_string(),
            notes_url: "https://github.com/adityahimaone/glazeclip/releases/tag/v0.5.0".to_string(),
            mac: Some(DownloadAsset {
                url: "https://github.com/adityahimaone/glazeclip/releases/download/v0.5.0/GlazeClip-v0.5.0-universal.dmg".to_string(),
                size: dmg_bytes.len() as u64,
                sha256: sha256_hex(dmg_bytes),
            }),
            windows: Some(DownloadAsset {
                url: "https://github.com/adityahimaone/glazeclip/releases/download/v0.5.0/GlazeClip-v0.5.0-x64-setup.exe".to_string(),
                size: exe_bytes.len() as u64,
                sha256: sha256_hex(exe_bytes),
            }),
        };
        let payload_str = serde_json::to_string(&payload).unwrap();
        let sig = sk.sign(payload_str.as_bytes());
        let env = SignedEnvelope {
            payload: payload_str,
            signature: BASE64_STD.encode(sig.to_bytes()),
            key: "abcdef0123456789".to_string(),
        };
        let env_bytes = serde_json::to_vec(&env).unwrap();

        let url = "https://github.com/adityahimaone/glazeclip/releases/latest/download/latest.json"
            .to_string();
        let mut responses = HashMap::new();
        responses.insert(url.clone(), (200, env_bytes));

        let mgr = UpdateManager::start_with_config(
            tmp.clone(),
            url,
            "0.4.10".to_string(),
            ring,
            Box::new(MockHttp { responses }),
            false,
        )
        .unwrap();

        mgr.check_now();

        let mut saw_available = false;
        for _ in 0..40 {
            thread::sleep(Duration::from_millis(25));
            for ev in mgr.drain_events() {
                if let UpdateEvent::StateChanged(UpdateState::Available { version, .. }) = ev {
                    assert_eq!(version, "0.5.0");
                    saw_available = true;
                }
            }
            if saw_available {
                break;
            }
        }
        assert!(saw_available, "expected UpdateState::Available(0.5.0)");
        assert!(mgr.last_check_epoch_s().is_some());

        drop(mgr);
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
