//! Explicit 120fps GPU-curtain swipe transition state machine with hidden pre-commit.
//!
//! # State Machine (`SwipeTransition`)
//!
//! ```text
//! Idle
//!   ├─ Begin { session, dx, velocity_x } ─► Capturing { session, capture_id, .. }
//!   │                                          ├─ CaptureFinished(ok=true, !released) ─► Dragging
//!   │                                          ├─ CaptureFinished(ok=true, released)  ─► Settling | Cancelling
//!   │                                          └─ CaptureFinished(ok=false) | Timeout ─► Idle (+ InstantFallback if committed)
//!   │
//!   ├─ Dragging { session, offset, base_offset, velocity }
//!   │    ├─ Move    ─► Dragging (UpdateOverlay)
//!   │    ├─ Release ─► Settling (StartPreCommit) | Cancelling
//!   │    └─ Cancel  ─► Cancelling
//!   │
//!   ├─ Settling { session, target, target_ws, offset, velocity, pre_commit, .. }
//!   │    ├─ Tick          ─► spring toward ±1.0; when spring & pre_commit done (or cap) ─► Idle (HideOverlay + RefreshSnapshot)
//!   │    ├─ PreCommitDone ─► marks pre_commit = Done (completes immediately if spring already settled)
//!   │    └─ Timeout       ─► Idle (HideOverlay + RefreshSnapshot)
//!   │
//!   ├─ Cancelling { session, offset, velocity, .. }
//!   │    ├─ Begin (same display & origin) ─► Dragging (mid-flight re-grab at current offset!)
//!   │    ├─ Tick                          ─► spring toward 0.0; when settled (or cap) ─► Idle (HideOverlay)
//!   │    └─ Timeout                       ─► Idle (HideOverlay)
//!   │
//!   └─ Any state + Abort ─► Idle (HideOverlay if overlay was shown)
//! ```

use std::time::Duration;

use crate::model::DisplayUuid;
use gary_wm_config::WorkspaceNumber;
use gary_wm_types::Rect;

use crate::effect::SwipeOverlayCommand;
use crate::invariant::{InvariantViolation, ensure};
use crate::swipe::SwipeDir;
use crate::time::Instant;
use crate::timer::Token;

/// Trackpad-width-to-workspace-width gain (~38% trackpad width = 1 full workspace).
pub const SWIPE_GAIN: f64 = 2.6;
/// Critically damped spring angular frequency (rad/s, ~180ms settle).
pub const SPRING_OMEGA: f64 = 28.0;
/// Position tolerance (fraction of screen width) to treat the spring as settled.
pub const SETTLE_POS_EPS: f64 = 0.002;
/// Velocity tolerance (workspace units / sec) to treat the spring as settled.
pub const SETTLE_VEL_EPS: f64 = 0.02;
/// Maximum rubber-band overscroll distance at boundary workspaces (fraction of screen width).
pub const RUBBER_BAND_MAX: f64 = 0.22;
/// Logarithmic stiffness of boundary rubber-banding.
pub const RUBBER_BAND_STIFFNESS: f64 = 3.0;
/// Release velocity lookahead window for flick commitment (seconds).
pub const VELOCITY_LOOKAHEAD_S: f64 = 0.12;
/// Projected offset threshold on flick release.
pub const COMMIT_PROJECTED_THRESHOLD: f64 = 0.26;
/// Static position threshold on slow release.
pub const COMMIT_OFFSET_THRESHOLD: f64 = 0.36;
/// Maximum clamped frame step to guard against clock jumps.
pub const MAX_SPRING_DT_S: f64 = 1.0 / 30.0;
/// Maximum wait for outgoing workspace capture before falling back cleanly.
pub const CAPTURE_TIMEOUT: Duration = Duration::from_millis(150);
/// Maximum time the curtain waits for background AX pre-commit after spring lands.
pub const PRE_COMMIT_DEADLINE: Duration = Duration::from_millis(260);
/// Hard cap on any settling or cancelling animation so the overlay can never get stuck.
pub const MAX_SETTLE_DURATION: Duration = Duration::from_millis(650);

/// Unique identifier for an in-flight workspace screenshot capture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CaptureId(pub Token);

/// Immutable display and neighbor snapshot for one interactive swipe transition.
#[derive(Debug, Clone, PartialEq)]
pub struct SwipeSession {
    pub display: DisplayUuid,
    pub viewport: Rect,
    pub scale: f64,
    pub origin: WorkspaceNumber,
    pub prev: Option<WorkspaceNumber>,
    pub next: Option<WorkspaceNumber>,
    pub natural: bool,
}

