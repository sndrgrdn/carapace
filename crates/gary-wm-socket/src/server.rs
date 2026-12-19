use crate::io::{Stop, poll_to, read_all, send_some, write_all};
use crate::{Limit, Line, Reply, ServerError, ServerPanic, SubscriberId, trim_request};
use rustix::event::{PollFd, PollFlags, poll};
use rustix::io::Errno;
use rustix::net::{RecvFlags, recv};
use std::collections::{BTreeMap, VecDeque};
use std::net::Shutdown;
use std::os::unix::net::{UnixListener, UnixStream};
use std::panic::{self, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;
use std::{fs, mem};

const DEPARTURE_CHECK: Duration = Duration::from_secs(1);

pub trait Handler: Send + 'static {
    fn handle(&mut self, request: &str) -> Reply;
    fn answer(&mut self, request: &str, _subscriber: SubscriberId) -> Answer {
        Answer::Reply(self.handle(request))
    }
    fn left(&mut self, _subscriber: SubscriberId) {}
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    Reply(Reply),
    Subscribe(Vec<Line>),
}

impl<F: FnMut(&str) -> Reply + Send + 'static> Handler for F {
    fn handle(&mut self, request: &str) -> Reply {
        self(request)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerConfig {
    pub path: PathBuf,
    pub limit: Limit,
    pub receive_timeout: Duration,
    pub send_timeout: Duration,
    pub stream_lines: usize,
    pub stream_bytes: usize,
}

impl ServerConfig {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            limit: Limit::SWIFT,
            receive_timeout: Duration::from_secs(2),
            send_timeout: Duration::from_secs(2),
            stream_lines: 256,
            stream_bytes: 1 << 20,
        }
    }
    pub const fn limit(mut self, limit: Limit) -> Self {
        self.limit = limit;
        self
    }
}

#[derive(Clone)]
pub struct Publisher {
    registry: Arc<Mutex<Registry>>,
    nudge: Arc<UnixStream>,
}

impl Publisher {
    pub fn publish(&self, to: &[SubscriberId], line: &Line) {
        if lock(&self.registry).publish(to, line) {
            let _ignored = send_some(&self.nudge, b"!");
        }
    }
}

pub struct Server {
    thread: Option<(UnixStream, JoinHandle<()>)>,
    panics: Arc<Mutex<Vec<ServerPanic>>>,
    publisher: Publisher,
}

impl Server {
    pub fn start(cfg: ServerConfig, handler: impl Handler) -> Result<Self, ServerError> {
        Self::launch(cfg, false, handler)
    }
    pub fn start_exclusive(cfg: ServerConfig, handler: impl Handler) -> Result<Self, ServerError> {
        Self::launch(cfg, true, handler)
    }
    fn launch(cfg: ServerConfig, excl: bool, handler: impl Handler) -> Result<Self, ServerError> {
        let (waker, wake) = UnixStream::pair().map_err(ServerError::Spawn)?;
        let (nudge, nudged) = UnixStream::pair().map_err(ServerError::Spawn)?;
        nudge.set_nonblocking(true).map_err(ServerError::Spawn)?;
        nudged.set_nonblocking(true).map_err(ServerError::Spawn)?;
        let path = cfg.path.clone();
        if excl && UnixStream::connect(&path).is_ok() {
            return Err(ServerError::AlreadyRunning(path));
        }
        let _ignored = fs::remove_file(&path);
        let listener = UnixListener::bind(&path)
            .and_then(|l| l.set_nonblocking(true).map(|()| l))
            .map_err(|e| ServerError::Listen(path.clone(), e))?;
        let panics = Arc::new(Mutex::new(Vec::new()));
        let reg = Arc::new(Mutex::new(Registry {
            max_lines: cfg.stream_lines,
            max_bytes: cfg.stream_bytes,
            next: 0,
            entries: BTreeMap::new(),
            left: Vec::new(),
        }));
        let publisher = Publisher {
            registry: Arc::clone(&reg),
            nudge: Arc::new(nudge),
        };
        let (tp, tpath) = (Arc::clone(&panics), path.clone());
        let handle = thread::Builder::new()
            .name("gary-wm.socket".into())
            .spawn(move || {
                let res = panic::catch_unwind(AssertUnwindSafe(|| {
                    run_server(cfg, handler, &listener, &wake, &nudged, &tp, &reg);
                }));
                if let Err(p) = res {
                    lock(&tp).push(
                        ServerPanic::from_payload("the server thread panicked", p.as_ref()).0,
                    );
                }
                for sub in mem::take(&mut lock(&reg).entries).into_values() {
                    if let Some(s) = sub.stream {
                        let _ignored = s.shutdown(Shutdown::Both);
                    }
                }
                let _ignored = fs::remove_file(&tpath);
            })
            .map_err(|e| {
                let _ignored = fs::remove_file(&path);
                ServerError::Spawn(e)
            })?;
        Ok(Self {
            thread: Some((waker, handle)),
            panics,
            publisher,
        })
    }
    pub fn publisher(&self) -> Publisher {
        self.publisher.clone()
    }
    pub fn stop(mut self) {
        self.shut_down();
    }
    fn shut_down(&mut self) {
        if let Some((waker, handle)) = self.thread.take() {
            drop(waker);
            let _ignored = handle.join();
        }
    }
    pub fn take_panics(&self) -> Vec<ServerPanic> {
        mem::take(&mut *lock(&self.panics))
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.shut_down();
    }
}

