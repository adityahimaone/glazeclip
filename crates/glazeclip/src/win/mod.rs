//! Windows Win32 + Direct2D + DirectWrite native frontend for GlazeClip.

pub mod http;
pub mod icons;
pub mod panel;
pub mod render;
pub mod secret_store;
pub mod settings_window;
pub mod tray;

use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use glaze_clipboard::{ClipboardBackend, WinClipboardBackend};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, TranslateMessage, MSG,
};

use crate::controller::AppController;
use crate::link_fetcher::LinkPreviewFetcher;
use crate::win::http::WinHttpTransport;
use crate::win::panel::PanelWindow;
use crate::win::tray::TrayWindow;

/// Runs the native Windows GlazeClip application message loop, wiring the hidden
/// tray/clipboard/session-lock window, non-activating Liquid Glass panel, parked
/// frame clock, SSRF-safe `LinkPreviewFetcher`, and shared `AppController`.
pub fn run(controller: AppController) -> Result<(), String> {
    let thumbs_dir = controller.data_dir.join("thumbs");
    let link_fetcher = Rc::new(LinkPreviewFetcher::new(
        Box::new(WinHttpTransport::new()),
        thumbs_dir,
    ));

    let controller = Arc::new(Mutex::new(controller));
    let clipboard: Arc<dyn ClipboardBackend> = Arc::new(WinClipboardBackend::new());

    let panel = Rc::new(PanelWindow::create(
        Arc::clone(&controller),
        Arc::clone(&clipboard),
    )?);
    let _tray = TrayWindow::create(
        Arc::clone(&controller),
        Arc::clone(&clipboard),
        Rc::clone(&panel),
        Rc::clone(&link_fetcher),
    )?;

    let mut msg = MSG::default();
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).into() {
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
