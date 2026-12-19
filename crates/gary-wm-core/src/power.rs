use crate::chk;
use crate::coordinator::FlushMode;
use crate::effect::{Effect, arm_timer, cancel_timer};
use crate::invariant::InvariantViolation;
use crate::model::{DisplayInfo, DisplayUuid};
use crate::parking::ParkEvent;
use crate::ports::Observe;
use crate::root::Wm;
use crate::time::{Instant, WallTime};
use crate::timer::{TimerKind, Token, Tokens};
use gary_wm_types::{Pid, Rect};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU8;
use std::time::Duration;

/// Duration after wake/unlock (or an unobserved wall-clock jump) during which
/// inaccessible-window retirement stays paused.
pub const INACCESSIBLE_GRACE: Duration = Duration::from_secs(30);

/// Sliding window for detecting a logout departure burst of terminated apps.
pub const LOGOUT_BURST_WINDOW: Duration = Duration::from_secs(30);

/// Minimum number of distinct apps terminating within [`LOGOUT_BURST_WINDOW`]
/// to trigger logout-storm protection.
pub const LOGOUT_BURST_APPS: usize = 3;

/// Polling cadence while settling display topology and Accessibility readiness
/// after wake or unlock.
pub const WAKE_TOPOLOGY_SETTLE_POLL: Duration = Duration::from_millis(250);

/// Consecutive identical non-empty display topology signatures required on wake
/// before releasing layout writes and reasserting parked windows.
pub const WAKE_TOPOLOGY_REQUIRED_MATCHES: u8 = 2;

/// Platform-independent system power, display sleep, session activity, and
/// screen-lock events.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PowerEvent {
    /// System is about to sleep.
    WillSleep,
    /// System woke from sleep.
    DidWake,
    /// Displays went to sleep.
    ScreensDidSleep,
    /// Displays woke from sleep.
    ScreensDidWake,
    /// Console user session resigned active status.
    SessionResigned,
    /// Console user session became active.
    SessionBecameActive,
    /// Screen locked.
    ScreenLocked,
    /// Screen unlocked.
    ScreenUnlocked,
}

impl PowerEvent {
    /// Every power, display, session, and lock event variant.
    pub const ALL: [Self; 8] = [
        Self::WillSleep,
        Self::DidWake,
        Self::ScreensDidSleep,
        Self::ScreensDidWake,
        Self::SessionResigned,
        Self::SessionBecameActive,
        Self::ScreenLocked,
        Self::ScreenUnlocked,
    ];

