use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::fs::{FileTypeExt as _, MetadataExt as _};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::Duration;
use std::{fs, io, thread};

use gary_wm_config::gary::{INSETS_FILE, PALETTE_FILE, THEME_FILE, parse_insets};
use gary_wm_config::watcher::{
    ConfigWatcher, DEBOUNCE, Effect as WatchEffect, FileIdentity, Namespace, NodeInfo, NodeKind,
    TimerId as WatchTimerId, WatchId, WatcherEvent,
};
use gary_wm_config::{Config, ConfigError};
use gary_wm_core::event::Event;
use gary_wm_core::invariant::InvariantViolation;
use gary_wm_core::time::Instant;
use gary_wm_macos::fs_watch::{self, FsWatcher, WatchThread, WatchToken};

use super::super::{Seam, bounded, uptime};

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

/// Low-level vnode watch operations used by [`MultiWatchState`].
pub trait WatchBackend<Tok> {
    fn watch(&self, path: &Path) -> Option<(Tok, FileIdentity)>;
    fn unwatch(&self, token: Tok);
}

impl WatchBackend<WatchToken> for FsWatcher {
    fn watch(&self, path: &Path) -> Option<(WatchToken, FileIdentity)> {
        if is_fifo(&path.to_string_lossy()) {
            return None;
        }
        self.watch(path).ok().map(|o| {
            (
                o.token,
                FileIdentity {
                    device: o.identity.device,
                    inode: o.identity.inode,
                },
            )
        })
    }

    fn unwatch(&self, token: WatchToken) {
        FsWatcher::unwatch(self, token);
    }
}

/// Identifies each watched configuration file managed by [`MultiWatchState`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum WatchFile {
    Primary,
    Palette,
    Theme,
    Insets,
}

/// Reload scope emitted when [`MultiWatchState`]'s shared debounce timer expires.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReloadKind {
    InsetsOnly,
    Full,
}

/// Events accepted by [`MultiWatchState::step`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MultiWatchEvent<Tok = WatchToken> {
    Tokens { tokens: Vec<Tok>, now: Instant },
    Tick { now: Instant },
    Stop,
}

struct WatchDeadline {
    at: Instant,
    timer: WatchTimerId,
}

struct SlotOutcome {
    armed_debounce: bool,
    reloaded: bool,
}

struct WatchSlot<Tok> {
    watcher: ConfigWatcher,
    watches: BTreeMap<WatchId, Tok>,
    pending_debounce: Option<WatchTimerId>,
    retry: Option<WatchDeadline>,
}

impl<Tok: Copy + Eq> WatchSlot<Tok> {
    fn start(
        path: &Path,
        backend: &impl WatchBackend<Tok>,
        ns: &impl Namespace,
        now: Instant,
    ) -> (Self, SlotOutcome) {
        let (watcher, init) = ConfigWatcher::start(&*path.to_string_lossy(), ns);
        let mut slot = Self {
            watcher,
            watches: BTreeMap::new(),
            pending_debounce: None,
            retry: None,
        };
        let outcome = slot.apply(backend, ns, now, init);
        (slot, outcome)
    }

    fn step(
        &mut self,
        backend: &impl WatchBackend<Tok>,
        ns: &impl Namespace,
        now: Instant,
        ev: WatcherEvent,
    ) -> SlotOutcome {
        let eff = self.watcher.step(ev, ns);
        self.apply(backend, ns, now, eff)
    }

    fn stop(&mut self, backend: &impl WatchBackend<Tok>, ns: &impl Namespace, now: Instant) {
        let _ = self.step(backend, ns, now, WatcherEvent::Stop);
        for t in std::mem::take(&mut self.watches).into_values() {
            backend.unwatch(t);
        }
        self.pending_debounce = None;
        self.retry = None;
    }

    fn watch_id_for(&self, token: Tok) -> Option<WatchId> {
        self.watches
            .iter()
            .find(|(_, x)| **x == token)
            .map(|(id, _)| *id)
    }

