#![cfg_attr(all(not(debug_assertions), not(test)), no_std)]
#![cfg_attr(all(not(debug_assertions), not(test)), no_main)]
#![allow(unsafe_code)]

mod framing;

use core::ffi::{CStr, c_char, c_int};
use core::ops::{Deref, DerefMut};
use core::ptr::{null, null_mut};
use core::slice;

use framing::{OutputSink, ReplyIo, ReplyRead, StreamRead, SubscribeIo, WriteStatus};

const USAGE: &[u8] = b"usage: gary-wm <command> (see gary-wm help) | app\n";

#[link(name = "System")]
unsafe extern "C" {
    fn _NSGetExecutablePath(buf: *mut c_char, bufsize: *mut u32) -> c_int;
}

#[cfg(all(not(debug_assertions), not(test)))]
#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    // SAFETY: `_exit` terminates immediately without unwinding.
    unsafe { libc::_exit(1) }
}

#[cfg(all(not(debug_assertions), not(test)))]
#[unsafe(no_mangle)]
pub extern "C" fn main(argc: c_int, argv: *const *const c_char) -> c_int {
    run_cli(argc, argv)
}

#[cfg(any(debug_assertions, test))]
fn main() -> std::process::ExitCode {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt as _;
    let storage: Vec<CString> = std::env::args_os()
        .map(|a| CString::new(a.as_os_str().as_bytes()).unwrap_or_default())
        .collect();
    let mut ptrs: Vec<*const c_char> = storage.iter().map(|s| s.as_ptr()).collect();
    ptrs.push(null());
    let argc = c_int::try_from(storage.len()).unwrap_or(0);
    let code = run_cli(argc, ptrs.as_ptr());
    std::process::ExitCode::from(u8::try_from(code).unwrap_or(1))
}

fn run_cli(argc: c_int, argv: *const *const c_char) -> c_int {
    // SAFETY: ignoring SIGPIPE makes writes to closed pipes or sockets return EPIPE instead of killing the process.
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_IGN);
    }
    let n = usize::try_from(argc).unwrap_or(0);
    if n <= 1 || argv.is_null() {
        let mut plist = [0u8; 4096];
        let plen = read_info_plist(&mut plist);
        if plen > 0 && plist_value(&plist[..plen], b"CFBundleIdentifier").is_some() {
            return exec_daemon(1, argv, true);
        }
        write_stderr_fd(USAGE);
        return 64;
    }
    let cmd = arg_bytes(argv, 1);
    if n == 2 && cmd.starts_with(b"-psn_") {
        return exec_daemon(1, argv, true);
    }
    match cmd {
        b"app" | b"doctor" | b"debug" | b"help" | b"--help" | b"-h" | b"skill" => {
            exec_daemon(argc, argv, false)
        }
        b"version" | b"--version" | b"-v" => {
            let mut plist = [0u8; 4096];
            let plen = read_info_plist(&mut plist);
            let ver = plist_value(&plist[..plen], b"CFBundleShortVersionString").unwrap_or(b"dev");
            let bld = plist_value(&plist[..plen], b"CFBundleVersion").unwrap_or(b"0");
            let mut out = [0u8; 256];
            let mut k = 0;
            k = push_bytes(&mut out, k, b"gary-wm ");
            k = push_bytes(&mut out, k, ver);
            k = push_bytes(&mut out, k, b" (");
            k = push_bytes(&mut out, k, bld);
            k = push_bytes(&mut out, k, b")\n");
            let _ = write_all_fd(1, &out[..k]);
            0
        }
        b"recover" => send_or_exec(b"recover", argc, argv),
        b"subscribe" => {
            let mut line = [0u8; 8192];
            let Some(len) = join_args(argc, argv, &mut line) else {
                return exec_daemon(argc, argv, false);
            };
            subscribe_or_exec(&line[..len], argc, argv)
        }
        _ => {
            let mut line = [0u8; 8192];
            let Some(len) = join_args(argc, argv, &mut line) else {
                return exec_daemon(argc, argv, false);
            };
            send_or_exec(&line[..len], argc, argv)
        }
    }
}

fn arg_bytes<'a>(argv: *const *const c_char, index: usize) -> &'a [u8] {
    // SAFETY: caller ensures `index < argc` and `argv` is non-null.
    let ptr = unsafe { *argv.add(index) };
    if ptr.is_null() {
        return b"";
    }
    // SAFETY: `argv[index]` is a NUL-terminated C string.
    unsafe { CStr::from_ptr(ptr).to_bytes() }
}

