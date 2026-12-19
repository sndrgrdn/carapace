use crate::effect::{Effect, arm_timer, cancel_timer};
use crate::lifecycle::Lifecycle;
use crate::ports::Observe;
use crate::root::Wm;
use crate::swipe::{INACTIVITY_TIMEOUT, SwipeAction, SwipeConfig, SwipeDeviceId, SwipeDir, SwipeEvent, SwipeTouch};
use crate::swipe_transition::{CaptureId, SwipeSession, TransitionEffect, TransitionEvent, swipe_viewport};
use crate::time::Instant;
use crate::timer::{TimerId, TimerKind};
use gary_wm_config::WorkspaceNumber;

impl Wm {
    pub(crate) fn swipe_interactive_available(&self, os: &dyn Observe) -> bool {
        self.config.swipe.enabled && self.config.swipe.animate && !os.reduce_motion() && os.screen_capture_authorized()
    }

    pub(crate) fn swipe_sync_config(&mut self, os: &dyn Observe, fx: &mut Vec<Effect>) {
        let mut cfg = SwipeConfig::from(&self.config.swipe);
        cfg.interactive = self.swipe_interactive_available(os);
        self.swipe.set_config(cfg);
        self.swipe_transition_abort(fx);
        self.swipe_sync_timeout(fx);
        self.swipe_sync_tap(fx);
        if cfg.interactive && self.lifecycle.started() {
            self.swipe_capture_wallpapers(os, fx);
        }
    }

    pub(crate) fn swipe_sync_tap(&mut self, fx: &mut Vec<Effect>) {
        let desired = self.lifecycle.started()
            && !matches!(self.lifecycle, Lifecycle::Quitting(_) | Lifecycle::Gone)
            && self.enablement.is_enabled()
            && self.config.swipe.enabled;
        if desired != self.swipe_tap_on {
            self.swipe_tap_on = desired;
            fx.push(Effect::SwipeTap(desired));
            if !desired {
                self.swipe_reset(SwipeEvent::TapReset, fx);
            }
        }
    }

    pub(crate) fn swipe_reset(&mut self, event: SwipeEvent, fx: &mut Vec<Effect>) {
        let _ = self.swipe.step_action(event);
        self.swipe_transition_abort(fx);
        self.swipe_sync_timeout(fx);
    }

    pub(crate) fn swipe_timer(&mut self, id: TimerId, os: &dyn Observe, fx: &mut Vec<Effect>) {
        if self.swipe_timeout != Some(id.token) {
            return;
        }
        self.swipe_timeout = None;
        let now_ms = self.now.as_nanos() / 1_000_000;
        if let Some(action) = self.swipe.step_action(SwipeEvent::Tick { now_ms }) {
            self.swipe_apply_action(action, os, fx);
        }
        self.swipe_sync_timeout(fx);
    }

    pub(crate) fn swipe_transition_timeout(&mut self, id: TimerId, os: &dyn Observe, fx: &mut Vec<Effect>) {
        if self.swipe_transition_timeout != Some(id.token) {
            return;
        }
        self.swipe_transition_timeout = None;
        let effects = self.swipe_transition.step(TransitionEvent::Timeout { now: self.now });
        self.swipe_apply_transition_effects(effects, os, fx);
    }

    pub(crate) fn swipe_transition_captured(
        &mut self,
        id: CaptureId,
        ok: bool,
        os: &dyn Observe,
        fx: &mut Vec<Effect>,
    ) {
        let effects = self.swipe_transition.step(TransitionEvent::CaptureFinished { now: self.now, id, ok });
        self.swipe_apply_transition_effects(effects, os, fx);
    }

    pub(crate) fn swipe_transition_tick(&mut self, timestamp: Instant, os: &dyn Observe, fx: &mut Vec<Effect>) {
        if !self.swipe_transition.needs_display_link() {
            return;
        }
        let now = self.now.max(timestamp);
        let effects = self.swipe_transition.step(TransitionEvent::Tick { now });
        self.swipe_apply_transition_effects(effects, os, fx);
    }

    pub(crate) fn swipe_transition_abort(&mut self, fx: &mut Vec<Effect>) {
        if self.swipe_transition.is_idle() {
            return;
        }
        for eff in self.swipe_transition.step(TransitionEvent::Abort) {
            match eff {
                TransitionEffect::Overlay(cmd) => fx.push(Effect::SwipeOverlay(cmd)),
                TransitionEffect::CancelTimeout => {
                    if let Some(tok) = self.swipe_transition_timeout.take() {
                        cancel_timer(fx, TimerKind::SwipeTransitionTimeout, tok);
                    }
                }
                TransitionEffect::CaptureCurrent { .. }
                | TransitionEffect::StartPreCommit { .. }
                | TransitionEffect::InstantFallback { .. }
                | TransitionEffect::RefreshSnapshot { .. }
                | TransitionEffect::ArmTimeout(_) => {}
            }
        }
        self.sync_display_link(fx);
    }

