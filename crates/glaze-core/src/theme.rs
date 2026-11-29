//! Theme presets, layout geometry enums, resolved color palettes, settings surfaces,
//! and display formatting helpers.

use serde::{Deserialize, Serialize};

use crate::model::Rgba;

/// Built-in visual theme presets for GlazeClip.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GlazeTheme {
    /// Oyenza Liquid Glass — frosted glass docked flush to the screen edge with directional rounding.
    #[default]
    #[serde(alias = "glass")]
    LiquidGlaze,
    /// Oyenza Pill — frosted glass floating 12pt off the screen edge with all 4 corners rounded.
    Pill,
    ObsidianCeramic,
    AlabasterStudio,
    TokyoDusk,
}

impl GlazeTheme {
    /// Alias constant for [`Self::LiquidGlaze`] ("Glass").
    pub const GLASS: Self = Self::LiquidGlaze;

    /// All available theme presets in display order.
    pub const fn all() -> &'static [Self] {
        &[
            Self::LiquidGlaze,
            Self::Pill,
            Self::ObsidianCeramic,
            Self::AlabasterStudio,
            Self::TokyoDusk,
        ]
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::LiquidGlaze => "liquid_glaze",
            Self::Pill => "pill",
            Self::ObsidianCeramic => "obsidian_ceramic",
            Self::AlabasterStudio => "alabaster_studio",
            Self::TokyoDusk => "tokyo_dusk",
        }
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            Self::LiquidGlaze => "Glass",
            Self::Pill => "Pill",
            Self::ObsidianCeramic => "Obsidian Ceramic",
            Self::AlabasterStudio => "Alabaster Studio",
            Self::TokyoDusk => "Tokyo Dusk",
        }
    }

    /// Short description shown below the theme title in Settings → Appearance.
    pub const fn subtitle(self) -> &'static str {
        match self {
            Self::LiquidGlaze => "Frosted glass flush to the screen edge",
            Self::Pill => "Floats just off the edge with rounded corners",
            Self::ObsidianCeramic => "Matte dark ceramic with crisp hairlines",
            Self::AlabasterStudio => "Warm studio paper with high contrast",
            Self::TokyoDusk => "Translucent twilight indigo vibrancy",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "glass" | "liquid_glaze" | "liquid-glaze" | "liquid glaze" => Some(Self::LiquidGlaze),
            "pill" => Some(Self::Pill),
            "obsidian_ceramic" | "obsidian-ceramic" | "obsidian ceramic" => {
                Some(Self::ObsidianCeramic)
            }
            "alabaster_studio" | "alabaster-studio" | "alabaster studio" => {
                Some(Self::AlabasterStudio)
            }
            "tokyo_dusk" | "tokyo-dusk" | "tokyo dusk" => Some(Self::TokyoDusk),
            _ => None,
        }
    }

    /// Whether this theme uses native OS vibrancy/backdrop blur when transparency is enabled.
    pub const fn uses_native_vibrancy(self) -> bool {
        matches!(self, Self::LiquidGlaze | Self::Pill | Self::TokyoDusk)
    }

    /// Whether this theme defaults to a light surface appearance.
    pub const fn is_light_by_default(self) -> bool {
        matches!(self, Self::AlabasterStudio)
    }
}

/// Color polarity preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ColorMode {
    #[default]
    System,
    Dark,
    Light,
}

impl ColorMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Dark => "dark",
            Self::Light => "light",
        }
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            Self::System => "System",
            Self::Dark => "Dark",
            Self::Light => "Light",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "system" => Some(Self::System),
            "dark" => Some(Self::Dark),
            "light" => Some(Self::Light),
            _ => None,
        }
    }
}

/// Curated accent color presets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccentPreset {
    #[default]
    Cyan,
    Indigo,
    Violet,
    Amber,
    Emerald,
    Rose,
    Coral,
}

impl AccentPreset {
    /// All available accent presets in display order.
    pub const fn all() -> &'static [Self] {
        &[
            Self::Cyan,
            Self::Indigo,
            Self::Violet,
            Self::Amber,
            Self::Emerald,
            Self::Rose,
            Self::Coral,
        ]
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Cyan => "cyan",
            Self::Indigo => "indigo",
            Self::Violet => "violet",
            Self::Amber => "amber",
            Self::Emerald => "emerald",
            Self::Rose => "rose",
            Self::Coral => "coral",
        }
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Cyan => "Cyan",
            Self::Indigo => "Indigo",
            Self::Violet => "Violet",
            Self::Amber => "Amber",
            Self::Emerald => "Emerald",
            Self::Rose => "Rose",
            Self::Coral => "Coral",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "cyan" => Some(Self::Cyan),
            "indigo" => Some(Self::Indigo),
            "violet" => Some(Self::Violet),
            "amber" => Some(Self::Amber),
            "emerald" => Some(Self::Emerald),
            "rose" => Some(Self::Rose),
            "coral" => Some(Self::Coral),
            _ => None,
        }
    }

    /// Returns the opaque RGBA color for this accent preset.
    pub const fn rgba(self) -> Rgba {
        match self {
            Self::Cyan => Rgba::rgb(6, 182, 212),
            Self::Indigo => Rgba::rgb(99, 102, 241),
            Self::Violet => Rgba::rgb(139, 92, 246),
            Self::Amber => Rgba::rgb(245, 158, 11),
            Self::Emerald => Rgba::rgb(16, 185, 129),
            Self::Rose => Rgba::rgb(244, 63, 94),
            Self::Coral => Rgba::rgb(251, 113, 133),
        }
    }
}

/// Per-corner rounding mask for the GlazeClip panel frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct CornerMask {
    pub top_left: bool,
    pub top_right: bool,
    pub bottom_left: bool,
    pub bottom_right: bool,
}