    fn fire_retry_if_due(
        &mut self,
        backend: &impl WatchBackend<Tok>,
        ns: &impl Namespace,
        now: Instant,
    ) -> bool {
        let Some(d) = &self.retry else {
            return false;
        };
        if now < d.at {
            return false;
        }
        let timer = d.timer;
        self.retry = None;
        let out = self.step(backend, ns, now, WatcherEvent::TimerFired(timer));
        out.armed_debounce || out.reloaded
    }

    fn flush_debounce(
        &mut self,
        backend: &impl WatchBackend<Tok>,
        ns: &impl Namespace,
        now: Instant,
    ) -> bool {
        let Some(timer) = self.pending_debounce.take() else {
            return false;
        };
        self.step(backend, ns, now, WatcherEvent::TimerFired(timer))
            .armed_debounce
    }

    fn apply(
        &mut self,
        backend: &impl WatchBackend<Tok>,
        ns: &impl Namespace,
        now: Instant,
        mut effects: Vec<WatchEffect>,
    ) -> SlotOutcome {
        let mut armed_debounce = false;
        let mut reloaded = false;
        while !effects.is_empty() {
            let mut next = Vec::new();
            for effect in effects {
                match effect {
                    WatchEffect::Watch(w) => match backend.watch(Path::new(&w.path)) {
                        Some((token, id)) if id == w.identity => {
                            self.watches.insert(w.id, token);
                        }
                        other => {
                            if let Some((token, _)) = other {
                                backend.unwatch(token);
                            }
                            next.extend(
                                self.watcher.step(WatcherEvent::ObservationFailed(w.id), ns),
                            );
                        }
                    },
                    WatchEffect::Unwatch(id) => {
                        if let Some(t) = self.watches.remove(&id) {
                            backend.unwatch(t);
                        }
                    }
                    WatchEffect::ArmTimer(timer, after) => {
                        if after == DEBOUNCE {
                            self.pending_debounce = Some(timer);
                            self.retry = None;
                            armed_debounce = true;
                        } else {
                            self.pending_debounce = None;
                            self.retry = Some(WatchDeadline {
                                at: now.saturating_add(after),
                                timer,
                            });
                        }
                    }
                    WatchEffect::CancelTimer => {
                        self.pending_debounce = None;
                        self.retry = None;
                    }
                    WatchEffect::Reload => reloaded = true,
                }
            }
            effects = next;
        }
        SlotOutcome {
            armed_debounce,
            reloaded,
        }
    }
}

enum SiblingState<Tok> {
    Absent,
    Watching(Box<WatchSlot<Tok>>),
}

