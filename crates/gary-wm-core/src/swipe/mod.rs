//! Per-device multi-finger horizontal trackpad swipe recognizer for virtual workspace switching.
//!
//! # State Machine (`SwipeRecognizer`)
//!
//! Each physical trackpad (`SwipeDeviceId`) maintains an independent `SwipeState`:
//! - **Idle** (absent from `devices`): no active touches tracked on this device.
//! - **Tracking**: active non-resting touches are anchored per `SwipeTouchId`; waits for
//!   `config.fingers` coherent horizontal non-palm touches.
//! - **Engaged** (when `config.interactive == true`): emits continuous `Move` deltas and EMA
//!   velocity until fingers lift (`Release`) or disqualify (`Cancel`).
//! - **Triggered** (when `config.interactive == false`): one workspace switch has fired for this
//!   physical gesture; latched until all touches lift, cancel, or time out (`INACTIVITY_TIMEOUT`).
//! - **Suppressed**: disqualified (vertical scroll bias, `> config.fingers` non-palm fingers, or
//!   blocked context such as drag / Mission Control / sleep / disabled); latched until lift.
//!
//! All transitions are pure and deterministic; time arrives in `SwipeEvent` and inactivity timers
//! are driven by `TimerKind::SwipeTimeout`.

mod wm;

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use crate::invariant::{InvariantViolation, ensure};
use crate::timer::{Token, Tokens};
use gary_wm_config::Swipe as ConfigSwipe;

