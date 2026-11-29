//! Native macOS Liquid Glass (`NSGlassEffectView` on macOS 26+) with
//! `NSVisualEffectView` (`HUDWindow`, `BehindWindow`) fallback on macOS 14–15,
//! plus dynamic theme/appearance switching for all 4 v0.2 themes and Reduce Transparency.

use glaze_core::theme::ThemePalette;
use objc2::rc::Retained;
use objc2::runtime::AnyClass;
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua,
    NSApplication, NSAutoresizingMaskOptions, NSColor, NSGlassEffectView, NSView,
    NSVisualEffectBlendingMode, NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView,
    NSWorkspace,
};
use objc2_foundation::NSRect;

/// Detected macOS glass material kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MacGlassKind {
    /// macOS 26+ Liquid Glass (`NSGlassEffectView`).
    LiquidGlass,
    /// macOS 14–15 HUD blur (`NSVisualEffectView`).
    VisualEffectHud,
}

impl MacGlassKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::LiquidGlass => "NSGlassEffectView",
            Self::VisualEffectHud => "NSVisualEffectView",
        }
    }
}

/// Runtime detection of `NSGlassEffectView` (macOS 26+) vs `NSVisualEffectView` (macOS 14–15).
pub fn detect_glass_kind() -> MacGlassKind {
    if AnyClass::get(c"NSGlassEffectView").is_some() {
        MacGlassKind::LiquidGlass
    } else {
        MacGlassKind::VisualEffectHud
    }
}

/// Queries macOS Accessibility `reduceTransparency` preference.
pub fn system_reduce_transparency() -> bool {
    let ws = NSWorkspace::sharedWorkspace();
    ws.accessibilityDisplayShouldReduceTransparency()
}

/// Queries macOS Accessibility `reduceMotion` preference.
pub fn system_reduce_motion() -> bool {
    let ws = NSWorkspace::sharedWorkspace();
    ws.accessibilityDisplayShouldReduceMotion()
}

/// Detects whether macOS is currently in Dark appearance.
pub fn system_is_dark(mtm: MainThreadMarker) -> bool {
    let app = NSApplication::sharedApplication(mtm);
    let eff = app.effectiveAppearance();
    let name = eff.name().to_string();
    name.contains("Dark")
}

/// Creates a native `NSGlassEffectView` / `NSVisualEffectView` or opaque ceramic surface
/// matching the resolved [`ThemePalette`].
pub fn create_themed_glass_view(
    mtm: MainThreadMarker,
    frame: NSRect,
    palette: &ThemePalette,
) -> (Retained<NSView>, MacGlassKind) {
    let kind = detect_glass_kind();
    let appearance_name = unsafe {
        if palette.is_light {
            NSAppearanceNameAqua
        } else {
            NSAppearanceNameDarkAqua
        }
    };
    let appearance = NSAppearance::appearanceNamed(appearance_name);
    let radius = f64::from(palette.panel_radius);
    let bg = palette.panel_bg.to_f32_array();
    let border = palette.panel_border.to_f32_array();

    if !palette.uses_vibrancy {
        let view = NSView::initWithFrame(NSView::alloc(mtm), frame);
        view.setWantsLayer(true);
        view.setAppearance(appearance.as_deref());
        view.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        if let Some(layer) = view.layer() {
            let color = NSColor::colorWithSRGBRed_green_blue_alpha(
                f64::from(bg[0]),
                f64::from(bg[1]),
                f64::from(bg[2]),
                f64::from(bg[3]),
            );
            let border_color = NSColor::colorWithSRGBRed_green_blue_alpha(
                f64::from(border[0]),
                f64::from(border[1]),
                f64::from(border[2]),
                f64::from(border[3]),
            );
            layer.setBackgroundColor(Some(&color.CGColor()));
            layer.setBorderColor(Some(&border_color.CGColor()));
            layer.setBorderWidth(if radius > 0.0 { 1.0 } else { 0.0 });
            layer.setCornerRadius(radius);
            layer.setMasksToBounds(true);
        }
        return (view, kind);
    }

    match kind {
        MacGlassKind::LiquidGlass => {
            let glass = NSGlassEffectView::initWithFrame(NSGlassEffectView::alloc(mtm), frame);
            glass.setCornerRadius(radius);
            glass.setAppearance(appearance.as_deref());
            let tint = NSColor::colorWithSRGBRed_green_blue_alpha(
                f64::from(bg[0]),
                f64::from(bg[1]),
                f64::from(bg[2]),
                (f64::from(bg[3]) * 0.45).clamp(0.15, 0.65),
            );
            glass.setTintColor(Some(&tint));
            glass.setAutoresizingMask(
                NSAutoresizingMaskOptions::ViewWidthSizable
                    | NSAutoresizingMaskOptions::ViewHeightSizable,
            );
            (glass.into_super(), kind)
        }
        MacGlassKind::VisualEffectHud => {
            let vev = NSVisualEffectView::initWithFrame(NSVisualEffectView::alloc(mtm), frame);
            vev.setMaterial(NSVisualEffectMaterial::HUDWindow);
            vev.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
            vev.setState(NSVisualEffectState::Active);
            vev.setAppearance(appearance.as_deref());
            vev.setWantsLayer(true);
            if let Some(layer) = vev.layer() {
                layer.setCornerRadius(radius);
                layer.setMasksToBounds(true);
                let border_color = NSColor::colorWithSRGBRed_green_blue_alpha(
                    f64::from(border[0]),
                    f64::from(border[1]),
                    f64::from(border[2]),
                    f64::from(border[3]),
                );
                layer.setBorderColor(Some(&border_color.CGColor()));
                layer.setBorderWidth(if radius > 0.0 { 1.0 } else { 0.0 });
            }
            vev.setAutoresizingMask(
                NSAutoresizingMaskOptions::ViewWidthSizable
                    | NSAutoresizingMaskOptions::ViewHeightSizable,
            );
            (vev.into_super(), kind)
        }
    }
}

/// Legacy helper kept for compatibility with smoke tests.
pub fn create_glass_view(
    mtm: MainThreadMarker,
    frame: NSRect,
    dark_mode: bool,
    reduce_transparency: bool,
) -> (Retained<NSView>, MacGlassKind) {
    let palette = ThemePalette::resolve(
        glaze_core::theme::GlazeTheme::LiquidGlaze,
        if dark_mode {
            glaze_core::theme::ColorMode::Dark
        } else {
            glaze_core::theme::ColorMode::Light
        },
        glaze_core::theme::AccentPreset::Cyan,
        dark_mode,
        reduce_transparency,
        glaze_core::theme::PanelFrameMode::FloatingDeck,
    );
    create_themed_glass_view(mtm, frame, &palette)
}
