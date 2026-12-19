mod state;

use crate::displays::FocusLookup;
use crate::effect::{Effect, Level, LogLine, arm_timer, cancel_timer};
use crate::event::SkyKind;
use crate::model::{DisplayInfo, DisplayUuid};
use crate::ports::{AxAnswer, ListScope, Observe};
use crate::root::Wm;
use crate::time::Instant;
use crate::timer::{TimerId, TimerKind};
use crate::windows::{Window, WindowEvent};
use gary_wm_config::WorkspaceNumber;
use gary_wm_types::{Pid, Point, WindowId, swift::text};
use std::time::Duration;

pub use state::{
    CROSS_DISPLAY_BOUNCE, DirectSwitch, Follower, GONE_WINDOW, LOOP_FOLLOWS, POST_PARK_STALE_FOCUS,
    SAME_DISPLAY_BOUNCE, SIBLING_HANDOFF,
};
pub(crate) use state::{DirectSwitchEvent, FollowPhase};
use state::{
    FINDER, GraceFollow, LoopEvent, LoopOutcome, PENDING_FOLLOW_WINDOW, POLL_INTERVAL, PendingFollow, PhaseEffect,
    PhaseEvent, SwitchEvent, TrackedFront, WINDOW_GRACE,
};

fn log_info(fx: &mut Vec<Effect>, msg: String) {
    fx.push(Effect::Log(LogLine::stamped(Level::Info, msg)));
}

fn apply_phase_effect(effect: PhaseEffect, fx: &mut Vec<Effect>) -> Option<PhaseEffect> {
    match effect {
        PhaseEffect::None => None,
        PhaseEffect::Cancel(kind, tok) => {
            cancel_timer(fx, kind, tok);
            None
        }
        PhaseEffect::CancelAndLog { kind, token, message } => {
            cancel_timer(fx, kind, token);
            log_info(fx, message);
            None
        }
        other @ (PhaseEffect::RunGrace(_) | PhaseEffect::RunPoll(_)) => Some(other),
    }
}

fn main_win(os: &dyn Observe, pid: Pid) -> Option<WindowId> {
    match os.main_window(pid) {
        AxAnswer::Known(w) => w,
        AxAnswer::Unknown => None,
    }
}

impl Wm {
    fn step_follow_phase(&mut self, event: PhaseEvent, fx: &mut Vec<Effect>) -> Option<PhaseEffect> {
        let eff = self.follower.phase.step(event);
        apply_phase_effect(eff, fx)
    }

    pub(crate) fn gate_switcher(&mut self) {
        if self.lifecycle.started() {
            self.direct.step(DirectSwitchEvent::AppSwitcherCommitted(self.now));
        }
    }

    pub(crate) fn gate_mouse_up(&mut self, pt: Point, os: &dyn Observe) {
        if self.lifecycle.started() && !self.layout_paused() && os.point_hits_dock(pt) {
            self.direct.step(DirectSwitchEvent::DockClicked(self.now));
        }
    }

    pub(crate) fn follow_install(&mut self, os: &dyn Observe) {
        self.follower.active = TrackedFront::Installed(os.frontmost());
    }

    pub(crate) fn follow_own_switch_on(&mut self, display: Option<DisplayUuid>, fx: &mut Vec<Effect>) {
        if self.lifecycle.started() {
            let _ = self.follower.switch.step(SwitchEvent::OwnSwitch { at: self.now, display });
            self.step_follow_phase(PhaseEvent::OwnSwitch, fx);
        }
    }

    pub(crate) fn follow_note_parked(&mut self, pid: Pid) {
        if self.lifecycle.started() {
            let now = self.now;
            self.follower
                .last_parked
                .retain(|_, at| now.checked_since(*at).is_some_and(|age| age < POST_PARK_STALE_FOCUS));
            self.follower.last_parked.insert(pid, now);
        }
    }

    pub(crate) fn follow_app_gone(&mut self, pid: Pid) {
        if self.lifecycle.started() {
            self.follower.last_gone = Some((pid, self.now));
        }
    }

    pub(crate) fn follow_clear_pending(&mut self, fx: &mut Vec<Effect>) {
        self.step_follow_phase(PhaseEvent::Clear, fx);
    }

