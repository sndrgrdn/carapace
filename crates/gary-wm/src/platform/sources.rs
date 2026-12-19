use std::cell::RefCell;
use std::collections::BTreeMap;
use std::os::unix::fs::{FileTypeExt as _, MetadataExt as _};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::Duration;
use std::{fs, io, thread};

use gary_wm_config::Config;
use gary_wm_config::gary::{INSETS_FILE, PALETTE_FILE, THEME_FILE};
use gary_wm_config::watcher::{
    ConfigWatcher, Effect as WatchEffect, FileIdentity, Namespace, NodeInfo, NodeKind,
    TimerId as WatchTimerId, WatchId, WatcherEvent,
};
use gary_wm_core::effect::{Level, LinkCommand};
use gary_wm_core::event::{Event, SkyEvent, SkyKind};
use gary_wm_core::power::PowerEvent as CorePowerEvent;
use gary_wm_core::time::Instant;
use gary_wm_core::timer::{TimerCommand, TimerId, TimerKind};
use gary_wm_macos::MainThread;
use gary_wm_macos::appkit::display_link::DisplayLink;
use gary_wm_macos::appkit::displays::DisplayReconfigObserver;
use gary_wm_macos::appkit::power::{PowerEvent as MacPowerEvent, PowerObserver};
use gary_wm_macos::appkit::workspace::{NotificationObserver, WorkspaceNotification};
use gary_wm_macos::display::CgError;
use gary_wm_macos::fs_watch::{self, FsWatcher, WatchThread, WatchToken};
use gary_wm_macos::run_loop::{Mode, RunLoop, Timer};
use gary_wm_macos::spi::{
    CallbackFailure, Event as SpiEvent, EventKind, EventSink, EventSubscription, SubscribeError,
};
use gary_wm_types::Pid;

use super::{Seam, bounded, uptime};

macro_rules! sky_map {
    ($($v:ident),* $(,)?) => {
        const fn sky_kind(k: EventKind) -> SkyKind { match k { $(EventKind::$v => SkyKind::$v,)* } }
    };
}
sky_map!(
    WindowUpdate,
    WindowTitle,
    WindowClose,
    WindowMove,
    WindowResize,
    WindowReorder,
    WindowLevel,
    WindowUnhide,
    WindowHide,
    WindowCreate,
    WindowDestroy,
    SpaceCreated,
    SpaceDestroyed,
    SpaceChange,
    FrontApp,
);

struct Sink(Seam);
impl EventSink for Sink {
    fn event(&mut self, e: SpiEvent) {
        self.0.deliver(Event::WindowServer(SkyEvent {
            kind: sky_kind(e.kind),
            window: e.window,
            pid: e.pid,
            space: e.space,
        }));
    }
    fn callback_failed(&mut self, f: CallbackFailure) {
        self.0.log(Level::Warning, f.to_string());
    }
    fn notifications_dropped(&mut self, n: usize, first: EventKind) {
        self.0.log(
            Level::Warning,
            format!("events: dropped {n} WindowServer notifications, the first {first:?}"),
        );
        self.0.deliver(Event::NotificationsDropped {
            dropped: u64::try_from(n).unwrap_or(u64::MAX),
        });
    }
}

pub fn start_skylight(mtm: MainThread, seam: Seam) -> Result<EventSubscription, SubscribeError> {
    EventSubscription::start(mtm, Sink(seam))
}

