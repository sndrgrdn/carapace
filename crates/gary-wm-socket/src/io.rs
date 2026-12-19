use crate::{Limit, MAX_LINE_BYTES, Reply, SocketError, decode, parse_reply};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;
use rustix::net::{RecvFlags, SendFlags, recv, send};
use std::io::{self, BufRead, BufReader, Read};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

#[cfg(target_vendor = "apple")]
const SEND_FLAGS: SendFlags = SendFlags::empty();
#[cfg(not(target_vendor = "apple"))]
const SEND_FLAGS: SendFlags = SendFlags::NOSIGNAL;

pub(crate) struct Stop;

pub(crate) fn poll_to(period: Option<Duration>) -> Option<Timespec> {
    period.map(|p| {
        let c = p.min(Duration::from_millis(i32::MAX as u64));
        Timespec {
            tv_sec: c.as_secs() as i64,
            tv_nsec: c.subsec_nanos().into(),
        }
    })
}

fn wait(
    stream: &UnixStream,
    flags: PollFlags,
    to: Option<&Timespec>,
    stop: Option<&UnixStream>,
) -> Result<bool, Stop> {
    loop {
        let mut fds = [
            PollFd::new(stream, flags),
            PollFd::new(stop.unwrap_or(stream), PollFlags::IN),
        ];
        let s = if stop.is_some() {
            &mut fds[..]
        } else {
            &mut fds[..1]
        };
        match poll(s, to) {
            Ok(0) => return Ok(false),
            Ok(_) if stop.is_some() && !s[1].revents().is_empty() => return Err(Stop),
            Ok(_) if !s[0].revents().is_empty() => return Ok(true),
            Ok(_) | Err(Errno::INTR) => {}
            Err(_) => return Ok(true),
        }
    }
}

pub(crate) fn read_all(
    stream: &UnixStream,
    limit: Limit,
    idle: Option<Duration>,
    stop: Option<&UnixStream>,
) -> Result<Result<String, SocketError>, Stop> {
    let to = poll_to(idle);
    let (mut data, mut buf) = (Vec::new(), [0_u8; 4096]);
    loop {
        let want = (limit.bytes() - data.len() + 1).min(buf.len());
        match recv(stream, &mut buf[..want], RecvFlags::DONTWAIT) {
            Ok((0, _)) => return Ok(decode(&data).ok_or_else(bad_utf8)),
            Ok((n, _)) if data.len() + n > limit.bytes() => return Ok(Err(too_large(limit))),
            Ok((n, _)) => data.extend_from_slice(&buf[..n]),
            Err(Errno::INTR) => {}
            Err(Errno::AGAIN) if !wait(stream, PollFlags::IN, to.as_ref(), stop)? => {
                return Ok(Err(SocketError("socket receive timed out".into())));
            }
            Err(Errno::AGAIN) => {}
            Err(e) => return Ok(Err(SocketError(format!("socket: {e}")))),
        }
    }
}

pub(crate) fn send_some(stream: &UnixStream, bytes: &[u8]) -> Result<usize, Errno> {
    #[cfg(target_vendor = "apple")]
    let _ignored = rustix::net::sockopt::set_socket_nosigpipe(stream, true);
    loop {
        match send(stream, bytes, SEND_FLAGS | SendFlags::DONTWAIT) {
            Err(Errno::INTR) => {}
            sent => return sent,
        }
    }
}

pub(crate) fn write_all(
    stream: &UnixStream,
    mut rest: &[u8],
    timeout: Option<Duration>,
    stop: Option<&UnixStream>,
) -> Result<io::Result<()>, Stop> {
    let to = poll_to(timeout);
    while !rest.is_empty() {
        match send_some(stream, rest) {
            Ok(0) => return Ok(Err(io::Error::from_raw_os_error(0))),
            Ok(n) => rest = &rest[n..],
            Err(Errno::AGAIN) if !wait(stream, PollFlags::OUT, to.as_ref(), stop)? => {
                return Ok(Err(Errno::AGAIN.into()));
            }
            Err(Errno::AGAIN) => {}
            Err(e) => return Ok(Err(e.into())),
        }
    }
    Ok(Ok(()))
}

