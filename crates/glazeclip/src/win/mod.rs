//! Windows Win32 + Direct2D + DirectWrite native frontend for GlazeClip.

pub mod http;
pub mod icons;
pub mod panel;
pub mod render;
pub mod secret_store;
pub mod settings_window;
pub mod tray;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use glaze_clipboard::{ClipboardBackend, WinClipboardBackend};
use glaze_core::link_preview::is_safe_public_preview_url;
use glaze_core::model::ClipKind;
use windows::core::w;
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE, LPARAM, WPARAM,
};
use windows::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, FindWindowW, GetMessageW, PostMessageW, TranslateMessage, MSG,
};

use crate::controller::AppController;
use crate::link_fetcher::{LinkFetchJob, LinkPreviewFetcher};
use crate::sync_engine::{IncomingSyncBatch, SyncEngine, SyncStatusSnapshot};
use crate::updater::{UpdateEvent, UpdateManager, UpdateState};
use crate::win::http::WinHttpTransport;
use crate::win::panel::PanelWindow;
use crate::win::tray::{TrayWindow, TRAY_WND_CLASS, TRAY_WND_TITLE, WM_SHOW_PANEL};

thread_local! {
    static WIN_SYNC_ENGINE: RefCell<Option<SyncEngine>> = const { RefCell::new(None) };
    static WIN_LAST_SYNC_DIRTY_GEN: Cell<u64> = const { Cell::new(0) };
    static WIN_UPDATE_MANAGER: RefCell<Option<UpdateManager>> = const { RefCell::new(None) };
}

/// Returns the live signed GitHub Releases updater state for Windows Settings & tray UI.
pub fn update_state() -> UpdateState {
    WIN_UPDATE_MANAGER.with(|slot| {
        slot.borrow()
            .as_ref()
            .map(UpdateManager::state)
            .unwrap_or_default()
    })
}

/// Triggers an immediate signed GitHub Releases update check on Windows.
pub fn trigger_check_updates() {
    WIN_UPDATE_MANAGER.with(|slot| {
        if let Some(mgr) = slot.borrow().as_ref() {
            mgr.check_now();
        }
    });
}

/// Downloads, verifies, and runs the silent NSIS `/S /reopen` self-installer on Windows.
pub fn trigger_install_update() {
    WIN_UPDATE_MANAGER.with(|slot| {
        if let Some(mgr) = slot.borrow().as_ref() {
            mgr.install_available_update();
        }
    });
}

/// Drains all pending updater events for the Windows UI thread.
pub fn drain_update_events() -> Vec<UpdateEvent> {
    WIN_UPDATE_MANAGER.with(|slot| {
        slot.borrow()
            .as_ref()
            .map(UpdateManager::drain_events)
            .unwrap_or_default()
    })
}

/// Returns the live Tailscale Auto-Sync snapshot for Windows Settings UI.
pub fn sync_status() -> SyncStatusSnapshot {
    WIN_SYNC_ENGINE.with(|slot| {
        slot.borrow()
            .as_ref()
            .map(SyncEngine::status)
            .unwrap_or_default()
    })
}

/// Enables or disables live Tailscale Auto-Sync in the Windows background engine.
pub fn set_tailscale_sync_enabled(enabled: bool) {
    WIN_SYNC_ENGINE.with(|slot| {
        if let Some(engine) = slot.borrow().as_ref() {
            engine.set_enabled(enabled);
        }
    });
}

/// Triggers an immediate Tailscale peer discovery and bidirectional sync pass on Windows.
pub fn trigger_sync_now() {
    WIN_SYNC_ENGINE.with(|slot| {
        if let Some(engine) = slot.borrow().as_ref() {
            engine.sync_now();
        }
    });
}

/// Checks `sync_dirty_gen` and wakes the background Tailscale sync worker on any local mutation.
pub fn notify_if_sync_dirty(cur_dirty_gen: u64) {
    if cur_dirty_gen != WIN_LAST_SYNC_DIRTY_GEN.get() {
        WIN_LAST_SYNC_DIRTY_GEN.set(cur_dirty_gen);
        WIN_SYNC_ENGINE.with(|slot| {
            if let Some(engine) = slot.borrow().as_ref() {
                engine.notify_local_change();
            }
        });
    }
}

/// Drains all newly arrived remote Tailscale sync batches ready to apply on the UI thread.
pub fn drain_incoming_sync() -> Vec<IncomingSyncBatch> {
    WIN_SYNC_ENGINE.with(|slot| {
        slot.borrow()
            .as_ref()
            .map(SyncEngine::drain_incoming)
            .unwrap_or_default()
    })
}

/// Maximum recent `ClipKind::Link` clips backfilled for OpenGraph previews on startup (ADR-033).
const STARTUP_LINK_BACKFILL_LIMIT: usize = 16;

/// Holds the per-user Windows single-instance mutex for the lifetime of the process.
pub struct SingleInstanceGuard(Option<HANDLE>);

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if let Some(handle) = self.0.take() {
            unsafe {
                let _ = CloseHandle(handle);
            }
        }
    }
}

