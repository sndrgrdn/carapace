use crate::chk;
use crate::invariant::InvariantViolation;
use crate::model::{DisplayInfo, DisplayUuid};
use crate::time::Instant;
use gary_wm_types::{Rect, Size, WindowId};
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

/// Visible sliver kept inside `display.visible_area` to avoid WindowServer's 40x34 pt snap-back.
pub const PARK_SLIVER: f64 = 2.0;

/// Settle grace window after a park write before treating on-screen frames as resistance.
pub const PARK_SETTLE_GRACE: Duration = Duration::from_secs(2);

/// Bulk unhide grace window armed on `Cmd-H` app unhides.
pub const UNHIDE_GRACE: Duration = Duration::from_secs(5);

/// Consecutive fight-back attempts before honoring the truce and re-homing to visible.
pub const REPARK_ATTEMPT_LIMIT: u32 = 3;

/// Window within which a second truce promotes a window to session-exempt.
pub const EXEMPT_WINDOW: Duration = Duration::from_secs(300);

/// Tolerance in points for confirming that an unparked window reached its target frame.
pub const RESTORE_CONFIRM_TOLERANCE: f64 = 64.0;

/// Interval between unpark confirmation retries while a window is `Restoring`.
pub const RESTORE_RETRY_INTERVAL: Duration = Duration::from_secs(1);

/// Maximum number of restore retries before abandoning `Restoring` state.
pub const RESTORE_MAX_RETRIES: u8 = 3;

/// Width in points of a corner sliver cover strip.
pub const COVER_WIDTH: f64 = 3.0;

/// Height in points of a corner sliver cover strip, covering upward AppKit
/// title-bar clamping as well as the base sliver.
pub const COVER_HEIGHT: f64 = 64.0;

/// Position tolerance in points for matching a planned parked frame.
pub const PARK_CONFIRM_TOLERANCE: f64 = 2.0;

/// Corner or edge anchor where a hidden workspace's window is parked relative
/// to its display's `visible_area`.
///
/// Variant declaration order is the deterministic tie-breaking priority when
/// multiple candidates have equal multi-monitor bleed area.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ParkingCorner {
    /// Lower-right corner of `visible_area`.
    BottomRight,
    /// Lower-left corner of `visible_area`.
    BottomLeft,
    /// Upper-right corner of `visible_area` (anchored at `visible_area.min_y()`).
    TopRight,
    /// Upper-left corner of `visible_area` (anchored at `visible_area.min_y()`).
    TopLeft,
    /// Bottom edge fallback when left and right sides are both blocked by
    /// adjacent displays.
    BottomEdge,
}

impl ParkingCorner {
    /// All candidate anchors in deterministic tie-breaking order.
    pub const ALL: [Self; 5] = [Self::BottomRight, Self::BottomLeft, Self::TopRight, Self::TopLeft, Self::BottomEdge];
}

/// Planned off-screen parking placement for a single window.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ParkedPlacement {
    /// Selected corner or edge anchor.
    pub corner: ParkingCorner,
    /// Target frame to write to Accessibility.
    pub frame: Rect,
    /// Swept rectangle spanning from the highest AppKit upward-clamped Y down
    /// to `frame.max_y()`, used to score multi-monitor bleed.
    pub swept: Rect,
    /// Total intersection area of `swept` against all other displays' physical
    /// frames.
    pub bleed_area: f64,
}

/// Upper bound for clamping finite coordinates and extents in parking geometry
/// so arithmetic cannot overflow `f64` on extreme inputs.
const MAX_COORD: f64 = 1.0e12;

fn is_finite_rect(r: Rect) -> bool {
    if r.is_null() {
        return false;
    }
    let s = r.standardized();
    s.origin.x.is_finite()
        && s.origin.y.is_finite()
        && s.size.width.is_finite()
        && s.size.height.is_finite()
        && s.size.width >= 0.0
        && s.size.height >= 0.0
        && s.max_x().is_finite()
        && s.max_y().is_finite()
}

fn sanitize_extent(v: f64) -> f64 {
    if v.is_finite() { v.abs().min(MAX_COORD) } else { 0.0 }
}

