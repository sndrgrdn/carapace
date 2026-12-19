use super::Wm;
use crate::close_watch::{CloseHintKind, CloseWatchAction, CloseWatchEvent, CloseWatchOutput};
use crate::coordinator::{Tile, Tracked};
use crate::effect::{Effect, Level, LogLine};
use crate::lifecycle::Lifecycle;
use crate::ports::Observe;
use crate::timer::TimerId;
use gary_wm_types::{Point, Rect, WindowId};

/// Width of the macOS standard top-left traffic-light close button region in points.
const CLOSE_ZONE_WIDTH: f64 = 84.0;

/// Height of the macOS standard top-left titlebar traffic-light region in points.
const CLOSE_ZONE_HEIGHT: f64 = 42.0;

fn hits_titlebar_close_zone(frame: Rect, at: Point) -> bool {
    !frame.is_empty()
        && at.x >= frame.min_x()
        && at.x <= frame.min_x() + CLOSE_ZONE_WIDTH
        && at.y >= frame.min_y()
        && at.y <= frame.min_y() + CLOSE_ZONE_HEIGHT
}

impl Wm {
    pub const fn close_watch(&self) -> &crate::close_watch::CloseWatch {
        &self.close_watch
    }

    fn can_arm_close_watch(&self) -> bool {
        matches!(self.lifecycle, Lifecycle::Running) && self.enablement.is_enabled() && !self.layout_paused()
    }

    fn close_watch_eligible(&self, id: WindowId) -> bool {
        self.coordinator
            .table
            .get(id)
            .is_some_and(|w| w.is_normal() && w.document && !self.is_excluded_native_space(w.space))
            && self.virtual_ws.is_window_visible(id)
            && !self.park_table.is_parked_or_settling(id)
    }

    fn close_watch_arm_window(&mut self, id: WindowId, os: &dyn Observe, fx: &mut Vec<Effect>) {
        if !self.close_watch_eligible(id) {
            return;
        }
        let Some(alpha) = os.window_alpha(id) else {
            return;
        };
        let out = self
            .close_watch
            .step(CloseWatchEvent::Arm { window: id, baseline: alpha, now: self.now }, &mut self.tokens);
        self.apply_close_watch_output(out, os, fx);
    }

    pub(crate) fn close_watch_hint(&mut self, kind: CloseHintKind, os: &dyn Observe, fx: &mut Vec<Effect>) {
        if !self.can_arm_close_watch() {
            return;
        }
        let focused = self
            .focus
            .pending(self.now, &self.coordinator)
            .or_else(|| os.focused_window())
            .or_else(|| self.focus.last_focused());
        match kind {
            CloseHintKind::Window => {
                if let Some(id) = focused {
                    self.close_watch_arm_window(id, os, fx);
                }
            }
            CloseHintKind::App => {
                let pid =
                    focused.and_then(|id| self.coordinator.table.get(id).map(|w| w.pid)).or_else(|| os.frontmost());
                let Some(pid) = pid else { return };
                let targets: Vec<WindowId> = self
                    .coordinator
                    .table
                    .iter()
                    .filter(|w| w.pid == pid && self.close_watch_eligible(w.id))
                    .map(|w| w.id)
                    .collect();
                for id in targets {
                    self.close_watch_arm_window(id, os, fx);
                }
            }
        }
    }

    pub(crate) fn close_watch_mouse_up(&mut self, at: Point, os: &dyn Observe, fx: &mut Vec<Effect>) {
        if !self.can_arm_close_watch() {
            return;
        }
        let focused = self
            .focus
            .pending(self.now, &self.coordinator)
            .or_else(|| os.focused_window())
            .or_else(|| self.focus.last_focused());
        if let Some(id) = focused
            && self.close_watch_eligible(id)
            && self.coordinator.table.get(id).is_some_and(|w| hits_titlebar_close_zone(w.frame, at))
        {
            self.close_watch_arm_window(id, os, fx);
            return;
        }
        let candidate = self
            .coordinator
            .table
            .iter()
            .find(|w| self.close_watch_eligible(w.id) && hits_titlebar_close_zone(w.frame, at))
            .map(|w| w.id);
        if let Some(id) = candidate {
            self.close_watch_arm_window(id, os, fx);
        }
    }