fn run_server<H: Handler>(
    cfg: ServerConfig,
    mut handler: H,
    listener: &UnixListener,
    wake: &UnixStream,
    nudged: &UnixStream,
    panics: &Mutex<Vec<ServerPanic>>,
    reg: &Mutex<Registry>,
) {
    loop {
        for id in mem::take(&mut lock(reg).left) {
            if let Err(p) = panic::catch_unwind(AssertUnwindSafe(|| handler.left(id))) {
                let ctx = format!("the handler panicked on subscriber {} leaving", id.0);
                lock(panics).push(ServerPanic::from_payload(&ctx, p.as_ref()).0);
            }
        }
        let subs: Vec<_> = lock(reg)
            .entries
            .iter()
            .filter_map(|(&id, s)| Some((id, Arc::clone(s.stream.as_ref()?), !s.buf.is_empty())))
            .collect();
        let has_idle = subs.iter().any(|s| !s.2);
        let mut fds = vec![
            PollFd::new(wake, PollFlags::IN),
            PollFd::new(nudged, PollFlags::IN),
            PollFd::new(listener, PollFlags::IN),
        ];
        fds.extend(
            subs.iter()
                .filter(|s| s.2)
                .map(|(_, s, _)| PollFd::new(&**s, PollFlags::OUT)),
        );
        if poll(
            &mut fds,
            poll_to(has_idle.then_some(DEPARTURE_CHECK)).as_ref(),
        )
        .is_err()
        {
            continue;
        }
        let seen: Vec<_> = fds.iter().map(PollFd::revents).collect();
        drop(fds);
        let [stop_seen, nudge_seen, accept_seen, subs_seen @ ..] = seen.as_slice() else {
            continue;
        };
        if !stop_seen.is_empty() {
            return;
        }
        if !nudge_seen.is_empty() {
            let mut buf = [0_u8; 64];
            while matches!(recv(nudged, &mut buf, RecvFlags::DONTWAIT), Ok((n, _)) if n > 0) {}
        }
        let mut ifds: Vec<_> = subs
            .iter()
            .filter(|s| !s.2)
            .map(|(_, s, _)| PollFd::new(&**s, PollFlags::OUT))
            .collect();
        let ok =
            !ifds.is_empty() && poll(&mut ifds, poll_to(Some(Duration::ZERO)).as_ref()).is_ok();
        let iflags: Vec<_> = if ok {
            ifds.iter().map(PollFd::revents).collect()
        } else {
            Vec::new()
        };
        drop(ifds);
        {
            let mut r = lock(reg);
            for ((id, _, _), &f) in subs.iter().filter(|s| s.2).zip(subs_seen) {
                if !f.is_empty() {
                    if peer_left(f) {
                        r.remove(*id);
                    } else {
                        r.flush(*id);
                    }
                }
            }
            for ((id, _, _), f) in subs.iter().filter(|s| !s.2).zip(iflags) {
                if peer_left(f) {
                    r.remove(*id);
                }
            }
        }
        if !accept_seen.is_empty() {
            match listener.accept() {
                Ok((stream, _)) => serve(&cfg, &mut handler, stream, wake, panics, reg),
                Err(_) => {
                    let w = poll_to(Some(Duration::from_millis(10)));
                    let _ignored = poll(&mut [PollFd::new(wake, PollFlags::IN)], w.as_ref());
                }
            }
        }
    }
}

fn serve<H: Handler>(
    cfg: &ServerConfig,
    handler: &mut H,
    stream: UnixStream,
    wake: &UnixStream,
    panics: &Mutex<Vec<ServerPanic>>,
    reg: &Mutex<Registry>,
) {
    if stream.set_nonblocking(true).is_err() {
        return;
    }
    let send = |reply: &Reply| {
        let bytes = match reply {
            Reply::Ok(t) => format!("ok\n{t}"),
            Reply::Error(t) => format!("error\n{t}"),
        };
        let to = (!cfg.send_timeout.is_zero()).then_some(cfg.send_timeout);
        match write_all(&stream, bytes.as_bytes(), to, Some(wake)) {
            Ok(_) | Err(Stop) => {}
        }
    };
    let idle = (!cfg.receive_timeout.is_zero()).then_some(cfg.receive_timeout);
    let Ok(text) = read_all(&stream, cfg.limit, idle, Some(wake)) else {
        return;
    };
    let req = match text {
        Ok(ref t) => match trim_request(t) {
            "" => return,
            r => r,
        },
        Err(e) => return send(&Reply::Error(e.0)),
    };
    let id = {
        let mut r = lock(reg);
        r.next += 1;
        let id = SubscriberId(r.next);
        r.entries.insert(id, SubStream::default());
        id
    };
    match panic::catch_unwind(AssertUnwindSafe(|| handler.answer(req, id))) {
        Ok(Answer::Subscribe(snap)) => lock(reg).adopt(id, stream, snap),
        Ok(Answer::Reply(reply)) => {
            lock(reg).entries.remove(&id);
            send(&reply);
        }
        Err(p) => {
            lock(reg).entries.remove(&id);
            let ctx = format!("the handler panicked on {req:?}");
            let (panic, msg) = ServerPanic::from_payload(&ctx, p.as_ref());
            lock(panics).push(panic);
            send(&Reply::Error(format!("the command panicked: {msg}")));
        }
    }
}

