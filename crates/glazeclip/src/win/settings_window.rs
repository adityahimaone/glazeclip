//! Native Win32 + Direct2D Settings window (`760x520`) for GlazeClip v0.2.
//! Allocated on open (`Ctrl+,`, `⚙️` button, or tray menu `Settings…`) and destroyed
//! on close (`0` idle RAM), persisting changes live via `AppController`.

use std::sync::{Arc, Mutex};

use glaze_core::theme::{
    AccentPreset, ColorMode, GlazeTheme, PanelEdge, PanelFrameMode, ShelfDensity,
};
use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{D2D_RECT_F, D2D_SIZE_U};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Factory, ID2D1HwndRenderTarget, D2D1_FACTORY_TYPE_SINGLE_THREADED,
    D2D1_HWND_RENDER_TARGET_PROPERTIES, D2D1_PRESENT_OPTIONS_NONE, D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD,
};
use windows::Win32::Graphics::Gdi::{InvalidateRect, ValidateRect};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetSystemMetrics,
    GetWindowLongPtrW, IsWindow, PostMessageW, RegisterClassW, SetForegroundWindow,
    SetWindowLongPtrW, ShowWindow, CREATESTRUCTW, GWLP_USERDATA, SM_CXSCREEN, SM_CYSCREEN,
    SW_SHOWNORMAL, WM_CLOSE, WM_DESTROY, WM_LBUTTONUP, WM_NCCREATE, WM_PAINT, WM_SIZE, WNDCLASSW,
    WS_CAPTION, WS_OVERLAPPED, WS_SYSMENU, WS_VISIBLE,
};

use crate::controller::AppController;
use crate::settings::SettingsSection;
use crate::win::panel::{apply_dwm_glass, WM_GLAZE_SETTINGS_CHANGED};
use crate::win::render::{
    create_hwnd_render_target, create_solid_brush, create_text_format, draw_text, rgba_to_d2d,
    HitRect,
};
use crate::win::tray::set_launch_at_login;

/// Fixed dimensions for the native Settings window.
pub const SETTINGS_WIDTH: i32 = 760;
pub const SETTINGS_HEIGHT: i32 = 520;
const SIDEBAR_WIDTH: f32 = 188.0;

#[derive(Debug, Clone)]
enum SettingsAction {
    SelectSection(SettingsSection),
    ToggleLaunchAtLogin,
    ToggleAlwaysPlainText,
    ToggleAutoStripUrl,
    SetMaxHistory(usize),
    ClearUnpinnedHistory,
    SetTheme(GlazeTheme),
    SetColorMode(ColorMode),
    SetAccent(AccentPreset),
    SetPanelEdge(PanelEdge),
    SetFrameMode(PanelFrameMode),
    SetDensity(ShelfDensity),
    TogglePanelPinned,
    CreateQuickPinboard,
    DeletePinboard(String),
    TogglePauseRecording,
    LockVaultNow,
    GeneratePairingOffer,
    CheckForUpdates,
}

struct SettingsRenderer {
    d2d_factory: ID2D1Factory,
    _dwrite_factory: IDWriteFactory,
    target: Option<ID2D1HwndRenderTarget>,
    font_heading: IDWriteTextFormat,
    font_label: IDWriteTextFormat,
    font_body: IDWriteTextFormat,
    font_badge: IDWriteTextFormat,
    hits: Vec<HitRect<SettingsAction>>,
}

