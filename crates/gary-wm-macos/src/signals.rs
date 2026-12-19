#![allow(unsafe_code)]
use crate::kqueue::{Fired, Kqueue};
use crate::support::lock;
use std::collections::BTreeMap;
use std::io;
use std::ptr;
use std::sync::Mutex;
use std::time::Duration;

macro_rules! signals {
    ($($v:ident = $c:path;)+) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        #[repr(i32)]
        pub enum Signal { $($v = $c),+ }
        impl Signal {
            #[must_use]
            pub const fn number(self) -> i32 { self as i32 }
            #[must_use]
            pub const fn from_number(n: i32) -> Option<Self> {
                match n { $($c => Some(Self::$v),)+ _ => None }
            }
        }
    };
}
signals! {
    Hangup = libc::SIGHUP; Interrupt = libc::SIGINT; Terminate = libc::SIGTERM;
    User1 = libc::SIGUSR1; User2 = libc::SIGUSR2;
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignalWait {
    Signals(Vec<Signal>),
    Woken(Vec<Signal>),
    TimedOut,
}
#[derive(Debug)]
pub struct SignalWatcher {
    queue: Kqueue,
    signals: Vec<Signal>,
}

static CLAIMS: Mutex<BTreeMap<i32, (usize, libc::sigaction)>> = Mutex::new(BTreeMap::new());
fn claim(num: i32) -> io::Result<()> {
    let mut map = lock(&CLAIMS);
    if let Some((n, _)) = map.get_mut(&num) {
        *n = n.saturating_add(1);
        return Ok(());
    }
    // SAFETY: zeroed `sigaction` structs and valid catchable signal number.
    let prev = unsafe {
        let (mut ign, mut prev): (libc::sigaction, libc::sigaction) =
            (std::mem::zeroed(), std::mem::zeroed());
        ign.sa_sigaction = libc::SIG_IGN;
        if libc::sigaction(num, &raw const ign, &raw mut prev) != 0 {
            return Err(io::Error::last_os_error());
        }
        prev
    };
    map.insert(num, (1, prev));
    Ok(())
}
fn release(num: i32) {
    let mut map = lock(&CLAIMS);
    let last = map.get_mut(&num).is_some_and(|(n, _)| {
        *n = n.saturating_sub(1);
        *n == 0
    });
    if last && let Some((_, prev)) = map.remove(&num) {
        // SAFETY: restores the prior `sigaction` saved when claimed.
        let _ignored = unsafe { libc::sigaction(num, &raw const prev, ptr::null_mut()) };
    }
}
impl SignalWatcher {
    pub fn new(signals: &[Signal]) -> io::Result<Self> {
        let mut w = Self {
            queue: Kqueue::new()?,
            signals: Vec::new(),
        };
        for &sig in signals {
            if w.signals.contains(&sig) {
                continue;
            }
            let id = usize::try_from(sig.number()).unwrap_or(0);
            w.queue
                .change(id, libc::EVFILT_SIGNAL, libc::EV_ADD, 0, 0)?;
            if let Err(e) = claim(sig.number()) {
                let _ignored = w
                    .queue
                    .change(id, libc::EVFILT_SIGNAL, libc::EV_DELETE, 0, 0);
                return Err(e);
            }
            w.signals.push(sig);
        }
        Ok(w)
    }
    pub fn wait(&self, timeout: Option<Duration>) -> io::Result<SignalWait> {
        loop {
            let fired = self.queue.wait(timeout)?;
            let sigs: Vec<_> = fired
                .iter()
                .filter_map(|f| match f {
                    Fired::Signal(n) => {
                        Signal::from_number(*n).filter(|s| self.signals.contains(s))
                    }
                    _ => None,
                })
                .collect();
            if fired.contains(&Fired::Wake) {
                return Ok(SignalWait::Woken(sigs));
            } else if !sigs.is_empty() {
                return Ok(SignalWait::Signals(sigs));
            } else if fired.is_empty() {
                return Ok(SignalWait::TimedOut);
            }
        }
    }
    pub fn wake(&self) -> io::Result<()> {
        self.queue.wake()
    }
}
impl Drop for SignalWatcher {
    fn drop(&mut self) {
        for &sig in &self.signals {
            let id = usize::try_from(sig.number()).unwrap_or(0);
            let _ignored = self
                .queue
                .change(id, libc::EVFILT_SIGNAL, libc::EV_DELETE, 0, 0);
            release(sig.number());
        }
    }
}
pub fn foundation_child(cmd: &mut std::process::Command) -> &mut std::process::Command {
    use std::os::unix::process::CommandExt as _;
    // SAFETY: child-only `pre_exec` calls only async-signal-safe `libc::signal`.
    unsafe {
        cmd.pre_exec(|| {
            for n in 1..32 {
                if n != libc::SIGKILL && n != libc::SIGSTOP {
                    let _ignored = libc::signal(n, libc::SIG_DFL);
                }
            }
            Ok(())
        });
    }
    cmd.process_group(0)
}
