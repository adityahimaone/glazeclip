//! Non-activating topmost GlazeClip v0.4.1 ("Crystal Media & Zero-Waste Dock") panel window with
//! 4-Edge Flush Docking vs Floating Pill geometry, tight 266px horizontal dock height (ADR-034),
//! Windows 11 DWM Transient Acrylic & directional corner control, on-demand 8ms animation timer
//! (0% idle CPU), bounded rubber-band scrolling, Morphing Search Capsule, dynamic Ctrl+1-Ctrl+9
//! reveal, Inside-Card Prism Glass Pill Stamp celebration (ADR-035), Detail Inspector (`Ctrl+I`),
//! Inline Text Editor (`Ctrl+E`), Sequential Paste Queue (`Ctrl+Shift+Q`), and Pinboard
//! Rename/Color/Reorder context menus.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use glaze_clipboard::ClipboardBackend;
use glaze_core::model::ClipKind;
use glaze_core::theme::{
    CornerMask, GlazeTheme, PanelEdge, PanelFrameMode, ShelfDensity, ThemePalette,
};
use glaze_core::transform::TextTransform;
use glaze_crypto::Argon2Params;
use windows::core::{w, HSTRING};
use windows::Win32::Foundation::{BOOL, COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DWMWA_WINDOW_CORNER_PREFERENCE,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, ClientToScreen, CreateFontW, CreateSolidBrush, DeleteObject, EndPaint,
    GetMonitorInfoW, InvalidateRect, MonitorFromPoint, ScreenToClient, SetBkColor, SetTextColor,
    CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH, FF_SWISS, FW_NORMAL,
    HDC, HFONT, HGDIOBJ, MONITORINFO, MONITOR_DEFAULTTONEAREST, OUT_DEFAULT_PRECIS, PAINTSTRUCT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ, REG_DWORD,
    REG_VALUE_TYPE,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, SendInput, SetFocus, TrackMouseEvent, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT,
    KEYEVENTF_KEYUP, TME_LEAVE, TRACKMOUSEEVENT, VK_BACK, VK_CONTROL, VK_DELETE, VK_DOWN,
    VK_ESCAPE, VK_HOME, VK_LEFT, VK_OEM_4, VK_OEM_6, VK_OEM_COMMA, VK_RETURN, VK_RIGHT, VK_SHIFT,
    VK_SPACE, VK_TAB, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CallWindowProcW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu,
    DestroyWindow, GetClassNameW, GetClientRect, GetCursorPos, GetForegroundWindow, GetParent,
    GetSystemMetrics, GetWindowLongPtrW, GetWindowTextLengthW, GetWindowTextW, IsWindowVisible,
    KillTimer, LoadCursorW, PostMessageW, RegisterClassW, SendMessageW, SetCursor,
    SetForegroundWindow, SetTimer, SetWindowLongPtrW, SetWindowPos, SetWindowTextW, ShowWindow,
    TrackPopupMenu, CS_DBLCLKS, EN_CHANGE, ES_AUTOHSCROLL, ES_AUTOVSCROLL, ES_MULTILINE,
    ES_PASSWORD, ES_WANTRETURN, GWLP_USERDATA, GWLP_WNDPROC, HMENU, HTCLIENT, IDC_ARROW, IDC_HAND,
    MF_GRAYED, MF_POPUP, MF_SEPARATOR, MF_STRING, SM_CXSCREEN, SM_CYSCREEN, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SW_HIDE, SW_SHOW, TPM_LEFTALIGN, TPM_TOPALIGN,
    WA_INACTIVE, WINDOW_STYLE, WM_ACTIVATE, WM_APP, WM_CHAR, WM_COMMAND, WM_CTLCOLOREDIT,
    WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_MOUSEMOVE,
    WM_MOUSEWHEEL, WM_NCCREATE, WM_NULL, WM_PAINT, WM_RBUTTONUP, WM_SETCURSOR, WM_SETFONT,
    WM_SETTINGCHANGE, WM_SIZE, WM_TIMER, WNDCLASSW, WNDPROC, WS_CHILD, WS_CLIPCHILDREN,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, WS_VSCROLL,
};

/// Win32 `WM_MOUSELEAVE` message constant (`0x02A3`, triggered by `TrackMouseEvent(TME_LEAVE)`).
const WM_MOUSELEAVE: u32 = 0x02A3;

use crate::controller::{ActiveTab, AppController};
use crate::win::render::{ChromeAction, PanelRenderer, DOCK_BOTTOM_MARGIN, STRIP_PADDING_X};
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

/// Custom message sent by subclassed child `EDIT` controls when Esc / Enter / Ctrl+Enter is pressed.
const WM_GLAZE_EDIT_ACTION: u32 = WM_APP + 44;
const EDIT_ACTION_SEARCH_ESCAPE: usize = 1;
const EDIT_ACTION_SEARCH_ENTER: usize = 2;
const EDIT_ACTION_INLINE_SAVE: usize = 3;
const EDIT_ACTION_INLINE_CANCEL: usize = 4;
const EDIT_ACTION_RENAME_SAVE: usize = 5;
const EDIT_ACTION_RENAME_CANCEL: usize = 6;
const EDIT_ACTION_SEARCH_COPY: usize = 7;
const EDIT_ACTION_VAULT_UNLOCK: usize = 8;
const EDIT_ACTION_VAULT_CANCEL: usize = 9;

/// On-demand 8ms (~120 Hz) Win32 timer ID for active springs/shimmer/toast (`KillTimer` on settle).
const ANIM_TIMER_ID: usize = 9001;

/// Control IDs for native Win32 `EDIT` child inputs.
const SEARCH_EDIT_ID: usize = 1001;
const INLINE_EDIT_ID: usize = 1002;
const RENAME_EDIT_ID: usize = 1003;
const VAULT_PASS_EDIT_ID: usize = 1004;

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
const CMD_CARD_DETAIL: usize = 3014;
const CMD_CARD_EDIT: usize = 3015;
const CMD_CARD_TOGGLE_QUEUE: usize = 3016;
const CMD_CARD_ADD_COLLECTION_BASE: usize = 3100;
const CMD_CARD_ADD_COLLECTION_MAX: usize = 3164;

/// Chrome bar Pinboard tab context menu command IDs.
const CMD_PINBOARD_RENAME: usize = 3201;
const CMD_PINBOARD_MOVE_LEFT: usize = 3202;
const CMD_PINBOARD_MOVE_RIGHT: usize = 3203;
const CMD_PINBOARD_DELETE: usize = 3204;
const CMD_PINBOARD_COLOR_BASE: usize = 3210;

/// 7 preset Pinboard accent colors (`name`, `hex`).
pub const PINBOARD_COLOR_PRESETS: &[(&str, &str)] = &[
    ("Cyan", "#06B6D4"),
    ("Indigo", "#6366F1"),
    ("Violet", "#8B5CF6"),
    ("Amber", "#F59E0B"),
    ("Emerald", "#10B981"),
    ("Rose", "#F43F5E"),
    ("Coral", "#FB7185"),
];

/// Returns the tightened zero-waste horizontal dock height in DIPs (ADR-034: `266px` default
/// Comfortable height = `46px` chrome + `208px` card + `12px` symmetric bottom margin).
pub const fn horizontal_dock_height(density: ShelfDensity) -> i32 {
    match density {
        ShelfDensity::Compact => 222,
        ShelfDensity::Comfortable => 266,
        ShelfDensity::Spacious => 310,
    }
}

