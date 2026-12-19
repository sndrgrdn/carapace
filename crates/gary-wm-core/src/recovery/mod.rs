mod codec;
mod restore;
pub use codec::{
    Entry, JournalDate, JournalFile, boot_session_matches, corrupt_journal_path, decode_journal, encode_journal,
    salvage_journal,
};
pub(crate) use codec::{json_as_f64, json_number, parse_json, push_json_str};

use crate::coordinator::{FlushMode, Tile, Tracked};
use crate::effect::{Effect, Level, arm_timer, cancel_timer};
use crate::event::{Completion, Event};
use crate::model::DisplayUuid;
use crate::ports::{FileError, FileOp, FileReply, FileRequest, Observe, Request, RequestId};
use crate::root::{Owner, Wm, log};
use crate::time::WallTime;
use crate::timer::{TimerId, TimerKind, Token, Tokens};
use crate::windows::{Window, WindowTable};
use gary_wm_config::WorkspaceNumber;
use gary_wm_frames::{FailedRestores, FrameResult, RestoreProblem, WindowPosition};
use gary_wm_types::{Rect, WindowId};
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

const SAVE_DELAY: Duration = Duration::from_millis(500);
/// Restore answer timeout when pausing tiling (`enable off` / `recover`).
pub const PAUSE_ANSWER_TIMEOUT: Duration = Duration::from_secs(10);
/// Restore answer timeout when quitting the daemon.
pub const QUIT_ANSWER_TIMEOUT: Duration = Duration::from_secs(15);

