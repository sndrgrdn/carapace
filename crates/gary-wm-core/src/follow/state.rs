use crate::chk;
use crate::invariant::InvariantViolation;
use crate::model::DisplayUuid;
use crate::time::Instant;
use crate::timer::{TimerKind, Token, Tokens};
use gary_wm_config::WorkspaceNumber;
use gary_wm_types::{Pid, swift::text};
use std::collections::BTreeMap;
use std::time::Duration;

pub(super) const APP_SWITCHER_WINDOW: Duration = Duration::from_millis(350);
pub(super) const PENDING_FOLLOW_WINDOW: Duration = Duration::from_millis(1_750);
/// Bounce suppression window after a workspace switch on the same display.
pub const SAME_DISPLAY_BOUNCE: Duration = Duration::from_millis(200);
/// Bounce suppression window after a workspace switch targeting a different display.
pub const CROSS_DISPLAY_BOUNCE: Duration = Duration::from_millis(1_000);
/// Stale-focus suppression window for activations of an app whose window was just parked.
pub const POST_PARK_STALE_FOCUS: Duration = Duration::from_millis(750);
/// Post-destroy auto-activation guard after an app or window disappears.
pub const GONE_WINDOW: Duration = Duration::from_secs(2);
/// Suppression window for non-direct workspace jumps when macOS auto-activates
/// a hidden/parked sibling of the same PID after one of its windows closes.
pub const SIBLING_HANDOFF: Duration = Duration::from_millis(1_500);
pub(super) const WINDOW_GRACE: Duration = Duration::from_millis(250);
pub(super) const POLL_INTERVAL: Duration = Duration::from_millis(250);
pub const LOOP_FOLLOWS: usize = 4;
const LOOP_WINDOW: Duration = Duration::from_secs(3);
const LOOP_PAUSE: Duration = Duration::from_secs(5);
pub(super) const FINDER: &str = "com.apple.finder";

/// Events driving [`DirectSwitch`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DirectSwitchEvent {
    AppSwitcherCommitted(Instant),
    DockClicked(Instant),
}

/// Direct-switch intent gate (Cmd-Tab commit or Dock click).
///
/// Tracks the latest timestamps of explicit user-initiated switches that override
/// bounce, post-park, and sibling-handoff suppression on the next `AppActivated`.
/// Both signals expire after [`APP_SWITCHER_WINDOW`] (350 ms) and are consumed once;
/// Dock clicks never count as direct switches for Finder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DirectSwitch {
    pub(crate) app_switcher_at: Option<Instant>,
    pub(crate) dock_click_at: Option<Instant>,
}

fn later_of(old: Option<Instant>, now: Instant) -> Option<Instant> {
    let l = old.map_or(now, |o| o.max(now));
    (l > Instant::ZERO).then_some(l)
}

fn fresh(at: Option<Instant>, now: Instant) -> bool {
    at.and_then(|at| now.checked_since(at)).is_some_and(|age| age < APP_SWITCHER_WINDOW)
}

impl DirectSwitch {
    pub(crate) fn step(&mut self, event: DirectSwitchEvent) {
        match event {
            DirectSwitchEvent::AppSwitcherCommitted(now) => {
                self.app_switcher_at = later_of(self.app_switcher_at, now);
            }
            DirectSwitchEvent::DockClicked(now) => {
                self.dock_click_at = later_of(self.dock_click_at, now);
            }
        }
    }

    pub fn consume(&mut self, now: Instant, bundle: Option<&str>) -> bool {
        let not_finder = !bundle.is_some_and(|id| text::equal(id, FINDER));
        let (sw, dock) = (fresh(self.app_switcher_at.take(), now), fresh(self.dock_click_at.take(), now));
        sw || (dock && not_finder)
    }

    pub fn check_invariants(&self, now: Instant) -> Result<(), InvariantViolation> {
        chk!(
            [self.app_switcher_at, self.dock_click_at].into_iter().flatten().all(|at| at > Instant::ZERO && at <= now),
            "DirectSwitch",
            "direct switch timestamp out of bounds"
        );
        Ok(())
    }
}

/// Frontmost application tracking state: `Uninstalled` -> `Installed(Option<Pid>)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum TrackedFront {
    #[default]
    Uninstalled,
    Installed(Option<Pid>),
}

