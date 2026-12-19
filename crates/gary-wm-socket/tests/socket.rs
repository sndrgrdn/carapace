#![cfg(test)]

use gary_wm_socket::{
    Answer, Handler, Limit, Line, Publisher, Reply, Server, ServerConfig, ServerError,
    SubscriberId, app_is_running, send_to_app, subscribe,
};
use std::fs::{self, DirBuilder};
use std::os::unix::fs::DirBuilderExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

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
