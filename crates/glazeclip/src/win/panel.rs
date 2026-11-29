//! Non-activating topmost GlazeClip panel window with Windows 11 DWM Transient Acrylic,
//! Direct2D Smoked Glass fallback, native Win32 EDIT search control, and parked Condvar frame clock.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

use glaze_clipboard::ClipboardBackend;
use windows::core::w;
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_USE_IMMERSIVE_DARK_MODE,
};
use windows::Win32::Graphics::Gdi::{InvalidateRect, ValidateRect};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, SendInput, SetFocus, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP,
    VK_BACK, VK_CONTROL, VK_DELETE, VK_ESCAPE, VK_LEFT, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_SPACE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetForegroundWindow,
    GetSystemMetrics, GetWindowLongPtrW, GetWindowTextLengthW, GetWindowTextW, PostMessageW,
    RegisterClassW, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, ShowWindow, EN_CHANGE,
    ES_AUTOHSCROLL, HMENU, SM_CXSCREEN, SM_CYSCREEN, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SWP_NOZORDER, SW_HIDE, SW_SHOWNOACTIVATE, WM_APP, WM_COMMAND, WM_DESTROY, WM_KEYDOWN, WM_PAINT,
    WM_SIZE, WNDCLASSW, WS_CHILD, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
    WS_VISIBLE,
};

use crate::controller::AppController;
use crate::win::render::PanelRenderer;

/// Default panel dimensions (Bottom Card Strip).
pub const PANEL_DEFAULT_WIDTH: i32 = 720;
pub const PANEL_DEFAULT_HEIGHT: i32 = 480;

/// DWM System Backdrop value for Transient Acrylic (`DWMSBT_TRANSIENTWINDOW = 3`).
const DWMSBT_TRANSIENTWINDOW: u32 = 3;

/// Custom message posted by the parked frame clock to request a repaint.
pub const WM_GLAZE_FRAME_TICK: u32 = WM_APP + 42;

/// Control ID for the native Win32 `EDIT` search input.
const SEARCH_EDIT_ID: usize = 1001;