pub fn start_workspace(mtm: MainThread, seam: &Seam) -> Vec<NotificationObserver> {
    use WorkspaceNotification as N;
    let app = |f: fn(Pid) -> Event| move |p: Option<Pid>| p.map(f);
    macro_rules! obs {
        ($kind:expr, $f:expr) => {{
            let s = seam.clone();
            NotificationObserver::observe(mtm, $kind, move |p| {
                if let Some(e) = ($f)(p) {
                    s.deliver(e);
                }
            })
        }};
    }
    vec![
        obs!(N::AppActivated, app(Event::AppActivated)),
        obs!(N::AppHidden, app(Event::AppHidden)),
        obs!(N::AppUnhidden, app(Event::AppUnhidden)),
        obs!(N::AppLaunched, app(Event::AppLaunched)),
        obs!(N::AppTerminated, app(Event::AppTerminated)),
        obs!(N::ActiveSpaceChanged, |_| Some(Event::ActiveSpaceChanged)),
        obs!(N::ScreenParametersChanged, |_| Some(
            Event::ScreenParametersChanged
        )),
    ]
}

pub const fn map_power_event(ev: MacPowerEvent) -> CorePowerEvent {
    match ev {
        MacPowerEvent::WillSleep => CorePowerEvent::WillSleep,
        MacPowerEvent::DidWake => CorePowerEvent::DidWake,
        MacPowerEvent::ScreensDidSleep => CorePowerEvent::ScreensDidSleep,
        MacPowerEvent::ScreensDidWake => CorePowerEvent::ScreensDidWake,
        MacPowerEvent::SessionResigned => CorePowerEvent::SessionResigned,
        MacPowerEvent::SessionBecameActive => CorePowerEvent::SessionBecameActive,
        MacPowerEvent::ScreenLocked => CorePowerEvent::ScreenLocked,
        MacPowerEvent::ScreenUnlocked => CorePowerEvent::ScreenUnlocked,
    }
}

pub fn start_power(mtm: MainThread, seam: Seam) -> PowerObserver {
    PowerObserver::new(mtm, move |ev| {
        seam.deliver(Event::Power(map_power_event(ev)));
    })
}

pub fn start_display_reconfig(seam: Seam) -> Result<DisplayReconfigObserver, CgError> {
    DisplayReconfigObserver::new(move |_ev| {
        seam.deliver(Event::ScreenParametersChanged);
    })
}

pub struct DisplayLinkSource(DisplayLink);

impl DisplayLinkSource {
    pub fn new(mtm: MainThread, seam: Seam) -> Self {
        Self(DisplayLink::new(mtm, move |timestamp_nanos, duration| {
            seam.deliver(Event::DisplayFrame {
                timestamp: Instant::from_nanos(timestamp_nanos),
                duration,
            });
        }))
    }

    pub fn execute(&self, command: LinkCommand) {
        match command {
            LinkCommand::Start => self.0.start(),
            LinkCommand::Stop => self.0.stop(),
            LinkCommand::Drop => self.0.invalidate(),
        }
    }
}

type Armed = BTreeMap<TimerId, (u64, Instant, Timer)>;
fn drain_due(armed: &mut Armed, upto: Instant, seam: &Seam) {
    let due: Vec<TimerId> = armed
        .iter()
        .filter(|(_, (_, d, _))| *d <= upto)
        .map(|(&id, _)| id)
        .collect();
    for id in due {
        if armed.remove(&id).is_some() {
            seam.deliver(Event::Timer(id));
        }
    }
}

