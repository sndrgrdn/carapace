use crate::io::{bad_utf8, too_large};
use crate::{Limit, Reply, decode, trim_request};
use std::fmt;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Tick(pub(crate) Duration);

impl Tick {
    pub(crate) fn after(self, timeout: Duration) -> Option<Self> {
        (!timeout.is_zero()).then(|| self.saturating_add(timeout))
    }

    pub(crate) fn saturating_add(self, delta: Duration) -> Self {
        Self(self.0.saturating_add(delta))
    }

    pub(crate) fn remaining(self, deadline: Self) -> Duration {
        deadline.0.saturating_sub(self.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ConnPolicy {
    pub(crate) limit: Limit,
    pub(crate) receive_timeout: Duration,
    pub(crate) send_timeout: Duration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PollInterest {
    Read,
    Write,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct InvariantViolation(pub(crate) &'static str);

impl fmt::Display for InvariantViolation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for InvariantViolation {}

/// Per-connection request/reply state machine for non-blocking server multiplexing.
///
/// States:
/// - `Reading { buf, deadline }`: accumulating request bytes up to `policy.limit` (`buf.len() <= limit`).
/// - `Dispatching`: request decoded and trimmed; waiting for the caller to run `Handler::answer`.
/// - `Writing { buf, sent, deadline }`: flushing an encoded reply (`!buf.is_empty()` and `sent < buf.len()`).
/// - `Closed`: terminal state; connection is finished or handed off to the subscriber registry.
///
/// Events:
/// - `ReadBytes(&[u8], Tick)`: non-blocking `recv` returned bytes.
/// - `ReadEof(Tick)`: peer closed its write half (`recv` returned 0).
/// - `ReadError(String, Tick)`: non-retryable `recv` error.
/// - `HandlerReply(Reply, Tick)`: handler returned a `Reply` (or panicked).
/// - `HandlerSubscribed`: handler adopted the stream as a subscriber.
/// - `WroteBytes(usize)`: non-blocking `send` wrote bytes.
/// - `WriteFailed`: `send` failed, returned 0, or peer hung up.
/// - `TimeoutCheck(Tick)`: monotonic clock reached `Tick`.
///
/// Transitions:
/// - `Reading` + `ReadBytes` -> `Reading` (fits limit) | `Writing(too_large)` + `FlushWrite` (exceeds limit)
/// - `Reading` + `ReadEof` -> `Writing(bad_utf8)` + `FlushWrite` | `Closed` + `Close` (empty) | `Dispatching` + `Dispatch(req)`
/// - `Reading` + `ReadError` -> `Writing(err)` + `FlushWrite`
/// - `Reading` + `TimeoutCheck(now >= deadline)` -> `Writing(timeout)` + `FlushWrite`
/// - `Dispatching` + `HandlerReply` -> `Writing(reply)` + `FlushWrite`
/// - `Dispatching` + `HandlerSubscribed` -> `Closed` + `Close`
/// - `Writing` + `WroteBytes(0)` | `WriteFailed` | `TimeoutCheck(now >= deadline)` -> `Closed` + `Close`
/// - `Writing` + `WroteBytes(n)` -> `Writing` (remaining > 0) | `Closed` + `Close` (all sent)
/// - `Closed` + any event -> `Closed` + `Close`
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Connection {
    state: ConnState,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ConnState {
    Reading {
        buf: Vec<u8>,
        deadline: Option<Tick>,
    },
    Dispatching,
    Writing {
        buf: Vec<u8>,
        sent: usize,
        deadline: Option<Tick>,
    },
    Closed,
}

#[derive(Debug)]
pub(crate) enum ConnEvent<'a> {
    ReadBytes(&'a [u8], Tick),
    ReadEof(Tick),
    ReadError(String, Tick),
    HandlerReply(Reply, Tick),
    HandlerSubscribed,
    WroteBytes(usize),
    WriteFailed,
    TimeoutCheck(Tick),
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[must_use]
pub(crate) enum ConnEffect {
    Wait,
    Dispatch(String),
    FlushWrite,
    Close,
}

impl Connection {
    pub(crate) fn new(now: Tick, policy: ConnPolicy) -> Self {
        let conn = Self {
            state: ConnState::Reading {
                buf: Vec::new(),
                deadline: now.after(policy.receive_timeout),
            },
        };
        debug_assert_eq!(conn.check_invariants(policy.limit), Ok(()));
        conn
    }

    pub(crate) fn poll_interest(&self) -> Option<PollInterest> {
        match &self.state {
            ConnState::Reading { .. } => Some(PollInterest::Read),
            ConnState::Writing { .. } => Some(PollInterest::Write),
            ConnState::Dispatching | ConnState::Closed => None,
        }
    }

    pub(crate) fn deadline(&self) -> Option<Tick> {
        match &self.state {
            ConnState::Reading { deadline, .. } | ConnState::Writing { deadline, .. } => *deadline,
            ConnState::Dispatching | ConnState::Closed => None,
        }
    }

    pub(crate) fn read_budget(&self, limit: Limit) -> Option<usize> {
        match &self.state {
            ConnState::Reading { buf, .. } => {
                Some(limit.bytes().saturating_sub(buf.len()).saturating_add(1))
            }
            ConnState::Dispatching | ConnState::Writing { .. } | ConnState::Closed => None,
        }
    }

    pub(crate) fn remaining_write(&self) -> Option<&[u8]> {
        match &self.state {
            ConnState::Writing { buf, sent, .. } => buf.get(*sent..),
            ConnState::Reading { .. } | ConnState::Dispatching | ConnState::Closed => None,
        }
    }

    pub(crate) fn is_closed(&self) -> bool {
        match self.state {
            ConnState::Closed => true,
            ConnState::Reading { .. } | ConnState::Dispatching | ConnState::Writing { .. } => false,
        }
    }

    pub(crate) fn is_dispatching(&self) -> bool {
        match self.state {
            ConnState::Dispatching => true,
            ConnState::Reading { .. } | ConnState::Writing { .. } | ConnState::Closed => false,
        }
    }

    pub(crate) fn step(&mut self, event: ConnEvent<'_>, policy: ConnPolicy) -> ConnEffect {
        let effect = match (&mut self.state, event) {
            (ConnState::Reading { buf, .. }, ConnEvent::ReadBytes(chunk, now)) => {
                if buf.len().saturating_add(chunk.len()) > policy.limit.bytes() {
                    self.start_writing(&Reply::Error(too_large(policy.limit).0), now, policy)
                } else {
                    buf.extend_from_slice(chunk);
                    ConnEffect::Wait
                }
            }
            (ConnState::Reading { buf, .. }, ConnEvent::ReadEof(now)) => match decode(buf) {
                None => self.start_writing(&Reply::Error(bad_utf8().0), now, policy),
                Some(text) => match trim_request(&text) {
                    "" => {
                        self.state = ConnState::Closed;
                        ConnEffect::Close
                    }
                    req => {
                        let owned = req.to_owned();
                        self.state = ConnState::Dispatching;
                        ConnEffect::Dispatch(owned)
                    }
                },
            },
            (ConnState::Reading { .. }, ConnEvent::ReadError(msg, now)) => {
                self.start_writing(&Reply::Error(msg), now, policy)
            }
            (ConnState::Reading { deadline, .. }, ConnEvent::TimeoutCheck(now)) => {
                if deadline.is_some_and(|d| now >= d) {
                    self.start_writing(
                        &Reply::Error("socket receive timed out".into()),
                        now,
                        policy,
                    )
                } else {
                    ConnEffect::Wait
                }
            }
            (
                ConnState::Reading { .. },
                ConnEvent::HandlerReply(_, _)
                | ConnEvent::HandlerSubscribed
                | ConnEvent::WroteBytes(_)
                | ConnEvent::WriteFailed,
            ) => ConnEffect::Wait,

            (ConnState::Dispatching, ConnEvent::HandlerReply(reply, now)) => {
                self.start_writing(&reply, now, policy)
            }
            (ConnState::Dispatching, ConnEvent::HandlerSubscribed) => {
                self.state = ConnState::Closed;
                ConnEffect::Close
            }
            (
                ConnState::Dispatching,
                ConnEvent::ReadBytes(_, _)
                | ConnEvent::ReadEof(_)
                | ConnEvent::ReadError(_, _)
                | ConnEvent::WroteBytes(_)
                | ConnEvent::WriteFailed
                | ConnEvent::TimeoutCheck(_),
            ) => ConnEffect::Wait,

            (ConnState::Writing { buf, sent, .. }, ConnEvent::WroteBytes(n)) => {
                let next = sent.saturating_add(n);
                if n == 0 || next >= buf.len() {
                    self.state = ConnState::Closed;
                    ConnEffect::Close
                } else {
                    *sent = next;
                    ConnEffect::Wait
                }
            }
            (ConnState::Writing { .. }, ConnEvent::WriteFailed) => {
                self.state = ConnState::Closed;
                ConnEffect::Close
            }
            (ConnState::Writing { deadline, .. }, ConnEvent::TimeoutCheck(now)) => {
                if deadline.is_some_and(|d| now >= d) {
                    self.state = ConnState::Closed;
                    ConnEffect::Close
                } else {
                    ConnEffect::Wait
                }
            }
            (
                ConnState::Writing { .. },
                ConnEvent::ReadBytes(_, _)
                | ConnEvent::ReadEof(_)
                | ConnEvent::ReadError(_, _)
                | ConnEvent::HandlerReply(_, _)
                | ConnEvent::HandlerSubscribed,
            ) => ConnEffect::Wait,

            (
                ConnState::Closed,
                ConnEvent::ReadBytes(_, _)
                | ConnEvent::ReadEof(_)
                | ConnEvent::ReadError(_, _)
                | ConnEvent::HandlerReply(_, _)
                | ConnEvent::HandlerSubscribed
                | ConnEvent::WroteBytes(_)
                | ConnEvent::WriteFailed
                | ConnEvent::TimeoutCheck(_),
            ) => ConnEffect::Close,
        };
        debug_assert_eq!(self.check_invariants(policy.limit), Ok(()));
        effect
    }

    pub(crate) fn check_invariants(&self, limit: Limit) -> Result<(), InvariantViolation> {
        match &self.state {
            ConnState::Reading { buf, .. } => {
                if buf.len() > limit.bytes() {
                    return Err(InvariantViolation("reading buffer exceeds request limit"));
                }
                Ok(())
            }
            ConnState::Dispatching | ConnState::Closed => Ok(()),
            ConnState::Writing { buf, sent, .. } => {
                if buf.is_empty() {
                    return Err(InvariantViolation("writing buffer is empty"));
                }
                if *sent >= buf.len() {
                    return Err(InvariantViolation(
                        "writing cursor reached or passed end of buffer",
                    ));
                }
                Ok(())
            }
        }
    }

    fn start_writing(&mut self, reply: &Reply, now: Tick, policy: ConnPolicy) -> ConnEffect {
        self.state = ConnState::Writing {
            buf: encode_reply(reply),
            sent: 0,
            deadline: now.after(policy.send_timeout),
        };
        ConnEffect::FlushWrite
    }
}

fn encode_reply(reply: &Reply) -> Vec<u8> {
    let (prefix, body) = match reply {
        Reply::Ok(t) => ("ok\n", t.as_str()),
        Reply::Error(t) => ("error\n", t.as_str()),
    };
    let mut out = Vec::with_capacity(prefix.len() + body.len());
    out.extend_from_slice(prefix.as_bytes());
    out.extend_from_slice(body.as_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy(limit: usize) -> ConnPolicy {
        ConnPolicy {
            limit: Limit::new(limit).unwrap(),
            receive_timeout: Duration::from_millis(200),
            send_timeout: Duration::from_millis(300),
        }
    }

    fn ms(n: u64) -> Tick {
        Tick(Duration::from_millis(n))
    }

    #[test]
    fn happy_path_read_dispatch_partial_write_close() {
        let p = policy(64);
        let mut conn = Connection::new(ms(0), p);
        assert_eq!(conn.poll_interest(), Some(PollInterest::Read));
        assert_eq!(conn.deadline(), Some(ms(200)));

        assert_eq!(
            conn.step(ConnEvent::ReadBytes(b"  ws ", ms(10)), p),
            ConnEffect::Wait
        );
        assert_eq!(
            conn.step(ConnEvent::ReadBytes(b"2 \n", ms(20)), p),
            ConnEffect::Wait
        );
        assert_eq!(
            conn.step(ConnEvent::ReadEof(ms(25)), p),
            ConnEffect::Dispatch("ws 2".into())
        );
        assert!(conn.is_dispatching());
        assert_eq!(conn.poll_interest(), None);

        assert_eq!(
            conn.step(ConnEvent::HandlerReply(Reply::ok("done"), ms(30)), p),
            ConnEffect::FlushWrite
        );
        assert_eq!(conn.poll_interest(), Some(PollInterest::Write));
        assert_eq!(conn.deadline(), Some(ms(330)));
        assert_eq!(conn.remaining_write(), Some(b"ok\ndone".as_slice()));

        assert_eq!(conn.step(ConnEvent::WroteBytes(3), p), ConnEffect::Wait);
        assert_eq!(conn.remaining_write(), Some(b"done".as_slice()));
        assert_eq!(conn.step(ConnEvent::WroteBytes(4), p), ConnEffect::Close);
        assert!(conn.is_closed());
        assert_eq!(conn.poll_interest(), None);
        assert_eq!(
            conn.step(ConnEvent::TimeoutCheck(ms(999)), p),
            ConnEffect::Close
        );
    }

    #[test]
    fn oversize_invalid_utf8_empty_and_timeouts() {
        let p = policy(4);

        let mut over = Connection::new(ms(0), p);
        assert_eq!(
            over.step(ConnEvent::ReadBytes(b"1234", ms(1)), p),
            ConnEffect::Wait
        );
        assert_eq!(over.read_budget(p.limit), Some(1));
        assert_eq!(
            over.step(ConnEvent::ReadBytes(b"5", ms(2)), p),
            ConnEffect::FlushWrite
        );
        assert_eq!(
            over.remaining_write(),
            Some(b"error\nsocket message exceeds 4 bytes".as_slice())
        );

        let mut bad = Connection::new(ms(0), p);
        assert_eq!(
            bad.step(ConnEvent::ReadBytes(&[0xff, 0xfe], ms(1)), p),
            ConnEffect::Wait
        );
        assert_eq!(
            bad.step(ConnEvent::ReadEof(ms(2)), p),
            ConnEffect::FlushWrite
        );
        assert_eq!(
            bad.remaining_write(),
            Some(b"error\nsocket message is not valid UTF-8".as_slice())
        );

        let mut empty = Connection::new(ms(0), p);
        assert_eq!(
            empty.step(ConnEvent::ReadBytes(b" \t\n", ms(1)), p),
            ConnEffect::Wait
        );
        assert_eq!(empty.step(ConnEvent::ReadEof(ms(2)), p), ConnEffect::Close);
        assert!(empty.is_closed());

        let mut timed_out = Connection::new(ms(10), p);
        assert_eq!(
            timed_out.step(ConnEvent::TimeoutCheck(ms(209)), p),
            ConnEffect::Wait
        );
        assert_eq!(
            timed_out.step(ConnEvent::TimeoutCheck(ms(210)), p),
            ConnEffect::FlushWrite
        );
        assert_eq!(
            timed_out.remaining_write(),
            Some(b"error\nsocket receive timed out".as_slice())
        );
        assert_eq!(
            timed_out.step(ConnEvent::TimeoutCheck(ms(509)), p),
            ConnEffect::Wait
        );
        assert_eq!(
            timed_out.step(ConnEvent::TimeoutCheck(ms(510)), p),
            ConnEffect::Close
        );
        assert!(timed_out.is_closed());
    }

    #[test]
    fn subscribed_and_write_failures_close_cleanly() {
        let p = policy(16);
        let mut sub = Connection::new(ms(0), p);
        assert_eq!(
            sub.step(ConnEvent::ReadBytes(b"sub", ms(1)), p),
            ConnEffect::Wait
        );
        assert_eq!(
            sub.step(ConnEvent::ReadEof(ms(2)), p),
            ConnEffect::Dispatch("sub".into())
        );
        assert_eq!(sub.step(ConnEvent::HandlerSubscribed, p), ConnEffect::Close);
        assert!(sub.is_closed());

        let mut failed = Connection::new(ms(0), p);
        assert_eq!(
            failed.step(ConnEvent::ReadError("socket: broken".into(), ms(5)), p),
            ConnEffect::FlushWrite
        );
        assert_eq!(failed.step(ConnEvent::WroteBytes(0), p), ConnEffect::Close);

        let mut hup = Connection::new(ms(0), p);
        assert_eq!(
            hup.step(ConnEvent::ReadError("socket: broken".into(), ms(5)), p),
            ConnEffect::FlushWrite
        );
        assert_eq!(hup.step(ConnEvent::WriteFailed, p), ConnEffect::Close);
    }
}
