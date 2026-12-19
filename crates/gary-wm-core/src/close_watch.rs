use crate::chk;
use crate::effect::{Effect, arm_timer, cancel_timer};
use crate::invariant::InvariantViolation;
use crate::time::Instant;
use crate::timer::{TimerKind, Token, Tokens};
use gary_wm_types::WindowId;
use std::collections::BTreeMap;
use std::time::Duration;

/// Polling cadence while a close-capable input is being watched.
pub const WATCH_INTERVAL: Duration = Duration::from_millis(16);

/// Maximum time to wait for a window's alpha to begin dropping after a close hint,
/// and maximum time to wait in `Fading` before restoring the border.
pub const WATCH_DURATION: Duration = Duration::from_millis(400);

/// Maximum time a window may remain in `Closing` awaiting WindowServer's
/// `WindowDestroy` notification before reconciling ground truth.
pub const CLOSING_RECOVERY_TIMEOUT: Duration = Duration::from_millis(800);

/// Minimum initial alpha required to arm close watching. Windows already at or
/// below this opacity cannot produce a meaningful fade-out signal.
pub const MIN_BASELINE_ALPHA: f64 = 0.05;

/// Fraction of baseline alpha below which the focus border hides immediately.
pub const BORDER_HIDE_RATIO: f64 = 0.98;

/// Fraction of baseline alpha at or below which a strictly decreasing fade
/// commits an early untile and focus repair.
pub const EARLY_CLOSE_RATIO: f64 = 0.60;

/// Absolute alpha at or below which a fading window commits early close
/// regardless of monotonic step size.
pub const EARLY_CLOSE_ABS: f64 = 0.05;

/// Fraction of baseline alpha at or above which a `Fading` or `Closing` window
/// is treated as recovered and restored.
pub const RECOVER_RATIO: f64 = 0.95;

/// Scope of a close-capable user input detected by the hotkey tap or pointer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseHintKind {
    /// Closes a single window (`Cmd+W`, `Ctrl+D`, `Return`, titlebar close button).
    Window,
    /// Quits an application, closing all of its visible windows (`Cmd+Q`).
    App,
}

/// Per-window phase inside an active [`CloseWatch`] session.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum WindowCloseState {
    /// Armed after a close hint; border still visible while polling alpha.
    Watching { baseline: f64, last_alpha: f64, deadline: Instant },
    /// Observed alpha drop below `baseline * BORDER_HIDE_RATIO`; border is
    /// suppressed while confirming either monotonic fade-out or recovery.
    Fading { baseline: f64, last_alpha: f64, deadline: Instant },
    /// Confirmed close fade; early untile and focus repair have fired while
    /// awaiting WindowServer's `WindowDestroy`.
    Closing { baseline: f64, deadline: Instant },
}

/// Explicit state machine detecting macOS `NSWindow` close-fade animations
/// ahead of WindowServer's delayed `WindowHide`/`WindowDestroy` (~250-300 ms).
///
/// States:
/// - `Idle`: No windows watched, no timer armed, zero idle CPU.
/// - `Active { windows, poll_token }`: Non-empty map of watched windows driven
///   by a single `TimerKind::CloseWatch` timer (`WATCH_INTERVAL` = 16 ms).
///
/// Events:
/// - `Arm { window, baseline, now }`: Start or extend watching `window`.
/// - `Tick { token, now, alphas }`: Evaluate latest `SLSGetWindowAlpha` samples.
/// - `WindowRemoved(window)`: WindowServer removed `window`; drop its entry.
/// - `Reset`: Abort watching (disable, sleep/lock, overview).
///
/// Transitions:
/// - `(Idle, Arm)` with valid `baseline > MIN_BASELINE_ALPHA` -> `Active` (arm timer)
/// - `(Active, Tick)` matching `poll_token`:
///   - `Watching`: `alpha < 0.98 * baseline` -> `HideBorder`, enter `Fading` (or
///     straight to `Closing` + `EarlyClose` if already past close threshold).
///     Expires at `deadline` with no actions.
///   - `Fading`: `alpha >= 0.95 * baseline` or `now >= deadline` -> `RestoreBorder`, drop.
///     Strictly decreasing `alpha <= 0.60 * baseline` or `alpha <= 0.05` -> `EarlyClose`, enter `Closing`.
///   - `Closing`: `alpha >= 0.95 * baseline` -> `AbortClose`, drop.
///     `now >= deadline` -> `CloseTimedOut`, drop.
///   - If `windows` becomes empty -> `Idle`; else re-arm timer with fresh token.
/// - `(Active, WindowRemoved(w))` -> remove `w`; if empty, cancel timer -> `Idle`.
/// - `(Active, Reset)` -> cancel timer, emit `RestoreBorder` for `Fading` and
///   `AbortClose` for `Closing` -> `Idle`.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum CloseWatchState {
    #[default]
    Idle,
    Active {
        windows: BTreeMap<WindowId, WindowCloseState>,
        poll_token: Token,
    },
}