struct SiblingWatch<Tok> {
    kind: WatchFile,
    path: PathBuf,
    state: SiblingState<Tok>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum DebounceState {
    Idle,
    Pending {
        at: Instant,
        dirty: BTreeSet<WatchFile>,
    },
}

enum WatchLifecycle<Tok> {
    Active {
        primary: Box<WatchSlot<Tok>>,
        siblings: Vec<SiblingWatch<Tok>>,
        debounce: DebounceState,
    },
    Stopped,
}

fn arm_debounce(debounce: &mut DebounceState, now: Instant, file: WatchFile) {
    let at = now.saturating_add(DEBOUNCE);
    match debounce {
        DebounceState::Idle => {
            let mut dirty = BTreeSet::new();
            dirty.insert(file);
            *debounce = DebounceState::Pending { at, dirty };
        }
        DebounceState::Pending { at: cur, dirty } => {
            *cur = at;
            dirty.insert(file);
        }
    }
}

fn reload_kind_for(dirty: &BTreeSet<WatchFile>) -> ReloadKind {
    if dirty.len() == 1 && dirty.contains(&WatchFile::Insets) {
        ReloadKind::InsetsOnly
    } else {
        ReloadKind::Full
    }
}

/// Explicit multi-file configuration watcher coalescing `wm.toml`, `palette.toml`, `theme.json`,
/// and `insets.json` behind one shared 100 ms debounce timer.
///
/// States:
/// - `Active { primary, siblings, debounce }`: watches primary config plus optional siblings
///   (`Absent` or `Watching`), coalescing all file changes and newly created siblings into one
///   shared `DebounceState` (`Idle` or `Pending { at, dirty }`).
/// - `Stopped`: all watches torn down; ignores further events.
///
/// Transitions:
/// - `(Active, Tokens)` -> step matching slots, promote newly created `Absent` siblings to
///   `Watching`, and arm/reset the shared 100 ms debounce timer (never emitting an immediate reload).
/// - `(Active, Tick)` -> fire due per-slot retry timers and, when the shared debounce expires,
///   flush pending slot debounce timers, demote vanished siblings back to `Absent`, and emit
///   `ReloadKind::InsetsOnly` (if only `insets.json` changed) or `ReloadKind::Full`.
/// - `(Active, Stop)` -> stop every active slot and transition to `Stopped`.
/// - `(Stopped, _)` -> no-op.
pub struct MultiWatchState<Tok = WatchToken> {
    lifecycle: WatchLifecycle<Tok>,
}

impl<Tok: Copy + Ord> MultiWatchState<Tok> {
    pub fn start(
        cfg: &Path,
        backend: &impl WatchBackend<Tok>,
        ns: &impl Namespace,
        now: Instant,
    ) -> Self {
        let mut debounce = DebounceState::Idle;
        let (primary, out) = WatchSlot::start(cfg, backend, ns, now);
        if out.armed_debounce || out.reloaded {
            arm_debounce(&mut debounce, now, WatchFile::Primary);
        }
        let mut siblings = Vec::new();
        if let Some(dir) = cfg.parent() {
            for (kind, name) in [
                (WatchFile::Palette, PALETTE_FILE),
                (WatchFile::Theme, THEME_FILE),
                (WatchFile::Insets, INSETS_FILE),
            ] {
                let path = dir.join(name);
                if path == cfg {
                    continue;
                }
                let state = if ns.stat(&path.to_string_lossy()).is_some() {
                    let (slot, sib_out) = WatchSlot::start(&path, backend, ns, now);
                    if sib_out.armed_debounce || sib_out.reloaded {
                        arm_debounce(&mut debounce, now, kind);
                    }
                    SiblingState::Watching(Box::new(slot))
                } else {
                    SiblingState::Absent
                };
                siblings.push(SiblingWatch { kind, path, state });
            }
        }
        let state = Self {
            lifecycle: WatchLifecycle::Active {
                primary: Box::new(primary),
                siblings,
                debounce,
            },
        };
        debug_assert_eq!(state.check_invariants(), Ok(()));
        state
    }

    #[must_use]
    pub fn is_stopped(&self) -> bool {
        matches!(self.lifecycle, WatchLifecycle::Stopped)
    }

    #[must_use]
    pub fn earliest_deadline(&self) -> Option<Instant> {
        let WatchLifecycle::Active {
            primary,
            siblings,
            debounce,
        } = &self.lifecycle
        else {
            return None;
        };
        let mut earliest = match debounce {
            DebounceState::Idle => None,
            DebounceState::Pending { at, .. } => Some(*at),
        };
        if let Some(d) = &primary.retry {
            earliest = Some(earliest.map_or(d.at, |cur| cur.min(d.at)));
        }
        for sib in siblings {
            if let SiblingState::Watching(slot) = &sib.state
                && let Some(d) = &slot.retry
            {
                earliest = Some(earliest.map_or(d.at, |cur| cur.min(d.at)));
            }
        }
        earliest
    }

