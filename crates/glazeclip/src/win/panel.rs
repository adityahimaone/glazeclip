//! Non-activating topmost GlazeClip panel window with 4-Edge Docking, Windows 11 DWM
//! Transient Acrylic, Direct2D Smoked Glass fallback, native Win32 EDIT search control,
//! card right-click context menu, and parked Condvar frame clock.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

use glaze_clipboard::ClipboardBackend;
use glaze_core::model::ClipKind;
use glaze_core::theme::{PanelEdge, PanelFrameMode, ShelfDensity};
use windows::core::w;
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_USE_IMMERSIVE_DARK_MODE,
};
use windows::Win32::Graphics::Gdi::{ClientToScreen, InvalidateRect, ValidateRect};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, SendInput, SetFocus, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP,
    VK_BACK, VK_CONTROL, VK_DELETE, VK_DOWN, VK_ESCAPE, VK_LEFT, VK_OEM_COMMA, VK_RETURN, VK_RIGHT,
    VK_SHIFT, VK_SPACE, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    GetClientRect, GetForegroundWindow, GetSystemMetrics, GetWindowLongPtrW, GetWindowTextLengthW,
    GetWindowTextW, PostMessageW, RegisterClassW, SetForegroundWindow, SetWindowLongPtrW,
    SetWindowPos, ShowWindow, TrackPopupMenu, EN_CHANGE, ES_AUTOHSCROLL, HMENU, MF_GRAYED,
    MF_SEPARATOR, MF_STRING, SM_CXSCREEN, SM_CYSCREEN, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SWP_NOZORDER, SW_HIDE, SW_SHOW, SW_SHOWNOACTIVATE, TPM_LEFTALIGN, TPM_TOPALIGN, WA_INACTIVE,
    WM_ACTIVATE, WM_APP, WM_COMMAND, WM_DESTROY, WM_KEYDOWN, WM_LBUTTONUP, WM_PAINT, WM_RBUTTONUP,
    WM_SIZE, WNDCLASSW, WS_CHILD, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::controller::AppController;
use crate::win::render::{ChromeAction, PanelRenderer, STRIP_PADDING_X};
use crate::win::settings_window::SettingsWindowHost;

/// DWM System Backdrop value for Transient Acrylic (`DWMSBT_TRANSIENTWINDOW = 3`).
const DWMSBT_TRANSIENTWINDOW: u32 = 3;

/// Custom message posted by the parked frame clock to request a repaint.
pub const WM_GLAZE_FRAME_TICK: u32 = WM_APP + 42;

/// Custom message posted when Settings change (theme, edge, frame mode, density, pin).
pub const WM_GLAZE_SETTINGS_CHANGED: u32 = WM_APP + 43;

/// Control ID for the native Win32 `EDIT` search input.
const SEARCH_EDIT_ID: usize = 1001;

/// Card right-click context menu command IDs.
const CMD_CARD_PASTE: usize = 3001;
const CMD_CARD_PASTE_PLAIN: usize = 3002;
const CMD_CARD_TOGGLE_PIN: usize = 3003;
const CMD_CARD_STRIP_URL: usize = 3004;
const CMD_CARD_DELETE: usize = 3005;

