#![cfg(test)]

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use gary_wm_frames::driver::{
    DispatchPriority, FrameScheduler, IoCall, ManualClock, PanicSite, WindowIo,
};
use gary_wm_frames::{
    Attempts, FrameJob, FrameResult, Responsiveness, SLOW_LANE_THRESHOLD_MS, Time, dispatch_order,
};
use gary_wm_types::{Pid, Rect, WindowId};

const HANG: Duration = Duration::from_secs(30);

fn pid(raw: i32) -> Pid {
    Pid::new(raw).unwrap()
}

fn wid(raw: u32) -> WindowId {
    WindowId::new(raw).unwrap()
}

fn job(p: i32, id: u32, frame: Rect) -> FrameJob {
    FrameJob::new(pid(p), wid(id), frame)
}

#[test]
fn dispatch_order_exact_cases() {
    let empty: BTreeSet<Pid> = BTreeSet::new();
    assert!(dispatch_order(&[], None, &empty).is_empty());
    assert!(dispatch_order(&[], Some(pid(1)), &empty).is_empty());

    let pids = [pid(5), pid(2), pid(4), pid(1), pid(3), pid(2)];
    let slow: BTreeSet<Pid> = [pid(2), pid(4)].into_iter().collect();

    assert_eq!(
        dispatch_order(&pids, None, &slow),
        vec![pid(1), pid(3), pid(5), pid(2), pid(4)]
    );
    assert_eq!(
        dispatch_order(&pids, Some(pid(5)), &slow),
        vec![pid(5), pid(1), pid(3), pid(2), pid(4)]
    );
    assert_eq!(
        dispatch_order(&pids, Some(pid(4)), &slow),
        vec![pid(4), pid(1), pid(3), pid(5), pid(2)]
    );
    assert_eq!(
        dispatch_order(&pids, Some(pid(99)), &slow),
        vec![pid(1), pid(3), pid(5), pid(2), pid(4)]
    );
}

#[test]
fn responsiveness_slow_pids_tracks_ewma_and_forget() {
    let mut r = Responsiveness::new();
    let (fast, slow_a, slow_b) = (pid(1), pid(2), pid(3));
    let t0 = Time::from_duration(Duration::from_secs(1));

    assert!(r.slow_pids().is_empty());

    r.record_call(fast, t0, Duration::from_millis(5), false);
    assert!(r.slow_pids().is_empty());

    for _ in 0..8 {
        r.record_call(slow_a, t0, Duration::from_millis(500), false);
    }
    assert_eq!(r.ewma_ms(slow_a), Some(SLOW_LANE_THRESHOLD_MS));
    assert_eq!(r.slow_pids(), [slow_a].into_iter().collect());

    for _ in 0..10 {
        r.record_call(slow_b, t0, Duration::from_millis(600), true);
    }
    assert_eq!(r.slow_pids(), [slow_a, slow_b].into_iter().collect());

    for _ in 0..5 {
        r.record_call(slow_a, t0, Duration::from_millis(1), false);
    }
    assert!(!r.is_slow(slow_a));
    assert_eq!(r.slow_pids(), [slow_b].into_iter().collect());

    r.forget_pid(slow_b);
    assert!(r.slow_pids().is_empty());
}

struct Gate {
    entered: mpsc::Sender<()>,
    release: Mutex<mpsc::Receiver<()>>,
}

