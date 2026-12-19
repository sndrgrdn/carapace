//! Multi-threaded `FrameScheduler` concurrency race model (`before_batch`/`after_batch`
//! pairing, permit revocations, and `learn_minimums` isolation).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gary_wm_frames::driver::{DispatchPriority, FrameScheduler, ManualClock, WindowIo};
use gary_wm_frames::{FrameJob, FrameResult, FrameWrites, WriteState};
use gary_wm_types::{Pid, Point, Rect, Size, WindowId};
use serde::{Deserialize, Serialize};
use tear_host::{Choice, Failure, Host, HostCtx, Hosts, Test, TestInfo, World, parallel_round};

const SCHED_BUG: &str = "drop-after-batch";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SchedAction {
    Submit {
        pid: i32,
        wid: u32,
        x: i32,
        learn: bool,
        focus_first: Option<i32>,
    },
    StepAnim {
        pid: i32,
        wid: u32,
        x: i32,
    },
    Revoke,
    ForgetPid {
        pid: i32,
    },
    ForgetWindow {
        wid: u32,
    },
    SetFlaky {
        flaky: bool,
    },
    SetSlowPid {
        pid: i32,
    },
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct SchedSnap {
    pub poisoned: bool,
    pub permit: u64,
    pub open_batches: i64,
    pub learned_count: usize,
    pub revoked_writes: u64,
}

struct MockIo {
    frames: Mutex<BTreeMap<WindowId, Rect>>,
    open_batches: Mutex<BTreeMap<Pid, i64>>,
    gate: Arc<Mutex<FrameWrites>>,
    revoked_writes: AtomicU64,
    flaky: AtomicBool,
    slow_pid: AtomicI32,
    drop_after_bug: bool,
}

struct SharedIo(Arc<MockIo>);

impl WindowIo for SharedIo {
    fn before_batch(&self, pid: Pid) {
        let mut m = self
            .0
            .open_batches
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *m.entry(pid).or_insert(0) += 1;
    }

    fn after_batch(&self, pid: Pid) {
        if self.0.drop_after_bug {
            return;
        }
        let mut m = self
            .0
            .open_batches
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *m.entry(pid).or_insert(0) -= 1;
    }

    fn alive(&self, _pid: Pid) -> bool {
        true
    }

    fn read(&self, job: &FrameJob) -> Option<Rect> {
        let m = self.0.frames.lock().unwrap_or_else(|e| e.into_inner());
        m.get(&job.id).copied()
    }

    fn write(
        &self,
        job: &FrameJob,
        _previous: Option<Rect>,
    ) -> gary_wm_frames::driver::WriteOutcome {
        if self.0.slow_pid.load(Ordering::Acquire) == job.pid.get() {
            #[expect(
                clippy::disallowed_methods,
                reason = "simulated slow-app AX latency for concurrent per-PID dispatch isolation"
            )]
            std::thread::sleep(Duration::from_millis(2));
        }
        if let Some(p) = job.permit {
            let allowed = self
                .0
                .gate
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .allows(p);
            if !allowed {
                self.0.revoked_writes.fetch_add(1, Ordering::AcqRel);
                return gary_wm_frames::driver::WriteOutcome::Skipped;
            }
        }
        if self.0.flaky.load(Ordering::Acquire) {
            let clamped = Rect::new(
                job.frame.origin.x,
                job.frame.origin.y,
                (job.frame.size.width + 60.0).max(200.0),
                (job.frame.size.height + 60.0).max(200.0),
            );
            let mut m = self.0.frames.lock().unwrap_or_else(|e| e.into_inner());
            m.insert(job.id, clamped);
            return gary_wm_frames::driver::WriteOutcome::Applied;
        }
        let mut m = self.0.frames.lock().unwrap_or_else(|e| e.into_inner());
        m.insert(job.id, job.frame);
        gary_wm_frames::driver::WriteOutcome::Applied
    }

    fn step_write(&self, job: &FrameJob) {
        let _ = self.write(job, None);
    }

    fn move_window(&self, job: &FrameJob) {
        let _ = self.write(job, None);
    }
}

pub struct SchedApp {
    sched: FrameScheduler<SharedIo, ManualClock>,
    io: Arc<MockIo>,
    gate: Arc<Mutex<FrameWrites>>,
    ever_learned: Mutex<BTreeSet<WindowId>>,
    foreign_batch_results: Arc<AtomicU64>,
}

