#![cfg(test)]

use std::collections::BTreeMap;
use std::sync::{Mutex, mpsc};
use std::time::Duration;

use gary_wm_frames::driver::{FrameScheduler, ManualClock, WindowIo};
use gary_wm_frames::{
    AnimationClock, Attempts, FrameJob, FrameRecovery, FrameResult, FrameWrites, LatestPasses,
    MAX_STEP_SECS, RestoreProblem, WriteState,
};
use gary_wm_types::{Pid, Rect, Size, WindowId};

const HANG: Duration = Duration::from_secs(30);

type Sched = FrameScheduler<FakeIo, ManualClock>;

fn w(id: u32) -> WindowId {
    WindowId::new(id).unwrap()
}
fn job(pid: i32, id: u32, frame: Rect) -> FrameJob {
    FrameJob::new(Pid::new(pid).unwrap(), w(id), frame)
}
fn rect(x: f64, width: f64) -> Rect {
    Rect::new(x, 0.0, width, 100.0)
}
fn scheduler(min_width: f64, panics: Option<u32>, settle: Duration) -> Sched {
    let io = FakeIo {
        min_width,
        panics: panics.map(w),
        ..FakeIo::default()
    };
    FrameScheduler::with_clock(io, ManualClock::new(), settle)
}

#[derive(Default)]
struct FakeIo {
    frames: Mutex<BTreeMap<WindowId, Rect>>,
    writes: Mutex<BTreeMap<(Pid, WindowId, u64), usize>>,
    calls: Mutex<Vec<(&'static str, f64)>>,
    min_width: f64,
    panics: Option<WindowId>,
}
impl WindowIo for FakeIo {
    fn alive(&self, _: Pid) -> bool {
        true
    }
    fn read(&self, j: &FrameJob) -> Option<Rect> {
        self.frames.lock().unwrap().get(&j.id).map(|&f| Rect {
            origin: f.origin,
            size: f.size.grown_to(Size::new(self.min_width, 0.0)),
        })
    }
    fn write(&self, j: &FrameJob, _: Option<Rect>) -> gary_wm_frames::driver::WriteOutcome {
        assert_ne!(Some(j.id), self.panics, "write panicked");
        let k = (j.pid, j.id, j.frame.min_x().to_bits());
        *self.writes.lock().unwrap().entry(k).or_default() += 1;
        self.frames.lock().unwrap().insert(j.id, j.frame);
        gary_wm_frames::driver::WriteOutcome::Applied
    }
    fn step_write(&self, j: &FrameJob) {
        self.calls.lock().unwrap().push(("write", j.frame.min_x()));
    }
    fn move_window(&self, j: &FrameJob) {
        self.calls.lock().unwrap().push(("move", j.frame.min_x()));
    }
}

fn submit_rx(s: &Sched, jobs: Vec<FrameJob>) -> mpsc::Receiver<Vec<FrameResult>> {
    let (tx, rx) = mpsc::channel();
    s.submit_then(jobs, move |r| tx.send(r).unwrap());
    rx
}

fn run_batch(s: &Sched, jobs: Vec<FrameJob>) -> Vec<FrameResult> {
    let rx = submit_rx(s, jobs);
    loop {
        if let Ok(r) = rx.try_recv() {
            return r;
        }
        if let Some(d) = s.clock().next_deadline(Duration::from_millis(5)) {
            s.clock().advance_to(d);
        }
    }
}

#[test]
fn learned_minimums_steps_and_plain_types() {
    let s = scheduler(500.0, None, Duration::ZERO);
    run_batch(&s, vec![job(1, 3, rect(0.0, 300.0))]);
    assert!(s.minimum_sizes().is_empty());
    run_batch(&s, vec![job(1, 3, rect(0.0, 400.0))]);
    assert_eq!(s.minimum_sizes().get(&w(3)), Some(&Size::new(500.0, 0.0)));

    let stepper = scheduler(0.0, None, Duration::ZERO);
    for (x, width) in [(0.0, 100.0), (10.0, 100.0), (20.0, 200.0)] {
        stepper.step(vec![job(1, 1, rect(x, width))]);
        while !stepper.is_quiet() {
            std::thread::yield_now();
        }
    }
    assert_eq!(
        *stepper.io().calls.lock().unwrap(),
        [("write", 0.0), ("move", 10.0), ("write", 20.0)]
    );

    let target = Rect::new(0.0, 0.0, 100.0, 100.0);
    let mk = |by: f64| FrameResult {
        job: job(1, 1, target),
        target,
        got: Some(Rect::new(by, by, 100.0, 100.0)),
        attempts: Attempts::Skipped,
    };
    assert!(mk(2.0).matched() && mk(-2.0).matched() && !mk(2.5).matched() && !mk(0.0).written());

    let mut writes = FrameWrites::new();
    let p0 = writes.permit().unwrap();
    assert!(
        writes.allows(p0)
            && writes.transition(WriteState::Overview)
            && writes.permit().is_none()
            && !writes.allows(p0)
            && writes.transition(WriteState::Restoration)
            && writes.check_invariants().is_ok()
    );

    let mut passes = LatestPasses::new();
    let (a, b) = (passes.begin(&[w(1)]), passes.begin(&[w(1)]));
    assert!(!passes.is_latest(a, &[w(1)]) && passes.is_latest(b, &[w(1)]));

    let mut rec = FrameRecovery::new();
    assert!((0..3).all(|_| rec.should_reapply(target, false, true)));
    assert!(!rec.should_reapply(target, false, true));
    assert_eq!(
        RestoreProblem::NoAnswer { seconds: 5 }.to_string(),
        "no answer within 5 s"
    );
}

#[test]
fn driver_shutdown_and_panic_poisoning() {
    let s = scheduler(0.0, None, Duration::from_millis(100));
    let rx = submit_rx(&s, vec![job(1, 10, rect(0.0, 100.0))]);
    s.clock().next_deadline(HANG).unwrap();
    s.shutdown();
    assert_eq!(rx.try_recv().unwrap()[0].attempts, Attempts::Written);

    let rx = submit_rx(
        &s,
        vec![job(1, 10, rect(0.0, 100.0)), job(1, 10, rect(7.0, 100.0))],
    );
    let r = rx.try_recv().unwrap();
    assert_eq!(
        (r.len(), r[0].job.frame.min_x(), r[0].attempts),
        (1, 7.0, Attempts::Skipped)
    );
    assert!(s.is_quiet());

    let p = scheduler(0.0, Some(70), Duration::ZERO);
    let r = submit_rx(&p, vec![job(7, 70, rect(0.0, 100.0))])
        .recv_timeout(HANG)
        .unwrap();
    assert!(p.is_poisoned() && p.take_panics().len() == 1 && r[0].attempts == Attempts::Skipped);
}

#[test]
fn animation_clock_laws() {
    let frame = 1.0 / 60.0;
    let mut clock = AnimationClock::new();
    assert_eq!(clock.advance(1000.0, frame), frame);

    let mut immediate = AnimationClock::new();
    assert_eq!(immediate.advance(1000.0, frame), frame);
    assert_eq!(immediate.advance(1_000.007_812_5, frame), 0.007_812_5);
    assert_eq!(immediate.advance(1_000.023_437_5, frame), 0.015_625);

    let mut backward = AnimationClock::new();
    assert_eq!(backward.advance(1000.0, frame), frame);
    assert_eq!(backward.advance(999.992_187_5, frame), 0.0);
    assert_eq!(backward.advance(1_000.015_625, frame), 0.015_625);

    let mut stalled = AnimationClock::new();
    let _ = stalled.advance(1000.0, frame);
    assert_eq!(stalled.advance(1005.0, frame), MAX_STEP_SECS);
    assert_eq!(stalled.advance(1_005.015_625, frame), 0.015_625);

    let mut fresh = AnimationClock::new();
    assert_eq!(fresh.advance(1000.0, 1.0), MAX_STEP_SECS);
}

struct Gate {
    entered: mpsc::Sender<()>,
    release: Mutex<mpsc::Receiver<()>>,
}

#[derive(Default)]
struct GatedIo {
    inner: FakeIo,
    before_gate: Mutex<Option<Gate>>,
    read_gate: Mutex<Option<(WindowId, Gate)>>,
}

impl WindowIo for GatedIo {
    fn before_batch(&self, _: Pid) {
        if let Some(g) = self.before_gate.lock().unwrap().take() {
            g.entered.send(()).unwrap();
            g.release.lock().unwrap().recv_timeout(HANG).unwrap();
        }
    }
    fn alive(&self, pid: Pid) -> bool {
        self.inner.alive(pid)
    }
    fn read(&self, j: &FrameJob) -> Option<Rect> {
        let take = {
            let mut slot = self.read_gate.lock().unwrap();
            slot.as_ref()
                .is_some_and(|(id, _)| *id == j.id)
                .then(|| slot.take().unwrap().1)
        };
        if let Some(g) = take {
            g.entered.send(()).unwrap();
            g.release.lock().unwrap().recv_timeout(HANG).unwrap();
        }
        self.inner.read(j)
    }
    fn write(&self, j: &FrameJob, current: Option<Rect>) -> gary_wm_frames::driver::WriteOutcome {
        self.inner.write(j, current)
    }
    fn step_write(&self, j: &FrameJob) {
        self.inner.step_write(j);
    }
    fn move_window(&self, j: &FrameJob) {
        self.inner.move_window(j);
    }
}

fn gate_pair() -> (Gate, mpsc::Receiver<()>, mpsc::Sender<()>) {
    let (e_tx, e_rx) = mpsc::channel();
    let (r_tx, r_rx) = mpsc::channel();
    (
        Gate {
            entered: e_tx,
            release: Mutex::new(r_rx),
        },
        e_rx,
        r_tx,
    )
}

#[test]
fn forget_drops_queued_work_and_unwritten_keeps_candidate() {
    let s = FrameScheduler::with_clock(
        GatedIo {
            inner: FakeIo {
                min_width: 500.0,
                ..FakeIo::default()
            },
            ..GatedIo::default()
        },
        ManualClock::new(),
        Duration::ZERO,
    );

    let (gate, entered, release) = gate_pair();
    *s.io().read_gate.lock().unwrap() = Some((w(99), gate));
    let (done_tx, done_rx) = mpsc::channel();
    s.submit_then(vec![job(1, 99, rect(0.0, 100.0))], move |r| {
        done_tx.send(r).unwrap()
    });
    entered.recv_timeout(HANG).unwrap();
    let (queued_tx, queued_rx) = mpsc::channel();
    s.submit_then(vec![job(1, 10, rect(0.0, 100.0))], move |r| {
        queued_tx.send(r).unwrap()
    });
    s.step(vec![job(1, 10, rect(10.0, 100.0))]);
    s.forget(w(10));
    release.send(()).unwrap();
    done_rx.recv_timeout(HANG).unwrap();
    assert!(queued_rx.recv_timeout(HANG).unwrap().is_empty());
    assert!(s.io().inner.calls.lock().unwrap().is_empty());
    assert!(
        !s.io()
            .inner
            .writes
            .lock()
            .unwrap()
            .keys()
            .any(|&(_, id, _)| id == w(10))
    );

    s.step(vec![job(1, 10, rect(15.0, 100.0))]);
    while !s.is_quiet() {
        std::thread::yield_now();
    }
    assert_eq!(*s.io().inner.calls.lock().unwrap(), [("write", 15.0)]);

    let (tx1, rx1) = mpsc::channel();
    s.submit_then(vec![job(1, 20, rect(0.0, 100.0))], move |r| {
        tx1.send(r).unwrap()
    });
    rx1.recv_timeout(HANG).unwrap();
    assert!(s.minimum_sizes().is_empty());

    let (bgate, bentered, brelease) = gate_pair();
    *s.io().before_gate.lock().unwrap() = Some(bgate);
    let (tx2, rx2) = mpsc::channel();
    s.submit_then(vec![job(1, 20, rect(0.0, 200.0))], move |r| {
        tx2.send(r).unwrap()
    });
    bentered.recv_timeout(HANG).unwrap();
    s.cancel();
    brelease.send(()).unwrap();
    let cancelled = rx2.recv_timeout(HANG).unwrap();
    assert_eq!(cancelled[0].attempts, Attempts::Skipped);

    let (tx3, rx3) = mpsc::channel();
    s.submit_then(vec![job(1, 20, rect(0.0, 250.0))], move |r| {
        tx3.send(r).unwrap()
    });
    rx3.recv_timeout(HANG).unwrap();
    assert_eq!(s.minimum_sizes().get(&w(20)), Some(&Size::new(500.0, 0.0)));

    let s2 = scheduler(500.0, None, Duration::from_millis(100));
    let rx = submit_rx(&s2, vec![job(1, 30, rect(0.0, 100.0))]);
    loop {
        let count = s2
            .io()
            .writes
            .lock()
            .unwrap()
            .get(&(Pid::new(1).unwrap(), w(30), 0.0_f64.to_bits()))
            .copied()
            .unwrap_or(0);
        if count >= 2 {
            break;
        }
        if let Some(d) = s2.clock().next_deadline(Duration::from_millis(5)) {
            s2.clock().advance_to(d);
        }
    }
    s2.forget(w(30));
    loop {
        if rx.try_recv().is_ok() {
            break;
        }
        if let Some(d) = s2.clock().next_deadline(Duration::from_millis(5)) {
            s2.clock().advance_to(d);
        }
    }
    run_batch(&s2, vec![job(1, 30, rect(0.0, 200.0))]);
    assert!(s2.minimum_sizes().is_empty());
}

#[test]
fn coalesced_batches_do_not_leak_results_across_windows() {
    let s = FrameScheduler::with_clock(
        GatedIo {
            inner: FakeIo::default(),
            ..GatedIo::default()
        },
        ManualClock::new(),
        Duration::ZERO,
    );

    let (gate, entered, release) = gate_pair();
    *s.io().read_gate.lock().unwrap() = Some((w(1), gate));
    let (blocker_tx, blocker_rx) = mpsc::channel();
    s.submit_then(vec![job(1, 1, rect(0.0, 100.0))], move |r| {
        blocker_tx.send(r).unwrap()
    });
    entered.recv_timeout(HANG).unwrap();

    // Queue two disjoint batches on the same PID so they coalesce into a single drain.
    let (a_tx, a_rx) = mpsc::channel();
    let (b_tx, b_rx) = mpsc::channel();
    s.submit_then(vec![job(1, 2, rect(10.0, 100.0))], move |r| {
        a_tx.send(r).unwrap()
    });
    s.submit_then(vec![job(1, 3, rect(20.0, 100.0))], move |r| {
        b_tx.send(r).unwrap()
    });
    release.send(()).unwrap();

    let blocker_res = blocker_rx.recv_timeout(HANG).unwrap();
    let a_res = a_rx.recv_timeout(HANG).unwrap();
    let b_res = b_rx.recv_timeout(HANG).unwrap();

    assert_eq!(
        blocker_res.iter().map(|r| r.job.id).collect::<Vec<_>>(),
        vec![w(1)]
    );
    assert_eq!(
        a_res.iter().map(|r| r.job.id).collect::<Vec<_>>(),
        vec![w(2)]
    );
    assert_eq!(
        b_res.iter().map(|r| r.job.id).collect::<Vec<_>>(),
        vec![w(3)]
    );
}
