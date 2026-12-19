#![allow(unsafe_code)]
use crate::kqueue::{Fired, Kqueue};
use crate::support::{self, CallbackPanic, lock};
use std::collections::BTreeMap;
use std::ffi::CString;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct FsChanges(u32);
impl FsChanges {
    pub const NONE: Self = Self(0);
    pub const WRITE: Self = Self(libc::NOTE_WRITE);
    pub const ALL: Self = Self(0x7F);
    pub const WATCHED: Self = Self(0x7F & !libc::NOTE_LINK);
    #[must_use]
    pub const fn from_notes(n: u32) -> Self {
        Self(n & Self::ALL.0)
    }
    #[must_use]
    pub const fn bits(self) -> u32 {
        self.0
    }
    #[must_use]
    pub const fn contains(self, o: Self) -> bool {
        self.0 & o.0 == o.0
    }
    #[must_use]
    pub const fn detaches(self) -> bool {
        self.0 & (libc::NOTE_DELETE | libc::NOTE_RENAME | libc::NOTE_REVOKE) != 0
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct WatchToken(u64);
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FsEvent {
    pub token: WatchToken,
    pub changes: FsChanges,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FileIdentity {
    pub device: u64,
    pub inode: u64,
}
impl FileIdentity {
    #[must_use]
    pub fn of(path: &Path) -> Option<Self> {
        std::fs::metadata(path).ok().map(|m| Self {
            device: m.dev(),
            inode: m.ino(),
        })
    }
}

/// Opens `path` with `O_EVTONLY` (skipping FIFOs so the caller never blocks) and returns its
/// `(device, inode)` identity.
#[must_use]
pub fn open_evtonly_identity(path: &Path) -> Option<FileIdentity> {
    if std::fs::metadata(path).is_ok_and(|m| m.file_type().is_fifo()) {
        return None;
    }
    std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_EVTONLY)
        .open(path)
        .ok()?
        .metadata()
        .ok()
        .map(|m| FileIdentity {
            device: m.dev(),
            inode: m.ino(),
        })
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Watch {
    pub token: WatchToken,
    pub identity: FileIdentity,
}
#[derive(Debug)]
pub enum WatchError {
    InvalidPath,
    Io(io::Error),
    Closed,
}
impl From<io::Error> for WatchError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Wait {
    Events(Vec<FsEvent>),
    Woken(Vec<FsEvent>),
    TimedOut,
    Closed(Vec<FsEvent>),
}
#[derive(Debug)]
pub enum WatchThreadError {
    Io(io::Error),
    Panicked(CallbackPanic),
    Join,
}
err_impl! {
    WatchError => |s, f| write!(f, "fs_watch: {s:?}");
    WatchThreadError => |s, f| write!(f, "fs_watch: {s:?}");
}

#[derive(Debug)]
struct State {
    watches: BTreeMap<WatchToken, OwnedFd>,
    closed: bool,
    next: u64,
}
#[derive(Clone, Debug)]
pub struct FsWatcher(Arc<(Kqueue, Mutex<State>)>);
impl FsWatcher {
    pub fn new() -> io::Result<Self> {
        let st = State {
            watches: BTreeMap::new(),
            closed: false,
            next: 1,
        };
        Ok(Self(Arc::new((Kqueue::new()?, Mutex::new(st)))))
    }
    pub fn watch(&self, path: &Path) -> Result<Watch, WatchError> {
        let cpath =
            CString::new(path.as_os_str().as_bytes()).map_err(|_| WatchError::InvalidPath)?;
        // SAFETY: NUL-terminated path; `open` returns a fresh fd owned by `OwnedFd` or -1.
        let fd = unsafe {
            let raw = libc::open(cpath.as_ptr(), libc::O_EVTONLY | libc::O_CLOEXEC);
            if raw < 0 {
                return Err(io::Error::last_os_error().into());
            }
            OwnedFd::from_raw_fd(raw)
        };
        let identity = FileIdentity::of(path).ok_or_else(io::Error::last_os_error)?;
        let raw = fd.as_raw_fd();
        let mut st = lock(&self.0.1);
        if st.closed {
            return Err(WatchError::Closed);
        }
        let token = WatchToken(st.next);
        st.next = st.next.saturating_add(1);
        st.watches.insert(token, fd);
        let id = usize::try_from(raw).map_err(|_| io::Error::from_raw_os_error(libc::EBADF))?;
        let (fl, notes) = (libc::EV_ADD | libc::EV_CLEAR, FsChanges::WATCHED.bits());
        if let Err(e) = self.0.0.change(id, libc::EVFILT_VNODE, fl, notes, token.0) {
            let _ignored = st.watches.remove(&token);
            return Err(e.into());
        }
        Ok(Watch { token, identity })
    }
    pub fn unwatch(&self, token: WatchToken) {
        drop(lock(&self.0.1).watches.remove(&token));
    }
    #[must_use]
    pub fn watches(&self) -> Vec<WatchToken> {
        lock(&self.0.1).watches.keys().copied().collect()
    }
    pub fn wait(&self, timeout: Option<Duration>) -> io::Result<Wait> {
        loop {
            if lock(&self.0.1).closed {
                return Ok(Wait::Closed(Vec::new()));
            }
            let fired = self.0.0.wait(timeout)?;
            let mut st = lock(&self.0.1);
            let evs: Vec<_> = fired
                .iter()
                .filter_map(|&f| {
                    let Fired::Vnode { token, notes } = f else {
                        return None;
                    };
                    let tok = WatchToken(token);
                    if !st.watches.contains_key(&tok) {
                        return None;
                    }
                    let ch = FsChanges::from_notes(notes & FsChanges::WATCHED.bits());
                    (st.closed || ch != FsChanges::NONE).then_some(FsEvent {
                        token: tok,
                        changes: ch,
                    })
                })
                .collect();
            if st.closed {
                let drained = std::mem::take(&mut st.watches);
                drop((st, drained));
                return Ok(Wait::Closed(evs));
            }
            drop(st);
            if fired.contains(&Fired::Wake) {
                return Ok(Wait::Woken(evs));
            } else if fired.is_empty() {
                return Ok(Wait::TimedOut);
            } else if !evs.is_empty() {
                return Ok(Wait::Events(evs));
            }
        }
    }
    pub fn wake(&self) -> io::Result<()> {
        self.0.0.wake()
    }
    pub fn close(&self) -> io::Result<()> {
        lock(&self.0.1).closed = true;
        self.0.0.wake()
    }
    pub fn spawn(
        &self,
        mut f: impl FnMut(Vec<FsEvent>) + Send + 'static,
    ) -> io::Result<WatchThread> {
        let w = self.clone();
        let h = std::thread::Builder::new()
            .name("gary-wm.fs-watch".into())
            .spawn(move || {
                loop {
                    let (evs, last) = match w.wait(None).map_err(WatchThreadError::Io)? {
                        Wait::Events(e) | Wait::Woken(e) => (e, false),
                        Wait::TimedOut => (Vec::new(), false),
                        Wait::Closed(e) => (e, true),
                    };
                    if !evs.is_empty() {
                        support::catch("file watcher", || f(evs))
                            .map_err(WatchThreadError::Panicked)?;
                    }
                    if last {
                        return Ok(());
                    }
                }
            })?;
        Ok(WatchThread(self.clone(), Some(h)))
    }
}

#[derive(Debug)]
pub struct WatchThread(FsWatcher, Option<JoinHandle<Result<(), WatchThreadError>>>);
impl WatchThread {
    pub fn stop(mut self) -> Result<(), WatchThreadError> {
        self.finish()
    }
    fn finish(&mut self) -> Result<(), WatchThreadError> {
        self.0.close().map_err(WatchThreadError::Io)?;
        self.1
            .take()
            .map_or(Ok(()), |h| h.join().map_err(|_| WatchThreadError::Join)?)
    }
}
impl Drop for WatchThread {
    fn drop(&mut self) {
        let _ignored = self.finish();
    }
}
