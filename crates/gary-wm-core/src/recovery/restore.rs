use super::{
    Entry, JournalDate, Mode, PAUSE_ANSWER_TIMEOUT, Phase, QUIT_ANSWER_TIMEOUT, Restore, Run, intersects, position,
    win_id,
};
use crate::coordinator::FlushMode;
use crate::displays::main_or_first_display;
use crate::effect::{Effect, Level, arm_timer};
use crate::frames::PassKind;
use crate::lifecycle::Lifecycle;
use crate::modal_rescue::{ModalRescueEvent, is_offscreen_on_all_displays};
use crate::model::DisplayInfo;
use crate::parking::{self, ParkEvent, RESTORE_CONFIRM_TOLERANCE};
use crate::ports::{ListScope, Observe, RequestId};
use crate::root::{ReplyTo, Wm, log};
use crate::timer::TimerKind;
use gary_wm_frames::{FrameResult, RestoreProblem, WindowPosition};
use gary_wm_layout::Layout;
use gary_wm_types::{Pid, Rect, WindowId};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

impl Wm {
    pub(super) fn rescue_stranded_parked_windows(&mut self, os: &dyn Observe, fx: &mut Vec<Effect>) {
        let live_ids: Vec<WindowId> = self.coordinator.windows().iter().map(|w| w.id).collect();
        self.rescue_stranded_windows(&live_ids, os, fx);
    }
    pub(crate) fn rescue_stranded_windows(&mut self, ids: &[WindowId], os: &dyn Observe, fx: &mut Vec<Effect>) {
        if !self.tiling().is_on() || self.layout_paused() {
            return;
        }
        let displays = self.displays.displays().to_vec();
        if displays.is_empty() {
            return;
        }
        let fallback = main_or_first_display(&displays).cloned();
        let mut rescue_jobs = Vec::new();
        let mut journal_dirty = false;
        for &wid in ids {
            let Some(w) = self.coordinator.windows().get(wid) else { continue };
            let (w_space, w_frame) = (w.space, w.frame);
            if !w.is_normal()
                || self.is_excluded_native_space(w_space)
                || self.is_sticky_or_pip(w, os)
                || self.park_table.state(wid).is_some()
            {
                continue;
            }
            if self.virtual_ws.workspace_of(wid).is_some_and(|ws| !self.virtual_ws.is_workspace_visible(ws)) {
                continue;
            }
            if !is_stranded_frame(w_frame, &displays) {
                continue;
            }
            let disp = self
                .virtual_ws
                .workspace_of(wid)
                .and_then(|ws| self.workspace_display(ws).cloned())
                .or_else(|| fallback.clone());
            if disp.as_ref().is_some_and(|d| self.display_suspended(&d.uuid)) {
                continue;
            }
            if let Some(ws) = self.coordinator.workspace_of(wid)
                && self.virtual_ws.is_workspace_visible(ws)
            {
                let rescued_frame =
                    self.coordinator.workspace(ws).and_then(|tree| tree.layout().frames.get(&wid).copied()).or_else(
                        || disp.as_ref().map(|d| crate::coordinator::clamp_to_display(w_frame, d.visible_area)),
                    );
                if let Some(rescued) = rescued_frame
                    && let Some(entry) = self.recovery.entries.get_mut(&wid)
                    && is_stranded_frame(entry.frame, &displays)
                {
                    entry.frame = rescued;
                    journal_dirty = true;
                }
                self.coordinator.mark_flush(ws, FlushMode::Snap);
                fx.push(log(Level::Info, format!("recovery: auto-rescued stranded tiled window {wid}")));
                continue;
            }
            let Some(disp) = disp else {
                continue;
            };
            let target = self
                .recovery
                .entries
                .get(&wid)
                .map(|e| e.frame)
                .filter(|&f| {
                    !f.is_null() && displays.iter().any(|d| intersects(d.frame, f)) && !is_stranded_frame(f, &displays)
                })
                .unwrap_or_else(|| crate::coordinator::clamp_to_display(w_frame, disp.visible_area));
            if let Some(entry) = self.recovery.entries.get_mut(&wid)
                && is_stranded_frame(entry.frame, &displays)
            {
                entry.frame = target;
                journal_dirty = true;
            }
            rescue_jobs.push((wid, target));
            fx.push(log(Level::Info, format!("recovery: auto-rescued stranded off-screen window {wid}")));
        }
        if journal_dirty {
            self.recovery_mark_dirty(fx);
        }
        if !rescue_jobs.is_empty() {
            self.submit_park_jobs(rescue_jobs, os, fx);
        }
    }
    pub(crate) fn recovery_restore(&mut self, os: &dyn Observe, fx: &mut Vec<Effect>) {
        self.recovery_restore_with_reply(None, os, fx);
    }
    pub(crate) fn recovery_restore_with_reply(
        &mut self,
        reply_to: Option<ReplyTo>,
        os: &dyn Observe,
        fx: &mut Vec<Effect>,
    ) {
        if !matches!(self.recovery.restore, Restore::Idle | Restore::AwaitingJournal) {
            return;
        }
        match self.recovery.phase {
            Phase::Unstarted(_) => self.recovery.phase = Phase::Unstarted(Mode::Paused),
            Phase::Started(_) => self.recovery.phase = Phase::Started(Mode::Paused),
            Phase::Loading { read, mode } | Phase::LoadingForRestore { read, mode } => {
                self.recovery.phase = Phase::LoadingForRestore { read, mode };
                self.recovery.restore = Restore::AwaitingJournal;
                self.enter_restore_blocker(reply_to);
                return;
            }
        }
        self.enter_restore_blocker(reply_to);
        let has_parked = self.park_table.active_placements().next().is_some()
            || self.park_table.restoring_windows().next().is_some()
            || self.park_table.stalled_restores().next().is_some();
        if !matches!(self.recovery.phase, Phase::Started(_)) || (self.recovery.entries.is_empty() && !has_parked) {
            let actions = self.park_table.step(self.now, ParkEvent::ClearRestoring);
            Self::park_cancel_emitted_timers(&actions, fx);
            self.recovery.restore = Restore::Finished("nothing to restore".into());
            return;
        }
        let (displays, windows, mut problems) =
            (os.displays().unwrap_or_default(), self.coordinator.windows(), BTreeMap::new());
        let mut live: Vec<Entry> = self
            .recovery
            .entries
            .iter()
            .filter_map(|(&id, e)| {
                let err = if !windows.get(id).is_some_and(|w| win_id(w) == e.identity()) {
                    Some(RestoreProblem::Closed)
                } else {
                    let now = position(os, id);
                    if now == WindowPosition::new(e.frame) {
                        return None;
                    } else if self.recovery.failed.moved_by_hand(id, now) {
                        Some(RestoreProblem::MovedByHand)
                    } else if !displays.iter().any(|d| intersects(d.frame, e.frame)) {
                        Some(RestoreProblem::DisplayGone)
                    } else {
                        None
                    }
                };
                if let Some(p) = err {
                    problems.insert(id, p);
                    None
                } else {
                    Some(e.clone())
                }
            })
            .collect();
        let covered: BTreeSet<WindowId> = live.iter().filter_map(Entry::window).collect();
        let fallback_display = main_or_first_display(&displays);
        let mut extra_unjournaled = 0usize;
        let unpark_candidates: Vec<(WindowId, Option<Rect>)> = self
            .park_table
            .tracked_windows()
            .filter_map(|id| match self.park_table.state(id) {
                Some(crate::parking::ParkState::Settling { .. } | crate::parking::ParkState::Parked { .. }) => {
                    Some((id, None))
                }
                Some(
                    crate::parking::ParkState::Restoring { target, .. }
                    | crate::parking::ParkState::RestoreStalled { target },
                ) => Some((id, (!target.is_null()).then_some(*target))),
                Some(crate::parking::ParkState::Exempt) | None => None,
            })
            .collect();
        for (id, pending_target) in unpark_candidates {
            if covered.contains(&id) {
                continue;
            }
            let Some(w) = windows.get(id) else { continue };
            let Some(disp) = fallback_display else { continue };
            let base = self
                .pre_park_frames
                .get(&id)
                .copied()
                .filter(|f| !f.is_null())
                .or(pending_target)
                .or_else(|| self.recovery.entries.get(&id).map(|e| e.frame).filter(|f| !f.is_null()))
                .unwrap_or(w.frame);
            let target = if !base.is_null() && displays.iter().any(|d| intersects(d.frame, base)) {
                base
            } else {
                crate::coordinator::clamp_to_display(base, disp.visible_area)
            };
            if !self.recovery.entries.contains_key(&id) {
                extra_unjournaled += 1;
            }
            live.push(Entry {
                id: w.id.get(),
                pid: w.pid.get(),
                bundle_id: w.bundle_id.as_deref().map(str::to_owned),
                first_seen: JournalDate::from_wall(w.first_seen_wall),
                frame: target,
                workspace: self.virtual_ws.workspace_of(id),
            });
        }
        for e in &live {
            if let Some(id) = e.window()
                && (self.park_table.is_parked_or_settling(id)
                    || self.park_table.is_restore_stalled(id)
                    || matches!(self.park_table.state(id), Some(crate::parking::ParkState::Restoring { .. })))
            {
                let actions =
                    self.park_table.step(self.now, ParkEvent::UnparkRequested { window: id, target: e.frame });
                Self::park_cancel_emitted_timers(&actions, fx);
                drop(self.modal_rescue.step(self.now, ModalRescueEvent::NoteRestored(id)));
            }
        }
        self.cancel_all_park_restore_retries(fx);
        self.pre_park_frames.clear();
        let timeout = if matches!(self.lifecycle, Lifecycle::Quitting(_) | Lifecycle::Gone) {
            QUIT_ANSWER_TIMEOUT
        } else {
            PAUSE_ANSWER_TIMEOUT
        };
        let run = Run {
            total: self.recovery.entries.len() + extra_unjournaled,
            live,
            problems,
            results: BTreeMap::new(),
            timeout,
        };
        if let Some(pass) = self.restore_write(&run.live, os, fx) {
            let deadline = arm_timer(&mut self.tokens, fx, TimerKind::RestorePoll, timeout);
            self.recovery.restore = Restore::Writing { run, pass, deadline };
        } else {
            self.restore_finish(run, os, fx);
        }
    }
    pub(crate) fn recovery_restored(
        &mut self,
        id: RequestId,
        results: Vec<FrameResult>,
        last: bool,
        os: &dyn Observe,
        fx: &mut Vec<Effect>,
    ) {
        let Restore::Writing { run, pass, .. } = &mut self.recovery.restore else { return };
        if *pass != id {
            return;
        }
        for r in results {
            run.results.insert(r.job.id, r);
        }
        if last {
            self.restore_after_write(os, fx);
        }
    }
    pub(super) fn restore_after_write(&mut self, os: &dyn Observe, fx: &mut Vec<Effect>) {
        let Restore::Writing { run, .. } = std::mem::take(&mut self.recovery.restore) else { return };
        self.restore_finish(run, os, fx);
    }
    fn restore_finish(&mut self, mut run: Run, os: &dyn Observe, fx: &mut Vec<Effect>) {
        let all_frames: BTreeMap<WindowId, Rect> =
            os.window_list(ListScope::All).unwrap_or_default().into_iter().map(|w| (w.id, w.frame)).collect();
        for e in &run.live {
            let Some(id) = e.window() else { continue };
            let confirmed_by_ws = all_frames
                .get(&id)
                .is_some_and(|&f| !f.is_null() && !e.frame.is_null() && f.is_close(e.frame, RESTORE_CONFIRM_TOLERANCE));
            if run.results.get(&id).is_some_and(FrameResult::matched)
                || confirmed_by_ws
                || run.problems.contains_key(&id)
            {
                if let Some(&f) = all_frames.get(&id)
                    && self.park_table.state(id).is_some()
                {
                    self.park_observed_frame(id, f, os, fx);
                }
                continue;
            }
            let p = match run.results.get(&id) {
                None => RestoreProblem::NoAnswer { seconds: i64::try_from(run.timeout.as_secs()).unwrap_or(i64::MAX) },
                Some(r) => match r.got {
                    Some(got) => RestoreProblem::WrongFrame { got, wanted: e.frame },
                    None => RestoreProblem::Unreadable { wanted: e.frame },
                },
            };
            run.problems.insert(id, p);
        }
        let retry: BTreeSet<_> = run.problems.iter().filter(|(_, p)| p.retries()).map(|(&id, _)| id).collect();
        for (id, p) in &run.problems {
            let tail = if retry.contains(id) { ", kept to try again" } else { "" };
            fx.push(log(Level::Warning, format!("recovery: window {id}: {p}{tail}")));
        }
        let summary = format!(
            "restored {} of {} windows{}",
            run.total.saturating_sub(run.problems.len()),
            run.total,
            if run.problems.is_empty() { "" } else { ", see the log for the rest" }
        );
        self.recovery.drop_entries(|id, _| retry.contains(id));
        self.recovery.failed.keep(&retry);
        for &id in &retry {
            self.recovery.failed.remember(id, position(os, id));
        }
        let actions = self.park_table.step(self.now, ParkEvent::ClearRestoring);
        Self::park_cancel_emitted_timers(&actions, fx);
        self.recovery_save(os, fx);
        fx.push(log(Level::Info, format!("recovery: {summary}")));
        self.recovery.restore = Restore::Finished(summary);
    }
    fn restore_write(&mut self, entries: &[Entry], os: &dyn Observe, fx: &mut Vec<Effect>) -> Option<RequestId> {
        if entries.is_empty() {
            return None;
        }
        let mut stack = BTreeMap::new();
        for (i, w) in os.window_list(ListScope::OnScreen).unwrap_or_default().iter().enumerate() {
            stack.entry(w.id).or_insert(i);
        }
        let mut order: Vec<_> = entries.iter().filter_map(Entry::window).collect();
        order.sort_by_key(|id| stack.get(id).copied().unwrap_or(usize::MAX));
        let (mut lf, mut pids) = (BTreeMap::new(), BTreeMap::new());
        for e in entries {
            let Some(id) = e.window() else { continue };
            lf.insert(id, e.frame);
            if let Some(pid) = Pid::new(e.pid) {
                pids.insert(id, pid);
            }
        }
        self.frames_submit(PassKind::Restore, Arc::new(Layout::new(lf, order)), pids, None, fx)
    }
}