/// Input events to [`CloseWatch::step`].
#[derive(Debug, Clone, PartialEq)]
pub enum CloseWatchEvent {
    Arm { window: WindowId, baseline: f64, now: Instant },
    Tick { token: Token, now: Instant, alphas: BTreeMap<WindowId, Option<f64>> },
    WindowRemoved(WindowId),
    Reset,
}

/// Domain actions emitted by [`CloseWatch::step`] for `Wm` to execute.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseWatchAction {
    /// Hide the window's border immediately as its fade-out begins.
    HideBorder(WindowId),
    /// Restore a hidden border when a `Fading` window recovers or times out.
    RestoreBorder(WindowId),
    /// Untile the fading window, retile siblings, and repair focus early.
    EarlyClose(WindowId),
    /// Undo an early close when a `Closing` window recovers or watch resets.
    AbortClose(WindowId),
    /// Reconcile a `Closing` window whose `WindowDestroy` never arrived within timeout.
    CloseTimedOut(WindowId),
}

/// Output of a single [`CloseWatch::step`] transition.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CloseWatchOutput {
    pub effects: Vec<Effect>,
    pub actions: Vec<CloseWatchAction>,
}

/// Wrapper around [`CloseWatchState`] exposing read-only queries and total transitions.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CloseWatch {
    state: CloseWatchState,
}

fn sanitize_alpha(alpha: f64) -> Option<f64> {
    alpha.is_finite().then(|| alpha.clamp(0.0, 1.0))
}

impl CloseWatch {
    #[must_use]
    pub const fn new() -> Self {
        Self { state: CloseWatchState::Idle }
    }

    #[must_use]
    pub const fn state(&self) -> &CloseWatchState {
        &self.state
    }

    #[must_use]
    pub const fn is_idle(&self) -> bool {
        matches!(self.state, CloseWatchState::Idle)
    }

    /// Returns `true` when `id` is `Fading` or `Closing` and its border must stay hidden.
    #[must_use]
    pub fn is_border_suppressed(&self, id: WindowId) -> bool {
        match &self.state {
            CloseWatchState::Idle => false,
            CloseWatchState::Active { windows, .. } => {
                matches!(windows.get(&id), Some(WindowCloseState::Fading { .. } | WindowCloseState::Closing { .. }))
            }
        }
    }

    /// Returns `true` when `id` has committed early close and must not be re-tiled.
    #[must_use]
    pub fn is_closing(&self, id: WindowId) -> bool {
        match &self.state {
            CloseWatchState::Idle => false,
            CloseWatchState::Active { windows, .. } => {
                matches!(windows.get(&id), Some(WindowCloseState::Closing { .. }))
            }
        }
    }