    pub(crate) fn swipe_check_pre_commit_done(&mut self, os: &dyn Observe, fx: &mut Vec<Effect>) {
        if self.swipe_transition.is_pre_committing()
            && self.frames.in_flight.is_empty()
            && self.frames.running.is_none()
        {
            let effects = self.swipe_transition.step(TransitionEvent::PreCommitDone { now: self.now });
            self.swipe_apply_transition_effects(effects, os, fx);
        }
    }

    pub(crate) fn swipe_capture_wallpapers(&mut self, os: &dyn Observe, fx: &mut Vec<Effect>) {
        if !self.swipe_interactive_available(os) {
            return;
        }
        for display in self.displays.displays() {
            let visible = crate::displays::effective_visible_area(display, &self.config.gary_insets, os);
            let viewport = swipe_viewport(display.frame, visible);
            if viewport.width() > 0.0 && viewport.height() > 0.0 {
                fx.push(Effect::CaptureWallpaper {
                    display: display.uuid.clone(),
                    display_id: display.id,
                    display_frame: display.frame,
                    viewport,
                    scale: display.backing_scale,
                });
            }
        }
    }

    pub(crate) fn swipe_handle_frame(
        &mut self,
        device: SwipeDeviceId,
        touches: Vec<SwipeTouch>,
        os: &dyn Observe,
        fx: &mut Vec<Effect>,
    ) {
        if !self.config.swipe.enabled {
            return;
        }
        let was_interactive = self.swipe.is_interactive();
        let interactive = self.swipe_interactive_available(os);
        self.swipe.set_interactive(interactive);
        if interactive && !was_interactive {
            self.swipe_capture_wallpapers(os, fx);
        }
        let blocked = !self.enablement.is_enabled() || self.layout_paused() || self.drag.dragging().is_some();
        if let Some(cancel) = self.swipe.step_action(SwipeEvent::ContextBlocked(blocked)) {
            self.swipe_apply_action(cancel, os, fx);
        }
        let now_ms = self.now.as_nanos() / 1_000_000;
        let action = self.swipe.step_action(SwipeEvent::Frame { now_ms, device, touches });
        self.swipe_sync_timeout(fx);
        if let Some(action) = action {
            self.reset_logout_guard(fx);
            self.swipe_apply_action(action, os, fx);
        }
    }

    fn swipe_apply_action(&mut self, action: SwipeAction, os: &dyn Observe, fx: &mut Vec<Effect>) {
        match action {
            SwipeAction::Instant(dir) => {
                if self.config.swipe.animate
                    && !os.reduce_motion()
                    && !os.screen_capture_authorized()
                    && !self.screen_capture_prompted
                {
                    self.screen_capture_prompted = true;
                    fx.push(Effect::RequestScreenCaptureAccess);
                }
                self.swipe_switch_workspace(dir, os, fx);
            }
            SwipeAction::Engage { dx, velocity_x, .. } => {
                let Some(session) = self.build_swipe_session(os, fx) else {
                    return;
                };
                let capture_id = CaptureId(self.tokens.issue());
                let effects = self.swipe_transition.step(TransitionEvent::Begin {
                    now: self.now,
                    session,
                    capture_id,
                    dx,
                    velocity_x,
                });
                self.swipe_apply_transition_effects(effects, os, fx);
            }
            SwipeAction::Move { dx, velocity_x, .. } => {
                let effects = self.swipe_transition.step(TransitionEvent::Move { dx, velocity_x });
                self.swipe_apply_transition_effects(effects, os, fx);
            }
            SwipeAction::Release { dx, velocity_x, .. } => {
                let effects = self.swipe_transition.step(TransitionEvent::Release { now: self.now, dx, velocity_x });
                self.swipe_apply_transition_effects(effects, os, fx);
            }
            SwipeAction::Cancel { .. } => {
                let effects = self.swipe_transition.step(TransitionEvent::Cancel { now: self.now });
                self.swipe_apply_transition_effects(effects, os, fx);
            }
        }
    }

