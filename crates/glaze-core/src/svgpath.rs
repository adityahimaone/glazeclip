//! Pure-Rust, zero-dependency SVG path-data parser.
//!
//! Supports `M/m`, `L/l`, `H/h`, `V/v`, `C/c`, `S/s`, `Q/q`, `T/t`, `A/a`, and `Z/z`,
//! lowering every segment into four normalized absolute primitives:
//! [`Cmd::Move`], [`Cmd::Line`], [`Cmd::Cubic`], and [`Cmd::Close`].
//!
//! Lowering quadratic Béziers (exact degree elevation) and elliptical arcs
//! (SVG 1.1 Appendix F.6.5/F.6.6 piecewise ≤90° cubics) into pure cubics lets
//! Core Graphics and Direct2D render any icon cleanly in ~20 lines of code.

use std::fmt;

/// A normalized, absolute drawing command ready for Core Graphics or Direct2D.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Cmd {
    Move(f32, f32),
    Line(f32, f32),
    Cubic(f32, f32, f32, f32, f32, f32),
    Close,
}

/// Error returned when an SVG path data string is malformed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParseError(pub String);

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ParseError {}

struct Lexer<'a> {
    s: &'a [u8],
    i: usize,
}

impl<'a> Lexer<'a> {
    fn skip_ws(&mut self) {
        while self.i < self.s.len()
            && (self.s[self.i].is_ascii_whitespace() || self.s[self.i] == b',')
        {
            self.i += 1;
        }
    }

    fn peek_cmd(&mut self) -> Option<u8> {
        self.skip_ws();
        self.s
            .get(self.i)
            .copied()
            .filter(|c| c.is_ascii_alphabetic())
    }

    fn at_number(&mut self) -> bool {
        self.skip_ws();
        matches!(
            self.s.get(self.i),
            Some(c) if c.is_ascii_digit() || *c == b'-' || *c == b'+' || *c == b'.'
        )
    }

    fn number(&mut self) -> Result<f32, ParseError> {
        self.skip_ws();
        let start = self.i;
        if matches!(self.s.get(self.i), Some(b'-' | b'+')) {
            self.i += 1;
        }
        let mut seen_dot = false;
        let mut seen_digit = false;
        while let Some(&c) = self.s.get(self.i) {
            if c.is_ascii_digit() {
                seen_digit = true;
                self.i += 1;
            } else if c == b'.' && !seen_dot {
                seen_dot = true;
                self.i += 1;
            } else {
                break;
            }
        }
        if matches!(self.s.get(self.i), Some(b'e' | b'E')) {
            self.i += 1;
            if matches!(self.s.get(self.i), Some(b'-' | b'+')) {
                self.i += 1;
            }
            let mut exp_digits = false;
            while matches!(self.s.get(self.i), Some(c) if c.is_ascii_digit()) {
                exp_digits = true;
                self.i += 1;
            }
            if !exp_digits {
                return Err(ParseError(format!(
                    "missing exponent digits at byte {start}"
                )));
            }
        }
        if !seen_digit {
            return Err(ParseError(format!("expected number at byte {start}")));
        }
        std::str::from_utf8(&self.s[start..self.i])
            .ok()
            .and_then(|t| t.parse::<f32>().ok())
            .filter(|v| v.is_finite())
            .ok_or_else(|| ParseError(format!("invalid number at byte {start}")))
    }

    /// SVG arc flags (`0` or `1`) may be written adjacent without whitespace (e.g. `01`).
    fn flag(&mut self) -> Result<bool, ParseError> {
        self.skip_ws();
        match self.s.get(self.i) {
            Some(b'0') => {
                self.i += 1;
                Ok(false)
            }
            Some(b'1') => {
                self.i += 1;
                Ok(true)
            }
            _ => Err(ParseError(format!("expected arc flag at byte {}", self.i))),
        }
    }
}

