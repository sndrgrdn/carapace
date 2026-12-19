mod drain;

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::panic::{self, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use gary_wm_types::{Pid, Rect, Size, WindowId};

use crate::scheduler::{Time, Work, pid_sort_key};
use crate::{Attempts, FrameJob, FrameResult};
use drain::{App, Learned, Running, Task, run_drain};

fn lock_of<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Outcome of a single [`WindowIo::write`] attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteOutcome {
    /// Every planned Accessibility write ran without hitting backoff or revocation.
    Applied,
    /// The write was skipped or aborted mid-plan (for example due to PID hang backoff or a revoked permit).
    Skipped,
}

pub trait WindowIo: Send + Sync + 'static {
    fn prepare(&self, _pid: Pid) {}
    fn before_batch(&self, _pid: Pid) {}
    fn after_batch(&self, _pid: Pid) {}
    fn alive(&self, pid: Pid) -> bool;
    fn read(&self, job: &FrameJob) -> Option<Rect>;
    fn write(&self, job: &FrameJob, current: Option<Rect>) -> WriteOutcome;
    fn step_write(&self, job: &FrameJob) {
        let _ = self.write(job, None);
    }
    fn move_window(&self, job: &FrameJob) {
        let _ = self.write(job, None);
    }
}

pub type Progress = Arc<dyn Fn(&[FrameResult]) + Send + Sync>;
pub type Completion = Box<dyn FnOnce(Vec<FrameResult>) + Send>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriverPanic {
    pub site: PanicSite,
    pub message: String,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanicSite {
    Io { pid: Pid, call: IoCall },
    Progress,
    Completion,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IoCall {
    Prepare,
    BeforeBatch,
    AfterBatch,
    Read,
    Write,
    StepWrite,
    MoveWindow,
    WaitUntil,
    Alive,
}
impl IoCall {
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Prepare => "prepare",
            Self::BeforeBatch => "before_batch",
            Self::AfterBatch => "after_batch",
            Self::Read => "read",
            Self::Write => "write",
            Self::StepWrite => "step_write",
            Self::MoveWindow => "move_window",
            Self::WaitUntil => "wait_until",
            Self::Alive => "alive",
        }
    }
}
impl fmt::Display for DriverPanic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let msg = &self.message;
        match self.site {
            PanicSite::Io { pid, call } => {
                write!(f, "{} panicked for pid {pid}: {msg}", call.name())
            }
            PanicSite::Progress => write!(f, "progress handler panicked: {msg}"),
            PanicSite::Completion => write!(f, "completion handler panicked: {msg}"),
        }
    }
}

thread_local! {
    static ON_WORKER: Cell<bool> = const { Cell::new(false) };
}

pub trait Clock: Send + Sync + 'static {
    fn now(&self) -> Time;
    fn wait_until(&self, deadline: Time);
    fn wait_until_unless(&self, deadline: Time, _stop: &(dyn Fn() -> bool + Sync)) {
        self.wait_until(deadline);
    }
    fn notify(&self) {}
    fn interrupt(&self) {}
}

