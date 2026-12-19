use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use gary_wm::platform::sources::{
    MultiWatchEvent, MultiWatchState, ReloadKind, WatchBackend, reload_config_for,
};
use gary_wm_config::Config;
use gary_wm_config::watcher::{DEBOUNCE, FileIdentity, Namespace, NodeInfo, NodeKind};
use gary_wm_core::time::Instant;

use crate::support::Scratch;

#[derive(Default)]
struct FakeWatchFs {
    nodes: BTreeMap<String, NodeInfo>,
    next_inode: u64,
    next_token: RefCell<u64>,
    active: RefCell<BTreeMap<u64, String>>,
    unwatched: RefCell<Vec<u64>>,
}

impl FakeWatchFs {
    fn new() -> Self {
        let mut fs = Self {
            nodes: BTreeMap::new(),
            next_inode: 1,
            next_token: RefCell::new(1),
            active: RefCell::new(BTreeMap::new()),
            unwatched: RefCell::new(Vec::new()),
        };
        fs.mkdir("/");
        fs
    }

    fn alloc_id(&mut self) -> FileIdentity {
        let id = FileIdentity {
            device: 1,
            inode: self.next_inode,
        };
        self.next_inode += 1;
        id
    }

    fn mkdir(&mut self, path: &str) {
        let id = self.alloc_id();
        self.nodes.insert(
            path.to_owned(),
            NodeInfo {
                identity: id,
                kind: NodeKind::Directory,
            },
        );
    }

    fn write_file(&mut self, path: &str) {
        if self.nodes.contains_key(path) {
            return;
        }
        let id = self.alloc_id();
        self.nodes.insert(
            path.to_owned(),
            NodeInfo {
                identity: id,
                kind: NodeKind::Other,
            },
        );
    }

    fn remove(&mut self, path: &str) {
        self.nodes.remove(path);
    }

    fn tokens_for(&self, path: &str) -> Vec<u64> {
        self.active
            .borrow()
            .iter()
            .filter_map(|(&tok, p)| (p == path).then_some(tok))
            .collect()
    }

    fn active_count(&self) -> usize {
        self.active.borrow().len()
    }
}

impl Namespace for FakeWatchFs {
    fn lstat(&self, path: &str) -> Option<NodeInfo> {
        self.nodes.get(path).copied()
    }
    fn stat(&self, path: &str) -> Option<FileIdentity> {
        self.nodes.get(path).map(|n| n.identity)
    }
    fn read_link(&self, _path: &str) -> Option<String> {
        None
    }
    fn observation(&self, path: &str) -> Option<FileIdentity> {
        self.stat(path)
    }
}

impl WatchBackend<u64> for FakeWatchFs {
    fn watch(&self, path: &Path) -> Option<(u64, FileIdentity)> {
        let key = path.to_string_lossy().into_owned();
        let id = self.stat(&key)?;
        let mut next = self.next_token.borrow_mut();
        let tok = *next;
        *next += 1;
        self.active.borrow_mut().insert(tok, key);
        Some((tok, id))
    }

    fn unwatch(&self, token: u64) {
        self.active.borrow_mut().remove(&token);
        self.unwatched.borrow_mut().push(token);
    }
}

fn ms(n: u64) -> Instant {
    Instant::from_nanos(n.saturating_mul(1_000_000))
}

