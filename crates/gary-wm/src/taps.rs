use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;

use gary_wm_core::effect::{Level, Verdict};
use gary_wm_core::event::Event;
use gary_wm_core::hotkeys::{EventFlags, KeyCode, KeyInput, Keymap, KeymapCommand};
use gary_wm_macos::event_tap::{
    EventKind, EventTap, Recovery, TapAction, TapError, TapNotice, TapSpec,
};
use gary_wm_macos::run_loop::{MailboxSender, Mode, RunLoop};

use crate::platform::{Seam, lock};

pub type TapHandler = Box<dyn FnMut(TapNotice, i64, i64) -> Verdict>;

pub trait TapBackend: 'static {
    type Tap: 'static;
    fn create(&self, spec: TapSpec, handler: TapHandler) -> Result<Self::Tap, TapError>;
    fn enable(&self, tap: &Self::Tap);
    fn disable(&self, tap: &Self::Tap);
    fn take_passed_while_busy(&self, _tap: &Self::Tap) -> u64 {
        0
    }
}

#[derive(Clone, Copy)]
pub struct MacTaps;

impl TapBackend for MacTaps {
    type Tap = EventTap;
    fn create(&self, spec: TapSpec, mut h: TapHandler) -> Result<EventTap, TapError> {
        EventTap::new(spec, Recovery::ReEnable, move |n, ev| {
            match h(n, ev.raw_integer_field(9), ev.raw_integer_field(8)) {
                Verdict::Pass => TapAction::Pass,
                Verdict::Swallow => TapAction::Consume,
            }
        })
    }
    fn enable(&self, t: &EventTap) {
        t.enable();
    }
    fn disable(&self, t: &EventTap) {
        t.disable();
    }
    fn take_passed_while_busy(&self, t: &EventTap) -> u64 {
        t.take_passed_while_busy()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TapState {
    Off,
    Running,
    Shut,
}

struct TapSharedState {
    state: TapState,
    stop: bool,
    running: bool,
    wake: Option<MailboxSender>,
}

struct Shared<B: TapBackend> {
    inner: Mutex<TapSharedState>,
    changed: Condvar,
    backend: B,
    keymap: Arc<Mutex<Keymap>>,
    seam: Seam,
}

fn thread_main<B: TapBackend + Send + Sync>(shared: &Arc<Shared<B>>) {
    let _ = gary_wm_macos::process::set_current_thread_user_interactive();
    let (backend, seam) = (&shared.backend, &shared.seam);
    let report = |tap: &B::Tap| {
        let n = backend.take_passed_while_busy(tap);
        if n > 0 {
            let msg =
                format!("hotkeys: {n} event(s) came while the handler ran and passed unjudged");
            seam.log(Level::Warning, msg);
        }
    };
    let ran = (|| -> Option<()> {
        let rl = RunLoop::current().ok()?;
        let (mb, wake) = rl.mailbox(Mode::Default).ok()?;
        lock(&shared.inner).wake = Some(wake);
        let (cb_map, cb_seam) = (Arc::clone(&shared.keymap), seam.clone());
        let handler = Box::new(move |notice: TapNotice, key: i64, rep: i64| {
            let input = match notice {
                TapNotice::Disabled(_) => {
                    drop(lock(&cb_map).decide(KeyInput::TapDisabled));
                    cb_seam.deliver(Event::TapDisabled);
                    return Verdict::Pass;
                }
                TapNotice::Input(i) => {
                    let (flags, code) = (EventFlags(i.flags.bits()), KeyCode(key));
                    match i.kind {
                        EventKind::KeyDown => KeyInput::KeyDown {
                            code,
                            flags,
                            autorepeat: rep != 0,
                        },
                        EventKind::KeyUp => KeyInput::KeyUp { code, flags },
                        EventKind::FlagsChanged => KeyInput::FlagsChanged { flags },
                        EventKind::LeftMouseUp => KeyInput::LeftMouseUp { at: i.location },
                        _ => return Verdict::Pass,
                    }
                }
                TapNotice::Unknown(_) => return Verdict::Pass,
            };
            let dec = lock(&cb_map).decide(input);
            let v = dec.verdict();
            if let Some(ev) = dec.into_event() {
                cb_seam.deliver(ev);
            }
            v
        });
        let tap = backend.create(TapSpec::hotkeys(), handler).ok()?;
        backend.enable(&tap);
        seam.deliver(Event::TapStarted { running: true });
        while !lock(&shared.inner).stop {
            let _ = rl.run_for(Duration::from_secs(3600), true);
            report(&tap);
        }
        report(&tap);
        backend.disable(&tap);
        drop(mb);
        Some(())
    })()
    .is_some();
    if !ran {
        seam.deliver(Event::TapStarted { running: false });
    }
    let mut s = lock(&shared.inner);
    if s.state == TapState::Running {
        s.state = TapState::Off;
    }
    s.running = false;
    s.wake = None;
    shared.changed.notify_all();
}

pub struct Taps<B: TapBackend + Send + Sync>(Arc<Shared<B>>);

impl Taps<MacTaps> {
    pub fn new(seam: Seam) -> Self {
        Self::with_backend(MacTaps, seam)
    }
}

impl<B: TapBackend + Send + Sync> Taps<B> {
    pub fn with_backend(backend: B, seam: Seam) -> Self {
        Self(Arc::new(Shared {
            inner: Mutex::new(TapSharedState {
                state: TapState::Off,
                stop: false,
                running: false,
                wake: None,
            }),
            changed: Condvar::new(),
            backend,
            keymap: Arc::new(Mutex::new(Keymap::default())),
            seam,
        }))
    }

    pub fn start(&mut self) {
        let mut s = lock(&self.0.inner);
        if s.state != TapState::Off {
            let on = s.state == TapState::Running;
            drop(s);
            if on {
                self.0.seam.deliver(Event::TapStarted { running: true });
            }
            return;
        }
        s.state = TapState::Running;
        s.stop = false;
        s.running = true;
        drop(s);
        let sh = Arc::clone(&self.0);
        if let Err(e) = std::thread::Builder::new()
            .name("gary-wm.hotkeys".into())
            .spawn(move || thread_main(&sh))
        {
            let mut s = lock(&self.0.inner);
            s.state = TapState::Off;
            s.running = false;
            drop(s);
            self.0.seam.log(
                Level::Warning,
                format!("hotkeys: could not start the tap thread: {e}"),
            );
            self.0.seam.deliver(Event::TapStarted { running: false });
        }
    }

    pub fn apply(&mut self, cmd: KeymapCommand) {
        let _ = lock(&self.0.keymap).apply(cmd);
    }

    pub fn shutdown_within(&mut self, within: Duration) -> bool {
        let mut s = lock(&self.0.inner);
        s.state = TapState::Shut;
        s.stop = true;
        if let Some(wake) = &s.wake {
            let _ok = wake.post(|| {});
        }
        let wait = self.0.changed.wait_timeout_while(s, within, |s| s.running);
        let joined = !wait.unwrap_or_else(PoisonError::into_inner).0.running;
        if !joined && !within.is_zero() {
            let ms = within.as_millis();
            self.0.seam.log(
                Level::Warning,
                format!("hotkeys: the tap thread did not stop within {ms} ms; left running"),
            );
        }
        joined
    }

    pub fn state(&self) -> TapState {
        lock(&self.0.inner).state
    }
}

impl<B: TapBackend + Send + Sync> Drop for Taps<B> {
    fn drop(&mut self) {
        let _ = self.shutdown_within(Duration::ZERO);
    }
}