fn overflow_line(dropped: u64) -> Vec<u8> {
    format!("{{\"_event\":\"overflow\",\"dropped\":\"{dropped}\"}}\n").into_bytes()
}

#[derive(Default)]
struct SubStream {
    stream: Option<Arc<UnixStream>>,
    buf: Vec<u8>,
    sent: usize,
    in_flight: bool,
    queued: VecDeque<Line>,
    bytes: usize,
    dropped: u64,
    overflow: bool,
}

impl SubStream {
    fn push(&mut self, line: &Line, max_lines: usize, max_bytes: usize) {
        if self.overflow {
            return;
        }
        let len = line.encoded().len();
        let fits = self.dropped == 0
            && self.queued.len() + usize::from(self.in_flight) < max_lines
            && self.bytes.checked_add(len).is_some_and(|b| b <= max_bytes);
        if !fits {
            return self.drop_n(1);
        }
        self.bytes += len;
        if self.stream.is_some() && self.buf.is_empty() {
            (self.buf, self.sent, self.in_flight) = (line.encoded().to_vec(), 0, true);
        } else {
            self.queued.push_back(line.clone());
        }
    }
    fn drop_n(&mut self, n: u64) {
        if self.overflow {
            return;
        }
        if self.stream.is_some() && self.buf.is_empty() {
            (self.dropped, self.buf, self.sent, self.overflow) = (n, overflow_line(n), 0, true);
        } else if self.dropped == 0 {
            self.dropped = n.saturating_add(self.queued.len() as u64);
            self.queued.clear();
            self.bytes = if self.in_flight { self.buf.len() } else { 0 };
        } else {
            self.dropped = self.dropped.saturating_add(n);
        }
    }
    fn flush(&mut self) -> Option<bool> {
        let stream = self.stream.as_ref()?;
        loop {
            if self.sent >= self.buf.len() {
                if self.overflow {
                    return None;
                }
                if self.in_flight {
                    self.bytes = self.bytes.saturating_sub(self.buf.len());
                    self.in_flight = false;
                }
                self.sent = 0;
                if self.dropped > 0 {
                    (self.buf, self.overflow) = (overflow_line(self.dropped), true);
                } else if let Some(next) = self.queued.pop_front() {
                    (self.buf, self.in_flight) = (next.encoded().to_vec(), true);
                } else {
                    self.buf.clear();
                    return Some(false);
                }
            }
            match send_some(stream, &self.buf[self.sent..]) {
                Ok(n) => self.sent = (self.sent + n).min(self.buf.len()),
                Err(Errno::AGAIN) => return Some(true),
                Err(_) => return None,
            }
        }
    }
}

struct Registry {
    max_lines: usize,
    max_bytes: usize,
    next: u64,
    entries: BTreeMap<SubscriberId, SubStream>,
    left: Vec<SubscriberId>,
}

impl Registry {
    fn publish(&mut self, to: &[SubscriberId], line: &Line) -> bool {
        let mut wake = false;
        for &id in to {
            if let Some(sub) = self.entries.get_mut(&id) {
                sub.push(line, self.max_lines, self.max_bytes);
                if sub.stream.is_some() {
                    wake |= self.flush(id);
                }
            }
        }
        wake
    }
    fn adopt(&mut self, id: SubscriberId, stream: UnixStream, snap: Vec<Line>) {
        let early = self.entries.remove(&id).unwrap_or_default();
        let mut sub = SubStream {
            stream: Some(Arc::new(stream)),
            buf: b"ok\n".to_vec(),
            ..SubStream::default()
        };
        for l in snap.into_iter().chain(early.queued) {
            sub.push(&l, self.max_lines, self.max_bytes);
        }
        if early.dropped > 0 {
            sub.drop_n(early.dropped);
        }
        self.entries.insert(id, sub);
        self.flush(id);
    }
    fn flush(&mut self, id: SubscriberId) -> bool {
        match self.entries.get_mut(&id).and_then(SubStream::flush) {
            Some(want) => want,
            None => {
                self.remove(id);
                true
            }
        }
    }
    fn remove(&mut self, id: SubscriberId) {
        if let Some(sub) = self.entries.remove(&id) {
            if let Some(s) = sub.stream {
                let _ignored = s.shutdown(Shutdown::Both);
            }
            self.left.push(id);
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}
fn peer_left(seen: PollFlags) -> bool {
    seen.intersects(PollFlags::HUP | PollFlags::ERR) && !seen.contains(PollFlags::OUT)
}