fn is_stranded_frame(frame: Rect, displays: &[DisplayInfo]) -> bool {
    is_offscreen_on_all_displays(frame, displays)
        || displays.iter().any(|d| parking::is_parked_at(frame, &parking::plan_park(frame.size, d, displays), d))
}

#[cfg(test)]
#[cfg(feature = "sim")]
mod tests {
    use crate::parking::ParkState;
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
    fn disable_while_restoring_with_empty_journal_clears_park_restoring_state() {
        let mut d = Driver::new(WorldConfig::default());
        d.world.apply(Op::WriteConfig("workspaces = 2\n[animations]\nenabled = false\n".into()));
        d.world.apply(Op::GrantAccessibility);
        d.world.apply(Op::LaunchApp(Some("com.example.a".into())));
        d.world.apply(Op::OpenWindow(0, Rect::new(100.0, 100.0, 600.0, 400.0)));
        d.launch();
        settle_for(&mut d, 600);
        let wid = d.world.window_ids_sorted()[0];

        d.command("workspace 2");
        settle_for(&mut d, 300);
        assert!(d.wm.park_table.is_parked_or_settling(wid));

        let mut fx = Vec::new();
        assert!(d.wm.begin_unpark(wid, Rect::new(100.0, 100.0, 600.0, 400.0), &mut fx).is_some());
        assert!(matches!(d.wm.park_table.state(wid), Some(ParkState::Restoring { .. })));
        d.wm.recovery.entries.clear();

        d.command("enable off");
        settle_for(&mut d, 300);
        assert_eq!(d.wm.park_table.state(wid), None);
        assert_eq!(d.wm.check_invariants(), Ok(()));
    }

