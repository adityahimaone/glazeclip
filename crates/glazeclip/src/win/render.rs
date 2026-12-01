//! Direct2D + DirectWrite virtualized card strip renderer for GlazeClip v0.4.1
//! ("Crystal Media & Zero-Waste Dock") on Windows.
//!
//! Features:
//! - Bounded `ScrollPhysics` with `0.35x` rubber-band overscroll, spring-back, dynamic
//!   28px edge scroll-fade gradients, and auto-hiding 3px capsule scrollbar tucked cleanly
//!   inside the symmetric 12px bottom gutter (ADR-034).
//! - Aspect-fit Image Rendering (ADR-032) clipped to an 8px rounded rect + 1px inner border.
//! - 1:1 PastePal Rich Link Card Anatomy (ADR-033): light-backed 8px OG preview frame,
//!   bold 2-line `link_title`, muted URL, and favicon/globe + `N characters` footer.
//! - Morphing Search Capsule (`SpringConfig::SEARCH_MORPH`, `28px -> 248px`) with frosted fill,
//!   accent focus rim, leading `GlazeIcon::Search`, live match-count pill, and vector close glyph.
//! - Inside-Card Prism Glass Pill Stamp celebration (ADR-035): `scale 0.975` press compression,
//!   `260ms` cyan-violet prism shimmer sweep, `420ms` accent border pulse, and lower-center
//!   frosted Checkmark pill stamp (or compact chrome-bar pill for global actions).
//! - Detail Inspector (`Ctrl+I`), Inline Text Editor (`Ctrl+E`), Quick Look (`Space`), and
//!   Pinboard Rename overlay. Zero emojis anywhere in the rendered UI.

use std::collections::HashMap;
use std::ffi::c_void;
use std::io::Cursor;
use std::path::Path;

use glaze_core::classify::CodeLanguage;
use glaze_core::highlight::{tokenize, TokenKind};
use glaze_core::icons::GlazeIcon;
use glaze_core::model::{ClipKind, Rgba};
use glaze_core::spring::{ScrollPhysics, SpringConfig, SpringState};
use glaze_core::theme::{
    format_byte_size, format_relative_time, CornerMask, PanelEdge, PanelFrameMode,
    SettingsSurfaces, ShelfDensity, ThemePalette,
};
use glaze_storage::{read_png_dimensions, StoredClip};
use windows::core::{w, Interface, HRESULT, HSTRING};
use windows::Win32::Foundation::{GENERIC_READ, HWND};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_GRADIENT_STOP, D2D1_PIXEL_FORMAT,
    D2D_POINT_2F, D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Bitmap, ID2D1Factory, ID2D1HwndRenderTarget, ID2D1LinearGradientBrush,
    ID2D1SolidColorBrush, ID2D1StrokeStyle, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, D2D1_BITMAP_PROPERTIES, D2D1_ELLIPSE,
    D2D1_EXTEND_MODE_CLAMP, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_GAMMA_2_2,
    D2D1_HWND_RENDER_TARGET_PROPERTIES, D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES,
    D2D1_PRESENT_OPTIONS_NONE, D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_BOLD,
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_TRAILING,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICImagingFactory,
    WICBitmapDitherTypeNone, WICBitmapPaletteTypeMedianCut, WICDecodeMetadataCacheOnLoad,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
};

use crate::controller::{ActiveTab, AppController};
use crate::win::icons::{
    create_directional_rounded_rect, create_round_stroke_style, draw_checkmark_progress,
    draw_close_x, draw_icon,
};

/// Layout spacing constants (ADR-034 tight 266px dock with symmetric 12px bottom margin).
pub const CARD_GAP: f32 = 12.0;
pub const STRIP_PADDING_X: f32 = 14.0;
pub const CHROME_ROW_HEIGHT: f32 = 34.0;
pub const DOCK_BOTTOM_MARGIN: f32 = 12.0;

/// Morphing search capsule geometry constants.
pub const SEARCH_COLLAPSED_W: f32 = 28.0;
pub const SEARCH_EXPANDED_W: f32 = 248.0;
pub const SEARCH_CAPSULE_H: f32 = 28.0;

const CMD_BADGE_STAGGER_MS: f32 = 15.0;
const CMD_BADGE_MIN_SCALE: f32 = 0.90;
const SHIMMER_DURATION_MS: f32 = 260.0;
const BORDER_PULSE_DURATION_MS: f32 = 420.0;
const STAMP_HOLD_MS: f32 = 1100.0;
const PRESS_HOLD_MS: f32 = 85.0;
const WHEEL_RELEASE_DELAY_MS: f32 = 90.0;
const SCROLLBAR_FADE_DELAY_MS: f32 = 650.0;

/// Interactive chrome bar and overlay actions hit-tested from rendered rects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChromeAction {
    SelectTab(ActiveTab),
    NewPinboard,
    ToggleSearch,
    ClearSearch,
    CycleFilter,
    TogglePinned,
    CycleDockEdge,
    ToggleFrameMode,
    OpenSettings,
    PasteNextQueue,
    ClearQueue,
    SaveInlineEdit,
    CancelInlineEdit,
    CloseDetail,
    SavePinboardRename,
    CancelPinboardRename,
    SaveSecretToVault,
    UnlockVault,
    LockVault,
    ToggleVaultRevealAll,
    ToggleVaultItemReveal(String),
    CopyVaultItem(usize),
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

/// Result returned from [`PanelRenderer::tick_animations`] to drive the on-demand 8ms timer.
#[derive(Debug, Clone, Copy, Default)]
pub struct TickOutcome {
    /// `true` while any spring, shimmer, toast, or scrollbar fade is still active.
    pub still_active: bool,
    /// `true` on the exact frame the floating toast finished exiting so `ctrl.toast_message` can clear.
    pub toast_finished: bool,
    /// `true` while the morphing search capsule is resizing (so the child `EDIT` frame stays synced).
    pub search_animating: bool,
}

/// Tactile celebration state for copy, paste, transform, queue, and edit confirmations (ADR-035).
struct JoyfulFeedbackState {
    card_idx: Option<usize>,
    press_scale: SpringState,
    press_hold_ms: f32,
    shimmer_elapsed_ms: f32,
    shimmer_active: bool,
    border_pulse_elapsed_ms: f32,
    border_pulse_active: bool,
    reduce_flash_ms: f32,
    stamp_t: SpringState,
    stamp_hold_remaining_ms: f32,
    stamp_text: Option<String>,
    check_progress: f32,
}

impl Default for JoyfulFeedbackState {
    fn default() -> Self {
        Self {
            card_idx: None,
            press_scale: SpringState::new(1.0),
            press_hold_ms: 0.0,
            shimmer_elapsed_ms: 0.0,
            shimmer_active: false,
            border_pulse_elapsed_ms: 0.0,
            border_pulse_active: false,
            reduce_flash_ms: 0.0,
            stamp_t: SpringState::new(0.0),
            stamp_hold_remaining_ms: 0.0,
            stamp_text: None,
            check_progress: 0.0,
        }
    }
}

/// Direct2D + DirectWrite renderer bound to the GlazeClip panel HWND.
pub struct PanelRenderer {
    d2d_factory: ID2D1Factory,
    _dwrite_factory: IDWriteFactory,
    stroke_style: Option<ID2D1StrokeStyle>,
    target: Option<ID2D1HwndRenderTarget>,
    font_title: IDWriteTextFormat,
    font_link_title: IDWriteTextFormat,
    font_body: IDWriteTextFormat,
    font_mono: IDWriteTextFormat,
    font_badge: IDWriteTextFormat,
    font_badge_right: IDWriteTextFormat,
    font_shortcut: IDWriteTextFormat,
    font_stamp: IDWriteTextFormat,

    // Bounded kinetic scroll physics
    scroll: ScrollPhysics,
    last_viewport_span: f32,
    last_content_span: f32,
    wheel_idle_ms: f32,
    overscroll_pending_release: bool,
    scrollbar_alpha: f32,
    scrollbar_idle_ms: f32,

    // Morphing search capsule spring
    search_width_t: SpringState,
    search_opacity_t: SpringState,
    search_edit_rect: Option<D2D_RECT_F>,

    // Dynamic Ctrl+1..9 modifier reveal springs
    badge_springs: [SpringState; 9],
    ctrl_held: bool,
    ctrl_held_elapsed_ms: f32,

    // Joyful celebration state
    celebration: JoyfulFeedbackState,

    // Inline overlay geometry for Win32 EDIT hosting (Edit Clip / Rename Pinboard / Vault Unlock)
    overlay_edit_rect: Option<D2D_RECT_F>,
    vault_edit_rect: Option<D2D_RECT_F>,
    pub pinboard_rename_id: Option<String>,

    // Pointer hover & hit-test registries
    hover_pos: Option<(f32, f32)>,
    chrome_hits: Vec<HitRect<ChromeAction>>,
    card_hits: Vec<HitRect<usize>>,
    card_gear_hits: Vec<HitRect<usize>>,

    // WIC image decoder & device-dependent Direct2D bitmap cache (cleared on discard_target)
    wic_factory: Option<IWICImagingFactory>,
    bitmap_cache: HashMap<String, ID2D1Bitmap>,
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
        let stroke_style = create_round_stroke_style(&d2d_factory);