#[derive(Default)]
struct TraceIo {
    events: Mutex<Vec<(&'static str, Pid)>>,
    frames: Mutex<BTreeMap<WindowId, Rect>>,
    before_gate: Mutex<Option<Gate>>,
    panic_before: Option<Pid>,
    panic_write: Option<WindowId>,
}

impl WindowIo for TraceIo {
    fn before_batch(&self, p: Pid) {
        self.events.lock().unwrap().push(("before", p));
        assert_ne!(Some(p), self.panic_before, "before_batch panicked");
        if let Some(gate) = self.before_gate.lock().unwrap().take() {
            gate.entered.send(()).unwrap();
            gate.release.lock().unwrap().recv_timeout(HANG).unwrap();
        }
    }
    fn after_batch(&self, p: Pid) {
        self.events.lock().unwrap().push(("after", p));
    }
    fn alive(&self, p: Pid) -> bool {
        self.events.lock().unwrap().push(("alive", p));
        true
    }
    fn read(&self, j: &FrameJob) -> Option<Rect> {
        self.events.lock().unwrap().push(("read", j.pid));
        self.frames.lock().unwrap().get(&j.id).copied()
    }
    fn write(&self, j: &FrameJob, _: Option<Rect>) -> gary_wm_frames::driver::WriteOutcome {
        self.events.lock().unwrap().push(("write", j.pid));
        assert_ne!(Some(j.id), self.panic_write, "write panicked");
        self.frames.lock().unwrap().insert(j.id, j.frame);
        gary_wm_frames::driver::WriteOutcome::Applied
    }
    fn step_write(&self, j: &FrameJob) {
        self.events.lock().unwrap().push(("step_write", j.pid));
    }
    fn move_window(&self, j: &FrameJob) {
        self.events.lock().unwrap().push(("move", j.pid));
    }
}

fn run_trace_batch(
    sched: &FrameScheduler<TraceIo, ManualClock>,
    jobs: Vec<FrameJob>,
    priority: &DispatchPriority,
) -> Vec<FrameResult> {
    let (tx, rx) = mpsc::channel();
    sched.submit_then_with_priority(jobs, priority, move |r| tx.send(r).unwrap());
    rx.recv_timeout(HANG).unwrap()
}

fn events_for(sched: &FrameScheduler<TraceIo, ManualClock>, p: Pid) -> Vec<&'static str> {
    sched
        .io()
        .events
        .lock()
        .unwrap()
        .iter()
        .filter(|(_, ep)| *ep == p)
        .map(|(ev, _)| *ev)
        .collect()
}

fn count_ev(events: &[&str], name: &str) -> usize {
    events.iter().filter(|&&e| e == name).count()
}

