#![cfg(test)]

use gary_wm_socket::{
    Answer, Handler, Limit, Line, Publisher, Reply, Server, ServerConfig, ServerError,
    SubscriberId, app_is_running, send_to_app, subscribe,
};
use std::collections::HashSet;
use std::fs::{self, DirBuilder};
use std::io::{Read, Write};
use std::net::Shutdown;
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const HANG: Duration = Duration::from_secs(20);

struct Dir(PathBuf);
impl Dir {
    fn new() -> Self {
        static N: AtomicUsize = AtomicUsize::new(0);
        let id = N.fetch_add(1, Ordering::Relaxed);
        let p = PathBuf::from(format!("/tmp/ds-{}-{id}", std::process::id()));
        DirBuilder::new().mode(0o700).create(&p).unwrap();
        Self(p)
    }
    fn sock(&self) -> PathBuf {
        self.0.join("s")
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        let _ignored = fs::remove_dir_all(&self.0);
    }
}

fn line(s: &str) -> Line {
    Line::new(s).unwrap()
}

fn within<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || drop(tx.send(f())));
    rx.recv_timeout(HANG).expect("hung")
}

struct Bus(
    Vec<Line>,
    Vec<Line>,
    Arc<Mutex<Option<Publisher>>>,
    Sender<SubscriberId>,
    Sender<SubscriberId>,
);
impl Handler for Bus {
    fn handle(&mut self, r: &str) -> Reply {
        Reply::ok(format!("ran {r}"))
    }
    fn answer(&mut self, r: &str, id: SubscriberId) -> Answer {
        if r != "subscribe" {
            return Answer::Reply(self.handle(r));
        }
        if let Some(p) = &*self.2.lock().unwrap() {
            for l in &self.1 {
                p.publish(&[id], l);
            }
        }
        let _ignored = self.3.send(id);
        Answer::Subscribe(self.0.clone())
    }
    fn left(&mut self, id: SubscriberId) {
        let _ignored = self.4.send(id);
    }
}

type Rig = (
    Dir,
    Server,
    Publisher,
    Receiver<SubscriberId>,
    Receiver<SubscriberId>,
);
fn bus(max: usize, snap: Vec<Line>, early: Vec<Line>) -> Rig {
    let (dir, slot) = (Dir::new(), Arc::new(Mutex::new(None)));
    let ((jtx, jrx), (ltx, lrx)) = (mpsc::channel(), mpsc::channel());
    let mut cfg = ServerConfig::new(dir.sock());
    cfg.stream_lines = max;
    let srv = Server::start(cfg, Bus(snap, early, Arc::clone(&slot), jtx, ltx)).unwrap();
    let p = srv.publisher();
    *slot.lock().unwrap() = Some(p.clone());
    (dir, srv, p, jrx, lrx)
}