/// Most recent workspace or focus switch initiated by Gary WM.
///
/// States:
/// - `None`: no switch recorded yet.
/// - `ArrivalPending { at, display }`: switch at `at`; the first non-direct activation
///   consumes arrival (`-> Settled`) and is suppressed if within [`SAME_DISPLAY_BOUNCE`].
/// - `Settled { at, display }`: arrival already consumed; bounce suppression still
///   applies within [`SAME_DISPLAY_BOUNCE`] (same display) or [`CROSS_DISPLAY_BOUNCE`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) enum SwitchOrigin {
    #[default]
    None,
    ArrivalPending {
        at: Instant,
        display: Option<DisplayUuid>,
    },
    Settled {
        at: Instant,
        display: Option<DisplayUuid>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum SwitchEvent {
    OwnSwitch { at: Instant, display: Option<DisplayUuid> },
    ConsumeArrival { now: Instant, direct: bool },
}

impl SwitchOrigin {
    pub(super) fn step(&mut self, event: SwitchEvent) -> bool {
        match (std::mem::take(self), event) {
            (_, SwitchEvent::OwnSwitch { at, display }) => {
                *self = Self::ArrivalPending { at, display };
                false
            }
            (Self::ArrivalPending { at, display }, SwitchEvent::ConsumeArrival { now, direct: false }) => {
                *self = Self::Settled { at, display };
                now.checked_since(at).is_some_and(|age| age < SAME_DISPLAY_BOUNCE)
            }
            (state, SwitchEvent::ConsumeArrival { .. }) => {
                *self = state;
                false
            }
        }
    }

    pub(super) fn bounce_suppressed(&self, activation_at: Instant, target_display: &DisplayUuid) -> bool {
        let (Self::ArrivalPending { at, display } | Self::Settled { at, display }) = self else {
            return false;
        };
        let Some(age) = activation_at.checked_since(*at) else {
            return false;
        };
        let window = match display {
            Some(d) if d == target_display => SAME_DISPLAY_BOUNCE,
            Some(_) => CROSS_DISPLAY_BOUNCE,
            None => SAME_DISPLAY_BOUNCE,
        };
        age < window
    }

    fn check_invariants(&self, now: Instant) -> Result<(), InvariantViolation> {
        match self {
            Self::None => Ok(()),
            Self::ArrivalPending { at, .. } | Self::Settled { at, .. } => {
                chk!(*at <= now, "Follower", "switch timestamp is in the future");
                Ok(())
            }
        }
    }
}

/// Follow-loop detector and cooldown state machine.
///
/// States:
/// - `Watching { recent }`: fewer than [`LOOP_FOLLOWS`] follows recorded in [`LOOP_WINDOW`].
/// - `Paused { until }`: loop detected; following stays paused until `until`.
///
/// Transitions:
/// - `(Watching, Check(_))` -> `Watching`, not paused.
/// - `(Paused { until }, Check(now))` -> `Watching` if `now >= until`, else stays `Paused`.
/// - `(Watching { recent }, Record { now, text })` -> prune outside `LOOP_WINDOW`, push;
///   enter `Paused { until: now + LOOP_PAUSE }` with warning when `len >= LOOP_FOLLOWS`.
/// - `(Paused, Record { .. })` -> stays `Paused`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LoopGuard {
    Watching { recent: Vec<(Instant, String)> },
    Paused { until: Instant },
}