    pub(crate) fn follow_activated(&mut self, pid: Pid, os: &dyn Observe, fx: &mut Vec<Effect>) {
        if !self.lifecycle.started() {
            return;
        }
        let prev = match self.follower.active {
            TrackedFront::Installed(p) => p,
            TrackedFront::Uninstalled => os.frontmost(),
        };
        self.follower.active = TrackedFront::Installed(Some(pid));
        self.step_follow_phase(PhaseEvent::SupersededByActivation, fx);
        let app = os.app(pid);
        let name = app.as_ref().and_then(|a| a.name.clone()).unwrap_or_else(|| "?".into());
        let bundle = app.and_then(|a| a.bundle_id);
        if !(self.enablement.is_enabled() && self.config.follow_app_activation) {
            return;
        }
        if bundle.as_deref().is_some_and(|b| text::equal(b, FINDER)) && os.is_desktop_focused(pid) {
            return log_info(fx, format!("activate {name}: not followed, Finder desktop is focused"));
        }
        if os.key_focus_pid().is_some_and(|kf| kf != pid) {
            return log_info(fx, format!("activate {name}: not followed, another process holds keyboard focus"));
        }
        let direct = self.direct.consume(self.now, bundle.as_deref());
        if self.follower.loop_guard.step(LoopEvent::Check(self.now)) == LoopOutcome::Paused {
            return log_info(fx, format!("activate {name}: not followed, following is paused"));
        }
        if self.layout_paused() {
            let why =
                if self.coordinator.overview_active() { "Mission Control is open" } else { "layout is suspended" };
            return log_info(fx, format!("activate {name}: not followed, {why}"));
        }
        if !direct && self.stale_post_park(pid, self.now) {
            return log_info(fx, format!("activate {name}: not followed, stale post-park focus"));
        }
        self.reconcile_displays(os, fx);
        if self.follower.switch.step(SwitchEvent::ConsumeArrival { now: self.now, direct }) {
            return log_info(fx, format!("activate {name}: not followed, macOS activated it on arrival"));
        }
        let lookup = FocusLookup::Front { pending: self.focus.pending(self.now, &self.coordinator) };
        let Some(here_disp) = self.displays.focused_display(os, &self.virtual_ws, lookup).map(|d| d.uuid.clone())
        else {
            return log_info(fx, format!("activate {name}: not followed, no focused display"));
        };
        let here = self.active_workspace_on(&here_disp);
        if self.follow_has_window(pid, here) {
            return log_info(fx, format!("activate {name}: stayed, it has a window here"));
        }
        if !direct && self.sibling_handoff(pid, self.now) && self.has_hidden_normal_window(pid) {
            return log_info(fx, format!("activate {name}: not followed, sibling handoff after window close"));
        }
        let can_direct = self.coordinator.windows().iter().filter(|w| w.pid == pid).any(Window::is_normal)
            && !self.coordinator.windows().iter().filter(|w| w.pid == pid).any(|w| w.minimized);
        if direct && can_direct {
            return self.do_follow(pid, &name, None, self.now, true, os, fx);
        }
        let token = arm_timer(&mut self.tokens, fx, TimerKind::FollowGrace, WINDOW_GRACE);
        self.step_follow_phase(
            PhaseEvent::BeginGrace(GraceFollow { pid, name, prev, origin: here, at: self.now, direct, token }),
            fx,
        );
    }

    pub(crate) fn follow_window(&mut self, ev: &WindowEvent, os: &dyn Observe, fx: &mut Vec<Effect>) {
        if !self.lifecycle.started() {
            return;
        }
        if matches!(ev.cause, SkyKind::WindowClose | SkyKind::WindowDestroy)
            && let Some(pid) = ev.window().map(|w| w.pid).or(ev.pid)
        {
            let now = self.now;
            self.follower.last_gone = Some((pid, now));
            self.follower.last_closed.retain(|_, at| now.checked_since(*at).is_some_and(|age| age < SIBLING_HANDOFF));
            self.follower.last_closed.insert(pid, now);
        }
        let Some(w) = ev.window().filter(|_| !ev.is_removal()) else { return };
        let FollowPhase::Polling(p) = &self.follower.phase else { return };
        let p = p.clone();
        if !(self.enablement.is_enabled() && self.config.follow_app_activation) || self.now > p.deadline {
            self.step_follow_phase(PhaseEvent::Clear, fx);
            return;
        }
        let ws = self.virtual_ws.workspace_of(w.id);
        if w.pid == p.pid && w.is_normal() && ws.is_some() {
            self.step_follow_phase(PhaseEvent::WindowArrived, fx);
            if ws != p.origin {
                self.do_follow(p.pid, &p.name, None, self.now, p.direct, os, fx);
            }
        }
    }

