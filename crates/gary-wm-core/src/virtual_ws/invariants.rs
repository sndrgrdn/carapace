use super::{DisplayWorkspaces, FocusHistory, VirtualWorkspaces};
use crate::chk;
use crate::invariant::InvariantViolation;
use gary_wm_config::WorkspaceNumber;

impl VirtualWorkspaces {
    /// Verifies all structural and state invariants of [`VirtualWorkspaces`].
    pub fn check_invariants(&self) -> Result<(), InvariantViolation> {
        if self.displays.is_empty() {
            chk!(self.workspaces.is_empty(), "VirtualWorkspaces", "workspaces is non-empty while displays is empty");
            for &ws in self.orphaned_from.keys() {
                chk!(
                    ws.get() <= self.workspace_count,
                    "VirtualWorkspaces",
                    "orphaned_from references workspace {ws} > workspace_count ({})",
                    self.workspace_count
                );
            }
            chk!(
                self.focus == FocusHistory::Empty,
                "VirtualWorkspaces",
                "focus history is non-empty while displays is empty"
            );
            for (&wid, &ws) in &self.membership {
                chk!(
                    ws.get() <= self.workspace_count,
                    "VirtualWorkspaces",
                    "window {wid} belongs to workspace {ws} > workspace_count ({})",
                    self.workspace_count
                );
            }
            return Ok(());
        }

        chk!(
            self.workspaces.len() as u64 == self.workspace_count,
            "VirtualWorkspaces",
            "workspaces has {} entries, expected {}",
            self.workspaces.len(),
            self.workspace_count
        );
        for n in 1..=self.workspace_count {
            let Some(ws) = WorkspaceNumber::new(n) else {
                continue;
            };
            let Some(disp) = self.workspaces.get(&ws) else {
                return Err(InvariantViolation::new(
                    "VirtualWorkspaces",
                    format!("missing assignment for workspace {ws}"),
                ));
            };
            chk!(
                self.displays.contains_key(disp),
                "VirtualWorkspaces",
                "workspace {ws} points to disconnected display {disp}"
            );
        }

        for (disp_uuid, state) in &self.displays {
            let has_ws = self.workspaces.values().any(|d| d == disp_uuid);
            match state.workspaces {
                DisplayWorkspaces::Empty => {
                    chk!(
                        !has_ws,
                        "VirtualWorkspaces",
                        "display {disp_uuid} has assigned workspaces but active is None"
                    );
                }
                DisplayWorkspaces::Single(active) => {
                    chk!(
                        has_ws,
                        "VirtualWorkspaces",
                        "display {disp_uuid} has no assigned workspaces but active is {active}"
                    );
                    chk!(
                        self.workspaces.get(&active) == Some(disp_uuid),
                        "VirtualWorkspaces",
                        "display {disp_uuid} active workspace {active} is not assigned to it"
                    );
                }
                DisplayWorkspaces::Pair { active, previous } => {
                    chk!(
                        has_ws,
                        "VirtualWorkspaces",
                        "display {disp_uuid} has no assigned workspaces but active is {active}"
                    );
                    chk!(
                        active != previous,
                        "VirtualWorkspaces",
                        "display {disp_uuid} has active == previous ({previous})"
                    );
                    chk!(
                        self.workspaces.get(&active) == Some(disp_uuid),
                        "VirtualWorkspaces",
                        "display {disp_uuid} active workspace {active} is not assigned to it"
                    );
                    chk!(
                        self.workspaces.get(&previous) == Some(disp_uuid),
                        "VirtualWorkspaces",
                        "display {disp_uuid} previous workspace {previous} is not assigned to it"
                    );
                }
            }
        }

        for disp_uuid in self.home_spaces.keys() {
            chk!(
                self.displays.contains_key(disp_uuid),
                "VirtualWorkspaces",
                "home_spaces references disconnected display {disp_uuid}"
            );
        }

        for (&wid, &ws) in &self.membership {
            chk!(
                self.workspaces.contains_key(&ws),
                "VirtualWorkspaces",
                "window {wid} belongs to unknown workspace {ws}"
            );
        }

        for (&ws, orig) in &self.orphaned_from {
            chk!(
                self.workspaces.contains_key(&ws),
                "VirtualWorkspaces",
                "orphaned_from references unknown workspace {ws}"
            );
            chk!(
                !self.displays.contains_key(orig),
                "VirtualWorkspaces",
                "orphaned_from[{ws}] names connected display {orig}"
            );
            chk!(
                self.workspaces.get(&ws) != Some(orig),
                "VirtualWorkspaces",
                "orphaned_from[{ws}] names display {orig} which currently holds {ws}"
            );
        }

        let any_active = self.displays.values().any(|s| s.active().is_some());
        if any_active {
            let Some(cur) = self.focused_workspace() else {
                return Err(InvariantViolation::new(
                    "VirtualWorkspaces",
                    "displays have active workspaces but focused_workspace is None",
                ));
            };
            chk!(
                self.is_active_workspace(cur),
                "VirtualWorkspaces",
                "focused workspace {cur} is not active on its hosting display"
            );
        }

        match self.focus {
            FocusHistory::Empty => {}
            FocusHistory::Single(cur) => {
                chk!(
                    self.is_active_workspace(cur),
                    "VirtualWorkspaces",
                    "focused workspace {cur} is not active on its hosting display"
                );
            }
            FocusHistory::Pair { current, previous } => {
                chk!(current != previous, "VirtualWorkspaces", "focus history has current == previous ({current})");
                chk!(
                    self.is_active_workspace(current),
                    "VirtualWorkspaces",
                    "focused workspace {current} is not active on its hosting display"
                );
                chk!(
                    self.workspaces.contains_key(&previous),
                    "VirtualWorkspaces",
                    "previous focused workspace {previous} does not exist"
                );
            }
        }

        Ok(())
    }
}
