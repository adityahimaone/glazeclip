//! Direct2D vector icon and directional rounded-rectangle geometry renderer for Windows.
//!
//! Draws any [`glaze_core::icons::GlazeIcon`] via [`glaze_core::svgpath::parse`] using
//! `ID2D1Factory::CreatePathGeometry` + `ID2D1GeometrySink` (`BeginFigure`, `AddLine`,
//! `AddBezier`, `EndFigure`). Zero emojis anywhere in the Windows UI.

use glaze_core::icons::{GlazeIcon, STROKE, VIEWBOX};
use glaze_core::svgpath::{parse, Cmd};
use glaze_core::theme::CornerMask;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_BEZIER_SEGMENT, D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_BEGIN_HOLLOW,
    D2D1_FIGURE_END_CLOSED, D2D1_FIGURE_END_OPEN, D2D1_FILL_MODE_WINDING, D2D_POINT_2F, D2D_RECT_F,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Factory, ID2D1HwndRenderTarget, ID2D1PathGeometry, ID2D1SolidColorBrush, ID2D1StrokeStyle,
    D2D1_CAP_STYLE_ROUND, D2D1_LINE_JOIN_ROUND, D2D1_STROKE_STYLE_PROPERTIES,
};

/// Creates a reusable Direct2D stroke style with round caps and round joins matching
/// `glaze_core::icons` conventions.
pub fn create_round_stroke_style(factory: &ID2D1Factory) -> Option<ID2D1StrokeStyle> {
    let props = D2D1_STROKE_STYLE_PROPERTIES {
        startCap: D2D1_CAP_STYLE_ROUND,
        endCap: D2D1_CAP_STYLE_ROUND,
        dashCap: D2D1_CAP_STYLE_ROUND,
        lineJoin: D2D1_LINE_JOIN_ROUND,
        miterLimit: 10.0,
        ..Default::default()
    };
    unsafe { factory.CreateStrokeStyle(&props, None).ok() }
}

/// Renders a [`GlazeIcon`] centered inside `rect` using Direct2D vector path geometry.
///
/// Stroked parts use round caps/joins scaled proportionally from the 24×24 viewbox;
/// filled parts use the non-zero winding rule (`D2D1_FILL_MODE_WINDING`).
///
/// # Safety
/// Must be called on the Direct2D render thread while `target` is inside an active
/// `BeginDraw` / `EndDraw` pair, with valid `factory`, `target`, `brush`, and optional
/// `stroke_style` COM interfaces created on the same Direct2D factory.
pub unsafe fn draw_icon(
    factory: &ID2D1Factory,
    target: &ID2D1HwndRenderTarget,
    icon: GlazeIcon,
    rect: D2D_RECT_F,
    brush: &ID2D1SolidColorBrush,
    stroke_style: Option<&ID2D1StrokeStyle>,
) {
    let w = (rect.right - rect.left).max(0.0);
    let h = (rect.bottom - rect.top).max(0.0);
    let size = w.min(h);
    if size <= 0.5 {
        return;
    }

    let scale = size / VIEWBOX;
    let ox = rect.left + (w - size) * 0.5;
    let oy = rect.top + (h - size) * 0.5;
    let stroke_width = (STROKE * scale).max(1.0);

    let fallback_style;
    let resolved_style = match stroke_style {
        Some(s) => Some(s),
        None => {
            fallback_style = create_round_stroke_style(factory);
            fallback_style.as_ref()
        }
    };

    let map_pt = |x: f32, y: f32| D2D_POINT_2F {
        x: ox + x * scale,
        y: oy + y * scale,
    };

    for part in icon.parts() {
        let Ok(cmds) = parse(part.d) else {
            continue;
        };
        let Ok(geo) = factory.CreatePathGeometry() else {
            continue;
        };
        let Ok(sink) = geo.Open() else {
            continue;
        };

        sink.SetFillMode(D2D1_FILL_MODE_WINDING);
        let figure_begin = if part.fill {
            D2D1_FIGURE_BEGIN_FILLED
        } else {
            D2D1_FIGURE_BEGIN_HOLLOW
        };

        let mut figure_open = false;
        for cmd in cmds {
            match cmd {
                Cmd::Move(x, y) => {
                    if figure_open {
                        sink.EndFigure(D2D1_FIGURE_END_OPEN);
                    }
                    sink.BeginFigure(map_pt(x, y), figure_begin);
                    figure_open = true;
                }
                Cmd::Line(x, y) => {
                    if figure_open {
                        sink.AddLine(map_pt(x, y));
                    }
                }
                Cmd::Cubic(x1, y1, x2, y2, x, y) => {
                    if figure_open {
                        sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                            point1: map_pt(x1, y1),
                            point2: map_pt(x2, y2),
                            point3: map_pt(x, y),
                        });
                    }
                }
                Cmd::Close => {
                    if figure_open {
                        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                        figure_open = false;
                    }
                }
            }
        }
        if figure_open {
            sink.EndFigure(D2D1_FIGURE_END_OPEN);
        }
        if sink.Close().is_err() {
            continue;
        }

        if part.fill {
            target.FillGeometry(&geo, brush, None);
        } else {
            target.DrawGeometry(&geo, brush, stroke_width, resolved_style);
        }
    }
}