    const fn signal(self) -> PowerSignal {
        match self {
            Self::WillSleep => PowerSignal::Suspend(SuspensionReason::SystemSleep),
            Self::DidWake => PowerSignal::Resume(SuspensionReason::SystemSleep),
            Self::ScreensDidSleep => PowerSignal::Suspend(SuspensionReason::DisplaysAsleep),
            Self::ScreensDidWake => PowerSignal::Resume(SuspensionReason::DisplaysAsleep),
            Self::SessionResigned => PowerSignal::Suspend(SuspensionReason::SessionInactive),
            Self::SessionBecameActive => PowerSignal::Resume(SuspensionReason::SessionInactive),
            Self::ScreenLocked => PowerSignal::Suspend(SuspensionReason::ScreenLocked),
            Self::ScreenUnlocked => PowerSignal::Resume(SuspensionReason::ScreenLocked),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PowerSignal {
    Suspend(SuspensionReason),
    Resume(SuspensionReason),
}

/// Active reason keeping layout writes and inaccessible retirement suspended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SuspensionReason {
    /// Host is sleeping (`WillSleep` .. `DidWake`).
    SystemSleep,
    /// Displays are asleep (`ScreensDidSleep` .. `ScreensDidWake`).
    DisplaysAsleep,
    /// User session is inactive (`SessionResigned` .. `SessionBecameActive`).
    SessionInactive,
    /// Screen is locked (`ScreenLocked` .. `ScreenUnlocked`).
    ScreenLocked,
}

impl SuspensionReason {
    /// Every suspension reason variant.
    pub const ALL: [Self; 4] = [Self::SystemSleep, Self::DisplaysAsleep, Self::SessionInactive, Self::ScreenLocked];
}

fn canonical_f64(value: f64) -> f64 {
    if value.is_nan() {
        f64::NAN
    } else if value == 0.0 {
        0.0
    } else {
        value
    }
}

fn canonical_rect(rect: Rect) -> Rect {
    let s = rect.standardized();
    Rect::new(
        canonical_f64(s.origin.x),
        canonical_f64(s.origin.y),
        canonical_f64(s.size.width),
        canonical_f64(s.size.height),
    )
}

fn cmp_rect(a: Rect, b: Rect) -> Ordering {
    a.origin
        .x
        .total_cmp(&b.origin.x)
        .then_with(|| a.origin.y.total_cmp(&b.origin.y))
        .then_with(|| a.size.width.total_cmp(&b.size.width))
        .then_with(|| a.size.height.total_cmp(&b.size.height))
}

fn cmp_entry(a: &(DisplayUuid, Rect, Rect, bool), b: &(DisplayUuid, Rect, Rect, bool)) -> Ordering {
    a.0.cmp(&b.0).then_with(|| cmp_rect(a.1, b.1)).then_with(|| cmp_rect(a.2, b.2)).then_with(|| a.3.cmp(&b.3))
}

/// Deterministic sorted multiset snapshot of `(uuid, frame, visible_area, main)`
/// across connected displays.
///
/// Preserves multiplicity so losing one of two identical displays is detected,
/// and normalizes rects and ordering so equivalent topologies compare equal
/// regardless of enumeration order.
#[derive(Debug, Clone)]
pub struct TopologySignature {
    entries: Vec<(DisplayUuid, Rect, Rect, bool)>,
}

impl TopologySignature {
    /// Captures a deterministic topology signature from `displays`.
    #[must_use]
    pub fn from_displays(displays: &[DisplayInfo]) -> Self {
        let mut entries: Vec<(DisplayUuid, Rect, Rect, bool)> = displays
            .iter()
            .map(|d| (d.uuid.clone(), canonical_rect(d.frame), canonical_rect(d.visible_area), d.main))
            .collect();
        entries.sort_by(cmp_entry);
        Self { entries }
    }

    /// Returns the sorted `(uuid, frame, visible_area, main)` entries.
    #[must_use]
    pub fn entries(&self) -> &[(DisplayUuid, Rect, Rect, bool)] {
        &self.entries
    }

    /// Returns the number of display entries in this signature.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` if no displays were present in this signature.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

impl PartialEq for TopologySignature {
    fn eq(&self, other: &Self) -> bool {
        self.entries.len() == other.entries.len()
            && self.entries.iter().zip(&other.entries).all(|(a, b)| cmp_entry(a, b) == Ordering::Equal)
    }
}

impl Eq for TopologySignature {}

/// Explicit phase of the [`SleepWake`] state machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SleepWakePhase {
    /// Normal operation. Inaccessible-window retirement remains paused until
    /// `grace_until` expires.
    Awake {
        /// Deadline of post-wake or post-gap inaccessible-window grace, if armed.
        grace_until: Option<Instant>,
    },
    /// Layout writes and inaccessible-window retirement are suspended for one
    /// or more overlapping reasons. Invariant: `!reasons.is_empty()`.
    Suspended {
        /// Non-empty set of active suspension reasons.
        reasons: BTreeSet<SuspensionReason>,
    },
    /// All suspension reasons cleared; waiting for [`WAKE_TOPOLOGY_REQUIRED_MATCHES`]
    /// consecutive identical non-empty display topologies and a passing AX canary.
    /// Invariant: if `last_match` is `Some((sig, count))`, `!sig.is_empty()` and
    /// `count.get() < WAKE_TOPOLOGY_REQUIRED_MATCHES || !ax_canary_passed`.
    SettlingWake {
        /// Last non-empty display topology observed and its consecutive match count.
        last_match: Option<(TopologySignature, NonZeroU8)>,
        /// Whether the Accessibility canary has passed during this settle cycle.
        ax_canary_passed: bool,
        /// Armed `TimerKind::WakeSettle` token while waiting for the next wake poll.
        poll_timer: Option<Token>,
    },
}

/// Effects returned by [`SleepWake`] transitions for the caller to execute.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SleepWakeAction {
    /// Entered `Suspended`: pause layout writes and inaccessible retirement.
    SuspendLayout,
    /// Entered `SettlingWake` or need another topology/AX readiness poll.
    ArmWakePoll,
    /// Cancel an active `TimerKind::WakeSettle` poll timer.
    CancelWakePoll(Token),
    /// Wake settled: re-enable layout writes and reassert parked windows.
    ResumeAndReassertParked,
}

/// Explicit state machine governing sleep/wake/lock layout suspension,
/// post-wake display-topology and AX-canary settling, and post-wake / time-gap
/// inaccessible-window retirement grace.
///
/// States:
/// - `Awake { grace_until }`
/// - `Suspended { reasons }` (`!reasons.is_empty()`)
/// - `SettlingWake { last_match, ax_canary_passed }`
///
/// Transitions:
/// - `step_power`:
///   - `Awake | SettlingWake` + suspend event -> `Suspended { {reason} }`, emit `SuspendLayout`
///   - `Suspended` + suspend event -> `Suspended` (reason inserted), no action
///   - `Suspended` + resume event -> remove reason; if empty -> `SettlingWake`, emit `ArmWakePoll`
///   - `Awake | SettlingWake` + resume event -> unchanged, no action
/// - `step_wake_observation`:
///   - `Awake | Suspended` -> unchanged, no action
///   - `SettlingWake` + empty displays or `displays_asleep` -> reset `last_match`, emit `ArmWakePoll`
///   - `SettlingWake` + non-empty awake displays -> update `last_match` count and `ax_canary_passed`;
///     when `count >= WAKE_TOPOLOGY_REQUIRED_MATCHES && ax_canary_passed`
///     -> `Awake { grace_until: Some(now + INACCESSIBLE_GRACE) }`, emit `ResumeAndReassertParked`,
///     else emit `ArmWakePoll`
/// - `note_time_gap`:
///   - `Awake` + `now_wall - prev_wall > INACCESSIBLE_GRACE` -> extend `grace_until` to `now + INACCESSIBLE_GRACE`
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SleepWake {
    phase: SleepWakePhase,
}

impl Default for SleepWake {
    fn default() -> Self {
        Self::new()
    }
}

impl SleepWake {
    /// Creates a new `SleepWake` machine in `Awake { grace_until: None }`.
    #[must_use]
    pub const fn new() -> Self {
        Self { phase: SleepWakePhase::Awake { grace_until: None } }
    }