fn win_id(w: &Window) -> (u32, i32, JournalDate) {
    (w.id.get(), w.pid.get(), JournalDate::from_wall(w.first_seen_wall))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Paused,
    Recording,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Phase {
    Unstarted(Mode),
    Loading { read: RequestId, mode: Mode },
    LoadingForRestore { read: RequestId, mode: Mode },
    Started(Mode),
}
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Run {
    pub(crate) total: usize,
    pub(crate) live: Vec<Entry>,
    pub(crate) problems: BTreeMap<WindowId, RestoreProblem>,
    pub(crate) results: BTreeMap<WindowId, FrameResult>,
    pub(crate) timeout: Duration,
}
/// Window restoration state machine.
///
/// States: `Idle` -> `AwaitingJournal` (if journal still loading) -> `Writing` -> `Finished` -> `Idle`.
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) enum Restore {
    #[default]
    Idle,
    AwaitingJournal,
    Writing {
        run: Run,
        pass: RequestId,
        deadline: Token,
    },
    Finished(String),
}
#[derive(Debug, Clone, PartialEq)]
pub struct Recovery {
    path: String,
    launched: JournalDate,
    pub(crate) phase: Phase,
    pub(crate) save: Option<Token>,
    pub(crate) pending_writes: BTreeSet<RequestId>,
    last_write_error: Option<FileError>,
    pub(crate) entries: BTreeMap<WindowId, Entry>,
    pub(crate) carried: BTreeSet<WindowId>,
    failed: FailedRestores,
    pub(crate) restore: Restore,
}
impl Default for Recovery {
    fn default() -> Self {
        Self::new(String::new(), WallTime::default())
    }
}
fn position(os: &dyn Observe, id: WindowId) -> WindowPosition {
    os.window(id).ok().flatten().map_or_else(|| WindowPosition::new(Rect::ZERO), |i| WindowPosition::new(i.frame))
}
fn intersects(a: Rect, b: Rect) -> bool {
    if a.is_null() || b.is_null() {
        return false;
    }
    let (a, b) = (a.standardized(), b.standardized());
    let ov = |a0, a1, b0, b1| match (a0 == a1, b0 == b1) {
        (true, true) => a0 == b0,
        (true, false) => !(a0 < b0 || a0 >= b1),
        (false, true) => !(b0 < a0 || b0 >= a1),
        (false, false) => !(a1 <= b0 || b1 <= a0),
    };
    ov(a.min_x(), a.max_x(), b.min_x(), b.max_x()) && ov(a.min_y(), a.max_y(), b.min_y(), b.max_y())
}
impl Recovery {
    pub fn new(path: String, launched: WallTime) -> Self {
        Self {
            path,
            launched: JournalDate::from_wall(launched),
            phase: Phase::Unstarted(Mode::Paused),
            save: None,
            pending_writes: BTreeSet::new(),
            last_write_error: None,
            entries: BTreeMap::new(),
            carried: BTreeSet::new(),
            failed: FailedRestores::new(),
            restore: Restore::Idle,
        }
    }
    pub const fn last_write_error(&self) -> Option<&FileError> {
        self.last_write_error.as_ref()
    }
    const fn loading(&self) -> Option<RequestId> {
        match self.phase {
            Phase::Loading { read, .. } | Phase::LoadingForRestore { read, .. } => Some(read),
            Phase::Unstarted(_) | Phase::Started(_) => None,
        }
    }
    pub fn recoverable(&self) -> usize {
        self.carried.len()
    }
    pub const fn mode(&self) -> Option<Mode> {
        match self.phase {
            Phase::Started(m) => Some(m),
            _ => None,
        }
    }
    pub fn take_finished(&mut self) -> Option<String> {
        match std::mem::take(&mut self.restore) {
            Restore::Finished(s) => Some(s),
            other => {
                self.restore = other;
                None
            }
        }
    }
    pub fn is_restoring(&self) -> bool {
        self.restore != Restore::Idle
    }
    pub const fn restore_pass(&self) -> Option<RequestId> {
        match self.restore {
            Restore::Writing { pass, .. } => Some(pass),
            _ => None,
        }
    }
    pub fn accepts(&self, event: &Event) -> bool {
        match event {
            Event::Timer(id) if id.kind == TimerKind::RestorePoll => {
                matches!(self.restore, Restore::Writing { deadline: t, .. } if t == id.token)
            }
            Event::Completed(Completion::FramePass { id, .. } | Completion::FrameProgress { id, .. }) => {
                self.restore_pass() == Some(*id)
            }
            Event::Completed(Completion::File { id, .. }) => self.loading() == Some(*id),
            _ => false,
        }
    }
    fn drop_entries(&mut self, mut keep: impl FnMut(&WindowId, &Entry) -> bool) -> bool {
        let before = self.entries.len();
        self.entries.retain(|id, e| keep(id, e));
        self.carried.retain(|id| self.entries.contains_key(id));
        self.entries.len() != before
    }
    fn record_entries_into(&mut self, windows: &WindowTable, skip: impl Fn(WindowId) -> bool) -> bool {
        if !matches!(self.phase, Phase::Started(Mode::Recording)) {
            return false;
        }
        let mut changed = self.drop_entries(|&id, e| windows.get(id).map(win_id) == Some(e.identity()));
        for w in windows.iter().filter(|w| w.is_normal() && !skip(w.id)) {
            if let std::collections::btree_map::Entry::Vacant(slot) = self.entries.entry(w.id) {
                slot.insert(Entry {
                    id: w.id.get(),
                    pid: w.pid.get(),
                    bundle_id: w.bundle_id.as_deref().map(str::to_owned),
                    first_seen: JournalDate::from_wall(w.first_seen_wall),
                    frame: w.frame,
                    workspace: None,
                });
                changed = true;
            }
        }
        changed
    }
    fn record_into(
        &mut self,
        windows: &WindowTable,
        skip: impl Fn(WindowId) -> bool,
        tokens: &mut Tokens,
        fx: &mut Vec<Effect>,
    ) {
        if self.record_entries_into(windows, skip) && self.save.is_none() {
            self.save = Some(arm_timer(tokens, fx, TimerKind::JournalSave, SAVE_DELAY));
        }
    }
}
impl Wm {
    fn recovery_file_at(&mut self, path: String, op: FileOp, fx: &mut Vec<Effect>) -> RequestId {
        let id = RequestId(self.tokens.issue());
        self.req(Owner::Recovery, Request::File(FileRequest { id, path, op }), fx);
        id
    }
    fn recovery_file(&mut self, op: FileOp, fx: &mut Vec<Effect>) -> RequestId {
        let path = self.recovery.path.clone();
        self.recovery_file_at(path, op, fx)
    }
    pub(crate) fn recovery_cancel_pending_save(&mut self, fx: &mut Vec<Effect>) {
        if let Some(tok) = self.recovery.save.take() {
            cancel_timer(fx, TimerKind::JournalSave, tok);
        }
    }
    pub(crate) fn recovery_resume_after_logout_burst(&mut self, fx: &mut Vec<Effect>) {
        if !matches!(self.recovery.phase, Phase::Started(Mode::Recording)) {
            return;
        }
        let park = &self.park_table;
        let _ = self.recovery.record_entries_into(self.coordinator.windows(), |w| park.is_parked_or_settling(w));
        if self.recovery.save.is_none() {
            self.recovery.save = Some(arm_timer(&mut self.tokens, fx, TimerKind::JournalSave, SAVE_DELAY));
        }
    }
    fn recovery_save(&mut self, os: &dyn Observe, fx: &mut Vec<Effect>) {
        if self.logout_guard.is_burst_active(self.now) {
            return;
        }
        let op = if self.recovery.entries.is_empty() {
            FileOp::Remove
        } else {
            let windows: Vec<Entry> = self
                .recovery
                .entries
                .iter()
                .map(|(&wid, e)| {
                    let mut out = e.clone();
                    if let Some(ws) = self.virtual_ws.workspace_of(wid) {
                        out.workspace = Some(ws);
                    }
                    out
                })
                .collect();
            let active_workspaces: BTreeMap<String, WorkspaceNumber> = self
                .virtual_ws
                .displays()
                .iter()
                .filter_map(|(uuid, state)| Some((uuid.to_string(), state.active()?)))
                .collect();
            let file = JournalFile {
                pid: os.own_pid().get(),
                launched: self.recovery.launched,
                boot_session_uuid: os.boot_session_uuid(),
                active_workspaces,
                windows,
            };
            let Some(b) = encode_journal(&file) else { return };
            FileOp::Write(b)
        };
        let is_write = matches!(op, FileOp::Write(_));
        let id = self.recovery_file(op, fx);
        if is_write {
            self.recovery.pending_writes.insert(id);
        }
    }
    pub(crate) fn recovery_mark_dirty(&mut self, fx: &mut Vec<Effect>) {
        if matches!(self.recovery.phase, Phase::Started(Mode::Recording))
            && !self.logout_guard.is_burst_active(self.now)
            && !self.recovery.entries.is_empty()
            && self.recovery.save.is_none()
        {
            self.recovery.save = Some(arm_timer(&mut self.tokens, fx, TimerKind::JournalSave, SAVE_DELAY));
        }
    }
    pub(crate) fn recovery_flush_before_park(&mut self, os: &dyn Observe, fx: &mut Vec<Effect>) {
        if !matches!(self.recovery.phase, Phase::Started(Mode::Recording))
            || self.logout_guard.is_burst_active(self.now)
        {
            return;
        }
        let park = &self.park_table;
        let changed = self.recovery.record_entries_into(self.coordinator.windows(), |w| park.is_parked_or_settling(w));
        let had_pending = if let Some(tok) = self.recovery.save.take() {
            cancel_timer(fx, TimerKind::JournalSave, tok);
            true
        } else {
            false
        };
        if changed || had_pending {
            self.recovery_save(os, fx);
        }
    }
    pub(crate) fn recovery_start(&mut self, fx: &mut Vec<Effect>) {
        let Phase::Unstarted(mode) = self.recovery.phase else { return };
        let read = self.recovery_file(FileOp::Read, fx);
        self.recovery.phase = Phase::Loading { read, mode };
    }
    pub(crate) fn recovery_resume(&mut self, os: &dyn Observe, fx: &mut Vec<Effect>) {
        match &mut self.recovery.phase {
            Phase::Unstarted(m) | Phase::Started(m) | Phase::Loading { mode: m, .. } => *m = Mode::Recording,
            Phase::LoadingForRestore { .. } => {}
        }
        let moved: BTreeSet<_> = self
            .recovery
            .failed
            .ids()
            .into_iter()
            .filter(|&id| self.recovery.failed.moved_by_hand(id, position(os, id)))
            .collect();
        self.recovery.drop_entries(|id, _| !moved.contains(id));
        self.recovery.failed.clear();
        let park = &self.park_table;
        self.recovery.record_into(
            self.coordinator.windows(),
            |id| park.is_parked_or_settling(id),
            &mut self.tokens,
            fx,
        );
    }
    pub(crate) fn recovery_window_changed(&mut self, id: WindowId, fx: &mut Vec<Effect>) {
        if self.park_table.is_parked_or_settling(id) || self.logout_guard.is_burst_active(self.now) {
            return;
        }
        let windows = self.coordinator.windows();
        if matches!(self.recovery.phase, Phase::Started(Mode::Recording))
            && windows.get(id).is_some_and(|w| {
                w.is_normal() && self.recovery.entries.get(&id).map(Entry::identity) != Some(win_id(w))
            })
        {
            let park = &self.park_table;
            self.recovery.record_into(windows, |w| park.is_parked_or_settling(w), &mut self.tokens, fx);
        }
    }
    pub(crate) fn recovery_record(&mut self, fx: &mut Vec<Effect>) {
        if self.logout_guard.is_burst_active(self.now) {
            return;
        }
        let park = &self.park_table;
        self.recovery.record_into(self.coordinator.windows(), |w| park.is_parked_or_settling(w), &mut self.tokens, fx);
    }
    pub(crate) fn recovery_timer(&mut self, id: TimerId, os: &dyn Observe, fx: &mut Vec<Effect>) {
        if id.kind == TimerKind::JournalSave && self.recovery.save == Some(id.token) {
            self.recovery.save = None;
            self.recovery_save(os, fx);
        } else if id.kind == TimerKind::RestorePoll
            && matches!(self.recovery.restore, Restore::Writing { deadline, .. } if deadline == id.token)
        {
            self.restore_after_write(os, fx);
        }
    }
    pub(crate) fn recovery_completed(&mut self, c: Completion, os: &dyn Observe, fx: &mut Vec<Effect>) {
        let Completion::File { id, result } = c else { return };
        if self.recovery.pending_writes.remove(&id) {
            match result {
                Ok(_) => self.recovery.last_write_error = None,
                Err(err) => {
                    fx.push(log(Level::Warning, format!("recovery: failed to write journal: {err}")));
                    self.recovery.last_write_error = Some(err);
                }
            }
            return;
        }
        if self.recovery.loading() == Some(id) {
            let (mode, restore) = match self.recovery.phase {
                Phase::Loading { mode, .. } => (mode, false),
                Phase::LoadingForRestore { mode, .. } => (mode, true),
                Phase::Unstarted(_) | Phase::Started(_) => return,
            };
            self.recovery.phase = Phase::Started(mode);
            if let Ok(FileReply::Contents(b)) = &result {
                let decoded = match decode_journal(b) {
                    Some(j) => Some(j),
                    None => {
                        if !b.is_empty() {
                            let corrupt_path = corrupt_journal_path(&self.recovery.path);
                            let wid = self.recovery_file_at(corrupt_path, FileOp::Write(b.clone()), fx);
                            self.recovery.pending_writes.insert(wid);
                        }
                        match salvage_journal(b) {
                            Some(j) => {
                                fx.push(log(
                                    Level::Warning,
                                    format!(
                                        "recovery: journal was corrupt; salvaged {} entries and quarantined raw file",
                                        j.windows.len()
                                    ),
                                ));
                                Some(j)
                            }
                            None => {
                                if !b.is_empty() {
                                    fx.push(log(
                                        Level::Warning,
                                        "recovery: journal was corrupt and unparseable; quarantined raw file".into(),
                                    ));
                                }
                                None
                            }
                        }
                    }
                };
                let cur_boot = os.boot_session_uuid();
                if let Some(j) = decoded.filter(|j| j.pid != os.own_pid().get()) {
                    if !boot_session_matches(j.boot_session_uuid.as_deref(), cur_boot.as_deref()) {
                        fx.push(log(
                            Level::Info,
                            "recovery: ignoring stale journal from a previous boot session".into(),
                        ));
                    } else {
                        let max_ws = self.config.workspaces.get();
                        let mut switched_displays: Vec<DisplayUuid> = Vec::new();
                        for (disp_str, &saved_ws) in &j.active_workspaces {
                            let uuid = DisplayUuid::new(disp_str.clone());
                            if saved_ws.get() <= max_ws
                                && self.virtual_ws.display_of(saved_ws) == Some(&uuid)
                                && !self.display_suspended(&uuid)
                                && self.active_workspace_on(&uuid) != Some(saved_ws)
                                && self.virtual_ws.switch(saved_ws).is_ok()
                                && !switched_displays.contains(&uuid)
                            {
                                switched_displays.push(uuid);
                            }
                        }
                        let displays = self.displays.displays().to_vec();
                        let mut loaded_ids: Vec<WindowId> = Vec::new();
                        let mut restored_ws: Vec<(WindowId, WorkspaceNumber)> = Vec::new();
                        for mut e in j.windows {
                            let Some(w) = e.window().and_then(|id| self.coordinator.windows().get(id)).cloned() else {
                                continue;
                            };
                            let launched = os
                                .app(w.pid)
                                .filter(|_| w.pid.get() == e.pid)
                                .and_then(|a| a.launched)
                                .map_or(JournalDate::DISTANT_PAST, JournalDate::from_wall);
                            if w.pid.get() != e.pid
                                || w.bundle_id.as_deref() != e.bundle_id.as_deref()
                                || launched > e.first_seen
                                || launched.partial_cmp(&e.first_seen).is_none()
                            {
                                fx.push(log(
                                    Level::Warning,
                                    format!("recovery: window {} is now another window, not restoring it", e.id),
                                ));
                                continue;
                            }
                            e.first_seen = JournalDate::from_wall(w.first_seen_wall);
                            if let Some(saved_ws) =
                                e.workspace.filter(|ws| ws.get() <= max_ws && self.virtual_ws.display_of(*ws).is_some())
                            {
                                restored_ws.push((w.id, saved_ws));
                            }
                            if !e.frame.is_null() && displays.iter().any(|d| intersects(d.frame, e.frame)) {
                                self.pre_park_frames.entry(w.id).or_insert(e.frame);
                            }
                            loaded_ids.push(w.id);
                            self.recovery.entries.insert(w.id, e);
                            self.recovery.carried.insert(w.id);
                        }
                        for (wid, saved_ws) in restored_ws {
                            let old_ws = self.virtual_ws.workspace_of(wid);
                            self.virtual_ws.assign_window(wid, saved_ws);
                            if let Some(Tracked::Tiling(Tile::Tiled { workspace, departing, tabs })) =
                                self.coordinator.tracked.get(&wid).cloned()
                                && workspace != saved_ws
                            {
                                self.migrate_tiled_window(wid, workspace, saved_ws, departing, tabs, true, os, fx);
                                if let Some(old) = old_ws {
                                    self.coordinator.mark_flush(old, FlushMode::Animate);
                                }
                            }
                            self.borders_mark_window(wid);
                        }
                        for wid in loaded_ids {
                            if self.virtual_ws.is_window_visible(wid) && !self.park_table.is_parked_or_settling(wid) {
                                self.pre_park_frames.remove(&wid);
                            }
                        }
                        if !switched_displays.is_empty() {
                            let single = (switched_displays.len() == 1).then(|| switched_displays.remove(0));
                            self.follow_own_switch_on(single, fx);
                            self.borders_workspaces_changed(fx);
                            self.ui_refresh(os, fx);
                        }
                        fx.push(log(
                            Level::Info,
                            format!(
                                "recovery: {} windows from the previous session (pid {}) can be restored",
                                self.recovery.carried.len(),
                                j.pid
                            ),
                        ));
                        self.recovery_save(os, fx);
                    }
                }
            }
            if mode == Mode::Recording {
                let park = &self.park_table;
                self.recovery.record_into(
                    self.coordinator.windows(),
                    |w| park.is_parked_or_settling(w),
                    &mut self.tokens,
                    fx,
                );
                if !restore {
                    self.rescue_stranded_parked_windows(os, fx);
                    self.park_hidden_workspaces(os, fx);
                }
            }
            if restore {
                self.recovery_restore(os, fx);
            }
        }
    }
}

