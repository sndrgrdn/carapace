use crate::connection::{
    ConnEffect, ConnEvent, ConnPolicy, Connection, InvariantViolation, PollInterest, Tick,
};
use crate::io::{poll_to, send_some};
use crate::{Limit, Line, Reply, ServerError, ServerPanic, SubscriberId};
use rustix::event::{PollFd, PollFlags, poll};
use rustix::io::Errno;
use rustix::net::{RecvFlags, recv};
use std::collections::{BTreeMap, VecDeque};
use std::io as stdio;
use std::net::Shutdown;
use std::os::unix::net::{UnixListener, UnixStream};
use std::panic::{self, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use std::{fs, mem};

const DEPARTURE_CHECK: Duration = Duration::from_secs(1);
const MAX_PENDING_CONNECTIONS: usize = 64;
const ACCEPT_BACKOFF: Duration = Duration::from_millis(10);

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

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct ConnId(u64);

/// Listener accept gate: pauses polling the listening socket briefly after a non-`WouldBlock`
/// `accept()` failure (such as `EMFILE`) without blocking active connections or subscribers.
///
/// States: `Ready`, `BackoffUntil(Tick)`.
/// Transitions: `Ready` -> `BackoffUntil(now + ACCEPT_BACKOFF)` on accept error;
/// `BackoffUntil(until)` -> `Ready` when `now >= until`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AcceptGate {
    Ready,
    BackoffUntil(Tick),
}

impl AcceptGate {
    fn refresh(&mut self, now: Tick) {
        if let Self::BackoffUntil(until) = *self
            && now >= until
        {
            *self = Self::Ready;
        }
    }

    fn deadline(self) -> Option<Tick> {
        match self {
            Self::Ready => None,
            Self::BackoffUntil(until) => Some(until),
        }
    }

    fn is_ready(self) -> bool {
        match self {
            Self::Ready => true,
            Self::BackoffUntil(_) => false,
        }
    }
}

struct Clock {
    origin: Instant,
}

impl Clock {
    #[expect(clippy::disallowed_methods, reason = "monotonic server poll clock")]
    fn start() -> Self {
        Self {
            origin: Instant::now(),
        }
    }

    #[expect(clippy::disallowed_methods, reason = "monotonic server poll clock")]
    fn now(&self) -> Tick {
        Tick(Instant::now().saturating_duration_since(self.origin))
    }
}

struct PendingEntry {
    stream: UnixStream,
    conn: Connection,
}

struct PendingConnections {
    policy: ConnPolicy,
    max_pending: usize,
    next_id: u64,
    entries: BTreeMap<ConnId, PendingEntry>,
}

impl PendingConnections {
    fn new(policy: ConnPolicy, max_pending: usize) -> Self {
        Self {
            policy,
            max_pending,
            next_id: 0,
            entries: BTreeMap::new(),
        }
    }

    fn can_accept(&self) -> bool {
        self.entries.len() < self.max_pending
    }

    fn insert(&mut self, stream: UnixStream, now: Tick) -> ConnId {
        let id = ConnId(self.next_id);
        self.next_id = self.next_id.saturating_add(1);
        self.entries.insert(
            id,
            PendingEntry {
                stream,
                conn: Connection::new(now, self.policy),
            },
        );
        id
    }

    fn nearest_deadline(&self) -> Option<Tick> {
        self.entries
            .values()
            .filter_map(|e| e.conn.deadline())
            .min()
    }

    fn step(&mut self, id: ConnId, event: ConnEvent<'_>) -> ConnEffect {
        let Some(entry) = self.entries.get_mut(&id) else {
            return ConnEffect::Close;
        };
        entry.conn.step(event, self.policy)
    }

    fn check_invariants(&self) -> Result<(), InvariantViolation> {
        if self.entries.len() > self.max_pending {
            return Err(InvariantViolation("pending connections exceed cap"));
        }
        for (&id, entry) in &self.entries {
            if id.0 >= self.next_id {
                return Err(InvariantViolation("unissued pending connection id"));
            }
            if entry.conn.is_closed() {
                return Err(InvariantViolation("closed connection in pending table"));
            }
            if entry.conn.is_dispatching() {
                return Err(InvariantViolation(
                    "dispatching connection left in pending table",
                ));
            }
            entry.conn.check_invariants(self.policy.limit)?;
        }
        Ok(())
    }
}