/// Parses SVG path `d` attribute data into normalized absolute [`Cmd`] primitives.
///
/// Smooth curves (`S/s`, `T/t`), quadratic curves (`Q/q`), and elliptical arcs (`A/a`)
/// are lowered to [`Cmd::Cubic`] (or [`Cmd::Line`] for degenerate zero-radius arcs).
pub fn parse(d: &str) -> Result<Vec<Cmd>, ParseError> {
    let mut lx = Lexer {
        s: d.as_bytes(),
        i: 0,
    };
    let mut out = Vec::new();
    let (mut cx, mut cy) = (0.0_f32, 0.0_f32);
    let (mut sx, mut sy) = (0.0_f32, 0.0_f32);
    // Stores the last control point and whether it came from a cubic (`true`) or quadratic (`false`).
    let mut last_ctrl: Option<(f32, f32, bool)> = None;
    let mut cmd: Option<u8> = None;

    loop {
        if let Some(c) = lx.peek_cmd() {
            lx.i += 1;
            cmd = Some(c);
        } else if !lx.at_number() {
            lx.skip_ws();
            if lx.i < lx.s.len() {
                return Err(ParseError(format!(
                    "unexpected byte '{}' at index {}",
                    lx.s[lx.i] as char, lx.i
                )));
            }
            break;
        }

        let Some(c) = cmd else {
            return Err(ParseError("path data must start with a command".into()));
        };
        let rel = c.is_ascii_lowercase();
        let (ox, oy) = if rel { (cx, cy) } else { (0.0, 0.0) };

        match c.to_ascii_uppercase() {
            b'M' => {
                let (x, y) = (lx.number()? + ox, lx.number()? + oy);
                out.push(Cmd::Move(x, y));
                cx = x;
                cy = y;
                sx = x;
                sy = y;
                last_ctrl = None;
                // Subsequent coordinate pairs after M/m are implicit L/l commands.
                cmd = Some(if rel { b'l' } else { b'L' });
            }
            b'L' => {
                let (x, y) = (lx.number()? + ox, lx.number()? + oy);
                out.push(Cmd::Line(x, y));
                cx = x;
                cy = y;
                last_ctrl = None;
            }
            b'H' => {
                let x = lx.number()? + ox;
                out.push(Cmd::Line(x, cy));
                cx = x;
                last_ctrl = None;
            }
            b'V' => {
                let y = lx.number()? + oy;
                out.push(Cmd::Line(cx, y));
                cy = y;
                last_ctrl = None;
            }
            b'C' => {
                let (x1, y1) = (lx.number()? + ox, lx.number()? + oy);
                let (x2, y2) = (lx.number()? + ox, lx.number()? + oy);
                let (x, y) = (lx.number()? + ox, lx.number()? + oy);
                out.push(Cmd::Cubic(x1, y1, x2, y2, x, y));
                last_ctrl = Some((x2, y2, true));
                cx = x;
                cy = y;
            }
            b'S' => {
                let (x1, y1) = match last_ctrl {
                    Some((lx_pt, ly_pt, true)) => (2.0 * cx - lx_pt, 2.0 * cy - ly_pt),
                    _ => (cx, cy),
                };
                let (x2, y2) = (lx.number()? + ox, lx.number()? + oy);
                let (x, y) = (lx.number()? + ox, lx.number()? + oy);
                out.push(Cmd::Cubic(x1, y1, x2, y2, x, y));
                last_ctrl = Some((x2, y2, true));
                cx = x;
                cy = y;
            }
            b'Q' => {
                let (qx, qy) = (lx.number()? + ox, lx.number()? + oy);
                let (x, y) = (lx.number()? + ox, lx.number()? + oy);
                out.push(quad_to_cubic(cx, cy, qx, qy, x, y));
                last_ctrl = Some((qx, qy, false));
                cx = x;
                cy = y;
            }
            b'T' => {
                let (qx, qy) = match last_ctrl {
                    Some((lx_pt, ly_pt, false)) => (2.0 * cx - lx_pt, 2.0 * cy - ly_pt),
                    _ => (cx, cy),
                };
                let (x, y) = (lx.number()? + ox, lx.number()? + oy);
                out.push(quad_to_cubic(cx, cy, qx, qy, x, y));
                last_ctrl = Some((qx, qy, false));
                cx = x;
                cy = y;
            }
            b'A' => {
                let rx = lx.number()?.abs();
                let ry = lx.number()?.abs();
                let rot = lx.number()?;
                let large = lx.flag()?;
                let sweep = lx.flag()?;
                let (x, y) = (lx.number()? + ox, lx.number()? + oy);
                if (cx - x).abs() >= 1e-6 || (cy - y).abs() >= 1e-6 {
                    if rx < 1e-6 || ry < 1e-6 {
                        out.push(Cmd::Line(x, y));
                    } else {
                        for [c1x, c1y, c2x, c2y, ex, ey] in
                            arc_to_cubics(cx, cy, rx, ry, rot, large, sweep, x, y)
                        {
                            out.push(Cmd::Cubic(c1x, c1y, c2x, c2y, ex, ey));
                        }
                    }
                }
                cx = x;
                cy = y;
                last_ctrl = None;
            }
            b'Z' => {
                out.push(Cmd::Close);
                cx = sx;
                cy = sy;
                last_ctrl = None;
                cmd = None;
            }
            other => {
                return Err(ParseError(format!(
                    "unsupported SVG command '{}'",
                    other as char
                )));
            }
        }
    }

    Ok(out)
}

