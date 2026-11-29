//! Non-activating topmost GlazeClip v0.3 panel window with 4-Edge Flush Docking vs
//! Floating Pill geometry, Windows 11 DWM Transient Acrylic & directional corner control,
//! Direct2D Smoked Glass fallback, native Win32 EDIT search control, PastePal 1:1 keyboard
//! shortcuts, dual-trigger card action menu (Gear + Right-Click), and parked Condvar frame clock.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

use glaze_clipboard::ClipboardBackend;
use glaze_core::theme::{
    CornerMask, GlazeTheme, PanelEdge, PanelFrameMode, ShelfDensity, ThemePalette,
};
use glaze_core::transform::TextTransform;
use windows::core::{w, HSTRING};
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DWMWA_WINDOW_CORNER_PREFERENCE,
};
use windows::Win32::Graphics::Gdi::{ClientToScreen, InvalidateRect, ValidateRect};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, SendInput, SetFocus, TrackMouseEvent, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT,
    KEYEVENTF_KEYUP, TME_LEAVE, TRACKMOUSEEVENT, VK_BACK, VK_CONTROL, VK_DELETE, VK_DOWN,
    VK_ESCAPE, VK_HOME, VK_LEFT, VK_OEM_4, VK_OEM_6, VK_OEM_COMMA, VK_RETURN, VK_RIGHT, VK_SHIFT,
    VK_SPACE, VK_TAB, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    GetClientRect, GetForegroundWindow, GetSystemMetrics, GetWindowLongPtrW, GetWindowTextLengthW,
    GetWindowTextW, PostMessageW, RegisterClassW, SetForegroundWindow, SetWindowLongPtrW,
    SetWindowPos, ShowWindow, TrackPopupMenu, CS_DBLCLKS, EN_CHANGE, ES_AUTOHSCROLL, HMENU,
    MF_GRAYED, MF_POPUP, MF_SEPARATOR, MF_STRING, SM_CXSCREEN, SM_CYSCREEN, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SW_HIDE, SW_SHOW, SW_SHOWNOACTIVATE, TPM_LEFTALIGN,
    TPM_TOPALIGN, WA_INACTIVE, WM_ACTIVATE, WM_APP, WM_COMMAND, WM_DESTROY, WM_KEYDOWN,
    WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WM_RBUTTONUP, WM_SIZE,
    WNDCLASSW, WS_CHILD, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

/// Win32 `WM_MOUSELEAVE` message constant (`0x02A3`, triggered by `TrackMouseEvent(TME_LEAVE)`).
const WM_MOUSELEAVE: u32 = 0x02A3;

use crate::controller::{ActiveTab, AppController};
use crate::win::render::{ChromeAction, PanelRenderer, STRIP_PADDING_X};
use crate::win::settings_window::SettingsWindowHost;

/// DWM System Backdrop value for Transient Acrylic (`DWMSBT_TRANSIENTWINDOW = 3`).
const DWMSBT_TRANSIENTWINDOW: u32 = 3;

/// DWM Window Corner Preference values (`DWMWCP_DONOTROUND = 1`, `DWMWCP_ROUND = 2`).
const DWMWCP_DONOTROUND: u32 = 1;
const DWMWCP_ROUND: u32 = 2;

/// Custom message posted by the parked frame clock to request a repaint.
pub const WM_GLAZE_FRAME_TICK: u32 = WM_APP + 42;

/// Custom message posted when Settings change (theme, edge, frame mode, density, pin).
pub const WM_GLAZE_SETTINGS_CHANGED: u32 = WM_APP + 43;

/// Control ID for the native Win32 `EDIT` search input.
const SEARCH_EDIT_ID: usize = 1001;

/// PastePal-style card context menu command IDs.
const CMD_CARD_COPY: usize = 3001;
const CMD_CARD_COPY_PLAIN: usize = 3002;
const CMD_CARD_PASTE: usize = 3003;
const CMD_CARD_PASTE_PLAIN: usize = 3004;
const CMD_CARD_VIEW: usize = 3005;
const CMD_CARD_TOGGLE_PIN: usize = 3006;
const CMD_CARD_TRANSFORM_STRIP_URL: usize = 3007;
const CMD_CARD_TRANSFORM_TRIM: usize = 3008;
const CMD_CARD_TRANSFORM_UPPER: usize = 3009;
const CMD_CARD_TRANSFORM_LOWER: usize = 3010;
const CMD_CARD_SAVE_VAULT: usize = 3011;
const CMD_CARD_DELETE: usize = 3012;
const CMD_CARD_NEW_PINBOARD_AND_ADD: usize = 3013;
const CMD_CARD_ADD_COLLECTION_BASE: usize = 3100;
const CMD_CARD_ADD_COLLECTION_MAX: usize = 3164;

