#![allow(unsafe_code)]
use crate::support;
use gary_wm_types::Pid;
use objc2_core_foundation::{CFBoolean, CFNumber, CFPreferencesCopyAppValue, CFString};
use std::fs::{OpenOptions, Permissions};
use std::io::{self, Write};
use std::os::fd::{AsFd, AsRawFd};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU64, Ordering};

pub use crate::appkit::workspace::process_bundle_and_launch_date;

#[must_use]
pub fn own_pid() -> Option<Pid> {
    // SAFETY: `getpid` cannot fail.
    Pid::new(unsafe { libc::getpid() })
}
#[must_use]
pub fn is_alive(pid: Pid) -> bool {
    // SAFETY: signal 0 checks existence/permission without sending a signal.
    (unsafe { libc::kill(pid.get(), 0) == 0 })
        || io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}
pub fn all_pids() -> io::Result<Vec<Pid>> {
    // SAFETY: NULL buffer queries count; second call fills writable `pids` buffer.
    unsafe {
        let n = libc::proc_listallpids(null_mut(), 0);
        if n < 0 {
            return Err(io::Error::last_os_error());
        }
        let cap = usize::try_from(n).unwrap_or(0).saturating_add(64);
        let mut pids = vec![0 as libc::pid_t; cap];
        let bytes = i32::try_from(cap.saturating_mul(size_of::<libc::pid_t>()))
            .map_err(|_| io::Error::from_raw_os_error(libc::ENOMEM))?;
        let filled = libc::proc_listallpids(pids.as_mut_ptr().cast(), bytes);
        if filled < 0 {
            return Err(io::Error::last_os_error());
        }
        pids.truncate(usize::try_from(filled).unwrap_or(0).min(cap));
        Ok(pids.into_iter().filter_map(Pid::new).collect())
    }
}
#[must_use]
pub fn name(pid: Pid) -> Option<String> {
    let mut buf = [0_u8; 64];
    // SAFETY: `buf` holds 64 writable bytes.
    let n = unsafe { libc::proc_name(pid.get(), buf.as_mut_ptr().cast(), 64) };
    let bytes = buf.get(..usize::try_from(n).ok().filter(|&k| k > 0)?.min(64))?;
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    Some(String::from_utf8_lossy(&bytes[..end]).into_owned())
}
#[must_use]
pub fn is_discarded(stream: &impl AsFd) -> bool {
    let fd = stream.as_fd().as_raw_fd();
    // SAFETY: zeroed `stat` buffers and valid fd/NUL-terminated path.
    unsafe {
        let (mut out, mut nul): (libc::stat, libc::stat) = (std::mem::zeroed(), std::mem::zeroed());
        if libc::fstat(fd, &raw mut out) != 0 {
            return true;
        }
        if libc::stat(c"/dev/null".as_ptr(), &raw mut nul) != 0 {
            return false;
        }
        out.st_mode & libc::S_IFMT == libc::S_IFCHR && out.st_rdev == nul.st_rdev
    }
}
pub fn watch_pipe_closed(stream: &impl AsFd, on_closed: impl FnOnce() + Send + 'static) {
    let fd = stream.as_fd().as_raw_fd();
    // SAFETY: zeroed `stat`, valid fd, and kqueue setup for pipe/socket EOF detection.
    let kq = unsafe {
        let mut st: libc::stat = std::mem::zeroed();
        if libc::fstat(fd, &raw mut st) != 0 {
            return;
        }
        if !matches!(st.st_mode & libc::S_IFMT, libc::S_IFIFO | libc::S_IFSOCK) {
            return;
        }
        let kq = libc::kqueue();
        if kq < 0 {
            return;
        }
        let mut ch: libc::kevent = std::mem::zeroed();
        ch.ident = usize::try_from(fd).unwrap_or(0);
        ch.filter = libc::EVFILT_WRITE;
        ch.flags = libc::EV_ADD | libc::EV_CLEAR;
        if libc::kevent(kq, &raw const ch, 1, null_mut(), 0, null()) < 0 {
            libc::close(kq);
            return;
        }
        kq
    };
    let _ignored = std::thread::Builder::new()
        .name("gary-wm-pipe-eof".into())
        .spawn(move || {
            // SAFETY: `kq` is owned by this thread; `ev` holds one writable `kevent` slot.
            unsafe {
                let mut ev: libc::kevent = std::mem::zeroed();
                loop {
                    let n = libc::kevent(kq, null(), 0, &raw mut ev, 1, null());
                    if n < 0 {
                        if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                            continue;
                        }
                        break;
                    }
                    if n > 0 && (ev.flags & libc::EV_EOF) != 0 {
                        break;
                    }
                }
                libc::close(kq);
            }
            on_closed();
        });
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StandardStream {
    Output,
    Error,
}
pub fn append_to(stream: StandardStream, path: &Path) -> io::Result<()> {
    let file = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(path)?;
    let tgt = match stream {
        StandardStream::Output => io::stdout().as_raw_fd(),
        StandardStream::Error => io::stderr().as_raw_fd(),
    };
    // SAFETY: redirecting the process's own standard stream atomically via `dup2`.
    if unsafe { libc::dup2(file.as_raw_fd(), tgt) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
#[must_use]
pub fn app_bool_preference(key: &str, app: &str) -> Option<bool> {
    let v = CFPreferencesCopyAppValue(&CFString::from_str(key), &CFString::from_str(app))?;
    v.downcast_ref::<CFBoolean>()
        .map(CFBoolean::as_bool)
        .or_else(|| {
            v.downcast_ref::<CFNumber>()
                .and_then(CFNumber::as_f64)
                .and_then(support::exact_bool)
        })
}
fn set_qos(c: libc::qos_class_t) -> bool {
    // SAFETY: valid QoS class for calling thread.
    unsafe { libc::pthread_set_qos_class_self_np(c, 0) == 0 }
}
pub fn set_current_thread_user_interactive() -> bool {
    set_qos(libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE)
}
pub fn set_current_thread_utility() -> bool {
    set_qos(libc::qos_class_t::QOS_CLASS_UTILITY)
}

/// Sets `SIG_IGN` for `SIGTERM`, `SIGINT`, `SIGHUP`, and `SIGPIPE` so the `--recover-parked`
/// watchdog cannot be aborted mid-recovery by terminal or session teardown signals.
pub fn ignore_recovery_signals() {
    for sig in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP, libc::SIGPIPE] {
        // SAFETY: `SIG_IGN` is a valid disposition for these catchable POSIX signals.
        unsafe {
            libc::signal(sig, libc::SIG_IGN);
        }
    }
}

/// Atomically writes `bytes` to `path` with `0o600` file permissions via a sibling temporary file,
/// calling `sync_all()` before renaming into place and cleaning up on any failure.
pub fn write_atomic_0600(path: &Path, bytes: &[u8]) -> io::Result<()> {
    static NEXT_SEQ: AtomicU64 = AtomicU64::new(0);
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let pid = std::process::id();
    let (mut file, tmp_path) = loop {
        let seq = NEXT_SEQ.fetch_add(1, Ordering::Relaxed);
        let candidate: PathBuf = dir.join(format!(".gary-wm-atomic-{pid}-{seq}.tmp"));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&candidate)
        {
            Ok(f) => break (f, candidate),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    };
    let result = (|| -> io::Result<()> {
        file.set_permissions(Permissions::from_mode(0o600))?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&tmp_path, path)
    })();
    if result.is_err() {
        let _ignored = std::fs::remove_file(&tmp_path);
    }
    result
}