impl SchedApp {
    fn open_fresh(bug_enabled: bool) -> Self {
        let gate = Arc::new(Mutex::new(FrameWrites::new()));
        let io = Arc::new(MockIo {
            frames: Mutex::new(BTreeMap::new()),
            open_batches: Mutex::new(BTreeMap::new()),
            gate: Arc::clone(&gate),
            revoked_writes: AtomicU64::new(0),
            flaky: AtomicBool::new(false),
            slow_pid: AtomicI32::new(0),
            drop_after_bug: bug_enabled,
        });
        let sched = FrameScheduler::with_clock(
            SharedIo(Arc::clone(&io)),
            ManualClock::new(),
            Duration::ZERO,
        );
        Self {
            sched,
            io,
            gate,
            ever_learned: Mutex::new(BTreeSet::new()),
            foreign_batch_results: Arc::new(AtomicU64::new(0)),
        }
    }

    fn snap(&self) -> SchedSnap {
        let open_sum: i64 = self
            .io
            .open_batches
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .copied()
            .sum();
        let generation = self
            .gate
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .generation();
        SchedSnap {
            poisoned: self.sched.is_poisoned(),
            permit: generation,
            open_batches: open_sum,
            learned_count: self.sched.minimum_sizes().len(),
            revoked_writes: self.io.revoked_writes.load(Ordering::Acquire),
        }
    }

    fn run_one(&self, action: SchedAction) -> SchedSnap {
        match action {
            SchedAction::Submit {
                pid,
                wid,
                x,
                learn,
                focus_first,
            } => {
                let p = Pid::new(pid).unwrap_or(Pid::ONE);
                let w = WindowId::new(wid).unwrap_or_else(|| WindowId::new(1).expect("wid 1"));
                let permit = self.gate.lock().unwrap_or_else(|e| e.into_inner()).permit();
                let frame = Rect::new(f64::from(x), 40.0, 400.0, 300.0);
                if learn {
                    self.ever_learned
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(w);
                }
                let mut job = FrameJob::new(p, w, frame).with_learn_minimums(learn);
                if let Some(perm) = permit {
                    job = job.with_permit(perm);
                }
                let prio = DispatchPriority::new().with_focus_first(focus_first.and_then(Pid::new));
                let foreign = Arc::clone(&self.foreign_batch_results);
                self.sched.submit_then_with_priority(
                    vec![job],
                    &prio,
                    Box::new(move |res: Vec<FrameResult>| {
                        if res.iter().any(|r| r.job.id != w) {
                            foreign.fetch_add(1, Ordering::AcqRel);
                        }
                    }),
                );
            }
            SchedAction::StepAnim { pid, wid, x } => {
                let p = Pid::new(pid).unwrap_or(Pid::ONE);
                let w = WindowId::new(wid).unwrap_or_else(|| WindowId::new(1).expect("wid 1"));
                let permit = self.gate.lock().unwrap_or_else(|e| e.into_inner()).permit();
                let frame = Rect::new(f64::from(x), 40.0, 400.0, 300.0);
                let mut job = FrameJob::new(p, w, frame).with_learn_minimums(false);
                if let Some(perm) = permit {
                    job = job.with_permit(perm);
                }
                self.sched
                    .step_with_priority(vec![job], &DispatchPriority::new());
            }
            SchedAction::Revoke => {
                let mut g = self.gate.lock().unwrap_or_else(|e| e.into_inner());
                let next = match g.state() {
                    WriteState::Layout => WriteState::Restoration,
                    WriteState::Restoration | WriteState::Overview => WriteState::Layout,
                };
                g.transition(next);
                drop(g);
                self.sched.cancel();
            }
            SchedAction::ForgetPid { pid } => {
                if let Some(p) = Pid::new(pid) {
                    self.sched.forget_pid(p);
                }
            }
            SchedAction::ForgetWindow { wid } => {
                if let Some(w) = WindowId::new(wid) {
                    self.sched.forget(w);
                }
            }
            SchedAction::SetFlaky { flaky } => {
                self.io.flaky.store(flaky, Ordering::Release);
            }
            SchedAction::SetSlowPid { pid } => {
                self.io.slow_pid.store(pid, Ordering::Release);
            }
        }
        self.snap()
    }
}

pub struct SchedHost;

impl Host for SchedHost {
    type App = SchedApp;
    type Action = SchedAction;
    type Reply = SchedSnap;
    type Snap = SchedSnap;

    fn open(&self, ctx: &HostCtx) -> Result<SchedApp, Failure> {
        Ok(SchedApp::open_fresh(ctx.bug.as_deref() == Some(SCHED_BUG)))
    }

    fn act(
        &self,
        app: &mut SchedApp,
        action: SchedAction,
        _ctx: &HostCtx,
    ) -> Result<SchedSnap, Failure> {
        Ok(app.run_one(action))
    }

    fn round(
        &self,
        app: &mut SchedApp,
        actions: Vec<SchedAction>,
        _ctx: &HostCtx,
    ) -> Result<Vec<SchedSnap>, Failure> {
        parallel_round(app, actions, |a, act| Ok(a.run_one(act)))
    }

