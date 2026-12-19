use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use gary_wm_types::{Pid, Point, Rect, Size};

use crate::InvariantViolation;
use crate::scheduler::Time;

/// Points subtracted from shrinking dimensions before setting the target size
/// to work around macOS 27 bottom-edge shrink clamping.
pub const SHRINK_UNDERSHOOT: f64 = 24.0;

/// Default distance in points from a display's bottom edge within which
/// [`ShrinkUndershoot::BottomEdge`] applies the height undershoot.
pub const BOTTOM_EDGE_UNDERSHOOT_MARGIN: f64 = 48.0;

/// Maximum per-axis difference treated as already matching the target frame.
pub const FRAME_NOOP_TOLERANCE: f64 = 0.5;

/// Minimum elapsed time for a failed Accessibility call to be classified as
/// unresponsive rather than a fast stale-handle failure.
pub const UNANSWERED_AFTER: Duration = Duration::from_millis(350);

/// Minimum elapsed time for a timed-out Accessibility call to trigger PID hang backoff.
pub const HANG_THRESHOLD: Duration = Duration::from_millis(500);

/// Duration a hung PID is skipped before probing again.
pub const HANG_BACKOFF: Duration = Duration::from_secs(5);

/// Smoothing factor for the per-PID latency EWMA.
pub const EWMA_ALPHA: f64 = 0.25;

/// Maximum single-sample upward jump added to the previous EWMA before smoothing.
pub const EWMA_CLAMP_STEP_MS: f64 = 30.0;

/// Hard upper bound for per-PID clamped EWMA latency in milliseconds.
pub const EWMA_CAP_MS: f64 = 120.0;

/// EWMA threshold in milliseconds at or above which a PID is classified as slow.
pub const SLOW_LANE_THRESHOLD_MS: f64 = 60.0;

/// A single Accessibility attribute write for a window frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum WriteOp {
    Position(Point),
    Size(Size),
}

/// Ordered sequence of Accessibility attribute writes to move or resize a window.
pub type WritePlan = Vec<WriteOp>;

/// Policy controlling when shrinking dimensions are undershot by [`SHRINK_UNDERSHOOT`]
/// before writing the target size.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum ShrinkUndershoot {
    /// Never emit an undershoot step.
    #[default]
    None,
    /// Undershoot every shrinking axis when `prev` is known.
    Always,
    /// Undershoot height only when the window's bottom edge is within `margin` of `display_max_y`.
    /// Also applies when `prev` is unknown (`None`) and `target` sits within `margin` of `display_max_y`.
    BottomEdge { display_max_y: f64, margin: f64 },
}

impl ShrinkUndershoot {
    /// Creates a [`Self::BottomEdge`] policy using [`BOTTOM_EDGE_UNDERSHOOT_MARGIN`].
    #[must_use]
    pub const fn bottom_edge(display_max_y: f64) -> Self {
        Self::BottomEdge {
            display_max_y,
            margin: BOTTOM_EDGE_UNDERSHOOT_MARGIN,
        }
    }
}

/// Planning options for [`plan_frame_write_with_options`].
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct WritePlanOptions {
    pub shrink_undershoot: ShrinkUndershoot,
    /// Emit a trailing `Position(target.origin)` after a pure grow for apps whose origin
    /// shifts during size-only growth.
    pub trailing_position_on_grow: bool,
}

impl WritePlanOptions {
    /// Creates default options ([`ShrinkUndershoot::None`], no trailing position on grow).
    #[must_use]
    pub const fn new() -> Self {
        Self {
            shrink_undershoot: ShrinkUndershoot::None,
            trailing_position_on_grow: false,
        }
    }

    /// Sets the shrink-undershoot policy.
    #[must_use]
    pub const fn with_shrink_undershoot(mut self, policy: ShrinkUndershoot) -> Self {
        self.shrink_undershoot = policy;
        self
    }

    /// Enables or disables the trailing position write after pure grows.
    #[must_use]
    pub const fn with_trailing_position_on_grow(mut self, enabled: bool) -> Self {
        self.trailing_position_on_grow = enabled;
        self
    }
}

fn is_finite_rect(rect: Rect) -> bool {
    rect.origin.x.is_finite()
        && rect.origin.y.is_finite()
        && rect.size.width.is_finite()
        && rect.size.height.is_finite()
        && rect.max_x().is_finite()
        && rect.max_y().is_finite()
}