    #[test]
    fn rediscovered_floating_window_at_parking_corner_is_rescued_onscreen() {
        let mut d = Driver::new(WorldConfig::default());
        d.world.apply(Op::WriteConfig("workspaces = 2\n[animations]\nenabled = false\n".into()));
        d.world.apply(Op::GrantAccessibility);
        d.world.apply(Op::LaunchApp(Some("com.example.a".into())));
        d.world.apply(Op::OpenWindow(0, Rect::new(100.0, 100.0, 600.0, 400.0)));
        d.launch();
        settle_for(&mut d, 600);
        let wid = d.world.window_ids_sorted()[0];

        // Make window transiently inaccessible and non-resizable, then park it via workspace switch.
        d.world.inaccessible_windows.insert(wid);
        d.world.apply(Op::Inject(crate::sim::Fault::RefusesResize(0)));
        d.command("workspace 2");
        settle_for(&mut d, 400);

        // Window reappears accessible while still sitting at the 2 pt parking corner on visible ws 2.
        d.world.inaccessible_windows.remove(&wid);
        d.command("retile");
        settle_for(&mut d, 1500);

        assert!(d.wm.coordinator().windows().contains(wid));
        assert_eq!(d.wm.coordinator().is_floating(wid), Some(true));
        let info = crate::ports::WindowServer::window(&d.world, wid).unwrap().unwrap();
        let disp = crate::ports::Displays::displays(&d.world).unwrap()[0].visible_area;
        let inter = info.frame.intersection(disp);
        assert!(
            inter.width() > 20.0 && inter.height() > 20.0,
            "rediscovered floating window {wid} remained stranded at {:?}",
            info.frame
        );
        assert_eq!(d.wm.check_invariants(), Ok(()));
    }
}