#[derive(Debug)]
pub struct SystemClock {
    origin: Instant,
    interrupted: Mutex<bool>,
    changed: Condvar,
}
impl SystemClock {
    #[must_use]
    #[allow(clippy::new_without_default)]
    #[expect(clippy::disallowed_methods, reason = "real settle clock")]
    pub fn new() -> Self {
        Self {
            origin: Instant::now(),
            interrupted: Mutex::new(false),
            changed: Condvar::new(),
        }
    }
}
impl Clock for SystemClock {
    #[expect(clippy::disallowed_methods, reason = "real settle clock")]
    fn now(&self) -> Time {
        Time::from_duration(Instant::now().saturating_duration_since(self.origin))
    }
    fn wait_until(&self, deadline: Time) {
        self.wait_until_unless(deadline, &|| false);
    }
    fn wait_until_unless(&self, deadline: Time, should_stop: &(dyn Fn() -> bool + Sync)) {
        let mut stop = lock_of(&self.interrupted);
        while !*stop && !should_stop() {
            let Some(left) = deadline
                .since_origin()
                .checked_sub(self.now().since_origin())
                .filter(|d| !d.is_zero())
            else {
                return;
            };
            stop = self
                .changed
                .wait_timeout(stop, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }
    fn notify(&self) {
        let _guard = lock_of(&self.interrupted);
        self.changed.notify_all();
    }
    fn interrupt(&self) {
        *lock_of(&self.interrupted) = true;
        self.changed.notify_all();
    }
}

#[derive(Debug, Default)]
struct ManualClockState {
    now: Time,
    waiters: BTreeMap<Time, usize>,
    interrupted: bool,
}

#[derive(Debug, Default)]
pub struct ManualClock {
    state: Mutex<ManualClockState>,
    changed: Condvar,
}
impl ManualClock {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
    pub fn advance_to(&self, to: Time) {
        let mut s = lock_of(&self.state);
        s.now = s.now.max(to);
        self.changed.notify_all();
    }
    pub fn advance(&self, by: Duration) {
        let mut s = lock_of(&self.state);
        s.now = s.now.saturating_add(by);
        self.changed.notify_all();
    }
    #[must_use]
    pub fn next_deadline(&self, timeout: Duration) -> Option<Time> {
        let earliest = |s: &ManualClockState| s.waiters.keys().copied().find(|&d| d > s.now);
        let (s, _) = self
            .changed
            .wait_timeout_while(lock_of(&self.state), timeout, |s| earliest(s).is_none())
            .unwrap_or_else(PoisonError::into_inner);
        earliest(&s)
    }
}
impl Clock for ManualClock {
    fn now(&self) -> Time {
        lock_of(&self.state).now
    }
    fn wait_until(&self, deadline: Time) {
        let mut s = lock_of(&self.state);
        *s.waiters.entry(deadline).or_default() += 1;
        self.changed.notify_all();
        while s.now < deadline && !s.interrupted {
            s = self.changed.wait(s).unwrap_or_else(PoisonError::into_inner);
        }
        if let Some(n) = s.waiters.get_mut(&deadline) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                s.waiters.remove(&deadline);
            }
        }
    }
    fn interrupt(&self) {
        lock_of(&self.state).interrupted = true;
        self.changed.notify_all();
    }
}

/// Priority hints for dispatching a multi-app batch across per-PID worker lanes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DispatchPriority {
    pub focus_first: Option<Pid>,
    pub slow_pids: BTreeSet<Pid>,
}

impl DispatchPriority {
    /// Creates default priority (no focused PID, no slow PIDs).
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Dispatches `pid` before every sibling PID in the batch when present.
    #[must_use]
    pub const fn with_focus_first(mut self, pid: Option<Pid>) -> Self {
        self.focus_first = pid;
        self
    }

    /// Deprioritizes `slow_pids` so non-slow PIDs are dispatched before them.
    #[must_use]
    pub fn with_slow_pids(mut self, slow_pids: BTreeSet<Pid>) -> Self {
        self.slow_pids = slow_pids;
        self
    }
}

pub struct FrameScheduler<I: WindowIo, C: Clock> {
    shared: Arc<Shared<I, C>>,
}
pub(crate) struct Shared<I, C> {
    pub(crate) io: I,
    pub(crate) clock: C,
    pub(crate) settle: Duration,
    has_panics: AtomicBool,
    poisoned: AtomicBool,
    state: Mutex<State>,
}
/// Lifecycle phase of the frame scheduler driver.
/// Transitions: `Running` -> `Poisoned` (on panic), `Running` | `Poisoned` -> `Shutdown { poisoned }` (on shutdown/drop).
#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DriverPhase {
    #[default]
    Running,
    Poisoned,
    Shutdown {
        poisoned: bool,
    },
}
impl DriverPhase {
    pub(crate) const fn calls_io(self) -> bool {
        matches!(self, Self::Running)
    }
    pub(crate) const fn is_stopped(self) -> bool {
        matches!(self, Self::Shutdown { .. })
    }
    pub(crate) const fn is_poisoned(self) -> bool {
        matches!(self, Self::Poisoned | Self::Shutdown { poisoned: true })
    }
    pub(crate) fn mark_poisoned(&mut self) {
        *self = match *self {
            Self::Running | Self::Poisoned => Self::Poisoned,
            Self::Shutdown { .. } => Self::Shutdown { poisoned: true },
        };
    }
    pub(crate) fn mark_shutdown(&mut self) {
        *self = Self::Shutdown {
            poisoned: self.is_poisoned(),
        };
    }
}

