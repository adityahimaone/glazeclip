//! Native macOS Liquid Glass (`NSGlassEffectView` on macOS 26+) with
//! `NSVisualEffectView` (`HUDWindow`, `BehindWindow`) fallback on macOS 14–15,
//! plus Light/Dark appearance and Reduce Transparency solid fallback.

use objc2::rc::Retained;
use objc2::runtime::AnyClass;
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua,
    NSAutoresizingMaskOptions, NSColor, NSGlassEffectView, NSView, NSVisualEffectBlendingMode,
    NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView, NSWorkspace,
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

/// Creates the native glass background view for `GlazePanel`.
pub fn create_glass_view(
    mtm: MainThreadMarker,
    frame: NSRect,
    dark_mode: bool,
    reduce_transparency: bool,
) -> (Retained<NSView>, MacGlassKind) {
    let kind = detect_glass_kind();
    let appearance_name = unsafe {
        if dark_mode {
            NSAppearanceNameDarkAqua
        } else {
            NSAppearanceNameAqua
        }
    };
    let appearance = NSAppearance::appearanceNamed(appearance_name);

    if reduce_transparency {
        let view = NSView::initWithFrame(NSView::alloc(mtm), frame);
        view.setWantsLayer(true);
        view.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        if let Some(layer) = view.layer() {
            let color = if dark_mode {
                NSColor::colorWithSRGBRed_green_blue_alpha(0.11, 0.12, 0.14, 0.96)
            } else {
                NSColor::colorWithSRGBRed_green_blue_alpha(0.96, 0.97, 0.98, 0.96)
            };
            layer.setBackgroundColor(Some(&color.CGColor()));
            layer.setCornerRadius(14.0);
        }
        return (view, kind);
    }

    match kind {
        MacGlassKind::LiquidGlass => {
            let glass = NSGlassEffectView::initWithFrame(NSGlassEffectView::alloc(mtm), frame);
            glass.setCornerRadius(14.0);
            glass.setAppearance(appearance.as_deref());
            let tint = if dark_mode {
                NSColor::colorWithSRGBRed_green_blue_alpha(0.08, 0.09, 0.12, 0.28)
            } else {
                NSColor::colorWithSRGBRed_green_blue_alpha(0.97, 0.98, 1.0, 0.24)
            };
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
                layer.setCornerRadius(14.0);
                layer.setMasksToBounds(true);
            }
            vev.setAutoresizingMask(
                NSAutoresizingMaskOptions::ViewWidthSizable
                    | NSAutoresizingMaskOptions::ViewHeightSizable,
            );
            (vev.into_super(), kind)
        }
    }
}
