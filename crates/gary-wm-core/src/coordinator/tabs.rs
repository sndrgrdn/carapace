use super::tracking::Tracked;
use crate::effect::{Effect, arm_timer, cancel_timer};
use crate::ports::{ListScope, Observe};
use crate::root::Wm;
use crate::time::Instant;
use crate::timer::{TimerKind, Token};
use crate::windows::Window;
use gary_wm_config::WorkspaceNumber;
use gary_wm_types::{Pid, WindowId, swift::text};
use std::time::Duration;

/// Hold window for native tab handoff before rules or standalone tiling claim a candidate.
pub const TAB_HANDOFF_SETTLE: Duration = Duration::from_secs(1);
/// Number of settle cycles for Ghostty's multi-event native tab handoffs.
pub const GHOSTTY_SETTLE_CYCLES: u8 = 3;
pub(super) const GHOSTTY: &str = "com.mitchellh.ghostty";

/// Departing tiled host awaiting a native tab handoff or release.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Departing {
    pub release: Token,
    pub deadline: Instant,
    pub settle_cycles: u8,
}

/// Whether a window may still be held as a native tab handoff candidate.
///
/// Once a held candidate expires or is released as a standalone window, it
/// transitions to `Standalone` so it cannot subsequently hijack another
/// window's tile. `Tile::Held` omits this field, making held + standalone
/// unrepresentable by construction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TabEligibility {
    #[default]
    Eligible,
    Standalone,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tile {
    Untiled { tabs: TabEligibility },
    Held { host: WindowId, release: Token, settle_cycles: u8 },
    Tiled { workspace: WorkspaceNumber, departing: Option<Departing>, tabs: TabEligibility },
}
impl Tile {
    pub const fn tab_eligibility(self) -> TabEligibility {
        match self {
            Self::Untiled { tabs } | Self::Tiled { tabs, .. } => tabs,
            Self::Held { .. } => TabEligibility::Eligible,
        }
    }
}

pub(super) fn settle_cycles_for(bundle_id: Option<&str>) -> u8 {
    if bundle_id.is_some_and(|b| text::equal(b, GHOSTTY)) { GHOSTTY_SETTLE_CYCLES } else { 1 }
}

fn listed_as_live_normal_candidate(os: &dyn Observe, id: WindowId, pid: Pid) -> bool {
    let Ok(listed) = os.window_list(ListScope::All) else {
        return true;
    };
    listed.iter().any(|w| w.id == id && w.pid == pid && w.level == 0 && w.alpha.is_finite() && w.alpha > 0.0)
}

