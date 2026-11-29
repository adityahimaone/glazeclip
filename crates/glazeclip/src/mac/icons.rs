//! Crisp Core Graphics vector icon renderer for [`glaze_core::icons::GlazeIcon`],
//! cached template [`NSImage`] builder for native `NSMenuItem`s and the menu bar,
//! and GlazeClip brand icon loader.
//!
//! Zero emojis anywhere in the UI: every glyph is lowered from 24×24 SVG path data
//! via [`glaze_core::svgpath::parse`] into `CGMutablePath` with round caps and joins.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;

use block2::RcBlock;
use glaze_core::icons::{GlazeIcon, VIEWBOX};
use glaze_core::svgpath::{parse, Cmd};
use objc2::rc::Retained;
use objc2::runtime::Bool;
use objc2::AnyThread;
use objc2_app_kit::{NSCompositingOperation, NSGraphicsContext, NSImage};
use objc2_core_foundation::{CFRetained, CGFloat, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGContext, CGLineCap, CGLineJoin, CGMutablePath};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};

/// Stroke width in 24×24 icon viewbox units (crisp ~1.85pt at 24px, proportionally scaled).
pub const ICON_STROKE_WIDTH: CGFloat = 1.85;

thread_local! {
    static TEMPLATE_ICON_CACHE: RefCell<HashMap<(GlazeIcon, u32), Retained<NSImage>>> =
        RefCell::new(HashMap::new());
    static BRAND_ICON_CACHE: RefCell<Option<Option<Retained<NSImage>>>> =
        const { RefCell::new(None) };
}

/// 8 curated Pinboard swatch colors (`(display_name, hex)`).
pub const PINBOARD_COLOR_SWATCHES: [(&str, &str); 8] = [
    ("Prism Cyan", "#06B6D4"),
    ("Electric Blue", "#0A84FF"),
    ("Indigo", "#6366F1"),
    ("Prism Violet", "#8B5CF6"),
    ("Emerald", "#10B981"),
    ("Amber", "#F59E0B"),
    ("Rose", "#F43F5E"),
    ("Coral", "#FB7185"),
];

/// 8 selectable Pinboard vector icons (`(key, display_name, icon)`).
pub const PINBOARD_ICON_CHOICES: [(&str, &str, GlazeIcon); 8] = [
    ("folder", "Folder", GlazeIcon::Folder),
    ("star", "Star", GlazeIcon::Star),
    ("sparkles", "Sparkles", GlazeIcon::Sparkles),
    ("code", "Code", GlazeIcon::Code),
    ("link", "Link", GlazeIcon::Link),
    ("image", "Image", GlazeIcon::Image),
    ("palette", "Palette", GlazeIcon::Palette),
    ("lock", "Lock", GlazeIcon::Lock),
];

/// Resolves a persisted pinboard icon key to a [`GlazeIcon`], defaulting to [`GlazeIcon::Folder`].
pub fn pinboard_icon_from_name(name: Option<&str>) -> GlazeIcon {
    match name {
        Some(key) => PINBOARD_ICON_CHOICES
            .iter()
            .find(|(k, _, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, _, ic)| *ic)
            .unwrap_or(GlazeIcon::Folder),
        None => GlazeIcon::Folder,
    }
}

/// Cycles to the next Pinboard swatch hex color after `current`.
pub fn next_pinboard_color(current: Option<&str>) -> &'static str {
    let idx = current
        .and_then(|c| {
            PINBOARD_COLOR_SWATCHES
                .iter()
                .position(|(_, hex)| hex.eq_ignore_ascii_case(c))
        })
        .map(|i| (i + 1) % PINBOARD_COLOR_SWATCHES.len())
        .unwrap_or(0);
    PINBOARD_COLOR_SWATCHES[idx].1
}

