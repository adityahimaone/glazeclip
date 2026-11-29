//! Spring physics, easing curves, and kinetic scroll physics for GlazeClip UI transitions.
//!
//! Honors `reduce_motion` by snapping immediately to the target value.

/// Configuration for a critically damped spring (`zeta = 1.0`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpringConfig {
    /// Approximate settling duration in milliseconds (typically 120–220ms).
    pub duration_ms: f32,
    /// Snap threshold for position difference.
    pub epsilon: f32,
}

impl SpringConfig {
    /// Snappy 120ms spring for micro-interactions (selection highlight, badge pop).
    pub const SNAPPY: Self = Self {
        duration_ms: 120.0,
        epsilon: 0.001,
    };

    /// Standard 160ms spring for tray reveal / card transitions.
    pub const STANDARD: Self = Self {
        duration_ms: 160.0,
        epsilon: 0.001,
    };

    /// Search morph 180ms spring for filter bar & search input transitions.
    pub const SEARCH_MORPH: Self = Self {
        duration_ms: 180.0,
        epsilon: 0.001,
    };

    /// Smooth 200ms spring for panel slide / layout reflow.
    pub const SMOOTH: Self = Self {
        duration_ms: 200.0,
        epsilon: 0.001,
    };

    /// Expressive 220ms spring for joyful tactile pops (paired with `zeta = 0.78` via `step_damped`).
    pub const BOUNCY_JOY: Self = Self {
        duration_ms: 220.0,
        epsilon: 0.001,
    };

    /// Default underdamped damping ratio (`zeta = 0.78`) paired with [`SpringConfig::BOUNCY_JOY`].
    pub const BOUNCY_JOY_ZETA: f32 = 0.78;

    /// Natural angular frequency `omega` (rad/s) for a critically damped spring
    /// that settles within ~1% of target in `duration_ms`.
    pub fn omega(self) -> f32 {
        let duration_secs = (self.duration_ms / 1000.0).max(0.01);
        // For critically damped e^(-w*t)*(1 + w*t) ~= 0.01 at w*t ~= 6.64
        6.64 / duration_secs
    }
}

/// Scalar spring state supporting critically damped, underdamped, and overdamped solutions.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpringState {
    pub value: f32,
    pub velocity: f32,
    pub target: f32,
}

impl SpringState {
    pub const fn new(initial: f32) -> Self {
        Self {
            value: initial,
            velocity: 0.0,
            target: initial,
        }
    }

    pub fn set_target(&mut self, target: f32) {
        self.target = target;
    }

    /// Advances the spring by `dt_secs` using the closed-form critically damped solution.
    ///
    /// When `reduce_motion` is `true`, snaps immediately to `target` with zero velocity.
    /// Returns `true` if the spring is still moving, or `false` once settled.
    pub fn step(&mut self, dt_secs: f32, config: SpringConfig, reduce_motion: bool) -> bool {
        if reduce_motion {
            self.value = self.target;
            self.velocity = 0.0;
            return false;
        }

        let dt = dt_secs.max(0.0);
        if dt == 0.0 {
            return !self.is_settled(config.epsilon);
        }

        let omega = config.omega();
        let x0 = self.value - self.target;
        let v0 = self.velocity;
        let exp = (-omega * dt).exp();

        let next_x = exp * (x0 + (v0 + omega * x0) * dt);
        let next_v = exp * (v0 - omega * (v0 + omega * x0) * dt);

        self.value = self.target + next_x;
        self.velocity = next_v;

        if self.is_settled(config.epsilon) {
            self.value = self.target;
            self.velocity = 0.0;
            false
        } else {
            true
        }
    }