/// Parked `Condvar` frame clock: consumes `0%` CPU when idle and wakes only when
/// `request_frame()` is called (e.g., on panel show, input, or animation).
pub struct ParkedFrameClock {
    state: Arc<(Mutex<bool>, Condvar)>,
    shutdown: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl ParkedFrameClock {
    /// Spawns the background frame clock thread targeting `panel_hwnd`.
    pub fn start(panel_hwnd: HWND) -> Self {
        let state = Arc::new((Mutex::new(false), Condvar::new()));
        let shutdown = Arc::new(AtomicBool::new(false));
        let raw_hwnd = panel_hwnd.0 as isize;

        let thread_state = Arc::clone(&state);
        let thread_shutdown = Arc::clone(&shutdown);

        let handle = thread::spawn(move || {
            let (lock, cvar) = &*thread_state;
            while !thread_shutdown.load(Ordering::Relaxed) {
                let mut dirty = match lock.lock() {
                    Ok(g) => g,
                    Err(_) => break,
                };
                while !*dirty && !thread_shutdown.load(Ordering::Relaxed) {
                    dirty = match cvar.wait(dirty) {
                        Ok(g) => g,
                        Err(_) => return,
                    };
                }
                if thread_shutdown.load(Ordering::Relaxed) {
                    break;
                }
                *dirty = false;
                drop(dirty);

                unsafe {
                    let _ = PostMessageW(
                        HWND(raw_hwnd as *mut c_void),
                        WM_GLAZE_FRAME_TICK,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
                // Cap frame rate at ~60 Hz while active; immediately parks again when idle.
                thread::sleep(Duration::from_millis(16));
            }
        });

        Self {
            state,
            shutdown,
            handle: Some(handle),
        }
    }

    /// Wakes the parked frame clock to schedule a repaint.
    pub fn request_frame(&self) {
        let (lock, cvar) = &*self.state;
        if let Ok(mut dirty) = lock.lock() {
            *dirty = true;
            cvar.notify_one();
        }
    }

    /// Stops the frame clock thread cleanly.
    pub fn stop(&mut self) {
        self.shutdown.store(true, Ordering::Relaxed);
        let (lock, cvar) = &*self.state;
        if let Ok(mut dirty) = lock.lock() {
            *dirty = true;
            cvar.notify_all();
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for ParkedFrameClock {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Shared state accessed by the panel window procedure.
pub struct PanelContext {
    pub controller: Arc<Mutex<AppController>>,
    pub clipboard: Arc<dyn ClipboardBackend>,
    pub renderer: Mutex<PanelRenderer>,
    pub prev_foreground: Mutex<Option<HWND>>,
    pub search_edit: Mutex<Option<HWND>>,
    pub dwm_acrylic_active: AtomicBool,
    pub system_dark: AtomicBool,
}

/// Non-activating topmost panel window controller.
pub struct PanelWindow {
    hwnd: HWND,
    context: Box<PanelContext>,
    clock: ParkedFrameClock,
}

impl PanelWindow {
    /// Creates the hidden non-activating panel window (`720x480` Bottom Card Strip)
    /// and its native Win32 `EDIT` search child control.
    pub fn create(
        controller: Arc<Mutex<AppController>>,
        clipboard: Arc<dyn ClipboardBackend>,
    ) -> Result<Self, String> {
        let renderer = PanelRenderer::new()?;
        let mut context = Box::new(PanelContext {
            controller,
            clipboard,
            renderer: Mutex::new(renderer),
            prev_foreground: Mutex::new(None),
            search_edit: Mutex::new(None),
            dwm_acrylic_active: AtomicBool::new(false),
            system_dark: AtomicBool::new(true),
        });

        unsafe {
            let hinstance =
                GetModuleHandleW(None).map_err(|e| format!("GetModuleHandleW failed: {e}"))?;
            let class_name = w!("GlazeClipPanelClass");

            let wc = WNDCLASSW {
                lpfnWndProc: Some(panel_wnd_proc),
                hInstance: hinstance.into(),
                lpszClassName: class_name,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);

            let screen_w = GetSystemMetrics(SM_CXSCREEN);
            let screen_h = GetSystemMetrics(SM_CYSCREEN);
            let x = ((screen_w - PANEL_DEFAULT_WIDTH) / 2).max(0);
            let y = (screen_h - PANEL_DEFAULT_HEIGHT - 56).max(0);

            let hwnd = CreateWindowExW(
                WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                class_name,
                w!("GlazeClip"),
                WS_POPUP,
                x,
                y,
                PANEL_DEFAULT_WIDTH,
                PANEL_DEFAULT_HEIGHT,
                None,
                None,
                hinstance,
                Some((&mut *context as *mut PanelContext).cast()),
            )
            .map_err(|e| format!("CreateWindowExW(panel) failed: {e}"))?;

            // Create native Win32 EDIT search box (ADR-010: never custom text input in D2D).
            let edit_hwnd = CreateWindowExW(
                Default::default(),
                w!("EDIT"),
                w!(""),
                WS_CHILD
                    | WS_VISIBLE
                    | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(ES_AUTOHSCROLL as u32),
                16,
                12,
                PANEL_DEFAULT_WIDTH - 32,
                28,
                hwnd,
                HMENU(SEARCH_EDIT_ID as *mut c_void),
                hinstance,
                None,
            )
            .map_err(|e| format!("CreateWindowExW(EDIT) failed: {e}"))?;

            if let Ok(mut guard) = context.search_edit.lock() {
                *guard = Some(edit_hwnd);
            }

            // Apply Windows 11 DWM System Transient Acrylic (with Smoked Glass fallback on Win10).
            let acrylic_ok = apply_dwm_glass(hwnd, true, false);
            context
                .dwm_acrylic_active
                .store(acrylic_ok, Ordering::Relaxed);

            let clock = ParkedFrameClock::start(hwnd);
            Ok(Self {
                hwnd,
                context,
                clock,
            })
        }
    }

    /// Returns the panel `HWND`.
    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    /// Toggles panel visibility, capturing the previous foreground `HWND` before showing.
    pub fn toggle(&self) {
        let should_show = if let Ok(mut ctrl) = self.context.controller.lock() {
            ctrl.toggle_panel();
            ctrl.panel_visible
        } else {
            false
        };

        if should_show {
            self.show();
        } else {
            self.hide();
        }
    }

    /// Shows the panel without stealing focus from the target application.
    pub fn show(&self) {
        unsafe {
            let fg = GetForegroundWindow();
            if !fg.0.is_null() && fg != self.hwnd {
                if let Ok(mut prev) = self.context.prev_foreground.lock() {
                    *prev = Some(fg);
                }
            }
            let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            let _ = SetWindowPos(
                self.hwnd,
                HWND(-1isize as *mut c_void), // HWND_TOPMOST
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
        self.request_repaint();
    }

    /// Hides the panel and returns focus to the previously active window if needed.
    pub fn hide(&self) {
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }

    /// Temporarily focuses the native Win32 `EDIT` search box without overwriting `prev_foreground`.
    pub fn focus_search(&self) {
        if let Ok(guard) = self.context.search_edit.lock() {
            if let Some(edit_hwnd) = *guard {
                unsafe {
                    let _ = SetFocus(edit_hwnd);
                }
            }
        }
    }

    /// Schedules a repaint via the parked `Condvar` frame clock.
    pub fn request_repaint(&self) {
        self.clock.request_frame();
    }
}

impl Drop for PanelWindow {
    fn drop(&mut self) {
        self.clock.stop();
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

/// Applies Windows 11 DWM System Transient Acrylic (`DWMWA_SYSTEMBACKDROP_TYPE = 38`,
/// `DWMSBT_TRANSIENTWINDOW = 3`) and Immersive Dark Mode (`DWMWA_USE_IMMERSIVE_DARK_MODE = 20`).
/// Returns `true` if DWM Transient Acrylic succeeded, or `false` to trigger Direct2D Smoked Glass fallback.
pub fn apply_dwm_glass(hwnd: HWND, dark_mode: bool, reduce_transparency: bool) -> bool {
    unsafe {
        let dark: BOOL = BOOL::from(dark_mode);
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&dark as *const BOOL).cast(),
            std::mem::size_of::<BOOL>() as u32,
        );

        if reduce_transparency {
            return false;
        }

        let backdrop: u32 = DWMSBT_TRANSIENTWINDOW;
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE,
            (&backdrop as *const u32).cast(),
            std::mem::size_of::<u32>() as u32,
        )
        .is_ok()
    }
}

/// Restores focus to `target_hwnd` and synthesizes `Ctrl+V` via Win32 `SendInput`.
pub fn restore_and_send_ctrl_v(target_hwnd: Option<HWND>) {
    unsafe {
        if let Some(hwnd) = target_hwnd {
            if !hwnd.0.is_null() {
                let _ = SetForegroundWindow(hwnd);
            }
        }
        let inputs = [
            INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VK_CONTROL,
                        ..Default::default()
                    },
                },
            },
            INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY(b'V' as u16),
                        ..Default::default()
                    },
                },
            },
            INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY(b'V' as u16),
                        dwFlags: KEYEVENTF_KEYUP,
                        ..Default::default()
                    },
                },
            },
            INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VK_CONTROL,
                        dwFlags: KEYEVENTF_KEYUP,
                        ..Default::default()
                    },
                },
            },
        ];
        let _ = SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

