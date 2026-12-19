//! Concurrent (`concurrency: 3`) Tear model hunting protocol, framing, slow-consumer,
//! and shutdown races in `gary-wm-socket`.

use std::collections::BTreeSet;
use std::io::Write;
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gary_wm_socket::{
    Answer, Handler, Limit, Line, Lines, Publisher, Reply, Server, ServerConfig, SubscriberId,
    send_to_app, subscribe,
};
use serde::{Deserialize, Serialize};
use tear_host::{Choice, Failure, Host, HostCtx, Hosts, Test, TestInfo, World, parallel_round};

const SOCK_BUG: &str = "corrupt-echo-reply";
static SOCK_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SockAction {
    SendCmd { tag: u32 },
    SendBadUtf8,
    SendOversized,
    SendTruncatedNoClose,
    OpenSub,
    ReadSub { slot: usize },
    DropSub { slot: usize },
    PublishAll { seq: u32 },
    BurstSlow { count: u8 },
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct SockSnap {
    pub active_subs: usize,
    pub left_count: usize,
    pub bad_reply: Option<String>,
}

struct TestHandler {
    active: Arc<Mutex<BTreeSet<SubscriberId>>>,
    left: Arc<Mutex<Vec<SubscriberId>>>,
    corrupt_bug: bool,
}

impl Handler for TestHandler {
    fn handle(&mut self, request: &str) -> Reply {
        if request == "ping" {
            return Reply::ok("pong");
        }
        if self.corrupt_bug && request.starts_with("cmd:") {
            return Reply::ok("WRONG");
        }
        Reply::ok(format!("echo:{request}"))
    }

    fn answer(&mut self, request: &str, subscriber: SubscriberId) -> Answer {
        if request == "sub" {
            self.active
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(subscriber);
            let hello = Line::new(&format!("hello:{}", subscriber.0)).expect("valid line");
            return Answer::Subscribe(vec![hello]);
        }
        Answer::Reply(self.handle(request))
    }

    fn left(&mut self, subscriber: SubscriberId) {
        self.active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&subscriber);
        self.left
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(subscriber);
    }
}

pub struct SockApp {
    path: PathBuf,
    server: Option<Server>,
    publisher: Publisher,
    active: Arc<Mutex<BTreeSet<SubscriberId>>>,
    left: Arc<Mutex<Vec<SubscriberId>>>,
    subs: Mutex<Vec<Lines>>,
    bad_reply: Mutex<Option<String>>,
}

impl SockApp {
    fn open_fresh(bug_enabled: bool) -> Result<Self, Failure> {
        let seq = SOCK_SEQ.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let path = PathBuf::from(format!("/tmp/gary-wm-tear-{pid}-{seq}.sock"));
        let active = Arc::new(Mutex::new(BTreeSet::new()));
        let left = Arc::new(Mutex::new(Vec::new()));
        let mut cfg = ServerConfig::new(&path).limit(Limit::new(256).expect("nonzero"));
        cfg.receive_timeout = Duration::from_millis(80);
        cfg.send_timeout = Duration::from_millis(80);
        cfg.stream_lines = 8;
        cfg.stream_bytes = 512;

        let handler = TestHandler {
            active: Arc::clone(&active),
            left: Arc::clone(&left),
            corrupt_bug: bug_enabled,
        };
        let server = Server::start(cfg, handler)
            .map_err(|e| Failure::assert("server-start", format!("failed to start server: {e}")))?;
        let publisher = server.publisher();
        Ok(Self {
            path,
            server: Some(server),
            publisher,
            active,
            left,
            subs: Mutex::new(Vec::new()),
            bad_reply: Mutex::new(None),
        })
    }

    fn record_bad(&self, msg: String) {
        let mut slot = self.bad_reply.lock().unwrap_or_else(|e| e.into_inner());
        if slot.is_none() {
            *slot = Some(msg);
        }
    }

    fn snap(&self) -> SockSnap {
        SockSnap {
            active_subs: self.active.lock().unwrap_or_else(|e| e.into_inner()).len(),
            left_count: self.left.lock().unwrap_or_else(|e| e.into_inner()).len(),
            bad_reply: self
                .bad_reply
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone(),
        }
    }

