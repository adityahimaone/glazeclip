//! Direct2D + DirectWrite virtualized card strip renderer for GlazeClip on Windows.

use std::ffi::c_void;

use glaze_core::classify::CodeLanguage;
use glaze_core::highlight::{tokenize, TokenKind};
use glaze_core::model::{ClipKind, Rgba};
use glaze_core::theme::{
    format_byte_size, format_relative_time, PanelEdge, ShelfDensity, ThemePalette,
};
use glaze_storage::StoredClip;
use windows::core::{w, Interface, HRESULT, HSTRING};
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct2D::Common::{D2D1_COLOR_F, D2D_RECT_F, D2D_SIZE_U};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Factory, ID2D1HwndRenderTarget, ID2D1SolidColorBrush,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_HWND_RENDER_TARGET_PROPERTIES,
    D2D1_PRESENT_OPTIONS_NONE, D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_BOLD,
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD,
};

use crate::controller::{ActiveTab, AppController};

/// Layout spacing constants.
pub const CARD_GAP: f32 = 12.0;
pub const STRIP_PADDING_X: f32 = 14.0;
pub const CHROME_ROW_HEIGHT: f32 = 34.0;
pub const SEARCH_BAR_HEIGHT: f32 = 34.0;
pub const FOOTER_HEIGHT: f32 = 26.0;

/// Interactive chrome bar actions hit-tested from rendered rects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChromeAction {
    SelectTab(ActiveTab),
    NewPinboard,
    ToggleSearch,
    CycleFilter,
    TogglePinned,
    CycleDockEdge,
    OpenSettings,
}

/// Hit-test region recorded during rendering.
#[derive(Debug, Clone)]
pub struct HitRect<T> {
    pub rect: D2D_RECT_F,
    pub target: T,
}

impl<T> HitRect<T> {
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.rect.left && x <= self.rect.right && y >= self.rect.top && y <= self.rect.bottom
    }
}

/// Direct2D + DirectWrite renderer bound to the GlazeClip panel HWND.
pub struct PanelRenderer {
    d2d_factory: ID2D1Factory,
    _dwrite_factory: IDWriteFactory,
    target: Option<ID2D1HwndRenderTarget>,
    font_title: IDWriteTextFormat,
    font_body: IDWriteTextFormat,
    font_mono: IDWriteTextFormat,
    font_badge: IDWriteTextFormat,
    scroll_x: f32,
    scroll_y: f32,
    chrome_hits: Vec<HitRect<ChromeAction>>,
    card_hits: Vec<HitRect<usize>>,
}