impl Wm {
    pub(super) fn coord_stop_departing(&mut self, id: WindowId, fx: &mut Vec<Effect>) {
        if let Some(Tracked::Tiling(Tile::Tiled { workspace, departing: Some(d), tabs })) =
            self.coordinator.tracked.get(&id).cloned()
        {
            cancel_timer(fx, TimerKind::TabRelease(id), d.release);
            self.coordinator.tracked.insert(id, Tracked::Tiling(Tile::Tiled { workspace, departing: None, tabs }));
            self.check_release_fallback(fx);
        }
    }
    fn matching_tab_host(&self, w: &Window, key: WorkspaceNumber) -> Option<WindowId> {
        self.coordinator.workspaces.get(&key)?.windows().into_iter().find(|&id| {
            id != w.id
                && self.coordinator.table.get(id).is_some_and(|o| o.pid == w.pid && o.frame.is_close(w.frame, 2.0))
        })
    }
    pub(super) fn is_tab_handoff_candidate(&self, w: &Window, tabs: TabEligibility, os: &dyn Observe) -> bool {
        if tabs == TabEligibility::Standalone || !listed_as_live_normal_candidate(os, w.id, w.pid) {
            return false;
        }
        let Some(key) = self.virtual_ws.workspace_of(w.id).or_else(|| self.default_workspace_for_window(w, os)) else {
            return false;
        };
        self.matching_tab_host(w, key).is_some()
    }
    pub(super) fn coord_hold_as_tab(
        &mut self,
        w: &Window,
        key: WorkspaceNumber,
        tabs: TabEligibility,
        os: &dyn Observe,
        fx: &mut Vec<Effect>,
    ) -> bool {
        if tabs == TabEligibility::Standalone || !listed_as_live_normal_candidate(os, w.id, w.pid) {
            return false;
        }
        let Some(tab) = self.matching_tab_host(w, key) else {
            return false;
        };
        if matches!(self.coordinator.tracked.get(&tab), Some(Tracked::Tiling(Tile::Tiled { departing: Some(_), .. }))) {
            self.coord_replace_tab(tab, w.id, key, os, fx);
            return true;
        }
        let release = arm_timer(&mut self.tokens, fx, TimerKind::TabRelease(w.id), TAB_HANDOFF_SETTLE);
        let settle_cycles = settle_cycles_for(w.bundle_id.as_deref());
        self.coordinator.tracked.insert(w.id, Tracked::Tiling(Tile::Held { host: tab, release, settle_cycles }));
        true
    }
    pub(super) fn release_held_as_standalone(&mut self, id: WindowId, os: &dyn Observe, fx: &mut Vec<Effect>) {
        self.coordinator.tracked.remove(&id);
        if let Some(w) = self.coordinator.table.get(id).cloned() {
            let _ = self.coord_track_window_with(&w, true, TabEligibility::Standalone, os, fx);
        }
    }
    pub(crate) fn coord_settle_tabs(&mut self, host: WindowId, os: &dyn Observe, fx: &mut Vec<Effect>) {
        let held: Vec<(WindowId, Token)> = self
            .coordinator
            .tracked
            .iter()
            .filter_map(|(&id, t)| match t {
                Tracked::Tiling(Tile::Held { host: h, release, .. }) if *h == host => Some((id, *release)),
                _ => None,
            })
            .collect();
        for (id, release) in held {
            cancel_timer(fx, TimerKind::TabRelease(id), release);
            self.release_held_as_standalone(id, os, fx);
        }
    }
    pub(crate) fn coord_take_over_tile(
        &mut self,
        id: WindowId,
        key: WorkspaceNumber,
        os: &dyn Observe,
        fx: &mut Vec<Effect>,
    ) -> bool {
        let Some((newcomer, release)) = self.coordinator.tracked.iter().find_map(|(&w, t)| match t {
            Tracked::Tiling(Tile::Held { host, release, .. }) if *host == id => Some((w, *release)),
            _ => None,
        }) else {
            return false;
        };
        cancel_timer(fx, TimerKind::TabRelease(newcomer), release);
        let candidate_ok = self
            .coordinator
            .table
            .get(newcomer)
            .is_some_and(|w| w.is_normal() && listed_as_live_normal_candidate(os, newcomer, w.pid))
            && self.virtual_ws.workspace_of(newcomer) == Some(key);
        if !candidate_ok {
            self.release_held_as_standalone(newcomer, os, fx);
            return false;
        }
        self.coord_replace_tab(id, newcomer, key, os, fx);
        true
    }
    fn coord_replace_tab(
        &mut self,
        id: WindowId,
        newcomer: WindowId,
        key: WorkspaceNumber,
        os: &dyn Observe,
        fx: &mut Vec<Effect>,
    ) {
        self.coord_stop_departing(id, fx);
        self.coordinator.edit(key, |ws| ws.replace(id, newcomer));
        if matches!(self.coordinator.tracked.get(&id), Some(Tracked::Tiling(Tile::Tiled { .. }))) {
            self.coordinator.tracked.insert(id, Tracked::Tiling(Tile::Untiled { tabs: TabEligibility::Eligible }));
        }
        if matches!(self.coordinator.tracked.get(&newcomer), Some(Tracked::Tiling(_))) {
            self.coordinator.tracked.insert(
                newcomer,
                Tracked::Tiling(Tile::Tiled { workspace: key, departing: None, tabs: TabEligibility::Eligible }),
            );
        }
        self.coord_settle_tabs(id, os, fx);
    }
    pub(super) fn coord_tab_release(&mut self, id: WindowId, tok: Token, os: &dyn Observe, fx: &mut Vec<Effect>) {
        match self.coordinator.tracked.get(&id).cloned() {
            Some(Tracked::Tiling(Tile::Tiled { workspace, departing: Some(d), tabs })) if d.release == tok => {
                if d.settle_cycles > 1 {
                    if self.coord_take_over_tile(id, workspace, os, fx) {
                        return;
                    }
                    let release = arm_timer(&mut self.tokens, fx, TimerKind::TabRelease(id), TAB_HANDOFF_SETTLE);
                    let next = Departing { release, deadline: d.deadline, settle_cycles: d.settle_cycles - 1 };
                    self.coordinator
                        .tracked
                        .insert(id, Tracked::Tiling(Tile::Tiled { workspace, departing: Some(next), tabs }));
                    return;
                }
                if self.drag.dragging() == Some(id) {
                    self.drag_cancel(fx);
                }
                self.coordinator.edit(workspace, |ws| ws.remove(id));
                self.coordinator.tracked.insert(id, Tracked::Tiling(Tile::Untiled { tabs }));
                self.coord_settle_tabs(id, os, fx);
                self.focus_tab_released(id, os, fx);
            }
            Some(Tracked::Tiling(Tile::Held { host, release, settle_cycles })) if release == tok => {
                if settle_cycles > 1 {
                    let host_ws = match self.coordinator.tracked.get(&host) {
                        Some(Tracked::Tiling(Tile::Tiled { workspace, .. })) => Some(*workspace),
                        _ => None,
                    };
                    if let Some(ws) = host_ws
                        && self.coordinator.table.get(host).is_none_or(|h| h.minimized || !h.ordered_in)
                        && self.coord_take_over_tile(host, ws, os, fx)
                    {
                        return;
                    }
                    if !matches!(
                        self.coordinator.tracked.get(&id),
                        Some(Tracked::Tiling(Tile::Held { release: r, .. })) if *r == tok
                    ) {
                        return;
                    }
                    let next_release = arm_timer(&mut self.tokens, fx, TimerKind::TabRelease(id), TAB_HANDOFF_SETTLE);
                    self.coordinator.tracked.insert(
                        id,
                        Tracked::Tiling(Tile::Held { host, release: next_release, settle_cycles: settle_cycles - 1 }),
                    );
                    return;
                }
                self.release_held_as_standalone(id, os, fx);
            }
            _ => {}
        }
    }
}
