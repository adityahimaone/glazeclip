//! Hidden Win32 helper window for System Tray (`Shell_NotifyIconW`), Global Hotkey
//! (`Ctrl+Shift+V`), Clipboard listener (`WM_CLIPBOARDUPDATE`), and Session Lock
//! (`WTSRegisterSessionNotification` / `WM_WTSSESSION_CHANGE`).

use crate::control::LocalControl;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use glaze_clipboard::ClipboardBackend;
use glaze_core::theme::PanelEdge;
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HMODULE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER,
    KEY_SET_VALUE, REG_SZ,
};
use windows::Win32::System::RemoteDesktop::{
    WTSRegisterSessionNotification, WTSUnRegisterSessionNotification, NOTIFY_FOR_THIS_SESSION,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT,
    MOD_SHIFT, MOD_WIN,
};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    GetCursorPos, GetWindowLongPtrW, KillTimer, LoadCursorW, LoadIconW, PostMessageW,
    PostQuitMessage, RegisterClassW, SetForegroundWindow, SetTimer, SetWindowLongPtrW,
    TrackPopupMenu, GWLP_USERDATA, HICON, IDC_ARROW, IDI_APPLICATION, MF_CHECKED, MF_GRAYED,
    MF_POPUP, MF_SEPARATOR, MF_STRING, MF_UNCHECKED, TPM_BOTTOMALIGN, TPM_LEFTALIGN, WM_APP,
    WM_CLIPBOARDUPDATE, WM_CLOSE, WM_COMMAND, WM_DESTROY, WM_HOTKEY, WM_LBUTTONUP, WM_NCCREATE,
    WM_NULL, WM_RBUTTONUP, WM_TIMER, WM_WTSSESSION_CHANGE, WNDCLASSW, WTS_SESSION_LOCK,
};

use crate::controller::AppController;
use crate::link_fetcher::LinkPreviewFetcher;
use crate::settings::WindowsHotkey;
use crate::win::panel::PanelWindow;

/// Global hotkey ID for `Ctrl+Shift+V`.
const HOTKEY_TOGGLE_PANEL: i32 = 1;

/// On-demand 250ms Win32 timer ID for polling in-flight link preview fetches (`KillTimer` when idle).
const LINK_POLL_TIMER_ID: usize = 9201;

/// Lightweight 500ms Win32 timer ID for draining incoming Tailscale Auto-Sync batches (ADR-042).
const SYNC_POLL_TIMER_ID: usize = 9202;

/// Custom tray callback message.
const WM_TRAY_ICON: u32 = WM_APP + 10;

/// Custom message sent by a secondary launch to reveal the existing panel.
pub const WM_SHOW_PANEL: u32 = WM_APP + 11;

/// Hidden tray window class & title (shared with the Windows NSIS installer for graceful shutdown).
pub const TRAY_WND_CLASS: PCWSTR = w!("GlazeClipTrayClass");
pub const TRAY_WND_TITLE: PCWSTR = w!("GlazeClipTray");

/// Embedded Win32 icon resource ID matching `crates/glazeclip/build.rs` (`1 ICON "assets/app.ico"`).
const EMBEDDED_APP_ICON_ID: usize = 1;

/// Loads the embedded GlazeClip application icon (`app.ico`), falling back to `IDI_APPLICATION`.
pub fn load_app_icon(hinstance: HMODULE) -> HICON {
    unsafe {
        let id = PCWSTR(EMBEDDED_APP_ICON_ID as *const u16);
        LoadIconW(HINSTANCE::from(hinstance), id)
            .or_else(|_| LoadIconW(None, IDI_APPLICATION))
            .unwrap_or_default()
    }
}