#[test]
fn round_trip_subscribe_and_overflow() {
    let dir = Dir::new();
    let s = dir.sock();
    let ran = Arc::new(Mutex::new(Vec::<String>::new()));
    let log = Arc::clone(&ran);
    let cfg = ServerConfig::new(&s).limit(Limit::new(16).unwrap());
    let srv = Server::start(cfg, move |r: &str| {
        log.lock().unwrap().push(r.to_owned());
        assert_ne!(r, "boom", "boom");
        Reply::ok(format!("ran {r}"))
    })
    .unwrap();
    assert!(app_is_running(&s));
    assert_eq!(send_to_app("  ws 2 \n", &s), Some(Reply::ok("ran ws 2")));
    assert_eq!(
        send_to_app(" \t\r\n", &s),
        Some(Reply::error("no reply from the app"))
    );
    assert_eq!(
        send_to_app("sixteen bytes...", &s),
        Some(Reply::error("socket message exceeds 16 bytes"))
    );
    assert!(matches!(send_to_app("boom", &s), Some(Reply::Error(t)) if t.contains("boom")));
    assert_eq!(srv.take_panics().len(), 1);
    assert_eq!(*ran.lock().unwrap(), ["ws 2", "boom"]);
    let dup = Server::start_exclusive(ServerConfig::new(&s), |_: &str| Reply::ok(""));
    assert!(matches!(dup, Err(ServerError::AlreadyRunning(p)) if p == s));
    within(move || srv.stop());
    assert!(!s.exists() && !app_is_running(&s));

    let (dir, srv, pub_, joined, left) = bus(256, vec![line("s1"), line("s2")], Vec::new());
    let mut lines = subscribe("subscribe", &dir.sock()).unwrap().unwrap();
    let id = joined.recv_timeout(HANG).unwrap();
    pub_.publish(&[id], &line("a"));
    let got: Vec<_> = lines.by_ref().take(3).map(Result::unwrap).collect();
    assert_eq!(got, ["s1", "s2", "a"]);
    let cancel = lines.canceller().unwrap();
    let reader = thread::spawn(move || lines.map(Result::unwrap).collect::<Vec<_>>());
    cancel.cancel();
    assert!(within(move || reader.join().unwrap()).is_empty());
    drop(cancel);
    assert_eq!(left.recv_timeout(HANG), Ok(id));
    srv.stop();

    let (dir, srv, pub_, joined, left) = bus(4, Vec::new(), Vec::new());
    let lines = subscribe("subscribe", &dir.sock()).unwrap().unwrap();
    let id = joined.recv_timeout(HANG).unwrap();
    let sent: Vec<_> = (0..30)
        .map(|n| line(&format!("{n}:{}", "x".repeat(60 << 10))))
        .collect();
    for l in &sent {
        pub_.publish(&[id], l);
    }
    let sock = dir.sock();
    assert_eq!(
        within(move || send_to_app("ping", &sock)),
        Some(Reply::ok("ran ping"))
    );
    let got: Vec<_> = within(move || lines.map(Result::unwrap).collect());
    let whole = got
        .iter()
        .zip(&sent)
        .take_while(|(g, s)| *g == s.as_str())
        .count();
    let [last] = &got[whole..] else {
        panic!("tail: {:?}", &got[whole..])
    };
    assert!(last.starts_with(r#"{"_event":"overflow","dropped":""#));
    assert_eq!(left.recv_timeout(HANG), Ok(id));
    srv.stop();

    let early = (0..300).map(|n| line(&format!("e{n}"))).collect();
    let (dir, srv, _, _, _) = bus(2, vec![line("s0")], early);
    let lines = subscribe("subscribe", &dir.sock()).unwrap().unwrap();
    let got: Vec<_> = within(move || lines.map(Result::unwrap).collect());
    srv.stop();
    assert_eq!(got, [r#"{"_event":"overflow","dropped":"301"}"#]);
}

#[test]
fn line_api_and_limits() {
    let empty = Line::new("").unwrap();
    assert_eq!(empty.as_str(), "");
    assert_eq!(empty.encoded(), b"\n");

    let max = "a".repeat(65_536);
    let exact = Line::new(&max).unwrap();
    assert_eq!(exact.as_str(), max);
    assert_eq!(exact.encoded().len(), 65_537);
    assert_eq!(exact.encoded().last(), Some(&b'\n'));

    assert!(Line::new(&"a".repeat(65_537)).is_err());
    assert!(Line::new("bad\nline").is_err());

    let a = Line::new("hello").unwrap();
    let b = a.clone();
    assert_eq!(a, b);
    assert_eq!(format!("{a:?}"), r#"Line("hello")"#);
    let mut set = HashSet::new();
    set.insert(a);
    assert!(set.contains(&b));
}

fn serve_raw_stream(payload: Vec<u8>) -> (Dir, thread::JoinHandle<()>) {
    let dir = Dir::new();
    let listener = UnixListener::bind(dir.sock()).unwrap();
    let handle = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut req = Vec::new();
        let _ignored = stream.read_to_end(&mut req);
        stream.write_all(b"ok\n").unwrap();
        stream.write_all(&payload).unwrap();
        let _ignored = stream.shutdown(Shutdown::Both);
    });
    (dir, handle)
}

#[test]
fn lines_boundary_and_unterminated_eof() {
    let exact_body = "a".repeat(65_536);
    let mut exact_wire = exact_body.as_bytes().to_vec();
    exact_wire.push(b'\n');
    let (dir, peer) = serve_raw_stream(exact_wire);
    let mut lines = subscribe("sub", &dir.sock()).unwrap().unwrap();
    assert_eq!(lines.next().unwrap().unwrap(), exact_body);
    assert!(lines.next().is_none());
    peer.join().unwrap();

    let mut over_wire = vec![b'a'; 65_537];
    over_wire.push(b'\n');
    let (dir, peer) = serve_raw_stream(over_wire);
    let mut lines = subscribe("sub", &dir.sock()).unwrap().unwrap();
    let err = lines.next().unwrap().unwrap_err();
    assert!(
        err.to_string().contains("64 KiB"),
        "unexpected error: {err}"
    );
    assert!(lines.next().is_none());
    peer.join().unwrap();

    let (dir, peer) = serve_raw_stream(vec![b'b'; 100]);
    let mut lines = subscribe("sub", &dir.sock()).unwrap().unwrap();
    assert!(lines.next().unwrap().is_err());
    assert!(lines.next().is_none());
    peer.join().unwrap();

    let (dir, peer) = serve_raw_stream(vec![b'c'; 65_536]);
    let mut lines = subscribe("sub", &dir.sock()).unwrap().unwrap();
    assert!(lines.next().unwrap().is_err());
    assert!(lines.next().is_none());
    peer.join().unwrap();

    let (dir, peer) = serve_raw_stream(vec![b'd'; 70_000]);
    let mut lines = subscribe("sub", &dir.sock()).unwrap().unwrap();
    let err = lines.next().unwrap().unwrap_err();
    assert!(
        err.to_string().contains("64 KiB"),
        "unexpected error: {err}"
    );
    assert!(lines.next().is_none());
    peer.join().unwrap();
}

#[test]
#[expect(
    clippy::disallowed_methods,
    reason = "verify non-blocking latency bound"
)]
fn stalled_client_does_not_block_clients_or_subscribers() {
    let (dir, srv, pub_, joined, _left) = bus(256, vec![line("init")], Vec::new());
    let sock = dir.sock();

    let mut sub_lines = subscribe("subscribe", &sock).unwrap().unwrap();
    let sub_id = joined.recv_timeout(HANG).unwrap();
    assert_eq!(sub_lines.next().unwrap().unwrap(), "init");

    let _silent = UnixStream::connect(&sock).unwrap();
    let mut partial = UnixStream::connect(&sock).unwrap();
    partial.write_all(b"half-sent without shutdown").unwrap();

    let started = Instant::now();
    assert_eq!(send_to_app("ping", &sock), Some(Reply::ok("ran ping")));
    pub_.publish(&[sub_id], &line("live-event"));
    assert_eq!(sub_lines.next().unwrap().unwrap(), "live-event");
    assert_eq!(send_to_app("second", &sock), Some(Reply::ok("ran second")));
    let elapsed = started.elapsed();

    assert!(
        elapsed < Duration::from_millis(200),
        "stalled client blocked concurrent traffic for {elapsed:?}"
    );
    assert!(srv.take_panics().is_empty());
    drop(sub_lines);
    srv.stop();
}

#[test]
#[expect(
    clippy::disallowed_methods,
    reason = "verify non-blocking latency bound"
)]
fn stalled_writer_and_receive_timeout_and_pending_cap() {
    let dir = Dir::new();
    let sock = dir.sock();
    let big_body = "z".repeat(256 << 10);
    let big_for_handler = big_body.clone();
    let mut cfg = ServerConfig::new(&sock);
    cfg.receive_timeout = Duration::from_millis(120);
    cfg.send_timeout = Duration::from_millis(200);
    let srv = Server::start(cfg, move |r: &str| {
        if r == "big" {
            Reply::ok(big_for_handler.clone())
        } else {
            Reply::ok(format!("ran {r}"))
        }
    })
    .unwrap();

    let mut slow_reader = UnixStream::connect(&sock).unwrap();
    slow_reader.write_all(b"big\n").unwrap();
    slow_reader.shutdown(Shutdown::Write).unwrap();

    let started = Instant::now();
    assert_eq!(send_to_app("fast", &sock), Some(Reply::ok("ran fast")));
    assert!(
        started.elapsed() < Duration::from_millis(200),
        "stalled writer blocked concurrent client for {:?}",
        started.elapsed()
    );
    drop(slow_reader);

    let mut stalled = UnixStream::connect(&sock).unwrap();
    stalled.write_all(b"unfinished").unwrap();
    let mut reply = String::new();
    stalled.read_to_string(&mut reply).unwrap();
    assert_eq!(reply, "error\nsocket receive timed out");

    let _flood: Vec<_> = (0..64)
        .map(|_| UnixStream::connect(&sock).unwrap())
        .collect();
    let sock_clone = sock.clone();
    assert_eq!(
        within(move || send_to_app("after-flood", &sock_clone)),
        Some(Reply::ok("ran after-flood"))
    );
    assert!(srv.take_panics().is_empty());
    srv.stop();
}
