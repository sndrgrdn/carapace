#![cfg_attr(not(debug_assertions), no_std)]
#![cfg_attr(not(debug_assertions), no_main)]
#![allow(unsafe_code)]

use core::ffi::{CStr, c_char, c_int};
use core::ptr::{null, null_mut};
use core::slice;

const MAX_REPLY: usize = 1 << 20;
const USAGE: &[u8] = b"usage: gary-wm <command> (see gary-wm help) | app\n";

#[link(name = "System")]
unsafe extern "C" {
    fn _NSGetExecutablePath(buf: *mut c_char, bufsize: *mut u32) -> c_int;
}

#[cfg(not(debug_assertions))]
#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    // SAFETY: `_exit` terminates immediately without unwinding.
    unsafe { libc::_exit(1) }
}

#[cfg(not(debug_assertions))]
#[unsafe(no_mangle)]
pub extern "C" fn main(argc: c_int, argv: *const *const c_char) -> c_int {
    run_cli(argc, argv)
}

#[cfg(debug_assertions)]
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
        write_all(2, USAGE);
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
            let _ = write_all(1, &out[..k]);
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

fn connect_and_send(line: &[u8]) -> Option<c_int> {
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
        let mut addr: libc::sockaddr_un = core::mem::zeroed();
        addr.sun_family = libc::AF_UNIX as libc::sa_family_t;
        for (i, &b) in path[..plen].iter().enumerate() {
            addr.sun_path[i] = b as c_char;
        }
        let addr_len =
            (core::mem::offset_of!(libc::sockaddr_un, sun_path) + plen + 1) as libc::socklen_t;
        if libc::connect(fd, (&raw const addr).cast(), addr_len) != 0 {
            libc::close(fd);
            return None;
        }
        let mut req = [0u8; 8193];
        let wrote = if line.len() < req.len() {
            req[..line.len()].copy_from_slice(line);
            req[line.len()] = b'\n';
            write_all(fd, &req[..=line.len()])
        } else {
            write_all(fd, line) && write_all(fd, b"\n")
        };
        if !wrote || libc::shutdown(fd, libc::SHUT_WR) != 0 {
            libc::close(fd);
            return None;
        }
        Some(fd)
    }
}

fn send_or_exec(line: &[u8], argc: c_int, argv: *const *const c_char) -> c_int {
    let Some(fd) = connect_and_send(line) else {
        return exec_daemon(argc, argv, false);
    };
    let mut small = [0u8; 8192];
    let mut used = 0;
    loop {
        if used == small.len() {
            break;
        }
        // SAFETY: `fd` is open and `small[used..]` is writable.
        let n = unsafe { libc::read(fd, small[used..].as_mut_ptr().cast(), small.len() - used) };
        if n == 0 {
            // SAFETY: `fd` is owned by this function.
            unsafe { libc::close(fd) };
            return deliver_raw_reply(&small[..used]);
        }
        if n < 0 {
            if errno() == libc::EINTR {
                continue;
            }
            // SAFETY: `fd` is owned by this function.
            unsafe { libc::close(fd) };
            write_all(2, b"gary-wm: read failed\n");
            return 1;
        }
        used += n as usize;
    }
    // SAFETY: allocate MAX_REPLY + 1 bytes on heap for large replies, freed before returning.
    let heap = unsafe { libc::malloc(MAX_REPLY + 1).cast::<u8>() };
    if heap.is_null() {
        // SAFETY: `fd` is owned by this function.
        unsafe { libc::close(fd) };
        return 1;
    }
    // SAFETY: `heap` has `MAX_REPLY + 1` writable bytes.
    let buf = unsafe { slice::from_raw_parts_mut(heap, MAX_REPLY + 1) };
    buf[..used].copy_from_slice(&small[..used]);
    while used <= MAX_REPLY {
        // SAFETY: `fd` is open and `buf[used..]` is writable.
        let n = unsafe { libc::read(fd, buf[used..].as_mut_ptr().cast(), MAX_REPLY + 1 - used) };
        if n == 0 {
            break;
        }
        if n < 0 {
            if errno() == libc::EINTR {
                continue;
            }
            // SAFETY: close `fd` and free `heap`.
            unsafe {
                libc::close(fd);
                libc::free(heap.cast());
            }
            write_all(2, b"gary-wm: read failed\n");
            return 1;
        }
        used += n as usize;
    }
    // SAFETY: `fd` is owned by this function.
    unsafe { libc::close(fd) };
    let code = if used > MAX_REPLY {
        write_all(2, b"reply exceeded 1 MiB\n");
        1
    } else {
        deliver_raw_reply(&buf[..used])
    };
    // SAFETY: `heap` came from `malloc`.
    unsafe { libc::free(heap.cast()) };
    code
}

