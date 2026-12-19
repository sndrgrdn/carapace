mod minimums;

use self::minimums::{decode_minimums, encode_minimums};
use crate::coordinator::FlushMode;
use crate::effect::{Effect, Level, LogLine, arm_timer, cancel_timer};
use crate::event::Completion;
use crate::ports::{
    FileOp, FileReply, FileRequest, FocusRequest, FramePass, FrameRequest, Observe, Progress, Request, RequestId,
};
use crate::root::{Owner, Wm};
use crate::time::Instant;
use crate::timer::{TimerId, TimerKind, Token};
use gary_wm_config::WorkspaceNumber;
use gary_wm_frames::{
    AnimationClock, FrameAnimation, FrameJob, FrameRecovery, FrameWrites, LatestPasses, PassId, Permit,
    ShrinkUndershoot, Spring, WritePlanOptions, WriteState, unreadable,
};
use gary_wm_layout::Layout;
use gary_wm_types::{Pid, Rect, Size, WindowId};
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

const MINIMUMS_FILE: &str = "learned-minimum-sizes.json";
const LEGACY_MINIMUMS_FILE: &str = "minimum-sizes.json";
const WATCHDOG_PERIOD: Duration = Duration::from_secs(1);
const STALL: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, PartialEq)]
pub struct RaisePlan {
    pub pass: PassId,
    pub permit: Permit,
    pub frames: BTreeMap<WindowId, Rect>,
    pub order: Vec<WindowId>,
    pub pids: BTreeMap<WindowId, Pid>,
    pub front: Option<WindowId>,
}
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Turn {
    pub on_screen: Vec<WindowId>,
    pub focused: Option<WindowId>,
    pub focused_owner: Option<Pid>,
}
pub fn raise_at_turn(
    plan: &RaisePlan,
    writes: &FrameWrites,
    passes: &LatestPasses,
    read: impl FnOnce() -> Turn,
) -> Vec<(Pid, WindowId)> {
    if !writes.allows(plan.permit) || !passes.is_latest(plan.pass, &plan.order) {
        return Vec::new();
    }
    let turn = read();
    let mut ids = Layout::new(plan.frames.clone(), plan.order.clone()).raises(&turn.on_screen);
    if ids.is_empty() {
        return Vec::new();
    }
    if let Some(front) = plan.front
        && let Some(&pid) = plan.pids.get(&front)
        && ids.last() != Some(&front)
        && ids.iter().any(|id| plan.pids.get(id) == Some(&pid))
    {
        ids.retain(|&id| id != front);
        ids.push(front);
    }
    if let Some(focused) = turn.focused
        && Some(focused) != plan.front
        && ids.iter().any(|id| plan.pids.get(id).is_some_and(|&pid| Some(pid) == turn.focused_owner))
    {
        return Vec::new();
    }
    ids.iter().filter_map(|id| plan.pids.get(id).map(|&pid| (pid, *id))).collect()
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PassKind {
    Workspace(WorkspaceNumber),
    Parking,
    Restore,
}
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PendingWrite {
    pub(crate) workspace: WorkspaceNumber,
    pub(crate) layout: Layout,
    pub(crate) pids: BTreeMap<WindowId, Pid>,
    pub(crate) front: Option<WindowId>,
}
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct AnimEntry {
    pub(crate) anim: FrameAnimation,
    pub(crate) pid: Pid,
    pub(crate) key: WorkspaceNumber,
    pub(crate) last: Option<Rect>,
}
/// Display link subscription state for active frame animations.
/// Transitions: `Idle` -> `Started` (on `LinkCommand::Start`) -> `Idle` (on stop, drop, screen change, or stall watchdog).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum DisplayLinkState {
    #[default]
    Idle,
    Started,
}

