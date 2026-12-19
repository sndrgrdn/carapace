use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use gary_wm::platform::sources::{MultiWatchEvent, MultiWatchState, ReloadKind, WatchBackend};
use gary_wm_config::watcher::fake::FakeFilesystem;
use gary_wm_config::watcher::{DEBOUNCE, FileIdentity, Namespace};
use gary_wm_core::time::Instant;
use serde::{Deserialize, Serialize};
use tear_host::{Choice, Failure};

use super::TccAction;

const MW_DIR: &str = "/tmp/mw";
const MW_FILES: [&str; 4] = [
    "/tmp/mw/wm.toml",
    "/tmp/mw/palette.toml",
    "/tmp/mw/theme.json",
    "/tmp/mw/insets.json",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MultiWatchAction {
    WriteFile { file_idx: u8, atomic: bool },
    RemoveFile { file_idx: u8 },
    BurstInsetsAndPrimary,
    InsetsOnlyCycle,
    Tick { ms: u64 },
    StopAndRestart,
}

struct FakeWatchBackend<'a> {
    ns: &'a FakeFilesystem,
    tokens: RefCell<BTreeMap<u64, FileIdentity>>,
    next: RefCell<u64>,
}

impl<'a> FakeWatchBackend<'a> {
    fn new(ns: &'a FakeFilesystem) -> Self {
        Self {
            ns,
            tokens: RefCell::new(BTreeMap::new()),
            next: RefCell::new(1),
        }
    }

    fn tokens_for(&self, ids: &[FileIdentity]) -> Vec<u64> {
        self.tokens
            .borrow()
            .iter()
            .filter_map(|(&tok, id)| ids.contains(id).then_some(tok))
            .collect()
    }
}

impl WatchBackend<u64> for FakeWatchBackend<'_> {
    fn watch(&self, path: &Path) -> Option<(u64, FileIdentity)> {
        let id = self.ns.observation(&path.to_string_lossy())?;
        let mut next = self.next.borrow_mut();
        let tok = *next;
        *next += 1;
        self.tokens.borrow_mut().insert(tok, id);
        Some((tok, id))
    }

    fn unwatch(&self, token: u64) {
        self.tokens.borrow_mut().remove(&token);
    }
}

pub(super) struct MultiWatchHarness {
    fs: FakeFilesystem,
    tokens: BTreeMap<u64, FileIdentity>,
    next_tok: u64,
    now: Instant,
    state: MultiWatchState<u64>,
    seq: u64,
}

impl MultiWatchHarness {
    pub(super) fn new() -> Self {
        let mut fs = FakeFilesystem::new();
        let _ = fs.create_dir(MW_DIR);
        let _ = fs.write(MW_FILES[0], "workspaces = 3\n");
        let now = Instant::from_nanos(1_000_000_000);
        let backend = FakeWatchBackend::new(&fs);
        let state = MultiWatchState::start(Path::new(MW_FILES[0]), &backend, &fs, now);
        let tokens = backend.tokens.into_inner();
        let next_tok = backend.next.into_inner();
        Self {
            fs,
            tokens,
            next_tok,
            now,
            state,
            seq: 1,
        }
    }