    pub(crate) fn close_watch_timer(&mut self, id: TimerId, os: &dyn Observe, fx: &mut Vec<Effect>) {
        let mut actions = Vec::new();
        self.close_watch.step_tick_into(
            id.token,
            self.now,
            &mut self.tokens,
            |wid| os.window_alpha(wid),
            fx,
            &mut actions,
        );
        if !actions.is_empty() {
            self.apply_close_watch_actions(actions, os, fx);
        }
    }

    pub(crate) fn close_watch_window_removed(&mut self, id: WindowId, fx: &mut Vec<Effect>) {
        let out = self.close_watch.step(CloseWatchEvent::WindowRemoved(id), &mut self.tokens);
        fx.extend(out.effects);
    }

    pub(crate) fn close_watch_reset(&mut self, os: &dyn Observe, fx: &mut Vec<Effect>) {
        let out = self.close_watch.step(CloseWatchEvent::Reset, &mut self.tokens);
        self.apply_close_watch_output(out, os, fx);
    }

    fn apply_close_watch_output(&mut self, out: CloseWatchOutput, os: &dyn Observe, fx: &mut Vec<Effect>) {
        fx.extend(out.effects);
        if !out.actions.is_empty() {
            self.apply_close_watch_actions(out.actions, os, fx);
        }
    }

    fn apply_close_watch_actions(&mut self, actions: Vec<CloseWatchAction>, os: &dyn Observe, fx: &mut Vec<Effect>) {
        for action in actions {
            match action {
                CloseWatchAction::HideBorder(wid) | CloseWatchAction::RestoreBorder(wid) => {
                    self.borders_mark_window(wid);
                }
                CloseWatchAction::EarlyClose(wid) => {
                    self.borders_mark_window(wid);
                    self.close_watch_early_close(wid, os, fx);
                }
                CloseWatchAction::AbortClose(wid) => {
                    self.borders_mark_window(wid);
                    if self.tiling().is_on()
                        && !self.layout_paused()
                        && let Some(w) = self.coordinator.table.get(wid).cloned()
                    {
                        self.coord_track_window(&w, os, fx);
                    }
                }
                CloseWatchAction::CloseTimedOut(wid) => {
                    self.borders_mark_window(wid);
                    if self.lifecycle.started() && !self.layout_paused() {
                        self.coord_reconcile_windows(Some(vec![wid]), os, fx);
                    }
                }
            }
        }
    }

    fn close_watch_early_close(&mut self, id: WindowId, os: &dyn Observe, fx: &mut Vec<Effect>) {
        let had_focus =
            self.focus.claimed(self.now).or(self.focus.last_focused()) == Some(id) || os.focused_window() == Some(id);
        let ws_opt = self.coordinator.workspace_of(id).or_else(|| self.virtual_ws.workspace_of(id));
        if self.drag.dragging() == Some(id) {
            self.drag_cancel(fx);
        }
        self.frames_stop_window_anim(id, fx);
        if let Some(Tracked::Tiling(Tile::Tiled { workspace, .. })) = self.coordinator.tracked.get(&id).cloned() {
            let taken = self.coord_take_over_tile(id, workspace, os, fx);
            if let Some(prev) = self.coordinator.tracked.get(&id).cloned() {
                prev.cancel_timers(id, fx);
                let tabs = prev.tab_eligibility();
                if !taken {
                    self.coordinator.edit(workspace, |ws| ws.remove(id));
                    self.coordinator.tracked.insert(id, Tracked::Tiling(Tile::Untiled { tabs }));
                }
            }
            self.coord_settle_tabs(id, os, fx);
            self.check_release_fallback(fx);
        }
        if !had_focus
            || !self.tiling().is_on()
            || self.layout_paused()
            || os.left_button_down()
            || self.drag.dragging().is_some()
        {
            return;
        }
        let Some(ws) = ws_opt.filter(|&w| self.virtual_ws.is_workspace_visible(w)) else {
            return;
        };
        let eligible = |wid: WindowId| {
            wid != id
                && !self.close_watch.is_closing(wid)
                && self.coordinator.table.get(wid).is_some_and(|w| {
                    w.is_normal()
                        && !w.minimized
                        && !self.is_excluded_native_space(w.space)
                        && os.app(w.pid).is_some_and(|a| !a.hidden && !a.terminated)
                })
        };
        let target = self
            .coordinator
            .workspace(ws)
            .and_then(|tree| tree.focused())
            .filter(|&wid| eligible(wid))
            .or_else(|| self.virtual_ws.windows_on(ws).into_iter().find(|&wid| eligible(wid)));
        if let Some(target) = target {
            fx.push(Effect::Log(LogLine::stamped(
                Level::Info,
                format!("focus: {id} fading out on workspace {ws}, focused {target}"),
            )));
            self.focus_id(target, os, fx);
        }
    }
}

