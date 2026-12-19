use std::collections::BTreeMap;
use std::mem;
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Arc, Mutex};

use gary_wm_commands::{EventName, Subscribed};
use gary_wm_core::effect::{self, Level, LogLine};
use gary_wm_core::event::{CommandId, CommandOrigin, Event};
use gary_wm_core::notice::Notice;
use gary_wm_core::timer::Tokens;
use gary_wm_socket::protocol::NO_REPLY;
use gary_wm_socket::{
    Answer, Handler, Line, Publisher, Reply, Server, ServerConfig, ServerError, SubscriberId,
};

use crate::platform::lock;

pub const NOT_STREAMING: &str = "subscribe needs a connection that can stream";
pub const MAX_SUBSCRIBERS: usize = 64;

pub fn too_many_subscribers() -> String {
    format!("too many subscribers ({MAX_SUBSCRIBERS})")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Desk<C> {
    NotYet,
    Idle,
    Queued(String, C),
    Waiting(CommandId, C),
    Closed,
}

impl<C> Desk<C> {
    pub fn open(&mut self) {
        if matches!(self, Self::NotYet) {
            *self = Self::Idle;
        }
    }

    pub fn close(&mut self) -> Option<C> {
        match mem::replace(self, Self::Closed) {
            Self::Queued(_, c) | Self::Waiting(_, c) => Some(c),
            _ => None,
        }
    }

    pub fn hand(&mut self, line: String, client: C) -> (Option<C>, bool) {
        match mem::replace(self, Self::Closed) {
            prev @ (Self::NotYet | Self::Closed) => {
                *self = prev;
                (Some(client), false)
            }
            Self::Idle => {
                *self = Self::Queued(line, client);
                (None, true)
            }
            Self::Queued(_, gone) => {
                *self = Self::Queued(line, client);
                (Some(gone), false)
            }
            Self::Waiting(_, gone) => {
                *self = Self::Queued(line, client);
                (Some(gone), true)
            }
        }
    }

    pub fn take(&mut self, id: CommandId) -> Option<String> {
        match mem::replace(self, Self::Closed) {
            Self::Queued(line, c) => {
                *self = Self::Waiting(id, c);
                Some(line)
            }
            other => {
                *self = other;
                None
            }
        }
    }

    pub fn answer(&mut self, id: CommandId) -> Option<C> {
        match mem::replace(self, Self::Closed) {
            Self::Waiting(cur, c) if cur == id => {
                *self = Self::Idle;
                Some(c)
            }
            other => {
                *self = other;
                None
            }
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Subscribers(BTreeMap<SubscriberId, Subscribed>);
impl Subscribers {
    pub fn join(&mut self, id: SubscriberId, events: Subscribed) -> bool {
        if self.0.len() >= MAX_SUBSCRIBERS && !self.0.contains_key(&id) {
            return false;
        }
        self.0.insert(id, events);
        true
    }
    pub fn clear(&mut self) {
        self.0.clear();
    }
    pub fn leave(&mut self, id: SubscriberId) {
        self.0.remove(&id);
    }
    pub fn covering(&self, ev: EventName) -> Vec<SubscriberId> {
        self.0
            .iter()
            .filter(|(_, e)| e.covers(ev))
            .map(|(&s, _)| s)
            .collect()
    }
    pub fn len(&self) -> usize {
        self.0.len()
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

type Client = (SyncSender<Answer>, Option<SubscriberId>);
type Shared = Arc<Mutex<(Desk<Client>, Subscribers)>>;
struct Hop<W>(Shared, W);

impl<W: Fn()> Hop<W> {
    fn hop(&self, line: &str, sub: Option<SubscriberId>) -> Answer {
        let (tx, rx) = mpsc::sync_channel(1);
        let (dropped, wake) = lock(&self.0).0.hand(line.to_owned(), (tx, sub));
        if let Some((d, _)) = dropped {
            drop(d.try_send(Answer::Reply(Reply::error(NO_REPLY))));
        }
        if wake {
            (self.1)();
        }
        rx.recv()
            .unwrap_or_else(|_| Answer::Reply(Reply::error(NO_REPLY)))
    }
}

impl<W: Fn() + Send + 'static> Handler for Hop<W> {
    fn handle(&mut self, req: &str) -> Reply {
        match self.hop(req, None) {
            Answer::Reply(r) => r,
            Answer::Subscribe(_) => Reply::error(NOT_STREAMING),
        }
    }
    fn answer(&mut self, req: &str, sub: SubscriberId) -> Answer {
        self.hop(req, Some(sub))
    }
    fn left(&mut self, sub: SubscriberId) {
        lock(&self.0).1.leave(sub);
    }
}

pub struct SocketBridge {
    shared: Shared,
    server: Option<Server>,
    publisher: Publisher,
    notes: Vec<LogLine>,
}

impl SocketBridge {
    pub fn start(cfg: ServerConfig, wake: impl Fn() + Send + 'static) -> Result<Self, ServerError> {
        let shared = Arc::new(Mutex::new((Desk::NotYet, Subscribers::default())));
        let server = Server::start(cfg, Hop(Arc::clone(&shared), wake))?;
        let publisher = server.publisher();
        Ok(Self {
            shared,
            server: Some(server),
            publisher,
            notes: Vec::new(),
        })
    }

    pub fn open(&self) {
        lock(&self.shared).0.open();
    }

    pub fn close(&self) {
        if let Some((tx, _)) = lock(&self.shared).0.close() {
            drop(tx.try_send(Answer::Reply(Reply::error(NO_REPLY))));
        }
    }

    pub fn next_command(&mut self, tokens: &mut Tokens) -> Option<Event> {
        let mut s = lock(&self.shared);
        if !matches!(s.0, Desk::Queued(..)) {
            return None;
        }
        let id = CommandId(tokens.issue());
        let line = s.0.take(id)?;
        Some(Event::Command {
            id,
            origin: CommandOrigin::Socket,
            line,
        })
    }

    pub fn reply(&mut self, id: CommandId, reply: effect::Reply) {
        let init = match &reply {
            effect::Reply::Stream(st) => st.initial.iter().filter_map(|n| self.line(n)).collect(),
            _ => Vec::new(),
        };
        let mut s = lock(&self.shared);
        let Some((tx, sub)) = s.0.answer(id) else {
            return;
        };
        let ans = match reply {
            effect::Reply::Ok(t) => Answer::Reply(Reply::Ok(t)),
            effect::Reply::Error(t) => Answer::Reply(Reply::Error(t)),
            effect::Reply::Closed => Answer::Reply(Reply::error(NO_REPLY)),
            effect::Reply::Stream(st) => match sub {
                None => Answer::Reply(Reply::error(NOT_STREAMING)),
                Some(sub) if s.1.join(sub, st.events) => {
                    if tx.try_send(Answer::Subscribe(init)).is_err() {
                        s.1.leave(sub);
                    }
                    return;
                }
                Some(_) => Answer::Reply(Reply::error(too_many_subscribers())),
            },
        };
        drop(tx.try_send(ans));
    }

    pub fn publish(&mut self, notice: &Notice) {
        let to = lock(&self.shared).1.covering(notice.event);
        if !to.is_empty()
            && let Some(line) = self.line(notice)
        {
            self.publisher.publish(&to, &line);
        }
    }

    fn line(&mut self, notice: &Notice) -> Option<Line> {
        Line::new(&notice.line())
            .map_err(|e| {
                let ev = notice.event.name();
                self.notes.push(LogLine::plain(
                    Level::Warning,
                    format!("socket: a {ev} notice reached no subscriber: {e}"),
                ));
            })
            .ok()
    }

    pub fn subscribers(&self) -> Subscribers {
        lock(&self.shared).1.clone()
    }
    pub fn is_idle(&self) -> bool {
        matches!(lock(&self.shared).0, Desk::Idle)
    }

    pub fn stop(&mut self) {
        self.close();
        if let Some(s) = self.server.take() {
            s.stop();
        }
        lock(&self.shared).1.clear();
    }

    pub fn warnings(&mut self) -> Vec<LogLine> {
        let mut out: Vec<LogLine> = self
            .server
            .as_ref()
            .map(Server::take_panics)
            .unwrap_or_default()
            .into_iter()
            .map(|p| LogLine::plain(Level::Warning, p.to_string()))
            .collect();
        out.append(&mut self.notes);
        out
    }
}

impl Drop for SocketBridge {
    fn drop(&mut self) {
        self.stop();
    }
}
