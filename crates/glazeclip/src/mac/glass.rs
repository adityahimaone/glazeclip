//! Native macOS Liquid Glass (`NSGlassEffectView` on macOS 26+) with
//! `NSVisualEffectView` (`HUDWindow`, `BehindWindow`) fallback on macOS 14–15,
//! Oyenza's edge-oversize directional rounding for flush screen-edge docking,
//! `CACornerMask` support, and dynamic theme/appearance switching for all 5 v0.3 themes.

use glaze_core::theme::{CornerMask, PanelEdge, ThemePalette};
use objc2::rc::Retained;
use objc2::runtime::AnyClass;
use objc2::{sel, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua,
    NSApplication, NSAutoresizingMaskOptions, NSColor, NSGlassEffectView, NSView,
    NSVisualEffectBlendingMode, NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView,
    NSWorkspace,
};
use objc2_foundation::{NSObjectProtocol, NSPoint, NSRect, NSSize};
use objc2_quartz_core::CACornerMask;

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

/// Converts a platform-independent [`CornerMask`] to a Core Animation [`CACornerMask`]
/// in standard non-flipped AppKit coordinates (`MinY` = bottom, `MaxY` = top).
pub fn corner_mask_to_ca(mask: CornerMask) -> CACornerMask {
    let mut ca = CACornerMask::empty();
    if mask.top_left {
        ca |= CACornerMask::LayerMinXMaxYCorner;
    }
    if mask.top_right {
        ca |= CACornerMask::LayerMaxXMaxYCorner;
    }
    if mask.bottom_left {
        ca |= CACornerMask::LayerMinXMinYCorner;
    }
    if mask.bottom_right {
        ca |= CACornerMask::LayerMaxXMinYCorner;
    }
    ca
}

/// Computes the edge-oversized subview frame for `NSGlassEffectView` inside a clipping
/// root container so flush-docked edges stay completely square while inner corners round cleanly.
pub fn oversized_glass_rect(
    size: NSSize,
    radius: f64,
    dock_margin: f32,
    edge: PanelEdge,
) -> NSRect {
    let w = size.width;
    let h = size.height;
    if dock_margin > 0.0 || radius <= 0.0 {
        return NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(w, h));
    }
    match edge {
        // Bottom flush: push bottom edge below y=0 by -r so only TOP corners stay rounded.
        PanelEdge::Bottom => NSRect::new(NSPoint::new(0.0, -radius), NSSize::new(w, h + radius)),
        // Top flush: extend top edge above y=H by +r so only BOTTOM corners stay rounded.
        PanelEdge::Top => NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(w, h + radius)),
        // Left flush: push left edge past x=0 by -r so only RIGHT corners stay rounded.
        PanelEdge::Left => NSRect::new(NSPoint::new(-radius, 0.0), NSSize::new(w + radius, h)),
        // Right flush: extend right edge past x=W by +r so only LEFT corners stay rounded.
        PanelEdge::Right => NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(w + radius, h)),
    }
}

/// Creates a clipping root container hosting a native `NSGlassEffectView` (edge-oversized
/// for flush directional rounding), `NSVisualEffectView` (`CACornerMask`), or opaque ceramic
/// surface matching the resolved [`ThemePalette`] and [`PanelEdge`].
pub fn create_themed_glass_view_for_edge(
    mtm: MainThreadMarker,
    frame: NSRect,
    palette: &ThemePalette,
    edge: PanelEdge,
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
    let ca_corners = corner_mask_to_ca(palette.corner_mask);
    let bg = palette.panel_bg.to_f32_array();
    let border = palette.panel_border.to_f32_array();
    let is_floating = palette.dock_margin > 0.0;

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
            layer.setBorderWidth(if is_floating { 1.0 } else { 0.0 });
            layer.setCornerRadius(radius);
            layer.setMaskedCorners(ca_corners);
            layer.setMasksToBounds(true);
        }
        return (view, kind);
    }

    match kind {
        MacGlassKind::LiquidGlass => {
            // Clipping root view keeps child coordinates at (0, 0, W, H) while clipping
            // the edge-oversized NSGlassEffectView's off-screen corners.
            let container = NSView::initWithFrame(NSView::alloc(mtm), frame);
            container.setWantsLayer(true);
            container.setAppearance(appearance.as_deref());
            container.setAutoresizingMask(
                NSAutoresizingMaskOptions::ViewWidthSizable
                    | NSAutoresizingMaskOptions::ViewHeightSizable,
            );
            if let Some(layer) = container.layer() {
                layer.setCornerRadius(radius);
                layer.setMaskedCorners(ca_corners);
                layer.setMasksToBounds(true);
                if is_floating {
                    let border_color = NSColor::colorWithSRGBRed_green_blue_alpha(
                        f64::from(border[0]),
                        f64::from(border[1]),
                        f64::from(border[2]),
                        f64::from(border[3]),
                    );
                    layer.setBorderColor(Some(&border_color.CGColor()));
                    layer.setBorderWidth(1.0);
                }
            }

            let glass_frame = oversized_glass_rect(frame.size, radius, palette.dock_margin, edge);
            let glass =
                NSGlassEffectView::initWithFrame(NSGlassEffectView::alloc(mtm), glass_frame);
            if glass.respondsToSelector(sel!(setCornerRadius:)) {
                glass.setCornerRadius(radius);
            }
            glass.setAppearance(appearance.as_deref());
            if glass.respondsToSelector(sel!(setTintColor:)) {
                let tint = NSColor::colorWithSRGBRed_green_blue_alpha(
                    f64::from(bg[0]),
                    f64::from(bg[1]),
                    f64::from(bg[2]),
                    (f64::from(bg[3]) * 0.45).clamp(0.15, 0.65),
                );
                glass.setTintColor(Some(&tint));
            }
            container.addSubview(&glass);
            (container, kind)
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
                layer.setMaskedCorners(ca_corners);
                layer.setMasksToBounds(true);
                let border_color = NSColor::colorWithSRGBRed_green_blue_alpha(
                    f64::from(border[0]),
                    f64::from(border[1]),
                    f64::from(border[2]),
                    f64::from(border[3]),
                );
                layer.setBorderColor(Some(&border_color.CGColor()));
                layer.setBorderWidth(if is_floating { 1.0 } else { 0.0 });
            }
            vev.setAutoresizingMask(
                NSAutoresizingMaskOptions::ViewWidthSizable
                    | NSAutoresizingMaskOptions::ViewHeightSizable,
            );
            (vev.into_super(), kind)
        }
    }
}