impl CornerMask {
    /// All four corners rounded (used by [`GlazeTheme::Pill`] and [`PanelFrameMode::FloatingDeck`]).
    pub const fn all() -> Self {
        Self {
            top_left: true,
            top_right: true,
            bottom_left: true,
            bottom_right: true,
        }
    }

    /// No corners rounded.
    pub const fn none() -> Self {
        Self {
            top_left: false,
            top_right: false,
            bottom_left: false,
            bottom_right: false,
        }
    }
}

/// Screen edge where the GlazeClip panel anchors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PanelEdge {
    #[default]
    Bottom,
    Top,
    Left,
    Right,
}

impl PanelEdge {
    /// All panel edges in clockwise order starting from `Bottom`.
    pub const fn all() -> &'static [Self] {
        &[Self::Bottom, Self::Left, Self::Top, Self::Right]
    }

    /// Returns `true` for `Bottom` and `Top` (horizontal shelf layout).
    pub const fn is_horizontal(self) -> bool {
        matches!(self, Self::Bottom | Self::Top)
    }

    /// Cycles to the next edge clockwise: `Bottom -> Left -> Top -> Right -> Bottom`.
    pub const fn next(self) -> Self {
        match self {
            Self::Bottom => Self::Left,
            Self::Left => Self::Top,
            Self::Top => Self::Right,
            Self::Right => Self::Bottom,
        }
    }

    /// Returns which corners should be rounded when docked flush to this screen edge.
    /// Only the two inner corners facing the screen are rounded; monitor-edge corners stay square.
    pub const fn docked_corners(self) -> CornerMask {
        match self {
            Self::Bottom => CornerMask {
                top_left: true,
                top_right: true,
                bottom_left: false,
                bottom_right: false,
            },
            Self::Top => CornerMask {
                top_left: false,
                top_right: false,
                bottom_left: true,
                bottom_right: true,
            },
            Self::Left => CornerMask {
                top_left: false,
                top_right: true,
                bottom_left: false,
                bottom_right: true,
            },
            Self::Right => CornerMask {
                top_left: true,
                top_right: false,
                bottom_left: true,
                bottom_right: false,
            },
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Bottom => "bottom",
            Self::Top => "top",
            Self::Left => "left",
            Self::Right => "right",
        }
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Bottom => "Bottom",
            Self::Top => "Top",
            Self::Left => "Left",
            Self::Right => "Right",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "bottom" => Some(Self::Bottom),
            "top" => Some(Self::Top),
            "left" => Some(Self::Left),
            "right" => Some(Self::Right),
            _ => None,
        }
    }

    /// Returns `(dx, dy)` in screen points (top-down coordinates) for the slide-in start offset.
    pub const fn slide_vector(self, distance: f32) -> (f32, f32) {
        match self {
            Self::Bottom => (0.0, distance),
            Self::Top => (0.0, -distance),
            Self::Left => (-distance, 0.0),
            Self::Right => (distance, 0.0),
        }
    }
}

/// Panel framing mode: flush against the screen edge (directional rounding) or floating deck.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PanelFrameMode {
    FloatingDeck,
    #[default]
    FlushDocked,
}

impl PanelFrameMode {
    /// Outer margin in screen points between the panel and the screen edge.
    pub const fn margin(self) -> f32 {
        match self {
            Self::FloatingDeck => 12.0,
            Self::FlushDocked => 0.0,
        }
    }

    /// Outer corner radius in screen points.
    pub const fn panel_radius(self) -> f32 {
        match self {
            Self::FloatingDeck => 18.0,
            Self::FlushDocked => 16.0,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FloatingDeck => "floating_deck",
            Self::FlushDocked => "flush_docked",
        }
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            Self::FloatingDeck => "Floating Deck",
            Self::FlushDocked => "Flush Docked",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "floating_deck" | "floating-deck" | "floating deck" => Some(Self::FloatingDeck),
            "flush_docked" | "flush-docked" | "flush docked" => Some(Self::FlushDocked),
            _ => None,
        }
    }
}

/// Card and panel sizing density preset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShelfDensity {
    Compact,
    #[default]
    Comfortable,
    Spacious,
}

impl ShelfDensity {
    /// Panel height in screen points when docked horizontally (`Bottom` or `Top`).
    pub const fn horizontal_panel_height(self) -> f32 {
        match self {
            Self::Compact => 252.0,
            Self::Comfortable => 296.0,
            Self::Spacious => 340.0,
        }
    }

    /// Panel width in screen points when docked vertically (`Left` or `Right`).
    pub const fn vertical_panel_width(self) -> f32 {
        match self {
            Self::Compact => 320.0,
            Self::Comfortable => 360.0,
            Self::Spacious => 400.0,
        }
    }

    /// Card `(width, height)` in screen points for horizontal shelf layouts.
    pub const fn horizontal_card_size(self) -> (f32, f32) {
        match self {
            Self::Compact => (200.0, 168.0),
            Self::Comfortable => (224.0, 204.0),
            Self::Spacious => (248.0, 244.0),
        }
    }

    /// Card height in screen points for vertical shelf layouts.
    pub const fn vertical_card_height(self) -> f32 {
        match self {
            Self::Compact => 126.0,
            Self::Comfortable => 148.0,
            Self::Spacious => 172.0,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Compact => "compact",
            Self::Comfortable => "comfortable",
            Self::Spacious => "spacious",
        }
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Compact => "Compact",
            Self::Comfortable => "Comfortable",
            Self::Spacious => "Spacious",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "compact" => Some(Self::Compact),
            "comfortable" => Some(Self::Comfortable),
            "spacious" => Some(Self::Spacious),
            _ => None,
        }
    }
}