impl PanelRenderer {
    /// Initializes Direct2D and DirectWrite factories and text formats.
    pub fn new() -> Result<Self, String> {
        let d2d_factory: ID2D1Factory = unsafe {
            D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)
                .map_err(|e| format!("D2D1CreateFactory failed: {e}"))?
        };
        let dwrite_factory: IDWriteFactory = unsafe {
            DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)
                .map_err(|e| format!("DWriteCreateFactory failed: {e}"))?
        };

        let font_title = create_text_format(
            &dwrite_factory,
            w!("Segoe UI Variable"),
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            13.0,
        )?;
        let font_body = create_text_format(
            &dwrite_factory,
            w!("Segoe UI Variable"),
            DWRITE_FONT_WEIGHT_NORMAL,
            12.0,
        )?;
        let font_mono = create_text_format(
            &dwrite_factory,
            w!("Cascadia Mono"),
            DWRITE_FONT_WEIGHT_NORMAL,
            11.0,
        )?;
        let font_badge = create_text_format(
            &dwrite_factory,
            w!("Segoe UI Variable"),
            DWRITE_FONT_WEIGHT_BOLD,
            10.5,
        )?;

        Ok(Self {
            d2d_factory,
            _dwrite_factory: dwrite_factory,
            target: None,
            font_title,
            font_body,
            font_mono,
            font_badge,
            scroll_x: 0.0,
            scroll_y: 0.0,
            chrome_hits: Vec::new(),
            card_hits: Vec::new(),
        })
    }

    /// Hit-tests chrome bar buttons from the most recent render pass.
    pub fn hit_test_chrome(&self, x: f32, y: f32) -> Option<ChromeAction> {
        self.chrome_hits
            .iter()
            .find(|h| h.contains(x, y))
            .map(|h| h.target.clone())
    }

    /// Hit-tests clip cards from the most recent render pass.
    pub fn hit_test_card(&self, x: f32, y: f32) -> Option<usize> {
        self.card_hits
            .iter()
            .find(|h| h.contains(x, y))
            .map(|h| h.target)
    }

    /// Returns the vertical top offset for the native search EDIT box when expanded.
    pub fn chrome_height_for_edge(edge: PanelEdge) -> f32 {
        if edge.is_horizontal() {
            CHROME_ROW_HEIGHT + 12.0
        } else {
            CHROME_ROW_HEIGHT * 2.0 + 16.0
        }
    }

    /// Ensures the HWND render target exists and matches `(width, height)`.
    pub fn ensure_target(&mut self, hwnd: HWND, width: u32, height: u32) -> Result<(), String> {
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

    /// Discards the device-dependent render target (e.g., on `D2DERR_RECREATE_TARGET`).
    pub fn discard_target(&mut self) {
        self.target = None;
    }

    /// Adjusts horizontal or vertical scroll offset so `selected_index` stays in view.
    pub fn ensure_selected_visible(
        &mut self,
        selected_index: usize,
        viewport_w: f32,
        viewport_h: f32,
        edge: PanelEdge,
        density: ShelfDensity,
    ) {
        if edge.is_horizontal() {
            let (card_w, _) = density.horizontal_card_size();
            let card_left = STRIP_PADDING_X + (selected_index as f32) * (card_w + CARD_GAP);
            let card_right = card_left + card_w;
            if card_left < self.scroll_x + STRIP_PADDING_X {
                self.scroll_x = (card_left - STRIP_PADDING_X).max(0.0);
            } else if card_right > self.scroll_x + viewport_w - STRIP_PADDING_X {
                self.scroll_x = (card_right - viewport_w + STRIP_PADDING_X).max(0.0);
            }
        } else {
            let card_h = density.vertical_card_height();
            let card_top = (selected_index as f32) * (card_h + CARD_GAP);
            let card_bottom = card_top + card_h;
            if card_top < self.scroll_y {
                self.scroll_y = card_top.max(0.0);
            } else if card_bottom > self.scroll_y + viewport_h {
                self.scroll_y = (card_bottom - viewport_h).max(0.0);
            }
        }
    }

    /// Renders the full GlazeClip v0.2 panel using `ThemePalette`, adaptive chrome bar,
    /// horizontal or vertical virtualized card strip, footer, and Quick Look overlay.
    pub fn render(
        &mut self,
        hwnd: HWND,
        width: u32,
        height: u32,
        controller: &AppController,
        system_dark: bool,
        dwm_acrylic_active: bool,
    ) -> Result<(), String> {
        self.ensure_target(hwnd, width, height)?;
        self.chrome_hits.clear();
        self.card_hits.clear();

        let w = width as f32;
        let h = height as f32;
        let edge = controller.settings.panel_edge;
        let density = controller.settings.density;
        let palette = controller.palette(system_dark);

        let chrome_h = Self::chrome_height_for_edge(edge);
        let search_h = if controller.search_expanded {
            SEARCH_BAR_HEIGHT
        } else {
            0.0
        };
        let mut strip_top = chrome_h + search_h + 6.0;
        if controller.ephemeral_secret.is_some() {
            strip_top += 40.0;
        }
        let strip_bottom = (h - FOOTER_HEIGHT - 6.0).max(strip_top + 60.0);
        self.ensure_selected_visible(
            controller.selected_index,
            w,
            strip_bottom - strip_top,
            edge,
            density,
        );

        let target = match self.target.as_ref() {
            Some(t) => t.clone(),
            None => return Ok(()),
        };

        unsafe {
            target.BeginDraw();

            // 1. Panel background surface + concentric outer border & specular rim.
            let bg_alpha = if dwm_acrylic_active && palette.uses_vibrancy {
                (f32::from(palette.panel_bg.a) / 255.0) * 0.72
            } else {
                f32::from(palette.panel_bg.a) / 255.0
            };
            let clear_color = rgba_to_d2d(palette.panel_bg, Some(bg_alpha));
            target.Clear(Some(&clear_color));

            let panel_rect = D2D_RECT_F {
                left: 0.5,
                top: 0.5,
                right: (w - 0.5).max(1.0),
                bottom: (h - 0.5).max(1.0),
            };
            if palette.panel_radius > 0.0 {
                let rr = D2D1_ROUNDED_RECT {
                    rect: panel_rect,
                    radiusX: palette.panel_radius,
                    radiusY: palette.panel_radius,
                };
                if let Ok(border_brush) =
                    create_solid_brush(&target, &rgba_to_d2d(palette.panel_border, None))
                {
                    target.DrawRoundedRectangle(&rr, &border_brush, 1.0, None);
                }
            }
            if let Ok(rim_brush) =
                create_solid_brush(&target, &rgba_to_d2d(palette.specular_rim, None))
            {
                target.FillRectangle(
                    &D2D_RECT_F {
                        left: palette.panel_radius * 0.5,
                        top: 0.0,
                        right: (w - palette.panel_radius * 0.5).max(1.0),
                        bottom: 1.0,
                    },
                    &rim_brush,
                );
            }

            // 2. Adaptive chrome bar (single-row for Bottom/Top, 2-row for Left/Right).
            self.draw_chrome_bar(&target, w, controller, &palette);

            // 3. Optional Secret Guard top banner card (ADR-006).
            let banner_top = chrome_h + search_h + 4.0;
            if let Some(ref secret) = controller.ephemeral_secret {
                self.draw_secret_guard_banner(
                    &target,
                    w,
                    banner_top,
                    secret.kind.label(),
                    &palette,
                );
            }

            // 4. Main body: Sync Pairing modal, Vault tab, or virtualized Card Strip.
            if let Some(ref offer) = controller.active_pairing_offer {
                self.draw_sync_pairing_panel(&target, w, strip_top, strip_bottom, offer, &palette);
            } else if controller.active_tab == ActiveTab::Vault {
                self.draw_vault_tab(&target, w, strip_top, strip_bottom, controller, &palette);
            } else {
                self.draw_card_strip(&target, w, strip_top, strip_bottom, controller, &palette);
            }

            // 5. Footer status & shortcut bar.
            self.draw_footer(&target, w, h, controller, &palette);

            // 6. Lightweight Direct2D Quick Look overlay on Space.
            if controller.quick_look_open {
                if let Some(clip) = controller.selected_clip() {
                    self.draw_quick_look_overlay(&target, w, h, clip, &palette);
                }
            }

            if let Err(err) = target.EndDraw(None, None) {
                self.discard_target();
                return Err(format!("EndDraw failed: {err}"));
            }
        }

        Ok(())
    }

    unsafe fn draw_chrome_bar(
        &mut self,
        target: &ID2D1HwndRenderTarget,
        width: f32,
        controller: &AppController,
        palette: &ThemePalette,
    ) {
        let edge = controller.settings.panel_edge;
        let Ok(pill_bg) = create_solid_brush(target, &rgba_to_d2d(palette.chrome_pill_bg, None))
        else {
            return;
        };
        let Ok(pill_active_bg) =
            create_solid_brush(target, &rgba_to_d2d(palette.chrome_pill_active_bg, None))
        else {
            return;
        };
        let Ok(accent_bg) = create_solid_brush(target, &rgba_to_d2d(palette.accent, Some(0.26)))
        else {
            return;
        };
        let Ok(text_primary) = create_solid_brush(target, &rgba_to_d2d(palette.text_primary, None))
        else {
            return;
        };
        let Ok(text_secondary) =
            create_solid_brush(target, &rgba_to_d2d(palette.text_secondary, None))
        else {
            return;
        };

        // Left-side navigation pills: History, Favorites, Pinboards..., +, Vault
        let mut left_items: Vec<(String, ChromeAction, bool)> = vec![
            (
                "History".to_string(),
                ChromeAction::SelectTab(ActiveTab::History),
                controller.active_tab == ActiveTab::History,
            ),
            (
                "Favorites".to_string(),
                ChromeAction::SelectTab(ActiveTab::Favorites),
                controller.active_tab == ActiveTab::Favorites,
            ),
        ];
        for col in controller.collections.iter().take(5) {
            let active = matches!(
                &controller.active_tab,
                ActiveTab::Collection(id) if id == &col.collection.id
            );
            left_items.push((
                col.collection.name.clone(),
                ChromeAction::SelectTab(ActiveTab::Collection(col.collection.id.clone())),
                active,
            ));
        }
        left_items.push(("+".to_string(), ChromeAction::NewPinboard, false));
        left_items.push((
            "Vault".to_string(),
            ChromeAction::SelectTab(ActiveTab::Vault),
            controller.active_tab == ActiveTab::Vault,
        ));

        let filter_label = match controller.filter.kind {
            None => "Filter".to_string(),
            Some(k) => format!("{k:?}"),
        };
        let right_items: Vec<(String, ChromeAction, bool)> = vec![
            (
                "🔍".to_string(),
                ChromeAction::ToggleSearch,
                controller.search_expanded,
            ),
            (
                filter_label,
                ChromeAction::CycleFilter,
                controller.filter.kind.is_some(),
            ),
            (
                "📌".to_string(),
                ChromeAction::TogglePinned,
                controller.settings.panel_pinned,
            ),
            ("✥".to_string(), ChromeAction::CycleDockEdge, false),
            (
                "⚙️".to_string(),
                ChromeAction::OpenSettings,
                controller.settings_open,
            ),
        ];

        let pill_h = 26.0;
        let row1_top = 8.0;

        if edge.is_horizontal() {
            // Single-row chrome bar: left tabs + right tools.
            let mut rx = width - STRIP_PADDING_X;
            for (label, action, active) in right_items.into_iter().rev() {
                let w_pill = (label.chars().count() as f32 * 7.5 + 18.0).clamp(30.0, 92.0);
                let rect = D2D_RECT_F {
                    left: (rx - w_pill).max(STRIP_PADDING_X),
                    top: row1_top,
                    right: rx,
                    bottom: row1_top + pill_h,
                };
                self.draw_chrome_pill(
                    target,
                    rect,
                    &label,
                    active,
                    palette.inner_radius,
                    &pill_bg,
                    if active { &accent_bg } else { &pill_active_bg },
                    &text_primary,
                    &text_secondary,
                );
                self.chrome_hits.push(HitRect {
                    rect,
                    target: action,
                });
                rx -= w_pill + 6.0;
            }

            let max_left = (rx - 8.0).max(STRIP_PADDING_X + 60.0);
            let mut lx = STRIP_PADDING_X;
            for (label, action, active) in left_items {
                let w_pill = (label.chars().count() as f32 * 7.2 + 18.0).clamp(28.0, 120.0);
                if lx + w_pill > max_left {
                    break;
                }
                let rect = D2D_RECT_F {
                    left: lx,
                    top: row1_top,
                    right: lx + w_pill,
                    bottom: row1_top + pill_h,
                };
                self.draw_chrome_pill(
                    target,
                    rect,
                    &label,
                    active,
                    palette.inner_radius,
                    &pill_bg,
                    &pill_active_bg,
                    &text_primary,
                    &text_secondary,
                );
                self.chrome_hits.push(HitRect {
                    rect,
                    target: action,
                });
                lx += w_pill + 6.0;
            }
        } else {
            // 2-row chrome bar for Left/Right vertical docking.
            let mut lx = STRIP_PADDING_X;
            for (label, action, active) in left_items {
                let w_pill = (label.chars().count() as f32 * 6.8 + 16.0).clamp(26.0, 96.0);
                if lx + w_pill > width - STRIP_PADDING_X {
                    break;
                }
                let rect = D2D_RECT_F {
                    left: lx,
                    top: row1_top,
                    right: lx + w_pill,
                    bottom: row1_top + pill_h,
                };
                self.draw_chrome_pill(
                    target,
                    rect,
                    &label,
                    active,
                    palette.inner_radius,
                    &pill_bg,
                    &pill_active_bg,
                    &text_primary,
                    &text_secondary,
                );
                self.chrome_hits.push(HitRect {
                    rect,
                    target: action,
                });
                lx += w_pill + 5.0;
            }

            let row2_top = row1_top + CHROME_ROW_HEIGHT;
            let mut rx = STRIP_PADDING_X;
            for (label, action, active) in right_items {
                let w_pill = (label.chars().count() as f32 * 7.5 + 18.0).clamp(32.0, 88.0);
                if rx + w_pill > width - STRIP_PADDING_X {
                    break;
                }
                let rect = D2D_RECT_F {
                    left: rx,
                    top: row2_top,
                    right: rx + w_pill,
                    bottom: row2_top + pill_h,
                };
                self.draw_chrome_pill(
                    target,
                    rect,
                    &label,
                    active,
                    palette.inner_radius,
                    &pill_bg,
                    if active { &accent_bg } else { &pill_active_bg },
                    &text_primary,
                    &text_secondary,
                );
                self.chrome_hits.push(HitRect {
                    rect,
                    target: action,
                });
                rx += w_pill + 6.0;
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_chrome_pill(
        &self,
        target: &ID2D1HwndRenderTarget,
        rect: D2D_RECT_F,
        label: &str,
        active: bool,
        radius: f32,
        bg_idle: &ID2D1SolidColorBrush,
        bg_active: &ID2D1SolidColorBrush,
        fg_active: &ID2D1SolidColorBrush,
        fg_idle: &ID2D1SolidColorBrush,
    ) {
        let rr = D2D1_ROUNDED_RECT {
            rect,
            radiusX: radius,
            radiusY: radius,
        };
        target.FillRoundedRectangle(&rr, if active { bg_active } else { bg_idle });
        draw_text(
            target,
            label,
            &self.font_badge,
            D2D_RECT_F {
                left: rect.left + 8.0,
                top: rect.top + 5.0,
                right: rect.right - 6.0,
                bottom: rect.bottom,
            },
            if active { fg_active } else { fg_idle },
        );
    }

    unsafe fn draw_secret_guard_banner(
        &self,
        target: &ID2D1HwndRenderTarget,
        width: f32,
        top: f32,
        secret_label: &str,
        palette: &ThemePalette,
    ) {
        let rect = D2D_RECT_F {
            left: STRIP_PADDING_X,
            top,
            right: width - STRIP_PADDING_X,
            bottom: top + 34.0,
        };
        let rr = D2D1_ROUNDED_RECT {
            rect,
            radiusX: palette.inner_radius,
            radiusY: palette.inner_radius,
        };
        if let Ok(bg) = create_solid_brush(target, &rgba_to_d2d(palette.danger, Some(0.22))) {
            target.FillRoundedRectangle(&rr, &bg);
        }
        if let Ok(border) = create_solid_brush(target, &rgba_to_d2d(palette.danger, Some(0.65))) {
            target.DrawRoundedRectangle(&rr, &border, 1.0, None);
        }
        if let Ok(fg) = create_solid_brush(target, &rgba_to_d2d(palette.text_primary, None)) {
            let msg = format!(
                "Secret Guard: {secret_label} kept in RAM only — Press Ctrl+S to Save to Vault"
            );
            draw_text(
                target,
                &msg,
                &self.font_badge,
                D2D_RECT_F {
                    left: rect.left + 10.0,
                    top: rect.top + 9.0,
                    right: rect.right - 10.0,
                    bottom: rect.bottom - 4.0,
                },
                &fg,
            );
        }
    }

    unsafe fn draw_card_strip(
        &mut self,
        target: &ID2D1HwndRenderTarget,
        width: f32,
        top: f32,
        bottom: f32,
        controller: &AppController,
        palette: &ThemePalette,
    ) {
        if controller.visible_clips.is_empty() {
            if let Ok(fg) = create_solid_brush(target, &rgba_to_d2d(palette.text_secondary, None)) {
                draw_text(
                    target,
                    "No clips yet. Copy anything (Ctrl+C) to see it here.",
                    &self.font_body,
                    D2D_RECT_F {
                        left: STRIP_PADDING_X,
                        top: top + 24.0,
                        right: width - STRIP_PADDING_X,
                        bottom,
                    },
                    &fg,
                );
            }
            return;
        }

        let now_ms = AppController::now_ms();
        let edge = controller.settings.panel_edge;
        let density = controller.settings.density;

        if edge.is_horizontal() {
            let (card_w, max_card_h) = density.horizontal_card_size();
            let stride = card_w + CARD_GAP;
            let first_idx = ((self.scroll_x - STRIP_PADDING_X).max(0.0) / stride).floor() as usize;
            let visible_count = ((width / stride).ceil() as usize) + 2;
            let last_idx = (first_idx + visible_count).min(controller.visible_clips.len());
            let card_h = (bottom - top).min(max_card_h);

            for idx in first_idx..last_idx {
                let clip = &controller.visible_clips[idx];
                let x = STRIP_PADDING_X + (idx as f32) * stride - self.scroll_x;
                let rect = D2D_RECT_F {
                    left: x,
                    top,
                    right: x + card_w,
                    bottom: top + card_h,
                };
                self.card_hits.push(HitRect { rect, target: idx });
                self.draw_clip_card(
                    target,
                    rect,
                    clip,
                    idx == controller.selected_index,
                    palette,
                    now_ms,
                );
            }
        } else {
            let card_h = density.vertical_card_height();
            let stride = card_h + CARD_GAP;
            let viewport_h = (bottom - top).max(card_h);
            let first_idx = (self.scroll_y.max(0.0) / stride).floor() as usize;
            let visible_count = ((viewport_h / stride).ceil() as usize) + 2;
            let last_idx = (first_idx + visible_count).min(controller.visible_clips.len());

            for idx in first_idx..last_idx {
                let clip = &controller.visible_clips[idx];
                let y = top + (idx as f32) * stride - self.scroll_y;
                if y + card_h < top || y > bottom {
                    continue;
                }
                let rect = D2D_RECT_F {
                    left: STRIP_PADDING_X,
                    top: y,
                    right: (width - STRIP_PADDING_X).max(STRIP_PADDING_X + 120.0),
                    bottom: (y + card_h).min(bottom),
                };
                self.card_hits.push(HitRect { rect, target: idx });
                self.draw_clip_card(
                    target,
                    rect,
                    clip,
                    idx == controller.selected_index,
                    palette,
                    now_ms,
                );
            }
        }
    }

    unsafe fn draw_clip_card(
        &self,
        target: &ID2D1HwndRenderTarget,
        rect: D2D_RECT_F,
        stored: &StoredClip,
        selected: bool,
        palette: &ThemePalette,
        now_ms: i64,
    ) {
        let kind_accent = AppController::card_accent(stored.clip.kind);
        let rr = D2D1_ROUNDED_RECT {
            rect,
            radiusX: palette.card_radius,
            radiusY: palette.card_radius,
        };

        let bg_rgba = if selected {
            palette.card_selected_bg
        } else {
            palette.card_bg
        };
        if let Ok(bg) = create_solid_brush(target, &rgba_to_d2d(bg_rgba, None)) {
            target.FillRoundedRectangle(&rr, &bg);
        }

        let border_color = if selected {
            rgba_to_d2d(palette.accent, Some(0.95))
        } else {
            rgba_to_d2d(palette.card_border, None)
        };
        if let Ok(border_brush) = create_solid_brush(target, &border_color) {
            target.DrawRoundedRectangle(&rr, &border_brush, if selected { 2.0 } else { 1.0 }, None);
        }

        // Top kind-accent header bar
        let header_rect = D2D_RECT_F {
            left: rect.left,
            top: rect.top,
            right: rect.right,
            bottom: rect.top + 28.0,
        };
        if let Ok(accent_bg) = create_solid_brush(target, &rgba_to_d2d(kind_accent, Some(0.20))) {
            target.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: header_rect,
                    radiusX: palette.card_radius,
                    radiusY: palette.card_radius,
                },
                &accent_bg,
            );
        }

        let Ok(fg_primary) = create_solid_brush(target, &rgba_to_d2d(palette.text_primary, None))
        else {
            return;
        };
        let Ok(fg_secondary) =
            create_solid_brush(target, &rgba_to_d2d(palette.text_secondary, None))
        else {
            return;
        };
        let Ok(fg_muted) = create_solid_brush(target, &rgba_to_d2d(palette.text_muted, None))
        else {
            return;
        };

        let badge = card_header_label(stored);
        let rel_time = format_relative_time(stored.clip.created_at_ms, now_ms);
        let header_text = format!("{badge} · {rel_time}");
        draw_text(
            target,
            &header_text,
            &self.font_badge,
            D2D_RECT_F {
                left: rect.left + 10.0,
                top: rect.top + 7.0,
                right: rect.right - 10.0,
                bottom: rect.top + 26.0,
            },
            &fg_primary,
        );

        let body_rect = D2D_RECT_F {
            left: rect.left + 10.0,
            top: rect.top + 34.0,
            right: rect.right - 10.0,
            bottom: (rect.bottom - 24.0).max(rect.top + 52.0),
        };

        match stored.clip.kind {
            ClipKind::Text => {
                draw_text(
                    target,
                    &stored.clip.preview,
                    &self.font_body,
                    body_rect,
                    &fg_primary,
                );
            }
            ClipKind::Code => {
                self.draw_code_card_body(target, body_rect, stored, &fg_primary);
            }
            ClipKind::Image => {
                let thumb_rect = D2D_RECT_F {
                    left: body_rect.left,
                    top: body_rect.top,
                    right: body_rect.right,
                    bottom: (body_rect.bottom - 20.0).max(body_rect.top + 28.0),
                };
                let thumb_rr = D2D1_ROUNDED_RECT {
                    rect: thumb_rect,
                    radiusX: palette.inner_radius,
                    radiusY: palette.inner_radius,
                };
                if let Ok(thumb_bg) =
                    create_solid_brush(target, &rgba_to_d2d(kind_accent, Some(0.16)))
                {
                    target.FillRoundedRectangle(&thumb_rr, &thumb_bg);
                }
                if let Ok(img_border) =
                    create_solid_brush(target, &rgba_to_d2d(palette.image_inner_border, None))
                {
                    target.DrawRoundedRectangle(&thumb_rr, &img_border, 1.0, None);
                }
                let dims = match (stored.clip.image_width, stored.clip.image_height) {
                    (Some(iw), Some(ih)) => {
                        format!("{iw}x{ih} px · {}", format_byte_size(stored.clip.byte_size))
                    }
                    _ => format!("Image · {}", format_byte_size(stored.clip.byte_size)),
                };
                draw_text(
                    target,
                    &dims,
                    &self.font_badge,
                    D2D_RECT_F {
                        left: body_rect.left,
                        top: thumb_rect.bottom + 4.0,
                        right: body_rect.right,
                        bottom: body_rect.bottom,
                    },
                    &fg_primary,
                );
            }
            ClipKind::Link => {
                let domain = stored.clip.domain.as_deref().unwrap_or("link");
                draw_text(
                    target,
                    domain,
                    &self.font_title,
                    D2D_RECT_F {
                        left: body_rect.left,
                        top: body_rect.top,
                        right: body_rect.right,
                        bottom: body_rect.top + 20.0,
                    },
                    &fg_primary,
                );
                draw_text(
                    target,
                    &stored.clip.preview,
                    &self.font_body,
                    D2D_RECT_F {
                        left: body_rect.left,
                        top: body_rect.top + 22.0,
                        right: body_rect.right,
                        bottom: body_rect.bottom,
                    },
                    &fg_secondary,
                );
            }
            ClipKind::File => {
                let file_name = stored
                    .clip
                    .file_paths
                    .first()
                    .and_then(|p| std::path::Path::new(p).file_name())
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| stored.clip.preview.clone());
                let size_label = format_byte_size(stored.clip.byte_size);
                let text = format!("[FILE] {file_name}\n{size_label}");
                draw_text(target, &text, &self.font_body, body_rect, &fg_primary);
            }
            ClipKind::Color => {
                let swatch_rgba = stored.clip.color_rgba.unwrap_or(kind_accent);
                let swatch_h = ((body_rect.bottom - body_rect.top) * 0.55).clamp(28.0, 64.0);
                let swatch_rect = D2D_RECT_F {
                    left: body_rect.left,
                    top: body_rect.top,
                    right: body_rect.right,
                    bottom: body_rect.top + swatch_h,
                };
                if let Ok(swatch_brush) =
                    create_solid_brush(target, &rgba_to_d2d(swatch_rgba, Some(1.0)))
                {
                    target.FillRoundedRectangle(
                        &D2D1_ROUNDED_RECT {
                            rect: swatch_rect,
                            radiusX: palette.inner_radius,
                            radiusY: palette.inner_radius,
                        },
                        &swatch_brush,
                    );
                }
                let hex = stored.clip.color_hex.as_deref().unwrap_or("#000000");
                let rgb = format!(
                    "RGB({}, {}, {})",
                    swatch_rgba.r, swatch_rgba.g, swatch_rgba.b
                );
                draw_text(
                    target,
                    &format!("{hex}\n{rgb}"),
                    &self.font_mono,
                    D2D_RECT_F {
                        left: body_rect.left,
                        top: swatch_rect.bottom + 6.0,
                        right: body_rect.right,
                        bottom: body_rect.bottom,
                    },
                    &fg_primary,
                );
            }
        }

        // Source app + size footer inside card
        let source = stored.clip.source_app.as_deref().unwrap_or("Clipboard");
        let pin_marker = if stored.clip.pinned { "★ " } else { "" };
        let size_str = format_byte_size(stored.clip.byte_size);
        draw_text(
            target,
            &format!("{pin_marker}{source} · {size_str}"),
            &self.font_badge,
            D2D_RECT_F {
                left: rect.left + 10.0,
                top: rect.bottom - 20.0,
                right: rect.right - 10.0,
                bottom: rect.bottom - 4.0,
            },
            &fg_muted,
        );
    }

    unsafe fn draw_code_card_body(
        &self,
        target: &ID2D1HwndRenderTarget,
        rect: D2D_RECT_F,
        stored: &StoredClip,
        fallback_brush: &ID2D1SolidColorBrush,
    ) {
        let source = stored
            .clip
            .text_content
            .as_deref()
            .unwrap_or(&stored.clip.preview);
        let lang = stored
            .clip
            .language
            .as_deref()
            .and_then(parse_code_language);
        let spans = tokenize(source, lang);

        let mut y = rect.top;
        let mut x = rect.left;
        let line_h = 14.5;

        for span in spans.iter().take(64) {
            if y + line_h > rect.bottom {
                break;
            }
            let slice = span.slice(source);
            let brush = create_solid_brush(target, &token_color(span.kind)).ok();
            let active_brush = brush.as_ref().unwrap_or(fallback_brush);

            for (line_idx, part) in slice.split('\n').enumerate() {
                if line_idx > 0 {
                    y += line_h;
                    x = rect.left;
                    if y + line_h > rect.bottom {
                        break;
                    }
                }
                if part.is_empty() {
                    continue;
                }
                let approx_w = (part.len() as f32) * 6.5;
                let r = D2D_RECT_F {
                    left: x,
                    top: y,
                    right: (x + approx_w).min(rect.right),
                    bottom: y + line_h,
                };
                draw_text(target, part, &self.font_mono, r, active_brush);
                x += approx_w;
            }
        }
    }

    unsafe fn draw_vault_tab(
        &self,
        target: &ID2D1HwndRenderTarget,
        width: f32,
        top: f32,
        bottom: f32,
        controller: &AppController,
        palette: &ThemePalette,
    ) {
        let Ok(fg) = create_solid_brush(target, &rgba_to_d2d(palette.text_primary, None)) else {
            return;
        };
        let Ok(fg_sub) = create_solid_brush(target, &rgba_to_d2d(palette.text_secondary, None))
        else {
            return;
        };

        if controller.vault_session.is_locked() {
            draw_text(
                target,
                "Vault is Locked — Unlock with Master Password or Windows Hello (Ctrl+L to lock)",
                &self.font_title,
                D2D_RECT_F {
                    left: STRIP_PADDING_X,
                    top: top + 20.0,
                    right: width - STRIP_PADDING_X,
                    bottom,
                },
                &fg,
            );
            return;
        }

        let mut y = top + 8.0;
        if controller.vault_items.is_empty() {
            draw_text(
                target,
                "Vault unlocked. No encrypted items yet.",
                &self.font_body,
                D2D_RECT_F {
                    left: STRIP_PADDING_X,
                    top: y,
                    right: width - STRIP_PADDING_X,
                    bottom,
                },
                &fg_sub,
            );
            return;
        }

        for (idx, item) in controller.vault_items.iter().enumerate() {
            if y + 32.0 > bottom {
                break;
            }
            let prefix = if idx == controller.selected_index {
                "▸ "
            } else {
                "  "
            };
            let line = format!("{prefix}[{}] {}", item.kind, item.label);
            draw_text(
                target,
                &line,
                &self.font_body,
                D2D_RECT_F {
                    left: STRIP_PADDING_X,
                    top: y,
                    right: width - STRIP_PADDING_X,
                    bottom: y + 28.0,
                },
                &fg,
            );
            y += 30.0;
        }
    }

    unsafe fn draw_sync_pairing_panel(
        &self,
        target: &ID2D1HwndRenderTarget,
        width: f32,
        top: f32,
        bottom: f32,
        offer: &glaze_sync::PairingOffer,
        palette: &ThemePalette,
    ) {
        let Ok(fg) = create_solid_brush(target, &rgba_to_d2d(palette.text_primary, None)) else {
            return;
        };
        let Ok(dark_module) = create_solid_brush(
            target,
            &D2D1_COLOR_F {
                r: 0.05,
                g: 0.06,
                b: 0.08,
                a: 1.0,
            },
        ) else {
            return;
        };
        let Ok(light_bg) = create_solid_brush(
            target,
            &D2D1_COLOR_F {
                r: 0.98,
                g: 0.98,
                b: 0.99,
                a: 1.0,
            },
        ) else {
            return;
        };

        let code = &offer.compact_code;
        draw_text(
            target,
            &format!(
                "Sync Pairing Code: {code}\nScan QR or enter <IP>:<Port>#<PIN> on peer device"
            ),
            &self.font_title,
            D2D_RECT_F {
                left: STRIP_PADDING_X,
                top: top + 8.0,
                right: width - STRIP_PADDING_X,
                bottom: top + 52.0,
            },
            &fg,
        );

        let n = offer.qr.size;
        if n > 0 {
            let qr_size = (bottom - top - 70.0).clamp(64.0, 152.0);
            let cell = qr_size / (n as f32);
            let origin_x = STRIP_PADDING_X;
            let origin_y = top + 58.0;

            target.FillRectangle(
                &D2D_RECT_F {
                    left: origin_x - 6.0,
                    top: origin_y - 6.0,
                    right: origin_x + qr_size + 6.0,
                    bottom: origin_y + qr_size + 6.0,
                },
                &light_bg,
            );

            for row_idx in 0..n {
                for col_idx in 0..n {
                    if offer.qr.get(col_idx, row_idx) {
                        let x = origin_x + (col_idx as f32) * cell;
                        let y = origin_y + (row_idx as f32) * cell;
                        target.FillRectangle(
                            &D2D_RECT_F {
                                left: x,
                                top: y,
                                right: x + cell,
                                bottom: y + cell,
                            },
                            &dark_module,
                        );
                    }
                }
            }
        }
    }

    unsafe fn draw_footer(
        &self,
        target: &ID2D1HwndRenderTarget,
        width: f32,
        height: f32,
        controller: &AppController,
        palette: &ThemePalette,
    ) {
        let Ok(fg) = create_solid_brush(target, &rgba_to_d2d(palette.text_secondary, None)) else {
            return;
        };
        let pinned_badge = if controller.settings.panel_pinned {
            "📌 Pinned · "
        } else {
            ""
        };
        let default_status = format!(
            "{pinned_badge}Enter: Paste · Ctrl+F: Search · Ctrl+P: Pin · Ctrl+,: Settings · Esc: Close"
        );
        let status = controller
            .toast_message
            .as_deref()
            .unwrap_or(&default_status);
        draw_text(
            target,
            status,
            &self.font_badge,
            D2D_RECT_F {
                left: STRIP_PADDING_X,
                top: height - FOOTER_HEIGHT + 5.0,
                right: width - STRIP_PADDING_X,
                bottom: height - 4.0,
            },
            &fg,
        );
    }

    unsafe fn draw_quick_look_overlay(
        &self,
        target: &ID2D1HwndRenderTarget,
        width: f32,
        height: f32,
        stored: &StoredClip,
        palette: &ThemePalette,
    ) {
        if let Ok(scrim) = create_solid_brush(
            target,
            &D2D1_COLOR_F {
                r: 0.04,
                g: 0.05,
                b: 0.08,
                a: 0.84,
            },
        ) {
            target.FillRectangle(
                &D2D_RECT_F {
                    left: 0.0,
                    top: 0.0,
                    right: width,
                    bottom: height,
                },
                &scrim,
            );
        }

        let modal = D2D_RECT_F {
            left: 28.0,
            top: 24.0,
            right: (width - 28.0).max(60.0),
            bottom: (height - 24.0).max(60.0),
        };
        let rr = D2D1_ROUNDED_RECT {
            rect: modal,
            radiusX: palette.card_radius,
            radiusY: palette.card_radius,
        };
        if let Ok(bg) = create_solid_brush(target, &rgba_to_d2d(palette.panel_bg, Some(0.96))) {
            target.FillRoundedRectangle(&rr, &bg);
        }
        if let Ok(border) = create_solid_brush(target, &rgba_to_d2d(palette.panel_border, None)) {
            target.DrawRoundedRectangle(&rr, &border, 1.5, None);
        }
        if let Ok(fg) = create_solid_brush(target, &rgba_to_d2d(palette.text_primary, None)) {
            let body = stored
                .clip
                .text_content
                .as_deref()
                .unwrap_or(&stored.clip.preview);
            let title = format!(
                "Quick Look — {} (Space/Esc to close)",
                card_header_label(stored)
            );
            draw_text(
                target,
                &title,
                &self.font_title,
                D2D_RECT_F {
                    left: modal.left + 14.0,
                    top: modal.top + 10.0,
                    right: modal.right - 14.0,
                    bottom: modal.top + 32.0,
                },
                &fg,
            );
            draw_text(
                target,
                body,
                &self.font_mono,
                D2D_RECT_F {
                    left: modal.left + 14.0,
                    top: modal.top + 38.0,
                    right: modal.right - 14.0,
                    bottom: modal.bottom - 12.0,
                },
                &fg,
            );
        }
    }
}