    /// Advances the spring by `dt_secs` with arbitrary damping ratio `zeta` and settling `duration_ms`.
    ///
    /// - `zeta < 1.0`: underdamped (e.g. `zeta = 0.78` with `duration_ms = 220.0` for `BOUNCY_JOY`
    ///   produces a gentle ~2% overshoot and crisp settle).
    /// - `zeta == 1.0`: critically damped (zero overshoot).
    /// - `zeta > 1.0`: overdamped.
    ///
    /// When `reduce_motion` is `true`, snaps immediately to `target` with zero velocity.
    /// Returns `true` while moving, or `false` once settled.
    pub fn step_damped(
        &mut self,
        dt_secs: f32,
        duration_ms: f32,
        zeta: f32,
        reduce_motion: bool,
    ) -> bool {
        const EPSILON: f32 = 0.001;

        if reduce_motion {
            self.value = self.target;
            self.velocity = 0.0;
            return false;
        }

        let dt = dt_secs.max(0.0);
        if dt == 0.0 {
            return !self.is_settled(EPSILON);
        }

        let z = zeta.max(0.05);
        let duration_secs = (duration_ms / 1000.0).max(0.01);

        if (z - 1.0).abs() < 1e-4 {
            return self.step(
                dt,
                SpringConfig {
                    duration_ms,
                    epsilon: EPSILON,
                },
                false,
            );
        }

        let x0 = self.value - self.target;
        let v0 = self.velocity;

        let (next_x, next_v) = if z < 1.0 {
            // Envelope e^(-z * w * t) reaches ~1% at z * w * T = 4.605
            let omega = 4.605 / (z * duration_secs);
            let omega_d = omega * (1.0 - z * z).sqrt();
            let decay = (-z * omega * dt).exp();
            let cos_t = (omega_d * dt).cos();
            let sin_t = (omega_d * dt).sin();

            let a = x0;
            let b = (v0 + z * omega * x0) / omega_d;
            let nx = decay * (a * cos_t + b * sin_t);
            let nv = decay
                * ((-z * omega * a + omega_d * b) * cos_t + (-z * omega * b - omega_d * a) * sin_t);
            (nx, nv)
        } else {
            // Overdamped: slower root is -w * (z - sqrt(z^2 - 1)); settle within ~1% in duration_secs
            let s = (z * z - 1.0).sqrt();
            let omega = 4.605 / ((z - s) * duration_secs);
            let r1 = -omega * (z - s);
            let r2 = -omega * (z + s);
            let c1 = (v0 - r2 * x0) / (r1 - r2);
            let c2 = x0 - c1;
            let e1 = (r1 * dt).exp();
            let e2 = (r2 * dt).exp();
            (c1 * e1 + c2 * e2, c1 * r1 * e1 + c2 * r2 * e2)
        };

        self.value = self.target + next_x;
        self.velocity = next_v;

        if self.is_settled(EPSILON) {
            self.value = self.target;
            self.velocity = 0.0;
            false
        } else {
            true
        }
    }

    pub fn is_settled(&self, epsilon: f32) -> bool {
        (self.value - self.target).abs() <= epsilon && self.velocity.abs() <= epsilon
    }
}

/// Exponential ease-out curve (`1 - 2^(-10 * t)`), clamped to `0.0..=1.0`.
pub fn ease_out_expo(t: f32) -> f32 {
    if t <= 0.0 {
        0.0
    } else if t >= 1.0 {
        1.0
    } else {
        1.0 - 2.0_f32.powf(-10.0 * t)
    }
}

/// Drawer/sheet ease curve: cubic-bezier `(0.32, 0.72, 0.0, 1.0)`, clamped to `0.0..=1.0`.
pub fn ease_drawer(t: f32) -> f32 {
    if t <= 0.0 {
        return 0.0;
    }
    if t >= 1.0 {
        return 1.0;
    }

    const X1: f32 = 0.32;
    const Y1: f32 = 0.72;
    const X2: f32 = 0.0;
    const Y2: f32 = 1.0;

    // Polynomial coefficients for cubic Bezier B(u) with P0 = (0,0), P3 = (1,1)
    let ax = 1.0 - 3.0 * X2 + 3.0 * X1;
    let bx = 3.0 * X2 - 6.0 * X1;
    let cx = 3.0 * X1;

    let ay = 1.0 - 3.0 * Y2 + 3.0 * Y1;
    let by = 3.0 * Y2 - 6.0 * Y1;
    let cy = 3.0 * Y1;

    let sample_x = |u: f32| ((ax * u + bx) * u + cx) * u;
    let sample_dx = |u: f32| (3.0 * ax * u + 2.0 * bx) * u + cx;
    let sample_y = |u: f32| ((ay * u + by) * u + cy) * u;

    // Solve Bx(u) = t with safeguarded Newton-Raphson + bisection
    let mut lo = 0.0_f32;
    let mut hi = 1.0_f32;
    let mut u = t;

    for _ in 0..8 {
        let x = sample_x(u) - t;
        if x.abs() < 1e-6 {
            break;
        }
        if x < 0.0 {
            lo = u;
        } else {
            hi = u;
        }
        let dx = sample_dx(u);
        let next = if dx.abs() > 1e-6 {
            u - x / dx
        } else {
            0.5 * (lo + hi)
        };
        if next > lo && next < hi {
            u = next;
        } else {
            u = 0.5 * (lo + hi);
        }
    }

    sample_y(u).clamp(0.0, 1.0)
}

