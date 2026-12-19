#![allow(unsafe_code)]
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::ptr;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Fired {
    Wake,
    Vnode { token: u64, notes: u32 },
    Signal(i32),
}
#[derive(Debug)]
pub(crate) struct Kqueue(OwnedFd);

impl Kqueue {
    pub(crate) fn new() -> io::Result<Self> {
        // SAFETY: `kqueue` returns a fresh fd or -1; `OwnedFd` owns it; `FD_CLOEXEC` is valid.
        let fd = unsafe {
            let raw = libc::kqueue();
            if raw < 0 {
                return Err(io::Error::last_os_error());
            }
            let fd = OwnedFd::from_raw_fd(raw);
            if libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) < 0 {
                return Err(io::Error::last_os_error());
            }
            fd
        };
        let q = Self(fd);
        q.change(0, libc::EVFILT_USER, libc::EV_ADD | libc::EV_CLEAR, 0, 0)?;
        Ok(q)
    }
    pub(crate) fn change(
        &self,
        ident: usize,
        filter: i16,
        flags: u16,
        fflags: u32,
        udata: u64,
    ) -> io::Result<()> {
        let ch = libc::kevent {
            ident,
            filter,
            flags: flags | libc::EV_RECEIPT,
            fflags,
            data: 0,
            udata: ptr::without_provenance_mut(usize::try_from(udata).unwrap_or(usize::MAX)),
        };
        let (fd, mut out) = (self.0.as_raw_fd(), ch);
        // SAFETY: one change in, one receipt slot out; NULL timeout with EV_RECEIPT.
        let n = unsafe { libc::kevent(fd, &raw const ch, 1, &raw mut out, 1, ptr::null()) };
        if n < 0 {
            return Err(io::Error::last_os_error());
        }
        if n == 1 && out.flags & libc::EV_ERROR != 0 && out.data != 0 {
            return Err(io::Error::from_raw_os_error(
                i32::try_from(out.data).unwrap_or(libc::EINVAL),
            ));
        }
        Ok(())
    }
    pub(crate) fn wake(&self) -> io::Result<()> {
        self.change(0, libc::EVFILT_USER, 0, libc::NOTE_TRIGGER, 0)
    }
    pub(crate) fn wait(&self, timeout: Option<Duration>) -> io::Result<Vec<Fired>> {
        // SAFETY: all-zero `libc::kevent` array is valid output storage for `kevent`.
        let mut events: [libc::kevent; 32] = unsafe { std::mem::zeroed() };
        let spec = timeout.map(|d| libc::timespec {
            tv_sec: libc::time_t::try_from(d.as_secs()).unwrap_or(libc::time_t::MAX),
            tv_nsec: libc::c_long::from(d.subsec_nanos()),
        });
        let sp = spec.as_ref().map_or(ptr::null(), ptr::from_ref);
        let fd = self.0.as_raw_fd();
        let n = loop {
            // SAFETY: no changes in; `events` holds 32 slots; `sp` is null or outlives call.
            let n = unsafe { libc::kevent(fd, ptr::null(), 0, events.as_mut_ptr(), 32, sp) };
            if n >= 0 {
                break usize::try_from(n).unwrap_or(0);
            }
            let err = io::Error::last_os_error();
            if err.kind() != io::ErrorKind::Interrupted {
                return Err(err);
            }
        };
        Ok(events[..n]
            .iter()
            .filter_map(|e| match e.filter {
                libc::EVFILT_USER => Some(Fired::Wake),
                libc::EVFILT_VNODE => Some(Fired::Vnode {
                    token: e.udata.addr() as u64,
                    notes: e.fflags,
                }),
                libc::EVFILT_SIGNAL => i32::try_from(e.ident).ok().map(Fired::Signal),
                _ => None,
            })
            .collect())
    }
}
