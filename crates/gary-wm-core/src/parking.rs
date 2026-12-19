mod geometry;

pub use geometry::{
    COVER_HEIGHT, COVER_WIDTH, PARK_CONFIRM_TOLERANCE, PARK_SLIVER, ParkedPlacement, ParkingCorner, active_cover_rects,
    is_parked_at, order_back_to_front, plan_park,
};

use crate::chk;
use crate::invariant::InvariantViolation;
use crate::model::{DisplayInfo, DisplayUuid};
use crate::time::Instant;
use crate::timer::{Token, Tokens};
use gary_wm_types::{Rect, WindowId};
use std::collections::BTreeMap;
use std::time::Duration;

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

/// Per-window parking lifecycle state.
#[derive(Debug, Clone, PartialEq)]
pub enum ParkState {
    /// A park frame write has been issued and is waiting to settle off-screen.
    Settling { planned: ParkedPlacement, display: DisplayUuid, parked_at: Instant, attempts: u32 },
    /// Confirmed parked off-screen.
    Parked { planned: ParkedPlacement, display: DisplayUuid, attempts: u32 },
    /// An unpark frame write has been issued and is waiting for on-screen
    /// arrival confirmation.
    Restoring { target: Rect, started_at: Instant, retries: u8, retry_timer: Option<Token> },
    /// Unpark retries exhausted; fast 1 s retries stopped while retaining `target` for recovery.
    RestoreStalled { target: Rect },
    /// Session-exempt after hitting the truce twice within [`EXEMPT_WINDOW`].
    Exempt,
}

/// Events accepted by [`ParkTable::step`].
#[derive(Debug, Clone)]
pub enum ParkEvent {
    /// Request that `window` be parked at `planned` on `display`.
    ParkRequested { window: WindowId, planned: ParkedPlacement, display: DisplayUuid },
    /// Request that `window` be restored on-screen to `target`.
    UnparkRequested { window: WindowId, target: Rect },
    /// Periodic 1 s retry timer tick for a window in [`ParkState::Restoring`].
    RestoreTick { window: WindowId, token: Token },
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
    /// Cancel an obsolete `ParkRestoreRetry` timer for `window`.
    CancelRestoreTimer { window: WindowId, token: Token },
}