/// Applies `0.35×` rising rubber-band resistance to an overscroll distance,
/// asymptotically bounded by `±max_stretch`.
pub fn rubber_band_offset(overscroll: f32, max_stretch: f32) -> f32 {
    let limit = max_stretch.abs();
    if limit <= f32::EPSILON || overscroll == 0.0 || !overscroll.is_finite() {
        return 0.0;
    }
    const RESISTANCE: f32 = 0.35;
    let d = overscroll.abs();
    let scaled = RESISTANCE * d;
    overscroll.signum() * (limit * scaled / (limit + scaled))
}

/// Pure-Rust kinetic scroll physics with critically damped smoothing,
/// `0.35×` rubber-band overscroll (capped at `±72.0` px), and zero-CPU idle settling.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScrollPhysics {
    pub offset: f32,
    pub target: f32,
    pub velocity: f32,
    pub max_scroll: f32,
    pub is_dragging: bool,
}

impl Default for ScrollPhysics {
    fn default() -> Self {
        Self::new()
    }
}

impl ScrollPhysics {
    /// Maximum allowed overscroll stretch in pixels beyond `[0.0, max_scroll]`.
    pub const MAX_OVERSCROLL: f32 = 72.0;

    /// Initial rubber-band resistance multiplier past bounds.
    const OVERSCROLL_RESISTANCE: f32 = 0.35;

    pub const fn new() -> Self {
        Self {
            offset: 0.0,
            target: 0.0,
            velocity: 0.0,
            max_scroll: 0.0,
            is_dragging: false,
        }
    }

    /// Updates scrollable bounds from content and viewport spans, clamping `target` cleanly.
    pub fn set_bounds(&mut self, content_span: f32, viewport_span: f32) {
        self.max_scroll = (content_span - viewport_span).max(0.0);
        self.target = self.target.clamp(0.0, self.max_scroll);
        self.offset = self.offset.clamp(
            -Self::MAX_OVERSCROLL,
            self.max_scroll + Self::MAX_OVERSCROLL,
        );
    }

    /// Applies a scroll-wheel or trackpad delta, using `0.35×` rising rubber-band resistance
    /// past `[0.0, max_scroll]` and capping overscroll at `±72.0`.
    pub fn apply_wheel(&mut self, delta: f32) {
        if !delta.is_finite() || delta == 0.0 {
            return;
        }

        let max_s = self.max_scroll;
        let cap = Self::MAX_OVERSCROLL;

        if delta < 0.0 {
            if self.target > 0.0 {
                let candidate = self.target + delta;
                if candidate >= 0.0 {
                    self.target = candidate;
                } else {
                    // Crossed 0.0: apply rubber-band resistance to the overscroll portion.
                    self.target = rubber_band_offset(candidate, cap).max(-cap);
                }
            } else {
                // Already in negative overscroll: rising resistance toward -cap.
                let ratio = (self.target.abs() / cap).clamp(0.0, 1.0);
                let step = delta * Self::OVERSCROLL_RESISTANCE * (1.0 - ratio);
                self.target = (self.target + step).max(-cap);
            }
        } else if self.target < max_s {
            let candidate = self.target + delta;
            if candidate <= max_s {
                self.target = candidate;
            } else {
                // Crossed max_scroll: apply rubber-band resistance to the overscroll portion.
                let excess = candidate - max_s;
                self.target = max_s + rubber_band_offset(excess, cap).min(cap);
            }
        } else {
            // Already in positive overscroll: rising resistance toward max_scroll + cap.
            let overscroll = (self.target - max_s).max(0.0);
            let ratio = (overscroll / cap).clamp(0.0, 1.0);
            let step = delta * Self::OVERSCROLL_RESISTANCE * (1.0 - ratio);
            self.target = (self.target + step).min(max_s + cap);
        }
    }

