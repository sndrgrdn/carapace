use crate::{Limit, MAX_LINE_BYTES, MAX_LINE_LIMIT, Reply, SocketError, decode, parse_reply};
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

pub(crate) fn poll_to(period: Option<Duration>) -> Option<Timespec> {
    period.map(|p| {
        let c = p.min(Duration::from_millis(i32::MAX as u64));
        Timespec {
            tv_sec: c.as_secs() as i64,
            tv_nsec: c.subsec_nanos().into(),
        }
    })
}

fn wait(stream: &UnixStream, flags: PollFlags) {
    loop {
        let mut fds = [PollFd::new(stream, flags)];
        match poll(&mut fds, None) {
            Ok(_) if !fds[0].revents().is_empty() => return,
            Ok(_) | Err(Errno::INTR) => {}
            Err(_) => return,
        }
    }
}

fn read_all(stream: &UnixStream, limit: Limit) -> Result<String, SocketError> {
    let (mut data, mut buf) = (Vec::new(), [0_u8; 4096]);
    loop {
        let want = (limit.bytes().saturating_sub(data.len()) + 1).min(buf.len());
        let Some(slice) = buf.get_mut(..want) else {
            return Err(too_large(limit));
        };
        match recv(stream, slice, RecvFlags::DONTWAIT) {
            Ok((0, _)) => return decode(&data).ok_or_else(bad_utf8),
            Ok((n, _)) if data.len().saturating_add(n) > limit.bytes() => {
                return Err(too_large(limit));
            }
            Ok((n, _)) => {
                if let Some(read) = buf.get(..n) {
                    data.extend_from_slice(read);
                }
            }
            Err(Errno::INTR) => {}
            Err(Errno::AGAIN) => wait(stream, PollFlags::IN),
            Err(e) => return Err(SocketError(format!("socket: {e}"))),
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

fn write_all(stream: &UnixStream, mut rest: &[u8]) -> io::Result<()> {
    while !rest.is_empty() {
        match send_some(stream, rest) {
            Ok(0) => return Err(io::Error::from_raw_os_error(0)),
            Ok(n) => {
                rest = rest.get(n..).unwrap_or_default();
            }
            Err(Errno::AGAIN) => wait(stream, PollFlags::OUT),
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

fn open_request(line: &str, path: &Path) -> Option<Result<UnixStream, SocketError>> {
    let stream = UnixStream::connect(path).ok()?;
    Some(
        write_all(&stream, format!("{line}\n").as_bytes())
            .and_then(|()| stream.shutdown(Shutdown::Write))
            .map(|()| stream)
            .map_err(|e| SocketError(format!("socket: {e}"))),
    )
}

pub(crate) fn bad_utf8() -> SocketError {
    SocketError("socket message is not valid UTF-8".into())
}
pub(crate) fn too_large(limit: Limit) -> SocketError {
    SocketError(format!("socket message exceeds {limit}"))
}
fn unterminated_line() -> SocketError {
    SocketError("socket stream ended before newline".into())
}

pub fn app_is_running(path: &Path) -> bool {
    UnixStream::connect(path).is_ok()
}

pub fn send_to_app(line: &str, path: &Path) -> Option<Reply> {
    let res = open_request(line, path)?.and_then(|s| read_all(&s, Limit::SWIFT));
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
            Ok(0) => None,
            Ok(_) => match line.strip_suffix(b"\n") {
                Some(body) if body.len() > MAX_LINE_BYTES => Some(Err(too_large(MAX_LINE_LIMIT))),
                Some(body) => match decode(body) {
                    Some(t) => return Some(Ok(t)),
                    None => Some(Err(bad_utf8())),
                },
                None if line.len() > MAX_LINE_BYTES => Some(Err(too_large(MAX_LINE_LIMIT))),
                None => Some(Err(unterminated_line())),
            },
        };
        self.done = true;
        item
    }
}