/// Draws a crisp Direct2D vector `×` close glyph centered inside `rect` (24×24 viewbox coords).
///
/// # Safety
/// Must be called inside an active `BeginDraw` / `EndDraw` pair on `target`.
pub unsafe fn draw_close_x(
    factory: &ID2D1Factory,
    target: &ID2D1HwndRenderTarget,
    rect: D2D_RECT_F,
    brush: &ID2D1SolidColorBrush,
    stroke_style: Option<&ID2D1StrokeStyle>,
) {
    let w = (rect.right - rect.left).max(0.0);
    let h = (rect.bottom - rect.top).max(0.0);
    let size = w.min(h);
    if size <= 0.5 {
        return;
    }
    let scale = size / VIEWBOX;
    let ox = rect.left + (w - size) * 0.5;
    let oy = rect.top + (h - size) * 0.5;
    let stroke_width = (STROKE * scale).max(1.1);

    let fallback_style;
    let resolved_style = match stroke_style {
        Some(s) => Some(s),
        None => {
            fallback_style = create_round_stroke_style(factory);
            fallback_style.as_ref()
        }
    };

    let map_pt = |x: f32, y: f32| D2D_POINT_2F {
        x: ox + x * scale,
        y: oy + y * scale,
    };

    for (p0, p1) in [((6.5, 6.5), (17.5, 17.5)), ((17.5, 6.5), (6.5, 17.5))] {
        let Ok(geo) = factory.CreatePathGeometry() else {
            continue;
        };
        let Ok(sink) = geo.Open() else {
            continue;
        };
        sink.BeginFigure(map_pt(p0.0, p0.1), D2D1_FIGURE_BEGIN_HOLLOW);
        sink.AddLine(map_pt(p1.0, p1.1));
        sink.EndFigure(D2D1_FIGURE_END_OPEN);
        if sink.Close().is_ok() {
            target.DrawGeometry(&geo, brush, stroke_width, resolved_style);
        }
    }
}

/// Draws a crisp Direct2D vector upward chevron (`^`) inside `rect` for reorder controls.
///
/// # Safety
/// Must be called inside an active `BeginDraw` / `EndDraw` pair on `target`.
pub unsafe fn draw_chevron_up(
    factory: &ID2D1Factory,
    target: &ID2D1HwndRenderTarget,
    rect: D2D_RECT_F,
    brush: &ID2D1SolidColorBrush,
    stroke_style: Option<&ID2D1StrokeStyle>,
) {
    let w = (rect.right - rect.left).max(0.0);
    let h = (rect.bottom - rect.top).max(0.0);
    let size = w.min(h);
    if size <= 0.5 {
        return;
    }
    let scale = size / VIEWBOX;
    let ox = rect.left + (w - size) * 0.5;
    let oy = rect.top + (h - size) * 0.5;
    let stroke_width = (STROKE * scale).max(1.1);

    let fallback_style;
    let resolved_style = match stroke_style {
        Some(s) => Some(s),
        None => {
            fallback_style = create_round_stroke_style(factory);
            fallback_style.as_ref()
        }
    };

    let map_pt = |x: f32, y: f32| D2D_POINT_2F {
        x: ox + x * scale,
        y: oy + y * scale,
    };

    let Ok(geo) = factory.CreatePathGeometry() else {
        return;
    };
    let Ok(sink) = geo.Open() else {
        return;
    };
    sink.BeginFigure(map_pt(6.0, 15.0), D2D1_FIGURE_BEGIN_HOLLOW);
    sink.AddLine(map_pt(12.0, 9.0));
    sink.AddLine(map_pt(18.0, 15.0));
    sink.EndFigure(D2D1_FIGURE_END_OPEN);
    if sink.Close().is_ok() {
        target.DrawGeometry(&geo, brush, stroke_width, resolved_style);
    }
}

