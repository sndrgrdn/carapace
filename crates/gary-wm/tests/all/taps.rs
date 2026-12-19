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
