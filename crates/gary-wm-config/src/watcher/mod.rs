#[cfg(any(test, feature = "testing"))]
pub mod fake;

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use crate::InvariantViolation;

pub const MAX_SYMLINKS: usize = 32;
pub const DEBOUNCE: Duration = Duration::from_millis(100);
pub const RETRY: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FileIdentity {
    pub device: u64,
    pub inode: u64,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NodeKind {
    Directory,
    Symlink,
    Other,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct NodeInfo {
    pub identity: FileIdentity,
    pub kind: NodeKind,
}
pub trait Namespace {
    fn lstat(&self, path: &str) -> Option<NodeInfo>;
    fn stat(&self, path: &str) -> Option<FileIdentity>;
    fn read_link(&self, path: &str) -> Option<String>;
    fn observation(&self, path: &str) -> Option<FileIdentity>;
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ConfigPath {
    pub entries: BTreeMap<String, FileIdentity>,
    pub directories: BTreeMap<String, FileIdentity>,
    pub file: Option<FileIdentity>,
}
impl ConfigPath {
    pub fn resolve(path: &str, fs: &impl Namespace) -> Self {
        let (mut entries, mut directories) = (BTreeMap::new(), BTreeMap::new());
        if let Some(root) = fs.stat("/") {
            entries.insert("/".into(), root);
            directories.insert("/".into(), root);
        }
        let mut rem: Vec<String> = components(path).rev().map(str::to_owned).collect();
        let (mut dir, mut links) = ("/".to_owned(), 0);
        while let Some(c) = rem.pop() {
            match c.as_str() {
                "." => continue,
                ".." => {
                    dir = parent_path(&dir);
                    continue;
                }
                _ => {}
            }
            let name = join_path(&dir, &c);
            let Some(info) = fs.lstat(&name) else { break };
            entries.insert(name.clone(), info.identity);
            match info.kind {
                NodeKind::Symlink => {
                    links += 1;
                    let t = (links <= MAX_SYMLINKS)
                        .then(|| fs.read_link(&name))
                        .flatten();
                    let Some(t) = t else { break };
                    if t.starts_with('/') {
                        dir = "/".into();
                    }
                    rem.extend(components(&t).rev().map(str::to_owned));
                }
                NodeKind::Directory => {
                    directories.insert(name.clone(), info.identity);
                    dir = name;
                }
                NodeKind::Other => break,
            }
        }
        Self {
            entries,
            directories,
            file: fs.stat(path),
        }
    }
}

pub(crate) fn components(path: &str) -> impl DoubleEndedIterator<Item = &str> {
    path.split('/').filter(|c| !c.is_empty())
}
pub(crate) fn parent_path(path: &str) -> String {
    match path.rfind('/') {
        Some(0) | None => "/".into(),
        Some(i) => path[..i].into(),
    }
}
pub(crate) fn join_path(dir: &str, name: &str) -> String {
    format!("{}/{name}", dir.trim_end_matches('/'))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct WatchId(pub u64);
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TimerId(pub u64);
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WatchTarget {
    Directory,
    File,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Watch {
    pub id: WatchId,
    pub path: String,
    pub identity: FileIdentity,
    pub target: WatchTarget,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    Watch(Watch),
    Unwatch(WatchId),
    ArmTimer(TimerId, Duration),
    CancelTimer,
    Reload,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WatcherEvent {
    NodeChanged(WatchId),
    TimerFired(TimerId),
    ObservationFailed(WatchId),
    Stop,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Timer {
    Idle,
    Reload(TimerId),
    Recovered(TimerId),
    Retry(TimerId),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigWatcher {
    path: String,
    next_id: u64,
    stopped: bool,
    snapshot: ConfigPath,
    watches: Vec<Watch>,
    timer: Timer,
}
impl ConfigWatcher {
    pub fn start(path: impl Into<String>, fs: &impl Namespace) -> (Self, Vec<Effect>) {
        let mut w = Self {
            path: path.into(),
            next_id: 0,
            stopped: false,
            snapshot: ConfigPath::default(),
            watches: Vec::new(),
            timer: Timer::Idle,
        };
        let mut fx = Vec::new();
        w.rewatch(fs, &mut fx);
        debug_assert_eq!(w.check_invariants(), Ok(()));
        (w, fx)
    }
    pub fn path(&self) -> &str {
        &self.path
    }
    pub fn watches(&self) -> &[Watch] {
        &self.watches
    }
    pub fn step(&mut self, event: WatcherEvent, fs: &impl Namespace) -> Vec<Effect> {
        let mut fx = Vec::new();
        if self.stopped {
            return fx;
        }
        match event {
            WatcherEvent::NodeChanged(id) => {
                if let Some(w) = self.watches.iter().find(|w| w.id == id).cloned() {
                    if w.target == WatchTarget::File && fs.stat(&self.path) == Some(w.identity) {
                        self.arm(Timer::Reload, DEBOUNCE, &mut fx);
                    } else {
                        self.namespace_changed(fs, &mut fx);
                    }
                }
            }
            WatcherEvent::TimerFired(fired) => match self.timer {
                Timer::Reload(a) | Timer::Recovered(a) if a == fired => {
                    self.timer = Timer::Idle;
                    self.rewatch(fs, &mut fx);
                    fx.push(Effect::Reload);
                }
                Timer::Retry(a) if a == fired => {
                    self.timer = Timer::Idle;
                    if self.rewatch(fs, &mut fx) {
                        self.arm(Timer::Recovered, DEBOUNCE, &mut fx);
                    }
                }
                _ => {}
            },
            WatcherEvent::ObservationFailed(id) => {
                let n = self.watches.len();
                self.watches.retain(|w| w.id != id);
                let idle = matches!(self.timer, Timer::Idle | Timer::Recovered(_));
                if self.watches.len() != n && idle {
                    self.arm(Timer::Retry, RETRY, &mut fx);
                }
            }
            WatcherEvent::Stop => {
                fx.extend(self.watches.drain(..).map(|w| Effect::Unwatch(w.id)));
                if self.timer != Timer::Idle {
                    fx.push(Effect::CancelTimer);
                }
                (self.timer, self.stopped) = (Timer::Idle, true);
            }
        }
        debug_assert_eq!(self.check_invariants(), Ok(()));
        fx
    }
    pub fn check_invariants(&self) -> Result<(), InvariantViolation> {
        let ok = |cond: bool, m: &str| {
            cond.then_some(())
                .ok_or_else(|| InvariantViolation(m.into()))
        };
        if self.stopped {
            return Ok(());
        }
        let tid = match self.timer {
            Timer::Reload(i) | Timer::Recovered(i) | Timer::Retry(i) => Some(i.0),
            Timer::Idle => None,
        };
        ok(!tid.is_some_and(|i| i >= self.next_id), "unissued timer")?;
        let (mut ids, mut dirs, mut file) = (BTreeSet::new(), BTreeSet::new(), false);
        for w in &self.watches {
            ok(w.id.0 < self.next_id && ids.insert(w.id), "bad watch id")?;
            match w.target {
                WatchTarget::Directory => ok(dirs.insert(w.identity), "dup dir")?,
                WatchTarget::File => ok(
                    !std::mem::replace(&mut file, true) && w.path == self.path,
                    "bad file",
                )?,
            }
        }
        if matches!(self.timer, Timer::Reload(_)) {
            return Ok(());
        }
        let stray = self.watches.iter().any(|w| match w.target {
            WatchTarget::Directory => self.snapshot.directories.get(&w.path) != Some(&w.identity),
            WatchTarget::File => self.snapshot.file != Some(w.identity),
        });
        ok(!stray, "stray watch")?;
        let full = self
            .snapshot
            .directories
            .values()
            .all(|id| dirs.contains(id))
            && self.snapshot.file.is_some()
            && file;
        ok(
            full || self.timer != Timer::Idle,
            "incomplete without retry",
        )
    }
    fn rewatch(&mut self, fs: &impl Namespace, fx: &mut Vec<Effect>) -> bool {
        let resolved = ConfigPath::resolve(&self.path, fs);
        let (mut next, mut obs, mut ok) = (Vec::new(), BTreeSet::new(), true);
        let mut dirs: Vec<_> = resolved.directories.iter().collect();
        dirs.sort_by(|(a, _), (b, _)| gary_wm_types::swift::text::compare(a, b));
        for (dir, &id) in dirs {
            if obs.contains(&id) {
                continue;
            }
            if fs.observation(dir) == Some(id) {
                next.push(Watch {
                    id: WatchId(self.next_id()),
                    path: dir.clone(),
                    identity: id,
                    target: WatchTarget::Directory,
                });
                obs.insert(id);
            } else {
                ok = false;
            }
        }
        match resolved.file {
            Some(id) if fs.observation(&self.path) == Some(id) => {
                next.push(Watch {
                    id: WatchId(self.next_id()),
                    path: self.path.clone(),
                    identity: id,
                    target: WatchTarget::File,
                });
            }
            _ => ok = false,
        }
        fx.extend(next.iter().cloned().map(Effect::Watch));
        let old = std::mem::replace(&mut self.watches, next);
        fx.extend(old.iter().map(|w| Effect::Unwatch(w.id)));
        self.snapshot = resolved;
        if !ok {
            self.arm(Timer::Retry, RETRY, fx);
        }
        self.namespace_changed(fs, fx);
        ok
    }
    fn namespace_changed(&mut self, fs: &impl Namespace, fx: &mut Vec<Effect>) {
        let now = ConfigPath::resolve(&self.path, fs);
        if now != self.snapshot {
            self.snapshot = now;
            self.arm(Timer::Reload, DEBOUNCE, fx);
        }
    }
    fn arm(&mut self, make: fn(TimerId) -> Timer, after: Duration, fx: &mut Vec<Effect>) {
        let id = TimerId(self.next_id());
        self.timer = make(id);
        fx.push(Effect::ArmTimer(id, after));
    }
    fn next_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        id
    }
}