    pub(crate) fn follow_timer(&mut self, id: TimerId, os: &dyn Observe, fx: &mut Vec<Effect>) {
        if !self.lifecycle.started() {
            return;
        }
        let ev = match id.kind {
            TimerKind::FollowGrace => PhaseEvent::GraceFired(id.token),
            TimerKind::FollowPoll => PhaseEvent::PollFired(id.token),
            _ => return,
        };
        let Some(action) = self.step_follow_phase(ev, fx) else { return };
        match action {
            PhaseEffect::RunGrace(g) => {
                if self.layout_paused() {
                    let why = if self.coordinator.overview_active() {
                        "Mission Control is open"
                    } else {
                        "layout is suspended"
                    };
                    log_info(fx, format!("activate {}: not followed, {why}", g.name));
                } else if self.follow_has_window(g.pid, g.origin) {
                    log_info(fx, format!("activate {}: stayed, its new window opened here", g.name));
                } else if !g.direct
                    && self.replaced_gone(g.prev, g.at)
                    && !g.prev.is_some_and(|p| !self.normal_wins(os, p, ListScope::OnScreen).is_empty())
                {
                    log_info(fx, format!("activate {}: not followed, macOS replaced the app that went away", g.name));
                } else {
                    self.do_follow(g.pid, &g.name, Some(g.origin), g.at, g.direct, os, fx);
                }
            }
            PhaseEffect::RunPoll(p) => {
                if self.now >= p.deadline
                    || !(self.enablement.is_enabled() && self.config.follow_app_activation)
                    || self.layout_paused()
                {
                    let _ = self.follower.phase.step(PhaseEvent::AbortPoll);
                    if self.now >= p.deadline {
                        log_info(fx, format!("activate {}: not followed, no window appeared", p.name));
                    }
                    return;
                }
                if !self.refresh_non_normal(p.pid, os, fx) {
                    self.coord_reconcile_windows(None, os, fx);
                }
                if let FollowPhase::Polling(cur) = &self.follower.phase {
                    let rem = cur.deadline.checked_since(self.now).map_or(Duration::ZERO, |l| l.min(POLL_INTERVAL));
                    let next_poll = arm_timer(&mut self.tokens, fx, TimerKind::FollowPoll, rem);
                    let _ = self.follower.phase.step(PhaseEvent::RearmPoll(next_poll));
                }
            }
            PhaseEffect::None | PhaseEffect::Cancel(..) | PhaseEffect::CancelAndLog { .. } => {}
        }
    }

    fn replaced_gone(&self, prev: Option<Pid>, at: Instant) -> bool {
        self.follower.last_gone.is_some_and(|(gp, ga)| Some(gp) == prev && ga.saturating_add(GONE_WINDOW) > at)
    }

    fn sibling_handoff(&self, pid: Pid, at: Instant) -> bool {
        self.follower
            .last_closed
            .get(&pid)
            .and_then(|&closed_at| at.checked_since(closed_at))
            .is_some_and(|age| age < SIBLING_HANDOFF)
    }

    fn has_hidden_normal_window(&self, pid: Pid) -> bool {
        self.coordinator.windows().iter().any(|w| {
            w.pid == pid
                && w.is_normal()
                && self.virtual_ws.workspace_of(w.id).is_some_and(|ws| !self.virtual_ws.is_workspace_visible(ws))
        })
    }

    fn stale_post_park(&self, pid: Pid, at: Instant) -> bool {
        self.follower
            .last_parked
            .get(&pid)
            .and_then(|&parked_at| at.checked_since(parked_at))
            .is_some_and(|age| age < POST_PARK_STALE_FOCUS)
    }