/// Computes `(x, y, width, height)` for 4-edge docking honoring `GlazeTheme`,
/// `PanelFrameMode`, and `ShelfDensity`.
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
        let h = horizontal_dock_height(density).min((screen_h - 2 * margin).max(200));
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
/// `request_frame()` is called (120 Hz active ceiling, `8ms` sleep).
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
                // Cap frame rate at ~120 Hz while active; immediately parks again when idle.
                thread::sleep(Duration::from_millis(8));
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
    pub inline_edit: Mutex<Option<HWND>>,
    pub rename_edit: Mutex<Option<HWND>>,
    pub vault_edit: Mutex<Option<HWND>>,
    pub orig_edit_wndproc: Mutex<Option<isize>>,
    pub edit_font: Mutex<Option<isize>>,
    pub edit_bg_brush: Mutex<Option<(bool, isize)>>,
    pub edit_bg_is_light: AtomicBool,
    pub last_search_rect: Mutex<Option<(i32, i32, i32, i32)>>,
    pub context_menu_clip_index: Mutex<Option<usize>>,
    pub context_menu_collections: Mutex<Vec<String>>,
    pub context_menu_pinboard_id: Mutex<Option<String>>,
    pub menu_open: AtomicBool,
    pub anim_timer_active: AtomicBool,
    pub last_anim_tick: Mutex<Option<Instant>>,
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
    /// and its borderless native Win32 `EDIT` child controls.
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

        let initial_dark = detect_windows_dark_mode();
        let mut context = Box::new(PanelContext {
            controller,
            clipboard,
            renderer: Mutex::new(renderer),
            settings_host: SettingsWindowHost::new(),
            prev_foreground: Mutex::new(None),
            search_edit: Mutex::new(None),
            inline_edit: Mutex::new(None),
            rename_edit: Mutex::new(None),
            vault_edit: Mutex::new(None),
            orig_edit_wndproc: Mutex::new(None),
            edit_font: Mutex::new(None),
            edit_bg_brush: Mutex::new(None),
            edit_bg_is_light: AtomicBool::new(false),
            last_search_rect: Mutex::new(None),
            context_menu_clip_index: Mutex::new(None),
            context_menu_collections: Mutex::new(Vec::new()),
            context_menu_pinboard_id: Mutex::new(None),
            menu_open: AtomicBool::new(false),
            anim_timer_active: AtomicBool::new(false),
            last_anim_tick: Mutex::new(None),
            mouse_tracking: AtomicBool::new(false),
            dwm_acrylic_active: AtomicBool::new(false),
            system_dark: AtomicBool::new(initial_dark),
        });

        unsafe {
            let hinstance =
                GetModuleHandleW(None).map_err(|e| format!("GetModuleHandleW failed: {e}"))?;
            let class_name = w!("GlazeClipPanelClass");

            let wc = WNDCLASSW {
                style: CS_DBLCLKS,
                lpfnWndProc: Some(panel_wnd_proc),
                hInstance: hinstance.into(),
                hIcon: crate::win::tray::load_app_icon(hinstance),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                lpszClassName: class_name,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);

            let work = active_monitor_work_area();
            let (rx, ry, w, h) = compute_dock_rect(
                (work.right - work.left).max(320),
                (work.bottom - work.top).max(240),
                theme,
                edge,
                frame_mode,
                density,
            );
            let x = work.left + rx;
            let y = work.top + ry;

            // Omit WS_EX_NOACTIVATE so keyboard navigation, Ctrl+1..9, Search, Vault input,
            // and WM_ACTIVATE(WA_INACTIVE) click-outside dismiss work natively on Windows.
            // Include WS_CLIPCHILDREN so Direct2D never paints over visible child EDIT controls.
            // Direct Auto-Paste cleanly restores `prev_foreground` before sending Ctrl+V.
            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                class_name,
                w!("GlazeClip"),
                WS_POPUP | WS_CLIPCHILDREN,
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

            let ui_font = create_ui_edit_font(15);
            let font_wp = WPARAM(ui_font.0 as usize);
            if !ui_font.0.is_null() {
                if let Ok(mut slot) = context.edit_font.lock() {
                    *slot = Some(ui_font.0 as isize);
                }
            }

            // 1. Borderless native Win32 EDIT for Morphing Search Capsule
            let edit_hwnd = CreateWindowExW(
                Default::default(),
                w!("EDIT"),
                w!(""),
                WS_CHILD | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
                (w - 220).max(STRIP_PADDING_X as i32),
                12,
                160,
                18,
                hwnd,
                HMENU(SEARCH_EDIT_ID as *mut c_void),
                hinstance,
                None,
            )
            .map_err(|e| format!("CreateWindowExW(search EDIT) failed: {e}"))?;
            if !ui_font.0.is_null() {
                let _ = SendMessageW(edit_hwnd, WM_SETFONT, font_wp, LPARAM(0));
            }
            let orig_proc = SetWindowLongPtrW(
                edit_hwnd,
                GWLP_WNDPROC,
                edit_subclass_proc as *const () as isize,
            );
            if let Ok(mut slot) = context.orig_edit_wndproc.lock() {
                *slot = Some(orig_proc);
            }
            if let Ok(mut guard) = context.search_edit.lock() {
                *guard = Some(edit_hwnd);
            }

            // 2. Multiline native Win32 EDIT for Ctrl+E Inline Text Editor
            let inline_hwnd = CreateWindowExW(
                Default::default(),
                w!("EDIT"),
                w!(""),
                WS_CHILD
                    | WS_VSCROLL
                    | WINDOW_STYLE((ES_MULTILINE | ES_AUTOVSCROLL | ES_WANTRETURN) as u32),
                40,
                60,
                320,
                120,
                hwnd,
                HMENU(INLINE_EDIT_ID as *mut c_void),
                hinstance,
                None,
            )
            .map_err(|e| format!("CreateWindowExW(inline EDIT) failed: {e}"))?;
            if !ui_font.0.is_null() {
                let _ = SendMessageW(inline_hwnd, WM_SETFONT, font_wp, LPARAM(0));
            }
            SetWindowLongPtrW(
                inline_hwnd,
                GWLP_WNDPROC,
                edit_subclass_proc as *const () as isize,
            );
            if let Ok(mut guard) = context.inline_edit.lock() {
                *guard = Some(inline_hwnd);
            }

            // 3. Single-line native Win32 EDIT for Pinboard Rename overlay
            let rename_hwnd = CreateWindowExW(
                Default::default(),
                w!("EDIT"),
                w!(""),
                WS_CHILD | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
                40,
                60,
                240,
                20,
                hwnd,
                HMENU(RENAME_EDIT_ID as *mut c_void),
                hinstance,
                None,
            )
            .map_err(|e| format!("CreateWindowExW(rename EDIT) failed: {e}"))?;
            if !ui_font.0.is_null() {
                let _ = SendMessageW(rename_hwnd, WM_SETFONT, font_wp, LPARAM(0));
            }
            SetWindowLongPtrW(
                rename_hwnd,
                GWLP_WNDPROC,
                edit_subclass_proc as *const () as isize,
            );
            if let Ok(mut guard) = context.rename_edit.lock() {
                *guard = Some(rename_hwnd);
            }

            // 4. Masked native Win32 EDIT for Vault Master Password / Recovery Passkey unlock
            let vault_hwnd = CreateWindowExW(
                Default::default(),
                w!("EDIT"),
                w!(""),
                WS_CHILD | WINDOW_STYLE((ES_AUTOHSCROLL | ES_PASSWORD) as u32),
                40,
                60,
                260,
                22,
                hwnd,
                HMENU(VAULT_PASS_EDIT_ID as *mut c_void),
                hinstance,
                None,
            )
            .map_err(|e| format!("CreateWindowExW(vault EDIT) failed: {e}"))?;
            if !ui_font.0.is_null() {
                let _ = SendMessageW(vault_hwnd, WM_SETFONT, font_wp, LPARAM(0));
            }
            SetWindowLongPtrW(
                vault_hwnd,
                GWLP_WNDPROC,
                edit_subclass_proc as *const () as isize,
            );
            if let Ok(mut guard) = context.vault_edit.lock() {
                *guard = Some(vault_hwnd);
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

    /// Repaints the `Advanced settings` window if it is currently open.
    pub fn refresh_settings(&self) {
        self.context.settings_host.invalidate();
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

    /// Shows and activates the panel so keyboard shortcuts and click-outside dismiss work natively,
    /// while preserving `prev_foreground` for Direct Auto-Paste.
    pub fn show(&self) {
        self.context
            .system_dark
            .store(detect_windows_dark_mode(), Ordering::Relaxed);
        let search_expanded = if let Ok(mut ctrl) = self.context.controller.lock() {
            ctrl.panel_visible = true;
            ctrl.search_expanded
        } else {
            false
        };
        self.apply_dock_layout();
        unsafe {
            let fg = GetForegroundWindow();
            if !is_ignorable_foreground(fg, self.hwnd) {
                if let Ok(mut prev) = self.context.prev_foreground.lock() {
                    *prev = Some(fg);
                }
            }
            let _ = ShowWindow(self.hwnd, SW_SHOW);
            let _ = SetWindowPos(
                self.hwnd,
                HWND(-1isize as *mut c_void), // HWND_TOPMOST
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE,
            );
            let _ = SetForegroundWindow(self.hwnd);
            if search_expanded {
                let edit_hwnd = self.context.search_edit.lock().ok().and_then(|g| *g);
                if let Some(edit) = edit_hwnd {
                    let _ = SetFocus(edit);
                } else {
                    let _ = SetFocus(self.hwnd);
                }
            } else {
                let _ = SetFocus(self.hwnd);
            }
        }
        self.request_repaint();
    }

    /// Hides the panel and stops any active animation timer (`0%` idle CPU).
    pub fn hide(&self) {
        unsafe {
            hide_panel_hwnd(self.hwnd, &self.context);
        }
    }

    /// Temporarily focuses the native Win32 `EDIT` search box without overwriting `prev_foreground`.
    pub fn focus_search(&self) {
        unsafe {
            expand_and_focus_search(self.hwnd, &self.context);
        }
    }

    /// Schedules a repaint via the parked `Condvar` frame clock.
    pub fn request_repaint(&self) {
        self.clock.request_frame();
    }

    /// Triggers the compact chrome-bar feedback pill for non-card actions (ADR-035).
    pub fn trigger_global_feedback(&self) {
        unsafe {
            trigger_panel_celebration(self.hwnd, &self.context, None, None);
        }
    }
}

impl Drop for PanelWindow {
    fn drop(&mut self) {
        self.clock.stop();
        unsafe {
            stop_anim_timer(self.hwnd, &self.context);
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

unsafe fn wake_anim_timer(hwnd: HWND, ctx: &PanelContext) {
    if !ctx.anim_timer_active.swap(true, Ordering::Relaxed) {
        if let Ok(mut t) = ctx.last_anim_tick.lock() {
            *t = Some(Instant::now());
        }
        let _ = SetTimer(hwnd, ANIM_TIMER_ID, 8, None);
    }
    let _ = InvalidateRect(hwnd, None, false);
}

unsafe fn stop_anim_timer(hwnd: HWND, ctx: &PanelContext) {
    if ctx.anim_timer_active.swap(false, Ordering::Relaxed) {
        let _ = KillTimer(hwnd, ANIM_TIMER_ID);
    }
    if let Ok(mut t) = ctx.last_anim_tick.lock() {
        *t = None;
    }
}

unsafe fn hide_panel_hwnd(hwnd: HWND, ctx: &PanelContext) {
    stop_anim_timer(hwnd, ctx);
    if let Ok(mut ctrl) = ctx.controller.lock() {
        ctrl.clear_vault_reveal_state();
    }
    if let Ok(mut r) = ctx.renderer.lock() {
        r.set_ctrl_held(false);
        r.pinboard_rename_id = None;
    }
    hide_overlay_edits(ctx);
    let _ = ShowWindow(hwnd, SW_HIDE);
}

/// Auto-closes the dock after copying a clip (unless **Keep Pinned** is active).
unsafe fn maybe_hide_after_copy(hwnd: HWND, ctx: &PanelContext) {
    let should_hide = if let Ok(mut ctrl) = ctx.controller.lock() {
        if ctrl.should_hide_after_paste() {
            ctrl.panel_visible = false;
            true
        } else {
            false
        }
    } else {
        false
    };
    if should_hide {
        hide_panel_hwnd(hwnd, ctx);
    }
}

/// Detects whether Windows Apps are currently configured in Dark Mode via
/// `HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize\AppsUseLightTheme`.
pub fn detect_windows_dark_mode() -> bool {
    unsafe {
        let mut hkey = HKEY::default();
        let subkey = w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
        if RegOpenKeyExW(HKEY_CURRENT_USER, subkey, 0, KEY_READ, &mut hkey).is_err() {
            return true;
        }
        let mut val_type = REG_VALUE_TYPE::default();
        let mut data: u32 = 0;
        let mut data_len = std::mem::size_of::<u32>() as u32;
        let err = RegQueryValueExW(
            hkey,
            w!("AppsUseLightTheme"),
            None,
            Some(&mut val_type),
            Some((&mut data as *mut u32).cast()),
            Some(&mut data_len),
        );
        let _ = RegCloseKey(hkey);
        if err.is_ok() && val_type == REG_DWORD {
            data == 0
        } else {
            true
        }
    }
}

/// Creates a crisp ClearType `Segoe UI` GDI font for native Win32 child `EDIT` controls.
pub(crate) unsafe fn create_ui_edit_font(height_px: i32) -> HFONT {
    CreateFontW(
        -height_px,
        0,
        0,
        0,
        FW_NORMAL.0 as i32,
        0,
        0,
        0,
        u32::from(DEFAULT_CHARSET.0),
        u32::from(OUT_DEFAULT_PRECIS.0),
        u32::from(CLIP_DEFAULT_PRECIS.0),
        u32::from(CLEARTYPE_QUALITY.0),
        u32::from(DEFAULT_PITCH.0) | u32::from(FF_SWISS.0),
        w!("Segoe UI"),
    )
}

/// Returns the taskbar-excluded work area (`rcWork`) of the monitor containing the mouse cursor.
pub(crate) unsafe fn active_monitor_work_area() -> RECT {
    let mut pt = POINT::default();
    if GetCursorPos(&mut pt).is_ok() {
        let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(hmon, &mut mi).as_bool() {
            return mi.rcWork;
        }
    }
    RECT {
        left: 0,
        top: 0,
        right: GetSystemMetrics(SM_CXSCREEN),
        bottom: GetSystemMetrics(SM_CYSCREEN),
    }
}

/// Returns `true` for GlazeClip's own windows or Windows Taskbar/Tray shell windows that should
/// never overwrite the user's real paste target in `prev_foreground`.
unsafe fn is_ignorable_foreground(fg: HWND, panel_hwnd: HWND) -> bool {
    if fg.0.is_null() || fg == panel_hwnd {
        return true;
    }
    let mut buf = [0u16; 128];
    let len = GetClassNameW(fg, &mut buf) as usize;
    if len == 0 {
        return false;
    }
    let class = String::from_utf16_lossy(&buf[..len]);
    matches!(
        class.as_str(),
        "GlazeClipPanelClass"
            | "GlazeClipSettingsClass"
            | "GlazeClipTrayClass"
            | "Shell_TrayWnd"
            | "Shell_SecondaryTrayWnd"
            | "NotifyIconOverflowWindow"
            | "TopLevelWindowForOverflowXamlIsland"
    )
}

unsafe fn hide_overlay_edits(ctx: &PanelContext) {
    let inline = ctx.inline_edit.lock().ok().and_then(|g| *g);
    let rename = ctx.rename_edit.lock().ok().and_then(|g| *g);
    let vault = ctx.vault_edit.lock().ok().and_then(|g| *g);
    if let Some(h) = inline {
        let _ = ShowWindow(h, SW_HIDE);
    }
    if let Some(h) = rename {
        let _ = ShowWindow(h, SW_HIDE);
    }
    if let Some(h) = vault {
        let _ = ShowWindow(h, SW_HIDE);
    }
}

unsafe fn sync_search_edit_hwnd(ctx: &PanelContext) {
    let search_expanded = ctx
        .controller
        .lock()
        .map(|c| c.search_expanded)
        .unwrap_or(false);
    let edit_rect = ctx.renderer.lock().ok().and_then(|r| r.search_edit_rect());

    let edit_hwnd = ctx.search_edit.lock().ok().and_then(|g| *g);
    let Some(edit) = edit_hwnd else {
        return;
    };

    if search_expanded {
        if let Some(r) = edit_rect {
            let next = (
                r.left as i32,
                r.top as i32,
                (r.right - r.left).max(16.0) as i32,
                (r.bottom - r.top).max(16.0) as i32,
            );
            let changed = ctx
                .last_search_rect
                .lock()
                .map(|mut slot| {
                    if *slot != Some(next) {
                        *slot = Some(next);
                        true
                    } else {
                        false
                    }
                })
                .unwrap_or(true);
            if changed {
                let _ = SetWindowPos(
                    edit,
                    None,
                    next.0,
                    next.1,
                    next.2,
                    next.3,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            if !IsWindowVisible(edit).as_bool() {
                let _ = ShowWindow(edit, SW_SHOW);
            }
        }
    } else {
        if let Ok(mut slot) = ctx.last_search_rect.lock() {
            *slot = None;
        }
        if IsWindowVisible(edit).as_bool() {
            let _ = ShowWindow(edit, SW_HIDE);
        }
    }
}

unsafe fn sync_overlay_edits_hwnd(ctx: &PanelContext) {
    let (edit_open, vault_locked_open) = ctx
        .controller
        .lock()
        .map(|c| {
            (
                c.edit_clip_id.is_some(),
                c.active_tab == ActiveTab::Vault && c.vault_session.is_locked(),
            )
        })
        .unwrap_or((false, false));
    let (rename_open, overlay_rect, vault_rect) = ctx
        .renderer
        .lock()
        .map(|r| {
            (
                r.pinboard_rename_id.is_some(),
                r.overlay_edit_rect(),
                r.vault_edit_rect(),
            )
        })
        .unwrap_or((false, None, None));

    let inline_hwnd = ctx.inline_edit.lock().ok().and_then(|g| *g);
    if let Some(h) = inline_hwnd {
        if edit_open && !rename_open {
            if let Some(r) = overlay_rect {
                let _ = SetWindowPos(
                    h,
                    None,
                    r.left as i32,
                    r.top as i32,
                    (r.right - r.left).max(40.0) as i32,
                    (r.bottom - r.top).max(24.0) as i32,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            let _ = ShowWindow(h, SW_SHOW);
        } else {
            let _ = ShowWindow(h, SW_HIDE);
        }
    }

    let rename_hwnd = ctx.rename_edit.lock().ok().and_then(|g| *g);
    if let Some(h) = rename_hwnd {
        if rename_open {
            if let Some(r) = overlay_rect {
                let _ = SetWindowPos(
                    h,
                    None,
                    r.left as i32,
                    r.top as i32,
                    (r.right - r.left).max(60.0) as i32,
                    (r.bottom - r.top).max(18.0) as i32,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            let _ = ShowWindow(h, SW_SHOW);
        } else {
            let _ = ShowWindow(h, SW_HIDE);
        }
    }

    let vault_hwnd = ctx.vault_edit.lock().ok().and_then(|g| *g);
    if let Some(h) = vault_hwnd {
        if vault_locked_open && !rename_open && !edit_open {
            if let Some(r) = vault_rect {
                let _ = SetWindowPos(
                    h,
                    None,
                    r.left as i32,
                    r.top as i32,
                    (r.right - r.left).max(80.0) as i32,
                    (r.bottom - r.top).max(20.0) as i32,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                let _ = ShowWindow(h, SW_SHOW);
            } else {
                let _ = ShowWindow(h, SW_HIDE);
            }
        } else {
            let _ = ShowWindow(h, SW_HIDE);
        }
    }
}

unsafe fn read_window_text(hwnd: HWND) -> String {
    let len = GetWindowTextLengthW(hwnd);
    if len <= 0 {
        return String::new();
    }
    let mut buf = vec![0u16; (len as usize) + 1];
    let copied = GetWindowTextW(hwnd, &mut buf);
    String::from_utf16_lossy(&buf[..copied as usize])
}

unsafe fn ensure_selected_visible_and_wake(hwnd: HWND, ctx: &PanelContext) {
    let mut rc = RECT::default();
    let _ = GetClientRect(hwnd, &mut rc);
    let w = (rc.right - rc.left).max(1) as f32;
    let h = (rc.bottom - rc.top).max(1) as f32;

    let (idx, count, edge, density, has_secret, reduce_motion) = ctx
        .controller
        .lock()
        .map(|c| {
            (
                c.selected_index,
                c.visible_clips.len(),
                c.settings.panel_edge,
                c.settings.density,
                c.ephemeral_secret.is_some(),
                c.reduce_motion,
            )
        })
        .unwrap_or((
            0,
            0,
            PanelEdge::Bottom,
            ShelfDensity::Comfortable,
            false,
            false,
        ));

    let mut strip_top = PanelRenderer::chrome_height_for_edge(edge);
    if has_secret {
        strip_top += 40.0;
    }
    let strip_bottom = (h - DOCK_BOTTOM_MARGIN).max(strip_top + 60.0);

    if let Ok(mut r) = ctx.renderer.lock() {
        r.ensure_selected_visible(
            idx,
            count,
            w,
            strip_bottom - strip_top,
            edge,
            density,
            reduce_motion,
        );
    }
    wake_anim_timer(hwnd, ctx);
}

unsafe fn trigger_panel_celebration(
    hwnd: HWND,
    ctx: &PanelContext,
    card_idx: Option<usize>,
    toast_override: Option<String>,
) {
    let (toast, reduce_motion) = ctx
        .controller
        .lock()
        .map(|c| {
            (
                toast_override.clone().or_else(|| c.toast_message.clone()),
                c.reduce_motion,
            )
        })
        .unwrap_or((toast_override, false));
    if let Ok(mut r) = ctx.renderer.lock() {
        r.trigger_celebration(card_idx, toast, reduce_motion);
    }
    wake_anim_timer(hwnd, ctx);
}

unsafe fn open_inline_edit_for_index(hwnd: HWND, ctx: &PanelContext, idx: usize) {
    let initial_text = if let Ok(mut ctrl) = ctx.controller.lock() {
        if ctrl.open_edit_by_index(idx).is_some() {
            ctrl.visible_clips
                .get(idx)
                .and_then(|c| c.clip.text_content.clone())
        } else {
            None
        }
    } else {
        None
    };

    if let Some(text) = initial_text {
        if let Ok(mut r) = ctx.renderer.lock() {
            r.pinboard_rename_id = None;
        }
        let edit_hwnd = ctx.inline_edit.lock().ok().and_then(|g| *g);
        if let Some(edit) = edit_hwnd {
            let wide = HSTRING::from(text.as_str());
            let _ = SetWindowTextW(edit, &wide);
            let _ = ShowWindow(edit, SW_SHOW);
            let _ = SetFocus(edit);
        }
        let _ = InvalidateRect(hwnd, None, false);
    }
}

unsafe fn save_inline_edit(hwnd: HWND, ctx: &PanelContext) {
    let new_text = ctx
        .inline_edit
        .lock()
        .ok()
        .and_then(|g| *g)
        .map(|edit| read_window_text(edit));

    let mut saved_idx = None;
    if let (Some(text), Ok(mut ctrl)) = (new_text, ctx.controller.lock()) {
        if let Some(clip_id) = ctrl.edit_clip_id.clone() {
            if ctrl.edit_clip_text(&clip_id, &text).unwrap_or(false) {
                saved_idx = Some(ctrl.selected_index);
            }
        }
    }
    hide_overlay_edits(ctx);
    let _ = SetFocus(hwnd);
    if saved_idx.is_some() {
        trigger_panel_celebration(hwnd, ctx, saved_idx, None);
    } else {
        let _ = InvalidateRect(hwnd, None, false);
    }
}

unsafe fn cancel_inline_edit(hwnd: HWND, ctx: &PanelContext) {
    if let Ok(mut ctrl) = ctx.controller.lock() {
        ctrl.edit_clip_id = None;
    }
    hide_overlay_edits(ctx);
    let _ = SetFocus(hwnd);
    let _ = InvalidateRect(hwnd, None, false);
}

unsafe fn open_pinboard_rename(hwnd: HWND, ctx: &PanelContext, col_id: String) {
    let current_name = ctx
        .controller
        .lock()
        .ok()
        .and_then(|c| {
            c.collections
                .iter()
                .find(|col| col.collection.id == col_id)
                .map(|col| col.collection.name.clone())
        })
        .unwrap_or_else(|| "Pinboard".to_string());

    if let Ok(mut ctrl) = ctx.controller.lock() {
        ctrl.edit_clip_id = None;
        ctrl.detail_clip_id = None;
        ctrl.quick_look_open = false;
    }
    if let Ok(mut r) = ctx.renderer.lock() {
        r.pinboard_rename_id = Some(col_id);
    }
    let edit_hwnd = ctx.rename_edit.lock().ok().and_then(|g| *g);
    if let Some(edit) = edit_hwnd {
        let wide = HSTRING::from(current_name.as_str());
        let _ = SetWindowTextW(edit, &wide);
        let _ = ShowWindow(edit, SW_SHOW);
        let _ = SetFocus(edit);
    }
    let _ = InvalidateRect(hwnd, None, false);
}

unsafe fn attempt_vault_unlock(hwnd: HWND, ctx: &PanelContext) {
    let vault_hwnd = ctx.vault_edit.lock().ok().and_then(|g| *g);
    let Some(edit) = vault_hwnd else {
        return;
    };
    let secret = read_window_text(edit);
    let _ = SetWindowTextW(edit, w!(""));
    if secret.trim().is_empty() {
        return;
    }

    let result = if let Ok(mut ctrl) = ctx.controller.lock() {
        let res = ctrl.unlock_vault_with_secret_input(&secret, Argon2Params::default());
        match res {
            Ok(_) => {
                // Populate safe previews if Reveal All is enabled by default
                if ctrl.vault_reveal_all {
                    for i in 0..ctrl.vault_items.len() {
                        let _ = ctrl.vault_item_safe_preview(i);
                    }
                }
                Ok(())
            }
            Err(err) => {
                ctrl.toast_message = Some(err.clone());
                Err(err)
            }
        }
    } else {
        Err("controller lock unavailable".to_string())
    };

    if result.is_ok() {
        let _ = ShowWindow(edit, SW_HIDE);
        let _ = SetFocus(hwnd);
    }
    trigger_panel_celebration(hwnd, ctx, None, None);
}

unsafe fn save_pinboard_rename(hwnd: HWND, ctx: &PanelContext) {
    let col_id = ctx
        .renderer
        .lock()
        .ok()
        .and_then(|mut r| r.pinboard_rename_id.take());
    let new_name = ctx
        .rename_edit
        .lock()
        .ok()
        .and_then(|g| *g)
        .map(|edit| read_window_text(edit))
        .unwrap_or_default();

    let mut renamed = false;
    if let (Some(id), Ok(mut ctrl)) = (col_id, ctx.controller.lock()) {
        if ctrl.rename_collection(&id, &new_name).unwrap_or(false) {
            renamed = true;
        }
    }
    hide_overlay_edits(ctx);
    let _ = SetFocus(hwnd);
    if renamed {
        trigger_panel_celebration(hwnd, ctx, None, None);
    } else {
        let _ = InvalidateRect(hwnd, None, false);
    }
}

unsafe fn cancel_pinboard_rename(hwnd: HWND, ctx: &PanelContext) {
    if let Ok(mut r) = ctx.renderer.lock() {
        r.pinboard_rename_id = None;
    }
    hide_overlay_edits(ctx);
    let _ = SetFocus(hwnd);
    let _ = InvalidateRect(hwnd, None, false);
}

unsafe extern "system" fn edit_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let parent = GetParent(hwnd).unwrap_or_default();
    let ctx_ptr = GetWindowLongPtrW(parent, GWLP_USERDATA) as *const PanelContext;
    let orig_raw = if !ctx_ptr.is_null() {
        (*ctx_ptr).orig_edit_wndproc.lock().ok().and_then(|g| *g)
    } else {
        None
    };

    let ctrl_id =
        GetWindowLongPtrW(hwnd, windows::Win32::UI::WindowsAndMessaging::GWLP_ID) as usize;

    // Suppress Windows single-line EDIT beep for intercepted control characters.
    if msg == WM_CHAR && !parent.0.is_null() {
        let ch = wparam.0 as u32;
        let suppress = match ctrl_id {
            SEARCH_EDIT_ID | RENAME_EDIT_ID | VAULT_PASS_EDIT_ID => {
                matches!(ch, 0x09 | 0x0A | 0x0D | 0x1B)
            }
            INLINE_EDIT_ID => ch == 0x1B,
            _ => false,
        };
        if suppress {
            return LRESULT(0);
        }
    }

    // Forward Ctrl release from Search so Ctrl+1..9 badges dismiss cleanly (1:1 macOS parity).
    if msg == WM_KEYUP
        && ctrl_id == SEARCH_EDIT_ID
        && !parent.0.is_null()
        && wparam.0 as u16 == VK_CONTROL.0
    {
        let _ = PostMessageW(parent, WM_KEYUP, wparam, lparam);
    }

    if msg == WM_KEYDOWN && !parent.0.is_null() {
        let vk = wparam.0 as u16;
        let ctrl_down = (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0;

        if ctrl_id == SEARCH_EDIT_ID {
            let search_empty = GetWindowTextLengthW(hwnd) == 0;

            if vk == VK_CONTROL.0 {
                let _ = PostMessageW(parent, WM_KEYDOWN, wparam, lparam);
                return LRESULT(0);
            }
            if vk == VK_ESCAPE.0 {
                let _ = PostMessageW(
                    parent,
                    WM_GLAZE_EDIT_ACTION,
                    WPARAM(EDIT_ACTION_SEARCH_ESCAPE),
                    LPARAM(0),
                );
                return LRESULT(0);
            }
            if vk == VK_RETURN.0 {
                let _ = PostMessageW(
                    parent,
                    WM_GLAZE_EDIT_ACTION,
                    WPARAM(EDIT_ACTION_SEARCH_ENTER),
                    LPARAM(0),
                );
                return LRESULT(0);
            }
            // Exact macOS 1:1 parity: Up/Down always step filtered clips; Left/Right & Home step
            // clips when Search is empty; Tab always switches tabs; Backspace/Del delete when empty.
            if vk == VK_UP.0
                || vk == VK_DOWN.0
                || vk == VK_TAB.0
                || (search_empty
                    && (vk == VK_LEFT.0
                        || vk == VK_RIGHT.0
                        || vk == VK_HOME.0
                        || vk == VK_BACK.0
                        || vk == VK_DELETE.0))
            {
                let _ = PostMessageW(parent, WM_KEYDOWN, wparam, lparam);
                return LRESULT(0);
            }
            if ctrl_down {
                // Ctrl+F selects existing search text for instant replacement (macOS Cmd+F parity)
                if vk == b'F' as u16 {
                    const EM_SETSEL: u32 = 0x00B1;
                    let _ = SendMessageW(hwnd, EM_SETSEL, WPARAM(0), LPARAM(-1));
                    return LRESULT(0);
                }
                // Smart Search-Aware Ctrl+C / Ctrl+Shift+C (ADR-038):
                // When no text is highlighted in Search, copy the selected clip directly without Esc.
                if vk == b'C' as u16 {
                    const EM_GETSEL: u32 = 0x00B0;
                    let mut sel_start: u32 = 0;
                    let mut sel_end: u32 = 0;
                    let _ = SendMessageW(
                        hwnd,
                        EM_GETSEL,
                        WPARAM((&mut sel_start as *mut u32) as usize),
                        LPARAM((&mut sel_end as *mut u32) as isize),
                    );
                    if sel_start == sel_end {
                        let _ = PostMessageW(
                            parent,
                            WM_GLAZE_EDIT_ACTION,
                            WPARAM(EDIT_ACTION_SEARCH_COPY),
                            LPARAM(0),
                        );
                        return LRESULT(0);
                    }
                }
                // Forward all dock Ctrl shortcuts directly so users never need to Esc out of Search
                let is_dock_ctrl = (b'1' as u16..=b'9' as u16).contains(&vk)
                    || vk == b'L' as u16
                    || vk == b'P' as u16
                    || vk == b'I' as u16
                    || vk == b'E' as u16
                    || vk == b'Q' as u16
                    || vk == b'U' as u16
                    || vk == b'S' as u16
                    || vk == b'0' as u16
                    || vk == VK_OEM_COMMA.0
                    || vk == VK_OEM_4.0
                    || vk == VK_OEM_6.0;
                let is_empty_ctrl =
                    search_empty && (vk == b'Z' as u16 || vk == VK_LEFT.0 || vk == VK_RIGHT.0);
                if is_dock_ctrl || is_empty_ctrl {
                    let _ = PostMessageW(parent, WM_KEYDOWN, wparam, lparam);
                    return LRESULT(0);
                }
            }
        } else if ctrl_id == INLINE_EDIT_ID {
            if vk == VK_ESCAPE.0 {
                let _ = PostMessageW(
                    parent,
                    WM_GLAZE_EDIT_ACTION,
                    WPARAM(EDIT_ACTION_INLINE_CANCEL),
                    LPARAM(0),
                );
                return LRESULT(0);
            }
            if ctrl_down && vk == VK_RETURN.0 {
                let _ = PostMessageW(
                    parent,
                    WM_GLAZE_EDIT_ACTION,
                    WPARAM(EDIT_ACTION_INLINE_SAVE),
                    LPARAM(0),
                );
                return LRESULT(0);
            }
        } else if ctrl_id == RENAME_EDIT_ID {
            if vk == VK_ESCAPE.0 {
                let _ = PostMessageW(
                    parent,
                    WM_GLAZE_EDIT_ACTION,
                    WPARAM(EDIT_ACTION_RENAME_CANCEL),
                    LPARAM(0),
                );
                return LRESULT(0);
            }
            if vk == VK_RETURN.0 {
                let _ = PostMessageW(
                    parent,
                    WM_GLAZE_EDIT_ACTION,
                    WPARAM(EDIT_ACTION_RENAME_SAVE),
                    LPARAM(0),
                );
                return LRESULT(0);
            }
        } else if ctrl_id == VAULT_PASS_EDIT_ID {
            if vk == VK_ESCAPE.0 {
                let _ = PostMessageW(
                    parent,
                    WM_GLAZE_EDIT_ACTION,
                    WPARAM(EDIT_ACTION_VAULT_CANCEL),
                    LPARAM(0),
                );
                return LRESULT(0);
            }
            if vk == VK_RETURN.0 {
                let _ = PostMessageW(
                    parent,
                    WM_GLAZE_EDIT_ACTION,
                    WPARAM(EDIT_ACTION_VAULT_UNLOCK),
                    LPARAM(0),
                );
                return LRESULT(0);
            }
        }
    }

    if let Some(raw) = orig_raw {
        let orig: WNDPROC = std::mem::transmute(raw);
        CallWindowProcW(orig, hwnd, msg, wparam, lparam)
    } else {
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}

unsafe fn apply_dock_layout_hwnd(hwnd: HWND, ctx: &PanelContext) {
    let system_dark = ctx.system_dark.load(Ordering::Relaxed);
    let (theme, edge, frame_mode, density, is_light, uses_vibrancy, corner_mask) = ctx
        .controller
        .lock()
        .map(|c| {
            let pal = c.palette(system_dark);
            (
                c.settings.theme,
                c.settings.panel_edge,
                c.settings.frame_mode,
                c.settings.density,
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
            true,
            PanelEdge::Bottom.docked_corners(),
        ));

    let work = active_monitor_work_area();
    let (rx, ry, w, h) = compute_dock_rect(
        (work.right - work.left).max(320),
        (work.bottom - work.top).max(240),
        theme,
        edge,
        frame_mode,
        density,
    );
    let x = work.left + rx;
    let y = work.top + ry;
    let _ = SetWindowPos(
        hwnd,
        HWND(-1isize as *mut c_void),
        x,
        y,
        w,
        h,
        SWP_NOACTIVATE,
    );

    ctx.edit_bg_is_light.store(is_light, Ordering::Relaxed);
    apply_dwm_corner_preference(hwnd, corner_mask == CornerMask::all());
    let acrylic_ok = apply_dwm_glass(hwnd, !is_light, !uses_vibrancy);
    ctx.dwm_acrylic_active.store(acrylic_ok, Ordering::Relaxed);
    let _ = InvalidateRect(hwnd, None, false);
}

/// Applies Windows 11 DWM corner preference: all-rounded (`DWMWCP_ROUND`) for floating Pill
/// or `DWMWCP_DONOTROUND` for flush-docked panels.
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

unsafe fn show_pinboard_context_menu(
    hwnd: HWND,
    client_x: i32,
    client_y: i32,
    col_id: String,
    ctx: &PanelContext,
) {
    let Ok(menu) = CreatePopupMenu() else {
        return;
    };

    let (can_left, can_right) = ctx
        .controller
        .lock()
        .ok()
        .map(|c| {
            let pos = c
                .collections
                .iter()
                .position(|col| col.collection.id == col_id);
            let len = c.collections.len();
            match pos {
                Some(i) => (i > 0, i + 1 < len),
                None => (false, false),
            }
        })
        .unwrap_or((false, false));

    if let Ok(mut slot) = ctx.context_menu_pinboard_id.lock() {
        *slot = Some(col_id);
    }

    let _ = AppendMenuW(
        menu,
        MF_STRING,
        CMD_PINBOARD_RENAME,
        w!("Rename Pinboard..."),
    );

    if let Ok(color_menu) = CreatePopupMenu() {
        for (i, (name, _)) in PINBOARD_COLOR_PRESETS.iter().enumerate() {
            let wide = HSTRING::from(*name);
            let _ = AppendMenuW(color_menu, MF_STRING, CMD_PINBOARD_COLOR_BASE + i, &wide);
        }
        let _ = AppendMenuW(menu, MF_POPUP, color_menu.0 as usize, w!("Color"));
    }

    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
    let _ = AppendMenuW(
        menu,
        if can_left {
            MF_STRING
        } else {
            MF_STRING | MF_GRAYED
        },
        CMD_PINBOARD_MOVE_LEFT,
        w!("Move Left"),
    );
    let _ = AppendMenuW(
        menu,
        if can_right {
            MF_STRING
        } else {
            MF_STRING | MF_GRAYED
        },
        CMD_PINBOARD_MOVE_RIGHT,
        w!("Move Right"),
    );
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
    let _ = AppendMenuW(menu, MF_STRING, CMD_PINBOARD_DELETE, w!("Delete Pinboard"));

    let mut pt = POINT {
        x: client_x,
        y: client_y,
    };
    let _ = ClientToScreen(hwnd, &mut pt);
    ctx.menu_open.store(true, Ordering::Relaxed);
    let _ = SetForegroundWindow(hwnd);
    let _ = TrackPopupMenu(
        menu,
        TPM_LEFTALIGN | TPM_TOPALIGN,
        pt.x,
        pt.y,
        0,
        hwnd,
        None,
    );
    let _ = PostMessageW(hwnd, WM_NULL, WPARAM(0), LPARAM(0));
    ctx.menu_open.store(false, Ordering::Relaxed);
    let _ = DestroyMenu(menu);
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

    let (is_pinned, has_text, is_link, in_queue, collections) = ctx
        .controller
        .lock()
        .ok()
        .map(|c| {
            let clip_info = c
                .visible_clips
                .get(clip_idx)
                .map(|s| {
                    (
                        s.clip.pinned,
                        s.clip.text_content.is_some(),
                        s.clip.kind == ClipKind::Link,
                        c.queue_position(&s.clip.id).is_some(),
                    )
                })
                .unwrap_or((false, false, false, false));
            let cols: Vec<(String, String)> = c
                .collections
                .iter()
                .take(CMD_CARD_ADD_COLLECTION_MAX - CMD_CARD_ADD_COLLECTION_BASE)
                .map(|col| (col.collection.id.clone(), col.collection.name.clone()))
                .collect();
            (clip_info.0, clip_info.1, clip_info.2, clip_info.3, cols)
        })
        .unwrap_or((false, false, false, false, Vec::new()));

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
    let _ = AppendMenuW(
        menu,
        MF_STRING,
        CMD_CARD_TOGGLE_QUEUE,
        if in_queue {
            w!("Remove from Paste Queue\tCtrl+Shift+Q")
        } else {
            w!("Add to Paste Queue\tCtrl+Shift+Q")
        },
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

    let _ = AppendMenuW(menu, MF_STRING, CMD_CARD_VIEW, w!("Quick Look\tSpace"));
    let _ = AppendMenuW(
        menu,
        MF_STRING,
        CMD_CARD_DETAIL,
        w!("Inspect Details\tCtrl+I"),
    );
    let _ = AppendMenuW(
        menu,
        if has_text {
            MF_STRING
        } else {
            MF_STRING | MF_GRAYED
        },
        CMD_CARD_EDIT,
        w!("Edit Text\tCtrl+E"),
    );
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

    if is_link {
        let _ = AppendMenuW(
            menu,
            MF_STRING,
            CMD_CARD_TRANSFORM_STRIP_URL,
            w!("Clean URL (Strip Tracking)\tCtrl+U"),
        );
    }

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
    ctx.menu_open.store(true, Ordering::Relaxed);
    let _ = SetForegroundWindow(hwnd);
    let _ = TrackPopupMenu(
        menu,
        TPM_LEFTALIGN | TPM_TOPALIGN,
        pt.x,
        pt.y,
        0,
        hwnd,
        None,
    );
    let _ = PostMessageW(hwnd, WM_NULL, WPARAM(0), LPARAM(0));
    ctx.menu_open.store(false, Ordering::Relaxed);
    let _ = DestroyMenu(menu);
}

/// Restores focus to the previous target window and waits briefly until Windows completes the
/// foreground switch so `SendInput(Ctrl+V)` lands reliably in the target app.
unsafe fn restore_foreground_for_paste(ctx: &PanelContext) {
    let prev = ctx.prev_foreground.lock().ok().and_then(|g| *g);
    let Some(target) = prev else {
        return;
    };
    if target.0.is_null() {
        return;
    }
    let _ = SetForegroundWindow(target);
    for _ in 0..6 {
        thread::sleep(Duration::from_millis(10));
        if GetForegroundWindow() == target {
            thread::sleep(Duration::from_millis(15));
            return;
        }
    }
}

/// Pastes clip at `slot` immediately via `AppController::paste_clip_by_index`.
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
        hide_panel_hwnd(hwnd, ctx);
    }
    restore_foreground_for_paste(ctx);

    if let Ok(mut ctrl) = ctx.controller.lock() {
        let _ = ctrl.paste_clip_by_index(slot, shift_held, ctx.clipboard.as_ref());
    }
    if !should_hide {
        trigger_panel_celebration(hwnd, ctx, Some(slot), Some("Pasted".to_string()));
    }
}

unsafe fn perform_paste(hwnd: HWND, ctx: &PanelContext, shift_held: bool) {
    let idx = ctx.controller.lock().map(|c| c.selected_index).unwrap_or(0);
    perform_paste_index(hwnd, ctx, idx, shift_held);
}

unsafe fn perform_paste_next_queue(hwnd: HWND, ctx: &PanelContext, shift_held: bool) {
    let (has_queue, should_hide) = ctx
        .controller
        .lock()
        .map(|c| (!c.paste_queue.is_empty(), c.should_hide_after_paste()))
        .unwrap_or((false, true));
    if !has_queue {
        return;
    }
    if should_hide {
        hide_panel_hwnd(hwnd, ctx);
    }
    restore_foreground_for_paste(ctx);
    if let Ok(mut ctrl) = ctx.controller.lock() {
        let _ = ctrl.paste_next_in_queue(shift_held, ctx.clipboard.as_ref());
    }
    if !should_hide {
        trigger_panel_celebration(hwnd, ctx, None, None);
    }
}

unsafe fn expand_and_focus_search(hwnd: HWND, ctx: &PanelContext) {
    let reduce_motion = if let Ok(mut ctrl) = ctx.controller.lock() {
        ctrl.search_expanded = true;
        ctrl.reduce_motion
    } else {
        false
    };
    if let Ok(mut r) = ctx.renderer.lock() {
        r.set_search_expanded(true, reduce_motion);
    }
    let edit_hwnd = ctx.search_edit.lock().ok().and_then(|g| *g);
    if let Some(edit) = edit_hwnd {
        const EM_SETSEL: u32 = 0x00B1;
        // Pre-position inside the right chrome region if `search_edit_rect` hasn't painted yet
        // so the EDIT never flashes at dummy coordinates while still accepting immediate focus.
        let known_rect = ctx.renderer.lock().ok().and_then(|r| r.search_edit_rect());
        if let Some(r) = known_rect {
            let _ = SetWindowPos(
                edit,
                None,
                r.left as i32,
                r.top as i32,
                (r.right - r.left).max(16.0) as i32,
                (r.bottom - r.top).max(16.0) as i32,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        } else {
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let right_x = (rc.right - 220).max(STRIP_PADDING_X as i32 + 26);
            let _ = SetWindowPos(
                edit,
                None,
                right_x,
                14,
                120,
                18,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
        let _ = ShowWindow(edit, SW_SHOW);
        let _ = SetFocus(edit);
        let _ = SendMessageW(edit, EM_SETSEL, WPARAM(0), LPARAM(-1));
    }
    wake_anim_timer(hwnd, ctx);
}

unsafe fn collapse_search(hwnd: HWND, ctx: &PanelContext, clear_text: bool) {
    // Drop `search_edit` lock BEFORE `SetWindowTextW` (which synchronously fires EN_CHANGE).
    let edit_hwnd = ctx.search_edit.lock().ok().and_then(|g| *g);
    if let Some(edit) = edit_hwnd {
        if clear_text {
            let _ = SetWindowTextW(edit, w!(""));
        }
        let _ = ShowWindow(edit, SW_HIDE);
    }
    if let Ok(mut slot) = ctx.last_search_rect.lock() {
        *slot = None;
    }
    let reduce_motion = if let Ok(mut ctrl) = ctx.controller.lock() {
        if clear_text && !ctrl.search_query.is_empty() {
            let _ = ctrl.set_search_query(String::new());
        }
        ctrl.search_expanded = false;
        ctrl.reduce_motion
    } else {
        false
    };
    if let Ok(mut r) = ctx.renderer.lock() {
        if clear_text {
            r.reset_scroll(reduce_motion);
        }
        r.set_search_expanded(false, reduce_motion);
    }
    let _ = SetFocus(hwnd);
    if let Ok(arrow) = LoadCursorW(None, IDC_ARROW) {
        let _ = SetCursor(arrow);
    }
    wake_anim_timer(hwnd, ctx);
}

unsafe extern "system" fn panel_wnd_proc(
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

    let ctx_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const PanelContext;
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
        WM_GLAZE_EDIT_ACTION => {
            match wparam.0 {
                EDIT_ACTION_SEARCH_ESCAPE => {
                    let (closed_overlay, has_query) = if let Ok(mut ctrl) = ctx.controller.lock() {
                        if ctrl.detail_clip_id.is_some() {
                            ctrl.detail_clip_id = None;
                            (true, false)
                        } else if ctrl.quick_look_open {
                            ctrl.quick_look_open = false;
                            (true, false)
                        } else {
                            (false, !ctrl.search_query.is_empty())
                        }
                    } else {
                        (false, false)
                    };
                    if closed_overlay {
                        let _ = InvalidateRect(hwnd, None, false);
                    } else if has_query {
                        // Drop `search_edit` lock BEFORE `SetWindowTextW` to avoid EN_CHANGE deadlock.
                        let edit_hwnd = ctx.search_edit.lock().ok().and_then(|g| *g);
                        if let Some(edit) = edit_hwnd {
                            let _ = SetWindowTextW(edit, w!(""));
                        }
                        if let Ok(mut ctrl) = ctx.controller.lock() {
                            let _ = ctrl.set_search_query(String::new());
                        }
                        let _ = InvalidateRect(hwnd, None, false);
                    } else {
                        collapse_search(hwnd, ctx, false);
                    }
                }
                EDIT_ACTION_SEARCH_ENTER => {
                    let shift_down = (GetKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0;
                    let is_vault = ctx
                        .controller
                        .lock()
                        .map(|c| c.active_tab == ActiveTab::Vault && c.vault_session.is_unlocked())
                        .unwrap_or(false);
                    if is_vault {
                        let copied = if let Ok(mut ctrl) = ctx.controller.lock() {
                            let i = ctrl.selected_index;
                            ctrl.copy_vault_item_by_index(i, ctx.clipboard.as_ref())
                                .unwrap_or(false)
                        } else {
                            false
                        };
                        if copied {
                            trigger_panel_celebration(hwnd, ctx, None, None);
                            maybe_hide_after_copy(hwnd, ctx);
                        }
                    } else {
                        perform_paste(hwnd, ctx, shift_down);
                    }
                }
                EDIT_ACTION_SEARCH_COPY => {
                    let shift_down = (GetKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0;
                    let (copied, idx) = if let Ok(mut ctrl) = ctx.controller.lock() {
                        let i = ctrl.selected_index;
                        if ctrl.active_tab == ActiveTab::Vault {
                            let ok = ctrl
                                .copy_vault_item_by_index(i, ctx.clipboard.as_ref())
                                .unwrap_or(false);
                            (ok, None)
                        } else {
                            let ok = ctrl
                                .copy_clip_by_index(i, shift_down, ctx.clipboard.as_ref())
                                .is_ok();
                            (ok, Some(i))
                        }
                    } else {
                        (false, None)
                    };
                    if copied {
                        trigger_panel_celebration(hwnd, ctx, idx, None);
                        maybe_hide_after_copy(hwnd, ctx);
                    }
                }
                EDIT_ACTION_INLINE_SAVE => save_inline_edit(hwnd, ctx),
                EDIT_ACTION_INLINE_CANCEL => cancel_inline_edit(hwnd, ctx),
                EDIT_ACTION_RENAME_SAVE => save_pinboard_rename(hwnd, ctx),
                EDIT_ACTION_RENAME_CANCEL => cancel_pinboard_rename(hwnd, ctx),
                EDIT_ACTION_VAULT_UNLOCK => attempt_vault_unlock(hwnd, ctx),
                EDIT_ACTION_VAULT_CANCEL => {
                    let vault_hwnd = ctx.vault_edit.lock().ok().and_then(|g| *g);
                    if let Some(edit) = vault_hwnd {
                        let _ = SetWindowTextW(edit, w!(""));
                    }
                    let _ = SetFocus(hwnd);
                    let _ = InvalidateRect(hwnd, None, false);
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == ANIM_TIMER_ID {
                let now = Instant::now();
                let dt = if let Ok(mut last) = ctx.last_anim_tick.lock() {
                    let prev = last.replace(now).unwrap_or(now);
                    now.saturating_duration_since(prev)
                        .as_secs_f32()
                        .clamp(0.001, 0.033)
                } else {
                    0.008
                };

                let (reduce_motion, search_expanded, always_show) = ctx
                    .controller
                    .lock()
                    .map(|c| {
                        (
                            c.reduce_motion,
                            c.search_expanded,
                            c.settings.always_show_shortcuts,
                        )
                    })
                    .unwrap_or((false, false, false));

                let ctrl_now = (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0;

                let outcome = ctx
                    .renderer
                    .lock()
                    .map(|mut r| {
                        r.set_ctrl_held(ctrl_now);
                        r.tick_animations(dt, reduce_motion, search_expanded, always_show)
                    })
                    .unwrap_or_default();

                if outcome.toast_finished {
                    if let Ok(mut ctrl) = ctx.controller.lock() {
                        ctrl.toast_message = None;
                    }
                }
                if outcome.search_animating {
                    sync_search_edit_hwnd(ctx);
                }
                let _ = InvalidateRect(hwnd, None, false);

                if !outcome.still_active {
                    stop_anim_timer(hwnd, ctx);
                }
            }
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_SETCURSOR => {
            let hit_code = (lparam.0 & 0xFFFF) as u32;
            let target_hwnd = HWND(wparam.0 as *mut c_void);
            if hit_code == HTCLIENT && target_hwnd == hwnd {
                let mut pt = POINT::default();
                let interactive =
                    if GetCursorPos(&mut pt).is_ok() && ScreenToClient(hwnd, &mut pt).as_bool() {
                        ctx.renderer
                            .lock()
                            .map(|r| r.is_interactive_at(pt.x as f32, pt.y as f32))
                            .unwrap_or(false)
                    } else {
                        false
                    };
                let cursor_id = if interactive { IDC_HAND } else { IDC_ARROW };
                if let Ok(cursor) = LoadCursorW(None, cursor_id) {
                    let _ = SetCursor(cursor);
                }
                return LRESULT(1);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_SETTINGCHANGE => {
            let dark = detect_windows_dark_mode();
            if ctx.system_dark.swap(dark, Ordering::Relaxed) != dark {
                apply_dock_layout_hwnd(hwnd, ctx);
            }
            LRESULT(0)
        }
        WM_CTLCOLOREDIT => {
            let hdc = HDC(wparam.0 as *mut c_void);
            let is_light = ctx.edit_bg_is_light.load(Ordering::Relaxed);
            let (bg_rgb, fg_rgb) = if is_light {
                (COLORREF(0x00F2EFEA), COLORREF(0x001E1E24))
            } else {
                (COLORREF(0x0026201C), COLORREF(0x00F5F2EE))
            };
            SetTextColor(hdc, fg_rgb);
            SetBkColor(hdc, bg_rgb);
            if let Ok(mut slot) = ctx.edit_bg_brush.lock() {
                if let Some((cached_light, cached_brush)) = *slot {
                    if cached_light == is_light && cached_brush != 0 {
                        return LRESULT(cached_brush);
                    }
                    let _ = DeleteObject(HGDIOBJ(cached_brush as *mut c_void));
                }
                let brush = CreateSolidBrush(bg_rgb);
                *slot = Some((is_light, brush.0 as isize));
                return LRESULT(brush.0 as isize);
            }
            LRESULT(0)
        }
        WM_ACTIVATE => {
            if (wparam.0 & 0xFFFF) as u32 == WA_INACTIVE {
                if let Ok(mut r) = ctx.renderer.lock() {
                    if r.set_ctrl_held(false) {
                        wake_anim_timer(hwnd, ctx);
                    }
                }
                if !ctx.menu_open.load(Ordering::Relaxed) {
                    let should_hide = ctx
                        .controller
                        .lock()
                        .map(|mut c| {
                            if !c.settings.panel_pinned && !c.settings_open && c.panel_visible {
                                c.panel_visible = false;
                                true
                            } else {
                                false
                            }
                        })
                        .unwrap_or(false);
                    if should_hide {
                        hide_panel_hwnd(hwnd, ctx);
                    }
                }
            }
            LRESULT(0)
        }
        WM_SIZE => {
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
            let reduce_motion = ctx
                .controller
                .lock()
                .map(|c| c.reduce_motion)
                .unwrap_or(false);
            let scroll_delta = -(f32::from(wheel_delta) / 120.0) * 96.0;
            if let Ok(mut renderer) = ctx.renderer.lock() {
                renderer.scroll_by(scroll_delta, reduce_motion);
            }
            wake_anim_timer(hwnd, ctx);
            LRESULT(0)
        }
        WM_LBUTTONDBLCLK => LRESULT(0),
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
                        let (reduce_motion, locked_now) =
                            if let Ok(mut ctrl) = ctx.controller.lock() {
                                if tab == ActiveTab::Vault
                                    && ctrl.active_tab == ActiveTab::Vault
                                    && ctrl.vault_session.is_unlocked()
                                {
                                    ctrl.lock_vault();
                                    (ctrl.reduce_motion, true)
                                } else {
                                    let _ = ctrl.set_tab(tab);
                                    (ctrl.reduce_motion, false)
                                }
                            } else {
                                (false, false)
                            };
                        if let Ok(mut renderer) = ctx.renderer.lock() {
                            renderer.reset_scroll(reduce_motion);
                        }
                        if locked_now {
                            trigger_panel_celebration(hwnd, ctx, None, None);
                        }
                        wake_anim_timer(hwnd, ctx);
                    }
                    ChromeAction::NewPinboard => {
                        if let Ok(mut ctrl) = ctx.controller.lock() {
                            let _ = ctrl.create_quick_pinboard();
                        }
                    }
                    ChromeAction::ToggleSearch => {
                        let currently_expanded = ctx
                            .controller
                            .lock()
                            .map(|c| c.search_expanded)
                            .unwrap_or(false);
                        if currently_expanded {
                            collapse_search(hwnd, ctx, false);
                        } else {
                            expand_and_focus_search(hwnd, ctx);
                        }
                        return LRESULT(0);
                    }
                    ChromeAction::ClearSearch => {
                        collapse_search(hwnd, ctx, true);
                        return LRESULT(0);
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
                        trigger_panel_celebration(hwnd, ctx, None, None);
                    }
                    ChromeAction::CycleDockEdge => {
                        if let Ok(mut ctrl) = ctx.controller.lock() {
                            let next = ctrl.cycle_panel_edge();
                            ctrl.toast_message = Some(format!("Docked: {}", next.display_name()));
                        }
                        apply_dock_layout_hwnd(hwnd, ctx);
                        trigger_panel_celebration(hwnd, ctx, None, None);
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
                        trigger_panel_celebration(hwnd, ctx, None, None);
                    }
                    ChromeAction::OpenSettings => {
                        let _ = ctx.settings_host.open(
                            Arc::clone(&ctx.controller),
                            hwnd,
                            ctx.system_dark.load(Ordering::Relaxed),
                        );
                    }
                    ChromeAction::PasteNextQueue => {
                        let shift_down = (GetKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0;
                        perform_paste_next_queue(hwnd, ctx, shift_down);
                        return LRESULT(0);
                    }
                    ChromeAction::ClearQueue => {
                        if let Ok(mut ctrl) = ctx.controller.lock() {
                            ctrl.clear_paste_queue();
                        }
                        trigger_panel_celebration(hwnd, ctx, None, None);
                    }
                    ChromeAction::SaveInlineEdit => {
                        save_inline_edit(hwnd, ctx);
                        return LRESULT(0);
                    }
                    ChromeAction::CancelInlineEdit => {
                        cancel_inline_edit(hwnd, ctx);
                        return LRESULT(0);
                    }
                    ChromeAction::CloseDetail => {
                        if let Ok(mut ctrl) = ctx.controller.lock() {
                            ctrl.detail_clip_id = None;
                        }
                    }
                    ChromeAction::SavePinboardRename => {
                        save_pinboard_rename(hwnd, ctx);
                        return LRESULT(0);
                    }
                    ChromeAction::CancelPinboardRename => {
                        cancel_pinboard_rename(hwnd, ctx);
                        return LRESULT(0);
                    }
                    ChromeAction::SaveSecretToVault => {
                        if let Ok(mut ctrl) = ctx.controller.lock() {
                            let _ = ctrl.save_ephemeral_secret_to_vault();
                        }
                        trigger_panel_celebration(hwnd, ctx, None, None);
                    }
                    ChromeAction::UnlockVault => {
                        attempt_vault_unlock(hwnd, ctx);
                        return LRESULT(0);
                    }
                    ChromeAction::LockVault => {
                        if let Ok(mut ctrl) = ctx.controller.lock() {
                            ctrl.lock_vault();
                        }
                        trigger_panel_celebration(hwnd, ctx, None, None);
                    }
                    ChromeAction::ToggleVaultRevealAll => {
                        if let Ok(mut ctrl) = ctx.controller.lock() {
                            let revealed = ctrl.toggle_vault_reveal_all();
                            if revealed {
                                for i in 0..ctrl.vault_items.len() {
                                    let _ = ctrl.vault_item_safe_preview(i);
                                }
                            }
                        }
                    }
                    ChromeAction::ToggleVaultItemReveal(item_id) => {
                        if let Ok(mut ctrl) = ctx.controller.lock() {
                            let revealed = ctrl.toggle_vault_item_reveal(&item_id);
                            if revealed {
                                if let Some(idx) =
                                    ctrl.vault_items.iter().position(|it| it.id == item_id)
                                {
                                    let _ = ctrl.vault_item_safe_preview(idx);
                                }
                            }
                        }
                    }
                    ChromeAction::CopyVaultItem(idx) => {
                        let copied = if let Ok(mut ctrl) = ctx.controller.lock() {
                            ctrl.selected_index = idx;
                            ctrl.copy_vault_item_by_index(idx, ctx.clipboard.as_ref())
                                .unwrap_or(false)
                        } else {
                            false
                        };
                        if copied {
                            trigger_panel_celebration(hwnd, ctx, None, None);
                            maybe_hide_after_copy(hwnd, ctx);
                        }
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

            // Single-click on a clip card selects and pastes immediately (matching macOS & README).
            let shift_down = (GetKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0;
            let card_hit = ctx.renderer.lock().ok().and_then(|r| r.hit_test_card(x, y));
            if let Some(idx) = card_hit {
                if let Ok(mut ctrl) = ctx.controller.lock() {
                    if idx < ctrl.visible_clips.len() {
                        ctrl.selected_index = idx;
                    }
                }
                perform_paste_index(hwnd, ctx, idx, shift_down);
            }
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            let x = (lparam.0 & 0xFFFF) as i16;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16;

            // Right-clicking a Pinboard tab in chrome bar opens Pinboard Rename/Color/Reorder menu
            let chrome_hit = ctx
                .renderer
                .lock()
                .ok()
                .and_then(|r| r.hit_test_chrome(f32::from(x), f32::from(y)));
            if let Some(ChromeAction::SelectTab(ActiveTab::Collection(col_id))) = chrome_hit {
                show_pinboard_context_menu(hwnd, i32::from(x), i32::from(y), col_id, ctx);
                return LRESULT(0);
            }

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
                let edit_hwnd = ctx.search_edit.lock().ok().and_then(|g| *g);
                if let Some(edit) = edit_hwnd {
                    let query = read_window_text(edit);
                    let reduce_motion = if let Ok(mut ctrl) = ctx.controller.lock() {
                        let _ = ctrl.set_search_query(query);
                        ctrl.reduce_motion
                    } else {
                        false
                    };
                    if let Ok(mut renderer) = ctx.renderer.lock() {
                        renderer.reset_scroll(reduce_motion);
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                }
                return LRESULT(0);
            }

            // Pinboard chrome tab context menu commands
            if control_id == CMD_PINBOARD_RENAME {
                let col_id = ctx
                    .context_menu_pinboard_id
                    .lock()
                    .ok()
                    .and_then(|g| g.clone());
                if let Some(id) = col_id {
                    open_pinboard_rename(hwnd, ctx, id);
                }
                return LRESULT(0);
            }
            if control_id == CMD_PINBOARD_MOVE_LEFT || control_id == CMD_PINBOARD_MOVE_RIGHT {
                let delta = if control_id == CMD_PINBOARD_MOVE_LEFT {
                    -1
                } else {
                    1
                };
                let col_id = ctx
                    .context_menu_pinboard_id
                    .lock()
                    .ok()
                    .and_then(|g| g.clone());
                if let (Some(id), Ok(mut ctrl)) = (col_id, ctx.controller.lock()) {
                    let _ = ctrl.reorder_collection(&id, delta);
                }
                let _ = InvalidateRect(hwnd, None, false);
                return LRESULT(0);
            }
            if control_id == CMD_PINBOARD_DELETE {
                let col_id = ctx
                    .context_menu_pinboard_id
                    .lock()
                    .ok()
                    .and_then(|g| g.clone());
                if let (Some(id), Ok(mut ctrl)) = (col_id, ctx.controller.lock()) {
                    let _ = ctrl.delete_collection(&id);
                }
                let _ = InvalidateRect(hwnd, None, false);
                return LRESULT(0);
            }
            if (CMD_PINBOARD_COLOR_BASE..CMD_PINBOARD_COLOR_BASE + PINBOARD_COLOR_PRESETS.len())
                .contains(&control_id)
            {
                let color_idx = control_id - CMD_PINBOARD_COLOR_BASE;
                let hex = PINBOARD_COLOR_PRESETS[color_idx].1;
                let col_id = ctx
                    .context_menu_pinboard_id
                    .lock()
                    .ok()
                    .and_then(|g| g.clone());
                if let (Some(id), Ok(mut ctrl)) = (col_id, ctx.controller.lock()) {
                    let _ = ctrl.set_collection_style(&id, Some(hex), None);
                }
                let _ = InvalidateRect(hwnd, None, false);
                return LRESULT(0);
            }

            let target_idx = ctx
                .context_menu_clip_index
                .lock()
                .ok()
                .and_then(|g| *g)
                .unwrap_or_else(|| ctx.controller.lock().map(|c| c.selected_index).unwrap_or(0));

            if (CMD_CARD_ADD_COLLECTION_BASE..CMD_CARD_ADD_COLLECTION_MAX).contains(&control_id) {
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
                    trigger_panel_celebration(hwnd, ctx, Some(target_idx), None);
                }
                return LRESULT(0);
            }

            match control_id {
                CMD_CARD_COPY => {
                    if let Ok(mut ctrl) = ctx.controller.lock() {
                        let _ = ctrl.copy_clip_by_index(target_idx, false, ctx.clipboard.as_ref());
                    }
                    trigger_panel_celebration(hwnd, ctx, Some(target_idx), None);
                    maybe_hide_after_copy(hwnd, ctx);
                }
                CMD_CARD_COPY_PLAIN => {
                    if let Ok(mut ctrl) = ctx.controller.lock() {
                        let _ = ctrl.copy_clip_by_index(target_idx, true, ctx.clipboard.as_ref());
                    }
                    trigger_panel_celebration(hwnd, ctx, Some(target_idx), None);
                    maybe_hide_after_copy(hwnd, ctx);
                }
                CMD_CARD_PASTE => {
                    perform_paste_index(hwnd, ctx, target_idx, false);
                }
                CMD_CARD_PASTE_PLAIN => {
                    perform_paste_index(hwnd, ctx, target_idx, true);
                }
                CMD_CARD_TOGGLE_QUEUE => {
                    if let Ok(mut ctrl) = ctx.controller.lock() {
                        let _ = ctrl.toggle_queue_clip_by_index(target_idx);
                    }
                    trigger_panel_celebration(hwnd, ctx, Some(target_idx), None);
                }
                CMD_CARD_NEW_PINBOARD_AND_ADD => {
                    if let Ok(mut ctrl) = ctx.controller.lock() {
                        if let Ok(col_id) = ctrl.create_quick_pinboard() {
                            let _ = ctrl.add_clip_by_index_to_collection(target_idx, &col_id);
                        }
                    }
                    trigger_panel_celebration(hwnd, ctx, Some(target_idx), None);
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
                CMD_CARD_DETAIL => {
                    if let Ok(mut ctrl) = ctx.controller.lock() {
                        let _ = ctrl.open_detail_by_index(target_idx);
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                }
                CMD_CARD_EDIT => {
                    open_inline_edit_for_index(hwnd, ctx, target_idx);
                }
                CMD_CARD_TOGGLE_PIN => {
                    if let Ok(mut ctrl) = ctx.controller.lock() {
                        let _ = ctrl.toggle_pin_by_index(target_idx);
                    }
                    trigger_panel_celebration(hwnd, ctx, Some(target_idx), None);
                }
                CMD_CARD_TRANSFORM_STRIP_URL => {
                    if let Ok(mut ctrl) = ctx.controller.lock() {
                        let _ = ctrl.apply_transform_by_index(
                            target_idx,
                            TextTransform::StripTrackingUrl,
                            ctx.clipboard.as_ref(),
                        );
                    }
                    trigger_panel_celebration(hwnd, ctx, Some(target_idx), None);
                    maybe_hide_after_copy(hwnd, ctx);
                }
                CMD_CARD_TRANSFORM_TRIM => {
                    if let Ok(mut ctrl) = ctx.controller.lock() {
                        let _ = ctrl.apply_transform_by_index(
                            target_idx,
                            TextTransform::TrimWhitespace,
                            ctx.clipboard.as_ref(),
                        );
                    }
                    trigger_panel_celebration(hwnd, ctx, Some(target_idx), None);
                    maybe_hide_after_copy(hwnd, ctx);
                }
                CMD_CARD_TRANSFORM_UPPER => {
                    if let Ok(mut ctrl) = ctx.controller.lock() {
                        let _ = ctrl.apply_transform_by_index(
                            target_idx,
                            TextTransform::Uppercase,
                            ctx.clipboard.as_ref(),
                        );
                    }
                    trigger_panel_celebration(hwnd, ctx, Some(target_idx), None);
                    maybe_hide_after_copy(hwnd, ctx);
                }
                CMD_CARD_TRANSFORM_LOWER => {
                    if let Ok(mut ctrl) = ctx.controller.lock() {
                        let _ = ctrl.apply_transform_by_index(
                            target_idx,
                            TextTransform::Lowercase,
                            ctx.clipboard.as_ref(),
                        );
                    }
                    trigger_panel_celebration(hwnd, ctx, Some(target_idx), None);
                    maybe_hide_after_copy(hwnd, ctx);
                }
                CMD_CARD_SAVE_VAULT => {
                    if let Ok(mut ctrl) = ctx.controller.lock() {
                        let _ = ctrl.save_clip_to_vault(target_idx);
                    }
                    trigger_panel_celebration(hwnd, ctx, Some(target_idx), None);
                }
                CMD_CARD_DELETE => {
                    if let Ok(mut ctrl) = ctx.controller.lock() {
                        let _ = ctrl.delete_clip_by_index(target_idx);
                    }
                    trigger_panel_celebration(hwnd, ctx, None, None);
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_KEYUP => {
            let vk = wparam.0 as u16;
            if vk == VK_CONTROL.0 {
                if let Ok(mut r) = ctx.renderer.lock() {
                    if r.set_ctrl_held(false) {
                        wake_anim_timer(hwnd, ctx);
                    }
                }
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u16;
            let ctrl_down = (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0;
            let shift_down = (GetKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0;

            // Track Ctrl press for staggered Ctrl+1..Ctrl+9 badge reveal
            if vk == VK_CONTROL.0 || ctrl_down {
                if let Ok(mut r) = ctx.renderer.lock() {
                    if r.set_ctrl_held(true) {
                        wake_anim_timer(hwnd, ctx);
                    }
                }
                if vk == VK_CONTROL.0 {
                    return LRESULT(0);
                }
            }

            if ctrl_down && vk == VK_OEM_COMMA.0 {
                let _ = ctx.settings_host.open(
                    Arc::clone(&ctx.controller),
                    hwnd,
                    ctx.system_dark.load(Ordering::Relaxed),
                );
                return LRESULT(0);
            }

            // Ctrl+F expands & focuses Morphing Search Capsule immediately.
            if ctrl_down && vk == b'F' as u16 {
                expand_and_focus_search(hwnd, ctx);
                return LRESULT(0);
            }

            // Ctrl+I opens/toggles Detail Inspector.
            if ctrl_down && vk == b'I' as u16 {
                if let Ok(mut ctrl) = ctx.controller.lock() {
                    if ctrl.detail_clip_id.is_some() {
                        ctrl.detail_clip_id = None;
                    } else {
                        let idx = ctrl.selected_index;
                        let _ = ctrl.open_detail_by_index(idx);
                    }
                }
                let _ = InvalidateRect(hwnd, None, false);
                return LRESULT(0);
            }

            // Ctrl+E opens Inline Text Editor.
            if ctrl_down && vk == b'E' as u16 {
                let idx = ctx.controller.lock().map(|c| c.selected_index).unwrap_or(0);
                open_inline_edit_for_index(hwnd, ctx, idx);
                return LRESULT(0);
            }

            // Ctrl+Shift+Q toggles selected clip in Paste Queue; Ctrl+Q pastes next in queue.
            if ctrl_down && vk == b'Q' as u16 {
                if shift_down {
                    let idx = if let Ok(mut ctrl) = ctx.controller.lock() {
                        let i = ctrl.selected_index;
                        let _ = ctrl.toggle_queue_clip_by_index(i);
                        Some(i)
                    } else {
                        None
                    };
                    trigger_panel_celebration(hwnd, ctx, idx, None);
                } else {
                    perform_paste_next_queue(hwnd, ctx, false);
                }
                return LRESULT(0);
            }

            // PastePal 1:1 instant quick-paste: Ctrl+1..Ctrl+9 (Shift inverts plain text).
            if ctrl_down && (b'1' as u16..=b'9' as u16).contains(&vk) {
                let slot = (vk - b'1' as u16) as usize;
                perform_paste_index(hwnd, ctx, slot, shift_down);
                return LRESULT(0);
            }

            // Enter / Shift+Enter pastes selected clip (or copies selected Vault secret).
            if vk == VK_RETURN.0 {
                let vault_copy = ctx
                    .controller
                    .lock()
                    .map(|c| c.active_tab == ActiveTab::Vault && c.vault_session.is_unlocked())
                    .unwrap_or(false);
                if vault_copy {
                    let copied = if let Ok(mut ctrl) = ctx.controller.lock() {
                        let idx = ctrl.selected_index;
                        ctrl.copy_vault_item_by_index(idx, ctx.clipboard.as_ref())
                            .unwrap_or(false)
                    } else {
                        false
                    };
                    if copied {
                        trigger_panel_celebration(hwnd, ctx, None, None);
                        maybe_hide_after_copy(hwnd, ctx);
                    }
                } else {
                    perform_paste(hwnd, ctx, shift_down);
                }
                return LRESULT(0);
            }

            // Ctrl+Shift+L immediately locks Vault from anywhere in the dock (ADR-041).
            if ctrl_down && shift_down && vk == b'L' as u16 {
                let locked_now = if let Ok(mut ctrl) = ctx.controller.lock() {
                    if ctrl.vault_session.is_unlocked() {
                        ctrl.lock_vault();
                        true
                    } else {
                        false
                    }
                } else {
                    false
                };
                if locked_now {
                    trigger_panel_celebration(hwnd, ctx, None, None);
                }
                return LRESULT(0);
            }

            // Ctrl+C / Ctrl+Shift+C copies selected clip (or unlocked Vault secret) and auto-closes.
            if ctrl_down && vk == b'C' as u16 {
                let (copied, idx) = if let Ok(mut ctrl) = ctx.controller.lock() {
                    let i = ctrl.selected_index;
                    if ctrl.active_tab == ActiveTab::Vault {
                        let ok = ctrl
                            .copy_vault_item_by_index(i, ctx.clipboard.as_ref())
                            .unwrap_or(false);
                        (ok, None)
                    } else {
                        let ok = ctrl
                            .copy_clip_by_index(i, shift_down, ctx.clipboard.as_ref())
                            .is_ok();
                        (ok, Some(i))
                    }
                } else {
                    (false, None)
                };
                if copied {
                    trigger_panel_celebration(hwnd, ctx, idx, None);
                    maybe_hide_after_copy(hwnd, ctx);
                }
                return LRESULT(0);
            }

            // Tab / Shift+Tab / Ctrl+[ / Ctrl+] cycles tabs.
            if vk == VK_TAB.0 || (ctrl_down && (vk == VK_OEM_4.0 || vk == VK_OEM_6.0)) {
                let go_prev = (vk == VK_TAB.0 && shift_down) || (ctrl_down && vk == VK_OEM_4.0);
                let reduce_motion = if let Ok(mut ctrl) = ctx.controller.lock() {
                    if go_prev {
                        let _ = ctrl.cycle_tab_prev();
                    } else {
                        let _ = ctrl.cycle_tab_next();
                    }
                    ctrl.reduce_motion
                } else {
                    false
                };
                if let Ok(mut renderer) = ctx.renderer.lock() {
                    renderer.reset_scroll(reduce_motion);
                }
                wake_anim_timer(hwnd, ctx);
                return LRESULT(0);
            }

            let mut needs_scroll_sync = false;
            let mut celebrate_card: Option<Option<usize>> = None;

            if let Ok(mut ctrl) = ctx.controller.lock() {
                if vk == VK_HOME.0 || (ctrl_down && vk == VK_LEFT.0) {
                    ctrl.select_first();
                    let rm = ctrl.reduce_motion;
                    if let Ok(mut renderer) = ctx.renderer.lock() {
                        renderer.reset_scroll(rm);
                    }
                    wake_anim_timer(hwnd, ctx);
                } else if ctrl_down && vk == VK_RIGHT.0 {
                    let len = ctrl.visible_clips.len();
                    if len > 0 {
                        ctrl.selected_index = len - 1;
                    }
                    needs_scroll_sync = true;
                } else if vk == VK_LEFT.0 || vk == VK_UP.0 {
                    ctrl.select_prev();
                    needs_scroll_sync = true;
                } else if vk == VK_RIGHT.0 || vk == VK_DOWN.0 {
                    ctrl.select_next();
                    needs_scroll_sync = true;
                } else if vk == VK_SPACE.0 {
                    ctrl.toggle_quick_look();
                } else if vk == VK_ESCAPE.0 {
                    let rename_open = ctx
                        .renderer
                        .lock()
                        .map(|r| r.pinboard_rename_id.is_some())
                        .unwrap_or(false);
                    if rename_open {
                        drop(ctrl);
                        cancel_pinboard_rename(hwnd, ctx);
                        return LRESULT(0);
                    }
                    let was_search_expanded = ctrl.search_expanded;
                    let had_search_query = !ctrl.search_query.is_empty();
                    let was_edit_open = ctrl.edit_clip_id.is_some();
                    let _ = ctrl.handle_escape();
                    let cleared_query = had_search_query && ctrl.search_query.is_empty();
                    let collapsed_search = was_search_expanded && !ctrl.search_expanded;
                    let rm = ctrl.reduce_motion;
                    let now_hidden = !ctrl.panel_visible;
                    if was_edit_open && ctrl.edit_clip_id.is_none() {
                        hide_overlay_edits(ctx);
                    }
                    if collapsed_search {
                        if let Ok(mut r) = ctx.renderer.lock() {
                            r.set_search_expanded(false, rm);
                        }
                    }
                    drop(ctrl);
                    if cleared_query || collapsed_search {
                        let edit_hwnd = ctx.search_edit.lock().ok().and_then(|g| *g);
                        if let Some(edit) = edit_hwnd {
                            if cleared_query {
                                let _ = SetWindowTextW(edit, w!(""));
                            }
                            if collapsed_search {
                                let _ = ShowWindow(edit, SW_HIDE);
                            }
                        }
                        if collapsed_search {
                            if let Ok(mut slot) = ctx.last_search_rect.lock() {
                                *slot = None;
                            }
                            wake_anim_timer(hwnd, ctx);
                        }
                    }
                    if now_hidden {
                        hide_panel_hwnd(hwnd, ctx);
                        return LRESULT(0);
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                    return LRESULT(0);
                } else if vk == VK_DELETE.0 || vk == VK_BACK.0 {
                    let _ = ctrl.delete_selected();
                    celebrate_card = Some(None);
                } else if ctrl_down && vk == b'L' as u16 {
                    if shift_down || ctrl.active_tab == ActiveTab::Vault {
                        ctrl.lock_vault();
                        celebrate_card = Some(None);
                    } else {
                        let idx = ctrl.selected_index;
                        let _ = ctrl.toggle_pin();
                        celebrate_card = Some(Some(idx));
                    }
                } else if ctrl_down && vk == b'P' as u16 {
                    let pinned = ctrl.toggle_panel_pinned();
                    ctrl.toast_message = Some(if pinned {
                        "Panel pinned (stays open on paste)".to_string()
                    } else {
                        "Panel unpinned".to_string()
                    });
                    celebrate_card = Some(None);
                } else if ctrl_down && vk == b'Z' as u16 {
                    let _ = ctrl.undo_delete();
                    celebrate_card = Some(None);
                } else if ctrl_down && vk == b'U' as u16 {
                    let idx = ctrl.selected_index;
                    if ctrl.strip_selected_url().ok().flatten().is_some() {
                        celebrate_card = Some(Some(idx));
                    }
                } else if ctrl_down && vk == b'S' as u16 {
                    if ctrl
                        .save_ephemeral_secret_to_vault()
                        .ok()
                        .flatten()
                        .is_some()
                    {
                        celebrate_card = Some(None);
                    }
                } else if ctrl_down && vk == b'0' as u16 {
                    let _ = ctrl.select_collection_index(0);
                    let rm = ctrl.reduce_motion;
                    if let Ok(mut renderer) = ctx.renderer.lock() {
                        renderer.reset_scroll(rm);
                    }
                    wake_anim_timer(hwnd, ctx);
                }
            }

            if needs_scroll_sync {
                ensure_selected_visible_and_wake(hwnd, ctx);
            } else if let Some(card_idx) = celebrate_card {
                trigger_panel_celebration(hwnd, ctx, card_idx, None);
            } else {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let _ = BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let width = (rc.right - rc.left).max(1) as u32;
            let height = (rc.bottom - rc.top).max(1) as u32;
            let mut render_err = false;
            if let (Ok(ctrl), Ok(mut renderer)) = (ctx.controller.lock(), ctx.renderer.lock()) {
                if renderer
                    .render(
                        hwnd,
                        width,
                        height,
                        &ctrl,
                        ctx.system_dark.load(Ordering::Relaxed),
                        ctx.dwm_acrylic_active.load(Ordering::Relaxed),
                    )
                    .is_err()
                {
                    render_err = true;
                }
            }
            sync_search_edit_hwnd(ctx);
            sync_overlay_edits_hwnd(ctx);
            let _ = EndPaint(hwnd, &ps);
            // Recover immediately if D2D render target was lost (sleep/RDP/UAC/GPU reset).
            if render_err {
                let _ = PostMessageW(hwnd, WM_GLAZE_FRAME_TICK, WPARAM(0), LPARAM(0));
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            stop_anim_timer(hwnd, ctx);
            if let Ok(mut slot) = ctx.edit_bg_brush.lock() {
                if let Some((_, old)) = slot.take() {
                    let _ = DeleteObject(HGDIOBJ(old as *mut c_void));
                }
            }
            if let Ok(mut slot) = ctx.edit_font.lock() {
                if let Some(old_font) = slot.take() {
                    let _ = DeleteObject(HGDIOBJ(old_font as *mut c_void));
                }
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
