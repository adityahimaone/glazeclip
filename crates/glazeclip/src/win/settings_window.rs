//! Native Win32 + Direct2D Oyenza-style `Advanced settings` window (`840×580`) for GlazeClip v0.3.
//!
//! Allocated on open (`Ctrl+,`, borderless toolbar gear, or tray menu `Settings…`) and
//! destroyed on close (`0` idle RAM), persisting changes live via `AppController`.
//! Uses `SettingsSurfaces::for_appearance`, a `220px` sidebar with colored `22×22` vector
//! icon tiles + `About` pinned at bottom, General hero card + Apple-style capsule toggle
//! switches, and Appearance 3-column mini-wallpaper Theme Preview Cards. Zero emojis.

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use glaze_core::icons::GlazeIcon;
use glaze_core::model::Rgba;
use glaze_core::spring::{SpringConfig, SpringState};
use glaze_core::theme::{
    AccentPreset, ColorMode, CornerMask, GlazeTheme, PanelEdge, PanelFrameMode, SettingsSurfaces,
    ShelfDensity, ThemePalette,
};
use windows::core::{w, HSTRING};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_COLOR_F, D2D_POINT_2F, D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Factory, ID2D1HwndRenderTarget, ID2D1StrokeStyle, D2D1_ELLIPSE,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_HWND_RENDER_TARGET_PROPERTIES,
    D2D1_PRESENT_OPTIONS_NONE, D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, DeleteObject, EndPaint, InvalidateRect, ScreenToClient, HGDIOBJ, PAINTSTRUCT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, SetFocus, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_CONTROL, VK_ESCAPE,
    VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_MENU, VK_RCONTROL, VK_RETURN, VK_RMENU,
    VK_RSHIFT, VK_RWIN, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetCursorPos,
    GetParent, GetWindowLongPtrW, GetWindowTextLengthW, GetWindowTextW, IsWindow, KillTimer,
    LoadCursorW, PostMessageW, RegisterClassW, SendMessageW, SetCursor, SetForegroundWindow,
    SetTimer, SetWindowLongPtrW, SetWindowPos, SetWindowTextW, ShowWindow, CREATESTRUCTW,
    ES_AUTOHSCROLL, GWLP_USERDATA, GWLP_WNDPROC, HMENU, HTCLIENT, IDC_ARROW, IDC_HAND,
    SWP_NOACTIVATE, SWP_NOZORDER, SW_HIDE, SW_SHOW, SW_SHOWNORMAL, WINDOW_STYLE, WM_APP, WM_CHAR,
    WM_CLOSE, WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCCREATE,
    WM_PAINT, WM_SETCURSOR, WM_SETFONT, WM_SIZE, WM_SYSKEYDOWN, WM_TIMER, WNDCLASSW, WNDPROC,
    WS_BORDER, WS_CAPTION, WS_CHILD, WS_CLIPCHILDREN, WS_MINIMIZEBOX, WS_OVERLAPPED, WS_SYSMENU,
};

use crate::controller::AppController;
use crate::settings::{SettingsSection, WindowsHotkey};
use crate::win::icons::{
    create_directional_rounded_rect, create_round_stroke_style, draw_chevron_up, draw_icon,
};
use crate::win::panel::{
    active_monitor_work_area, apply_dwm_glass, create_ui_edit_font, PINBOARD_COLOR_PRESETS,
    WM_GLAZE_SETTINGS_CHANGED,
};
use crate::win::render::{
    create_hwnd_render_target, create_solid_brush, create_text_format, draw_text, parse_hex_rgba,
    rgba_to_d2d, HitRect,
};
use crate::win::tray::{apply_windows_hotkey, hotkey_status, set_launch_at_login};

/// Fixed Oyenza `Advanced settings` dimensions (`840×580`).
pub const SETTINGS_WIDTH: i32 = 840;
pub const SETTINGS_HEIGHT: i32 = 580;
const SIDEBAR_WIDTH: f32 = 220.0;

/// On-demand 8ms (~120 Hz) Win32 timer ID for capsule switch springs (`KillTimer` on settle).
const SETTINGS_ANIM_TIMER_ID: usize = 9101;
/// Control ID for the inline Pinboard rename `EDIT` box.
const PINBOARD_RENAME_EDIT_ID: usize = 1101;

/// Win32 `WM_MOUSELEAVE` message constant (`0x02A3`).
const WM_MOUSELEAVE: u32 = 0x02A3;

#[derive(Debug, Clone, PartialEq, Eq)]
enum SettingsAction {
    SelectSection(SettingsSection),
    ToggleLaunchAtLogin,
    ToggleAlwaysPlainText,
    ToggleAutoStripUrl,
    ToggleAlwaysShowShortcuts,
    ToggleFetchLinkPreviews,
    ToggleLocalControl,
    ToggleHotkeyRecording,
    SetWindowsHotkey(WindowsHotkey),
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
    CyclePinboardColor(String),
    StartRenamePinboard(String),
    CommitRenamePinboard,
    MovePinboard(String, i32),
    DeletePinboard(String),
    TogglePauseRecording,
    LockVaultNow,
    ToggleTailscaleAutoSync,
    ToggleUniversalClipboard,
    SyncNow,
    GeneratePairingOffer,
    CheckForUpdates,
    InstallUpdate,
}

struct SettingsRenderer {
    d2d_factory: ID2D1Factory,
    _dwrite_factory: IDWriteFactory,
    stroke_style: Option<ID2D1StrokeStyle>,
    target: Option<ID2D1HwndRenderTarget>,
    font_heading: IDWriteTextFormat,
    font_hero: IDWriteTextFormat,
    font_label: IDWriteTextFormat,
    font_body: IDWriteTextFormat,
    font_sub: IDWriteTextFormat,
    font_badge: IDWriteTextFormat,
    hover_pos: Option<(f32, f32)>,
    hits: Vec<HitRect<SettingsAction>>,
    switch_springs: HashMap<&'static str, SpringState>,
    needs_anim: bool,
    renaming_pinboard_id: Option<String>,
    rename_edit_rect: Option<D2D_RECT_F>,
    recording_hotkey: bool,
    hotkey_feedback: Option<String>,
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
        let stroke_style = create_round_stroke_style(&d2d_factory);