/// Attaches to the parent console when running CLI commands like `--self-test` from a
/// `windows_subsystem = "windows"` release build.
pub fn attach_parent_console() {
    unsafe {
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

/// Acquires the per-user single-instance mutex (`Local\GlazeClipSingleInstance`).
///
/// Returns `Some(guard)` if this process is the primary instance, or `None` if GlazeClip is
/// already running (after signaling the running tray window to toggle/show the panel).
pub fn acquire_single_instance() -> Option<SingleInstanceGuard> {
    unsafe {
        let mutex_name = w!("Local\\GlazeClipSingleInstance");
        let Ok(handle) = CreateMutexW(None, false, mutex_name) else {
            return Some(SingleInstanceGuard(None));
        };
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let _ = CloseHandle(handle);
            if let Ok(existing) = FindWindowW(TRAY_WND_CLASS, TRAY_WND_TITLE) {
                let _ = PostMessageW(existing, WM_SHOW_PANEL, WPARAM(0), LPARAM(0));
            }
            return None;
        }
        Some(SingleInstanceGuard(Some(handle)))
    }
}

/// Runs the native Windows GlazeClip application message loop, wiring the hidden
/// tray/clipboard/session-lock window, non-activating Liquid Glass panel, parked
/// frame clock, SSRF-safe `LinkPreviewFetcher`, and shared `AppController`.
pub fn run(controller: AppController) -> Result<(), String> {
    let thumbs_dir = controller.data_dir.join("thumbs");
    let link_fetcher = Rc::new(LinkPreviewFetcher::new(
        Box::new(WinHttpTransport::new()),
        thumbs_dir,
    ));

    // Startup backfill (ADR-033): enqueue up to 16 recent public HTTPS Link clips missing
    // `thumb_path` so existing history entries populate rich OG previews and favicons.
    let mut backfill_enqueued = false;
    if controller.settings.fetch_link_previews {
        let mut jobs = Vec::new();
        for stored in &controller.visible_clips {
            if jobs.len() >= STARTUP_LINK_BACKFILL_LIMIT {
                break;
            }
            if stored.clip.kind == ClipKind::Link && stored.thumb_path.is_none() {
                if let Some(ref raw_url) = stored.clip.text_content {
                    let trimmed = raw_url.trim();
                    if is_safe_public_preview_url(trimmed) {
                        jobs.push(LinkFetchJob {
                            clip_id: stored.clip.id.clone(),
                            content_hash: stored.clip.content_hash.clone(),
                            url: trimmed.to_string(),
                        });
                    }
                }
            }
        }
        if !jobs.is_empty() {
            backfill_enqueued = true;
            link_fetcher.enqueue_all(jobs);
        }
    }

    // Start Zero-Config Tailscale Auto-Sync Engine (ADR-042)
    let sync_data_dir = controller.data_dir.clone();
    let sync_device_id = controller.device_id.clone();
    let sync_secret = controller.device_identity.secret_key_b64u();
    let sync_enabled = controller.settings.tailscale_auto_sync;
    if let Ok(engine) = SyncEngine::start(sync_data_dir, sync_device_id, sync_secret, sync_enabled)
    {
        WIN_SYNC_ENGINE.with(|slot| *slot.borrow_mut() = Some(engine));
    }

    // Start Signed GitHub Releases Auto-Updater (ADR-043)
    if let Ok(mgr) = UpdateManager::start(
        controller.data_dir.clone(),
        Box::new(WinHttpTransport::new()),
    ) {
        WIN_UPDATE_MANAGER.with(|slot| *slot.borrow_mut() = Some(mgr));
    }

    let controller = Arc::new(Mutex::new(controller));
    let clipboard: Arc<dyn ClipboardBackend> = Arc::new(WinClipboardBackend::new());

    let panel = Rc::new(PanelWindow::create(
        Arc::clone(&controller),
        Arc::clone(&clipboard),
    )?);
    let tray = TrayWindow::create(
        Arc::clone(&controller),
        Arc::clone(&clipboard),
        Rc::clone(&panel),
        Rc::clone(&link_fetcher),
    )?;
    if backfill_enqueued {
        tray.start_link_poll();
    }

    let mut msg = MSG::default();
    unsafe {
        // Exit cleanly on both WM_QUIT (0) and Win32 error (-1).
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);

            let mut updated_preview = false;
            if let Ok(mut ctrl) = controller.lock() {
                ctrl.check_idle_and_timers(
                    Instant::now(),
                    AppController::now_ms(),
                    Some(clipboard.as_ref()),
                );
                let jobs = ctrl.drain_pending_link_jobs();
                if !jobs.is_empty() {
                    link_fetcher.enqueue_all(jobs);
                }
                while let Some(res) = link_fetcher.poll_result() {
                    if ctrl.apply_link_preview_result(res).unwrap_or(false) {
                        updated_preview = true;
                    }
                }
            }
            if updated_preview {
                panel.request_repaint();
            }
        }
    }

    Ok(())
}