        let font_title = create_text_format(
            &dwrite_factory,
            w!("Segoe UI Variable"),
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            13.0,
        )?;
        let font_link_title = create_text_format(
            &dwrite_factory,
            w!("Segoe UI Variable"),
            DWRITE_FONT_WEIGHT_BOLD,
            11.8,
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
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            10.5,
        )?;
        let font_badge_right = create_text_format(
            &dwrite_factory,
            w!("Segoe UI Variable"),
            DWRITE_FONT_WEIGHT_NORMAL,
            10.5,
        )?;
        unsafe {
            let _ = font_badge_right.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_TRAILING);
        }
        let font_shortcut = create_text_format(
            &dwrite_factory,
            w!("Segoe UI Variable"),
            DWRITE_FONT_WEIGHT_BOLD,
            9.5,
        )?;
        let font_stamp = create_text_format(
            &dwrite_factory,
            w!("Segoe UI Variable"),
            DWRITE_FONT_WEIGHT_BOLD,
            11.0,
        )?;

        let wic_factory = unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            CoCreateInstance::<_, IWICImagingFactory>(
                &CLSID_WICImagingFactory,
                None,
                CLSCTX_INPROC_SERVER,
            )
            .ok()
        };

        Ok(Self {
            d2d_factory,
            _dwrite_factory: dwrite_factory,
            stroke_style,
            target: None,
            font_title,
            font_link_title,
            font_body,
            font_mono,
            font_badge,
            font_badge_right,
            font_shortcut,
            font_stamp,
            scroll: ScrollPhysics::new(),
            last_viewport_span: 0.0,
            last_content_span: 0.0,
            wheel_idle_ms: 0.0,
            overscroll_pending_release: false,
            scrollbar_alpha: 0.0,
            scrollbar_idle_ms: 0.0,
            search_width_t: SpringState::new(0.0),
            search_opacity_t: SpringState::new(0.0),
            search_edit_rect: None,
            badge_springs: [SpringState::new(0.0); 9],
            ctrl_held: false,
            ctrl_held_elapsed_ms: 0.0,
            celebration: JoyfulFeedbackState::default(),
            overlay_edit_rect: None,
            vault_edit_rect: None,
            pinboard_rename_id: None,
            hover_pos: None,
            chrome_hits: Vec::new(),
            card_hits: Vec::new(),
            card_gear_hits: Vec::new(),
            wic_factory,
            bitmap_cache: HashMap::new(),
        })
    }

    /// Updates the current pointer hover position in client DIPs.
    /// Returns `true` if hover target visibility changed and a repaint is warranted.
    pub fn set_hover_pos(&mut self, pos: Option<(f32, f32)>) -> bool {
        let prev_chrome = self.hover_pos.and_then(|(x, y)| self.hit_test_chrome(x, y));
        let prev_card = self.hover_pos.and_then(|(x, y)| self.hit_test_card(x, y));
        let prev_gear = self
            .hover_pos
            .and_then(|(x, y)| self.hit_test_card_gear(x, y));

        self.hover_pos = pos;

        let next_chrome = pos.and_then(|(x, y)| self.hit_test_chrome(x, y));
        let next_card = pos.and_then(|(x, y)| self.hit_test_card(x, y));
        let next_gear = pos.and_then(|(x, y)| self.hit_test_card_gear(x, y));

        prev_chrome != next_chrome || prev_card != next_card || prev_gear != next_gear
    }

    /// Returns `true` when `(x, y)` in client DIPs is over an interactive dock target
    /// (chrome button/tab/pill, card, or card gear) so `WM_SETCURSOR` can show `IDC_HAND`.
    pub fn is_interactive_at(&self, x: f32, y: f32) -> bool {
        self.hit_test_chrome(x, y).is_some()
            || self.hit_test_card_gear(x, y).is_some()
            || self.hit_test_card(x, y).is_some()
    }

    /// Updates `ScrollPhysics` exact bounds for the current clip count, viewport, edge, and density.
    pub fn update_scroll_bounds(
        &mut self,
        clip_count: usize,
        viewport_w: f32,
        strip_h: f32,
        edge: PanelEdge,
        density: ShelfDensity,
    ) {
        let (content_span, viewport_span) = if edge.is_horizontal() {
            let (card_w, _) = density.horizontal_card_size();
            let content = if clip_count == 0 {
                0.0
            } else {
                STRIP_PADDING_X * 2.0
                    + (clip_count as f32) * card_w
                    + (clip_count.saturating_sub(1) as f32) * CARD_GAP
            };
            (content, viewport_w.max(1.0))
        } else {
            let card_h = density.vertical_card_height();
            let content = if clip_count == 0 {
                0.0
            } else {
                (clip_count as f32) * card_h + (clip_count.saturating_sub(1) as f32) * CARD_GAP
            };
            (content, strip_h.max(1.0))
        };
        self.last_content_span = content_span;
        self.last_viewport_span = viewport_span;
        self.scroll.set_bounds(content_span, viewport_span);
    }

    /// Applies a mouse wheel scroll delta through `ScrollPhysics` (`0.35×` rubber-band overscroll
    /// when `reduce_motion` is `false`, or clamped directly to `[0.0, max_scroll]` when `true`).
    pub fn scroll_by(&mut self, delta: f32, reduce_motion: bool) {
        if reduce_motion {
            self.scroll.scroll_to(self.scroll.target + delta);
            self.scroll.step(0.0, true);
            self.overscroll_pending_release = false;
        } else {
            self.scroll.apply_wheel(delta);
            self.wheel_idle_ms = 0.0;
            self.overscroll_pending_release = true;
        }
        if self.last_content_span > self.last_viewport_span {
            self.scrollbar_alpha = 0.48;
            self.scrollbar_idle_ms = 0.0;
        }
    }

    /// Resets strip scroll position smoothly back to the start (`0.0`).
    pub fn reset_scroll(&mut self, reduce_motion: bool) {
        self.scroll.scroll_to(0.0);
        self.overscroll_pending_release = false;
        if reduce_motion {
            self.scroll.step(0.0, true);
        }
    }

    /// Smoothly updates `ScrollPhysics::target` so `selected_index` is visible without teleporting.
    #[allow(clippy::too_many_arguments)]
    pub fn ensure_selected_visible(
        &mut self,
        selected_index: usize,
        clip_count: usize,
        viewport_w: f32,
        strip_h: f32,
        edge: PanelEdge,
        density: ShelfDensity,
        reduce_motion: bool,
    ) {
        self.update_scroll_bounds(clip_count, viewport_w, strip_h, edge, density);
        if clip_count == 0 {
            return;
        }
        let idx = selected_index.min(clip_count - 1);
        let prev_target = self.scroll.target;
        if edge.is_horizontal() {
            let (card_w, _) = density.horizontal_card_size();
            let item_start = STRIP_PADDING_X + (idx as f32) * (card_w + CARD_GAP);
            self.scroll
                .ensure_visible(item_start, card_w, viewport_w, STRIP_PADDING_X);
        } else {
            let card_h = density.vertical_card_height();
            let item_start = (idx as f32) * (card_h + CARD_GAP);
            self.scroll.ensure_visible(item_start, card_h, strip_h, 8.0);
        }
        if (self.scroll.target - prev_target).abs() > 0.5
            && self.last_content_span > self.last_viewport_span
        {
            self.scrollbar_alpha = 0.42;
            self.scrollbar_idle_ms = 0.0;
        }
        if reduce_motion {
            self.scroll.step(0.0, true);
        }
    }

    /// Sets the target state for the morphing search capsule (`0.0` collapsed ↔ `1.0` expanded).
    pub fn set_search_expanded(&mut self, expanded: bool, reduce_motion: bool) {
        let target = if expanded { 1.0 } else { 0.0 };
        self.search_width_t.set_target(target);
        self.search_opacity_t.set_target(target);
        if reduce_motion {
            self.search_width_t
                .step(0.0, SpringConfig::SEARCH_MORPH, true);
        }
    }

    /// Returns current morph progress `0.0..=1.0` of the search capsule.
    pub fn search_width_progress(&self) -> f32 {
        self.search_width_t.value.clamp(0.0, 1.0)
    }

    /// Returns the inner client rect for positioning the native Win32 `EDIT` search input.
    pub fn search_edit_rect(&self) -> Option<D2D_RECT_F> {
        self.search_edit_rect
    }

    /// Returns the inner client rect for positioning the inline clip editor or pinboard rename `EDIT`.
    pub fn overlay_edit_rect(&self) -> Option<D2D_RECT_F> {
        self.overlay_edit_rect
    }

    /// Updates whether the `Ctrl` modifier key is currently held (drives staggered `Ctrl+1`–`Ctrl+9` badges).
    /// Returns `true` if state changed and the animation timer should wake.
    pub fn set_ctrl_held(&mut self, held: bool) -> bool {
        if self.ctrl_held == held {
            return false;
        }
        self.ctrl_held = held;
        if held {
            self.ctrl_held_elapsed_ms = 0.0;
        } else {
            for s in &mut self.badge_springs {
                s.set_target(0.0);
            }
        }
        true
    }

    /// Triggers joyful copy/paste/transform celebration (ADR-035): `scale 0.975` card press
    /// compression, `260ms` cyan-violet prism shimmer sweep, `420ms` accent border pulse, and
    /// lower-center Inside-Card Prism Glass Pill Stamp (or compact chrome-bar pill when
    /// `card_idx` is `None`).
    pub fn trigger_celebration(
        &mut self,
        card_idx: Option<usize>,
        toast: Option<String>,
        reduce_motion: bool,
    ) {
        self.celebration.card_idx = card_idx;
        if card_idx.is_some() {
            if reduce_motion {
                self.celebration.press_scale = SpringState::new(1.0);
                self.celebration.press_hold_ms = 0.0;
                self.celebration.shimmer_active = false;
                self.celebration.border_pulse_active = false;
                self.celebration.reduce_flash_ms = BORDER_PULSE_DURATION_MS;
            } else {
                self.celebration.press_scale.set_target(0.975);
                self.celebration.press_hold_ms = PRESS_HOLD_MS;
                self.celebration.shimmer_elapsed_ms = 0.0;
                self.celebration.shimmer_active = true;
                self.celebration.border_pulse_elapsed_ms = 0.0;
                self.celebration.border_pulse_active = true;
                self.celebration.reduce_flash_ms = 0.0;
            }
        } else {
            self.celebration.press_scale = SpringState::new(1.0);
            self.celebration.press_hold_ms = 0.0;
            self.celebration.shimmer_active = false;
            self.celebration.border_pulse_active = false;
            self.celebration.reduce_flash_ms = 0.0;
        }

        if let Some(msg) = toast.filter(|s| !s.is_empty()) {
            let already_visible = self.celebration.stamp_t.value > 0.4;
            self.celebration.stamp_text = Some(msg);
            self.celebration.stamp_t.set_target(1.0);
            self.celebration.stamp_hold_remaining_ms = STAMP_HOLD_MS;
            self.celebration.check_progress = if reduce_motion {
                1.0
            } else if already_visible {
                0.25
            } else {
                0.0
            };
        }
    }

    /// Advances all active springs, shimmer, toast, and scrollbar fades by `dt_secs`.
    /// Returns [`TickOutcome`] indicating whether the 8ms timer should remain running.
    pub fn tick_animations(
        &mut self,
        dt_secs: f32,
        reduce_motion: bool,
        search_expanded: bool,
        always_show_shortcuts: bool,
    ) -> TickOutcome {
        let dt_ms = dt_secs * 1000.0;
        let mut active = false;
        let mut toast_finished = false;

        // 1. Bounded rubber-band scroll physics + release debounce + auto-hiding capsule scrollbar
        if self.overscroll_pending_release {
            self.wheel_idle_ms += dt_ms;
            if self.wheel_idle_ms >= WHEEL_RELEASE_DELAY_MS {
                self.scroll.release_overscroll();
                self.overscroll_pending_release = false;
            } else {
                active = true;
            }
        }
        let scroll_moving = self.scroll.step(dt_secs, reduce_motion);
        if scroll_moving {
            active = true;
            if self.last_content_span > self.last_viewport_span {
                self.scrollbar_alpha = 0.48;
                self.scrollbar_idle_ms = 0.0;
            }
        } else if self.scrollbar_alpha > 0.005 {
            self.scrollbar_idle_ms += dt_ms;
            if self.scrollbar_idle_ms < SCROLLBAR_FADE_DELAY_MS {
                // Settle from 0.48 active -> 0.28 resting while waiting to fade out
                self.scrollbar_alpha += (0.28 - self.scrollbar_alpha) * (dt_secs * 8.0).min(1.0);
                active = true;
            } else {
                self.scrollbar_alpha = (self.scrollbar_alpha - dt_secs * 1.4).max(0.0);
                if self.scrollbar_alpha > 0.005 {
                    active = true;
                } else {
                    self.scrollbar_alpha = 0.0;
                }
            }
        }

        // 2. Morphing search capsule (`SpringConfig::SEARCH_MORPH`, 28px -> 248px)
        let search_target = if search_expanded { 1.0 } else { 0.0 };
        self.search_width_t.set_target(search_target);
        self.search_opacity_t.set_target(search_target);
        let search_w_moving =
            self.search_width_t
                .step(dt_secs, SpringConfig::SEARCH_MORPH, reduce_motion);
        // Preserve gentle 120ms opacity fade even under reduce_motion
        let search_o_moving = self
            .search_opacity_t
            .step(dt_secs, SpringConfig::SNAPPY, false);
        let search_animating = search_w_moving || search_o_moving;
        active |= search_animating;

        // 3. Dynamic Ctrl+1..Ctrl+9 staggered reveal (`SpringConfig::SNAPPY`, 15ms stagger)
        if always_show_shortcuts {
            for s in &mut self.badge_springs {
                s.value = 1.0;
                s.target = 1.0;
                s.velocity = 0.0;
            }
        } else {
            if self.ctrl_held {
                self.ctrl_held_elapsed_ms += dt_ms;
                for (i, s) in self.badge_springs.iter_mut().enumerate() {
                    let delay = if reduce_motion {
                        0.0
                    } else {
                        (i as f32) * CMD_BADGE_STAGGER_MS
                    };
                    if self.ctrl_held_elapsed_ms >= delay {
                        s.set_target(1.0);
                    } else {
                        active = true;
                    }
                }
            } else {
                for s in &mut self.badge_springs {
                    s.set_target(0.0);
                }
            }
            for s in &mut self.badge_springs {
                // Keep 120ms opacity fade even under reduce_motion (scale/y locked in draw)
                if s.step(dt_secs, SpringConfig::SNAPPY, false) {
                    active = true;
                }
            }
        }

        // 4. Joyful celebration: press compression, 260ms prism shimmer, 420ms accent border pulse,
        // and Inside-Card Prism Glass Pill Stamp (or compact chrome-bar pill when card_idx is None).
        if self.celebration.press_hold_ms > 0.0 {
            self.celebration.press_hold_ms = (self.celebration.press_hold_ms - dt_ms).max(0.0);
            if self.celebration.press_hold_ms == 0.0 {
                self.celebration.press_scale.set_target(1.0);
            }
            active = true;
        }
        let press_moving = if self.celebration.press_scale.target < 0.99 {
            self.celebration
                .press_scale
                .step(dt_secs, SpringConfig::SNAPPY, reduce_motion)
        } else {
            self.celebration.press_scale.step_damped(
                dt_secs,
                SpringConfig::BOUNCY_JOY.duration_ms,
                SpringConfig::BOUNCY_JOY_ZETA,
                reduce_motion,
            )
        };
        if press_moving {
            active = true;
        }

        if self.celebration.shimmer_active {
            self.celebration.shimmer_elapsed_ms += dt_ms;
            if self.celebration.shimmer_elapsed_ms >= SHIMMER_DURATION_MS {
                self.celebration.shimmer_active = false;
                self.celebration.shimmer_elapsed_ms = 0.0;
            } else {
                active = true;
            }
        }

        if self.celebration.border_pulse_active {
            self.celebration.border_pulse_elapsed_ms += dt_ms;
            if self.celebration.border_pulse_elapsed_ms >= BORDER_PULSE_DURATION_MS {
                self.celebration.border_pulse_active = false;
                self.celebration.border_pulse_elapsed_ms = 0.0;
            } else {
                active = true;
            }
        }

        if self.celebration.reduce_flash_ms > 0.0 {
            self.celebration.reduce_flash_ms = (self.celebration.reduce_flash_ms - dt_ms).max(0.0);
            if self.celebration.reduce_flash_ms > 0.0 {
                active = true;
            }
        }

        if self.celebration.stamp_text.is_some() {
            if self.celebration.stamp_t.target > 0.5 {
                if self
                    .celebration
                    .stamp_t
                    .step(dt_secs, SpringConfig::SNAPPY, false)
                {
                    active = true;
                }
                if self.celebration.check_progress < 1.0 {
                    self.celebration.check_progress =
                        (self.celebration.check_progress + dt_secs * 5.2).min(1.0);
                    active = true;
                }
                if self.celebration.stamp_hold_remaining_ms > 0.0 {
                    self.celebration.stamp_hold_remaining_ms =
                        (self.celebration.stamp_hold_remaining_ms - dt_ms).max(0.0);
                    active = true;
                    if self.celebration.stamp_hold_remaining_ms <= 0.0 {
                        self.celebration.stamp_t.set_target(0.0);
                    }
                }
            } else {
                let moving = self
                    .celebration
                    .stamp_t
                    .step(dt_secs, SpringConfig::SNAPPY, false);
                if moving && self.celebration.stamp_t.value > 0.01 {
                    active = true;
                } else {
                    self.celebration.stamp_t.value = 0.0;
                    self.celebration.stamp_t.velocity = 0.0;
                    self.celebration.stamp_text = None;
                    self.celebration.card_idx = None;
                    toast_finished = true;
                }
            }
        }

        TickOutcome {
            still_active: active,
            toast_finished,
            search_animating,
        }
    }

    /// Returns the vault password input rect when the Vault tab is locked.
    pub fn vault_edit_rect(&self) -> Option<D2D_RECT_F> {
        self.vault_edit_rect
    }

    /// Hit-tests chrome bar and overlay buttons from the most recent render pass.
    pub fn hit_test_chrome(&self, x: f32, y: f32) -> Option<ChromeAction> {
        // Iterate in reverse so topmost overlays take precedence over background chrome.
        self.chrome_hits
            .iter()
            .rev()
            .find(|h| h.contains(x, y))
            .map(|h| h.target.clone())
    }

    /// Hit-tests card bottom-right gear triggers from the most recent render pass.
    pub fn hit_test_card_gear(&self, x: f32, y: f32) -> Option<usize> {
        self.card_gear_hits
            .iter()
            .find(|h| h.contains(x, y))
            .map(|h| h.target)
    }

    /// Hit-tests clip cards from the most recent render pass.
    pub fn hit_test_card(&self, x: f32, y: f32) -> Option<usize> {
        self.card_hits
            .iter()
            .find(|h| h.contains(x, y))
            .map(|h| h.target)
    }

    /// Returns chrome bar height for horizontal vs vertical panel edge.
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

    /// Discards the device-dependent render target & cached bitmaps (e.g., on `D2DERR_RECREATE_TARGET`).
    pub fn discard_target(&mut self) {
        self.bitmap_cache.clear();
        self.target = None;
    }

    /// Loads (or fetches from the bounded cache) a Direct2D bitmap for a local PNG/JPEG/WebP/ICO file.
    unsafe fn get_or_load_bitmap(
        &mut self,
        target: &ID2D1HwndRenderTarget,
        path: &str,
    ) -> Option<ID2D1Bitmap> {
        if let Some(cached) = self.bitmap_cache.get(path) {
            return Some(cached.clone());
        }
        let (width, height, pbgra) = decode_image_file_pbgra(self.wic_factory.as_ref(), path)?;
        let stride = width.checked_mul(4)?;
        let props = D2D1_BITMAP_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
        };
        let bmp = target
            .CreateBitmap(
                D2D_SIZE_U { width, height },
                Some(pbgra.as_ptr().cast()),
                stride,
                &props,
            )
            .ok()?;
        if self.bitmap_cache.len() >= 96 {
            self.bitmap_cache.clear();
        }
        self.bitmap_cache.insert(path.to_string(), bmp.clone());
        Some(bmp)
    }

    /// Renders the full GlazeClip v0.4 ("Kinetic Prism") panel.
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
        self.card_gear_hits.clear();
        self.search_edit_rect = None;
        self.overlay_edit_rect = None;
        self.vault_edit_rect = None;

        let w = width as f32;
        let h = height as f32;
        let edge = controller.settings.panel_edge;
        let density = controller.settings.density;
        let palette = controller.palette(system_dark);

        let chrome_h = Self::chrome_height_for_edge(edge);
        let mut strip_top = chrome_h;
        if controller.ephemeral_secret.is_some() {
            strip_top += 40.0;
        }
        let strip_bottom = (h - DOCK_BOTTOM_MARGIN).max(strip_top + 60.0);

        // Keep ScrollPhysics bounds strictly synced with current visible_clips.len().
        self.update_scroll_bounds(
            controller.visible_clips.len(),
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
            set_render_transform(&target, &identity_matrix());

            // 1. Panel background surface with directional CornerMask & specular inner-edge rim.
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
            if let Ok(panel_geo) = create_directional_rounded_rect(
                &self.d2d_factory,
                panel_rect,
                palette.panel_radius,
                palette.corner_mask,
            ) {
                if let Ok(border_brush) =
                    create_solid_brush(&target, &rgba_to_d2d(palette.panel_border, None))
                {
                    target.DrawGeometry(&panel_geo, &border_brush, 1.0, None);
                }
            }

            // Specular highlight along the inner screen-facing edge.
            if let Ok(rim_brush) =
                create_solid_brush(&target, &rgba_to_d2d(palette.specular_rim, None))
            {
                let inset = palette.panel_radius * 0.5;
                let rim_rect =
                    if palette.corner_mask == CornerMask::all() || edge == PanelEdge::Bottom {
                        D2D_RECT_F {
                            left: inset,
                            top: 0.0,
                            right: (w - inset).max(inset + 1.0),
                            bottom: 1.0,
                        }
                    } else {
                        match edge {
                            PanelEdge::Top => D2D_RECT_F {
                                left: inset,
                                top: (h - 1.0).max(0.0),
                                right: (w - inset).max(inset + 1.0),
                                bottom: h,
                            },
                            PanelEdge::Left => D2D_RECT_F {
                                left: (w - 1.0).max(0.0),
                                top: inset,
                                right: w,
                                bottom: (h - inset).max(inset + 1.0),
                            },
                            PanelEdge::Right => D2D_RECT_F {
                                left: 0.0,
                                top: inset,
                                right: 1.0,
                                bottom: (h - inset).max(inset + 1.0),
                            },
                            PanelEdge::Bottom => D2D_RECT_F {
                                left: inset,
                                top: 0.0,
                                right: (w - inset).max(inset + 1.0),
                                bottom: 1.0,
                            },
                        }
                    };
                target.FillRectangle(&rim_rect, &rim_brush);
            }

            // 2. Adaptive chrome bar: tabs, Queue pill, Morphing Search Capsule, right borderless tools.
            self.draw_chrome_bar(&target, w, controller, &palette);

            // 3. Optional Secret Guard top banner card (ADR-006).
            let banner_top = chrome_h + 4.0;
            if let Some(ref secret) = controller.ephemeral_secret {
                self.draw_secret_guard_banner(
                    &target,
                    w,
                    banner_top,
                    secret.kind.label(),
                    &palette,
                );
            }

            // 4. Main body: Sync Pairing modal, Vault tab, or bounded virtualized Card Strip.
            if let Some(ref offer) = controller.active_pairing_offer {
                self.draw_sync_pairing_panel(&target, w, strip_top, strip_bottom, offer, &palette);
            } else if controller.active_tab == ActiveTab::Vault {
                self.draw_vault_tab(&target, w, strip_top, strip_bottom, controller, &palette);
            } else {
                self.draw_card_strip(&target, w, h, strip_top, strip_bottom, controller, &palette);
            }

            // 5. Overlays: Quick Look (Space), Detail Inspector (Ctrl+I), Inline Edit (Ctrl+E), Pinboard Rename.
            if let Some(ref rename_id) = self.pinboard_rename_id.clone() {
                let current_name = controller
                    .collections
                    .iter()
                    .find(|c| c.collection.id == *rename_id)
                    .map(|c| c.collection.name.as_str())
                    .unwrap_or("Pinboard");
                self.draw_pinboard_rename_overlay(&target, w, h, current_name, &palette);
            } else if let Some(ref edit_id) = controller.edit_clip_id {
                let clip_opt = controller
                    .visible_clips
                    .iter()
                    .find(|c| c.clip.id == *edit_id)
                    .or_else(|| controller.selected_clip());
                if let Some(clip) = clip_opt {
                    self.draw_inline_edit_overlay(&target, w, h, clip, &palette);
                }
            } else if let Some(ref detail_id) = controller.detail_clip_id {
                let clip_opt = controller
                    .visible_clips
                    .iter()
                    .find(|c| c.clip.id == *detail_id)
                    .or_else(|| controller.selected_clip());
                if let Some(clip) = clip_opt {
                    self.draw_detail_inspector_overlay(&target, w, h, clip, controller, &palette);
                }
            } else if controller.quick_look_open {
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
        let Ok(pill_active_bg) =
            create_solid_brush(target, &rgba_to_d2d(palette.chrome_pill_active_bg, None))
        else {
            return;
        };
        let Ok(hover_wash) = create_solid_brush(
            target,
            &rgba_to_d2d(
                palette.text_primary,
                Some(if palette.is_light { 0.08 } else { 0.11 }),
            ),
        ) else {
            return;
        };
        let Ok(accent_wash) = create_solid_brush(target, &rgba_to_d2d(palette.accent, Some(0.20)))
        else {
            return;
        };
        let Ok(accent_fg) = create_solid_brush(target, &rgba_to_d2d(palette.accent, Some(1.0)))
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

        enum TabGlyph {
            Icon(GlazeIcon),
            Dot(Rgba),
        }

        struct LeftTabItem {
            label: String,
            glyph: TabGlyph,
            action: ChromeAction,
            active: bool,
            icon_only: bool,
        }

        let mut left_items: Vec<LeftTabItem> = vec![
            LeftTabItem {
                label: "History".to_string(),
                glyph: TabGlyph::Icon(GlazeIcon::Clock),
                action: ChromeAction::SelectTab(ActiveTab::History),
                active: controller.active_tab == ActiveTab::History,
                icon_only: false,
            },
            LeftTabItem {
                label: "Favorites".to_string(),
                glyph: TabGlyph::Icon(if controller.active_tab == ActiveTab::Favorites {
                    GlazeIcon::StarFill
                } else {
                    GlazeIcon::Star
                }),
                action: ChromeAction::SelectTab(ActiveTab::Favorites),
                active: controller.active_tab == ActiveTab::Favorites,
                icon_only: false,
            },
        ];

        for col in controller.collections.iter().take(5) {
            let active = matches!(
                &controller.active_tab,
                ActiveTab::Collection(id) if id == &col.collection.id
            );
            let dot_rgba = col
                .collection
                .color_hex
                .as_deref()
                .and_then(parse_hex_rgba)
                .unwrap_or(palette.accent);
            left_items.push(LeftTabItem {
                label: col.collection.name.clone(),
                glyph: TabGlyph::Dot(dot_rgba),
                action: ChromeAction::SelectTab(ActiveTab::Collection(col.collection.id.clone())),
                active,
                icon_only: false,
            });
        }

        left_items.push(LeftTabItem {
            label: String::new(),
            glyph: TabGlyph::Icon(GlazeIcon::Plus),
            action: ChromeAction::NewPinboard,
            active: false,
            icon_only: true,
        });

        left_items.push(LeftTabItem {
            label: "Vault".to_string(),
            glyph: TabGlyph::Icon(if controller.vault_session.is_locked() {
                GlazeIcon::Lock
            } else {
                GlazeIcon::Unlock
            }),
            action: ChromeAction::SelectTab(ActiveTab::Vault),
            active: controller.active_tab == ActiveTab::Vault,
            icon_only: false,
        });

        struct ToolbarTool {
            icon: GlazeIcon,
            label: Option<String>,
            action: ChromeAction,
            active: bool,
        }

        let filter_label = controller.filter.kind.map(|k| format!("{k:?}"));
        let is_floating = matches!(controller.settings.frame_mode, PanelFrameMode::FloatingDeck)
            || palette.dock_margin > 0.0;

        // Right-side non-search tools (Search is rendered separately as the Morphing Search Capsule)
        let right_tools: Vec<ToolbarTool> = vec![
            ToolbarTool {
                icon: GlazeIcon::ChevronDown,
                label: filter_label,
                action: ChromeAction::CycleFilter,
                active: controller.filter.kind.is_some(),
            },
            ToolbarTool {
                icon: if controller.settings.panel_pinned {
                    GlazeIcon::PinFill
                } else {
                    GlazeIcon::Pin
                },
                label: None,
                action: ChromeAction::TogglePinned,
                active: controller.settings.panel_pinned,
            },
            ToolbarTool {
                icon: GlazeIcon::MoveArrows,
                label: None,
                action: ChromeAction::CycleDockEdge,
                active: false,
            },
            ToolbarTool {
                icon: GlazeIcon::WindowFrame,
                label: None,
                action: ChromeAction::ToggleFrameMode,
                active: is_floating,
            },
            ToolbarTool {
                icon: GlazeIcon::Gear,
                label: None,
                action: ChromeAction::OpenSettings,
                active: controller.settings_open,
            },
        ];

        let pill_h = 26.0;
        let row1_top = 8.0;
        let hover_pos = self.hover_pos;

        let draw_toolbar_button = |renderer: &mut Self, rect: D2D_RECT_F, tool: &ToolbarTool| {
            let hovered = hover_pos
                .map(|(hx, hy)| {
                    hx >= rect.left && hx <= rect.right && hy >= rect.top && hy <= rect.bottom
                })
                .unwrap_or(false);

            if hovered || tool.active {
                let rr = D2D1_ROUNDED_RECT {
                    rect,
                    radiusX: 7.0,
                    radiusY: 7.0,
                };
                target.FillRoundedRectangle(
                    &rr,
                    if tool.active {
                        &accent_wash
                    } else {
                        &hover_wash
                    },
                );
            }

            let fg = if tool.active {
                &accent_fg
            } else if hovered {
                &text_primary
            } else {
                &text_secondary
            };

            if let Some(ref lbl) = tool.label {
                draw_text(
                    target,
                    lbl,
                    &renderer.font_badge,
                    D2D_RECT_F {
                        left: rect.left + 7.0,
                        top: rect.top + 5.5,
                        right: rect.right - 18.0,
                        bottom: rect.bottom,
                    },
                    fg,
                );
                let icon_rect = D2D_RECT_F {
                    left: rect.right - 19.0,
                    top: rect.top + 6.0,
                    right: rect.right - 5.0,
                    bottom: rect.bottom - 6.0,
                };
                draw_icon(
                    &renderer.d2d_factory,
                    target,
                    tool.icon,
                    icon_rect,
                    fg,
                    renderer.stroke_style.as_ref(),
                );
            } else {
                let cx = (rect.left + rect.right) * 0.5;
                let cy = (rect.top + rect.bottom) * 0.5;
                let half = 7.5;
                let icon_rect = D2D_RECT_F {
                    left: cx - half,
                    top: cy - half,
                    right: cx + half,
                    bottom: cy + half,
                };
                draw_icon(
                    &renderer.d2d_factory,
                    target,
                    tool.icon,
                    icon_rect,
                    fg,
                    renderer.stroke_style.as_ref(),
                );
            }

            renderer.chrome_hits.push(HitRect {
                rect,
                target: tool.action.clone(),
            });
        };

        let draw_left_tab = |renderer: &mut Self, rect: D2D_RECT_F, item: &LeftTabItem| {
            let hovered = hover_pos
                .map(|(hx, hy)| {
                    hx >= rect.left && hx <= rect.right && hy >= rect.top && hy <= rect.bottom
                })
                .unwrap_or(false);

            if item.active {
                let rr = D2D1_ROUNDED_RECT {
                    rect,
                    radiusX: palette.inner_radius,
                    radiusY: palette.inner_radius,
                };
                target.FillRoundedRectangle(&rr, &pill_active_bg);
            } else if hovered {
                let rr = D2D1_ROUNDED_RECT {
                    rect,
                    radiusX: palette.inner_radius,
                    radiusY: palette.inner_radius,
                };
                target.FillRoundedRectangle(&rr, &hover_wash);
            }

            let fg = if item.active || hovered {
                &text_primary
            } else {
                &text_secondary
            };

            if item.icon_only {
                if let TabGlyph::Icon(ic) = item.glyph {
                    let cx = (rect.left + rect.right) * 0.5;
                    let cy = (rect.top + rect.bottom) * 0.5;
                    draw_icon(
                        &renderer.d2d_factory,
                        target,
                        ic,
                        D2D_RECT_F {
                            left: cx - 7.0,
                            top: cy - 7.0,
                            right: cx + 7.0,
                            bottom: cy + 7.0,
                        },
                        fg,
                        renderer.stroke_style.as_ref(),
                    );
                }
            } else {
                let cy = (rect.top + rect.bottom) * 0.5;
                match item.glyph {
                    TabGlyph::Icon(ic) => {
                        draw_icon(
                            &renderer.d2d_factory,
                            target,
                            ic,
                            D2D_RECT_F {
                                left: rect.left + 8.0,
                                top: cy - 6.5,
                                right: rect.left + 21.0,
                                bottom: cy + 6.5,
                            },
                            fg,
                            renderer.stroke_style.as_ref(),
                        );
                    }
                    TabGlyph::Dot(rgba) => {
                        if let Ok(dot_brush) =
                            create_solid_brush(target, &rgba_to_d2d(rgba, Some(1.0)))
                        {
                            target.FillEllipse(
                                &D2D1_ELLIPSE {
                                    point: D2D_POINT_2F {
                                        x: rect.left + 13.0,
                                        y: cy,
                                    },
                                    radiusX: 3.5,
                                    radiusY: 3.5,
                                },
                                &dot_brush,
                            );
                        }
                    }
                }

                draw_text(
                    target,
                    &item.label,
                    &renderer.font_badge,
                    D2D_RECT_F {
                        left: rect.left + 24.0,
                        top: rect.top + 5.5,
                        right: rect.right - 6.0,
                        bottom: rect.bottom,
                    },
                    fg,
                );
            }

            renderer.chrome_hits.push(HitRect {
                rect,
                target: item.action.clone(),
            });
        };

        if edge.is_horizontal() {
            // 1. Right borderless toolbar buttons (right-to-left)
            let mut rx = width - STRIP_PADDING_X;
            for tool in right_tools.iter().rev() {
                let w_btn = match &tool.label {
                    Some(lbl) => (lbl.chars().count() as f32 * 6.8 + 28.0).clamp(52.0, 92.0),
                    None => 28.0,
                };
                let rect = D2D_RECT_F {
                    left: (rx - w_btn).max(STRIP_PADDING_X),
                    top: row1_top,
                    right: rx,
                    bottom: row1_top + pill_h,
                };
                draw_toolbar_button(self, rect, tool);
                rx -= w_btn + 4.0;
            }

            // 2. Morphing Search Capsule anchored to `rx` (expands leftward 28px -> 248px)
            let max_capsule_w = SEARCH_EXPANDED_W.min((rx - STRIP_PADDING_X - 80.0).max(120.0));
            let capsule_left = self.draw_morphing_search_capsule(
                target,
                rx,
                row1_top - 1.0,
                max_capsule_w,
                controller,
                palette,
                &hover_wash,
                &accent_wash,
                &accent_fg,
                &text_primary,
                &text_secondary,
            );
            rx = capsule_left - 6.0;

            // 3. Optional Paste Queue chrome pill (`Queue N · Paste Next` + clear `x`)
            if !controller.paste_queue.is_empty() {
                let queue_left = self.draw_queue_chrome_pill(
                    target,
                    rx,
                    row1_top,
                    pill_h,
                    controller.paste_queue.len(),
                    palette,
                );
                rx = queue_left - 6.0;
            }

            // 4. Compact Chrome-Bar Feedback Pill for non-card notices (`card_idx == None`, ADR-035)
            if self.celebration.card_idx.is_none()
                && self.celebration.stamp_text.is_some()
                && self.celebration.stamp_t.value > 0.01
            {
                let pill_left = self.draw_chrome_feedback_pill(
                    target,
                    rx,
                    row1_top + 1.0,
                    24.0,
                    controller.reduce_motion,
                    palette,
                );
                rx = pill_left - 6.0;
            }

            // 5. Left tabs dynamically clamped against `rx - 8.0` so nothing collides
            let max_left = (rx - 4.0).max(STRIP_PADDING_X + 60.0);
            let mut lx = STRIP_PADDING_X;
            for item in &left_items {
                let w_pill = if item.icon_only {
                    28.0
                } else {
                    (item.label.chars().count() as f32 * 6.8 + 34.0).clamp(54.0, 132.0)
                };
                if lx + w_pill > max_left {
                    break;
                }
                let rect = D2D_RECT_F {
                    left: lx,
                    top: row1_top,
                    right: lx + w_pill,
                    bottom: row1_top + pill_h,
                };
                draw_left_tab(self, rect, item);
                lx += w_pill + 4.0;
            }
        } else {
            // 2-row chrome bar for Left/Right vertical docking.
            let mut lx = STRIP_PADDING_X;
            for item in &left_items {
                let w_pill = if item.icon_only {
                    26.0
                } else {
                    (item.label.chars().count() as f32 * 6.4 + 30.0).clamp(48.0, 106.0)
                };
                if lx + w_pill > width - STRIP_PADDING_X {
                    break;
                }
                let rect = D2D_RECT_F {
                    left: lx,
                    top: row1_top,
                    right: lx + w_pill,
                    bottom: row1_top + pill_h,
                };
                draw_left_tab(self, rect, item);
                lx += w_pill + 4.0;
            }

            let row2_top = row1_top + CHROME_ROW_HEIGHT;
            let t_search = self.search_width_t.value.clamp(0.0, 1.0);
            if t_search > 0.02 {
                let max_capsule_w = (width - 2.0 * STRIP_PADDING_X).clamp(120.0, SEARCH_EXPANDED_W);
                let _ = self.draw_morphing_search_capsule(
                    target,
                    width - STRIP_PADDING_X,
                    row2_top - 1.0,
                    max_capsule_w,
                    controller,
                    palette,
                    &hover_wash,
                    &accent_wash,
                    &accent_fg,
                    &text_primary,
                    &text_secondary,
                );
            } else {
                let mut rx = STRIP_PADDING_X;
                // Search trigger icon on left of row 2
                let srch_rect = D2D_RECT_F {
                    left: rx,
                    top: row2_top,
                    right: rx + 28.0,
                    bottom: row2_top + pill_h,
                };
                let srch_tool = ToolbarTool {
                    icon: GlazeIcon::Search,
                    label: None,
                    action: ChromeAction::ToggleSearch,
                    active: controller.search_expanded,
                };
                draw_toolbar_button(self, srch_rect, &srch_tool);
                rx += 32.0;

                for tool in &right_tools {
                    let w_btn = match &tool.label {
                        Some(lbl) => (lbl.chars().count() as f32 * 6.8 + 26.0).clamp(48.0, 88.0),
                        None => 28.0,
                    };
                    if rx + w_btn > width - STRIP_PADDING_X {
                        break;
                    }
                    let rect = D2D_RECT_F {
                        left: rx,
                        top: row2_top,
                        right: rx + w_btn,
                        bottom: row2_top + pill_h,
                    };
                    draw_toolbar_button(self, rect, tool);
                    rx += w_btn + 4.0;
                }

                if !controller.paste_queue.is_empty() && width - STRIP_PADDING_X - rx >= 110.0 {
                    let _ = self.draw_queue_chrome_pill(
                        target,
                        width - STRIP_PADDING_X,
                        row2_top,
                        pill_h,
                        controller.paste_queue.len(),
                        palette,
                    );
                } else if self.celebration.card_idx.is_none()
                    && self.celebration.stamp_text.is_some()
                    && self.celebration.stamp_t.value > 0.01
                    && width - STRIP_PADDING_X - rx >= 88.0
                {
                    let _ = self.draw_chrome_feedback_pill(
                        target,
                        width - STRIP_PADDING_X,
                        row2_top + 1.0,
                        24.0,
                        controller.reduce_motion,
                        palette,
                    );
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_morphing_search_capsule(
        &mut self,
        target: &ID2D1HwndRenderTarget,
        capsule_right: f32,
        capsule_top: f32,
        target_expanded_w: f32,
        controller: &AppController,
        palette: &ThemePalette,
        hover_wash: &ID2D1SolidColorBrush,
        accent_wash: &ID2D1SolidColorBrush,
        accent_fg: &ID2D1SolidColorBrush,
        text_primary: &ID2D1SolidColorBrush,
        text_secondary: &ID2D1SolidColorBrush,
    ) -> f32 {
        let t = self.search_width_t.value.clamp(0.0, 1.0);
        let alpha_t = self.search_opacity_t.value.clamp(0.0, 1.0);
        let capsule_w = SEARCH_COLLAPSED_W + (target_expanded_w - SEARCH_COLLAPSED_W) * t;
        let rect = D2D_RECT_F {
            left: (capsule_right - capsule_w).max(STRIP_PADDING_X),
            top: capsule_top,
            right: capsule_right,
            bottom: capsule_top + SEARCH_CAPSULE_H,
        };

        if t <= 0.02 {
            // Collapsed state: borderless 28×28 GlazeIcon::Search button
            let hovered = self
                .hover_pos
                .map(|(hx, hy)| {
                    hx >= rect.left && hx <= rect.right && hy >= rect.top && hy <= rect.bottom
                })
                .unwrap_or(false);
            if hovered {
                target.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect,
                        radiusX: 7.0,
                        radiusY: 7.0,
                    },
                    hover_wash,
                );
            }
            let cx = (rect.left + rect.right) * 0.5;
            let cy = (rect.top + rect.bottom) * 0.5;
            draw_icon(
                &self.d2d_factory,
                target,
                GlazeIcon::Search,
                D2D_RECT_F {
                    left: cx - 7.0,
                    top: cy - 7.0,
                    right: cx + 7.0,
                    bottom: cy + 7.0,
                },
                if hovered {
                    text_primary
                } else {
                    text_secondary
                },
                self.stroke_style.as_ref(),
            );
            self.chrome_hits.push(HitRect {
                rect,
                target: ChromeAction::ToggleSearch,
            });
            return rect.left;
        }

        // Expanded / morphing frosted capsule (`radius = 14px`)
        let radius = SEARCH_CAPSULE_H * 0.5;
        let rr = D2D1_ROUNDED_RECT {
            rect,
            radiusX: radius,
            radiusY: radius,
        };
        let fill_color = if palette.is_light {
            D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.065 * alpha_t.max(t),
            }
        } else {
            D2D1_COLOR_F {
                r: 1.0,
                g: 1.0,
                b: 1.0,
                a: 0.11 * alpha_t.max(t),
            }
        };
        if let Ok(fill_brush) = create_solid_brush(target, &fill_color) {
            target.FillRoundedRectangle(&rr, &fill_brush);
        }

        let border_color = if controller.search_expanded {
            rgba_to_d2d(palette.accent, Some(0.75 * alpha_t.max(t)))
        } else if palette.is_light {
            D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.10 * alpha_t.max(t),
            }
        } else {
            D2D1_COLOR_F {
                r: 1.0,
                g: 1.0,
                b: 1.0,
                a: 0.14 * alpha_t.max(t),
            }
        };
        if let Ok(border_brush) = create_solid_brush(target, &border_color) {
            target.DrawRoundedRectangle(&rr, &border_brush, 1.0, None);
        }

        // Leading GlazeIcon::Search spatially continuous with collapsed icon
        let cy = (rect.top + rect.bottom) * 0.5;
        let leading_hit = D2D_RECT_F {
            left: rect.left,
            top: rect.top,
            right: (rect.left + 24.0).min(rect.right),
            bottom: rect.bottom,
        };
        draw_icon(
            &self.d2d_factory,
            target,
            GlazeIcon::Search,
            D2D_RECT_F {
                left: rect.left + 8.0,
                top: cy - 6.5,
                right: rect.left + 21.0,
                bottom: cy + 6.5,
            },
            if controller.search_expanded {
                accent_fg
            } else {
                text_secondary
            },
            self.stroke_style.as_ref(),
        );
        self.chrome_hits.push(HitRect {
            rect: leading_hit,
            target: ChromeAction::ToggleSearch,
        });

        let mut trailing_reserve = 26.0;

        // Clear `×` button (`20×20` hit target on right end of capsule)
        if capsule_w >= 64.0 {
            let clear_rect = D2D_RECT_F {
                left: rect.right - 24.0,
                top: cy - 10.0,
                right: rect.right - 4.0,
                bottom: cy + 10.0,
            };
            let clear_hovered = self
                .hover_pos
                .map(|(hx, hy)| {
                    hx >= clear_rect.left
                        && hx <= clear_rect.right
                        && hy >= clear_rect.top
                        && hy <= clear_rect.bottom
                })
                .unwrap_or(false);
            if clear_hovered {
                target.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect: clear_rect,
                        radiusX: 10.0,
                        radiusY: 10.0,
                    },
                    hover_wash,
                );
            }
            draw_close_x(
                &self.d2d_factory,
                target,
                D2D_RECT_F {
                    left: clear_rect.left + 4.5,
                    top: clear_rect.top + 4.5,
                    right: clear_rect.right - 4.5,
                    bottom: clear_rect.bottom - 4.5,
                },
                if clear_hovered {
                    text_primary
                } else {
                    text_secondary
                },
                self.stroke_style.as_ref(),
            );
            self.chrome_hits.push(HitRect {
                rect: clear_rect,
                target: ChromeAction::ClearSearch,
            });
        }

        // Live match-count badge when search_query is non-empty
        if !controller.search_query.is_empty() && capsule_w >= 112.0 {
            let count_str = controller.visible_clips.len().to_string();
            let badge_w = ((count_str.len() as f32) * 6.5 + 12.0).clamp(22.0, 44.0);
            let badge_right = rect.right - 26.0;
            let badge_rect = D2D_RECT_F {
                left: badge_right - badge_w,
                top: cy - 9.0,
                right: badge_right,
                bottom: cy + 9.0,
            };
            target.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: badge_rect,
                    radiusX: 9.0,
                    radiusY: 9.0,
                },
                accent_wash,
            );
            draw_text(
                target,
                &count_str,
                &self.font_badge,
                D2D_RECT_F {
                    left: badge_rect.left + 5.5,
                    top: badge_rect.top + 1.5,
                    right: badge_rect.right - 2.0,
                    bottom: badge_rect.bottom,
                },
                accent_fg,
            );
            trailing_reserve += badge_w + 6.0;
        }

        // Inner rect for the borderless Win32 EDIT control
        let edit_left = rect.left + 26.0;
        let edit_right = (rect.right - trailing_reserve).max(edit_left + 16.0);
        if edit_right > edit_left + 18.0 {
            self.search_edit_rect = Some(D2D_RECT_F {
                left: edit_left,
                top: cy - 9.0,
                right: edit_right,
                bottom: cy + 9.0,
            });
        }

        rect.left
    }

    unsafe fn draw_queue_chrome_pill(
        &mut self,
        target: &ID2D1HwndRenderTarget,
        right_x: f32,
        top: f32,
        height: f32,
        queue_len: usize,
        palette: &ThemePalette,
    ) -> f32 {
        let label = format!("Queue {queue_len} · Paste Next");
        let text_w = (label.chars().count() as f32) * 6.2;
        let pill_w = (24.0 + text_w + 26.0).clamp(132.0, 210.0);
        let rect = D2D_RECT_F {
            left: (right_x - pill_w).max(STRIP_PADDING_X),
            top,
            right: right_x,
            bottom: top + height,
        };
        let queue_accent = Rgba::rgb(0x8B, 0x5C, 0xF6);
        let rr = D2D1_ROUNDED_RECT {
            rect,
            radiusX: height * 0.5,
            radiusY: height * 0.5,
        };
        if let Ok(bg) = create_solid_brush(target, &rgba_to_d2d(queue_accent, Some(0.24))) {
            target.FillRoundedRectangle(&rr, &bg);
        }
        if let Ok(border) = create_solid_brush(target, &rgba_to_d2d(queue_accent, Some(0.70))) {
            target.DrawRoundedRectangle(&rr, &border, 1.0, None);
        }
        let Ok(fg) = create_solid_brush(target, &rgba_to_d2d(palette.text_primary, None)) else {
            return rect.left;
        };
        let cy = (rect.top + rect.bottom) * 0.5;
        draw_icon(
            &self.d2d_factory,
            target,
            GlazeIcon::Paste,
            D2D_RECT_F {
                left: rect.left + 8.0,
                top: cy - 6.0,
                right: rect.left + 20.0,
                bottom: cy + 6.0,
            },
            &fg,
            self.stroke_style.as_ref(),
        );
        draw_text(
            target,
            &label,
            &self.font_badge,
            D2D_RECT_F {
                left: rect.left + 23.0,
                top: rect.top + 5.5,
                right: rect.right - 22.0,
                bottom: rect.bottom,
            },
            &fg,
        );

        let paste_rect = D2D_RECT_F {
            left: rect.left,
            top: rect.top,
            right: rect.right - 22.0,
            bottom: rect.bottom,
        };
        self.chrome_hits.push(HitRect {
            rect: paste_rect,
            target: ChromeAction::PasteNextQueue,
        });

        let clear_rect = D2D_RECT_F {
            left: rect.right - 22.0,
            top: rect.top + 3.0,
            right: rect.right - 3.0,
            bottom: rect.bottom - 3.0,
        };
        draw_close_x(
            &self.d2d_factory,
            target,
            D2D_RECT_F {
                left: clear_rect.left + 4.0,
                top: clear_rect.top + 4.5,
                right: clear_rect.right - 4.0,
                bottom: clear_rect.bottom - 4.5,
            },
            &fg,
            self.stroke_style.as_ref(),
        );
        self.chrome_hits.push(HitRect {
            rect: clear_rect,
            target: ChromeAction::ClearQueue,
        });

        rect.left
    }

    unsafe fn draw_secret_guard_banner(
        &mut self,
        target: &ID2D1HwndRenderTarget,
        width: f32,
        top: f32,
        secret_label: &str,
        palette: &ThemePalette,
    ) {
        let rect = D2D_RECT_F {
            left: STRIP_PADDING_X,
            top,
            right: (width - STRIP_PADDING_X).max(STRIP_PADDING_X + 120.0),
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
        let btn_rect = D2D_RECT_F {
            left: (rect.right - 118.0).max(rect.left + 120.0),
            top: rect.top + 5.0,
            right: rect.right - 6.0,
            bottom: rect.bottom - 5.0,
        };
        let btn_rr = D2D1_ROUNDED_RECT {
            rect: btn_rect,
            radiusX: 7.0,
            radiusY: 7.0,
        };
        if let Ok(accent_bg) = create_solid_brush(target, &rgba_to_d2d(palette.accent, Some(0.92)))
        {
            target.FillRoundedRectangle(&btn_rr, &accent_bg);
        }
        if let Ok(fg) = create_solid_brush(target, &rgba_to_d2d(palette.text_primary, None)) {
            draw_icon(
                &self.d2d_factory,
                target,
                GlazeIcon::Shield,
                D2D_RECT_F {
                    left: rect.left + 10.0,
                    top: rect.top + 9.0,
                    right: rect.left + 26.0,
                    bottom: rect.top + 25.0,
                },
                &fg,
                self.stroke_style.as_ref(),
            );
            let msg = format!(
                "Secret Guard: {secret_label} kept in RAM only — Ctrl+S or click Save to Vault"
            );
            draw_text(
                target,
                &msg,
                &self.font_badge,
                D2D_RECT_F {
                    left: rect.left + 32.0,
                    top: rect.top + 9.0,
                    right: btn_rect.left - 8.0,
                    bottom: rect.bottom - 4.0,
                },
                &fg,
            );
            draw_text(
                target,
                "Save to Vault",
                &self.font_badge,
                D2D_RECT_F {
                    left: btn_rect.left + 14.0,
                    top: btn_rect.top + 4.0,
                    right: btn_rect.right - 6.0,
                    bottom: btn_rect.bottom - 2.0,
                },
                &fg,
            );
        }
        self.chrome_hits.push(HitRect {
            rect: btn_rect,
            target: ChromeAction::SaveSecretToVault,
        });
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_card_strip(
        &mut self,
        target: &ID2D1HwndRenderTarget,
        width: f32,
        panel_h: f32,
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
        let scroll_offset = self.scroll.offset;

        // Clip cards strictly inside the strip viewport so rubber-band & vertical scroll never bleed
        target.PushAxisAlignedClip(
            &D2D_RECT_F {
                left: 0.0,
                top: (top - 2.0).max(0.0),
                right: width,
                bottom: bottom + 2.0,
            },
            D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
        );

        if edge.is_horizontal() {
            let (card_w, _) = density.horizontal_card_size();
            let stride = card_w + CARD_GAP;
            let first_idx =
                ((scroll_offset - STRIP_PADDING_X - card_w).max(0.0) / stride).floor() as usize;
            let visible_count = ((width / stride).ceil() as usize) + 3;
            let last_idx = (first_idx + visible_count).min(controller.visible_clips.len());
            // ADR-034: fill symmetrically down to the 12px bottom dock margin (208px at 266px dock).
            let card_h = (bottom - top).max(120.0);

            for idx in first_idx..last_idx {
                let clip = &controller.visible_clips[idx];
                let x = STRIP_PADDING_X + (idx as f32) * stride - scroll_offset;
                if x + card_w < -24.0 || x > width + 24.0 {
                    continue;
                }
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
                    idx,
                    clip,
                    idx == controller.selected_index,
                    controller,
                    palette,
                    now_ms,
                );
            }
        } else {
            let card_h = density.vertical_card_height();
            let stride = card_h + CARD_GAP;
            let viewport_h = (bottom - top).max(card_h);
            let first_idx = ((scroll_offset - card_h).max(0.0) / stride).floor() as usize;
            let visible_count = ((viewport_h / stride).ceil() as usize) + 3;
            let last_idx = (first_idx + visible_count).min(controller.visible_clips.len());

            for idx in first_idx..last_idx {
                let clip = &controller.visible_clips[idx];
                let y = top + (idx as f32) * stride - scroll_offset;
                if y + card_h < top - 24.0 || y > bottom + 24.0 {
                    continue;
                }
                let rect = D2D_RECT_F {
                    left: STRIP_PADDING_X,
                    top: y,
                    right: (width - STRIP_PADDING_X - 4.0).max(STRIP_PADDING_X + 120.0),
                    bottom: y + card_h,
                };
                self.card_hits.push(HitRect { rect, target: idx });
                self.draw_clip_card(
                    target,
                    rect,
                    idx,
                    clip,
                    idx == controller.selected_index,
                    controller,
                    palette,
                    now_ms,
                );
            }
        }

        // Dynamic 28px edge scroll-fade gradients (`can_scroll_start` / `can_scroll_end`)
        self.draw_edge_scroll_fades(target, width, top, bottom, edge, palette);

        target.PopAxisAlignedClip();

        // ADR-034: Auto-hiding 3px capsule scrollbar tucked cleanly inside the 12px bottom gutter.
        self.draw_capsule_scrollbar(target, width, panel_h, top, bottom, edge, palette);
    }

    unsafe fn draw_edge_scroll_fades(
        &self,
        target: &ID2D1HwndRenderTarget,
        width: f32,
        top: f32,
        bottom: f32,
        edge: PanelEdge,
        palette: &ThemePalette,
    ) {
        const FADE_SPAN: f32 = 28.0;
        let base = palette.panel_bg;

        if edge.is_horizontal() {
            if self.scroll.can_scroll_start() {
                let strength = (self.scroll.offset / 24.0).clamp(0.0, 1.0);
                let rect = D2D_RECT_F {
                    left: 0.0,
                    top,
                    right: FADE_SPAN,
                    bottom,
                };
                if let Some(brush) = create_linear_gradient(
                    target,
                    D2D_POINT_2F { x: 0.0, y: top },
                    D2D_POINT_2F {
                        x: FADE_SPAN,
                        y: top,
                    },
                    &[
                        D2D1_GRADIENT_STOP {
                            position: 0.0,
                            color: rgba_to_d2d(base, Some(0.92 * strength)),
                        },
                        D2D1_GRADIENT_STOP {
                            position: 1.0,
                            color: rgba_to_d2d(base, Some(0.0)),
                        },
                    ],
                ) {
                    target.FillRectangle(&rect, &brush);
                }
            }
            if self.scroll.can_scroll_end() {
                let remaining = (self.scroll.max_scroll - self.scroll.offset).max(0.0);
                let strength = (remaining / 24.0).clamp(0.0, 1.0);
                let rect = D2D_RECT_F {
                    left: (width - FADE_SPAN).max(0.0),
                    top,
                    right: width,
                    bottom,
                };
                if let Some(brush) = create_linear_gradient(
                    target,
                    D2D_POINT_2F {
                        x: rect.left,
                        y: top,
                    },
                    D2D_POINT_2F {
                        x: rect.right,
                        y: top,
                    },
                    &[
                        D2D1_GRADIENT_STOP {
                            position: 0.0,
                            color: rgba_to_d2d(base, Some(0.0)),
                        },
                        D2D1_GRADIENT_STOP {
                            position: 1.0,
                            color: rgba_to_d2d(base, Some(0.92 * strength)),
                        },
                    ],
                ) {
                    target.FillRectangle(&rect, &brush);
                }
            }
        } else {
            if self.scroll.can_scroll_start() {
                let strength = (self.scroll.offset / 24.0).clamp(0.0, 1.0);
                let rect = D2D_RECT_F {
                    left: 0.0,
                    top,
                    right: width,
                    bottom: (top + FADE_SPAN).min(bottom),
                };
                if let Some(brush) = create_linear_gradient(
                    target,
                    D2D_POINT_2F { x: 0.0, y: top },
                    D2D_POINT_2F {
                        x: 0.0,
                        y: rect.bottom,
                    },
                    &[
                        D2D1_GRADIENT_STOP {
                            position: 0.0,
                            color: rgba_to_d2d(base, Some(0.92 * strength)),
                        },
                        D2D1_GRADIENT_STOP {
                            position: 1.0,
                            color: rgba_to_d2d(base, Some(0.0)),
                        },
                    ],
                ) {
                    target.FillRectangle(&rect, &brush);
                }
            }
            if self.scroll.can_scroll_end() {
                let remaining = (self.scroll.max_scroll - self.scroll.offset).max(0.0);
                let strength = (remaining / 24.0).clamp(0.0, 1.0);
                let rect = D2D_RECT_F {
                    left: 0.0,
                    top: (bottom - FADE_SPAN).max(top),
                    right: width,
                    bottom,
                };
                if let Some(brush) = create_linear_gradient(
                    target,
                    D2D_POINT_2F {
                        x: 0.0,
                        y: rect.top,
                    },
                    D2D_POINT_2F { x: 0.0, y: bottom },
                    &[
                        D2D1_GRADIENT_STOP {
                            position: 0.0,
                            color: rgba_to_d2d(base, Some(0.0)),
                        },
                        D2D1_GRADIENT_STOP {
                            position: 1.0,
                            color: rgba_to_d2d(base, Some(0.92 * strength)),
                        },
                    ],
                ) {
                    target.FillRectangle(&rect, &brush);
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_capsule_scrollbar(
        &self,
        target: &ID2D1HwndRenderTarget,
        width: f32,
        panel_h: f32,
        top: f32,
        bottom: f32,
        edge: PanelEdge,
        palette: &ThemePalette,
    ) {
        if self.scrollbar_alpha <= 0.01 {
            return;
        }
        let Some((start_frac, len_frac)) = self
            .scroll
            .thumb_fraction(self.last_viewport_span, self.last_content_span)
        else {
            return;
        };

        let thumb_color = rgba_to_d2d(palette.text_primary, Some(self.scrollbar_alpha));
        let Ok(brush) = create_solid_brush(target, &thumb_color) else {
            return;
        };

        if edge.is_horizontal() {
            let track_start = STRIP_PADDING_X;
            let track_len = (width - 2.0 * STRIP_PADDING_X).max(40.0);
            let thumb_len = (track_len * len_frac).max(28.0).min(track_len);
            let travel = (track_len - thumb_len).max(0.0);
            let progress = if len_frac < 0.999 {
                (start_frac / (1.0 - len_frac)).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let tx = track_start + travel * progress;
            // ADR-034: 3px capsule thumb centered cleanly inside the symmetric 12px bottom gutter.
            let ty = (panel_h - 7.5).max(bottom + 2.0);
            target.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: tx,
                        top: ty,
                        right: tx + thumb_len,
                        bottom: ty + 3.0,
                    },
                    radiusX: 1.5,
                    radiusY: 1.5,
                },
                &brush,
            );
        } else {
            let track_start = top + 4.0;
            let track_len = (bottom - top - 8.0).max(40.0);
            let thumb_len = (track_len * len_frac).max(28.0).min(track_len);
            let travel = (track_len - thumb_len).max(0.0);
            let progress = if len_frac < 0.999 {
                (start_frac / (1.0 - len_frac)).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let ty = track_start + travel * progress;
            let tx = (width - 7.5).max(4.0);
            target.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: tx,
                        top: ty,
                        right: tx + 3.0,
                        bottom: ty + thumb_len,
                    },
                    radiusX: 1.5,
                    radiusY: 1.5,
                },
                &brush,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_clip_card(
        &mut self,
        target: &ID2D1HwndRenderTarget,
        rect: D2D_RECT_F,
        index: usize,
        stored: &StoredClip,
        selected: bool,
        controller: &AppController,
        palette: &ThemePalette,
        now_ms: i64,
    ) {
        let hovered = self
            .hover_pos
            .map(|(hx, hy)| {
                hx >= rect.left && hx <= rect.right && hy >= rect.top && hy <= rect.bottom
            })
            .unwrap_or(false);

        let is_celebrating = self.celebration.card_idx == Some(index);
        let scale = if is_celebrating && !controller.reduce_motion {
            self.celebration.press_scale.value
        } else {
            1.0
        };
        let transformed = (scale - 1.0).abs() > 0.0005;
        if transformed {
            let cx = (rect.left + rect.right) * 0.5;
            let cy = (rect.top + rect.bottom) * 0.5;
            set_render_transform(target, &scale_around_matrix(scale, cx, cy));
        }

        let kind_accent = AppController::card_accent(stored.clip.kind);
        let rr = D2D1_ROUNDED_RECT {
            rect,
            radiusX: palette.card_radius,
            radiusY: palette.card_radius,
        };

        let bg_rgba = if selected {
            palette.card_selected_bg
        } else if hovered {
            palette.card_hover_bg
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

        // Top subtle kind-accent header wash with top-only directional rounding.
        let header_rect = D2D_RECT_F {
            left: rect.left,
            top: rect.top,
            right: rect.right,
            bottom: rect.top + 30.0,
        };
        if let Ok(header_geo) = create_directional_rounded_rect(
            &self.d2d_factory,
            header_rect,
            palette.card_radius,
            CornerMask {
                top_left: true,
                top_right: true,
                bottom_left: false,
                bottom_right: false,
            },
        ) {
            if let Ok(accent_bg) = create_solid_brush(target, &rgba_to_d2d(kind_accent, Some(0.16)))
            {
                target.FillGeometry(&header_geo, &accent_bg, None);
            }
        }

        let Ok(fg_primary) = create_solid_brush(target, &rgba_to_d2d(palette.text_primary, None))
        else {
            if transformed {
                set_render_transform(target, &identity_matrix());
            }
            return;
        };
        let Ok(fg_secondary) =
            create_solid_brush(target, &rgba_to_d2d(palette.text_secondary, None))
        else {
            if transformed {
                set_render_transform(target, &identity_matrix());
            }
            return;
        };
        let Ok(fg_muted) = create_solid_brush(target, &rgba_to_d2d(palette.text_muted, None))
        else {
            if transformed {
                set_render_transform(target, &identity_matrix());
            }
            return;
        };

        // 1:1 CLEAN CARD HEADER:
        // Left: crisp 20x20 rounded app/kind icon badge ONLY (no noisy app-name text!).
        let icon_badge = D2D_RECT_F {
            left: rect.left + 8.0,
            top: rect.top + 5.0,
            right: rect.left + 28.0,
            bottom: rect.top + 25.0,
        };
        if let Ok(badge_fill) = create_solid_brush(target, &rgba_to_d2d(kind_accent, Some(0.24))) {
            target.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: icon_badge,
                    radiusX: 5.5,
                    radiusY: 5.5,
                },
                &badge_fill,
            );
        }
        if let Ok(icon_fg) = create_solid_brush(target, &rgba_to_d2d(kind_accent, Some(1.0))) {
            draw_icon(
                &self.d2d_factory,
                target,
                icon_for_clip_kind(stored.clip.kind),
                D2D_RECT_F {
                    left: icon_badge.left + 3.5,
                    top: icon_badge.top + 3.5,
                    right: icon_badge.right - 3.5,
                    bottom: icon_badge.bottom - 3.5,
                },
                &icon_fg,
                self.stroke_style.as_ref(),
            );
        }

        // Dynamic Ctrl+1..Ctrl+9 badge beside top-left icon (staggered SNAPPY reveal on Ctrl hold,
        // or permanently visible when settings.always_show_shortcuts is true).
        let mut header_left_end = icon_badge.right + 6.0;
        if index < 9 {
            let t = if controller.settings.always_show_shortcuts {
                1.0
            } else {
                self.badge_springs[index].value.clamp(0.0, 1.0)
            };
            if t > 0.02 {
                let badge_scale = if controller.reduce_motion {
                    1.0
                } else {
                    CMD_BADGE_MIN_SCALE + (1.0 - CMD_BADGE_MIN_SCALE) * t
                };
                let dy = if controller.reduce_motion {
                    0.0
                } else {
                    -3.0 * (1.0 - t)
                };
                let bw = 42.0 * badge_scale;
                let bh = 18.0 * badge_scale;
                let cx = header_left_end + 21.0;
                let cy = rect.top + 15.0 + dy;
                let badge_rect = D2D_RECT_F {
                    left: cx - bw * 0.5,
                    top: cy - bh * 0.5,
                    right: cx + bw * 0.5,
                    bottom: cy + bh * 0.5,
                };

                let surfaces = SettingsSurfaces::for_appearance(palette.is_light);
                if let Ok(blue_bg) =
                    create_solid_brush(target, &rgba_to_d2d(surfaces.blue, Some(0.95 * t)))
                {
                    target.FillRoundedRectangle(
                        &D2D1_ROUNDED_RECT {
                            rect: badge_rect,
                            radiusX: 5.5,
                            radiusY: 5.5,
                        },
                        &blue_bg,
                    );
                }
                if let Ok(white_fg) = create_solid_brush(
                    target,
                    &D2D1_COLOR_F {
                        r: 1.0,
                        g: 1.0,
                        b: 1.0,
                        a: t,
                    },
                ) {
                    let shortcut_label = format!("Ctrl+{}", index + 1);
                    draw_text(
                        target,
                        &shortcut_label,
                        &self.font_shortcut,
                        D2D_RECT_F {
                            left: badge_rect.left + 4.5,
                            top: badge_rect.top + 2.5,
                            right: badge_rect.right - 2.0,
                            bottom: badge_rect.bottom,
                        },
                        &white_fg,
                    );
                }
                header_left_end += 46.0;
            }
        }

        // Top-right header slot: optional Q1/Q2/Q3 Paste Queue badge + optional Pin icon + tabular relative timestamp
        let mut header_right = rect.right - 8.0;

        if let Some(qpos) = controller.queue_position(&stored.clip.id) {
            let q_label = format!("Q{qpos}");
            let qw = ((q_label.len() as f32) * 6.4 + 12.0).clamp(24.0, 42.0);
            let q_rect = D2D_RECT_F {
                left: header_right - qw,
                top: rect.top + 6.0,
                right: header_right,
                bottom: rect.top + 24.0,
            };
            let q_color = Rgba::rgb(0x8B, 0x5C, 0xF6);
            if let Ok(q_bg) = create_solid_brush(target, &rgba_to_d2d(q_color, Some(0.94))) {
                target.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect: q_rect,
                        radiusX: 6.0,
                        radiusY: 6.0,
                    },
                    &q_bg,
                );
            }
            if let Ok(white_fg) = create_solid_brush(
                target,
                &D2D1_COLOR_F {
                    r: 1.0,
                    g: 1.0,
                    b: 1.0,
                    a: 1.0,
                },
            ) {
                draw_text(
                    target,
                    &q_label,
                    &self.font_shortcut,
                    D2D_RECT_F {
                        left: q_rect.left + 5.5,
                        top: q_rect.top + 2.5,
                        right: q_rect.right - 2.0,
                        bottom: q_rect.bottom,
                    },
                    &white_fg,
                );
            }
            header_right = q_rect.left - 6.0;
        }

        // Origin OS vector badge (Mac Apple logo / Windows 4-pane logo, ADR-042)
        // Remote synced clips get a crisp accent-tinted pill; local clips show subtle muted OS icon.
        let (origin_os, is_remote) =
            crate::controller::clip_origin_os(&stored.device_id, &controller.device_id);
        let os_badge_w = if is_remote { 18.0 } else { 13.0 };
        let os_left = header_right - os_badge_w;
        if is_remote {
            let surfaces = SettingsSurfaces::for_appearance(palette.is_light);
            let pill_rect = D2D_RECT_F {
                left: os_left,
                top: rect.top + 6.0,
                right: header_right,
                bottom: rect.top + 24.0,
            };
            if let Ok(pill_bg) = create_solid_brush(target, &rgba_to_d2d(surfaces.blue, Some(0.18)))
            {
                target.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect: pill_rect,
                        radiusX: 5.5,
                        radiusY: 5.5,
                    },
                    &pill_bg,
                );
            }
            if let Ok(icon_fg) = create_solid_brush(target, &rgba_to_d2d(surfaces.blue, Some(1.0)))
            {
                draw_icon(
                    &self.d2d_factory,
                    target,
                    origin_os.icon(),
                    D2D_RECT_F {
                        left: os_left + 3.0,
                        top: rect.top + 9.0,
                        right: os_left + 15.0,
                        bottom: rect.top + 21.0,
                    },
                    &icon_fg,
                    self.stroke_style.as_ref(),
                );
            }
        } else {
            draw_icon(
                &self.d2d_factory,
                target,
                origin_os.icon(),
                D2D_RECT_F {
                    left: os_left,
                    top: rect.top + 9.0,
                    right: os_left + 12.0,
                    bottom: rect.top + 21.0,
                },
                &fg_secondary,
                self.stroke_style.as_ref(),
            );
        }
        header_right = os_left - 5.0;

        if stored.clip.pinned {
            if let Ok(pin_brush) =
                create_solid_brush(target, &rgba_to_d2d(Rgba::rgb(245, 158, 11), Some(1.0)))
            {
                draw_icon(
                    &self.d2d_factory,
                    target,
                    GlazeIcon::PinFill,
                    D2D_RECT_F {
                        left: header_right - 12.0,
                        top: rect.top + 9.0,
                        right: header_right,
                        bottom: rect.top + 21.0,
                    },
                    &pin_brush,
                    self.stroke_style.as_ref(),
                );
            }
            header_right -= 16.0;
        }

        let rel_time = format_relative_time(stored.clip.created_at_ms, now_ms);
        if header_right > header_left_end + 18.0 {
            draw_text(
                target,
                &rel_time,
                &self.font_badge_right,
                D2D_RECT_F {
                    left: header_left_end,
                    top: rect.top + 8.0,
                    right: header_right,
                    bottom: rect.top + 24.0,
                },
                &fg_secondary,
            );
        }

        let body_rect = D2D_RECT_F {
            left: rect.left + 10.0,
            top: rect.top + 36.0,
            right: rect.right - 10.0,
            bottom: (rect.bottom - 26.0).max(rect.top + 54.0),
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
                // ADR-032: Load real thumbnail/blob bitmap and render centered aspect-fit inside
                // `body_rect` (never stretch wide screenshots!), clipped cleanly + 1px inner border.
                let img_bmp = stored
                    .thumb_path
                    .as_deref()
                    .and_then(|p| self.get_or_load_bitmap(target, p))
                    .or_else(|| {
                        stored
                            .blob_path
                            .as_deref()
                            .and_then(|p| self.get_or_load_bitmap(target, p))
                    });
                let dims = if let Some(ref bmp) = img_bmp {
                    let sz = bmp.GetSize();
                    if sz.width > 0.0 && sz.height > 0.0 {
                        Some((sz.width, sz.height))
                    } else {
                        None
                    }
                } else {
                    match (stored.clip.image_width, stored.clip.image_height) {
                        (Some(iw), Some(ih)) if iw > 0 && ih > 0 => Some((iw as f32, ih as f32)),
                        _ => stored
                            .thumb_path
                            .as_deref()
                            .or(stored.blob_path.as_deref())
                            .and_then(|p| read_png_dimensions(Path::new(p)))
                            .map(|(iw, ih)| (iw as f32, ih as f32)),
                    }
                };
                let fit_rect = match dims {
                    Some((iw, ih)) => compute_aspect_fit_rect(body_rect, iw, ih),
                    None => body_rect,
                };
                let fit_w = (fit_rect.right - fit_rect.left).max(1.0);
                let fit_h = (fit_rect.bottom - fit_rect.top).max(1.0);
                let radius = 8.0_f32.min((fit_w * 0.5).min(fit_h * 0.5));
                let thumb_rr = D2D1_ROUNDED_RECT {
                    rect: fit_rect,
                    radiusX: radius,
                    radiusY: radius,
                };

                target.PushAxisAlignedClip(&fit_rect, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
                if let Some(bmp) = img_bmp {
                    target.DrawBitmap(
                        &bmp,
                        Some(&fit_rect),
                        1.0,
                        D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                        None,
                    );
                } else {
                    if let Some(grad) = create_linear_gradient(
                        target,
                        D2D_POINT_2F {
                            x: fit_rect.left,
                            y: fit_rect.top,
                        },
                        D2D_POINT_2F {
                            x: fit_rect.right,
                            y: fit_rect.bottom,
                        },
                        &[
                            D2D1_GRADIENT_STOP {
                                position: 0.0,
                                color: rgba_to_d2d(
                                    kind_accent,
                                    Some(if palette.is_light { 0.14 } else { 0.22 }),
                                ),
                            },
                            D2D1_GRADIENT_STOP {
                                position: 1.0,
                                color: rgba_to_d2d(
                                    palette.accent,
                                    Some(if palette.is_light { 0.08 } else { 0.14 }),
                                ),
                            },
                        ],
                    ) {
                        target.FillRoundedRectangle(&thumb_rr, &grad);
                    } else if let Ok(thumb_bg) =
                        create_solid_brush(target, &rgba_to_d2d(kind_accent, Some(0.18)))
                    {
                        target.FillRoundedRectangle(&thumb_rr, &thumb_bg);
                    }

                    let cx = (fit_rect.left + fit_rect.right) * 0.5;
                    let cy = (fit_rect.top + fit_rect.bottom) * 0.5;
                    let icon_half = (fit_w.min(fit_h) * 0.24).clamp(6.0, 13.0);
                    draw_icon(
                        &self.d2d_factory,
                        target,
                        GlazeIcon::Image,
                        D2D_RECT_F {
                            left: cx - icon_half,
                            top: cy - icon_half,
                            right: cx + icon_half,
                            bottom: cy + icon_half,
                        },
                        &fg_secondary,
                        self.stroke_style.as_ref(),
                    );
                }
                target.PopAxisAlignedClip();

                if let Ok(img_border) =
                    create_solid_brush(target, &rgba_to_d2d(palette.image_inner_border, None))
                {
                    target.DrawRoundedRectangle(&thumb_rr, &img_border, 1.0, None);
                }
            }
            ClipKind::Link => {
                self.draw_link_card_body(
                    target,
                    body_rect,
                    stored,
                    kind_accent,
                    palette,
                    &fg_primary,
                    &fg_secondary,
                    &fg_muted,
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
                draw_icon(
                    &self.d2d_factory,
                    target,
                    GlazeIcon::File,
                    D2D_RECT_F {
                        left: body_rect.left,
                        top: body_rect.top + 2.0,
                        right: body_rect.left + 18.0,
                        bottom: body_rect.top + 20.0,
                    },
                    &fg_secondary,
                    self.stroke_style.as_ref(),
                );
                draw_text(
                    target,
                    &format!("{file_name}\n{size_label}"),
                    &self.font_body,
                    D2D_RECT_F {
                        left: body_rect.left + 22.0,
                        top: body_rect.top,
                        right: body_rect.right,
                        bottom: body_rect.bottom,
                    },
                    &fg_primary,
                );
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

        // Bottom-right GlazeIcon::Gear menu trigger on selected or hovered card
        let show_gear = selected || hovered;
        let mut footer_right = rect.right - 10.0;
        if show_gear {
            let gear_hit = D2D_RECT_F {
                left: rect.right - 28.0,
                top: rect.bottom - 26.0,
                right: rect.right - 4.0,
                bottom: rect.bottom - 2.0,
            };
            footer_right = gear_hit.left - 4.0;
            let gear_hovered = self
                .hover_pos
                .map(|(hx, hy)| {
                    hx >= gear_hit.left
                        && hx <= gear_hit.right
                        && hy >= gear_hit.top
                        && hy <= gear_hit.bottom
                })
                .unwrap_or(false);

            if gear_hovered {
                if let Ok(wash) = create_solid_brush(
                    target,
                    &rgba_to_d2d(
                        palette.text_primary,
                        Some(if palette.is_light { 0.10 } else { 0.14 }),
                    ),
                ) {
                    target.FillRoundedRectangle(
                        &D2D1_ROUNDED_RECT {
                            rect: gear_hit,
                            radiusX: 6.0,
                            radiusY: 6.0,
                        },
                        &wash,
                    );
                }
            }
            let cx = (gear_hit.left + gear_hit.right) * 0.5;
            let cy = (gear_hit.top + gear_hit.bottom) * 0.5;
            draw_icon(
                &self.d2d_factory,
                target,
                GlazeIcon::Gear,
                D2D_RECT_F {
                    left: cx - 6.5,
                    top: cy - 6.5,
                    right: cx + 6.5,
                    bottom: cy + 6.5,
                },
                if gear_hovered {
                    &fg_primary
                } else {
                    &fg_secondary
                },
                self.stroke_style.as_ref(),
            );
            self.card_gear_hits.push(HitRect {
                rect: gear_hit,
                target: index,
            });
        }

        // Clean card footer:
        // - Links (ADR-033): favicon/globe badge + `N characters`
        // - Images (ADR-032): `WxH · size`
        // - Code/Text/Other: language/size metadata
        let footer_left = rect.left + 10.0;
        if stored.clip.kind == ClipKind::Link {
            let fav_rect = D2D_RECT_F {
                left: footer_left,
                top: rect.bottom - 19.0,
                right: footer_left + 14.0,
                bottom: rect.bottom - 5.0,
            };
            let accent_brush =
                create_solid_brush(target, &rgba_to_d2d(palette.accent, Some(0.95))).ok();
            let icon_brush = accent_brush.as_ref().unwrap_or(&fg_muted);

            let fav_bmp = stored
                .favicon_path
                .as_deref()
                .and_then(|p| self.get_or_load_bitmap(target, p));

            if let Some(bmp) = fav_bmp {
                let fav_rr = D2D1_ROUNDED_RECT {
                    rect: fav_rect,
                    radiusX: 3.0,
                    radiusY: 3.0,
                };
                if let Ok(light_tile) = create_solid_brush(
                    target,
                    &D2D1_COLOR_F {
                        r: 1.0,
                        g: 1.0,
                        b: 1.0,
                        a: 0.92,
                    },
                ) {
                    target.FillRoundedRectangle(&fav_rr, &light_tile);
                }
                let inner_fav = D2D_RECT_F {
                    left: fav_rect.left + 1.0,
                    top: fav_rect.top + 1.0,
                    right: fav_rect.right - 1.0,
                    bottom: fav_rect.bottom - 1.0,
                };
                target.DrawBitmap(
                    &bmp,
                    Some(&inner_fav),
                    1.0,
                    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                    None,
                );
                if let Ok(tile_border) =
                    create_solid_brush(target, &rgba_to_d2d(palette.image_inner_border, None))
                {
                    target.DrawRoundedRectangle(&fav_rr, &tile_border, 0.75, None);
                }
            } else {
                draw_icon(
                    &self.d2d_factory,
                    target,
                    GlazeIcon::Link,
                    D2D_RECT_F {
                        left: fav_rect.left + 1.0,
                        top: fav_rect.top + 1.0,
                        right: fav_rect.right - 1.0,
                        bottom: fav_rect.bottom - 1.0,
                    },
                    icon_brush,
                    self.stroke_style.as_ref(),
                );
            }

            let raw_url = stored
                .clip
                .text_content
                .as_deref()
                .unwrap_or(stored.clip.preview.as_str());
            let char_count = raw_url.chars().count();
            let chars_label = if char_count == 1 {
                "1 character".to_string()
            } else {
                format!("{char_count} characters")
            };
            draw_text(
                target,
                &chars_label,
                &self.font_badge,
                D2D_RECT_F {
                    left: footer_left + 18.0,
                    top: rect.bottom - 19.5,
                    right: footer_right,
                    bottom: rect.bottom - 4.0,
                },
                &fg_muted,
            );
        } else {
            let meta = match stored.clip.kind {
                ClipKind::Code => {
                    let lang = stored.clip.language.as_deref().unwrap_or("code");
                    format!("{lang} · {}", format_byte_size(stored.clip.byte_size))
                }
                ClipKind::Image => match (stored.clip.image_width, stored.clip.image_height) {
                    (Some(iw), Some(ih)) => {
                        format!("{iw}x{ih} · {}", format_byte_size(stored.clip.byte_size))
                    }
                    _ => format_byte_size(stored.clip.byte_size),
                },
                _ => format_byte_size(stored.clip.byte_size),
            };
            draw_text(
                target,
                &meta,
                &self.font_badge,
                D2D_RECT_F {
                    left: footer_left,
                    top: rect.bottom - 20.0,
                    right: footer_right,
                    bottom: rect.bottom - 4.0,
                },
                &fg_muted,
            );
        }

        // ADR-035: Inside-Card Celebration — 260ms cyan-violet prism shimmer sweep,
        // 420ms accent border pulse, and lower-center Inside-Card Prism Glass Pill Stamp.
        if is_celebrating {
            if self.celebration.shimmer_active && !controller.reduce_motion {
                self.draw_prism_shimmer(target, rect, palette);
            }
            if self.celebration.border_pulse_active && !controller.reduce_motion {
                self.draw_border_pulse(target, rr, palette);
            } else if self.celebration.reduce_flash_ms > 0.0 {
                let flash_a = (self.celebration.reduce_flash_ms / BORDER_PULSE_DURATION_MS)
                    .clamp(0.0, 1.0)
                    * 0.65;
                if let Ok(flash_brush) =
                    create_solid_brush(target, &rgba_to_d2d(palette.accent, Some(flash_a)))
                {
                    target.DrawRoundedRectangle(&rr, &flash_brush, 2.0, None);
                }
            }
            if let Some(ref msg) = self.celebration.stamp_text {
                if self.celebration.stamp_t.value > 0.01 {
                    self.draw_card_pill_stamp(target, rect, msg, controller.reduce_motion, palette);
                }
            }
        }

        if transformed {
            set_render_transform(target, &identity_matrix());
        }
    }

    /// 1:1 PastePal Rich Link Card Anatomy (ADR-033):
    /// - No noisy `"Link"` header and no inline `"Clean URL"` button (Clean URL lives in card menu).
    /// - When OG preview is cached: rounded `8px` light-backed OG preview frame + bold 2-line
    ///   `link_title` + muted URL.
    /// - When only `link_title` is cached: bold 2-line `link_title` + muted URL.
    /// - When metadata has not arrived yet: clean plain URL in primary text.
    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_link_card_body(
        &mut self,
        target: &ID2D1HwndRenderTarget,
        body_rect: D2D_RECT_F,
        stored: &StoredClip,
        kind_accent: Rgba,
        palette: &ThemePalette,
        fg_primary: &ID2D1SolidColorBrush,
        fg_secondary: &ID2D1SolidColorBrush,
        fg_muted: &ID2D1SolidColorBrush,
    ) {
        let raw_url = stored
            .clip
            .text_content
            .as_deref()
            .unwrap_or(stored.clip.preview.as_str())
            .trim();
        let body_h = (body_rect.bottom - body_rect.top).max(20.0);
        let og_bmp = stored
            .thumb_path
            .as_deref()
            .and_then(|p| self.get_or_load_bitmap(target, p));
        let has_og = og_bmp.is_some() || stored.thumb_path.is_some();
        let has_title = stored
            .link_title
            .as_deref()
            .is_some_and(|t| !t.trim().is_empty());

        if has_og {
            let mut cursor_y = body_rect.top;
            if body_h >= 64.0 {
                let og_h = (body_h * 0.56).clamp(48.0, 86.0);
                let og_rect = D2D_RECT_F {
                    left: body_rect.left,
                    top: cursor_y,
                    right: body_rect.right,
                    bottom: cursor_y + og_h,
                };
                let og_rr = D2D1_ROUNDED_RECT {
                    rect: og_rect,
                    radiusX: 8.0,
                    radiusY: 8.0,
                };

                // Crisp light backing (`rgba(1.0, 1.0, 1.0, 0.96)`) so transparent/light OG cards pop.
                if let Ok(light_bg) = create_solid_brush(
                    target,
                    &D2D1_COLOR_F {
                        r: 1.0,
                        g: 1.0,
                        b: 1.0,
                        a: 0.96,
                    },
                ) {
                    target.FillRoundedRectangle(&og_rr, &light_bg);
                }

                if let Some(bmp) = og_bmp {
                    let sz = bmp.GetSize();
                    let fit = compute_aspect_fit_rect(og_rect, sz.width, sz.height);
                    target.PushAxisAlignedClip(&og_rect, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
                    target.DrawBitmap(
                        &bmp,
                        Some(&fit),
                        1.0,
                        D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                        None,
                    );
                    target.PopAxisAlignedClip();
                } else {
                    // Fallback subtle prism wash + icon if thumbnail image couldn't decode
                    let cyan = Rgba::rgb(0x06, 0xB6, 0xD4);
                    let violet = Rgba::rgb(0x8B, 0x5C, 0xF6);
                    if let Some(grad) = create_linear_gradient(
                        target,
                        D2D_POINT_2F {
                            x: og_rect.left,
                            y: og_rect.top,
                        },
                        D2D_POINT_2F {
                            x: og_rect.right,
                            y: og_rect.bottom,
                        },
                        &[
                            D2D1_GRADIENT_STOP {
                                position: 0.0,
                                color: rgba_to_d2d(cyan, Some(0.11)),
                            },
                            D2D1_GRADIENT_STOP {
                                position: 1.0,
                                color: rgba_to_d2d(violet, Some(0.11)),
                            },
                        ],
                    ) {
                        target.FillRoundedRectangle(&og_rr, &grad);
                    } else if let Ok(tint) =
                        create_solid_brush(target, &rgba_to_d2d(kind_accent, Some(0.10)))
                    {
                        target.FillRoundedRectangle(&og_rr, &tint);
                    }
                    let cx = (og_rect.left + og_rect.right) * 0.5;
                    let cy = (og_rect.top + og_rect.bottom) * 0.5;
                    draw_icon(
                        &self.d2d_factory,
                        target,
                        GlazeIcon::Image,
                        D2D_RECT_F {
                            left: cx - 10.0,
                            top: cy - 10.0,
                            right: cx + 10.0,
                            bottom: cy + 10.0,
                        },
                        fg_secondary,
                        self.stroke_style.as_ref(),
                    );
                }

                if let Ok(border) =
                    create_solid_brush(target, &rgba_to_d2d(palette.image_inner_border, None))
                {
                    target.DrawRoundedRectangle(&og_rr, &border, 1.0, None);
                }
                cursor_y = og_rect.bottom + 5.0;
            }

            let title = stored
                .link_title
                .as_deref()
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .or(stored.clip.domain.as_deref())
                .unwrap_or(raw_url);
            let remaining_h = (body_rect.bottom - cursor_y).max(0.0);
            let title_h = if remaining_h >= 44.0 {
                30.0
            } else {
                (remaining_h - 15.0).max(15.0).min(remaining_h)
            };
            let title_bottom = (cursor_y + title_h).min(body_rect.bottom);
            draw_text(
                target,
                title,
                &self.font_link_title,
                D2D_RECT_F {
                    left: body_rect.left,
                    top: cursor_y,
                    right: body_rect.right,
                    bottom: title_bottom,
                },
                fg_primary,
            );

            let url_top = title_bottom + 2.0;
            if url_top + 11.0 <= body_rect.bottom {
                draw_text(
                    target,
                    raw_url,
                    &self.font_badge,
                    D2D_RECT_F {
                        left: body_rect.left,
                        top: url_top,
                        right: body_rect.right,
                        bottom: body_rect.bottom,
                    },
                    fg_muted,
                );
            }
        } else if has_title {
            let title = stored
                .link_title
                .as_deref()
                .map(str::trim)
                .unwrap_or(raw_url);
            let title_bottom = (body_rect.top + 34.0).min(body_rect.bottom);
            draw_text(
                target,
                title,
                &self.font_link_title,
                D2D_RECT_F {
                    left: body_rect.left,
                    top: body_rect.top,
                    right: body_rect.right,
                    bottom: title_bottom,
                },
                fg_primary,
            );
            let url_top = title_bottom + 4.0;
            if url_top + 12.0 <= body_rect.bottom {
                draw_text(
                    target,
                    raw_url,
                    &self.font_badge,
                    D2D_RECT_F {
                        left: body_rect.left,
                        top: url_top,
                        right: body_rect.right,
                        bottom: body_rect.bottom,
                    },
                    fg_muted,
                );
            }
        } else {
            // Plain URL when metadata has not arrived yet: clean primary-text URL only.
            draw_text(target, raw_url, &self.font_body, body_rect, fg_primary);
        }
    }

    unsafe fn draw_prism_shimmer(
        &self,
        target: &ID2D1HwndRenderTarget,
        rect: D2D_RECT_F,
        palette: &ThemePalette,
    ) {
        let raw_t = (self.celebration.shimmer_elapsed_ms / SHIMMER_DURATION_MS).clamp(0.0, 1.0);
        let eased = 1.0 - (1.0 - raw_t).powi(3);
        let w = (rect.right - rect.left).max(1.0);
        let h = (rect.bottom - rect.top).max(1.0);
        let band_w = w * 0.38;
        let start_x = rect.left - band_w + eased * (w + band_w * 2.0);
        let peak_alpha = if palette.is_light { 0.30 } else { 0.24 };

        let cyan = Rgba::rgb(0x06, 0xB6, 0xD4);
        let white = Rgba::rgb(0xFF, 0xFF, 0xFF);
        let violet = Rgba::rgb(0x8B, 0x5C, 0xF6);

        let stops = [
            D2D1_GRADIENT_STOP {
                position: 0.0,
                color: rgba_to_d2d(cyan, Some(0.0)),
            },
            D2D1_GRADIENT_STOP {
                position: 0.30,
                color: rgba_to_d2d(cyan, Some(peak_alpha * 0.85)),
            },
            D2D1_GRADIENT_STOP {
                position: 0.50,
                color: rgba_to_d2d(white, Some(peak_alpha)),
            },
            D2D1_GRADIENT_STOP {
                position: 0.72,
                color: rgba_to_d2d(violet, Some(peak_alpha * 0.85)),
            },
            D2D1_GRADIENT_STOP {
                position: 1.0,
                color: rgba_to_d2d(violet, Some(0.0)),
            },
        ];

        // ~24° diagonal sweep across the card
        let dy = h * 0.42;
        if let Some(grad) = create_linear_gradient(
            target,
            D2D_POINT_2F {
                x: start_x,
                y: rect.top,
            },
            D2D_POINT_2F {
                x: start_x + band_w,
                y: rect.top + dy,
            },
            &stops,
        ) {
            target.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect,
                    radiusX: palette.card_radius,
                    radiusY: palette.card_radius,
                },
                &grad,
            );
        }
    }

    /// Draws the 420ms cyan/accent-to-prism-violet border pulse around the celebrated card (ADR-035).
    unsafe fn draw_border_pulse(
        &self,
        target: &ID2D1HwndRenderTarget,
        rr: D2D1_ROUNDED_RECT,
        palette: &ThemePalette,
    ) {
        let p =
            (self.celebration.border_pulse_elapsed_ms / BORDER_PULSE_DURATION_MS).clamp(0.0, 1.0);
        let fade = 1.0 - p * p;
        if fade <= 0.01 {
            return;
        }
        let accent = palette.accent;
        let violet = Rgba::rgb(0x8B, 0x5C, 0xF6);
        let lerp_chan =
            |a: u8, b: u8| -> f32 { (f32::from(a) + (f32::from(b) - f32::from(a)) * p) / 255.0 };
        let r = lerp_chan(accent.r, violet.r);
        let g = lerp_chan(accent.g, violet.g);
        let b = lerp_chan(accent.b, violet.b);

        if let Ok(glow_brush) = create_solid_brush(
            target,
            &D2D1_COLOR_F {
                r,
                g,
                b,
                a: 0.30 * fade,
            },
        ) {
            target.DrawRoundedRectangle(&rr, &glow_brush, 3.5, None);
        }
        if let Ok(edge_brush) = create_solid_brush(
            target,
            &D2D1_COLOR_F {
                r,
                g,
                b,
                a: 0.92 * fade,
            },
        ) {
            target.DrawRoundedRectangle(&rr, &edge_brush, 2.0, None);
        }
    }

    /// Draws the Inside-Card Prism Glass Pill Stamp (`[Check] Copied` / `Pasted` / `Queued`)
    /// centered horizontally in the lower-center of the acted card (ADR-035).
    unsafe fn draw_card_pill_stamp(
        &self,
        target: &ID2D1HwndRenderTarget,
        card_rect: D2D_RECT_F,
        msg: &str,
        reduce_motion: bool,
        palette: &ThemePalette,
    ) {
        let t = self.celebration.stamp_t.value.clamp(0.0, 1.0);
        if t <= 0.01 {
            return;
        }

        let card_w = (card_rect.right - card_rect.left).max(40.0);
        let scale = if reduce_motion { 1.0 } else { 0.88 + 0.12 * t };
        let dy = if reduce_motion { 0.0 } else { 6.0 * (1.0 - t) };
        let max_pill_w = (card_w - 16.0).max(76.0);
        let pill_w = ((msg.chars().count() as f32) * 6.4 + 38.0).clamp(76.0, max_pill_w);
        let pill_h = 26.0;

        let cx = (card_rect.left + card_rect.right) * 0.5;
        let cy =
            (card_rect.bottom - 38.0 + dy).clamp(card_rect.top + 46.0, card_rect.bottom - 20.0);
        let half_w = pill_w * 0.5 * scale;
        let half_h = pill_h * 0.5 * scale;
        let rect = D2D_RECT_F {
            left: cx - half_w,
            top: cy - half_h,
            right: cx + half_w,
            bottom: cy + half_h,
        };
        let rr = D2D1_ROUNDED_RECT {
            rect,
            radiusX: half_h,
            radiusY: half_h,
        };

        // Subtle soft shadow underneath the frosted pill stamp
        let shadow_rr = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: rect.left,
                top: rect.top + 2.0,
                right: rect.right,
                bottom: rect.bottom + 2.0,
            },
            radiusX: half_h,
            radiusY: half_h,
        };
        if let Ok(shadow) = create_solid_brush(
            target,
            &D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: if palette.is_light { 0.14 * t } else { 0.34 * t },
            },
        ) {
            target.FillRoundedRectangle(&shadow_rr, &shadow);
        }

        let pill_bg = if palette.is_light {
            D2D1_COLOR_F {
                r: 0.98,
                g: 0.99,
                b: 1.0,
                a: 0.94 * t,
            }
        } else {
            D2D1_COLOR_F {
                r: 0.09,
                g: 0.11,
                b: 0.17,
                a: 0.92 * t,
            }
        };
        if let Ok(bg) = create_solid_brush(target, &pill_bg) {
            target.FillRoundedRectangle(&rr, &bg);
        }

        let rim_color = if palette.is_light {
            D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.14 * t,
            }
        } else {
            D2D1_COLOR_F {
                r: 1.0,
                g: 1.0,
                b: 1.0,
                a: 0.26 * t,
            }
        };
        if let Ok(rim) = create_solid_brush(target, &rim_color) {
            target.DrawRoundedRectangle(&rr, &rim, 1.0, None);
        }

        // Leading emerald #30D158 circular badge with progressive checkmark draw
        let badge_r = 7.5 * scale;
        let badge_cx = rect.left + 13.0 * scale;
        let badge_cy = cy;
        if let Ok(emerald) =
            create_solid_brush(target, &rgba_to_d2d(Rgba::rgb(0x30, 0xD1, 0x58), Some(t)))
        {
            target.FillEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F {
                        x: badge_cx,
                        y: badge_cy,
                    },
                    radiusX: badge_r,
                    radiusY: badge_r,
                },
                &emerald,
            );
        }
        if let Ok(white) = create_solid_brush(
            target,
            &D2D1_COLOR_F {
                r: 1.0,
                g: 1.0,
                b: 1.0,
                a: t,
            },
        ) {
            let check_half = 4.6 * scale;
            draw_checkmark_progress(
                &self.d2d_factory,
                target,
                D2D_RECT_F {
                    left: badge_cx - check_half,
                    top: badge_cy - check_half,
                    right: badge_cx + check_half,
                    bottom: badge_cy + check_half,
                },
                if reduce_motion {
                    1.0
                } else {
                    self.celebration.check_progress
                },
                &white,
                self.stroke_style.as_ref(),
            );
        }

        if let Ok(fg) = create_solid_brush(target, &rgba_to_d2d(palette.text_primary, Some(t))) {
            draw_text(
                target,
                msg,
                &self.font_stamp,
                D2D_RECT_F {
                    left: badge_cx + badge_r + 6.5 * scale,
                    top: rect.top + 5.5 * scale,
                    right: rect.right - 8.0 * scale,
                    bottom: rect.bottom,
                },
                &fg,
            );
        }
    }

    /// Draws the compact frosted chrome-bar feedback pill when `celebration.card_idx` is `None`
    /// (global actions such as Undo Delete, Pinboard Renamed, Queue Cleared) so zero bottom
    /// dock space is needed (ADR-034 / ADR-035).
    unsafe fn draw_chrome_feedback_pill(
        &self,
        target: &ID2D1HwndRenderTarget,
        right_x: f32,
        top: f32,
        height: f32,
        reduce_motion: bool,
        palette: &ThemePalette,
    ) -> f32 {
        let Some(ref msg) = self.celebration.stamp_text else {
            return right_x;
        };
        let t = self.celebration.stamp_t.value.clamp(0.0, 1.0);
        if t <= 0.01 {
            return right_x;
        }

        let max_w = (right_x - STRIP_PADDING_X - 72.0).clamp(80.0, 240.0);
        let pill_w = ((msg.chars().count() as f32) * 6.0 + 34.0).clamp(80.0, max_w);
        let scale = if reduce_motion { 1.0 } else { 0.94 + 0.06 * t };
        let scaled_w = pill_w * scale;
        let scaled_h = height * scale;
        let cy = top + height * 0.5;
        let rect = D2D_RECT_F {
            left: (right_x - scaled_w).max(STRIP_PADDING_X),
            top: cy - scaled_h * 0.5,
            right: right_x,
            bottom: cy + scaled_h * 0.5,
        };
        let radius = scaled_h * 0.5;
        let rr = D2D1_ROUNDED_RECT {
            rect,
            radiusX: radius,
            radiusY: radius,
        };

        let pill_bg = if palette.is_light {
            D2D1_COLOR_F {
                r: 0.98,
                g: 0.99,
                b: 1.0,
                a: 0.92 * t,
            }
        } else {
            D2D1_COLOR_F {
                r: 0.11,
                g: 0.14,
                b: 0.21,
                a: 0.90 * t,
            }
        };
        if let Ok(bg) = create_solid_brush(target, &pill_bg) {
            target.FillRoundedRectangle(&rr, &bg);
        }
        let rim_color = if palette.is_light {
            D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.12 * t,
            }
        } else {
            D2D1_COLOR_F {
                r: 1.0,
                g: 1.0,
                b: 1.0,
                a: 0.22 * t,
            }
        };
        if let Ok(rim) = create_solid_brush(target, &rim_color) {
            target.DrawRoundedRectangle(&rr, &rim, 1.0, None);
        }

        let badge_r = 6.5 * scale;
        let badge_cx = rect.left + 11.5 * scale;
        if let Ok(emerald) =
            create_solid_brush(target, &rgba_to_d2d(Rgba::rgb(0x30, 0xD1, 0x58), Some(t)))
        {
            target.FillEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F { x: badge_cx, y: cy },
                    radiusX: badge_r,
                    radiusY: badge_r,
                },
                &emerald,
            );
        }
        if let Ok(white) = create_solid_brush(
            target,
            &D2D1_COLOR_F {
                r: 1.0,
                g: 1.0,
                b: 1.0,
                a: t,
            },
        ) {
            let check_half = 4.0 * scale;
            draw_checkmark_progress(
                &self.d2d_factory,
                target,
                D2D_RECT_F {
                    left: badge_cx - check_half,
                    top: cy - check_half,
                    right: badge_cx + check_half,
                    bottom: cy + check_half,
                },
                if reduce_motion {
                    1.0
                } else {
                    self.celebration.check_progress
                },
                &white,
                self.stroke_style.as_ref(),
            );
        }

        if let Ok(fg) = create_solid_brush(target, &rgba_to_d2d(palette.text_primary, Some(t))) {
            draw_text(
                target,
                msg,
                &self.font_badge,
                D2D_RECT_F {
                    left: badge_cx + badge_r + 5.5 * scale,
                    top: rect.top + 4.5 * scale,
                    right: rect.right - 8.0 * scale,
                    bottom: rect.bottom,
                },
                &fg,
            );
        }

        rect.left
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
        &mut self,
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
        let Ok(card_bg) = create_solid_brush(target, &rgba_to_d2d(palette.card_bg, None)) else {
            return;
        };
        let Ok(border) = create_solid_brush(target, &rgba_to_d2d(palette.card_border, None)) else {
            return;
        };
        let Ok(accent) = create_solid_brush(target, &rgba_to_d2d(palette.accent, None)) else {
            return;
        };

        if controller.vault_session.is_locked() {
            let box_w = (width - STRIP_PADDING_X * 2.0).clamp(240.0, 520.0);
            let box_h = (bottom - top - 16.0).clamp(112.0, 148.0);
            let box_left = ((width - box_w) * 0.5).max(STRIP_PADDING_X);
            let box_top = top + ((bottom - top - box_h).max(8.0) * 0.5);
            let card_rect = D2D_RECT_F {
                left: box_left,
                top: box_top,
                right: box_left + box_w,
                bottom: box_top + box_h,
            };
            let card_rr = D2D1_ROUNDED_RECT {
                rect: card_rect,
                radiusX: palette.card_radius,
                radiusY: palette.card_radius,
            };
            target.FillRoundedRectangle(&card_rr, &card_bg);
            target.DrawRoundedRectangle(&card_rr, &border, 1.0, None);

            draw_icon(
                &self.d2d_factory,
                target,
                GlazeIcon::Lock,
                D2D_RECT_F {
                    left: card_rect.left + 16.0,
                    top: card_rect.top + 14.0,
                    right: card_rect.left + 34.0,
                    bottom: card_rect.top + 32.0,
                },
                &accent,
                self.stroke_style.as_ref(),
            );
            draw_text(
                target,
                "Encrypted Vault is Locked",
                &self.font_title,
                D2D_RECT_F {
                    left: card_rect.left + 42.0,
                    top: card_rect.top + 14.0,
                    right: card_rect.right - 16.0,
                    bottom: card_rect.top + 34.0,
                },
                &fg,
            );
            draw_text(
                target,
                "Enter Master Password or Recovery Passkey and press Enter (first unlock initializes Vault)",
                &self.font_badge,
                D2D_RECT_F {
                    left: card_rect.left + 16.0,
                    top: card_rect.top + 38.0,
                    right: card_rect.right - 16.0,
                    bottom: card_rect.top + 56.0,
                },
                &fg_sub,
            );

            let input_top = card_rect.top + 62.0;
            let input_bottom = (input_top + 32.0).min(card_rect.bottom - 14.0);
            let btn_w = 104.0;
            let input_outer = D2D_RECT_F {
                left: card_rect.left + 16.0,
                top: input_top,
                right: (card_rect.right - 16.0 - btn_w - 10.0).max(card_rect.left + 120.0),
                bottom: input_bottom,
            };
            let input_rr = D2D1_ROUNDED_RECT {
                rect: input_outer,
                radiusX: 8.0,
                radiusY: 8.0,
            };
            target.DrawRoundedRectangle(&input_rr, &accent, 1.2, None);
            self.vault_edit_rect = Some(D2D_RECT_F {
                left: input_outer.left + 8.0,
                top: input_outer.top + 6.0,
                right: input_outer.right - 8.0,
                bottom: input_outer.bottom - 5.0,
            });

            let btn_rect = D2D_RECT_F {
                left: input_outer.right + 10.0,
                top: input_top,
                right: card_rect.right - 16.0,
                bottom: input_bottom,
            };
            let btn_rr = D2D1_ROUNDED_RECT {
                rect: btn_rect,
                radiusX: 8.0,
                radiusY: 8.0,
            };
            target.FillRoundedRectangle(&btn_rr, &accent);
            draw_text(
                target,
                "Unlock Vault",
                &self.font_badge,
                D2D_RECT_F {
                    left: btn_rect.left + 14.0,
                    top: btn_rect.top + 8.0,
                    right: btn_rect.right - 6.0,
                    bottom: btn_rect.bottom - 4.0,
                },
                &fg,
            );
            self.chrome_hits.push(HitRect {
                rect: btn_rect,
                target: ChromeAction::UnlockVault,
            });
            return;
        }

        // Unlocked Vault header strip: Reveal/Mask toggle + Lock Vault button
        let header_h = 30.0;
        let lock_btn = D2D_RECT_F {
            left: (width - STRIP_PADDING_X - 88.0).max(STRIP_PADDING_X + 120.0),
            top: top + 2.0,
            right: width - STRIP_PADDING_X,
            bottom: top + 26.0,
        };
        let reveal_btn = D2D_RECT_F {
            left: (lock_btn.left - 102.0).max(STRIP_PADDING_X + 60.0),
            top: top + 2.0,
            right: lock_btn.left - 8.0,
            bottom: top + 26.0,
        };
        for (btn_rect, label, action) in [
            (
                reveal_btn,
                if controller.vault_reveal_all {
                    "Mask All"
                } else {
                    "Reveal All"
                },
                ChromeAction::ToggleVaultRevealAll,
            ),
            (lock_btn, "Lock Vault", ChromeAction::LockVault),
        ] {
            let rr = D2D1_ROUNDED_RECT {
                rect: btn_rect,
                radiusX: 7.0,
                radiusY: 7.0,
            };
            target.FillRoundedRectangle(&rr, &card_bg);
            target.DrawRoundedRectangle(&rr, &border, 1.0, None);
            draw_text(
                target,
                label,
                &self.font_badge,
                D2D_RECT_F {
                    left: btn_rect.left + 10.0,
                    top: btn_rect.top + 4.0,
                    right: btn_rect.right - 6.0,
                    bottom: btn_rect.bottom - 2.0,
                },
                &fg,
            );
            self.chrome_hits.push(HitRect {
                rect: btn_rect,
                target: action,
            });
        }
        draw_text(
            target,
            "Vault Unlocked — Click an item to copy (auto-clears in 20s) · Ctrl+Shift+L to lock",
            &self.font_badge,
            D2D_RECT_F {
                left: STRIP_PADDING_X,
                top: top + 6.0,
                right: reveal_btn.left - 8.0,
                bottom: top + header_h,
            },
            &fg_sub,
        );

        let mut y = top + header_h + 6.0;
        if controller.vault_items.is_empty() {
            draw_text(
                target,
                "Vault unlocked. Save secrets via card menu -> Save to Vault or Ctrl+S on Secret Guard.",
                &self.font_body,
                D2D_RECT_F {
                    left: STRIP_PADDING_X,
                    top: y + 8.0,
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
            let row_rect = D2D_RECT_F {
                left: STRIP_PADDING_X,
                top: y,
                right: width - STRIP_PADDING_X,
                bottom: y + 34.0,
            };
            let row_rr = D2D1_ROUNDED_RECT {
                rect: row_rect,
                radiusX: 8.0,
                radiusY: 8.0,
            };
            target.FillRoundedRectangle(&row_rr, &card_bg);
            if idx == controller.selected_index {
                target.DrawRoundedRectangle(&row_rr, &accent, 1.2, None);
            } else {
                target.DrawRoundedRectangle(&row_rr, &border, 1.0, None);
            }

            let eye_rect = D2D_RECT_F {
                left: row_rect.right - 34.0,
                top: row_rect.top + 5.0,
                right: row_rect.right - 6.0,
                bottom: row_rect.bottom - 5.0,
            };
            let revealed = controller.is_vault_item_revealed(&item.id);
            let preview_str = if revealed {
                controller
                    .cached_vault_preview(&item.id)
                    .unwrap_or("(click to copy)")
            } else {
                "••••••••••••"
            };
            let line = format!("[{}] {} — {preview_str}", item.kind, item.label);
            draw_text(
                target,
                &line,
                &self.font_body,
                D2D_RECT_F {
                    left: row_rect.left + 12.0,
                    top: row_rect.top + 8.0,
                    right: eye_rect.left - 8.0,
                    bottom: row_rect.bottom - 4.0,
                },
                &fg,
            );
            draw_icon(
                &self.d2d_factory,
                target,
                GlazeIcon::Eye,
                D2D_RECT_F {
                    left: eye_rect.left + 6.0,
                    top: eye_rect.top + 4.0,
                    right: eye_rect.right - 6.0,
                    bottom: eye_rect.bottom - 4.0,
                },
                if revealed { &accent } else { &fg_sub },
                self.stroke_style.as_ref(),
            );

            self.chrome_hits.push(HitRect {
                rect: D2D_RECT_F {
                    left: row_rect.left,
                    top: row_rect.top,
                    right: eye_rect.left,
                    bottom: row_rect.bottom,
                },
                target: ChromeAction::CopyVaultItem(idx),
            });
            self.chrome_hits.push(HitRect {
                rect: eye_rect,
                target: ChromeAction::ToggleVaultItemReveal(item.id.clone()),
            });
            y += 40.0;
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

    unsafe fn draw_detail_inspector_overlay(
        &mut self,
        target: &ID2D1HwndRenderTarget,
        width: f32,
        height: f32,
        stored: &StoredClip,
        controller: &AppController,
        palette: &ThemePalette,
    ) {
        if let Ok(scrim) = create_solid_brush(
            target,
            &D2D1_COLOR_F {
                r: 0.04,
                g: 0.05,
                b: 0.08,
                a: 0.80,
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
            left: 24.0,
            top: 18.0,
            right: (width - 24.0).max(160.0),
            bottom: (height - 18.0).max(120.0),
        };
        let rr = D2D1_ROUNDED_RECT {
            rect: modal,
            radiusX: palette.card_radius,
            radiusY: palette.card_radius,
        };
        if let Ok(bg) = create_solid_brush(target, &rgba_to_d2d(palette.panel_bg, Some(0.97))) {
            target.FillRoundedRectangle(&rr, &bg);
        }
        if let Ok(border) = create_solid_brush(target, &rgba_to_d2d(palette.accent, Some(0.75))) {
            target.DrawRoundedRectangle(&rr, &border, 1.5, None);
        }

        let Ok(fg) = create_solid_brush(target, &rgba_to_d2d(palette.text_primary, None)) else {
            return;
        };
        let Ok(fg_sec) = create_solid_brush(target, &rgba_to_d2d(palette.text_secondary, None))
        else {
            return;
        };

        let kind_accent = AppController::card_accent(stored.clip.kind);
        if let Ok(accent_brush) = create_solid_brush(target, &rgba_to_d2d(kind_accent, Some(1.0))) {
            draw_icon(
                &self.d2d_factory,
                target,
                icon_for_clip_kind(stored.clip.kind),
                D2D_RECT_F {
                    left: modal.left + 14.0,
                    top: modal.top + 11.0,
                    right: modal.left + 30.0,
                    bottom: modal.top + 27.0,
                },
                &accent_brush,
                self.stroke_style.as_ref(),
            );
        }

        let title = stored
            .title
            .as_deref()
            .or(stored.link_title.as_deref())
            .unwrap_or("Clip Inspector");
        draw_text(
            target,
            &format!("{title} — Detail Inspector (Esc to close)"),
            &self.font_title,
            D2D_RECT_F {
                left: modal.left + 36.0,
                top: modal.top + 10.0,
                right: modal.right - 38.0,
                bottom: modal.top + 30.0,
            },
            &fg,
        );

        let close_rect = D2D_RECT_F {
            left: modal.right - 30.0,
            top: modal.top + 8.0,
            right: modal.right - 10.0,
            bottom: modal.top + 28.0,
        };
        draw_close_x(
            &self.d2d_factory,
            target,
            D2D_RECT_F {
                left: close_rect.left + 4.0,
                top: close_rect.top + 4.0,
                right: close_rect.right - 4.0,
                bottom: close_rect.bottom - 4.0,
            },
            &fg_sec,
            self.stroke_style.as_ref(),
        );
        self.chrome_hits.push(HitRect {
            rect: close_rect,
            target: ChromeAction::CloseDetail,
        });

        let now_ms = AppController::now_ms();
        let source_app = stored.clip.source_app.as_deref().unwrap_or("Unknown App");
        let size_str = format_byte_size(stored.clip.byte_size);
        let rel = format_relative_time(stored.clip.created_at_ms, now_ms);
        let body = stored
            .clip
            .text_content
            .as_deref()
            .unwrap_or(&stored.clip.preview);
        let chars = body.chars().count();
        let words = body.split_whitespace().count();
        let lines = body.lines().count().max(1);
        let q_tag = controller
            .queue_position(&stored.clip.id)
            .map(|p| format!(" · Queue Q{p}"))
            .unwrap_or_default();
        let meta_line = format!(
            "{} · {} · {} · {} · {} chars · {} words · {} lines{q_tag}",
            card_header_label(stored),
            source_app,
            size_str,
            rel,
            chars,
            words,
            lines
        );
        draw_text(
            target,
            &meta_line,
            &self.font_badge,
            D2D_RECT_F {
                left: modal.left + 14.0,
                top: modal.top + 34.0,
                right: modal.right - 14.0,
                bottom: modal.top + 52.0,
            },
            &fg_sec,
        );

        let body_top = modal.top + 56.0;
        let display_body = if let Some(ref desc) = stored.link_description {
            format!("{desc}\n\n{body}")
        } else {
            body.to_string()
        };
        draw_text(
            target,
            &display_body,
            if stored.clip.kind == ClipKind::Code {
                &self.font_mono
            } else {
                &self.font_body
            },
            D2D_RECT_F {
                left: modal.left + 14.0,
                top: body_top,
                right: modal.right - 14.0,
                bottom: modal.bottom - 12.0,
            },
            &fg,
        );
    }

    unsafe fn draw_inline_edit_overlay(
        &mut self,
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
                a: 0.80,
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
            left: 24.0,
            top: 18.0,
            right: (width - 24.0).max(200.0),
            bottom: (height - 18.0).max(130.0),
        };
        let rr = D2D1_ROUNDED_RECT {
            rect: modal,
            radiusX: palette.card_radius,
            radiusY: palette.card_radius,
        };
        if let Ok(bg) = create_solid_brush(target, &rgba_to_d2d(palette.panel_bg, Some(0.97))) {
            target.FillRoundedRectangle(&rr, &bg);
        }
        if let Ok(border) = create_solid_brush(target, &rgba_to_d2d(palette.accent, Some(0.85))) {
            target.DrawRoundedRectangle(&rr, &border, 1.5, None);
        }

        let Ok(fg) = create_solid_brush(target, &rgba_to_d2d(palette.text_primary, None)) else {
            return;
        };
        let Ok(accent_bg) = create_solid_brush(target, &rgba_to_d2d(palette.accent, Some(0.95)))
        else {
            return;
        };
        let Ok(white_fg) = create_solid_brush(
            target,
            &D2D1_COLOR_F {
                r: 1.0,
                g: 1.0,
                b: 1.0,
                a: 1.0,
            },
        ) else {
            return;
        };

        draw_icon(
            &self.d2d_factory,
            target,
            GlazeIcon::Edit,
            D2D_RECT_F {
                left: modal.left + 14.0,
                top: modal.top + 11.0,
                right: modal.left + 29.0,
                bottom: modal.top + 26.0,
            },
            &fg,
            self.stroke_style.as_ref(),
        );
        draw_text(
            target,
            &format!(
                "Edit {} — Ctrl+Enter to Save · Esc to Cancel",
                card_header_label(stored)
            ),
            &self.font_title,
            D2D_RECT_F {
                left: modal.left + 35.0,
                top: modal.top + 10.0,
                right: modal.right - 166.0,
                bottom: modal.top + 30.0,
            },
            &fg,
        );

        let save_rect = D2D_RECT_F {
            left: modal.right - 76.0,
            top: modal.top + 8.0,
            right: modal.right - 12.0,
            bottom: modal.top + 30.0,
        };
        target.FillRoundedRectangle(
            &D2D1_ROUNDED_RECT {
                rect: save_rect,
                radiusX: 6.0,
                radiusY: 6.0,
            },
            &accent_bg,
        );
        draw_text(
            target,
            "Save",
            &self.font_badge,
            D2D_RECT_F {
                left: save_rect.left + 18.0,
                top: save_rect.top + 4.0,
                right: save_rect.right - 4.0,
                bottom: save_rect.bottom,
            },
            &white_fg,
        );
        self.chrome_hits.push(HitRect {
            rect: save_rect,
            target: ChromeAction::SaveInlineEdit,
        });

        let cancel_rect = D2D_RECT_F {
            left: save_rect.left - 70.0,
            top: modal.top + 8.0,
            right: save_rect.left - 8.0,
            bottom: modal.top + 30.0,
        };
        if let Ok(border) = create_solid_brush(target, &rgba_to_d2d(palette.card_border, None)) {
            target.DrawRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: cancel_rect,
                    radiusX: 6.0,
                    radiusY: 6.0,
                },
                &border,
                1.0,
                None,
            );
        }
        draw_text(
            target,
            "Cancel",
            &self.font_badge,
            D2D_RECT_F {
                left: cancel_rect.left + 12.0,
                top: cancel_rect.top + 4.0,
                right: cancel_rect.right - 4.0,
                bottom: cancel_rect.bottom,
            },
            &fg,
        );
        self.chrome_hits.push(HitRect {
            rect: cancel_rect,
            target: ChromeAction::CancelInlineEdit,
        });

        let edit_frame = D2D_RECT_F {
            left: modal.left + 12.0,
            top: modal.top + 38.0,
            right: modal.right - 12.0,
            bottom: modal.bottom - 12.0,
        };
        if let Ok(border) = create_solid_brush(target, &rgba_to_d2d(palette.card_border, None)) {
            target.DrawRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: edit_frame,
                    radiusX: 7.0,
                    radiusY: 7.0,
                },
                &border,
                1.0,
                None,
            );
        }
        self.overlay_edit_rect = Some(D2D_RECT_F {
            left: edit_frame.left + 4.0,
            top: edit_frame.top + 4.0,
            right: edit_frame.right - 4.0,
            bottom: edit_frame.bottom - 4.0,
        });
    }

    unsafe fn draw_pinboard_rename_overlay(
        &mut self,
        target: &ID2D1HwndRenderTarget,
        width: f32,
        height: f32,
        current_name: &str,
        palette: &ThemePalette,
    ) {
        if let Ok(scrim) = create_solid_brush(
            target,
            &D2D1_COLOR_F {
                r: 0.04,
                g: 0.05,
                b: 0.08,
                a: 0.72,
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

        let box_w = 340.0_f32.min((width - 36.0).max(220.0));
        let box_h = 96.0;
        let modal = D2D_RECT_F {
            left: (width - box_w) * 0.5,
            top: ((height - box_h) * 0.5).max(18.0),
            right: (width + box_w) * 0.5,
            bottom: ((height + box_h) * 0.5).max(114.0),
        };
        let rr = D2D1_ROUNDED_RECT {
            rect: modal,
            radiusX: palette.card_radius,
            radiusY: palette.card_radius,
        };
        if let Ok(bg) = create_solid_brush(target, &rgba_to_d2d(palette.panel_bg, Some(0.98))) {
            target.FillRoundedRectangle(&rr, &bg);
        }
        if let Ok(border) = create_solid_brush(target, &rgba_to_d2d(palette.accent, Some(0.85))) {
            target.DrawRoundedRectangle(&rr, &border, 1.5, None);
        }

        let Ok(fg) = create_solid_brush(target, &rgba_to_d2d(palette.text_primary, None)) else {
            return;
        };
        let Ok(accent_bg) = create_solid_brush(target, &rgba_to_d2d(palette.accent, Some(0.95)))
        else {
            return;
        };
        let Ok(white_fg) = create_solid_brush(
            target,
            &D2D1_COLOR_F {
                r: 1.0,
                g: 1.0,
                b: 1.0,
                a: 1.0,
            },
        ) else {
            return;
        };

        draw_text(
            target,
            &format!("Rename Pinboard \"{current_name}\""),
            &self.font_title,
            D2D_RECT_F {
                left: modal.left + 14.0,
                top: modal.top + 10.0,
                right: modal.right - 14.0,
                bottom: modal.top + 30.0,
            },
            &fg,
        );

        let input_rect = D2D_RECT_F {
            left: modal.left + 14.0,
            top: modal.top + 36.0,
            right: modal.right - 14.0,
            bottom: modal.top + 62.0,
        };
        if let Ok(border) = create_solid_brush(target, &rgba_to_d2d(palette.card_border, None)) {
            target.DrawRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: input_rect,
                    radiusX: 6.0,
                    radiusY: 6.0,
                },
                &border,
                1.0,
                None,
            );
        }
        self.overlay_edit_rect = Some(D2D_RECT_F {
            left: input_rect.left + 4.0,
            top: input_rect.top + 3.0,
            right: input_rect.right - 4.0,
            bottom: input_rect.bottom - 3.0,
        });

        let save_rect = D2D_RECT_F {
            left: modal.right - 74.0,
            top: modal.bottom - 28.0,
            right: modal.right - 14.0,
            bottom: modal.bottom - 8.0,
        };
        target.FillRoundedRectangle(
            &D2D1_ROUNDED_RECT {
                rect: save_rect,
                radiusX: 5.0,
                radiusY: 5.0,
            },
            &accent_bg,
        );
        draw_text(
            target,
            "Rename",
            &self.font_badge,
            D2D_RECT_F {
                left: save_rect.left + 9.0,
                top: save_rect.top + 3.0,
                right: save_rect.right - 2.0,
                bottom: save_rect.bottom,
            },
            &white_fg,
        );
        self.chrome_hits.push(HitRect {
            rect: save_rect,
            target: ChromeAction::SavePinboardRename,
        });

        let cancel_rect = D2D_RECT_F {
            left: save_rect.left - 66.0,
            top: modal.bottom - 28.0,
            right: save_rect.left - 8.0,
            bottom: modal.bottom - 8.0,
        };
        draw_text(
            target,
            "Cancel",
            &self.font_badge,
            D2D_RECT_F {
                left: cancel_rect.left + 10.0,
                top: cancel_rect.top + 3.0,
                right: cancel_rect.right - 2.0,
                bottom: cancel_rect.bottom,
            },
            &fg,
        );
        self.chrome_hits.push(HitRect {
            rect: cancel_rect,
            target: ChromeAction::CancelPinboardRename,
        });
    }

    unsafe fn draw_quick_look_overlay(
        &mut self,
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
            let content_rect = D2D_RECT_F {
                left: modal.left + 14.0,
                top: modal.top + 38.0,
                right: modal.right - 14.0,
                bottom: modal.bottom - 12.0,
            };
            let ql_bmp = if stored.clip.kind == ClipKind::Image {
                stored
                    .blob_path
                    .as_deref()
                    .and_then(|p| self.get_or_load_bitmap(target, p))
                    .or_else(|| {
                        stored
                            .thumb_path
                            .as_deref()
                            .and_then(|p| self.get_or_load_bitmap(target, p))
                    })
            } else {
                None
            };
            if let Some(bmp) = ql_bmp {
                let sz = bmp.GetSize();
                let fit = compute_aspect_fit_rect(content_rect, sz.width, sz.height);
                target.DrawBitmap(
                    &bmp,
                    Some(&fit),
                    1.0,
                    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                    None,
                );
            } else {
                draw_text(target, body, &self.font_mono, content_rect, &fg);
            }
        }
    }
}