    fn build_swipe_session(&mut self, os: &dyn Observe, fx: &mut Vec<Effect>) -> Option<SwipeSession> {
        if !self.sleep_wake.is_layout_suspended() {
            self.reconcile_displays(os, fx);
        }
        let display = self.focused_display(os)?;
        if self.display_suspension_error(&display.uuid).is_some() {
            return None;
        }
        let assigned = self.virtual_ws.workspaces_on(&display.uuid);
        let origin = self.active_workspace_on(&display.uuid)?;
        let pos = assigned.iter().position(|&ws| ws == origin)?;
        let prev = next_swipe_workspace(
            &assigned,
            pos,
            false,
            self.config.swipe.wrap_around,
            self.config.swipe.skip_empty,
            |ws| self.workspace_has_windows(ws),
        );
        let next = next_swipe_workspace(
            &assigned,
            pos,
            true,
            self.config.swipe.wrap_around,
            self.config.swipe.skip_empty,
            |ws| self.workspace_has_windows(ws),
        );
        let visible = crate::displays::effective_visible_area(&display, &self.config.gary_insets, os);
        let viewport = swipe_viewport(display.frame, visible);
        if viewport.width() <= 0.0 || viewport.height() <= 0.0 {
            return None;
        }
        Some(SwipeSession {
            display: display.uuid,
            viewport,
            scale: display.backing_scale,
            origin,
            prev,
            next,
            natural: self.config.swipe.natural,
        })
    }

    fn swipe_apply_transition_effects(
        &mut self,
        effects: Vec<TransitionEffect>,
        os: &dyn Observe,
        fx: &mut Vec<Effect>,
    ) {
        for eff in effects {
            match eff {
                TransitionEffect::CaptureCurrent { id, display, viewport, scale, workspace } => {
                    fx.push(Effect::CaptureWorkspace { id, display, viewport, scale, workspace });
                }
                TransitionEffect::Overlay(cmd) => fx.push(Effect::SwipeOverlay(cmd)),
                TransitionEffect::StartPreCommit { workspace } => {
                    let _ = self.show_workspace_inner(workspace, None, false, os, fx);
                }
                TransitionEffect::InstantFallback { workspace } => {
                    let _ = self.show_workspace(workspace, None, os, fx);
                }
                TransitionEffect::RefreshSnapshot { display, viewport, scale, workspace } => {
                    let id = CaptureId(self.tokens.issue());
                    fx.push(Effect::CaptureWorkspace { id, display, viewport, scale, workspace });
                }
                TransitionEffect::ArmTimeout(after) => {
                    if let Some(prev) = self.swipe_transition_timeout.take() {
                        cancel_timer(fx, TimerKind::SwipeTransitionTimeout, prev);
                    }
                    self.swipe_transition_timeout =
                        Some(arm_timer(&mut self.tokens, fx, TimerKind::SwipeTransitionTimeout, after));
                }
                TransitionEffect::CancelTimeout => {
                    if let Some(prev) = self.swipe_transition_timeout.take() {
                        cancel_timer(fx, TimerKind::SwipeTransitionTimeout, prev);
                    }
                }
            }
        }
        self.sync_display_link(fx);
    }

    fn swipe_sync_timeout(&mut self, fx: &mut Vec<Effect>) {
        if self.swipe.is_idle() {
            if let Some(tok) = self.swipe_timeout.take() {
                cancel_timer(fx, TimerKind::SwipeTimeout, tok);
            }
        } else {
            if let Some(prev) = self.swipe_timeout.take() {
                cancel_timer(fx, TimerKind::SwipeTimeout, prev);
            }
            self.swipe_timeout = Some(arm_timer(&mut self.tokens, fx, TimerKind::SwipeTimeout, INACTIVITY_TIMEOUT));
        }
    }

    fn swipe_switch_workspace(&mut self, dir: SwipeDir, os: &dyn Observe, fx: &mut Vec<Effect>) {
        let Some(session) = self.build_swipe_session(os, fx) else {
            return;
        };
        let target = match dir {
            SwipeDir::Prev => session.prev,
            SwipeDir::Next => session.next,
        };
        if let Some(ws) = target {
            let _ = self.show_workspace(ws, None, os, fx);
        }
    }

    fn workspace_has_windows(&self, ws: WorkspaceNumber) -> bool {
        !self.virtual_ws.windows_on(ws).is_empty()
    }
}