    /// Releases any active overscroll/drag so the spring bounces `offset` back into `[0.0, max_scroll]`.
    pub fn release_overscroll(&mut self) {
        self.is_dragging = false;
        self.target = self.target.clamp(0.0, self.max_scroll);
    }

    /// Sets the clamped scroll target position (animated via [`Self::step`]).
    pub fn scroll_to(&mut self, pos: f32) {
        if !pos.is_finite() {
            return;
        }
        self.target = pos.clamp(0.0, self.max_scroll);
    }

    /// Adjusts `target` within `[0.0, max_scroll]` so `[item_start, item_start + item_len]`
    /// is visible inside `viewport` with `margin` padding. Never teleports `offset`.
    pub fn ensure_visible(&mut self, item_start: f32, item_len: f32, viewport: f32, margin: f32) {
        if viewport <= 0.0 || !item_start.is_finite() || !item_len.is_finite() {
            return;
        }
        let item_len = item_len.max(0.0);
        let eff_margin = margin.max(0.0).min((viewport - item_len).max(0.0) * 0.5);
        let mut desired = self.target.clamp(0.0, self.max_scroll);

        let lead = item_start - eff_margin;
        let trail = item_start + item_len + eff_margin;

        if lead < desired {
            desired = lead;
        } else if trail > desired + viewport {
            desired = trail - viewport;
        }

        self.target = desired.clamp(0.0, self.max_scroll);
    }

    /// Advances scroll physics by `dt_secs`.
    ///
    /// Snaps immediately when `reduce_motion` is `true`.
    /// Returns `true` while still moving, and `false` once settled so the UI can park at 0% CPU.
    pub fn step(&mut self, dt_secs: f32, reduce_motion: bool) -> bool {
        if reduce_motion {
            self.offset = self.target;
            self.velocity = 0.0;
            return false;
        }

        const POS_EPSILON: f32 = 0.1;
        const VEL_EPSILON: f32 = 0.5;

        let settled =
            (self.offset - self.target).abs() <= POS_EPSILON && self.velocity.abs() <= VEL_EPSILON;
        let dt = dt_secs.max(0.0);
        if dt == 0.0 {
            if settled {
                self.offset = self.target;
                self.velocity = 0.0;
                return false;
            }
            return true;
        }

        if settled {
            self.offset = self.target;
            self.velocity = 0.0;
            return false;
        }

        // Critically damped scroll spring (~140ms settle for crisp tracking & smooth rubber-band return)
        let config = SpringConfig {
            duration_ms: 140.0,
            epsilon: POS_EPSILON,
        };
        let omega = config.omega();
        let x0 = self.offset - self.target;
        let v0 = self.velocity;
        let exp = (-omega * dt).exp();

        let next_x = exp * (x0 + (v0 + omega * x0) * dt);
        let next_v = exp * (v0 - omega * (v0 + omega * x0) * dt);

        self.offset = self.target + next_x;
        self.velocity = next_v;

        if (self.offset - self.target).abs() <= POS_EPSILON && self.velocity.abs() <= VEL_EPSILON {
            self.offset = self.target;
            self.velocity = 0.0;
            false
        } else {
            true
        }
    }

    /// Returns `true` if content extends before the current scroll offset.
    pub fn can_scroll_start(&self) -> bool {
        self.offset > 2.0
    }

    /// Returns `true` if content extends beyond the current scroll offset.
    pub fn can_scroll_end(&self) -> bool {
        self.max_scroll > 2.0 && self.offset < self.max_scroll - 2.0
    }