fn sanitize_rect(r: Rect) -> Rect {
    if !is_finite_rect(r) {
        return Rect::ZERO;
    }
    let s = r.standardized();
    Rect::new(
        s.origin.x.clamp(-MAX_COORD, MAX_COORD),
        s.origin.y.clamp(-MAX_COORD, MAX_COORD),
        s.size.width.min(MAX_COORD),
        s.size.height.min(MAX_COORD),
    )
}

fn intersection_area(a: Rect, b: Rect) -> f64 {
    if a.is_null() || b.is_null() {
        return 0.0;
    }
    let inter = a.intersection(b);
    if inter.is_empty() {
        return 0.0;
    }
    let w = inter.width();
    let h = inter.height();
    if w.is_nan() || h.is_nan() {
        return f64::INFINITY;
    }
    let area = w * h;
    if area.is_nan() { f64::INFINITY } else { area.max(0.0) }
}

fn candidate_frame(corner: ParkingCorner, vis: Rect, w: f64, h: f64) -> Rect {
    let sliver_x = w.min(PARK_SLIVER).min(vis.width());
    let sliver_y = h.min(PARK_SLIVER).min(vis.height());
    match corner {
        ParkingCorner::BottomRight => Rect::new(vis.max_x() - sliver_x, vis.max_y() - sliver_y, w, h),
        ParkingCorner::BottomLeft => Rect::new(vis.min_x() - w + sliver_x, vis.max_y() - sliver_y, w, h),
        ParkingCorner::TopRight => Rect::new(vis.max_x() - sliver_x, vis.min_y(), w, h),
        ParkingCorner::TopLeft => Rect::new(vis.min_x() - w + sliver_x, vis.min_y(), w, h),
        ParkingCorner::BottomEdge => {
            let x = vis.min_x() + ((vis.width() - w) * 0.5).max(0.0);
            Rect::new(x, vis.max_y() - sliver_y, w, h)
        }
    }
}

fn swept_rect(candidate: Rect, vis: Rect, h: f64) -> Rect {
    let held_y = vis.min_y() + (vis.height() - h).max(0.0);
    let top = held_y.min(candidate.min_y());
    let bottom = candidate.max_y();
    let swept_h = (bottom - top).max(0.0);
    Rect::new(candidate.min_x(), top, candidate.width(), swept_h)
}

/// Minimum inset between `display.frame` and `display.visible_area` (in points)
/// indicating a fixed (non-autohiding) Dock on that edge.
const FIXED_DOCK_THRESHOLD: f64 = 4.0;

#[derive(Debug, Clone, Copy, Default)]
struct FixedDockEdges {
    left: bool,
    right: bool,
    bottom: bool,
}

fn fixed_dock_edges(display: &DisplayInfo) -> FixedDockEdges {
    if !is_finite_rect(display.frame) || !is_finite_rect(display.visible_area) {
        return FixedDockEdges::default();
    }
    let frame = sanitize_rect(display.frame);
    let vis = sanitize_rect(display.visible_area);
    FixedDockEdges {
        left: (vis.min_x() - frame.min_x()) > FIXED_DOCK_THRESHOLD,
        right: (frame.max_x() - vis.max_x()) > FIXED_DOCK_THRESHOLD,
        bottom: (frame.max_y() - vis.max_y()) > FIXED_DOCK_THRESHOLD,
    }
}

const fn touches_fixed_dock(corner: ParkingCorner, dock: FixedDockEdges) -> bool {
    match corner {
        ParkingCorner::BottomRight => dock.bottom || dock.right,
        ParkingCorner::BottomLeft => dock.bottom || dock.left,
        ParkingCorner::TopRight => dock.right,
        ParkingCorner::TopLeft => dock.left,
        ParkingCorner::BottomEdge => dock.bottom,
    }
}