impl SettingsRenderer {
    fn new() -> Result<Self, String> {
        let d2d_factory: ID2D1Factory = unsafe {
            D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)
                .map_err(|e| format!("D2D1CreateFactory(settings) failed: {e}"))?
        };
        let dwrite_factory: IDWriteFactory = unsafe {
            DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)
                .map_err(|e| format!("DWriteCreateFactory(settings) failed: {e}"))?
        };

        let font_heading = create_text_format(
            &dwrite_factory,
            w!("Segoe UI Variable"),
            DWRITE_FONT_WEIGHT_BOLD,
            16.0,
        )?;
        let font_label = create_text_format(
            &dwrite_factory,
            w!("Segoe UI Variable"),
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            12.5,
        )?;
        let font_body = create_text_format(
            &dwrite_factory,
            w!("Segoe UI Variable"),
            DWRITE_FONT_WEIGHT_NORMAL,
            12.0,
        )?;
        let font_badge = create_text_format(
            &dwrite_factory,
            w!("Segoe UI Variable"),
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            11.0,
        )?;

        Ok(Self {
            d2d_factory,
            _dwrite_factory: dwrite_factory,
            target: None,
            font_heading,
            font_label,
            font_body,
            font_badge,
            hits: Vec::new(),
        })
    }

    fn ensure_target(&mut self, hwnd: HWND, width: u32, height: u32) -> Result<(), String> {
        let size = D2D_SIZE_U {
            width: width.max(1),
            height: height.max(1),
        };
        if let Some(ref target) = self.target {
            unsafe {
                let _ = target.Resize(&size);
            }
            return Ok(());
        }
        let hwnd_props = D2D1_HWND_RENDER_TARGET_PROPERTIES {
            hwnd,
            pixelSize: size,
            presentOptions: D2D1_PRESENT_OPTIONS_NONE,
        };
        let target = unsafe { create_hwnd_render_target(&self.d2d_factory, &hwnd_props)? };
        self.target = Some(target);
        Ok(())
    }

    fn hit_test(&self, x: f32, y: f32) -> Option<SettingsAction> {
        self.hits
            .iter()
            .find(|h| h.contains(x, y))
            .map(|h| h.target.clone())
    }

    fn render(
        &mut self,
        hwnd: HWND,
        width: u32,
        height: u32,
        ctrl: &AppController,
        system_dark: bool,
    ) -> Result<(), String> {
        self.ensure_target(hwnd, width, height)?;
        self.hits.clear();

        let w = width as f32;
        let h = height as f32;
        let palette = ctrl.palette(system_dark);

        let target = match self.target.as_ref() {
            Some(t) => t.clone(),
            None => return Ok(()),
        };

        unsafe {
            target.BeginDraw();
            let clear = rgba_to_d2d(palette.panel_bg, Some(1.0));
            target.Clear(Some(&clear));

            let Ok(sidebar_bg) = create_solid_brush(&target, &rgba_to_d2d(palette.card_bg, None))
            else {
                let _ = target.EndDraw(None, None);
                return Ok(());
            };
            let Ok(border_brush) =
                create_solid_brush(&target, &rgba_to_d2d(palette.panel_border, None))
            else {
                let _ = target.EndDraw(None, None);
                return Ok(());
            };
            let Ok(pill_idle) =
                create_solid_brush(&target, &rgba_to_d2d(palette.chrome_pill_bg, None))
            else {
                let _ = target.EndDraw(None, None);
                return Ok(());
            };
            let Ok(pill_active) =
                create_solid_brush(&target, &rgba_to_d2d(palette.accent, Some(0.28)))
            else {
                let _ = target.EndDraw(None, None);
                return Ok(());
            };
            let Ok(fg_primary) =
                create_solid_brush(&target, &rgba_to_d2d(palette.text_primary, None))
            else {
                let _ = target.EndDraw(None, None);
                return Ok(());
            };
            let Ok(fg_secondary) =
                create_solid_brush(&target, &rgba_to_d2d(palette.text_secondary, None))
            else {
                let _ = target.EndDraw(None, None);
                return Ok(());
            };

            // Sidebar background & divider
            target.FillRectangle(
                &D2D_RECT_F {
                    left: 0.0,
                    top: 0.0,
                    right: SIDEBAR_WIDTH,
                    bottom: h,
                },
                &sidebar_bg,
            );
            target.FillRectangle(
                &D2D_RECT_F {
                    left: SIDEBAR_WIDTH,
                    top: 0.0,
                    right: SIDEBAR_WIDTH + 1.0,
                    bottom: h,
                },
                &border_brush,
            );

            draw_text(
                &target,
                "GlazeClip Settings",
                &self.font_label,
                D2D_RECT_F {
                    left: 16.0,
                    top: 16.0,
                    right: SIDEBAR_WIDTH - 12.0,
                    bottom: 40.0,
                },
                &fg_primary,
            );

            let mut sy = 50.0;
            for &section in SettingsSection::all() {
                let active = ctrl.active_settings_section == section;
                let rect = D2D_RECT_F {
                    left: 12.0,
                    top: sy,
                    right: SIDEBAR_WIDTH - 12.0,
                    bottom: sy + 34.0,
                };
                if active {
                    target.FillRoundedRectangle(
                        &D2D1_ROUNDED_RECT {
                            rect,
                            radiusX: palette.inner_radius,
                            radiusY: palette.inner_radius,
                        },
                        &pill_active,
                    );
                }
                draw_text(
                    &target,
                    section.display_name(),
                    &self.font_label,
                    D2D_RECT_F {
                        left: rect.left + 10.0,
                        top: rect.top + 8.0,
                        right: rect.right - 8.0,
                        bottom: rect.bottom,
                    },
                    if active { &fg_primary } else { &fg_secondary },
                );
                self.hits.push(HitRect {
                    rect,
                    target: SettingsAction::SelectSection(section),
                });
                sy += 40.0;
            }

            // Content pane
            let content_left = SIDEBAR_WIDTH + 24.0;
            let content_right = (w - 24.0).max(content_left + 120.0);
            let section = ctrl.active_settings_section;
            draw_text(
                &target,
                section.display_name(),
                &self.font_heading,
                D2D_RECT_F {
                    left: content_left,
                    top: 18.0,
                    right: content_right,
                    bottom: 46.0,
                },
                &fg_primary,
            );

            let mut cy = 60.0;
            let mut add_pill =
                |x: f32, y: f32, pw: f32, label: &str, active: bool, action: SettingsAction| {
                    let rect = D2D_RECT_F {
                        left: x,
                        top: y,
                        right: x + pw,
                        bottom: y + 30.0,
                    };
                    target.FillRoundedRectangle(
                        &D2D1_ROUNDED_RECT {
                            rect,
                            radiusX: palette.inner_radius,
                            radiusY: palette.inner_radius,
                        },
                        if active { &pill_active } else { &pill_idle },
                    );
                    draw_text(
                        &target,
                        label,
                        &self.font_badge,
                        D2D_RECT_F {
                            left: rect.left + 10.0,
                            top: rect.top + 7.0,
                            right: rect.right - 6.0,
                            bottom: rect.bottom,
                        },
                        if active { &fg_primary } else { &fg_secondary },
                    );
                    self.hits.push(HitRect {
                        rect,
                        target: action,
                    });
                };

            match section {
                SettingsSection::General => {
                    let toggle_label = |name: &str, on: bool| {
                        format!("{}: {}", name, if on { "ON" } else { "OFF" })
                    };
                    add_pill(
                        content_left,
                        cy,
                        260.0,
                        &toggle_label("Launch at Login", ctrl.settings.launch_at_login),
                        ctrl.settings.launch_at_login,
                        SettingsAction::ToggleLaunchAtLogin,
                    );
                    cy += 40.0;
                    add_pill(
                        content_left,
                        cy,
                        260.0,
                        &toggle_label("Always Paste Plain Text", ctrl.settings.always_plain_text),
                        ctrl.settings.always_plain_text,
                        SettingsAction::ToggleAlwaysPlainText,
                    );
                    cy += 40.0;
                    add_pill(
                        content_left,
                        cy,
                        260.0,
                        &toggle_label(
                            "Auto-Strip Tracking URLs",
                            ctrl.settings.auto_strip_tracking_url,
                        ),
                        ctrl.settings.auto_strip_tracking_url,
                        SettingsAction::ToggleAutoStripUrl,
                    );
                    cy += 48.0;

                    draw_text(
                        &target,
                        "Max History Clips",
                        &self.font_label,
                        D2D_RECT_F {
                            left: content_left,
                            top: cy,
                            right: content_right,
                            bottom: cy + 22.0,
                        },
                        &fg_secondary,
                    );
                    cy += 26.0;
                    let mut hx = content_left;
                    for &limit in &[250usize, 500, 1000, 2500] {
                        add_pill(
                            hx,
                            cy,
                            72.0,
                            &limit.to_string(),
                            ctrl.settings.max_history_clips == limit,
                            SettingsAction::SetMaxHistory(limit),
                        );
                        hx += 80.0;
                    }
                    cy += 48.0;
                    add_pill(
                        content_left,
                        cy,
                        210.0,
                        "Clear Unpinned History",
                        false,
                        SettingsAction::ClearUnpinnedHistory,
                    );
                }
                SettingsSection::Appearance => {
                    draw_text(
                        &target,
                        "Theme",
                        &self.font_label,
                        D2D_RECT_F {
                            left: content_left,
                            top: cy,
                            right: content_right,
                            bottom: cy + 22.0,
                        },
                        &fg_secondary,
                    );
                    cy += 26.0;
                    let mut tx = content_left;
                    for &theme in GlazeTheme::all() {
                        let pw = 122.0;
                        if tx + pw > content_right {
                            tx = content_left;
                            cy += 38.0;
                        }
                        add_pill(
                            tx,
                            cy,
                            pw,
                            theme.display_name(),
                            ctrl.settings.theme == theme,
                            SettingsAction::SetTheme(theme),
                        );
                        tx += pw + 8.0;
                    }
                    cy += 46.0;

                    draw_text(
                        &target,
                        "Color Mode",
                        &self.font_label,
                        D2D_RECT_F {
                            left: content_left,
                            top: cy,
                            right: content_right,
                            bottom: cy + 22.0,
                        },
                        &fg_secondary,
                    );
                    cy += 26.0;
                    let mut mx = content_left;
                    for mode in [ColorMode::System, ColorMode::Dark, ColorMode::Light] {
                        add_pill(
                            mx,
                            cy,
                            92.0,
                            mode.display_name(),
                            ctrl.settings.color_mode == mode,
                            SettingsAction::SetColorMode(mode),
                        );
                        mx += 100.0;
                    }
                    cy += 46.0;

                    draw_text(
                        &target,
                        "Accent Color",
                        &self.font_label,
                        D2D_RECT_F {
                            left: content_left,
                            top: cy,
                            right: content_right,
                            bottom: cy + 22.0,
                        },
                        &fg_secondary,
                    );
                    cy += 26.0;
                    let mut ax = content_left;
                    for &accent in AccentPreset::all() {
                        let pw = 80.0;
                        if ax + pw > content_right {
                            ax = content_left;
                            cy += 38.0;
                        }
                        add_pill(
                            ax,
                            cy,
                            pw,
                            accent.display_name(),
                            ctrl.settings.accent == accent,
                            SettingsAction::SetAccent(accent),
                        );
                        ax += pw + 8.0;
                    }
                }
                SettingsSection::PanelDock => {
                    draw_text(
                        &target,
                        "Dock Edge",
                        &self.font_label,
                        D2D_RECT_F {
                            left: content_left,
                            top: cy,
                            right: content_right,
                            bottom: cy + 22.0,
                        },
                        &fg_secondary,
                    );
                    cy += 26.0;
                    let mut ex = content_left;
                    for &edge in PanelEdge::all() {
                        add_pill(
                            ex,
                            cy,
                            90.0,
                            edge.display_name(),
                            ctrl.settings.panel_edge == edge,
                            SettingsAction::SetPanelEdge(edge),
                        );
                        ex += 98.0;
                    }
                    cy += 46.0;

                    draw_text(
                        &target,
                        "Frame Mode",
                        &self.font_label,
                        D2D_RECT_F {
                            left: content_left,
                            top: cy,
                            right: content_right,
                            bottom: cy + 22.0,
                        },
                        &fg_secondary,
                    );
                    cy += 26.0;
                    let mut fx = content_left;
                    for mode in [PanelFrameMode::FloatingDeck, PanelFrameMode::FlushDocked] {
                        add_pill(
                            fx,
                            cy,
                            140.0,
                            mode.display_name(),
                            ctrl.settings.frame_mode == mode,
                            SettingsAction::SetFrameMode(mode),
                        );
                        fx += 148.0;
                    }
                    cy += 46.0;

                    draw_text(
                        &target,
                        "Shelf Density",
                        &self.font_label,
                        D2D_RECT_F {
                            left: content_left,
                            top: cy,
                            right: content_right,
                            bottom: cy + 22.0,
                        },
                        &fg_secondary,
                    );
                    cy += 26.0;
                    let mut dx = content_left;
                    for density in [
                        ShelfDensity::Compact,
                        ShelfDensity::Comfortable,
                        ShelfDensity::Spacious,
                    ] {
                        add_pill(
                            dx,
                            cy,
                            112.0,
                            density.display_name(),
                            ctrl.settings.density == density,
                            SettingsAction::SetDensity(density),
                        );
                        dx += 120.0;
                    }
                    cy += 46.0;

                    let pin_label = format!(
                        "Keep Panel Pinned: {}",
                        if ctrl.settings.panel_pinned {
                            "ON"
                        } else {
                            "OFF"
                        }
                    );
                    add_pill(
                        content_left,
                        cy,
                        220.0,
                        &pin_label,
                        ctrl.settings.panel_pinned,
                        SettingsAction::TogglePanelPinned,
                    );
                }
                SettingsSection::Pinboards => {
                    add_pill(
                        content_left,
                        cy,
                        160.0,
                        "+ New Pinboard",
                        true,
                        SettingsAction::CreateQuickPinboard,
                    );
                    cy += 44.0;
                    if ctrl.collections.is_empty() {
                        draw_text(
                            &target,
                            "No pinboards yet. Click '+ New Pinboard' to create one.",
                            &self.font_body,
                            D2D_RECT_F {
                                left: content_left,
                                top: cy,
                                right: content_right,
                                bottom: cy + 28.0,
                            },
                            &fg_secondary,
                        );
                    } else {
                        for col in ctrl.collections.iter().take(8) {
                            draw_text(
                                &target,
                                &col.collection.name,
                                &self.font_label,
                                D2D_RECT_F {
                                    left: content_left,
                                    top: cy + 5.0,
                                    right: content_right - 90.0,
                                    bottom: cy + 28.0,
                                },
                                &fg_primary,
                            );
                            add_pill(
                                content_right - 84.0,
                                cy,
                                80.0,
                                "Delete",
                                false,
                                SettingsAction::DeletePinboard(col.collection.id.clone()),
                            );
                            cy += 38.0;
                        }
                    }
                }
                SettingsSection::PrivacyVault => {
                    let pause_label = format!(
                        "Pause Clipboard Recording: {}",
                        if ctrl.policy.paused { "ON" } else { "OFF" }
                    );
                    add_pill(
                        content_left,
                        cy,
                        260.0,
                        &pause_label,
                        ctrl.policy.paused,
                        SettingsAction::TogglePauseRecording,
                    );
                    cy += 44.0;

                    let vault_status = if ctrl.vault_session.is_locked() {
                        "Vault Status: Locked"
                    } else {
                        "Vault Status: Unlocked"
                    };
                    draw_text(
                        &target,
                        vault_status,
                        &self.font_label,
                        D2D_RECT_F {
                            left: content_left,
                            top: cy,
                            right: content_right,
                            bottom: cy + 24.0,
                        },
                        &fg_primary,
                    );
                    cy += 30.0;
                    add_pill(
                        content_left,
                        cy,
                        150.0,
                        "Lock Vault Now",
                        false,
                        SettingsAction::LockVaultNow,
                    );
                    cy += 46.0;
                    let policy_info = format!(
                        "Vault Idle Auto-Lock: {}s\nClipboard Secret Auto-Clear: {}s",
                        ctrl.settings.vault_idle_secs, ctrl.settings.vault_clear_secs
                    );
                    draw_text(
                        &target,
                        &policy_info,
                        &self.font_body,
                        D2D_RECT_F {
                            left: content_left,
                            top: cy,
                            right: content_right,
                            bottom: cy + 56.0,
                        },
                        &fg_secondary,
                    );
                }
                SettingsSection::SyncUpdates => {
                    let device_info = format!("Device ID: {}", ctrl.device_id);
                    draw_text(
                        &target,
                        &device_info,
                        &self.font_label,
                        D2D_RECT_F {
                            left: content_left,
                            top: cy,
                            right: content_right,
                            bottom: cy + 24.0,
                        },
                        &fg_primary,
                    );
                    cy += 32.0;

                    if let Some(ref offer) = ctrl.active_pairing_offer {
                        let code_line = format!("Active Pairing Code: {}", offer.compact_code);
                        draw_text(
                            &target,
                            &code_line,
                            &self.font_body,
                            D2D_RECT_F {
                                left: content_left,
                                top: cy,
                                right: content_right,
                                bottom: cy + 24.0,
                            },
                            &fg_secondary,
                        );
                        cy += 30.0;
                    }
                    add_pill(
                        content_left,
                        cy,
                        200.0,
                        "Generate Pairing Code",
                        false,
                        SettingsAction::GeneratePairingOffer,
                    );
                    cy += 44.0;
                    add_pill(
                        content_left,
                        cy,
                        200.0,
                        "Check for Updates",
                        false,
                        SettingsAction::CheckForUpdates,
                    );
                }
            }

            if let Err(err) = target.EndDraw(None, None) {
                self.target = None;
                return Err(format!("Settings EndDraw failed: {err}"));
            }
        }

        Ok(())
    }
}