/// Computes `(x, y, width, height)` for 4-edge docking honoring `PanelFrameMode` and `ShelfDensity`.
pub fn compute_dock_rect(
    screen_w: i32,
    screen_h: i32,
    edge: PanelEdge,
    frame_mode: PanelFrameMode,
    density: ShelfDensity,
) -> (i32, i32, i32, i32) {
    let margin = frame_mode.margin() as i32;
    if edge.is_horizontal() {
        let w = (screen_w - 2 * margin).max(320);
        let h = (density.horizontal_panel_height() as i32).min((screen_h - 2 * margin).max(200));
        let x = margin;
        let y = match edge {
            PanelEdge::Top => margin,
            PanelEdge::Bottom => (screen_h - h - margin).max(0),
            _ => margin,
        };
        (x, y, w, h)
    } else {
        let w = (density.vertical_panel_width() as i32).min((screen_w - 2 * margin).max(280));
        let h = (screen_h - 2 * margin).max(320);
        let x = match edge {
            PanelEdge::Left => margin,
            PanelEdge::Right => (screen_w - w - margin).max(0),
            _ => margin,
        };
        let y = margin;
        (x, y, w, h)
    }
}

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
    pub settings_host: SettingsWindowHost,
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
    /// Creates the hidden non-activating panel window with 4-edge docking geometry
    /// and its native Win32 `EDIT` search child control.
    pub fn create(
        controller: Arc<Mutex<AppController>>,
        clipboard: Arc<dyn ClipboardBackend>,
    ) -> Result<Self, String> {
        let renderer = PanelRenderer::new()?;
        let (edge, frame_mode, density) = controller
            .lock()
            .map(|c| {
                (
                    c.settings.panel_edge,
                    c.settings.frame_mode,
                    c.settings.density,
                )
            })
            .unwrap_or_default();

        let mut context = Box::new(PanelContext {
            controller,
            clipboard,
            renderer: Mutex::new(renderer),
            settings_host: SettingsWindowHost::new(),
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
            let (x, y, w, h) = compute_dock_rect(screen_w, screen_h, edge, frame_mode, density);

            let hwnd = CreateWindowExW(
                WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                class_name,
                w!("GlazeClip"),
                WS_POPUP,
                x,
                y,
                w,
                h,
                None,
                None,
                hinstance,
                Some((&mut *context as *mut PanelContext).cast()),
            )
            .map_err(|e| format!("CreateWindowExW(panel) failed: {e}"))?;

            // Create native Win32 EDIT search box (initially hidden until search_expanded).
            let search_top = PanelRenderer::chrome_height_for_edge(edge) as i32;
            let edit_hwnd = CreateWindowExW(
                Default::default(),
                w!("EDIT"),
                w!(""),
                WS_CHILD
                    | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(ES_AUTOHSCROLL as u32),
                STRIP_PADDING_X as i32,
                search_top,
                (w - 2 * STRIP_PADDING_X as i32).max(120),
                26,
                hwnd,
                HMENU(SEARCH_EDIT_ID as *mut c_void),
                hinstance,
                None,
            )
            .map_err(|e| format!("CreateWindowExW(EDIT) failed: {e}"))?;

            if let Ok(mut guard) = context.search_edit.lock() {
                *guard = Some(edit_hwnd);
            }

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

    /// Recomputes and applies the 4-edge docked window frame and DWM backdrop.
    pub fn apply_dock_layout(&self) {
        unsafe {
            apply_dock_layout_hwnd(self.hwnd, &self.context);
        }
    }

    /// Opens the native Win32 + Direct2D Settings window (`760x520`).
    pub fn open_settings(&self) {
        let system_dark = self.context.system_dark.load(Ordering::Relaxed);
        let _ = self.context.settings_host.open(
            Arc::clone(&self.context.controller),
            self.hwnd,
            system_dark,
        );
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
        self.apply_dock_layout();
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

    /// Hides the panel.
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
                    let _ = ShowWindow(edit_hwnd, SW_SHOW);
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

unsafe fn apply_dock_layout_hwnd(hwnd: HWND, ctx: &PanelContext) {
    let system_dark = ctx.system_dark.load(Ordering::Relaxed);
    let (edge, frame_mode, density, search_expanded, is_light, uses_vibrancy) = ctx
        .controller
        .lock()
        .map(|c| {
            let pal = c.palette(system_dark);
            (
                c.settings.panel_edge,
                c.settings.frame_mode,
                c.settings.density,
                c.search_expanded,
                pal.is_light,
                pal.uses_vibrancy,
            )
        })
        .unwrap_or((
            PanelEdge::Bottom,
            PanelFrameMode::FloatingDeck,
            ShelfDensity::Comfortable,
            false,
            false,
            true,
        ));

    let screen_w = GetSystemMetrics(SM_CXSCREEN);
    let screen_h = GetSystemMetrics(SM_CYSCREEN);
    let (x, y, w, h) = compute_dock_rect(screen_w, screen_h, edge, frame_mode, density);
    let _ = SetWindowPos(
        hwnd,
        HWND(-1isize as *mut c_void),
        x,
        y,
        w,
        h,
        SWP_NOACTIVATE,
    );

    if let Ok(guard) = ctx.search_edit.lock() {
        if let Some(edit) = *guard {
            let top = PanelRenderer::chrome_height_for_edge(edge) as i32;
            let _ = SetWindowPos(
                edit,
                None,
                STRIP_PADDING_X as i32,
                top,
                (w - 2 * STRIP_PADDING_X as i32).max(120),
                26,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            let _ = ShowWindow(edit, if search_expanded { SW_SHOW } else { SW_HIDE });
        }
    }

    let acrylic_ok = apply_dwm_glass(hwnd, !is_light, !uses_vibrancy);
    ctx.dwm_acrylic_active.store(acrylic_ok, Ordering::Relaxed);
    let _ = InvalidateRect(hwnd, None, false);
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

unsafe fn show_card_context_menu(hwnd: HWND, client_x: i32, client_y: i32, ctx: &PanelContext) {
    let Ok(menu) = CreatePopupMenu() else {
        return;
    };

    let (is_pinned, is_link) = ctx
        .controller
        .lock()
        .ok()
        .and_then(|c| {
            c.selected_clip()
                .map(|s| (s.clip.pinned, s.clip.kind == ClipKind::Link))
        })
        .unwrap_or((false, false));

    let _ = AppendMenuW(menu, MF_STRING, CMD_CARD_PASTE, w!("Paste\tEnter"));
    let _ = AppendMenuW(
        menu,
        MF_STRING,
        CMD_CARD_PASTE_PLAIN,
        w!("Paste Plain Text\tShift+Enter"),
    );
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
    let _ = AppendMenuW(
        menu,
        MF_STRING,
        CMD_CARD_TOGGLE_PIN,
        if is_pinned { w!("Unpin") } else { w!("Pin") },
    );
    let _ = AppendMenuW(
        menu,
        if is_link {
            MF_STRING
        } else {
            MF_STRING | MF_GRAYED
        },
        CMD_CARD_STRIP_URL,
        w!("Strip URL\tCtrl+U"),
    );
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
    let _ = AppendMenuW(menu, MF_STRING, CMD_CARD_DELETE, w!("Delete\tDel"));

    let mut pt = POINT {
        x: client_x,
        y: client_y,
    };
    let _ = ClientToScreen(hwnd, &mut pt);
    let _ = TrackPopupMenu(
        menu,
        TPM_LEFTALIGN | TPM_TOPALIGN,
        pt.x,
        pt.y,
        0,
        hwnd,
        None,
    );
    let _ = DestroyMenu(menu);
}

unsafe fn perform_paste(hwnd: HWND, ctx: &PanelContext, shift_held: bool) {
    let should_hide = if let Ok(mut ctrl) = ctx.controller.lock() {
        let _ = ctrl.paste_selected(shift_held, ctx.clipboard.as_ref());
        ctrl.should_hide_after_paste()
    } else {
        true
    };
    if should_hide {
        let _ = ShowWindow(hwnd, SW_HIDE);
    }
    let prev = ctx.prev_foreground.lock().ok().and_then(|g| *g);
    restore_and_send_ctrl_v(prev);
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
        WM_GLAZE_SETTINGS_CHANGED => {
            apply_dock_layout_hwnd(hwnd, ctx);
            LRESULT(0)
        }
        WM_ACTIVATE => {
            // Auto-hide on outside click unless panel_pinned is true.
            if (wparam.0 & 0xFFFF) as u32 == WA_INACTIVE {
                let should_hide = ctx
                    .controller
                    .lock()
                    .map(|mut c| {
                        if !c.settings.panel_pinned && c.panel_visible {
                            c.panel_visible = false;
                            true
                        } else {
                            false
                        }
                    })
                    .unwrap_or(false);
                if should_hide {
                    let _ = ShowWindow(hwnd, SW_HIDE);
                }
            }
            LRESULT(0)
        }
        WM_SIZE => {
            let width = (lparam.0 & 0xFFFF) as i32;
            let edge = ctx
                .controller
                .lock()
                .map(|c| c.settings.panel_edge)
                .unwrap_or_default();
            if let Ok(guard) = ctx.search_edit.lock() {
                if let Some(edit) = *guard {
                    let top = PanelRenderer::chrome_height_for_edge(edge) as i32;
                    let _ = SetWindowPos(
                        edit,
                        None,
                        STRIP_PADDING_X as i32,
                        top,
                        (width - 2 * STRIP_PADDING_X as i32).max(120),
                        26,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
            }
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;

            let chrome_hit = ctx
                .renderer
                .lock()
                .ok()
                .and_then(|r| r.hit_test_chrome(x, y));
            if let Some(action) = chrome_hit {
                match action {
                    ChromeAction::SelectTab(tab) => {
                        if let Ok(mut ctrl) = ctx.controller.lock() {
                            let _ = ctrl.set_tab(tab);
                        }
                    }
                    ChromeAction::NewPinboard => {
                        if let Ok(mut ctrl) = ctx.controller.lock() {
                            let _ = ctrl.create_quick_pinboard();
                        }
                    }
                    ChromeAction::ToggleSearch => {
                        let expanded = if let Ok(mut ctrl) = ctx.controller.lock() {
                            ctrl.search_expanded = !ctrl.search_expanded;
                            ctrl.search_expanded
                        } else {
                            false
                        };
                        if let Ok(guard) = ctx.search_edit.lock() {
                            if let Some(edit) = *guard {
                                let _ = ShowWindow(edit, if expanded { SW_SHOW } else { SW_HIDE });
                                if expanded {
                                    let _ = SetFocus(edit);
                                }
                            }
                        }
                    }
                    ChromeAction::CycleFilter => {
                        if let Ok(mut ctrl) = ctx.controller.lock() {
                            ctrl.cycle_kind_filter();
                        }
                    }
                    ChromeAction::TogglePinned => {
                        if let Ok(mut ctrl) = ctx.controller.lock() {
                            let pinned = ctrl.toggle_panel_pinned();
                            ctrl.toast_message = Some(if pinned {
                                "Panel pinned (stays open on paste)".to_string()
                            } else {
                                "Panel unpinned".to_string()
                            });
                        }
                    }
                    ChromeAction::CycleDockEdge => {
                        if let Ok(mut ctrl) = ctx.controller.lock() {
                            let next = ctrl.cycle_panel_edge();
                            ctrl.toast_message = Some(format!("Docked: {}", next.display_name()));
                        }
                        apply_dock_layout_hwnd(hwnd, ctx);
                    }
                    ChromeAction::OpenSettings => {
                        let _ = ctx.settings_host.open(
                            Arc::clone(&ctx.controller),
                            hwnd,
                            ctx.system_dark.load(Ordering::Relaxed),
                        );
                    }
                }
                let _ = InvalidateRect(hwnd, None, false);
                return LRESULT(0);
            }

            let card_hit = ctx.renderer.lock().ok().and_then(|r| r.hit_test_card(x, y));
            if let Some(idx) = card_hit {
                if let Ok(mut ctrl) = ctx.controller.lock() {
                    if idx < ctrl.visible_clips.len() {
                        ctrl.selected_index = idx;
                    }
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            let x = (lparam.0 & 0xFFFF) as i16;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16;
            let card_hit = ctx
                .renderer
                .lock()
                .ok()
                .and_then(|r| r.hit_test_card(f32::from(x), f32::from(y)));
            if let Some(idx) = card_hit {
                if let Ok(mut ctrl) = ctx.controller.lock() {
                    if idx < ctrl.visible_clips.len() {
                        ctrl.selected_index = idx;
                    }
                }
                let _ = InvalidateRect(hwnd, None, false);
                show_card_context_menu(hwnd, i32::from(x), i32::from(y), ctx);
            }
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
            } else {
                match control_id {
                    CMD_CARD_PASTE => {
                        perform_paste(hwnd, ctx, false);
                        return LRESULT(0);
                    }
                    CMD_CARD_PASTE_PLAIN => {
                        perform_paste(hwnd, ctx, true);
                        return LRESULT(0);
                    }
                    CMD_CARD_TOGGLE_PIN => {
                        if let Ok(mut ctrl) = ctx.controller.lock() {
                            let _ = ctrl.toggle_pin();
                        }
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                    CMD_CARD_STRIP_URL => {
                        if let Ok(mut ctrl) = ctx.controller.lock() {
                            let _ = ctrl.strip_selected_url();
                        }
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                    CMD_CARD_DELETE => {
                        if let Ok(mut ctrl) = ctx.controller.lock() {
                            let _ = ctrl.delete_selected();
                        }
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                    _ => {}
                }
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u16;
            let ctrl_down = (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0;
            let shift_down = (GetKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0;

            if ctrl_down && vk == VK_OEM_COMMA.0 {
                let _ = ctx.settings_host.open(
                    Arc::clone(&ctx.controller),
                    hwnd,
                    ctx.system_dark.load(Ordering::Relaxed),
                );
                return LRESULT(0);
            }

            if ctrl_down && vk == b'F' as u16 {
                if let Ok(mut ctrl) = ctx.controller.lock() {
                    ctrl.search_expanded = true;
                }
                if let Ok(guard) = ctx.search_edit.lock() {
                    if let Some(edit) = *guard {
                        let _ = ShowWindow(edit, SW_SHOW);
                        let _ = SetFocus(edit);
                    }
                }
                let _ = InvalidateRect(hwnd, None, false);
                return LRESULT(0);
            }

            if vk == VK_RETURN.0 {
                perform_paste(hwnd, ctx, shift_down);
                return LRESULT(0);
            }

            if let Ok(mut ctrl) = ctx.controller.lock() {
                if vk == VK_LEFT.0 || vk == VK_UP.0 {
                    ctrl.select_prev();
                } else if vk == VK_RIGHT.0 || vk == VK_DOWN.0 {
                    ctrl.select_next();
                } else if vk == VK_SPACE.0 {
                    ctrl.toggle_quick_look();
                } else if vk == VK_ESCAPE.0 {
                    let was_search_expanded = ctrl.search_expanded;
                    let _ = ctrl.handle_escape();
                    if was_search_expanded && !ctrl.search_expanded {
                        if let Ok(guard) = ctx.search_edit.lock() {
                            if let Some(edit) = *guard {
                                let _ = ShowWindow(edit, SW_HIDE);
                            }
                        }
                    }
                    if !ctrl.panel_visible {
                        let _ = ShowWindow(hwnd, SW_HIDE);
                    }
                } else if vk == VK_DELETE.0 || vk == VK_BACK.0 {
                    let _ = ctrl.delete_selected();
                } else if ctrl_down && vk == b'P' as u16 {
                    let pinned = ctrl.toggle_panel_pinned();
                    ctrl.toast_message = Some(if pinned {
                        "Panel pinned (stays open on paste)".to_string()
                    } else {
                        "Panel unpinned".to_string()
                    });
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