    #[expect(
        clippy::disallowed_methods,
        reason = "multithreaded FrameScheduler test driver waits for worker threads to drain"
    )]
    fn settle(&self, app: &mut SchedApp, _ctx: &HostCtx) -> Result<(), String> {
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while !app.sched.is_quiet() {
            if std::time::Instant::now() >= deadline {
                return Err("FrameScheduler did not reach quiet within 3s".to_owned());
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        Ok(())
    }

    fn observe(&self, app: &SchedApp, _ctx: &HostCtx) -> Option<SchedSnap> {
        Some(app.snap())
    }

    fn close(&self, app: SchedApp, _ctx: &HostCtx) {
        app.sched.shutdown();
    }
}

pub struct FrameSchedulerRaceTest;

impl Test for FrameSchedulerRaceTest {
    type State = ();
    type Action = SchedAction;

    fn info(&self) -> TestInfo {
        TestInfo {
            id: "frame-scheduler-race".to_owned(),
            description: Some(
                "Multi-threaded FrameScheduler concurrency race model (batch pairing, revocations, minimums)"
                    .to_owned(),
            ),
            max_steps: Some(20),
            bug: Some(SCHED_BUG.to_owned()),
            services: None,
            hosts: vec!["sched".to_owned()],
            concurrency: Some(3),
            allow_pending: None,
            processes: None,
            cover: None,
        }
    }

    fn hosts(&self) -> Hosts {
        Hosts::new().host("sched", SchedHost)
    }

    fn state(&self) {}

    fn choices(&self, _w: &World<'_, ()>) -> Vec<Choice<SchedAction>> {
        let mut c = Vec::new();
        for pid in 1..=3 {
            for wid in 1..=3 {
                c.push(
                    Choice::exact(SchedAction::Submit {
                        pid,
                        wid,
                        x: (wid as i32) * 100,
                        learn: true,
                        focus_first: Some(pid),
                    })
                    .weight(2),
                );
                c.push(Choice::exact(SchedAction::Submit {
                    pid,
                    wid,
                    x: 1510,
                    learn: false,
                    focus_first: None,
                }));
                c.push(Choice::exact(SchedAction::StepAnim {
                    pid,
                    wid,
                    x: (wid as i32) * 50,
                }));
            }
            c.push(Choice::exact(SchedAction::Submit {
                pid,
                wid: 4,
                x: 1510,
                learn: false,
                focus_first: None,
            }));
            c.push(Choice::exact(SchedAction::StepAnim {
                pid,
                wid: 4,
                x: 200,
            }));
            c.push(Choice::exact(SchedAction::ForgetPid { pid }));
        }
        for wid in 1..=4 {
            c.push(Choice::exact(SchedAction::ForgetWindow { wid }));
        }
        c.push(Choice::exact(SchedAction::Revoke));
        c.push(Choice::exact(SchedAction::SetFlaky { flaky: true }));
        c.push(Choice::exact(SchedAction::SetFlaky { flaky: false }));
        c.push(Choice::exact(SchedAction::SetSlowPid { pid: 1 }));
        c.push(Choice::exact(SchedAction::SetSlowPid { pid: 0 }));
        c
    }

    fn act(&self, w: &mut World<'_, ()>, action: SchedAction) -> Result<(), Failure> {
        w.send("sched", action);
        Ok(())
    }

    fn check(&self, w: &World<'_, ()>) -> Result<(), Failure> {
        let app = w.app::<SchedApp>("sched");
        if app.sched.is_poisoned() {
            return Err(Failure::assert("not-poisoned", "FrameScheduler poisoned"));
        }
        let batches = app
            .io
            .open_batches
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        for (&pid, &bal) in batches.iter() {
            if bal != 0 {
                return Err(Failure::assert(
                    "before-after-paired",
                    format!("unbalanced before/after_batch for {pid:?}: balance={bal}"),
                ));
            }
        }
        let mins = app.sched.minimum_sizes();
        let ever_learned = app.ever_learned.lock().unwrap_or_else(|e| e.into_inner());
        for (&wid, &sz) in &mins {
            if !ever_learned.contains(&wid) {
                return Err(Failure::assert(
                    "no-parking-minimums",
                    format!("non-learning window {wid:?} polluted learned minimums: {sz:?}"),
                ));
            }
        }
        let foreign = app.foreign_batch_results.load(Ordering::Acquire);
        if foreign != 0 {
            return Err(Failure::assert(
                "batch-result-isolation",
                format!("completion callback received {foreign} foreign-window result(s)"),
            ));
        }
        let _ = (Point::ZERO, Size::ZERO);
        Ok(())
    }
}