    /// Returns the current [`SleepWakePhase`].
    #[must_use]
    pub const fn phase(&self) -> &SleepWakePhase {
        &self.phase
    }

    /// Returns the armed `TimerKind::WakeSettle` poll timer token, if any.
    #[must_use]
    pub const fn poll_timer(&self) -> Option<Token> {
        match self.phase {
            SleepWakePhase::SettlingWake { poll_timer, .. } => poll_timer,
            SleepWakePhase::Awake { .. } | SleepWakePhase::Suspended { .. } => None,
        }
    }

    /// Returns whether `token` matches the currently armed wake-settle poll timer.
    #[must_use]
    pub fn matches_poll_timer(&self, token: Token) -> bool {
        self.poll_timer() == Some(token)
    }

    /// Records `token` as the active wake-settle poll timer when in `SettlingWake`,
    /// returning any previously armed token that must be cancelled.
    pub fn set_poll_timer(&mut self, token: Token) -> Option<Token> {
        match &mut self.phase {
            SleepWakePhase::SettlingWake { poll_timer, .. } => poll_timer.replace(token),
            SleepWakePhase::Awake { .. } | SleepWakePhase::Suspended { .. } => None,
        }
    }

    /// Clears and returns the armed wake-settle poll timer, if any.
    pub fn take_poll_timer(&mut self) -> Option<Token> {
        match &mut self.phase {
            SleepWakePhase::SettlingWake { poll_timer, .. } => poll_timer.take(),
            SleepWakePhase::Awake { .. } | SleepWakePhase::Suspended { .. } => None,
        }
    }

    /// Processes a system power, display, session, or lock notification.
    #[must_use]
    pub fn step_power(&mut self, event: PowerEvent) -> Vec<SleepWakeAction> {
        let signal = event.signal();
        match (&mut self.phase, signal) {
            (SleepWakePhase::Awake { .. }, PowerSignal::Suspend(reason)) => {
                self.phase = SleepWakePhase::Suspended { reasons: BTreeSet::from([reason]) };
                vec![SleepWakeAction::SuspendLayout]
            }
            (SleepWakePhase::SettlingWake { poll_timer, .. }, PowerSignal::Suspend(reason)) => {
                let mut actions = Vec::with_capacity(2);
                if let Some(tok) = poll_timer.take() {
                    actions.push(SleepWakeAction::CancelWakePoll(tok));
                }
                self.phase = SleepWakePhase::Suspended { reasons: BTreeSet::from([reason]) };
                actions.push(SleepWakeAction::SuspendLayout);
                actions
            }
            (SleepWakePhase::Suspended { reasons }, PowerSignal::Suspend(reason)) => {
                reasons.insert(reason);
                Vec::new()
            }
            (SleepWakePhase::Suspended { reasons }, PowerSignal::Resume(reason)) => {
                reasons.remove(&reason);
                if reasons.is_empty() {
                    self.phase =
                        SleepWakePhase::SettlingWake { last_match: None, ax_canary_passed: false, poll_timer: None };
                    vec![SleepWakeAction::ArmWakePoll]
                } else {
                    Vec::new()
                }
            }
            (SleepWakePhase::Awake { .. } | SleepWakePhase::SettlingWake { .. }, PowerSignal::Resume(_)) => Vec::new(),
        }
    }