fn near_bottom_edge(rect: Rect, display_max_y: f64, margin: f64) -> bool {
    display_max_y.is_finite()
        && margin.is_finite()
        && margin >= 0.0
        && (rect.max_y() - display_max_y).abs() <= margin
}

fn undershot_size(target: Size, shrinks_w: bool, shrinks_h: bool) -> Size {
    Size::new(
        if shrinks_w {
            (target.width - SHRINK_UNDERSHOOT).max(1.0)
        } else {
            target.width
        },
        if shrinks_h {
            (target.height - SHRINK_UNDERSHOOT).max(1.0)
        } else {
            target.height
        },
    )
}

/// Plans the minimal Accessibility position/size write sequence from `prev` to `target`.
///
/// Thin wrapper over [`plan_frame_write_with_policy`] mapping `true` to
/// [`ShrinkUndershoot::Always`] and `false` to [`ShrinkUndershoot::None`].
#[must_use]
pub fn plan_frame_write(prev: Option<Rect>, target: Rect, shrink_undershoot: bool) -> WritePlan {
    let policy = if shrink_undershoot {
        ShrinkUndershoot::Always
    } else {
        ShrinkUndershoot::None
    };
    plan_frame_write_with_policy(prev, target, policy)
}

/// Plans the minimal Accessibility position/size write sequence from `prev` to `target`
/// under `policy`.
///
/// Standardizes both `prev` and `target` before planning so negative-dimension rects normalize
/// cleanly. Returns an empty plan when standardized `target` is non-finite or already matches
/// standardized `prev` within [`FRAME_NOOP_TOLERANCE`]. When `prev` is `None` or non-finite, emits
/// a three-step `[Size(first), Position(target), Size(target)]` sequence, undershooting `first`'s
/// height when `policy` is [`ShrinkUndershoot::BottomEdge`] and `target` sits within `margin` of
/// `display_max_y`.
#[must_use]
pub fn plan_frame_write_with_policy(
    prev: Option<Rect>,
    target: Rect,
    policy: ShrinkUndershoot,
) -> WritePlan {
    plan_frame_write_with_options(
        prev,
        target,
        WritePlanOptions::new().with_shrink_undershoot(policy),
    )
}

/// Plans the minimal Accessibility position/size write sequence from `prev` to `target`
/// using `options`.
#[must_use]
pub fn plan_frame_write_with_options(
    prev: Option<Rect>,
    target: Rect,
    options: WritePlanOptions,
) -> WritePlan {
    let target = target.standardized();
    if !is_finite_rect(target) {
        return Vec::new();
    }
    let Some(prev) = prev.map(Rect::standardized).filter(|&r| is_finite_rect(r)) else {
        let first_size = match options.shrink_undershoot {
            ShrinkUndershoot::BottomEdge {
                display_max_y,
                margin,
            } if near_bottom_edge(target, display_max_y, margin) => {
                undershot_size(target.size, false, true)
            }
            ShrinkUndershoot::None
            | ShrinkUndershoot::Always
            | ShrinkUndershoot::BottomEdge { .. } => target.size,
        };
        return vec![
            WriteOp::Size(first_size),
            WriteOp::Position(target.origin),
            WriteOp::Size(target.size),
        ];
    };

    let same_origin = (target.origin.x - prev.origin.x).abs() <= FRAME_NOOP_TOLERANCE
        && (target.origin.y - prev.origin.y).abs() <= FRAME_NOOP_TOLERANCE;
    let same_size = (target.size.width - prev.size.width).abs() <= FRAME_NOOP_TOLERANCE
        && (target.size.height - prev.size.height).abs() <= FRAME_NOOP_TOLERANCE;

    if same_origin && same_size {
        return Vec::new();
    }
    if same_size {
        return vec![WriteOp::Position(target.origin)];
    }

    let shrinks_w = prev.size.width - target.size.width > FRAME_NOOP_TOLERANCE;
    let shrinks_h = prev.size.height - target.size.height > FRAME_NOOP_TOLERANCE;
    let (undershoot_w, undershoot_h) = match options.shrink_undershoot {
        ShrinkUndershoot::None => (false, false),
        ShrinkUndershoot::Always => (shrinks_w, shrinks_h),
        ShrinkUndershoot::BottomEdge {
            display_max_y,
            margin,
        } => (
            false,
            shrinks_h
                && (near_bottom_edge(prev, display_max_y, margin)
                    || near_bottom_edge(target, display_max_y, margin)),
        ),
    };
    let do_undershoot = undershoot_w || undershoot_h;
    let first_size = if do_undershoot {
        undershot_size(target.size, undershoot_w, undershoot_h)
    } else {
        target.size
    };

    let pure_grow = target.size.width >= prev.size.width && target.size.height >= prev.size.height;

    if same_origin {
        return if do_undershoot {
            vec![WriteOp::Size(first_size), WriteOp::Size(target.size)]
        } else if pure_grow && options.trailing_position_on_grow {
            vec![WriteOp::Size(target.size), WriteOp::Position(target.origin)]
        } else {
            vec![WriteOp::Size(target.size)]
        };
    }

    if pure_grow {
        return if options.trailing_position_on_grow {
            vec![
                WriteOp::Position(target.origin),
                WriteOp::Size(target.size),
                WriteOp::Position(target.origin),
            ]
        } else {
            vec![WriteOp::Position(target.origin), WriteOp::Size(target.size)]
        };
    }

    let pure_shrink =
        target.size.width <= prev.size.width && target.size.height <= prev.size.height;
    if pure_shrink && !do_undershoot {
        return vec![WriteOp::Size(target.size), WriteOp::Position(target.origin)];
    }

    vec![
        WriteOp::Size(first_size),
        WriteOp::Position(target.origin),
        WriteOp::Size(target.size),
    ]
}