pub(crate) struct BatchAcc {
    pub(crate) pending_pids: BTreeSet<Pid>,
    pub(crate) windows: BTreeSet<WindowId>,
    pub(crate) results: Vec<FrameResult>,
}

#[derive(Default)]
pub(crate) struct State {
    pub(crate) apps: BTreeMap<Pid, App>,
    pub(crate) learned: Learned,
    pub(crate) batches: BTreeMap<u64, BatchAcc>,
    pub(crate) reports: BTreeMap<u64, Report>,
    workers: BTreeMap<Pid, (Sender<()>, JoinHandle<()>)>,
    pub(crate) retired: Vec<JoinHandle<()>>,
    next_batch: u64,
    pub(crate) phase: DriverPhase,
    panics: Vec<DriverPanic>,
    pub(crate) callbacks: usize,
}
impl State {
    pub(crate) const fn calls_io(&self) -> bool {
        self.phase.calls_io()
    }
    fn cancel_all(&mut self) {
        self.apps.values_mut().for_each(App::cancel);
    }
    fn retire(&mut self, pid: Pid) {
        self.retired
            .extend(self.workers.remove(&pid).map(|(_, h)| h));
    }
}
pub(crate) struct Report {
    pub(crate) progress: Option<Progress>,
    pub(crate) completion: Completion,
    pub(crate) delivering: usize,
    pub(crate) held: Option<Vec<FrameResult>>,
}
pub(crate) enum Delivery {
    Progress(u64, Progress, Vec<FrameResult>),
    Complete(Completion, Vec<FrameResult>),
}