    /// Processes a wake-settling observation of the display topology and
    /// Accessibility canary.
    #[must_use]
    pub fn step_wake_observation(
        &mut self,
        now: Instant,
        displays: &[DisplayInfo],
        displays_asleep: bool,
        ax_canary_ok: bool,
    ) -> Vec<SleepWakeAction> {
        match &mut self.phase {
            SleepWakePhase::Awake { .. } | SleepWakePhase::Suspended { .. } => Vec::new(),
            SleepWakePhase::SettlingWake { last_match, ax_canary_passed, poll_timer } => {
                if displays.is_empty() || displays_asleep {
                    *last_match = None;
                    return vec![SleepWakeAction::ArmWakePoll];
                }

                let sig = TopologySignature::from_displays(displays);
                let matches = match last_match {
                    Some((prev, count)) if *prev == sig => {
                        *count = count.saturating_add(1);
                        count.get()
                    }
                    slot => {
                        *slot = Some((sig, NonZeroU8::MIN));
                        1
                    }
                };
                *ax_canary_passed |= ax_canary_ok;

                if matches >= WAKE_TOPOLOGY_REQUIRED_MATCHES && *ax_canary_passed {
                    let mut actions = Vec::with_capacity(2);
                    if let Some(tok) = poll_timer.take() {
                        actions.push(SleepWakeAction::CancelWakePoll(tok));
                    }
                    self.phase = SleepWakePhase::Awake { grace_until: Some(now.saturating_add(INACCESSIBLE_GRACE)) };
                    actions.push(SleepWakeAction::ResumeAndReassertParked);
                    actions
                } else {
                    vec![SleepWakeAction::ArmWakePoll]
                }
            }
        }
    }

    /// Extends post-wake inaccessible-window grace when an unobserved wall-clock
    /// jump exceeding [`INACCESSIBLE_GRACE`] occurs while `Awake`.
    pub fn note_time_gap(&mut self, prev_wall: WallTime, now_wall: WallTime, now: Instant) {
        let gap_exceeds_grace = now_wall > prev_wall
            && u128::from(now_wall.as_micros().abs_diff(prev_wall.as_micros())) > INACCESSIBLE_GRACE.as_micros();
        if !gap_exceeds_grace {
            return;
        }
        match &mut self.phase {
            SleepWakePhase::Awake { grace_until } => {
                let target = now.saturating_add(INACCESSIBLE_GRACE);
                *grace_until = Some(grace_until.map_or(target, |existing| existing.max(target)));
            }
            SleepWakePhase::Suspended { .. } | SleepWakePhase::SettlingWake { .. } => {}
        }
    }

    /// Returns `true` when layout writes must remain suspended (`Suspended` or
    /// `SettlingWake`).
    #[must_use]
    pub const fn is_layout_suspended(&self) -> bool {
        match self.phase {
            SleepWakePhase::Awake { .. } => false,
            SleepWakePhase::Suspended { .. } | SleepWakePhase::SettlingWake { .. } => true,
        }
    }

    /// Returns `true` when inaccessible-window retirement must remain paused:
    /// whenever layout is suspended, or during post-wake / time-gap grace.
    #[must_use]
    pub fn retire_inaccessible_paused(&self, now: Instant) -> bool {
        match &self.phase {
            SleepWakePhase::Awake { grace_until } => grace_until.is_some_and(|until| now < until),
            SleepWakePhase::Suspended { .. } | SleepWakePhase::SettlingWake { .. } => true,
        }
    }

