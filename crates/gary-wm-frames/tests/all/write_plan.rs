#![cfg(test)]

use std::collections::BTreeMap;
use std::sync::{Mutex, mpsc};
use std::time::Duration;

use gary_wm_frames::driver::{FrameScheduler, IoCall, ManualClock, PanicSite, WindowIo};
use gary_wm_frames::{
    EWMA_CAP_MS, FrameJob, FrameResult, HANG_BACKOFF, HANG_THRESHOLD, PidHealth, Responsiveness,
    SHRINK_UNDERSHOOT, SLOW_LANE_THRESHOLD_MS, Time, WriteOp, plan_frame_write,
};
use gary_wm_types::{Pid, Rect, Size, WindowId};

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
fn plan_frame_write_exact_branches() {
    let base = Rect::new(100.0, 200.0, 800.0, 600.0);

    let within_tol = Rect::new(100.5, 199.5, 800.5, 599.5);
    assert!(plan_frame_write(Some(base), base, false).is_empty());
    assert!(plan_frame_write(Some(base), within_tol, true).is_empty());

    let moved = Rect::new(150.0, 200.0, 800.4, 599.6);
    assert_eq!(
        plan_frame_write(Some(base), moved, false),
        vec![WriteOp::Position(moved.origin)]
    );
    assert_eq!(
        plan_frame_write(Some(base), moved, true),
        vec![WriteOp::Position(moved.origin)]
    );

    let grown_only = Rect::new(100.2, 200.0, 900.0, 700.0);
    assert_eq!(
        plan_frame_write(Some(base), grown_only, true),
        vec![WriteOp::Size(grown_only.size)]
    );

    let shrunk_h = Rect::new(100.0, 200.0, 800.0, 500.0);
    assert_eq!(
        plan_frame_write(Some(base), shrunk_h, false),
        vec![WriteOp::Size(shrunk_h.size)]
    );
    assert_eq!(
        plan_frame_write(Some(base), shrunk_h, true),
        vec![
            WriteOp::Size(Size::new(800.0, 500.0 - SHRINK_UNDERSHOOT)),
            WriteOp::Size(shrunk_h.size),
        ]
    );

    let shrunk_w = Rect::new(100.0, 200.0, 700.0, 600.0);
    assert_eq!(
        plan_frame_write(Some(base), shrunk_w, true),
        vec![
            WriteOp::Size(Size::new(700.0 - SHRINK_UNDERSHOOT, 600.0)),
            WriteOp::Size(shrunk_w.size),
        ]
    );

    let tiny = Rect::new(100.0, 200.0, 10.0, 5.0);
    assert_eq!(
        plan_frame_write(Some(base), tiny, true),
        vec![WriteOp::Size(Size::new(1.0, 1.0)), WriteOp::Size(tiny.size)]
    );

    let grow_move = Rect::new(10.0, 20.0, 900.0, 700.0);
    assert_eq!(
        plan_frame_write(Some(base), grow_move, false),
        vec![
            WriteOp::Position(grow_move.origin),
            WriteOp::Size(grow_move.size),
        ]
    );
    assert_eq!(
        plan_frame_write(Some(base), grow_move, true),
        vec![
            WriteOp::Position(grow_move.origin),
            WriteOp::Size(grow_move.size),
        ]
    );

    let shrink_move = Rect::new(10.0, 20.0, 600.0, 400.0);
    assert_eq!(
        plan_frame_write(Some(base), shrink_move, false),
        vec![
            WriteOp::Size(shrink_move.size),
            WriteOp::Position(shrink_move.origin),
        ]
    );
    assert_eq!(
        plan_frame_write(Some(base), shrink_move, true),
        vec![
            WriteOp::Size(Size::new(
                600.0 - SHRINK_UNDERSHOOT,
                400.0 - SHRINK_UNDERSHOOT
            )),
            WriteOp::Position(shrink_move.origin),
            WriteOp::Size(shrink_move.size),
        ]
    );

    let mixed = Rect::new(10.0, 20.0, 950.0, 400.0);
    assert_eq!(
        plan_frame_write(Some(base), mixed, false),
        vec![
            WriteOp::Size(mixed.size),
            WriteOp::Position(mixed.origin),
            WriteOp::Size(mixed.size),
        ]
    );
    assert_eq!(
        plan_frame_write(Some(base), mixed, true),
        vec![
            WriteOp::Size(Size::new(950.0, 400.0 - SHRINK_UNDERSHOOT)),
            WriteOp::Position(mixed.origin),
            WriteOp::Size(mixed.size),
        ]
    );

    assert_eq!(
        plan_frame_write(None, base, true),
        vec![
            WriteOp::Size(base.size),
            WriteOp::Position(base.origin),
            WriteOp::Size(base.size),
        ]
    );

    let neg_rect = Rect::new(100.0, 200.0, -50.0, -30.0);
    let std_neg = Rect::new(50.0, 170.0, 50.0, 30.0);
    assert!(plan_frame_write(Some(neg_rect), std_neg, true).is_empty());
    assert!(plan_frame_write(Some(std_neg), neg_rect, false).is_empty());
    assert_eq!(
        plan_frame_write(None, neg_rect, true),
        vec![
            WriteOp::Size(std_neg.size),
            WriteOp::Position(std_neg.origin),
            WriteOp::Size(std_neg.size),
        ]
    );

    let nan_rect = Rect::new(f64::NAN, 0.0, 100.0, 100.0);
    let overflow_rect = Rect::new(f64::MAX, 0.0, f64::MAX, 100.0);
    assert!(plan_frame_write(Some(base), nan_rect, true).is_empty());
    assert!(plan_frame_write(Some(base), overflow_rect, true).is_empty());
    assert!(plan_frame_write(None, Rect::NULL, false).is_empty());
    assert_eq!(
        plan_frame_write(Some(nan_rect), base, true),
        vec![
            WriteOp::Size(base.size),
            WriteOp::Position(base.origin),
            WriteOp::Size(base.size),
        ]
    );
}