unsafe extern "system" fn panel_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == windows::Win32::UI::WindowsAndMessaging::WM_NCCREATE {
        let cs = lparam.0 as *const windows::Win32::UI::WindowsAndMessaging::CREATESTRUCTW;
        if !cs.is_null() {
            SetWindowLongPtrW(
                hwnd,
                windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
                (*cs).lpCreateParams as isize,
            );
        }
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }

    let ctx_ptr = GetWindowLongPtrW(hwnd, windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA)
        as *const PanelContext;
    if ctx_ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let ctx = &*ctx_ptr;

    match msg {
        WM_GLAZE_FRAME_TICK => {
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_SIZE => {
            let width = (lparam.0 & 0xFFFF) as i32;
            if let Ok(guard) = ctx.search_edit.lock() {
                if let Some(edit) = *guard {
                    let _ = SetWindowPos(
                        edit,
                        None,
                        16,
                        12,
                        (width - 32).max(120),
                        28,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
            }
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_COMMAND => {
            let control_id = wparam.0 & 0xFFFF;
            let notify_code = ((wparam.0 >> 16) & 0xFFFF) as u32;
            if control_id == SEARCH_EDIT_ID && notify_code == EN_CHANGE {
                if let Ok(guard) = ctx.search_edit.lock() {
                    if let Some(edit) = *guard {
                        let len = GetWindowTextLengthW(edit);
                        let mut buf = vec![0u16; (len as usize) + 1];
                        let copied = GetWindowTextW(edit, &mut buf);
                        let query = String::from_utf16_lossy(&buf[..copied as usize]);
                        if let Ok(mut ctrl) = ctx.controller.lock() {
                            let _ = ctrl.set_search_query(query);
                        }
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u16;
            let ctrl_down = (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0;
            let shift_down = (GetKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0;

            if let Ok(mut ctrl) = ctx.controller.lock() {
                if vk == VK_LEFT.0 {
                    ctrl.select_prev();
                } else if vk == VK_RIGHT.0 {
                    ctrl.select_next();
                } else if vk == VK_SPACE.0 {
                    ctrl.toggle_quick_look();
                } else if vk == VK_ESCAPE.0 {
                    let _ = ctrl.handle_escape();
                    if !ctrl.panel_visible {
                        let _ = ShowWindow(hwnd, SW_HIDE);
                    }
                } else if vk == VK_RETURN.0 {
                    let _ = ctrl.paste_selected(shift_down, ctx.clipboard.as_ref());
                    let _ = ShowWindow(hwnd, SW_HIDE);
                    let prev = ctx.prev_foreground.lock().ok().and_then(|g| *g);
                    drop(ctrl);
                    restore_and_send_ctrl_v(prev);
                    return LRESULT(0);
                } else if vk == VK_DELETE.0 || vk == VK_BACK.0 {
                    let _ = ctrl.delete_selected();
                } else if ctrl_down && vk == b'Z' as u16 {
                    let _ = ctrl.undo_delete();
                } else if ctrl_down && vk == b'U' as u16 {
                    let _ = ctrl.strip_selected_url();
                } else if ctrl_down && vk == b'S' as u16 {
                    let _ = ctrl.save_ephemeral_secret_to_vault();
                } else if ctrl_down && vk == b'L' as u16 {
                    ctrl.lock_vault();
                } else if ctrl_down && (b'0' as u16..=b'9' as u16).contains(&vk) {
                    let idx = (vk - b'0' as u16) as usize;
                    let _ = ctrl.select_collection_index(idx);
                }
            }
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_PAINT => {
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let width = (rc.right - rc.left).max(1) as u32;
            let height = (rc.bottom - rc.top).max(1) as u32;
            if let (Ok(ctrl), Ok(mut renderer)) = (ctx.controller.lock(), ctx.renderer.lock()) {
                let _ = renderer.render(
                    hwnd,
                    width,
                    height,
                    &ctrl,
                    ctx.system_dark.load(Ordering::Relaxed),
                    ctx.dwm_acrylic_active.load(Ordering::Relaxed),
                );
            }
            let _ = ValidateRect(hwnd, None);
            LRESULT(0)
        }
        WM_DESTROY => LRESULT(0),
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