#[cfg(test)]
#[cfg(feature = "sim")]
mod tests {
    use crate::close_watch::CloseHintKind;
    use crate::event::Event;
    use crate::ports::{BorderRequest, WindowServer};
    use crate::sim::{Driver, Op, WorldConfig};
    use gary_wm_config::WorkspaceNumber;
    use gary_wm_types::{Point, Rect};
    use std::time::Duration;

    fn settle_for(d: &mut Driver, ms: u64) {
        let until = d.world.now.saturating_add(Duration::from_millis(ms));
        while d.world.now < until && d.deliver() {
            assert_eq!(d.wm.check_invariants(), Ok(()));
        }
    }

    #[test]
    fn close_hint_fade_hides_border_and_retiles_sibling_before_window_destroy() {
        let mut d = Driver::new(WorldConfig::default());
        d.world.apply(Op::WriteConfig("workspaces = 2\n[borders]\nwidth = 3\n[animations]\nenabled = false\n".into()));
        d.world.apply(Op::GrantAccessibility);
        d.world.apply(Op::LaunchApp(Some("com.example.a".into())));
        d.world.apply(Op::OpenWindow(0, Rect::new(40.0, 60.0, 500.0, 400.0)));
        d.world.apply(Op::LaunchApp(Some("com.example.b".into())));
        d.world.apply(Op::OpenWindow(1, Rect::new(600.0, 60.0, 500.0, 400.0)));
        d.launch();
        settle_for(&mut d, 600);

        let wins = d.world.window_ids_sorted();
        let (w0, w1) = (wins[0], wins[1]);
        let ws1 = WorkspaceNumber::new(1).unwrap();
        assert_eq!(d.wm.coordinator().workspace_of(w0), Some(ws1));
        assert_eq!(d.wm.coordinator().workspace_of(w1), Some(ws1));
        let half_w = d.wm.coordinator().windows().get(w0).unwrap().frame.width();
        let w1_border = d.world.borders.iter().find(|(_, (w, _))| *w == w1).map(|(&h, _)| h).expect("w1 border");
        assert!(d.world.borders.get(&w1_border).and_then(|b| b.1).is_some(), "w1 border must start shown");

        // User presses Cmd+W on focused w1; macOS starts fading alpha while keeping w1 ordered in.
        d.world.border_requests.clear();
        d.input(Event::CloseHint(CloseHintKind::Window));
        assert!(!d.wm.close_watch().is_idle());

        // 16 ms later: alpha drops to 0.85 -> border must hide immediately, w1 still tiled.
        d.world.set_window_alpha(w1, 0.85);
        settle_for(&mut d, 20);
        assert!(
            d.world.border_requests.iter().any(|r| matches!(r, BorderRequest::Hide(h) if *h == w1_border)),
            "expected immediate Hide for fading window border, got {:?}",
            d.world.border_requests
        );
        assert!(d.wm.close_watch().is_border_suppressed(w1));
        assert!(!d.wm.close_watch().is_closing(w1));

        // Next tick: alpha drops monotonically to 0.50 -> early untile + sibling retile + focus repair!
        d.world.set_window_alpha(w1, 0.50);
        settle_for(&mut d, 40);
        assert!(d.wm.close_watch().is_closing(w1));
        assert_eq!(d.wm.coordinator().workspace_of(w1), None, "w1 must be untiled early");
        assert_eq!(WindowServer::focused_window(&d.world), Some(w0), "sibling w0 must receive focus early");
        let full_w = d.wm.coordinator().windows().get(w0).unwrap().frame.width();
        assert!(full_w > half_w + 200.0, "sibling w0 must expand before WindowDestroy ({half_w} -> {full_w})");

        // Stale MoveWindow on fading w1 must NOT re-tile w1 while Closing.
        d.world.apply(Op::MoveWindow(1, Rect::new(610.0, 60.0, 500.0, 400.0)));
        settle_for(&mut d, 40);
        assert_eq!(d.wm.coordinator().workspace_of(w1), None);

        // 200 ms later: macOS finally sends WindowClose/WindowDestroy for w1.
        d.world.apply(Op::CloseWindow(1));
        settle_for(&mut d, 100);
        assert!(d.wm.close_watch().is_idle());
        assert_eq!(d.wm.coordinator().windows().get(w1), None);
        assert_eq!(WindowServer::focused_window(&d.world), Some(w0));
        assert_eq!(d.wm.check_invariants(), Ok(()));
    }