    fn run_one(&self, action: SockAction) -> SockSnap {
        match action {
            SockAction::SendCmd { tag } => {
                let req = format!("cmd:{tag}");
                let expected = Reply::ok(format!("echo:{req}"));
                match send_to_app(&req, &self.path) {
                    Some(reply) if reply == expected => {}
                    other => self.record_bad(format!(
                        "SendCmd({req}) expected {expected:?}, got {other:?}"
                    )),
                }
            }
            SockAction::SendBadUtf8 => {
                if let Ok(mut s) = UnixStream::connect(&self.path) {
                    let _ = s.write_all(&[0xff, 0xfe, 0x00, b'\n']);
                    let _ = s.shutdown(Shutdown::Write);
                }
            }
            SockAction::SendOversized => {
                if let Ok(mut s) = UnixStream::connect(&self.path) {
                    let junk = vec![b'x'; 512];
                    let _ = s.write_all(&junk);
                    let _ = s.shutdown(Shutdown::Write);
                }
            }
            SockAction::SendTruncatedNoClose => {
                // Connect, write half a line, then immediately reset/drop without waiting.
                if let Ok(mut s) = UnixStream::connect(&self.path) {
                    let _ = s.write_all(b"partial");
                }
            }
            SockAction::OpenSub => {
                if let Some(Ok(lines)) = subscribe("sub", &self.path) {
                    let mut subs = self.subs.lock().unwrap_or_else(|e| e.into_inner());
                    if subs.len() < 4 {
                        subs.push(lines);
                    }
                }
            }
            SockAction::ReadSub { slot } => {
                let mut popped = {
                    let mut subs = self.subs.lock().unwrap_or_else(|e| e.into_inner());
                    if slot < subs.len() {
                        Some(subs.remove(slot))
                    } else {
                        None
                    }
                };
                if let Some(ref mut lines) = popped {
                    // Only read if it's the initial hello or published event; avoid blocking forever
                    // by publishing a wakeup event to all subscribers first.
                    let ids: Vec<SubscriberId> = self
                        .active
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .iter()
                        .copied()
                        .collect();
                    if let Ok(line) = Line::new("tick") {
                        self.publisher.publish(&ids, &line);
                    }
                    let _ = lines.next();
                }
                if let Some(lines) = popped {
                    self.subs
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push(lines);
                }
            }
            SockAction::DropSub { slot } => {
                let mut subs = self.subs.lock().unwrap_or_else(|e| e.into_inner());
                if slot < subs.len() {
                    let lines = subs.remove(slot);
                    if let Ok(c) = lines.canceller() {
                        c.cancel();
                    }
                    drop(lines);
                }
            }
            SockAction::PublishAll { seq } => {
                let ids: Vec<SubscriberId> = self
                    .active
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .iter()
                    .copied()
                    .collect();
                if let Ok(line) = Line::new(&format!("ev:{seq}")) {
                    self.publisher.publish(&ids, &line);
                }
            }
            SockAction::BurstSlow { count } => {
                let ids: Vec<SubscriberId> = self
                    .active
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .iter()
                    .copied()
                    .collect();
                for i in 0..count {
                    if let Ok(line) = Line::new(&format!("burst:{i}:{}", "a".repeat(64))) {
                        self.publisher.publish(&ids, &line);
                    }
                }
            }
        }
        self.snap()
    }
}

pub struct SockHost;

impl Host for SockHost {
    type App = SockApp;
    type Action = SockAction;
    type Reply = SockSnap;
    type Snap = SockSnap;

    fn open(&self, ctx: &HostCtx) -> Result<SockApp, Failure> {
        SockApp::open_fresh(ctx.bug.as_deref() == Some(SOCK_BUG))
    }

    fn act(
        &self,
        app: &mut SockApp,
        action: SockAction,
        _ctx: &HostCtx,
    ) -> Result<SockSnap, Failure> {
        Ok(app.run_one(action))
    }

    fn round(
        &self,
        app: &mut SockApp,
        actions: Vec<SockAction>,
        _ctx: &HostCtx,
    ) -> Result<Vec<SockSnap>, Failure> {
        parallel_round(app, actions, |a, act| Ok(a.run_one(act)))
    }

    fn observe(&self, app: &SockApp, _ctx: &HostCtx) -> Option<SockSnap> {
        Some(app.snap())
    }

    fn close(&self, mut app: SockApp, _ctx: &HostCtx) {
        app.subs.lock().unwrap_or_else(|e| e.into_inner()).clear();
        if let Some(s) = app.server.take() {
            s.stop();
        }
        let _ = std::fs::remove_file(&app.path);
    }
}

pub struct SocketRaceTest;

impl Test for SocketRaceTest {
    type State = ();
    type Action = SockAction;

    fn info(&self) -> TestInfo {
        TestInfo {
            id: "socket-protocol-race".to_owned(),
            description: Some(
                "Concurrent gary-wm-socket Server + Client framing, slow-consumer, and subscribe race model"
                    .to_owned(),
            ),
            max_steps: Some(15),
            bug: Some(SOCK_BUG.to_owned()),
            services: None,
            hosts: vec!["sock".to_owned()],
            concurrency: Some(3),
            allow_pending: None,
            processes: None,
            cover: None,
        }
    }

    fn hosts(&self) -> Hosts {
        Hosts::new().host("sock", SockHost)
    }

    fn state(&self) {}

    fn choices(&self, _w: &World<'_, ()>) -> Vec<Choice<SockAction>> {
        vec![
            Choice::exact(SockAction::SendCmd { tag: 1 }).weight(3),
            Choice::exact(SockAction::SendCmd { tag: 2 }).weight(3),
            Choice::exact(SockAction::SendBadUtf8),
            Choice::exact(SockAction::SendOversized),
            Choice::exact(SockAction::SendTruncatedNoClose),
            Choice::exact(SockAction::OpenSub).weight(2),
            Choice::exact(SockAction::ReadSub { slot: 0 }).weight(2),
            Choice::exact(SockAction::DropSub { slot: 0 }).weight(2),
            Choice::exact(SockAction::PublishAll { seq: 1 }).weight(2),
            Choice::exact(SockAction::BurstSlow { count: 16 }),
        ]
    }

    fn act(&self, w: &mut World<'_, ()>, action: SockAction) -> Result<(), Failure> {
        w.send("sock", action);
        Ok(())
    }

    fn check(&self, w: &World<'_, ()>) -> Result<(), Failure> {
        let app = w.app::<SockApp>("sock");

        if let Some(err) = app
            .bad_reply
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        {
            return Err(Failure::assert("echo-matches", err));
        }

        if let Some(server) = &app.server {
            let panics = server.take_panics();
            if !panics.is_empty() {
                return Err(Failure::assert(
                    "server-no-panics",
                    format!("socket server panicked: {panics:?}"),
                ));
            }
        }

        // Server must ALWAYS stay responsive to a ping after arbitrary concurrent abuse!
        match send_to_app("ping", &app.path) {
            Some(Reply::Ok(s)) if s == "pong" => Ok(()),
            other => Err(Failure::assert(
                "server-still-responsive",
                format!("health-check ping expected Ok(\"pong\"), got {other:?}"),
            )),
        }
    }
}