fn pick_park_placement(
    vis: Rect,
    w: f64,
    h: f64,
    dock: FixedDockEdges,
    mut bleed_for: impl FnMut(Rect) -> f64,
) -> ParkedPlacement {
    let mut best: Option<(ParkedPlacement, bool)> = None;
    for corner in ParkingCorner::ALL {
        let frame = candidate_frame(corner, vis, w, h);
        let swept = swept_rect(frame, vis, h);
        let bleed = bleed_for(swept);
        let placement = ParkedPlacement { corner, frame, swept, bleed_area: bleed };
        let dock_hit = touches_fixed_dock(corner, dock);
        let replace = match best {
            None => true,
            Some((cur, cur_dock_hit)) => match placement.bleed_area.total_cmp(&cur.bleed_area) {
                std::cmp::Ordering::Less => true,
                std::cmp::Ordering::Equal => !dock_hit && cur_dock_hit,
                std::cmp::Ordering::Greater => false,
            },
        };
        if replace {
            best = Some((placement, dock_hit));
        }
    }

    #[expect(clippy::expect_used, reason = "ParkingCorner::ALL is non-empty")]
    best.expect("at least one parking candidate").0
}

/// Plans a deterministic parking placement for a window of `size` on `display`,
/// minimizing swept-rectangle bleed into every other display in `all_displays`
/// and breaking equal-bleed ties away from fixed Dock edges.
#[must_use]
pub fn plan_park(size: Size, display: &DisplayInfo, all_displays: &[DisplayInfo]) -> ParkedPlacement {
    let vis = sanitize_rect(display.visible_area);
    let w = sanitize_extent(size.width);
    let h = sanitize_extent(size.height);
    let dock = fixed_dock_edges(display);

    let mut buf = [(&display.uuid, Rect::ZERO); 8];
    let mut len = 0usize;
    let mut overflow: Option<BTreeMap<&DisplayUuid, Rect>> = None;
    for other in all_displays {
        if other.uuid == display.uuid {
            continue;
        }
        if let Some(map) = &mut overflow {
            map.entry(&other.uuid).or_insert_with(|| sanitize_rect(other.frame));
            continue;
        }
        if buf.get(..len).is_some_and(|used| used.iter().any(|(u, _)| *u == &other.uuid)) {
            continue;
        }
        if let Some(slot) = buf.get_mut(len) {
            *slot = (&other.uuid, sanitize_rect(other.frame));
            len += 1;
        } else {
            let mut map: BTreeMap<&DisplayUuid, Rect> = buf.into_iter().collect();
            map.entry(&other.uuid).or_insert_with(|| sanitize_rect(other.frame));
            overflow = Some(map);
        }
    }

    if let Some(map) = overflow {
        pick_park_placement(vis, w, h, dock, |swept| {
            map.values().map(|&other_frame| intersection_area(swept, other_frame)).sum()
        })
    } else {
        let used = buf.get_mut(..len).unwrap_or_default();
        used.sort_unstable_by(|a, b| a.0.cmp(b.0));
        pick_park_placement(vis, w, h, dock, |swept| {
            used.iter().map(|&(_, other_frame)| intersection_area(swept, other_frame)).sum()
        })
    }
}

fn horizontal_overlap(a: Rect, b: Rect) -> f64 {
    let (a0, a1, b0, b1) = (a.min_x(), a.max_x(), b.min_x(), b.max_x());
    if a0.is_nan() || a1.is_nan() || b0.is_nan() || b1.is_nan() {
        return f64::INFINITY;
    }
    let left = a0.max(b0);
    let right = a1.min(b1);
    let overlap = right - left;
    if overlap.is_nan() { f64::INFINITY } else { overlap.max(0.0) }
}

/// Returns whether `actual` satisfies `planned` on `display`, accepting either
/// an exact match within [`PARK_CONFIRM_TOLERANCE`] or upward AppKit Y-clamping
/// that keeps the window tucked horizontally off-screen.
#[must_use]
pub fn is_parked_at(actual: Rect, planned: &ParkedPlacement, display: &DisplayInfo) -> bool {
    if !is_finite_rect(actual) || !is_finite_rect(planned.frame) {
        return false;
    }
    if actual.is_close(planned.frame, PARK_CONFIRM_TOLERANCE) {
        return true;
    }
    if !is_finite_rect(display.visible_area) {
        return false;
    }
    let vis = display.visible_area.standardized();
    let act = actual.standardized();
    let plan = planned.frame.standardized();
    match planned.corner {
        ParkingCorner::BottomRight | ParkingCorner::TopRight => {
            act.min_y() <= plan.min_y()
                && act.min_y() >= vis.min_y()
                && horizontal_overlap(act, vis) <= PARK_SLIVER + PARK_CONFIRM_TOLERANCE
                && (act.min_x() - plan.min_x()).abs() <= PARK_CONFIRM_TOLERANCE
        }
        ParkingCorner::BottomLeft | ParkingCorner::TopLeft => {
            act.min_y() <= plan.min_y()
                && act.min_y() >= vis.min_y()
                && horizontal_overlap(act, vis) <= PARK_SLIVER + PARK_CONFIRM_TOLERANCE
                && (act.max_x() - plan.max_x()).abs() <= PARK_CONFIRM_TOLERANCE
        }
        ParkingCorner::BottomEdge => {
            let min_y_floor = (plan.min_y() - COVER_HEIGHT).max(vis.min_y());
            act.min_y() >= min_y_floor
                && act.min_y() <= plan.min_y() + PARK_CONFIRM_TOLERANCE
                && (act.min_x() - plan.min_x()).abs() <= PARK_CONFIRM_TOLERANCE
        }
    }
}