#[test]
fn responsiveness_ewma_clamping_backoff_and_forget() {
    let mut r = Responsiveness::new();
    let p = pid(42);
    let t0 = Time::from_duration(Duration::from_secs(10));

    assert!(!r.should_skip(p, t0));
    assert!(!r.is_slow(p));
    assert_eq!(r.ewma_ms(p), None);
    assert_eq!(r.health(p), None);
    assert_eq!(r.check_invariants(), Ok(()));

    r.record_call(p, t0, Duration::from_millis(500), false);
    assert_eq!(r.ewma_ms(p), Some(7.5));
    assert!(!r.is_slow(p));
    assert!(!r.should_skip(p, t0));

    for _ in 0..7 {
        r.record_call(p, t0, Duration::from_millis(500), false);
    }
    assert_eq!(r.ewma_ms(p), Some(SLOW_LANE_THRESHOLD_MS));
    assert!(r.is_slow(p));

    for _ in 0..20 {
        r.record_call(p, t0, Duration::from_secs(10), false);
    }
    let after_20 = r.ewma_ms(p).unwrap();
    assert!(after_20 > 119.0 && after_20 <= EWMA_CAP_MS);

    for _ in 0..300 {
        r.record_call(p, t0, Duration::from_secs(10), false);
    }
    let saturated = r.ewma_ms(p).unwrap();
    assert!(saturated <= EWMA_CAP_MS && (EWMA_CAP_MS - saturated) < 1e-12);

    r.record_call(p, t0, Duration::from_millis(499), true);
    assert!(!r.should_skip(p, t0));
    assert!(matches!(r.health(p), Some(PidHealth::Healthy { .. })));

    r.record_call(p, t0, HANG_THRESHOLD, true);
    let until = t0.saturating_add(HANG_BACKOFF);
    assert!(matches!(
        r.health(p),
        Some(PidHealth::Backoff { until: u, .. }) if u == until
    ));
    assert!(r.should_skip(p, t0));
    assert!(r.should_skip(p, Time::from_duration(Duration::from_millis(14_999))));
    assert!(!r.should_skip(p, until));

    let t_mid = Time::from_duration(Duration::from_secs(12));
    r.record_call(p, t_mid, Duration::from_millis(200), true);
    assert!(matches!(
        r.health(p),
        Some(PidHealth::Backoff { until: u, .. }) if u == until
    ));
    assert!(r.should_skip(p, t_mid));

    r.record_call(p, t_mid, HANG_THRESHOLD, true);
    let extended = t_mid.saturating_add(HANG_BACKOFF);
    assert!(matches!(
        r.health(p),
        Some(PidHealth::Backoff { until: u, .. }) if u == extended
    ));

    r.record_call(p, extended, Duration::from_millis(200), true);
    assert!(matches!(r.health(p), Some(PidHealth::Healthy { .. })));
    assert!(!r.should_skip(p, extended));

    r.record_call(p, extended, HANG_THRESHOLD, true);
    r.record_call(p, extended, Duration::from_millis(10), false);
    assert!(matches!(r.health(p), Some(PidHealth::Healthy { .. })));
    assert!(!r.should_skip(p, extended));

    r.forget_pid(p);
    assert_eq!(r.ewma_ms(p), None);
    assert_eq!(r.health(p), None);
    assert!(!r.is_slow(p));
    assert!(!r.should_skip(p, t0));

    let near_max = Time::from_duration(Duration::MAX.saturating_sub(Duration::from_secs(1)));
    r.record_call(p, near_max, HANG_THRESHOLD, true);
    assert!(r.should_skip(p, near_max));
    assert!(!r.should_skip(p, Time::from_duration(Duration::MAX)));
    assert_eq!(r.check_invariants(), Ok(()));
}