fn next_poll_timeout(
    now: Tick,
    has_idle: bool,
    accept_gate: AcceptGate,
    nearest_conn: Option<Tick>,
) -> Option<Duration> {
    [
        has_idle.then_some(DEPARTURE_CHECK),
        accept_gate.deadline().map(|d| now.remaining(d)),
        nearest_conn.map(|d| now.remaining(d)),
    ]
    .into_iter()
    .flatten()
    .min()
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
    let clock = Clock::start();
    let policy = ConnPolicy {
        limit: cfg.limit,
        receive_timeout: cfg.receive_timeout,
        send_timeout: cfg.send_timeout,
    };
    let mut pending = PendingConnections::new(policy, MAX_PENDING_CONNECTIONS);
    let mut accept_gate = AcceptGate::Ready;

    loop {
        for id in mem::take(&mut lock(reg).left) {
            if let Err(p) = panic::catch_unwind(AssertUnwindSafe(|| handler.left(id))) {
                let ctx = format!("the handler panicked on subscriber {} leaving", id.0);
                lock(panics).push(ServerPanic::from_payload(&ctx, p.as_ref()).0);
            }
        }

        let now = clock.now();
        let ids: Vec<_> = pending.entries.keys().copied().collect();
        for id in ids {
            finish_step(&mut pending, id, ConnEvent::TimeoutCheck(now));
        }
        accept_gate.refresh(now);
        debug_assert_eq!(pending.check_invariants(), Ok(()));

        let subs: Vec<_> = lock(reg)
            .entries
            .iter()
            .filter_map(|(&id, s)| Some((id, Arc::clone(s.stream.as_ref()?), !s.buf.is_empty())))
            .collect();
        let has_idle = subs.iter().any(|s| !s.2);
        let poll_listener = pending.can_accept() && accept_gate.is_ready();
        let timeout = next_poll_timeout(now, has_idle, accept_gate, pending.nearest_deadline());

        let mut fds = Vec::with_capacity(3 + subs.len() + pending.entries.len());
        fds.push(PollFd::new(wake, PollFlags::IN));
        fds.push(PollFd::new(nudged, PollFlags::IN));
        if poll_listener {
            fds.push(PollFd::new(listener, PollFlags::IN));
        }
        fds.extend(
            subs.iter()
                .filter(|s| s.2)
                .map(|(_, s, _)| PollFd::new(&**s, PollFlags::OUT)),
        );
        let mut polled_pending = Vec::with_capacity(pending.entries.len());
        for (&id, entry) in &pending.entries {
            let flags = match entry.conn.poll_interest() {
                Some(PollInterest::Read) => PollFlags::IN,
                Some(PollInterest::Write) => PollFlags::OUT,
                None => continue,
            };
            fds.push(PollFd::new(&entry.stream, flags));
            polled_pending.push(id);
        }

        if poll(&mut fds, poll_to(timeout).as_ref()).is_err() {
            continue;
        }
        let seen: Vec<_> = fds.iter().map(PollFd::revents).collect();
        drop(fds);

        let mut revents = seen.into_iter();
        let (Some(stop_seen), Some(nudge_seen)) = (revents.next(), revents.next()) else {
            continue;
        };
        let accept_seen = if poll_listener {
            revents.next().unwrap_or(PollFlags::empty())
        } else {
            PollFlags::empty()
        };

        if !stop_seen.is_empty() {
            return;
        }
        if !nudge_seen.is_empty() {
            let mut buf = [0_u8; 64];
            while matches!(recv(nudged, &mut buf, RecvFlags::DONTWAIT), Ok((n, _)) if n > 0) {}
        }

        let active_sub_count = subs.iter().filter(|s| s.2).count();
        let subs_seen: Vec<_> = revents.by_ref().take(active_sub_count).collect();
        let pending_seen: Vec<_> = revents.collect();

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
            for ((id, _, _), f) in subs.iter().filter(|s| s.2).zip(subs_seen) {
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

        let now = clock.now();
        for (id, f) in polled_pending.into_iter().zip(pending_seen) {
            if !f.is_empty() {
                drive_connection(&mut pending, id, f, now, &mut handler, panics, reg);
            }
        }

        if !accept_seen.is_empty() {
            while pending.can_accept() {
                match listener.accept() {
                    Ok((stream, _)) => {
                        if stream.set_nonblocking(true).is_err() {
                            continue;
                        }
                        let now = clock.now();
                        let id = pending.insert(stream, now);
                        drive_connection(
                            &mut pending,
                            id,
                            PollFlags::IN,
                            now,
                            &mut handler,
                            panics,
                            reg,
                        );
                    }
                    Err(e) if e.kind() == stdio::ErrorKind::WouldBlock => break,
                    Err(e) if e.kind() == stdio::ErrorKind::Interrupted => continue,
                    Err(_) => {
                        accept_gate =
                            AcceptGate::BackoffUntil(clock.now().saturating_add(ACCEPT_BACKOFF));
                        break;
                    }
                }
            }
        }
    }
}

fn finish_step(pending: &mut PendingConnections, id: ConnId, event: ConnEvent<'_>) {
    match pending.step(id, event) {
        ConnEffect::Wait | ConnEffect::Dispatch(_) => {}
        ConnEffect::FlushWrite => drive_write(pending, id),
        ConnEffect::Close => {
            pending.entries.remove(&id);
        }
    }
}

fn drive_connection<H: Handler>(
    pending: &mut PendingConnections,
    id: ConnId,
    revents: PollFlags,
    now: Tick,
    handler: &mut H,
    panics: &Mutex<Vec<ServerPanic>>,
    reg: &Mutex<Registry>,
) {
    let interest = pending
        .entries
        .get(&id)
        .and_then(|e| e.conn.poll_interest());
    match interest {
        Some(PollInterest::Read) => {
            drive_read(pending, id, revents, now, handler, panics, reg);
        }
        Some(PollInterest::Write) if peer_left(revents) => {
            finish_step(pending, id, ConnEvent::WriteFailed);
        }
        Some(PollInterest::Write) => drive_write(pending, id),
        None => {
            pending.entries.remove(&id);
        }
    }
}

fn drive_read<H: Handler>(
    pending: &mut PendingConnections,
    id: ConnId,
    revents: PollFlags,
    now: Tick,
    handler: &mut H,
    panics: &Mutex<Vec<ServerPanic>>,
    reg: &Mutex<Registry>,
) {
    let mut chunk = [0_u8; 4096];
    loop {
        let outcome = {
            let Some(entry) = pending.entries.get(&id) else {
                return;
            };
            let Some(budget) = entry.conn.read_budget(pending.policy.limit) else {
                return;
            };
            let want = budget.min(chunk.len());
            let Some(buf) = chunk.get_mut(..want) else {
                return;
            };
            recv(&entry.stream, buf, RecvFlags::DONTWAIT)
        };
        let fx = match outcome {
            Ok((0, _)) => pending.step(id, ConnEvent::ReadEof(now)),
            Ok((n, _)) => {
                let Some(bytes) = chunk.get(..n) else {
                    return;
                };
                let fx = pending.step(id, ConnEvent::ReadBytes(bytes, now));
                if matches!(fx, ConnEffect::Wait) {
                    continue;
                }
                fx
            }
            Err(Errno::INTR) => continue,
            Err(Errno::AGAIN) => {
                if revents.contains(PollFlags::ERR) {
                    pending.entries.remove(&id);
                }
                return;
            }
            Err(e) => pending.step(id, ConnEvent::ReadError(format!("socket: {e}"), now)),
        };
        apply_effect(pending, id, fx, now, handler, panics, reg);
        return;
    }
}

fn apply_effect<H: Handler>(
    pending: &mut PendingConnections,
    id: ConnId,
    effect: ConnEffect,
    now: Tick,
    handler: &mut H,
    panics: &Mutex<Vec<ServerPanic>>,
    reg: &Mutex<Registry>,
) {
    let req = match effect {
        ConnEffect::Wait => return,
        ConnEffect::Close => {
            pending.entries.remove(&id);
            return;
        }
        ConnEffect::FlushWrite => {
            drive_write(pending, id);
            return;
        }
        ConnEffect::Dispatch(req) => req,
    };
    let sub_id = {
        let mut r = lock(reg);
        r.next += 1;
        let sub_id = SubscriberId(r.next);
        r.entries.insert(sub_id, SubStream::default());
        sub_id
    };
    let reply = match panic::catch_unwind(AssertUnwindSafe(|| handler.answer(&req, sub_id))) {
        Ok(Answer::Subscribe(snap)) => {
            if let Some(mut entry) = pending.entries.remove(&id) {
                let _ignored = entry
                    .conn
                    .step(ConnEvent::HandlerSubscribed, pending.policy);
                lock(reg).adopt(sub_id, entry.stream, snap);
            } else {
                lock(reg).entries.remove(&sub_id);
            }
            return;
        }
        Ok(Answer::Reply(reply)) => reply,
        Err(p) => {
            let ctx = format!("the handler panicked on {req:?}");
            let (panic_err, msg) = ServerPanic::from_payload(&ctx, p.as_ref());
            lock(panics).push(panic_err);
            Reply::Error(format!("the command panicked: {msg}"))
        }
    };
    lock(reg).entries.remove(&sub_id);
    finish_step(pending, id, ConnEvent::HandlerReply(reply, now));
}

fn drive_write(pending: &mut PendingConnections, id: ConnId) {
    loop {
        let outcome = {
            let Some(entry) = pending.entries.get(&id) else {
                return;
            };
            let Some(rest) = entry.conn.remaining_write() else {
                return;
            };
            send_some(&entry.stream, rest)
        };
        match outcome {
            Ok(n) if n > 0 => {
                if matches!(
                    pending.step(id, ConnEvent::WroteBytes(n)),
                    ConnEffect::Close
                ) {
                    pending.entries.remove(&id);
                    return;
                }
            }
            Err(Errno::AGAIN) => return,
            Ok(_) | Err(_) => {
                finish_step(pending, id, ConnEvent::WriteFailed);
                return;
            }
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
    seen.intersects(PollFlags::HUP | PollFlags::ERR)
        && (!cfg!(target_vendor = "apple") || !seen.contains(PollFlags::OUT))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peer_left_matches_platform_hup_semantics() {
        assert!(!peer_left(PollFlags::empty()));
        assert!(!peer_left(PollFlags::OUT));
        assert!(peer_left(PollFlags::HUP));
        assert!(peer_left(PollFlags::ERR));
        assert_eq!(
            peer_left(PollFlags::HUP | PollFlags::OUT),
            !cfg!(target_vendor = "apple")
        );
        assert_eq!(
            peer_left(PollFlags::ERR | PollFlags::OUT),
            !cfg!(target_vendor = "apple")
        );
    }

    #[test]
    fn next_poll_timeout_picks_nearest_deadline() {
        let now = Tick(Duration::from_millis(100));
        assert_eq!(next_poll_timeout(now, false, AcceptGate::Ready, None), None);
        assert_eq!(
            next_poll_timeout(now, true, AcceptGate::Ready, None),
            Some(DEPARTURE_CHECK)
        );
        assert_eq!(
            next_poll_timeout(
                now,
                true,
                AcceptGate::Ready,
                Some(Tick(Duration::from_millis(250)))
            ),
            Some(Duration::from_millis(150))
        );
        assert_eq!(
            next_poll_timeout(
                now,
                true,
                AcceptGate::BackoffUntil(Tick(Duration::from_millis(110))),
                Some(Tick(Duration::from_millis(250))),
            ),
            Some(Duration::from_millis(10))
        );
        assert_eq!(
            next_poll_timeout(
                now,
                false,
                AcceptGate::Ready,
                Some(Tick(Duration::from_millis(50)))
            ),
            Some(Duration::ZERO)
        );
    }

    #[test]
    fn pending_connections_cap_and_invariants() {
        let policy = ConnPolicy {
            limit: Limit::SWIFT,
            receive_timeout: Duration::from_secs(2),
            send_timeout: Duration::from_secs(2),
        };
        let mut pending = PendingConnections::new(policy, 1);
        assert!(pending.can_accept());
        assert_eq!(pending.check_invariants(), Ok(()));

        let (a, _b) = UnixStream::pair().unwrap();
        let id = pending.insert(a, Tick(Duration::from_millis(10)));
        assert!(!pending.can_accept());
        assert_eq!(pending.check_invariants(), Ok(()));
        assert_eq!(
            pending.nearest_deadline(),
            Some(Tick(Duration::from_millis(2010)))
        );

        let _ignored = pending.step(id, ConnEvent::ReadEof(Tick(Duration::from_millis(20))));
        assert!(pending.check_invariants().is_err());
        pending.entries.remove(&id);
        assert!(pending.can_accept());
        assert_eq!(pending.check_invariants(), Ok(()));
    }
}