    /// Iterates over every currently tracked window ID in deterministic order.
    pub fn windows(&self) -> impl Iterator<Item = WindowId> + '_ {
        let slice = match &self.state {
            CloseWatchState::Idle => None,
            CloseWatchState::Active { windows, .. } => Some(windows),
        };
        slice.into_iter().flat_map(|w| w.keys().copied())
    }

    /// Evaluates one poll tick in place without allocating when watched windows remain active.
    pub fn step_tick(
        &mut self,
        token: Token,
        now: Instant,
        tokens: &mut Tokens,
        sample: impl FnMut(WindowId) -> Option<f64>,
    ) -> CloseWatchOutput {
        let mut out = CloseWatchOutput::default();
        self.step_tick_into(token, now, tokens, sample, &mut out.effects, &mut out.actions);
        out
    }

    pub(crate) fn step_tick_into(
        &mut self,
        token: Token,
        now: Instant,
        tokens: &mut Tokens,
        mut sample: impl FnMut(WindowId) -> Option<f64>,
        effects: &mut Vec<Effect>,
        actions: &mut Vec<CloseWatchAction>,
    ) {
        if let CloseWatchState::Active { windows, poll_token } = &mut self.state
            && *poll_token == token
        {
            windows.retain(|&wid, entry| {
                let s = sample(wid).and_then(sanitize_alpha);
                match step_window(wid, *entry, s, now, actions) {
                    Some(updated) => {
                        *entry = updated;
                        true
                    }
                    None => false,
                }
            });
            if windows.is_empty() {
                self.state = CloseWatchState::Idle;
            } else {
                *poll_token = arm_timer(tokens, effects, TimerKind::CloseWatch, WATCH_INTERVAL);
            }
        }
        debug_assert_eq!(self.check_invariants(tokens), Ok(()));
    }

    /// Total transition function: handles every `(state, event)` pair cleanly.
    pub fn step(&mut self, event: CloseWatchEvent, tokens: &mut Tokens) -> CloseWatchOutput {
        if let CloseWatchEvent::Tick { token, now, alphas } = event {
            return self.step_tick(token, now, tokens, |wid| alphas.get(&wid).copied().flatten());
        }
        let mut out = CloseWatchOutput::default();
        let current = std::mem::take(&mut self.state);
        self.state = match (current, event) {
            (CloseWatchState::Idle, CloseWatchEvent::Arm { window, baseline, now }) => {
                match sanitize_alpha(baseline).filter(|&b| b > MIN_BASELINE_ALPHA) {
                    Some(base) => {
                        let mut windows = BTreeMap::new();
                        windows.insert(
                            window,
                            WindowCloseState::Watching {
                                baseline: base,
                                last_alpha: base,
                                deadline: now.saturating_add(WATCH_DURATION),
                            },
                        );
                        let poll_token = arm_timer(tokens, &mut out.effects, TimerKind::CloseWatch, WATCH_INTERVAL);
                        CloseWatchState::Active { windows, poll_token }
                    }
                    None => CloseWatchState::Idle,
                }
            }
            (
                CloseWatchState::Idle,
                CloseWatchEvent::Tick { .. } | CloseWatchEvent::WindowRemoved(_) | CloseWatchEvent::Reset,
            ) => CloseWatchState::Idle,
            (CloseWatchState::Active { mut windows, poll_token }, CloseWatchEvent::Arm { window, baseline, now }) => {
                let next_deadline = now.saturating_add(WATCH_DURATION);
                match windows.get_mut(&window) {
                    Some(WindowCloseState::Watching { deadline, .. }) => {
                        *deadline = (*deadline).max(next_deadline);
                    }
                    Some(WindowCloseState::Fading { deadline, .. }) => {
                        *deadline = (*deadline).max(next_deadline);
                    }
                    Some(WindowCloseState::Closing { .. }) => {}
                    None => {
                        if let Some(base) = sanitize_alpha(baseline).filter(|&b| b > MIN_BASELINE_ALPHA) {
                            windows.insert(
                                window,
                                WindowCloseState::Watching {
                                    baseline: base,
                                    last_alpha: base,
                                    deadline: next_deadline,
                                },
                            );
                        }
                    }
                }
                CloseWatchState::Active { windows, poll_token }
            }
            (CloseWatchState::Active { windows, poll_token }, CloseWatchEvent::Tick { .. }) => {
                CloseWatchState::Active { windows, poll_token }
            }
            (CloseWatchState::Active { mut windows, poll_token }, CloseWatchEvent::WindowRemoved(window)) => {
                windows.remove(&window);
                if windows.is_empty() {
                    cancel_timer(&mut out.effects, TimerKind::CloseWatch, poll_token);
                    CloseWatchState::Idle
                } else {
                    CloseWatchState::Active { windows, poll_token }
                }
            }
            (CloseWatchState::Active { windows, poll_token }, CloseWatchEvent::Reset) => {
                cancel_timer(&mut out.effects, TimerKind::CloseWatch, poll_token);
                for (wid, entry) in windows {
                    match entry {
                        WindowCloseState::Watching { .. } => {}
                        WindowCloseState::Fading { .. } => out.actions.push(CloseWatchAction::RestoreBorder(wid)),
                        WindowCloseState::Closing { .. } => out.actions.push(CloseWatchAction::AbortClose(wid)),
                    }
                }
                CloseWatchState::Idle
            }
        };
        debug_assert_eq!(self.check_invariants(tokens), Ok(()));
        out
    }

    pub fn check_invariants(&self, tokens: &Tokens) -> Result<(), InvariantViolation> {
        const S: &str = "CloseWatch";
        match &self.state {
            CloseWatchState::Idle => Ok(()),
            CloseWatchState::Active { windows, poll_token } => {
                chk!(!windows.is_empty(), S, "active_non_empty");
                chk!(tokens.issued(*poll_token), S, "poll_token");
                for entry in windows.values() {
                    match *entry {
                        WindowCloseState::Watching { baseline, last_alpha, .. }
                        | WindowCloseState::Fading { baseline, last_alpha, .. } => {
                            chk!(
                                baseline.is_finite() && baseline > MIN_BASELINE_ALPHA && baseline <= 1.0,
                                S,
                                "baseline"
                            );
                            chk!(last_alpha.is_finite() && (0.0..=1.0).contains(&last_alpha), S, "last_alpha");
                        }
                        WindowCloseState::Closing { baseline, .. } => {
                            chk!(
                                baseline.is_finite() && baseline > MIN_BASELINE_ALPHA && baseline <= 1.0,
                                S,
                                "closing_baseline"
                            );
                        }
                    }
                }
                Ok(())
            }
        }
    }
}