#[test]
fn multi_watch_coalesces_primary_and_siblings_behind_one_debounce() {
    let mut fs = FakeWatchFs::new();
    fs.mkdir("/cfg");
    fs.write_file("/cfg/wm.toml");
    fs.write_file("/cfg/palette.toml");
    fs.write_file("/cfg/theme.json");
    fs.write_file("/cfg/insets.json");

    let cfg_path = Path::new("/cfg/wm.toml");
    let mut st = MultiWatchState::start(cfg_path, &fs, &fs, ms(0));
    assert_eq!(st.check_invariants(), Ok(()));
    assert_eq!(st.earliest_deadline(), None);

    // Edit insets.json at t = 10ms -> arms shared 100ms debounce at t = 110ms.
    let insets_toks = fs.tokens_for("/cfg/insets.json");
    assert!(!insets_toks.is_empty());
    assert_eq!(
        st.step(
            MultiWatchEvent::Tokens {
                tokens: insets_toks,
                now: ms(10),
            },
            &fs,
            &fs,
        ),
        None
    );
    assert_eq!(
        st.earliest_deadline(),
        Some(ms(10).saturating_add(DEBOUNCE))
    );
    assert_eq!(st.check_invariants(), Ok(()));

    // Edit wm.toml at t = 70ms -> pushes shared deadline to t = 170ms and escalates to Full.
    let wm_toks = fs.tokens_for("/cfg/wm.toml");
    assert!(!wm_toks.is_empty());
    assert_eq!(
        st.step(
            MultiWatchEvent::Tokens {
                tokens: wm_toks,
                now: ms(70),
            },
            &fs,
            &fs,
        ),
        None
    );
    assert_eq!(
        st.earliest_deadline(),
        Some(ms(70).saturating_add(DEBOUNCE))
    );
    assert_eq!(st.check_invariants(), Ok(()));

    // Original t = 110ms deadline must NOT fire early.
    assert_eq!(
        st.step(MultiWatchEvent::Tick { now: ms(110) }, &fs, &fs),
        None
    );
    assert_eq!(st.earliest_deadline(), Some(ms(170)));

    // Single coalesced Full reload fires at t = 170ms.
    assert_eq!(
        st.step(MultiWatchEvent::Tick { now: ms(170) }, &fs, &fs),
        Some(ReloadKind::Full)
    );
    assert_eq!(st.earliest_deadline(), None);
    assert_eq!(st.check_invariants(), Ok(()));

    // Subsequent insets-only edit produces ReloadKind::InsetsOnly after 100ms.
    let insets_toks = fs.tokens_for("/cfg/insets.json");
    assert_eq!(
        st.step(
            MultiWatchEvent::Tokens {
                tokens: insets_toks,
                now: ms(300),
            },
            &fs,
            &fs,
        ),
        None
    );
    assert_eq!(
        st.step(MultiWatchEvent::Tick { now: ms(400) }, &fs, &fs),
        Some(ReloadKind::InsetsOnly)
    );
    assert_eq!(st.check_invariants(), Ok(()));
}

#[test]
fn multi_watch_debounces_newly_created_siblings_and_demotes_deleted_siblings() {
    let mut fs = FakeWatchFs::new();
    fs.mkdir("/cfg");
    fs.write_file("/cfg/wm.toml");

    let cfg_path = Path::new("/cfg/wm.toml");
    let mut st = MultiWatchState::start(cfg_path, &fs, &fs, ms(0));
    assert_eq!(st.check_invariants(), Ok(()));
    assert!(fs.tokens_for("/cfg/insets.json").is_empty());

    // Create insets.json and fire parent-dir notification -> Absent -> Watching must debounce, NOT reload immediately.
    fs.write_file("/cfg/insets.json");
    let dir_toks = fs.tokens_for("/cfg");
    assert!(!dir_toks.is_empty());
    assert_eq!(
        st.step(
            MultiWatchEvent::Tokens {
                tokens: dir_toks,
                now: ms(20),
            },
            &fs,
            &fs,
        ),
        None
    );
    assert!(!fs.tokens_for("/cfg/insets.json").is_empty());
    assert_eq!(st.earliest_deadline(), Some(ms(120)));
    assert_eq!(st.check_invariants(), Ok(()));

    // Before 100ms debounce expires, no reload fires.
    assert_eq!(
        st.step(MultiWatchEvent::Tick { now: ms(119) }, &fs, &fs),
        None
    );
    // At 120ms, one InsetsOnly reload fires.
    assert_eq!(
        st.step(MultiWatchEvent::Tick { now: ms(120) }, &fs, &fs),
        Some(ReloadKind::InsetsOnly)
    );
    assert_eq!(st.earliest_deadline(), None);

    // Delete insets.json -> debounced InsetsOnly reload and sibling watch torn down to Absent.
    let insets_toks = fs.tokens_for("/cfg/insets.json");
    fs.remove("/cfg/insets.json");
    assert_eq!(
        st.step(
            MultiWatchEvent::Tokens {
                tokens: insets_toks,
                now: ms(200),
            },
            &fs,
            &fs,
        ),
        None
    );
    assert_eq!(
        st.step(MultiWatchEvent::Tick { now: ms(300) }, &fs, &fs),
        Some(ReloadKind::InsetsOnly)
    );
    assert!(fs.tokens_for("/cfg/insets.json").is_empty());
    assert_eq!(st.check_invariants(), Ok(()));

    // Newly created palette.toml also debounces and triggers Full.
    fs.write_file("/cfg/palette.toml");
    let dir_toks = fs.tokens_for("/cfg");
    assert_eq!(
        st.step(
            MultiWatchEvent::Tokens {
                tokens: dir_toks,
                now: ms(400),
            },
            &fs,
            &fs,
        ),
        None
    );
    assert_eq!(st.earliest_deadline(), Some(ms(500)));
    assert_eq!(
        st.step(MultiWatchEvent::Tick { now: ms(500) }, &fs, &fs),
        Some(ReloadKind::Full)
    );

    // Stop tears down all active watches and ignores subsequent events.
    assert_eq!(st.step(MultiWatchEvent::Stop, &fs, &fs), None);
    assert!(st.is_stopped());
    assert_eq!(fs.active_count(), 0);
    assert_eq!(st.earliest_deadline(), None);
    assert_eq!(
        st.step(
            MultiWatchEvent::Tick {
                now: ms(600).saturating_add(Duration::from_secs(1)),
            },
            &fs,
            &fs,
        ),
        None
    );
    assert_eq!(st.check_invariants(), Ok(()));
}