/// Draws a crisp vector close (`×`) glyph in 24×24 viewbox coordinates with round caps.
pub fn draw_close_x_icon(ctx: &CGContext, rect: CGRect, rgba: (f64, f64, f64, f64)) {
    if rect.size.width <= 0.0 || rect.size.height <= 0.0 {
        return;
    }
    let scale = rect.size.width.min(rect.size.height) / f64::from(VIEWBOX);
    let draw_w = f64::from(VIEWBOX) * scale;
    let draw_h = f64::from(VIEWBOX) * scale;
    let ox = rect.origin.x + (rect.size.width - draw_w) * 0.5;
    let oy = rect.origin.y + (rect.size.height - draw_h) * 0.5;

    CGContext::save_g_state(Some(ctx));
    CGContext::translate_ctm(Some(ctx), ox, oy);
    CGContext::scale_ctm(Some(ctx), scale, scale);
    CGContext::set_rgb_stroke_color(Some(ctx), rgba.0, rgba.1, rgba.2, rgba.3);
    CGContext::set_line_width(Some(ctx), 2.1);
    CGContext::set_line_cap(Some(ctx), CGLineCap::Round);
    CGContext::set_line_join(Some(ctx), CGLineJoin::Round);

    let path = CGMutablePath::new();
    unsafe {
        CGMutablePath::move_to_point(Some(&path), std::ptr::null(), 6.5, 6.5);
        CGMutablePath::add_line_to_point(Some(&path), std::ptr::null(), 17.5, 17.5);
        CGMutablePath::move_to_point(Some(&path), std::ptr::null(), 17.5, 6.5);
        CGMutablePath::add_line_to_point(Some(&path), std::ptr::null(), 6.5, 17.5);
    }
    CGContext::begin_path(Some(ctx));
    CGContext::add_path(Some(ctx), Some(&path));
    CGContext::stroke_path(Some(ctx));
    CGContext::restore_g_state(Some(ctx));
}

/// Draws an animated vector checkmark (`M5 12.5 L9.5 17 L19 7.5` in 24×24 space)
/// progressively stroked according to `progress` in `0.0..=1.0`.
pub fn draw_animated_checkmark(
    ctx: &CGContext,
    rect: CGRect,
    progress: f64,
    rgba: (f64, f64, f64, f64),
) {
    let p = progress.clamp(0.0, 1.0);
    if p <= 0.01 || rect.size.width <= 0.0 || rect.size.height <= 0.0 {
        return;
    }
    let scale = rect.size.width.min(rect.size.height) / f64::from(VIEWBOX);
    let draw_w = f64::from(VIEWBOX) * scale;
    let draw_h = f64::from(VIEWBOX) * scale;
    let ox = rect.origin.x + (rect.size.width - draw_w) * 0.5;
    let oy = rect.origin.y + (rect.size.height - draw_h) * 0.5;

    // Two segments: (5, 12.5) -> (9.5, 17.0) [len ~6.36] and (9.5, 17.0) -> (19.0, 7.5) [len ~13.44]
    let len1 = ((9.5_f64 - 5.0).hypot(17.0 - 12.5)).max(0.001);
    let len2 = ((19.0_f64 - 9.5).hypot(7.5 - 17.0)).max(0.001);
    let total = len1 + len2;
    let target = p * total;

    CGContext::save_g_state(Some(ctx));
    CGContext::translate_ctm(Some(ctx), ox, oy);
    CGContext::scale_ctm(Some(ctx), scale, scale);
    CGContext::set_rgb_stroke_color(Some(ctx), rgba.0, rgba.1, rgba.2, rgba.3);
    CGContext::set_line_width(Some(ctx), 2.4);
    CGContext::set_line_cap(Some(ctx), CGLineCap::Round);
    CGContext::set_line_join(Some(ctx), CGLineJoin::Round);

    let path = CGMutablePath::new();
    unsafe {
        CGMutablePath::move_to_point(Some(&path), std::ptr::null(), 5.0, 12.5);
        if target <= len1 {
            let t = target / len1;
            CGMutablePath::add_line_to_point(
                Some(&path),
                std::ptr::null(),
                5.0 + (9.5 - 5.0) * t,
                12.5 + (17.0 - 12.5) * t,
            );
        } else {
            CGMutablePath::add_line_to_point(Some(&path), std::ptr::null(), 9.5, 17.0);
            let t = ((target - len1) / len2).clamp(0.0, 1.0);
            CGMutablePath::add_line_to_point(
                Some(&path),
                std::ptr::null(),
                9.5 + (19.0 - 9.5) * t,
                17.0 + (7.5 - 17.0) * t,
            );
        }
    }
    CGContext::begin_path(Some(ctx));
    CGContext::add_path(Some(ctx), Some(&path));
    CGContext::stroke_path(Some(ctx));
    CGContext::restore_g_state(Some(ctx));
}

