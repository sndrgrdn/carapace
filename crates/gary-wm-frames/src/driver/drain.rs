use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use gary_wm_types::{Pid, Rect, Size, WindowId};

use super::{Clock, Delivery, IoCall, PanicSite, Shared, WindowIo, WriteOutcome, deliver, guard};
use crate::scheduler::Work;
use crate::{Attempts, FrameJob, FrameResult, swift};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Lifecycle {
    #[default]
    Unprepared,
    Prepared,
    Forgotten,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Task {
    Drain,
    ForgetPid,
}

pub(crate) struct Standing {
    id: WindowId,
    live: bool,
}

pub(crate) struct Running {
    cancelled: bool,
    standings: Vec<Standing>,
    forgotten: BTreeSet<WindowId>,
    current: Option<Work>,
}
impl Running {
    pub(crate) fn new() -> Self {
        Self {
            cancelled: false,
            standings: Vec::new(),
            forgotten: BTreeSet::new(),
            current: Some(Work::Begin),
        }
    }
    fn live(&self, i: usize) -> bool {
        !self.cancelled && self.standings.get(i).is_some_and(|s| s.live)
    }
}

#[derive(Default)]
pub(crate) struct App {
    lifecycle: Lifecycle,
    pending: Vec<FrameJob>,
    steps: Vec<FrameJob>,
    batches: Vec<u64>,
    pub(crate) queue: VecDeque<Task>,
    pub(crate) running: Option<Running>,
    pub(crate) written: BTreeMap<WindowId, Size>,
    pub(crate) step_sizes: BTreeMap<WindowId, Vec<Size>>,
}
impl App {
    fn supersede(&mut self, id: WindowId) {
        if let Some(r) = &mut self.running {
            for s in &mut r.standings {
                if s.id == id {
                    s.live = false;
                }
            }
        }
    }
    pub(crate) fn submit_batch(&mut self, jobs: Vec<FrameJob>, batch: u64) {
        for job in jobs {
            self.supersede(job.id);
            self.steps.retain(|q| q.id != job.id);
            match self.pending.iter_mut().find(|j| j.id == job.id) {
                Some(slot) => *slot = job,
                None => self.pending.push(job),
            }
        }
        self.batches.push(batch);
        self.schedule_drain();
    }
    pub(crate) fn add_step(&mut self, job: FrameJob) {
        match self.steps.iter_mut().find(|q| q.id == job.id) {
            Some(q) => *q = job,
            None => self.steps.push(job),
        }
        self.schedule_drain();
    }
    pub(crate) fn forget_window(&mut self, id: WindowId) {
        self.pending.retain(|j| j.id != id);
        self.steps.retain(|j| j.id != id);
        self.written.remove(&id);
        self.step_sizes.remove(&id);
        self.supersede(id);
        if let Some(r) = &mut self.running {
            r.forgotten.insert(id);
        }
    }
    pub(crate) fn apply_forget_pid(&mut self) {
        self.written.clear();
        self.step_sizes.clear();
        self.lifecycle = Lifecycle::Forgotten;
    }
    pub(crate) fn cancel(&mut self) {
        self.pending.clear();
        self.steps.clear();
        if let Some(r) = &mut self.running {
            r.cancelled = true;
        } else {
            self.written.clear();
        }
    }
    fn schedule_drain(&mut self) {
        if !self.queue.contains(&Task::Drain) {
            self.queue.push_back(Task::Drain);
        }
    }
    pub(crate) fn outstanding(&self) -> Option<Work> {
        self.running.as_ref().map_or_else(
            || (!self.queue.is_empty()).then_some(Work::Begin),
            |r| r.current,
        )
    }
    pub(crate) fn is_idle(&self) -> bool {
        self.running.is_none()
            && self.queue.is_empty()
            && self.pending.is_empty()
            && self.steps.is_empty()
            && self.batches.is_empty()
    }
    pub(crate) fn is_done(&self) -> bool {
        self.lifecycle == Lifecycle::Forgotten && self.is_idle()
    }
}

#[derive(Default)]
pub(crate) struct Learned {
    pub(crate) minimums: BTreeMap<WindowId, Size>,
    pub(crate) candidates: BTreeMap<WindowId, [Option<(f64, f64)>; 2]>,
}
impl Learned {
    pub(crate) fn forget(&mut self, id: WindowId) {
        self.minimums.remove(&id);
        self.candidates.remove(&id);
    }
    pub(crate) fn clear(&mut self) {
        self.minimums.clear();
        self.candidates.clear();
    }
    fn has_history(&self, id: WindowId) -> bool {
        self.minimums.contains_key(&id) || self.candidates.contains_key(&id)
    }
    fn reachable(&self, job: &FrameJob) -> Rect {
        self.minimums.get(&job.id).map_or(job.frame, |&m| Rect {
            origin: job.frame.origin,
            size: job.frame.size.grown_to(m),
        })
    }
    fn record(&mut self, result: &FrameResult, step_sizes: &[Size]) {
        let id = result.job.id;
        let Some(got) = result.got else { return };
        let asked = result.job.frame;
        if (got.min_x() - asked.min_x()).abs() > 2.0
            || (got.min_y() - asked.min_y()).abs() > 2.0
            || step_sizes.contains(&got.size)
        {
            self.candidates.remove(&id);
            return;
        }
        let ref_side = |a: f64, g: f64| (g > a + 2.0 && g != 0.0).then_some((a, g));
        let refusal = [
            ref_side(asked.size.width, got.size.width),
            ref_side(asked.size.height, got.size.height),
        ];
        if refusal == [None, None] {
            self.candidates.remove(&id);
            return;
        }
        if let Some(seen) = self.candidates.insert(id, refusal) {
            let confirm = |now: Option<(f64, f64)>, prev: Option<(f64, f64)>| match (now, prev) {
                (Some((a1, g1)), Some((a0, g0)))
                    if g1 > 0.0 && g0 > 0.0 && (g1 - g0).abs() <= 2.0 && (a1 - a0).abs() > 2.0 =>
                {
                    swift::max(g1, g0)
                }
                _ => 0.0,
            };
            let confirmed = Size::new(confirm(refusal[0], seen[0]), confirm(refusal[1], seen[1]));
            if confirmed != Size::ZERO {
                self.minimums
                    .entry(id)
                    .and_modify(|m| *m = m.grown_to(confirmed))
                    .or_insert(confirmed);
            }
        }
    }
}

struct LaneIo<'a, I, C> {
    shared: &'a Arc<Shared<I, C>>,
    pid: Pid,
}
impl<I: WindowIo, C: Clock> LaneIo<'_, I, C> {
    fn app<R>(&self, f: impl FnOnce(&mut App) -> R) -> Option<R> {
        self.shared.lock().apps.get_mut(&self.pid).map(f)
    }
    fn call<T>(&self, work: Work, call: IoCall, f: impl FnOnce() -> T) -> Option<T> {
        {
            let mut s = self.shared.lock();
            if let Some(r) = s.apps.get_mut(&self.pid).and_then(|a| a.running.as_mut()) {
                r.current = Some(work);
            }
            if !s.calls_io() {
                return None;
            }
        }
        let site = PanicSite::Io {
            pid: self.pid,
            call,
        };
        guard(self.shared, site, f)
    }
    fn call_cleanup<T>(&self, work: Work, call: IoCall, f: impl FnOnce() -> T) -> Option<T> {
        {
            let mut s = self.shared.lock();
            if let Some(r) = s.apps.get_mut(&self.pid).and_then(|a| a.running.as_mut()) {
                r.current = Some(work);
            }
        }
        let site = PanicSite::Io {
            pid: self.pid,
            call,
        };
        guard(self.shared, site, f)
    }
    fn live(&self, i: usize) -> bool {
        self.app(|a| a.running.as_ref().is_some_and(|r| r.live(i)))
            .unwrap_or(false)
    }
    fn settle_live(&self, i: usize, id: WindowId) -> bool {
        self.app(|a| {
            a.running.as_ref().is_some_and(|r| r.live(i)) && !a.steps.iter().any(|s| s.id == id)
        })
        .unwrap_or(false)
    }
}