        let font_heading = create_text_format(
            &dwrite_factory,
            w!("Segoe UI Variable"),
            DWRITE_FONT_WEIGHT_BOLD,
            19.0,
        )?;
        let font_hero = create_text_format(
            &dwrite_factory,
            w!("Segoe UI Variable"),
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            15.0,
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
        let font_sub = create_text_format(
            &dwrite_factory,
            w!("Segoe UI Variable"),
            DWRITE_FONT_WEIGHT_NORMAL,
            10.5,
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
            stroke_style,
            target: None,
            font_heading,
            font_hero,
            font_label,
            font_body,
            font_sub,
            font_badge,
            hover_pos: None,
            hits: Vec::new(),
            switch_springs: HashMap::new(),
            needs_anim: false,
            renaming_pinboard_id: None,
            rename_edit_rect: None,
            recording_hotkey: false,
            hotkey_feedback: None,
        })
    }

    /// Queries or initializes the `SpringState` for `switch_id`.
    /// On first draw, initializes directly at `on` (`0.0` or `1.0`) so opening Settings
    /// never spuriously animates already-enabled switches.
    fn switch_spring_value(&mut self, switch_id: &'static str, on: bool) -> f32 {
        let desired = if on { 1.0 } else { 0.0 };
        let spring = self
            .switch_springs
            .entry(switch_id)
            .or_insert_with(|| SpringState::new(desired));
        if (spring.target - desired).abs() > 0.01 {
            spring.set_target(desired);
            self.needs_anim = true;
        }
        spring.value.clamp(0.0, 1.0)
    }

    /// Steps every active capsule switch spring using `SpringConfig::SNAPPY` (`120 ms`).
    /// Returns `true` if at least one switch is still animating.
    fn tick_switch_springs(&mut self, dt_secs: f32, reduce_motion: bool) -> bool {
        let mut any_moving = false;
        for spring in self.switch_springs.values_mut() {
            if spring.step(dt_secs, SpringConfig::SNAPPY, reduce_motion) {
                any_moving = true;
            }
        }
        self.needs_anim = any_moving;
        any_moving
    }

    fn take_needs_anim(&mut self) -> bool {
        let v = self.needs_anim;
        self.needs_anim = false;
        v
    }

    fn set_hover_pos(&mut self, pos: Option<(f32, f32)>) -> bool {
        let prev = self.hover_pos.and_then(|(x, y)| self.hit_test(x, y));
        self.hover_pos = pos;
        let next = pos.and_then(|(x, y)| self.hit_test(x, y));
        prev != next
    }

    fn is_hovered(&self, rect: D2D_RECT_F) -> bool {
        self.hover_pos
            .map(|(x, y)| x >= rect.left && x <= rect.right && y >= rect.top && y <= rect.bottom)
            .unwrap_or(false)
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
        self.rename_edit_rect = None;

        let w = width as f32;
        let h = height as f32;
        let active_palette = ctrl.palette(system_dark);
        let surfaces = SettingsSurfaces::for_appearance(active_palette.is_light);

        let target = match self.target.as_ref() {
            Some(t) => t.clone(),
            None => return Ok(()),
        };

        unsafe {
            target.BeginDraw();
            let clear = rgba_to_d2d(surfaces.ground, Some(1.0));
            target.Clear(Some(&clear));

            let Ok(sidebar_bg) = create_solid_brush(&target, &rgba_to_d2d(surfaces.sidebar, None))
            else {
                let _ = target.EndDraw(None, None);
                return Ok(());
            };
            let Ok(group_bg) = create_solid_brush(&target, &rgba_to_d2d(surfaces.group, None))
            else {
                let _ = target.EndDraw(None, None);
                return Ok(());
            };
            let Ok(hover_bg) = create_solid_brush(&target, &rgba_to_d2d(surfaces.hover, None))
            else {
                let _ = target.EndDraw(None, None);
                return Ok(());
            };
            let Ok(rule_brush) = create_solid_brush(&target, &rgba_to_d2d(surfaces.rule, None))
            else {
                let _ = target.EndDraw(None, None);
                return Ok(());
            };
            let Ok(edge_brush) = create_solid_brush(&target, &rgba_to_d2d(surfaces.edge, None))
            else {
                let _ = target.EndDraw(None, None);
                return Ok(());
            };
            let Ok(blue_brush) = create_solid_brush(&target, &rgba_to_d2d(surfaces.blue, None))
            else {
                let _ = target.EndDraw(None, None);
                return Ok(());
            };
            let Ok(fg_primary) =
                create_solid_brush(&target, &rgba_to_d2d(surfaces.text_primary, None))
            else {
                let _ = target.EndDraw(None, None);
                return Ok(());
            };
            let Ok(fg_secondary) =
                create_solid_brush(&target, &rgba_to_d2d(surfaces.text_secondary, None))
            else {
                let _ = target.EndDraw(None, None);
                return Ok(());
            };
            let Ok(fg_muted) = create_solid_brush(&target, &rgba_to_d2d(surfaces.text_muted, None))
            else {
                let _ = target.EndDraw(None, None);
                return Ok(());
            };
            let Ok(white_brush) = create_solid_brush(
                &target,
                &D2D1_COLOR_F {
                    r: 1.0,
                    g: 1.0,
                    b: 1.0,
                    a: 1.0,
                },
            ) else {
                let _ = target.EndDraw(None, None);
                return Ok(());
            };

            // -----------------------------------------------------------------
            // 1. 220px Oyenza Sidebar with 22x22 colored vector tiles + About pinned bottom
            // -----------------------------------------------------------------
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
                &rule_brush,
            );

            draw_text(
                &target,
                "Advanced settings",
                &self.font_label,
                D2D_RECT_F {
                    left: 16.0,
                    top: 16.0,
                    right: SIDEBAR_WIDTH - 14.0,
                    bottom: 38.0,
                },
                &fg_secondary,
            );

            let mut sy = 48.0;
            for &section in SettingsSection::sidebar_main() {
                let rect = D2D_RECT_F {
                    left: 12.0,
                    top: sy,
                    right: SIDEBAR_WIDTH - 12.0,
                    bottom: sy + 34.0,
                };
                self.draw_sidebar_item(
                    &target,
                    rect,
                    section,
                    ctrl.active_settings_section == section,
                    &blue_brush,
                    &hover_bg,
                    &fg_primary,
                    &white_brush,
                );
                self.hits.push(HitRect {
                    rect,
                    target: SettingsAction::SelectSection(section),
                });
                sy += 38.0;
            }

            // Hairline divider + About pinned at bottom of sidebar.
            let about_top = (h - 48.0).max(sy + 18.0);
            target.FillRectangle(
                &D2D_RECT_F {
                    left: 14.0,
                    top: about_top - 10.0,
                    right: SIDEBAR_WIDTH - 14.0,
                    bottom: about_top - 9.0,
                },
                &rule_brush,
            );
            let about_rect = D2D_RECT_F {
                left: 12.0,
                top: about_top,
                right: SIDEBAR_WIDTH - 12.0,
                bottom: about_top + 34.0,
            };
            self.draw_sidebar_item(
                &target,
                about_rect,
                SettingsSection::About,
                ctrl.active_settings_section == SettingsSection::About,
                &blue_brush,
                &hover_bg,
                &fg_primary,
                &white_brush,
            );
            self.hits.push(HitRect {
                rect: about_rect,
                target: SettingsAction::SelectSection(SettingsSection::About),
            });

            // -----------------------------------------------------------------
            // 2. Right Content Pane
            // -----------------------------------------------------------------
            let content_left = SIDEBAR_WIDTH + 28.0;
            let content_right = (w - 28.0).max(content_left + 200.0);
            let section = ctrl.active_settings_section;

            draw_text(
                &target,
                section.display_name(),
                &self.font_heading,
                D2D_RECT_F {
                    left: content_left,
                    top: 20.0,
                    right: content_right,
                    bottom: 48.0,
                },
                &fg_primary,
            );

            match section {
                SettingsSection::General => {
                    self.draw_general_section(
                        &target,
                        content_left,
                        content_right,
                        ctrl,
                        &surfaces,
                        &group_bg,
                        &hover_bg,
                        &rule_brush,
                        &edge_brush,
                        &blue_brush,
                        &fg_primary,
                        &fg_secondary,
                        &fg_muted,
                        &white_brush,
                    );
                }
                SettingsSection::Appearance => {
                    self.draw_appearance_section(
                        &target,
                        content_left,
                        content_right,
                        ctrl,
                        system_dark,
                        &surfaces,
                        &group_bg,
                        &hover_bg,
                        &rule_brush,
                        &edge_brush,
                        &blue_brush,
                        &fg_primary,
                        &fg_secondary,
                        &fg_muted,
                        &white_brush,
                    );
                }
                SettingsSection::PanelDock => {
                    self.draw_panel_dock_section(
                        &target,
                        content_left,
                        content_right,
                        ctrl,
                        &surfaces,
                        &group_bg,
                        &hover_bg,
                        &rule_brush,
                        &edge_brush,
                        &blue_brush,
                        &fg_primary,
                        &fg_secondary,
                        &fg_muted,
                        &white_brush,
                    );
                }
                SettingsSection::Pinboards => {
                    self.draw_pinboards_section(
                        &target,
                        content_left,
                        content_right,
                        ctrl,
                        &surfaces,
                        &group_bg,
                        &hover_bg,
                        &rule_brush,
                        &edge_brush,
                        &blue_brush,
                        &fg_primary,
                        &fg_secondary,
                        &white_brush,
                    );
                }
                SettingsSection::PrivacyVault => {
                    self.draw_privacy_vault_section(
                        &target,
                        content_left,
                        content_right,
                        ctrl,
                        &surfaces,
                        &group_bg,
                        &hover_bg,
                        &rule_brush,
                        &edge_brush,
                        &blue_brush,
                        &fg_primary,
                        &fg_secondary,
                        &fg_muted,
                        &white_brush,
                    );
                }
                SettingsSection::SyncUpdates => {
                    self.draw_sync_updates_section(
                        &target,
                        content_left,
                        content_right,
                        ctrl,
                        surfaces.ground.r > 128,
                        &surfaces,
                        &group_bg,
                        &hover_bg,
                        &rule_brush,
                        &edge_brush,
                        &blue_brush,
                        &fg_primary,
                        &fg_secondary,
                        &fg_muted,
                        &white_brush,
                    );
                }
                SettingsSection::About => {
                    self.draw_about_section(
                        &target,
                        content_left,
                        content_right,
                        &surfaces,
                        &group_bg,
                        &hover_bg,
                        &edge_brush,
                        &blue_brush,
                        &fg_primary,
                        &fg_secondary,
                        &fg_muted,
                        &white_brush,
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

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_sidebar_item(
        &self,
        target: &ID2D1HwndRenderTarget,
        rect: D2D_RECT_F,
        section: SettingsSection,
        active: bool,
        blue_brush: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        hover_bg: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        fg_primary: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        white_brush: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
    ) {
        let hovered = self.is_hovered(rect);
        if active || hovered {
            target.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect,
                    radiusX: 8.0,
                    radiusY: 8.0,
                },
                if active { blue_brush } else { hover_bg },
            );
        }

        // Colored 22x22 rounded-square vector icon tile
        let tile_top = rect.top + ((rect.bottom - rect.top) - 22.0) * 0.5;
        let tile_rect = D2D_RECT_F {
            left: rect.left + 8.0,
            top: tile_top,
            right: rect.left + 30.0,
            bottom: tile_top + 22.0,
        };
        if let Ok(tile_brush) =
            create_solid_brush(target, &rgba_to_d2d(section.badge_color(), Some(1.0)))
        {
            target.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: tile_rect,
                    radiusX: 5.5,
                    radiusY: 5.5,
                },
                &tile_brush,
            );
        }

        let icon_rect = D2D_RECT_F {
            left: tile_rect.left + 4.5,
            top: tile_rect.top + 4.5,
            right: tile_rect.right - 4.5,
            bottom: tile_rect.bottom - 4.5,
        };
        draw_icon(
            &self.d2d_factory,
            target,
            section.icon(),
            icon_rect,
            white_brush,
            self.stroke_style.as_ref(),
        );

        draw_text(
            target,
            section.display_name(),
            &self.font_label,
            D2D_RECT_F {
                left: tile_rect.right + 10.0,
                top: rect.top + 8.5,
                right: rect.right - 8.0,
                bottom: rect.bottom,
            },
            if active { white_brush } else { fg_primary },
        );
    }

    unsafe fn draw_group_card(
        &self,
        target: &ID2D1HwndRenderTarget,
        rect: D2D_RECT_F,
        group_bg: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        edge_brush: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
    ) {
        let rr = D2D1_ROUNDED_RECT {
            rect,
            radiusX: 10.0,
            radiusY: 10.0,
        };
        target.FillRoundedRectangle(&rr, group_bg);
        target.DrawRoundedRectangle(&rr, edge_brush, 1.0, None);
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_capsule_switch(
        &mut self,
        target: &ID2D1HwndRenderTarget,
        switch_id: &'static str,
        right_x: f32,
        center_y: f32,
        on: bool,
        is_light: bool,
        surfaces: &SettingsSurfaces,
        white_brush: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        action: SettingsAction,
    ) {
        let t = self.switch_spring_value(switch_id, on);
        let track_w = 36.0;
        let track_h = 20.0;
        let knob_r = 8.0;
        let inset = 2.0;
        let rect = D2D_RECT_F {
            left: right_x - track_w,
            top: center_y - track_h * 0.5,
            right: right_x,
            bottom: center_y + track_h * 0.5,
        };
        let rr = D2D1_ROUNDED_RECT {
            rect,
            radiusX: track_h * 0.5,
            radiusY: track_h * 0.5,
        };

        let off_col = if is_light {
            D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.16,
            }
        } else {
            D2D1_COLOR_F {
                r: 1.0,
                g: 1.0,
                b: 1.0,
                a: 0.18,
            }
        };
        let on_col = rgba_to_d2d(surfaces.blue, Some(1.0));
        let track_col = D2D1_COLOR_F {
            r: off_col.r + (on_col.r - off_col.r) * t,
            g: off_col.g + (on_col.g - off_col.g) * t,
            b: off_col.b + (on_col.b - off_col.b) * t,
            a: off_col.a + (on_col.a - off_col.a) * t,
        };
        if let Ok(track_brush) = create_solid_brush(target, &track_col) {
            target.FillRoundedRectangle(&rr, &track_brush);
        }

        let left_cx = rect.left + inset + knob_r;
        let right_cx = rect.right - inset - knob_r;
        let thumb_cx = left_cx + (right_cx - left_cx) * t;

        // Subtle 1px drop shadow under white knob for tactile depth in Light mode
        if let Ok(shadow) = create_solid_brush(
            target,
            &D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.14,
            },
        ) {
            target.FillEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F {
                        x: thumb_cx,
                        y: center_y + 1.0,
                    },
                    radiusX: knob_r,
                    radiusY: knob_r,
                },
                &shadow,
            );
        }

        target.FillEllipse(
            &D2D1_ELLIPSE {
                point: D2D_POINT_2F {
                    x: thumb_cx,
                    y: center_y,
                },
                radiusX: knob_r,
                radiusY: knob_r,
            },
            white_brush,
        );

        self.hits.push(HitRect {
            rect,
            target: action,
        });
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_action_button(
        &mut self,
        target: &ID2D1HwndRenderTarget,
        rect: D2D_RECT_F,
        label: &str,
        primary: bool,
        hover_bg: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        edge_brush: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        blue_brush: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        fg_primary: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        white_brush: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        surfaces: &SettingsSurfaces,
        action: SettingsAction,
    ) {
        let hovered = self.is_hovered(rect);
        let rr = D2D1_ROUNDED_RECT {
            rect,
            radiusX: 7.0,
            radiusY: 7.0,
        };
        if primary {
            target.FillRoundedRectangle(&rr, blue_brush);
        } else {
            let fill = if hovered {
                create_solid_brush(target, &rgba_to_d2d(surfaces.press, None)).ok()
            } else {
                None
            };
            target.FillRoundedRectangle(&rr, fill.as_ref().unwrap_or(hover_bg));
            target.DrawRoundedRectangle(&rr, edge_brush, 1.0, None);
        }
        draw_text(
            target,
            label,
            &self.font_badge,
            D2D_RECT_F {
                left: rect.left + 12.0,
                top: rect.top + 6.5,
                right: rect.right - 8.0,
                bottom: rect.bottom,
            },
            if primary { white_brush } else { fg_primary },
        );
        self.hits.push(HitRect {
            rect,
            target: action,
        });
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_segmented_picker(
        &mut self,
        target: &ID2D1HwndRenderTarget,
        rect: D2D_RECT_F,
        items: &[(&str, bool, SettingsAction)],
        surfaces: &SettingsSurfaces,
        blue_brush: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        edge_brush: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        fg_secondary: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        white_brush: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
    ) {
        if items.is_empty() {
            return;
        }
        if let Ok(track_bg) = create_solid_brush(target, &rgba_to_d2d(surfaces.ground, Some(0.85)))
        {
            let track_rr = D2D1_ROUNDED_RECT {
                rect,
                radiusX: 7.5,
                radiusY: 7.5,
            };
            target.FillRoundedRectangle(&track_rr, &track_bg);
            target.DrawRoundedRectangle(&track_rr, edge_brush, 1.0, None);
        }

        let inner_pad = 2.5;
        let seg_w = ((rect.right - rect.left) - inner_pad * 2.0) / (items.len() as f32);
        for (i, (label, active, action)) in items.iter().enumerate() {
            let seg_rect = D2D_RECT_F {
                left: rect.left + inner_pad + (i as f32) * seg_w,
                top: rect.top + inner_pad,
                right: rect.left + inner_pad + ((i + 1) as f32) * seg_w,
                bottom: rect.bottom - inner_pad,
            };
            if *active {
                target.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect: seg_rect,
                        radiusX: 5.5,
                        radiusY: 5.5,
                    },
                    blue_brush,
                );
            } else if self.is_hovered(seg_rect) {
                if let Ok(hov) = create_solid_brush(target, &rgba_to_d2d(surfaces.hover, None)) {
                    target.FillRoundedRectangle(
                        &D2D1_ROUNDED_RECT {
                            rect: seg_rect,
                            radiusX: 5.5,
                            radiusY: 5.5,
                        },
                        &hov,
                    );
                }
            }

            draw_text(
                target,
                label,
                &self.font_badge,
                D2D_RECT_F {
                    left: seg_rect.left + 8.0,
                    top: seg_rect.top + 4.5,
                    right: seg_rect.right - 4.0,
                    bottom: seg_rect.bottom,
                },
                if *active { white_brush } else { fg_secondary },
            );

            self.hits.push(HitRect {
                rect: seg_rect,
                target: action.clone(),
            });
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_general_section(
        &mut self,
        target: &ID2D1HwndRenderTarget,
        left: f32,
        right: f32,
        ctrl: &AppController,
        surfaces: &SettingsSurfaces,
        group_bg: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        hover_bg: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        rule_brush: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        edge_brush: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        blue_brush: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        fg_primary: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        fg_secondary: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        fg_muted: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        white_brush: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
    ) {
        // 1. Oyenza Hero Card: GlazeClip version + Check now
        let hero_rect = D2D_RECT_F {
            left,
            top: 50.0,
            right,
            bottom: 108.0,
        };
        self.draw_group_card(target, hero_rect, group_bg, edge_brush);

        let badge_rect = D2D_RECT_F {
            left: hero_rect.left + 14.0,
            top: hero_rect.top + 9.0,
            right: hero_rect.left + 54.0,
            bottom: hero_rect.top + 49.0,
        };
        target.FillRoundedRectangle(
            &D2D1_ROUNDED_RECT {
                rect: badge_rect,
                radiusX: 10.0,
                radiusY: 10.0,
            },
            blue_brush,
        );
        draw_icon(
            &self.d2d_factory,
            target,
            GlazeIcon::Sparkles,
            D2D_RECT_F {
                left: badge_rect.left + 9.0,
                top: badge_rect.top + 9.0,
                right: badge_rect.right - 9.0,
                bottom: badge_rect.bottom - 9.0,
            },
            white_brush,
            self.stroke_style.as_ref(),
        );

        let upd_st = crate::win::update_state();
        let (hero_btn_label, hero_btn_primary, hero_action, upd_hero_sub) = match &upd_st {
            crate::updater::UpdateState::Available { version, .. } => (
                format!("Update v{version}"),
                true,
                SettingsAction::InstallUpdate,
                Some(format!(
                    "GlazeClip v{version} is ready on GitHub — click to update & restart"
                )),
            ),
            crate::updater::UpdateState::Checking => (
                "Checking...".to_string(),
                false,
                SettingsAction::CheckForUpdates,
                Some("Checking GitHub Releases for signed updates...".to_string()),
            ),
            crate::updater::UpdateState::Downloading { version } => (
                "Downloading...".to_string(),
                true,
                SettingsAction::InstallUpdate,
                Some(format!("Downloading & verifying SHA-256 for v{version}...")),
            ),
            crate::updater::UpdateState::Installing { version } => (
                "Installing...".to_string(),
                true,
                SettingsAction::InstallUpdate,
                Some(format!("Launching silent upgrade to v{version}...")),
            ),
            crate::updater::UpdateState::UpToDate { current } => (
                "Check now".to_string(),
                false,
                SettingsAction::CheckForUpdates,
                Some(format!(
                    "GlazeClip v{current} is up to date · Ed25519 signed"
                )),
            ),
            crate::updater::UpdateState::Error { message } => (
                "Retry".to_string(),
                false,
                SettingsAction::CheckForUpdates,
                Some(message.clone()),
            ),
            crate::updater::UpdateState::Idle => (
                "Check now".to_string(),
                false,
                SettingsAction::CheckForUpdates,
                None,
            ),
        };
        let hero_title = format!("GlazeClip v{}", crate::updater::CURRENT_APP_VERSION);
        draw_text(
            target,
            &hero_title,
            &self.font_hero,
            D2D_RECT_F {
                left: badge_rect.right + 14.0,
                top: hero_rect.top + 9.0,
                right: hero_rect.right - 134.0,
                bottom: hero_rect.top + 31.0,
            },
            fg_primary,
        );
        let hero_sub = upd_hero_sub
            .as_deref()
            .or(ctrl.toast_message.as_deref())
            .unwrap_or("Kinetic Prism · Oyenza Craft × PastePal Flow · Signed updates ready");
        draw_text(
            target,
            hero_sub,
            &self.font_sub,
            D2D_RECT_F {
                left: badge_rect.right + 14.0,
                top: hero_rect.top + 32.0,
                right: hero_rect.right - 134.0,
                bottom: hero_rect.bottom - 6.0,
            },
            fg_secondary,
        );

        self.draw_action_button(
            target,
            D2D_RECT_F {
                left: hero_rect.right - 120.0,
                top: hero_rect.top + 15.0,
                right: hero_rect.right - 16.0,
                bottom: hero_rect.top + 43.0,
            },
            &hero_btn_label,
            hero_btn_primary,
            hover_bg,
            edge_brush,
            blue_brush,
            fg_primary,
            white_brush,
            surfaces,
            hero_action,
        );

        // 2. Open Dock Hotkey Card (interactive key recorder + quick presets + Reset)
        let hk_top = 118.0;
        let hk_rect = D2D_RECT_F {
            left,
            top: hk_top,
            right,
            bottom: hk_top + 86.0,
        };
        self.draw_group_card(target, hk_rect, group_bg, edge_brush);

        let hk_status = hotkey_status();
        let active_hk = hk_status.active.unwrap_or(ctrl.settings.windows_hotkey);
        let hk_subtitle = if self.recording_hotkey {
            "Press a new shortcut now (e.g. Alt+Space, Ctrl+Alt+V) · Esc to cancel".to_string()
        } else if let Some(ref fb) = self.hotkey_feedback {
            fb.clone()
        } else if let Some(ref conflict) = hk_status.conflict_message {
            conflict.clone()
        } else {
            "Global Windows shortcut to toggle the GlazeClip dock from any app".to_string()
        };

        draw_text(
            target,
            "Open Dock Hotkey",
            &self.font_label,
            D2D_RECT_F {
                left: left + 16.0,
                top: hk_top + 8.0,
                right: right - 236.0,
                bottom: hk_top + 25.0,
            },
            fg_primary,
        );
        draw_text(
            target,
            &hk_subtitle,
            &self.font_sub,
            D2D_RECT_F {
                left: left + 16.0,
                top: hk_top + 26.0,
                right: right - 236.0,
                bottom: hk_top + 43.0,
            },
            if self.recording_hotkey || hk_status.conflict_message.is_some() {
                blue_brush
            } else {
                fg_muted
            },
        );

        let record_label = if self.recording_hotkey {
            "Listening… (Esc)".to_string()
        } else {
            format!("Record: {}", active_hk.display_label())
        };
        self.draw_action_button(
            target,
            D2D_RECT_F {
                left: right - 228.0,
                top: hk_top + 11.0,
                right: right - 82.0,
                bottom: hk_top + 37.0,
            },
            &record_label,
            self.recording_hotkey,
            hover_bg,
            edge_brush,
            blue_brush,
            fg_primary,
            white_brush,
            surfaces,
            SettingsAction::ToggleHotkeyRecording,
        );
        self.draw_action_button(
            target,
            D2D_RECT_F {
                left: right - 74.0,
                top: hk_top + 11.0,
                right: right - 16.0,
                bottom: hk_top + 37.0,
            },
            "Reset",
            false,
            hover_bg,
            edge_brush,
            blue_brush,
            fg_primary,
            white_brush,
            surfaces,
            SettingsAction::SetWindowsHotkey(WindowsHotkey::default()),
        );

        let presets = WindowsHotkey::presets();
        let preset_items: Vec<(&str, bool, SettingsAction)> = presets
            .iter()
            .map(|(label, hk)| {
                (
                    *label,
                    active_hk == *hk && !self.recording_hotkey,
                    SettingsAction::SetWindowsHotkey(*hk),
                )
            })
            .collect();
        self.draw_segmented_picker(
            target,
            D2D_RECT_F {
                left: left + 16.0,
                top: hk_top + 48.0,
                right: right - 16.0,
                bottom: hk_top + 76.0,
            },
            &preset_items,
            surfaces,
            blue_brush,
            edge_brush,
            fg_secondary,
            white_brush,
        );

        // 3. Grouped Toggles Card (5 animated Oyenza capsule toggle switches)
        let card2_top = hk_rect.bottom + 10.0;
        let row_h = 39.0;
        let card2_rect = D2D_RECT_F {
            left,
            top: card2_top,
            right,
            bottom: card2_top + row_h * 5.0,
        };
        self.draw_group_card(target, card2_rect, group_bg, edge_brush);

        let is_light = surfaces.ground.r > 128;
        let toggles: [(&'static str, &str, &str, bool, SettingsAction); 5] = [
            (
                "launch_at_login",
                "Launch at Login",
                "Start GlazeClip automatically when Windows signs in",
                ctrl.settings.launch_at_login,
                SettingsAction::ToggleLaunchAtLogin,
            ),
            (
                "always_plain_text",
                "Always Paste Plain Text",
                "Strip rich formatting on paste (hold Shift to invert)",
                ctrl.settings.always_plain_text,
                SettingsAction::ToggleAlwaysPlainText,
            ),
            (
                "auto_strip_url",
                "Auto-Strip Tracking URLs",
                "Remove utm_* and click-tracking query params on capture",
                ctrl.settings.auto_strip_tracking_url,
                SettingsAction::ToggleAutoStripUrl,
            ),
            (
                "always_show_shortcuts",
                "Always Show Ctrl+1–Ctrl+9 Badges",
                "Keep quick-paste numbers visible without holding Ctrl",
                ctrl.settings.always_show_shortcuts,
                SettingsAction::ToggleAlwaysShowShortcuts,
            ),
            (
                "fetch_link_previews",
                "Rich Link Previews",
                "Fetch Open Graph titles & thumbnails for public HTTPS links",
                ctrl.settings.fetch_link_previews,
                SettingsAction::ToggleFetchLinkPreviews,
            ),
        ];

        for (idx, (switch_id, title, subtitle, state, action)) in toggles.into_iter().enumerate() {
            let ry = card2_top + (idx as f32) * row_h;
            if idx > 0 {
                target.FillRectangle(
                    &D2D_RECT_F {
                        left: left + 16.0,
                        top: ry,
                        right: right - 16.0,
                        bottom: ry + 1.0,
                    },
                    rule_brush,
                );
            }
            draw_text(
                target,
                title,
                &self.font_label,
                D2D_RECT_F {
                    left: left + 16.0,
                    top: ry + 4.0,
                    right: right - 72.0,
                    bottom: ry + 20.0,
                },
                fg_primary,
            );
            draw_text(
                target,
                subtitle,
                &self.font_sub,
                D2D_RECT_F {
                    left: left + 16.0,
                    top: ry + 20.0,
                    right: right - 72.0,
                    bottom: ry + row_h - 2.0,
                },
                fg_muted,
            );
            self.draw_capsule_switch(
                target,
                switch_id,
                right - 16.0,
                ry + row_h * 0.5,
                state,
                is_light,
                surfaces,
                white_brush,
                action,
            );
        }

        // 4. History Retention & Cleanup Grouped Card
        let card3_top = card2_rect.bottom + 10.0;
        let card3_rect = D2D_RECT_F {
            left,
            top: card3_top,
            right,
            bottom: card3_top + 88.0,
        };
        self.draw_group_card(target, card3_rect, group_bg, edge_brush);

        draw_text(
            target,
            "Max History Clips",
            &self.font_label,
            D2D_RECT_F {
                left: left + 16.0,
                top: card3_top + 14.0,
                right: left + 220.0,
                bottom: card3_top + 35.0,
            },
            fg_primary,
        );
        let limit_items = [
            (
                "250",
                ctrl.settings.max_history_clips == 250,
                SettingsAction::SetMaxHistory(250),
            ),
            (
                "500",
                ctrl.settings.max_history_clips == 500,
                SettingsAction::SetMaxHistory(500),
            ),
            (
                "1000",
                ctrl.settings.max_history_clips == 1000,
                SettingsAction::SetMaxHistory(1000),
            ),
            (
                "2500",
                ctrl.settings.max_history_clips == 2500,
                SettingsAction::SetMaxHistory(2500),
            ),
        ];
        self.draw_segmented_picker(
            target,
            D2D_RECT_F {
                left: (right - 252.0).max(left + 180.0),
                top: card3_top + 9.0,
                right: right - 16.0,
                bottom: card3_top + 39.0,
            },
            &limit_items,
            surfaces,
            blue_brush,
            edge_brush,
            fg_secondary,
            white_brush,
        );

        let r2_y = card3_top + 48.0;
        target.FillRectangle(
            &D2D_RECT_F {
                left: left + 16.0,
                top: r2_y,
                right: right - 16.0,
                bottom: r2_y + 1.0,
            },
            rule_brush,
        );
        draw_text(
            target,
            "Clear Unpinned History",
            &self.font_label,
            D2D_RECT_F {
                left: left + 16.0,
                top: r2_y + 14.0,
                right: right - 170.0,
                bottom: r2_y + 36.0,
            },
            fg_primary,
        );
        self.draw_action_button(
            target,
            D2D_RECT_F {
                left: right - 140.0,
                top: r2_y + 10.0,
                right: right - 16.0,
                bottom: r2_y + 38.0,
            },
            "Clear now",
            false,
            hover_bg,
            edge_brush,
            blue_brush,
            fg_primary,
            white_brush,
            surfaces,
            SettingsAction::ClearUnpinnedHistory,
        );
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_appearance_section(
        &mut self,
        target: &ID2D1HwndRenderTarget,
        left: f32,
        right: f32,
        ctrl: &AppController,
        system_dark: bool,
        surfaces: &SettingsSurfaces,
        group_bg: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        hover_bg: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        rule_brush: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        edge_brush: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        blue_brush: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        fg_primary: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        fg_secondary: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        fg_muted: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        white_brush: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
    ) {
        draw_text(
            target,
            "Theme",
            &self.font_label,
            D2D_RECT_F {
                left,
                top: 56.0,
                right,
                bottom: 76.0,
            },
            fg_secondary,
        );

        // 3-column mini-wallpaper Theme Preview Cards for all 5 themes
        let cols = 3usize;
        let col_gap = 12.0;
        let row_gap = 12.0;
        let card_w = ((right - left) - col_gap * ((cols - 1) as f32)) / (cols as f32);
        let card_h = 132.0;
        let grid_top = 80.0;

        for (idx, &theme) in GlazeTheme::all().iter().enumerate() {
            let col = idx % cols;
            let row = idx / cols;
            let x = left + (col as f32) * (card_w + col_gap);
            let y = grid_top + (row as f32) * (card_h + row_gap);
            let card_rect = D2D_RECT_F {
                left: x,
                top: y,
                right: x + card_w,
                bottom: y + card_h,
            };
            let selected = ctrl.settings.theme == theme;
            let hovered = self.is_hovered(card_rect);

            let card_rr = D2D1_ROUNDED_RECT {
                rect: card_rect,
                radiusX: 10.0,
                radiusY: 10.0,
            };
            target.FillRoundedRectangle(
                &card_rr,
                if hovered && !selected {
                    hover_bg
                } else {
                    group_bg
                },
            );
            target.DrawRoundedRectangle(
                &card_rr,
                if selected { blue_brush } else { edge_brush },
                if selected { 2.0 } else { 1.0 },
                None,
            );

            // Mini desktop wallpaper preview (#3B4A7A)
            let wall_rect = D2D_RECT_F {
                left: card_rect.left + 8.0,
                top: card_rect.top + 8.0,
                right: card_rect.right - 8.0,
                bottom: card_rect.top + 80.0,
            };
            if let Ok(wall_brush) =
                create_solid_brush(target, &rgba_to_d2d(surfaces.wallpaper, Some(1.0)))
            {
                target.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect: wall_rect,
                        radiusX: 7.0,
                        radiusY: 7.0,
                    },
                    &wall_brush,
                );
            }

            // Subtle ambient highlight patch inside mini-wallpaper
            if let Ok(glow_brush) =
                create_solid_brush(target, &rgba_to_d2d(Rgba::new(148, 178, 248, 48), None))
            {
                target.FillEllipse(
                    &D2D1_ELLIPSE {
                        point: D2D_POINT_2F {
                            x: wall_rect.right - 26.0,
                            y: wall_rect.top + 18.0,
                        },
                        radiusX: 28.0,
                        radiusY: 18.0,
                    },
                    &glow_brush,
                );
            }

            // Miniature GlazeClip panel in that theme's exact palette & geometry
            let preview_frame = if theme == GlazeTheme::Pill {
                PanelFrameMode::FloatingDeck
            } else {
                PanelFrameMode::FlushDocked
            };
            let preview_pal = ThemePalette::resolve_for_edge(
                theme,
                ctrl.settings.color_mode,
                ctrl.settings.accent,
                system_dark,
                ctrl.reduce_transparency,
                PanelEdge::Bottom,
                preview_frame,
            );

            let is_pill = theme == GlazeTheme::Pill;
            let mini_panel_rect = if is_pill {
                D2D_RECT_F {
                    left: wall_rect.left + 8.0,
                    top: wall_rect.bottom - 36.0,
                    right: wall_rect.right - 8.0,
                    bottom: wall_rect.bottom - 6.0,
                }
            } else {
                D2D_RECT_F {
                    left: wall_rect.left,
                    top: wall_rect.bottom - 34.0,
                    right: wall_rect.right,
                    bottom: wall_rect.bottom,
                }
            };
            let mini_corners = if is_pill {
                CornerMask::all()
            } else {
                PanelEdge::Bottom.docked_corners()
            };
            let mini_radius = if is_pill { 7.5 } else { 6.5 };

            if let Ok(panel_geo) = create_directional_rounded_rect(
                &self.d2d_factory,
                mini_panel_rect,
                mini_radius,
                mini_corners,
            ) {
                if let Ok(pbg) =
                    create_solid_brush(target, &rgba_to_d2d(preview_pal.panel_bg, None))
                {
                    target.FillGeometry(&panel_geo, &pbg, None);
                }
                if let Ok(pbr) =
                    create_solid_brush(target, &rgba_to_d2d(preview_pal.panel_border, None))
                {
                    target.DrawGeometry(&panel_geo, &pbr, 1.0, None);
                }
            }

            // Three miniature clip cards inside the miniature panel
            let mini_pad = 5.0;
            let mini_gap = 4.0;
            let mini_w =
                ((mini_panel_rect.right - mini_panel_rect.left) - mini_pad * 2.0 - mini_gap * 2.0)
                    / 3.0;
            if mini_w > 8.0 {
                let cbg = create_solid_brush(target, &rgba_to_d2d(preview_pal.card_bg, None)).ok();
                let cbr =
                    create_solid_brush(target, &rgba_to_d2d(preview_pal.card_border, None)).ok();
                let acc =
                    create_solid_brush(target, &rgba_to_d2d(preview_pal.accent, Some(0.95))).ok();
                for c_idx in 0..3 {
                    let cx = mini_panel_rect.left + mini_pad + (c_idx as f32) * (mini_w + mini_gap);
                    let crect = D2D_RECT_F {
                        left: cx,
                        top: mini_panel_rect.top + 6.0,
                        right: cx + mini_w,
                        bottom: mini_panel_rect.bottom - 5.0,
                    };
                    let crr = D2D1_ROUNDED_RECT {
                        rect: crect,
                        radiusX: 3.0,
                        radiusY: 3.0,
                    };
                    if let Some(ref b) = cbg {
                        target.FillRoundedRectangle(&crr, b);
                    }
                    if c_idx == 0 {
                        if let Some(ref a) = acc {
                            target.DrawRoundedRectangle(&crr, a, 1.1, None);
                        }
                    } else if let Some(ref b) = cbr {
                        target.DrawRoundedRectangle(&crr, b, 0.8, None);
                    }
                }
            }

            // Selected checkmark badge on top-right of mini-wallpaper
            if selected {
                let badge_cx = wall_rect.right - 11.0;
                let badge_cy = wall_rect.top + 11.0;
                target.FillEllipse(
                    &D2D1_ELLIPSE {
                        point: D2D_POINT_2F {
                            x: badge_cx,
                            y: badge_cy,
                        },
                        radiusX: 8.0,
                        radiusY: 8.0,
                    },
                    blue_brush,
                );
                draw_icon(
                    &self.d2d_factory,
                    target,
                    GlazeIcon::Check,
                    D2D_RECT_F {
                        left: badge_cx - 5.0,
                        top: badge_cy - 5.0,
                        right: badge_cx + 5.0,
                        bottom: badge_cy + 5.0,
                    },
                    white_brush,
                    self.stroke_style.as_ref(),
                );
            }

            // Theme title & subtitle
            draw_text(
                target,
                theme.display_name(),
                &self.font_label,
                D2D_RECT_F {
                    left: card_rect.left + 10.0,
                    top: wall_rect.bottom + 7.0,
                    right: card_rect.right - 8.0,
                    bottom: wall_rect.bottom + 24.0,
                },
                fg_primary,
            );
            draw_text(
                target,
                theme.subtitle(),
                &self.font_sub,
                D2D_RECT_F {
                    left: card_rect.left + 10.0,
                    top: wall_rect.bottom + 25.0,
                    right: card_rect.right - 8.0,
                    bottom: card_rect.bottom - 4.0,
                },
                fg_muted,
            );

            self.hits.push(HitRect {
                rect: card_rect,
                target: SettingsAction::SetTheme(theme),
            });
        }

        // Color Mode & Accent Color grouped card below the 2-row theme grid
        let lower_top = grid_top + 2.0 * (card_h + row_gap) + 8.0;
        let lower_rect = D2D_RECT_F {
            left,
            top: lower_top,
            right,
            bottom: lower_top + 108.0,
        };
        self.draw_group_card(target, lower_rect, group_bg, edge_brush);

        draw_text(
            target,
            "Color Mode",
            &self.font_label,
            D2D_RECT_F {
                left: left + 16.0,
                top: lower_top + 17.0,
                right: left + 180.0,
                bottom: lower_top + 38.0,
            },
            fg_primary,
        );
        let mode_items = [
            (
                "System",
                ctrl.settings.color_mode == ColorMode::System,
                SettingsAction::SetColorMode(ColorMode::System),
            ),
            (
                "Dark",
                ctrl.settings.color_mode == ColorMode::Dark,
                SettingsAction::SetColorMode(ColorMode::Dark),
            ),
            (
                "Light",
                ctrl.settings.color_mode == ColorMode::Light,
                SettingsAction::SetColorMode(ColorMode::Light),
            ),
        ];
        self.draw_segmented_picker(
            target,
            D2D_RECT_F {
                left: (right - 228.0).max(left + 160.0),
                top: lower_top + 11.0,
                right: right - 16.0,
                bottom: lower_top + 41.0,
            },
            &mode_items,
            surfaces,
            blue_brush,
            edge_brush,
            fg_secondary,
            white_brush,
        );

        let accent_row_y = lower_top + 54.0;
        target.FillRectangle(
            &D2D_RECT_F {
                left: left + 16.0,
                top: accent_row_y,
                right: right - 16.0,
                bottom: accent_row_y + 1.0,
            },
            rule_brush,
        );
        draw_text(
            target,
            "Accent Color",
            &self.font_label,
            D2D_RECT_F {
                left: left + 16.0,
                top: accent_row_y + 18.0,
                right: left + 180.0,
                bottom: accent_row_y + 38.0,
            },
            fg_primary,
        );

        // 7 Accent swatch circles aligned to the right edge
        let accents = AccentPreset::all();
        let swatch_d = 20.0;
        let swatch_gap = 10.0;
        let total_w = (accents.len() as f32) * swatch_d + ((accents.len() - 1) as f32) * swatch_gap;
        let start_x = (right - 16.0 - total_w).max(left + 140.0);
        let center_y = accent_row_y + 27.0;

        for (i, &accent) in accents.iter().enumerate() {
            let cx = start_x + (i as f32) * (swatch_d + swatch_gap) + swatch_d * 0.5;
            let active = ctrl.settings.accent == accent;
            if let Ok(sw_brush) = create_solid_brush(target, &rgba_to_d2d(accent.rgba(), Some(1.0)))
            {
                target.FillEllipse(
                    &D2D1_ELLIPSE {
                        point: D2D_POINT_2F { x: cx, y: center_y },
                        radiusX: 10.0,
                        radiusY: 10.0,
                    },
                    &sw_brush,
                );
            }
            if active {
                target.DrawEllipse(
                    &D2D1_ELLIPSE {
                        point: D2D_POINT_2F { x: cx, y: center_y },
                        radiusX: 12.5,
                        radiusY: 12.5,
                    },
                    blue_brush,
                    1.6,
                    None,
                );
                target.FillEllipse(
                    &D2D1_ELLIPSE {
                        point: D2D_POINT_2F { x: cx, y: center_y },
                        radiusX: 3.5,
                        radiusY: 3.5,
                    },
                    white_brush,
                );
            }
            self.hits.push(HitRect {
                rect: D2D_RECT_F {
                    left: cx - 12.0,
                    top: center_y - 12.0,
                    right: cx + 12.0,
                    bottom: center_y + 12.0,
                },
                target: SettingsAction::SetAccent(accent),
            });
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_panel_dock_section(
        &mut self,
        target: &ID2D1HwndRenderTarget,
        left: f32,
        right: f32,
        ctrl: &AppController,
        surfaces: &SettingsSurfaces,
        group_bg: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        _hover_bg: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        rule_brush: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        edge_brush: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        blue_brush: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        fg_primary: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        fg_secondary: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        fg_muted: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        white_brush: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
    ) {
        let card_top = 62.0;
        let row_h = 54.0;
        let card_rect = D2D_RECT_F {
            left,
            top: card_top,
            right,
            bottom: card_top + row_h * 4.0,
        };
        self.draw_group_card(target, card_rect, group_bg, edge_brush);

        // Row 1: Dock Edge
        draw_text(
            target,
            "Screen Edge",
            &self.font_label,
            D2D_RECT_F {
                left: left + 16.0,
                top: card_top + 18.0,
                right: left + 180.0,
                bottom: card_top + 38.0,
            },
            fg_primary,
        );
        let edge_items = [
            (
                "Bottom",
                ctrl.settings.panel_edge == PanelEdge::Bottom,
                SettingsAction::SetPanelEdge(PanelEdge::Bottom),
            ),
            (
                "Left",
                ctrl.settings.panel_edge == PanelEdge::Left,
                SettingsAction::SetPanelEdge(PanelEdge::Left),
            ),
            (
                "Top",
                ctrl.settings.panel_edge == PanelEdge::Top,
                SettingsAction::SetPanelEdge(PanelEdge::Top),
            ),
            (
                "Right",
                ctrl.settings.panel_edge == PanelEdge::Right,
                SettingsAction::SetPanelEdge(PanelEdge::Right),
            ),
        ];
        self.draw_segmented_picker(
            target,
            D2D_RECT_F {
                left: (right - 292.0).max(left + 160.0),
                top: card_top + 12.0,
                right: right - 16.0,
                bottom: card_top + 42.0,
            },
            &edge_items,
            surfaces,
            blue_brush,
            edge_brush,
            fg_secondary,
            white_brush,
        );

        // Row 2: Frame Style
        let r2 = card_top + row_h;
        target.FillRectangle(
            &D2D_RECT_F {
                left: left + 16.0,
                top: r2,
                right: right - 16.0,
                bottom: r2 + 1.0,
            },
            rule_brush,
        );
        draw_text(
            target,
            "Frame Mode",
            &self.font_label,
            D2D_RECT_F {
                left: left + 16.0,
                top: r2 + 18.0,
                right: left + 180.0,
                bottom: r2 + 38.0,
            },
            fg_primary,
        );
        let frame_items = [
            (
                "Flush Docked",
                ctrl.settings.frame_mode == PanelFrameMode::FlushDocked,
                SettingsAction::SetFrameMode(PanelFrameMode::FlushDocked),
            ),
            (
                "Floating Deck",
                ctrl.settings.frame_mode == PanelFrameMode::FloatingDeck,
                SettingsAction::SetFrameMode(PanelFrameMode::FloatingDeck),
            ),
        ];
        self.draw_segmented_picker(
            target,
            D2D_RECT_F {
                left: (right - 252.0).max(left + 160.0),
                top: r2 + 12.0,
                right: right - 16.0,
                bottom: r2 + 42.0,
            },
            &frame_items,
            surfaces,
            blue_brush,
            edge_brush,
            fg_secondary,
            white_brush,
        );

        // Row 3: Shelf Density
        let r3 = card_top + row_h * 2.0;
        target.FillRectangle(
            &D2D_RECT_F {
                left: left + 16.0,
                top: r3,
                right: right - 16.0,
                bottom: r3 + 1.0,
            },
            rule_brush,
        );
        draw_text(
            target,
            "Shelf Density",
            &self.font_label,
            D2D_RECT_F {
                left: left + 16.0,
                top: r3 + 18.0,
                right: left + 180.0,
                bottom: r3 + 38.0,
            },
            fg_primary,
        );
        let density_items = [
            (
                "Compact",
                ctrl.settings.density == ShelfDensity::Compact,
                SettingsAction::SetDensity(ShelfDensity::Compact),
            ),
            (
                "Comfortable",
                ctrl.settings.density == ShelfDensity::Comfortable,
                SettingsAction::SetDensity(ShelfDensity::Comfortable),
            ),
            (
                "Spacious",
                ctrl.settings.density == ShelfDensity::Spacious,
                SettingsAction::SetDensity(ShelfDensity::Spacious),
            ),
        ];
        self.draw_segmented_picker(
            target,
            D2D_RECT_F {
                left: (right - 292.0).max(left + 160.0),
                top: r3 + 12.0,
                right: right - 16.0,
                bottom: r3 + 42.0,
            },
            &density_items,
            surfaces,
            blue_brush,
            edge_brush,
            fg_secondary,
            white_brush,
        );

        // Row 4: Keep Panel Pinned
        let r4 = card_top + row_h * 3.0;
        target.FillRectangle(
            &D2D_RECT_F {
                left: left + 16.0,
                top: r4,
                right: right - 16.0,
                bottom: r4 + 1.0,
            },
            rule_brush,
        );
        draw_text(
            target,
            "Keep Panel Pinned",
            &self.font_label,
            D2D_RECT_F {
                left: left + 16.0,
                top: r4 + 10.0,
                right: right - 72.0,
                bottom: r4 + 28.0,
            },
            fg_primary,
        );
        draw_text(
            target,
            "Stay visible after pasting or clicking outside the shelf (Ctrl+P)",
            &self.font_sub,
            D2D_RECT_F {
                left: left + 16.0,
                top: r4 + 29.0,
                right: right - 72.0,
                bottom: r4 + row_h - 4.0,
            },
            fg_muted,
        );
        self.draw_capsule_switch(
            target,
            "panel_pinned",
            right - 16.0,
            r4 + row_h * 0.5,
            ctrl.settings.panel_pinned,
            surfaces.ground.r > 128,
            surfaces,
            white_brush,
            SettingsAction::TogglePanelPinned,
        );
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_pinboards_section(
        &mut self,
        target: &ID2D1HwndRenderTarget,
        left: f32,
        right: f32,
        ctrl: &AppController,
        surfaces: &SettingsSurfaces,
        group_bg: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        hover_bg: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        rule_brush: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        edge_brush: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        blue_brush: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        fg_primary: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        fg_secondary: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        white_brush: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
    ) {
        self.draw_action_button(
            target,
            D2D_RECT_F {
                left,
                top: 62.0,
                right: left + 148.0,
                bottom: 92.0,
            },
            "New Pinboard",
            true,
            hover_bg,
            edge_brush,
            blue_brush,
            fg_primary,
            white_brush,
            surfaces,
            SettingsAction::CreateQuickPinboard,
        );

        let card_top = 108.0;
        let visible_count = ctrl.collections.len().min(8);
        let card_h = if visible_count == 0 {
            64.0
        } else {
            (visible_count as f32) * 46.0
        };
        let card_rect = D2D_RECT_F {
            left,
            top: card_top,
            right,
            bottom: card_top + card_h,
        };
        self.draw_group_card(target, card_rect, group_bg, edge_brush);

        if visible_count == 0 {
            draw_text(
                target,
                "No pinboards yet. Click 'New Pinboard' to organize clips into collections.",
                &self.font_body,
                D2D_RECT_F {
                    left: left + 16.0,
                    top: card_top + 22.0,
                    right: right - 16.0,
                    bottom: card_rect.bottom - 12.0,
                },
                fg_secondary,
            );
            return;
        }

        let total_cols = ctrl.collections.len().min(8);
        for (idx, col) in ctrl.collections.iter().take(8).enumerate() {
            let ry = card_top + (idx as f32) * 46.0;
            if idx > 0 {
                target.FillRectangle(
                    &D2D_RECT_F {
                        left: left + 16.0,
                        top: ry,
                        right: right - 16.0,
                        bottom: ry + 1.0,
                    },
                    rule_brush,
                );
            }

            // Clickable colored dot — cycles through 7 Pinboard accent colors
            let dot_rgba = col
                .collection
                .color_hex
                .as_deref()
                .and_then(parse_hex_rgba)
                .unwrap_or(surfaces.blue);
            let dot_cx = left + 24.0;
            let dot_cy = ry + 23.0;
            let dot_hit = D2D_RECT_F {
                left: dot_cx - 10.0,
                top: dot_cy - 10.0,
                right: dot_cx + 10.0,
                bottom: dot_cy + 10.0,
            };
            if let Ok(dot_brush) = create_solid_brush(target, &rgba_to_d2d(dot_rgba, Some(1.0))) {
                target.FillEllipse(
                    &D2D1_ELLIPSE {
                        point: D2D_POINT_2F {
                            x: dot_cx,
                            y: dot_cy,
                        },
                        radiusX: 6.5,
                        radiusY: 6.5,
                    },
                    &dot_brush,
                );
            }
            if self.is_hovered(dot_hit) {
                target.DrawEllipse(
                    &D2D1_ELLIPSE {
                        point: D2D_POINT_2F {
                            x: dot_cx,
                            y: dot_cy,
                        },
                        radiusX: 9.0,
                        radiusY: 9.0,
                    },
                    edge_brush,
                    1.2,
                    None,
                );
            }
            self.hits.push(HitRect {
                rect: dot_hit,
                target: SettingsAction::CyclePinboardColor(col.collection.id.clone()),
            });

            // Right-aligned controls: [Up] [Down] [Rename/Save] [Delete]
            let delete_rect = D2D_RECT_F {
                left: right - 74.0,
                top: ry + 9.0,
                right: right - 16.0,
                bottom: ry + 37.0,
            };
            let is_renaming =
                self.renaming_pinboard_id.as_deref() == Some(col.collection.id.as_str());
            let rename_rect = D2D_RECT_F {
                left: delete_rect.left - 72.0,
                top: ry + 9.0,
                right: delete_rect.left - 8.0,
                bottom: ry + 37.0,
            };
            let down_rect = D2D_RECT_F {
                left: rename_rect.left - 30.0,
                top: ry + 11.0,
                right: rename_rect.left - 6.0,
                bottom: ry + 35.0,
            };
            let up_rect = D2D_RECT_F {
                left: down_rect.left - 28.0,
                top: ry + 11.0,
                right: down_rect.left - 4.0,
                bottom: ry + 35.0,
            };

            if is_renaming {
                self.rename_edit_rect = Some(D2D_RECT_F {
                    left: left + 42.0,
                    top: ry + 11.0,
                    right: (up_rect.left - 10.0).max(left + 120.0),
                    bottom: ry + 35.0,
                });
            } else {
                draw_text(
                    target,
                    &col.collection.name,
                    &self.font_label,
                    D2D_RECT_F {
                        left: left + 42.0,
                        top: ry + 14.0,
                        right: (up_rect.left - 8.0).max(left + 80.0),
                        bottom: ry + 36.0,
                    },
                    fg_primary,
                );
            }

            // Reorder Up button
            if idx > 0 {
                if self.is_hovered(up_rect) {
                    target.FillRoundedRectangle(
                        &D2D1_ROUNDED_RECT {
                            rect: up_rect,
                            radiusX: 6.0,
                            radiusY: 6.0,
                        },
                        hover_bg,
                    );
                }
                draw_chevron_up(
                    &self.d2d_factory,
                    target,
                    D2D_RECT_F {
                        left: up_rect.left + 5.0,
                        top: up_rect.top + 5.0,
                        right: up_rect.right - 5.0,
                        bottom: up_rect.bottom - 5.0,
                    },
                    fg_secondary,
                    self.stroke_style.as_ref(),
                );
                self.hits.push(HitRect {
                    rect: up_rect,
                    target: SettingsAction::MovePinboard(col.collection.id.clone(), -1),
                });
            }

            // Reorder Down button
            if idx + 1 < total_cols {
                if self.is_hovered(down_rect) {
                    target.FillRoundedRectangle(
                        &D2D1_ROUNDED_RECT {
                            rect: down_rect,
                            radiusX: 6.0,
                            radiusY: 6.0,
                        },
                        hover_bg,
                    );
                }
                draw_icon(
                    &self.d2d_factory,
                    target,
                    GlazeIcon::ChevronDown,
                    D2D_RECT_F {
                        left: down_rect.left + 5.0,
                        top: down_rect.top + 5.0,
                        right: down_rect.right - 5.0,
                        bottom: down_rect.bottom - 5.0,
                    },
                    fg_secondary,
                    self.stroke_style.as_ref(),
                );
                self.hits.push(HitRect {
                    rect: down_rect,
                    target: SettingsAction::MovePinboard(col.collection.id.clone(), 1),
                });
            }

            self.draw_action_button(
                target,
                rename_rect,
                if is_renaming { "Save" } else { "Rename" },
                is_renaming,
                hover_bg,
                edge_brush,
                blue_brush,
                fg_primary,
                white_brush,
                surfaces,
                if is_renaming {
                    SettingsAction::CommitRenamePinboard
                } else {
                    SettingsAction::StartRenamePinboard(col.collection.id.clone())
                },
            );

            self.draw_action_button(
                target,
                delete_rect,
                "Delete",
                false,
                hover_bg,
                edge_brush,
                blue_brush,
                fg_primary,
                white_brush,
                surfaces,
                SettingsAction::DeletePinboard(col.collection.id.clone()),
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_privacy_vault_section(
        &mut self,
        target: &ID2D1HwndRenderTarget,
        left: f32,
        right: f32,
        ctrl: &AppController,
        surfaces: &SettingsSurfaces,
        group_bg: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        hover_bg: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        rule_brush: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        edge_brush: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        blue_brush: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        fg_primary: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        fg_secondary: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        fg_muted: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        white_brush: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
    ) {
        let card_top = 62.0;
        let card_rect = D2D_RECT_F {
            left,
            top: card_top,
            right,
            bottom: card_top + 168.0,
        };
        self.draw_group_card(target, card_rect, group_bg, edge_brush);

        // Row 1: Pause Clipboard Recording
        draw_text(
            target,
            "Pause Clipboard Recording",
            &self.font_label,
            D2D_RECT_F {
                left: left + 16.0,
                top: card_top + 10.0,
                right: right - 72.0,
                bottom: card_top + 28.0,
            },
            fg_primary,
        );
        draw_text(
            target,
            "Temporarily stop capturing new clipboard items",
            &self.font_sub,
            D2D_RECT_F {
                left: left + 16.0,
                top: card_top + 29.0,
                right: right - 72.0,
                bottom: card_top + 48.0,
            },
            fg_muted,
        );
        self.draw_capsule_switch(
            target,
            "pause_recording",
            right - 16.0,
            card_top + 27.0,
            ctrl.policy.paused,
            surfaces.ground.r > 128,
            surfaces,
            white_brush,
            SettingsAction::TogglePauseRecording,
        );

        // Row 2: Vault status + Lock Vault Now
        let r2 = card_top + 54.0;
        target.FillRectangle(
            &D2D_RECT_F {
                left: left + 16.0,
                top: r2,
                right: right - 16.0,
                bottom: r2 + 1.0,
            },
            rule_brush,
        );
        let is_locked = ctrl.vault_session.is_locked();
        draw_icon(
            &self.d2d_factory,
            target,
            if is_locked {
                GlazeIcon::Lock
            } else {
                GlazeIcon::Unlock
            },
            D2D_RECT_F {
                left: left + 16.0,
                top: r2 + 18.0,
                right: left + 34.0,
                bottom: r2 + 36.0,
            },
            fg_secondary,
            self.stroke_style.as_ref(),
        );
        draw_text(
            target,
            if is_locked {
                "Encrypted Vault: Locked"
            } else {
                "Encrypted Vault: Unlocked"
            },
            &self.font_label,
            D2D_RECT_F {
                left: left + 42.0,
                top: r2 + 18.0,
                right: right - 156.0,
                bottom: r2 + 38.0,
            },
            fg_primary,
        );
        self.draw_action_button(
            target,
            D2D_RECT_F {
                left: right - 144.0,
                top: r2 + 13.0,
                right: right - 16.0,
                bottom: r2 + 41.0,
            },
            "Lock Vault Now",
            false,
            hover_bg,
            edge_brush,
            blue_brush,
            fg_primary,
            white_brush,
            surfaces,
            SettingsAction::LockVaultNow,
        );

        // Row 3: Auto-lock & Secret Guard policy summary
        let r3 = card_top + 108.0;
        target.FillRectangle(
            &D2D_RECT_F {
                left: left + 16.0,
                top: r3,
                right: right - 16.0,
                bottom: r3 + 1.0,
            },
            rule_brush,
        );
        let policy_text = format!(
            "XChaCha20-Poly1305 + Argon2id · Idle Auto-Lock: {}s · Secret Clipboard Auto-Clear: {}s",
            ctrl.settings.vault_idle_secs, ctrl.settings.vault_clear_secs
        );
        draw_text(
            target,
            &policy_text,
            &self.font_sub,
            D2D_RECT_F {
                left: left + 16.0,
                top: r3 + 20.0,
                right: right - 16.0,
                bottom: card_rect.bottom - 10.0,
            },
            fg_secondary,
        );

        // Local control (ADR-044)
        let other_top = card_rect.bottom + 10.0;
        let other = D2D_RECT_F {
            left,
            top: other_top,
            right,
            bottom: other_top + 58.0,
        };
        self.draw_group_card(target, other, group_bg, edge_brush);
        draw_text(
            target,
            "Let other apps pin and copy clips",
            &self.font_label,
            D2D_RECT_F {
                left: left + 16.0,
                top: other_top + 10.0,
                right: right - 72.0,
                bottom: other_top + 28.0,
            },
            fg_primary,
        );
        draw_text(
            target,
            "Only apps of your user on this PC, such as Orbit. They cannot read clips or the Vault",
            &self.font_sub,
            D2D_RECT_F {
                left: left + 16.0,
                top: other_top + 31.0,
                right: right - 72.0,
                bottom: other.bottom - 6.0,
            },
            fg_muted,
        );
        self.draw_capsule_switch(
            target,
            "allow_local_control",
            right - 16.0,
            other_top + 29.0,
            ctrl.settings.allow_local_control,
            surfaces.ground.r > 128,
            surfaces,
            white_brush,
            SettingsAction::ToggleLocalControl,
        );
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_sync_updates_section(
        &mut self,
        target: &ID2D1HwndRenderTarget,
        left: f32,
        right: f32,
        ctrl: &AppController,
        is_light: bool,
        surfaces: &SettingsSurfaces,
        group_bg: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        hover_bg: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        rule_brush: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        edge_brush: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        blue_brush: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        fg_primary: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        fg_secondary: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        fg_muted: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        white_brush: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
    ) {
        let sync_st = crate::win::sync_status();
        let now_ms = crate::controller::AppController::now_ms();

        // 1. Tailscale Zero-Config Auto-Sync Card (ADR-042)
        let peer_rows = sync_st.peers.len().max(1);
        let ts_top = 62.0;
        let ts_height = 160.0 + peer_rows as f32 * 38.0;
        let ts_card = D2D_RECT_F {
            left,
            top: ts_top,
            right,
            bottom: ts_top + ts_height,
        };
        self.draw_group_card(target, ts_card, group_bg, edge_brush);

        // Row 1: Tailscale Status + Sync Now button
        let dot_color = if sync_st.tailscale_running {
            Rgba::rgb(48, 209, 88)
        } else {
            Rgba::rgb(142, 142, 147)
        };
        if let Ok(dot_brush) = create_solid_brush(target, &rgba_to_d2d(dot_color, Some(1.0))) {
            target.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: left + 16.0,
                        top: ts_top + 22.0,
                        right: left + 26.0,
                        bottom: ts_top + 32.0,
                    },
                    radiusX: 5.0,
                    radiusY: 5.0,
                },
                &dot_brush,
            );
        }
        let ts_title = if let Some(ref ip) = sync_st.self_ip {
            format!("Tailscale Connected · {ip}")
        } else {
            "Tailscale Not Detected".to_string()
        };
        let ts_sub = if sync_st.tailscale_running {
            let online_cnt = sync_st.peers.iter().filter(|p| p.online).count();
            if online_cnt == 0 {
                format!(
                    "{} · No other Mac/Windows devices online",
                    sync_st.self_host
                )
            } else {
                format!(
                    "{} · {} same-account desktop {} online",
                    sync_st.self_host,
                    online_cnt,
                    if online_cnt == 1 { "device" } else { "devices" }
                )
            }
        } else {
            "Sign in to the same Tailscale account on Mac & Windows for zero-config sync"
                .to_string()
        };
        draw_text(
            target,
            &ts_title,
            &self.font_label,
            D2D_RECT_F {
                left: left + 34.0,
                top: ts_top + 10.0,
                right: right - 126.0,
                bottom: ts_top + 28.0,
            },
            fg_primary,
        );
        draw_text(
            target,
            &ts_sub,
            &self.font_sub,
            D2D_RECT_F {
                left: left + 34.0,
                top: ts_top + 29.0,
                right: right - 126.0,
                bottom: ts_top + 48.0,
            },
            fg_muted,
        );
        self.draw_action_button(
            target,
            D2D_RECT_F {
                left: right - 114.0,
                top: ts_top + 13.0,
                right: right - 16.0,
                bottom: ts_top + 41.0,
            },
            "Sync Now",
            true,
            hover_bg,
            edge_brush,
            blue_brush,
            fg_primary,
            white_brush,
            surfaces,
            SettingsAction::SyncNow,
        );

        // Row 2: Auto-Sync over Tailscale toggle
        let r_auto = ts_top + 54.0;
        target.FillRectangle(
            &D2D_RECT_F {
                left: left + 16.0,
                top: r_auto,
                right: right - 16.0,
                bottom: r_auto + 1.0,
            },
            rule_brush,
        );
        draw_text(
            target,
            "Auto-Sync over Tailscale",
            &self.font_label,
            D2D_RECT_F {
                left: left + 16.0,
                top: r_auto + 9.0,
                right: right - 72.0,
                bottom: r_auto + 27.0,
            },
            fg_primary,
        );
        draw_text(
            target,
            "Zero-config encrypted sync for clips, images & Pinboards (Vault never syncs)",
            &self.font_sub,
            D2D_RECT_F {
                left: left + 16.0,
                top: r_auto + 28.0,
                right: right - 72.0,
                bottom: r_auto + 47.0,
            },
            fg_muted,
        );
        self.draw_capsule_switch(
            target,
            "tailscale_auto_sync",
            right - 16.0,
            r_auto + 26.0,
            ctrl.settings.tailscale_auto_sync,
            is_light,
            surfaces,
            white_brush,
            SettingsAction::ToggleTailscaleAutoSync,
        );

        // Row 3: Universal Clipboard toggle
        let r_univ = ts_top + 107.0;
        target.FillRectangle(
            &D2D_RECT_F {
                left: left + 16.0,
                top: r_univ,
                right: right - 16.0,
                bottom: r_univ + 1.0,
            },
            rule_brush,
        );
        draw_text(
            target,
            "Universal Clipboard",
            &self.font_label,
            D2D_RECT_F {
                left: left + 16.0,
                top: r_univ + 9.0,
                right: right - 72.0,
                bottom: r_univ + 27.0,
            },
            fg_primary,
        );
        draw_text(
            target,
            "Auto-copy incoming synced clips to your OS clipboard for instant Ctrl+V",
            &self.font_sub,
            D2D_RECT_F {
                left: left + 16.0,
                top: r_univ + 28.0,
                right: right - 72.0,
                bottom: r_univ + 47.0,
            },
            fg_muted,
        );
        self.draw_capsule_switch(
            target,
            "universal_clipboard",
            right - 16.0,
            r_univ + 26.0,
            ctrl.settings.universal_clipboard,
            is_light,
            surfaces,
            white_brush,
            SettingsAction::ToggleUniversalClipboard,
        );

        // Row 4+: Discovered same-account desktop devices
        let mut py = ts_top + 160.0;
        if sync_st.peers.is_empty() {
            target.FillRectangle(
                &D2D_RECT_F {
                    left: left + 16.0,
                    top: py,
                    right: right - 16.0,
                    bottom: py + 1.0,
                },
                rule_brush,
            );
            draw_text(
                target,
                "Waiting for another Mac or Windows device on the same Tailscale account",
                &self.font_sub,
                D2D_RECT_F {
                    left: left + 16.0,
                    top: py + 11.0,
                    right: right - 16.0,
                    bottom: py + 30.0,
                },
                fg_muted,
            );
        } else {
            for peer in &sync_st.peers {
                target.FillRectangle(
                    &D2D_RECT_F {
                        left: left + 16.0,
                        top: py,
                        right: right - 16.0,
                        bottom: py + 1.0,
                    },
                    rule_brush,
                );
                let origin = crate::controller::ClipOriginOs::from_os_str(&peer.os);
                draw_icon(
                    &self.d2d_factory,
                    target,
                    origin.icon(),
                    D2D_RECT_F {
                        left: left + 16.0,
                        top: py + 11.0,
                        right: left + 31.0,
                        bottom: py + 26.0,
                    },
                    if peer.online { blue_brush } else { fg_muted },
                    self.stroke_style.as_ref(),
                );
                draw_text(
                    target,
                    &format!("{}  ·  {}", peer.host_name, peer.ip),
                    &self.font_label,
                    D2D_RECT_F {
                        left: left + 38.0,
                        top: py + 10.0,
                        right: right - 150.0,
                        bottom: py + 28.0,
                    },
                    fg_primary,
                );
                let status_lbl = if let Some(ts) = peer.last_sync_at_ms {
                    format!(
                        "Synced {}",
                        glaze_core::theme::format_relative_time(ts, now_ms)
                    )
                } else if peer.online {
                    "Online · Ready".to_string()
                } else {
                    "Offline".to_string()
                };
                draw_text(
                    target,
                    &status_lbl,
                    &self.font_sub,
                    D2D_RECT_F {
                        left: right - 146.0,
                        top: py + 11.0,
                        right: right - 16.0,
                        bottom: py + 28.0,
                    },
                    if peer.online { blue_brush } else { fg_muted },
                );
                py += 38.0;
            }
        }

        // 2. Optional LAN Pairing & Updates card
        let card_top = ts_top + ts_height + 14.0;
        let card_rect = D2D_RECT_F {
            left,
            top: card_top,
            right,
            bottom: card_top + 162.0,
        };
        self.draw_group_card(target, card_rect, group_bg, edge_brush);

        draw_text(
            target,
            &format!("Device ID: {}", ctrl.device_id),
            &self.font_label,
            D2D_RECT_F {
                left: left + 16.0,
                top: card_top + 16.0,
                right: right - 16.0,
                bottom: card_top + 38.0,
            },
            fg_primary,
        );

        let r2 = card_top + 52.0;
        target.FillRectangle(
            &D2D_RECT_F {
                left: left + 16.0,
                top: r2,
                right: right - 16.0,
                bottom: r2 + 1.0,
            },
            rule_brush,
        );
        let pairing_sub = match &ctrl.active_pairing_offer {
            Some(offer) => format!("Active Pairing Code: {}", offer.compact_code),
            None => "LAN & Tailscale P2P Noise-framed encrypted sync".to_string(),
        };
        draw_text(
            target,
            "Peer Pairing",
            &self.font_label,
            D2D_RECT_F {
                left: left + 16.0,
                top: r2 + 9.0,
                right: right - 186.0,
                bottom: r2 + 27.0,
            },
            fg_primary,
        );
        draw_text(
            target,
            &pairing_sub,
            &self.font_sub,
            D2D_RECT_F {
                left: left + 16.0,
                top: r2 + 28.0,
                right: right - 186.0,
                bottom: r2 + 48.0,
            },
            fg_muted,
        );
        self.draw_action_button(
            target,
            D2D_RECT_F {
                left: right - 174.0,
                top: r2 + 13.0,
                right: right - 16.0,
                bottom: r2 + 41.0,
            },
            "Generate Pairing Code",
            false,
            hover_bg,
            edge_brush,
            blue_brush,
            fg_primary,
            white_brush,
            surfaces,
            SettingsAction::GeneratePairingOffer,
        );

        let r3 = card_top + 106.0;
        target.FillRectangle(
            &D2D_RECT_F {
                left: left + 16.0,
                top: r3,
                right: right - 16.0,
                bottom: r3 + 1.0,
            },
            rule_brush,
        );
        let upd_st = crate::win::update_state();
        let (upd_row_label, upd_row_sub, upd_btn_label, upd_primary, upd_action) = match &upd_st {
            crate::updater::UpdateState::Available { version, .. } => (
                format!("Update Available: v{version}"),
                "Ed25519 signature verified — click to upgrade & restart".to_string(),
                format!("Update v{version}"),
                true,
                SettingsAction::InstallUpdate,
            ),
            crate::updater::UpdateState::Checking => (
                "Signed Updates".to_string(),
                "Checking GitHub Releases...".to_string(),
                "Checking...".to_string(),
                false,
                SettingsAction::CheckForUpdates,
            ),
            crate::updater::UpdateState::Downloading { version } => (
                format!("Downloading v{version}..."),
                "Verifying SHA-256 digest before installing".to_string(),
                "Downloading...".to_string(),
                true,
                SettingsAction::InstallUpdate,
            ),
            crate::updater::UpdateState::Installing { version } => (
                format!("Installing v{version}..."),
                "Running silent upgrade & auto-relaunch".to_string(),
                "Installing...".to_string(),
                true,
                SettingsAction::InstallUpdate,
            ),
            crate::updater::UpdateState::UpToDate { current } => (
                "Signed Updates".to_string(),
                format!("GlazeClip v{current} is up to date"),
                "Check for Updates".to_string(),
                false,
                SettingsAction::CheckForUpdates,
            ),
            crate::updater::UpdateState::Error { message } => (
                "Signed Updates".to_string(),
                message.clone(),
                "Retry Check".to_string(),
                false,
                SettingsAction::CheckForUpdates,
            ),
            crate::updater::UpdateState::Idle => (
                "Signed Updates".to_string(),
                "Ed25519 signed GitHub Releases".to_string(),
                "Check for Updates".to_string(),
                false,
                SettingsAction::CheckForUpdates,
            ),
        };
        draw_text(
            target,
            &upd_row_label,
            &self.font_label,
            D2D_RECT_F {
                left: left + 16.0,
                top: r3 + 9.0,
                right: right - 174.0,
                bottom: r3 + 27.0,
            },
            fg_primary,
        );
        draw_text(
            target,
            &upd_row_sub,
            &self.font_sub,
            D2D_RECT_F {
                left: left + 16.0,
                top: r3 + 28.0,
                right: right - 174.0,
                bottom: r3 + 48.0,
            },
            fg_muted,
        );
        self.draw_action_button(
            target,
            D2D_RECT_F {
                left: right - 160.0,
                top: r3 + 13.0,
                right: right - 16.0,
                bottom: r3 + 41.0,
            },
            &upd_btn_label,
            upd_primary,
            hover_bg,
            edge_brush,
            blue_brush,
            fg_primary,
            white_brush,
            surfaces,
            upd_action,
        );
        let _ = fg_secondary;
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_about_section(
        &mut self,
        target: &ID2D1HwndRenderTarget,
        left: f32,
        right: f32,
        surfaces: &SettingsSurfaces,
        group_bg: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        hover_bg: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        edge_brush: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        blue_brush: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        fg_primary: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        fg_secondary: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        fg_muted: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        white_brush: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
    ) {
        let card_rect = D2D_RECT_F {
            left,
            top: 62.0,
            right,
            bottom: 290.0,
        };
        self.draw_group_card(target, card_rect, group_bg, edge_brush);

        let badge = D2D_RECT_F {
            left: left + 20.0,
            top: card_rect.top + 20.0,
            right: left + 76.0,
            bottom: card_rect.top + 76.0,
        };
        target.FillRoundedRectangle(
            &D2D1_ROUNDED_RECT {
                rect: badge,
                radiusX: 14.0,
                radiusY: 14.0,
            },
            blue_brush,
        );
        draw_icon(
            &self.d2d_factory,
            target,
            GlazeIcon::Sparkles,
            D2D_RECT_F {
                left: badge.left + 13.0,
                top: badge.top + 13.0,
                right: badge.right - 13.0,
                bottom: badge.bottom - 13.0,
            },
            white_brush,
            self.stroke_style.as_ref(),
        );

        let about_title = format!("GlazeClip v{}", crate::updater::CURRENT_APP_VERSION);
        draw_text(
            target,
            &about_title,
            &self.font_heading,
            D2D_RECT_F {
                left: badge.right + 16.0,
                top: card_rect.top + 22.0,
                right: right - 20.0,
                bottom: card_rect.top + 48.0,
            },
            fg_primary,
        );
        draw_text(
            target,
            "Kinetic Prism · Oyenza Craft × PastePal Flow",
            &self.font_label,
            D2D_RECT_F {
                left: badge.right + 16.0,
                top: card_rect.top + 50.0,
                right: right - 20.0,
                bottom: card_rect.top + 72.0,
            },
            fg_secondary,
        );
        draw_text(
            target,
            "100% Native Rust · Win32 + Direct2D + DirectWrite · SQLite FTS5\nZero-telemetry · RAM-only Secret Guard · XChaCha20-Poly1305 Vault · P2P Noise Sync",
            &self.font_body,
            D2D_RECT_F {
                left: left + 20.0,
                top: badge.bottom + 20.0,
                right: right - 20.0,
                bottom: badge.bottom + 76.0,
            },
            fg_muted,
        );

        let (about_btn_lbl, about_action) = match crate::win::update_state() {
            crate::updater::UpdateState::Available { version, .. } => (
                format!("Update to v{version}"),
                SettingsAction::InstallUpdate,
            ),
            crate::updater::UpdateState::Checking => {
                ("Checking...".to_string(), SettingsAction::CheckForUpdates)
            }
            crate::updater::UpdateState::Downloading { version } => (
                format!("Downloading v{version}..."),
                SettingsAction::InstallUpdate,
            ),
            crate::updater::UpdateState::Installing { version } => (
                format!("Installing v{version}..."),
                SettingsAction::InstallUpdate,
            ),
            _ => (
                "Check for Updates".to_string(),
                SettingsAction::CheckForUpdates,
            ),
        };
        self.draw_action_button(
            target,
            D2D_RECT_F {
                left: left + 20.0,
                top: card_rect.bottom - 48.0,
                right: left + 180.0,
                bottom: card_rect.bottom - 20.0,
            },
            &about_btn_lbl,
            true,
            hover_bg,
            edge_brush,
            blue_brush,
            fg_primary,
            white_brush,
            surfaces,
            about_action,
        );
    }
}

const WM_SETTINGS_EDIT_ACTION: u32 = WM_APP + 55;
const SETTINGS_EDIT_COMMIT: usize = 1;
const SETTINGS_EDIT_CANCEL: usize = 2;

struct SettingsWindowContext {
    controller: Arc<Mutex<AppController>>,
    panel_hwnd: HWND,
    host_slot: Arc<Mutex<Option<isize>>>,
    renderer: Mutex<SettingsRenderer>,
    rename_edit: Mutex<Option<HWND>>,
    orig_edit_wndproc: Mutex<Option<isize>>,
    edit_font: Mutex<Option<isize>>,
    anim_timer_active: AtomicBool,
    last_anim_tick: Mutex<Option<Instant>>,
    mouse_tracking: AtomicBool,
    system_dark: bool,
}

unsafe extern "system" fn settings_edit_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let parent = GetParent(hwnd).unwrap_or_default();
    let ctx_ptr = GetWindowLongPtrW(parent, GWLP_USERDATA) as *const SettingsWindowContext;
    let orig_raw = if !ctx_ptr.is_null() {
        (*ctx_ptr).orig_edit_wndproc.lock().ok().and_then(|g| *g)
    } else {
        None
    };

    if msg == WM_CHAR && !parent.0.is_null() {
        let ch = wparam.0 as u32;
        if ch == 0x0D || ch == 0x1B {
            return LRESULT(0);
        }
    }
    if msg == WM_KEYDOWN && !parent.0.is_null() {
        let vk = wparam.0 as u16;
        if vk == VK_RETURN.0 {
            let _ = PostMessageW(
                parent,
                WM_SETTINGS_EDIT_ACTION,
                WPARAM(SETTINGS_EDIT_COMMIT),
                LPARAM(0),
            );
            return LRESULT(0);
        }
        if vk == VK_ESCAPE.0 {
            let _ = PostMessageW(
                parent,
                WM_SETTINGS_EDIT_ACTION,
                WPARAM(SETTINGS_EDIT_CANCEL),
                LPARAM(0),
            );
            return LRESULT(0);
        }
    }

    if let Some(raw) = orig_raw {
        let orig: WNDPROC = std::mem::transmute(raw);
        CallWindowProcW(orig, hwnd, msg, wparam, lparam)
    } else {
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}

unsafe fn commit_settings_pinboard_rename(hwnd: HWND, ctx: &SettingsWindowContext) {
    let col_id = ctx
        .renderer
        .lock()
        .ok()
        .and_then(|mut r| r.renaming_pinboard_id.take());
    let edit_hwnd = ctx.rename_edit.lock().ok().and_then(|g| *g);
    let new_name = edit_hwnd
        .map(|edit| {
            let len = GetWindowTextLengthW(edit);
            if len <= 0 {
                return String::new();
            }
            let mut buf = vec![0u16; (len as usize) + 1];
            let copied = GetWindowTextW(edit, &mut buf);
            String::from_utf16_lossy(&buf[..copied as usize])
        })
        .unwrap_or_default();
    if let Some(edit) = edit_hwnd {
        let _ = ShowWindow(edit, SW_HIDE);
    }
    if let (Some(id), Ok(mut ctrl)) = (col_id, ctx.controller.lock()) {
        let _ = ctrl.rename_collection(&id, &new_name);
    }
    let _ = SetFocus(hwnd);
    let _ = InvalidateRect(hwnd, None, false);
    let _ = PostMessageW(
        ctx.panel_hwnd,
        WM_GLAZE_SETTINGS_CHANGED,
        WPARAM(0),
        LPARAM(0),
    );
}

unsafe fn cancel_settings_pinboard_rename(hwnd: HWND, ctx: &SettingsWindowContext) {
    if let Ok(mut r) = ctx.renderer.lock() {
        r.renaming_pinboard_id = None;
    }
    let edit_hwnd = ctx.rename_edit.lock().ok().and_then(|g| *g);
    if let Some(edit) = edit_hwnd {
        let _ = ShowWindow(edit, SW_HIDE);
    }
    let _ = SetFocus(hwnd);
    let _ = InvalidateRect(hwnd, None, false);
}

unsafe fn wake_settings_anim_timer(hwnd: HWND, ctx: &SettingsWindowContext) {
    if !ctx.anim_timer_active.swap(true, Ordering::Relaxed) {
        if let Ok(mut t) = ctx.last_anim_tick.lock() {
            *t = Some(Instant::now());
        }
        let _ = SetTimer(hwnd, SETTINGS_ANIM_TIMER_ID, 8, None);
    }
}

unsafe fn stop_settings_anim_timer(hwnd: HWND, ctx: &SettingsWindowContext) {
    if ctx.anim_timer_active.swap(false, Ordering::Relaxed) {
        let _ = KillTimer(hwnd, SETTINGS_ANIM_TIMER_ID);
    }
    if let Ok(mut t) = ctx.last_anim_tick.lock() {
        *t = None;
    }
}

unsafe fn sync_settings_rename_edit(ctx: &SettingsWindowContext) {
    let edit_rect = ctx.renderer.lock().ok().and_then(|r| r.rename_edit_rect);
    let edit_hwnd = ctx.rename_edit.lock().ok().and_then(|g| *g);
    if let Some(edit) = edit_hwnd {
        if let Some(r) = edit_rect {
            let _ = SetWindowPos(
                edit,
                None,
                r.left as i32,
                r.top as i32,
                (r.right - r.left).max(60.0) as i32,
                (r.bottom - r.top).max(20.0) as i32,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            let _ = ShowWindow(edit, SW_SHOW);
        } else {
            let _ = ShowWindow(edit, SW_HIDE);
        }
    }
}

/// Zero-idle-RAM manager for the native Win32 + Direct2D `Advanced settings` window.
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

    /// Invalidates the open Settings window so async update / sync state repaints live.
    pub fn invalidate(&self) {
        if let Ok(slot) = self.hwnd_slot.lock() {
            if let Some(raw) = *slot {
                let existing = HWND(raw as *mut std::ffi::c_void);
                unsafe {
                    if IsWindow(existing).as_bool() {
                        let _ = InvalidateRect(existing, None, false);
                    }
                }
            }
        }
    }

    /// Opens the `Advanced settings` window (`840×580`), or focuses it if already open.
    pub fn open(
        &self,
        controller: Arc<Mutex<AppController>>,
        panel_hwnd: HWND,
        system_dark: bool,
    ) -> Result<(), String> {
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
        let is_light = controller
            .lock()
            .map(|c| c.palette(system_dark).is_light)
            .unwrap_or(!system_dark);

        let ctx = Box::new(SettingsWindowContext {
            controller: Arc::clone(&controller),
            panel_hwnd,
            host_slot: Arc::clone(&self.hwnd_slot),
            renderer: Mutex::new(renderer),
            rename_edit: Mutex::new(None),
            orig_edit_wndproc: Mutex::new(None),
            edit_font: Mutex::new(None),
            anim_timer_active: AtomicBool::new(false),
            last_anim_tick: Mutex::new(None),
            mouse_tracking: AtomicBool::new(false),
            system_dark,
        });
        let ctx_ptr = Box::into_raw(ctx);

        // Mark `settings_open = true` BEFORE creating/activating the Settings window so the dock's
        // `WM_ACTIVATE(WA_INACTIVE)` handler keeps the dock visible while Settings is open.
        if let Ok(mut ctrl) = controller.lock() {
            ctrl.settings_open = true;
        }

        unsafe {
            let hinstance = match GetModuleHandleW(None) {
                Ok(h) => h,
                Err(e) => {
                    if let Ok(mut ctrl) = controller.lock() {
                        ctrl.settings_open = false;
                    }
                    drop(Box::from_raw(ctx_ptr));
                    return Err(format!("GetModuleHandleW failed: {e}"));
                }
            };
            let class_name = w!("GlazeClipSettingsClass");

            let wc = WNDCLASSW {
                lpfnWndProc: Some(settings_wnd_proc),
                hInstance: hinstance.into(),
                hIcon: crate::win::tray::load_app_icon(hinstance),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                lpszClassName: class_name,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);

            let work = active_monitor_work_area();
            let work_w = (work.right - work.left).max(SETTINGS_WIDTH);
            let work_h = (work.bottom - work.top).max(SETTINGS_HEIGHT);
            let x = work.left + (work_w - SETTINGS_WIDTH) / 2;
            let y = work.top + (work_h - SETTINGS_HEIGHT) / 2;

            let hwnd = match CreateWindowExW(
                Default::default(),
                class_name,
                w!("Advanced settings"),
                WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN,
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
                    if let Ok(mut ctrl) = controller.lock() {
                        ctrl.settings_open = false;
                    }
                    drop(Box::from_raw(ctx_ptr));
                    return Err(format!("CreateWindowExW(settings) failed: {e}"));
                }
            };

            let ui_font = create_ui_edit_font(15);
            if !ui_font.0.is_null() {
                if let Ok(mut slot) = (*ctx_ptr).edit_font.lock() {
                    *slot = Some(ui_font.0 as isize);
                }
            }

            // Hidden inline EDIT box for Pinboard renaming inside Settings
            if let Ok(edit) = CreateWindowExW(
                Default::default(),
                w!("EDIT"),
                w!(""),
                WS_CHILD | WS_BORDER | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
                260,
                120,
                180,
                24,
                hwnd,
                HMENU(PINBOARD_RENAME_EDIT_ID as *mut c_void),
                hinstance,
                None,
            ) {
                if !ui_font.0.is_null() {
                    let _ = SendMessageW(edit, WM_SETFONT, WPARAM(ui_font.0 as usize), LPARAM(0));
                }
                let orig_proc = SetWindowLongPtrW(
                    edit,
                    GWLP_WNDPROC,
                    settings_edit_subclass_proc as *const () as isize,
                );
                if let Ok(mut slot) = (*ctx_ptr).orig_edit_wndproc.lock() {
                    *slot = Some(orig_proc);
                }
                if let Ok(mut g) = (*ctx_ptr).rename_edit.lock() {
                    *g = Some(edit);
                }
            }

            if let Ok(mut slot) = self.hwnd_slot.lock() {
                *slot = Some(hwnd.0 as isize);
            }
            let _ = apply_dwm_glass(hwnd, !is_light, true);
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
                            .ok()
                            .and_then(|r| r.hit_test(pt.x as f32, pt.y as f32))
                            .is_some()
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
        WM_SETTINGS_EDIT_ACTION => {
            match wparam.0 {
                SETTINGS_EDIT_COMMIT => commit_settings_pinboard_rename(hwnd, ctx),
                SETTINGS_EDIT_CANCEL => cancel_settings_pinboard_rename(hwnd, ctx),
                _ => {}
            }
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == SETTINGS_ANIM_TIMER_ID {
                let now = Instant::now();
                let dt = if let Ok(mut last) = ctx.last_anim_tick.lock() {
                    let prev = last.replace(now).unwrap_or(now);
                    now.saturating_duration_since(prev)
                        .as_secs_f32()
                        .clamp(0.001, 0.033)
                } else {
                    0.008
                };
                let reduce_motion = ctx
                    .controller
                    .lock()
                    .map(|c| c.reduce_motion)
                    .unwrap_or(false);
                let moving = ctx
                    .renderer
                    .lock()
                    .map(|mut r| r.tick_switch_springs(dt, reduce_motion))
                    .unwrap_or(false);
                let _ = InvalidateRect(hwnd, None, false);
                if !moving {
                    stop_settings_anim_timer(hwnd, ctx);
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
            let changed = ctx
                .renderer
                .lock()
                .map(|mut r| r.set_hover_pos(Some((x, y))))
                .unwrap_or(false);
            if changed {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            ctx.mouse_tracking.store(false, Ordering::Relaxed);
            let changed = ctx
                .renderer
                .lock()
                .map(|mut r| r.set_hover_pos(None))
                .unwrap_or(false);
            if changed {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            let is_recording = ctx
                .renderer
                .lock()
                .map(|r| r.recording_hotkey)
                .unwrap_or(false);
            if is_recording {
                let vk = wparam.0 as u16;
                // Ignore bare modifier presses until a primary key is pressed.
                let is_modifier_only = matches!(
                    vk,
                    x if x == VK_CONTROL.0
                        || x == VK_LCONTROL.0
                        || x == VK_RCONTROL.0
                        || x == VK_SHIFT.0
                        || x == VK_LSHIFT.0
                        || x == VK_RSHIFT.0
                        || x == VK_MENU.0
                        || x == VK_LMENU.0
                        || x == VK_RMENU.0
                        || x == VK_LWIN.0
                        || x == VK_RWIN.0
                );
                if is_modifier_only {
                    return LRESULT(0);
                }

                let ctrl = (GetKeyState(i32::from(VK_CONTROL.0)) as u16 & 0x8000) != 0;
                let alt = (GetKeyState(i32::from(VK_MENU.0)) as u16 & 0x8000) != 0;
                let shift = (GetKeyState(i32::from(VK_SHIFT.0)) as u16 & 0x8000) != 0;
                let win = ((GetKeyState(i32::from(VK_LWIN.0)) as u16 & 0x8000) != 0)
                    || ((GetKeyState(i32::from(VK_RWIN.0)) as u16 & 0x8000) != 0);

                if vk == VK_ESCAPE.0 && !ctrl && !alt && !shift && !win {
                    if let Ok(mut r) = ctx.renderer.lock() {
                        r.recording_hotkey = false;
                        r.hotkey_feedback = None;
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                    return LRESULT(0);
                }

                let candidate = WindowsHotkey {
                    ctrl,
                    alt,
                    shift,
                    win,
                    vk: u32::from(vk),
                };
                if !candidate.is_valid() {
                    if let Ok(mut r) = ctx.renderer.lock() {
                        r.hotkey_feedback = Some(
                            "Hold Ctrl, Alt, or Win + a key (e.g. Alt+Space, Ctrl+Alt+V)"
                                .to_string(),
                        );
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                    return LRESULT(0);
                }

                match apply_windows_hotkey(candidate) {
                    Ok(_) => {
                        if let Ok(mut ctrl_guard) = ctx.controller.lock() {
                            ctrl_guard.set_windows_hotkey(candidate);
                        }
                        let lbl = candidate.display_label();
                        if let Ok(mut r) = ctx.renderer.lock() {
                            r.recording_hotkey = false;
                            r.hotkey_feedback = Some(format!("Open Dock Hotkey set to {lbl}"));
                        }
                    }
                    Err(err) => {
                        if let Ok(mut r) = ctx.renderer.lock() {
                            r.recording_hotkey = false;
                            r.hotkey_feedback = Some(err);
                        }
                    }
                }
                let _ = InvalidateRect(hwnd, None, false);
                return LRESULT(0);
            }
            if wparam.0 as u16 == VK_ESCAPE.0 {
                let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_LBUTTONUP => {
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            let action = ctx.renderer.lock().ok().and_then(|r| r.hit_test(x, y));
            if let Some(action) = action {
                match action {
                    SettingsAction::ToggleHotkeyRecording => {
                        if let Ok(mut r) = ctx.renderer.lock() {
                            r.recording_hotkey = !r.recording_hotkey;
                            if r.recording_hotkey {
                                r.hotkey_feedback = None;
                            }
                        }
                        let _ = SetFocus(hwnd);
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                    SettingsAction::SetWindowsHotkey(hk) => {
                        match apply_windows_hotkey(hk) {
                            Ok(_) => {
                                if let Ok(mut ctrl) = ctx.controller.lock() {
                                    ctrl.set_windows_hotkey(hk);
                                }
                                let lbl = hk.display_label();
                                if let Ok(mut r) = ctx.renderer.lock() {
                                    r.recording_hotkey = false;
                                    r.hotkey_feedback =
                                        Some(format!("Open Dock Hotkey set to {lbl}"));
                                }
                            }
                            Err(err) => {
                                if let Ok(mut r) = ctx.renderer.lock() {
                                    r.recording_hotkey = false;
                                    r.hotkey_feedback = Some(err);
                                }
                            }
                        }
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                    SettingsAction::StartRenamePinboard(col_id) => {
                        let existing_name = ctx
                            .controller
                            .lock()
                            .ok()
                            .and_then(|c| {
                                c.collections
                                    .iter()
                                    .find(|col| col.collection.id == col_id)
                                    .map(|col| col.collection.name.clone())
                            })
                            .unwrap_or_default();
                        if let Ok(mut r) = ctx.renderer.lock() {
                            r.renaming_pinboard_id = Some(col_id);
                        }
                        let edit_hwnd = ctx.rename_edit.lock().ok().and_then(|g| *g);
                        if let Some(edit) = edit_hwnd {
                            let wide = HSTRING::from(existing_name.as_str());
                            let _ = SetWindowTextW(edit, &wide);
                            let _ = ShowWindow(edit, SW_SHOW);
                            let _ = SetFocus(edit);
                        }
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                    SettingsAction::CommitRenamePinboard => {
                        commit_settings_pinboard_rename(hwnd, ctx);
                    }
                    other => {
                        if matches!(other, SettingsAction::SelectSection(_)) {
                            if let Ok(mut r) = ctx.renderer.lock() {
                                r.renaming_pinboard_id = None;
                                r.recording_hotkey = false;
                            }
                            let edit_hwnd = ctx.rename_edit.lock().ok().and_then(|g| *g);
                            if let Some(edit) = edit_hwnd {
                                let _ = ShowWindow(edit, SW_HIDE);
                            }
                        }
                        let is_light = if let Ok(mut ctrl) = ctx.controller.lock() {
                            apply_settings_action(&mut ctrl, other);
                            Some(ctrl.palette(ctx.system_dark).is_light)
                        } else {
                            None
                        };
                        if let Some(light) = is_light {
                            let _ = apply_dwm_glass(hwnd, !light, true);
                        }
                        let _ = InvalidateRect(hwnd, None, false);
                        let _ = PostMessageW(
                            ctx.panel_hwnd,
                            WM_GLAZE_SETTINGS_CHANGED,
                            WPARAM(0),
                            LPARAM(0),
                        );
                    }
                }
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
            let mut needs_anim = false;
            let mut render_err = false;
            if let (Ok(ctrl), Ok(mut renderer)) = (ctx.controller.lock(), ctx.renderer.lock()) {
                if renderer
                    .render(hwnd, width, height, &ctrl, ctx.system_dark)
                    .is_err()
                {
                    render_err = true;
                }
                needs_anim = renderer.take_needs_anim();
            }
            if needs_anim {
                wake_settings_anim_timer(hwnd, ctx);
            }
            sync_settings_rename_edit(ctx);
            let _ = EndPaint(hwnd, &ps);
            if render_err {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            stop_settings_anim_timer(hwnd, ctx);
            if let Ok(mut slot) = ctx.edit_font.lock() {
                if let Some(old_font) = slot.take() {
                    let _ = DeleteObject(HGDIOBJ(old_font as *mut c_void));
                }
            }
            if let Ok(mut r) = ctx.renderer.lock() {
                r.switch_springs.clear();
            }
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
        SettingsAction::ToggleAlwaysShowShortcuts => {
            let next = !ctrl.settings.always_show_shortcuts;
            ctrl.set_always_show_shortcuts(next);
        }
        SettingsAction::ToggleLocalControl => {
            let next = !ctrl.settings.allow_local_control;
            ctrl.set_allow_local_control(next);
        }
        SettingsAction::ToggleFetchLinkPreviews => {
            let next = !ctrl.settings.fetch_link_previews;
            ctrl.set_fetch_link_previews(next);
        }
        SettingsAction::ToggleHotkeyRecording | SettingsAction::SetWindowsHotkey(_) => {}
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
        SettingsAction::CyclePinboardColor(id) => {
            let current = ctrl
                .collections
                .iter()
                .find(|c| c.collection.id == id)
                .and_then(|c| c.collection.color_hex.as_deref());
            let next_idx = current
                .and_then(|cur| {
                    PINBOARD_COLOR_PRESETS
                        .iter()
                        .position(|(_, hex)| hex.eq_ignore_ascii_case(cur))
                })
                .map(|i| (i + 1) % PINBOARD_COLOR_PRESETS.len())
                .unwrap_or(0);
            let next_hex = PINBOARD_COLOR_PRESETS[next_idx].1;
            let _ = ctrl.set_collection_style(&id, Some(next_hex), None);
        }
        SettingsAction::StartRenamePinboard(_) | SettingsAction::CommitRenamePinboard => {}
        SettingsAction::MovePinboard(id, delta) => {
            let _ = ctrl.reorder_collection(&id, delta);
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
        SettingsAction::ToggleTailscaleAutoSync => {
            let next = !ctrl.settings.tailscale_auto_sync;
            ctrl.set_tailscale_auto_sync(next);
            crate::win::set_tailscale_sync_enabled(next);
            ctrl.toast_message = Some(if next {
                "Tailscale Auto-Sync enabled".to_string()
            } else {
                "Tailscale Auto-Sync paused".to_string()
            });
        }
        SettingsAction::ToggleUniversalClipboard => {
            let next = !ctrl.settings.universal_clipboard;
            ctrl.set_universal_clipboard(next);
            ctrl.toast_message = Some(if next {
                "Universal Clipboard enabled".to_string()
            } else {
                "Universal Clipboard disabled".to_string()
            });
        }
        SettingsAction::SyncNow => {
            crate::win::trigger_sync_now();
            ctrl.toast_message = Some("Syncing Tailscale devices...".to_string());
        }
        SettingsAction::GeneratePairingOffer => {
            let _ = ctrl.ensure_pairing_offer(glaze_sync::DEFAULT_SYNC_PORT);
        }
        SettingsAction::CheckForUpdates => {
            crate::win::trigger_check_updates();
            ctrl.toast_message = Some("Checking GitHub for updates...".to_string());
        }
        SettingsAction::InstallUpdate => {
            crate::win::trigger_install_update();
        }
    }
}
