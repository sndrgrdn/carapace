use gary_wm_types::Rect;

use crate::swift;

pub const MAX_SUBSTEPS: u64 = 1 << 20;
pub const MAX_STEP_SECS: f64 = 1.0 / 30.0;
const INT_LIMIT: f64 = 9_223_372_036_854_775_808.0;

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct AnimationClock {
    last_step: Option<f64>,
}

impl AnimationClock {
    #[must_use]
    pub const fn new() -> Self {
        Self { last_step: None }
    }

    pub fn advance(&mut self, now: f64, first_step: f64) -> f64 {
        let Some(last) = self.last_step else {
            if now.is_finite() {
                self.last_step = Some(now);
            }
            return if first_step.is_nan() {
                0.0
            } else {
                first_step.clamp(0.0, MAX_STEP_SECS)
            };
        };
        if !now.is_finite() {
            return if now.is_sign_positive() && now.is_infinite() {
                MAX_STEP_SECS
            } else {
                0.0
            };
        }
        let latest = if now > last { now } else { last };
        self.last_step = Some(latest);
        (now - last).clamp(0.0, MAX_STEP_SECS)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spring {
    pub stiffness: f64,
    pub friction: f64,
}

impl Spring {
    #[must_use]
    pub fn new(response: f64, damping: f64) -> Self {
        let omega = 2.0 * std::f64::consts::PI / swift::max(response, 0.001);
        // Keep omega's NaN payload deterministic across targets; pinned by properties.rs.
        let friction = if omega.is_nan() {
            omega
        } else {
            2.0 * damping * omega
        };
        Self {
            stiffness: omega * omega,
            friction,
        }
    }

    pub fn step(&self, value: &mut f64, velocity: &mut f64, target: f64, dt: f64) {
        let limit = 0.5 / swift::max(self.stiffness.sqrt(), self.friction);
        let count = (dt / limit).ceil();
        if !(-INT_LIMIT..INT_LIMIT).contains(&count) {
            (*value, *velocity) = (target, 0.0);
            return;
        }
        let steps: u64 = if count < 1.0 { 1 } else { count as u64 };
        let h = dt / steps as f64;
        for _ in 0..steps.min(MAX_SUBSTEPS) {
            let before = (value.to_bits(), velocity.to_bits());
            *velocity += (self.stiffness * (target - *value) - self.friction * *velocity) * h;
            *value += *velocity * h;
            if (value.to_bits(), velocity.to_bits()) == before {
                return;
            }
        }
        if steps > MAX_SUBSTEPS {
            (*value, *velocity) = (target, 0.0);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrameAnimation {
    target: Rect,
    value: [f64; 4],
    velocity: [f64; 4],
    age: f64,
}

impl FrameAnimation {
    #[must_use]
    pub fn new(start: Rect, target: Rect) -> Self {
        Self {
            target,
            value: components(start),
            velocity: [0.0; 4],
            age: 0.0,
        }
    }
    #[must_use]
    pub const fn target(&self) -> Rect {
        self.target
    }
    #[must_use]
    pub const fn value(&self) -> [f64; 4] {
        self.value
    }
    #[must_use]
    pub const fn velocity(&self) -> [f64; 4] {
        self.velocity
    }
    #[must_use]
    pub const fn age(&self) -> f64 {
        self.age
    }
    #[must_use]
    pub fn frame(&self) -> Rect {
        let [x, y, w, h] = self.value;
        Rect::new(x.round(), y.round(), w.round(), h.round())
    }
    pub fn retarget(&mut self, new: Rect) {
        if new != self.target {
            self.target = new;
            self.age = 0.0;
            debug_assert_eq!(self.check_invariants(), Ok(()));
        }
    }
    pub fn step(&mut self, spring: &Spring, dt: f64, timeout: f64) -> bool {
        if dt >= 0.0 {
            self.age += dt;
        }
        let goal = components(self.target);
        for i in 0..4 {
            spring.step(&mut self.value[i], &mut self.velocity[i], goal[i], dt);
        }
        let settled =
            (0..4).all(|i| (self.value[i] - goal[i]).abs() < 0.5 && self.velocity[i].abs() < 10.0);
        let done = settled || self.age >= timeout;
        if done {
            (self.value, self.velocity) = (goal, [0.0; 4]);
        }
        debug_assert_eq!(self.check_invariants(), Ok(()));
        done
    }
    pub fn check_invariants(&self) -> Result<(), crate::InvariantViolation> {
        (self.age >= 0.0)
            .then_some(())
            .ok_or(crate::InvariantViolation::NegativeAge)
    }
}

fn components(r: Rect) -> [f64; 4] {
    [r.min_x(), r.min_y(), r.width(), r.height()]
}