/// Explicit batch-guard state for a single per-PID drain.
///
/// States:
/// - `Idle`: `before_batch` has not succeeded in this drain; `after_batch` must not run.
/// - `Active`: `before_batch` succeeded; `after_batch` must run in cleanup.
///
/// Transitions:
/// - `Idle` + `enter` (I/O succeeds) -> `Active`
/// - `Idle` + `enter` (stopped, poisoned, or panicked) -> `Idle`
/// - `Active` + `enter` -> `Active`
/// - `Idle` + `leave` -> no-op
/// - `Active` + `leave` -> runs `after_batch` via `call_cleanup`
#[derive(Clone, Copy, PartialEq, Eq)]
enum BatchState {
    Idle,
    Active,
}

enum BatchEnter {
    AlreadyActive,
    Entered,
    Failed,
}

impl BatchState {
    fn enter<I: WindowIo, C: Clock>(&mut self, lane: &LaneIo<'_, I, C>) -> BatchEnter {
        match self {
            Self::Active => BatchEnter::AlreadyActive,
            Self::Idle => {
                if lane
                    .call(Work::BeforeBatch, IoCall::BeforeBatch, || {
                        lane.shared.io.before_batch(lane.pid)
                    })
                    .is_some()
                {
                    *self = Self::Active;
                    BatchEnter::Entered
                } else {
                    BatchEnter::Failed
                }
            }
        }
    }

