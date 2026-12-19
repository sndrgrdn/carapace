#![cfg(all(test, target_os = "macos"))]
use gary_wm_macos::fs_watch::{
    FileIdentity, FsChanges, FsWatcher, Wait, WatchError, WatchThreadError, open_evtonly_identity,
};
use gary_wm_macos::process;
use gary_wm_macos::run_loop::{Mailbox, Mode, RunLoop, RunLoopError, Timer};
use gary_wm_macos::signals::{Signal, SignalWait, SignalWatcher};
use gary_wm_macos::time;
use std::cell::{Cell, RefCell};
use std::fs::{self, File};
use std::path::Path;
use std::rc::Rc;
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::Duration;

#[test]
fn run_loop_mailbox_and_timers_self_drop() {
    thread::spawn(|| {
        let rl = RunLoop::current().unwrap();
        let (s2, m, z) = (Duration::from_secs(2), Mode::Default, Duration::ZERO);
        let ms = Duration::from_millis;
        let (mb, tx) = rl.mailbox(m).unwrap();
        let log = Arc::new(Mutex::new(Vec::<u32>::new()));
        let (l1, l2, l3) = (Arc::clone(&log), Arc::clone(&log), Arc::clone(&log));
        let t2 = tx.clone();
        thread::spawn(move || {
            t2.post(move || l1.lock().unwrap().push(1)).unwrap();
            t2.post(|| panic!("boom")).unwrap();
            t2.post(move || l2.lock().unwrap().push(2)).unwrap();
        })
        .join()
        .unwrap();
        rl.run_for(s2, true);
        assert_eq!(*log.lock().unwrap(), [1, 2]);
        assert_eq!(mb.take_panics()[0].message, "boom");
        thread_local! { static MB: RefCell<Option<Mailbox>> = const { RefCell::new(None) }; }
        MB.with(|s| *s.borrow_mut() = Some(mb));
        tx.post(move || {
            l3.lock().unwrap().push(3);
            MB.with(|s| drop(s.borrow_mut().take()));
        })
        .unwrap();
        tx.post(|| panic!("discarded")).unwrap();
        rl.run_for(s2, true);
        assert!(*log.lock().unwrap() == [1, 2, 3] && tx.post(|| {}).is_err());

        let z_err = Timer::repeating(&rl, z, z, m, || {}).err();
        assert_eq!(z_err, Some(RunLoopError::CreateFailed));
        let (hits, rep) = (Rc::new(Cell::new(0u32)), Rc::new(Cell::new(0u32)));
        let t1 = Rc::new(RefCell::new(None::<Timer>));
        let t2 = Rc::new(RefCell::new(None::<Timer>));
        let (h1, o1) = (Rc::clone(&hits), Rc::clone(&t1));
        let (rh, r2) = (Rc::clone(&rep), Rc::clone(&t2));
        let one = Timer::once(&rl, ms(5), m, move || {
            h1.set(h1.get() + 1);
            drop(o1.borrow_mut().take());
        });
        *t1.borrow_mut() = Some(one.unwrap());
        let c = Timer::once(&rl, ms(5), m, || panic!("cancelled")).unwrap();
        c.cancel();
        assert!(!c.is_valid());
        let many = Timer::repeating(&rl, ms(5), ms(1), m, move || {
            rh.set(rh.get() + 1);
            if rh.get() >= 2 {
                drop(r2.borrow_mut().take());
            }
        });
        *t2.borrow_mut() = Some(many.unwrap());
        let pan = Timer::once_tolerant(&rl, ms(5), ms(1), m, || panic!("t")).unwrap();
        for _ in 0..25 {
            if hits.get() == 1 && rep.get() >= 2 && !pan.is_valid() {
                break;
            }
            rl.run_for(ms(20), true);
        }
        assert_eq!((hits.get(), rep.get(), pan.take_panics().len()), (1, 2, 1));
    })
    .join()
    .unwrap();
}