/// Explicit state machine tracking per-window off-screen parking, settle grace,
/// `Cmd-H` unhide grace, 3-strike truce re-homing, repeat-truce session
/// exemption, and bounded `Restoring` retry/abandonment.
///
/// States per window (absent means untracked/visible):
/// - `Settling { planned, display, parked_at, attempts }`
/// - `Parked { planned, display, attempts }`
/// - `Restoring { target, started_at, retries, retry_timer }`
/// - `RestoreStalled { target }`
/// - `Exempt`
///
/// Transitions:
/// - `(_, ParkRequested)` -> if `Exempt`: ignore; else `Settling` + `WritePark` (+ `CancelRestoreTimer` if replacing armed `Restoring`)
/// - `(_, UnparkRequested)` -> if `Exempt`: ignore; else `Restoring { retries: 0, retry_timer: None }` + `WriteRestore` (+ `CancelRestoreTimer` if replacing armed `Restoring`)
/// - `(Restoring { retry_timer: Some(t), .. }, RestoreTick { token })` if `t == token` ->
///     - `retries < RESTORE_MAX_RETRIES` -> `Restoring { retries + 1, retry_timer: None }` + `RetryRestore`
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
/// - `(Restoring | RestoreStalled, ObservedFrame)` -> if within `RESTORE_CONFIRM_TOLERANCE` of `target` -> untracked (+ `CancelRestoreTimer` if armed)
/// - `(_, AppUnhidden)` -> arm `unhide_grace_until = now + UNHIDE_GRACE`
/// - `(_, WindowClosed)` -> remove state and truce history for window (+ `CancelRestoreTimer` if armed)
/// - `(_, TopologyChanged)` -> reset `attempts` to `0` on `Settling` and `Parked`
/// - `(_, ClearRestoring)` -> drop all windows in `Restoring` or `RestoreStalled` (+ `CancelRestoreTimer` for armed timers)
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

    /// Returns the display UUID where `window` is currently parked or settling, if any.
    #[must_use]
    pub fn park_display(&self, window: WindowId) -> Option<&DisplayUuid> {
        match self.states.get(&window) {
            Some(ParkState::Settling { display, .. } | ParkState::Parked { display, .. }) => Some(display),
            Some(ParkState::Restoring { .. } | ParkState::RestoreStalled { .. } | ParkState::Exempt) | None => None,
        }
    }

    /// Returns the armed `ParkRestoreRetry` timer token for `window`, if any.
    #[must_use]
    pub fn restore_timer(&self, window: WindowId) -> Option<Token> {
        match self.states.get(&window) {
            Some(ParkState::Restoring { retry_timer, .. }) => *retry_timer,
            Some(
                ParkState::Settling { .. }
                | ParkState::Parked { .. }
                | ParkState::RestoreStalled { .. }
                | ParkState::Exempt,
            )
            | None => None,
        }
    }

    /// Returns whether any `Restoring` window currently has an armed retry timer.
    #[must_use]
    pub fn has_any_restore_timers(&self) -> bool {
        self.states.values().any(|s| matches!(s, ParkState::Restoring { retry_timer: Some(_), .. }))
    }

    /// Stores `token` as the active restore retry timer for a `Restoring` window,
    /// returning any previously armed token that should be cancelled.
    pub fn set_restore_timer(&mut self, window: WindowId, token: Token) -> Option<Token> {
        match self.states.get_mut(&window) {
            Some(ParkState::Restoring { retry_timer, .. }) => retry_timer.replace(token),
            Some(
                ParkState::Settling { .. }
                | ParkState::Parked { .. }
                | ParkState::RestoreStalled { .. }
                | ParkState::Exempt,
            )
            | None => None,
        }
    }

    /// Clears and returns the armed restore retry timer for `window`, if any.
    pub fn clear_restore_timer(&mut self, window: WindowId) -> Option<Token> {
        match self.states.get_mut(&window) {
            Some(ParkState::Restoring { retry_timer, .. }) => retry_timer.take(),
            Some(
                ParkState::Settling { .. }
                | ParkState::Parked { .. }
                | ParkState::RestoreStalled { .. }
                | ParkState::Exempt,
            )
            | None => None,
        }
    }

    /// Clears and returns all armed restore retry timers across every `Restoring` window.
    pub fn take_all_restore_timers(&mut self) -> Vec<(WindowId, Token)> {
        let mut taken = Vec::new();
        for (&wid, state) in &mut self.states {
            if let ParkState::Restoring { retry_timer, .. } = state
                && let Some(tok) = retry_timer.take()
            {
                taken.push((wid, tok));
            }
        }
        taken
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
        self.states.iter().filter_map(|(&wid, state)| match state {
            ParkState::RestoreStalled { target } => Some((wid, *target)),
            ParkState::Settling { .. } | ParkState::Parked { .. } | ParkState::Restoring { .. } | ParkState::Exempt => {
                None
            }
        })
    }

    /// Iterates over all windows currently in `Restoring` with their target frames.
    pub fn restoring_windows(&self) -> impl Iterator<Item = (WindowId, Rect)> + '_ {
        self.states.iter().filter_map(|(&wid, state)| match state {
            ParkState::Restoring { target, .. } => Some((wid, *target)),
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
            ParkEvent::ParkRequested { window, planned, display } => {
                self.on_park_requested(now, window, planned, display)
            }
            ParkEvent::UnparkRequested { window, target } => self.on_unpark_requested(now, window, target),
            ParkEvent::RestoreTick { window, token } => self.on_restore_tick(now, window, token),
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
                let mut actions = Vec::new();
                let before = self.states.len();
                self.states.retain(|&wid, s| match s {
                    ParkState::Restoring { retry_timer, .. } => {
                        if let Some(token) = *retry_timer {
                            actions.push(ParkAction::CancelRestoreTimer { window: wid, token });
                        }
                        false
                    }
                    ParkState::RestoreStalled { .. } => false,
                    ParkState::Settling { .. } | ParkState::Parked { .. } | ParkState::Exempt => true,
                });
                if self.states.len() != before {
                    self.bump_revision();
                }
                actions
            }
            ParkEvent::ObservedFrame { window, frame, display } => self.on_observed_frame(now, window, frame, &display),
            ParkEvent::AppUnhidden => {
                let deadline = now.saturating_add(UNHIDE_GRACE);
                self.unhide_grace_until =
                    Some(self.unhide_grace_until.map_or(deadline, |existing| existing.max(deadline)));
                Vec::new()
            }
            ParkEvent::WindowClosed(window) => {
                let mut actions = Vec::new();
                if let Some(prev) = self.states.remove(&window) {
                    self.bump_revision();
                    if let ParkState::Restoring { retry_timer: Some(token), .. } = prev {
                        actions.push(ParkAction::CancelRestoreTimer { window, token });
                    }
                }
                self.last_truce_at.remove(&window);
                actions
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

    fn on_park_requested(
        &mut self,
        now: Instant,
        window: WindowId,
        planned: ParkedPlacement,
        display: DisplayUuid,
    ) -> Vec<ParkAction> {
        let mut actions = Vec::new();
        let attempts = match self.states.get(&window) {
            Some(ParkState::Exempt) => return actions,
            Some(ParkState::Settling { attempts, .. } | ParkState::Parked { attempts, .. }) => *attempts,
            Some(ParkState::Restoring { retry_timer, .. }) => {
                if let Some(token) = *retry_timer {
                    actions.push(ParkAction::CancelRestoreTimer { window, token });
                }
                0
            }
            Some(ParkState::RestoreStalled { .. }) | None => 0,
        };
        self.states.insert(window, ParkState::Settling { planned, display, parked_at: now, attempts });
        self.bump_revision();
        actions.push(ParkAction::WritePark { window, planned });
        actions
    }

    fn on_unpark_requested(&mut self, now: Instant, window: WindowId, target: Rect) -> Vec<ParkAction> {
        let mut actions = Vec::new();
        match self.states.get(&window) {
            Some(ParkState::Exempt) => return actions,
            Some(ParkState::Restoring { retry_timer: Some(token), .. }) => {
                actions.push(ParkAction::CancelRestoreTimer { window, token: *token });
            }
            Some(
                ParkState::Settling { .. }
                | ParkState::Parked { .. }
                | ParkState::Restoring { retry_timer: None, .. }
                | ParkState::RestoreStalled { .. },
            )
            | None => {}
        }
        self.states.insert(window, ParkState::Restoring { target, started_at: now, retries: 0, retry_timer: None });
        self.bump_revision();
        actions.push(ParkAction::WriteRestore { window, target });
        actions
    }

    fn on_restore_tick(&mut self, now: Instant, window: WindowId, token: Token) -> Vec<ParkAction> {
        let Some(&ParkState::Restoring { target, retries, retry_timer: Some(armed), .. }) = self.states.get(&window)
        else {
            return Vec::new();
        };
        if armed != token {
            return Vec::new();
        }
        self.bump_revision();
        if retries < RESTORE_MAX_RETRIES {
            self.states.insert(
                window,
                ParkState::Restoring { target, started_at: now, retries: retries + 1, retry_timer: None },
            );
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
        let Some(state) = self.states.get(&window).cloned() else {
            return Vec::new();
        };
        match state {
            ParkState::Exempt => Vec::new(),
            ParkState::Settling { planned, display: park_display, parked_at, attempts } => {
                if is_parked_at(frame, &planned, display) {
                    self.states.insert(window, ParkState::Parked { planned, display: park_display, attempts });
                    self.bump_revision();
                    return Vec::new();
                }
                if now.saturating_since(parked_at) < PARK_SETTLE_GRACE || self.in_unhide_grace(now) {
                    return Vec::new();
                }
                self.record_resistance(now, window, planned, park_display, attempts)
            }
            ParkState::Parked { planned, display: park_display, attempts } => {
                if is_parked_at(frame, &planned, display) || self.in_unhide_grace(now) {
                    return Vec::new();
                }
                self.record_resistance(now, window, planned, park_display, attempts)
            }
            ParkState::Restoring { target, retry_timer, .. } => {
                if !frame.is_null() && !target.is_null() && frame.is_close(target, RESTORE_CONFIRM_TOLERANCE) {
                    self.states.remove(&window);
                    self.bump_revision();
                    return retry_timer
                        .map(|token| ParkAction::CancelRestoreTimer { window, token })
                        .into_iter()
                        .collect();
                }
                Vec::new()
            }
            ParkState::RestoreStalled { target } => {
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
        display: DisplayUuid,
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
            self.states
                .insert(window, ParkState::Settling { planned, display, parked_at: now, attempts: next_attempts });
            vec![ParkAction::WritePark { window, planned }]
        }
    }

    /// Checks every state-machine invariant of the parking table.
    pub fn check_invariants(&self, tokens: &Tokens) -> Result<(), InvariantViolation> {
        for (&window, state) in &self.states {
            match state {
                ParkState::Settling { attempts, .. } | ParkState::Parked { attempts, .. } => {
                    chk!(
                        *attempts < REPARK_ATTEMPT_LIMIT,
                        "ParkTable",
                        "window {window} has attempts={attempts} >= REPARK_ATTEMPT_LIMIT ({REPARK_ATTEMPT_LIMIT})"
                    );
                }
                ParkState::Restoring { retries, retry_timer, .. } => {
                    chk!(
                        *retries <= RESTORE_MAX_RETRIES,
                        "ParkTable",
                        "window {window} has retries={retries} > RESTORE_MAX_RETRIES ({RESTORE_MAX_RETRIES})"
                    );
                    if let Some(tok) = retry_timer {
                        chk!(
                            tokens.issued(*tok),
                            "ParkTable",
                            "window {window} has unissued restore retry timer {tok:?}"
                        );
                    }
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