fn cover_rect_for(vis: Rect, placement: &ParkedPlacement) -> Rect {
    let w = COVER_WIDTH.min(vis.width());
    let h = COVER_HEIGHT.min(vis.height());
    match placement.corner {
        ParkingCorner::BottomRight => Rect::new(vis.max_x() - w, vis.max_y() - h, w, h),
        ParkingCorner::BottomLeft => Rect::new(vis.min_x(), vis.max_y() - h, w, h),
        ParkingCorner::TopRight => Rect::new(vis.max_x() - w, vis.min_y(), w, h),
        ParkingCorner::TopLeft => Rect::new(vis.min_x(), vis.min_y(), w, h),
        ParkingCorner::BottomEdge => {
            let strip_h = COVER_WIDTH.min(vis.height());
            let frame = sanitize_rect(placement.frame);
            let left = frame.min_x().max(vis.min_x());
            let right = frame.max_x().min(vis.max_x());
            if right > left {
                Rect::new(left, vis.max_y() - strip_h, right - left, strip_h)
            } else {
                let strip_w = COVER_HEIGHT.min(vis.width());
                let x = vis.min_x() + (vis.width() - strip_w) * 0.5;
                Rect::new(x, vis.max_y() - strip_h, strip_w, strip_h)
            }
        }
    }
}

/// Computes the sliver cover rectangle for every `(display, corner)` pair
/// currently holding at least one parked window.
#[must_use]
pub fn active_cover_rects(
    placements: &[(&DisplayInfo, &ParkedPlacement)],
) -> BTreeMap<(DisplayUuid, ParkingCorner), Rect> {
    let mut covers: BTreeMap<(DisplayUuid, ParkingCorner), Rect> = BTreeMap::new();
    for &(display, placement) in placements {
        let vis = sanitize_rect(display.visible_area);
        if vis.is_empty() {
            continue;
        }
        let rect = cover_rect_for(vis, placement);
        let key = (display.uuid.clone(), placement.corner);
        covers
            .entry(key)
            .and_modify(|existing| {
                if placement.corner == ParkingCorner::BottomEdge {
                    *existing = existing.union(rect);
                }
            })
            .or_insert(rect);
    }
    covers
}

/// Orders unique `windows` from backmost to frontmost according to
/// `front_to_back` so parking writes preserve Z-order. Windows absent from
/// `front_to_back` come first in ascending `WindowId` order.
#[must_use]
pub fn order_back_to_front(windows: &[WindowId], front_to_back: &[WindowId]) -> Vec<WindowId> {
    let unique: BTreeSet<WindowId> = windows.iter().copied().collect();
    let mut rank: BTreeMap<WindowId, usize> = BTreeMap::new();
    for (idx, &wid) in front_to_back.iter().enumerate() {
        if unique.contains(&wid) {
            rank.entry(wid).or_insert(idx);
        }
    }
    let mut ordered: Vec<WindowId> = unique.into_iter().collect();
    ordered.sort_by(|a, b| match (rank.get(a), rank.get(b)) {
        (Some(ra), Some(rb)) => rb.cmp(ra).then_with(|| a.cmp(b)),
        (None, Some(_)) => std::cmp::Ordering::Less,
        (Some(_), None) => std::cmp::Ordering::Greater,
        (None, None) => a.cmp(b),
    });
    ordered
}

