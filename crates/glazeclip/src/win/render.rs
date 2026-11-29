//! Direct2D + DirectWrite virtualized card strip renderer for GlazeClip on Windows.

use std::ffi::c_void;

use glaze_core::classify::CodeLanguage;
use glaze_core::glass::{GlassStyle, GlassTokens, SMOKED_OPACITY};
use glaze_core::highlight::{tokenize, TokenKind};
use glaze_core::model::{ClipKind, Rgba};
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

/// Card geometry constants for the horizontal Bottom Card Strip.
pub const CARD_WIDTH: f32 = 216.0;
pub const CARD_HEIGHT: f32 = 256.0;
pub const CARD_GAP: f32 = 12.0;
pub const STRIP_PADDING_X: f32 = 16.0;
pub const HEADER_HEIGHT: f32 = 52.0;
pub const TAB_BAR_HEIGHT: f32 = 34.0;
pub const FOOTER_HEIGHT: f32 = 28.0;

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
            13.5,
        )?;
        let font_body = create_text_format(
            &dwrite_factory,
            w!("Segoe UI Variable"),
            DWRITE_FONT_WEIGHT_NORMAL,
            12.5,
        )?;
        let font_mono = create_text_format(
            &dwrite_factory,
            w!("Cascadia Mono"),
            DWRITE_FONT_WEIGHT_NORMAL,
            11.5,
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
        })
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

    /// Adjusts horizontal scroll offset so `selected_index` stays in view.
    pub fn ensure_selected_visible(&mut self, selected_index: usize, viewport_width: f32) {
        let card_left = STRIP_PADDING_X + (selected_index as f32) * (CARD_WIDTH + CARD_GAP);
        let card_right = card_left + CARD_WIDTH;
        if card_left < self.scroll_x + STRIP_PADDING_X {
            self.scroll_x = (card_left - STRIP_PADDING_X).max(0.0);
        } else if card_right > self.scroll_x + viewport_width - STRIP_PADDING_X {
            self.scroll_x = (card_right - viewport_width + STRIP_PADDING_X).max(0.0);
        }
    }

    /// Renders the full GlazeClip panel: glass surface, tabs, Secret Guard banner,
    /// virtualized card strip (or Vault / Sync Pairing view), footer, and Quick Look overlay.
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
        let w = width as f32;
        let h = height as f32;
        self.ensure_selected_visible(controller.selected_index, w);

        let target = match self.target.as_ref() {
            Some(t) => t.clone(),
            None => return Ok(()),
        };
        let tokens = controller.glass_tokens(system_dark);

        unsafe {
            target.BeginDraw();

            // 1. Background surface: transparent tint over DWM Acrylic, or Smoked Glass fallback.
            let bg_alpha = if dwm_acrylic_active && tokens.style == GlassStyle::Liquid {
                tokens.surface_opacity * 0.45
            } else {
                SMOKED_OPACITY
            };
            let bg = rgba_to_d2d(tokens.surface_tint, Some(bg_alpha));
            target.Clear(Some(&bg));

            // 1px top specular highlight border (ADR-010 Liquid/Smoked Glass).
            if let Ok(border_brush) =
                create_solid_brush(&target, &rgba_to_d2d(tokens.border_rgba, None))
            {
                target.FillRectangle(
                    &D2D_RECT_F {
                        left: 0.0,
                        top: 0.0,
                        right: w,
                        bottom: 1.0,
                    },
                    &border_brush,
                );
            }

            // 2. Tab bar (History, Favorites, Vault, Collections 1..9)
            self.draw_tab_bar(&target, w, controller, &tokens);

            // 3. Optional Secret Guard top banner card (ADR-006)
            let mut strip_top = HEADER_HEIGHT + TAB_BAR_HEIGHT + 8.0;
            if let Some(ref secret) = controller.ephemeral_secret {
                self.draw_secret_guard_banner(&target, w, strip_top, secret.kind.label(), &tokens);
                strip_top += 44.0;
            }

            // 4. Main body: Sync Pairing modal, Vault tab, or virtualized Card Strip
            let strip_bottom = (h - FOOTER_HEIGHT - 8.0).max(strip_top + 60.0);
            if let Some(ref offer) = controller.active_pairing_offer {
                self.draw_sync_pairing_panel(&target, w, strip_top, strip_bottom, offer, &tokens);
            } else if controller.active_tab == ActiveTab::Vault {
                self.draw_vault_tab(&target, w, strip_top, strip_bottom, controller, &tokens);
            } else {
                self.draw_card_strip(&target, w, strip_top, strip_bottom, controller, &tokens);
            }

            // 5. Footer status & shortcut bar
            self.draw_footer(&target, w, h, controller, &tokens);

            // 6. Lightweight Direct2D Quick Look overlay on Space
            if controller.quick_look_open {
                if let Some(clip) = controller.selected_clip() {
                    self.draw_quick_look_overlay(&target, w, h, clip, &tokens);
                }
            }

            if let Err(err) = target.EndDraw(None, None) {
                self.discard_target();
                return Err(format!("EndDraw failed: {err}"));
            }
        }

        Ok(())
    }

    unsafe fn draw_tab_bar(
        &self,
        target: &ID2D1HwndRenderTarget,
        width: f32,
        controller: &AppController,
        tokens: &GlassTokens,
    ) {
        let y = HEADER_HEIGHT;
        let mut x = STRIP_PADDING_X;

        let mut tabs: Vec<(String, bool)> = vec![
            (
                "History".to_string(),
                controller.active_tab == ActiveTab::History,
            ),
            (
                "Favorites".to_string(),
                controller.active_tab == ActiveTab::Favorites,
            ),
            (
                "Vault".to_string(),
                controller.active_tab == ActiveTab::Vault,
            ),
        ];
        for (idx, col) in controller.collections.iter().take(9).enumerate() {
            let active = matches!(
                &controller.active_tab,
                ActiveTab::Collection(id) if id == &col.collection.id
            );
            tabs.push((format!("{} ({})", col.collection.name, idx + 1), active));
        }

        let Ok(active_bg) = create_solid_brush(
            target,
            &D2D1_COLOR_F {
                r: 0.23,
                g: 0.51,
                b: 0.96,
                a: 0.28,
            },
        ) else {
            return;
        };
        let Ok(text_primary) = create_solid_brush(target, &rgba_to_d2d(tokens.text_primary, None))
        else {
            return;
        };
        let Ok(text_secondary) =
            create_solid_brush(target, &rgba_to_d2d(tokens.text_secondary, None))
        else {
            return;
        };

        for (label, active) in tabs {
            let tab_w = (label.len() as f32 * 7.2 + 20.0).clamp(64.0, 150.0);
            if x + tab_w > width - STRIP_PADDING_X {
                break;
            }
            let rect = D2D_RECT_F {
                left: x,
                top: y + 4.0,
                right: x + tab_w,
                bottom: y + TAB_BAR_HEIGHT - 4.0,
            };
            if active {
                let rr = D2D1_ROUNDED_RECT {
                    rect,
                    radiusX: 8.0,
                    radiusY: 8.0,
                };
                target.FillRoundedRectangle(&rr, &active_bg);
            }
            draw_text(
                target,
                &label,
                &self.font_badge,
                D2D_RECT_F {
                    left: rect.left + 8.0,
                    top: rect.top + 5.0,
                    right: rect.right - 6.0,
                    bottom: rect.bottom,
                },
                if active {
                    &text_primary
                } else {
                    &text_secondary
                },
            );
            x += tab_w + 6.0;
        }
    }

    unsafe fn draw_secret_guard_banner(
        &self,
        target: &ID2D1HwndRenderTarget,
        width: f32,
        top: f32,
        secret_label: &str,
        tokens: &GlassTokens,
    ) {
        let rect = D2D_RECT_F {
            left: STRIP_PADDING_X,
            top,
            right: width - STRIP_PADDING_X,
            bottom: top + 36.0,
        };
        let rr = D2D1_ROUNDED_RECT {
            rect,
            radiusX: 10.0,
            radiusY: 10.0,
        };
        if let Ok(bg) = create_solid_brush(
            target,
            &D2D1_COLOR_F {
                r: 0.92,
                g: 0.32,
                b: 0.28,
                a: 0.24,
            },
        ) {
            target.FillRoundedRectangle(&rr, &bg);
        }
        if let Ok(border) = create_solid_brush(
            target,
            &D2D1_COLOR_F {
                r: 0.96,
                g: 0.45,
                b: 0.40,
                a: 0.65,
            },
        ) {
            target.DrawRoundedRectangle(&rr, &border, 1.0, None);
        }
        if let Ok(fg) = create_solid_brush(target, &rgba_to_d2d(tokens.text_primary, None)) {
            let msg = format!(
                "Secret Guard: {secret_label} kept in RAM only (not saved to History) — Press Ctrl+S to Save to Vault"
            );
            draw_text(
                target,
                &msg,
                &self.font_badge,
                D2D_RECT_F {
                    left: rect.left + 12.0,
                    top: rect.top + 10.0,
                    right: rect.right - 12.0,
                    bottom: rect.bottom - 4.0,
                },
                &fg,
            );
        }
    }

    unsafe fn draw_card_strip(
        &self,
        target: &ID2D1HwndRenderTarget,
        width: f32,
        top: f32,
        bottom: f32,
        controller: &AppController,
        tokens: &GlassTokens,
    ) {
        if controller.visible_clips.is_empty() {
            if let Ok(fg) = create_solid_brush(target, &rgba_to_d2d(tokens.text_secondary, None)) {
                draw_text(
                    target,
                    "No clips yet. Copy anything (Ctrl+C) to see it here.",
                    &self.font_body,
                    D2D_RECT_F {
                        left: STRIP_PADDING_X,
                        top: top + 36.0,
                        right: width - STRIP_PADDING_X,
                        bottom,
                    },
                    &fg,
                );
            }
            return;
        }

        // Virtualized range calculation: only render cards intersecting the viewport.
        let stride = CARD_WIDTH + CARD_GAP;
        let first_idx = ((self.scroll_x - STRIP_PADDING_X).max(0.0) / stride).floor() as usize;
        let visible_count = ((width / stride).ceil() as usize) + 2;
        let last_idx = (first_idx + visible_count).min(controller.visible_clips.len());
        let card_h = (bottom - top).min(CARD_HEIGHT);

        for idx in first_idx..last_idx {
            let clip = &controller.visible_clips[idx];
            let x = STRIP_PADDING_X + (idx as f32) * stride - self.scroll_x;
            let rect = D2D_RECT_F {
                left: x,
                top,
                right: x + CARD_WIDTH,
                bottom: top + card_h,
            };
            self.draw_clip_card(target, rect, clip, idx == controller.selected_index, tokens);
        }
    }

    unsafe fn draw_clip_card(
        &self,
        target: &ID2D1HwndRenderTarget,
        rect: D2D_RECT_F,
        stored: &StoredClip,
        selected: bool,
        tokens: &GlassTokens,
    ) {
        let accent = AppController::card_accent(stored.clip.kind);
        let rr = D2D1_ROUNDED_RECT {
            rect,
            radiusX: tokens.corner_radius,
            radiusY: tokens.corner_radius,
        };

        let card_alpha = if selected { 0.34 } else { 0.20 };
        if let Ok(bg) = create_solid_brush(
            target,
            &D2D1_COLOR_F {
                r: 0.14,
                g: 0.16,
                b: 0.20,
                a: card_alpha,
            },
        ) {
            target.FillRoundedRectangle(&rr, &bg);
        }

        let border_color = if selected {
            rgba_to_d2d(accent, Some(0.95))
        } else {
            rgba_to_d2d(tokens.border_rgba, None)
        };
        if let Ok(border_brush) = create_solid_brush(target, &border_color) {
            target.DrawRoundedRectangle(&rr, &border_brush, if selected { 2.0 } else { 1.0 }, None);
        }

        // Top accent header bar
        let header_rect = D2D_RECT_F {
            left: rect.left,
            top: rect.top,
            right: rect.right,
            bottom: rect.top + 30.0,
        };
        if let Ok(accent_bg) = create_solid_brush(target, &rgba_to_d2d(accent, Some(0.22))) {
            target.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: header_rect,
                    radiusX: tokens.corner_radius,
                    radiusY: tokens.corner_radius,
                },
                &accent_bg,
            );
        }

        let Ok(fg_primary) = create_solid_brush(target, &rgba_to_d2d(tokens.text_primary, None))
        else {
            return;
        };
        let Ok(fg_secondary) =
            create_solid_brush(target, &rgba_to_d2d(tokens.text_secondary, None))
        else {
            return;
        };

        let badge = card_header_label(stored);
        draw_text(
            target,
            &badge,
            &self.font_badge,
            D2D_RECT_F {
                left: rect.left + 10.0,
                top: rect.top + 8.0,
                right: rect.right - 10.0,
                bottom: rect.top + 28.0,
            },
            &fg_primary,
        );

        let body_rect = D2D_RECT_F {
            left: rect.left + 10.0,
            top: rect.top + 38.0,
            right: rect.right - 10.0,
            bottom: rect.bottom - 26.0,
        };

        // Render specialized content for each of the 6 card types.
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
                    bottom: (body_rect.bottom - 24.0).max(body_rect.top + 32.0),
                };
                if let Ok(thumb_bg) = create_solid_brush(target, &rgba_to_d2d(accent, Some(0.16))) {
                    target.FillRoundedRectangle(
                        &D2D1_ROUNDED_RECT {
                            rect: thumb_rect,
                            radiusX: 8.0,
                            radiusY: 8.0,
                        },
                        &thumb_bg,
                    );
                }
                let dims = match (stored.clip.image_width, stored.clip.image_height) {
                    (Some(iw), Some(ih)) => format!("Image {iw}x{ih} px"),
                    _ => "Image Snapshot".to_string(),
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
                        bottom: body_rect.top + 22.0,
                    },
                    &fg_primary,
                );
                draw_text(
                    target,
                    &stored.clip.preview,
                    &self.font_body,
                    D2D_RECT_F {
                        left: body_rect.left,
                        top: body_rect.top + 24.0,
                        right: body_rect.right,
                        bottom: body_rect.bottom - 18.0,
                    },
                    &fg_secondary,
                );
                draw_text(
                    target,
                    "[Ctrl+U] Strip URL tracking",
                    &self.font_badge,
                    D2D_RECT_F {
                        left: body_rect.left,
                        top: body_rect.bottom - 18.0,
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
                let size_label = format_bytes(stored.clip.byte_size);
                let text = format!("[FILE] {file_name}\n{size_label}");
                draw_text(target, &text, &self.font_body, body_rect, &fg_primary);
            }
            ClipKind::Color => {
                let swatch_rgba = stored.clip.color_rgba.unwrap_or(accent);
                let swatch_rect = D2D_RECT_F {
                    left: body_rect.left,
                    top: body_rect.top,
                    right: body_rect.right,
                    bottom: body_rect.top + 68.0,
                };
                if let Ok(swatch_brush) =
                    create_solid_brush(target, &rgba_to_d2d(swatch_rgba, Some(1.0)))
                {
                    target.FillRoundedRectangle(
                        &D2D1_ROUNDED_RECT {
                            rect: swatch_rect,
                            radiusX: 10.0,
                            radiusY: 10.0,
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
                        top: swatch_rect.bottom + 8.0,
                        right: body_rect.right,
                        bottom: body_rect.bottom,
                    },
                    &fg_primary,
                );
            }
        }

        // Source app footer inside card
        let source = stored.clip.source_app.as_deref().unwrap_or("Clipboard");
        let pin_marker = if stored.clip.pinned { "★ " } else { "" };
        draw_text(
            target,
            &format!("{pin_marker}{source}"),
            &self.font_badge,
            D2D_RECT_F {
                left: rect.left + 10.0,
                top: rect.bottom - 22.0,
                right: rect.right - 10.0,
                bottom: rect.bottom - 4.0,
            },
            &fg_secondary,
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
        let line_h = 15.0;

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
                let approx_w = (part.len() as f32) * 6.8;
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
        tokens: &GlassTokens,
    ) {
        let Ok(fg) = create_solid_brush(target, &rgba_to_d2d(tokens.text_primary, None)) else {
            return;
        };
        let Ok(fg_sub) = create_solid_brush(target, &rgba_to_d2d(tokens.text_secondary, None))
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
                    top: top + 24.0,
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
            if y + 36.0 > bottom {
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
                    bottom: y + 30.0,
                },
                &fg,
            );
            y += 32.0;
        }
    }

    unsafe fn draw_sync_pairing_panel(
        &self,
        target: &ID2D1HwndRenderTarget,
        width: f32,
        top: f32,
        bottom: f32,
        offer: &glaze_sync::PairingOffer,
        tokens: &GlassTokens,
    ) {
        let Ok(fg) = create_solid_brush(target, &rgba_to_d2d(tokens.text_primary, None)) else {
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
                bottom: top + 56.0,
            },
            &fg,
        );

        let n = offer.qr.size;
        if n > 0 {
            let qr_size = (bottom - top - 76.0).clamp(64.0, 168.0);
            let cell = qr_size / (n as f32);
            let origin_x = STRIP_PADDING_X;
            let origin_y = top + 64.0;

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
        tokens: &GlassTokens,
    ) {
        let Ok(fg) = create_solid_brush(target, &rgba_to_d2d(tokens.text_secondary, None)) else {
            return;
        };
        let status = controller.toast_message.as_deref().unwrap_or(
            "Enter: Paste · Shift+Enter: Plain · Space: Quick Look · Ctrl+1..9: Collections · Ctrl+Z: Undo · Esc: Close",
        );
        draw_text(
            target,
            status,
            &self.font_badge,
            D2D_RECT_F {
                left: STRIP_PADDING_X,
                top: height - FOOTER_HEIGHT + 6.0,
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
        tokens: &GlassTokens,
    ) {
        if let Ok(scrim) = create_solid_brush(
            target,
            &D2D1_COLOR_F {
                r: 0.04,
                g: 0.05,
                b: 0.08,
                a: 0.86,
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
            left: 36.0,
            top: 32.0,
            right: width - 36.0,
            bottom: height - 32.0,
        };
        let rr = D2D1_ROUNDED_RECT {
            rect: modal,
            radiusX: 14.0,
            radiusY: 14.0,
        };
        if let Ok(bg) = create_solid_brush(target, &rgba_to_d2d(tokens.surface_tint, Some(0.95))) {
            target.FillRoundedRectangle(&rr, &bg);
        }
        if let Ok(border) = create_solid_brush(target, &rgba_to_d2d(tokens.border_rgba, Some(0.6)))
        {
            target.DrawRoundedRectangle(&rr, &border, 1.5, None);
        }
        if let Ok(fg) = create_solid_brush(target, &rgba_to_d2d(tokens.text_primary, None)) {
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
                    left: modal.left + 16.0,
                    top: modal.top + 12.0,
                    right: modal.right - 16.0,
                    bottom: modal.top + 36.0,
                },
                &fg,
            );
            draw_text(
                target,
                body,
                &self.font_mono,
                D2D_RECT_F {
                    left: modal.left + 16.0,
                    top: modal.top + 42.0,
                    right: modal.right - 16.0,
                    bottom: modal.bottom - 14.0,
                },
                &fg,
            );
        }
    }
}

fn create_text_format(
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

unsafe fn draw_text(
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

unsafe fn create_hwnd_render_target(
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

unsafe fn create_solid_brush(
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

fn rgba_to_d2d(c: Rgba, alpha_override: Option<f32>) -> D2D1_COLOR_F {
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

fn format_bytes(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}