/// Parses raw bytes from `kern.bootsessionuuid` (trimming trailing NUL and ASCII whitespace).
#[must_use]
pub fn parse_boot_session_uuid(bytes: &[u8]) -> Option<String> {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    let trimmed = bytes.get(..end)?.trim_ascii();
    let text = std::str::from_utf8(trimmed).ok()?;
    (!text.is_empty()).then(|| text.to_owned())
}

/// Returns the kernel boot-session UUID (`kern.bootsessionuuid`), which changes on every reboot.
#[must_use]
pub fn boot_session_uuid() -> Option<String> {
    let mut buf = [0u8; 128];
    let mut len = buf.len();
    // SAFETY: `kern.bootsessionuuid` is a static NUL-terminated sysctl name; `buf` holds `len`
    // writable bytes and `oldlenp` points to `len`.
    let rc = unsafe {
        libc::sysctlbyname(
            c"kern.bootsessionuuid".as_ptr(),
            buf.as_mut_ptr().cast(),
            &raw mut len,
            null_mut(),
            0,
        )
    };
    if rc != 0 || len == 0 {
        return None;
    }
    parse_boot_session_uuid(buf.get(..len.min(buf.len()))?)
}

/// Sentinel written to the recovery watchdog's stdin pipe before closing on graceful shutdown.
///
/// Protocol:
/// - Receiving `"clean\n"` before EOF -> watchdog exits silently without touching windows.
/// - Receiving EOF without `"clean"` (e.g. parent crash or `SIGKILL`) -> watchdog rescues parked
///   windows from `<journal_path>`.
pub const WATCHDOG_CLEAN_SIGNAL: &[u8] = b"clean\n";