fn open_request(line: &str, path: &Path) -> Option<Result<UnixStream, SocketError>> {
    let stream = UnixStream::connect(path).ok()?;
    Some(
        write_all(&stream, format!("{line}\n").as_bytes(), None, None)
            .unwrap_or(Err(Errno::AGAIN.into()))
            .and_then(|()| stream.shutdown(Shutdown::Write))
            .map(|()| stream)
            .map_err(|e| SocketError(format!("socket: {e}"))),
    )
}

fn bad_utf8() -> SocketError {
    SocketError("socket message is not valid UTF-8".into())
}
fn too_large(limit: Limit) -> SocketError {
    SocketError(format!("socket message exceeds {limit}"))
}

pub fn app_is_running(path: &Path) -> bool {
    UnixStream::connect(path).is_ok()
}

pub fn send_to_app(line: &str, path: &Path) -> Option<Reply> {
    let res = open_request(line, path)?.and_then(|s| {
        read_all(&s, Limit::SWIFT, None, None)
            .unwrap_or_else(|_| Err(SocketError("socket receive timed out".into())))
    });
    Some(res.map_or_else(|e| Reply::Error(e.0), |r| parse_reply(&r)))
}

pub fn subscribe(request: &str, path: &Path) -> Option<Result<Lines, Reply>> {
    let stream = match open_request(request, path)? {
        Ok(s) => s,
        Err(e) => return Some(Err(Reply::Error(e.0))),
    };
    let mut reader = BufReader::new(stream);
    let max = Limit::SWIFT.bytes() as u64;
    let mut resp = Vec::new();
    let io_reply = |e: io::Error| Reply::Error(format!("socket: {e}"));
    if let Err(e) = (&mut reader).take(max + 1).read_until(b'\n', &mut resp) {
        return Some(Err(io_reply(e)));
    }
    if resp == b"ok\n" {
        return Some(Ok(Lines {
            reader,
            done: false,
        }));
    }
    if let Err(e) = reader.take(max + 1).read_to_end(&mut resp) {
        return Some(Err(io_reply(e)));
    }
    if resp.len() > Limit::SWIFT.bytes() {
        return Some(Err(Reply::Error(too_large(Limit::SWIFT).0)));
    }
    Some(Err(decode(&resp).map_or_else(
        || Reply::Error(bad_utf8().0),
        |t| parse_reply(&t),
    )))
}

#[derive(Debug)]
pub struct Lines {
    reader: BufReader<UnixStream>,
    done: bool,
}
impl Lines {
    pub fn canceller(&self) -> io::Result<Cancel> {
        self.reader.get_ref().try_clone().map(Cancel)
    }
}

#[derive(Debug)]
pub struct Cancel(UnixStream);
impl Cancel {
    pub fn cancel(&self) {
        let _ignored = self.0.shutdown(Shutdown::Read);
    }
}

impl Iterator for Lines {
    type Item = Result<String, SocketError>;
    fn next(&mut self) -> Option<Self::Item> {
        if self.done {
            return None;
        }
        let mut line = Vec::new();
        let item = match (&mut self.reader)
            .take((MAX_LINE_BYTES as u64) + 2)
            .read_until(b'\n', &mut line)
        {
            Err(e) => Some(Err(SocketError(format!("socket: {e}")))),
            Ok(_) => match line.pop() {
                Some(b'\n') => match decode(&line) {
                    Some(t) => return Some(Ok(t)),
                    None => Some(Err(bad_utf8())),
                },
                Some(_) if line.len() > MAX_LINE_BYTES => {
                    Limit::new(MAX_LINE_BYTES).map(|l| Err(too_large(l)))
                }
                _ => None,
            },
        };
        self.done = true;
        item
    }
}
