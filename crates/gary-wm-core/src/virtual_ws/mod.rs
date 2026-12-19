mod invariants;

use crate::model::{DisplayInfo, DisplayUuid, SpaceKind};
use gary_wm_config::{Config, Monitor, PlanDisplay, WorkspaceNumber, WorkspacePlan};
use gary_wm_types::{SpaceId, WindowId};
use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::fmt;

/// Active and previous virtual workspace assignment on a single display.
///
/// Makes illegal combinations (`active == None && previous.is_some()` or
/// `active == previous`) unrepresentable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DisplayWorkspaces {
    /// No workspaces are currently assigned to this display.
    #[default]
    Empty,
    /// One active workspace, with no previous workspace recorded on this display.
    Single(WorkspaceNumber),
    /// An active workspace and a distinct previous workspace on this display.
    Pair { active: WorkspaceNumber, previous: WorkspaceNumber },
}

impl DisplayWorkspaces {
    /// Returns the currently active workspace on this display, if any.
    #[must_use]
    pub const fn active(self) -> Option<WorkspaceNumber> {
        match self {
            Self::Empty => None,
            Self::Single(ws) | Self::Pair { active: ws, .. } => Some(ws),
        }
    }

    /// Returns the previous workspace on this display, if any.
    #[must_use]
    pub const fn previous(self) -> Option<WorkspaceNumber> {
        match self {
            Self::Empty | Self::Single(_) => None,
            Self::Pair { previous, .. } => Some(previous),
        }
    }

    /// Constructs a valid `DisplayWorkspaces` from optional `active` and
    /// `previous`, discarding `previous` when `active` is `None` or equal to
    /// `previous`.
    #[must_use]
    pub const fn from_parts(active: Option<WorkspaceNumber>, previous: Option<WorkspaceNumber>) -> Self {
        match (active, previous) {
            (None, _) => Self::Empty,
            (Some(a), Some(p)) if a.get() != p.get() => Self::Pair { active: a, previous: p },
            (Some(a), _) => Self::Single(a),
        }
    }
}

/// Reason why virtual workspace switching and parking are suspended on a display.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DisplaySuspension {
    /// Display is on its primary/home native `SpaceKind::User` Space.
    #[default]
    None,
    /// Display is showing a native macOS `SpaceKind::Fullscreen` Space.
    Fullscreen,
    /// Display is showing a non-primary native `SpaceKind::User` Space other
    /// than its recorded home Space.
    NonPrimarySpace,
}

/// Per-display virtual workspace state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DisplayWorkspaceState {
    /// Active and previous virtual workspaces assigned to this display.
    pub workspaces: DisplayWorkspaces,
    /// Native macOS Space suspension state for this display.
    pub suspension: DisplaySuspension,
}

impl DisplayWorkspaceState {
    /// Returns the currently active virtual workspace on this display, if any.
    #[must_use]
    pub const fn active(&self) -> Option<WorkspaceNumber> {
        self.workspaces.active()
    }

    /// Returns the previous active workspace on this display, if any.
    #[must_use]
    pub const fn previous(&self) -> Option<WorkspaceNumber> {
        self.workspaces.previous()
    }

    /// Returns whether virtual workspaces on this display are suspended (native
    /// fullscreen or a non-primary native Desktop Space).
    #[must_use]
    pub const fn is_suspended(&self) -> bool {
        !matches!(self.suspension, DisplaySuspension::None)
    }

    /// Returns whether this display is currently showing a native fullscreen Space.
    #[must_use]
    pub const fn is_fullscreen(&self) -> bool {
        matches!(self.suspension, DisplaySuspension::Fullscreen)
    }

    /// Returns whether this display is currently on a non-primary native Desktop Space.
    #[must_use]
    pub const fn is_non_primary_space(&self) -> bool {
        matches!(self.suspension, DisplaySuspension::NonPrimarySpace)
    }
}

/// Errors returned by virtual workspace switching and window moves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SwitchError {
    /// Target workspace does not exist in the current topology.
    UnknownWorkspace(WorkspaceNumber),
    /// Target workspace lives on a display currently showing a native macOS
    /// fullscreen Space.
    DisplayInFullscreen(DisplayUuid),
    /// Target workspace lives on a display currently showing a secondary native
    /// Desktop Space other than its home Space.
    DisplayOnOtherSpace(DisplayUuid),
    /// `workspace-back-and-forth` was requested before switching between two
    /// distinct workspaces.
    NoPreviousWorkspace,
}