/// Renders a [`GlazeIcon`] into `ctx` scaled cleanly inside `rect` using `rgba` (`0.0..=1.0`).
///
/// Assumes a flipped (y-down) coordinate system (such as `CardStripView`, `GlazeSettingsView`,
/// or `NSImage::imageWithSize_flipped_drawingHandler(_, true, _)`).
pub fn draw_icon(ctx: &CGContext, icon: GlazeIcon, rect: CGRect, rgba: (f64, f64, f64, f64)) {
    draw_icon_with_stroke(ctx, icon, rect, rgba, ICON_STROKE_WIDTH);
}

/// Renders a [`GlazeIcon`] with a custom stroke width in 24×24 viewbox units.
pub fn draw_icon_with_stroke(
    ctx: &CGContext,
    icon: GlazeIcon,
    rect: CGRect,
    rgba: (f64, f64, f64, f64),
    stroke_24: CGFloat,
) {
    if rect.size.width <= 0.0 || rect.size.height <= 0.0 {
        return;
    }
    let scale = (rect.size.width.min(rect.size.height)) / f64::from(VIEWBOX);
    let draw_w = f64::from(VIEWBOX) * scale;
    let draw_h = f64::from(VIEWBOX) * scale;
    let ox = rect.origin.x + (rect.size.width - draw_w) * 0.5;
    let oy = rect.origin.y + (rect.size.height - draw_h) * 0.5;

    CGContext::save_g_state(Some(ctx));
    CGContext::translate_ctm(Some(ctx), ox, oy);
    CGContext::scale_ctm(Some(ctx), scale, scale);
    CGContext::set_rgb_stroke_color(Some(ctx), rgba.0, rgba.1, rgba.2, rgba.3);
    CGContext::set_rgb_fill_color(Some(ctx), rgba.0, rgba.1, rgba.2, rgba.3);
    CGContext::set_line_width(Some(ctx), stroke_24);
    CGContext::set_line_cap(Some(ctx), CGLineCap::Round);
    CGContext::set_line_join(Some(ctx), CGLineJoin::Round);

    for part in icon.parts() {
        let Ok(cmds) = parse(part.d) else {
            continue;
        };
        let path = build_cg_path(&cmds);
        CGContext::begin_path(Some(ctx));
        CGContext::add_path(Some(ctx), Some(&path));
        if part.fill {
            CGContext::fill_path(Some(ctx));
        } else {
            CGContext::stroke_path(Some(ctx));
        }
    }

    CGContext::restore_g_state(Some(ctx));
}

/// Builds a [`CGMutablePath`] in 24×24 viewbox coordinates from normalized SVG [`Cmd`]s.
fn build_cg_path(cmds: &[Cmd]) -> CFRetained<CGMutablePath> {
    let path = CGMutablePath::new();
    for &cmd in cmds {
        match cmd {
            Cmd::Move(x, y) => unsafe {
                CGMutablePath::move_to_point(
                    Some(&path),
                    std::ptr::null(),
                    f64::from(x),
                    f64::from(y),
                );
            },
            Cmd::Line(x, y) => unsafe {
                CGMutablePath::add_line_to_point(
                    Some(&path),
                    std::ptr::null(),
                    f64::from(x),
                    f64::from(y),
                );
            },
            Cmd::Cubic(c1x, c1y, c2x, c2y, x, y) => unsafe {
                CGMutablePath::add_curve_to_point(
                    Some(&path),
                    std::ptr::null(),
                    f64::from(c1x),
                    f64::from(c1y),
                    f64::from(c2x),
                    f64::from(c2y),
                    f64::from(x),
                    f64::from(y),
                );
            },
            Cmd::Close => {
                CGMutablePath::close_subpath(Some(&path));
            }
        }
    }
    path
}