fn push_bytes(dst: &mut [u8], pos: usize, src: &[u8]) -> usize {
    let take = src.len().min(dst.len().saturating_sub(pos));
    dst[pos..pos + take].copy_from_slice(&src[..take]);
    pos + take
}

fn join_args(argc: c_int, argv: *const *const c_char, out: &mut [u8]) -> Option<usize> {
    let n = usize::try_from(argc).unwrap_or(0);
    let raw = n > 1 && arg_bytes(argv, 1) == b"exec-and-forget";
    let mut k = 0;
    for i in 1..n {
        if i > 1 {
            if k >= out.len() {
                return None;
            }
            out[k] = b' ';
            k += 1;
        }
        let w = arg_bytes(argv, i);
        let plain = raw
            || (!w.is_empty()
                && !w
                    .iter()
                    .any(|&b| b.is_ascii_whitespace() || b >= 0x80 || b == b'\'' || b == b'"'));
        if plain {
            if k + w.len() > out.len() {
                return None;
            }
            out[k..k + w.len()].copy_from_slice(w);
            k += w.len();
        } else if !w.contains(&b'\'') {
            if k + w.len() + 2 > out.len() {
                return None;
            }
            out[k] = b'\'';
            out[k + 1..k + 1 + w.len()].copy_from_slice(w);
            out[k + 1 + w.len()] = b'\'';
            k += w.len() + 2;
        } else if !w.contains(&b'"') {
            if k + w.len() + 2 > out.len() {
                return None;
            }
            out[k] = b'"';
            out[k + 1..k + 1 + w.len()].copy_from_slice(w);
            out[k + 1 + w.len()] = b'"';
            k += w.len() + 2;
        } else {
            return None;
        }
    }
    Some(k)
}

struct OwnedFd(c_int);

impl OwnedFd {
    fn raw(&self) -> c_int {
        self.0
    }
}

impl Drop for OwnedFd {
    fn drop(&mut self) {
        // SAFETY: `self.0` is an open file descriptor owned by this wrapper and closed once on drop.
        unsafe {
            libc::close(self.0);
        }
    }
}

struct HeapBuf {
    ptr: *mut u8,
    len: usize,
}

impl HeapBuf {
    fn alloc(len: usize) -> Option<Self> {
        if len == 0 {
            return None;
        }
        // SAFETY: `len` is non-zero; `calloc` returns null or a valid zero-initialized allocation freed in `Drop`.
        let ptr = unsafe { libc::calloc(len, 1).cast::<u8>() };
        if ptr.is_null() {
            return None;
        }
        Some(Self { ptr, len })
    }
}

impl Deref for HeapBuf {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        // SAFETY: `self.ptr` is non-null, zero-initialized, and valid for `self.len` bytes until `Drop`.
        unsafe { slice::from_raw_parts(self.ptr, self.len) }
    }
}

impl DerefMut for HeapBuf {
    fn deref_mut(&mut self) -> &mut [u8] {
        // SAFETY: `self.ptr` is uniquely owned, non-null, initialized, and valid for `self.len` bytes until `Drop`.
        unsafe { slice::from_raw_parts_mut(self.ptr, self.len) }
    }
}

impl Drop for HeapBuf {
    fn drop(&mut self) {
        // SAFETY: `self.ptr` came from `libc::calloc` and is freed exactly once on drop.
        unsafe {
            libc::free(self.ptr.cast());
        }
    }
}

fn connect_and_send(line: &[u8]) -> Option<OwnedFd> {
    let mut path = [0u8; 256];
    let plen = socket_path(&mut path)?;
    if plen >= 104 {
        return None;
    }
    // SAFETY: POSIX `socket`, `connect`, `write`, `shutdown` with stack-initialized `sockaddr_un`.
    unsafe {
        let fd = libc::socket(libc::AF_UNIX, libc::SOCK_STREAM, 0);
        if fd < 0 {
            return None;
        }
        let fd = OwnedFd(fd);
        let mut addr: libc::sockaddr_un = core::mem::zeroed();
        addr.sun_family = libc::AF_UNIX as libc::sa_family_t;
        for (i, &b) in path[..plen].iter().enumerate() {
            addr.sun_path[i] = b as c_char;
        }
        let addr_len =
            (core::mem::offset_of!(libc::sockaddr_un, sun_path) + plen + 1) as libc::socklen_t;
        if libc::connect(fd.raw(), (&raw const addr).cast(), addr_len) != 0 {
            return None;
        }
        let mut req = [0u8; 8193];
        let wrote = if line.len() < req.len() {
            req[..line.len()].copy_from_slice(line);
            req[line.len()] = b'\n';
            write_all_fd(fd.raw(), &req[..=line.len()]) == WriteStatus::Ok
        } else {
            write_all_fd(fd.raw(), line) == WriteStatus::Ok
                && write_all_fd(fd.raw(), b"\n") == WriteStatus::Ok
        };
        if !wrote || libc::shutdown(fd.raw(), libc::SHUT_WR) != 0 {
            return None;
        }
        Some(fd)
    }
}