pub struct Timers(RunLoop, Seam, Rc<RefCell<(Armed, u64)>>);
impl Timers {
    pub fn new(rl: RunLoop, seam: Seam) -> Self {
        Self(rl, seam, Rc::new(RefCell::new((BTreeMap::new(), 0))))
    }
    pub fn execute(&mut self, cmd: TimerCommand) {
        match cmd {
            TimerCommand::Cancel(id) => {
                self.2.borrow_mut().0.remove(&id);
            }
            TimerCommand::Arm { id, after } => {
                let now = uptime();
                let mut h = self.2.borrow_mut();
                h.0.remove(&id);
                if after.is_zero() {
                    drain_due(&mut h.0, now, &self.1);
                    drop(h);
                    return self.1.deliver(Event::Timer(id));
                }
                let seq = h.1;
                h.1 = seq.wrapping_add(1);
                let (weak, seam) = (Rc::downgrade(&self.2), self.1.clone());
                let cb = move || {
                    if let Some(rc) = weak.upgrade() {
                        let mut h = rc.borrow_mut();
                        if let Some(&(s, d, _)) = h.0.get(&id)
                            && s == seq
                        {
                            drain_due(&mut h.0, d, &seam);
                        }
                    }
                };
                let tol = match id.kind {
                    TimerKind::StatusRefresh => Duration::from_millis(200),
                    TimerKind::TilerScan => Duration::from_secs(1),
                    _ => Duration::ZERO,
                };
                match Timer::once_tolerant(&self.0, after, tol, Mode::Common, cb) {
                    Ok(t) => {
                        h.0.insert(id, (seq, now.saturating_add(after), t));
                    }
                    Err(_) => {
                        drop(h);
                        self.1.deliver(Event::Timer(id));
                    }
                }
            }
        }
    }
    pub fn stop(&mut self) {
        self.2.borrow_mut().0.clear();
    }
}

struct StdNs;
fn fid(m: &fs::Metadata) -> FileIdentity {
    FileIdentity {
        device: m.dev(),
        inode: m.ino(),
    }
}
fn is_fifo(p: &str) -> bool {
    fs::metadata(p).is_ok_and(|m| m.file_type().is_fifo())
}

impl Namespace for StdNs {
    fn lstat(&self, path: &str) -> Option<NodeInfo> {
        let m = fs::symlink_metadata(path).ok()?;
        let ft = m.file_type();
        let kind = if ft.is_dir() {
            NodeKind::Directory
        } else if ft.is_symlink() {
            NodeKind::Symlink
        } else {
            NodeKind::Other
        };
        Some(NodeInfo {
            identity: fid(&m),
            kind,
        })
    }
    fn stat(&self, path: &str) -> Option<FileIdentity> {
        fs::metadata(path).ok().map(|m| fid(&m))
    }
    fn read_link(&self, path: &str) -> Option<String> {
        fs::read_link(path)
            .ok()
            .and_then(|t| t.to_str().map(str::to_owned))
    }
    fn observation(&self, path: &str) -> Option<FileIdentity> {
        fs_watch::open_evtonly_identity(Path::new(path)).map(|id| FileIdentity {
            device: id.device,
            inode: id.inode,
        })
    }
}

struct WatchDeadline {
    at: Instant,
    timer: WatchTimerId,
}

struct WatchSlot {
    watcher: ConfigWatcher,
    watches: BTreeMap<WatchId, WatchToken>,
    deadline: Option<WatchDeadline>,
}

impl WatchSlot {
    fn start(path: &Path, fs: &FsWatcher) -> (Self, bool) {
        let (watcher, init) = ConfigWatcher::start(&*path.to_string_lossy(), &StdNs);
        let mut slot = Self {
            watcher,
            watches: BTreeMap::new(),
            deadline: None,
        };
        let reloaded = slot.apply(fs, init);
        (slot, reloaded)
    }

    fn step(&mut self, fs: &FsWatcher, ev: WatcherEvent) -> bool {
        let eff = self.watcher.step(ev, &StdNs);
        self.apply(fs, eff)
    }

    fn stop(&mut self, fs: &FsWatcher) {
        let _ = self.step(fs, WatcherEvent::Stop);
        for t in std::mem::take(&mut self.watches).into_values() {
            fs.unwatch(t);
        }
    }

    fn watch_id_for(&self, token: WatchToken) -> Option<WatchId> {
        self.watches
            .iter()
            .find(|(_, x)| **x == token)
            .map(|(id, _)| *id)
    }

