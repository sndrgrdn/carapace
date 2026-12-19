use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use super::{
    ConfigWatcher, Effect, FileIdentity, MAX_SYMLINKS, Namespace, NodeInfo, NodeKind, TimerId,
    WatchId, WatcherEvent, components, join_path, parent_path,
};
use crate::{Config, ConfigError};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FsError;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Entry {
    Dir,
    File(String),
    Link(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeFilesystem {
    entries: BTreeMap<String, (u64, Entry)>,
    next_inode: u64,
    watches: BTreeMap<WatchId, u64>,
    hidden: BTreeSet<String>,
    notes: BTreeSet<WatchId>,
}
impl FakeFilesystem {
    pub fn new() -> Self {
        Self {
            entries: BTreeMap::from([("/".into(), (1, Entry::Dir))]),
            next_inode: 2,
            watches: BTreeMap::new(),
            hidden: BTreeSet::new(),
            notes: BTreeSet::new(),
        }
    }
    fn notify(&mut self, inode: u64) {
        for (&k, &v) in &self.watches {
            if v == inode {
                self.notes.insert(k);
            }
        }
    }
    fn resolve(&self, path: &str, follow: bool) -> Result<String, FsError> {
        let mut rem: Vec<String> = components(path).rev().map(str::to_owned).collect();
        let (mut cur, mut links) = ("/".to_owned(), 0);
        while let Some(c) = rem.pop() {
            if !matches!(self.entries.get(&cur), Some((_, Entry::Dir))) {
                return Err(FsError);
            }
            if c == "." {
                continue;
            }
            if c == ".." {
                cur = parent_path(&cur);
                continue;
            }
            let next = join_path(&cur, &c);
            match self.entries.get(&next) {
                Some((_, Entry::Link(t))) if follow || !rem.is_empty() => {
                    links += 1;
                    if links > MAX_SYMLINKS {
                        return Err(FsError);
                    }
                    if t.starts_with('/') {
                        cur = "/".into();
                    }
                    rem.extend(components(t).rev().map(str::to_owned));
                }
                Some(_) => cur = next,
                None => return Err(FsError),
            }
        }
        Ok(cur)
    }
    fn set(&mut self, path: &str, entry: Option<Entry>) -> Result<(), FsError> {
        let parts: Vec<&str> = components(path).collect();
        let (&name, parents) = parts.split_last().ok_or(FsError)?;
        if matches!(name, "." | "..") {
            return Err(FsError);
        }
        let p = self.resolve(&format!("/{}", parents.join("/")), true)?;
        let Some(&(pi, Entry::Dir)) = self.entries.get(&p) else {
            return Err(FsError);
        };
        let full = join_path(&p, name);
        let old = match entry {
            Some(e) => {
                self.next_inode += 1;
                self.entries
                    .insert(full, (self.next_inode - 1, e))
                    .map(|x| x.0)
            }
            None => Some(self.entries.remove(&full).ok_or(FsError)?.0),
        };
        if let Some(old) = old {
            self.notify(old);
        }
        self.notify(pi);
        Ok(())
    }
    pub fn create_dir(&mut self, path: &str) -> Result<(), FsError> {
        let mut cur = "/".to_owned();
        for c in components(path) {
            cur = join_path(&cur, c);
            match self
                .resolve(&cur, true)
                .ok()
                .and_then(|r| self.entries.get(&r))
            {
                Some((_, Entry::Dir)) => {}
                Some(_) => return Err(FsError),
                None => self.set(&cur, Some(Entry::Dir))?,
            }
        }
        Ok(())
    }
    pub fn write(&mut self, path: &str, content: &str) -> Result<(), FsError> {
        if let Ok(p) = self.resolve(path, true) {
            let Some((i, Entry::File(b))) = self.entries.get_mut(&p) else {
                return Err(FsError);
            };
            let inode = *i;
            content.clone_into(b);
            self.notify(inode);
            return Ok(());
        }
        self.set(path, Some(Entry::File(content.to_owned())))
    }
    pub fn save_atomically(&mut self, path: &str, content: &str) -> Result<(), FsError> {
        let t = self.resolve(path, true).unwrap_or_else(|_| path.to_owned());
        self.set(&t, Some(Entry::File(content.to_owned())))
    }
    pub fn symlink(&mut self, path: &str, target: &str) -> Result<(), FsError> {
        self.set(path, Some(Entry::Link(target.to_owned())))
    }
    pub fn remove(&mut self, path: &str) -> Result<(), FsError> {
        self.set(path, None)
    }
    pub fn read(&self, path: &str) -> Result<&str, FsError> {
        match self
            .entries
            .get(&self.resolve(path, true)?)
            .ok_or(FsError)?
        {
            (_, Entry::File(s)) => Ok(s),
            _ => Err(FsError),
        }
    }
    pub fn set_observable(&mut self, path: &str, ok: bool) {
        if ok {
            self.hidden.remove(path);
        } else {
            self.hidden.insert(path.to_owned());
        }
    }
}
impl Default for FakeFilesystem {
    fn default() -> Self {
        Self::new()
    }
}
impl Namespace for FakeFilesystem {
    fn lstat(&self, path: &str) -> Option<NodeInfo> {
        let &(inode, ref e) = self.entries.get(&self.resolve(path, false).ok()?)?;
        let kind = match e {
            Entry::Dir => NodeKind::Directory,
            Entry::Link(_) => NodeKind::Symlink,
            Entry::File(_) => NodeKind::Other,
        };
        let identity = FileIdentity { device: 1, inode };
        Some(NodeInfo { identity, kind })
    }
    fn stat(&self, path: &str) -> Option<FileIdentity> {
        let &(inode, _) = self.entries.get(&self.resolve(path, true).ok()?)?;
        Some(FileIdentity { device: 1, inode })
    }
    fn read_link(&self, path: &str) -> Option<String> {
        match self.entries.get(&self.resolve(path, false).ok()?)? {
            (_, Entry::Link(t)) => Some(t.clone()),
            _ => None,
        }
    }
    fn observation(&self, path: &str) -> Option<FileIdentity> {
        (!self.hidden.contains(path))
            .then(|| self.stat(path))
            .flatten()
    }
}

#[derive(Debug, Clone)]
pub struct FakeDriver {
    pub fs: FakeFilesystem,
    pub watcher: ConfigWatcher,
    now: Duration,
    timer: Option<(TimerId, Duration)>,
    pub reloads: Vec<Result<Config, ConfigError>>,
}
impl FakeDriver {
    pub fn start(fs: FakeFilesystem, path: &str) -> Self {
        let (watcher, fx) = ConfigWatcher::start(path, &fs);
        let mut d = Self {
            fs,
            watcher,
            now: Duration::ZERO,
            timer: None,
            reloads: Vec::new(),
        };
        d.run(fx);
        d.deliver();
        d
    }
    pub fn step(&mut self, ev: WatcherEvent) {
        let fx = self.watcher.step(ev, &self.fs);
        self.run(fx);
    }
    pub fn deliver(&mut self) {
        while !self.fs.notes.is_empty() {
            for id in std::mem::take(&mut self.fs.notes) {
                self.step(WatcherEvent::NodeChanged(id));
            }
        }
    }
    fn run(&mut self, effects: Vec<Effect>) {
        for fx in effects {
            match fx {
                Effect::Watch(w) if self.fs.observation(&w.path) == Some(w.identity) => {
                    self.fs.watches.insert(w.id, w.identity.inode);
                }
                Effect::Watch(w) => self.step(WatcherEvent::ObservationFailed(w.id)),
                Effect::Unwatch(id) => {
                    self.fs.watches.remove(&id);
                }
                Effect::ArmTimer(id, after) => self.timer = Some((id, self.now + after)),
                Effect::CancelTimer => self.timer = None,
                Effect::Reload => {
                    let body = self.fs.read(self.watcher.path());
                    self.reloads.push(
                        body.map_err(|_| ConfigError::new("read failed"))
                            .and_then(Config::parse),
                    );
                }
            }
        }
    }
    pub fn advance(&mut self, duration: Duration) {
        let end = self.now + duration;
        while let Some((id, dl)) = self.timer.filter(|(_, d)| *d <= end) {
            (self.now, self.timer) = (dl, None);
            self.step(WatcherEvent::TimerFired(id));
            self.deliver();
        }
        self.now = end;
    }
}