pub(crate) fn create_text_format(
    factory: &IDWriteFactory,
    family: windows::core::PCWSTR,
    weight: windows::Win32::Graphics::DirectWrite::DWRITE_FONT_WEIGHT,
    size: f32,
) -> Result<IDWriteTextFormat, String> {
    unsafe {
        factory
            .CreateTextFormat(
                family,
                None,
                weight,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size,
                w!("en-US"),
            )
            .map_err(|e| format!("CreateTextFormat failed: {e}"))
    }
}

pub(crate) unsafe fn draw_text(
    target: &ID2D1HwndRenderTarget,
    text: &str,
    format: &IDWriteTextFormat,
    rect: D2D_RECT_F,
    brush: &ID2D1SolidColorBrush,
) {
    let wide = HSTRING::from(text);
    target.DrawText(
        wide.as_wide(),
        format,
        &rect,
        brush,
        windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_CLIP,
        windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
    );
}

#[repr(C)]
#[derive(Default)]
struct RawD2D1RenderTargetProperties {
    ty: u32,
    dxgi_format: u32,
    alpha_mode: u32,
    dpi_x: f32,
    dpi_y: f32,
    usage: u32,
    min_level: u32,
}

pub(crate) unsafe fn create_hwnd_render_target(
    factory: &ID2D1Factory,
    hwnd_props: &D2D1_HWND_RENDER_TARGET_PROPERTIES,
) -> Result<ID2D1HwndRenderTarget, String> {
    type CreateHwndRtFn = unsafe extern "system" fn(
        *mut c_void,
        *const RawD2D1RenderTargetProperties,
        *const D2D1_HWND_RENDER_TARGET_PROPERTIES,
        *mut *mut c_void,
    ) -> HRESULT;

    let raw = factory.as_raw();
    let vtbl = *(raw as *const *const usize);
    // ID2D1Factory::CreateHwndRenderTarget is COM vtable slot 14.
    let func: CreateHwndRtFn = std::mem::transmute(*vtbl.add(14));
    let rt_props = RawD2D1RenderTargetProperties::default();
    let mut out: *mut c_void = std::ptr::null_mut();
    let hr = func(raw, &rt_props, hwnd_props, &mut out);
    hr.ok()
        .map_err(|e| format!("CreateHwndRenderTarget failed: {e}"))?;
    Ok(ID2D1HwndRenderTarget::from_raw(out))
}