/// Inactivity window after which stale tracking/latched state resets to Idle
/// (handles Bluetooth disconnects or macOS native gesture swallows that drop `Ended`).
pub const INACTIVITY_TIMEOUT: Duration = Duration::from_millis(250);
pub const INACTIVITY_TIMEOUT_MS: u64 = 250;
pub const ENGAGE_THRESHOLD: f64 = 0.015;
pub const PER_FINGER_MIN_SHARE: f64 = 0.25;
pub const VERTICAL_DEADZONE: f64 = 0.025;
pub const VERTICAL_SUPPRESS_RATIO: f64 = 0.75;
pub const BOTTOM_EDGE_PALM_Y: f64 = 0.18;
pub const STATIONARY_PALM_TRAVEL: f64 = 0.015;
pub const MAX_FRAME_JUMP: f64 = 0.25;
pub const MAX_TRACKED_TOUCHES: usize = 6;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SwipeDeviceId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SwipeTouchId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwipeDir {
    Prev,
    Next,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SwipeAction {
    Instant(SwipeDir),
    Engage { device: SwipeDeviceId, dx: f64, velocity_x: f64 },
    Move { device: SwipeDeviceId, dx: f64, velocity_x: f64 },
    Release { device: SwipeDeviceId, dx: f64, velocity_x: f64 },
    Cancel { device: SwipeDeviceId },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwipeTouchPhase {
    Active,
    Ended,
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SwipeTouch {
    pub id: SwipeTouchId,
    pub x: f64,
    pub y: f64,
    pub phase: SwipeTouchPhase,
    pub resting: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SwipeConfig {
    pub fingers: usize,
    pub threshold: f64,
    pub natural: bool,
    pub interactive: bool,
}

impl Default for SwipeConfig {
    fn default() -> Self {
        Self { fingers: 3, threshold: 0.08, natural: true, interactive: false }
    }
}

impl From<&ConfigSwipe> for SwipeConfig {
    fn from(s: &ConfigSwipe) -> Self {
        Self { fingers: usize::from(s.fingers).max(2), threshold: s.threshold, natural: s.natural, interactive: false }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TouchTrack {
    start_x: f64,
    start_y: f64,
    last_x: f64,
    last_y: f64,
}

impl TouchTrack {
    fn is_stationary_edge_palm(&self) -> bool {
        let travel = (self.last_x - self.start_x).hypot(self.last_y - self.start_y);
        self.start_y <= BOTTOM_EDGE_PALM_Y && self.last_y <= BOTTOM_EDGE_PALM_Y && travel < STATIONARY_PALM_TRAVEL
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum SwipeState {
    Tracking {
        touches: BTreeMap<SwipeTouchId, TouchTrack>,
        started_at_ms: u64,
        last_frame_ms: u64,
    },
    Engaged {
        touches: BTreeMap<SwipeTouchId, TouchTrack>,
        started_at_ms: u64,
        last_frame_ms: u64,
        last_dx: f64,
        velocity_x: f64,
    },
    Triggered {
        direction: SwipeDir,
        last_frame_ms: u64,
    },
    Suppressed {
        last_frame_ms: u64,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum SwipeEvent {
    Frame { now_ms: u64, device: SwipeDeviceId, touches: Vec<SwipeTouch> },
    Tick { now_ms: u64 },
    ContextBlocked(bool),
    DeviceRemoved(SwipeDeviceId),
    PowerReset,
    TapReset,
}

/// Single-arm inactivity timeout state owned by [`SwipeRecognizer`].
///
/// States:
/// - `Disarmed` — no `TimerKind::SwipeTimeout` is armed.
/// - `Armed { token, deadline_ms }` — one timer is armed for at least one active device;
///   120 Hz frames leave it armed without cancelling/re-arming, and when it fires
///   [`SwipeRecognizer::on_timer`] expires stale devices and re-arms for the remaining
///   window of any still-active device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SwipeTimer {
    #[default]
    Disarmed,
    Armed {
        token: Token,
        deadline_ms: u64,
    },
}

/// Timer effect emitted by [`SwipeRecognizer::sync_timer`] and [`SwipeRecognizer::on_timer`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwipeTimerEffect {
    Arm { token: Token, after: Duration },
    Cancel(Token),
}

#[derive(Debug, Clone, Default)]
pub struct SwipeRecognizer {
    config: SwipeConfig,
    blocked: bool,
    devices: BTreeMap<SwipeDeviceId, SwipeState>,
    timer: SwipeTimer,
}

impl SwipeRecognizer {
    #[must_use]
    pub fn new(config: SwipeConfig) -> Self {
        Self { config, blocked: false, devices: BTreeMap::new(), timer: SwipeTimer::Disarmed }
    }

    pub fn set_config(&mut self, config: SwipeConfig) {
        if self.config != config {
            self.config = config;
            self.devices.clear();
        }
    }

    pub fn set_interactive(&mut self, interactive: bool) {
        if self.config.interactive != interactive {
            self.config.interactive = interactive;
            self.devices.clear();
        }
    }

    #[must_use]
    pub const fn is_interactive(&self) -> bool {
        self.config.interactive
    }

    #[must_use]
    pub fn is_idle(&self) -> bool {
        self.devices.is_empty()
    }

    #[must_use]
    pub const fn timer(&self) -> SwipeTimer {
        self.timer
    }

    /// Reconciles the single-arm inactivity timer with `self.devices`.
    ///
    /// - When idle: cancels any armed timer and transitions to [`SwipeTimer::Disarmed`].
    /// - When active and already armed: does nothing (avoids cancelling & re-arming at 120 Hz).
    /// - When active and disarmed: arms one timer for the earliest device expiry.
    #[must_use]
    pub fn sync_timer(&mut self, now_ms: u64, tokens: &mut Tokens) -> Option<SwipeTimerEffect> {
        if self.devices.is_empty() {
            match std::mem::replace(&mut self.timer, SwipeTimer::Disarmed) {
                SwipeTimer::Armed { token, .. } => Some(SwipeTimerEffect::Cancel(token)),
                SwipeTimer::Disarmed => None,
            }
        } else {
            match self.timer {
                SwipeTimer::Armed { .. } => None,
                SwipeTimer::Disarmed => {
                    let min_last = self.devices.values().map(last_frame_of).min().unwrap_or(now_ms);
                    let remaining_ms = min_last
                        .saturating_add(INACTIVITY_TIMEOUT_MS)
                        .saturating_sub(now_ms)
                        .clamp(1, INACTIVITY_TIMEOUT_MS);
                    let token = tokens.issue();
                    self.timer = SwipeTimer::Armed { token, deadline_ms: now_ms.saturating_add(remaining_ms) };
                    Some(SwipeTimerEffect::Arm { token, after: Duration::from_millis(remaining_ms) })
                }
            }
        }
    }

    /// Handles a fired `TimerKind::SwipeTimeout` if `token` matches the currently armed timer.
    #[must_use]
    pub fn on_timer(
        &mut self,
        now_ms: u64,
        token: Token,
        tokens: &mut Tokens,
    ) -> (Option<SwipeAction>, Option<SwipeTimerEffect>) {
        if !matches!(self.timer, SwipeTimer::Armed { token: armed, .. } if armed == token) {
            return (None, None);
        }
        self.timer = SwipeTimer::Disarmed;
        let action = self.step_action(SwipeEvent::Tick { now_ms });
        let timer_fx = self.sync_timer(now_ms, tokens);
        (action, timer_fx)
    }

    pub fn check_timer_invariants(&self, tokens: &Tokens) -> Result<(), InvariantViolation> {
        const S: &str = "SwipeRecognizer";
        match self.timer {
            SwipeTimer::Disarmed => Ok(()),
            SwipeTimer::Armed { token, .. } => {
                ensure(!self.devices.is_empty(), S, || "swipe timer armed while idle".into())?;
                ensure(tokens.issued(token), S, || "swipe timer token was not issued".into())
            }
        }
    }

    pub fn check_invariants(&self) -> Result<(), InvariantViolation> {
        const S: &str = "SwipeRecognizer";
        ensure(
            self.config.fingers >= 2 && self.config.threshold.is_finite() && self.config.threshold > 0.0,
            S,
            || "invalid swipe config".into(),
        )?;
        if self.devices.is_empty() {
            ensure(self.timer == SwipeTimer::Disarmed, S, || "swipe timer armed while idle".into())?;
        }
        for (dev, state) in &self.devices {
            match state {
                SwipeState::Tracking { touches, started_at_ms, last_frame_ms } => {
                    check_tracks(S, *dev, touches, *started_at_ms, *last_frame_ms)?;
                }
                SwipeState::Engaged { touches, started_at_ms, last_frame_ms, last_dx, velocity_x } => {
                    ensure(self.config.interactive, S, || "Engaged while interactive is false".into())?;
                    check_tracks(S, *dev, touches, *started_at_ms, *last_frame_ms)?;
                    ensure(last_dx.is_finite() && velocity_x.is_finite(), S, || {
                        format!("device {dev:?} Engaged has non-finite kinematics")
                    })?;
                }
                SwipeState::Triggered { .. } => {
                    ensure(!self.config.interactive, S, || "Triggered while interactive is true".into())?;
                }
                SwipeState::Suppressed { .. } => {}
            }
        }
        Ok(())
    }

    pub fn step(&mut self, event: SwipeEvent) -> Option<SwipeDir> {
        match self.step_action(event) {
            Some(SwipeAction::Instant(dir)) => Some(dir),
            Some(
                SwipeAction::Engage { .. }
                | SwipeAction::Move { .. }
                | SwipeAction::Release { .. }
                | SwipeAction::Cancel { .. },
            )
            | None => None,
        }
    }

    pub fn step_action(&mut self, event: SwipeEvent) -> Option<SwipeAction> {
        match event {
            SwipeEvent::PowerReset | SwipeEvent::TapReset => {
                let engaged = self.first_engaged_device();
                self.devices.clear();
                engaged.map(|device| SwipeAction::Cancel { device })
            }
            SwipeEvent::ContextBlocked(blocked) => {
                self.blocked = blocked;
                if blocked {
                    let engaged = self.first_engaged_device();
                    for st in self.devices.values_mut() {
                        let last_frame_ms = last_frame_of(st);
                        *st = SwipeState::Suppressed { last_frame_ms };
                    }
                    return engaged.map(|device| SwipeAction::Cancel { device });
                }
                None
            }
            SwipeEvent::DeviceRemoved(removed) => {
                let prev = self.devices.remove(&removed);
                match prev {
                    Some(SwipeState::Engaged { last_dx, .. }) => {
                        Some(SwipeAction::Release { device: removed, dx: last_dx, velocity_x: 0.0 })
                    }
                    _ => None,
                }
            }
            SwipeEvent::Tick { now_ms } => {
                let mut expired_engaged = None;
                self.devices.retain(|&dev, st| {
                    let alive = now_ms.saturating_sub(last_frame_of(st)) < INACTIVITY_TIMEOUT_MS;
                    if !alive
                        && expired_engaged.is_none()
                        && let SwipeState::Engaged { last_dx, .. } = st
                    {
                        expired_engaged = Some((dev, *last_dx));
                    }
                    alive
                });
                expired_engaged.map(|(device, dx)| SwipeAction::Release { device, dx, velocity_x: 0.0 })
            }
            SwipeEvent::Frame { now_ms, device, touches } => self.on_frame(now_ms, device, &touches),
        }
    }

    fn first_engaged_device(&self) -> Option<SwipeDeviceId> {
        self.devices.iter().find_map(|(&dev, st)| matches!(st, SwipeState::Engaged { .. }).then_some(dev))
    }

    fn on_frame(&mut self, now_ms: u64, device: SwipeDeviceId, raw: &[SwipeTouch]) -> Option<SwipeAction> {
        let cancelled = raw.iter().any(|t| t.phase == SwipeTouchPhase::Cancelled);
        let active: Vec<SwipeTouch> = raw
            .iter()
            .copied()
            .filter(|t| {
                t.phase == SwipeTouchPhase::Active
                    && !t.resting
                    && t.x.is_finite()
                    && t.y.is_finite()
                    && (0.0..=1.0).contains(&t.x)
                    && (0.0..=1.0).contains(&t.y)
            })
            .collect();

        let prev = self.devices.remove(&device);
        if let Some(st) = &prev
            && now_ms.saturating_sub(last_frame_of(st)) >= INACTIVITY_TIMEOUT_MS
        {
            if let SwipeState::Engaged { last_dx, .. } = st {
                let _ = self.on_idle_frame(now_ms, device, &active);
                return Some(SwipeAction::Release { device, dx: *last_dx, velocity_x: 0.0 });
            }
            return if cancelled && active.is_empty() { None } else { self.on_idle_frame(now_ms, device, &active) };
        }

        if cancelled && active.is_empty() {
            return match prev {
                Some(SwipeState::Engaged { .. }) => Some(SwipeAction::Cancel { device }),
                _ => None,
            };
        }

        match prev {
            None => self.on_idle_frame(now_ms, device, &active),
            Some(SwipeState::Triggered { direction, last_frame_ms }) => {
                if !active.is_empty() {
                    self.devices
                        .insert(device, SwipeState::Triggered { direction, last_frame_ms: now_ms.max(last_frame_ms) });
                }
                None
            }
            Some(SwipeState::Suppressed { last_frame_ms }) => {
                if !active.is_empty() {
                    self.devices.insert(device, SwipeState::Suppressed { last_frame_ms: now_ms.max(last_frame_ms) });
                }
                None
            }
            Some(SwipeState::Tracking { touches, started_at_ms, last_frame_ms }) => {
                self.on_tracking_frame(now_ms.max(last_frame_ms), device, touches, started_at_ms, &active)
            }
            Some(SwipeState::Engaged { touches, started_at_ms, last_frame_ms, last_dx, velocity_x }) => self
                .on_engaged_frame(
                    now_ms.max(last_frame_ms),
                    last_frame_ms,
                    device,
                    touches,
                    started_at_ms,
                    last_dx,
                    velocity_x,
                    &active,
                ),
        }
    }

    fn on_idle_frame(&mut self, now_ms: u64, device: SwipeDeviceId, active: &[SwipeTouch]) -> Option<SwipeAction> {
        if active.is_empty() {
            return None;
        }
        if self.blocked || active.len() > MAX_TRACKED_TOUCHES {
            self.devices.insert(device, SwipeState::Suppressed { last_frame_ms: now_ms });
            return None;
        }
        let map = fresh_tracks(active);
        let non_palm = map.values().filter(|tr| !tr.is_stationary_edge_palm()).count();
        if non_palm > self.config.fingers {
            self.devices.insert(device, SwipeState::Suppressed { last_frame_ms: now_ms });
            return None;
        }
        self.devices
            .insert(device, SwipeState::Tracking { touches: map, started_at_ms: now_ms, last_frame_ms: now_ms });
        None
    }

    fn on_tracking_frame(
        &mut self,
        frame_ts: u64,
        device: SwipeDeviceId,
        mut touches: BTreeMap<SwipeTouchId, TouchTrack>,
        started_at_ms: u64,
        active: &[SwipeTouch],
    ) -> Option<SwipeAction> {
        if active.is_empty() {
            return None;
        }
        if self.blocked || active.len() > MAX_TRACKED_TOUCHES {
            self.devices.insert(device, SwipeState::Suppressed { last_frame_ms: frame_ts });
            return None;
        }

        let jumped = active.iter().any(|t| {
            touches.get(&t.id).is_some_and(|prev| (t.x - prev.last_x).hypot(t.y - prev.last_y) > MAX_FRAME_JUMP)
        });
        if jumped {
            self.devices.insert(
                device,
                SwipeState::Tracking {
                    touches: fresh_tracks(active),
                    started_at_ms: frame_ts,
                    last_frame_ms: frame_ts,
                },
            );
            return None;
        }

        update_tracks(&mut touches, active);

        let candidates: Vec<&TouchTrack> = touches.values().filter(|tr| !tr.is_stationary_edge_palm()).collect();
        if candidates.len() > self.config.fingers {
            self.devices.insert(device, SwipeState::Suppressed { last_frame_ms: frame_ts });
            return None;
        }
        if candidates.len() < self.config.fingers {
            self.devices.insert(device, SwipeState::Tracking { touches, started_at_ms, last_frame_ms: frame_ts });
            return None;
        }

        let n = candidates.len() as f64;
        let mean_dx = candidates.iter().map(|t| t.last_x - t.start_x).sum::<f64>() / n;
        let mean_dy = candidates.iter().map(|t| t.last_y - t.start_y).sum::<f64>() / n;

        if mean_dy.abs() > VERTICAL_DEADZONE && mean_dy.abs() > mean_dx.abs() * VERTICAL_SUPPRESS_RATIO {
            self.devices.insert(device, SwipeState::Suppressed { last_frame_ms: frame_ts });
            return None;
        }

        if self.config.interactive {
            let engage_thresh = ENGAGE_THRESHOLD.min(self.config.threshold);
            let min_each = engage_thresh * PER_FINGER_MIN_SHARE;
            let coherent = mean_dx.abs() >= engage_thresh
                && mean_dx.abs() > mean_dy.abs()
                && candidates.iter().all(|tr| {
                    let dx = tr.last_x - tr.start_x;
                    dx.signum() == mean_dx.signum() && dx.abs() >= min_each
                });
            if coherent {
                let dt_s = (frame_ts.saturating_sub(started_at_ms) as f64 / 1000.0).max(0.016);
                let velocity_x = (mean_dx / dt_s).clamp(-10.0, 10.0);
                self.devices.insert(
                    device,
                    SwipeState::Engaged {
                        touches,
                        started_at_ms,
                        last_frame_ms: frame_ts,
                        last_dx: mean_dx,
                        velocity_x,
                    },
                );
                return Some(SwipeAction::Engage { device, dx: mean_dx, velocity_x });
            }
            self.devices.insert(device, SwipeState::Tracking { touches, started_at_ms, last_frame_ms: frame_ts });
            return None;
        }

        let min_each = self.config.threshold * PER_FINGER_MIN_SHARE;
        let coherent = mean_dx.abs() >= self.config.threshold
            && candidates.iter().all(|tr| {
                let dx = tr.last_x - tr.start_x;
                dx.signum() == mean_dx.signum() && dx.abs() >= min_each
            });

        if coherent {
            let swiped_right = mean_dx > 0.0;
            let dir = match (swiped_right, self.config.natural) {
                (true, true) | (false, false) => SwipeDir::Prev,
                (false, true) | (true, false) => SwipeDir::Next,
            };
            self.devices.insert(device, SwipeState::Triggered { direction: dir, last_frame_ms: frame_ts });
            Some(SwipeAction::Instant(dir))
        } else {
            self.devices.insert(device, SwipeState::Tracking { touches, started_at_ms, last_frame_ms: frame_ts });
            None
        }
    }

    #[expect(clippy::too_many_arguments, reason = "explicit state fields for engaged frame update")]
    fn on_engaged_frame(
        &mut self,
        frame_ts: u64,
        prev_ts: u64,
        device: SwipeDeviceId,
        mut touches: BTreeMap<SwipeTouchId, TouchTrack>,
        started_at_ms: u64,
        last_dx: f64,
        prev_velocity: f64,
        active: &[SwipeTouch],
    ) -> Option<SwipeAction> {
        if active.is_empty() {
            return Some(SwipeAction::Release { device, dx: last_dx, velocity_x: prev_velocity });
        }
        if self.blocked || active.len() > MAX_TRACKED_TOUCHES {
            self.devices.insert(device, SwipeState::Suppressed { last_frame_ms: frame_ts });
            return Some(SwipeAction::Cancel { device });
        }

        let jumped = active.iter().any(|t| {
            touches.get(&t.id).is_some_and(|prev| (t.x - prev.last_x).hypot(t.y - prev.last_y) > MAX_FRAME_JUMP)
        });
        if jumped {
            self.devices.insert(device, SwipeState::Suppressed { last_frame_ms: frame_ts });
            return Some(SwipeAction::Release { device, dx: last_dx, velocity_x: 0.0 });
        }

        update_tracks(&mut touches, active);
        let candidates: Vec<&TouchTrack> = touches.values().filter(|tr| !tr.is_stationary_edge_palm()).collect();
        if candidates.len() != self.config.fingers {
            // Finger lifted or extra finger added -> finish this swipe cleanly and suppress
            // remaining trailing touches until full lift.
            self.devices.insert(device, SwipeState::Suppressed { last_frame_ms: frame_ts });
            return Some(SwipeAction::Release { device, dx: last_dx, velocity_x: prev_velocity });
        }

        let n = candidates.len() as f64;
        let mean_dx = candidates.iter().map(|t| t.last_x - t.start_x).sum::<f64>() / n;
        let dt_ms = frame_ts.saturating_sub(prev_ts);
        let velocity_x = if (2..=250).contains(&dt_ms) {
            let inst_v = ((mean_dx - last_dx) / (dt_ms as f64 / 1000.0)).clamp(-12.0, 12.0);
            0.45 * prev_velocity + 0.55 * inst_v
        } else {
            prev_velocity
        };

        self.devices.insert(
            device,
            SwipeState::Engaged { touches, started_at_ms, last_frame_ms: frame_ts, last_dx: mean_dx, velocity_x },
        );
        Some(SwipeAction::Move { device, dx: mean_dx, velocity_x })
    }
}

fn check_tracks(
    owner: &'static str,
    dev: SwipeDeviceId,
    touches: &BTreeMap<SwipeTouchId, TouchTrack>,
    started_at_ms: u64,
    last_frame_ms: u64,
) -> Result<(), InvariantViolation> {
    ensure(!touches.is_empty(), owner, || format!("device {dev:?} has zero touches"))?;
    ensure(touches.len() <= MAX_TRACKED_TOUCHES, owner, || format!("device {dev:?} exceeded max tracked touches"))?;
    ensure(last_frame_ms >= started_at_ms, owner, || format!("device {dev:?} last_frame_ms < started_at_ms"))?;
    for (id, t) in touches {
        let ok = (0.0..=1.0).contains(&t.start_x)
            && (0.0..=1.0).contains(&t.start_y)
            && (0.0..=1.0).contains(&t.last_x)
            && (0.0..=1.0).contains(&t.last_y);
        ensure(ok, owner, || format!("device {dev:?} touch {id:?} out of [0,1] bounds"))?;
    }
    Ok(())
}

fn update_tracks(touches: &mut BTreeMap<SwipeTouchId, TouchTrack>, active: &[SwipeTouch]) {
    let active_ids: BTreeSet<SwipeTouchId> = active.iter().map(|t| t.id).collect();
    touches.retain(|id, _| active_ids.contains(id));
    for t in active {
        touches
            .entry(t.id)
            .and_modify(|tr| {
                tr.last_x = t.x;
                tr.last_y = t.y;
            })
            .or_insert(TouchTrack { start_x: t.x, start_y: t.y, last_x: t.x, last_y: t.y });
    }
}

const fn last_frame_of(st: &SwipeState) -> u64 {
    match *st {
        SwipeState::Tracking { last_frame_ms, .. }
        | SwipeState::Engaged { last_frame_ms, .. }
        | SwipeState::Triggered { last_frame_ms, .. }
        | SwipeState::Suppressed { last_frame_ms } => last_frame_ms,
    }
}

fn fresh_tracks(active: &[SwipeTouch]) -> BTreeMap<SwipeTouchId, TouchTrack> {
    active.iter().map(|t| (t.id, TouchTrack { start_x: t.x, start_y: t.y, last_x: t.x, last_y: t.y })).collect()
}