/// Classification of a failed Accessibility call by elapsed duration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AxFailureKind {
    FastFail,
    Unanswered { retain_handle: bool },
}

/// Classifies an Accessibility failure as fast-fail or unanswered based on [`UNANSWERED_AFTER`].
#[must_use]
pub const fn classify_ax_failure(elapsed: Duration) -> AxFailureKind {
    if elapsed.as_nanos() >= UNANSWERED_AFTER.as_nanos() {
        AxFailureKind::Unanswered {
            retain_handle: true,
        }
    } else {
        AxFailureKind::FastFail
    }
}

/// Per-PID responsiveness state machine.
///
/// States:
/// - Absent from [`Responsiveness`]: untouched healthy PID (effective EWMA `0.0 ms`).
/// - [`PidHealth::Healthy`]: responding normally (classified slow when `ewma_ms >= 60.0`).
/// - [`PidHealth::Backoff`]: hung call observed; skip writes while `now < until`.
///
/// Transitions:
/// - `Absent | Healthy` + `record_call(now, elapsed, timed_out: true)` with
///   `elapsed >= HANG_THRESHOLD` -> `Backoff { until: now.saturating_add(HANG_BACKOFF), ewma_ms }`
/// - `Absent | Healthy` + any other `record_call` -> `Healthy { ewma_ms }`
/// - `Backoff { until, .. }` + `record_call(now, elapsed, timed_out: true)` with
///   `elapsed >= HANG_THRESHOLD`
///   -> `Backoff { until: until.max(now.saturating_add(HANG_BACKOFF)), ewma_ms }`
/// - `Backoff { until, .. }` + `record_call(now, elapsed, timed_out: true)` with `now < until`
///   -> `Backoff { until, ewma_ms }`
/// - `Backoff { .. }` + call succeeded OR backoff expired without a new hang
///   -> `Healthy { ewma_ms }`
/// - Any state + `forget_pid` -> Absent
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PidHealth {
    Healthy { ewma_ms: f64 },
    Backoff { until: Time, ewma_ms: f64 },
}

impl PidHealth {
    /// Returns this state's clamped EWMA latency in milliseconds.
    #[must_use]
    pub const fn ewma_ms(self) -> f64 {
        match self {
            Self::Healthy { ewma_ms } | Self::Backoff { ewma_ms, .. } => ewma_ms,
        }
    }