struct SettingsWindowContext {
    controller: Arc<Mutex<AppController>>,
    panel_hwnd: HWND,
    host_slot: Arc<Mutex<Option<isize>>>,
    renderer: Mutex<SettingsRenderer>,
    system_dark: bool,
}

/// Zero-idle-RAM manager for the native Win32 + Direct2D Settings window.
/// Allocates the window and Direct2D resources on `open()` and destroys them on close.
pub struct SettingsWindowHost {
    hwnd_slot: Arc<Mutex<Option<isize>>>,
}

impl SettingsWindowHost {
    pub fn new() -> Self {
        Self {
            hwnd_slot: Arc::new(Mutex::new(None)),
        }
    }

    /// Opens the Settings window (or focuses it if already open).
    pub fn open(
        &self,
        controller: Arc<Mutex<AppController>>,
        panel_hwnd: HWND,
        system_dark: bool,
    ) -> Result<(), String> {
        // If already open, bring to foreground.
        if let Ok(slot) = self.hwnd_slot.lock() {
            if let Some(raw) = *slot {
                let existing = HWND(raw as *mut std::ffi::c_void);
                unsafe {
                    if IsWindow(existing).as_bool() {
                        let _ = ShowWindow(existing, SW_SHOWNORMAL);
                        let _ = SetForegroundWindow(existing);
                        return Ok(());
                    }
                }
            }
        }

        let renderer = SettingsRenderer::new()?;
        let ctx = Box::new(SettingsWindowContext {
            controller: Arc::clone(&controller),
            panel_hwnd,
            host_slot: Arc::clone(&self.hwnd_slot),
            renderer: Mutex::new(renderer),
            system_dark,
        });
        let ctx_ptr = Box::into_raw(ctx);

        unsafe {
            let hinstance =
                GetModuleHandleW(None).map_err(|e| format!("GetModuleHandleW failed: {e}"))?;
            let class_name = w!("GlazeClipSettingsClass");

            let wc = WNDCLASSW {
                lpfnWndProc: Some(settings_wnd_proc),
                hInstance: hinstance.into(),
                lpszClassName: class_name,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);

            let screen_w = GetSystemMetrics(SM_CXSCREEN);
            let screen_h = GetSystemMetrics(SM_CYSCREEN);
            let x = ((screen_w - SETTINGS_WIDTH) / 2).max(0);
            let y = ((screen_h - SETTINGS_HEIGHT) / 2).max(0);

            let hwnd = match CreateWindowExW(
                Default::default(),
                class_name,
                w!("GlazeClip Settings"),
                WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_VISIBLE,
                x,
                y,
                SETTINGS_WIDTH,
                SETTINGS_HEIGHT,
                None,
                None,
                hinstance,
                Some(ctx_ptr.cast()),
            ) {
                Ok(h) => h,
                Err(e) => {
                    drop(Box::from_raw(ctx_ptr));
                    return Err(format!("CreateWindowExW(settings) failed: {e}"));
                }
            };

            if let Ok(mut slot) = self.hwnd_slot.lock() {
                *slot = Some(hwnd.0 as isize);
            }
            if let Ok(mut ctrl) = controller.lock() {
                ctrl.settings_open = true;
            }
            let _ = apply_dwm_glass(hwnd, system_dark, true);
            let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
            let _ = SetForegroundWindow(hwnd);
            let _ = InvalidateRect(hwnd, None, false);
        }

        Ok(())
    }
}