#[test]
fn lazy_before_batch_skips_noop_batches_and_pairs_on_writes() {
    let target_a = Rect::new(0.0, 0.0, 400.0, 300.0);
    let target_b = Rect::new(400.0, 0.0, 400.0, 300.0);

    let io = TraceIo::default();
    io.frames.lock().unwrap().insert(wid(10), target_a);
    io.frames
        .lock()
        .unwrap()
        .insert(wid(11), Rect::new(400.5, 0.5, 399.5, 300.5));
    let sched = FrameScheduler::with_clock(io, ManualClock::new(), Duration::ZERO);

    let results = run_trace_batch(
        &sched,
        vec![job(1, 10, target_a), job(1, 11, target_b)],
        &DispatchPriority::default(),
    );
    assert_eq!(results.len(), 2);
    assert!(
        results
            .iter()
            .all(|r| r.attempts == Attempts::Skipped && r.matched())
    );
    let seq = events_for(&sched, pid(1));
    assert_eq!(
        (
            count_ev(&seq, "before"),
            count_ev(&seq, "after"),
            count_ev(&seq, "write")
        ),
        (0, 0, 0)
    );
    assert_eq!(seq, ["read", "read", "alive"]);

    sched.io().events.lock().unwrap().clear();
    let moved_b = Rect::new(500.0, 0.0, 400.0, 300.0);
    let results = run_trace_batch(
        &sched,
        vec![job(1, 10, target_a), job(1, 11, moved_b)],
        &DispatchPriority::default(),
    );
    assert_eq!(results[0].attempts, Attempts::Skipped);
    assert_eq!(results[1].attempts, Attempts::Written);
    let seq = events_for(&sched, pid(1));
    assert_eq!(
        (
            count_ev(&seq, "before"),
            count_ev(&seq, "after"),
            count_ev(&seq, "write")
        ),
        (1, 1, 1)
    );
    assert_eq!(
        seq.get(0..4),
        Some(&["read", "read", "before", "write"][..])
    );

    sched.io().events.lock().unwrap().clear();
    let multi = run_trace_batch(
        &sched,
        vec![job(1, 10, target_a), job(2, 20, target_b)],
        &DispatchPriority::default(),
    );
    assert_eq!(multi.len(), 2);
    let p1 = events_for(&sched, pid(1));
    let p2 = events_for(&sched, pid(2));
    assert_eq!((count_ev(&p1, "before"), count_ev(&p1, "after")), (0, 0));
    assert_eq!((count_ev(&p2, "before"), count_ev(&p2, "after")), (1, 1));

    let empty = run_trace_batch(&sched, Vec::new(), &DispatchPriority::default());
    assert!(empty.is_empty());

    let before_panicker = FrameScheduler::with_clock(
        TraceIo {
            panic_before: Some(pid(3)),
            ..TraceIo::default()
        },
        ManualClock::new(),
        Duration::ZERO,
    );
    let res = run_trace_batch(
        &before_panicker,
        vec![job(3, 30, target_a)],
        &DispatchPriority::default(),
    );
    assert_eq!(res[0].attempts, Attempts::Skipped);
    assert!(before_panicker.is_poisoned());
    let panics = before_panicker.take_panics();
    assert_eq!(panics.len(), 1);
    assert_eq!(
        panics[0].site,
        PanicSite::Io {
            pid: pid(3),
            call: IoCall::BeforeBatch,
        }
    );
    let p3 = events_for(&before_panicker, pid(3));
    assert_eq!(
        (
            count_ev(&p3, "before"),
            count_ev(&p3, "after"),
            count_ev(&p3, "write")
        ),
        (1, 0, 0)
    );

    let step_cancel =
        FrameScheduler::with_clock(TraceIo::default(), ManualClock::new(), Duration::ZERO);
    let ((e_tx, e_rx), (r_tx, r_rx)) = (mpsc::channel(), mpsc::channel());
    *step_cancel.io().before_gate.lock().unwrap() = Some(Gate {
        entered: e_tx,
        release: Mutex::new(r_rx),
    });
    step_cancel.step(vec![job(4, 40, target_a)]);
    e_rx.recv_timeout(HANG).unwrap();
    step_cancel.cancel();
    r_tx.send(()).unwrap();
    while !step_cancel.is_quiet() {
        std::thread::yield_now();
    }
    let p4 = events_for(&step_cancel, pid(4));
    assert_eq!(
        (
            count_ev(&p4, "before"),
            count_ev(&p4, "after"),
            count_ev(&p4, "step_write")
        ),
        (1, 1, 0)
    );

    let mid_shutdown = FrameScheduler::with_clock(
        TraceIo::default(),
        ManualClock::new(),
        Duration::from_millis(100),
    );
    let (sd_tx, sd_rx) = mpsc::channel();
    mid_shutdown.submit_then(vec![job(5, 50, target_a)], move |r| sd_tx.send(r).unwrap());
    mid_shutdown.clock().next_deadline(HANG).unwrap();
    mid_shutdown.shutdown();
    sd_rx.recv_timeout(HANG).unwrap();
    let p5 = events_for(&mid_shutdown, pid(5));
    assert_eq!((count_ev(&p5, "before"), count_ev(&p5, "after")), (1, 1));
    assert_eq!(p5.last().copied(), Some("after"));
}