/// Computes `(x, y, width, height)` for 4-edge docking honoring `GlazeTheme`,
/// `PanelFrameMode`, and `ShelfDensity`.
///
/// - Flush-docked themes (`Glass` etc. + `FlushDocked`): `dock_margin = 0` flush to monitor edge.
/// - Floating `GlazeTheme::Pill` or `PanelFrameMode::FloatingDeck`: `12px` inset on all sides.
pub fn compute_dock_rect(
    screen_w: i32,
    screen_h: i32,
    theme: GlazeTheme,
    edge: PanelEdge,
    frame_mode: PanelFrameMode,
    density: ShelfDensity,
) -> (i32, i32, i32, i32) {
    let (dock_margin, _, _) = ThemePalette::resolve_geometry(theme, edge, frame_mode);
    let margin = dock_margin as i32;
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
    pub context_menu_clip_index: Mutex<Option<usize>>,
    pub context_menu_collections: Mutex<Vec<String>>,
    pub mouse_tracking: AtomicBool,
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
        let (theme, edge, frame_mode, density) = controller
            .lock()
            .map(|c| {
                (
                    c.settings.theme,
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
            context_menu_clip_index: Mutex::new(None),
            context_menu_collections: Mutex::new(Vec::new()),
            mouse_tracking: AtomicBool::new(false),
            dwm_acrylic_active: AtomicBool::new(false),
            system_dark: AtomicBool::new(true),
        });

        unsafe {
            let hinstance =
                GetModuleHandleW(None).map_err(|e| format!("GetModuleHandleW failed: {e}"))?;
            let class_name = w!("GlazeClipPanelClass");

            let wc = WNDCLASSW {
                style: CS_DBLCLKS,
                lpfnWndProc: Some(panel_wnd_proc),
                hInstance: hinstance.into(),
                lpszClassName: class_name,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);

            let screen_w = GetSystemMetrics(SM_CXSCREEN);
            let screen_h = GetSystemMetrics(SM_CYSCREEN);
            let (x, y, w, h) =
                compute_dock_rect(screen_w, screen_h, theme, edge, frame_mode, density);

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

            let (_, _, corner_mask) = ThemePalette::resolve_geometry(theme, edge, frame_mode);
            apply_dwm_corner_preference(hwnd, corner_mask == CornerMask::all());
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

    /// Opens the native Win32 + Direct2D `Advanced settings` window (`840x580`).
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
    let (theme, edge, frame_mode, density, search_expanded, is_light, uses_vibrancy, corner_mask) =
        ctx.controller
            .lock()
            .map(|c| {
                let pal = c.palette(system_dark);
                (
                    c.settings.theme,
                    c.settings.panel_edge,
                    c.settings.frame_mode,
                    c.settings.density,
                    c.search_expanded,
                    pal.is_light,
                    pal.uses_vibrancy,
                    pal.corner_mask,
                )
            })
            .unwrap_or((
                GlazeTheme::LiquidGlaze,
                PanelEdge::Bottom,
                PanelFrameMode::FlushDocked,
                ShelfDensity::Comfortable,
                false,
                false,
                true,
                PanelEdge::Bottom.docked_corners(),
            ));

    let screen_w = GetSystemMetrics(SM_CXSCREEN);
    let screen_h = GetSystemMetrics(SM_CYSCREEN);
    let (x, y, w, h) = compute_dock_rect(screen_w, screen_h, theme, edge, frame_mode, density);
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

    apply_dwm_corner_preference(hwnd, corner_mask == CornerMask::all());
    let acrylic_ok = apply_dwm_glass(hwnd, !is_light, !uses_vibrancy);
    ctx.dwm_acrylic_active.store(acrylic_ok, Ordering::Relaxed);
    let _ = InvalidateRect(hwnd, None, false);
}

/// Applies Windows 11 DWM corner preference: all-rounded (`DWMWCP_ROUND`) for floating Pill
/// or `DWMWCP_DONOTROUND` for flush-docked panels (where Direct2D draws directional rounding
/// only on screen-facing inner corners).
pub fn apply_dwm_corner_preference(hwnd: HWND, all_corners_rounded: bool) {
    unsafe {
        let pref: u32 = if all_corners_rounded {
            DWMWCP_ROUND
        } else {
            DWMWCP_DONOTROUND
        };
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&pref as *const u32).cast(),
            std::mem::size_of::<u32>() as u32,
        );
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

unsafe fn show_card_context_menu(
    hwnd: HWND,
    client_x: i32,
    client_y: i32,
    clip_idx: usize,
    ctx: &PanelContext,
) {
    let Ok(menu) = CreatePopupMenu() else {
        return;
    };

    let (is_pinned, has_text, collections) = ctx
        .controller
        .lock()
        .ok()
        .map(|c| {
            let clip_info = c
                .visible_clips
                .get(clip_idx)
                .map(|s| (s.clip.pinned, s.clip.text_content.is_some()))
                .unwrap_or((false, false));
            let cols: Vec<(String, String)> = c
                .collections
                .iter()
                .take(CMD_CARD_ADD_COLLECTION_MAX - CMD_CARD_ADD_COLLECTION_BASE)
                .map(|col| (col.collection.id.clone(), col.collection.name.clone()))
                .collect();
            (clip_info.0, clip_info.1, cols)
        })
        .unwrap_or((false, false, Vec::new()));

    if let Ok(mut slot) = ctx.context_menu_clip_index.lock() {
        *slot = Some(clip_idx);
    }
    if let Ok(mut col_ids) = ctx.context_menu_collections.lock() {
        *col_ids = collections.iter().map(|(id, _)| id.clone()).collect();
    }

    let _ = AppendMenuW(menu, MF_STRING, CMD_CARD_COPY, w!("Copy\tCtrl+C"));
    let _ = AppendMenuW(
        menu,
        MF_STRING,
        CMD_CARD_COPY_PLAIN,
        w!("Copy as Plain Text\tCtrl+Shift+C"),
    );
    let _ = AppendMenuW(menu, MF_STRING, CMD_CARD_PASTE, w!("Paste\tEnter"));
    let _ = AppendMenuW(
        menu,
        MF_STRING,
        CMD_CARD_PASTE_PLAIN,
        w!("Paste as Plain Text\tShift+Enter"),
    );
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);

    // Add to collection submenu
    if let Ok(col_menu) = CreatePopupMenu() {
        for (i, (_, name)) in collections.iter().enumerate() {
            let wide_name = HSTRING::from(name.as_str());
            let _ = AppendMenuW(
                col_menu,
                MF_STRING,
                CMD_CARD_ADD_COLLECTION_BASE + i,
                &wide_name,
            );
        }
        if !collections.is_empty() {
            let _ = AppendMenuW(col_menu, MF_SEPARATOR, 0, None);
        }
        let _ = AppendMenuW(
            col_menu,
            MF_STRING,
            CMD_CARD_NEW_PINBOARD_AND_ADD,
            w!("New Pinboard..."),
        );
        let _ = AppendMenuW(menu, MF_POPUP, col_menu.0 as usize, w!("Add to collection"));
    }

    let _ = AppendMenuW(menu, MF_STRING, CMD_CARD_VIEW, w!("View\tSpace"));
    let _ = AppendMenuW(
        menu,
        MF_STRING,
        CMD_CARD_TOGGLE_PIN,
        if is_pinned {
            w!("Unpin\tCtrl+L")
        } else {
            w!("Pin/Lock\tCtrl+L")
        },
    );

    // Transform submenu
    if let Ok(transform_menu) = CreatePopupMenu() {
        let flags = if has_text {
            MF_STRING
        } else {
            MF_STRING | MF_GRAYED
        };
        let _ = AppendMenuW(
            transform_menu,
            flags,
            CMD_CARD_TRANSFORM_STRIP_URL,
            w!("Strip Tracking URL"),
        );
        let _ = AppendMenuW(
            transform_menu,
            flags,
            CMD_CARD_TRANSFORM_TRIM,
            w!("Trim Whitespace"),
        );
        let _ = AppendMenuW(
            transform_menu,
            flags,
            CMD_CARD_TRANSFORM_UPPER,
            w!("UPPERCASE"),
        );
        let _ = AppendMenuW(
            transform_menu,
            flags,
            CMD_CARD_TRANSFORM_LOWER,
            w!("lowercase"),
        );
        let _ = AppendMenuW(menu, MF_POPUP, transform_menu.0 as usize, w!("Transform"));
    }

    let _ = AppendMenuW(
        menu,
        if has_text {
            MF_STRING
        } else {
            MF_STRING | MF_GRAYED
        },
        CMD_CARD_SAVE_VAULT,
        w!("Save to Vault"),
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

/// Pastes clip at `slot` immediately via `AppController::paste_clip_by_index`,
/// hiding the panel (when unpinned) and restoring foreground focus before the
/// backend synthesizes `Ctrl+V`.
unsafe fn perform_paste_index(hwnd: HWND, ctx: &PanelContext, slot: usize, shift_held: bool) {
    let (can_paste, should_hide) = ctx
        .controller
        .lock()
        .map(|c| {
            (
                c.active_tab != ActiveTab::Vault && slot < c.visible_clips.len(),
                c.should_hide_after_paste(),
            )
        })
        .unwrap_or((false, true));

    if !can_paste {
        return;
    }

    if should_hide {
        let _ = ShowWindow(hwnd, SW_HIDE);
    }
    if let Some(prev) = ctx.prev_foreground.lock().ok().and_then(|g| *g) {
        if !prev.0.is_null() {
            let _ = SetForegroundWindow(prev);
        }
    }

    if let Ok(mut ctrl) = ctx.controller.lock() {
        let _ = ctrl.paste_clip_by_index(slot, shift_held, ctx.clipboard.as_ref());
    }
    let _ = InvalidateRect(hwnd, None, false);
}

unsafe fn perform_paste(hwnd: HWND, ctx: &PanelContext, shift_held: bool) {
    let idx = ctx.controller.lock().map(|c| c.selected_index).unwrap_or(0);
    perform_paste_index(hwnd, ctx, idx, shift_held);
}

unsafe fn expand_and_focus_search(hwnd: HWND, ctx: &PanelContext) {
    if let Ok(mut ctrl) = ctx.controller.lock() {
        ctrl.search_expanded = true;
    }
    apply_dock_layout_hwnd(hwnd, ctx);
    if let Ok(guard) = ctx.search_edit.lock() {
        if let Some(edit) = *guard {
            let _ = ShowWindow(edit, SW_SHOW);
            let _ = SetFocus(edit);
        }
    }
    let _ = InvalidateRect(hwnd, None, false);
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
        WM_MOUSEMOVE => {
            if !ctx.mouse_tracking.swap(true, Ordering::Relaxed) {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                let _ = TrackMouseEvent(&mut tme);
            }
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            let needs_repaint = ctx
                .renderer
                .lock()
                .map(|mut r| r.set_hover_pos(Some((x, y))))
                .unwrap_or(false);
            if needs_repaint {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            ctx.mouse_tracking.store(false, Ordering::Relaxed);
            let needs_repaint = ctx
                .renderer
                .lock()
                .map(|mut r| r.set_hover_pos(None))
                .unwrap_or(false);
            if needs_repaint {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let wheel_delta = ((wparam.0 >> 16) & 0xFFFF) as i16;
            let edge = ctx
                .controller
                .lock()
                .map(|c| c.settings.panel_edge)
                .unwrap_or_default();
            let scroll_delta = -(f32::from(wheel_delta) / 120.0) * 96.0;
            if let Ok(mut renderer) = ctx.renderer.lock() {
                renderer.scroll_by(edge, scroll_delta);
            }
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_LBUTTONDBLCLK => {
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            let shift_down = (GetKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0;
            let card_hit = ctx.renderer.lock().ok().and_then(|r| r.hit_test_card(x, y));
            if let Some(idx) = card_hit {
                perform_paste_index(hwnd, ctx, idx, shift_down);
            }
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
                        if let Ok(mut renderer) = ctx.renderer.lock() {
                            renderer.reset_scroll();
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
                        apply_dock_layout_hwnd(hwnd, ctx);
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
                    ChromeAction::ToggleFrameMode => {
                        if let Ok(mut ctrl) = ctx.controller.lock() {
                            let next_mode = match ctrl.settings.frame_mode {
                                PanelFrameMode::FlushDocked => PanelFrameMode::FloatingDeck,
                                PanelFrameMode::FloatingDeck => PanelFrameMode::FlushDocked,
                            };
                            if ctrl.settings.theme == GlazeTheme::Pill
                                && next_mode == PanelFrameMode::FlushDocked
                            {
                                ctrl.set_theme(GlazeTheme::LiquidGlaze);
                            } else {
                                ctrl.set_frame_mode(next_mode);
                            }
                            ctrl.toast_message = Some(format!(
                                "Frame: {}",
                                ctrl.settings.frame_mode.display_name()
                            ));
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

            // Bottom-right GlazeIcon::Gear trigger on selected/hovered card opens PastePal menu.
            let gear_hit = ctx
                .renderer
                .lock()
                .ok()
                .and_then(|r| r.hit_test_card_gear(x, y));
            if let Some(idx) = gear_hit {
                if let Ok(mut ctrl) = ctx.controller.lock() {
                    if idx < ctrl.visible_clips.len() {
                        ctrl.selected_index = idx;
                    }
                }
                let _ = InvalidateRect(hwnd, None, false);
                show_card_context_menu(hwnd, x as i32, y as i32, idx, ctx);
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
                show_card_context_menu(hwnd, i32::from(x), i32::from(y), idx, ctx);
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
                        if let Ok(mut renderer) = ctx.renderer.lock() {
                            renderer.reset_scroll();
                        }
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
            } else {
                let target_idx = ctx
                    .context_menu_clip_index
                    .lock()
                    .ok()
                    .and_then(|g| *g)
                    .unwrap_or_else(|| {
                        ctx.controller.lock().map(|c| c.selected_index).unwrap_or(0)
                    });

                if (CMD_CARD_ADD_COLLECTION_BASE..CMD_CARD_ADD_COLLECTION_MAX).contains(&control_id)
                {
                    let col_offset = control_id - CMD_CARD_ADD_COLLECTION_BASE;
                    let col_id = ctx
                        .context_menu_collections
                        .lock()
                        .ok()
                        .and_then(|cols| cols.get(col_offset).cloned());
                    if let Some(id) = col_id {
                        if let Ok(mut ctrl) = ctx.controller.lock() {
                            let _ = ctrl.add_clip_by_index_to_collection(target_idx, &id);
                        }
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                    return LRESULT(0);
                }

                match control_id {
                    CMD_CARD_COPY => {
                        if let Ok(mut ctrl) = ctx.controller.lock() {
                            let _ =
                                ctrl.copy_clip_by_index(target_idx, false, ctx.clipboard.as_ref());
                        }
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                    CMD_CARD_COPY_PLAIN => {
                        if let Ok(mut ctrl) = ctx.controller.lock() {
                            let _ =
                                ctrl.copy_clip_by_index(target_idx, true, ctx.clipboard.as_ref());
                        }
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                    CMD_CARD_PASTE => {
                        perform_paste_index(hwnd, ctx, target_idx, false);
                        return LRESULT(0);
                    }
                    CMD_CARD_PASTE_PLAIN => {
                        perform_paste_index(hwnd, ctx, target_idx, true);
                        return LRESULT(0);
                    }
                    CMD_CARD_NEW_PINBOARD_AND_ADD => {
                        if let Ok(mut ctrl) = ctx.controller.lock() {
                            if let Ok(col_id) = ctrl.create_quick_pinboard() {
                                let _ = ctrl.add_clip_by_index_to_collection(target_idx, &col_id);
                            }
                        }
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                    CMD_CARD_VIEW => {
                        if let Ok(mut ctrl) = ctx.controller.lock() {
                            if target_idx < ctrl.visible_clips.len() {
                                ctrl.selected_index = target_idx;
                                ctrl.quick_look_open = true;
                            }
                        }
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                    CMD_CARD_TOGGLE_PIN => {
                        if let Ok(mut ctrl) = ctx.controller.lock() {
                            let _ = ctrl.toggle_pin_by_index(target_idx);
                        }
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                    CMD_CARD_TRANSFORM_STRIP_URL => {
                        if let Ok(mut ctrl) = ctx.controller.lock() {
                            let _ = ctrl.apply_transform_by_index(
                                target_idx,
                                TextTransform::StripTrackingUrl,
                                ctx.clipboard.as_ref(),
                            );
                        }
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                    CMD_CARD_TRANSFORM_TRIM => {
                        if let Ok(mut ctrl) = ctx.controller.lock() {
                            let _ = ctrl.apply_transform_by_index(
                                target_idx,
                                TextTransform::TrimWhitespace,
                                ctx.clipboard.as_ref(),
                            );
                        }
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                    CMD_CARD_TRANSFORM_UPPER => {
                        if let Ok(mut ctrl) = ctx.controller.lock() {
                            let _ = ctrl.apply_transform_by_index(
                                target_idx,
                                TextTransform::Uppercase,
                                ctx.clipboard.as_ref(),
                            );
                        }
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                    CMD_CARD_TRANSFORM_LOWER => {
                        if let Ok(mut ctrl) = ctx.controller.lock() {
                            let _ = ctrl.apply_transform_by_index(
                                target_idx,
                                TextTransform::Lowercase,
                                ctx.clipboard.as_ref(),
                            );
                        }
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                    CMD_CARD_SAVE_VAULT => {
                        if let Ok(mut ctrl) = ctx.controller.lock() {
                            let _ = ctrl.save_clip_to_vault(target_idx);
                        }
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                    CMD_CARD_DELETE => {
                        if let Ok(mut ctrl) = ctx.controller.lock() {
                            let _ = ctrl.delete_clip_by_index(target_idx);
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

            // Ctrl+F expands & focuses native Win32 EDIT search box immediately.
            if ctrl_down && vk == b'F' as u16 {
                expand_and_focus_search(hwnd, ctx);
                return LRESULT(0);
            }

            // PastePal 1:1 instant quick-paste: Ctrl+1..Ctrl+9 (Shift inverts plain text).
            if ctrl_down && (b'1' as u16..=b'9' as u16).contains(&vk) {
                let slot = (vk - b'1' as u16) as usize;
                perform_paste_index(hwnd, ctx, slot, shift_down);
                return LRESULT(0);
            }

            // Enter / Shift+Enter pastes selected clip.
            if vk == VK_RETURN.0 {
                perform_paste(hwnd, ctx, shift_down);
                return LRESULT(0);
            }

            // Ctrl+C / Ctrl+Shift+C copies selected clip without closing panel.
            if ctrl_down && vk == b'C' as u16 {
                if let Ok(mut ctrl) = ctx.controller.lock() {
                    let idx = ctrl.selected_index;
                    let _ = ctrl.copy_clip_by_index(idx, shift_down, ctx.clipboard.as_ref());
                }
                let _ = InvalidateRect(hwnd, None, false);
                return LRESULT(0);
            }

            // Tab / Shift+Tab / Ctrl+[ / Ctrl+] cycles tabs.
            if vk == VK_TAB.0 || (ctrl_down && (vk == VK_OEM_4.0 || vk == VK_OEM_6.0)) {
                let go_prev = (vk == VK_TAB.0 && shift_down) || (ctrl_down && vk == VK_OEM_4.0);
                if let Ok(mut ctrl) = ctx.controller.lock() {
                    if go_prev {
                        let _ = ctrl.cycle_tab_prev();
                    } else {
                        let _ = ctrl.cycle_tab_next();
                    }
                }
                if let Ok(mut renderer) = ctx.renderer.lock() {
                    renderer.reset_scroll();
                }
                let _ = InvalidateRect(hwnd, None, false);
                return LRESULT(0);
            }

            if let Ok(mut ctrl) = ctx.controller.lock() {
                if vk == VK_HOME.0 {
                    ctrl.select_first();
                    if let Ok(mut renderer) = ctx.renderer.lock() {
                        renderer.reset_scroll();
                    }
                } else if vk == VK_LEFT.0 || vk == VK_UP.0 {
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
                } else if ctrl_down && vk == b'L' as u16 {
                    if shift_down || ctrl.active_tab == ActiveTab::Vault {
                        ctrl.lock_vault();
                    } else {
                        let _ = ctrl.toggle_pin();
                    }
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
                } else if ctrl_down && vk == b'0' as u16 {
                    let _ = ctrl.select_collection_index(0);
                    if let Ok(mut renderer) = ctx.renderer.lock() {
                        renderer.reset_scroll();
                    }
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
