mod drag;
mod parking_ops;
mod tabs;
mod tracking;
use crate::cx::Cx;
use crate::displays::{area_of_with_insets, gaps_on};
use crate::effect::{Effect, Level, LogLine, Stamp, arm_timer, cancel_timer};
use crate::event::{Completion, SkyEvent, SkyKind};
use crate::frames::PendingWrite;
use crate::model::DisplayInfo;
use crate::ports::{Observe, RequestId};
use crate::root::Wm;
use crate::time::Instant;
use crate::timer::{TimerId, TimerKind, Token};
use crate::virtual_ws::ReconcileDelta;
use crate::windows::{RetirePolicy, TableInput, TableStep, Window, WindowTable};
pub use drag::Drag;
pub(crate) use drag::DragState;
use gary_wm_config::{AccordionOrientation, Config, LayoutKind, WorkspaceNumber};
use gary_wm_layout::{Container, LayoutMode, Workspace, WorkspaceSpec};
use gary_wm_types::{Orientation, Pid, WindowId};
pub(crate) use parking_ops::{clamp_into_display, clamp_to_display};
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;
pub use tabs::{Departing, GHOSTTY_SETTLE_CYCLES, TAB_HANDOFF_SETTLE, TabEligibility, Tile};
pub use tracking::{Classifier, Placement, RuleRun, Tracked};

pub const OVERVIEW_LEVEL: i32 = 19;
pub const SHOW_DESKTOP_LEVEL: i32 = 18;
pub const OVERVIEW_EXIT_SETTLE: Duration = Duration::from_millis(350);