impl fmt::Display for SwitchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownWorkspace(ws) => write!(f, "unknown workspace {ws}"),
            Self::DisplayInFullscreen(disp) => {
                write!(f, "display {disp} is currently in native fullscreen")
            }
            Self::DisplayOnOtherSpace(disp) => {
                write!(f, "display {disp} is on another native Desktop Space")
            }
            Self::NoPreviousWorkspace => f.write_str("no previous workspace to switch back to"),
        }
    }
}

impl Error for SwitchError {}

/// Result of switching to a virtual workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwitchOutcome {
    /// Display hosting the target workspace.
    pub display: DisplayUuid,
    /// Workspace previously active on `display`, if any.
    pub from: Option<WorkspaceNumber>,
    /// Workspace now active on `display`.
    pub to: WorkspaceNumber,
    /// Windows belonging to `to` that should be shown (ordered before `park`).
    pub show: Vec<WindowId>,
    /// Windows belonging to `from` that should be parked.
    pub park: Vec<WindowId>,
}

/// Result of moving a managed window to another virtual workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MoveOutcome {
    /// Moved window identifier.
    pub window: WindowId,
    /// Workspace the window previously belonged to, if any.
    pub from: Option<WorkspaceNumber>,
    /// Destination workspace.
    pub to: WorkspaceNumber,
    /// Whether the window was visible before the move.
    pub was_visible: bool,
    /// Whether the window is visible after the move.
    pub now_visible: bool,
}

/// Summary of changes produced by [`VirtualWorkspaces::reconcile_displays`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ReconcileDelta {
    /// Workspaces whose display assignment changed: `ws -> (old_display, new_display)`.
    pub reassigned: BTreeMap<WorkspaceNumber, (Option<DisplayUuid>, DisplayUuid)>,
    /// Workspaces that became visible (active on a non-suspended display).
    pub newly_visible: BTreeSet<WorkspaceNumber>,
    /// Workspaces that were previously visible and are no longer visible.
    pub newly_hidden: BTreeSet<WorkspaceNumber>,
    /// Workspaces newly orphaned because their assigned display disconnected:
    /// `ws -> original_display`.
    pub orphaned: BTreeMap<WorkspaceNumber, DisplayUuid>,
    /// Workspaces restored to their original display upon reconnection:
    /// `ws -> restored_display`.
    pub restored: BTreeMap<WorkspaceNumber, DisplayUuid>,
    /// Windows migrated because their workspace exceeded a shrunk workspace
    /// count: `window -> (from, to)`.
    pub migrated_windows: BTreeMap<WindowId, (WorkspaceNumber, WorkspaceNumber)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum FocusHistory {
    #[default]
    Empty,
    Single(WorkspaceNumber),
    Pair {
        current: WorkspaceNumber,
        previous: WorkspaceNumber,
    },
}

/// Immutable snapshot of [`VirtualWorkspaces`] for atomic rollback.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VirtualWorkspacesSnapshot(VirtualWorkspaces);

/// Explicit state machine managing virtual workspace topology, per-display
/// active/previous/suspension state, primary native Space tracking, window
/// membership, orphan restoration on display replug (including across transient
/// 0-display glitches), and cross-display `workspace-back-and-forth`.
///
/// States:
/// - `workspaces`: `1..=workspace_count` -> connected home display (empty when no display is connected)
/// - `displays`: per-display `{ workspaces, suspension }`
/// - `home_spaces`: per-display recorded primary `SpaceKind::User` Space
/// - `orphaned_from`: displaced workspaces -> original disconnected display UUID
/// - `membership`: managed window -> owning workspace
/// - `focus`: `Empty | Single(ws) | Pair { current, previous }` (`current != previous`)
///
/// Operations:
/// - `reconcile_displays(displays, config)` -> recomputes display homes, tracks/restores orphans
///   (preserving `orphaned_from` across transient 0-display glitches), updates native fullscreen
///   and non-primary Desktop Space suspension, preserves valid actives, migrates windows past
///   shrunk counts
/// - `switch(target)` -> refuses on `UnknownWorkspace`, `DisplayInFullscreen`, or
///   `DisplayOnOtherSpace`; updates active/previous and global focus history; returns
///   show-before-park window lists
/// - `back_and_forth()` -> switches to global previous workspace if `Pair`
/// - `step_on_display(display, forward)` -> non-wrapping prev/next workspace on `display`
/// - `assign_window` / `move_window` / `remove_window` -> manage window workspace ownership
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VirtualWorkspaces {
    pub(super) workspace_count: u64,
    pub(super) workspaces: BTreeMap<WorkspaceNumber, DisplayUuid>,
    pub(super) orphaned_from: BTreeMap<WorkspaceNumber, DisplayUuid>,
    pub(super) displays: BTreeMap<DisplayUuid, DisplayWorkspaceState>,
    pub(super) home_spaces: BTreeMap<DisplayUuid, SpaceId>,
    pub(super) membership: BTreeMap<WindowId, WorkspaceNumber>,
    pub(super) focus: FocusHistory,
}

