pub mod executors;
pub mod observe;
pub mod sources;
pub mod ui;

use std::collections::{BTreeMap, VecDeque};
use std::io::Write;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant as StdInstant, SystemTime, UNIX_EPOCH};

use gary_wm_core::effect::{Level, LogLine, Stamp};
use gary_wm_core::event::Event;
use gary_wm_core::time::{Instant, WallTime};

pub type Seam = Arc<Queue>;

pub fn guarded<T>(body: impl FnOnce() -> T) -> Option<T> {
    catch_unwind(AssertUnwindSafe(body)).ok()
}

fn write_stream(mut w: impl Write, text: &str) {
    drop(w.write_all(text.as_bytes()).and_then(|()| w.flush()));
}

pub fn write_stderr(text: &str) {
    write_stream(std::io::stderr().lock(), text);
}

fn write_log(line: &LogLine) {
    let text = match line.stamp {
        Stamp::TimeOfDay => format!("{} {}\n", stamp(), line.message),
        Stamp::Plain => format!("{}\n", line.message),
    };
    match line.level {
        Level::Debug => {}
        Level::Info => write_stream(std::io::stdout().lock(), &text),
        Level::Warning => write_stderr(&text),
    }
}

pub enum Item {
    Event(Event),
    Commands,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Idle,
    Scheduled,
    Closed,
}

pub struct Queue {
    state: Mutex<(VecDeque<Item>, Phase)>,
    wake: Box<dyn Fn() + Send + Sync>,
    logging: bool,
}

impl Queue {
    pub fn new(wake: impl Fn() + Send + Sync + 'static, logging: bool) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new((VecDeque::new(), Phase::Idle)),
            wake: Box::new(wake),
            logging,
        })
    }

    pub fn push(&self, item: Item) {
        let wake = {
            let mut s = lock(&self.state);
            if s.1 == Phase::Closed {
                return;
            }
            s.0.push_back(item);
            std::mem::replace(&mut s.1, Phase::Scheduled) == Phase::Idle
        };
        if wake {
            (self.wake)();
        }
    }

    pub fn deliver(&self, event: Event) {
        self.push(Item::Event(event));
    }

    pub fn pop(&self) -> Option<Item> {
        let mut s = lock(&self.state);
        let item = s.0.pop_front();
        if item.is_none() && s.1 == Phase::Scheduled {
            s.1 = Phase::Idle;
        }
        item
    }

    pub fn len(&self) -> usize {
        lock(&self.state).0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn close(&self) -> Vec<Item> {
        let mut s = lock(&self.state);
        s.1 = Phase::Closed;
        s.0.drain(..).collect()
    }

    pub fn log(&self, level: Level, msg: impl Into<String>) {
        self.log_line(&LogLine::plain(level, msg.into()));
    }

    pub fn log_line(&self, line: &LogLine) {
        if self.logging {
            write_log(line);
        }
    }
}

pub fn uptime() -> Instant {
    Instant::from_nanos(gary_wm_macos::time::uptime_nanos())
}

#[expect(clippy::disallowed_methods, reason = "shell calendar clock")]
pub fn wall() -> WallTime {
    let us = match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(d) => i64::try_from(d.as_micros()).unwrap_or(i64::MAX),
        Err(e) => i64::try_from(e.duration().as_micros()).map_or(i64::MIN, |m| -m),
    };
    WallTime::from_micros(us)
}

pub fn stamp() -> String {
    gary_wm_macos::time::local_time_stamp()
}

pub type Job = Box<dyn FnOnce() + Send>;

#[derive(Clone, Copy)]
pub enum Qos {
    UserInteractive,
    Utility,
    Default,
}

pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

#[expect(
    clippy::disallowed_methods,
    reason = "bounded shutdown wait uses monotonic clock"
)]
pub fn mono_now() -> StdInstant {
    StdInstant::now()
}

struct LanesInner {
    open: bool,
    senders: BTreeMap<i32, Sender<Job>>,
    workers: usize,
}

struct LanesShared {
    inner: Mutex<LanesInner>,
    changed: Condvar,
}

pub struct Lanes {
    prefix: &'static str,
    qos: Qos,
    state: Arc<LanesShared>,
}

impl Lanes {
    pub fn new(prefix: &'static str, qos: Qos) -> Self {
        Self {
            prefix,
            qos,
            state: Arc::new(LanesShared {
                inner: Mutex::new(LanesInner {
                    open: true,
                    senders: BTreeMap::new(),
                    workers: 0,
                }),
                changed: Condvar::new(),
            }),
        }
    }

    pub fn submit(&self, key: i32, job: Job) -> Result<(), Job> {
        let mut st = lock(&self.state.inner);
        if !st.open {
            return Err(job);
        }
        let tx = match st.senders.get(&key) {
            Some(s) => s.clone(),
            None => {
                let (tx, rx) = mpsc::channel();
                st.workers += 1;
                let (sh, qos) = (Arc::clone(&self.state), self.qos);
                let name = if key == 0 {
                    self.prefix.to_owned()
                } else {
                    format!("{}.{key}", self.prefix)
                };
                if thread::Builder::new()
                    .name(name)
                    .spawn(move || {
                        let _ = match qos {
                            Qos::UserInteractive => {
                                gary_wm_macos::process::set_current_thread_user_interactive()
                            }
                            Qos::Utility => gary_wm_macos::process::set_current_thread_utility(),
                            Qos::Default => true,
                        };
                        while let Ok(job) = rx.recv() {
                            if lock(&sh.inner).open {
                                let _ = guarded(job);
                            }
                        }
                        lock(&sh.inner).workers -= 1;
                        sh.changed.notify_all();
                    })
                    .is_err()
                {
                    st.workers -= 1;
                    self.state.changed.notify_all();
                    return Err(job);
                }
                st.senders.insert(key, tx.clone());
                tx
            }
        };
        tx.send(job).map_err(|mpsc::SendError(j)| {
            st.senders.remove(&key);
            j
        })
    }

    pub fn drain(&self, within: Duration) -> bool {
        let (tx, rx) = mpsc::channel();
        if self
            .submit(
                0,
                Box::new(move || {
                    let _ok = tx.send(());
                }),
            )
            .is_err()
        {
            return lock(&self.state.inner).workers == 0;
        }
        matches!(
            rx.recv_timeout(within),
            Ok(()) | Err(mpsc::RecvTimeoutError::Disconnected)
        )
    }

    pub fn forget(&self, key: i32) {
        lock(&self.state.inner).senders.remove(&key);
    }

    pub fn shut(&self) {
        let mut st = lock(&self.state.inner);
        st.open = false;
        st.senders.clear();
    }

    pub fn wait(&self, deadline: StdInstant) -> usize {
        let mut st = lock(&self.state.inner);
        while st.workers > 0 {
            let left = deadline.saturating_duration_since(mono_now());
            if left.is_zero() {
                break;
            }
            st = self
                .state
                .changed
                .wait_timeout(st, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        st.workers
    }
}

pub fn bounded(name: &str, within: Duration, work: impl FnOnce() + Send + 'static) -> bool {
    let (tx, rx) = mpsc::channel();
    let ok = thread::Builder::new().name(name.to_owned()).spawn(move || {
        let _ = guarded(work);
        let _ok = tx.send(());
    });
    ok.is_ok() && rx.recv_timeout(within).is_ok()
}