/// Oyenza Studio Advanced Settings surface palette for macOS & Windows settings windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SettingsSurfaces {
    pub ground: Rgba,
    pub sidebar: Rgba,
    pub group: Rgba,
    pub hover: Rgba,
    pub press: Rgba,
    pub rule: Rgba,
    pub edge: Rgba,
    pub wallpaper: Rgba,
    pub blue: Rgba,
    pub text_primary: Rgba,
    pub text_secondary: Rgba,
    pub text_muted: Rgba,
}

impl SettingsSurfaces {
    /// Oyenza Studio Dark Settings surface palette.
    pub const DARK: Self = Self {
        ground: Rgba::rgb(0x1C, 0x1C, 0x1E),
        sidebar: Rgba::rgb(0x24, 0x24, 0x26),
        group: Rgba::rgb(0x2C, 0x2C, 0x2E),
        hover: Rgba::rgb(0x33, 0x33, 0x36),
        press: Rgba::rgb(0x3A, 0x3A, 0x3D),
        rule: Rgba::new(255, 255, 255, 20), // white 8%
        edge: Rgba::new(255, 255, 255, 26), // white 10%
        wallpaper: Rgba::rgb(0x3B, 0x4A, 0x7A),
        blue: Rgba::rgb(0x0A, 0x84, 0xFF),
        text_primary: Rgba::rgb(245, 245, 247),
        text_secondary: Rgba::rgb(174, 174, 178),
        text_muted: Rgba::rgb(142, 142, 147),
    };

    /// Oyenza Studio Light Settings surface palette.
    pub const LIGHT: Self = Self {
        ground: Rgba::rgb(0xF2, 0xF2, 0xF7),
        sidebar: Rgba::rgb(0xE6, 0xE6, 0xEB),
        group: Rgba::rgb(0xFF, 0xFF, 0xFF),
        hover: Rgba::rgb(0xF7, 0xF7, 0xF9),
        press: Rgba::rgb(0xED, 0xED, 0xF1),
        rule: Rgba::new(0, 0, 0, 20), // black 8%
        edge: Rgba::new(0, 0, 0, 26), // black 10%
        wallpaper: Rgba::rgb(0x3B, 0x4A, 0x7A),
        blue: Rgba::rgb(0x00, 0x7A, 0xFF),
        text_primary: Rgba::rgb(28, 28, 30),
        text_secondary: Rgba::rgb(99, 99, 102),
        text_muted: Rgba::rgb(142, 142, 147),
    };

    /// Selects [`Self::LIGHT`] or [`Self::DARK`] based on appearance polarity.
    pub const fn for_appearance(is_light: bool) -> Self {
        if is_light {
            Self::LIGHT
        } else {
            Self::DARK
        }
    }
}

/// Fully resolved visual palette for rendering the GlazeClip panel and cards.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ThemePalette {
    pub is_light: bool,
    pub uses_vibrancy: bool,
    pub panel_bg: Rgba,
    pub panel_border: Rgba,
    pub specular_rim: Rgba,
    pub chrome_pill_bg: Rgba,
    pub chrome_pill_active_bg: Rgba,
    pub card_bg: Rgba,
    pub card_hover_bg: Rgba,
    pub card_selected_bg: Rgba,
    pub card_border: Rgba,
    pub image_inner_border: Rgba,
    pub text_primary: Rgba,
    pub text_secondary: Rgba,
    pub text_muted: Rgba,
    pub accent: Rgba,
    pub danger: Rgba,
    pub panel_radius: f32,
    pub card_radius: f32,
    pub inner_radius: f32,
    pub corner_mask: CornerMask,
    pub dock_margin: f32,
}

impl ThemePalette {
    /// Resolves `(dock_margin, panel_radius, corner_mask)` from `(theme, edge, frame_mode)`.
    ///
    /// - When `theme == GlazeTheme::Pill` or `frame_mode == PanelFrameMode::FloatingDeck`:
    ///   `dock_margin = 12.0`, `panel_radius = 18.0`, `corner_mask = CornerMask::all()`.
    /// - Otherwise (default `Glass` & docked themes with `FlushDocked`):
    ///   `dock_margin = 0.0`, `panel_radius = 16.0`, `corner_mask = edge.docked_corners()`.
    pub const fn resolve_geometry(
        theme: GlazeTheme,
        edge: PanelEdge,
        frame_mode: PanelFrameMode,
    ) -> (f32, f32, CornerMask) {
        if matches!(theme, GlazeTheme::Pill) || matches!(frame_mode, PanelFrameMode::FloatingDeck) {
            (12.0, 18.0, CornerMask::all())
        } else {
            (0.0, 16.0, edge.docked_corners())
        }
    }

    /// Resolves concrete color and geometry tokens from user preferences and OS state,
    /// assuming [`PanelEdge::Bottom`] when edge-specific corner masking is not supplied.
    pub fn resolve(
        theme: GlazeTheme,
        color_mode: ColorMode,
        accent: AccentPreset,
        system_dark: bool,
        reduce_transparency: bool,
        frame_mode: PanelFrameMode,
    ) -> Self {
        Self::resolve_for_edge(
            theme,
            color_mode,
            accent,
            system_dark,
            reduce_transparency,
            PanelEdge::Bottom,
            frame_mode,
        )
    }