    fn follow_has_window(&self, pid: Pid, ws: Option<WorkspaceNumber>) -> bool {
        let Some(ws) = ws else { return false };
        self.coordinator
            .windows()
            .iter()
            .any(|w| w.pid == pid && w.is_normal() && self.virtual_ws.workspace_of(w.id) == Some(ws))
    }

    fn normal_wins(&self, os: &dyn Observe, pid: Pid, scope: ListScope) -> Vec<WindowId> {
        let known = self.coordinator.windows();
        os.window_list(scope)
            .unwrap_or_default()
            .into_iter()
            .filter(|w| {
                w.pid == pid
                    && w.level == 0
                    && known.get(w.id).is_some_and(Window::is_normal)
                    && (scope != ListScope::OnScreen || self.virtual_ws.is_window_visible(w.id))
            })
            .map(|w| w.id)
            .collect()
    }

    fn resolve_follow(&self, os: &dyn Observe, pid: Pid) -> Option<(Option<WindowId>, WorkspaceNumber, DisplayInfo)> {
        let matching: Vec<_> = self
            .coordinator
            .windows()
            .iter()
            .filter(|w| w.pid == pid && w.is_normal())
            .filter_map(|w| {
                let ws = self.virtual_ws.workspace_of(w.id)?;
                self.workspace_display(ws).map(|_| (w.id, ws))
            })
            .collect();
        if let Some(&(first, ws)) = matching.first()
            && matching.iter().all(|(_, x)| *x == ws)
            && let Some(d) = self.workspace_display(ws)
        {
            return Some(((matching.len() == 1).then_some(first), ws, d.clone()));
        }
        let wins = self.normal_wins(os, pid, ListScope::All);
        main_win(os, pid).filter(|m| wins.contains(m)).into_iter().chain(wins).find_map(|id| {
            let ws = self.virtual_ws.workspace_of(id)?;
            Some((Some(id), ws, self.workspace_display(ws)?.clone()))
        })
    }

    fn refresh_non_normal(&mut self, pid: Pid, os: &dyn Observe, fx: &mut Vec<Effect>) -> bool {
        let stale: Vec<_> =
            self.coordinator.windows().iter().filter(|w| w.pid == pid && !w.is_normal()).map(|w| w.id).collect();
        if stale.is_empty() {
            return false;
        }
        self.coord_reconcile_windows(Some(stale), os, fx);
        true
    }