/// Returns a cached monochrome template [`NSImage`] (`isTemplate = true`) for any [`GlazeIcon`],
/// suitable for native `NSMenuItem`s and the macOS menu bar `NSStatusItem`.
pub fn icon_template_nsimage(icon: GlazeIcon, size: f64) -> Retained<NSImage> {
    let key = (icon, (size.max(8.0) * 10.0).round() as u32);
    TEMPLATE_ICON_CACHE.with(|cache| {
        if let Some(existing) = cache.borrow().get(&key) {
            return existing.clone();
        }
        let img = build_template_nsimage(icon, size.max(8.0));
        cache.borrow_mut().insert(key, img.clone());
        img
    })
}

fn build_template_nsimage(icon: GlazeIcon, size: f64) -> Retained<NSImage> {
    let ns_size = NSSize::new(size, size);
    let handler = RcBlock::new(move |dst_rect: NSRect| -> Bool {
        if let Some(ns_ctx) = NSGraphicsContext::currentContext() {
            let ctx = ns_ctx.CGContext();
            let inset = (size * 0.06).min(1.5);
            let rect = CGRect::new(
                CGPoint::new(dst_rect.origin.x + inset, dst_rect.origin.y + inset),
                CGSize::new(
                    (dst_rect.size.width - inset * 2.0).max(1.0),
                    (dst_rect.size.height - inset * 2.0).max(1.0),
                ),
            );
            draw_icon(&ctx, icon, rect, (0.0, 0.0, 0.0, 1.0));
        }
        Bool::YES
    });
    let img = NSImage::imageWithSize_flipped_drawingHandler(ns_size, true, &handler);
    img.setTemplate(true);
    img
}

/// Returns a crisp `12×12` colored dot [`NSImage`] for Pinboard submenu items.
pub fn colored_dot_nsimage(rgba: (f64, f64, f64, f64), diameter: f64) -> Retained<NSImage> {
    let size = diameter.max(8.0);
    let ns_size = NSSize::new(size, size);
    let handler = RcBlock::new(move |dst_rect: NSRect| -> Bool {
        if let Some(ns_ctx) = NSGraphicsContext::currentContext() {
            let ctx = ns_ctx.CGContext();
            CGContext::save_g_state(Some(&ctx));
            CGContext::set_rgb_fill_color(Some(&ctx), rgba.0, rgba.1, rgba.2, rgba.3);
            let inset = (size * 0.16).max(1.5);
            let ellipse = CGRect::new(
                CGPoint::new(dst_rect.origin.x + inset, dst_rect.origin.y + inset),
                CGSize::new(
                    (dst_rect.size.width - inset * 2.0).max(2.0),
                    (dst_rect.size.height - inset * 2.0).max(2.0),
                ),
            );
            CGContext::fill_ellipse_in_rect(Some(&ctx), ellipse);
            CGContext::restore_g_state(Some(&ctx));
        }
        Bool::YES
    });
    let img = NSImage::imageWithSize_flipped_drawingHandler(ns_size, true, &handler);
    img.setTemplate(false);
    img
}

/// Loads the GlazeClip app icon (`AppIcon.icns` from `.app` bundle or `docs/brand/app-icon.png`),
/// cached on the main thread.
pub fn cached_brand_icon() -> Option<Retained<NSImage>> {
    BRAND_ICON_CACHE.with(|cache| {
        if let Some(existing) = cache.borrow().as_ref() {
            return existing.clone();
        }
        let mut candidates: Vec<PathBuf> = Vec::new();
        if let Ok(exe) = std::env::current_exe() {
            // Inside GlazeClip.app/Contents/MacOS/glazeclip -> ../Resources/AppIcon.icns
            if let Some(macos_dir) = exe.parent() {
                candidates.push(macos_dir.join("../Resources/AppIcon.icns"));
                candidates.push(macos_dir.join("../Resources/app-icon.png"));
                // Workspace target/release/glazeclip -> ../../docs/brand/app-icon.png
                candidates.push(macos_dir.join("../../docs/brand/app-icon.png"));
            }
        }
        if let Ok(cwd) = std::env::current_dir() {
            candidates.push(cwd.join("docs/brand/app-icon.png"));
            candidates.push(cwd.join("packaging/macos/AppIcon.icns"));
        }

        let loaded = candidates.into_iter().find_map(|path| {
            if !path.is_file() {
                return None;
            }
            let s = path.to_string_lossy();
            NSImage::initWithContentsOfFile(NSImage::alloc(), &NSString::from_str(&s))
        });

        *cache.borrow_mut() = Some(loaded.clone());
        loaded
    })
}