    /// Resolves concrete color and edge-aware geometry tokens (`corner_mask`, `dock_margin`,
    /// `panel_radius`) from user preferences, panel edge, and OS state.
    pub fn resolve_for_edge(
        theme: GlazeTheme,
        color_mode: ColorMode,
        accent: AccentPreset,
        system_dark: bool,
        reduce_transparency: bool,
        edge: PanelEdge,
        frame_mode: PanelFrameMode,
    ) -> Self {
        let is_light = match color_mode {
            ColorMode::Light => true,
            ColorMode::Dark => false,
            ColorMode::System => match theme {
                GlazeTheme::AlabasterStudio => true,
                GlazeTheme::ObsidianCeramic | GlazeTheme::TokyoDusk => false,
                GlazeTheme::LiquidGlaze | GlazeTheme::Pill => !system_dark,
            },
        };

        let uses_vibrancy = theme.uses_native_vibrancy() && !reduce_transparency;
        let accent_rgba = accent.rgba();
        let (dock_margin, panel_radius, corner_mask) =
            Self::resolve_geometry(theme, edge, frame_mode);
        let card_radius = 14.0;
        let inner_radius = 8.0;

        match (theme, is_light) {
            (GlazeTheme::LiquidGlaze, false) => {
                let panel_alpha = if reduce_transparency { 248 } else { 196 };
                Self {
                    is_light: false,
                    uses_vibrancy,
                    panel_bg: Rgba::new(18, 21, 28, panel_alpha),
                    panel_border: Rgba::new(255, 255, 255, 38),
                    specular_rim: Rgba::new(255, 255, 255, 58),
                    chrome_pill_bg: Rgba::new(255, 255, 255, 18),
                    chrome_pill_active_bg: Rgba::new(255, 255, 255, 36),
                    card_bg: Rgba::new(30, 34, 44, if reduce_transparency { 242 } else { 188 }),
                    card_hover_bg: Rgba::new(
                        40,
                        46,
                        58,
                        if reduce_transparency { 248 } else { 210 },
                    ),
                    card_selected_bg: Rgba::new(accent_rgba.r, accent_rgba.g, accent_rgba.b, 56),
                    card_border: Rgba::new(255, 255, 255, 26),
                    image_inner_border: Rgba::new(255, 255, 255, 30),
                    text_primary: Rgba::rgb(245, 247, 250),
                    text_secondary: Rgba::rgb(179, 187, 201),
                    text_muted: Rgba::rgb(129, 138, 155),
                    accent: accent_rgba,
                    danger: Rgba::rgb(239, 68, 68),
                    panel_radius,
                    card_radius,
                    inner_radius,
                    corner_mask,
                    dock_margin,
                }
            }
            (GlazeTheme::LiquidGlaze, true) => {
                let panel_alpha = if reduce_transparency { 248 } else { 206 };
                Self {
                    is_light: true,
                    uses_vibrancy,
                    panel_bg: Rgba::new(244, 247, 252, panel_alpha),
                    panel_border: Rgba::new(15, 23, 42, 26),
                    specular_rim: Rgba::new(255, 255, 255, 180),
                    chrome_pill_bg: Rgba::new(15, 23, 42, 14),
                    chrome_pill_active_bg: Rgba::new(15, 23, 42, 28),
                    card_bg: Rgba::new(255, 255, 255, if reduce_transparency { 250 } else { 214 }),
                    card_hover_bg: Rgba::new(255, 255, 255, 242),
                    card_selected_bg: Rgba::new(accent_rgba.r, accent_rgba.g, accent_rgba.b, 42),
                    card_border: Rgba::new(15, 23, 42, 20),
                    image_inner_border: Rgba::new(15, 23, 42, 22),
                    text_primary: Rgba::rgb(15, 23, 42),
                    text_secondary: Rgba::rgb(71, 85, 105),
                    text_muted: Rgba::rgb(100, 116, 139),
                    accent: accent_rgba,
                    danger: Rgba::rgb(220, 38, 38),
                    panel_radius,
                    card_radius,
                    inner_radius,
                    corner_mask,
                    dock_margin,
                }
            }
            (GlazeTheme::Pill, false) => {
                let panel_alpha = if reduce_transparency { 248 } else { 204 };
                Self {
                    is_light: false,
                    uses_vibrancy,
                    panel_bg: Rgba::new(20, 23, 30, panel_alpha),
                    panel_border: Rgba::new(255, 255, 255, 48),
                    specular_rim: Rgba::new(255, 255, 255, 72),
                    chrome_pill_bg: Rgba::new(255, 255, 255, 20),
                    chrome_pill_active_bg: Rgba::new(255, 255, 255, 40),
                    card_bg: Rgba::new(32, 36, 46, if reduce_transparency { 244 } else { 196 }),
                    card_hover_bg: Rgba::new(
                        42,
                        48,
                        60,
                        if reduce_transparency { 248 } else { 218 },
                    ),
                    card_selected_bg: Rgba::new(accent_rgba.r, accent_rgba.g, accent_rgba.b, 58),
                    card_border: Rgba::new(255, 255, 255, 30),
                    image_inner_border: Rgba::new(255, 255, 255, 34),
                    text_primary: Rgba::rgb(246, 248, 252),
                    text_secondary: Rgba::rgb(182, 190, 205),
                    text_muted: Rgba::rgb(132, 141, 158),
                    accent: accent_rgba,
                    danger: Rgba::rgb(239, 68, 68),
                    panel_radius,
                    card_radius,
                    inner_radius,
                    corner_mask,
                    dock_margin,
                }
            }
            (GlazeTheme::Pill, true) => {
                let panel_alpha = if reduce_transparency { 250 } else { 214 };
                Self {
                    is_light: true,
                    uses_vibrancy,
                    panel_bg: Rgba::new(246, 248, 253, panel_alpha),
                    panel_border: Rgba::new(15, 23, 42, 32),
                    specular_rim: Rgba::new(255, 255, 255, 210),
                    chrome_pill_bg: Rgba::new(15, 23, 42, 16),
                    chrome_pill_active_bg: Rgba::new(15, 23, 42, 30),
                    card_bg: Rgba::new(255, 255, 255, if reduce_transparency { 252 } else { 224 }),
                    card_hover_bg: Rgba::new(255, 255, 255, 248),
                    card_selected_bg: Rgba::new(accent_rgba.r, accent_rgba.g, accent_rgba.b, 44),
                    card_border: Rgba::new(15, 23, 42, 24),
                    image_inner_border: Rgba::new(15, 23, 42, 26),
                    text_primary: Rgba::rgb(15, 23, 42),
                    text_secondary: Rgba::rgb(71, 85, 105),
                    text_muted: Rgba::rgb(100, 116, 139),
                    accent: accent_rgba,
                    danger: Rgba::rgb(220, 38, 38),
                    panel_radius,
                    card_radius,
                    inner_radius,
                    corner_mask,
                    dock_margin,
                }
            }
            (GlazeTheme::ObsidianCeramic, false) => Self {
                is_light: false,
                uses_vibrancy: false,
                panel_bg: Rgba::new(14, 15, 18, 250),
                panel_border: Rgba::new(255, 255, 255, 24),
                specular_rim: Rgba::new(255, 255, 255, 36),
                chrome_pill_bg: Rgba::new(255, 255, 255, 14),
                chrome_pill_active_bg: Rgba::new(255, 255, 255, 30),
                card_bg: Rgba::new(23, 25, 30, 250),
                card_hover_bg: Rgba::new(31, 34, 41, 252),
                card_selected_bg: Rgba::new(accent_rgba.r, accent_rgba.g, accent_rgba.b, 52),
                card_border: Rgba::new(255, 255, 255, 20),
                image_inner_border: Rgba::new(255, 255, 255, 26),
                text_primary: Rgba::rgb(244, 244, 246),
                text_secondary: Rgba::rgb(168, 173, 184),
                text_muted: Rgba::rgb(118, 124, 136),
                accent: accent_rgba,
                danger: Rgba::rgb(239, 68, 68),
                panel_radius,
                card_radius,
                inner_radius,
                corner_mask,
                dock_margin,
            },
            (GlazeTheme::ObsidianCeramic, true) => Self {
                is_light: true,
                uses_vibrancy: false,
                panel_bg: Rgba::new(236, 238, 242, 252),
                panel_border: Rgba::new(17, 24, 39, 26),
                specular_rim: Rgba::new(255, 255, 255, 190),
                chrome_pill_bg: Rgba::new(17, 24, 39, 14),
                chrome_pill_active_bg: Rgba::new(17, 24, 39, 28),
                card_bg: Rgba::new(249, 250, 252, 255),
                card_hover_bg: Rgba::new(255, 255, 255, 255),
                card_selected_bg: Rgba::new(accent_rgba.r, accent_rgba.g, accent_rgba.b, 38),
                card_border: Rgba::new(17, 24, 39, 22),
                image_inner_border: Rgba::new(17, 24, 39, 24),
                text_primary: Rgba::rgb(17, 24, 39),
                text_secondary: Rgba::rgb(75, 85, 99),
                text_muted: Rgba::rgb(107, 114, 128),
                accent: accent_rgba,
                danger: Rgba::rgb(220, 38, 38),
                panel_radius,
                card_radius,
                inner_radius,
                corner_mask,
                dock_margin,
            },
            (GlazeTheme::AlabasterStudio, true) => Self {
                is_light: true,
                uses_vibrancy: false,
                panel_bg: Rgba::new(248, 246, 241, 252),
                panel_border: Rgba::new(28, 25, 23, 24),
                specular_rim: Rgba::new(255, 255, 255, 210),
                chrome_pill_bg: Rgba::new(28, 25, 23, 12),
                chrome_pill_active_bg: Rgba::new(28, 25, 23, 24),
                card_bg: Rgba::new(255, 254, 252, 255),
                card_hover_bg: Rgba::new(255, 255, 255, 255),
                card_selected_bg: Rgba::new(accent_rgba.r, accent_rgba.g, accent_rgba.b, 38),
                card_border: Rgba::new(28, 25, 23, 18),
                image_inner_border: Rgba::new(28, 25, 23, 22),
                text_primary: Rgba::rgb(28, 25, 23),
                text_secondary: Rgba::rgb(87, 83, 78),
                text_muted: Rgba::rgb(120, 113, 108),
                accent: accent_rgba,
                danger: Rgba::rgb(220, 38, 38),
                panel_radius,
                card_radius,
                inner_radius,
                corner_mask,
                dock_margin,
            },
            (GlazeTheme::AlabasterStudio, false) => Self {
                is_light: false,
                uses_vibrancy: false,
                panel_bg: Rgba::new(28, 26, 24, 250),
                panel_border: Rgba::new(245, 240, 232, 24),
                specular_rim: Rgba::new(255, 250, 242, 34),
                chrome_pill_bg: Rgba::new(255, 250, 242, 16),
                chrome_pill_active_bg: Rgba::new(255, 250, 242, 32),
                card_bg: Rgba::new(38, 35, 32, 250),
                card_hover_bg: Rgba::new(48, 44, 40, 252),
                card_selected_bg: Rgba::new(accent_rgba.r, accent_rgba.g, accent_rgba.b, 50),
                card_border: Rgba::new(245, 240, 232, 20),
                image_inner_border: Rgba::new(245, 240, 232, 26),
                text_primary: Rgba::rgb(248, 245, 240),
                text_secondary: Rgba::rgb(186, 178, 168),
                text_muted: Rgba::rgb(138, 130, 120),
                accent: accent_rgba,
                danger: Rgba::rgb(239, 68, 68),
                panel_radius,
                card_radius,
                inner_radius,
                corner_mask,
                dock_margin,
            },
            (GlazeTheme::TokyoDusk, false) => {
                let panel_alpha = if reduce_transparency { 248 } else { 202 };
                Self {
                    is_light: false,
                    uses_vibrancy,
                    panel_bg: Rgba::new(22, 24, 38, panel_alpha),
                    panel_border: Rgba::new(165, 180, 252, 42),
                    specular_rim: Rgba::new(199, 210, 254, 58),
                    chrome_pill_bg: Rgba::new(165, 180, 252, 20),
                    chrome_pill_active_bg: Rgba::new(165, 180, 252, 40),
                    card_bg: Rgba::new(32, 36, 56, if reduce_transparency { 244 } else { 194 }),
                    card_hover_bg: Rgba::new(
                        42,
                        48,
                        74,
                        if reduce_transparency { 248 } else { 216 },
                    ),
                    card_selected_bg: Rgba::new(accent_rgba.r, accent_rgba.g, accent_rgba.b, 58),
                    card_border: Rgba::new(165, 180, 252, 28),
                    image_inner_border: Rgba::new(199, 210, 254, 32),
                    text_primary: Rgba::rgb(238, 242, 255),
                    text_secondary: Rgba::rgb(176, 186, 218),
                    text_muted: Rgba::rgb(126, 138, 176),
                    accent: accent_rgba,
                    danger: Rgba::rgb(248, 113, 113),
                    panel_radius,
                    card_radius,
                    inner_radius,
                    corner_mask,
                    dock_margin,
                }
            }
            (GlazeTheme::TokyoDusk, true) => {
                let panel_alpha = if reduce_transparency { 248 } else { 212 };
                Self {
                    is_light: true,
                    uses_vibrancy,
                    panel_bg: Rgba::new(238, 241, 252, panel_alpha),
                    panel_border: Rgba::new(49, 46, 129, 28),
                    specular_rim: Rgba::new(255, 255, 255, 190),
                    chrome_pill_bg: Rgba::new(49, 46, 129, 14),
                    chrome_pill_active_bg: Rgba::new(49, 46, 129, 28),
                    card_bg: Rgba::new(250, 251, 255, if reduce_transparency { 252 } else { 220 }),
                    card_hover_bg: Rgba::new(255, 255, 255, 246),
                    card_selected_bg: Rgba::new(accent_rgba.r, accent_rgba.g, accent_rgba.b, 42),
                    card_border: Rgba::new(49, 46, 129, 22),
                    image_inner_border: Rgba::new(49, 46, 129, 24),
                    text_primary: Rgba::rgb(24, 27, 56),
                    text_secondary: Rgba::rgb(74, 82, 118),
                    text_muted: Rgba::rgb(108, 116, 152),
                    accent: accent_rgba,
                    danger: Rgba::rgb(220, 38, 38),
                    panel_radius,
                    card_radius,
                    inner_radius,
                    corner_mask,
                    dock_margin,
                }
            }
        }
    }
}