    /// Computes `(start_frac, len_frac)` in `0.0..=1.0` for a capsule scrollbar thumb
    /// when `content > viewport`, or `None` when all content fits in the viewport.
    pub fn thumb_fraction(&self, viewport: f32, content: f32) -> Option<(f32, f32)> {
        if viewport <= 0.0 || content <= viewport {
            return None;
        }
        let max_s = content - viewport;
        if max_s <= f32::EPSILON {
            return None;
        }
        let len_frac = (viewport / content).clamp(0.08, 1.0);
        let progress = (self.offset / max_s).clamp(0.0, 1.0);
        let start_frac = progress * (1.0 - len_frac);
        Some((start_frac, len_frac))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reduce_motion_snaps_immediately() {
        let mut s = SpringState::new(0.0);
        s.set_target(1.0);
        let moving = s.step(0.016, SpringConfig::STANDARD, true);
        assert!(!moving);
        assert_eq!(s.value, 1.0);
        assert_eq!(s.velocity, 0.0);
    }

    #[test]
    fn critically_damped_spring_converges_without_overshoot() {
        let mut s = SpringState::new(0.0);
        s.set_target(1.0);
        let mut max_val = 0.0f32;
        for _ in 0..30 {
            s.step(0.016, SpringConfig::STANDARD, false);
            max_val = max_val.max(s.value);
        }
        assert!(max_val <= 1.0001, "overshot: {max_val}");
        assert!((s.value - 1.0).abs() < 0.01);
    }

    #[test]
    fn search_morph_and_bouncy_joy_presets() {
        assert_eq!(SpringConfig::SEARCH_MORPH.duration_ms, 180.0);
        assert_eq!(SpringConfig::BOUNCY_JOY.duration_ms, 220.0);

        let mut s = SpringState::new(0.0);
        s.set_target(1.0);
        let mut max_val = 0.0f32;
        let mut settled = false;
        for _ in 0..60 {
            let moving = s.step_damped(
                0.016,
                SpringConfig::BOUNCY_JOY.duration_ms,
                SpringConfig::BOUNCY_JOY_ZETA,
                false,
            );
            max_val = max_val.max(s.value);
            if !moving {
                settled = true;
                break;
            }
        }
        assert!(
            max_val > 1.005 && max_val < 1.08,
            "expected gentle underdamped overshoot, got {max_val}"
        );
        assert!(settled, "bouncy spring should settle cleanly");
        assert_eq!(s.value, 1.0);

        // Reduce motion snaps immediately even for step_damped
        let mut rm = SpringState::new(0.0);
        rm.set_target(1.0);
        assert!(!rm.step_damped(0.016, 220.0, 0.78, true));
        assert_eq!(rm.value, 1.0);
    }

    #[test]
    fn easing_curves_endpoints_and_monotonicity() {
        assert_eq!(ease_out_expo(-0.5), 0.0);
        assert_eq!(ease_out_expo(0.0), 0.0);
        assert_eq!(ease_out_expo(1.0), 1.0);
        assert_eq!(ease_out_expo(1.5), 1.0);
        assert!(ease_out_expo(0.2) > 0.7);

        assert_eq!(ease_drawer(-0.1), 0.0);
        assert_eq!(ease_drawer(0.0), 0.0);
        assert_eq!(ease_drawer(1.0), 1.0);
        assert_eq!(ease_drawer(1.2), 1.0);

        let mut prev_expo = 0.0;
        let mut prev_drawer = 0.0;
        for i in 1..=100 {
            let t = i as f32 / 100.0;
            let e = ease_out_expo(t);
            let d = ease_drawer(t);
            assert!(e >= prev_expo, "ease_out_expo non-monotonic at {t}");
            assert!(d >= prev_drawer, "ease_drawer non-monotonic at {t}");
            prev_expo = e;
            prev_drawer = d;
        }
        // Drawer cubic-bezier(0.32, 0.72, 0, 1) accelerates fast early: at t=0.25, y > 0.55
        assert!(ease_drawer(0.25) > 0.55);
    }

    #[test]
    fn rubber_band_offset_resistance_and_cap() {
        assert_eq!(rubber_band_offset(0.0, 72.0), 0.0);
        assert_eq!(rubber_band_offset(10.0, 0.0), 0.0);

        // Near zero, slope is ~0.35x
        let small = rubber_band_offset(1.0, 72.0);
        assert!(small > 0.33 && small < 0.351, "small={small}");

        // Symmetry
        assert!((rubber_band_offset(-50.0, 72.0) + rubber_band_offset(50.0, 72.0)).abs() < 1e-5);

        // Rising resistance: doubling input yields less than double output
        let r1 = rubber_band_offset(100.0, 72.0);
        let r2 = rubber_band_offset(200.0, 72.0);
        assert!(r2 > r1 && r2 < 2.0 * r1);

        // Never exceeds max_stretch
        assert!(rubber_band_offset(100_000.0, 72.0) <= 72.0);
        assert!(rubber_band_offset(-100_000.0, 72.0) >= -72.0);
    }

    #[test]
    fn scroll_physics_bounds_overscroll_and_settle() {
        let mut sp = ScrollPhysics::new();
        sp.set_bounds(1500.0, 500.0);
        assert_eq!(sp.max_scroll, 1000.0);
        assert!(!sp.can_scroll_start());
        assert!(sp.can_scroll_end());

        // Normal scroll inside bounds
        sp.apply_wheel(200.0);
        assert_eq!(sp.target, 200.0);

        // Step until settled
        let mut frames = 0;
        while sp.step(0.016, false) {
            frames += 1;
            assert!(frames < 120, "scroll physics failed to settle");
        }
        assert_eq!(sp.offset, 200.0);
        assert_eq!(sp.velocity, 0.0);
        assert!(sp.can_scroll_start());
        assert!(sp.can_scroll_end());
        // Already settled -> returns false immediately (0% CPU)
        assert!(!sp.step(0.016, false));

        // Overscroll past start
        sp.scroll_to(0.0);
        sp.step(0.016, true); // snap to 0
        for _ in 0..40 {
            sp.apply_wheel(-50.0);
        }
        assert!(sp.target < 0.0);
        assert!(sp.target >= -72.0, "exceeded -72 cap: {}", sp.target);

        // Release overscroll snaps target back into [0, max_scroll]
        sp.release_overscroll();
        assert_eq!(sp.target, 0.0);

        // Overscroll past end
        sp.scroll_to(1000.0);
        sp.step(0.016, true);
        for _ in 0..40 {
            sp.apply_wheel(50.0);
        }
        assert!(sp.target > 1000.0);
        assert!(sp.target <= 1072.0, "exceeded +72 cap: {}", sp.target);
        sp.release_overscroll();
        assert_eq!(sp.target, 1000.0);
    }

    #[test]
    fn scroll_physics_ensure_visible_and_thumb_fraction() {
        let mut sp = ScrollPhysics::new();
        sp.set_bounds(2000.0, 800.0);
        assert_eq!(sp.max_scroll, 1200.0);

        // Already visible item doesn't change target
        sp.ensure_visible(100.0, 260.0, 800.0, 24.0);
        assert_eq!(sp.target, 0.0);

        // Off-screen right item shifts target, NOT offset (no teleport)
        sp.ensure_visible(700.0, 260.0, 800.0, 24.0);
        assert_eq!(sp.target, 184.0);
        assert_eq!(sp.offset, 0.0);

        // Off-screen left item shifts target back
        sp.ensure_visible(100.0, 260.0, 800.0, 24.0);
        assert_eq!(sp.target, 76.0);

        // Thumb fraction
        assert_eq!(sp.thumb_fraction(800.0, 600.0), None);
        sp.scroll_to(0.0);
        sp.step(0.016, true);
        let (start, len) = sp.thumb_fraction(800.0, 2000.0).unwrap();
        assert!((start - 0.0).abs() < 1e-5);
        assert!((len - 0.4).abs() < 1e-5);

        sp.scroll_to(1200.0);
        sp.step(0.016, true);
        let (start_end, len_end) = sp.thumb_fraction(800.0, 2000.0).unwrap();
        assert!((start_end + len_end - 1.0).abs() < 1e-5);
    }
}
