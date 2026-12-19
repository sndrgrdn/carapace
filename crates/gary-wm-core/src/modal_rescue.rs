use crate::chk;
use crate::invariant::InvariantViolation;
use crate::model::{DisplayInfo, ListedWindow};
use crate::time::Instant;
use gary_wm_types::{Pid, Point, Rect, Size, WindowId};
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

/// Window during which a recently restored or rescued window is not rescued again.
pub const RECENT_RESTORE_WINDOW: Duration = Duration::from_secs(5);

/// Maximum horizontal or vertical overlap (in points) with a display's frame for
/// a window to still be considered genuinely off-screen.
pub const OFF_SCREEN_OVERLAP_TOLERANCE: f64 = 2.0;

/// WindowServer layers eligible for off-screen modal dialog rescue:
/// normal (`0`), floating/palette (`3`), and modal panel (`8`).
#[must_use]
pub const fn is_candidate_layer(level: i32) -> bool {
    matches!(level, 0 | 3 | 8)
}

fn is_finite_positive_rect(r: Rect) -> bool {
    if r.is_null() {
        return false;
    }
    let s = r.standardized();
    s.origin.x.is_finite()
        && s.origin.y.is_finite()
        && s.size.width.is_finite()
        && s.size.height.is_finite()
        && s.size.width > 0.0
        && s.size.height > 0.0
        && s.max_x().is_finite()
        && s.max_y().is_finite()
}

/// Computes the centered top-left origin for a window of `size` inside `area`,
/// clamping to `area`'s top-left when `size` exceeds `area`.
#[must_use]
pub fn center_on(size: Size, area: Rect) -> Point {
    let a = if area.is_null() { Rect::ZERO } else { area.standardized() };
    let w = if size.width.is_finite() { size.width.abs() } else { 0.0 };
    let h = if size.height.is_finite() { size.height.abs() } else { 0.0 };
    let x = a.min_x() + ((a.width() - w) * 0.5).max(0.0);
    let y = a.min_y() + ((a.height() - h) * 0.5).max(0.0);
    Point::new(if x.is_finite() { x } else { 0.0 }, if y.is_finite() { y } else { 0.0 })
}

/// Returns whether `frame` has its center outside every display in `displays`
/// and overlaps every display by at most [`OFF_SCREEN_OVERLAP_TOLERANCE`] pt
/// along at least one axis of the intersection (meaning it is genuinely off-screen
/// or tucked into a parking sliver, not visibly on-screen).
#[must_use]
pub fn is_offscreen_on_all_displays(frame: Rect, displays: &[DisplayInfo]) -> bool {
    if displays.is_empty() || !is_finite_positive_rect(frame) {
        return false;
    }
    let f = frame.standardized();
    let center = Point::new(f.mid_x(), f.mid_y());
    if !center.x.is_finite() || !center.y.is_finite() {
        return false;
    }
    let mut saw_valid_display = false;
    for d in displays {
        if !is_finite_positive_rect(d.frame) {
            continue;
        }
        saw_valid_display = true;
        let df = d.frame.standardized();
        if df.contains_point(center) {
            return false;
        }
        let inter = f.intersection(df);
        if !inter.is_empty()
            && inter.width() > OFF_SCREEN_OVERLAP_TOLERANCE
            && inter.height() > OFF_SCREEN_OVERLAP_TOLERANCE
        {
            return false;
        }
    }
    saw_valid_display
}

/// Events accepted by [`ModalRescue::step`].
#[derive(Debug, Clone)]
pub enum ModalRescueEvent<'a> {
    /// Scan WindowServer `ListScope::All` entries for off-screen modals belonging
    /// to processes that currently have parked windows.
    Scan {
        displays: &'a [DisplayInfo],
        active_display: &'a DisplayInfo,
        parked_pids: &'a BTreeSet<Pid>,
        parked_windows: &'a BTreeSet<WindowId>,
        listed: &'a [ListedWindow],
    },
    /// Record that `window` was intentionally restored/unparked so it is ignored
    /// for [`RECENT_RESTORE_WINDOW`].
    NoteRestored(WindowId),
    /// Drop tracking for a closed window.
    WindowClosed(WindowId),
    /// Clear all recent-restore guards (for example, when tiling is disabled).
    Clear,
}