/// Creates a themed glass view defaulting to [`PanelEdge::Bottom`].
pub fn create_themed_glass_view(
    mtm: MainThreadMarker,
    frame: NSRect,
    palette: &ThemePalette,
) -> (Retained<NSView>, MacGlassKind) {
    create_themed_glass_view_for_edge(mtm, frame, palette, PanelEdge::Bottom)
}

/// Legacy helper kept for compatibility with smoke tests.
pub fn create_glass_view(
    mtm: MainThreadMarker,
    frame: NSRect,
    dark_mode: bool,
    reduce_transparency: bool,
) -> (Retained<NSView>, MacGlassKind) {
    let palette = ThemePalette::resolve_for_edge(
        glaze_core::theme::GlazeTheme::LiquidGlaze,
        if dark_mode {
            glaze_core::theme::ColorMode::Dark
        } else {
            glaze_core::theme::ColorMode::Light
        },
        glaze_core::theme::AccentPreset::Cyan,
        dark_mode,
        reduce_transparency,
        PanelEdge::Bottom,
        glaze_core::theme::PanelFrameMode::FlushDocked,
    );
    create_themed_glass_view_for_edge(mtm, frame, &palette, PanelEdge::Bottom)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corner_mask_maps_to_non_flipped_ca_corners() {
        let bottom = corner_mask_to_ca(PanelEdge::Bottom.docked_corners());
        assert_eq!(
            bottom,
            CACornerMask::LayerMinXMaxYCorner | CACornerMask::LayerMaxXMaxYCorner
        );
        let top = corner_mask_to_ca(PanelEdge::Top.docked_corners());
        assert_eq!(
            top,
            CACornerMask::LayerMinXMinYCorner | CACornerMask::LayerMaxXMinYCorner
        );
        let left = corner_mask_to_ca(PanelEdge::Left.docked_corners());
        assert_eq!(
            left,
            CACornerMask::LayerMaxXMaxYCorner | CACornerMask::LayerMaxXMinYCorner
        );
        let right = corner_mask_to_ca(PanelEdge::Right.docked_corners());
        assert_eq!(
            right,
            CACornerMask::LayerMinXMaxYCorner | CACornerMask::LayerMinXMinYCorner
        );
        let all = corner_mask_to_ca(CornerMask::all());
        assert_eq!(
            all,
            CACornerMask::LayerMinXMaxYCorner
                | CACornerMask::LayerMaxXMaxYCorner
                | CACornerMask::LayerMinXMinYCorner
                | CACornerMask::LayerMaxXMinYCorner
        );
    }

    #[test]
    fn oversized_glass_rect_clips_only_flush_screen_edge() {
        let sz = NSSize::new(1000.0, 296.0);
        let r = 16.0;
        let b = oversized_glass_rect(sz, r, 0.0, PanelEdge::Bottom);
        assert_eq!(
            (b.origin.x, b.origin.y, b.size.width, b.size.height),
            (0.0, -16.0, 1000.0, 312.0)
        );
        let t = oversized_glass_rect(sz, r, 0.0, PanelEdge::Top);
        assert_eq!(
            (t.origin.x, t.origin.y, t.size.width, t.size.height),
            (0.0, 0.0, 1000.0, 312.0)
        );
        let l = oversized_glass_rect(sz, r, 0.0, PanelEdge::Left);
        assert_eq!(
            (l.origin.x, l.origin.y, l.size.width, l.size.height),
            (-16.0, 0.0, 1016.0, 296.0)
        );
        let ri = oversized_glass_rect(sz, r, 0.0, PanelEdge::Right);
        assert_eq!(
            (ri.origin.x, ri.origin.y, ri.size.width, ri.size.height),
            (0.0, 0.0, 1016.0, 296.0)
        );
        let pill = oversized_glass_rect(sz, 18.0, 12.0, PanelEdge::Bottom);
        assert_eq!(
            (
                pill.origin.x,
                pill.origin.y,
                pill.size.width,
                pill.size.height
            ),
            (0.0, 0.0, 1000.0, 296.0)
        );
    }
}