fn resolve_home_space(prev_home: Option<SpaceId>, display: &DisplayInfo) -> Option<SpaceId> {
    prev_home
        .filter(|&sid| display.spaces.iter().any(|s| s.id == sid && s.kind == SpaceKind::User))
        .or_else(|| {
            display.current.filter(|&cur| display.spaces.iter().any(|s| s.id == cur && s.kind == SpaceKind::User))
        })
        .or_else(|| display.spaces.iter().find(|s| s.kind == SpaceKind::User).map(|s| s.id))
}

fn display_suspension(display: &DisplayInfo, home_space: Option<SpaceId>) -> DisplaySuspension {
    let Some(cur) = display.current else {
        return DisplaySuspension::None;
    };
    let cur_kind = display.spaces.iter().find(|s| s.id == cur).map(|s| s.kind);
    match cur_kind {
        Some(SpaceKind::Fullscreen) => DisplaySuspension::Fullscreen,
        Some(SpaceKind::User) if home_space.is_some_and(|h| h != cur) => DisplaySuspension::NonPrimarySpace,
        _ => DisplaySuspension::None,
    }
}

fn dedup_displays(displays: &[DisplayInfo]) -> Vec<&DisplayInfo> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::with_capacity(displays.len());
    for d in displays {
        if seen.insert(d.uuid.clone()) {
            out.push(d);
        }
    }
    out
}

fn to_plan_displays(displays: &[&DisplayInfo]) -> Vec<PlanDisplay> {
    let count = displays.len();
    displays
        .iter()
        .map(|d| PlanDisplay { uuid: d.uuid.to_string(), monitor: Monitor::new(d.name.clone(), d.main, count) })
        .collect()
}

impl VirtualWorkspaces {
    /// Creates an empty virtual workspace table with no connected displays.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the configured workspace count from the most recent reconciliation.
    #[must_use]
    pub const fn workspace_count(&self) -> u64 {
        self.workspace_count
    }

    /// Returns the map from workspace number to its current home display.
    #[must_use]
    pub const fn workspaces(&self) -> &BTreeMap<WorkspaceNumber, DisplayUuid> {
        &self.workspaces
    }

    /// Returns the map of workspaces displaced from a disconnected display.
    #[must_use]
    pub const fn orphaned_from(&self) -> &BTreeMap<WorkspaceNumber, DisplayUuid> {
        &self.orphaned_from
    }

    /// Returns the per-display workspace state map.
    #[must_use]
    pub const fn displays(&self) -> &BTreeMap<DisplayUuid, DisplayWorkspaceState> {
        &self.displays
    }

    /// Returns the recorded primary native `SpaceKind::User` Space for `display`, if known.
    #[must_use]
    pub fn home_space(&self, display: &DisplayUuid) -> Option<SpaceId> {
        self.home_spaces.get(display).copied()
    }

    /// Returns the home display currently hosting `ws`.
    #[must_use]
    pub fn display_of(&self, ws: WorkspaceNumber) -> Option<&DisplayUuid> {
        self.workspaces.get(&ws)
    }

    /// Returns the state for a connected `display`.
    #[must_use]
    pub fn display_state(&self, display: &DisplayUuid) -> Option<&DisplayWorkspaceState> {
        self.displays.get(display)
    }