/// Per-window parking lifecycle state.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ParkState {
    /// A park frame write has been issued and is waiting to settle off-screen.
    Settling { planned: ParkedPlacement, parked_at: Instant, attempts: u32 },
    /// Confirmed parked off-screen.
    Parked { planned: ParkedPlacement, attempts: u32 },
    /// An unpark frame write has been issued and is waiting for on-screen
    /// arrival confirmation.
    Restoring { target: Rect, started_at: Instant, retries: u8 },
    /// Unpark retries exhausted; fast 1 s retries stopped while retaining `target` for recovery.
    RestoreStalled { target: Rect },
    /// Session-exempt after hitting the truce twice within [`EXEMPT_WINDOW`].
    Exempt,
}

/// Events accepted by [`ParkTable::step`].
#[derive(Debug, Clone)]
pub enum ParkEvent {
    /// Request that `window` be parked at `planned`.
    ParkRequested { window: WindowId, planned: ParkedPlacement },
    /// Request that `window` be restored on-screen to `target`.
    UnparkRequested { window: WindowId, target: Rect },
    /// Periodic 1 s retry timer tick for a window in [`ParkState::Restoring`].
    RestoreTick(WindowId),
    /// Slow recovery probe for a [`ParkState::RestoreStalled`] window, refreshing its target.
    RetryStalled { window: WindowId, target: Rect },
    /// Clear all [`ParkState::Restoring`] and [`ParkState::RestoreStalled`] entries.
    ClearRestoring,
    /// Report an observed frame for `window` on `display`.
    ObservedFrame { window: WindowId, frame: Rect, display: DisplayInfo },
    /// Notify that an application was unhidden (`Cmd-H`), arming [`UNHIDE_GRACE`].
    AppUnhidden,
    /// Notify that `window` closed and all its parking state can be dropped.
    WindowClosed(WindowId),
    /// Notify that display topology changed, resetting active fight-back counters.
    TopologyChanged,
}

/// Effects emitted by [`ParkTable::step`] for the caller to execute.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ParkAction {
    /// Issue an Accessibility frame write to park `window`.
    WritePark { window: WindowId, planned: ParkedPlacement },
    /// Issue an Accessibility frame write to restore `window`.
    WriteRestore { window: WindowId, target: Rect },
    /// Re-issue a restore frame write after a [`RESTORE_RETRY_INTERVAL`] tick.
    RetryRestore { window: WindowId, target: Rect },
    /// Abandon `Restoring` state after [`RESTORE_MAX_RETRIES`] failed retries.
    Abandoned { window: WindowId },
    /// Stop trying to park `window` and move it onto the visible workspace.
    RehomeToVisible(WindowId),
}

/// Explicit state machine tracking per-window off-screen parking, settle grace,
/// `Cmd-H` unhide grace, 3-strike truce re-homing, repeat-truce session
/// exemption, and bounded `Restoring` retry/abandonment.
///
/// States per window (absent means untracked/visible):
/// - `Settling { planned, parked_at, attempts }`
/// - `Parked { planned, attempts }`
/// - `Restoring { target, started_at, retries }`
/// - `RestoreStalled { target }`
/// - `Exempt`
///
/// Transitions:
/// - `(_, ParkRequested)` -> if `Exempt`: ignore; else `Settling` + `WritePark`
/// - `(_, UnparkRequested)` -> if `Exempt`: ignore; else `Restoring { retries: 0 }` + `WriteRestore`
/// - `(Restoring, RestoreTick)` ->
///     - `retries < RESTORE_MAX_RETRIES` -> `Restoring { retries + 1 }` + `RetryRestore`
///     - else -> `RestoreStalled { target }` + `Abandoned`
/// - `(RestoreStalled, RetryStalled { target })` -> `RestoreStalled { target }` + `RetryRestore`
/// - `(Settling, ObservedFrame)` ->
///     - `is_parked_at` -> `Parked`
///     - within `PARK_SETTLE_GRACE` or `unhide_grace_until` -> ignore
///     - else `attempts + 1 < REPARK_ATTEMPT_LIMIT` -> `Settling` + `WritePark`
///     - else -> truce (`RehomeToVisible`; `Exempt` if repeat within `EXEMPT_WINDOW`, else untracked)
/// - `(Parked, ObservedFrame)` ->
///     - `is_parked_at` or within `unhide_grace_until` -> ignore
///     - else `attempts + 1 < REPARK_ATTEMPT_LIMIT` -> `Settling` + `WritePark`
///     - else -> truce (`RehomeToVisible`; `Exempt` if repeat within `EXEMPT_WINDOW`, else untracked)
/// - `(Restoring | RestoreStalled, ObservedFrame)` -> if within `RESTORE_CONFIRM_TOLERANCE` of `target` -> untracked
/// - `(_, AppUnhidden)` -> arm `unhide_grace_until = now + UNHIDE_GRACE`
/// - `(_, WindowClosed)` -> remove state and truce history for window
/// - `(_, TopologyChanged)` -> reset `attempts` to `0` on `Settling` and `Parked`
/// - `(_, ClearRestoring)` -> drop all windows in `Restoring` or `RestoreStalled`
#[derive(Debug, Clone, Default)]
pub struct ParkTable {
    states: BTreeMap<WindowId, ParkState>,
    last_truce_at: BTreeMap<WindowId, Instant>,
    unhide_grace_until: Option<Instant>,
    revision: u64,
}