    fn with_backend<R>(
        &mut self,
        f: impl FnOnce(&mut MultiWatchState<u64>, &FakeWatchBackend<'_>, &FakeFilesystem) -> R,
    ) -> R {
        let backend = FakeWatchBackend {
            ns: &self.fs,
            tokens: RefCell::new(std::mem::take(&mut self.tokens)),
            next: RefCell::new(self.next_tok),
        };
        let r = f(&mut self.state, &backend, &self.fs);
        self.tokens = backend.tokens.into_inner();
        self.next_tok = backend.next.into_inner();
        r
    }

    fn mutate_and_notify(
        &mut self,
        path: &str,
        op: impl FnOnce(&mut FakeFilesystem),
    ) -> Option<ReloadKind> {
        let mut changed_ids = Vec::new();
        if let Some(info) = self.fs.lstat(path) {
            changed_ids.push(info.identity);
        }
        if let Some(dir_info) = self.fs.lstat(MW_DIR) {
            changed_ids.push(dir_info.identity);
        }
        op(&mut self.fs);
        let now = self.now;
        self.with_backend(|st, backend, ns| {
            let toks = backend.tokens_for(&changed_ids);
            st.step(MultiWatchEvent::Tokens { tokens: toks, now }, backend, ns)
        })
    }

    fn tick(&mut self, dur: Duration) -> Option<ReloadKind> {
        self.now = self.now.saturating_add(dur);
        let now = self.now;
        self.with_backend(|st, backend, ns| st.step(MultiWatchEvent::Tick { now }, backend, ns))
    }

    fn content_for(&mut self, file_idx: usize) -> String {
        self.seq += 1;
        let s = self.seq;
        match file_idx % 4 {
            0 => format!("workspaces = {}\n", (s % 5) + 1),
            1 => format!("accent = '#{:06x}'\n", s & 0xff_ffff),
            2 => format!(r#"{{"bar":{{"height":{}}}}}"#, 24 + (s % 30)),
            _ => format!(
                r#"{{"pid":{},"displays":{{"*":{{"top":{}}}}}}}"#,
                1000 + s,
                20 + (s % 40)
            ),
        }
    }

    pub(super) fn apply(&mut self, action: MultiWatchAction) -> Result<(), Failure> {
        match action {
            MultiWatchAction::WriteFile { file_idx, atomic } => {
                let idx = usize::from(file_idx) % MW_FILES.len();
                let path = MW_FILES[idx];
                let body = self.content_for(idx);
                let imm = self.mutate_and_notify(path, |fs| {
                    let _ = if atomic {
                        fs.save_atomically(path, &body)
                    } else {
                        fs.write(path, &body)
                    };
                });
                if imm.is_some() {
                    return Err(Failure::assert(
                        "multi-watch-tokens-never-emit-immediately",
                        format!("Tokens emitted immediate reload {imm:?}"),
                    ));
                }
            }
            MultiWatchAction::RemoveFile { file_idx } => {
                let idx = usize::from(file_idx) % MW_FILES.len();
                let path = MW_FILES[idx];
                let imm = self.mutate_and_notify(path, |fs| {
                    let _ = fs.remove(path);
                });
                if imm.is_some() {
                    return Err(Failure::assert(
                        "multi-watch-remove-never-emits-immediately",
                        format!("Remove Tokens emitted immediate reload {imm:?}"),
                    ));
                }
            }
            MultiWatchAction::InsetsOnlyCycle => {
                // Flush any pending debounce first, then edit ONLY insets.json and verify InsetsOnly!
                let _ = self.tick(DEBOUNCE.saturating_add(Duration::from_millis(50)));
                let _ = self.tick(Duration::from_millis(500));
                let body = self.content_for(3);
                let _ = self.mutate_and_notify(MW_FILES[3], |fs| {
                    let _ = fs.save_atomically(MW_FILES[3], &body);
                });
                let got = self.tick(DEBOUNCE);
                if got != Some(ReloadKind::InsetsOnly) {
                    return Err(Failure::assert(
                        "multi-watch-insets-only-reload",
                        format!("expected Some(ReloadKind::InsetsOnly), got {got:?}"),
                    ));
                }
            }
            MultiWatchAction::BurstInsetsAndPrimary => {
                // Flush pending, edit insets.json AND wm.toml inside debounce -> must coalesce to Full!
                let _ = self.tick(DEBOUNCE.saturating_add(Duration::from_millis(50)));
                let _ = self.tick(Duration::from_millis(500));
                let insets_body = self.content_for(3);
                let primary_body = self.content_for(0);
                let _ = self.mutate_and_notify(MW_FILES[3], |fs| {
                    let _ = fs.save_atomically(MW_FILES[3], &insets_body);
                });
                let early = self.tick(Duration::from_millis(20));
                if early.is_some() {
                    return Err(Failure::assert(
                        "multi-watch-debounce-waits",
                        format!("fired early at 20ms: {early:?}"),
                    ));
                }
                let _ = self.mutate_and_notify(MW_FILES[0], |fs| {
                    let _ = fs.save_atomically(MW_FILES[0], &primary_body);
                });
                let got = self.tick(DEBOUNCE);
                if got != Some(ReloadKind::Full) {
                    return Err(Failure::assert(
                        "multi-watch-coalesced-full-reload",
                        format!("expected Some(ReloadKind::Full), got {got:?}"),
                    ));
                }
            }
            MultiWatchAction::Tick { ms } => {
                let _ = self.tick(Duration::from_millis(ms));
            }
            MultiWatchAction::StopAndRestart => {
                self.with_backend(|st, backend, ns| {
                    let _ = st.step(MultiWatchEvent::Stop, backend, ns);
                });
                if !self.state.is_stopped() || !self.tokens.is_empty() {
                    return Err(Failure::assert(
                        "multi-watch-stop-clears-tokens",
                        format!(
                            "stopped={} leaked_tokens={}",
                            self.state.is_stopped(),
                            self.tokens.len()
                        ),
                    ));
                }
                if self.tick(DEBOUNCE).is_some() {
                    return Err(Failure::assert(
                        "multi-watch-stopped-ignores-tick",
                        "Stopped MultiWatchState emitted reload on Tick",
                    ));
                }
                *self = Self::new();
            }
        }
        self.check()
    }

    pub(super) fn check(&self) -> Result<(), Failure> {
        self.state
            .check_invariants()
            .map_err(|v| Failure::assert("multi-watch-invariants", format!("{v:?}")))?;
        if self.state.is_stopped() && !self.tokens.is_empty() {
            return Err(Failure::assert(
                "multi-watch-no-tokens-when-stopped",
                format!("leaked {} watch tokens", self.tokens.len()),
            ));
        }
        Ok(())
    }
}

pub(super) fn push_multi_watch_choices(c: &mut Vec<Choice<TccAction>>) {
    for file_idx in 0..4 {
        c.push(Choice::exact(TccAction::MultiWatch(
            MultiWatchAction::WriteFile {
                file_idx,
                atomic: false,
            },
        )));
        c.push(Choice::exact(TccAction::MultiWatch(
            MultiWatchAction::WriteFile {
                file_idx,
                atomic: true,
            },
        )));
        c.push(Choice::exact(TccAction::MultiWatch(
            MultiWatchAction::RemoveFile { file_idx },
        )));
    }
    c.push(Choice::exact(TccAction::MultiWatch(MultiWatchAction::InsetsOnlyCycle)).weight(2));
    c.push(
        Choice::exact(TccAction::MultiWatch(
            MultiWatchAction::BurstInsetsAndPrimary,
        ))
        .weight(2),
    );
    c.push(Choice::exact(TccAction::MultiWatch(
        MultiWatchAction::Tick { ms: 120 },
    )));
    c.push(Choice::exact(TccAction::MultiWatch(
        MultiWatchAction::StopAndRestart,
    )));
}
