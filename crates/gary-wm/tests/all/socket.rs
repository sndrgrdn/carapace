use super::support;

use std::collections::BTreeMap;
use std::sync::{Mutex, mpsc};
use std::thread;
use std::time::Duration;

use gary_wm::socket::{Desk, MAX_SUBSCRIBERS, SocketBridge, Subscribers, too_many_subscribers};
use gary_wm_commands::{EventName, Subscribed};
use gary_wm_core::effect::{self, Stream};
use gary_wm_core::event::{CommandId, Event};
use gary_wm_core::notice::Notice;
use gary_wm_core::timer::Tokens;
use gary_wm_socket::protocol::NO_REPLY;
use gary_wm_socket::{Reply, ServerConfig, SubscriberId, send_to_app};
use support::Scratch;

const LIMIT: Duration = Duration::from_secs(10);

#[test]
fn desk_and_subscribers() {
    let mut desk = Desk::NotYet;
    assert_eq!(desk.hand("list".into(), 1), (Some(1), false));
    desk.open();
    assert_eq!(desk.hand("workspace 2".into(), 7), (None, true));
    let mut toks = Tokens::new();
    let (id, other) = (CommandId(toks.issue()), CommandId(toks.issue()));
    assert_eq!(desk.take(id), Some("workspace 2".into()));
    assert_eq!(
        (desk.answer(other), desk.answer(id), desk.close()),
        (None, Some(7), None)
    );
    assert_eq!(desk.hand("list".into(), 2), (Some(2), false));

    let mut subs = Subscribers::default();
    for n in 0..MAX_SUBSCRIBERS {
        assert!(subs.join(SubscriberId::new(n as u64), Subscribed::All));
    }
    assert_eq!(subs.len(), MAX_SUBSCRIBERS);
    assert!(!subs.join(SubscriberId::new(999), Subscribed::All));
    assert!(too_many_subscribers().contains("64"));
    subs.leave(SubscriberId::new(0));
    assert_eq!(
        subs.covering(EventName::DisplayChanged).len(),
        MAX_SUBSCRIBERS - 1
    );
    subs.clear();
    assert!(subs.is_empty());
}

#[test]
#[expect(
    clippy::disallowed_methods,
    reason = "bounded pause while server writes notice"
)]
fn bridge_request_close_and_stream() {
    let s = Scratch::new();
    let (tx, woken) = mpsc::channel();
    let tx = Mutex::new(tx);
    let mut b = SocketBridge::start(ServerConfig::new(s.socket()), move || {
        let _ok = tx.lock().unwrap().send(());
    })
    .unwrap();
    b.open();
    let next = |b: &mut SocketBridge| match b.next_command(&mut Tokens::new()) {
        Some(Event::Command { id, line, .. }) => (id, line),
        _ => panic!("no command"),
    };

    let sock = s.socket();
    let c1 = thread::spawn(move || send_to_app("workspace 2", &sock));
    woken.recv_timeout(LIMIT).unwrap();
    let (id, line) = next(&mut b);
    assert_eq!(line, "workspace 2");
    b.reply(id, effect::Reply::Ok("done".into()));
    assert_eq!(c1.join().unwrap(), Some(Reply::ok("done")));
    assert!(b.is_idle());

    let sock = s.socket();
    let sub = thread::spawn(move || gary_wm_socket::subscribe("subscribe display-changed", &sock));
    woken.recv_timeout(LIMIT).unwrap();
    let (id, _) = next(&mut b);
    b.reply(
        id,
        effect::Reply::Stream(Stream {
            events: Subscribed::All,
            initial: vec![],
        }),
    );
    let lines = sub.join().unwrap().unwrap().unwrap();
    let reader = thread::spawn(move || lines.flatten().collect::<Vec<String>>());
    assert_eq!(b.subscribers().len(), 1);
    b.publish(&Notice::from_variables(
        EventName::DisplayChanged,
        &BTreeMap::new(),
    ));
    thread::sleep(Duration::from_millis(50));

    let sock = s.socket();
    let c2 = thread::spawn(move || send_to_app("unknown", &sock));
    woken.recv_timeout(LIMIT).unwrap();
    let _ = next(&mut b);
    b.close();
    assert!(matches!(c2.join().unwrap(), Some(Reply::Error(t)) if t == NO_REPLY));
    b.stop();
    assert!(b.subscribers().is_empty() && !s.socket().exists());
    assert!(
        reader
            .join()
            .unwrap()
            .iter()
            .any(|l| l.contains("\"display-changed\""))
    );
}