/// Persisted learned-minimums load state.
/// Transitions: `Unstarted` -> `Loading(req)` -> `Loaded` (after read reply or explicit `clear-minimum-sizes`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum MinimumsLoad {
    #[default]
    Unstarted,
    Loading(RequestId),
    Loaded,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Running {
    pub(crate) entries: BTreeMap<WindowId, AnimEntry>,
    pub(crate) finishes: BTreeMap<WorkspaceNumber, PendingWrite>,
    pub(crate) link: DisplayLinkState,
    pub(crate) clock: AnimationClock,
    pub(crate) last_step_at: Instant,
    pub(crate) watchdog: Token,
}
impl Running {
    fn run(&mut self, now: Instant) {
        self.link = DisplayLinkState::Started;
        self.last_step_at = now;
    }
    fn stop(&mut self, fx: &mut Vec<Effect>) {
        self.link = DisplayLinkState::Idle;
        cancel_timer(fx, TimerKind::AnimatorWatchdog, self.watchdog);
    }
    pub(crate) fn has_pass_in_flight(&self) -> bool {
        !self.entries.is_empty() || !self.finishes.is_empty()
    }
}
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct InFlight {
    pub(crate) kind: PassKind,
    pub(crate) layout: Layout,
    pub(crate) pids: BTreeMap<WindowId, Pid>,
    pub(crate) front: Option<WindowId>,
    pub(crate) permit: Permit,
    pub(crate) pass: PassId,
    pub(crate) jobs: Vec<FrameJob>,
    pub(crate) gone: BTreeSet<WindowId>,
}
#[derive(Debug, Clone, PartialEq)]
pub struct Frames {
    pub(crate) gate: FrameWrites,
    pub(crate) in_flight: BTreeMap<RequestId, InFlight>,
    pub(crate) latest: LatestPasses,
    pub(crate) recovery: BTreeMap<WindowId, FrameRecovery>,
    pub(crate) unreadable: BTreeSet<WindowId>,
    pub(crate) skipped: BTreeSet<WindowId>,
    pub(crate) spring: Spring,
    pub(crate) timeout: f64,
    pub(crate) landed: BTreeMap<WindowId, (Rect, Rect)>,
    pub(crate) running: Option<Running>,
    pub(crate) dir: String,
    pub(crate) min_load: MinimumsLoad,
    pub(crate) learned: BTreeMap<WindowId, Size>,
    pub(crate) apps: BTreeMap<String, Size>,
}
impl Default for Frames {
    fn default() -> Self {
        Self::new(String::new())
    }
}
impl Frames {
    pub fn new(dir: String) -> Self {
        Self {
            gate: FrameWrites::new(),
            in_flight: BTreeMap::new(),
            latest: LatestPasses::new(),
            recovery: BTreeMap::new(),
            unreadable: BTreeSet::new(),
            skipped: BTreeSet::new(),
            spring: Spring::new(0.15, 0.9),
            timeout: 1.0,
            landed: BTreeMap::new(),
            running: None,
            dir,
            min_load: MinimumsLoad::Unstarted,
            learned: BTreeMap::new(),
            apps: BTreeMap::new(),
        }
    }
    pub const fn gate(&self) -> &FrameWrites {
        &self.gate
    }
    pub fn is_animating(&self, id: WindowId) -> bool {
        self.running.as_ref().is_some_and(|r| r.entries.contains_key(&id))
    }
    pub fn is_resting(&self, id: WindowId, start: Rect, target: Rect) -> bool {
        start.is_close(target, 1.0) || self.landed.get(&id).is_some_and(|&(a, g)| a == target && start.is_close(g, 1.0))
    }
    pub(crate) fn min_path(&self, file: &str) -> String {
        format!("{}/{file}", self.dir.trim_end_matches('/'))
    }
    fn grow_min(&mut self, app: String, min: Size) -> bool {
        let g = self.apps.get(&app).map_or(min, |&k| Size::new(min.width.max(k.width), min.height.max(k.height)));
        let changed = self.apps.get(&app) != Some(&g);
        if changed {
            self.apps.insert(app, g);
        }
        changed
    }
    pub fn recover_frame(
        &mut self,
        workspace: WorkspaceNumber,
        id: WindowId,
        tile: Rect,
        frame: Option<Rect>,
        busy: bool,
    ) -> bool {
        let eligible = !busy
            && !self.is_animating(id)
            && !self.in_flight.values().any(|p| p.kind == PassKind::Workspace(workspace));
        let resting = frame.is_some_and(|f| self.is_resting(id, f, tile));
        self.recovery.entry(id).or_default().should_reapply(tile, resting, eligible)
    }
}
fn take_arrived(
    entries: &BTreeMap<WindowId, AnimEntry>,
    finishes: &mut BTreeMap<WorkspaceNumber, PendingWrite>,
) -> Vec<PendingWrite> {
    let moving: BTreeSet<_> = entries.values().map(|e| e.key).collect();
    finishes
        .keys()
        .copied()
        .filter(|k| !moving.contains(k))
        .collect::<Vec<_>>()
        .into_iter()
        .filter_map(|k| finishes.remove(&k))
        .collect()
}
impl Wm {
    fn frames_file(&mut self, file: &str, op: FileOp, fx: &mut Vec<Effect>) -> RequestId {
        let id = RequestId(self.tokens.issue());
        self.req(Owner::Frames, Request::File(FileRequest { id, path: self.frames.min_path(file), op }), fx);
        id
    }
    fn frames_finish_running(&mut self, mut r: Running, fx: &mut Vec<Effect>) {
        let finished = take_arrived(&r.entries, &mut r.finishes);
        if r.entries.is_empty() {
            r.stop(fx);
        } else {
            self.frames.running = Some(r);
        }
        for f in finished {
            self.frames_write(f, fx);
        }
    }
    pub(crate) fn frames_start(&mut self, fx: &mut Vec<Effect>) {
        if self.frames.min_load != MinimumsLoad::Unstarted {
            return;
        }
        self.frames_file(LEGACY_MINIMUMS_FILE, FileOp::Remove, fx);
        let read = self.frames_file(MINIMUMS_FILE, FileOp::Read, fx);
        self.frames.min_load = MinimumsLoad::Loading(read);
    }
    pub(crate) fn frames_update_gate(&mut self, state: WriteState, cancel: bool, fx: &mut Vec<Effect>) {
        if self.frames.gate.transition(state) {
            fx.push(Effect::FrameGate(self.frames.gate.clone()));
            fx.push(Effect::Request(Request::Frames(FrameRequest::Cancel)));
        }
        if cancel && let Some(mut r) = self.frames.running.take() {
            r.stop(fx);
        }
    }
    pub(crate) fn frames_config_changed(&mut self) {
        let r = f64::from(self.config.animations.duration.ms()) / 1000.0;
        (self.frames.spring, self.frames.timeout) = (Spring::new(r, 0.9), (4.0 * r).max(1.0));
    }
    pub(crate) fn frames_apply(
        &mut self,
        write: PendingWrite,
        starts: BTreeMap<WindowId, Rect>,
        mode: FlushMode,
        os: &dyn Observe,
        fx: &mut Vec<Effect>,
    ) {
        let workspace = write.workspace;
        let snapped = mode == FlushMode::Snap;
        let anim = &self.config.animations;
        if !(anim.enabled && anim.duration.ms() > 0 && !os.reduce_motion()) || snapped {
            if let Some(mut r) = self.frames.running.take() {
                r.entries.retain(|_, e| e.key != workspace);
                r.finishes.remove(&workspace);
                self.frames_finish_running(r, fx);
            }
            return self.frames_write(write, fx);
        }
        if let Some(permit) = self.frames.gate.permit() {
            let pass = self.frames.latest.begin(&write.layout.order);
            fx.push(Effect::FramePasses(self.frames.latest.clone()));
            fx.extend(raise_effect(&write.layout, &write.pids, write.front, pass, permit));
        }
        let was_moving = self.frames.running.as_ref().is_some_and(|r| !r.entries.is_empty());
        let (mut entries, mut finishes, existing) = match self.frames.running.take() {
            None => (BTreeMap::new(), BTreeMap::new(), None),
            Some(mut r) => (std::mem::take(&mut r.entries), std::mem::take(&mut r.finishes), Some(r)),
        };
        entries.retain(|id, e| e.key != workspace || write.layout.frames.contains_key(id));
        for (&id, &target) in &write.layout.frames {
            if let Some(e) = entries.get_mut(&id) {
                e.anim.retarget(target);
                e.key = workspace;
            } else if let (Some(&start), Some(&pid)) = (starts.get(&id), write.pids.get(&id))
                && !self.frames.is_resting(id, start, target)
            {
                entries.insert(
                    id,
                    AnimEntry { anim: FrameAnimation::new(start, target), pid, key: workspace, last: None },
                );
            }
        }
        finishes.insert(workspace, write);
        let finished = take_arrived(&entries, &mut finishes);
        match existing {
            None if entries.is_empty() => {}
            Some(mut r) if entries.is_empty() => r.stop(fx),
            existing => {
                let mut r = existing.unwrap_or_else(|| Running {
                    entries: BTreeMap::new(),
                    finishes: BTreeMap::new(),
                    link: DisplayLinkState::Idle,
                    clock: AnimationClock::new(),
                    last_step_at: self.now,
                    watchdog: arm_timer(&mut self.tokens, fx, TimerKind::AnimatorWatchdog, WATCHDOG_PERIOD),
                });
                (r.entries, r.finishes) = (entries, finishes);
                if !was_moving {
                    r.clock = AnimationClock::new();
                }
                self.frames.running = Some(r);
            }
        }
        for f in finished {
            self.frames_write(f, fx);
        }
        if !was_moving
            && let Some(interval) = os.screen_refresh_interval()
            && let Some(r) = &mut self.frames.running
        {
            let dt = r.clock.advance(self.now.as_secs_f64(), interval.as_secs_f64());
            self.frames_step_anim(dt, os, fx);
        }
        if let Some(r) = &mut self.frames.running {
            r.run(self.now);
        }
        self.sync_display_link(fx);
    }
    pub(crate) fn frames_display_frame(&mut self, ts: Instant, dur: Duration, os: &dyn Observe, fx: &mut Vec<Effect>) {
        let Some(r) = &mut self.frames.running else { return };
        if r.link != DisplayLinkState::Started {
            return;
        }
        let dt = r.clock.advance(ts.as_secs_f64(), dur.as_secs_f64());
        self.frames_step_anim(dt, os, fx);
    }
    pub(crate) fn frames_screens_changed(&mut self, fx: &mut Vec<Effect>) {
        self.drop_display_link(fx);
        if let Some(r) = &mut self.frames.running {
            r.link = DisplayLinkState::Idle;
            r.clock = AnimationClock::new();
            if r.has_pass_in_flight() {
                r.run(self.now);
            }
        }
        self.sync_display_link(fx);
    }
    pub(crate) fn frames_timer(&mut self, id: TimerId, os: &dyn Observe, fx: &mut Vec<Effect>) {
        if id.kind != TimerKind::AnimatorWatchdog {
            return;
        }
        if let Some(r) = &mut self.frames.running {
            if r.watchdog != id.token {
                return;
            }
            if r.has_pass_in_flight() && self.now.saturating_since(r.last_step_at) <= STALL {
                r.watchdog = arm_timer(&mut self.tokens, fx, TimerKind::AnimatorWatchdog, WATCHDOG_PERIOD);
                return;
            }
            r.link = DisplayLinkState::Idle;
            r.clock = AnimationClock::new();
        } else {
            return;
        }
        self.drop_display_link(fx);
        let dt = self.frames.timeout;
        self.frames_step_anim(dt, os, fx);
        if let Some(r) = &mut self.frames.running {
            r.watchdog = arm_timer(&mut self.tokens, fx, TimerKind::AnimatorWatchdog, WATCHDOG_PERIOD);
        }
        self.sync_display_link(fx);
    }
    fn frames_step_anim(&mut self, dt: f64, os: &dyn Observe, fx: &mut Vec<Effect>) {
        let Some(mut r) = self.frames.running.take() else { return };
        r.last_step_at = self.now;
        let (mut steps, mut arrived) = (Vec::new(), Vec::new());
        for id in r.entries.keys().copied().collect::<Vec<_>>() {
            let Some(e) = r.entries.get_mut(&id) else { continue };
            let done = e.anim.step(&self.frames.spring, dt, self.frames.timeout);
            let frame = e.anim.frame();
            if e.last != Some(frame) {
                e.last = Some(frame);
                steps.push(FrameJob::new(e.pid, id, frame));
            }
            if done {
                r.entries.remove(&id);
                arrived.push(id);
            }
        }
        let finished = take_arrived(&r.entries, &mut r.finishes);
        if r.entries.is_empty() {
            r.stop(fx);
        } else {
            self.frames.running = Some(r);
        }
        if !steps.is_empty()
            && let Some(permit) = self.frames.gate.permit()
        {
            for job in &mut steps {
                *job = job.with_permit(permit).with_learn_minimums(false);
            }
            fx.push(Effect::Request(Request::Frames(FrameRequest::Step { permit, jobs: steps })));
        }
        if !arrived.is_empty() {
            self.borders_arrived(&arrived, os, fx);
        }
        for f in finished {
            self.frames_write(f, fx);
        }
    }
    pub(crate) fn frames_forget_workspace(&mut self, workspace: WorkspaceNumber, fx: &mut Vec<Effect>) {
        if let Some(mut r) = self.frames.running.take() {
            r.finishes.remove(&workspace);
            r.entries.retain(|_, e| e.key != workspace);
            if r.entries.is_empty() && r.finishes.is_empty() {
                r.stop(fx);
            } else {
                self.frames.running = Some(r);
            }
        }
    }
    pub(crate) fn frames_stop_window_anim(&mut self, id: WindowId, fx: &mut Vec<Effect>) {
        if let Some(mut r) = self.frames.running.take() {
            r.entries.remove(&id);
            for f in r.finishes.values_mut() {
                f.layout.order.retain(|w| *w != id);
                f.layout.frames.remove(&id);
                f.pids.remove(&id);
                if f.front == Some(id) {
                    f.front = None;
                }
            }
            r.finishes.retain(|_, f| !f.layout.order.is_empty());
            self.frames_finish_running(r, fx);
        }
    }
    pub(crate) fn frames_forget_window(&mut self, id: WindowId, fx: &mut Vec<Effect>) {
        let known = self.frames.latest.newest().contains_key(&id);
        self.frames.latest.forget(id);
        self.frames.recovery.remove(&id);
        self.frames.unreadable.remove(&id);
        self.frames.skipped.remove(&id);
        self.frames.landed.remove(&id);
        self.frames.learned.remove(&id);
        for p in self.frames.in_flight.values_mut() {
            if p.jobs.iter().any(|j| j.id == id) {
                p.gone.insert(id);
            }
        }
        if let Some(r) = &mut self.frames.running {
            r.entries.remove(&id);
            for f in r.finishes.values_mut() {
                f.layout.order.retain(|w| *w != id);
                f.layout.frames.remove(&id);
                f.pids.remove(&id);
                if f.front == Some(id) {
                    f.front = None;
                }
            }
        }
        if known {
            fx.push(Effect::FramePasses(self.frames.latest.clone()));
        }
        fx.push(Effect::Request(Request::Frames(FrameRequest::ForgetWindow(id))));
    }
    pub(crate) fn frames_forget_minimums(&mut self, fx: &mut Vec<Effect>) {
        self.frames.learned.clear();
        self.frames.apps.clear();
        self.frames.min_load = MinimumsLoad::Loaded;
        fx.push(Effect::Request(Request::Frames(FrameRequest::ForgetMinimums)));
        self.frames_file(MINIMUMS_FILE, FileOp::Remove, fx);
    }
    pub(crate) fn frames_clear_topology_caches(&mut self, fx: &mut Vec<Effect>) {
        self.frames.landed.clear();
        self.frames.learned.clear();
        self.frames.apps.clear();
        fx.push(Effect::Request(Request::Frames(FrameRequest::ForgetMinimums)));
    }
    fn frames_write(&mut self, w: PendingWrite, fx: &mut Vec<Effect>) {
        if self.enablement.is_enabled()
            && !self.sleep_wake.is_layout_suspended()
            && self.virtual_ws.is_workspace_visible(w.workspace)
        {
            self.frames_submit(PassKind::Workspace(w.workspace), w.layout, w.pids, w.front, fx);
        }
    }
    pub(crate) fn frames_submit(
        &mut self,
        kind: PassKind,
        layout: Layout,
        pids: BTreeMap<WindowId, Pid>,
        front: Option<WindowId>,
        fx: &mut Vec<Effect>,
    ) -> Option<RequestId> {
        let permit = self.frames.gate.permit()?;
        let display_max_y = match kind {
            PassKind::Workspace(ws_num) => self.workspace_display(ws_num).map(|d| d.frame.max_y()),
            PassKind::Parking | PassKind::Restore => None,
        };
        let learn_minimums = kind != PassKind::Parking;
        let write_options = WritePlanOptions::new()
            .with_shrink_undershoot(display_max_y.map_or(ShrinkUndershoot::None, ShrinkUndershoot::bottom_edge));
        let jobs: Vec<_> = layout
            .order
            .iter()
            .filter_map(|id| {
                Some(
                    FrameJob::new(*pids.get(id)?, *id, *layout.frames.get(id)?)
                        .with_permit(permit)
                        .with_learn_minimums(learn_minimums)
                        .with_write_options(write_options),
                )
            })
            .collect();
        let pass = self.frames.latest.begin(&layout.order);
        let id = RequestId(self.tokens.issue());
        let progress = if kind == PassKind::Restore { Progress::PerProcess } else { Progress::Silent };
        let focus_first = front
            .and_then(|wid| pids.get(&wid).copied())
            .or_else(|| self.focus.last_focused().and_then(|wid| pids.get(&wid).copied()));
        fx.push(Effect::FramePasses(self.frames.latest.clone()));
        self.frames.in_flight.insert(
            id,
            InFlight { kind, layout, pids, front, permit, pass, jobs: jobs.clone(), gone: BTreeSet::new() },
        );
        self.req(
            Owner::Frames,
            Request::Frames(FrameRequest::Apply(FramePass { id, permit, jobs, progress, focus_first, display_max_y })),
            fx,
        );
        Some(id)
    }
    pub(crate) fn frames_completed(&mut self, c: Completion, os: &dyn Observe, fx: &mut Vec<Effect>) {
        match c {
            Completion::FrameProgress { id, results }
                if self.frames.in_flight.get(&id).is_some_and(|p| p.kind == PassKind::Restore) =>
            {
                self.recovery_restored(id, results, false, os, fx);
            }
            Completion::FramePass { id, results, minimums } => {
                let Some(pass) = self.frames.in_flight.remove(&id) else { return };
                if pass.kind != PassKind::Parking {
                    for &(wid, size) in &minimums {
                        if pass.gone.contains(&wid) || !self.coordinator.table.contains(wid) {
                            continue;
                        }
                        if let Some(s) = size {
                            self.frames.learned.insert(wid, s);
                        } else {
                            self.frames.learned.remove(&wid);
                        }
                    }
                    let mut changed = false;
                    for r in results.iter().filter(|r| {
                        r.retried() && !pass.gone.contains(&r.job.id) && self.coordinator.table.contains(r.job.id)
                    }) {
                        if let (Some(&min), Some(app)) =
                            (self.frames.learned.get(&r.job.id), os.app(r.job.pid).and_then(|a| a.bundle_id))
                        {
                            changed |= self.frames.grow_min(app, min);
                        }
                    }
                    if changed {
                        self.frames_save_minimums(fx);
                    }
                    for r in results
                        .iter()
                        .filter(|r| !pass.gone.contains(&r.job.id) && self.coordinator.table.contains(r.job.id))
                    {
                        if r.got.is_some() {
                            self.frames.unreadable.remove(&r.job.id);
                        } else if r.written() && self.frames.unreadable.insert(r.job.id) {
                            fx.push(Effect::Log(LogLine::stamped(
                                Level::Info,
                                format!(
                                    "frames: wrote window {} of pid {} but could not read it back, not retrying",
                                    r.job.id, r.job.pid
                                ),
                            )));
                        }
                    }
                }
                if matches!(pass.kind, PassKind::Workspace(_)) {
                    let unread = unreadable(&results);
                    let pids: BTreeMap<_, _> = pass
                        .pids
                        .iter()
                        .filter(|(w, _)| !unread.contains(w) && !pass.gone.contains(w))
                        .map(|(&w, &p)| (w, p))
                        .collect();
                    fx.extend(raise_effect(&pass.layout, &pids, pass.front, pass.pass, pass.permit));
                }
                match pass.kind {
                    PassKind::Restore => {
                        for r in results.iter().filter(|r| !pass.gone.contains(&r.job.id)) {
                            if !self.coordinator.table.contains(r.job.id) {
                                continue;
                            }
                            if let Some(got) = r.got {
                                self.coordinator.table.note_observed_frame(r.job.id, got);
                                if self.park_table.state(r.job.id).is_some() {
                                    self.park_observed_frame(r.job.id, got, os, fx);
                                }
                            }
                        }
                        self.recovery_restored(id, results, true, os, fx);
                    }
                    PassKind::Parking => {
                        if self.enablement.is_enabled()
                            && !self.sleep_wake.is_layout_suspended()
                            && self.frames.gate.allows(pass.permit)
                        {
                            for r in results.iter().filter(|r| !pass.gone.contains(&r.job.id)) {
                                if !self.coordinator.table.contains(r.job.id) {
                                    continue;
                                }
                                if let Some(got) = r.got
                                    && self.frames.latest.is_latest(pass.pass, &[r.job.id])
                                {
                                    self.coordinator.table.note_observed_frame(r.job.id, got);
                                    self.park_observed_frame(r.job.id, got, os, fx);
                                }
                            }
                        }
                    }
                    PassKind::Workspace(ws_num)
                        if self.enablement.is_enabled()
                            && !self.sleep_wake.is_layout_suspended()
                            && self.frames.gate.allows(pass.permit) =>
                    {
                        for r in results.iter().filter(|r| !pass.gone.contains(&r.job.id)) {
                            if !self.coordinator.table.contains(r.job.id) {
                                continue;
                            }
                            if r.written() {
                                self.frames.skipped.remove(&r.job.id);
                            }
                            if r.got.is_some_and(|g| self.frames.is_resting(r.job.id, g, r.job.frame)) {
                                self.frames.recovery.remove(&r.job.id);
                            }
                            if let Some(g) = r.got {
                                if self.frames.latest.is_latest(pass.pass, &[r.job.id]) {
                                    self.coordinator.table.note_observed_frame(r.job.id, g);
                                }
                                if r.written() || g.is_close(r.job.frame, 1.0) {
                                    self.frames.landed.insert(r.job.id, (r.job.frame, g));
                                    self.frames.skipped.remove(&r.job.id);
                                } else {
                                    self.frames.landed.remove(&r.job.id);
                                    if self.frames.skipped.insert(r.job.id) {
                                        fx.push(Effect::Log(LogLine::stamped(
                                            Level::Info,
                                            format!(
                                                "frames: window {} of pid {} skipped during write; will retry",
                                                r.job.id, r.job.pid
                                            ),
                                        )));
                                    }
                                }
                                if self.park_table.state(r.job.id).is_some()
                                    && self.frames.latest.is_latest(pass.pass, &[r.job.id])
                                {
                                    self.park_observed_frame(r.job.id, g, os, fx);
                                }
                            } else {
                                self.frames.landed.remove(&r.job.id);
                                if !r.written() {
                                    self.frames.skipped.insert(r.job.id);
                                }
                            }
                        }
                        if let Some(ws) = self.coordinator.workspace(ws_num) {
                            let sizes = self.workspace_minimum_sizes(ws);
                            let _ = self.coordinator.edit(ws_num, |w| w.set_minimum_sizes(sizes).is_ok());
                        }
                    }
                    PassKind::Workspace(_) => {}
                }
                for w in pass.gone {
                    let same_or_absent = match self.coordinator.table.get(w) {
                        None => true,
                        Some(win) => pass.pids.get(&w).copied() == Some(win.pid),
                    };
                    if same_or_absent {
                        self.frames.landed.remove(&w);
                        self.frames.learned.remove(&w);
                        self.frames.unreadable.remove(&w);
                        self.frames.skipped.remove(&w);
                    }
                }
            }
            Completion::File { id, result } if self.frames.min_load == MinimumsLoad::Loading(id) => {
                self.frames.min_load = MinimumsLoad::Loaded;
                let loaded = match result {
                    Ok(FileReply::Contents(b)) => decode_minimums(&b),
                    _ => BTreeMap::new(),
                };
                let old = std::mem::replace(&mut self.frames.apps, loaded);
                if old.into_iter().fold(false, |c, (app, size)| c | self.frames.grow_min(app, size)) {
                    self.frames_save_minimums(fx);
                }
            }
            _ => {}
        }
    }
    fn frames_save_minimums(&mut self, fx: &mut Vec<Effect>) {
        if self.frames.min_load == MinimumsLoad::Loaded
            && let Some(b) = encode_minimums(&self.frames.apps)
        {
            self.frames_file(MINIMUMS_FILE, FileOp::Write(b), fx);
        }
    }
    pub(crate) fn probe_skipped_frames(&mut self) {
        if !self.tiling().is_on() || self.layout_paused() || self.frames.skipped.is_empty() {
            return;
        }
        let skipped = std::mem::take(&mut self.frames.skipped);
        for wid in skipped {
            if self.park_table.state(wid).is_some() {
                continue;
            }
            let Some(ws) = self.coordinator.placement(wid).filter(|p| !p.floating).and_then(|p| p.workspace) else {
                continue;
            };
            if self.virtual_ws.is_workspace_visible(ws) {
                self.coordinator.mark_flush(ws, FlushMode::Snap);
            } else {
                self.frames.skipped.insert(wid);
            }
        }
    }
    pub(crate) fn workspace_minimum_sizes(&self, ws: &gary_wm_layout::Workspace) -> BTreeMap<WindowId, Size> {
        ws.windows()
            .into_iter()
            .filter_map(|id| {
                let app = self.coordinator.windows().get(id).and_then(|w| w.bundle_id.as_deref());
                self.frames
                    .learned
                    .get(&id)
                    .copied()
                    .or_else(|| app.and_then(|a| self.frames.apps.get(a).copied()))
                    .map(|s| (id, s))
            })
            .collect()
    }
}
fn raise_effect(
    layout: &Layout,
    pids: &BTreeMap<WindowId, Pid>,
    front: Option<WindowId>,
    pass: PassId,
    permit: Permit,
) -> Option<Effect> {
    layout.has_overlaps().then(|| {
        Effect::Request(Request::Focus(FocusRequest::Raise(RaisePlan {
            pass,
            permit,
            frames: layout.frames.clone(),
            order: layout.order.clone(),
            pids: pids.clone(),
            front,
        })))
    })
}