/// Context menu command IDs.
const CMD_SHOW_PANEL: usize = 2001;
const CMD_PAUSE_RECORDING: usize = 2002;
const CMD_LOCK_VAULT: usize = 2003;
const CMD_SYNC_NOW: usize = 2004;
const CMD_CHECK_UPDATES: usize = 2005;
const CMD_LAUNCH_AT_LOGIN: usize = 2006;
const CMD_QUIT: usize = 2007;
const CMD_SETTINGS: usize = 2008;
const CMD_KEEP_PINNED: usize = 2009;
const CMD_DOCK_BOTTOM: usize = 2010;
const CMD_DOCK_TOP: usize = 2011;
const CMD_DOCK_LEFT: usize = 2012;
const CMD_DOCK_RIGHT: usize = 2013;

/// Registry path for Windows Launch-at-Login.
const RUN_REG_SUBKEY: windows::core::PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
const RUN_VALUE_NAME: windows::core::PCWSTR = w!("GlazeClip");

/// Live registration state for the Windows global Open-Dock hotkey.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HotkeyStatusSnapshot {
    pub configured: WindowsHotkey,
    pub active: Option<WindowsHotkey>,
    pub conflict_message: Option<String>,
}

impl Default for HotkeyStatusSnapshot {
    fn default() -> Self {
        let def = WindowsHotkey::default();
        Self {
            configured: def,
            active: Some(def),
            conflict_message: None,
        }
    }
}

struct LiveTrayHotkeyState {
    hwnd: HWND,
    status: HotkeyStatusSnapshot,
}

thread_local! {
    static WIN_TRAY_HOTKEY: RefCell<Option<LiveTrayHotkeyState>> = const { RefCell::new(None) };
}

fn hotkey_to_win32_mods(hk: WindowsHotkey) -> HOT_KEY_MODIFIERS {
    let mut mods = MOD_NOREPEAT;
    if hk.ctrl {
        mods |= MOD_CONTROL;
    }
    if hk.alt {
        mods |= MOD_ALT;
    }
    if hk.shift {
        mods |= MOD_SHIFT;
    }
    if hk.win {
        mods |= MOD_WIN;
    }
    mods
}

/// Returns the current global hotkey registration status for Windows Settings & tray UI.
pub fn hotkey_status() -> HotkeyStatusSnapshot {
    WIN_TRAY_HOTKEY.with(|slot| {
        slot.borrow()
            .as_ref()
            .map(|s| s.status.clone())
            .unwrap_or_default()
    })
}

unsafe fn update_tray_tooltip(hwnd: HWND, status: &HotkeyStatusSnapshot) {
    let label = status
        .active
        .map(WindowsHotkey::display_label)
        .unwrap_or_else(|| "Hotkey conflict".to_string());
    let tip = format!("GlazeClip — Clipboard Manager ({label})");
    let mut nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        uFlags: NIF_TIP,
        ..Default::default()
    };
    for (dst, src) in nid.szTip.iter_mut().take(127).zip(tip.encode_utf16()) {
        *dst = src;
    }
    let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
}

unsafe fn register_hotkey_hwnd(hwnd: HWND, hk: WindowsHotkey) -> bool {
    let mods = hotkey_to_win32_mods(hk);
    RegisterHotKey(hwnd, HOTKEY_TOGGLE_PANEL, mods, hk.vk).is_ok()
}

/// Live-updates the registered Windows global hotkey with conflict detection and rollback.
///
/// If Windows rejects `new_hotkey` (already claimed by another app), the previous working hotkey
/// is immediately re-registered and an actionable error message is returned.
pub fn apply_windows_hotkey(new_hotkey: WindowsHotkey) -> Result<HotkeyStatusSnapshot, String> {
    if !new_hotkey.is_valid() {
        return Err("Shortcut must include Ctrl, Alt, or Win with a key".to_string());
    }

    WIN_TRAY_HOTKEY.with(|slot| {
        let mut guard = slot.borrow_mut();
        let Some(state) = guard.as_mut() else {
            return Err("Tray window is not initialized".to_string());
        };
        let prev_active = state.status.active;
        unsafe {
            let _ = UnregisterHotKey(state.hwnd, HOTKEY_TOGGLE_PANEL);
            if register_hotkey_hwnd(state.hwnd, new_hotkey) {
                state.status = HotkeyStatusSnapshot {
                    configured: new_hotkey,
                    active: Some(new_hotkey),
                    conflict_message: None,
                };
                update_tray_tooltip(state.hwnd, &state.status);
                Ok(state.status.clone())
            } else {
                // Roll back to previous working hotkey so the user never loses dock access.
                if let Some(prev) = prev_active {
                    let _ = register_hotkey_hwnd(state.hwnd, prev);
                }
                let lbl = new_hotkey.display_label();
                Err(format!("{lbl} is already used by another app"))
            }
        }
    })
}