/// Decodes a local PNG, JPEG, WebP, GIF, or ICO image into premultiplied 32-bit BGRA pixels
/// (`DXGI_FORMAT_B8G8R8A8_UNORM`, `D2D1_ALPHA_MODE_PREMULTIPLIED`) via WIC with a pure-Rust
/// `png` fallback for PNG files.
unsafe fn decode_image_file_pbgra(
    wic: Option<&IWICImagingFactory>,
    path: &str,
) -> Option<(u32, u32, Vec<u8>)> {
    if !Path::new(path).is_file() {
        return None;
    }
    if let Some(factory) = wic {
        if let Some(decoded) = decode_via_wic(factory, path) {
            return Some(decoded);
        }
    }
    decode_png_pbgra(path)
}

unsafe fn decode_via_wic(factory: &IWICImagingFactory, path: &str) -> Option<(u32, u32, Vec<u8>)> {
    let wide = HSTRING::from(path);
    let decoder = factory
        .CreateDecoderFromFilename(&wide, None, GENERIC_READ, WICDecodeMetadataCacheOnLoad)
        .ok()?;
    let frame = decoder.GetFrame(0).ok()?;
    let converter = factory.CreateFormatConverter().ok()?;
    converter
        .Initialize(
            &frame,
            &GUID_WICPixelFormat32bppPBGRA,
            WICBitmapDitherTypeNone,
            None,
            0.0,
            WICBitmapPaletteTypeMedianCut,
        )
        .ok()?;
    let mut width = 0u32;
    let mut height = 0u32;
    converter.GetSize(&mut width, &mut height).ok()?;
    if width == 0 || height == 0 || width > 8192 || height > 8192 {
        return None;
    }
    let stride = width.checked_mul(4)?;
    let buf_len = (stride as usize).checked_mul(height as usize)?;
    let mut pixels = vec![0u8; buf_len];
    let copy_res = converter.CopyPixels(std::ptr::null(), stride, &mut pixels);
    copy_res.ok()?;
    Some((width, height, pixels))
}