impl<I: WindowIo> FrameScheduler<I, SystemClock> {
    #[must_use]
    pub fn new(io: I, settle: Duration) -> Self {
        Self::with_clock(io, SystemClock::new(), settle)
    }
}
impl<I: WindowIo, C: Clock> FrameScheduler<I, C> {
    #[must_use]
    pub fn with_clock(io: I, clock: C, settle: Duration) -> Self {
        Self {
            shared: Arc::new(Shared::new(io, clock, settle)),
        }
    }
    #[must_use]
    pub fn io(&self) -> &I {
        &self.shared.io
    }
    #[must_use]
    pub fn clock(&self) -> &C {
        &self.shared.clock
    }
    #[must_use]
    pub fn minimum_sizes(&self) -> BTreeMap<WindowId, Size> {
        self.shared.lock().learned.minimums.clone()
    }
    /// Returns learned minimum sizes restricted to `ids`.
    #[must_use]
    pub fn minimum_sizes_for(&self, ids: &[WindowId]) -> BTreeMap<WindowId, Size> {
        let s = self.shared.lock();
        ids.iter()
            .filter_map(|&id| s.learned.minimums.get(&id).copied().map(|size| (id, size)))
            .collect()
    }
    pub fn submit(&self, jobs: Vec<FrameJob>) {
        self.submit_with_priority(jobs, &DispatchPriority::default());
    }
    /// Submits `jobs` using `priority` to order per-PID lane dispatch.
    pub fn submit_with_priority(&self, jobs: Vec<FrameJob>, priority: &DispatchPriority) {
        submit(&self.shared, jobs, None, priority);
    }
    pub fn submit_then(
        &self,
        jobs: Vec<FrameJob>,
        completion: impl FnOnce(Vec<FrameResult>) + Send + 'static,
    ) {
        self.submit_then_with_priority(jobs, &DispatchPriority::default(), completion);
    }
    /// Submits `jobs` with a completion callback using `priority` to order per-PID lane dispatch.
    pub fn submit_then_with_priority(
        &self,
        jobs: Vec<FrameJob>,
        priority: &DispatchPriority,
        completion: impl FnOnce(Vec<FrameResult>) + Send + 'static,
    ) {
        self.submit_report(jobs, None, Box::new(completion), priority);
    }
    pub fn submit_with_progress(
        &self,
        jobs: Vec<FrameJob>,
        progress: impl Fn(&[FrameResult]) + Send + Sync + 'static,
        completion: impl FnOnce(Vec<FrameResult>) + Send + 'static,
    ) {
        self.submit_with_progress_and_priority(
            jobs,
            &DispatchPriority::default(),
            progress,
            completion,
        );
    }
    /// Submits `jobs` with progress and completion callbacks using `priority` to order dispatch.
    pub fn submit_with_progress_and_priority(
        &self,
        jobs: Vec<FrameJob>,
        priority: &DispatchPriority,
        progress: impl Fn(&[FrameResult]) + Send + Sync + 'static,
        completion: impl FnOnce(Vec<FrameResult>) + Send + 'static,
    ) {
        self.submit_report(
            jobs,
            Some(Arc::new(progress)),
            Box::new(completion),
            priority,
        );
    }
    fn submit_report(
        &self,
        jobs: Vec<FrameJob>,
        progress: Option<Progress>,
        completion: Completion,
        priority: &DispatchPriority,
    ) {
        let report = Report {
            progress,
            completion,
            delivering: 0,
            held: None,
        };
        submit(&self.shared, jobs, Some(report), priority);
    }
    pub fn step(&self, jobs: Vec<FrameJob>) {
        self.step_with_priority(jobs, &DispatchPriority::default());
    }
    /// Submits animation step `jobs` using `priority` to order per-PID lane dispatch.
    pub fn step_with_priority(&self, jobs: Vec<FrameJob>, priority: &DispatchPriority) {
        let ordered = group_by_pid_ordered(jobs, priority);
        self.enqueue(|s, inline| {
            for (pid, list) in ordered {
                let app = s.apps.entry(pid).or_default();
                for job in list {
                    app.add_step(job);
                }
                wake(&self.shared, s, pid, inline);
            }
        });
        self.shared.clock.notify();
    }
    pub fn forget(&self, id: WindowId) {
        let mut s = self.shared.lock();
        s.learned.forget(id);
        for app in s.apps.values_mut() {
            app.forget_window(id);
        }
        drop(s);
        self.shared.clock.notify();
    }
    pub fn forget_pid(&self, pid: Pid) {
        self.enqueue(|s, inline| {
            if let Some(a) = s.apps.get_mut(&pid) {
                a.queue.push_back(Task::ForgetPid);
                wake(&self.shared, s, pid, inline);
            }
        });
    }
    pub fn forget_minimums(&self) {
        self.shared.lock().learned.clear();
    }
    pub fn cancel(&self) {
        self.shared.lock().cancel_all();
        self.shared.clock.notify();
    }
    #[must_use]
    pub fn outstanding(&self) -> Vec<(Pid, Work)> {
        self.shared
            .lock()
            .apps
            .iter()
            .filter_map(|(&p, a)| a.outstanding().map(|w| (p, w)))
            .collect()
    }
    #[must_use]
    pub fn is_quiet(&self) -> bool {
        let s = self.shared.lock();
        s.apps.values().all(App::is_idle) && s.reports.is_empty() && s.callbacks == 0
    }
    pub fn take_panics(&self) -> Vec<DriverPanic> {
        if !self.shared.has_panics.swap(false, Ordering::AcqRel) {
            return Vec::new();
        }
        std::mem::take(&mut self.shared.lock().panics)
    }
    #[must_use]
    pub fn is_poisoned(&self) -> bool {
        self.shared.poisoned.load(Ordering::Acquire)
    }
    pub fn shutdown(&self) {
        let handles = {
            let mut s = self.shared.lock();
            s.phase.mark_shutdown();
            s.cancel_all();
            let mut h = std::mem::take(&mut s.retired);
            h.extend(std::mem::take(&mut s.workers).into_values().map(|(_, h)| h));
            h
        };
        self.shared.clock.interrupt();
        if !ON_WORKER.with(Cell::get) {
            for h in handles {
                let _joined: thread::Result<()> = h.join();
            }
        }
        let pids: Vec<Pid> = self.shared.lock().apps.keys().copied().collect();
        for pid in pids {
            drain_inline(&self.shared, pid);
        }
    }
    fn enqueue(&self, f: impl FnOnce(&mut State, &mut Vec<Pid>)) {
        let mut inline = Vec::new();
        f(&mut self.shared.lock(), &mut inline);
        for pid in inline {
            drain_inline(&self.shared, pid);
        }
    }
}
impl<I: WindowIo, C: Clock> Drop for FrameScheduler<I, C> {
    fn drop(&mut self) {
        self.shutdown();
    }
}
impl<I, C> Shared<I, C> {
    fn new(io: I, clock: C, settle: Duration) -> Self {
        Self {
            io,
            clock,
            settle,
            has_panics: AtomicBool::new(false),
            poisoned: AtomicBool::new(false),
            state: Mutex::new(State::default()),
        }
    }
    pub(crate) fn lock(&self) -> MutexGuard<'_, State> {
        lock_of(&self.state)
    }
}