/// Shared context owned by the hidden tray helper window.
pub struct TrayContext {
    pub controller: Arc<Mutex<AppController>>,
    pub clipboard: Arc<dyn ClipboardBackend>,
    pub panel: Rc<PanelWindow>,
    pub link_fetcher: Rc<LinkPreviewFetcher>,
    pub link_poll_ticks_remaining: AtomicU32,
    local_control: RefCell<Option<LocalControl>>,
}

/// Hidden Win32 tray/message window managing hotkey, clipboard listener, and session lock.
pub struct TrayWindow {
    hwnd: HWND,
    _context: Box<TrayContext>,
    nid: NOTIFYICONDATAW,
}

impl TrayWindow {
    /// Creates the hidden helper window, registers `Ctrl+Shift+V`, attaches the clipboard
    /// format listener, registers WTS session lock notifications, and adds the tray icon.
    pub fn create(
        controller: Arc<Mutex<AppController>>,
        clipboard: Arc<dyn ClipboardBackend>,
        panel: Rc<PanelWindow>,
        link_fetcher: Rc<LinkPreviewFetcher>,
    ) -> Result<Self, String> {
        let mut context = Box::new(TrayContext {
            controller,
            clipboard,
            panel,
            link_fetcher,
            link_poll_ticks_remaining: AtomicU32::new(0),
            local_control: RefCell::new(None),
        });

        unsafe {
            let hinstance =
                GetModuleHandleW(None).map_err(|e| format!("GetModuleHandleW failed: {e}"))?;
            let app_icon = load_app_icon(hinstance);

            let wc = WNDCLASSW {
                lpfnWndProc: Some(tray_wnd_proc),
                hInstance: hinstance.into(),
                hIcon: app_icon,
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                lpszClassName: TRAY_WND_CLASS,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);

            let hwnd = CreateWindowExW(
                Default::default(),
                TRAY_WND_CLASS,
                TRAY_WND_TITLE,
                Default::default(),
                0,
                0,
                0,
                0,
                None,
                None,
                hinstance,
                Some((&mut *context as *mut TrayContext).cast()),
            )
            .map_err(|e| format!("CreateWindowExW(tray) failed: {e}"))?;

            // Register configured global hotkey with safe session-only startup fallback if busy.
            let configured = context
                .controller
                .lock()
                .map(|c| c.settings.windows_hotkey)
                .unwrap_or_default();
            let hotkey_to_try = if configured.is_valid() {
                configured
            } else {
                WindowsHotkey::default()
            };
            let status = if register_hotkey_hwnd(hwnd, hotkey_to_try) {
                HotkeyStatusSnapshot {
                    configured: hotkey_to_try,
                    active: Some(hotkey_to_try),
                    conflict_message: None,
                }
            } else {
                let mut fallback_active = None;
                for candidate in WindowsHotkey::startup_fallbacks() {
                    if candidate == hotkey_to_try {
                        continue;
                    }
                    if register_hotkey_hwnd(hwnd, candidate) {
                        fallback_active = Some(candidate);
                        break;
                    }
                }
                let cfg_lbl = hotkey_to_try.display_label();
                let msg = match fallback_active {
                    Some(fb) => {
                        let fb_lbl = fb.display_label();
                        format!("{cfg_lbl} is busy — using {fb_lbl} for this session")
                    }
                    None => {
                        format!("{cfg_lbl} is busy — choose another hotkey in Settings")
                    }
                };
                HotkeyStatusSnapshot {
                    configured: hotkey_to_try,
                    active: fallback_active,
                    conflict_message: Some(msg),
                }
            };

            WIN_TRAY_HOTKEY.with(|slot| {
                *slot.borrow_mut() = Some(LiveTrayHotkeyState {
                    hwnd,
                    status: status.clone(),
                });
            });

            // Register clipboard format listener (`WM_CLIPBOARDUPDATE`).
            let _ = add_clipboard_format_listener(hwnd);

            // Register session lock/unlock notification (`WM_WTSSESSION_CHANGE`).
            let _ = WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION);

            // Lightweight 500ms Tailscale sync inbox drain timer (ADR-042).
            let _ = SetTimer(hwnd, SYNC_POLL_TIMER_ID, 500, None);

            // Add System Tray icon via `Shell_NotifyIconW`.
            let mut nid = NOTIFYICONDATAW {
                cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: hwnd,
                uID: 1,
                uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
                uCallbackMessage: WM_TRAY_ICON,
                hIcon: app_icon,
                ..Default::default()
            };
            let tip_lbl = status
                .active
                .map(WindowsHotkey::display_label)
                .unwrap_or_else(|| "Hotkey conflict".to_string());
            let tip = format!("GlazeClip — Clipboard Manager ({tip_lbl})");
            for (dst, src) in nid.szTip.iter_mut().take(127).zip(tip.encode_utf16()) {
                *dst = src;
            }
            let _ = Shell_NotifyIconW(NIM_ADD, &nid);

            Ok(Self {
                hwnd,
                _context: context,
                nid,
            })
        }
    }

    /// Returns the hidden tray window `HWND`.
    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    /// Arms the on-demand 250ms link-preview polling timer (`KillTimer` auto-parks when drained).
    pub fn start_link_poll(&self) {
        let prev = self
            ._context
            .link_poll_ticks_remaining
            .swap(80, Ordering::Relaxed);
        if prev == 0 {
            unsafe {
                let _ = SetTimer(self.hwnd, LINK_POLL_TIMER_ID, 250, None);
            }
        }
    }
}