    pub fn step(
        &mut self,
        event: MultiWatchEvent<Tok>,
        backend: &impl WatchBackend<Tok>,
        ns: &impl Namespace,
    ) -> Option<ReloadKind> {
        let out = match (&mut self.lifecycle, event) {
            (
                WatchLifecycle::Stopped,
                MultiWatchEvent::Tokens { .. }
                | MultiWatchEvent::Tick { .. }
                | MultiWatchEvent::Stop,
            ) => None,
            (
                WatchLifecycle::Active {
                    primary, siblings, ..
                },
                MultiWatchEvent::Stop,
            ) => {
                let zero = Instant::from_nanos(0);
                primary.stop(backend, ns, zero);
                for sib in siblings.iter_mut() {
                    if let SiblingState::Watching(slot) = &mut sib.state {
                        slot.stop(backend, ns, zero);
                    }
                    sib.state = SiblingState::Absent;
                }
                self.lifecycle = WatchLifecycle::Stopped;
                None
            }
            (
                WatchLifecycle::Active {
                    primary,
                    siblings,
                    debounce,
                },
                MultiWatchEvent::Tokens { tokens, now },
            ) => {
                for token in tokens {
                    if let Some(id) = primary.watch_id_for(token) {
                        let out = primary.step(backend, ns, now, WatcherEvent::NodeChanged(id));
                        if out.armed_debounce || out.reloaded {
                            arm_debounce(debounce, now, WatchFile::Primary);
                        }
                    }
                    for sib in siblings.iter_mut() {
                        if let SiblingState::Watching(slot) = &mut sib.state
                            && let Some(id) = slot.watch_id_for(token)
                        {
                            let out = slot.step(backend, ns, now, WatcherEvent::NodeChanged(id));
                            if out.armed_debounce || out.reloaded {
                                arm_debounce(debounce, now, sib.kind);
                            }
                        }
                    }
                }
                for sib in siblings.iter_mut() {
                    if matches!(sib.state, SiblingState::Absent)
                        && ns.stat(&sib.path.to_string_lossy()).is_some()
                    {
                        let (slot, _) = WatchSlot::start(&sib.path, backend, ns, now);
                        sib.state = SiblingState::Watching(Box::new(slot));
                        arm_debounce(debounce, now, sib.kind);
                    }
                }
                None
            }
            (
                WatchLifecycle::Active {
                    primary,
                    siblings,
                    debounce,
                },
                MultiWatchEvent::Tick { now },
            ) => {
                if primary.fire_retry_if_due(backend, ns, now) {
                    arm_debounce(debounce, now, WatchFile::Primary);
                }
                for sib in siblings.iter_mut() {
                    if let SiblingState::Watching(slot) = &mut sib.state
                        && slot.fire_retry_if_due(backend, ns, now)
                    {
                        arm_debounce(debounce, now, sib.kind);
                    }
                }
                let due = matches!(debounce, DebounceState::Pending { at, .. } if now >= *at);
                if !due {
                    None
                } else {
                    let dirty = match std::mem::replace(debounce, DebounceState::Idle) {
                        DebounceState::Pending { dirty, .. } => dirty,
                        DebounceState::Idle => BTreeSet::new(),
                    };
                    if primary.flush_debounce(backend, ns, now) {
                        arm_debounce(debounce, now, WatchFile::Primary);
                    }
                    for sib in siblings.iter_mut() {
                        let mut drop_watch = false;
                        if let SiblingState::Watching(slot) = &mut sib.state {
                            if slot.flush_debounce(backend, ns, now) {
                                arm_debounce(debounce, now, sib.kind);
                            }
                            if dirty.contains(&sib.kind)
                                && ns.stat(&sib.path.to_string_lossy()).is_none()
                            {
                                slot.stop(backend, ns, now);
                                drop_watch = true;
                            }
                        }
                        if drop_watch {
                            sib.state = SiblingState::Absent;
                        }
                    }
                    Some(reload_kind_for(&dirty))
                }
            }
        };
        debug_assert_eq!(self.check_invariants(), Ok(()));
        out
    }