    /// Returns the owning workspace of `window`, if managed.
    #[must_use]
    pub fn workspace_of(&self, window: WindowId) -> Option<WorkspaceNumber> {
        self.membership.get(&window).copied()
    }

    /// Returns the sorted workspace numbers currently assigned to `display`.
    #[must_use]
    pub fn workspaces_on(&self, display: &DisplayUuid) -> Vec<WorkspaceNumber> {
        self.workspaces.iter().filter_map(|(&ws, d)| (d == display).then_some(ws)).collect()
    }

    /// Returns the global `(current, previous)` workspace pair for
    /// `workspace-back-and-forth`, if at least two distinct workspaces have
    /// been visited.
    #[must_use]
    pub const fn last_focused_workspace(&self) -> Option<(WorkspaceNumber, WorkspaceNumber)> {
        match self.focus {
            FocusHistory::Pair { current, previous } => Some((current, previous)),
            FocusHistory::Empty | FocusHistory::Single(_) => None,
        }
    }

    /// Returns the currently focused global workspace, if any.
    #[must_use]
    pub const fn focused_workspace(&self) -> Option<WorkspaceNumber> {
        match self.focus {
            FocusHistory::Empty => None,
            FocusHistory::Single(ws) | FocusHistory::Pair { current: ws, .. } => Some(ws),
        }
    }

    /// Returns whether `ws` is active on its hosting display (independent of
    /// native fullscreen or non-primary Space suspension).
    #[must_use]
    pub fn is_active_workspace(&self, ws: WorkspaceNumber) -> bool {
        let Some(disp) = self.workspaces.get(&ws) else {
            return false;
        };
        self.displays.get(disp).is_some_and(|state| state.active() == Some(ws))
    }

    /// Returns whether `ws` is active on a display that is not suspended.
    #[must_use]
    pub fn is_workspace_visible(&self, ws: WorkspaceNumber) -> bool {
        let Some(disp) = self.workspaces.get(&ws) else {
            return false;
        };
        self.displays.get(disp).is_some_and(|state| !state.is_suspended() && state.active() == Some(ws))
    }

    /// Returns whether `window` belongs to the active workspace of a display
    /// that is not suspended.
    #[must_use]
    pub fn is_window_visible(&self, window: WindowId) -> bool {
        self.membership.get(&window).is_some_and(|&ws| self.is_workspace_visible(ws))
    }

    /// Returns all managed windows on `ws` in ascending `WindowId` order.
    #[must_use]
    pub fn windows_on(&self, ws: WorkspaceNumber) -> Vec<WindowId> {
        self.membership.iter().filter_map(|(&wid, &w)| (w == ws).then_some(wid)).collect()
    }

    /// Visits every managed window in ascending `WindowId` order without allocating.
    pub fn for_each_window(&self, mut f: impl FnMut(WindowId)) {
        for &id in self.membership.keys() {
            f(id);
        }
    }