/// Draws the GlazeClip app icon inside `rect` (flipped coordinates), using the cached
/// raster brand icon if available or a crisp vector glass-clipboard emblem fallback.
pub fn draw_brand_icon(ctx: &CGContext, rect: CGRect) {
    if let Some(img) = cached_brand_icon() {
        let zero = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(0.0, 0.0));
        let dst = NSRect::new(
            NSPoint::new(rect.origin.x, rect.origin.y),
            NSSize::new(rect.size.width, rect.size.height),
        );
        unsafe {
            img.drawInRect_fromRect_operation_fraction_respectFlipped_hints(
                dst,
                zero,
                NSCompositingOperation::SourceOver,
                1.0,
                true,
                None,
            );
        }
        return;
    }

    // Crisp vector fallback tile (macOS squircle-proportioned rounded rect + clipboard glyph)
    let r = (rect.size.width.min(rect.size.height) * 0.24).max(4.0);
    let path = rounded_rect_path(rect, r);
    CGContext::save_g_state(Some(ctx));
    CGContext::set_rgb_fill_color(Some(ctx), 0.04, 0.52, 1.0, 1.0);
    CGContext::add_path(Some(ctx), Some(&path));
    CGContext::fill_path(Some(ctx));
    CGContext::restore_g_state(Some(ctx));

    let pad = rect.size.width * 0.18;
    let inner = CGRect::new(
        CGPoint::new(rect.origin.x + pad, rect.origin.y + pad),
        CGSize::new(
            (rect.size.width - pad * 2.0).max(2.0),
            (rect.size.height - pad * 2.0).max(2.0),
        ),
    );
    draw_icon(ctx, GlazeIcon::Paste, inner, (1.0, 1.0, 1.0, 0.96));
}

fn rounded_rect_path(rect: CGRect, radius: CGFloat) -> CFRetained<CGMutablePath> {
    let r = radius
        .min(rect.size.width * 0.5)
        .min(rect.size.height * 0.5);
    let path = CGMutablePath::new();
    let min_x = rect.origin.x;
    let max_x = rect.origin.x + rect.size.width;
    let min_y = rect.origin.y;
    let max_y = rect.origin.y + rect.size.height;
    unsafe {
        CGMutablePath::move_to_point(Some(&path), std::ptr::null(), min_x + r, min_y);
        CGMutablePath::add_arc_to_point(
            Some(&path),
            std::ptr::null(),
            max_x,
            min_y,
            max_x,
            max_y,
            r,
        );
        CGMutablePath::add_arc_to_point(
            Some(&path),
            std::ptr::null(),
            max_x,
            max_y,
            min_x,
            max_y,
            r,
        );
        CGMutablePath::add_arc_to_point(
            Some(&path),
            std::ptr::null(),
            min_x,
            max_y,
            min_x,
            min_y,
            r,
        );
        CGMutablePath::add_arc_to_point(
            Some(&path),
            std::ptr::null(),
            min_x,
            min_y,
            max_x,
            min_y,
            r,
        );
    }
    CGMutablePath::close_subpath(Some(&path));
    path
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_glaze_icon_builds_template_nsimage() {
        for &icon in GlazeIcon::all() {
            let img = icon_template_nsimage(icon, 16.0);
            assert!(img.isTemplate());
            let sz = img.size();
            assert_eq!(sz.width, 16.0);
            assert_eq!(sz.height, 16.0);
        }
    }
}