    fn step(current: Option<Self>, now: Time, elapsed: Duration, timed_out: bool) -> Self {
        let prev = match current {
            None => 0.0,
            Some(Self::Healthy { ewma_ms } | Self::Backoff { ewma_ms, .. }) => ewma_ms,
        };
        let elapsed_ms = elapsed.as_secs_f64() * 1000.0;
        let clamped = elapsed_ms.min(prev + EWMA_CLAMP_STEP_MS).min(EWMA_CAP_MS);
        let ewma_ms = (prev * (1.0 - EWMA_ALPHA) + clamped * EWMA_ALPHA).clamp(0.0, EWMA_CAP_MS);
        let is_hang = timed_out && elapsed >= HANG_THRESHOLD;

        match current {
            Some(Self::Backoff { until, .. }) => {
                if is_hang {
                    Self::Backoff {
                        until: until.max(now.saturating_add(HANG_BACKOFF)),
                        ewma_ms,
                    }
                } else if timed_out && now < until {
                    Self::Backoff { until, ewma_ms }
                } else {
                    Self::Healthy { ewma_ms }
                }
            }
            None | Some(Self::Healthy { .. }) => {
                if is_hang {
                    Self::Backoff {
                        until: now.saturating_add(HANG_BACKOFF),
                        ewma_ms,
                    }
                } else {
                    Self::Healthy { ewma_ms }
                }
            }
        }
    }
}

/// Deterministic per-PID responsiveness tracker: clamped EWMA latency and hang backoff.
///
/// Untouched PIDs are absent from the map and treated as healthy with no recorded EWMA.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Responsiveness {
    pids: BTreeMap<Pid, PidHealth>,
}

impl Responsiveness {
    /// Creates an empty responsiveness tracker.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the tracked health state for `pid`, or `None` if untouched or forgotten.
    #[must_use]
    pub fn health(&self, pid: Pid) -> Option<PidHealth> {
        self.pids.get(&pid).copied()
    }

    /// Returns `true` when `pid` is in hang backoff and `now < until`.
    #[must_use]
    pub fn should_skip(&self, pid: Pid, now: Time) -> bool {
        match self.pids.get(&pid) {
            Some(PidHealth::Backoff { until, .. }) => now < *until,
            Some(PidHealth::Healthy { .. }) | None => false,
        }
    }

    /// Records an Accessibility call outcome for `pid` at `now`.
    pub fn record_call(&mut self, pid: Pid, now: Time, elapsed: Duration, timed_out: bool) {
        let next = PidHealth::step(self.pids.get(&pid).copied(), now, elapsed, timed_out);
        self.pids.insert(pid, next);
        debug_assert_eq!(self.check_invariants(), Ok(()));
    }

    /// Returns `true` when `pid`'s tracked EWMA latency is at least [`SLOW_LANE_THRESHOLD_MS`].
    #[must_use]
    pub fn is_slow(&self, pid: Pid) -> bool {
        self.ewma_ms(pid)
            .is_some_and(|ewma| ewma >= SLOW_LANE_THRESHOLD_MS)
    }

    /// Returns all tracked PIDs currently classified as slow ([`Self::is_slow`]).
    #[must_use]
    pub fn slow_pids(&self) -> BTreeSet<Pid> {
        self.pids
            .iter()
            .filter_map(|(&pid, &health)| {
                (health.ewma_ms() >= SLOW_LANE_THRESHOLD_MS).then_some(pid)
            })
            .collect()
    }

    /// Returns `pid`'s tracked EWMA latency in milliseconds, or `None` if untouched.
    #[must_use]
    pub fn ewma_ms(&self, pid: Pid) -> Option<f64> {
        self.pids.get(&pid).map(|&health| health.ewma_ms())
    }

    /// Removes all tracked responsiveness state for `pid`.
    pub fn forget_pid(&mut self, pid: Pid) {
        self.pids.remove(&pid);
        debug_assert_eq!(self.check_invariants(), Ok(()));
    }

    /// Verifies invariants across every tracked PID.
    pub fn check_invariants(&self) -> Result<(), InvariantViolation> {
        let min_until = Time::from_duration(HANG_BACKOFF);
        for (&pid, &health) in &self.pids {
            let ewma = health.ewma_ms();
            if !ewma.is_finite() {
                return Err(InvariantViolation::NonFiniteEwma { pid });
            }
            if !(0.0..=EWMA_CAP_MS).contains(&ewma) {
                return Err(InvariantViolation::EwmaOutOfRange { pid });
            }
            match health {
                PidHealth::Healthy { .. } => {}
                PidHealth::Backoff { until, .. } => {
                    if until < min_until {
                        return Err(InvariantViolation::BackoffBelowMinimum { pid });
                    }
                }
            }
        }
        Ok(())
    }
}