impl Drop for TrayWindow {
    fn drop(&mut self) {
        WIN_TRAY_HOTKEY.with(|slot| *slot.borrow_mut() = None);
        unsafe {
            let _ = KillTimer(self.hwnd, LINK_POLL_TIMER_ID);
            let _ = KillTimer(self.hwnd, SYNC_POLL_TIMER_ID);
            let _ = Shell_NotifyIconW(NIM_DELETE, &self.nid);
            let _ = WTSUnRegisterSessionNotification(self.hwnd);
            let _ = remove_clipboard_format_listener(self.hwnd);
            let _ = UnregisterHotKey(self.hwnd, HOTKEY_TOGGLE_PANEL);
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

/// Toggles Launch at Login in `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`.
pub fn set_launch_at_login(enabled: bool) -> Result<(), String> {
    unsafe {
        let mut hkey = HKEY::default();
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            RUN_REG_SUBKEY,
            0,
            KEY_SET_VALUE,
            &mut hkey,
        )
        .ok()
        .map_err(|e| format!("RegOpenKeyExW(Run) failed: {e}"))?;

        let result = if enabled {
            let exe = std::env::current_exe().map_err(|e| format!("current_exe failed: {e}"))?;
            let quoted = format!("\"{}\"", exe.display());
            let mut wide: Vec<u16> = quoted.encode_utf16().collect();
            wide.push(0);
            let bytes = std::slice::from_raw_parts(
                wide.as_ptr().cast::<u8>(),
                wide.len() * std::mem::size_of::<u16>(),
            );
            RegSetValueExW(hkey, RUN_VALUE_NAME, 0, REG_SZ, Some(bytes))
                .ok()
                .map_err(|e| format!("RegSetValueExW(GlazeClip) failed: {e}"))
        } else {
            let _ = RegDeleteValueW(hkey, RUN_VALUE_NAME);
            Ok(())
        };

        let _ = RegCloseKey(hkey);
        result
    }
}

unsafe fn show_tray_context_menu(hwnd: HWND, ctx: &TrayContext) {
    let Ok(menu) = CreatePopupMenu() else {
        return;
    };

    let (paused, launch_at_login, panel_pinned, panel_edge, vault_unlocked) = ctx
        .controller
        .lock()
        .map(|c| {
            (
                c.policy.paused,
                c.launch_at_login,
                c.settings.panel_pinned,
                c.settings.panel_edge,
                c.vault_session.is_unlocked(),
            )
        })
        .unwrap_or((false, false, false, PanelEdge::Bottom, false));

    let hotkey_label = hotkey_status()
        .active
        .map(WindowsHotkey::display_label)
        .unwrap_or_else(|| "Not set".to_string());
    let show_label = HSTRING::from(format!("Show GlazeClip\t{hotkey_label}"));
    let _ = AppendMenuW(menu, MF_STRING, CMD_SHOW_PANEL, &show_label);
    let _ = AppendMenuW(menu, MF_STRING, CMD_SETTINGS, w!("Settings…\tCtrl+,"));
    let _ = AppendMenuW(
        menu,
        MF_STRING
            | if panel_pinned {
                MF_CHECKED
            } else {
                MF_UNCHECKED
            },
        CMD_KEEP_PINNED,
        w!("Keep Panel Pinned\tCtrl+P"),
    );

    if let Ok(dock_menu) = CreatePopupMenu() {
        let _ = AppendMenuW(
            dock_menu,
            MF_STRING
                | if panel_edge == PanelEdge::Bottom {
                    MF_CHECKED
                } else {
                    MF_UNCHECKED
                },
            CMD_DOCK_BOTTOM,
            w!("Bottom"),
        );
        let _ = AppendMenuW(
            dock_menu,
            MF_STRING
                | if panel_edge == PanelEdge::Top {
                    MF_CHECKED
                } else {
                    MF_UNCHECKED
                },
            CMD_DOCK_TOP,
            w!("Top"),
        );
        let _ = AppendMenuW(
            dock_menu,
            MF_STRING
                | if panel_edge == PanelEdge::Left {
                    MF_CHECKED
                } else {
                    MF_UNCHECKED
                },
            CMD_DOCK_LEFT,
            w!("Left"),
        );
        let _ = AppendMenuW(
            dock_menu,
            MF_STRING
                | if panel_edge == PanelEdge::Right {
                    MF_CHECKED
                } else {
                    MF_UNCHECKED
                },
            CMD_DOCK_RIGHT,
            w!("Right"),
        );
        let _ = AppendMenuW(menu, MF_POPUP, dock_menu.0 as usize, w!("Dock Position"));
    }
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
    let _ = AppendMenuW(
        menu,
        MF_STRING | if paused { MF_CHECKED } else { MF_UNCHECKED },
        CMD_PAUSE_RECORDING,
        w!("Pause Recording"),
    );
    let _ = AppendMenuW(
        menu,
        if vault_unlocked {
            MF_STRING
        } else {
            MF_STRING | MF_GRAYED
        },
        CMD_LOCK_VAULT,
        if vault_unlocked {
            w!("Lock Vault")
        } else {
            w!("Vault Locked")
        },
    );
    let _ = AppendMenuW(menu, MF_STRING, CMD_SYNC_NOW, w!("Sync Now"));
    let update_menu_label = match crate::win::update_state() {
        crate::updater::UpdateState::Available { version, .. } => {
            format!("Update to v{version}...")
        }
        crate::updater::UpdateState::Checking => "Checking for Updates...".to_string(),
        crate::updater::UpdateState::Downloading { version } => {
            format!("Downloading v{version}...")
        }
        crate::updater::UpdateState::Installing { version } => {
            format!("Installing v{version}...")
        }
        _ => "Check for Updates".to_string(),
    };
    let update_menu_wide = windows::core::HSTRING::from(update_menu_label.as_str());
    let _ = AppendMenuW(menu, MF_STRING, CMD_CHECK_UPDATES, &update_menu_wide);
    let _ = AppendMenuW(
        menu,
        MF_STRING
            | if launch_at_login {
                MF_CHECKED
            } else {
                MF_UNCHECKED
            },
        CMD_LAUNCH_AT_LOGIN,
        w!("Launch at Login"),
    );
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
    let _ = AppendMenuW(menu, MF_STRING, CMD_QUIT, w!("Quit"));

    let mut pt = POINT::default();
    let _ = GetCursorPos(&mut pt);
    let _ = SetForegroundWindow(hwnd);
    let _ = TrackPopupMenu(
        menu,
        TPM_LEFTALIGN | TPM_BOTTOMALIGN,
        pt.x,
        pt.y,
        0,
        hwnd,
        None,
    );
    let _ = PostMessageW(hwnd, WM_NULL, WPARAM(0), LPARAM(0));
    let _ = DestroyMenu(menu);
}

unsafe extern "system" fn tray_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NCCREATE {
        let cs = lparam.0 as *const windows::Win32::UI::WindowsAndMessaging::CREATESTRUCTW;
        if !cs.is_null() {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, (*cs).lpCreateParams as isize);
        }
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }

    let ctx_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const TrayContext;
    if ctx_ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let ctx = &*ctx_ptr;

    match msg {
        WM_HOTKEY => {
            if wparam.0 as i32 == HOTKEY_TOGGLE_PANEL {
                ctx.panel.toggle();
            }
            LRESULT(0)
        }
        WM_CLIPBOARDUPDATE => {
            if let Some(payload) = ctx.clipboard.read_current() {
                let (jobs, dirty_gen) = if let Ok(mut ctrl) = ctx.controller.lock() {
                    let _ = ctrl.ingest_clipboard_payload(&payload, Instant::now());
                    (ctrl.drain_pending_link_jobs(), ctrl.sync_dirty_gen)
                } else {
                    (Vec::new(), 0)
                };
                crate::win::notify_if_sync_dirty(dirty_gen);
                if !jobs.is_empty() {
                    ctx.link_fetcher.enqueue_all(jobs);
                    let prev = ctx.link_poll_ticks_remaining.swap(80, Ordering::Relaxed);
                    if prev == 0 {
                        let _ = SetTimer(hwnd, LINK_POLL_TIMER_ID, 250, None);
                    }
                }
                ctx.panel.request_repaint();
            }
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == SYNC_POLL_TIMER_ID {
                let dirty_gen = ctx.controller.lock().map(|c| c.sync_dirty_gen).unwrap_or(0);
                crate::win::notify_if_sync_dirty(dirty_gen);

                // Local control (ADR-044)
                let pinned = ctx.controller.lock().is_ok_and(|mut ctrl| {
                    let changed = ctrl.poll_local_control(
                        &mut ctx.local_control.borrow_mut(),
                        ctx.clipboard.as_ref(),
                    );
                    if changed {
                        crate::win::notify_if_sync_dirty(ctrl.sync_dirty_gen);
                    }
                    changed
                });
                if pinned {
                    ctx.panel.request_repaint();
                }

                let batches = crate::win::drain_incoming_sync();
                let mut synced_any = false;
                let mut synced_clips = 0usize;
                for batch in batches {
                    if let Ok(mut ctrl) = ctx.controller.lock() {
                        if let Ok(Some((_, count))) = ctrl.apply_remote_sync_batch(
                            &batch.changes,
                            Some(&batch.peer),
                            Some(ctx.clipboard.as_ref()),
                        ) {
                            synced_any = true;
                            synced_clips += count;
                            let link_jobs = ctrl.drain_pending_link_jobs();
                            if !link_jobs.is_empty() {
                                ctx.link_fetcher.enqueue_all(link_jobs);
                                let prev =
                                    ctx.link_poll_ticks_remaining.swap(80, Ordering::Relaxed);
                                if prev == 0 {
                                    let _ = SetTimer(hwnd, LINK_POLL_TIMER_ID, 250, None);
                                }
                            }
                        }
                    }
                }
                if synced_clips > 0 {
                    ctx.panel.trigger_global_feedback();
                    ctx.panel.refresh_settings();
                } else if synced_any {
                    ctx.panel.request_repaint();
                    ctx.panel.refresh_settings();
                }

                // Drain signed GitHub Releases updater events (ADR-043)
                let upd_events = crate::win::drain_update_events();
                let mut exit_for_update = false;
                let mut upd_changed = false;
                for ev in upd_events {
                    match ev {
                        crate::updater::UpdateEvent::StateChanged(_) => {
                            upd_changed = true;
                        }
                        crate::updater::UpdateEvent::Toast(msg) => {
                            if let Ok(mut ctrl) = ctx.controller.lock() {
                                ctrl.toast_message = Some(msg);
                            }
                            ctx.panel.trigger_global_feedback();
                            upd_changed = true;
                        }
                        crate::updater::UpdateEvent::ReadyToExitForInstall => {
                            exit_for_update = true;
                        }
                    }
                }
                if upd_changed {
                    ctx.panel.refresh_settings();
                }
                if exit_for_update {
                    PostQuitMessage(0);
                    return LRESULT(0);
                }
            }
            if wparam.0 == LINK_POLL_TIMER_ID {
                let mut applied_any = false;
                while let Some(res) = ctx.link_fetcher.poll_result() {
                    if let Ok(mut ctrl) = ctx.controller.lock() {
                        if ctrl.apply_link_preview_result(res).unwrap_or(false) {
                            applied_any = true;
                        }
                    }
                }
                if applied_any {
                    ctx.panel.request_repaint();
                }

                // Also flush any pending link jobs queued outside WM_CLIPBOARDUPDATE
                let extra_jobs = ctx
                    .controller
                    .lock()
                    .map(|mut c| c.drain_pending_link_jobs())
                    .unwrap_or_default();
                if !extra_jobs.is_empty() {
                    ctx.link_fetcher.enqueue_all(extra_jobs);
                    ctx.link_poll_ticks_remaining.store(80, Ordering::Relaxed);
                } else {
                    let rem = ctx.link_poll_ticks_remaining.load(Ordering::Relaxed);
                    if rem <= 1 {
                        ctx.link_poll_ticks_remaining.store(0, Ordering::Relaxed);
                        let _ = KillTimer(hwnd, LINK_POLL_TIMER_ID);
                    } else {
                        ctx.link_poll_ticks_remaining
                            .store(rem - 1, Ordering::Relaxed);
                    }
                }
            }
            LRESULT(0)
        }
        WM_WTSSESSION_CHANGE => {
            if wparam.0 as u32 == WTS_SESSION_LOCK {
                if let Ok(mut ctrl) = ctx.controller.lock() {
                    ctrl.lock_vault();
                }
                ctx.panel.request_repaint();
            }
            LRESULT(0)
        }
        WM_TRAY_ICON => {
            match lparam.0 as u32 {
                WM_RBUTTONUP => show_tray_context_menu(hwnd, ctx),
                WM_LBUTTONUP => ctx.panel.toggle(),
                _ => {}
            }
            LRESULT(0)
        }
        WM_SHOW_PANEL => {
            ctx.panel.show();
            LRESULT(0)
        }
        WM_COMMAND => {
            let cmd = wparam.0 & 0xFFFF;
            match cmd {
                CMD_SHOW_PANEL => ctx.panel.toggle(),
                CMD_SETTINGS => ctx.panel.open_settings(),
                CMD_KEEP_PINNED => {
                    if let Ok(mut ctrl) = ctx.controller.lock() {
                        let pinned = ctrl.toggle_panel_pinned();
                        ctrl.toast_message = Some(if pinned {
                            "Panel pinned".to_string()
                        } else {
                            "Panel unpinned".to_string()
                        });
                    }
                    ctx.panel.trigger_global_feedback();
                }
                CMD_DOCK_BOTTOM | CMD_DOCK_TOP | CMD_DOCK_LEFT | CMD_DOCK_RIGHT => {
                    let edge = match cmd {
                        CMD_DOCK_TOP => PanelEdge::Top,
                        CMD_DOCK_LEFT => PanelEdge::Left,
                        CMD_DOCK_RIGHT => PanelEdge::Right,
                        _ => PanelEdge::Bottom,
                    };
                    if let Ok(mut ctrl) = ctx.controller.lock() {
                        ctrl.set_panel_edge(edge);
                        ctrl.toast_message = Some(format!("Docked: {}", edge.display_name()));
                    }
                    ctx.panel.apply_dock_layout();
                    ctx.panel.trigger_global_feedback();
                }
                CMD_PAUSE_RECORDING => {
                    if let Ok(mut ctrl) = ctx.controller.lock() {
                        ctrl.policy.paused = !ctrl.policy.paused;
                        ctrl.toast_message = Some(if ctrl.policy.paused {
                            "Recording paused".to_string()
                        } else {
                            "Recording resumed".to_string()
                        });
                    }
                    ctx.panel.trigger_global_feedback();
                }
                CMD_LOCK_VAULT => {
                    if let Ok(mut ctrl) = ctx.controller.lock() {
                        ctrl.lock_vault();
                    }
                    ctx.panel.trigger_global_feedback();
                }
                CMD_SYNC_NOW => {
                    crate::win::trigger_sync_now();
                    if let Ok(mut ctrl) = ctx.controller.lock() {
                        ctrl.toast_message = Some("Syncing Tailscale devices...".to_string());
                    }
                    ctx.panel.trigger_global_feedback();
                }
                CMD_CHECK_UPDATES => {
                    match crate::win::update_state() {
                        crate::updater::UpdateState::Available { .. } => {
                            crate::win::trigger_install_update();
                        }
                        crate::updater::UpdateState::Checking
                        | crate::updater::UpdateState::Downloading { .. }
                        | crate::updater::UpdateState::Installing { .. } => {}
                        _ => {
                            crate::win::trigger_check_updates();
                            if let Ok(mut ctrl) = ctx.controller.lock() {
                                ctrl.toast_message =
                                    Some("Checking GitHub for updates...".to_string());
                            }
                            ctx.panel.trigger_global_feedback();
                        }
                    }
                    ctx.panel.refresh_settings();
                }
                CMD_LAUNCH_AT_LOGIN => {
                    if let Ok(mut ctrl) = ctx.controller.lock() {
                        let next = !ctrl.settings.launch_at_login;
                        if set_launch_at_login(next).is_ok() {
                            ctrl.set_launch_at_login(next);
                            ctrl.toast_message = Some(if next {
                                "Launch at Login enabled".to_string()
                            } else {
                                "Launch at Login disabled".to_string()
                            });
                        }
                    }
                    ctx.panel.trigger_global_feedback();
                }
                CMD_QUIT => {
                    PostQuitMessage(0);
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

#[link(name = "user32")]
unsafe extern "system" {
    fn AddClipboardFormatListener(hwnd: HWND) -> i32;
    fn RemoveClipboardFormatListener(hwnd: HWND) -> i32;
}

unsafe fn add_clipboard_format_listener(hwnd: HWND) -> bool {
    AddClipboardFormatListener(hwnd) != 0
}

unsafe fn remove_clipboard_format_listener(hwnd: HWND) -> bool {
    RemoveClipboardFormatListener(hwnd) != 0
}