#[test]
fn process_watch_pipe_signals_and_fs_watch() {
    let pid = process::own_pid().unwrap();
    let (s1, s2) = (Duration::from_secs(1), Duration::from_secs(2));
    let ms10 = Duration::from_millis(10);
    assert!(process::is_alive(pid) && process::name(pid).is_some());
    assert!(process::all_pids().unwrap().contains(&pid));
    assert!(process::is_discarded(&File::open("/dev/null").unwrap()));
    assert!(
        thread::spawn(process::set_current_thread_user_interactive)
            .join()
            .unwrap()
    );
    assert!(
        thread::spawn(process::set_current_thread_utility)
            .join()
            .unwrap()
    );
    let (reader, writer) = std::io::pipe().unwrap();
    let (tx, rx) = mpsc::channel();
    process::watch_pipe_closed(&writer, move || {
        let _ignored = tx.send(());
    });
    drop(reader);
    rx.recv_timeout(Duration::from_secs(5)).unwrap();

    let sw1 = SignalWatcher::new(&[Signal::User1]).unwrap();
    let sw2 = SignalWatcher::new(&[Signal::User1]).unwrap();
    assert_eq!(sw1.wait(Some(ms10)).unwrap(), SignalWait::TimedOut);
    sw1.wake().unwrap();
    assert_eq!(sw1.wait(Some(s1)).unwrap(), SignalWait::Woken(vec![]));
    let st = std::process::Command::new("/bin/kill")
        .args(["-USR1", &pid.get().to_string()])
        .status();
    assert!(st.unwrap().success());
    let got = sw1.wait(Some(s2)).unwrap();
    assert_eq!(got, SignalWait::Signals(vec![Signal::User1]));
    drop((sw1, sw2));

    let dir = std::env::temp_dir().join(format!("gary-wm-macos-fs-{}", std::process::id()));
    let _ignored = fs::create_dir_all(&dir);
    let (file, staged) = (dir.join("config"), dir.join("config.new"));
    fs::write(&file, "a").unwrap();
    assert!(!process::is_discarded(&File::open(&file).unwrap()));
    let w = FsWatcher::new().unwrap();
    let bad = w.watch(Path::new("bad\0path"));
    assert!(matches!(bad, Err(WatchError::InvalidPath)));
    let miss = w.watch(&dir.join("missing"));
    assert!(matches!(miss, Err(WatchError::Io(_))));
    let watch = w.watch(&file).unwrap();
    let id = FileIdentity::of(&file).unwrap();
    assert_eq!(open_evtonly_identity(&file), Some(id));
    assert_eq!(open_evtonly_identity(&dir.join("missing")), None);
    assert_eq!((watch.identity, w.watches()), (id, vec![watch.token]));
    fs::write(&file, "b").unwrap();
    let Wait::Events(evs) = w.wait(Some(s2)).unwrap() else {
        panic!("write")
    };
    assert!(
        evs.iter()
            .any(|e| e.token == watch.token && e.changes.contains(FsChanges::WRITE))
    );
    fs::write(&staged, "c").unwrap();
    fs::rename(&staged, &file).unwrap();
    let Wait::Events(evs) = w.wait(Some(s2)).unwrap() else {
        panic!("detach")
    };
    assert!(
        evs.iter()
            .any(|e| e.token == watch.token && e.changes.detaches())
    );
    assert_ne!(FileIdentity::of(&file).unwrap(), watch.identity);
    w.unwatch(watch.token);
    assert_eq!(w.wait(Some(ms10)).unwrap(), Wait::TimedOut);
    w.wake().unwrap();
    assert_eq!(w.wait(Some(s1)).unwrap(), Wait::Woken(vec![]));
    let w2 = w.watch(&file).unwrap();
    let (ftx, frx) = mpsc::channel();
    let th = w
        .spawn(move |e| {
            let _ignored = ftx.send(e);
            panic!("watch boom");
        })
        .unwrap();
    fs::write(&file, "d").unwrap();
    let batch = frx.recv_timeout(s2).unwrap();
    assert!(batch.iter().any(|e| e.token == w2.token));
    let stop = th.stop();
    assert!(matches!(stop, Err(WatchThreadError::Panicked(p)) if p.message == "watch boom"));
    assert!(matches!(w.watch(&file), Err(WatchError::Closed)));
    let _ignored = fs::remove_dir_all(&dir);

    let t1 = time::uptime_nanos();
    let t2 = time::uptime_nanos();
    assert!(t1 > 0 && t2 >= t1);
    let stamp = time::local_time_stamp();
    assert_eq!(stamp.len(), 12);
    assert_eq!(&stamp[2..3], ":");
    assert_eq!(&stamp[5..6], ":");
    assert_eq!(&stamp[8..9], ".");
}