    /// Verifies all structural and state invariants of [`SleepWake`].
    pub fn check_invariants(&self, tokens: &Tokens) -> Result<(), InvariantViolation> {
        match &self.phase {
            SleepWakePhase::Awake { .. } => Ok(()),
            SleepWakePhase::Suspended { reasons } => {
                chk!(!reasons.is_empty(), "SleepWake", "Suspended phase has empty reasons");
                Ok(())
            }
            SleepWakePhase::SettlingWake { last_match, ax_canary_passed, poll_timer } => {
                if let Some((sig, count)) = last_match {
                    chk!(!sig.is_empty(), "SleepWake", "SettlingWake stored an empty TopologySignature");
                    chk!(
                        count.get() < WAKE_TOPOLOGY_REQUIRED_MATCHES || !*ax_canary_passed,
                        "SleepWake",
                        "SettlingWake reached {count} matches with ax_canary_passed=true"
                    );
                }
                if let Some(tok) = poll_timer {
                    chk!(tokens.issued(*tok), "SleepWake", "SettlingWake has unissued poll_timer {tok:?}");
                }
                Ok(())
            }
        }
    }
}

/// Explicit state of [`LogoutGuard`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LogoutState {
    /// Fewer than [`LOGOUT_BURST_APPS`] distinct apps terminated in the active window.
    #[default]
    Normal,
    /// Logout departure burst detected; stays active until [`LOGOUT_BURST_WINDOW`]
    /// elapses after `since` (or [`LogoutGuard::reset`] is called).
    BurstDetected {
        /// Timestamp of the burst-qualifying termination.
        since: Instant,
    },
}

/// Explicit state machine detecting macOS logout departure bursts when
/// [`LOGOUT_BURST_APPS`] or more distinct applications terminate within
/// [`LOGOUT_BURST_WINDOW`].
///
/// States:
/// - `Normal` (invariant: `recent.len() < LOGOUT_BURST_APPS`)
/// - `BurstDetected { since }` (invariant: fewer than `LOGOUT_BURST_APPS`
///   entries in `recent` have timestamps strictly after `since`)
///
/// Transitions:
/// - `expire(now)` -> prunes entries aged `>= LOGOUT_BURST_WINDOW`; if
///   `BurstDetected { since }` aged `>= LOGOUT_BURST_WINDOW`, transitions to `Normal`
/// - `note_app_terminated(now, pid)` -> expires stale entries, records `(pid, now)`,
///   enters/refreshes `BurstDetected` when `recent.len() >= LOGOUT_BURST_APPS`,
///   and returns `is_burst_active(now)`
/// - `reset()` -> clears `recent` and transitions to `Normal`
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LogoutGuard {
    recent: BTreeMap<Pid, Instant>,
    state: LogoutState,
}

impl LogoutGuard {
    /// Creates a new `LogoutGuard` in [`LogoutState::Normal`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the current [`LogoutState`].
    #[must_use]
    pub const fn state(&self) -> LogoutState {
        self.state
    }

    /// Returns the map of tracked recent terminated PIDs to their termination timestamps.
    #[must_use]
    pub const fn recent(&self) -> &BTreeMap<Pid, Instant> {
        &self.recent
    }

    /// Expires stale termination records and transitions an expired
    /// [`LogoutState::BurstDetected`] back to [`LogoutState::Normal`].
    pub fn expire(&mut self, now: Instant) {
        self.recent.retain(|_, &mut ts| now.saturating_since(ts) < LOGOUT_BURST_WINDOW);
        match self.state {
            LogoutState::Normal => {}
            LogoutState::BurstDetected { since } => {
                if now.saturating_since(since) >= LOGOUT_BURST_WINDOW {
                    self.state = LogoutState::Normal;
                }
            }
        }
    }

    /// Records the termination of `pid` at `now` and returns whether logout-burst
    /// protection is currently active.
    #[must_use]
    pub fn note_app_terminated(&mut self, now: Instant, pid: Pid) -> bool {
        self.expire(now);
        self.recent.insert(pid, now);
        if self.recent.len() >= LOGOUT_BURST_APPS {
            let since = match self.state {
                LogoutState::Normal => now,
                LogoutState::BurstDetected { since } => since.max(now),
            };
            self.state = LogoutState::BurstDetected { since };
        }
        self.is_burst_active(now)
    }

    /// Returns `true` if a logout burst is currently active at `now`.
    #[must_use]
    pub fn is_burst_active(&self, now: Instant) -> bool {
        match self.state {
            LogoutState::Normal => false,
            LogoutState::BurstDetected { since } => now.saturating_since(since) < LOGOUT_BURST_WINDOW,
        }
    }