fn invoke_cb<I: WindowIo, C: Clock>(shared: &Arc<Shared<I, C>>, site: PanicSite, f: impl FnOnce()) {
    guard(shared, site, f);
    let mut s = shared.lock();
    s.callbacks = s.callbacks.saturating_sub(1);
}

fn group_by_pid_ordered(
    jobs: Vec<FrameJob>,
    priority: &DispatchPriority,
) -> Vec<(Pid, Vec<FrameJob>)> {
    let Some(first_pid) = jobs.first().map(|j| j.pid) else {
        return Vec::new();
    };
    if jobs.iter().all(|j| j.pid == first_pid) {
        return vec![(first_pid, jobs)];
    }
    let mut by_pid: BTreeMap<Pid, Vec<FrameJob>> = BTreeMap::new();
    for job in jobs {
        by_pid.entry(job.pid).or_default().push(job);
    }
    let mut ordered: Vec<(Pid, Vec<FrameJob>)> = by_pid.into_iter().collect();
    if priority.focus_first.is_some() || !priority.slow_pids.is_empty() {
        ordered.sort_unstable_by_key(|(pid, _)| {
            pid_sort_key(*pid, priority.focus_first, &priority.slow_pids)
        });
    }
    ordered
}

fn submit<I: WindowIo, C: Clock>(
    shared: &Arc<Shared<I, C>>,
    jobs: Vec<FrameJob>,
    report: Option<Report>,
    priority: &DispatchPriority,
) {
    let ordered = group_by_pid_ordered(jobs, priority);
    let outcome = {
        let mut s = shared.lock();
        if !s.calls_io() || ordered.is_empty() {
            let Some(report) = report else { return };
            let n = report.progress.as_ref().map_or(0, |_| ordered.len()) + 1;
            s.callbacks = s.callbacks.saturating_add(n);
            Ok((report, ordered))
        } else {
            s.next_batch = s.next_batch.wrapping_add(1);
            let batch = s.next_batch;
            if let Some(r) = report {
                s.reports.insert(batch, r);
            }
            let pending_pids: BTreeSet<Pid> = ordered.iter().map(|(pid, _)| *pid).collect();
            let windows: BTreeSet<WindowId> = ordered
                .iter()
                .flat_map(|(_, list)| list.iter().map(|j| j.id))
                .collect();
            s.batches.insert(
                batch,
                BatchAcc {
                    pending_pids,
                    windows,
                    results: Vec::new(),
                },
            );
            let mut inline = Vec::new();
            for (pid, list) in ordered {
                s.apps.entry(pid).or_default().submit_batch(list, batch);
                wake(shared, &mut s, pid, &mut inline);
            }
            Err(inline)
        }
    };
    match outcome {
        Ok((report, ordered)) => {
            let mut all = Vec::new();
            for (_, list) in ordered {
                let mut out: Vec<FrameResult> = Vec::with_capacity(list.len());
                for job in list {
                    let res = FrameResult {
                        job,
                        target: job.frame,
                        got: None,
                        attempts: Attempts::Skipped,
                    };
                    match out.iter_mut().find(|q| q.job.id == job.id) {
                        Some(q) => *q = res,
                        None => out.push(res),
                    }
                }
                if let Some(p) = &report.progress {
                    invoke_cb(shared, PanicSite::Progress, || p(&out));
                }
                all.extend(out);
            }
            invoke_cb(shared, PanicSite::Completion, || (report.completion)(all));
        }
        Err(inline) => {
            shared.clock.notify();
            for pid in inline {
                drain_inline(shared, pid);
            }
        }
    }
}