impl PartialEq for ParkTable {
    fn eq(&self, other: &Self) -> bool {
        self.states == other.states
            && self.last_truce_at == other.last_truce_at
            && self.unhide_grace_until == other.unhide_grace_until
    }
}

impl ParkTable {
    /// Creates an empty parking table.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Monotonic counter incremented on every state transition in [`Self::step`].
    #[must_use]
    pub const fn revision(&self) -> u64 {
        self.revision
    }

    fn bump_revision(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }

    /// Returns the current parking state of `window`, if tracked.
    #[must_use]
    pub fn state(&self, window: WindowId) -> Option<&ParkState> {
        self.states.get(&window)
    }

    /// Returns whether `window` is currently `Settling` or `Parked`.
    #[must_use]
    pub fn is_parked_or_settling(&self, window: WindowId) -> bool {
        matches!(self.states.get(&window), Some(ParkState::Settling { .. } | ParkState::Parked { .. }))
    }

    /// Returns whether `window` exhausted fast restore retries and awaits recovery.
    #[must_use]
    pub fn is_restore_stalled(&self, window: WindowId) -> bool {
        matches!(self.states.get(&window), Some(ParkState::RestoreStalled { .. }))
    }

    /// Iterates over all windows currently in `RestoreStalled` with their target frames.
    pub fn stalled_restores(&self) -> impl Iterator<Item = (WindowId, Rect)> + '_ {
        self.states.iter().filter_map(|(&wid, state)| match *state {
            ParkState::RestoreStalled { target } => Some((wid, target)),
            ParkState::Settling { .. } | ParkState::Parked { .. } | ParkState::Restoring { .. } | ParkState::Exempt => {
                None
            }
        })
    }

    /// Iterates over all windows currently in `Restoring` with their target frames.
    pub fn restoring_windows(&self) -> impl Iterator<Item = (WindowId, Rect)> + '_ {
        self.states.iter().filter_map(|(&wid, state)| match *state {
            ParkState::Restoring { target, .. } => Some((wid, target)),
            ParkState::Settling { .. }
            | ParkState::Parked { .. }
            | ParkState::RestoreStalled { .. }
            | ParkState::Exempt => None,
        })
    }

    /// Returns whether `window` is session-exempt from parking.
    #[must_use]
    pub fn is_exempt(&self, window: WindowId) -> bool {
        matches!(self.states.get(&window), Some(ParkState::Exempt))
    }

    /// Returns the last time `window` triggered a truce, if any.
    #[must_use]
    pub fn last_truce_at(&self, window: WindowId) -> Option<Instant> {
        self.last_truce_at.get(&window).copied()
    }

    /// Returns the active bulk-unhide grace deadline, if armed.
    #[must_use]
    pub const fn unhide_grace_until(&self) -> Option<Instant> {
        self.unhide_grace_until
    }

    /// Returns whether `now` falls strictly before the active bulk-unhide grace deadline.
    #[must_use]
    pub fn in_unhide_grace(&self, now: Instant) -> bool {
        self.unhide_grace_until.is_some_and(|until| now < until)
    }

    /// Iterates over all window IDs currently tracked in any parking state.
    pub fn tracked_windows(&self) -> impl Iterator<Item = WindowId> + '_ {
        self.states.keys().copied()
    }

    /// Iterates over all windows currently in `Settling` or `Parked` state with
    /// their planned placements.
    pub fn active_placements(&self) -> impl Iterator<Item = (WindowId, &ParkedPlacement)> {
        self.states.iter().filter_map(|(&wid, state)| match state {
            ParkState::Settling { planned, .. } | ParkState::Parked { planned, .. } => Some((wid, planned)),
            ParkState::Restoring { .. } | ParkState::RestoreStalled { .. } | ParkState::Exempt => None,
        })
    }

    /// Returns the number of tracked windows in the table.
    #[must_use]
    pub fn len(&self) -> usize {
        self.states.len()
    }

    /// Returns whether the table tracks no windows.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.states.is_empty()
    }

    /// Advances the state machine by one event at `now`, returning actions for
    /// the caller to execute.
    #[must_use]
    pub fn step(&mut self, now: Instant, event: ParkEvent) -> Vec<ParkAction> {
        match event {
            ParkEvent::ParkRequested { window, planned } => self.on_park_requested(now, window, planned),
            ParkEvent::UnparkRequested { window, target } => self.on_unpark_requested(now, window, target),
            ParkEvent::RestoreTick(window) => self.on_restore_tick(now, window),
            ParkEvent::RetryStalled { window, target } => match self.states.get(&window) {
                Some(&ParkState::RestoreStalled { target: prev }) => {
                    if prev != target {
                        self.states.insert(window, ParkState::RestoreStalled { target });
                        self.bump_revision();
                    }
                    vec![ParkAction::RetryRestore { window, target }]
                }
                Some(
                    ParkState::Settling { .. }
                    | ParkState::Parked { .. }
                    | ParkState::Restoring { .. }
                    | ParkState::Exempt,
                )
                | None => Vec::new(),
            },
            ParkEvent::ClearRestoring => {
                let before = self.states.len();
                self.states.retain(|_, s| !matches!(s, ParkState::Restoring { .. } | ParkState::RestoreStalled { .. }));
                if self.states.len() != before {
                    self.bump_revision();
                }
                Vec::new()
            }
            ParkEvent::ObservedFrame { window, frame, display } => self.on_observed_frame(now, window, frame, &display),
            ParkEvent::AppUnhidden => {
                let deadline = now.saturating_add(UNHIDE_GRACE);
                self.unhide_grace_until =
                    Some(self.unhide_grace_until.map_or(deadline, |existing| existing.max(deadline)));
                Vec::new()
            }
            ParkEvent::WindowClosed(window) => {
                if self.states.remove(&window).is_some() {
                    self.bump_revision();
                }
                self.last_truce_at.remove(&window);
                Vec::new()
            }
            ParkEvent::TopologyChanged => {
                let mut changed = false;
                for state in self.states.values_mut() {
                    match state {
                        ParkState::Settling { attempts, .. } | ParkState::Parked { attempts, .. } => {
                            if *attempts != 0 {
                                *attempts = 0;
                                changed = true;
                            }
                        }
                        ParkState::Restoring { .. } | ParkState::RestoreStalled { .. } | ParkState::Exempt => {}
                    }
                }
                if changed {
                    self.bump_revision();
                }
                Vec::new()
            }
        }
    }

    fn on_park_requested(&mut self, now: Instant, window: WindowId, planned: ParkedPlacement) -> Vec<ParkAction> {
        let attempts = match self.states.get(&window) {
            Some(ParkState::Exempt) => return Vec::new(),
            Some(ParkState::Settling { attempts, .. } | ParkState::Parked { attempts, .. }) => *attempts,
            Some(ParkState::Restoring { .. } | ParkState::RestoreStalled { .. }) | None => 0,
        };
        self.states.insert(window, ParkState::Settling { planned, parked_at: now, attempts });
        self.bump_revision();
        vec![ParkAction::WritePark { window, planned }]
    }

    fn on_unpark_requested(&mut self, now: Instant, window: WindowId, target: Rect) -> Vec<ParkAction> {
        if matches!(self.states.get(&window), Some(ParkState::Exempt)) {
            return Vec::new();
        }
        self.states.insert(window, ParkState::Restoring { target, started_at: now, retries: 0 });
        self.bump_revision();
        vec![ParkAction::WriteRestore { window, target }]
    }

    fn on_restore_tick(&mut self, now: Instant, window: WindowId) -> Vec<ParkAction> {
        let Some(&ParkState::Restoring { target, retries, .. }) = self.states.get(&window) else {
            return Vec::new();
        };
        self.bump_revision();
        if retries < RESTORE_MAX_RETRIES {
            self.states.insert(window, ParkState::Restoring { target, started_at: now, retries: retries + 1 });
            vec![ParkAction::RetryRestore { window, target }]
        } else {
            self.states.insert(window, ParkState::RestoreStalled { target });
            vec![ParkAction::Abandoned { window }]
        }
    }

    fn on_observed_frame(
        &mut self,
        now: Instant,
        window: WindowId,
        frame: Rect,
        display: &DisplayInfo,
    ) -> Vec<ParkAction> {
        let Some(&state) = self.states.get(&window) else {
            return Vec::new();
        };
        match state {
            ParkState::Exempt => Vec::new(),
            ParkState::Settling { planned, parked_at, attempts } => {
                if is_parked_at(frame, &planned, display) {
                    self.states.insert(window, ParkState::Parked { planned, attempts });
                    self.bump_revision();
                    return Vec::new();
                }
                if now.saturating_since(parked_at) < PARK_SETTLE_GRACE || self.in_unhide_grace(now) {
                    return Vec::new();
                }
                self.record_resistance(now, window, planned, attempts)
            }
            ParkState::Parked { planned, attempts } => {
                if is_parked_at(frame, &planned, display) || self.in_unhide_grace(now) {
                    return Vec::new();
                }
                self.record_resistance(now, window, planned, attempts)
            }
            ParkState::Restoring { target, .. } | ParkState::RestoreStalled { target } => {
                if !frame.is_null() && !target.is_null() && frame.is_close(target, RESTORE_CONFIRM_TOLERANCE) {
                    self.states.remove(&window);
                    self.bump_revision();
                }
                Vec::new()
            }
        }
    }

    fn record_resistance(
        &mut self,
        now: Instant,
        window: WindowId,
        planned: ParkedPlacement,
        attempts: u32,
    ) -> Vec<ParkAction> {
        self.bump_revision();
        let next_attempts = attempts.saturating_add(1);
        if next_attempts >= REPARK_ATTEMPT_LIMIT {
            let repeat_within_window = self
                .last_truce_at
                .get(&window)
                .is_some_and(|&prev| now >= prev && now.saturating_since(prev) <= EXEMPT_WINDOW);
            self.last_truce_at.insert(window, now);
            if repeat_within_window {
                self.states.insert(window, ParkState::Exempt);
            } else {
                self.states.remove(&window);
            }
            vec![ParkAction::RehomeToVisible(window)]
        } else {
            self.states.insert(window, ParkState::Settling { planned, parked_at: now, attempts: next_attempts });
            vec![ParkAction::WritePark { window, planned }]
        }
    }

    /// Checks every state-machine invariant of the parking table.
    pub fn check_invariants(&self) -> Result<(), InvariantViolation> {
        for (&window, state) in &self.states {
            match state {
                ParkState::Settling { attempts, .. } | ParkState::Parked { attempts, .. } => {
                    chk!(
                        *attempts < REPARK_ATTEMPT_LIMIT,
                        "ParkTable",
                        "window {window} has attempts={attempts} >= REPARK_ATTEMPT_LIMIT ({REPARK_ATTEMPT_LIMIT})"
                    );
                }
                ParkState::Restoring { retries, .. } => {
                    chk!(
                        *retries <= RESTORE_MAX_RETRIES,
                        "ParkTable",
                        "window {window} has retries={retries} > RESTORE_MAX_RETRIES ({RESTORE_MAX_RETRIES})"
                    );
                }
                ParkState::RestoreStalled { .. } => {}
                ParkState::Exempt => {
                    chk!(
                        self.last_truce_at.contains_key(&window),
                        "ParkTable",
                        "exempt window {window} is missing a truce timestamp"
                    );
                }
            }
        }
        Ok(())
    }
}