struct FdReplyIo {
    fd: OwnedFd,
}

impl OutputSink for FdReplyIo {
    fn write_stdout(&mut self, data: &[u8]) -> WriteStatus {
        write_all_fd(1, data)
    }

    fn write_stderr(&mut self, data: &[u8]) {
        write_stderr_fd(data);
    }
}

impl ReplyIo for FdReplyIo {
    type ReplyBuf = HeapBuf;

    fn read_reply(&mut self, buf: &mut [u8]) -> ReplyRead {
        read_fd(self.fd.raw(), buf)
    }

    fn alloc_reply_buf(&mut self, len: usize) -> Option<Self::ReplyBuf> {
        HeapBuf::alloc(len)
    }
}

struct KqueueSubscribeIo {
    fd: OwnedFd,
    kq: OwnedFd,
}

impl KqueueSubscribeIo {
    fn new(fd: OwnedFd) -> Option<Self> {
        // SAFETY: `kqueue` returns a new kqueue file descriptor or `-1` on failure.
        let kq_raw = unsafe { libc::kqueue() };
        if kq_raw < 0 {
            return None;
        }
        let kq = OwnedFd(kq_raw);
        let fd_ident = usize::try_from(fd.raw()).ok()?;
        // SAFETY: zero-initialized `kevent` and `stat` structs registered on valid `kq` and `fd`.
        unsafe {
            let mut ch = [core::mem::zeroed::<libc::kevent>(); 2];
            ch[0].ident = fd_ident;
            ch[0].filter = libc::EVFILT_READ;
            ch[0].flags = libc::EV_ADD;
            let mut nch = 1;
            let mut st: libc::stat = core::mem::zeroed();
            if libc::fstat(1, &raw mut st) == 0
                && matches!(st.st_mode & libc::S_IFMT, libc::S_IFIFO | libc::S_IFSOCK)
            {
                ch[1].ident = 1;
                ch[1].filter = libc::EVFILT_WRITE;
                ch[1].flags = libc::EV_ADD | libc::EV_CLEAR;
                nch = 2;
            }
            if libc::kevent(kq.raw(), ch.as_ptr(), nch, null_mut(), 0, null()) < 0 {
                return None;
            }
        }
        Some(Self { fd, kq })
    }
}

impl OutputSink for KqueueSubscribeIo {
    fn write_stdout(&mut self, data: &[u8]) -> WriteStatus {
        write_all_fd(1, data)
    }

    fn write_stderr(&mut self, data: &[u8]) {
        write_stderr_fd(data);
    }
}

impl ReplyIo for KqueueSubscribeIo {
    type ReplyBuf = HeapBuf;

    fn read_reply(&mut self, buf: &mut [u8]) -> ReplyRead {
        read_fd(self.fd.raw(), buf)
    }

    fn alloc_reply_buf(&mut self, len: usize) -> Option<Self::ReplyBuf> {
        HeapBuf::alloc(len)
    }
}

impl SubscribeIo for KqueueSubscribeIo {
    fn read_stream(&mut self, buf: &mut [u8]) -> StreamRead {
        let Ok(fd_ident) = usize::try_from(self.fd.raw()) else {
            return StreamRead::ReadError;
        };
        // SAFETY: `self.kq` and `self.fd` are open descriptors; `evs` and `buf` are valid writable buffers.
        unsafe {
            let mut evs = [core::mem::zeroed::<libc::kevent>(); 2];
            loop {
                let nev = libc::kevent(self.kq.raw(), null(), 0, evs.as_mut_ptr(), 2, null());
                if nev < 0 {
                    if errno() == libc::EINTR {
                        continue;
                    }
                    return StreamRead::PollError;
                }
                let Ok(count) = usize::try_from(nev) else {
                    return StreamRead::PollError;
                };
                let Some(events) = evs.get(..count) else {
                    return StreamRead::PollError;
                };
                let mut got_read = false;
                for ev in events {
                    if ev.ident == 1 && (ev.flags & libc::EV_EOF) != 0 {
                        return StreamRead::StdoutClosed;
                    }
                    if ev.ident == fd_ident {
                        got_read = true;
                    }
                }
                if !got_read {
                    continue;
                }
                let n = libc::read(self.fd.raw(), buf.as_mut_ptr().cast(), buf.len());
                if n < 0 {
                    if errno() == libc::EINTR {
                        continue;
                    }
                    return StreamRead::ReadError;
                }
                if n == 0 {
                    return StreamRead::Eof;
                }
                return match usize::try_from(n) {
                    Ok(bytes) => StreamRead::Bytes(bytes),
                    Err(_) => StreamRead::ReadError,
                };
            }
        }
    }
}