    fn leave<I: WindowIo, C: Clock>(self, lane: &LaneIo<'_, I, C>) {
        match self {
            Self::Idle => {}
            Self::Active => {
                lane.call_cleanup(Work::AfterBatch, IoCall::AfterBatch, || {
                    lane.shared.io.after_batch(lane.pid)
                });
            }
        }
    }
}

enum StepAction {
    Stop,
    Skip,
    Run { move_only: bool },
}

fn next_step_action<I: WindowIo, C: Clock>(
    lane: &LaneIo<'_, I, C>,
    job: FrameJob,
    set_current: bool,
) -> StepAction {
    let mut s = lane.shared.lock();
    if set_current && !s.calls_io() {
        return StepAction::Stop;
    }
    let Some(a) = s.apps.get_mut(&lane.pid) else {
        return StepAction::Stop;
    };
    let Some(r) = a.running.as_mut() else {
        return StepAction::Stop;
    };
    if r.cancelled {
        StepAction::Stop
    } else if r.forgotten.contains(&job.id)
        || a.pending.iter().any(|e| e.id == job.id)
        || a.steps.iter().any(|q| q.id == job.id)
    {
        StepAction::Skip
    } else {
        let move_only = a.written.get(&job.id) == Some(&job.frame.size);
        if set_current {
            r.current = Some(if move_only {
                Work::Move(job)
            } else {
                Work::StepWrite(job)
            });
        }
        StepAction::Run { move_only }
    }
}

