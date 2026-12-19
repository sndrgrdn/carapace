#![allow(unsafe_code)]
use crate::support::{self, CallbackPanic, PanicLog, lock};
use objc2::MainThreadMarker;
use objc2_core_foundation::{
    CFAbsoluteTimeGetCurrent, CFRetained, CFRunLoop, CFRunLoopMode, CFRunLoopSource,
    CFRunLoopSourceContext, CFRunLoopTimer, CFRunLoopTimerContext, Type, kCFRunLoopCommonModes,
    kCFRunLoopDefaultMode,
};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::ffi::c_void;
use std::fmt;
use std::marker::PhantomData;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Mode {
    Default,
    Common,
}
impl Mode {
    pub(crate) fn cf(self) -> Option<&'static CFRunLoopMode> {
        // SAFETY: CoreFoundation mode constants are immutable process-lifetime statics.
        unsafe {
            match self {
                Self::Default => kCFRunLoopDefaultMode,
                Self::Common => kCFRunLoopCommonModes,
            }
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RunResult {
    Finished,
    Stopped,
    TimedOut,
    HandledSource,
    Unknown(i32),
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunLoopError {
    Unavailable,
    CreateFailed,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PostError;
err_impl! {
    RunLoopError => |s, f| write!(f, "run_loop: {s:?}");
    PostError => |_s, f| f.write_str("the run loop's mailbox is closed");
}

pub struct RunLoop(CFRetained<CFRunLoop>);
impl RunLoop {
    pub fn current() -> Result<Self, RunLoopError> {
        CFRunLoop::current()
            .map(Self)
            .ok_or(RunLoopError::Unavailable)
    }
    pub fn main(_: MainThreadMarker) -> Result<Self, RunLoopError> {
        CFRunLoop::main().map(Self).ok_or(RunLoopError::Unavailable)
    }
    pub fn run_for(&self, d: Duration, once: bool) -> RunResult {
        match CFRunLoop::run_in_mode(Mode::Default.cf(), d.as_secs_f64(), once).0 {
            1 => RunResult::Finished,
            2 => RunResult::Stopped,
            3 => RunResult::TimedOut,
            4 => RunResult::HandledSource,
            o => RunResult::Unknown(o),
        }
    }
    pub fn mailbox(&self, mode: Mode) -> Result<(Mailbox, MailboxSender), RunLoopError> {
        Mailbox::new(self.0.clone(), mode)
    }
}

type Job = Box<dyn FnOnce() + Send>;
type Shared = (Mutex<(VecDeque<Job>, bool)>, PanicLog);

#[derive(Clone)]
pub struct MailboxSender {
    shared: Arc<Shared>,
    source: CFRetained<CFRunLoopSource>,
    run_loop: CFRetained<CFRunLoop>,
}
// SAFETY: `CFRunLoopSourceSignal` and `CFRunLoopWakeUp` are thread-safe; `Shared` is `Send + Sync`.
unsafe impl Send for MailboxSender {}
// SAFETY: as above.
unsafe impl Sync for MailboxSender {}
impl fmt::Debug for MailboxSender {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("MailboxSender")
    }
}
impl MailboxSender {
    pub fn post(&self, job: impl FnOnce() + Send + 'static) -> Result<(), PostError> {
        let mut q = lock(&self.shared.0);
        if q.1 {
            return Err(PostError);
        }
        let first = q.0.is_empty();
        q.0.push_back(Box::new(job));
        drop(q);
        if first {
            self.source.signal();
            self.run_loop.wake_up();
        }
        Ok(())
    }
}

pub struct Mailbox {
    sender: MailboxSender,
    mode: Mode,
    _thread: PhantomData<*const ()>,
}
impl Mailbox {
    fn new(rl: CFRetained<CFRunLoop>, mode: Mode) -> Result<(Self, MailboxSender), RunLoopError> {
        let shared = Arc::new((Mutex::new((VecDeque::new(), false)), PanicLog::default()));
        let info = Arc::into_raw(Arc::clone(&shared));
        // SAFETY: version-0 context with `Arc<Shared>` balanced by `arc_retain`/`arc_release`.
        let source = unsafe {
            let mut ctx: CFRunLoopSourceContext = std::mem::zeroed();
            ctx.info = info.cast_mut().cast();
            ctx.retain = Some(arc_retain);
            ctx.release = Some(arc_release);
            ctx.perform = Some(perform);
            let s = CFRunLoopSource::new(None, 0, &raw mut ctx);
            drop(Arc::from_raw(info));
            s
        }
        .ok_or(RunLoopError::CreateFailed)?;
        rl.add_source(Some(&source), mode.cf());
        let sender = MailboxSender {
            shared,
            source,
            run_loop: rl,
        };
        let mb = Self {
            sender: sender.clone(),
            mode,
            _thread: PhantomData,
        };
        Ok((mb, sender))
    }
    pub fn take_panics(&self) -> Vec<CallbackPanic> {
        self.sender.shared.1.take()
    }
}
impl Drop for Mailbox {
    fn drop(&mut self) {
        let s = &self.sender;
        let discarded = {
            let mut q = lock(&s.shared.0);
            q.1 = true;
            std::mem::take(&mut q.0)
        };
        s.run_loop.remove_source(Some(&s.source), self.mode.cf());
        s.source.invalidate();
        drop(discarded);
    }
}
unsafe extern "C-unwind" fn perform(info: *mut c_void) {
    if info.is_null() {
        return;
    }
    let ptr = info.cast_const().cast::<Shared>();
    // SAFETY: live `Arc<Shared>` held by source until `arc_release`; bump strong count so a job
    // dropping `Mailbox` (synchronously calling `arc_release` via invalidate) cannot UAF.
    let shared = unsafe {
        Arc::increment_strong_count(ptr);
        Arc::from_raw(ptr)
    };
    let jobs = std::mem::take(&mut lock(&shared.0).0);
    for job in jobs {
        if let Err(p) = support::catch("run loop mailbox", job) {
            shared.1.record(p);
        }
    }
}
macro_rules! cf_refcount {
    ($ret:ident, $rel:ident, $ptr:ident, $ty:ty) => {
        unsafe extern "C-unwind" fn $ret(p: *const c_void) -> *const c_void {
            if !p.is_null() {
                // SAFETY: `p` is a live refcounted pointer handed to CoreFoundation.
                unsafe { $ptr::increment_strong_count(p.cast::<$ty>()) };
            }
            p
        }
        unsafe extern "C-unwind" fn $rel(p: *const c_void) {
            if !p.is_null() {
                // SAFETY: balances a reference from creation or retain.
                drop(unsafe { $ptr::from_raw(p.cast::<$ty>()) });
            }
        }
    };
}
cf_refcount!(arc_retain, arc_release, Arc, Shared);
cf_refcount!(rc_retain, rc_release, Rc, TimerCtx);

enum Action {
    Once(Box<dyn FnOnce()>),
    Every(Box<dyn FnMut()>),
}
type TimerCtx = (RefCell<Option<Action>>, Rc<PanicLog>);

pub struct Timer {
    timer: CFRetained<CFRunLoopTimer>,
    run_loop: CFRetained<CFRunLoop>,
    mode: Mode,
    panics: Rc<PanicLog>,
}
impl Timer {
    pub fn once(
        rl: &RunLoop,
        d: Duration,
        m: Mode,
        f: impl FnOnce() + 'static,
    ) -> Result<Self, RunLoopError> {
        Self::once_tolerant(rl, d, Duration::ZERO, m, f)
    }
    pub fn once_tolerant(
        rl: &RunLoop,
        d: Duration,
        t: Duration,
        m: Mode,
        f: impl FnOnce() + 'static,
    ) -> Result<Self, RunLoopError> {
        Self::schedule(rl, d, 0.0, t, m, Action::Once(Box::new(f)))
    }
    pub fn repeating(
        rl: &RunLoop,
        d: Duration,
        t: Duration,
        m: Mode,
        f: impl FnMut() + 'static,
    ) -> Result<Self, RunLoopError> {
        if d.is_zero() {
            return Err(RunLoopError::CreateFailed);
        }
        Self::schedule(rl, d, d.as_secs_f64(), t, m, Action::Every(Box::new(f)))
    }
    fn schedule(
        rl: &RunLoop,
        d: Duration,
        iv: f64,
        tol: Duration,
        mode: Mode,
        a: Action,
    ) -> Result<Self, RunLoopError> {
        let panics = Rc::new(PanicLog::default());
        let info = Rc::into_raw(Rc::new((RefCell::new(Some(a)), Rc::clone(&panics))));
        let at = CFAbsoluteTimeGetCurrent() + d.as_secs_f64();
        // SAFETY: version-0 context with `Rc<TimerCtx>` balanced by `rc_retain`/`rc_release`.
        let timer = unsafe {
            let mut ctx: CFRunLoopTimerContext = std::mem::zeroed();
            ctx.info = info.cast_mut().cast();
            ctx.retain = Some(rc_retain);
            ctx.release = Some(rc_release);
            let t = CFRunLoopTimer::new(None, at, iv, 0, 0, Some(fire), &raw mut ctx);
            drop(Rc::from_raw(info));
            t
        }
        .ok_or(RunLoopError::CreateFailed)?;
        if !tol.is_zero() {
            // SAFETY: live timer and finite non-negative tolerance.
            unsafe { timer.set_tolerance(tol.as_secs_f64()) };
        }
        rl.0.add_timer(Some(&timer), mode.cf());
        Ok(Self {
            timer,
            run_loop: rl.0.retain(),
            mode,
            panics,
        })
    }
    #[must_use]
    pub fn is_valid(&self) -> bool {
        self.timer.is_valid()
    }
    pub fn cancel(&self) {
        self.timer.invalidate();
    }
    pub fn take_panics(&self) -> Vec<CallbackPanic> {
        self.panics.take()
    }
}
impl Drop for Timer {
    fn drop(&mut self) {
        self.timer.invalidate();
        self.run_loop
            .remove_timer(Some(&self.timer), self.mode.cf());
    }
}
unsafe extern "C-unwind" fn fire(_: *mut CFRunLoopTimer, info: *mut c_void) {
    if info.is_null() {
        return;
    }
    let ptr = info.cast_const().cast::<TimerCtx>();
    // SAFETY: live `Rc<TimerCtx>` held by timer until `rc_release`; bump strong count so an action
    // dropping its `Timer` (synchronously calling `rc_release` via `CFRunLoopTimerInvalidate`) cannot UAF.
    let ctx = unsafe {
        Rc::increment_strong_count(ptr);
        Rc::from_raw(ptr)
    };
    let res = support::catch("run loop timer", || {
        let Ok(mut slot) = ctx.0.try_borrow_mut() else {
            return;
        };
        if let Some(Action::Every(f)) = slot.as_mut() {
            f();
        } else if let Some(Action::Once(f)) = slot.take() {
            drop(slot);
            f();
        }
    });
    if let Err(p) = res {
        ctx.1.record(p);
    }
}