    fn apply(&mut self, fs: &FsWatcher, mut effects: Vec<WatchEffect>) -> bool {
        let mut reloaded = false;
        while !effects.is_empty() {
            let (mut next, now) = (Vec::new(), uptime());
            for effect in effects {
                match effect {
                    WatchEffect::Watch(w) => {
                        let got = (!is_fifo(&w.path))
                            .then(|| fs.watch(Path::new(&w.path)).ok())
                            .flatten();
                        match got {
                            Some(o)
                                if (o.identity.device, o.identity.inode)
                                    == (w.identity.device, w.identity.inode) =>
                            {
                                self.watches.insert(w.id, o.token);
                            }
                            other => {
                                if let Some(o) = other {
                                    fs.unwatch(o.token);
                                }
                                next.extend(
                                    self.watcher
                                        .step(WatcherEvent::ObservationFailed(w.id), &StdNs),
                                );
                            }
                        }
                    }
                    WatchEffect::Unwatch(id) => {
                        if let Some(t) = self.watches.remove(&id) {
                            fs.unwatch(t);
                        }
                    }
                    WatchEffect::ArmTimer(timer, after) => {
                        let ns = u64::try_from(after.as_nanos()).unwrap_or(u64::MAX);
                        self.deadline = Some(WatchDeadline {
                            at: Instant::from_nanos(now.as_nanos().saturating_add(ns)),
                            timer,
                        });
                    }
                    WatchEffect::CancelTimer => self.deadline = None,
                    WatchEffect::Reload => reloaded = true,
                }
            }
            effects = next;
        }
        reloaded
    }
}

enum SiblingState {
    Absent,
    Watching(WatchSlot),
}

struct SiblingWatch {
    path: PathBuf,
    state: SiblingState,
}

struct MultiWatchState {
    primary: WatchSlot,
    siblings: Vec<SiblingWatch>,
}

impl MultiWatchState {
    fn start(cfg: &Path, fs: &FsWatcher) -> (Self, bool) {
        let (primary, mut reloaded) = WatchSlot::start(cfg, fs);
        let mut siblings = Vec::new();
        if let Some(dir) = cfg.parent() {
            for name in [PALETTE_FILE, THEME_FILE, INSETS_FILE] {
                let path = dir.join(name);
                if path == cfg {
                    continue;
                }
                let state = if StdNs.stat(&path.to_string_lossy()).is_some() {
                    let (slot, hit) = WatchSlot::start(&path, fs);
                    reloaded |= hit;
                    SiblingState::Watching(slot)
                } else {
                    SiblingState::Absent
                };
                siblings.push(SiblingWatch { path, state });
            }
        }
        (Self { primary, siblings }, reloaded)
    }

    fn earliest_deadline(&self) -> Option<Instant> {
        let mut earliest = self.primary.deadline.as_ref().map(|d| d.at);
        for sib in &self.siblings {
            if let SiblingState::Watching(slot) = &sib.state
                && let Some(d) = &slot.deadline
            {
                earliest = Some(earliest.map_or(d.at, |cur| cur.min(d.at)));
            }
        }
        earliest
    }

    fn handle_tokens(&mut self, fs: &FsWatcher, tokens: Vec<WatchToken>) -> bool {
        let mut reloaded = false;
        for token in tokens {
            if let Some(id) = self.primary.watch_id_for(token) {
                reloaded |= self.primary.step(fs, WatcherEvent::NodeChanged(id));
            }
            for sib in &mut self.siblings {
                if let SiblingState::Watching(slot) = &mut sib.state
                    && let Some(id) = slot.watch_id_for(token)
                {
                    reloaded |= slot.step(fs, WatcherEvent::NodeChanged(id));
                }
            }
        }
        for sib in &mut self.siblings {
            if matches!(sib.state, SiblingState::Absent)
                && StdNs.stat(&sib.path.to_string_lossy()).is_some()
            {
                let (slot, _) = WatchSlot::start(&sib.path, fs);
                sib.state = SiblingState::Watching(slot);
                reloaded = true;
            }
        }
        reloaded
    }