fn send_or_exec(line: &[u8], argc: c_int, argv: *const *const c_char) -> c_int {
    let Some(fd) = connect_and_send(line) else {
        return exec_daemon(argc, argv, false);
    };
    let mut io = FdReplyIo { fd };
    framing::run_reply(&mut io)
}

fn subscribe_or_exec(line: &[u8], argc: c_int, argv: *const *const c_char) -> c_int {
    let Some(fd) = connect_and_send(line) else {
        return exec_daemon(argc, argv, false);
    };
    let Some(mut io) = KqueueSubscribeIo::new(fd) else {
        write_stderr_fd(framing::ERR_POLL_FAILED);
        return 1;
    };
    framing::run_subscribe(&mut io)
}

fn read_fd(fd: c_int, buf: &mut [u8]) -> ReplyRead {
    loop {
        // SAFETY: `fd` is an open file descriptor and `buf` is a writable byte slice.
        let n = unsafe { libc::read(fd, buf.as_mut_ptr().cast(), buf.len()) };
        if n < 0 {
            if errno() == libc::EINTR {
                continue;
            }
            return ReplyRead::ReadError;
        }
        if n == 0 {
            return ReplyRead::Eof;
        }
        return match usize::try_from(n) {
            Ok(bytes) => ReplyRead::Bytes(bytes),
            Err(_) => ReplyRead::ReadError,
        };
    }
}

fn write_all_fd(fd: c_int, mut data: &[u8]) -> WriteStatus {
    while !data.is_empty() {
        // SAFETY: `data` is a live byte slice.
        let n = unsafe { libc::write(fd, data.as_ptr().cast(), data.len()) };
        if n < 0 {
            let err = errno();
            if err == libc::EINTR {
                continue;
            }
            return if err == libc::EPIPE {
                WriteStatus::BrokenPipe
            } else {
                WriteStatus::Error
            };
        }
        let Ok(written) = usize::try_from(n) else {
            return WriteStatus::Error;
        };
        if written == 0 {
            return WriteStatus::Error;
        }
        let Some(rest) = data.get(written..) else {
            return WriteStatus::Error;
        };
        data = rest;
    }
    WriteStatus::Ok
}

fn write_stderr_fd(data: &[u8]) {
    let _ = write_all_fd(2, data);
}

fn errno() -> c_int {
    // SAFETY: `__error()` returns a valid thread-local `errno` pointer on macOS.
    unsafe { *libc::__error() }
}

fn canonical_exe(out: &mut [u8; 1024]) -> Option<usize> {
    let mut raw = [0u8; 1024];
    let mut sz = raw.len() as u32;
    // SAFETY: `_NSGetExecutablePath` and `realpath` operate on stack-owned NUL-terminated buffers.
    unsafe {
        if _NSGetExecutablePath(raw.as_mut_ptr().cast(), &raw mut sz) != 0 {
            return None;
        }
        let p = libc::realpath(raw.as_ptr().cast(), out.as_mut_ptr().cast());
        let ptr = if p.is_null() {
            out.copy_from_slice(&raw);
            out.as_ptr().cast()
        } else {
            p
        };
        Some(CStr::from_ptr(ptr).to_bytes().len())
    }
}

