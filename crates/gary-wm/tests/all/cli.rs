use super::support;

use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use gary_wm::cli::{
    Bundle, Environment, ExitStatus, Host, Paths, USAGE, help_text, skill_guide, version_text,
};
use gary_wm_socket::{Answer, Handler, Line, Reply, Server, ServerConfig, SubscriberId};
use support::Scratch;

const LIMIT: Duration = Duration::from_secs(20);

#[derive(Default)]
struct FakeHost {
    out: String,
    err: String,
    close_stdout: bool,
    launches: Vec<bool>,
}
impl FakeHost {
    fn run(&mut self, args: &[&str], env: Environment) -> ExitStatus {
        gary_wm::cli::run(args.iter().map(|a| (*a).to_owned()).collect(), env, self)
    }
}
impl Host for FakeHost {
    fn stdout(&mut self, t: &str) -> bool {
        self.out.push_str(t);
        !self.close_stdout
    }
    fn stderr(&mut self, t: &str) {
        self.err.push_str(t);
    }
    fn watch_stdout_closed(&mut self, f: Box<dyn FnOnce() + Send>) {
        if self.close_stdout {
            f();
        }
    }
    fn launch(&mut self, p: &Paths) -> ExitStatus {
        self.launches.push(p.config.exists());
        ExitStatus::Success
    }
}

struct Bus(Vec<Line>, Sender<SubscriberId>, Sender<SubscriberId>);
impl Handler for Bus {
    fn handle(&mut self, r: &str) -> Reply {
        Reply::error(format!("not a subscription: {r}"))
    }
    fn answer(&mut self, r: &str, s: SubscriberId) -> Answer {
        assert!(r.starts_with("subscribe"), "{r}");
        let _ok = self.1.send(s);
        Answer::Subscribe(self.0.clone())
    }
    fn left(&mut self, s: SubscriberId) {
        let _ok = self.2.send(s);
    }
}

#[test]
fn commands_local_and_launch() {
    let s = Scratch::new();
    let (env, sock) = (s.env(), s.socket());
    let run = |args: &[&str]| {
        let mut h = FakeHost::default();
        let st = h.run(args, env.clone());
        (st, h)
    };
    let (st, h) = run(&["list-workspaces"]);
    assert_eq!(st, ExitStatus::Failure);
    assert_eq!(
        h.err,
        format!("gary-wm: app is not running ({})\n", sock.display())
    );
    for (args, want) in [
        (&["help"][..], help_text(&sock)),
        (&["--help"][..], help_text(&sock)),
        (&["-h"][..], help_text(&sock)),
        (&["version"][..], version_text(&Bundle::default())),
        (&["skill"][..], format!("{}\n", skill_guide())),
    ] {
        let (st, h) = run(args);
        assert_eq!((st, h.out), (ExitStatus::Success, want));
    }
    let (st, h) = run(&[]);
    assert_eq!(
        (st, h.err.as_str(), sock.exists()),
        (ExitStatus::Usage, USAGE, false)
    );
    let (st, h) = run(&["app"]);
    assert_eq!((st, h.launches), (ExitStatus::Success, vec![true]));

    let reqs = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&reqs);
    let _srv = Server::start(ServerConfig::new(&sock), move |line: &str| {
        seen.lock().unwrap().push(line.to_owned());
        if line.starts_with("workspace") {
            Reply::error("boom")
        } else {
            Reply::ok("1\n2")
        }
    })
    .unwrap();
    let (st, ok) = run(&["list-workspaces", "--all"]);
    assert_eq!(
        (st, ok.out.as_str(), ok.err.as_str()),
        (ExitStatus::Success, "1\n2\n", "")
    );
    assert_eq!(*reqs.lock().unwrap(), ["list-workspaces --all"]);
    let (st, err) = run(&["workspace", "9"]);
    assert_eq!(
        (st, err.out.as_str(), err.err.as_str()),
        (ExitStatus::Failure, "", "boom\n")
    );
    let (st, dup) = run(&["app"]);
    assert_eq!(st, ExitStatus::Failure);
    assert!(dup.err.starts_with("gary-wm: already running") && dup.launches.is_empty());
}

#[test]
fn subscribe_streams_and_stops_on_closed_stdout() {
    let s = Scratch::new();
    let ((jtx, joined), (ltx, _)) = (mpsc::channel(), mpsc::channel());
    let init = Line::new(r#"{"_event":"display-changed","_initial":"true"}"#).unwrap();
    let srv = Server::start(ServerConfig::new(s.socket()), Bus(vec![init], jtx, ltx)).unwrap();
    let (tx, rx) = mpsc::channel();
    let env = s.env();
    thread::spawn(move || {
        let mut h = FakeHost::default();
        drop(tx.send((h.run(&["subscribe", "display-changed"], env), h.out)));
    });
    let sub = joined.recv_timeout(LIMIT).unwrap();
    let next = Line::new(r#"{"_event":"display-changed","displays":"2"}"#).unwrap();
    srv.publisher().publish(&[sub], &next);
    srv.stop();
    let want = "{\"_event\":\"display-changed\",\"_initial\":\"true\"}\n{\"_event\":\"display-changed\",\"displays\":\"2\"}\n";
    assert_eq!(
        rx.recv_timeout(LIMIT).unwrap(),
        (ExitStatus::Success, want.to_owned())
    );

    let s2 = Scratch::new();
    let ((jtx, joined), (ltx, left)) = (mpsc::channel(), mpsc::channel());
    let _srv = Server::start(ServerConfig::new(s2.socket()), Bus(vec![], jtx, ltx)).unwrap();
    let (tx, rx) = mpsc::channel();
    let env = s2.env();
    thread::spawn(move || {
        let mut h = FakeHost {
            close_stdout: true,
            ..FakeHost::default()
        };
        drop(tx.send((h.run(&["subscribe"], env), h.out)));
    });
    let _ = (
        joined.recv_timeout(LIMIT).unwrap(),
        left.recv_timeout(LIMIT).unwrap(),
    );
    assert_eq!(
        rx.recv_timeout(LIMIT).unwrap(),
        (ExitStatus::Success, String::new())
    );
}