#[cfg(test)]
#[cfg(feature = "sim")]
mod tests {
    use super::*;
    use crate::event::{Completion, Event};
    use crate::sim::{Driver, Op, WorldConfig};
    use gary_wm_frames::{Attempts, FrameResult};

    #[test]
    fn skipped_frame_pass_does_not_poison_landed_and_recovers_on_tiler_scan() {
        let mut d = Driver::new(WorldConfig::default());
        d.world.apply(Op::WriteConfig("workspaces = 2\n[animations]\nenabled = false\n".into()));
        d.world.apply(Op::GrantAccessibility);
        d.world.apply(Op::LaunchApp(Some("com.example.a".into())));
        d.world.apply(Op::LaunchApp(Some("com.example.b".into())));
        d.world.apply(Op::OpenWindow(0, Rect::new(8.0, 40.0, 500.0, 400.0)));
        d.world.apply(Op::OpenWindow(1, Rect::new(8.0, 535.0, 1488.0, 582.0)));
        d.launch();
        for _ in 0..50 {
            if !d.deliver() {
                break;
            }
        }
        let ids = d.world.window_ids_sorted();
        let w1 = ids[1];
        let pid1 = d.wm.coordinator.windows().get(w1).unwrap().pid;
        let expected = d.wm.coordinator.workspace(WorkspaceNumber::new(1).unwrap()).unwrap().layout_arc().frames[&w1];
        let stale = Rect::new(8.0, 535.0, 1488.0, 582.0);

        // Simulate a workspace FramePass where w1 was skipped due to hang backoff, returning its stale frame.
        let mut layout_frames = BTreeMap::new();
        layout_frames.insert(w1, expected);
        let mut pids = BTreeMap::new();
        pids.insert(w1, pid1);
        let req_id =
            d.wm.frames_submit(
                PassKind::Workspace(WorkspaceNumber::new(1).unwrap()),
                Layout::new(layout_frames, vec![w1]),
                pids,
                None,
                &mut Vec::new(),
            )
            .unwrap();
        let job = FrameJob::new(pid1, w1, expected);
        d.input(Event::Completed(Completion::FramePass {
            id: req_id,
            results: vec![FrameResult { job, target: expected, got: Some(stale), attempts: Attempts::Skipped }],
            minimums: Vec::new(),
        }));

        // Landed MUST NOT be poisoned by the skipped stale frame, and w1 MUST be queued for recovery.
        assert!(!d.wm.frames.is_resting(w1, stale, expected));
        assert!(d.wm.frames.skipped.contains(&w1));
        assert_eq!(d.wm.check_invariants(), Ok(()));

        // Next TilerScan triggers snap recovery and clears `skipped`.
        d.wm.probe_skipped_frames();
        assert!(d.wm.frames.skipped.is_empty());
    }
}