fn exec_daemon(argc: c_int, argv: *const *const c_char, strip_args: bool) -> c_int {
    let mut exe = [0u8; 1024];
    let Some(len) = canonical_exe(&mut exe) else {
        write_stderr_fd(b"gary-wm: could not locate gary-wm-daemon\n");
        return 1;
    };
    let Some(slash) = exe[..len].iter().rposition(|&b| b == b'/') else {
        write_stderr_fd(b"gary-wm: could not locate gary-wm-daemon\n");
        return 1;
    };
    let mut daemon = [0u8; 1024];
    let mut k = push_bytes(&mut daemon, 0, &exe[..=slash]);
    k = push_bytes(&mut daemon, k, b"gary-wm-daemon");
    if k >= daemon.len() {
        return 1;
    }
    daemon[k] = 0;
    let count = if strip_args || argv.is_null() {
        1
    } else {
        usize::try_from(argc).unwrap_or(1).max(1)
    };
    let mut stack = [null::<c_char>(); 256];
    let heap = if count >= stack.len() {
        let Some(bytes) = count
            .checked_add(1)
            .and_then(|n| n.checked_mul(core::mem::size_of::<*const c_char>()))
        else {
            write_stderr_fd(b"gary-wm: failed to launch gary-wm-daemon\n");
            return 1;
        };
        // SAFETY: allocates `count + 1` pointers for `execv`, freed if `execv` returns.
        let p = unsafe { libc::malloc(bytes).cast::<*const c_char>() };
        if p.is_null() {
            write_stderr_fd(b"gary-wm: failed to launch gary-wm-daemon\n");
            return 1;
        }
        p
    } else {
        null_mut()
    };
    let ptrs = if heap.is_null() {
        &mut stack[..=count]
    } else {
        // SAFETY: `heap` holds `count + 1` writable pointer slots.
        unsafe { slice::from_raw_parts_mut(heap, count + 1) }
    };
    ptrs[0] = daemon.as_ptr().cast();
    for (i, slot) in ptrs.iter_mut().enumerate().take(count).skip(1) {
        // SAFETY: `i < argc` and `argv` is non-null.
        *slot = unsafe { *argv.add(i) };
    }
    ptrs[count] = null();
    // SAFETY: `daemon` is NUL-terminated and `ptrs` is NULL-terminated.
    unsafe { libc::execv(daemon.as_ptr().cast(), ptrs.as_ptr()) };
    if !heap.is_null() {
        // SAFETY: `heap` came from `malloc`.
        unsafe { libc::free(heap.cast()) };
    }
    write_stderr_fd(b"gary-wm: failed to launch gary-wm-daemon\n");
    1
}

fn read_info_plist(out: &mut [u8; 4096]) -> usize {
    let mut exe = [0u8; 1024];
    let Some(len) = canonical_exe(&mut exe) else {
        return 0;
    };
    let Some(s1) = exe[..len].iter().rposition(|&b| b == b'/') else {
        return 0;
    };
    let Some(s2) = exe[..s1].iter().rposition(|&b| b == b'/') else {
        return 0;
    };
    let mut path = [0u8; 1024];
    let mut k = push_bytes(&mut path, 0, &exe[..=s2]);
    k = push_bytes(&mut path, k, b"Info.plist");
    if k >= path.len() {
        return 0;
    }
    path[k] = 0;
    // SAFETY: `path` is NUL-terminated; `open`/`read`/`close` use stack buffer `out`.
    unsafe {
        let fd = libc::open(path.as_ptr().cast(), libc::O_RDONLY);
        if fd < 0 {
            return 0;
        }
        let mut total = 0;
        while total < out.len() {
            let n = libc::read(fd, out[total..].as_mut_ptr().cast(), out.len() - total);
            if n < 0 {
                if errno() == libc::EINTR {
                    continue;
                }
                break;
            }
            if n == 0 {
                break;
            }
            total += n as usize;
        }
        libc::close(fd);
        total
    }
}

fn plist_value<'a>(xml: &'a [u8], key: &[u8]) -> Option<&'a [u8]> {
    let mut pat = [0u8; 96];
    let mut k = push_bytes(&mut pat, 0, b"<key>");
    k = push_bytes(&mut pat, k, key);
    k = push_bytes(&mut pat, k, b"</key>");
    let i = find_subslice(xml, &pat[..k])?;
    let after = &xml[i + k..];
    let open = find_subslice(after, b"<string>")?;
    let body = &after[open + 8..];
    let close = find_subslice(body, b"</string>")?;
    Some(&body[..close])
}

fn find_subslice(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > hay.len() {
        return None;
    }
    hay.windows(needle.len()).position(|w| w == needle)
}

fn socket_path(out: &mut [u8; 256]) -> Option<usize> {
    let mut dir = [0u8; 256];
    // SAFETY: `confstr` writes at most `dir.len()` bytes.
    let n = unsafe {
        libc::confstr(
            libc::_CS_DARWIN_USER_TEMP_DIR,
            dir.as_mut_ptr().cast(),
            dir.len(),
        )
    };
    let base: &[u8] = if n > 1 && n <= dir.len() {
        &dir[..n - 1]
    } else {
        b"/tmp"
    };
    let end = base.iter().rposition(|&b| b != b'/').map_or(0, |i| i + 1);
    let trimmed = if end == 0 && base.starts_with(b"/") {
        b"/" as &[u8]
    } else {
        &base[..end]
    };
    let mut k = push_bytes(out, 0, trimmed);
    if !trimmed.ends_with(b"/") {
        k = push_bytes(out, k, b"/");
    }
    k = push_bytes(out, k, b"gary-wm.sock");
    (k < out.len()).then_some(k)
}