/// Explicit state machine that rescues off-screen modal dialogs spawned over
/// parked parent windows without thrashing recently restored or rescued windows.
///
/// State:
/// - `recent: BTreeMap<WindowId, Instant>` — windows restored or rescued within
///   [`RECENT_RESTORE_WINDOW`] (5 s) of `last_now`.
/// - `last_now: Instant` — high-water monotonic timestamp seen by the machine.
///
/// Transitions:
/// - `Scan` -> prunes expired `recent` entries; for every eligible off-screen
///   modal in `listed` (layer `0 | 3 | 8`, `alpha > 0.0`, owned by `parked_pids`,
///   not in `parked_windows`, not in `recent`), records it in `recent` and returns
///   `(pid, id, center_on(frame.size, active_display.visible_area))` in ascending
///   `WindowId` order.
/// - `NoteRestored(id)` -> prunes expired entries and records `(id, now)`.
/// - `WindowClosed(id)` -> removes `id` from `recent`.
/// - `Clear` -> clears `recent`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ModalRescue {
    recent: BTreeMap<WindowId, Instant>,
    last_now: Instant,
}

impl ModalRescue {
    /// Creates an empty modal rescue tracker.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns whether `window` is currently protected by the recent-restore guard at `now`.
    #[must_use]
    pub fn is_recent(&self, window: WindowId, now: Instant) -> bool {
        self.recent.get(&window).is_some_and(|&at| now.saturating_since(at) < RECENT_RESTORE_WINDOW)
    }

    /// Returns the number of tracked recent-restore entries.
    #[must_use]
    pub fn recent_len(&self) -> usize {
        self.recent.len()
    }

    /// Advances the state machine by one event at `now`, returning `(pid, window, origin)`
    /// triples for any off-screen modal dialogs that must be repositioned.
    #[must_use]
    pub fn step(&mut self, now: Instant, event: ModalRescueEvent<'_>) -> Vec<(Pid, WindowId, Point)> {
        let now = self.last_now.max(now);
        self.last_now = now;
        self.prune(now);
        let out = match event {
            ModalRescueEvent::Scan { displays, active_display, parked_pids, parked_windows, listed } => {
                if parked_pids.is_empty() || !is_finite_positive_rect(active_display.visible_area) {
                    Vec::new()
                } else {
                    let mut candidates: BTreeMap<WindowId, (Pid, Point)> = BTreeMap::new();
                    for w in listed {
                        if !is_candidate_layer(w.level)
                            || !(w.alpha.is_finite() && w.alpha > 0.0)
                            || !parked_pids.contains(&w.pid)
                            || parked_windows.contains(&w.id)
                            || self.is_recent(w.id, now)
                            || !is_offscreen_on_all_displays(w.frame, displays)
                        {
                            continue;
                        }
                        let pt = center_on(w.frame.standardized().size, active_display.visible_area);
                        candidates.entry(w.id).or_insert((w.pid, pt));
                    }
                    let mut rescued = Vec::with_capacity(candidates.len());
                    for (wid, (pid, pt)) in candidates {
                        self.recent.insert(wid, now);
                        rescued.push((pid, wid, pt));
                    }
                    rescued
                }
            }
            ModalRescueEvent::NoteRestored(window) => {
                self.recent.insert(window, now);
                Vec::new()
            }
            ModalRescueEvent::WindowClosed(window) => {
                self.recent.remove(&window);
                Vec::new()
            }
            ModalRescueEvent::Clear => {
                self.recent.clear();
                Vec::new()
            }
        };
        debug_assert_eq!(self.check_invariants(), Ok(()));
        out
    }

    fn prune(&mut self, now: Instant) {
        self.recent.retain(|_, &mut at| now.saturating_since(at) < RECENT_RESTORE_WINDOW);
    }

    /// Checks every state-machine invariant of the modal rescue tracker.
    pub fn check_invariants(&self) -> Result<(), InvariantViolation> {
        for (&window, &at) in &self.recent {
            chk!(
                at <= self.last_now,
                "ModalRescue",
                "window {window} has recent timestamp {at:?} after last_now {:?}",
                self.last_now
            );
            chk!(
                self.last_now.saturating_since(at) < RECENT_RESTORE_WINDOW,
                "ModalRescue",
                "window {window} expired recent guard was not pruned"
            );
        }
        Ok(())
    }
}