#[test]
fn reload_config_for_insets_only_skips_wm_toml_and_falls_back_when_uncached() {
    let scratch = Scratch::new();
    let cfg_dir = scratch.0.join("gary");
    std::fs::create_dir_all(&cfg_dir).unwrap();
    let wm_path = cfg_dir.join("wm.toml");
    let insets_path = cfg_dir.join("insets.json");

    std::fs::write(&wm_path, "workspaces = 7\n").unwrap();
    std::fs::write(
        &insets_path,
        r#"{"pid": 123, "displays": {"*": {"top": 32}}}"#,
    )
    .unwrap();

    let mut cached: Option<Config> = None;
    let first = reload_config_for(ReloadKind::Full, &wm_path, &mut cached).unwrap();
    assert_eq!(first.workspaces.get(), 7);
    assert_eq!(first.gary_insets.pid, Some(123));
    assert_eq!(first.gary_insets.for_display(1, "").top, 32);
    assert!(cached.is_some());

    // Corrupt wm.toml while updating insets.json: InsetsOnly MUST NOT re-read/re-parse wm.toml.
    std::fs::write(&wm_path, "{{{invalid toml").unwrap();
    std::fs::write(
        &insets_path,
        r#"{"pid": 456, "displays": {"*": {"top": 48, "bottom": 12}}}"#,
    )
    .unwrap();
    let fast = reload_config_for(ReloadKind::InsetsOnly, &wm_path, &mut cached).unwrap();
    assert_eq!(fast.workspaces.get(), 7);
    assert_eq!(fast.gary_insets.pid, Some(456));
    assert_eq!(fast.gary_insets.for_display(1, "").top, 48);
    assert_eq!(fast.gary_insets.for_display(1, "").bottom, 12);

    // Deleting insets.json resets gary_insets to empty without touching wm.toml.
    std::fs::remove_file(&insets_path).unwrap();
    let cleared = reload_config_for(ReloadKind::InsetsOnly, &wm_path, &mut cached).unwrap();
    assert_eq!(cleared.workspaces.get(), 7);
    assert!(cleared.gary_insets.is_empty());

    // Full reload against broken wm.toml returns Err and clears the cache.
    assert!(reload_config_for(ReloadKind::Full, &wm_path, &mut cached).is_err());
    assert!(cached.is_none());

    // With no cached Config, InsetsOnly falls back to full Config::load.
    assert!(reload_config_for(ReloadKind::InsetsOnly, &wm_path, &mut cached).is_err());
    std::fs::write(&wm_path, "workspaces = 9\n").unwrap();
    std::fs::write(
        &insets_path,
        r#"{"pid": 789, "displays": {"*": {"top": 24}}}"#,
    )
    .unwrap();
    let recovered = reload_config_for(ReloadKind::InsetsOnly, &wm_path, &mut cached).unwrap();
    assert_eq!(recovered.workspaces.get(), 9);
    assert_eq!(recovered.gary_insets.pid, Some(789));
    assert_eq!(recovered.gary_insets.for_display(1, "").top, 24);
    assert!(cached.is_some());
}
