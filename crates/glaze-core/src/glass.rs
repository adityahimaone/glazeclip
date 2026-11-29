//! Liquid Glass & Smoked Glass visual tokens, WCAG contrast tint solver,
//! and card-type accent RGBA colors.

use crate::model::{ClipKind, Rgba};

/// Smoked Glass fallback surface opacity (used when Liquid Glass vibrancy is unavailable or disabled).
pub const SMOKED_OPACITY: f32 = 0.82;

/// Minimum WCAG AA normal-text contrast ratio.
pub const TEXT_CONTRAST: f32 = 4.5;

/// Surface material style.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GlassStyle {
    Liquid,
    Smoked,
}

/// Visual tokens for a glass surface.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GlassTokens {
    pub style: GlassStyle,
    pub surface_tint: Rgba,
    pub surface_opacity: f32,
    pub border_rgba: Rgba,
    pub text_primary: Rgba,
    pub text_secondary: Rgba,
    pub blur_radius: f32,
    pub corner_radius: f32,
}

impl GlassTokens {
    /// Dark-mode Liquid Glass defaults.
    pub const fn dark_liquid() -> Self {
        Self {
            style: GlassStyle::Liquid,
            surface_tint: Rgba::new(22, 24, 30, 178),
            surface_opacity: 0.70,
            border_rgba: Rgba::new(255, 255, 255, 36),
            text_primary: Rgba::rgb(245, 247, 250),
            text_secondary: Rgba::rgb(174, 180, 192),
            blur_radius: 28.0,
            corner_radius: 14.0,
        }
    }

    /// Dark-mode Smoked Glass defaults (`SMOKED_OPACITY = 0.82`).
    pub const fn dark_smoked() -> Self {
        Self {
            style: GlassStyle::Smoked,
            surface_tint: Rgba::new(20, 22, 27, 209),
            surface_opacity: SMOKED_OPACITY,
            border_rgba: Rgba::new(255, 255, 255, 32),
            text_primary: Rgba::rgb(245, 247, 250),
            text_secondary: Rgba::rgb(174, 180, 192),
            blur_radius: 18.0,
            corner_radius: 14.0,
        }
    }

    /// Light-mode Liquid Glass defaults.
    pub const fn light_liquid() -> Self {
        Self {
            style: GlassStyle::Liquid,
            surface_tint: Rgba::new(248, 250, 252, 196),
            surface_opacity: 0.77,
            border_rgba: Rgba::new(15, 23, 42, 24),
            text_primary: Rgba::rgb(15, 23, 42),
            text_secondary: Rgba::rgb(71, 85, 105),
            blur_radius: 28.0,
            corner_radius: 14.0,
        }
    }
}

/// Returns the accent RGBA color for a given `ClipKind` card header/badge.
pub const fn accent_for_kind(kind: ClipKind) -> Rgba {
    match kind {
        ClipKind::Text => Rgba::rgb(148, 163, 184), // Cool Slate
        ClipKind::Code => Rgba::rgb(139, 92, 246),  // Electric Violet
        ClipKind::Image => Rgba::rgb(236, 72, 153), // Rose
        ClipKind::Link => Rgba::rgb(59, 130, 246),  // Azure Blue
        ClipKind::File => Rgba::rgb(245, 158, 11),  // Amber
        ClipKind::Color => Rgba::rgb(16, 185, 129), // Emerald
    }
}

/// Computes WCAG 2.1 relative luminance in `0.0..=1.0`.
pub fn relative_luminance(c: Rgba) -> f32 {
    fn channel(v: u8) -> f32 {
        let s = f32::from(v) / 255.0;
        if s <= 0.03928 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    }
    0.2126 * channel(c.r) + 0.7152 * channel(c.g) + 0.0722 * channel(c.b)
}

/// Computes WCAG 2.1 contrast ratio (`1.0..=21.0`) between two opaque colors.
pub fn contrast_ratio(a: Rgba, b: Rgba) -> f32 {
    let la = relative_luminance(a);
    let lb = relative_luminance(b);
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

/// Alpha-composites `fg` (with `alpha` in `0.0..=1.0`) over an opaque `bg`.
pub fn blend_over(fg: Rgba, alpha: f32, bg: Rgba) -> Rgba {
    let a = alpha.clamp(0.0, 1.0);
    let inv = 1.0 - a;
    Rgba::rgb(
        (f32::from(fg.r) * a + f32::from(bg.r) * inv).round() as u8,
        (f32::from(fg.g) * a + f32::from(bg.g) * inv).round() as u8,
        (f32::from(fg.b) * a + f32::from(bg.b) * inv).round() as u8,
    )
}

/// Solves for the minimum tint opacity in `[min_alpha, 1.0]` such that `text` over
/// `blend_over(tint, alpha, backdrop)` achieves at least `min_contrast` (e.g. `TEXT_CONTRAST = 4.5`).
pub fn solve_contrast_tint(
    text: Rgba,
    tint: Rgba,
    backdrop: Rgba,
    min_alpha: f32,
    min_contrast: f32,
) -> f32 {
    let start = min_alpha.clamp(0.0, 1.0);
    if contrast_ratio(text, blend_over(tint, start, backdrop)) >= min_contrast {
        return start;
    }
    if contrast_ratio(text, tint) < min_contrast {
        return 1.0;
    }

    let mut lo = start;
    let mut hi = 1.0f32;
    for _ in 0..16 {
        let mid = 0.5 * (lo + hi);
        if contrast_ratio(text, blend_over(tint, mid, backdrop)) >= min_contrast {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    hi
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contrast_ratio_black_white_is_21() {
        let ratio = contrast_ratio(Rgba::rgb(255, 255, 255), Rgba::rgb(0, 0, 0));
        assert!((ratio - 21.0).abs() < 0.05);
    }

    #[test]
    fn contrast_tint_solver_meets_wcag_aa() {
        let text = Rgba::rgb(245, 247, 250);
        let tint = Rgba::rgb(20, 22, 27);
        let bright_backdrop = Rgba::rgb(240, 240, 240);
        let alpha = solve_contrast_tint(text, tint, bright_backdrop, 0.4, TEXT_CONTRAST);
        let effective = blend_over(tint, alpha, bright_backdrop);
        assert!(contrast_ratio(text, effective) >= TEXT_CONTRAST);
        assert!(alpha > 0.4 && alpha <= 1.0);
    }
}