pub(crate) fn run_drain<I: WindowIo, C: Clock>(shared: &Arc<Shared<I, C>>, pid: Pid) {
    let lane = LaneIo { shared, pid };
    let Some((prep, steps, entries, batches)) = lane.app(|a| {
        let prep = a.lifecycle != Lifecycle::Prepared;
        if a.lifecycle == Lifecycle::Unprepared {
            a.lifecycle = Lifecycle::Prepared;
        }
        let entries = std::mem::take(&mut a.pending);
        let steps = std::mem::take(&mut a.steps);
        let batches = std::mem::take(&mut a.batches);
        if let Some(r) = &mut a.running {
            r.standings = entries
                .iter()
                .map(|j| Standing {
                    id: j.id,
                    live: true,
                })
                .collect();
        }
        (prep, steps, entries, batches)
    }) else {
        return;
    };

    if prep {
        lane.call(Work::Prepare, IoCall::Prepare, || shared.io.prepare(pid));
    }
    let mut batch = BatchState::Idle;

    for job in steps {
        let active = batch == BatchState::Active;
        let mv = match next_step_action(&lane, job, active) {
            StepAction::Run { move_only } => move_only,
            StepAction::Skip => continue,
            StepAction::Stop => break,
        };
        let mv = if active {
            mv
        } else {
            match batch.enter(&lane) {
                BatchEnter::AlreadyActive => mv,
                BatchEnter::Entered => match next_step_action(&lane, job, true) {
                    StepAction::Run { move_only } => move_only,
                    StepAction::Skip => continue,
                    StepAction::Stop => break,
                },
                BatchEnter::Failed => break,
            }
        };
        let call = if mv {
            IoCall::MoveWindow
        } else {
            IoCall::StepWrite
        };
        let done = guard(shared, PanicSite::Io { pid, call }, || {
            if mv {
                shared.io.move_window(&job);
            } else {
                shared.io.step_write(&job);
            }
        });
        if done.is_some() {
            lane.app(|a| {
                if a.running
                    .as_ref()
                    .is_some_and(|r| !r.cancelled && !r.forgotten.contains(&job.id))
                {
                    a.written.insert(job.id, job.frame.size);
                    let sz = a.step_sizes.entry(job.id).or_default();
                    if !sz.contains(&job.frame.size) {
                        sz.push(job.frame.size);
                    }
                }
            });
        }
    }

    let (mut results, mut written) = (Vec::with_capacity(entries.len()), Vec::new());
    for (i, job) in entries.into_iter().enumerate() {
        let cur = lane
            .call(Work::Read(job), IoCall::Read, || shared.io.read(&job))
            .flatten();
        let (target, is_live) = {
            let s = shared.lock();
            (
                s.learned.reachable(&job),
                s.apps
                    .get(&pid)
                    .and_then(|a| a.running.as_ref())
                    .is_some_and(|r| r.live(i)),
            )
        };
        let mut attempts = Attempts::Skipped;
        if is_live && !cur.is_some_and(|c| c.is_close(target, 1.0)) {
            let ready = match batch.enter(&lane) {
                BatchEnter::AlreadyActive => true,
                BatchEnter::Entered => lane.live(i),
                BatchEnter::Failed => false,
            };
            if ready {
                let ok = lane.call(Work::Write { job, current: cur }, IoCall::Write, || {
                    shared.io.write(&job, cur)
                });
                if ok == Some(WriteOutcome::Applied) {
                    attempts = Attempts::Written;
                    written.push(i);
                }
            }
        }
        results.push(FrameResult {
            job,
            target,
            got: cur,
            attempts,
        });
    }

    if !written.is_empty() {
        settle(&lane, &mut results, false, written);
        let mut retried = Vec::new();
        for (i, res) in results.iter_mut().enumerate() {
            if res.attempts == Attempts::Written
                && res.got.is_some()
                && !res.matched()
                && lane.settle_live(i, res.job.id)
            {
                let job = res.job;
                let ok = lane.call(Work::Write { job, current: None }, IoCall::Write, || {
                    shared.io.write(&job, None)
                });
                if ok == Some(WriteOutcome::Applied) {
                    res.attempts = Attempts::Retried;
                    retried.push(i);
                } else {
                    res.attempts = Attempts::Skipped;
                }
            }
        }
        if !retried.is_empty() {
            settle(&lane, &mut results, true, retried.clone());
            let mut s = shared.lock();
            let s = &mut *s;
            for i in retried {
                if let Some(a) = s.apps.get(&pid)
                    && a.running.as_ref().is_some_and(|r| r.live(i))
                    && let Some(res) = results.get(i)
                    && res.job.learn_minimums
                {
                    let sizes = a.step_sizes.get(&res.job.id).map_or(&[][..], Vec::as_slice);
                    s.learned.record(res, sizes);
                }
            }
        }
    }

    if !results.is_empty() {
        lane.app(|a| {
            for r in &results {
                if r.written() {
                    a.written.remove(&r.job.id);
                }
                a.step_sizes.remove(&r.job.id);
            }
        });
    }
    batch.leave(&lane);
    let alive = lane
        .call(Work::Alive, IoCall::Alive, || shared.io.alive(pid))
        .unwrap_or(true);
    finish_drain(shared, pid, alive, batches, results);
}