pub(crate) unsafe fn create_solid_brush(
    target: &ID2D1HwndRenderTarget,
    color: &D2D1_COLOR_F,
) -> Result<ID2D1SolidColorBrush, String> {
    type CreateSolidColorBrushFn = unsafe extern "system" fn(
        *mut c_void,
        *const D2D1_COLOR_F,
        *const c_void,
        *mut *mut c_void,
    ) -> HRESULT;

    let raw = target.as_raw();
    let vtbl = *(raw as *const *const usize);
    // ID2D1RenderTarget::CreateSolidColorBrush is COM vtable slot 8.
    let func: CreateSolidColorBrushFn = std::mem::transmute(*vtbl.add(8));
    let mut out: *mut c_void = std::ptr::null_mut();
    let hr = func(raw, color, std::ptr::null(), &mut out);
    hr.ok()
        .map_err(|e| format!("CreateSolidColorBrush failed: {e}"))?;
    Ok(ID2D1SolidColorBrush::from_raw(out))
}

pub(crate) fn rgba_to_d2d(c: Rgba, alpha_override: Option<f32>) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: f32::from(c.r) / 255.0,
        g: f32::from(c.g) / 255.0,
        b: f32::from(c.b) / 255.0,
        a: alpha_override.unwrap_or_else(|| f32::from(c.a) / 255.0),
    }
}