struct Gate {
    entered: mpsc::Sender<()>,
    release: Mutex<mpsc::Receiver<()>>,
}

#[derive(Default)]
struct RecordingIo {
    events: Mutex<Vec<(&'static str, Pid)>>,
    frames: Mutex<BTreeMap<WindowId, Rect>>,
    before_gate: Mutex<Option<Gate>>,
    panic_write: Option<WindowId>,
    panic_after_batch: Option<Pid>,
}

impl WindowIo for RecordingIo {
    fn before_batch(&self, p: Pid) {
        self.events.lock().unwrap().push(("before", p));
        if let Some(gate) = self.before_gate.lock().unwrap().take() {
            gate.entered.send(()).unwrap();
            gate.release.lock().unwrap().recv_timeout(HANG).unwrap();
        }
    }
    fn after_batch(&self, p: Pid) {
        self.events.lock().unwrap().push(("after", p));
        assert_ne!(Some(p), self.panic_after_batch, "after_batch panicked");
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

fn run_batch(
    sched: &FrameScheduler<RecordingIo, ManualClock>,
    jobs: Vec<FrameJob>,
) -> Vec<FrameResult> {
    let (tx, rx) = mpsc::channel();
    sched.submit_then(jobs, move |r| tx.send(r).unwrap());
    loop {
        if let Ok(r) = rx.try_recv() {
            return r;
        }
        if let Some(d) = sched.clock().next_deadline(Duration::from_millis(5)) {
            sched.clock().advance_to(d);
        }
    }
}

fn event_names(sched: &FrameScheduler<RecordingIo, ManualClock>) -> Vec<&'static str> {
    sched
        .io()
        .events
        .lock()
        .unwrap()
        .iter()
        .map(|(ev, _)| *ev)
        .collect()
}

fn drain_event_names(sched: &FrameScheduler<RecordingIo, ManualClock>) -> Vec<&'static str> {
    sched
        .io()
        .events
        .lock()
        .unwrap()
        .drain(..)
        .map(|(ev, _)| ev)
        .collect()
}

fn count_event(events: &[&str], name: &str) -> usize {
    events.iter().filter(|&&e| e == name).count()
}

#[test]
fn scheduler_pairs_before_and_after_batch() {
    let sched = FrameScheduler::with_clock(
        RecordingIo::default(),
        ManualClock::new(),
        Duration::from_millis(50),
    );
    let (p1, p2) = (pid(1), pid(2));

    let results = run_batch(
        &sched,
        vec![
            job(1, 10, Rect::new(0.0, 0.0, 300.0, 200.0)),
            job(2, 20, Rect::new(300.0, 0.0, 300.0, 200.0)),
        ],
    );
    assert_eq!(results.len(), 2);

    for p in [p1, p2] {
        let seq: Vec<&str> = sched
            .io()
            .events
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, ep)| *ep == p)
            .map(|(ev, _)| *ev)
            .collect();
        assert_eq!(seq.get(0..3), Some(&["read", "before", "write"][..]));
        assert_eq!(seq.last().copied(), Some("alive"));
        assert_eq!(seq.get(seq.len() - 2).copied(), Some("after"));
        assert_eq!(
            (count_event(&seq, "before"), count_event(&seq, "after")),
            (1, 1)
        );
    }

    let stepper =
        FrameScheduler::with_clock(RecordingIo::default(), ManualClock::new(), Duration::ZERO);
    stepper.step(vec![job(1, 1, Rect::new(0.0, 0.0, 100.0, 100.0))]);
    while !stepper.is_quiet() {
        std::thread::yield_now();
    }
    assert_eq!(
        drain_event_names(&stepper),
        ["before", "step_write", "after", "alive"]
    );

    stepper.step(vec![job(1, 1, Rect::new(10.0, 0.0, 100.0, 100.0))]);
    while !stepper.is_quiet() {
        std::thread::yield_now();
    }
    assert_eq!(
        drain_event_names(&stepper),
        ["before", "move", "after", "alive"]
    );

    let cancelled =
        FrameScheduler::with_clock(RecordingIo::default(), ManualClock::new(), Duration::ZERO);
    let ((e_tx, e_rx), (r_tx, r_rx)) = (mpsc::channel(), mpsc::channel());
    *cancelled.io().before_gate.lock().unwrap() = Some(Gate {
        entered: e_tx,
        release: Mutex::new(r_rx),
    });
    let (done_tx, done_rx) = mpsc::channel();
    cancelled.submit_then(
        vec![job(1, 1, Rect::new(0.0, 0.0, 100.0, 100.0))],
        move |r| done_tx.send(r).unwrap(),
    );
    e_rx.recv_timeout(HANG).unwrap();
    cancelled.cancel();
    r_tx.send(()).unwrap();
    done_rx.recv_timeout(HANG).unwrap();
    let ce = event_names(&cancelled);
    assert_eq!(
        (
            count_event(&ce, "before"),
            count_event(&ce, "after"),
            count_event(&ce, "write")
        ),
        (1, 1, 0)
    );

    let shutting_down = FrameScheduler::with_clock(
        RecordingIo::default(),
        ManualClock::new(),
        Duration::from_millis(100),
    );
    let (sd_tx, sd_rx) = mpsc::channel();
    shutting_down.submit_then(
        vec![job(1, 10, Rect::new(0.0, 0.0, 200.0, 200.0))],
        move |r| sd_tx.send(r).unwrap(),
    );
    shutting_down.clock().next_deadline(HANG).unwrap();
    shutting_down.shutdown();
    sd_rx.recv_timeout(HANG).unwrap();
    let se = event_names(&shutting_down);
    assert_eq!(
        (count_event(&se, "before"), count_event(&se, "after")),
        (1, 1)
    );
    assert_eq!(se.last().copied(), Some("after"));

    let write_panicker = FrameScheduler::with_clock(
        RecordingIo {
            panic_write: Some(wid(70)),
            ..RecordingIo::default()
        },
        ManualClock::new(),
        Duration::ZERO,
    );
    let (wp_tx, wp_rx) = mpsc::channel();
    write_panicker.submit_then(
        vec![job(7, 70, Rect::new(0.0, 0.0, 100.0, 100.0))],
        move |r| wp_tx.send(r).unwrap(),
    );
    wp_rx.recv_timeout(HANG).unwrap();
    assert!(write_panicker.is_poisoned());
    let write_panics = write_panicker.take_panics();
    assert_eq!(write_panics.len(), 1);
    assert_eq!(
        write_panics[0].site,
        PanicSite::Io {
            pid: pid(7),
            call: IoCall::Write
        }
    );
    let we = event_names(&write_panicker);
    assert_eq!(
        (count_event(&we, "before"), count_event(&we, "after")),
        (1, 1)
    );

    let after_panicker = FrameScheduler::with_clock(
        RecordingIo {
            panic_after_batch: Some(pid(7)),
            ..RecordingIo::default()
        },
        ManualClock::new(),
        Duration::ZERO,
    );
    run_batch(
        &after_panicker,
        vec![job(7, 70, Rect::new(0.0, 0.0, 100.0, 100.0))],
    );
    assert!(after_panicker.is_poisoned());
    let panics = after_panicker.take_panics();
    assert_eq!(panics.len(), 1);
    assert_eq!(
        panics[0].site,
        PanicSite::Io {
            pid: pid(7),
            call: IoCall::AfterBatch
        }
    );
    assert_eq!(IoCall::AfterBatch.name(), "after_batch");
}

#[test]
fn skipped_write_reports_attempts_skipped_and_learns_no_minimum() {
    struct SkippingIo {
        stale: Rect,
    }
    impl WindowIo for SkippingIo {
        fn alive(&self, _: Pid) -> bool {
            true
        }
        fn read(&self, _: &FrameJob) -> Option<Rect> {
            Some(self.stale)
        }
        fn write(&self, _: &FrameJob, _: Option<Rect>) -> gary_wm_frames::driver::WriteOutcome {
            gary_wm_frames::driver::WriteOutcome::Skipped
        }
    }

    let stale = Rect::new(8.0, 535.0, 1488.0, 582.0);
    let target = Rect::new(8.0, 40.0, 852.0, 1069.0);
    let sched =
        FrameScheduler::with_clock(SkippingIo { stale }, ManualClock::new(), Duration::ZERO);
    let (tx, rx) = mpsc::channel();
    sched.submit_then(vec![job(1, 10, target)], move |r| tx.send(r).unwrap());
    let results = rx.recv_timeout(HANG).unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].attempts, gary_wm_frames::Attempts::Skipped);
    assert_eq!(results[0].got, Some(stale));
    assert!(!results[0].written());
    assert!(sched.minimum_sizes().is_empty());
}