fn next_swipe_workspace(
    assigned: &[WorkspaceNumber],
    pos: usize,
    forward: bool,
    wrap_around: bool,
    skip_empty: bool,
    has_windows: impl Fn(WorkspaceNumber) -> bool,
) -> Option<WorkspaceNumber> {
    let len = assigned.len();
    if len <= 1 {
        return None;
    }
    let mut idx = pos;
    for _ in 1..len {
        let next = if forward {
            if idx + 1 < len {
                idx + 1
            } else if wrap_around {
                0
            } else {
                return None;
            }
        } else if idx > 0 {
            idx - 1
        } else if wrap_around {
            len - 1
        } else {
            return None;
        };
        idx = next;
        let ws = *assigned.get(idx)?;
        if !skip_empty || has_windows(ws) {
            return Some(ws);
        }
    }
    None
}

#[cfg(test)]
#[cfg(feature = "sim")]
mod tests {
    use super::*;
    use crate::event::Event;
    use crate::power::PowerEvent;
    use crate::sim::{Driver, Op, WorldConfig};
    use crate::swipe::{SwipeTouchId, SwipeTouchPhase};
    use gary_wm_types::Rect;
    use std::time::Duration;

    fn settle_for(d: &mut Driver, ms: u64) {
        let until = d.world.now.saturating_add(Duration::from_millis(ms));
        while d.world.now < until && d.deliver() {
            assert_eq!(d.wm.check_invariants(), Ok(()));
        }
    }

    fn send_three_finger_swipe(d: &mut Driver, device: SwipeDeviceId, right: bool) {
        let sign = if right { 1.0 } else { -1.0 };
        let ids = [SwipeTouchId(101), SwipeTouchId(102), SwipeTouchId(103)];
        for step in 0..12 {
            d.world.apply(Op::Advance(Duration::from_millis(16)));
            let dx = f64::from(step) * 0.015 * sign;
            let touches = ids
                .iter()
                .enumerate()
                .map(|(i, &id)| SwipeTouch {
                    id,
                    x: (0.50 + dx).clamp(0.05, 0.95),
                    y: 0.50 + (i as f64) * 0.02,
                    phase: SwipeTouchPhase::Active,
                    resting: false,
                })
                .collect();
            d.input(Event::SwipeFrame { device, touches });
            assert_eq!(d.wm.check_invariants(), Ok(()));
        }
        d.world.apply(Op::Advance(Duration::from_millis(16)));
        let ended = ids
            .iter()
            .map(|&id| SwipeTouch { id, x: 0.5, y: 0.5, phase: SwipeTouchPhase::Ended, resting: false })
            .collect();
        d.input(Event::SwipeFrame { device, touches: ended });
        assert_eq!(d.wm.check_invariants(), Ok(()));
    }

    #[test]
    fn swipe_switches_virtual_workspaces_and_respects_options() {
        let mut d = Driver::new(WorldConfig::default());
        d.world.apply(Op::WriteConfig(
            "workspaces = 3\n[animations]\nenabled = false\n[swipe]\nenabled = true\nwrap-around = true\n".into(),
        ));
        d.world.apply(Op::GrantAccessibility);
        d.world.apply(Op::LaunchApp(Some("com.example.a".into())));
        d.world.apply(Op::OpenWindow(0, Rect::new(100.0, 100.0, 500.0, 400.0)));
        d.launch();
        settle_for(&mut d, 600);

        let uuid = d.wm.displays.displays()[0].uuid.clone();
        assert_eq!(d.wm.active_workspace_on(&uuid).map(WorkspaceNumber::get), Some(1));

        // Natural=true: swipe left -> next workspace (1 -> 2), swipe right -> prev (2 -> 1), wrap 1 -> 3.
        send_three_finger_swipe(&mut d, SwipeDeviceId(1), false);
        settle_for(&mut d, 200);
        assert_eq!(d.wm.active_workspace_on(&uuid).map(WorkspaceNumber::get), Some(2));

        send_three_finger_swipe(&mut d, SwipeDeviceId(1), true);
        settle_for(&mut d, 200);
        assert_eq!(d.wm.active_workspace_on(&uuid).map(WorkspaceNumber::get), Some(1));

        send_three_finger_swipe(&mut d, SwipeDeviceId(1), true);
        settle_for(&mut d, 200);
        assert_eq!(d.wm.active_workspace_on(&uuid).map(WorkspaceNumber::get), Some(3));
    }