    #[expect(clippy::too_many_arguments, reason = "activation follow context")]
    fn do_follow(
        &mut self,
        pid: Pid,
        name: &str,
        pending_origin: Option<Option<WorkspaceNumber>>,
        activation_at: Instant,
        direct: bool,
        os: &dyn Observe,
        fx: &mut Vec<Effect>,
    ) {
        if self.follower.loop_guard.step(LoopEvent::Check(self.now)) == LoopOutcome::Paused {
            return log_info(fx, format!("activate {name}: not followed, following is paused"));
        }
        if self.layout_paused() {
            let why =
                if self.coordinator.overview_active() { "Mission Control is open" } else { "layout is suspended" };
            return log_info(fx, format!("activate {name}: not followed, {why}"));
        }
        if os.key_focus_pid().is_some_and(|kf| kf != pid) {
            return log_info(fx, format!("activate {name}: not followed, another process holds keyboard focus"));
        }
        if !direct && self.stale_post_park(pid, activation_at) {
            return log_info(fx, format!("activate {name}: not followed, stale post-park focus"));
        }
        let resolved = self
            .resolve_follow(os, pid)
            .or_else(|| self.refresh_non_normal(pid, os, fx).then(|| self.resolve_follow(os, pid)).flatten())
            .or_else(|| {
                self.coord_reconcile_windows(None, os, fx);
                self.resolve_follow(os, pid)
            });
        if let Some(origin) = pending_origin
            && self.follow_has_window(pid, origin)
        {
            return log_info(fx, format!("activate {name}: stayed, its new window opened here"));
        }
        let Some((window, ws, display)) = resolved else {
            if let Some(origin) = pending_origin {
                let dl =
                    Instant::from_nanos(self.now.as_nanos().wrapping_add(crate::time::nanos(PENDING_FOLLOW_WINDOW)));
                let rem = dl.checked_since(self.now).map_or(Duration::ZERO, |l| l.min(POLL_INTERVAL));
                let poll = arm_timer(&mut self.tokens, fx, TimerKind::FollowPoll, rem);
                self.step_follow_phase(
                    PhaseEvent::BeginPolling(PendingFollow {
                        pid,
                        name: name.to_owned(),
                        origin,
                        direct,
                        deadline: dl,
                        poll,
                    }),
                    fx,
                );
                return;
            }
            return log_info(fx, format!("activate {name}: not followed, no workspace holds its windows"));
        };
        if !direct && self.follower.switch.bounce_suppressed(activation_at, &display.uuid) {
            return log_info(fx, format!("activate {name}: not followed, bounce suppression after workspace switch"));
        }
        if self.display_suspended(&display.uuid) {
            return log_info(fx, format!("activate {name}: not followed, display is suspended"));
        }
        let from_ws = self.active_workspace_on(&display.uuid);
        if from_ws == Some(ws) {
            return log_info(fx, format!("activate {name}: not followed, already on workspace {ws}"));
        }
        if !direct && self.sibling_handoff(pid, activation_at) {
            return log_info(fx, format!("activate {name}: not followed, sibling handoff after window close"));
        }
        let target_window = window
            .or_else(|| main_win(os, pid).filter(|m| self.virtual_ws.workspace_of(*m) == Some(ws)))
            .or_else(|| {
                self.coordinator
                    .workspace(ws)
                    .and_then(|w| w.focused())
                    .filter(|id| self.coordinator.windows().get(*id).is_some_and(|w| w.pid == pid))
            })
            .or_else(|| {
                self.virtual_ws
                    .windows_on(ws)
                    .into_iter()
                    .find(|id| self.coordinator.windows().get(*id).is_some_and(|w| w.pid == pid && w.is_normal()))
            });
        let reply = self.show_workspace(ws, target_window, os, fx);
        if !reply.is_ok() {
            return log_info(fx, format!("activate {name}: not followed, {}", reply.text()));
        }
        let on = if display.name.is_empty() { format!("display {}", display.id) } else { display.name.clone() };
        let from_label = from_ws.map_or_else(|| "?".into(), |n| n.to_string());
        let text = format!("activate {name}: followed workspace {from_label} -> {ws} on {on}");
        log_info(fx, text.clone());
        if let LoopOutcome::Tripped(msg) = self.follower.loop_guard.step(LoopEvent::Record { now: self.now, text }) {
            fx.push(Effect::Log(LogLine::stamped(Level::Warning, msg)));
        }
    }
}

#[cfg(test)]
#[cfg(feature = "sim")]
mod tests {
    use super::state::{LoopEvent, LoopGuard, LoopOutcome};
    use super::{FollowPhase, LOOP_FOLLOWS};
    use crate::effect::Effect;
    use crate::event::Event;
    use crate::sim::{Driver, Op, WorldConfig};
    use crate::time::Instant;
    use crate::timer::{TimerCommand, TimerKind};
    use gary_wm_types::{Point, Rect};
    use std::time::Duration;

    fn settle_for(d: &mut Driver, ms: u64) {
        let until = d.world.now.saturating_add(Duration::from_millis(ms));
        while d.world.now < until && d.deliver() {
            assert_eq!(d.wm.check_invariants(), Ok(()));
        }
    }