    /// Clears all tracked terminations and resets the state to [`LogoutState::Normal`].
    pub fn reset(&mut self) {
        self.recent.clear();
        self.state = LogoutState::Normal;
    }

    /// Verifies all structural and state invariants of [`LogoutGuard`].
    pub fn check_invariants(&self) -> Result<(), InvariantViolation> {
        match self.state {
            LogoutState::Normal => {
                chk!(
                    self.recent.len() < LOGOUT_BURST_APPS,
                    "LogoutGuard",
                    "Normal state has {} recent PIDs (threshold {})",
                    self.recent.len(),
                    LOGOUT_BURST_APPS
                );
            }
            LogoutState::BurstDetected { since } => {
                let newer = self.recent.values().filter(|&&ts| ts > since).count();
                chk!(
                    newer < LOGOUT_BURST_APPS,
                    "LogoutGuard",
                    "BurstDetected has {newer} recent PIDs strictly newer than since={since}"
                );
            }
        }
        Ok(())
    }
}

impl Wm {
    pub(crate) fn handle_power(&mut self, event: PowerEvent, os: &dyn Observe, fx: &mut Vec<Effect>) {
        self.swipe_reset(crate::swipe::SwipeEvent::PowerReset, fx);
        let actions = self.sleep_wake.step_power(event);
        self.apply_sleep_wake_actions(actions, os, fx);
    }
    pub(crate) fn wake_settle_tick(&mut self, os: &dyn Observe, fx: &mut Vec<Effect>) {
        let displays = os.displays().unwrap_or_default();
        let displays_asleep = os.displays_asleep();
        let ax_canary_ok = os.ax_canary();
        let actions = self.sleep_wake.step_wake_observation(self.now, &displays, displays_asleep, ax_canary_ok);
        self.apply_sleep_wake_actions(actions, os, fx);
    }
    fn apply_sleep_wake_actions(&mut self, actions: Vec<SleepWakeAction>, os: &dyn Observe, fx: &mut Vec<Effect>) {
        for action in actions {
            match action {
                SleepWakeAction::CancelWakePoll(tok) => cancel_timer(fx, TimerKind::WakeSettle, tok),
                SleepWakeAction::SuspendLayout => self.power_suspend_layout(os, fx),
                SleepWakeAction::ArmWakePoll => self.arm_wake_poll(fx),
                SleepWakeAction::ResumeAndReassertParked => self.power_resume_and_reassert(os, fx),
            }
        }
        self.ui_sync_timers(fx);
    }
    fn arm_wake_poll(&mut self, fx: &mut Vec<Effect>) {
        if let Some(prev) = self.sleep_wake.take_poll_timer() {
            cancel_timer(fx, TimerKind::WakeSettle, prev);
        }
        let tok = arm_timer(&mut self.tokens, fx, TimerKind::WakeSettle, WAKE_TOPOLOGY_SETTLE_POLL);
        let _ = self.sleep_wake.set_poll_timer(tok);
    }
    fn power_suspend_layout(&mut self, os: &dyn Observe, fx: &mut Vec<Effect>) {
        self.close_watch_reset(os, fx);
        self.coordinator.mark_all_flush(FlushMode::Animate);
        self.frames_sync_gate(true, fx);
        self.cancel_all_park_restore_retries(fx);
        self.drag_cancel(fx);
        self.follow_clear_pending(fx);
    }
    fn power_resume_and_reassert(&mut self, os: &dyn Observe, fx: &mut Vec<Effect>) {
        self.frames_sync_gate(false, fx);
        self.coord_reconcile_windows(None, os, fx);
        let parked_all = self.reconcile_displays_returning_parked(os, fx);
        if !parked_all {
            drop(self.park_table.step(self.now, ParkEvent::TopologyChanged));
            self.park_hidden_workspaces_reassert(os, fx);
        }
        self.show_parked_visible_workspaces(os, fx);
        self.coordinator.mark_all_flush(FlushMode::Snap);
        self.flush(os, fx);
        self.sync_covers(fx);
    }
    pub(crate) fn reset_logout_guard(&mut self, fx: &mut Vec<Effect>) {
        let was_burst = self.logout_guard.state() != LogoutState::Normal;
        self.logout_guard.reset();
        if was_burst {
            self.recovery_resume_after_logout_burst(fx);
        }
    }
}