impl SwipeSession {
    fn valid(&self) -> bool {
        let v = self.viewport;
        !v.is_null()
            && v.origin.x.is_finite()
            && v.origin.y.is_finite()
            && v.size.width.is_finite()
            && v.size.height.is_finite()
            && v.size.width > 0.0
            && v.size.height > 0.0
            && self.scale.is_finite()
            && self.scale > 0.0
            && (self.prev.is_some() || self.next.is_some())
            && self.prev != Some(self.origin)
            && self.next != Some(self.origin)
    }
}

/// Progress of the hidden workspace switch running behind the opaque curtain during `Settling`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreCommit {
    InFlight { started_at: Instant },
    Done,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub enum TransitionState {
    #[default]
    Idle,
    Capturing {
        session: SwipeSession,
        capture_id: CaptureId,
        raw_offset: f64,
        velocity: f64,
        released: bool,
        started_at: Instant,
    },
    Dragging {
        session: SwipeSession,
        offset: f64,
        base_offset: f64,
        velocity: f64,
    },
    Settling {
        session: SwipeSession,
        target: SwipeDir,
        target_ws: WorkspaceNumber,
        offset: f64,
        velocity: f64,
        pre_commit: PreCommit,
        started_at: Instant,
        last_tick: Instant,
    },
    Cancelling {
        session: SwipeSession,
        offset: f64,
        velocity: f64,
        started_at: Instant,
        last_tick: Instant,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum TransitionEvent {
    Begin { now: Instant, session: SwipeSession, capture_id: CaptureId, dx: f64, velocity_x: f64 },
    Move { dx: f64, velocity_x: f64 },
    Release { now: Instant, dx: f64, velocity_x: f64 },
    Cancel { now: Instant },
    CaptureFinished { now: Instant, id: CaptureId, ok: bool },
    Tick { now: Instant },
    PreCommitDone { now: Instant },
    Timeout { now: Instant },
    Abort,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TransitionEffect {
    CaptureCurrent { id: CaptureId, display: DisplayUuid, viewport: Rect, scale: f64, workspace: WorkspaceNumber },
    Overlay(SwipeOverlayCommand),
    StartPreCommit { workspace: WorkspaceNumber },
    InstantFallback { workspace: WorkspaceNumber },
    RefreshSnapshot { display: DisplayUuid, viewport: Rect, scale: f64, workspace: WorkspaceNumber },
    ArmTimeout(Duration),
    CancelTimeout,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct SwipeTransition {
    state: TransitionState,
}

impl SwipeTransition {
    #[must_use]
    pub const fn new() -> Self {
        Self { state: TransitionState::Idle }
    }

    #[must_use]
    pub const fn state(&self) -> &TransitionState {
        &self.state
    }

    #[must_use]
    pub const fn is_idle(&self) -> bool {
        matches!(self.state, TransitionState::Idle)
    }

    #[must_use]
    pub const fn overlay_visible(&self) -> bool {
        matches!(
            self.state,
            TransitionState::Dragging { .. } | TransitionState::Settling { .. } | TransitionState::Cancelling { .. }
        )
    }

    #[must_use]
    pub const fn needs_display_link(&self) -> bool {
        matches!(self.state, TransitionState::Settling { .. } | TransitionState::Cancelling { .. })
    }

    #[must_use]
    pub const fn is_pre_committing(&self) -> bool {
        matches!(self.state, TransitionState::Settling { pre_commit: PreCommit::InFlight { .. }, .. })
    }

    pub fn check_invariants(&self) -> Result<(), InvariantViolation> {
        const S: &str = "SwipeTransition";
        let max_bound = 1.0 + RUBBER_BAND_MAX + 1e-6;
        match &self.state {
            TransitionState::Idle => Ok(()),
            TransitionState::Capturing { session, raw_offset, velocity, .. } => {
                ensure(session.valid(), S, || "Capturing has invalid session".into())?;
                ensure(raw_offset.is_finite() && velocity.is_finite(), S, || {
                    "Capturing has non-finite kinematics".into()
                })
            }
            TransitionState::Dragging { session, offset, base_offset, velocity } => {
                ensure(session.valid(), S, || "Dragging has invalid session".into())?;
                ensure(
                    offset.is_finite() && base_offset.is_finite() && velocity.is_finite() && offset.abs() <= max_bound,
                    S,
                    || format!("Dragging offset/velocity out of bounds: offset={offset}, vel={velocity}"),
                )
            }
            TransitionState::Settling {
                session, target, target_ws, offset, velocity, started_at, last_tick, ..
            } => {
                ensure(session.valid(), S, || "Settling has invalid session".into())?;
                let expected = match target {
                    SwipeDir::Prev => session.prev,
                    SwipeDir::Next => session.next,
                };
                ensure(expected == Some(*target_ws), S, || {
                    "Settling target_ws does not match session neighbor".into()
                })?;
                ensure(offset.is_finite() && velocity.is_finite(), S, || "Settling has non-finite kinematics".into())?;
                ensure(*last_tick >= *started_at, S, || "Settling last_tick < started_at".into())
            }
            TransitionState::Cancelling { session, offset, velocity, started_at, last_tick } => {
                ensure(session.valid(), S, || "Cancelling has invalid session".into())?;
                ensure(offset.is_finite() && velocity.is_finite(), S, || {
                    "Cancelling has non-finite kinematics".into()
                })?;
                ensure(*last_tick >= *started_at, S, || "Cancelling last_tick < started_at".into())
            }
        }
    }

    pub fn step(&mut self, event: TransitionEvent) -> Vec<TransitionEffect> {
        let prev = std::mem::replace(&mut self.state, TransitionState::Idle);
        let (next, effects) = step_inner(prev, event);
        self.state = next;
        effects
    }
}

fn step_inner(state: TransitionState, event: TransitionEvent) -> (TransitionState, Vec<TransitionEffect>) {
    match (state, event) {
        // Hard abort from any state tears down the overlay and cancels any timeout.
        (TransitionState::Idle, TransitionEvent::Abort) => (TransitionState::Idle, Vec::new()),
        (TransitionState::Capturing { .. }, TransitionEvent::Abort) => {
            (TransitionState::Idle, vec![TransitionEffect::CancelTimeout])
        }
        (
            TransitionState::Dragging { .. } | TransitionState::Settling { .. } | TransitionState::Cancelling { .. },
            TransitionEvent::Abort,
        ) => (
            TransitionState::Idle,
            vec![TransitionEffect::Overlay(SwipeOverlayCommand::Hide), TransitionEffect::CancelTimeout],
        ),

        // Begin from Idle -> Capturing.
        (TransitionState::Idle, TransitionEvent::Begin { now, session, capture_id, dx, velocity_x }) => {
            if !session.valid() {
                return (TransitionState::Idle, Vec::new());
            }
            let (raw_offset, velocity) = scale_kinematics(dx, velocity_x, session.natural);
            let fx = vec![
                TransitionEffect::CaptureCurrent {
                    id: capture_id,
                    display: session.display.clone(),
                    viewport: session.viewport,
                    scale: session.scale,
                    workspace: session.origin,
                },
                TransitionEffect::ArmTimeout(CAPTURE_TIMEOUT),
            ];
            (
                TransitionState::Capturing {
                    session,
                    capture_id,
                    raw_offset,
                    velocity,
                    released: false,
                    started_at: now,
                },
                fx,
            )
        }

        // Mid-flight re-grab during Cancelling on the same display and origin: catch seamlessly!
        (
            TransitionState::Cancelling { session, offset, velocity: cur_vel, started_at, last_tick },
            TransitionEvent::Begin { session: new_session, dx, velocity_x, .. },
        ) => {
            if new_session.valid() && new_session.display == session.display && new_session.origin == session.origin {
                let (delta, velocity) = scale_kinematics(dx, velocity_x, session.natural);
                let base_offset = offset.clamp(-1.0 - RUBBER_BAND_MAX, 1.0 + RUBBER_BAND_MAX);
                let next_offset = apply_bounds(base_offset + delta, session.prev.is_some(), session.next.is_some());
                (
                    TransitionState::Dragging { session, offset: next_offset, base_offset, velocity },
                    vec![
                        TransitionEffect::CancelTimeout,
                        TransitionEffect::Overlay(SwipeOverlayCommand::Update { offset: next_offset }),
                    ],
                )
            } else {
                (TransitionState::Cancelling { session, offset, velocity: cur_vel, started_at, last_tick }, Vec::new())
            }
        }

        // Ignore Begin while already Capturing, Dragging, or Settling.
        (
            st @ (TransitionState::Capturing { .. }
            | TransitionState::Dragging { .. }
            | TransitionState::Settling { .. }),
            TransitionEvent::Begin { .. },
        ) => (st, Vec::new()),

        // Capturing: track live finger movement & release until snapshot lands.
        (
            TransitionState::Capturing { session, capture_id, raw_offset: _, velocity: _, released, started_at },
            TransitionEvent::Move { dx, velocity_x },
        ) => {
            let (raw_offset, velocity) = scale_kinematics(dx, velocity_x, session.natural);
            (TransitionState::Capturing { session, capture_id, raw_offset, velocity, released, started_at }, Vec::new())
        }
        (
            TransitionState::Capturing { session, capture_id, raw_offset: _, velocity: _, released: _, started_at },
            TransitionEvent::Release { dx, velocity_x, .. },
        ) => {
            let (raw_offset, velocity) = scale_kinematics(dx, velocity_x, session.natural);
            (
                TransitionState::Capturing { session, capture_id, raw_offset, velocity, released: true, started_at },
                Vec::new(),
            )
        }
        (TransitionState::Capturing { .. }, TransitionEvent::Cancel { .. }) => {
            (TransitionState::Idle, vec![TransitionEffect::CancelTimeout])
        }
        (
            TransitionState::Capturing { session, capture_id, raw_offset, velocity, released, started_at },
            TransitionEvent::CaptureFinished { now, id, ok },
        ) => {
            if id != capture_id {
                return (
                    TransitionState::Capturing { session, capture_id, raw_offset, velocity, released, started_at },
                    Vec::new(),
                );
            }
            let offset = apply_bounds(raw_offset, session.prev.is_some(), session.next.is_some());
            if !ok {
                let mut fx = vec![TransitionEffect::CancelTimeout];
                if released && let Some((_, ws)) = decide_commit(offset, velocity, &session) {
                    fx.push(TransitionEffect::InstantFallback { workspace: ws });
                }
                return (TransitionState::Idle, fx);
            }
            let show = TransitionEffect::Overlay(SwipeOverlayCommand::Show {
                display: session.display.clone(),
                viewport: session.viewport,
                scale: session.scale,
                origin: session.origin,
                prev: session.prev,
                next: session.next,
                offset,
            });
            if released {
                begin_release(now, session, offset, velocity, Some(show))
            } else {
                (
                    TransitionState::Dragging { session, offset, base_offset: 0.0, velocity },
                    vec![TransitionEffect::CancelTimeout, show],
                )
            }
        }
        (
            TransitionState::Capturing { session, raw_offset, velocity, released, .. },
            TransitionEvent::Timeout { .. },
        ) => {
            let offset = apply_bounds(raw_offset, session.prev.is_some(), session.next.is_some());
            let mut fx = Vec::new();
            if released && let Some((_, ws)) = decide_commit(offset, velocity, &session) {
                fx.push(TransitionEffect::InstantFallback { workspace: ws });
            }
            (TransitionState::Idle, fx)
        }

        // Dragging: 1:1 finger tracking.
        (
            TransitionState::Dragging { session, offset: _, base_offset, velocity: _ },
            TransitionEvent::Move { dx, velocity_x },
        ) => {
            let (delta, velocity) = scale_kinematics(dx, velocity_x, session.natural);
            let offset = apply_bounds(base_offset + delta, session.prev.is_some(), session.next.is_some());
            (
                TransitionState::Dragging { session, offset, base_offset, velocity },
                vec![TransitionEffect::Overlay(SwipeOverlayCommand::Update { offset })],
            )
        }
        (
            TransitionState::Dragging { session, offset: _, base_offset, velocity: _ },
            TransitionEvent::Release { now, dx, velocity_x },
        ) => {
            let (delta, velocity) = scale_kinematics(dx, velocity_x, session.natural);
            let offset = apply_bounds(base_offset + delta, session.prev.is_some(), session.next.is_some());
            begin_release(now, session, offset, velocity, None)
        }
        (TransitionState::Dragging { session, offset, velocity, .. }, TransitionEvent::Cancel { now }) => (
            TransitionState::Cancelling { session, offset, velocity, started_at: now, last_tick: now },
            vec![TransitionEffect::ArmTimeout(MAX_SETTLE_DURATION)],
        ),

        // Settling: critically damped spring toward ±1.0 + hidden pre-commit barrier.
        (
            TransitionState::Settling {
                session,
                target,
                target_ws,
                offset,
                velocity,
                pre_commit,
                started_at,
                last_tick,
            },
            TransitionEvent::Tick { now },
        ) => {
            let now = now.max(last_tick);
            let dt = now.saturating_since(last_tick).as_secs_f64().min(MAX_SPRING_DT_S);
            let goal = target_offset(target);
            let (new_offset, new_vel) = step_spring(offset, velocity, goal, dt);
            let spring_done = (new_offset - goal).abs() <= SETTLE_POS_EPS && new_vel.abs() <= SETTLE_VEL_EPS;
            let pre_done = match pre_commit {
                PreCommit::Done => true,
                PreCommit::InFlight { started_at: pc_start } => now.saturating_since(pc_start) >= PRE_COMMIT_DEADLINE,
            };
            let hard_cap = now.saturating_since(started_at) >= MAX_SETTLE_DURATION;
            if (spring_done && pre_done) || hard_cap {
                finish_settle(session, target_ws)
            } else {
                let shown = if spring_done { goal } else { new_offset };
                (
                    TransitionState::Settling {
                        session,
                        target,
                        target_ws,
                        offset: shown,
                        velocity: if spring_done { 0.0 } else { new_vel },
                        pre_commit,
                        started_at,
                        last_tick: now,
                    },
                    vec![TransitionEffect::Overlay(SwipeOverlayCommand::Update { offset: shown })],
                )
            }
        }
        (
            TransitionState::Settling {
                session,
                target,
                target_ws,
                offset,
                velocity,
                pre_commit: _,
                started_at,
                last_tick,
            },
            TransitionEvent::PreCommitDone { now },
        ) => {
            let now = now.max(last_tick);
            let goal = target_offset(target);
            let spring_done = (offset - goal).abs() <= SETTLE_POS_EPS && velocity.abs() <= SETTLE_VEL_EPS;
            if spring_done {
                finish_settle(session, target_ws)
            } else {
                (
                    TransitionState::Settling {
                        session,
                        target,
                        target_ws,
                        offset,
                        velocity,
                        pre_commit: PreCommit::Done,
                        started_at,
                        last_tick: now,
                    },
                    Vec::new(),
                )
            }
        }
        (TransitionState::Settling { session, target_ws, .. }, TransitionEvent::Timeout { .. }) => {
            finish_settle(session, target_ws)
        }

        // Cancelling: critically damped spring back to 0.0.
        (
            TransitionState::Cancelling { session, offset, velocity, started_at, last_tick },
            TransitionEvent::Tick { now },
        ) => {
            let now = now.max(last_tick);
            let dt = now.saturating_since(last_tick).as_secs_f64().min(MAX_SPRING_DT_S);
            let (new_offset, new_vel) = step_spring(offset, velocity, 0.0, dt);
            let settled = new_offset.abs() <= SETTLE_POS_EPS && new_vel.abs() <= SETTLE_VEL_EPS;
            let hard_cap = now.saturating_since(started_at) >= MAX_SETTLE_DURATION;
            if settled || hard_cap {
                (
                    TransitionState::Idle,
                    vec![TransitionEffect::Overlay(SwipeOverlayCommand::Hide), TransitionEffect::CancelTimeout],
                )
            } else {
                (
                    TransitionState::Cancelling {
                        session,
                        offset: new_offset,
                        velocity: new_vel,
                        started_at,
                        last_tick: now,
                    },
                    vec![TransitionEffect::Overlay(SwipeOverlayCommand::Update { offset: new_offset })],
                )
            }
        }
        (TransitionState::Cancelling { .. }, TransitionEvent::Timeout { .. }) => {
            (TransitionState::Idle, vec![TransitionEffect::Overlay(SwipeOverlayCommand::Hide)])
        }

        // All other (state, event) pairs are explicit no-ops.
        (
            st @ TransitionState::Idle,
            TransitionEvent::Move { .. }
            | TransitionEvent::Release { .. }
            | TransitionEvent::Cancel { .. }
            | TransitionEvent::CaptureFinished { .. }
            | TransitionEvent::Tick { .. }
            | TransitionEvent::PreCommitDone { .. }
            | TransitionEvent::Timeout { .. },
        )
        | (
            st @ TransitionState::Capturing { .. },
            TransitionEvent::Tick { .. } | TransitionEvent::PreCommitDone { .. },
        )
        | (
            st @ TransitionState::Dragging { .. },
            TransitionEvent::CaptureFinished { .. }
            | TransitionEvent::Tick { .. }
            | TransitionEvent::PreCommitDone { .. }
            | TransitionEvent::Timeout { .. },
        )
        | (
            st @ TransitionState::Settling { .. },
            TransitionEvent::Move { .. }
            | TransitionEvent::Release { .. }
            | TransitionEvent::Cancel { .. }
            | TransitionEvent::CaptureFinished { .. },
        )
        | (
            st @ TransitionState::Cancelling { .. },
            TransitionEvent::Move { .. }
            | TransitionEvent::Release { .. }
            | TransitionEvent::Cancel { .. }
            | TransitionEvent::CaptureFinished { .. }
            | TransitionEvent::PreCommitDone { .. },
        ) => (st, Vec::new()),
    }
}

fn begin_release(
    now: Instant,
    session: SwipeSession,
    offset: f64,
    velocity: f64,
    show: Option<TransitionEffect>,
) -> (TransitionState, Vec<TransitionEffect>) {
    let mut fx = Vec::new();
    if let Some(s) = show {
        fx.push(s);
    }
    if let Some((target, target_ws)) = decide_commit(offset, velocity, &session) {
        fx.push(TransitionEffect::StartPreCommit { workspace: target_ws });
        fx.push(TransitionEffect::ArmTimeout(MAX_SETTLE_DURATION));
        (
            TransitionState::Settling {
                session,
                target,
                target_ws,
                offset,
                velocity,
                pre_commit: PreCommit::InFlight { started_at: now },
                started_at: now,
                last_tick: now,
            },
            fx,
        )
    } else {
        fx.push(TransitionEffect::ArmTimeout(MAX_SETTLE_DURATION));
        (TransitionState::Cancelling { session, offset, velocity, started_at: now, last_tick: now }, fx)
    }
}

fn finish_settle(session: SwipeSession, target_ws: WorkspaceNumber) -> (TransitionState, Vec<TransitionEffect>) {
    (
        TransitionState::Idle,
        vec![
            TransitionEffect::Overlay(SwipeOverlayCommand::Hide),
            TransitionEffect::CancelTimeout,
            TransitionEffect::RefreshSnapshot {
                display: session.display,
                viewport: session.viewport,
                scale: session.scale,
                workspace: target_ws,
            },
        ],
    )
}

fn scale_kinematics(dx: f64, velocity_x: f64, natural: bool) -> (f64, f64) {
    (sanitize(signed_delta(dx, natural) * SWIPE_GAIN), sanitize(signed_delta(velocity_x, natural) * SWIPE_GAIN))
}

#[must_use]
pub fn signed_delta(dx: f64, natural: bool) -> f64 {
    if natural { -dx } else { dx }
}

#[must_use]
pub fn rubber_band(x: f64) -> f64 {
    if !x.is_finite() || x == 0.0 {
        return 0.0;
    }
    x.signum() * (1.0 - (-x.abs() * RUBBER_BAND_STIFFNESS).exp()) * RUBBER_BAND_MAX
}

#[must_use]
pub fn apply_bounds(raw: f64, has_prev: bool, has_next: bool) -> f64 {
    if !raw.is_finite() {
        return 0.0;
    }
    if raw > 0.0 {
        if has_next { if raw <= 1.0 { raw } else { 1.0 + rubber_band(raw - 1.0) } } else { rubber_band(raw) }
    } else if raw < 0.0 {
        if has_prev { if raw >= -1.0 { raw } else { -1.0 + rubber_band(raw + 1.0) } } else { rubber_band(raw) }
    } else {
        0.0
    }
}

#[must_use]
pub fn decide_commit(offset: f64, velocity: f64, session: &SwipeSession) -> Option<(SwipeDir, WorkspaceNumber)> {
    let projected = offset + velocity * VELOCITY_LOOKAHEAD_S;
    if (projected >= COMMIT_PROJECTED_THRESHOLD || offset >= COMMIT_OFFSET_THRESHOLD)
        && let Some(ws) = session.next
    {
        return Some((SwipeDir::Next, ws));
    }
    if (projected <= -COMMIT_PROJECTED_THRESHOLD || offset <= -COMMIT_OFFSET_THRESHOLD)
        && let Some(ws) = session.prev
    {
        return Some((SwipeDir::Prev, ws));
    }
    None
}

#[must_use]
pub fn step_spring(offset: f64, velocity: f64, target: f64, dt: f64) -> (f64, f64) {
    let dt = if dt.is_finite() && dt > 0.0 { dt } else { 0.0 };
    if dt == 0.0 {
        return (offset, velocity);
    }
    let x0 = offset - target;
    let v0 = velocity;
    let decay = (-SPRING_OMEGA * dt).exp();
    let a = v0 + SPRING_OMEGA * x0;
    let new_x = (x0 + a * dt) * decay;
    let new_v = (v0 - SPRING_OMEGA * a * dt) * decay;
    (target + new_x, new_v)
}

const fn target_offset(dir: SwipeDir) -> f64 {
    match dir {
        SwipeDir::Prev => -1.0,
        SwipeDir::Next => 1.0,
    }
}

fn sanitize(v: f64) -> f64 {
    if v.is_finite() { v.clamp(-25.0, 25.0) } else { 0.0 }
}

/// Computes the display viewport below the menu bar (preserving full display width and Dock area)
/// so the menu bar stays fixed above the sliding curtain while wallpaper slides edge-to-edge.
#[must_use]
pub fn swipe_viewport(display_frame: Rect, visible_area: Rect) -> Rect {
    let top = visible_area.min_y().max(display_frame.min_y());
    let bottom = display_frame.max_y();
    let height = (bottom - top).max(0.0);
    if height > 0.0 && display_frame.width() > 0.0 {
        Rect::new(display_frame.min_x(), top, display_frame.width(), height)
    } else {
        visible_area
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::timer::Tokens;

    fn session(prev: Option<u64>, origin: u64, next: Option<u64>) -> SwipeSession {
        SwipeSession {
            display: DisplayUuid::new("disp-1"),
            viewport: Rect::new(0.0, 32.0, 1440.0, 868.0),
            scale: 2.0,
            origin: WorkspaceNumber::new(origin).unwrap(),
            prev: prev.and_then(WorkspaceNumber::new),
            next: next.and_then(WorkspaceNumber::new),
            natural: true,
        }
    }

    fn ms(base: Instant, n: u64) -> Instant {
        base.saturating_add(Duration::from_millis(n))
    }

    #[test]
    fn drag_commit_pre_commit_and_settle_hides_overlay_cleanly() {
        let mut tr = SwipeTransition::new();
        let mut tokens = Tokens::new();
        let cid = CaptureId(tokens.issue());
        let t0 = Instant::from_nanos(1_000_000_000);

        let fx = tr.step(TransitionEvent::Begin {
            now: t0,
            session: session(Some(1), 2, Some(3)),
            capture_id: cid,
            dx: -0.02,
            velocity_x: -0.5,
        });
        assert!(matches!(fx[0], TransitionEffect::CaptureCurrent { id, .. } if id == cid));
        assert!(!tr.overlay_visible());

        let t1 = ms(t0, 12);
        let fx = tr.step(TransitionEvent::CaptureFinished { now: t1, id: cid, ok: true });
        assert!(fx.iter().any(|e| matches!(e, TransitionEffect::Overlay(SwipeOverlayCommand::Show { .. }))));
        assert!(tr.overlay_visible());

        let fx = tr.step(TransitionEvent::Move { dx: -0.20, velocity_x: -1.2 });
        assert!(
            matches!(fx.as_slice(), [TransitionEffect::Overlay(SwipeOverlayCommand::Update { offset })] if *offset > 0.4)
        );

        let t2 = ms(t1, 40);
        let fx = tr.step(TransitionEvent::Release { now: t2, dx: -0.20, velocity_x: -1.2 });
        assert!(fx.iter().any(|e| matches!(e, TransitionEffect::StartPreCommit { workspace } if workspace.get() == 3)));
        assert!(tr.is_pre_committing());
        assert!(tr.needs_display_link());

        // Pre-commit finishes before spring lands -> still settling.
        let t3 = ms(t2, 20);
        let fx = tr.step(TransitionEvent::PreCommitDone { now: t3 });
        assert!(fx.is_empty());
        assert!(!tr.is_pre_committing());

        // Tick at 120Hz until settled.
        let mut now = t3;
        let mut hid = false;
        let mut refreshed = false;
        for _ in 0..100 {
            now = ms(now, 8);
            let fx = tr.step(TransitionEvent::Tick { now });
            assert_eq!(tr.check_invariants(), Ok(()));
            if fx.iter().any(|e| matches!(e, TransitionEffect::Overlay(SwipeOverlayCommand::Hide))) {
                hid = true;
            }
            if fx
                .iter()
                .any(|e| matches!(e, TransitionEffect::RefreshSnapshot { workspace, .. } if workspace.get() == 3))
            {
                refreshed = true;
            }
            if tr.is_idle() {
                break;
            }
        }
        assert!(hid);
        assert!(refreshed);
        assert!(tr.is_idle());
        assert!(!tr.overlay_visible());
    }

    #[test]
    fn boundary_rubber_band_never_commits_and_cancels_back() {
        let mut tr = SwipeTransition::new();
        let mut tokens = Tokens::new();
        let cid = CaptureId(tokens.issue());
        let t0 = Instant::from_nanos(1_000_000_000);

        // Workspace 1 has no prev neighbor.
        tr.step(TransitionEvent::Begin {
            now: t0,
            session: session(None, 1, Some(2)),
            capture_id: cid,
            dx: 0.05,
            velocity_x: 0.4,
        });
        tr.step(TransitionEvent::CaptureFinished { now: ms(t0, 10), id: cid, ok: true });
        let fx = tr.step(TransitionEvent::Move { dx: 0.40, velocity_x: 1.5 });
        let offset = match fx[0] {
            TransitionEffect::Overlay(SwipeOverlayCommand::Update { offset }) => offset,
            _ => panic!("expected Overlay(Update)"),
        };
        assert!((-RUBBER_BAND_MAX..0.0).contains(&offset));

        let fx = tr.step(TransitionEvent::Release { now: ms(t0, 30), dx: 0.40, velocity_x: 1.5 });
        assert!(!fx.iter().any(|e| matches!(e, TransitionEffect::StartPreCommit { .. })));
        assert!(matches!(tr.state(), TransitionState::Cancelling { .. }));
    }

    #[test]
    fn fast_flick_released_during_capture_still_commits() {
        let mut tr = SwipeTransition::new();
        let mut tokens = Tokens::new();
        let cid = CaptureId(tokens.issue());
        let t0 = Instant::from_nanos(1_000_000_000);

        tr.step(TransitionEvent::Begin {
            now: t0,
            session: session(Some(1), 2, Some(3)),
            capture_id: cid,
            dx: -0.02,
            velocity_x: -1.5,
        });
        tr.step(TransitionEvent::Release { now: ms(t0, 5), dx: -0.12, velocity_x: -2.0 });
        let fx = tr.step(TransitionEvent::CaptureFinished { now: ms(t0, 12), id: cid, ok: true });
        assert!(fx.iter().any(|e| matches!(e, TransitionEffect::Overlay(SwipeOverlayCommand::Show { .. }))));
        assert!(fx.iter().any(|e| matches!(e, TransitionEffect::StartPreCommit { workspace } if workspace.get() == 3)));
        assert!(matches!(tr.state(), TransitionState::Settling { .. }));
    }

    #[test]
    fn mid_flight_regrab_during_cancelling_catches_smoothly() {
        let mut tr = SwipeTransition::new();
        let mut tokens = Tokens::new();
        let cid = CaptureId(tokens.issue());
        let t0 = Instant::from_nanos(1_000_000_000);
        let sess = session(Some(1), 2, Some(3));

        tr.step(TransitionEvent::Begin {
            now: t0,
            session: sess.clone(),
            capture_id: cid,
            dx: -0.03,
            velocity_x: -0.2,
        });
        tr.step(TransitionEvent::CaptureFinished { now: ms(t0, 10), id: cid, ok: true });
        tr.step(TransitionEvent::Release { now: ms(t0, 20), dx: -0.05, velocity_x: 0.0 });
        assert!(matches!(tr.state(), TransitionState::Cancelling { .. }));

        let cid2 = CaptureId(tokens.issue());
        let fx = tr.step(TransitionEvent::Begin {
            now: ms(t0, 35),
            session: sess,
            capture_id: cid2,
            dx: -0.02,
            velocity_x: -0.8,
        });
        assert!(matches!(tr.state(), TransitionState::Dragging { .. }));
        assert!(!fx.iter().any(|e| matches!(e, TransitionEffect::CaptureCurrent { .. })));
    }
}