/// Exact degree elevation of a quadratic Bézier `(p0, q, p2)` into a cubic [`Cmd::Cubic`].
#[inline]
fn quad_to_cubic(x0: f32, y0: f32, qx: f32, qy: f32, x2: f32, y2: f32) -> Cmd {
    const TWO_THIRDS: f32 = 2.0 / 3.0;
    let c1x = x0 + TWO_THIRDS * (qx - x0);
    let c1y = y0 + TWO_THIRDS * (qy - y0);
    let c2x = x2 + TWO_THIRDS * (qx - x2);
    let c2y = y2 + TWO_THIRDS * (qy - y2);
    Cmd::Cubic(c1x, c1y, c2x, c2y, x2, y2)
}

/// Converts an SVG elliptical arc (endpoint parameterization) into cubic Bézier
/// segments `[c1x, c1y, c2x, c2y, x, y]`, each spanning at most 90°.
///
/// Follows SVG 1.1 Appendix F.6.5/F.6.6. `sweep = true` moves in the positive-angle
/// direction (clockwise in y-down screen coordinates).
#[allow(clippy::too_many_arguments)]
pub fn arc_to_cubics(
    x1: f32,
    y1: f32,
    rx: f32,
    ry: f32,
    rot_deg: f32,
    large: bool,
    sweep: bool,
    x2: f32,
    y2: f32,
) -> Vec<[f32; 6]> {
    let (x1d, y1d, x2d, y2d) = (f64::from(x1), f64::from(y1), f64::from(x2), f64::from(y2));
    if (x1d - x2d).abs() < 1e-9 && (y1d - y2d).abs() < 1e-9 {
        return Vec::new();
    }

    let (mut rx, mut ry) = (f64::from(rx).abs(), f64::from(ry).abs());
    if rx < 1e-9 || ry < 1e-9 {
        return vec![[x1, y1, x2, y2, x2, y2]];
    }

    let phi = f64::from(rot_deg).to_radians();
    let (sin_p, cos_p) = phi.sin_cos();
    let dx = (x1d - x2d) * 0.5;
    let dy = (y1d - y2d) * 0.5;
    let x1p = cos_p * dx + sin_p * dy;
    let y1p = -sin_p * dx + cos_p * dy;

    // Scale radii up when the ellipse cannot span the two endpoints.
    let lambda = (x1p * x1p) / (rx * rx) + (y1p * y1p) / (ry * ry);
    if lambda > 1.0 {
        let s = lambda.sqrt();
        rx *= s;
        ry *= s;
    }

    let rx2 = rx * rx;
    let ry2 = ry * ry;
    let x1p2 = x1p * x1p;
    let y1p2 = y1p * y1p;
    let num = rx2 * ry2 - rx2 * y1p2 - ry2 * x1p2;
    let den = rx2 * y1p2 + ry2 * x1p2;
    let mut coef = if den.abs() < 1e-12 {
        0.0
    } else {
        (num / den).max(0.0).sqrt()
    };
    if large == sweep {
        coef = -coef;
    }

    let cxp = coef * (rx * y1p / ry);
    let cyp = coef * (-ry * x1p / rx);
    let cx = cos_p * cxp - sin_p * cyp + (x1d + x2d) * 0.5;
    let cy = sin_p * cxp + cos_p * cyp + (y1d + y2d) * 0.5;

    let angle = |ux: f64, uy: f64, vx: f64, vy: f64| -> f64 {
        let dot = ux * vx + uy * vy;
        let len = (ux * ux + uy * uy).sqrt() * (vx * vx + vy * vy).sqrt();
        let mut a = (dot / len).clamp(-1.0, 1.0).acos();
        if ux * vy - uy * vx < 0.0 {
            a = -a;
        }
        a
    };

    let ux = (x1p - cxp) / rx;
    let uy = (y1p - cyp) / ry;
    let vx = (-x1p - cxp) / rx;
    let vy = (-y1p - cyp) / ry;
    let theta1 = angle(1.0, 0.0, ux, uy);
    let mut delta = angle(ux, uy, vx, vy);
    let tau = std::f64::consts::TAU;
    if !sweep && delta > 0.0 {
        delta -= tau;
    } else if sweep && delta < 0.0 {
        delta += tau;
    }

    let n = ((delta.abs() / std::f64::consts::FRAC_PI_2) - 1e-9)
        .ceil()
        .max(1.0) as usize;
    let step = delta / n as f64;
    let k = (4.0 / 3.0) * (step * 0.25).tan();

    let map = |ex: f64, ey: f64| -> (f32, f32) {
        let x = rx * ex;
        let y = ry * ey;
        (
            (cos_p * x - sin_p * y + cx) as f32,
            (sin_p * x + cos_p * y + cy) as f32,
        )
    };

    let mut out = Vec::with_capacity(n);
    let mut t = theta1;
    for i in 0..n {
        let t2 = t + step;
        let (s1, c1) = t.sin_cos();
        let (s2, c2) = t2.sin_cos();
        let p1 = map(c1 - k * s1, s1 + k * c1);
        let p2 = map(c2 + k * s2, s2 - k * c2);
        let p3 = if i + 1 == n { (x2, y2) } else { map(c2, s2) };
        out.push([p1.0, p1.1, p2.0, p2.1, p3.0, p3.1]);
        t = t2;
    }
    out
}