/// Draws an animated `GlazeIcon::Check` path progressively from `progress = 0.0..=1.0`
/// (matching `M5 12.5 L9.5 17 L19 7.5` in 24×24 viewbox coordinates).
///
/// # Safety
/// Must be called inside an active `BeginDraw` / `EndDraw` pair on `target`.
pub unsafe fn draw_checkmark_progress(
    factory: &ID2D1Factory,
    target: &ID2D1HwndRenderTarget,
    rect: D2D_RECT_F,
    progress: f32,
    brush: &ID2D1SolidColorBrush,
    stroke_style: Option<&ID2D1StrokeStyle>,
) {
    let p = progress.clamp(0.0, 1.0);
    if p <= 0.02 {
        return;
    }
    let w = (rect.right - rect.left).max(0.0);
    let h = (rect.bottom - rect.top).max(0.0);
    let size = w.min(h);
    if size <= 0.5 {
        return;
    }
    let scale = size / VIEWBOX;
    let ox = rect.left + (w - size) * 0.5;
    let oy = rect.top + (h - size) * 0.5;
    let stroke_width = (2.4 * scale).max(1.3);

    let fallback_style;
    let resolved_style = match stroke_style {
        Some(s) => Some(s),
        None => {
            fallback_style = create_round_stroke_style(factory);
            fallback_style.as_ref()
        }
    };

    let map_pt = |x: f32, y: f32| D2D_POINT_2F {
        x: ox + x * scale,
        y: oy + y * scale,
    };

    // Segment 1: (5.0, 12.5) -> (9.5, 17.0), length ~6.36 (32% of total path)
    // Segment 2: (9.5, 17.0) -> (19.0, 7.5), length ~13.44 (68% of total path)
    const SPLIT: f32 = 0.32;
    let Ok(geo) = factory.CreatePathGeometry() else {
        return;
    };
    let Ok(sink) = geo.Open() else {
        return;
    };
    sink.BeginFigure(map_pt(5.0, 12.5), D2D1_FIGURE_BEGIN_HOLLOW);
    if p <= SPLIT {
        let t = p / SPLIT;
        sink.AddLine(map_pt(5.0 + 4.5 * t, 12.5 + 4.5 * t));
    } else {
        sink.AddLine(map_pt(9.5, 17.0));
        let t = ((p - SPLIT) / (1.0 - SPLIT)).clamp(0.0, 1.0);
        sink.AddLine(map_pt(9.5 + 9.5 * t, 17.0 - 9.5 * t));
    }
    sink.EndFigure(D2D1_FIGURE_END_OPEN);
    if sink.Close().is_ok() {
        target.DrawGeometry(&geo, brush, stroke_width, resolved_style);
    }
}