    #[test]
    fn swipe_blocked_during_overview_and_resets_on_wake_and_timeout() {
        let mut d = Driver::new(WorldConfig::default());
        d.world
            .apply(Op::WriteConfig("workspaces = 3\n[animations]\nenabled = false\n[swipe]\nenabled = true\n".into()));
        d.world.apply(Op::GrantAccessibility);
        d.launch();
        settle_for(&mut d, 400);
        let uuid = d.wm.displays.displays()[0].uuid.clone();

        // Mission Control blocks swiping.
        d.world.apply(Op::MissionControl(true));
        settle_for(&mut d, 100);
        send_three_finger_swipe(&mut d, SwipeDeviceId(1), false);
        assert_eq!(d.wm.active_workspace_on(&uuid).map(WorkspaceNumber::get), Some(1));
        d.world.apply(Op::MissionControl(false));
        settle_for(&mut d, 400);

        // Stray touch without Ended resets via TimerKind::SwipeTimeout after 250ms.
        d.input(Event::SwipeFrame {
            device: SwipeDeviceId(1),
            touches: vec![SwipeTouch {
                id: SwipeTouchId(1),
                x: 0.4,
                y: 0.5,
                phase: SwipeTouchPhase::Active,
                resting: false,
            }],
        });
        assert!(!d.wm.swipe.is_idle());
        settle_for(&mut d, 350);
        assert!(d.wm.swipe.is_idle());

        // Mid-swipe sleep/wake resets cleanly and next swipe succeeds.
        d.input(Event::SwipeFrame {
            device: SwipeDeviceId(1),
            touches: vec![SwipeTouch {
                id: SwipeTouchId(2),
                x: 0.4,
                y: 0.5,
                phase: SwipeTouchPhase::Active,
                resting: false,
            }],
        });
        d.input(Event::Power(PowerEvent::WillSleep));
        assert!(d.wm.swipe.is_idle());
        d.input(Event::Power(PowerEvent::DidWake));
        settle_for(&mut d, 1200);
        send_three_finger_swipe(&mut d, SwipeDeviceId(1), false);
        settle_for(&mut d, 200);
        assert_eq!(d.wm.active_workspace_on(&uuid).map(WorkspaceNumber::get), Some(2));
    }

    #[test]
    fn animated_swipe_slides_overlay_pre_commits_and_hides_on_settle() {
        let mut d = Driver::new(WorldConfig::default());
        d.world.apply(Op::WriteConfig(
            "workspaces = 3\n[animations]\nenabled = false\n[swipe]\nenabled = true\nanimate = true\n".into(),
        ));
        d.world.apply(Op::GrantAccessibility);
        d.world.apply(Op::GrantScreenCapture);
        d.world.apply(Op::LaunchApp(Some("com.example.a".into())));
        d.world.apply(Op::OpenWindow(0, Rect::new(100.0, 100.0, 500.0, 400.0)));
        d.launch();
        settle_for(&mut d, 600);

        let uuid = d.wm.displays.displays()[0].uuid.clone();
        assert_eq!(d.wm.active_workspace_on(&uuid).map(WorkspaceNumber::get), Some(1));

        // Interactive 3-finger drag left: engages -> captures -> shows overlay -> settles to ws 2.
        let ids = [SwipeTouchId(201), SwipeTouchId(202), SwipeTouchId(203)];
        for step in 0..14 {
            d.world.apply(Op::Advance(Duration::from_millis(12)));
            let dx = -f64::from(step) * 0.015;
            let touches = ids
                .iter()
                .enumerate()
                .map(|(i, &id)| SwipeTouch {
                    id,
                    x: (0.60 + dx).clamp(0.05, 0.95),
                    y: 0.50 + (i as f64) * 0.02,
                    phase: SwipeTouchPhase::Active,
                    resting: false,
                })
                .collect();
            d.input(Event::SwipeFrame { device: SwipeDeviceId(1), touches });
            // Let async simulated capture deliver mid-drag.
            let _ = d.deliver();
            assert_eq!(d.wm.check_invariants(), Ok(()));
        }
        assert!(d.wm.swipe_transition.overlay_visible());

        // Lift fingers -> Settling + hidden pre-commit to workspace 2.
        d.world.apply(Op::Advance(Duration::from_millis(12)));
        let ended = ids
            .iter()
            .map(|&id| SwipeTouch { id, x: 0.35, y: 0.5, phase: SwipeTouchPhase::Ended, resting: false })
            .collect();
        d.input(Event::SwipeFrame { device: SwipeDeviceId(1), touches: ended });
        assert_eq!(d.wm.active_workspace_on(&uuid).map(WorkspaceNumber::get), Some(2));
        assert!(d.wm.swipe_transition.overlay_visible());

        // Settle 120Hz display link until curtain hides cleanly.
        settle_for(&mut d, 500);
        assert!(d.wm.swipe_transition.is_idle());
        assert!(!d.wm.swipe_transition.overlay_visible());
        assert_eq!(d.wm.active_workspace_on(&uuid).map(WorkspaceNumber::get), Some(2));
    }
}
