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

/// Explicit lifecycle state machine for the hotkey event-tap thread.
///
/// States:
/// - `Off`: no tap thread running; not shut down.
/// - `Starting`: tap thread spawned and initializing its run loop / event tap.
/// - `Running { wake }`: event tap created, enabled, and pumping on its run loop.
/// - `ShuttingDown { wake }`: shutdown requested while the tap thread is still exiting.
/// - `Shut`: shutdown complete (or requested while `Off`); tap can never restart.
///
/// Transitions:
/// - `start`: `Off -> Starting`; `Running` re-delivers `TapStarted { running: true }`;
///   `Starting | ShuttingDown | Shut` are no-ops.
/// - `thread_main`: checks for `ShuttingDown | Shut` before `backend.create`, before
///   `backend.enable`, and before transitioning `Starting -> Running { wake }`, guaranteeing a
///   racing shutdown never emits a late `TapStarted { running: true }`.
/// - `shutdown_within`: `Off | Shut -> Shut`; `Starting -> ShuttingDown { wake: None }`;
///   `Running { wake } -> ShuttingDown { wake: Some(wake) }` and wakes the run loop; waits until
///   `thread_main` finalizes `ShuttingDown -> Shut`.
enum TapLifecycle {
    Off,
    Starting,
    Running { wake: MailboxSender },
    ShuttingDown { wake: Option<MailboxSender> },
    Shut,
}

impl TapLifecycle {
    const fn state(&self) -> TapState {
        match self {
            Self::Off => TapState::Off,
            Self::Starting | Self::Running { .. } => TapState::Running,
            Self::ShuttingDown { .. } | Self::Shut => TapState::Shut,
        }
    }

    const fn is_stopping(&self) -> bool {
        matches!(self, Self::ShuttingDown { .. } | Self::Shut)
    }
}

struct Shared<B: TapBackend> {
    inner: Mutex<TapLifecycle>,
    changed: Condvar,
    backend: B,
    keymap: Arc<Mutex<Keymap>>,
    seam: Seam,
}

fn finish_thread<B: TapBackend>(shared: &Shared<B>, started: bool) {
    let emit_failed = {
        let mut s = lock(&shared.inner);
        let emit_failed = match *s {
            TapLifecycle::Starting | TapLifecycle::Running { .. } => {
                *s = TapLifecycle::Off;
                !started
            }
            TapLifecycle::ShuttingDown { .. } | TapLifecycle::Shut => {
                *s = TapLifecycle::Shut;
                false
            }
            TapLifecycle::Off => false,
        };
        shared.changed.notify_all();
        emit_failed
    };
    if emit_failed {
        shared.seam.deliver(Event::TapStarted { running: false });
    }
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
    if lock(&shared.inner).is_stopping() {
        finish_thread(shared, false);
        return;
    }
    let Ok(rl) = RunLoop::current() else {
        finish_thread(shared, false);
        return;
    };
    let Ok((mb, wake)) = rl.mailbox(Mode::Default) else {
        finish_thread(shared, false);
        return;
    };
    if lock(&shared.inner).is_stopping() {
        drop(mb);
        finish_thread(shared, false);
        return;
    }
    let (cb_map, cb_seam) = (Arc::clone(&shared.keymap), seam.clone());
    let handler = Box::new(move |notice: TapNotice, key: i64, rep: i64| {
        let input = match notice {
            TapNotice::Disabled(_) => {
                drop(lock(&cb_map).decide(KeyInput::TapDisabled));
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
    let Ok(tap) = backend.create(TapSpec::hotkeys(), handler) else {
        drop(mb);
        finish_thread(shared, false);
        return;
    };
    if lock(&shared.inner).is_stopping() {
        drop(tap);
        drop(mb);
        finish_thread(shared, false);
        return;
    }
    backend.enable(&tap);
    let entered_running = {
        let mut s = lock(&shared.inner);
        match *s {
            TapLifecycle::Starting => {
                *s = TapLifecycle::Running { wake };
                true
            }
            TapLifecycle::ShuttingDown { .. }
            | TapLifecycle::Shut
            | TapLifecycle::Off
            | TapLifecycle::Running { .. } => false,
        }
    };
    if !entered_running {
        backend.disable(&tap);
        drop(tap);
        drop(mb);
        finish_thread(shared, false);
        return;
    }
    seam.deliver(Event::TapStarted { running: true });
    while matches!(&*lock(&shared.inner), TapLifecycle::Running { .. }) {
        let _ = rl.run_for(Duration::from_secs(3600), true);
        report(&tap);
    }
    report(&tap);
    backend.disable(&tap);
    drop(tap);
    drop(mb);
    finish_thread(shared, true);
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
            inner: Mutex::new(TapLifecycle::Off),
            changed: Condvar::new(),
            backend,
            keymap: Arc::new(Mutex::new(Keymap::default())),
            seam,
        }))
    }

    pub fn start(&mut self) {
        let mut s = lock(&self.0.inner);
        match *s {
            TapLifecycle::Off => {
                *s = TapLifecycle::Starting;
                drop(s);
            }
            TapLifecycle::Running { .. } => {
                drop(s);
                self.0.seam.deliver(Event::TapStarted { running: true });
                return;
            }
            TapLifecycle::Starting | TapLifecycle::ShuttingDown { .. } | TapLifecycle::Shut => {
                return;
            }
        }
        let sh = Arc::clone(&self.0);
        if let Err(e) = std::thread::Builder::new()
            .name("gary-wm.hotkeys".into())
            .spawn(move || thread_main(&sh))
        {
            self.0.seam.log(
                Level::Warning,
                format!("hotkeys: could not start the tap thread: {e}"),
            );
            finish_thread(&self.0, false);
        }
    }

    pub fn apply(&mut self, cmd: KeymapCommand) {
        let _ = lock(&self.0.keymap).apply(cmd);
    }

    pub fn shutdown_within(&mut self, within: Duration) -> bool {
        let mut s = lock(&self.0.inner);
        let wake_to_post = match std::mem::replace(&mut *s, TapLifecycle::Shut) {
            TapLifecycle::Off | TapLifecycle::Shut => None,
            TapLifecycle::Starting => {
                *s = TapLifecycle::ShuttingDown { wake: None };
                None
            }
            TapLifecycle::Running { wake } => {
                let clone = wake.clone();
                *s = TapLifecycle::ShuttingDown { wake: Some(wake) };
                Some(clone)
            }
            TapLifecycle::ShuttingDown { wake } => {
                let clone = wake.clone();
                *s = TapLifecycle::ShuttingDown { wake };
                clone
            }
        };
        if let Some(wake) = wake_to_post {
            let _ok = wake.post(|| {});
        }
        let wait = self.0.changed.wait_timeout_while(s, within, |st| {
            matches!(st, TapLifecycle::ShuttingDown { .. })
        });
        let joined = matches!(
            *wait.unwrap_or_else(PoisonError::into_inner).0,
            TapLifecycle::Shut
        );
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
        lock(&self.0.inner).state()
    }
}

impl<B: TapBackend + Send + Sync> Drop for Taps<B> {
    fn drop(&mut self) {
        let _ = self.shutdown_within(Duration::ZERO);
    }
}