/// Builds SVG path data for a circle centered at `(cx, cy)` with radius `r`.
pub fn circle(cx: f32, cy: f32, r: f32) -> String {
    format!(
        "M{} {}a{r} {r} 0 1 0 {} 0a{r} {r} 0 1 0 {} 0",
        cx - r,
        cy,
        2.0 * r,
        -2.0 * r
    )
}

/// Builds SVG path data for a rectangle at `(x, y)` with size `(w, h)` and corner radius `rx`.
pub fn rect(x: f32, y: f32, w: f32, h: f32, rx: f32) -> String {
    let r = rx.min(w * 0.5).min(h * 0.5);
    if r <= 0.0 {
        return format!("M{x} {y}h{w}v{h}h{}z", -w);
    }
    format!(
        "M{} {y}h{}a{r} {r} 0 0 1 {r} {r}v{}a{r} {r} 0 0 1 {} {r}h{}a{r} {r} 0 0 1 {} {}v{}a{r} {r} 0 0 1 {r} {}z",
        x + r,
        w - 2.0 * r,
        h - 2.0 * r,
        -r,
        -(w - 2.0 * r),
        -r,
        -r,
        -(h - 2.0 * r),
        -r
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cubic_point(p0: (f32, f32), c: (f32, f32, f32, f32, f32, f32), t: f32) -> (f32, f32) {
        let mt = 1.0 - t;
        let x = mt * mt * mt * p0.0
            + 3.0 * mt * mt * t * c.0
            + 3.0 * mt * t * t * c.2
            + t * t * t * c.4;
        let y = mt * mt * mt * p0.1
            + 3.0 * mt * mt * t * c.1
            + 3.0 * mt * t * t * c.3
            + t * t * t * c.5;
        (x, y)
    }

    #[test]
    fn parses_basic_line_commands() {
        let cmds = parse("M2 3 L4 5 H10 V1 Z").unwrap();
        assert_eq!(
            cmds,
            vec![
                Cmd::Move(2.0, 3.0),
                Cmd::Line(4.0, 5.0),
                Cmd::Line(10.0, 5.0),
                Cmd::Line(10.0, 1.0),
                Cmd::Close,
            ]
        );
    }

    #[test]
    fn parses_relative_and_implicit_lineto() {
        let cmds = parse("m1 1 2 2 l1-1 h3 v-2 z").unwrap();
        assert_eq!(
            cmds,
            vec![
                Cmd::Move(1.0, 1.0),
                Cmd::Line(3.0, 3.0),
                Cmd::Line(4.0, 2.0),
                Cmd::Line(7.0, 2.0),
                Cmd::Line(7.0, 0.0),
                Cmd::Close,
            ]
        );
    }

    #[test]
    fn parses_compact_and_scientific_numbers() {
        let cmds = parse("M.5.5L-1-1.5L1e1 2.5e-1").unwrap();
        assert_eq!(
            cmds,
            vec![
                Cmd::Move(0.5, 0.5),
                Cmd::Line(-1.0, -1.5),
                Cmd::Line(10.0, 0.25),
            ]
        );
    }

    #[test]
    fn smooth_cubic_reflects_previous_control_point() {
        let cmds = parse("M0 0 C1 1 2 1 3 0 S5 -1 6 0").unwrap();
        assert_eq!(
            cmds,
            vec![
                Cmd::Move(0.0, 0.0),
                Cmd::Cubic(1.0, 1.0, 2.0, 1.0, 3.0, 0.0),
                Cmd::Cubic(4.0, -1.0, 5.0, -1.0, 6.0, 0.0),
            ]
        );
    }

    #[test]
    fn quadratic_and_smooth_quadratic_elevate_exactly() {
        let cmds = parse("M0 0 Q6 12 12 0 T24 0").unwrap();
        assert_eq!(cmds.len(), 3);
        let Cmd::Cubic(c1x, c1y, c2x, c2y, x, y) = cmds[1] else {
            panic!("expected cubic from Q");
        };
        assert_eq!((x, y), (12.0, 0.0));
        // Midpoint of quadratic (0,0)-(6,12)-(12,0) at t=0.5 is (6, 6).
        let (mx, my) = cubic_point((0.0, 0.0), (c1x, c1y, c2x, c2y, x, y), 0.5);
        assert!((mx - 6.0).abs() < 1e-4 && (my - 6.0).abs() < 1e-4);

        let Cmd::Cubic(t1x, t1y, t2x, t2y, tx, ty) = cmds[2] else {
            panic!("expected cubic from T");
        };
        assert_eq!((tx, ty), (24.0, 0.0));
        // Reflected control point is (18, -12), so midpoint at t=0.5 is (18, -6).
        let (tmx, tmy) = cubic_point((12.0, 0.0), (t1x, t1y, t2x, t2y, tx, ty), 0.5);
        assert!((tmx - 18.0).abs() < 1e-4 && (tmy - (-6.0)).abs() < 1e-4);
    }

    #[test]
    fn arcs_with_packed_flags_and_circle_geometry() {
        let cmds = parse("M10 0a10 10 0 01-10 10").unwrap();
        assert_eq!(cmds.len(), 2);
        let Cmd::Cubic(c1x, c1y, c2x, c2y, ex, ey) = cmds[1] else {
            panic!("expected cubic from arc");
        };
        assert!((ex - 0.0).abs() < 1e-4 && (ey - 10.0).abs() < 1e-4);
        for i in 0..=8 {
            let (px, py) = cubic_point((10.0, 0.0), (c1x, c1y, c2x, c2y, ex, ey), i as f32 / 8.0);
            let r = (px * px + py * py).sqrt();
            assert!((r - 10.0).abs() < 0.03, "radius drift: {r}");
        }

        // Full circle via helper should produce 1 Move + 4 quarter-circle Cubics.
        let circle_cmds = parse(&circle(12.0, 12.0, 9.0)).unwrap();
        assert_eq!(circle_cmds.len(), 5);
        assert!(matches!(circle_cmds[0], Cmd::Move(_, _)));
        for cmd in &circle_cmds[1..] {
            assert!(matches!(cmd, Cmd::Cubic(..)));
        }

        // Rounded and sharp rects both parse cleanly.
        assert!(!parse(&rect(2.0, 2.0, 20.0, 20.0, 4.0)).unwrap().is_empty());
        assert!(!parse(&rect(2.0, 2.0, 20.0, 20.0, 0.0)).unwrap().is_empty());
    }

    #[test]
    fn arc_degenerate_and_large_arc_cases() {
        // Large 270-degree arc splits into 3 cubics.
        let large = arc_to_cubics(10.0, 0.0, 10.0, 10.0, 0.0, true, false, 0.0, 10.0);
        assert_eq!(large.len(), 3);

        // Zero-radius arc lowers cleanly to a straight line in parse().
        let deg = parse("M0 0 A0 5 0 0 1 10 0").unwrap();
        assert_eq!(deg, vec![Cmd::Move(0.0, 0.0), Cmd::Line(10.0, 0.0)]);

        // Zero-length arc is omitted cleanly.
        let noop = parse("M5 5 A3 3 0 0 1 5 5").unwrap();
        assert_eq!(noop, vec![Cmd::Move(5.0, 5.0)]);
    }

    #[test]
    fn rejects_invalid_paths() {
        assert!(parse("10 20").is_err());
        assert!(parse("M1").is_err());
        assert!(parse("M1 1 X2").is_err());
        assert!(parse("M0 0 A1 1 0 2 1 5 5").is_err());
        assert!(parse("M0 0 @").is_err());
        assert!(parse("M1e 2").is_err());
    }
}