/// Formats a relative timestamp between `created_ms` and `now_ms`.
///
/// Examples: `"Just now"`, `"3m ago"`, `"2h ago"`, `"4d ago"`.
pub fn format_relative_time(created_ms: i64, now_ms: i64) -> String {
    let diff_ms = now_ms.saturating_sub(created_ms);
    if diff_ms < 60_000 {
        return "Just now".to_string();
    }
    let minutes = diff_ms / 60_000;
    if minutes < 60 {
        return format!("{minutes}m ago");
    }
    let hours = minutes / 60;
    if hours < 24 {
        return format!("{hours}h ago");
    }
    let days = hours / 24;
    format!("{days}d ago")
}

/// Formats a byte count into a compact human-readable string.
///
/// Examples: `"512 B"`, `"24.5 KB"`, `"1.8 MB"`.
pub fn format_byte_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;

    if bytes < 1024 {
        format!("{bytes} B")
    } else if (bytes as f64) < MB {
        format!("{:.1} KB", bytes as f64 / KB)
    } else if (bytes as f64) < GB {
        format!("{:.1} MB", bytes as f64 / MB)
    } else {
        format!("{:.1} GB", bytes as f64 / GB)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::glass::{contrast_ratio, TEXT_CONTRAST};

    #[test]
    fn all_five_themes_meet_wcag_aa_contrast() {
        assert_eq!(GlazeTheme::all().len(), 5);
        for &theme in GlazeTheme::all() {
            for mode in [ColorMode::System, ColorMode::Dark, ColorMode::Light] {
                for system_dark in [true, false] {
                    for reduce_transparency in [false, true] {
                        let palette = ThemePalette::resolve_for_edge(
                            theme,
                            mode,
                            AccentPreset::Cyan,
                            system_dark,
                            reduce_transparency,
                            PanelEdge::Bottom,
                            PanelFrameMode::default(),
                        );
                        let ratio = contrast_ratio(palette.text_primary, palette.panel_bg);
                        assert!(
                            ratio >= TEXT_CONTRAST,
                            "theme={theme:?} mode={mode:?} system_dark={system_dark} reduce_transparency={reduce_transparency} had contrast {ratio:.2} < {TEXT_CONTRAST}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn theme_metadata_flags_and_names_match_v03_spec() {
        assert_eq!(GlazeTheme::default(), GlazeTheme::LiquidGlaze);
        assert_eq!(GlazeTheme::LiquidGlaze.display_name(), "Glass");
        assert_eq!(GlazeTheme::Pill.display_name(), "Pill");
        assert_eq!(GlazeTheme::parse("glass"), Some(GlazeTheme::LiquidGlaze));
        assert_eq!(
            GlazeTheme::parse("liquid_glaze"),
            Some(GlazeTheme::LiquidGlaze)
        );
        assert_eq!(GlazeTheme::parse("pill"), Some(GlazeTheme::Pill));

        assert!(GlazeTheme::LiquidGlaze.uses_native_vibrancy());
        assert!(GlazeTheme::Pill.uses_native_vibrancy());
        assert!(GlazeTheme::TokyoDusk.uses_native_vibrancy());
        assert!(!GlazeTheme::ObsidianCeramic.uses_native_vibrancy());
        assert!(!GlazeTheme::AlabasterStudio.uses_native_vibrancy());

        assert!(GlazeTheme::AlabasterStudio.is_light_by_default());
        assert!(!GlazeTheme::LiquidGlaze.is_light_by_default());
        assert!(!GlazeTheme::Pill.is_light_by_default());
        assert!(!GlazeTheme::ObsidianCeramic.is_light_by_default());
        assert!(!GlazeTheme::TokyoDusk.is_light_by_default());

        for &t in GlazeTheme::all() {
            assert!(!t.subtitle().is_empty());
        }
    }

    #[test]
    fn directional_corner_masks_and_pill_geometry() {
        assert_eq!(PanelFrameMode::default(), PanelFrameMode::FlushDocked);

        assert_eq!(
            PanelEdge::Bottom.docked_corners(),
            CornerMask {
                top_left: true,
                top_right: true,
                bottom_left: false,
                bottom_right: false,
            }
        );
        assert_eq!(
            PanelEdge::Top.docked_corners(),
            CornerMask {
                top_left: false,
                top_right: false,
                bottom_left: true,
                bottom_right: true,
            }
        );
        assert_eq!(
            PanelEdge::Left.docked_corners(),
            CornerMask {
                top_left: false,
                top_right: true,
                bottom_left: false,
                bottom_right: true,
            }
        );
        assert_eq!(
            PanelEdge::Right.docked_corners(),
            CornerMask {
                top_left: true,
                top_right: false,
                bottom_left: true,
                bottom_right: false,
            }
        );

        // Glass + FlushDocked => flush against edge with directional 16pt corners.
        for &edge in PanelEdge::all() {
            let p = ThemePalette::resolve_for_edge(
                GlazeTheme::LiquidGlaze,
                ColorMode::Dark,
                AccentPreset::Cyan,
                true,
                false,
                edge,
                PanelFrameMode::FlushDocked,
            );
            assert_eq!(p.dock_margin, 0.0);
            assert_eq!(p.panel_radius, 16.0);
            assert_eq!(p.corner_mask, edge.docked_corners());
        }

        // Pill floats 12pt off the edge with all 4 corners rounded 18pt even when FlushDocked.
        let pill = ThemePalette::resolve_for_edge(
            GlazeTheme::Pill,
            ColorMode::Dark,
            AccentPreset::Cyan,
            true,
            false,
            PanelEdge::Left,
            PanelFrameMode::FlushDocked,
        );
        assert_eq!(pill.dock_margin, 12.0);
        assert_eq!(pill.panel_radius, 18.0);
        assert_eq!(pill.corner_mask, CornerMask::all());

        // FloatingDeck also forces 12pt margin, 18pt radius, all 4 corners rounded.
        let floating = ThemePalette::resolve_for_edge(
            GlazeTheme::ObsidianCeramic,
            ColorMode::Dark,
            AccentPreset::Cyan,
            true,
            false,
            PanelEdge::Top,
            PanelFrameMode::FloatingDeck,
        );
        assert_eq!(floating.dock_margin, 12.0);
        assert_eq!(floating.panel_radius, 18.0);
        assert_eq!(floating.corner_mask, CornerMask::all());
    }

    #[test]
    fn settings_surfaces_match_oyenza_palette_and_contrast() {
        assert_eq!(SettingsSurfaces::DARK.ground, Rgba::rgb(0x1C, 0x1C, 0x1E));
        assert_eq!(SettingsSurfaces::DARK.sidebar, Rgba::rgb(0x24, 0x24, 0x26));
        assert_eq!(SettingsSurfaces::DARK.group, Rgba::rgb(0x2C, 0x2C, 0x2E));
        assert_eq!(SettingsSurfaces::DARK.hover, Rgba::rgb(0x33, 0x33, 0x36));
        assert_eq!(SettingsSurfaces::DARK.press, Rgba::rgb(0x3A, 0x3A, 0x3D));
        assert_eq!(
            SettingsSurfaces::DARK.wallpaper,
            Rgba::rgb(0x3B, 0x4A, 0x7A)
        );
        assert_eq!(SettingsSurfaces::DARK.blue, Rgba::rgb(0x0A, 0x84, 0xFF));

        assert_eq!(SettingsSurfaces::LIGHT.ground, Rgba::rgb(0xF2, 0xF2, 0xF7));
        assert_eq!(SettingsSurfaces::LIGHT.sidebar, Rgba::rgb(0xE6, 0xE6, 0xEB));
        assert_eq!(SettingsSurfaces::LIGHT.group, Rgba::rgb(0xFF, 0xFF, 0xFF));
        assert_eq!(SettingsSurfaces::LIGHT.hover, Rgba::rgb(0xF7, 0xF7, 0xF9));
        assert_eq!(SettingsSurfaces::LIGHT.press, Rgba::rgb(0xED, 0xED, 0xF1));
        assert_eq!(
            SettingsSurfaces::LIGHT.wallpaper,
            Rgba::rgb(0x3B, 0x4A, 0x7A)
        );
        assert_eq!(SettingsSurfaces::LIGHT.blue, Rgba::rgb(0x00, 0x7A, 0xFF));

        assert_eq!(
            SettingsSurfaces::for_appearance(false),
            SettingsSurfaces::DARK
        );
        assert_eq!(
            SettingsSurfaces::for_appearance(true),
            SettingsSurfaces::LIGHT
        );

        for s in [SettingsSurfaces::DARK, SettingsSurfaces::LIGHT] {
            assert!(contrast_ratio(s.text_primary, s.ground) >= TEXT_CONTRAST);
            assert!(contrast_ratio(s.text_primary, s.sidebar) >= TEXT_CONTRAST);
            assert!(contrast_ratio(s.text_primary, s.group) >= TEXT_CONTRAST);
        }
    }

    #[test]
    fn panel_edge_cycling_and_vectors() {
        assert_eq!(PanelEdge::Bottom.next(), PanelEdge::Left);
        assert_eq!(PanelEdge::Left.next(), PanelEdge::Top);
        assert_eq!(PanelEdge::Top.next(), PanelEdge::Right);
        assert_eq!(PanelEdge::Right.next(), PanelEdge::Bottom);

        assert!(PanelEdge::Bottom.is_horizontal());
        assert!(PanelEdge::Top.is_horizontal());
        assert!(!PanelEdge::Left.is_horizontal());
        assert!(!PanelEdge::Right.is_horizontal());

        assert_eq!(PanelEdge::Bottom.slide_vector(24.0), (0.0, 24.0));
        assert_eq!(PanelEdge::Top.slide_vector(24.0), (0.0, -24.0));
        assert_eq!(PanelEdge::Left.slide_vector(24.0), (-24.0, 0.0));
        assert_eq!(PanelEdge::Right.slide_vector(24.0), (24.0, 0.0));
    }

    #[test]
    fn shelf_density_dimensions_match_spec() {
        assert_eq!(ShelfDensity::Compact.horizontal_panel_height(), 252.0);
        assert_eq!(ShelfDensity::Comfortable.horizontal_panel_height(), 296.0);
        assert_eq!(ShelfDensity::Spacious.horizontal_panel_height(), 340.0);

        assert_eq!(ShelfDensity::Compact.vertical_panel_width(), 320.0);
        assert_eq!(ShelfDensity::Comfortable.vertical_panel_width(), 360.0);
        assert_eq!(ShelfDensity::Spacious.vertical_panel_width(), 400.0);

        assert_eq!(ShelfDensity::Compact.horizontal_card_size(), (200.0, 168.0));
        assert_eq!(
            ShelfDensity::Comfortable.horizontal_card_size(),
            (224.0, 204.0)
        );
        assert_eq!(
            ShelfDensity::Spacious.horizontal_card_size(),
            (248.0, 244.0)
        );

        assert_eq!(ShelfDensity::Compact.vertical_card_height(), 126.0);
        assert_eq!(ShelfDensity::Comfortable.vertical_card_height(), 148.0);
        assert_eq!(ShelfDensity::Spacious.vertical_card_height(), 172.0);
    }

    #[test]
    fn frame_mode_geometry_matches_spec() {
        assert_eq!(PanelFrameMode::FloatingDeck.margin(), 12.0);
        assert_eq!(PanelFrameMode::FloatingDeck.panel_radius(), 18.0);
        assert_eq!(PanelFrameMode::FlushDocked.margin(), 0.0);
        assert_eq!(PanelFrameMode::FlushDocked.panel_radius(), 16.0);
    }

    #[test]
    fn format_relative_time_cases() {
        let now = 1_000_000_000;
        assert_eq!(format_relative_time(now, now), "Just now");
        assert_eq!(format_relative_time(now + 5_000, now), "Just now");
        assert_eq!(format_relative_time(now - 59_999, now), "Just now");
        assert_eq!(format_relative_time(now - 3 * 60_000, now), "3m ago");
        assert_eq!(format_relative_time(now - 2 * 3_600_000, now), "2h ago");
        assert_eq!(format_relative_time(now - 4 * 86_400_000, now), "4d ago");
    }

    #[test]
    fn format_byte_size_cases() {
        assert_eq!(format_byte_size(512), "512 B");
        assert_eq!(format_byte_size(25_088), "24.5 KB");
        assert_eq!(format_byte_size(1_887_437), "1.8 MB");
        assert_eq!(format_byte_size(2 * 1024 * 1024 * 1024), "2.0 GB");
    }

    #[test]
    fn enum_parse_roundtrips() {
        for &t in GlazeTheme::all() {
            assert_eq!(GlazeTheme::parse(t.as_str()), Some(t));
            assert_eq!(GlazeTheme::parse(t.display_name()), Some(t));
        }
        for &a in AccentPreset::all() {
            assert_eq!(AccentPreset::parse(a.as_str()), Some(a));
            assert_eq!(AccentPreset::parse(a.display_name()), Some(a));
        }
        for &e in PanelEdge::all() {
            assert_eq!(PanelEdge::parse(e.as_str()), Some(e));
            assert_eq!(PanelEdge::parse(e.display_name()), Some(e));
        }
        for m in [ColorMode::System, ColorMode::Dark, ColorMode::Light] {
            assert_eq!(ColorMode::parse(m.as_str()), Some(m));
        }
        for f in [PanelFrameMode::FloatingDeck, PanelFrameMode::FlushDocked] {
            assert_eq!(PanelFrameMode::parse(f.as_str()), Some(f));
        }
        for d in [
            ShelfDensity::Compact,
            ShelfDensity::Comfortable,
            ShelfDensity::Spacious,
        ] {
            assert_eq!(ShelfDensity::parse(d.as_str()), Some(d));
        }
    }
}
