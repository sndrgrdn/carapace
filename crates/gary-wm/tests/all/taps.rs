use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use gary_wm::platform::{Item, Queue};
use gary_wm::taps::{TapBackend, TapHandler, TapState, Taps};
use gary_wm_core::event::Event;
use gary_wm_macos::event_tap::{TapError, TapSpec};
use gary_wm_macos::run_loop::{Mailbox, Mode, RunLoop};

const LIMIT: Duration = Duration::from_secs(10);

#[derive(Clone, Default)]
struct FakeTaps(Arc<Mutex<(bool, Option<bool>)>>);
struct FakeTap(
    Arc<Mutex<(bool, Option<bool>)>>,
    #[expect(dead_code, reason = "keeps mailbox alive")] Mailbox,
);
impl Drop for FakeTap {
    fn drop(&mut self) {
        self.0.lock().unwrap().1 = None;
    }
}

impl TapBackend for FakeTaps {
    type Tap = FakeTap;
    fn create(&self, _: TapSpec, _: TapHandler) -> Result<FakeTap, TapError> {
        let mut b = self.0.lock().unwrap();
        if b.0 {
            return Err(TapError::CreateFailed);
        }
        let (mb, _) = RunLoop::current()
            .and_then(|rl| rl.mailbox(Mode::Default))
            .map_err(|_| TapError::NoRunLoop)?;
        b.1 = Some(false);
        Ok(FakeTap(Arc::clone(&self.0), mb))
    }
    fn enable(&self, _: &FakeTap) {
        self.0.lock().unwrap().1 = Some(true);
    }
    fn disable(&self, _: &FakeTap) {
        self.0.lock().unwrap().1 = Some(false);
    }
}

#[test]
#[expect(clippy::disallowed_methods, reason = "bounded wait on fake tap thread")]
fn fake_tap_starts_refuses_and_shuts_down() {
    let fake = FakeTaps::default();
    let mut taps = Taps::with_backend(fake.clone(), Queue::new(|| {}, false));
    assert_eq!(taps.state(), TapState::Off);
    taps.start();
    let started = Instant::now();
    while fake.0.lock().unwrap().1 != Some(true) {
        assert!(started.elapsed() < LIMIT, "the fake tap never came up");
        std::thread::yield_now();
    }
    assert!(taps.shutdown_within(LIMIT));
    assert_eq!(
        (taps.state(), fake.0.lock().unwrap().1),
        (TapState::Shut, None)
    );

    let fake2 = FakeTaps(Arc::new(Mutex::new((true, None))));
    let sig = Arc::new((Mutex::new(false), Condvar::new()));
    let s2 = Arc::clone(&sig);
    let q = Queue::new(
        move || {
            *s2.0.lock().unwrap() = true;
            s2.1.notify_all();
        },
        false,
    );
    let mut taps2 = Taps::with_backend(fake2.clone(), Arc::clone(&q));
    taps2.start();
    let g = sig.0.lock().unwrap();
    let (_g, _t) = sig.1.wait_timeout_while(g, LIMIT, |on| !*on).unwrap();
    assert!(matches!(
        q.pop(),
        Some(Item::Event(Event::TapStarted { running: false }))
    ));
    assert_eq!(fake2.0.lock().unwrap().1, None);
    assert!(taps2.shutdown_within(LIMIT));
}

#[derive(Clone)]
struct Gate(Arc<(Mutex<bool>, Condvar)>);

impl Gate {
    fn new() -> Self {
        Self(Arc::new((Mutex::new(false), Condvar::new())))
    }
    fn open(&self) {
        *self.0.0.lock().unwrap() = true;
        self.0.1.notify_all();
    }
    fn wait(&self) {
        let mut g = self.0.0.lock().unwrap();
        while !*g {
            let (next, res) = self.0.1.wait_timeout(g, LIMIT).unwrap();
            assert!(!res.timed_out(), "timed out waiting on tap race gate");
            g = next;
        }
    }
}

#[derive(Clone, Copy)]
enum BlockPoint {
    Create,
    Enable,
}

#[derive(Clone)]
struct RacingTaps {
    point: BlockPoint,
    entered: Gate,
    release: Gate,
    counts: Arc<Mutex<(usize, usize, usize)>>,
}

impl RacingTaps {
    fn new(point: BlockPoint) -> Self {
        Self {
            point,
            entered: Gate::new(),
            release: Gate::new(),
            counts: Arc::new(Mutex::new((0, 0, 0))),
        }
    }
}

impl TapBackend for RacingTaps {
    type Tap = ();
    fn create(&self, _: TapSpec, _: TapHandler) -> Result<(), TapError> {
        self.counts.lock().unwrap().0 += 1;
        if matches!(self.point, BlockPoint::Create) {
            self.entered.open();
            self.release.wait();
        }
        Ok(())
    }
    fn enable(&self, (): &()) {
        self.counts.lock().unwrap().1 += 1;
        if matches!(self.point, BlockPoint::Enable) {
            self.entered.open();
            self.release.wait();
        }
    }
    fn disable(&self, (): &()) {
        self.counts.lock().unwrap().2 += 1;
    }
}

#[test]
fn shutdown_before_or_during_start_never_emits_late_tap_started() {
    // 1. Shutdown before start: start() is a no-op and never invokes backend.
    let before = RacingTaps::new(BlockPoint::Create);
    let q0 = Queue::new(|| {}, false);
    let mut taps0 = Taps::with_backend(before.clone(), Arc::clone(&q0));
    assert!(taps0.shutdown_within(LIMIT));
    assert_eq!(taps0.state(), TapState::Shut);
    taps0.start();
    assert_eq!(*before.counts.lock().unwrap(), (0, 0, 0));
    assert!(q0.pop().is_none());

    // 2. Shutdown racing while backend.create is in flight: never enables, never emits TapStarted.
    let during_create = RacingTaps::new(BlockPoint::Create);
    let q1 = Queue::new(|| {}, false);
    let mut taps1 = Taps::with_backend(during_create.clone(), Arc::clone(&q1));
    taps1.start();
    during_create.entered.wait();
    assert!(!taps1.shutdown_within(Duration::ZERO));
    assert_eq!(taps1.state(), TapState::Shut);
    during_create.release.open();
    assert!(taps1.shutdown_within(LIMIT));
    assert_eq!(taps1.state(), TapState::Shut);
    assert_eq!(*during_create.counts.lock().unwrap(), (1, 0, 0));
    assert!(q1.pop().is_none());

    // 3. Shutdown racing while backend.enable is in flight: disables tap, never emits TapStarted.
    let during_enable = RacingTaps::new(BlockPoint::Enable);
    let q2 = Queue::new(|| {}, false);
    let mut taps2 = Taps::with_backend(during_enable.clone(), Arc::clone(&q2));
    taps2.start();
    during_enable.entered.wait();
    assert!(!taps2.shutdown_within(Duration::ZERO));
    during_enable.release.open();
    assert!(taps2.shutdown_within(LIMIT));
    assert_eq!(taps2.state(), TapState::Shut);
    assert_eq!(*during_enable.counts.lock().unwrap(), (1, 1, 1));
    assert!(q2.pop().is_none());
}