fn step_window(
    wid: WindowId,
    entry: WindowCloseState,
    sample: Option<f64>,
    now: Instant,
    actions: &mut Vec<CloseWatchAction>,
) -> Option<WindowCloseState> {
    match entry {
        WindowCloseState::Watching { baseline, last_alpha, deadline } => {
            let Some(alpha) = sample else {
                return (now < deadline).then_some(WindowCloseState::Watching { baseline, last_alpha, deadline });
            };
            let hide_thresh = baseline * BORDER_HIDE_RATIO;
            let close_thresh = baseline * EARLY_CLOSE_RATIO;
            if alpha < hide_thresh {
                actions.push(CloseWatchAction::HideBorder(wid));
                if (alpha < last_alpha && alpha <= close_thresh) || alpha <= EARLY_CLOSE_ABS {
                    actions.push(CloseWatchAction::EarlyClose(wid));
                    Some(WindowCloseState::Closing { baseline, deadline: now.saturating_add(CLOSING_RECOVERY_TIMEOUT) })
                } else {
                    Some(WindowCloseState::Fading {
                        baseline,
                        last_alpha: alpha,
                        deadline: now.saturating_add(WATCH_DURATION),
                    })
                }
            } else if now >= deadline {
                None
            } else {
                Some(WindowCloseState::Watching { baseline, last_alpha: alpha, deadline })
            }
        }
        WindowCloseState::Fading { baseline, last_alpha, deadline } => {
            let Some(alpha) = sample else {
                if now >= deadline {
                    actions.push(CloseWatchAction::RestoreBorder(wid));
                    return None;
                }
                return Some(WindowCloseState::Fading { baseline, last_alpha, deadline });
            };
            let recover_thresh = baseline * RECOVER_RATIO;
            let close_thresh = baseline * EARLY_CLOSE_RATIO;
            if alpha >= recover_thresh {
                actions.push(CloseWatchAction::RestoreBorder(wid));
                None
            } else if (alpha < last_alpha && alpha <= close_thresh) || alpha <= EARLY_CLOSE_ABS {
                actions.push(CloseWatchAction::EarlyClose(wid));
                Some(WindowCloseState::Closing { baseline, deadline: now.saturating_add(CLOSING_RECOVERY_TIMEOUT) })
            } else if now >= deadline {
                actions.push(CloseWatchAction::RestoreBorder(wid));
                None
            } else {
                Some(WindowCloseState::Fading { baseline, last_alpha: alpha, deadline })
            }
        }
        WindowCloseState::Closing { baseline, deadline } => {
            if let Some(alpha) = sample
                && alpha >= baseline * RECOVER_RATIO
            {
                actions.push(CloseWatchAction::AbortClose(wid));
                return None;
            }
            if now >= deadline {
                actions.push(CloseWatchAction::CloseTimedOut(wid));
                None
            } else {
                Some(WindowCloseState::Closing { baseline, deadline })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::timer::TimerCommand;

    fn wid(raw: u32) -> WindowId {
        WindowId::new(raw).unwrap()
    }

    fn armed_token(out: &CloseWatchOutput) -> Option<Token> {
        out.effects.iter().find_map(|e| match e {
            Effect::Timer(TimerCommand::Arm { id, .. }) if id.kind == TimerKind::CloseWatch => Some(id.token),
            _ => None,
        })
    }

    fn cancelled_token(out: &CloseWatchOutput) -> Option<Token> {
        out.effects.iter().find_map(|e| match e {
            Effect::Timer(TimerCommand::Cancel(id)) if id.kind == TimerKind::CloseWatch => Some(id.token),
            _ => None,
        })
    }

    fn ms(n: u64) -> Instant {
        Instant::from_nanos(n * 1_000_000)
    }

    #[test]
    fn normal_close_fade_hides_border_then_commits_early_close_then_cleans_up_on_remove() {
        let mut cw = CloseWatch::new();
        let mut tokens = Tokens::new();
        let w = wid(10);

        let out = cw.step(CloseWatchEvent::Arm { window: w, baseline: 1.0, now: ms(0) }, &mut tokens);
        let tok = armed_token(&out).expect("armed");
        assert!(out.actions.is_empty());
        assert!(!cw.is_border_suppressed(w));
        assert!(!cw.is_closing(w));

        // Tick 1 at 16 ms: still opaque.
        let out = cw.step(
            CloseWatchEvent::Tick { token: tok, now: ms(16), alphas: BTreeMap::from([(w, Some(1.0))]) },
            &mut tokens,
        );
        let tok = armed_token(&out).expect("re-armed");
        assert!(out.actions.is_empty());

        // Tick 2 at 32 ms: alpha starts dropping (0.87 < 0.98) -> HideBorder immediately.
        let out = cw.step(
            CloseWatchEvent::Tick { token: tok, now: ms(32), alphas: BTreeMap::from([(w, Some(0.87))]) },
            &mut tokens,
        );
        let tok = armed_token(&out).expect("re-armed");
        assert_eq!(out.actions, vec![CloseWatchAction::HideBorder(w)]);
        assert!(cw.is_border_suppressed(w));
        assert!(!cw.is_closing(w));

        // Tick 3 at 48 ms: monotonic drop to 0.55 <= 0.60 -> EarlyClose.
        let out = cw.step(
            CloseWatchEvent::Tick { token: tok, now: ms(48), alphas: BTreeMap::from([(w, Some(0.55))]) },
            &mut tokens,
        );
        let tok = armed_token(&out).expect("re-armed");
        assert_eq!(out.actions, vec![CloseWatchAction::EarlyClose(w)]);
        assert!(cw.is_border_suppressed(w));
        assert!(cw.is_closing(w));

        // WindowServer WindowDestroy arrives at 265 ms -> cancels timer and returns to Idle.
        let out = cw.step(CloseWatchEvent::WindowRemoved(w), &mut tokens);
        assert_eq!(cancelled_token(&out), Some(tok));
        assert!(out.actions.is_empty());
        assert!(cw.is_idle());
    }

    #[test]
    fn single_tick_steep_fade_emits_hide_and_early_close_together() {
        let mut cw = CloseWatch::new();
        let mut tokens = Tokens::new();
        let w = wid(11);

        let out = cw.step(CloseWatchEvent::Arm { window: w, baseline: 1.0, now: ms(0) }, &mut tokens);
        let tok = armed_token(&out).expect("armed");

        let out = cw.step(
            CloseWatchEvent::Tick { token: tok, now: ms(16), alphas: BTreeMap::from([(w, Some(0.0))]) },
            &mut tokens,
        );
        assert_eq!(out.actions, vec![CloseWatchAction::HideBorder(w), CloseWatchAction::EarlyClose(w)]);
        assert!(cw.is_closing(w));
    }

    #[test]
    fn non_fading_window_expires_quietly_at_deadline_including_translucent_baseline() {
        let mut cw = CloseWatch::new();
        let mut tokens = Tokens::new();
        let w = wid(12);

        // Translucent window with baseline 0.80 stays steady at 0.80 -> zero actions.
        let out = cw.step(CloseWatchEvent::Arm { window: w, baseline: 0.80, now: ms(100) }, &mut tokens);
        let mut tok = armed_token(&out).expect("armed");
        for t in (116..500).step_by(16) {
            let out = cw.step(
                CloseWatchEvent::Tick { token: tok, now: ms(t), alphas: BTreeMap::from([(w, Some(0.80))]) },
                &mut tokens,
            );
            assert!(out.actions.is_empty());
            tok = armed_token(&out).expect("still watching");
        }
        let out = cw.step(
            CloseWatchEvent::Tick { token: tok, now: ms(500), alphas: BTreeMap::from([(w, Some(0.80))]) },
            &mut tokens,
        );
        assert!(out.actions.is_empty());
        assert!(armed_token(&out).is_none());
        assert!(cw.is_idle());
    }

    #[test]
    fn transient_dip_recovers_in_fading_and_in_closing() {
        let mut cw = CloseWatch::new();
        let mut tokens = Tokens::new();
        let w = wid(13);

        // Recovery from Fading -> RestoreBorder.
        let out = cw.step(CloseWatchEvent::Arm { window: w, baseline: 1.0, now: ms(0) }, &mut tokens);
        let tok = armed_token(&out).expect("armed");
        let out = cw.step(
            CloseWatchEvent::Tick { token: tok, now: ms(16), alphas: BTreeMap::from([(w, Some(0.85))]) },
            &mut tokens,
        );
        assert_eq!(out.actions, vec![CloseWatchAction::HideBorder(w)]);
        let tok = armed_token(&out).expect("fading");
        let out = cw.step(
            CloseWatchEvent::Tick { token: tok, now: ms(32), alphas: BTreeMap::from([(w, Some(0.99))]) },
            &mut tokens,
        );
        assert_eq!(out.actions, vec![CloseWatchAction::RestoreBorder(w)]);
        assert!(cw.is_idle());

        // Recovery from Closing -> AbortClose.
        let out = cw.step(CloseWatchEvent::Arm { window: w, baseline: 1.0, now: ms(100) }, &mut tokens);
        let tok = armed_token(&out).expect("armed");
        let out = cw.step(
            CloseWatchEvent::Tick { token: tok, now: ms(116), alphas: BTreeMap::from([(w, Some(0.50))]) },
            &mut tokens,
        );
        assert_eq!(out.actions, vec![CloseWatchAction::HideBorder(w), CloseWatchAction::EarlyClose(w)]);
        let tok = armed_token(&out).expect("closing");
        let out = cw.step(
            CloseWatchEvent::Tick { token: tok, now: ms(132), alphas: BTreeMap::from([(w, Some(0.96))]) },
            &mut tokens,
        );
        assert_eq!(out.actions, vec![CloseWatchAction::AbortClose(w)]);
        assert!(cw.is_idle());
    }

    #[test]
    fn closing_times_out_if_window_never_destroyed_and_ignores_invalid_baselines() {
        let mut cw = CloseWatch::new();
        let mut tokens = Tokens::new();
        let w = wid(14);

        for bad in [f64::NAN, f64::INFINITY, -1.0, 0.0, 0.05] {
            let out = cw.step(CloseWatchEvent::Arm { window: w, baseline: bad, now: ms(0) }, &mut tokens);
            assert!(cw.is_idle());
            assert!(out.effects.is_empty());
        }

        let out = cw.step(CloseWatchEvent::Arm { window: w, baseline: 1.0, now: ms(0) }, &mut tokens);
        let tok = armed_token(&out).expect("armed");
        let out = cw.step(
            CloseWatchEvent::Tick { token: tok, now: ms(16), alphas: BTreeMap::from([(w, Some(0.0))]) },
            &mut tokens,
        );
        let tok = armed_token(&out).expect("closing");
        let out = cw.step(
            CloseWatchEvent::Tick { token: tok, now: ms(816), alphas: BTreeMap::from([(w, Some(0.0))]) },
            &mut tokens,
        );
        assert_eq!(out.actions, vec![CloseWatchAction::CloseTimedOut(w)]);
        assert!(cw.is_idle());
    }

    #[test]
    fn rapid_two_window_close_and_reset_actions() {
        let mut cw = CloseWatch::new();
        let mut tokens = Tokens::new();
        let (w1, w2) = (wid(20), wid(21));

        let out = cw.step(CloseWatchEvent::Arm { window: w1, baseline: 1.0, now: ms(0) }, &mut tokens);
        let tok = armed_token(&out).expect("armed");
        let out = cw.step(
            CloseWatchEvent::Tick { token: tok, now: ms(16), alphas: BTreeMap::from([(w1, Some(0.40))]) },
            &mut tokens,
        );
        let tok = armed_token(&out).expect("closing w1");
        assert!(cw.is_closing(w1));

        // Arm w2 while w1 is still Closing; stale token must be ignored.
        let out = cw.step(CloseWatchEvent::Arm { window: w2, baseline: 1.0, now: ms(20) }, &mut tokens);
        assert!(out.effects.is_empty());
        let stale = tokens.issue();
        let out = cw.step(
            CloseWatchEvent::Tick { token: stale, now: ms(24), alphas: BTreeMap::from([(w2, Some(0.0))]) },
            &mut tokens,
        );
        assert!(out.actions.is_empty());

        // w2 enters Fading while w1 remains Closing.
        let out = cw.step(
            CloseWatchEvent::Tick {
                token: tok,
                now: ms(36),
                alphas: BTreeMap::from([(w1, Some(0.0)), (w2, Some(0.85))]),
            },
            &mut tokens,
        );
        assert_eq!(out.actions, vec![CloseWatchAction::HideBorder(w2)]);
        let tok = armed_token(&out).expect("active");

        // Reset cancels timer and emits AbortClose(w1) and RestoreBorder(w2).
        let out = cw.step(CloseWatchEvent::Reset, &mut tokens);
        assert_eq!(cancelled_token(&out), Some(tok));
        assert_eq!(out.actions, vec![CloseWatchAction::AbortClose(w1), CloseWatchAction::RestoreBorder(w2)]);
        assert!(cw.is_idle());
    }

    #[test]
    fn step_tick_in_place_handles_watching_fading_closing_and_stale_tokens() {
        let mut cw = CloseWatch::new();
        let mut tokens = Tokens::new();
        let w = wid(30);

        let out = cw.step(CloseWatchEvent::Arm { window: w, baseline: 1.0, now: ms(0) }, &mut tokens);
        let tok = armed_token(&out).expect("armed");

        // Stale token is ignored without calling sampler.
        let stale = tokens.issue();
        let mut calls = 0usize;
        let out = cw.step_tick(stale, ms(16), &mut tokens, |_| {
            calls += 1;
            Some(0.0)
        });
        assert_eq!(calls, 0);
        assert!(out.actions.is_empty());
        assert!(out.effects.is_empty());

        // Steady watching tick updates in place and re-arms.
        let out = cw.step_tick(tok, ms(16), &mut tokens, |_| Some(1.0));
        let tok = armed_token(&out).expect("re-armed");
        assert!(out.actions.is_empty());

        // Drop below close threshold emits HideBorder + EarlyClose and transitions to Closing.
        let out = cw.step_tick(tok, ms(32), &mut tokens, |_| Some(0.45));
        let tok = armed_token(&out).expect("closing");
        assert_eq!(out.actions, vec![CloseWatchAction::HideBorder(w), CloseWatchAction::EarlyClose(w)]);
        assert!(cw.is_closing(w));

        // Timeout returns to Idle without re-arming.
        let out = cw.step_tick(tok, ms(900), &mut tokens, |_| Some(0.45));
        assert_eq!(out.actions, vec![CloseWatchAction::CloseTimedOut(w)]);
        assert!(armed_token(&out).is_none());
        assert!(cw.is_idle());
    }
}