#[test]
fn scheduler_priority_dispatch_wiring_live_and_inline() {
    let mut resp = Responsiveness::new();
    let t0 = Time::from_duration(Duration::from_secs(1));
    for _ in 0..10 {
        resp.record_call(pid(2), t0, Duration::from_millis(500), false);
    }
    let priority = DispatchPriority::new()
        .with_focus_first(Some(pid(4)))
        .with_slow_pids(resp.slow_pids());

    let sched = FrameScheduler::with_clock(TraceIo::default(), ManualClock::new(), Duration::ZERO);
    let jobs = vec![
        job(1, 10, Rect::new(0.0, 0.0, 200.0, 200.0)),
        job(2, 20, Rect::new(200.0, 0.0, 200.0, 200.0)),
        job(3, 30, Rect::new(400.0, 0.0, 200.0, 200.0)),
        job(4, 40, Rect::new(600.0, 0.0, 200.0, 200.0)),
    ];

    let (done_tx, done_rx) = mpsc::channel();
    let progress_pids = Arc::new(Mutex::new(Vec::new()));
    let pp = Arc::clone(&progress_pids);
    sched.submit_with_progress_and_priority(
        jobs.clone(),
        &priority,
        move |chunk| {
            if let Some(first) = chunk.first() {
                pp.lock().unwrap().push(first.job.pid);
            }
        },
        move |all| done_tx.send(all).unwrap(),
    );
    let results = done_rx.recv_timeout(HANG).unwrap();
    assert_eq!(results.len(), 4);
    assert!(results.iter().all(FrameResult::matched));
    assert_eq!(progress_pids.lock().unwrap().len(), 4);

    sched.io().events.lock().unwrap().clear();
    sched.submit_with_priority(
        vec![job(4, 40, Rect::new(610.0, 0.0, 200.0, 200.0))],
        &priority,
    );
    sched.step_with_priority(
        vec![
            job(2, 20, Rect::new(210.0, 0.0, 200.0, 200.0)),
            job(4, 40, Rect::new(620.0, 0.0, 200.0, 200.0)),
        ],
        &priority,
    );
    while !sched.is_quiet() {
        std::thread::yield_now();
    }
    assert!(!sched.is_poisoned());
    let p2_events = events_for(&sched, pid(2));
    let p4_events = events_for(&sched, pid(4));
    assert_eq!(count_ev(&p4_events, "write"), 1);
    assert_eq!(count_ev(&p4_events, "step_write"), 1);
    assert_eq!(count_ev(&p2_events, "step_write"), 1);

    sched.shutdown();
    let inline_order = Arc::new(Mutex::new(Vec::new()));
    let io_order = Arc::clone(&inline_order);
    let (post_tx, post_rx) = mpsc::channel();
    sched.submit_with_progress_and_priority(
        jobs,
        &priority,
        move |chunk| {
            if let Some(first) = chunk.first() {
                io_order.lock().unwrap().push(first.job.pid);
            }
        },
        move |all| post_tx.send(all).unwrap(),
    );
    let post = post_rx.recv_timeout(HANG).unwrap();
    assert_eq!(
        *inline_order.lock().unwrap(),
        vec![pid(4), pid(1), pid(3), pid(2)]
    );
    assert_eq!(
        post.iter().map(|r| r.job.pid).collect::<Vec<_>>(),
        vec![pid(4), pid(1), pid(3), pid(2)]
    );
}

#[test]
fn submit_drops_stale_queued_steps_and_superseding_wakes_settle_immediately() {
    use gary_wm_frames::driver::{Clock, SystemClock};

    let sched = FrameScheduler::with_clock(
        TraceIo::default(),
        SystemClock::new(),
        Duration::from_millis(500),
    );
    let r1 = Rect::new(10.0, 40.0, 400.0, 300.0);
    let r2 = Rect::new(200.0, 40.0, 400.0, 300.0);
    let r3 = Rect::new(350.0, 40.0, 400.0, 300.0);

    // Block before_batch so a step followed by a submit for the same window coalesce before drain.
    let ((e_tx, e_rx), (r_tx, r_rx)) = (mpsc::channel(), mpsc::channel());
    *sched.io().before_gate.lock().unwrap() = Some(Gate {
        entered: e_tx,
        release: Mutex::new(r_rx),
    });
    sched.step(vec![job(1, 10, r1)]);
    e_rx.recv_timeout(HANG).unwrap();
    // Queue another step for window 10, then supersede it with an authoritative submit.
    sched.step(vec![job(1, 10, r2)]);
    let (tx1, rx1) = mpsc::channel();
    sched.submit_then(vec![job(1, 10, r3)], move |res| tx1.send(res).unwrap());
    r_tx.send(()).unwrap();

    // Spin briefly until worker enters WaitUntil (500ms settle window), then supersede with a new step.
    while !sched
        .outstanding()
        .iter()
        .any(|(_, w)| matches!(w, gary_wm_frames::scheduler::Work::WaitUntil(_)))
    {
        std::thread::yield_now();
    }
    let t0 = sched.clock().now();
    sched.step(vec![job(1, 10, r2)]);
    let res = rx1.recv_timeout(Duration::from_millis(300)).unwrap();
    assert_eq!(res.len(), 1);
    let elapsed = sched
        .clock()
        .now()
        .since_origin()
        .saturating_sub(t0.since_origin());
    assert!(
        elapsed < Duration::from_millis(250),
        "superseding step should wake 500ms settle early; took {elapsed:?}",
    );
    while !sched.is_quiet() {
        std::thread::yield_now();
    }
}
