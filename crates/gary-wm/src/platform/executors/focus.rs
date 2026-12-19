use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gary_wm_core::effect::Level;
use gary_wm_core::event::{Completion, Event};
use gary_wm_core::ports::{AxError, RequestId};
use gary_wm_macos::MainThread;
use gary_wm_macos::appkit::workspace;
use gary_wm_macos::ax::{Action, Attribute, AxElement, MessagingTimeout};
use gary_wm_macos::run_loop::MailboxSender;
use gary_wm_macos::spi::{
    FocusCircuitBreaker, FocusSpiError, focus_same_app_window_private, focus_window_private,
};
use gary_wm_types::{Pid, WindowId};

use super::super::{Seam, lock, mono_now};
use super::ax_frames::{ElementCache, ax_err};

pub const FOCUS_CONFIRM_POLLS: usize = 3;
pub const FOCUS_CONFIRM_INTERVAL: Duration = Duration::from_millis(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusConfirm {
    Confirmed,
    NotConfirmed,
    Superseded,
}

#[must_use]
pub fn confirm_frontmost_with<C>(
    pid: Pid,
    ctx: &mut C,
    mut frontmost: impl FnMut(&mut C) -> Option<Pid>,
    mut sleep: impl FnMut(&mut C, Duration),
    live: &impl Fn() -> bool,
) -> FocusConfirm {
    if !live() {
        return FocusConfirm::Superseded;
    }
    if frontmost(ctx) == Some(pid) {
        return FocusConfirm::Confirmed;
    }
    for _ in 0..FOCUS_CONFIRM_POLLS {
        sleep(ctx, FOCUS_CONFIRM_INTERVAL);
        if !live() {
            return FocusConfirm::Superseded;
        }
        if frontmost(ctx) == Some(pid) {
            return FocusConfirm::Confirmed;
        }
    }
    FocusConfirm::NotConfirmed
}

#[must_use]
pub fn confirm_frontmost(
    pid: Pid,
    mut frontmost: impl FnMut() -> Option<Pid>,
    mut sleep: impl FnMut(Duration),
    live: &impl Fn() -> bool,
) -> FocusConfirm {
    let mut unit = ();
    confirm_frontmost_with(pid, &mut unit, |()| frontmost(), |(), d| sleep(d), live)
}

pub trait FocusOps {
    fn set_main_and_focused(&mut self) -> Result<(), AxError>;
    fn private_focus(&mut self, same_app: bool) -> bool;
    fn raise_window(&mut self) -> Result<(), AxError>;
    fn frontmost_pid(&mut self) -> Option<Pid>;
    fn sleep(&mut self, duration: Duration);
    fn set_app_frontmost(&mut self);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusOutcome {
    Done(Result<(), AxError>),
    NeedsMainThreadActivate(Result<(), AxError>),
}

#[must_use]
pub fn run_focus_pipeline<O: FocusOps>(
    pid: Pid,
    same_app: bool,
    ops: &mut O,
    live: &impl Fn() -> bool,
) -> FocusOutcome {
    if !live() {
        return FocusOutcome::Done(Err(AxError::Superseded));
    }
    if ops.set_main_and_focused() == Err(AxError::Superseded) || !live() {
        return FocusOutcome::Done(Err(AxError::Superseded));
    }
    let private_ok = ops.private_focus(same_app);
    if !live() {
        return FocusOutcome::Done(Err(AxError::Superseded));
    }
    let result = ops.raise_window();
    if !live() {
        return FocusOutcome::Done(Err(AxError::Superseded));
    }
    if private_ok {
        match confirm_frontmost_with(pid, ops, FocusOps::frontmost_pid, FocusOps::sleep, live) {
            FocusConfirm::Superseded => return FocusOutcome::Done(Err(AxError::Superseded)),
            FocusConfirm::Confirmed => return FocusOutcome::Done(result),
            FocusConfirm::NotConfirmed => {}
        }
    }
    ops.set_app_frontmost();
    if !live() {
        return FocusOutcome::Done(Err(AxError::Superseded));
    }
    FocusOutcome::NeedsMainThreadActivate(result)
}

struct MacFocusOps<'a, F: Fn() -> bool> {
    pid: Pid,
    window: WindowId,
    cache: &'a ElementCache,
    breaker: &'a Mutex<FocusCircuitBreaker>,
    seam: &'a Seam,
    live: &'a F,
}

fn map_attempt(
    pid: Pid,
    attempt: Result<
        Option<Result<(), Option<gary_wm_macos::ax::AxError>>>,
        gary_wm_macos::ax::AxError,
    >,
) -> Result<(), AxError> {
    match attempt {
        Ok(None) => Err(ax_err(pid, None)),
        Ok(Some(Ok(()))) => Ok(()),
        Ok(Some(Err(None))) => Err(AxError::Superseded),
        Ok(Some(Err(Some(e)))) | Err(e) => Err(ax_err(pid, Some(e))),
    }
}

/// Executes a private SkyLight focus SPI call without holding `breaker`'s mutex across IPC.
///
/// Returns `(succeeded, tripped_open)`.
pub fn run_private_focus_unlocked(
    breaker: &Mutex<FocusCircuitBreaker>,
    call: impl FnOnce(&mut FocusCircuitBreaker) -> Result<(), FocusSpiError>,
) -> (bool, bool) {
    if lock(breaker).is_open() {
        return (false, false);
    }
    let mut probe = FocusCircuitBreaker::new();
    let result = call(&mut probe);
    let mut guard = lock(breaker);
    let was_open = guard.is_open();
    match result {
        Ok(()) => {
            let _ = guard.record_success();
        }
        Err(
            FocusSpiError::SymbolUnavailable(_)
            | FocusSpiError::SetFrontFailed(_)
            | FocusSpiError::PostEventFailed(_),
        ) => {
            let _ = guard.record_failure();
        }
        Err(
            FocusSpiError::UnsupportedOs
            | FocusSpiError::CircuitOpen
            | FocusSpiError::ProcessLookupFailed(_),
        ) => {}
    }
    let tripped = !was_open && guard.is_open();
    drop(guard);
    (result.is_ok(), tripped)
}

impl<F: Fn() -> bool> FocusOps for MacFocusOps<'_, F> {
    fn set_main_and_focused(&mut self) -> Result<(), AxError> {
        let attempt = self.cache.with_element(self.pid, self.window, |el| {
            for attr in [Attribute::Main, Attribute::Focused] {
                if !(self.live)() {
                    return (Err(None), None);
                }
                let t0 = mono_now();
                if let Err(e) = el.set_bool(attr, true)
                    && e.is_invalid_element()
                {
                    return (Err(Some(e)), Some((e, t0.elapsed())));
                }
            }
            (Ok(()), None)
        });
        map_attempt(self.pid, attempt)
    }

    fn private_focus(&mut self, same_app: bool) -> bool {
        let (pid, window) = (self.pid, self.window);
        let (ok, tripped) = run_private_focus_unlocked(self.breaker, |probe| {
            if same_app {
                focus_same_app_window_private(pid, window, probe)
            } else {
                focus_window_private(pid, window, probe)
            }
        });
        if tripped {
            self.seam.log(
                Level::Warning,
                "focus: private SPI circuit breaker tripped open; falling back to AppKit activation",
            );
        }
        ok
    }

    fn raise_window(&mut self) -> Result<(), AxError> {
        let attempt = self.cache.with_element(self.pid, self.window, |el| {
            if !(self.live)() {
                return (Err(None), None);
            }
            let t0 = mono_now();
            match el.perform(Action::Raise) {
                Ok(()) => (Ok(()), None),
                Err(e) => (Err(Some(e)), Some((e, t0.elapsed()))),
            }
        });
        map_attempt(self.pid, attempt)
    }

    fn frontmost_pid(&mut self) -> Option<Pid> {
        workspace::frontmost_pid()
    }

    fn sleep(&mut self, duration: Duration) {
        #[expect(
            clippy::disallowed_methods,
            reason = "bounded 10ms x 3 frontmost confirmation poll on focus worker thread"
        )]
        std::thread::sleep(duration);
    }

    fn set_app_frontmost(&mut self) {
        let app = AxElement::application(self.pid);
        let _ok = app.set_messaging_timeout(MessagingTimeout::QUICK);
        let _ok = app.set_frontmost(true);
    }
}

pub fn run_focus_job(
    target: (RequestId, Pid, WindowId, bool),
    epoch: (u64, Arc<AtomicU64>),
    cache: Arc<ElementCache>,
    breaker: Arc<Mutex<FocusCircuitBreaker>>,
    seam: Seam,
    mailbox: MailboxSender,
) {
    let (id, pid, window, same_app) = target;
    let live = move || epoch.1.load(Ordering::SeqCst) == epoch.0;
    let ans = move |result| Event::Completed(Completion::Focused { id, result });
    let mut ops = MacFocusOps {
        pid,
        window,
        cache: &cache,
        breaker: &breaker,
        seam: &seam,
        live: &live,
    };
    match run_focus_pipeline(pid, same_app, &mut ops, &live) {
        FocusOutcome::Done(result) => seam.deliver(ans(result)),
        FocusOutcome::NeedsMainThreadActivate(result) => {
            let _ok = mailbox.post(move || {
                if !live() {
                    return seam.deliver(ans(Err(AxError::Superseded)));
                }
                if let Some(mtm) = MainThread::new() {
                    let _ = workspace::activate_app(mtm, pid);
                }
                seam.deliver(ans(result));
            });
        }
    }
}