fn decode_png_pbgra(path: &str) -> Option<(u32, u32, Vec<u8>)> {
    let raw_bytes = std::fs::read(path).ok()?;
    let mut decoder = png::Decoder::new(Cursor::new(raw_bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let buf_size = reader.output_buffer_size();
    if buf_size == 0 || buf_size > 64 * 1024 * 1024 {
        return None;
    }
    let mut raw = vec![0u8; buf_size];
    let info = reader.next_frame(&mut raw).ok()?;
    let w = info.width;
    let h = info.height;
    let src = &raw[..info.buffer_size()];
    let pixel_count = (w as usize).checked_mul(h as usize)?;
    let mut out = Vec::with_capacity(pixel_count.checked_mul(4)?);

    match info.color_type {
        png::ColorType::Rgba => {
            for px in src.as_chunks::<4>().0 {
                let a = u16::from(px[3]);
                let b = ((u16::from(px[2]) * a + 127) / 255) as u8;
                let g = ((u16::from(px[1]) * a + 127) / 255) as u8;
                let r = ((u16::from(px[0]) * a + 127) / 255) as u8;
                out.extend_from_slice(&[b, g, r, px[3]]);
            }
        }
        png::ColorType::Rgb => {
            for px in src.as_chunks::<3>().0 {
                out.extend_from_slice(&[px[2], px[1], px[0], 255]);
            }
        }
        png::ColorType::GrayscaleAlpha => {
            for px in src.as_chunks::<2>().0 {
                let a = u16::from(px[1]);
                let v = ((u16::from(px[0]) * a + 127) / 255) as u8;
                out.extend_from_slice(&[v, v, v, px[1]]);
            }
        }
        png::ColorType::Grayscale => {
            for &g in src {
                out.extend_from_slice(&[g, g, g, 255]);
            }
        }
        _ => return None,
    }
    Some((w, h, out))
}

/// Computes the exact centered aspect-fit rectangle inside `bounds` for an image with natural
/// dimensions `(img_w, img_h)` so wide screenshots and tall portraits are never stretched (ADR-032).
pub(crate) fn compute_aspect_fit_rect(bounds: D2D_RECT_F, img_w: f32, img_h: f32) -> D2D_RECT_F {
    let bw = (bounds.right - bounds.left).max(1.0);
    let bh = (bounds.bottom - bounds.top).max(1.0);
    if !img_w.is_finite() || !img_h.is_finite() || img_w <= 0.0 || img_h <= 0.0 {
        return bounds;
    }
    let img_aspect = img_w / img_h;
    let box_aspect = bw / bh;
    let (fit_w, fit_h) = if img_aspect > box_aspect {
        (bw, (bw / img_aspect).max(1.0))
    } else {
        ((bh * img_aspect).max(1.0), bh)
    };
    let dx = (bw - fit_w) * 0.5;
    let dy = (bh - fit_h) * 0.5;
    D2D_RECT_F {
        left: bounds.left + dx,
        top: bounds.top + dy,
        right: bounds.left + dx + fit_w,
        bottom: bounds.top + dy + fit_h,
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct RawMatrix3x2 {
    m11: f32,
    m12: f32,
    m21: f32,
    m22: f32,
    m31: f32,
    m32: f32,
}

fn identity_matrix() -> RawMatrix3x2 {
    RawMatrix3x2 {
        m11: 1.0,
        m12: 0.0,
        m21: 0.0,
        m22: 1.0,
        m31: 0.0,
        m32: 0.0,
    }
}

fn scale_around_matrix(scale: f32, cx: f32, cy: f32) -> RawMatrix3x2 {
    RawMatrix3x2 {
        m11: scale,
        m12: 0.0,
        m21: 0.0,
        m22: scale,
        m31: cx * (1.0 - scale),
        m32: cy * (1.0 - scale),
    }
}

unsafe fn set_render_transform(target: &ID2D1HwndRenderTarget, matrix: &RawMatrix3x2) {
    type SetTransformFn = unsafe extern "system" fn(*mut c_void, *const RawMatrix3x2);

    let raw = target.as_raw();
    let vtbl = *(raw as *const *const usize);
    // ID2D1RenderTarget::SetTransform is COM vtable slot 30.
    let func: SetTransformFn = std::mem::transmute(*vtbl.add(30));
    func(raw, matrix);
}

unsafe fn create_linear_gradient(
    target: &ID2D1HwndRenderTarget,
    start: D2D_POINT_2F,
    end: D2D_POINT_2F,
    stops: &[D2D1_GRADIENT_STOP],
) -> Option<ID2D1LinearGradientBrush> {
    type CreateLinearGradientBrushFn = unsafe extern "system" fn(
        *mut c_void,
        *const D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES,
        *const c_void,
        *mut c_void,
        *mut *mut c_void,
    ) -> HRESULT;

    let collection = target
        .CreateGradientStopCollection(stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)
        .ok()?;
    let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
        startPoint: start,
        endPoint: end,
    };

    let raw = target.as_raw();
    let vtbl = *(raw as *const *const usize);
    // ID2D1RenderTarget::CreateLinearGradientBrush is COM vtable slot 10.
    let func: CreateLinearGradientBrushFn = std::mem::transmute(*vtbl.add(10));
    let mut out: *mut c_void = std::ptr::null_mut();
    let hr = func(raw, &props, std::ptr::null(), collection.as_raw(), &mut out);
    hr.ok().ok()?;
    Some(ID2D1LinearGradientBrush::from_raw(out))
}

fn icon_for_clip_kind(kind: ClipKind) -> GlazeIcon {
    match kind {
        ClipKind::Text => GlazeIcon::PlainText,
        ClipKind::Code => GlazeIcon::Code,
        ClipKind::Image => GlazeIcon::Image,
        ClipKind::Link => GlazeIcon::Link,
        ClipKind::File => GlazeIcon::File,
        ClipKind::Color => GlazeIcon::Palette,
    }
}

pub(crate) fn parse_hex_rgba(hex: &str) -> Option<Rgba> {
    let trimmed = hex.trim().strip_prefix('#').unwrap_or(hex.trim());
    if trimmed.len() != 6 {
        return None;
    }
    let r = u8::from_str_radix(&trimmed[0..2], 16).ok()?;
    let g = u8::from_str_radix(&trimmed[2..4], 16).ok()?;
    let b = u8::from_str_radix(&trimmed[4..6], 16).ok()?;
    Some(Rgba::rgb(r, g, b))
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
    // Lock D2D target DPI to 96.0 so 1 DIP == 1 Win32 client pixel, keeping Direct2D drawing,
    // child EDIT controls, and WM_MOUSEMOVE/WM_LBUTTONUP hit-testing 1:1 aligned on 125%-200% displays.
    let rt_props = RawD2D1RenderTargetProperties {
        dpi_x: 96.0,
        dpi_y: 96.0,
        ..RawD2D1RenderTargetProperties::default()
    };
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