fn token_color(kind: TokenKind) -> D2D1_COLOR_F {
    match kind {
        TokenKind::Keyword => D2D1_COLOR_F {
            r: 0.78,
            g: 0.56,
            b: 1.0,
            a: 1.0,
        },
        TokenKind::String => D2D1_COLOR_F {
            r: 0.62,
            g: 0.88,
            b: 0.56,
            a: 1.0,
        },
        TokenKind::Comment => D2D1_COLOR_F {
            r: 0.55,
            g: 0.60,
            b: 0.68,
            a: 1.0,
        },
        TokenKind::Number => D2D1_COLOR_F {
            r: 0.98,
            g: 0.72,
            b: 0.42,
            a: 1.0,
        },
        TokenKind::Type => D2D1_COLOR_F {
            r: 0.48,
            g: 0.82,
            b: 0.96,
            a: 1.0,
        },
        TokenKind::Function => D2D1_COLOR_F {
            r: 0.50,
            g: 0.72,
            b: 1.0,
            a: 1.0,
        },
        TokenKind::Punctuation => D2D1_COLOR_F {
            r: 0.76,
            g: 0.80,
            b: 0.86,
            a: 1.0,
        },
        TokenKind::Plain => D2D1_COLOR_F {
            r: 0.94,
            g: 0.96,
            b: 0.98,
            a: 1.0,
        },
    }
}

fn card_header_label(stored: &StoredClip) -> String {
    match stored.clip.kind {
        ClipKind::Text => "TEXT".to_string(),
        ClipKind::Code => format!(
            "CODE · {}",
            stored
                .clip
                .language
                .as_deref()
                .unwrap_or("plain")
                .to_uppercase()
        ),
        ClipKind::Image => "IMAGE".to_string(),
        ClipKind::Link => "LINK".to_string(),
        ClipKind::File => "FILE".to_string(),
        ClipKind::Color => "COLOR".to_string(),
    }
}

fn parse_code_language(name: &str) -> Option<CodeLanguage> {
    match name.to_ascii_lowercase().as_str() {
        "rust" => Some(CodeLanguage::Rust),
        "typescript" => Some(CodeLanguage::TypeScript),
        "javascript" => Some(CodeLanguage::JavaScript),
        "python" => Some(CodeLanguage::Python),
        "go" => Some(CodeLanguage::Go),
        "json" => Some(CodeLanguage::Json),
        "sql" => Some(CodeLanguage::Sql),
        "shell" | "bash" | "sh" => Some(CodeLanguage::Shell),
        "html" => Some(CodeLanguage::Html),
        "css" => Some(CodeLanguage::Css),
        _ => None,
    }
}