/// Mission Control (layer 19) / Show Desktop (layer 18) overlay state machine.
///
/// States:
/// - `Closed` — no overlay active.
/// - `Open` — layer 18 or 19 display-sized overlay window is ordered in.
/// - `Settling(Token)` — overlay disappeared; layout stays paused and covers
///   remain cleared for [`OVERVIEW_EXIT_SETTLE`] (350 ms) until `OverviewSettle`
///   fires with the matching token.
///
/// Transitions:
/// - `(Closed, shown)` -> `Open` (mark dirty, gate -> `Overview`, cancel drag/follow, hide borders)
/// - `(Open, hidden)` -> `Settling(tok)` (arm `OverviewSettle` for 350 ms)
/// - `(Settling(tok), shown)` -> `Open` (cancel `OverviewSettle(tok)`)
/// - `(Settling(tok), timer(t))` if `t == tok` -> `Closed` (snap dirty, release gate, refresh borders/focus)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OverviewState {
    #[default]
    Closed,
    Open,
    Settling(Token),
}
impl OverviewState {
    #[must_use]
    pub const fn is_active(self) -> bool {
        !matches!(self, Self::Closed)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tiling {
    Off,
    On { since: Instant },
}
impl Tiling {
    pub const ON_AT_LAUNCH: Self = Self::On { since: Instant::from_nanos(0) };
    pub const fn is_on(self) -> bool {
        matches!(self, Self::On { .. })
    }
}
/// Pending layout flush mode for a dirty workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlushMode {
    /// Apply layout changes with spring animations if enabled.
    Animate,
    /// Snap windows directly to target frames without animating.
    Snap,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Coordinator {
    pub(crate) table: WindowTable,
    pub(crate) tracked: BTreeMap<WindowId, Tracked>,
    pub(crate) workspaces: BTreeMap<WorkspaceNumber, Workspace>,
    pub(crate) overview: OverviewState,
    pub(crate) pending_flush: BTreeMap<WorkspaceNumber, FlushMode>,
    pub(super) rescue_pid_hint: Option<Pid>,
    subscribed: bool,
}
impl Default for Coordinator {
    fn default() -> Self {
        Self {
            table: WindowTable::default(),
            tracked: BTreeMap::new(),
            workspaces: BTreeMap::new(),
            overview: OverviewState::Closed,
            pending_flush: BTreeMap::new(),
            rescue_pid_hint: None,
            subscribed: true,
        }
    }
}
impl Coordinator {
    pub const fn windows(&self) -> &WindowTable {
        &self.table
    }
    pub fn tracked_windows(&self) -> impl Iterator<Item = (WindowId, &Tracked)> {
        self.tracked.iter().map(|(&id, t)| (id, t))
    }
    pub fn placement(&self, id: WindowId) -> Option<Placement> {
        self.tracked.get(&id).and_then(Tracked::placement)
    }
    pub fn workspace_of(&self, id: WindowId) -> Option<WorkspaceNumber> {
        self.placement(id).and_then(|p| p.workspace)
    }
    pub fn workspace(&self, ws: WorkspaceNumber) -> Option<&Workspace> {
        self.workspaces.get(&ws)
    }
    pub const fn overview_active(&self) -> bool {
        self.overview.is_active()
    }
    pub const fn overview_state(&self) -> OverviewState {
        self.overview
    }
    pub fn is_floating(&self, id: WindowId) -> Option<bool> {
        match self.tracked.get(&id)? {
            Tracked::Settling { floating, .. } | Tracked::Classifying { deadline: Some(_), floating, .. } => {
                Some(floating.unwrap_or(true))
            }
            Tracked::Classifying { deadline: None, floating, .. } => *floating,
            other => other.placement().map(|p| p.floating),
        }
    }
    pub fn departing_deadline(&self, id: WindowId) -> Option<Instant> {
        match self.tracked.get(&id)? {
            Tracked::Tiling(Tile::Tiled { departing: Some(d), .. }) => Some(d.deadline),
            _ => None,
        }
    }
    pub fn layout_container(&self, id: WindowId) -> Option<(Container, Orientation)> {
        self.workspace(self.workspace_of(id)?)?.layout_container_of(id)
    }
    pub fn layout_name(&self, id: WindowId) -> String {
        let Some(ws) = self.workspace_of(id).and_then(|s| self.workspace(s)) else { return "floating".into() };
        let (Some(c), Some(axis)) = (ws.container_of(id), ws.container_axis_of(id)) else { return "floating".into() };
        if ws.fullscreen() == Some(id) {
            return "fullscreen".into();
        }
        format!(
            "{}{}",
            if axis == Orientation::Horizontal { "h_" } else { "v_" },
            if c.mode() == LayoutMode::Accordion { "accordion" } else { "tiles" }
        )
    }
    pub fn owns_request(&self, id: RequestId) -> bool {
        self.tracked.values().any(|t| matches!(t, Tracked::Classifying { request, .. } if *request == id))
    }
    pub(crate) fn mark_flush(&mut self, ws_num: WorkspaceNumber, mode: FlushMode) {
        self.pending_flush
            .entry(ws_num)
            .and_modify(|cur| {
                if mode == FlushMode::Snap {
                    *cur = FlushMode::Snap;
                }
            })
            .or_insert(mode);
    }
    pub(crate) fn mark_all_flush(&mut self, mode: FlushMode) {
        let keys: Vec<WorkspaceNumber> = self.workspaces.keys().copied().collect();
        for ws in keys {
            self.mark_flush(ws, mode);
        }
    }
    pub fn edit<T>(&mut self, ws_num: WorkspaceNumber, change: impl FnOnce(&mut Workspace) -> T) -> Option<T> {
        let ws = self.workspaces.get_mut(&ws_num)?;
        let before = ws.layout_arc();
        let out = change(ws);
        if ws.layout_arc().requires_pass(&before) {
            self.mark_flush(ws_num, FlushMode::Animate);
        }
        Some(out)
    }
    pub fn command_on<T>(&mut self, id: WindowId, change: impl FnOnce(&mut Workspace) -> T) -> Option<T> {
        let ws = self.workspace_of(id)?;
        self.edit(ws, |w| {
            w.focus(id);
            change(w)
        })
    }
}
impl Wm {
    pub(super) fn table_step(&mut self, input: TableInput, os: &dyn Observe) -> TableStep {
        let mut cx = Cx { now: self.now, wall: self.wall, os, config: &self.config, tokens: &mut self.tokens };
        let retire = if self.sleep_wake.retire_inaccessible_paused(self.now) {
            RetirePolicy::PauseInaccessible
        } else {
            RetirePolicy::Normal
        };
        self.coordinator.table.step_with_policy(&mut cx, input, retire)
    }
    pub(crate) fn coord_seed(&mut self, subscribed: bool, os: &dyn Observe, fx: &mut Vec<Effect>) {
        self.coordinator.subscribed = subscribed;
        if subscribed {
            let step = self.table_step(TableInput::Seed, os);
            fx.extend(step.effects);
            self.coord_update_overview(os, fx);
        }
    }
    pub(crate) fn coord_start_tiling(&mut self, os: &dyn Observe, fx: &mut Vec<Effect>) {
        if self.coordinator.subscribed {
            let ids: Vec<WindowId> = self.coordinator.table.ids().collect();
            for id in ids {
                if let Some(w) = self.coordinator.table.get(id).cloned() {
                    self.coord_track_window(&w, os, fx);
                }
            }
            self.sync_focus(os, fx);
        } else {
            self.coord_reconcile(os, fx);
        }
    }
    pub(crate) fn coord_window_server(&mut self, event: SkyEvent, os: &dyn Observe, fx: &mut Vec<Effect>) {
        let (kind, ev_pid, ev_win) = (event.kind, event.pid, event.window);
        let step = self.table_step(TableInput::Sky(event), os);
        let trigger_pid = ev_pid.or_else(|| ev_win.and_then(|wid| self.coordinator.table.get(wid).map(|w| w.pid)));
        let prev_hint = std::mem::replace(&mut self.coordinator.rescue_pid_hint, trigger_pid);
        self.coord_take_in(step, os, fx);
        if matches!(kind, SkyKind::WindowCreate | SkyKind::WindowUpdate | SkyKind::WindowUnhide) {
            self.rescue_offscreen_modals(os, fx);
        }
        self.coordinator.rescue_pid_hint = prev_hint;
    }
    pub(crate) fn coord_timer(&mut self, id: TimerId, os: &dyn Observe, fx: &mut Vec<Effect>) {
        match id.kind {
            TimerKind::MoveSettle(_) => {
                let step = self.table_step(TableInput::Timer(id), os);
                self.coord_take_in(step, os, fx);
            }
            TimerKind::ClassifyRetry(w) => self.coord_classify_retry(w, id.token, os, fx),
            TimerKind::TabRelease(w) => self.coord_tab_release(w, id.token, os, fx),
            TimerKind::OverviewSettle => self.coord_overview_settled(id.token, os, fx),
            TimerKind::ParkRestoreRetry(w) => self.park_restore_retry_tick(w, id.token, os, fx),
            _ => {}
        }
    }
    pub(crate) fn coord_completion(&mut self, c: &Completion, os: &dyn Observe, fx: &mut Vec<Effect>) {
        if let Completion::Ax { id, result } = c {
            self.coord_classified(*id, result, os, fx);
        }
    }
    pub(crate) fn coord_reconcile(&mut self, os: &dyn Observe, fx: &mut Vec<Effect>) {
        self.coord_configure_workspaces(fx);
        let step = self.table_step(TableInput::Reconcile, os);
        self.coord_take_in(step, os, fx);
        self.coord_retrack_needed(None, os, fx);
        self.coord_fit_to_displays(os, fx);
        self.coordinator.workspaces.retain(|ws, tree| self.virtual_ws.display_of(*ws).is_some() || !tree.is_empty());
        self.coordinator.mark_all_flush(FlushMode::Animate);
        if self.tiling().is_on() && !self.coordinator.overview_active() {
            self.park_hidden_workspaces(os, fx);
        }
        self.sync_focus(os, fx);
    }
    pub(crate) fn coord_reconcile_drift(&mut self, os: &dyn Observe, fx: &mut Vec<Effect>) {
        let check_frame =
            self.frames.running.is_none() && self.frames.in_flight.is_empty() && self.drag.dragging().is_none();
        let step = self.table_step(TableInput::ReconcileDrift { check_frame }, os);
        if step.published.is_empty() && step.effects.is_empty() {
            return;
        }
        self.coord_take_in(step, os, fx);
        self.coord_fit_to_displays(os, fx);
        if self.tiling().is_on() && !self.coordinator.overview_active() {
            self.park_hidden_workspaces(os, fx);
        }
        self.sync_focus(os, fx);
    }
    pub(crate) fn coord_reconcile_windows(
        &mut self,
        only: Option<Vec<WindowId>>,
        os: &dyn Observe,
        fx: &mut Vec<Effect>,
    ) {
        let retrack = only.clone();
        let step = self.table_step(only.map_or(TableInput::Reconcile, TableInput::ReconcileIds), os);
        self.coord_take_in(step, os, fx);
        self.coord_retrack_needed(retrack.as_deref(), os, fx);
    }
    fn needs_reconcile_track(&self, w: &Window) -> bool {
        if !w.is_normal() || self.is_excluded_native_space(w.space) || self.close_watch.is_closing(w.id) {
            return false;
        }
        let Some(ws) = self.virtual_ws.workspace_of(w.id) else {
            return true;
        };
        match self.coordinator.tracked.get(&w.id) {
            None
            | Some(
                Tracked::Settling { .. }
                | Tracked::Tiling(Tile::Untiled { .. } | Tile::Held { .. } | Tile::Tiled { departing: Some(_), .. }),
            ) => true,
            Some(Tracked::Tiling(Tile::Tiled { workspace, departing: None, .. })) => *workspace != ws || w.sticky,
            Some(Tracked::Classifying { .. } | Tracked::Floating { .. }) => false,
        }
    }
    fn coord_retrack_needed(&mut self, only: Option<&[WindowId]>, os: &dyn Observe, fx: &mut Vec<Effect>) {
        if !self.tiling().is_on() {
            return;
        }
        let mut candidates = Vec::new();
        match only {
            Some(ids) => {
                for &id in ids {
                    if self.coordinator.table.get(id).is_some_and(|w| self.needs_reconcile_track(w)) {
                        candidates.push(id);
                    }
                }
            }
            None => {
                for w in self.coordinator.table.iter() {
                    if self.needs_reconcile_track(w) {
                        candidates.push(w.id);
                    }
                }
            }
        }
        for id in candidates {
            if let Some(w) = self.coordinator.table.get(id).cloned() {
                self.coord_track_window(&w, os, fx);
            }
        }
    }
    #[expect(clippy::too_many_arguments, reason = "workspace migration context")]
    pub(crate) fn place_tiled_in_workspace(
        &mut self,
        wid: WindowId,
        to: WorkspaceNumber,
        departing: Option<Departing>,
        tabs: TabEligibility,
        snap_dest: bool,
        os: &dyn Observe,
        fx: &mut Vec<Effect>,
    ) -> bool {
        if self.ensure_workspace_tree(to, os, fx).is_some() {
            self.coordinator.edit(to, |ws| ws.insert(wid));
            self.coordinator.tracked.insert(wid, Tracked::Tiling(Tile::Tiled { workspace: to, departing, tabs }));
            if snap_dest {
                self.coordinator.mark_flush(to, FlushMode::Snap);
            }
            true
        } else {
            if let Some(d) = departing {
                cancel_timer(fx, TimerKind::TabRelease(wid), d.release);
            }
            self.coordinator.tracked.insert(wid, Tracked::Tiling(Tile::Untiled { tabs }));
            self.coord_settle_tabs(wid, os, fx);
            self.check_release_fallback(fx);
            false
        }
    }
    #[expect(clippy::too_many_arguments, reason = "workspace migration context")]
    pub(crate) fn migrate_tiled_window(
        &mut self,
        wid: WindowId,
        from: WorkspaceNumber,
        to: WorkspaceNumber,
        departing: Option<Departing>,
        tabs: TabEligibility,
        snap_dest: bool,
        os: &dyn Observe,
        fx: &mut Vec<Effect>,
    ) -> bool {
        self.coordinator.edit(from, |ws| ws.remove(wid));
        self.place_tiled_in_workspace(wid, to, departing, tabs, snap_dest, os, fx)
    }
    pub(crate) fn apply_reconcile_delta(
        &mut self,
        delta: ReconcileDelta,
        topology_changed: bool,
        os: &dyn Observe,
        fx: &mut Vec<Effect>,
    ) {
        self.covers_displays_rev = self.covers_displays_rev.wrapping_add(1);
        for (&wid, &(from, to)) in &delta.migrated_windows {
            if let Some(Tracked::Tiling(Tile::Tiled { workspace, departing, tabs })) =
                self.coordinator.tracked.get(&wid).cloned()
                && workspace == from
            {
                self.migrate_tiled_window(wid, from, to, departing, tabs, false, os, fx);
            }
        }
        let displays_empty = self.displays.displays().is_empty();
        let stale: Vec<_> = self
            .coordinator
            .workspaces
            .keys()
            .copied()
            .filter(|ws| {
                if displays_empty {
                    ws.get() > self.virtual_ws.workspace_count()
                } else {
                    self.virtual_ws.display_of(*ws).is_none()
                }
            })
            .collect();
        for ws in stale {
            let stranded: Vec<WindowId> = self
                .coordinator
                .tracked
                .iter()
                .filter_map(|(&wid, t)| match t {
                    Tracked::Tiling(Tile::Tiled { workspace, .. }) if *workspace == ws => Some(wid),
                    _ => None,
                })
                .collect();
            for wid in stranded {
                if self.drag.dragging() == Some(wid) {
                    self.drag_cancel(fx);
                }
                let tabs = if let Some(prev) = self.coordinator.tracked.get(&wid).cloned() {
                    tracking::cancel_timers(wid, &prev, fx);
                    prev.tab_eligibility()
                } else {
                    TabEligibility::Eligible
                };
                self.coordinator.tracked.insert(wid, Tracked::Tiling(Tile::Untiled { tabs }));
                self.coord_settle_tabs(wid, os, fx);
            }
            self.coordinator.workspaces.remove(&ws);
            self.coordinator.pending_flush.remove(&ws);
            self.frames_forget_workspace(ws, fx);
        }
        if topology_changed {
            self.coordinator.mark_all_flush(FlushMode::Snap);
        }
        self.coord_fit_to_displays(os, fx);
        if topology_changed || !delta.reassigned.is_empty() {
            self.carry_floats_with_workspaces(os, fx);
        }
        if self.drag.dragging().is_some_and(|w| !self.virtual_ws.is_window_visible(w)) {
            self.drag_cancel(fx);
        }
        for &ws in &delta.newly_visible {
            if self.coordinator.workspaces.contains_key(&ws) {
                self.coordinator.mark_flush(ws, FlushMode::Snap);
            }
            if let Some(display) = self.workspace_display(ws).cloned() {
                let wins = self.virtual_ws.windows_on(ws);
                self.show_workspace_windows(ws, &wins, &display, os, fx);
            }
        }
        let mut migrated_visible: BTreeMap<WorkspaceNumber, Vec<WindowId>> = BTreeMap::new();
        for (&wid, &(_, to)) in &delta.migrated_windows {
            if !delta.newly_visible.contains(&to) && self.virtual_ws.is_workspace_visible(to) {
                migrated_visible.entry(to).or_default().push(wid);
            }
        }
        for (ws, wins) in migrated_visible {
            if let Some(display) = self.workspace_display(ws).cloned() {
                self.show_workspace_windows(ws, &wins, &display, os, fx);
            }
        }
        for &ws in &delta.newly_hidden {
            self.frames_forget_workspace(ws, fx);
        }
        let mut to_park: BTreeSet<WorkspaceNumber> = delta.newly_hidden;
        for &ws in delta.reassigned.keys() {
            if !self.virtual_ws.is_workspace_visible(ws) {
                to_park.insert(ws);
            }
        }
        if topology_changed {
            for &ws in self.virtual_ws.workspaces().keys() {
                if !self.virtual_ws.is_workspace_visible(ws) {
                    to_park.insert(ws);
                }
            }
        }
        let park_batches: Vec<(Vec<WindowId>, DisplayInfo)> = to_park
            .into_iter()
            .filter_map(|ws| {
                let display = self.workspace_display(ws)?.clone();
                if self.display_suspended(&display.uuid) {
                    return None;
                }
                let wins = self.virtual_ws.windows_on(ws);
                (!wins.is_empty()).then_some((wins, display))
            })
            .collect();
        if !park_batches.is_empty() {
            self.park_workspaces_batch(park_batches, topology_changed, os, fx);
        }
        self.sync_focus(os, fx);
    }
    pub(crate) fn coord_update_config(&mut self, prev: &Config, os: &dyn Observe, fx: &mut Vec<Effect>) -> bool {
        let retrack = self.config.requires_retrack(prev);
        let refit = self.config.requires_refit(prev);
        if retrack {
            self.coord_configure_workspaces(fx);
            let ids: Vec<WindowId> = self.coordinator.table.ids().collect();
            for id in ids {
                if let Some(w) = self.coordinator.table.get(id).cloned() {
                    self.coord_track_window(&w, os, fx);
                }
            }
        }
        if retrack || refit {
            self.coord_fit_to_displays(os, fx);
        }
        if retrack {
            self.coordinator.mark_all_flush(FlushMode::Animate);
        }
        retrack || refit
    }
    pub(crate) fn coord_tiling_changed(&mut self, os: &dyn Observe, fx: &mut Vec<Effect>) {
        if self.tiling().is_on() {
            self.coord_reconcile(os, fx);
        }
    }
    pub(crate) fn flush(&mut self, os: &dyn Observe, fx: &mut Vec<Effect>) {
        if self.coordinator.pending_flush.is_empty()
            || !self.lifecycle.started()
            || self.recovery.mode().is_none()
            || self.layout_paused()
        {
            return;
        }
        let mut ready = Vec::new();
        self.coordinator.pending_flush.retain(|&ws, &mut mode| {
            if !self.coordinator.workspaces.contains_key(&ws) {
                return false;
            }
            if self.virtual_ws.is_workspace_visible(ws) {
                ready.push((ws, mode));
                return false;
            }
            true
        });
        if !self.tiling().is_on() {
            return;
        }
        for (ws, mode) in ready {
            self.flush_workspace_with_mode(ws, mode, os, fx);
        }
    }
    pub(crate) fn flush_workspace(&mut self, ws_num: WorkspaceNumber, os: &dyn Observe, fx: &mut Vec<Effect>) {
        if !self.lifecycle.started()
            || self.recovery.mode().is_none()
            || self.layout_paused()
            || !self.tiling().is_on()
            || !self.virtual_ws.is_workspace_visible(ws_num)
        {
            return;
        }
        let mode = self.coordinator.pending_flush.remove(&ws_num).unwrap_or(FlushMode::Animate);
        self.flush_workspace_with_mode(ws_num, mode, os, fx);
    }
    fn flush_workspace_with_mode(
        &mut self,
        ws_num: WorkspaceNumber,
        mode: FlushMode,
        os: &dyn Observe,
        fx: &mut Vec<Effect>,
    ) {
        let Some(ws) = self.coordinator.workspace(ws_num) else { return };
        let sizes = self.workspace_minimum_sizes(ws);
        if let Some(ws) = self.coordinator.workspaces.get_mut(&ws_num) {
            let _ = ws.set_minimum_sizes(sizes).ok();
        }
        let Some(ws) = self.coordinator.workspace(ws_num) else { return };
        let drag = self.drag.dragging();
        let layout = ws.layout_arc_excluding(drag);
        let front = ws.focused().filter(|f| Some(*f) != drag);
        for (&wid, &target) in &layout.frames {
            if self.park_table.is_parked_or_settling(wid)
                || self.park_table.is_restore_stalled(wid)
                || matches!(self.park_table.state(wid), Some(crate::parking::ParkState::Restoring { .. }))
            {
                let _ = self.begin_unpark(wid, target, fx);
            }
            self.pre_park_frames.remove(&wid);
        }
        let t = self.coordinator.windows();
        let pids = layout.order.iter().filter_map(|id| t.get(*id).map(|w| (*id, w.pid))).collect();
        let starts = if mode == FlushMode::Snap || !self.config.animations.enabled {
            BTreeMap::new()
        } else {
            layout.order.iter().filter_map(|id| t.get(*id).map(|w| (*id, w.frame))).collect()
        };
        self.frames_apply(PendingWrite { workspace: ws_num, layout, pids, front }, starts, mode, os, fx);
    }
    pub(crate) fn ensure_workspace_tree(
        &mut self,
        ws_num: WorkspaceNumber,
        os: &dyn Observe,
        fx: &mut Vec<Effect>,
    ) -> Option<WorkspaceNumber> {
        let d = self.workspace_display(ws_num)?.clone();
        if self.display_suspended(&d.uuid) || !self.config.default_tiling {
            return None;
        }
        if let std::collections::btree_map::Entry::Vacant(slot) = self.coordinator.workspaces.entry(ws_num) {
            let cfg = &self.config;
            let spec = WorkspaceSpec::new(area_of_with_insets(&d, os.dock().autohide, &cfg.gary_insets, os))
                .gaps(gaps_on(cfg, &self.displays, &d))
                .accordion_padding(cfg.accordion.padding as f64)
                .auto_orient_accordions(cfg.accordion.orientation == AccordionOrientation::Auto)
                .default_layout(default_layout(cfg));
            match Workspace::new(spec) {
                Ok(mut ws) => {
                    apply_widths(&mut ws, cfg, ws_num, fx);
                    slot.insert(ws);
                }
                Err(e) => refused(fx, "a new tree", ws_num, &e),
            }
        }
        self.coordinator.workspaces.contains_key(&ws_num).then_some(ws_num)
    }
    pub(super) fn coord_key_of(
        &mut self,
        w: &Window,
        os: &dyn Observe,
        fx: &mut Vec<Effect>,
    ) -> Option<WorkspaceNumber> {
        if self.is_excluded_native_space(w.space) || self.close_watch.is_closing(w.id) {
            return None;
        }
        let ws = self.virtual_ws.workspace_of(w.id)?;
        self.ensure_workspace_tree(ws, os, fx)
    }
    fn coord_configure_workspaces(&mut self, fx: &mut Vec<Effect>) {
        let cfg = &self.config;
        for (&ws_num, ws) in &mut self.coordinator.workspaces {
            if let Err(e) = ws.set_accordion_padding(cfg.accordion.padding as f64) {
                refused(fx, "accordion padding", ws_num, &e);
            }
            ws.set_auto_orient_accordions(cfg.accordion.orientation == AccordionOrientation::Auto);
            apply_widths(ws, cfg, ws_num, fx);
            let mode = default_layout(cfg);
            if ws.default_layout() != mode {
                ws.set_default_layout(mode);
            }
        }
    }
    pub(crate) fn coord_fit_workspace(
        &mut self,
        ws_num: WorkspaceNumber,
        d: &DisplayInfo,
        autohide: bool,
        os: &dyn Observe,
        fx: &mut Vec<Effect>,
    ) {
        let (bounds, gaps) =
            (area_of_with_insets(d, autohide, &self.config.gary_insets, os), gaps_on(&self.config, &self.displays, d));
        if self.coordinator.workspaces.get(&ws_num).is_none_or(|w| w.bounds() == bounds && w.gaps() == gaps) {
            return;
        }
        let mut errs = Vec::new();
        self.coordinator.edit(ws_num, |w| {
            if let Err(e) = w.set_bounds(bounds) {
                errs.push(e);
            }
            if let Err(e) = w.set_gaps(gaps) {
                errs.push(e);
            }
        });
        for e in errs {
            refused(fx, "fit", ws_num, &e);
        }
    }
    pub(crate) fn coord_fit_to_displays(&mut self, os: &dyn Observe, fx: &mut Vec<Effect>) {
        let autohide = os.dock().autohide;
        for ws_num in self.coordinator.workspaces.keys().copied().collect::<Vec<_>>() {
            let Some(d) = self.workspace_display(ws_num).cloned() else { continue };
            self.coord_fit_workspace(ws_num, &d, autohide, os, fx);
        }
    }
    pub(super) fn coord_update_overview(&mut self, os: &dyn Observe, fx: &mut Vec<Effect>) {
        let screens = os.screen_sizes();
        let showing = self.coordinator.table.iter().any(|w| {
            (w.is_window_manager() || w.is_dock())
                && matches!(w.level, SHOW_DESKTOP_LEVEL | OVERVIEW_LEVEL)
                && w.ordered_in
                && screens
                    .iter()
                    .any(|s| (s.width - w.frame.width()).abs() < 2.0 && (s.height - w.frame.height()).abs() < 2.0)
        });
        match (self.coordinator.overview, showing) {
            (OverviewState::Closed, true) => {
                self.coordinator.overview = OverviewState::Open;
                self.close_watch_reset(os, fx);
                self.coordinator.mark_all_flush(FlushMode::Animate);
                self.frames_sync_gate(true, fx);
                self.cancel_all_park_restore_retries(fx);
                self.drag_cancel(fx);
                self.follow_clear_pending(fx);
                self.borders_overview(os, fx);
            }
            (OverviewState::Settling(tok), true) => {
                cancel_timer(fx, TimerKind::OverviewSettle, tok);
                self.coordinator.overview = OverviewState::Open;
            }
            (OverviewState::Open, false) => {
                let tok = arm_timer(&mut self.tokens, fx, TimerKind::OverviewSettle, OVERVIEW_EXIT_SETTLE);
                self.coordinator.overview = OverviewState::Settling(tok);
            }
            (OverviewState::Closed, false) | (OverviewState::Open, true) | (OverviewState::Settling(_), false) => {}
        }
    }
    pub(super) fn coord_overview_settled(&mut self, tok: Token, os: &dyn Observe, fx: &mut Vec<Effect>) {
        if self.coordinator.overview != OverviewState::Settling(tok) {
            return;
        }
        self.coordinator.overview = OverviewState::Closed;
        for mode in self.coordinator.pending_flush.values_mut() {
            *mode = FlushMode::Snap;
        }
        self.frames_sync_gate(false, fx);
        self.park_hidden_workspaces_reassert(os, fx);
        self.show_parked_visible_workspaces(os, fx);
        self.borders_overview(os, fx);
        self.sync_focus(os, fx);
    }
    pub(super) fn coord_take_in(&mut self, step: TableStep, os: &dyn Observe, fx: &mut Vec<Effect>) {
        fx.extend(step.effects);
        for event in step.published {
            self.coord_handle(event, os, fx);
        }
    }
    pub(super) fn recover_frame(&mut self, os: &dyn Observe, id: WindowId) {
        if !self.enablement.is_enabled() || self.layout_paused() || self.park_table.state(id).is_some() {
            return;
        }
        let Some(ws) = self.coordinator.placement(id).filter(|p| !p.floating).and_then(|p| p.workspace) else {
            return;
        };
        if !self.virtual_ws.is_workspace_visible(ws) {
            return;
        }
        let Some(tile) = self.coordinator.workspace(ws).and_then(|ws| ws.layout_arc().frames.get(&id).copied()) else {
            return;
        };
        let frame =
            self.coordinator.windows().get(id).map_or_else(|| os.window_frame(id).ok().flatten(), |x| Some(x.frame));
        if self.frames.recover_frame(ws, id, tile, frame, os.left_button_down() || self.drag.dragging().is_some()) {
            self.coordinator.mark_flush(ws, FlushMode::Snap);
        }
    }
}
fn default_layout(cfg: &Config) -> LayoutMode {
    if cfg.default_layout == LayoutKind::Accordion { LayoutMode::Accordion } else { LayoutMode::Tiles }
}
fn apply_widths(ws: &mut Workspace, cfg: &Config, ws_num: WorkspaceNumber, fx: &mut Vec<Effect>) {
    if let Err(e) = ws.set_fullscreen_width(cfg.fullscreen_width.get()) {
        refused(fx, "fullscreen width", ws_num, &e);
    }
    if let Err(e) = ws.set_lone_window_width(Some(cfg.lone_window_share().get())) {
        refused(fx, "lone window width", ws_num, &e);
    }
}
fn refused(fx: &mut Vec<Effect>, what: &str, ws_num: WorkspaceNumber, err: &dyn std::fmt::Display) {
    fx.push(Effect::Log(LogLine {
        level: Level::Warning,
        message: format!("coordinator: {what} of workspace {ws_num} refused: {err}"),
        stamp: Stamp::Plain,
    }));
}

#[cfg(test)]
#[cfg(feature = "sim")]
mod tests {
    use super::OverviewState;
    use crate::parking::ParkState;
    use crate::sim::{AxMode, Driver, Fault, Op, WorldConfig};
    use gary_wm_types::Rect;
    use std::time::Duration;

    fn settle(d: &mut Driver, budget: Duration) {
        let deadline = d.world.now.saturating_add(budget);
        for _ in 0..2000 {
            let Some(due) = d.world.outbox.iter().map(|e| e.due).min() else { break };
            if due > deadline || !d.deliver() {
                break;
            }
        }
    }

    #[test]
    fn overview_settle_unparks_newly_visible_and_parks_newly_hidden_workspaces() {
        let cfg = "workspaces = 2\n[workspace-to-display]\n2 = 'secondary'\n";
        let mut d = Driver::new(WorldConfig::default());
        d.world.apply(Op::WriteConfig(cfg.into()));
        d.world.apply(Op::GrantAccessibility);
        d.launch();
        settle(&mut d, Duration::from_secs(1));

        d.world.apply(Op::LaunchApp(Some("com.test.app".into())));
        d.world.apply(Op::OpenWindow(0, Rect::new(40.0, 60.0, 500.0, 400.0)));
        d.world.apply(Op::OpenWindow(0, Rect::new(80.0, 90.0, 500.0, 400.0)));
        settle(&mut d, Duration::from_secs(1));
        let wins = d.world.window_ids_sorted();
        let w2 = *wins.last().expect("second window");
        d.command("move-window-to-workspace 2");
        settle(&mut d, Duration::from_secs(1));
        assert!(d.wm.park_table().is_parked_or_settling(w2));

        // Open Mission Control, then connect secondary display so workspace 2 becomes newly visible while paused.
        d.world.apply(Op::MissionControl(true));
        settle(&mut d, Duration::from_millis(200));
        assert_eq!(d.wm.coordinator().overview_state(), OverviewState::Open);

        d.world.apply(Op::ConnectDisplay(Rect::new(1512.0, 0.0, 1920.0, 1080.0)));
        settle(&mut d, Duration::from_millis(200));
        assert!(d.wm.park_table().is_parked_or_settling(w2));

        // Exit Mission Control and wait past OVERVIEW_EXIT_SETTLE: w2 must be unparked onto display 2.
        d.world.apply(Op::MissionControl(false));
        settle(&mut d, Duration::from_secs(2));
        assert_eq!(d.wm.coordinator().overview_state(), OverviewState::Closed);
        assert!(!d.wm.park_table().is_parked_or_settling(w2));
        assert_eq!(d.wm.check_invariants(), Ok(()));

        // Now open Mission Control again and disconnect display 2 so workspace 2 becomes newly hidden while paused.
        d.world.apply(Op::MissionControl(true));
        settle(&mut d, Duration::from_millis(200));
        assert_eq!(d.wm.coordinator().overview_state(), OverviewState::Open);

        d.world.apply(Op::DisconnectDisplay(1));
        settle(&mut d, Duration::from_millis(200));
        assert!(!d.wm.park_table().is_parked_or_settling(w2));

        // Exit Mission Control and wait past OVERVIEW_EXIT_SETTLE: w2 must be parked.
        d.world.apply(Op::MissionControl(false));
        settle(&mut d, Duration::from_secs(2));
        assert_eq!(d.wm.coordinator().overview_state(), OverviewState::Closed);
        assert!(d.wm.park_table().is_parked_or_settling(w2));
        assert_eq!(d.wm.check_invariants(), Ok(()));
    }

    #[test]
    fn overview_settle_reparks_settling_window_whose_park_pass_was_cancelled() {
        let mut d = Driver::new(WorldConfig::default());
        d.world.apply(Op::WriteConfig("workspaces = 2\n".into()));
        d.world.apply(Op::GrantAccessibility);
        d.launch();
        settle(&mut d, Duration::from_secs(1));

        d.world.apply(Op::LaunchApp(Some("com.test.app".into())));
        d.world.apply(Op::OpenWindow(0, Rect::new(40.0, 60.0, 500.0, 400.0)));
        d.world.apply(Op::OpenWindow(0, Rect::new(80.0, 90.0, 500.0, 400.0)));
        settle(&mut d, Duration::from_secs(1));
        let w2 = *d.world.window_ids_sorted().last().expect("second window");
        let on_screen = d.wm.coordinator().windows().get(w2).expect("tracked window").frame;

        // Time out AX so the initial park pass leaves w2 Settling on-screen, then open Mission Control
        // while it is still Settling so the frame gate cancels the in-flight park pass.
        d.world.apply(Op::Inject(Fault::AppAx(0, AxMode::TimesOut)));
        d.command("move-window-to-workspace 2");
        assert!(matches!(d.wm.park_table().state(w2), Some(ParkState::Settling { .. })));

        d.world.apply(Op::MissionControl(true));
        d.world.apply(Op::Inject(Fault::AppAx(0, AxMode::Responsive)));
        settle(&mut d, Duration::from_millis(200));
        assert_eq!(d.wm.coordinator().overview_state(), OverviewState::Open);
        assert!(matches!(d.wm.park_table().state(w2), Some(ParkState::Settling { .. })));
        assert!(d.wm.coordinator().windows().get(w2).expect("w2").frame.is_close(on_screen, 2.0));

        // Exiting Mission Control must re-park w2 off-screen instead of skipping it as Settling.
        d.world.apply(Op::MissionControl(false));
        settle(&mut d, Duration::from_secs(2));
        assert_eq!(d.wm.coordinator().overview_state(), OverviewState::Closed);
        assert!(matches!(d.wm.park_table().state(w2), Some(ParkState::Parked { .. })));
        assert!(!d.wm.coordinator().windows().get(w2).expect("w2").frame.is_close(on_screen, 2.0));
        assert_eq!(d.wm.check_invariants(), Ok(()));
    }

    #[test]
    fn launch_while_mission_control_open_starts_in_overview() {
        let mut d = Driver::new(WorldConfig::default());
        d.world.apply(Op::WriteConfig("workspaces = 2\n[borders]\nwidth = 3\n[animations]\nenabled = false\n".into()));
        d.world.apply(Op::LaunchApp(Some("com.test.app".into())));
        d.world.apply(Op::OpenWindow(0, Rect::new(40.0, 60.0, 500.0, 400.0)));
        d.world.apply(Op::MissionControl(true));
        d.launch();
        settle(&mut d, Duration::from_millis(500));

        assert_eq!(d.wm.coordinator().overview_state(), OverviewState::Open);
        assert!(d.world.borders.values().all(|(_, shown)| shown.is_none()));
        let sw = d.command("workspace 2");
        assert!(matches!(d.reply(sw), Some(crate::effect::Reply::Error(msg)) if msg.contains("Mission Control")));
        assert_eq!(d.wm.check_invariants(), Ok(()));

        d.world.apply(Op::MissionControl(false));
        settle(&mut d, Duration::from_secs(2));
        assert_eq!(d.wm.coordinator().overview_state(), OverviewState::Closed);
        let sw2 = d.command("workspace 2");
        assert!(d.reply(sw2).is_some_and(crate::effect::Reply::is_ok));
        assert_eq!(d.wm.check_invariants(), Ok(()));
    }
}