impl Default for SettingsWindowHost {
    fn default() -> Self {
        Self::new()
    }
}

unsafe extern "system" fn settings_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NCCREATE {
        let cs = lparam.0 as *const CREATESTRUCTW;
        if !cs.is_null() {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, (*cs).lpCreateParams as isize);
        }
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }

    let ctx_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut SettingsWindowContext;
    if ctx_ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let ctx = &*ctx_ptr;

    match msg {
        WM_SIZE => {
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            let action = ctx.renderer.lock().ok().and_then(|r| r.hit_test(x, y));
            if let Some(action) = action {
                if let Ok(mut ctrl) = ctx.controller.lock() {
                    apply_settings_action(&mut ctrl, action);
                }
                let _ = InvalidateRect(hwnd, None, false);
                let _ = PostMessageW(
                    ctx.panel_hwnd,
                    WM_GLAZE_SETTINGS_CHANGED,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
            LRESULT(0)
        }
        WM_PAINT => {
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let width = (rc.right - rc.left).max(1) as u32;
            let height = (rc.bottom - rc.top).max(1) as u32;
            if let (Ok(ctrl), Ok(mut renderer)) = (ctx.controller.lock(), ctx.renderer.lock()) {
                let _ = renderer.render(hwnd, width, height, &ctrl, ctx.system_dark);
            }
            let _ = ValidateRect(hwnd, None);
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            if let Ok(mut slot) = ctx.host_slot.lock() {
                *slot = None;
            }
            if let Ok(mut ctrl) = ctx.controller.lock() {
                ctrl.settings_open = false;
            }
            let _ = PostMessageW(
                ctx.panel_hwnd,
                WM_GLAZE_SETTINGS_CHANGED,
                WPARAM(0),
                LPARAM(0),
            );
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            drop(Box::from_raw(ctx_ptr));
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn apply_settings_action(ctrl: &mut AppController, action: SettingsAction) {
    match action {
        SettingsAction::SelectSection(section) => {
            ctrl.active_settings_section = section;
        }
        SettingsAction::ToggleLaunchAtLogin => {
            let next = !ctrl.settings.launch_at_login;
            let _ = set_launch_at_login(next);
            ctrl.set_launch_at_login(next);
        }
        SettingsAction::ToggleAlwaysPlainText => {
            let next = !ctrl.settings.always_plain_text;
            ctrl.set_always_plain_text(next);
        }
        SettingsAction::ToggleAutoStripUrl => {
            let next = !ctrl.settings.auto_strip_tracking_url;
            ctrl.set_auto_strip_tracking_url(next);
        }
        SettingsAction::SetMaxHistory(limit) => {
            ctrl.set_max_history_clips(limit);
        }
        SettingsAction::ClearUnpinnedHistory => {
            if let Ok(removed) = ctrl.clear_unpinned_history() {
                ctrl.toast_message = Some(format!("Cleared {removed} unpinned clips"));
            }
        }
        SettingsAction::SetTheme(theme) => {
            ctrl.set_theme(theme);
        }
        SettingsAction::SetColorMode(mode) => {
            ctrl.set_color_mode(mode);
        }
        SettingsAction::SetAccent(accent) => {
            ctrl.set_accent(accent);
        }
        SettingsAction::SetPanelEdge(edge) => {
            ctrl.set_panel_edge(edge);
        }
        SettingsAction::SetFrameMode(mode) => {
            ctrl.set_frame_mode(mode);
        }
        SettingsAction::SetDensity(density) => {
            ctrl.set_density(density);
        }
        SettingsAction::TogglePanelPinned => {
            ctrl.toggle_panel_pinned();
        }
        SettingsAction::CreateQuickPinboard => {
            let _ = ctrl.create_quick_pinboard();
        }
        SettingsAction::DeletePinboard(id) => {
            let _ = ctrl.delete_collection(&id);
        }
        SettingsAction::TogglePauseRecording => {
            ctrl.policy.paused = !ctrl.policy.paused;
        }
        SettingsAction::LockVaultNow => {
            ctrl.lock_vault();
        }
        SettingsAction::GeneratePairingOffer => {
            let _ = ctrl.ensure_pairing_offer(54321);
        }
        SettingsAction::CheckForUpdates => {
            ctrl.toast_message = Some("Checking for signed updates...".to_string());
        }
    }
}
