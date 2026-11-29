//! Critically damped spring physics for 120–200ms UI transitions.
//!
//! Honors `reduce_motion` by snapping immediately to the target value.

/// Configuration for a critically damped spring (`zeta = 1.0`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpringConfig {
    /// Approximate settling duration in milliseconds (typically 120–200ms).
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

    /// Smooth 200ms spring for panel slide / layout reflow.
    pub const SMOOTH: Self = Self {
        duration_ms: 200.0,
        epsilon: 0.001,
    };

    /// Natural angular frequency `omega` (rad/s) for a critically damped spring
    /// that settles within ~1% of target in `duration_ms`.
    pub fn omega(self) -> f32 {
        let duration_secs = (self.duration_ms / 1000.0).max(0.01);
        // For critically damped e^(-w*t)*(1 + w*t) ~= 0.01 at w*t ~= 6.64
        6.64 / duration_secs
    }
}

/// Scalar critically damped spring state.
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

    pub fn is_settled(&self, epsilon: f32) -> bool {
        (self.value - self.target).abs() <= epsilon && self.velocity.abs() <= epsilon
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
}
