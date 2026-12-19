use crate::coordinator::{TabEligibility, Tile, Tracked};
use crate::displays::{FocusLookup, front_window};
use crate::effect::{Effect, Reply};
use crate::model::DisplayInfo;
use crate::ports::{Observe, RequestId};
use crate::root::Wm;
use gary_wm_commands::{DisplayTarget, Follow, Format, WindowVariable, WorkspaceTarget};
use gary_wm_config::WorkspaceNumber;
use gary_wm_layout::Workspace;
use gary_wm_types::{Rect, WindowId, swift};
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq)]
pub struct TitleQuery {
    pub(crate) format: Format<WindowVariable>,
    pub(crate) rows: Vec<BTreeMap<WindowVariable, String>>,
    pub(crate) pending: BTreeMap<RequestId, usize>,
}
impl TitleQuery {
    pub fn owns_request(&self, id: RequestId) -> bool {
        self.pending.contains_key(&id)
    }
    pub(crate) fn check_invariants(&self) -> bool {
        !self.pending.is_empty() && self.pending.values().all(|&r| r < self.rows.len())
    }
}
impl Wm {
    pub(crate) fn focused_display(&self, os: &dyn Observe) -> Option<DisplayInfo> {
        let pending = self.focus.pending(self.now, &self.coordinator);
        self.displays.focused_display(os, &self.virtual_ws, FocusLookup::Front { pending }).cloned()
    }
    pub(super) fn effective_focused(&self, os: &dyn Observe) -> Option<WindowId> {
        self.lifecycle
            .started()
            .then(|| self.focus.pending(self.now, &self.coordinator).or_else(|| os.focused_window()))
            .flatten()
    }
    pub(super) fn focused_window_id(&self, os: &dyn Observe) -> Option<WindowId> {
        self.effective_focused(os).or_else(|| front_window(os))
    }
    pub(super) fn resolve_workspace(
        &mut self,
        target: WorkspaceTarget,
        relative: Option<WorkspaceNumber>,
        os: &dyn Observe,
        fx: &mut Vec<Effect>,
    ) -> Result<WorkspaceNumber, String> {
        let forward = match target {
            WorkspaceTarget::Number(n) => {
                self.ensure_displays(os, fx);
                let count = self.config.workspaces.get();
                return u64::try_from(n.get())
                    .ok()
                    .filter(|&n| n <= count)
                    .and_then(WorkspaceNumber::new)
                    .ok_or_else(|| format!("no workspace {n}, there are {count}"));
            }
            WorkspaceTarget::Next => true,
            WorkspaceTarget::Prev => false,
        };
        if !self.sleep_wake.is_layout_suspended() {
            self.reconcile_displays(os, fx);
        }
        let refused = || "not on a numbered workspace".to_owned();
        let display = relative
            .and_then(|ws| self.workspace_display(ws).cloned())
            .or_else(|| self.focused_display(os))
            .ok_or_else(refused)?;
        if let Some(err) = self.display_suspension_error(&display.uuid) {
            return Err(err.to_string());
        }
        if let Some(rel) = relative {
            let assigned = self.virtual_ws.workspaces_on(&display.uuid);
            let pos = assigned.iter().position(|&ws| ws == rel).ok_or_else(refused)?;
            let next = if forward {
                pos.checked_add(1).and_then(|i| assigned.get(i).copied())
            } else {
                pos.checked_sub(1).and_then(|i| assigned.get(i).copied())
            };
            return next
                .ok_or_else(|| format!("no {} workspace on this display", if forward { "next" } else { "previous" }));
        }
        self.virtual_ws
            .step_on_display(&display.uuid, forward)
            .ok_or_else(|| format!("no {} workspace on this display", if forward { "next" } else { "previous" }))
    }
    pub(super) fn switch_workspace(
        &mut self,
        target: WorkspaceTarget,
        os: &dyn Observe,
        fx: &mut Vec<Effect>,
    ) -> Reply {
        match self.resolve_workspace(target, None, os, fx) {
            Ok(n) => self.show_workspace(n, None, os, fx),
            Err(text) => Reply::Error(text),
        }
    }
    pub(super) fn back_and_forth_workspace(&mut self, os: &dyn Observe, fx: &mut Vec<Effect>) -> Reply {
        self.ensure_displays(os, fx);
        let Some((_, prev)) = self.virtual_ws.last_focused_workspace() else {
            return Reply::Error("no previous workspace".into());
        };
        self.show_workspace(prev, None, os, fx)
    }
    pub(crate) fn show_workspace(
        &mut self,
        n: WorkspaceNumber,
        focus_window: Option<WindowId>,
        os: &dyn Observe,
        fx: &mut Vec<Effect>,
    ) -> Reply {
        self.show_workspace_inner(n, focus_window, true, os, fx)
    }
    pub(crate) fn show_workspace_inner(
        &mut self,
        n: WorkspaceNumber,
        focus_window: Option<WindowId>,
        abort_swipe: bool,
        os: &dyn Observe,
        fx: &mut Vec<Effect>,
    ) -> Reply {
        if abort_swipe {
            self.swipe_transition_abort(fx);
        }
        if self.sleep_wake.is_layout_suspended() {
            return Reply::Error("layout is suspended".into());
        }
        self.ensure_displays(os, fx);
        if self.coordinator.overview_active() {
            return Reply::Error("Mission Control is open".into());
        }
        let Some(display) = self.workspace_display(n).cloned() else {
            return Reply::Error(format!("no workspace {n}, there are {}", self.config.workspaces.get()));
        };
        let elsewhere = self.focused_display(os).map(|d| d.uuid) != Some(display.uuid.clone());
        let already_active = self.active_workspace_on(&display.uuid) == Some(n);
        if already_active && !elsewhere && focus_window.is_none() {
            drop(self.virtual_ws.switch(n));
            return Reply::Ok(format!("already on workspace {n}"));
        }
        let outcome = match self.virtual_ws.switch(n) {
            Ok(outcome) => outcome,
            Err(err) => return Reply::Error(err.to_string()),
        };
        let switched = outcome.from != Some(outcome.to);
        if switched {
            if self.drag.dragging().is_some_and(|w| !self.virtual_ws.is_window_visible(w)) {
                self.drag_cancel(fx);
            }
            if let Some(from) = outcome.from {
                self.frames_forget_workspace(from, fx);
            }
            self.hooks_workspace_changing(&outcome.display, outcome.from, outcome.to, os, fx);
            self.follow_own_switch_on(Some(outcome.display.clone()), fx);
            self.borders_workspaces_changed(fx);
            self.show_workspace_windows(outcome.to, &outcome.show, &display, os, fx);
            self.park_workspace_windows(&outcome.park, &display, os, fx);
            self.recovery_mark_dirty(fx);
            self.hooks_workspace_changed(&outcome.display, outcome.from, outcome.to, os, fx);
            self.ui_refresh(os, fx);
        }
        if let Some(w) = focus_window {
            if self.lifecycle.started() {
                self.focus_id(w, os, fx);
            }
        } else {
            let target_win = self.lifecycle.started().then(|| self.workspace_focus_target(outcome.to)).flatten();
            let _ = self.cmd_focus_display(&display, target_win, os, fx);
        }
        Reply::Ok(format!("workspace {n}"))
    }
    fn workspace_focus_target(&self, ws: WorkspaceNumber) -> Option<WindowId> {
        let eligible = |id: WindowId| {
            self.coordinator.windows().get(id).is_some_and(|w| w.is_normal() && !self.is_excluded_native_space(w.space))
        };
        self.coordinator
            .workspace(ws)
            .and_then(Workspace::focused)
            .filter(|&id| eligible(id))
            .or_else(|| self.virtual_ws.windows_on(ws).into_iter().find(|&id| eligible(id)))
    }
    pub(super) fn move_window_to_workspace(
        &mut self,
        target: WorkspaceTarget,
        follow: Follow,
        window: Option<WindowId>,
        os: &dyn Observe,
        fx: &mut Vec<Effect>,
    ) -> Reply {
        let n = match self.resolve_workspace(target, None, os, fx) {
            Ok(n) => n,
            Err(t) => return Reply::Error(t),
        };
        self.relocate_window(window, n, format!("workspace {n}"), Ok(n), follow, os, fx)
    }
    pub(super) fn move_window_to_display(
        &mut self,
        target: DisplayTarget,
        follow: Follow,
        window: Option<WindowId>,
        os: &dyn Observe,
        fx: &mut Vec<Effect>,
    ) -> Reply {
        if !self.sleep_wake.is_layout_suspended() {
            self.reconcile_displays(os, fx);
        }
        let (Some(window), Some(from)) =
            (window, window.and_then(|w| self.displays.display_of_window(os, &self.virtual_ws, w).cloned()))
        else {
            return Reply::Error("no focused window".into());
        };
        let ds = self.displays.displays();
        let Some(at) = ds.iter().position(|d| d.uuid == from.uuid).filter(|_| ds.len() > 1) else {
            return Reply::Error("no other display".into());
        };
        let n = if target == DisplayTarget::Next { (at + 1) % ds.len() } else { (at + ds.len() - 1) % ds.len() };
        let Some(to_disp) = ds.get(n).cloned() else { return Reply::Error("move failed".into()) };
        if let Some(err) = self.display_suspension_error(&to_disp.uuid) {
            return Reply::Error(err.to_string());
        }
        let Some(to_ws) = self.virtual_ws.display_state(&to_disp.uuid).and_then(|s| s.active()) else {
            return Reply::Error(format!("display {} has no workspace", n + 1));
        };
        self.relocate_window(Some(window), to_ws, format!("display {}", n + 1), Err(n + 1), follow, os, fx)
    }
    #[expect(clippy::too_many_arguments, reason = "relocation parameters")]
    fn relocate_window(
        &mut self,
        window: Option<WindowId>,
        to_ws: WorkspaceNumber,
        destination: String,
        dest_tag: Result<WorkspaceNumber, usize>,
        follow: Follow,
        os: &dyn Observe,
        fx: &mut Vec<Effect>,
    ) -> Reply {
        if self.sleep_wake.is_layout_suspended() {
            return Reply::Error("layout is suspended".into());
        }
        if self.coordinator.overview_active() {
            return Reply::Error("Mission Control is open".into());
        }
        let Some(window) = window else { return Reply::Error("no focused window".into()) };
        if !self.lifecycle.started() || !self.coordinator.windows().contains(window) {
            return Reply::Error(format!("window {window} is not managed"));
        }
        let Some(to_display) = self.workspace_display(to_ws).cloned() else {
            return Reply::Error(format!("no workspace {to_ws}, there are {}", self.config.workspaces.get()));
        };
        if let Some(err) = self.display_suspension_error(&to_display.uuid) {
            return Reply::Error(err.to_string());
        }
        let from_ws = self.virtual_ws.workspace_of(window);
        if from_ws == Some(to_ws) {
            return match follow {
                Follow::Follow => {
                    let shown = self.show_workspace(to_ws, Some(window), os, fx);
                    if !shown.is_ok() {
                        return shown;
                    }
                    self.after_move(window, dest_tag, follow, os, fx)
                }
                Follow::Stay => Reply::Ok(format!("window {window} is already on {destination}")),
            };
        }
        let refocus_from =
            (follow == Follow::Stay && self.effective_focused(os) == Some(window)).then_some(from_ws).flatten();
        let from_display = from_ws.and_then(|w| self.workspace_display(w).cloned());
        if self.tiling().is_on()
            && let Some(pre) = self.capture_pre_park_frame(window)
        {
            self.pre_park_frames.insert(window, pre);
        }
        let outcome = match self.virtual_ws.move_window(window, to_ws) {
            Ok(o) => o,
            Err(e) => return Reply::Error(e.to_string()),
        };
        let is_floating = self.coordinator.is_floating(window) != Some(false);
        self.frames_stop_window_anim(window, fx);
        if !is_floating {
            if self.drag.dragging() == Some(window) {
                self.drag_cancel(fx);
            }
            let tabs = if let Some(prev) = self.coordinator.tracked.get(&window).cloned() {
                prev.cancel_timers(window, fx);
                if let Tracked::Tiling(Tile::Tiled { workspace: old_ws, .. }) = prev
                    && !self.coord_take_over_tile(window, old_ws, os, fx)
                {
                    self.coordinator.edit(old_ws, |ws| ws.remove(window));
                }
                prev.tab_eligibility()
            } else {
                TabEligibility::Eligible
            };
            self.place_tiled_in_workspace(window, to_ws, None, tabs, outcome.now_visible, os, fx);
            self.coord_settle_tabs(window, os, fx);
            self.check_release_fallback(fx);
        }
        let tiled_at_dest = self.coordinator.workspace_of(window) == Some(to_ws);
        if !tiled_at_dest
            && self.tiling().is_on()
            && let Some(from_disp) = &from_display
            && from_disp.uuid != to_display.uuid
        {
            let base = self
                .pre_park_frames
                .get(&window)
                .copied()
                .or_else(|| self.coordinator.windows().get(window).map(|w| w.frame))
                .unwrap_or(Rect::ZERO);
            if !base.is_null() {
                let shifted = Rect::new(
                    to_display.frame.min_x() + swift::max(0.0, base.min_x() - from_disp.frame.min_x()),
                    to_display.frame.min_y() + swift::max(0.0, base.min_y() - from_disp.frame.min_y()),
                    base.width(),
                    base.height(),
                );
                self.pre_park_frames.insert(window, shifted);
            }
        }
        if follow == Follow::Follow && !outcome.now_visible {
            let _ = self.show_workspace(to_ws, Some(window), os, fx);
        } else if outcome.now_visible {
            if tiled_at_dest {
                self.flush_workspace(to_ws, os, fx);
            } else if let Some(target) = self.pre_park_frames.remove(&window) {
                let target = crate::coordinator::clamp_into_display(target, &to_display);
                let needs_unpark = self.park_table.is_parked_or_settling(window)
                    || self.park_table.is_restore_stalled(window)
                    || matches!(self.park_table.state(window), Some(crate::parking::ParkState::Restoring { .. }));
                if needs_unpark {
                    if let Some(target) = self.begin_unpark(window, target, fx) {
                        self.submit_park_jobs(vec![(window, target)], os, fx);
                    }
                } else if from_display.as_ref().is_some_and(|f| f.uuid != to_display.uuid) {
                    self.submit_park_jobs(vec![(window, target)], os, fx);
                }
            }
        } else {
            let park_display = from_display
                .as_ref()
                .and_then(|d| self.displays.display(&d.uuid).filter(|d| !self.display_suspended(&d.uuid)).cloned())
                .unwrap_or(to_display);
            self.park_workspace_windows(&[window], &park_display, os, fx);
        }
        self.recovery_mark_dirty(fx);
        self.borders_mark_window(window);
        if let Some(from) = refocus_from {
            if let Some(succ) = self.workspace_focus_target(from).filter(|&s| s != window) {
                self.focus_id(succ, os, fx);
            } else if let Some(from_disp) = &from_display {
                self.focus_desktop(from_disp, os, fx);
            }
        }
        self.after_move(window, dest_tag, follow, os, fx)
    }
    fn after_move(
        &mut self,
        win: WindowId,
        dest: Result<WorkspaceNumber, usize>,
        follow: Follow,
        os: &dyn Observe,
        fx: &mut Vec<Effect>,
    ) -> Reply {
        match dest {
            Ok(n) => {
                if follow == Follow::Follow && self.virtual_ws.is_workspace_visible(n) && self.lifecycle.started() {
                    self.focus_id(win, os, fx);
                }
                Reply::Ok(format!("moved window {win} to workspace {n}"))
            }
            Err(ord) => {
                if follow == Follow::Follow && self.lifecycle.started() {
                    self.focus_id(win, os, fx);
                }
                Reply::Ok(format!("moved window {win} to display {ord}"))
            }
        }
    }
}