    pub fn check_invariants(&self) -> Result<(), InvariantViolation> {
        let WatchLifecycle::Active {
            primary,
            siblings,
            debounce,
        } = &self.lifecycle
        else {
            return Ok(());
        };
        let mut seen_tokens = BTreeSet::new();
        let mut seen_kinds = BTreeSet::new();
        let check_slot = |slot: &WatchSlot<Tok>,
                          kind: WatchFile,
                          seen_tokens: &mut BTreeSet<Tok>|
         -> Result<(), InvariantViolation> {
            slot.watcher
                .check_invariants()
                .map_err(|e| InvariantViolation::new("MultiWatchState", e.0))?;
            if slot.pending_debounce.is_some() && slot.retry.is_some() {
                return Err(InvariantViolation::new(
                    "MultiWatchState",
                    format!("{kind:?} has both pending_debounce and retry timers"),
                ));
            }
            for &tok in slot.watches.values() {
                if !seen_tokens.insert(tok) {
                    return Err(InvariantViolation::new(
                        "MultiWatchState",
                        format!("duplicate watch token across slots ({kind:?})"),
                    ));
                }
            }
            match debounce {
                DebounceState::Idle => {
                    if slot.pending_debounce.is_some() {
                        return Err(InvariantViolation::new(
                            "MultiWatchState",
                            format!("{kind:?} has pending_debounce while shared debounce is Idle"),
                        ));
                    }
                }
                DebounceState::Pending { dirty, .. } => {
                    if slot.pending_debounce.is_some() && !dirty.contains(&kind) {
                        return Err(InvariantViolation::new(
                            "MultiWatchState",
                            format!("{kind:?} has pending_debounce but is absent from dirty set"),
                        ));
                    }
                }
            }
            Ok(())
        };
        if let DebounceState::Pending { dirty, .. } = debounce
            && dirty.is_empty()
        {
            return Err(InvariantViolation::new(
                "MultiWatchState",
                "shared debounce is Pending with an empty dirty set",
            ));
        }
        check_slot(primary, WatchFile::Primary, &mut seen_tokens)?;
        for sib in siblings {
            if sib.kind == WatchFile::Primary || !seen_kinds.insert(sib.kind) {
                return Err(InvariantViolation::new(
                    "MultiWatchState",
                    format!("invalid or duplicate sibling kind {:?}", sib.kind),
                ));
            }
            if let SiblingState::Watching(slot) = &sib.state {
                check_slot(slot, sib.kind, &mut seen_tokens)?;
            }
        }
        Ok(())
    }
}

/// Reloads configuration according to `kind`, updating only `gary_insets` from `insets.json` when
/// `kind == ReloadKind::InsetsOnly` and a previously loaded [`Config`] is cached.
pub fn reload_config_for(
    kind: ReloadKind,
    cfg_path: &Path,
    cached: &mut Option<Config>,
) -> Result<Config, ConfigError> {
    if kind == ReloadKind::InsetsOnly
        && let Some(cfg) = cached.as_mut()
    {
        cfg.gary_insets = cfg_path
            .parent()
            .and_then(|dir| fs::read_to_string(dir.join(INSETS_FILE)).ok())
            .and_then(|s| parse_insets(&s))
            .unwrap_or_default();
        return Ok(cfg.clone());
    }
    let loaded = Config::load(cfg_path);
    *cached = loaded.as_ref().ok().cloned();
    loaded
}

pub struct ConfigWatchSource {
    tx: Sender<Option<Vec<WatchToken>>>,
    kqueue: Option<WatchThread>,
    thread: Option<thread::JoinHandle<()>>,
}

impl ConfigWatchSource {
    pub fn start(path: &Path, initial: Option<Config>, seam: Seam) -> io::Result<Self> {
        let fs = FsWatcher::new()?;
        let (tx, rx) = mpsc::channel();
        let fwd = tx.clone();
        let kqueue = fs.spawn(move |evs| {
            drop(fwd.send(Some(evs.into_iter().map(|e| e.token).collect())));
        })?;
        let cfg = path.to_path_buf();
        let st = MultiWatchState::start(&cfg, &fs, &StdNs, uptime());
        let thread = thread::Builder::new()
            .name("gary-wm.config-watcher".into())
            .spawn(move || run_watch(&fs, st, initial, &seam, &cfg, &rx))?;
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
    mut cached: Option<Config>,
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
        match msg {
            Some(Some(tokens)) => {
                let _ = st.step(
                    MultiWatchEvent::Tokens {
                        tokens,
                        now: uptime(),
                    },
                    fs,
                    &StdNs,
                );
            }
            Some(None) => {
                let _ = st.step(MultiWatchEvent::Stop, fs, &StdNs);
                return;
            }
            None => {}
        }
        if let Some(kind) = st.step(MultiWatchEvent::Tick { now: uptime() }, fs, &StdNs) {
            seam.deliver(Event::ConfigChanged(Box::new(reload_config_for(
                kind,
                cfg,
                &mut cached,
            ))));
        }
    }
}