#[cfg(test)]
#[cfg(feature = "sim")]
mod tests {
    use super::*;
    use crate::sim::{Driver, Op, WorldConfig};
    use gary_wm_types::Rect;
    use std::time::Duration;

    fn settle_for(d: &mut Driver, ms: u64) {
        let until = d.world.now.saturating_add(Duration::from_millis(ms));
        while d.world.now < until && d.deliver() {
            assert_eq!(d.wm.check_invariants(), Ok(()));
        }
    }

    #[test]
    fn recovery_completed_clears_pre_park_frames_for_visible_legacy_entries() {
        let mut d = Driver::new(WorldConfig::default());
        d.world.apply(Op::WriteConfig("workspaces = 2\n[animations]\nenabled = false\n".into()));
        d.world.apply(Op::GrantAccessibility);
        d.world.apply(Op::LaunchApp(Some("com.example.legacy".into())));
        d.world.apply(Op::OpenWindow(0, Rect::new(120.0, 120.0, 500.0, 350.0)));
        let wid = d.world.window_ids_sorted()[0];
        let pid = crate::ports::WindowServer::window(&d.world, wid).unwrap().unwrap().pid.get();

        let journal = JournalFile {
            pid: 9999,
            launched: JournalDate::from_wall(d.world.wall),
            boot_session_uuid: d.world.boot_session_uuid.clone(),
            active_workspaces: BTreeMap::new(),
            windows: vec![Entry {
                id: wid.get(),
                pid,
                bundle_id: Some("com.example.legacy".into()),
                first_seen: JournalDate::from_wall(d.world.wall),
                frame: Rect::new(120.0, 120.0, 500.0, 350.0),
                workspace: None,
            }],
        };
        let path = d.wm.recovery.path.clone();
        d.world.write_file(&path, encode_journal(&journal).unwrap());
        d.launch();
        settle_for(&mut d, 600);

        assert!(d.wm.virtual_ws.is_window_visible(wid));
        assert!(!d.wm.pre_park_frames.contains_key(&wid));
        assert_eq!(d.wm.check_invariants(), Ok(()));
    }