impl Default for LoopGuard {
    fn default() -> Self {
        Self::Watching { recent: Vec::new() }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum LoopEvent {
    Check(Instant),
    Record { now: Instant, text: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum LoopOutcome {
    Allowed,
    Paused,
    Tripped(String),
}

impl LoopGuard {
    pub(super) fn step(&mut self, event: LoopEvent) -> LoopOutcome {
        match event {
            LoopEvent::Check(now) => match *self {
                Self::Watching { .. } => LoopOutcome::Allowed,
                Self::Paused { until } if now < until => LoopOutcome::Paused,
                Self::Paused { .. } => {
                    *self = Self::Watching { recent: Vec::new() };
                    LoopOutcome::Allowed
                }
            },
            LoopEvent::Record { now, text } => match self {
                Self::Paused { .. } => LoopOutcome::Paused,
                Self::Watching { recent } => {
                    recent.retain(|(at, _)| now.saturating_since(*at) < LOOP_WINDOW);
                    recent.push((now, text));
                    if recent.len() >= LOOP_FOLLOWS {
                        let trail: Vec<_> = recent
                            .iter()
                            .map(|(at, t)| {
                                #[expect(clippy::cast_precision_loss, reason = "diagnostic log formatting")]
                                let ms = now.saturating_since(*at).as_nanos() as f64 / 1_000_000.0;
                                format!("{ms:.0} ms ago: {t}")
                            })
                            .collect();
                        let msg = format!(
                            "activate: {} follows in {} s look like a loop; not following for {} s\n  {}",
                            recent.len(),
                            LOOP_WINDOW.as_secs(),
                            LOOP_PAUSE.as_secs(),
                            trail.join("\n  ")
                        );
                        *self = Self::Paused { until: now.saturating_add(LOOP_PAUSE) };
                        LoopOutcome::Tripped(msg)
                    } else {
                        LoopOutcome::Allowed
                    }
                }
            },
        }
    }

    fn check_invariants(&self, now: Instant) -> Result<(), InvariantViolation> {
        match self {
            Self::Watching { recent } => {
                chk!(
                    recent.len() < LOOP_FOLLOWS
                        && recent.windows(2).all(|w| w[0].0 <= w[1].0)
                        && recent.iter().all(|(at, _)| *at <= now),
                    "Follower",
                    "invalid loop-guard history"
                );
                Ok(())
            }
            Self::Paused { .. } => Ok(()),
        }
    }
}

/// Active grace-period wait paired with its `FollowGrace` timer token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GraceFollow {
    pub(crate) pid: Pid,
    pub(crate) name: String,
    pub(crate) prev: Option<Pid>,
    pub(crate) origin: Option<WorkspaceNumber>,
    pub(crate) at: Instant,
    pub(crate) direct: bool,
    pub(crate) token: Token,
}

/// Active follow wait paired with its `FollowPoll` timer token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PendingFollow {
    pub(crate) pid: Pid,
    pub(crate) name: String,
    pub(crate) origin: Option<WorkspaceNumber>,
    pub(crate) direct: bool,
    pub(crate) deadline: Instant,
    pub(crate) poll: Token,
}

/// Explicit activation-follow wait state machine.
///
/// States:
/// - `Idle`: no pending activation follow.
/// - `Grace(GraceFollow)`: waiting [`WINDOW_GRACE`] (250 ms) for the activated app's window
///   to appear on the current workspace before jumping.
/// - `Polling(PendingFollow)`: polling every [`POLL_INTERVAL`] (250 ms) up to
///   [`PENDING_FOLLOW_WINDOW`] (1,750 ms) for a window of the activated app to appear.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) enum FollowPhase {
    #[default]
    Idle,
    Grace(GraceFollow),
    Polling(PendingFollow),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum PhaseEvent {
    BeginGrace(GraceFollow),
    BeginPolling(PendingFollow),
    SupersededByActivation,
    OwnSwitch,
    Clear,
    AbortPoll,
    WindowArrived,
    GraceFired(Token),
    PollFired(Token),
    RearmPoll(Token),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum PhaseEffect {
    None,
    Cancel(TimerKind, Token),
    CancelAndLog { kind: TimerKind, token: Token, message: String },
    RunGrace(GraceFollow),
    RunPoll(PendingFollow),
}

impl FollowPhase {
    pub(super) fn step(&mut self, event: PhaseEvent) -> PhaseEffect {
        match (std::mem::take(self), event) {
            (Self::Idle, PhaseEvent::BeginGrace(g)) => {
                *self = Self::Grace(g);
                PhaseEffect::None
            }
            (Self::Grace(old), PhaseEvent::BeginGrace(g)) => {
                *self = Self::Grace(g);
                PhaseEffect::Cancel(TimerKind::FollowGrace, old.token)
            }
            (Self::Polling(old), PhaseEvent::BeginGrace(g)) => {
                *self = Self::Grace(g);
                PhaseEffect::Cancel(TimerKind::FollowPoll, old.poll)
            }
            (Self::Idle, PhaseEvent::BeginPolling(p)) => {
                *self = Self::Polling(p);
                PhaseEffect::None
            }
            (Self::Grace(old), PhaseEvent::BeginPolling(p)) => {
                *self = Self::Polling(p);
                PhaseEffect::Cancel(TimerKind::FollowGrace, old.token)
            }
            (Self::Polling(old), PhaseEvent::BeginPolling(p)) => {
                *self = Self::Polling(p);
                PhaseEffect::Cancel(TimerKind::FollowPoll, old.poll)
            }
            (Self::Idle, PhaseEvent::SupersededByActivation | PhaseEvent::OwnSwitch | PhaseEvent::Clear) => {
                PhaseEffect::None
            }
            (Self::Grace(old), PhaseEvent::SupersededByActivation) => PhaseEffect::CancelAndLog {
                kind: TimerKind::FollowGrace,
                token: old.token,
                message: format!("activate {}: not followed, another app was activated", old.name),
            },
            (Self::Grace(old), PhaseEvent::OwnSwitch) => PhaseEffect::CancelAndLog {
                kind: TimerKind::FollowGrace,
                token: old.token,
                message: format!("activate {}: not followed, the workspace changed meanwhile", old.name),
            },
            (Self::Grace(old), PhaseEvent::Clear) => PhaseEffect::Cancel(TimerKind::FollowGrace, old.token),
            (
                Self::Polling(old),
                PhaseEvent::SupersededByActivation
                | PhaseEvent::OwnSwitch
                | PhaseEvent::Clear
                | PhaseEvent::WindowArrived,
            ) => PhaseEffect::Cancel(TimerKind::FollowPoll, old.poll),
            (Self::Polling(_), PhaseEvent::AbortPoll) => PhaseEffect::None,
            (state @ (Self::Idle | Self::Grace(_)), PhaseEvent::AbortPoll | PhaseEvent::WindowArrived) => {
                *self = state;
                PhaseEffect::None
            }
            (Self::Grace(g), PhaseEvent::GraceFired(tok)) if g.token == tok => PhaseEffect::RunGrace(g),
            (state, PhaseEvent::GraceFired(_)) => {
                *self = state;
                PhaseEffect::None
            }
            (Self::Polling(p), PhaseEvent::PollFired(tok)) if p.poll == tok => {
                let copy = p.clone();
                *self = Self::Polling(p);
                PhaseEffect::RunPoll(copy)
            }
            (state, PhaseEvent::PollFired(_)) => {
                *self = state;
                PhaseEffect::None
            }
            (Self::Polling(mut p), PhaseEvent::RearmPoll(next)) => {
                p.poll = next;
                *self = Self::Polling(p);
                PhaseEffect::None
            }
            (state @ (Self::Idle | Self::Grace(_)), PhaseEvent::RearmPoll(_)) => {
                *self = state;
                PhaseEffect::None
            }
        }
    }

    fn check_invariants(&self, now: Instant, tokens: &Tokens) -> Result<(), InvariantViolation> {
        match self {
            Self::Idle => Ok(()),
            Self::Grace(g) => {
                chk!(g.at <= now && tokens.issued(g.token), "Follower", "invalid GraceFollow state");
                Ok(())
            }
            Self::Polling(p) => {
                chk!(tokens.issued(p.poll), "Follower", "invalid PendingFollow token");
                Ok(())
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Follower {
    pub(crate) switch: SwitchOrigin,
    pub(crate) last_gone: Option<(Pid, Instant)>,
    pub(crate) last_closed: BTreeMap<Pid, Instant>,
    pub(crate) last_parked: BTreeMap<Pid, Instant>,
    pub(super) active: TrackedFront,
    pub(crate) phase: FollowPhase,
    pub(crate) loop_guard: LoopGuard,
}

impl Follower {
    pub fn check_invariants(&self, now: Instant, tokens: &Tokens) -> Result<(), InvariantViolation> {
        self.switch.check_invariants(now)?;
        self.phase.check_invariants(now, tokens)?;
        self.loop_guard.check_invariants(now)?;
        chk!(
            self.last_gone.is_none_or(|(_, at)| at <= now)
                && self.last_closed.values().all(|&at| at <= now)
                && self.last_parked.values().all(|&at| at <= now),
            "Follower",
            "suppression timestamp is in the future"
        );
        Ok(())
    }
}