fn wake<I: WindowIo, C: Clock>(
    shared: &Arc<Shared<I, C>>,
    s: &mut State,
    pid: Pid,
    inline: &mut Vec<Pid>,
) {
    if !s.calls_io() {
        inline.push(pid);
        return;
    }
    if let Some((tx, _)) = s.workers.get(&pid) {
        if tx.send(()).is_ok() {
            return;
        }
        s.retire(pid);
    }
    let (tx, rx) = mpsc::channel();
    let ws = Arc::clone(shared);
    let Ok(h) = thread::Builder::new()
        .name(format!("gary-wm.frames.{pid}"))
        .spawn(move || work_loop(&ws, pid, &rx))
    else {
        inline.push(pid);
        return;
    };
    if tx.send(()).is_err() {
        inline.push(pid);
    }
    s.workers.insert(pid, (tx, h));
}

fn pop_from(s: &mut State, pid: Pid) -> Option<Task> {
    let app = s.apps.get_mut(&pid)?;
    if app.running.is_some() {
        return None;
    }
    let task = app.queue.pop_front()?;
    if task == Task::Drain {
        app.running = Some(Running::new());
    }
    Some(task)
}

fn drain_inline<I: WindowIo, C: Clock>(shared: &Arc<Shared<I, C>>, pid: Pid) {
    loop {
        let task = pop_from(&mut shared.lock(), pid);
        let Some(task) = task else { return };
        run_task(shared, pid, task);
    }
}

fn work_loop<I: WindowIo, C: Clock>(shared: &Arc<Shared<I, C>>, pid: Pid, rx: &Receiver<()>) {
    ON_WORKER.with(|on| on.set(true));
    loop {
        let next = {
            let mut s = shared.lock();
            if let Some(task) = pop_from(&mut s, pid) {
                Some(task)
            } else {
                let done = s.apps.get(&pid).is_none_or(App::is_done);
                if done {
                    s.apps.remove(&pid);
                }
                if done || s.phase.is_stopped() {
                    s.retire(pid);
                    return;
                }
                None
            }
        };
        if let Some(task) = next {
            run_task(shared, pid, task);
        } else if rx.recv().is_err() {
            drain_inline(shared, pid);
            return;
        }
    }
}

fn run_task<I: WindowIo, C: Clock>(shared: &Arc<Shared<I, C>>, pid: Pid, task: Task) {
    match task {
        Task::ForgetPid => {
            if let Some(a) = shared.lock().apps.get_mut(&pid) {
                a.apply_forget_pid();
            }
        }
        Task::Drain => {
            run_drain(shared, pid);
        }
    }
}

pub(crate) fn deliver<I: WindowIo, C: Clock>(shared: &Arc<Shared<I, C>>, delivery: Delivery) {
    let done = match delivery {
        Delivery::Complete(completion, results) => Some((completion, results)),
        Delivery::Progress(batch, progress, results) => {
            invoke_cb(shared, PanicSite::Progress, || progress(&results));
            let mut s = shared.lock();
            let ready = s.reports.get_mut(&batch).is_some_and(|r| {
                r.delivering = r.delivering.saturating_sub(1);
                r.delivering == 0 && r.held.is_some()
            });
            ready
                .then(|| s.reports.remove(&batch))
                .flatten()
                .and_then(|r| r.held.map(|res| (r.completion, res)))
                .inspect(|_| s.callbacks = s.callbacks.saturating_add(1))
        }
    };
    if let Some((completion, results)) = done {
        invoke_cb(shared, PanicSite::Completion, || completion(results));
    }
}

pub(crate) fn guard<I: WindowIo, C: Clock, T>(
    shared: &Arc<Shared<I, C>>,
    site: PanicSite,
    call: impl FnOnce() -> T,
) -> Option<T> {
    panic::catch_unwind(AssertUnwindSafe(call))
        .map_err(|p| {
            let message = p
                .downcast_ref::<&str>()
                .map(|m| (*m).to_owned())
                .or_else(|| p.downcast_ref::<String>().cloned())
                .unwrap_or_default();
            let mut s = shared.lock();
            s.phase.mark_poisoned();
            s.panics.push(DriverPanic { site, message });
            shared.poisoned.store(true, Ordering::Release);
            shared.has_panics.store(true, Ordering::Release);
            s.cancel_all();
        })
        .ok()
}