    #[test]
    fn direct_switch_dock_click_resolves_synchronously_without_later_timer() {
        let mut d = Driver::new(WorldConfig::default());
        d.world.apply(Op::WriteConfig(
            "workspaces = 2\nfollow-app-activation = true\n[animations]\nenabled = false\n".into(),
        ));
        d.world.apply(Op::GrantAccessibility);
        d.world.apply(Op::LaunchApp(Some("com.example.a".into())));
        d.world.apply(Op::OpenWindow(0, Rect::new(50.0, 50.0, 500.0, 400.0)));
        d.launch();
        settle_for(&mut d, 600);

        // Switch away to workspace 2 (parks app 0).
        d.command("workspace 2");
        settle_for(&mut d, 100);

        // Click on the bottom Dock area: must NOT arm TimerKind::Later and must record dock_click_at immediately.
        let fx = d.input(Event::LeftMouseUp { at: Point::new(400.0, 960.0) });
        assert!(
            !fx.iter().any(|e| matches!(e, Effect::Timer(TimerCommand::Arm { id, .. }) if id.kind == TimerKind::Later)),
            "LeftMouseUp must resolve dock hit synchronously without TimerKind::Later"
        );
        assert!(d.wm.direct.dock_click_at.is_some());

        // Activating app 0 immediately uses the direct dock switch to override post-park suppression!
        let pid0 = d.world.user_apps()[0];
        let _ = d.input(Event::AppActivated(pid0));
        assert!(d.wm.virtual_ws.is_workspace_visible(gary_wm_config::WorkspaceNumber::ONE));
        assert_eq!(d.wm.check_invariants(), Ok(()));
    }

    #[test]
    fn follower_loop_guard_trips_pauses_and_recovers_after_cooldown() {
        let mut guard = LoopGuard::default();
        let t0 = Instant::from_nanos(1_000_000_000);
        for i in 0..LOOP_FOLLOWS {
            let now = t0.saturating_add(Duration::from_millis((i as u64) * 100));
            let out = guard.step(LoopEvent::Record { now, text: format!("follow {i}") });
            if i + 1 < LOOP_FOLLOWS {
                assert_eq!(out, LoopOutcome::Allowed);
                assert!(matches!(guard, LoopGuard::Watching { .. }));
            } else {
                assert!(matches!(out, LoopOutcome::Tripped(_)));
                assert!(matches!(guard, LoopGuard::Paused { .. }));
            }
        }
        let during = t0.saturating_add(Duration::from_secs(2));
        assert_eq!(guard.step(LoopEvent::Check(during)), LoopOutcome::Paused);
        let after = t0.saturating_add(Duration::from_secs(10));
        assert_eq!(guard.step(LoopEvent::Check(after)), LoopOutcome::Allowed);
        assert!(matches!(guard, LoopGuard::Watching { ref recent } if recent.is_empty()));
    }

    #[test]
    fn follower_phase_cancels_grace_on_superseding_activation_and_workspace_switch() {
        let mut d = Driver::new(WorldConfig::default());
        d.world.apply(Op::WriteConfig(
            "workspaces = 2\nfollow-app-activation = true\n[animations]\nenabled = false\n".into(),
        ));
        d.world.apply(Op::GrantAccessibility);
        d.world.apply(Op::LaunchApp(Some("com.example.a".into())));
        d.world.apply(Op::LaunchApp(Some("com.example.b".into())));
        d.world.apply(Op::OpenWindow(0, Rect::new(50.0, 50.0, 500.0, 400.0)));
        d.launch();
        settle_for(&mut d, 600);

        d.command("workspace 2");
        settle_for(&mut d, 1200);

        // Activate app 0 (non-direct) -> enters FollowPhase::Grace.
        let pid0 = d.world.user_apps()[0];
        let pid1 = d.world.user_apps()[1];
        let _ = d.input(Event::AppActivated(pid0));
        assert!(matches!(d.wm.follower.phase, FollowPhase::Grace(_)));

        // Switching workspace cancels Grace and returns to Idle.
        d.command("workspace 1");
        assert_eq!(d.wm.follower.phase, FollowPhase::Idle);

        // Enter Grace again on ws 2, then supersede with app 1 -> cancels old Grace timer immediately.
        d.command("workspace 2");
        settle_for(&mut d, 1200);
        let _ = d.input(Event::AppActivated(pid0));
        assert!(matches!(d.wm.follower.phase, FollowPhase::Grace(_)));
        let fx_sup = d.input(Event::AppActivated(pid1));
        assert!(
            fx_sup
                .iter()
                .any(|e| matches!(e, Effect::Timer(TimerCommand::Cancel(id)) if id.kind == TimerKind::FollowGrace)),
            "superseding activation must cancel prior FollowGrace timer"
        );
        assert_eq!(d.wm.check_invariants(), Ok(()));
    }
}