    fn fire_due_timers(&mut self, fs: &FsWatcher, now: Instant) -> bool {
        let mut reloaded = false;
        if let Some(d) = &self.primary.deadline
            && now >= d.at
        {
            let timer = d.timer;
            self.primary.deadline = None;
            reloaded |= self.primary.step(fs, WatcherEvent::TimerFired(timer));
        }
        for sib in &mut self.siblings {
            let mut drop_watch = false;
            if let SiblingState::Watching(slot) = &mut sib.state
                && let Some(d) = &slot.deadline
                && now >= d.at
            {
                let timer = d.timer;
                slot.deadline = None;
                let hit = slot.step(fs, WatcherEvent::TimerFired(timer));
                if hit {
                    reloaded = true;
                    if StdNs.stat(&sib.path.to_string_lossy()).is_none() {
                        slot.stop(fs);
                        drop_watch = true;
                    }
                }
            }
            if drop_watch {
                sib.state = SiblingState::Absent;
            }
        }
        reloaded
    }

    fn stop(&mut self, fs: &FsWatcher) {
        self.primary.stop(fs);
        for sib in &mut self.siblings {
            if let SiblingState::Watching(slot) = &mut sib.state {
                slot.stop(fs);
            }
            sib.state = SiblingState::Absent;
        }
    }
}

pub struct ConfigWatchSource {
    tx: Sender<Option<Vec<WatchToken>>>,
    kqueue: Option<WatchThread>,
    thread: Option<thread::JoinHandle<()>>,
}

impl ConfigWatchSource {
    pub fn start(path: &Path, seam: Seam) -> io::Result<Self> {
        let fs = FsWatcher::new()?;
        let (tx, rx) = mpsc::channel();
        let fwd = tx.clone();
        let kqueue = fs.spawn(move |evs| {
            drop(fwd.send(Some(evs.into_iter().map(|e| e.token).collect())));
        })?;
        let cfg = path.to_path_buf();
        let (st, reloaded) = MultiWatchState::start(&cfg, &fs);
        if reloaded {
            seam.deliver(Event::ConfigChanged(Box::new(Config::load(&cfg))));
        }
        let thread = thread::Builder::new()
            .name("gary-wm.config-watcher".into())
            .spawn(move || run_watch(&fs, st, &seam, &cfg, &rx))?;
        Ok(Self {
            tx,
            kqueue: Some(kqueue),
            thread: Some(thread),
        })
    }

    pub fn stop(&mut self, within: Duration) -> bool {
        drop(self.tx.send(None));
        let (thread, kqueue) = (self.thread.take(), self.kqueue.take());
        if thread.is_none() && kqueue.is_none() {
            return true;
        }
        bounded("gary-wm.config-watcher-stop", within, move || {
            if let Some(t) = thread {
                drop(t.join());
            }
            if let Some(k) = kqueue {
                drop(k.stop());
            }
        })
    }
}

impl Drop for ConfigWatchSource {
    fn drop(&mut self) {
        let _ = self.stop(Duration::from_secs(1));
    }
}

fn run_watch(
    fs: &FsWatcher,
    mut st: MultiWatchState,
    seam: &Seam,
    cfg: &Path,
    rx: &Receiver<Option<Vec<WatchToken>>>,
) {
    loop {
        let msg = match st.earliest_deadline() {
            Some(at) => {
                let wait = Duration::from_nanos(at.as_nanos().saturating_sub(uptime().as_nanos()));
                match rx.recv_timeout(wait) {
                    Ok(m) => Some(m),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => Some(None),
                }
            }
            None => Some(rx.recv().ok().flatten()),
        };
        let mut reloaded = false;
        match msg {
            Some(Some(toks)) => reloaded |= st.handle_tokens(fs, toks),
            Some(None) => {
                st.stop(fs);
                return;
            }
            None => {}
        }
        reloaded |= st.fire_due_timers(fs, uptime());
        if reloaded {
            seam.deliver(Event::ConfigChanged(Box::new(Config::load(cfg))));
        }
    }
}