fn finish_drain<I: WindowIo, C: Clock>(
    shared: &Arc<Shared<I, C>>,
    pid: Pid,
    alive: bool,
    batches: Vec<u64>,
    results: Vec<FrameResult>,
) {
    let mut deliveries = Vec::new();
    let finished: Vec<JoinHandle<()>> = {
        let mut s = shared.lock();
        let running = s.apps.get_mut(&pid).and_then(|a| a.running.take());
        for r in &results {
            if r.job.learn_minimums
                && r.matched()
                && !running
                    .as_ref()
                    .is_some_and(|run| run.forgotten.contains(&r.job.id))
            {
                s.learned.candidates.remove(&r.job.id);
            }
        }
        if let Some(a) = s.apps.get_mut(&pid) {
            let cancelled = running.is_some_and(|r| r.cancelled);
            if !alive {
                a.lifecycle = Lifecycle::Forgotten;
            }
            if cancelled {
                a.written.clear();
            }
        }
        for batch in batches {
            let Some(acc) = s.batches.get_mut(&batch) else {
                continue;
            };
            let scoped: Vec<FrameResult> = results
                .iter()
                .filter(|r| acc.windows.contains(&r.job.id))
                .cloned()
                .collect();
            acc.pending_pids.remove(&pid);
            acc.results.extend_from_slice(&scoped);
            let done = acc.pending_pids.is_empty();
            if let Some(r) = s.reports.get_mut(&batch)
                && r.held.is_none()
                && let Some(p) = &r.progress
            {
                r.delivering = r.delivering.saturating_add(1);
                deliveries.push(Delivery::Progress(batch, Arc::clone(p), scoped));
            }
            if done && let Some(finished) = s.batches.remove(&batch) {
                let all = finished.results;
                if let Some(r) = s.reports.get_mut(&batch)
                    && r.progress.is_some()
                    && r.delivering > 0
                    && r.held.is_none()
                {
                    r.held = Some(all);
                } else if let Some(r) = s.reports.remove(&batch) {
                    deliveries.push(Delivery::Complete(r.completion, all));
                }
            }
        }
        s.callbacks = s.callbacks.saturating_add(deliveries.len());
        let (done, running) = std::mem::take(&mut s.retired)
            .into_iter()
            .partition(JoinHandle::is_finished);
        s.retired = running;
        done
    };
    for h in finished {
        let _joined: thread::Result<()> = h.join();
    }
    for d in deliveries {
        deliver(shared, d);
    }
}

fn settle<I: WindowIo, C: Clock>(
    lane: &LaneIo<'_, I, C>,
    results: &mut [FrameResult],
    retry: bool,
    mut queue: Vec<usize>,
) {
    let shared = lane.shared;
    let zero = shared.settle.is_zero();
    let marks: &[(bool, f64)] = if zero {
        &[(true, 1.0)]
    } else {
        &[(false, 0.15), (false, 0.45), (true, 1.0)]
    };
    let start = shared.clock.now();
    let full: BTreeSet<usize> = if zero {
        BTreeSet::new()
    } else if retry {
        queue.iter().copied().collect()
    } else {
        let s = shared.lock();
        queue
            .iter()
            .copied()
            .filter(|&i| {
                results
                    .get(i)
                    .is_some_and(|r| s.learned.has_history(r.job.id))
            })
            .collect()
    };
    let any_live = |q: &[usize], res: &[FrameResult]| {
        q.iter()
            .any(|&i| res.get(i).is_some_and(|r| lane.settle_live(i, r.job.id)))
    };
    let mut matched_once = BTreeSet::new();
    for &(last, frac) in marks {
        if queue.is_empty() || !any_live(&queue, results) {
            break;
        }
        if !zero {
            let offset = if last {
                shared.settle
            } else {
                Duration::try_from_secs_f64(shared.settle.as_secs_f64() * frac)
                    .unwrap_or(shared.settle)
            };
            let deadline = start.saturating_add(offset);
            if shared.clock.now() < deadline {
                lane.call(Work::WaitUntil(deadline), IoCall::WaitUntil, || {
                    shared
                        .clock
                        .wait_until_unless(deadline, &|| !any_live(&queue, results));
                });
            }
            if !any_live(&queue, results) {
                break;
            }
        }
        let mut carried = Vec::new();
        for i in queue {
            let Some(job) = results.get(i).map(|r| r.job) else {
                continue;
            };
            let live = lane.settle_live(i, job.id);
            if live && !last && full.contains(&i) {
                carried.push(i);
                continue;
            }
            let got = lane
                .call(Work::Read(job), IoCall::Read, || shared.io.read(&job))
                .flatten();
            let Some(res) = results.get_mut(i) else {
                continue;
            };
            res.got = got;
            if live && got.is_some() {
                let ok = res.matched();
                if !last && (!ok || matched_once.insert(i)) {
                    carried.push(i);
                }
                if !ok {
                    matched_once.remove(&i);
                }
            }
        }
        queue = carried;
    }
}