    #[test]
    fn titlebar_close_click_and_aborted_fade_recover_cleanly() {
        let mut d = Driver::new(WorldConfig::default());
        d.world.apply(Op::WriteConfig("workspaces = 1\n[borders]\nwidth = 3\n[animations]\nenabled = false\n".into()));
        d.world.apply(Op::GrantAccessibility);
        d.world.apply(Op::LaunchApp(Some("com.example.a".into())));
        d.world.apply(Op::OpenWindow(0, Rect::new(40.0, 60.0, 500.0, 400.0)));
        d.world.apply(Op::LaunchApp(Some("com.example.b".into())));
        d.world.apply(Op::OpenWindow(1, Rect::new(600.0, 60.0, 500.0, 400.0)));
        d.launch();
        settle_for(&mut d, 600);

        let wins = d.world.window_ids_sorted();
        let w1 = wins[1];
        let w1_frame = d.wm.coordinator().windows().get(w1).unwrap().frame;
        let ws1 = WorkspaceNumber::new(1).unwrap();

        // Click in top-left close button region of w1.
        d.input(Event::LeftMouseUp { at: Point::new(w1_frame.min_x() + 18.0, w1_frame.min_y() + 18.0) });
        assert!(!d.wm.close_watch().is_idle());

        // Fade past threshold -> early untile.
        d.world.set_window_alpha(w1, 0.45);
        settle_for(&mut d, 40);
        assert!(d.wm.close_watch().is_closing(w1));
        assert_eq!(d.wm.coordinator().workspace_of(w1), None);

        // App aborts close and restores alpha to 1.0 -> AbortClose re-tiles w1 and restores border.
        d.world.set_window_alpha(w1, 1.0);
        settle_for(&mut d, 100);
        assert!(d.wm.close_watch().is_idle());
        assert_eq!(d.wm.coordinator().workspace_of(w1), Some(ws1));
        assert_eq!(d.wm.check_invariants(), Ok(()));
    }

    #[test]
    fn app_quit_hint_watches_all_visible_windows_of_quitting_app() {
        let mut d = Driver::new(WorldConfig::default());
        d.world.apply(Op::WriteConfig("workspaces = 1\n[borders]\nwidth = 3\n[animations]\nenabled = false\n".into()));
        d.world.apply(Op::GrantAccessibility);
        d.world.apply(Op::LaunchApp(Some("com.example.other".into())));
        d.world.apply(Op::OpenWindow(0, Rect::new(40.0, 60.0, 400.0, 400.0)));
        d.world.apply(Op::LaunchApp(Some("com.example.quitter".into())));
        d.world.apply(Op::OpenWindow(1, Rect::new(500.0, 60.0, 400.0, 400.0)));
        d.world.apply(Op::OpenWindow(1, Rect::new(920.0, 60.0, 400.0, 400.0)));
        d.launch();
        settle_for(&mut d, 600);

        let wins = d.world.window_ids_sorted();
        let (w_other, w_q1, w_q2) = (wins[0], wins[1], wins[2]);
        let ws1 = WorkspaceNumber::new(1).unwrap();

        // Cmd+Q arms both windows of com.example.quitter.
        d.input(Event::CloseHint(CloseHintKind::App));
        d.world.set_window_alpha(w_q1, 0.40);
        d.world.set_window_alpha(w_q2, 0.40);
        settle_for(&mut d, 50);

        assert!(d.wm.close_watch().is_closing(w_q1));
        assert!(d.wm.close_watch().is_closing(w_q2));
        assert_eq!(d.wm.coordinator().workspace_of(w_q1), None);
        assert_eq!(d.wm.coordinator().workspace_of(w_q2), None);
        assert_eq!(d.wm.coordinator().workspace_of(w_other), Some(ws1));
        assert_eq!(WindowServer::focused_window(&d.world), Some(w_other));
        assert_eq!(d.wm.check_invariants(), Ok(()));
    }
}