/// Action the parked-window recovery watchdog should perform once its parent stdin pipe reaches EOF.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WatchdogAction {
    /// Parent wrote the clean-shutdown sentinel before closing the pipe; exit silently.
    CleanExit,
    /// Pipe closed without the clean-shutdown sentinel (crash or `SIGKILL`); recover parked windows.
    Recover,
}

/// Decides the watchdog action from the bytes read from stdin prior to EOF.
#[must_use]
pub fn parse_watchdog_signal(bytes: &[u8]) -> WatchdogAction {
    if bytes.windows(b"clean".len()).any(|w| w == b"clean") {
        WatchdogAction::CleanExit
    } else {
        WatchdogAction::Recover
    }
}

enum WatchdogState {
    Armed { child: Child, pipe: ChildStdin },
    Disarmed,
}

/// `SIGKILL`-safe child watchdog that rescues parked windows if the parent dies unexpectedly.
///
/// Spawns `<executable> --recover-parked <journal_path>` in its own process group
/// (`process_group(0)`, via `posix_spawn`) with a `FD_CLOEXEC` stdin pipe held open by the parent.
/// If the parent is `SIGKILL`ed or aborts, the kernel closes the write end immediately without
/// writing [`WATCHDOG_CLEAN_SIGNAL`], causing the watchdog to see EOF and run recovery.
///
/// Dropping `RecoveryWatchdog` writes [`WATCHDOG_CLEAN_SIGNAL`] before closing the pipe so the
/// watchdog exits silently during normal shutdown.
pub struct RecoveryWatchdog {
    state: WatchdogState,
}

impl RecoveryWatchdog {
    /// Spawns `<executable> --recover-parked <journal_path>` in its own process group and arms
    /// the watchdog pipe.
    pub fn spawn(executable: &Path, journal_path: &Path) -> io::Result<Self> {
        let mut cmd = Command::new(executable);
        cmd.arg("--recover-parked")
            .arg(journal_path)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0);
        let mut child = cmd.spawn()?;
        let Some(pipe) = child.stdin.take() else {
            let _ignored = child.kill();
            let _ignored = child.wait();
            return Err(io::Error::other("recovery watchdog stdin pipe missing"));
        };
        if let Err(err) = ensure_cloexec(pipe.as_raw_fd()) {
            let _ignored = child.kill();
            let _ignored = child.wait();
            drop(pipe);
            return Err(err);
        }
        Ok(Self {
            state: WatchdogState::Armed { child, pipe },
        })
    }

    /// Spawns the current executable with `--recover-parked <journal_path>`.
    pub fn spawn_current_exe(journal_path: &Path) -> io::Result<Self> {
        let exe = std::env::current_exe()?;
        Self::spawn(&exe, journal_path)
    }

    /// Returns the child watchdog's PID while armed.
    #[must_use]
    pub fn pid(&self) -> Option<Pid> {
        match &self.state {
            WatchdogState::Armed { child, .. } => i32::try_from(child.id()).ok().and_then(Pid::new),
            WatchdogState::Disarmed => None,
        }
    }

    /// Signals clean shutdown (`"clean\n"`), closes the pipe, and waits for the watchdog to exit.
    pub fn shutdown_and_wait(mut self) -> io::Result<ExitStatus> {
        match std::mem::replace(&mut self.state, WatchdogState::Disarmed) {
            WatchdogState::Armed { mut child, pipe } => {
                signal_clean_shutdown(pipe);
                child.wait()
            }
            WatchdogState::Disarmed => Err(io::Error::other("recovery watchdog already disarmed")),
        }
    }
}

impl Drop for RecoveryWatchdog {
    fn drop(&mut self) {
        if let WatchdogState::Armed { mut child, pipe } =
            std::mem::replace(&mut self.state, WatchdogState::Disarmed)
        {
            signal_clean_shutdown(pipe);
            let _ignored = child.try_wait();
        }
    }
}

fn signal_clean_shutdown(mut pipe: ChildStdin) {
    let _ignored = pipe.write_all(WATCHDOG_CLEAN_SIGNAL);
    let _ignored = pipe.flush();
    drop(pipe);
}

fn ensure_cloexec(fd: std::os::fd::RawFd) -> io::Result<()> {
    // SAFETY: `fd` is an open file descriptor owned by `ChildStdin`; `F_GETFD`/`F_SETFD` only
    // read/set descriptor flags.
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFD);
        if flags < 0 {
            return Err(io::Error::last_os_error());
        }
        if (flags & libc::FD_CLOEXEC) == 0
            && libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC) < 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}