    #[test]
    fn disable_while_journal_loading_enters_loading_for_restore_and_busy_restore() {
        let mut d = Driver::new(WorldConfig::default());
        d.world.apply(Op::WriteConfig("workspaces = 2\n[animations]\nenabled = false\n".into()));
        d.world.apply(Op::GrantAccessibility);
        d.world.apply(Op::LaunchApp(Some("com.example.a".into())));
        d.world.apply(Op::OpenWindow(0, Rect::new(100.0, 100.0, 500.0, 400.0)));
        d.launch();
        // Before journal read completion arrives, recovery is still Loading.
        assert!(matches!(d.wm.recovery.phase, Phase::Loading { .. }));

        let cmd = d.command("enable off");
        assert!(matches!(d.wm.recovery.phase, Phase::LoadingForRestore { .. }));
        assert_eq!(d.wm.phase().owner(), Some(crate::root::BusyOwner::Restore));
        assert_eq!(d.wm.check_invariants(), Ok(()));

        settle_for(&mut d, 600);
        assert!(d.reply(cmd).is_some_and(crate::effect::Reply::is_ok));
        assert!(!d.wm.phase().is_busy());
        assert!(matches!(d.wm.recovery.phase, Phase::Started(Mode::Paused)));
        assert_eq!(d.wm.check_invariants(), Ok(()));
    }
}