/// Builds a Direct2D [`ID2D1PathGeometry`] for a rectangle with per-corner rounding
/// controlled by [`CornerMask`].
///
/// Used for flush screen-edge docking (`Bottom` rounds top corners only, `Top` bottom only,
/// `Left` right only, `Right` left only), floating `Pill` (all 4 corners), card headers,
/// and Appearance theme preview thumbnails.
///
/// # Safety
/// `factory` must be a valid initialized `ID2D1Factory` COM interface.
pub unsafe fn create_directional_rounded_rect(
    factory: &ID2D1Factory,
    rect: D2D_RECT_F,
    radius: f32,
    corners: CornerMask,
) -> Result<ID2D1PathGeometry, String> {
    // Cubic Bézier kappa constant for a 90-degree circular arc: 4/3 * (sqrt(2) - 1).
    const K: f32 = 0.552_284_8;
    const ONE_MINUS_K: f32 = 1.0 - K;

    let w = (rect.right - rect.left).max(0.0);
    let h = (rect.bottom - rect.top).max(0.0);
    let r = radius.clamp(0.0, (w * 0.5).min(h * 0.5));

    let rtl = if corners.top_left { r } else { 0.0 };
    let rtr = if corners.top_right { r } else { 0.0 };
    let rbr = if corners.bottom_right { r } else { 0.0 };
    let rbl = if corners.bottom_left { r } else { 0.0 };

    let geo = factory
        .CreatePathGeometry()
        .map_err(|e| format!("CreatePathGeometry failed: {e}"))?;
    let sink = geo
        .Open()
        .map_err(|e| format!("ID2D1PathGeometry::Open failed: {e}"))?;

    sink.SetFillMode(D2D1_FILL_MODE_WINDING);
    sink.BeginFigure(
        D2D_POINT_2F {
            x: rect.left + rtl,
            y: rect.top,
        },
        D2D1_FIGURE_BEGIN_FILLED,
    );

    // Top edge -> Top-right corner
    sink.AddLine(D2D_POINT_2F {
        x: rect.right - rtr,
        y: rect.top,
    });
    if rtr > 0.0 {
        sink.AddBezier(&D2D1_BEZIER_SEGMENT {
            point1: D2D_POINT_2F {
                x: rect.right - rtr * ONE_MINUS_K,
                y: rect.top,
            },
            point2: D2D_POINT_2F {
                x: rect.right,
                y: rect.top + rtr * ONE_MINUS_K,
            },
            point3: D2D_POINT_2F {
                x: rect.right,
                y: rect.top + rtr,
            },
        });
    }

    // Right edge -> Bottom-right corner
    sink.AddLine(D2D_POINT_2F {
        x: rect.right,
        y: rect.bottom - rbr,
    });
    if rbr > 0.0 {
        sink.AddBezier(&D2D1_BEZIER_SEGMENT {
            point1: D2D_POINT_2F {
                x: rect.right,
                y: rect.bottom - rbr * ONE_MINUS_K,
            },
            point2: D2D_POINT_2F {
                x: rect.right - rbr * ONE_MINUS_K,
                y: rect.bottom,
            },
            point3: D2D_POINT_2F {
                x: rect.right - rbr,
                y: rect.bottom,
            },
        });
    }

    // Bottom edge -> Bottom-left corner
    sink.AddLine(D2D_POINT_2F {
        x: rect.left + rbl,
        y: rect.bottom,
    });
    if rbl > 0.0 {
        sink.AddBezier(&D2D1_BEZIER_SEGMENT {
            point1: D2D_POINT_2F {
                x: rect.left + rbl * ONE_MINUS_K,
                y: rect.bottom,
            },
            point2: D2D_POINT_2F {
                x: rect.left,
                y: rect.bottom - rbl * ONE_MINUS_K,
            },
            point3: D2D_POINT_2F {
                x: rect.left,
                y: rect.bottom - rbl,
            },
        });
    }

    // Left edge -> Top-left corner
    sink.AddLine(D2D_POINT_2F {
        x: rect.left,
        y: rect.top + rtl,
    });
    if rtl > 0.0 {
        sink.AddBezier(&D2D1_BEZIER_SEGMENT {
            point1: D2D_POINT_2F {
                x: rect.left,
                y: rect.top + rtl * ONE_MINUS_K,
            },
            point2: D2D_POINT_2F {
                x: rect.left + rtl * ONE_MINUS_K,
                y: rect.top,
            },
            point3: D2D_POINT_2F {
                x: rect.left + rtl,
                y: rect.top,
            },
        });
    }

    sink.EndFigure(D2D1_FIGURE_END_CLOSED);
    sink.Close()
        .map_err(|e| format!("ID2D1GeometrySink::Close failed: {e}"))?;

    Ok(geo)
}