    /// Iterates over all managed windows in ascending `WindowId` order without allocating.
    pub fn managed_windows(&self) -> impl Iterator<Item = WindowId> + '_ {
        self.membership.keys().copied()
    }

    /// Iterates over all currently visible managed windows without allocating.
    pub fn visible_window_ids(&self) -> impl Iterator<Item = WindowId> + '_ {
        self.membership.keys().copied().filter(|&w| self.is_window_visible(w))
    }

    /// Iterates over all currently parked (non-visible) managed windows without allocating.
    pub fn parked_window_ids(&self) -> impl Iterator<Item = WindowId> + '_ {
        self.membership.keys().copied().filter(|&w| !self.is_window_visible(w))
    }

    /// Returns the set of all currently visible managed windows.
    #[must_use]
    pub fn visible_windows(&self) -> BTreeSet<WindowId> {
        self.visible_window_ids().collect()
    }

    /// Returns the set of all managed windows that should currently be parked.
    #[must_use]
    pub fn parked_windows(&self) -> BTreeSet<WindowId> {
        self.parked_window_ids().collect()
    }

    /// Captures a snapshot for atomic rollback via [`Self::restore_snapshot`].
    #[must_use]
    pub fn snapshot(&self) -> VirtualWorkspacesSnapshot {
        VirtualWorkspacesSnapshot(self.clone())
    }

    /// Restores the state machine atomically to a previously captured snapshot.
    pub fn restore_snapshot(&mut self, snap: VirtualWorkspacesSnapshot) {
        *self = snap.0;
    }

    /// Reconciles virtual workspace assignments, orphan tracking, native Space
    /// suspension, active/previous workspaces, and shrunk-workspace window
    /// migration against the connected `displays` and `config`.
    #[must_use]
    pub fn reconcile_displays(&mut self, displays: &[DisplayInfo], config: &Config) -> ReconcileDelta {
        let mut delta = ReconcileDelta::default();
        let old_visible = self.visible_workspace_set();
        let old_workspaces = self.workspaces.clone();
        let old_displays = self.displays.clone();
        let old_orphaned = self.orphaned_from.clone();

        let unique = dedup_displays(displays);
        self.workspace_count = config.workspaces.get();

        if unique.is_empty() {
            self.workspaces.clear();
            self.orphaned_from.retain(|ws, _| ws.get() <= self.workspace_count);
            self.displays.clear();
            self.focus = FocusHistory::Empty;
            for (&wid, ws) in &mut self.membership {
                if ws.get() > self.workspace_count {
                    let from = *ws;
                    *ws = WorkspaceNumber::ONE;
                    delta.migrated_windows.insert(wid, (from, WorkspaceNumber::ONE));
                }
            }
            delta.newly_hidden = old_visible;
            return delta;
        }

        let connected: BTreeSet<DisplayUuid> = unique.iter().map(|d| d.uuid.clone()).collect();
        let plan = WorkspacePlan::from_config(config);
        let plan_displays = to_plan_displays(&unique);
        let homes = plan.homes(&plan_displays);

        let mut new_workspaces = BTreeMap::new();
        let mut new_orphaned = BTreeMap::new();

        for ws in config.workspaces.through() {
            let Some(planned_raw) = homes.get(&ws) else {
                continue;
            };
            let planned_disp = DisplayUuid::new(planned_raw.clone());

            let assigned = if let Some(orig) = old_orphaned.get(&ws) {
                if connected.contains(orig) {
                    if planned_disp == *orig {
                        delta.restored.insert(ws, orig.clone());
                        orig.clone()
                    } else {
                        planned_disp
                    }
                } else {
                    new_orphaned.insert(ws, orig.clone());
                    planned_disp
                }
            } else {
                if let Some(old_disp) = old_workspaces.get(&ws)
                    && *old_disp != planned_disp
                    && !connected.contains(old_disp)
                {
                    new_orphaned.insert(ws, old_disp.clone());
                    delta.orphaned.insert(ws, old_disp.clone());
                }
                planned_disp
            };

            let prev_disp = old_workspaces.get(&ws).cloned();
            if prev_disp.as_ref() != Some(&assigned) {
                delta.reassigned.insert(ws, (prev_disp, assigned.clone()));
            }
            new_workspaces.insert(ws, assigned);
        }

        let mut new_displays = BTreeMap::new();
        let mut new_home_spaces = BTreeMap::new();
        for d in &unique {
            let assigned: Vec<WorkspaceNumber> =
                new_workspaces.iter().filter_map(|(&ws, disp)| (*disp == d.uuid).then_some(ws)).collect();
            let old_state = old_displays.get(&d.uuid).copied().unwrap_or_default();
            let active = old_state.active().filter(|ws| assigned.contains(ws)).or_else(|| assigned.first().copied());
            let previous = old_state.previous().filter(|ws| assigned.contains(ws));
            let workspaces = DisplayWorkspaces::from_parts(active, previous);
            let home_space = resolve_home_space(self.home_spaces.get(&d.uuid).copied(), d);
            if let Some(h) = home_space {
                new_home_spaces.insert(d.uuid.clone(), h);
            }
            let suspension = display_suspension(d, home_space);
            new_displays.insert(d.uuid.clone(), DisplayWorkspaceState { workspaces, suspension });
        }

        for (&wid, ws) in &mut self.membership {
            if !new_workspaces.contains_key(ws) {
                let from = *ws;
                let target = old_workspaces
                    .get(&from)
                    .and_then(|d| new_displays.get(d))
                    .and_then(DisplayWorkspaceState::active)
                    .unwrap_or(WorkspaceNumber::ONE);
                *ws = target;
                delta.migrated_windows.insert(wid, (from, target));
            }
        }

        self.workspaces = new_workspaces;
        self.orphaned_from = new_orphaned;
        self.displays = new_displays;
        self.home_spaces = new_home_spaces;
        self.reconcile_focus(&unique, &old_workspaces);

        let new_visible = self.visible_workspace_set();
        delta.newly_visible = new_visible.difference(&old_visible).copied().collect();
        delta.newly_hidden = old_visible.difference(&new_visible).copied().collect();
        delta
    }

    fn visible_workspace_set(&self) -> BTreeSet<WorkspaceNumber> {
        self.displays.values().filter(|state| !state.is_suspended()).filter_map(DisplayWorkspaceState::active).collect()
    }

    fn default_focus_workspace(&self, unique: &[&DisplayInfo]) -> Option<WorkspaceNumber> {
        let preferred = unique
            .iter()
            .find(|d| d.main)
            .or_else(|| unique.first())
            .and_then(|d| self.displays.get(&d.uuid))
            .and_then(DisplayWorkspaceState::active);
        preferred.or_else(|| self.displays.values().find_map(DisplayWorkspaceState::active))
    }

    fn resolve_active_focus(
        &self,
        ws: WorkspaceNumber,
        old_workspaces: &BTreeMap<WorkspaceNumber, DisplayUuid>,
        unique: &[&DisplayInfo],
    ) -> Option<WorkspaceNumber> {
        if self.is_active_workspace(ws) {
            return Some(ws);
        }
        old_workspaces
            .get(&ws)
            .and_then(|d| self.displays.get(d))
            .and_then(DisplayWorkspaceState::active)
            .or_else(|| self.default_focus_workspace(unique))
    }

    fn reconcile_focus(&mut self, unique: &[&DisplayInfo], old_workspaces: &BTreeMap<WorkspaceNumber, DisplayUuid>) {
        self.focus = match self.focus {
            FocusHistory::Empty => {
                self.default_focus_workspace(unique).map_or(FocusHistory::Empty, FocusHistory::Single)
            }
            FocusHistory::Single(cur) => {
                self.resolve_active_focus(cur, old_workspaces, unique).map_or(FocusHistory::Empty, FocusHistory::Single)
            }
            FocusHistory::Pair { current, previous } => {
                let Some(new_cur) = self.resolve_active_focus(current, old_workspaces, unique) else {
                    self.focus = FocusHistory::Empty;
                    return;
                };
                if self.workspaces.contains_key(&previous) && previous != new_cur {
                    FocusHistory::Pair { current: new_cur, previous }
                } else {
                    FocusHistory::Single(new_cur)
                }
            }
        };
    }

    fn record_focus_transition(&mut self, from_display_active: Option<WorkspaceNumber>, target: WorkspaceNumber) {
        self.focus = match self.focus {
            FocusHistory::Empty => match from_display_active {
                Some(prev) if prev != target => FocusHistory::Pair { current: target, previous: prev },
                _ => FocusHistory::Single(target),
            },
            FocusHistory::Single(cur) => {
                if cur != target {
                    FocusHistory::Pair { current: target, previous: cur }
                } else {
                    FocusHistory::Single(cur)
                }
            }
            FocusHistory::Pair { current, previous } => {
                if current != target {
                    FocusHistory::Pair { current: target, previous: current }
                } else {
                    FocusHistory::Pair { current, previous }
                }
            }
        };
    }

    /// Switches the hosting display of `target` to `target`, returning the
    /// show-before-park window lists. Refuses when `target` does not exist or
    /// its display is suspended (native fullscreen or non-primary Desktop Space).
    pub fn switch(&mut self, target: WorkspaceNumber) -> Result<SwitchOutcome, SwitchError> {
        let display = self.workspaces.get(&target).cloned().ok_or(SwitchError::UnknownWorkspace(target))?;
        let state = self.displays.get_mut(&display).ok_or(SwitchError::UnknownWorkspace(target))?;
        match state.suspension {
            DisplaySuspension::Fullscreen => return Err(SwitchError::DisplayInFullscreen(display)),
            DisplaySuspension::NonPrimarySpace => return Err(SwitchError::DisplayOnOtherSpace(display)),
            DisplaySuspension::None => {}
        }
        let from = state.active();
        if from == Some(target) {
            self.record_focus_transition(from, target);
            return Ok(SwitchOutcome { display, from, to: target, show: Vec::new(), park: Vec::new() });
        }
        state.workspaces = DisplayWorkspaces::from_parts(Some(target), from);
        self.record_focus_transition(from, target);
        let show = self.windows_on(target);
        let park = from.map_or_else(Vec::new, |prev| self.windows_on(prev));
        Ok(SwitchOutcome { display, from, to: target, show, park })
    }

    /// Returns the next (`forward == true`) or previous (`forward == false`)
    /// workspace on `display` without wrapping past either end.
    #[must_use]
    pub fn step_on_display(&self, display: &DisplayUuid, forward: bool) -> Option<WorkspaceNumber> {
        let active = self.displays.get(display)?.active()?;
        let assigned = self.workspaces_on(display);
        let pos = assigned.iter().position(|&ws| ws == active)?;
        if forward { assigned.get(pos.checked_add(1)?).copied() } else { assigned.get(pos.checked_sub(1)?).copied() }
    }

    /// Switches back to the previously focused global workspace across displays.
    pub fn back_and_forth(&mut self) -> Result<SwitchOutcome, SwitchError> {
        match self.focus {
            FocusHistory::Pair { previous, .. } => self.switch(previous),
            FocusHistory::Empty | FocusHistory::Single(_) => Err(SwitchError::NoPreviousWorkspace),
        }
    }

    /// Assigns `window` to `workspace`, returning `false` without mutating
    /// membership if `workspace` does not exist.
    pub fn assign_window(&mut self, window: WindowId, workspace: WorkspaceNumber) -> bool {
        if !self.workspaces.contains_key(&workspace) {
            return false;
        }
        self.membership.insert(window, workspace);
        true
    }

    /// Moves `window` to `to`, reporting its previous workspace and visibility
    /// transition.
    pub fn move_window(&mut self, window: WindowId, to: WorkspaceNumber) -> Result<MoveOutcome, SwitchError> {
        if !self.workspaces.contains_key(&to) {
            return Err(SwitchError::UnknownWorkspace(to));
        }
        let was_visible = self.is_window_visible(window);
        let from = self.membership.insert(window, to);
        let now_visible = self.is_window_visible(window);
        Ok(MoveOutcome { window, from, to, was_visible, now_visible })
    }

    /// Removes `window` from workspace membership, returning its former workspace.
    pub fn remove_window(&mut self, window: WindowId) -> Option<WorkspaceNumber> {
        self.membership.remove(&window)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::SpaceInfo;
    use gary_wm_types::Rect;

    #[test]
    fn borrowing_window_iterators_match_allocating_sets() {
        let mut vws = VirtualWorkspaces::new();
        let cfg = Config::parse("workspaces = 2\n").unwrap();
        let d = DisplayInfo {
            uuid: DisplayUuid::new("d1"),
            id: 1,
            frame: Rect::new(0.0, 0.0, 1440.0, 900.0),
            visible_area: Rect::new(0.0, 30.0, 1440.0, 870.0),
            main: true,
            spaces: vec![SpaceInfo { id: SpaceId::new(1).unwrap(), kind: SpaceKind::User }],
            current: SpaceId::new(1),
            name: "Built-in".into(),
            backing_scale: 2.0,
        };
        drop(vws.reconcile_displays(&[d], &cfg));
        let w1 = WindowId::new(1).unwrap();
        let w2 = WindowId::new(2).unwrap();
        assert!(vws.assign_window(w1, WorkspaceNumber::ONE));
        assert!(vws.assign_window(w2, WorkspaceNumber::new(2).unwrap()));

        let mut visited = Vec::new();
        vws.for_each_window(|id| visited.push(id));
        assert_eq!(visited, vec![w1, w2]);
        assert_eq!(vws.managed_windows().collect::<Vec<_>>(), vec![w1, w2]);
        assert_eq!(vws.visible_window_ids().collect::<BTreeSet<_>>(), vws.visible_windows());
        assert_eq!(vws.parked_window_ids().collect::<BTreeSet<_>>(), vws.parked_windows());
        assert_eq!(vws.check_invariants(), Ok(()));
    }
}