#[cfg(test)]
#[cfg(feature = "sim")]
mod tests {
    use crate::sim::{Driver, Op, WorldConfig};
    use gary_wm_types::Rect;
    use std::time::Duration;

    fn settle_for(d: &mut Driver, ms: u64) {
        let until = d.world.now.saturating_add(Duration::from_millis(ms));
        while d.world.now < until && d.deliver() {
            assert_eq!(d.wm.check_invariants(), Ok(()));
        }
    }

    #[test]
    fn relocate_while_disabled_does_not_leak_pre_park_frames_and_suspended_source_falls_back() {
        let mut d = Driver::new(WorldConfig::default());
        d.world.apply(Op::WriteConfig("workspaces = 2\n[animations]\nenabled = false\n".into()));
        d.world.apply(Op::GrantAccessibility);
        d.world.apply(Op::LaunchApp(Some("com.example.a".into())));
        d.world.apply(Op::OpenWindow(0, Rect::new(100.0, 100.0, 500.0, 400.0)));
        d.launch();
        settle_for(&mut d, 600);
        let wid = d.world.window_ids_sorted()[0];

        d.command("enable off");
        settle_for(&mut d, 400);
        let mv_off = d.command(&format!("move-window-to-workspace 2 --window-id {wid}"));
        assert!(d.reply(mv_off).is_some_and(crate::effect::Reply::is_ok), "{:?}", d.reply(mv_off));
        settle_for(&mut d, 200);
        assert!(!d.wm.pre_park_frames.contains_key(&wid));

        let mut d2 = Driver::new(WorldConfig {
            displays: vec![Rect::new(0.0, 0.0, 1512.0, 982.0), Rect::new(1512.0, 0.0, 1920.0, 1080.0)],
            ..WorldConfig::default()
        });
        d2.world.apply(Op::WriteConfig(
            "workspaces = 4\n[animations]\nenabled = false\n[workspace-to-display]\n3 = 'secondary'\n4 = 'secondary'\n"
                .into(),
        ));
        d2.world.apply(Op::GrantAccessibility);
        d2.world.apply(Op::LaunchApp(Some("com.example.one".into())));
        d2.world.apply(Op::OpenWindow(0, Rect::new(100.0, 100.0, 500.0, 400.0)));
        d2.world.apply(Op::OpenWindow(0, Rect::new(200.0, 200.0, 500.0, 400.0)));
        d2.launch();
        settle_for(&mut d2, 600);
        let wins = d2.world.window_ids_sorted();
        let mover = wins[1];
        d2.world.apply(Op::Fullscreen(0, true));
        settle_for(&mut d2, 400);
        let mv = d2.command(&format!("move-window-to-workspace 4 --window-id {mover}"));
        assert!(d2.reply(mv).is_some_and(crate::effect::Reply::is_ok), "{:?}", d2.reply(mv));
        settle_for(&mut d2, 400);
        assert!(
            d2.wm.park_table.is_parked_or_settling(mover),
            "moving window from suspended display to hidden workspace on active display must park it"
        );
        assert_eq!(d2.wm.check_invariants(), Ok(()));
    }
}