fn subscribe_or_exec(line: &[u8], argc: c_int, argv: *const *const c_char) -> c_int {
    let Some(fd) = connect_and_send(line) else {
        return exec_daemon(argc, argv, false);
    };
    // SAFETY: `kqueue` and `kevent` watch both `fd` (read) and stdout (pipe EOF) with zero threads.
    unsafe {
        let kq = libc::kqueue();
        if kq < 0 {
            libc::close(fd);
            return 1;
        }
        let mut ch = [core::mem::zeroed::<libc::kevent>(); 2];
        ch[0].ident = fd as usize;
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
        if libc::kevent(kq, ch.as_ptr(), nch, null_mut(), 0, null()) < 0 {
            libc::close(kq);
            libc::close(fd);
            return 1;
        }
        let mut header_ok = false;
        let mut buf = [0u8; 16384];
        let mut used = 0usize;
        let mut evs = [core::mem::zeroed::<libc::kevent>(); 2];
        loop {
            let nev = libc::kevent(kq, null(), 0, evs.as_mut_ptr(), 2, null());
            if nev < 0 {
                if errno() == libc::EINTR {
                    continue;
                }
                break;
            }
            for ev in &evs[..nev as usize] {
                if ev.ident == 1 && (ev.flags & libc::EV_EOF) != 0 {
                    libc::close(kq);
                    libc::close(fd);
                    return 0;
                }
            }
            let mut got_read = false;
            for ev in &evs[..nev as usize] {
                if ev.ident == fd as usize {
                    got_read = true;
                }
            }
            if !got_read {
                continue;
            }
            let n = libc::read(fd, buf[used..].as_mut_ptr().cast(), buf.len() - used);
            if n < 0 {
                if errno() == libc::EINTR {
                    continue;
                }
                libc::close(kq);
                libc::close(fd);
                return 1;
            }
            if n == 0 {
                libc::close(kq);
                libc::close(fd);
                return if header_ok {
                    0
                } else {
                    deliver_raw_reply(&buf[..used])
                };
            }
            used += n as usize;
            let mut start = 0;
            while let Some(rel) = buf[start..used].iter().position(|&b| b == b'\n') {
                let end = start + rel;
                let line = &buf[start..end];
                start = end + 1;
                if !header_ok {
                    if line == b"ok" {
                        header_ok = true;
                        continue;
                    }
                    while used < buf.len() {
                        let m = libc::read(fd, buf[used..].as_mut_ptr().cast(), buf.len() - used);
                        if m < 0 {
                            if errno() == libc::EINTR {
                                continue;
                            }
                            break;
                        }
                        if m == 0 {
                            break;
                        }
                        used += m as usize;
                    }
                    libc::close(kq);
                    libc::close(fd);
                    return deliver_raw_reply(&buf[..used]);
                }
                let trimmed = line.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(line);
                if !write_all(1, trimmed) || !write_all(1, b"\n") {
                    libc::close(kq);
                    libc::close(fd);
                    return 0;
                }
            }
            if start > 0 {
                buf.copy_within(start..used, 0);
                used -= start;
            } else if used == buf.len() {
                libc::close(kq);
                libc::close(fd);
                return 1;
            }
        }
        libc::close(kq);
        libc::close(fd);
        0
    }
}

fn deliver_raw_reply(raw: &[u8]) -> c_int {
    let raw = raw.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(raw);
    let Some(nl) = raw.iter().position(|&b| b == b'\n') else {
        write_all(2, b"no reply from the app\n");
        return 1;
    };
    let header = &raw[..nl];
    let body = &raw[nl + 1..];
    let ok = header == b"ok";
    if !body.is_empty() {
        let fd = if ok { 1 } else { 2 };
        let _ = write_all(fd, body) && write_all(fd, b"\n");
    }
    c_int::from(!ok)
}

fn write_all(fd: c_int, mut data: &[u8]) -> bool {
    while !data.is_empty() {
        // SAFETY: `data` is a live byte slice.
        let n = unsafe { libc::write(fd, data.as_ptr().cast(), data.len()) };
        if n < 0 {
            if errno() == libc::EINTR {
                continue;
            }
            return false;
        }
        data = &data[n as usize..];
    }
    true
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
        write_all(2, b"gary-wm: could not locate gary-wm-daemon\n");
        return 1;
    };
    let Some(slash) = exe[..len].iter().rposition(|&b| b == b'/') else {
        write_all(2, b"gary-wm: could not locate gary-wm-daemon\n");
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
            write_all(2, b"gary-wm: failed to launch gary-wm-daemon\n");
            return 1;
        };
        // SAFETY: allocates `count + 1` pointers for `execv`, freed if `execv` returns.
        let p = unsafe { libc::malloc(bytes).cast::<*const c_char>() };
        if p.is_null() {
            write_all(2, b"gary-wm: failed to launch gary-wm-daemon\n");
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
    write_all(2, b"gary-wm: failed to launch gary-wm-daemon\n");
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
