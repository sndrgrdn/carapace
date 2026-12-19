use crate::effect::Effect;
use crate::model::{DisplayInfo, DisplayUuid, SpaceKind};
use crate::parking::ParkEvent;
use crate::ports::{AxAnswer, Observe};
use crate::root::Wm;
use crate::virtual_ws::{DisplaySuspension, DisplayWorkspaceState, SwitchError, VirtualWorkspaces};
use gary_wm_config::{Config, Monitor, WorkspaceNumber};
use gary_wm_layout::{Gaps, tiling_area};
use gary_wm_types::{Point, Rect, SpaceId, WindowId};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum FocusedBy {
    #[default]
    Window,
    Display(DisplayUuid),
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusLookup {
    Window(Option<WindowId>),
    Front { pending: Option<WindowId> },
}
#[derive(Debug, Clone, PartialEq, Default)]
pub struct DisplayModel {
    displays: Vec<DisplayInfo>,
    focused_by: FocusedBy,
}
impl DisplayModel {
    pub fn reconcile(&mut self, os: &dyn Observe) -> Option<(Vec<DisplayInfo>, bool)> {
        let fresh = os.displays().ok()?;
        if fresh.len() == self.displays.len()
            && fresh.iter().zip(&self.displays).all(|(a, b)| {
                a.uuid == b.uuid
                    && a.id == b.id
                    && a.frame == b.frame
                    && a.visible_area == b.visible_area
                    && a.main == b.main
                    && a.spaces == b.spaces
                    && a.current == b.current
                    && a.backing_scale.to_bits() == b.backing_scale.to_bits()
            })
        {
            return None;
        }
        let focus = !same_uuid_set(&fresh, &self.displays) && self.set_focus_override(FocusedBy::Window);
        Some((std::mem::replace(&mut self.displays, fresh), focus))
    }
    pub fn set_focus_override(&mut self, focused_by: FocusedBy) -> bool {
        if self.focused_by == focused_by {
            return false;
        }
        self.focused_by = focused_by;
        true
    }
    pub fn displays(&self) -> &[DisplayInfo] {
        &self.displays
    }
    pub const fn focused_by(&self) -> &FocusedBy {
        &self.focused_by
    }
    pub fn display(&self, uuid: &DisplayUuid) -> Option<&DisplayInfo> {
        self.displays.iter().find(|d| d.uuid == *uuid)
    }
    pub fn main_or_first(&self) -> Option<&DisplayInfo> {
        main_or_first_display(&self.displays)
    }
    pub fn display_containing_space(&self, space: Option<SpaceId>) -> Option<&DisplayInfo> {
        let s = space?;
        self.displays.iter().find(|d| d.spaces.iter().any(|x| x.id == s))
    }
    pub fn display_containing(&self, frame: Rect) -> Option<&DisplayInfo> {
        let c = Point::new(frame.mid_x(), frame.mid_y());
        self.displays.iter().find(|d| d.frame.contains_point(c))
    }
    pub fn display_of_window(
        &self,
        os: &dyn Observe,
        virtual_ws: &VirtualWorkspaces,
        window: WindowId,
    ) -> Option<&DisplayInfo> {
        if let Some(ws) = virtual_ws.workspace_of(window)
            && let Some(uuid) = virtual_ws.display_of(ws)
            && let Some(d) = self.display(uuid)
        {
            return Some(d);
        }
        let i = os.window(window).ok().flatten()?;
        self.display_containing(i.frame).or_else(|| self.display_containing_space(i.space))
    }
    pub fn focused_display(
        &self,
        os: &dyn Observe,
        virtual_ws: &VirtualWorkspaces,
        lookup: FocusLookup,
    ) -> Option<&DisplayInfo> {
        if let [only] = self.displays.as_slice() {
            return Some(only);
        }
        if let FocusedBy::Display(u) = &self.focused_by
            && let Some(d) = self.display(u)
        {
            return Some(d);
        }
        let w = match lookup {
            FocusLookup::Window(w) => w,
            FocusLookup::Front { pending } => pending.or_else(|| front_window(os)),
        };
        if let Some(d) = w.and_then(|w| self.display_of_window(os, virtual_ws, w)) {
            return Some(d);
        }
        let cursor = os.cursor();
        self.displays.iter().find(|d| d.frame.contains_point(cursor)).or_else(|| self.main_or_first())
    }
    pub fn monitor(&self, d: &DisplayInfo) -> Monitor {
        Monitor::new(d.name.clone(), d.main, self.displays.len())
    }
}
impl Wm {
    pub(crate) fn displays_start(&mut self, os: &dyn Observe) {
        let _ = self.displays.reconcile(os);
        drop(self.virtual_ws.reconcile_displays(self.displays.displays(), &self.config));
    }
    pub(crate) fn reconcile_displays(&mut self, os: &dyn Observe, fx: &mut Vec<Effect>) {
        let _ = self.reconcile_displays_returning_parked(os, fx);
    }
    pub(crate) fn reconcile_displays_returning_parked(&mut self, os: &dyn Observe, fx: &mut Vec<Effect>) -> bool {
        let changed = self.displays.reconcile(os);
        let Some((before, focus_changed)) = changed else { return false };
        if focus_changed {
            self.hooks_override_changed(fx);
        }
        let topology_changed = !same_geometry(&before, self.displays.displays());
        if topology_changed {
            drop(self.park_table.step(self.now, ParkEvent::TopologyChanged));
            if self.lifecycle.started() {
                self.frames_clear_topology_caches(fx);
            }
        }
        let before_active: BTreeMap<DisplayUuid, Option<WorkspaceNumber>> =
            before.iter().map(|d| (d.uuid.clone(), self.active_workspace_on(&d.uuid))).collect();
        let delta = self.virtual_ws.reconcile_displays(self.displays.displays(), &self.config);
        if !self.lifecycle.started() {
            return false;
        }
        self.apply_reconcile_delta(delta, topology_changed, os, fx);
        self.note_active_workspace_changes(&before_active, fx);
        self.focus_displays_changed(&before, os, fx);
        self.borders_workspaces_changed(fx);
        self.ui_refresh(os, fx);
        self.hooks_displays_reconciled(os, fx);
        topology_changed
    }
    pub(crate) fn reconcile_virtual_workspaces(&mut self, os: &dyn Observe, fx: &mut Vec<Effect>) {
        let before = self.displays.displays().to_vec();
        let before_active: BTreeMap<DisplayUuid, Option<WorkspaceNumber>> =
            before.iter().map(|d| (d.uuid.clone(), self.active_workspace_on(&d.uuid))).collect();
        let delta = self.virtual_ws.reconcile_displays(&before, &self.config);
        if !self.lifecycle.started() {
            return;
        }
        self.apply_reconcile_delta(delta, false, os, fx);
        self.note_active_workspace_changes(&before_active, fx);
        self.borders_workspaces_changed(fx);
        self.ui_refresh(os, fx);
        self.hooks_displays_reconciled(os, fx);
    }
    fn note_active_workspace_changes(
        &mut self,
        before: &BTreeMap<DisplayUuid, Option<WorkspaceNumber>>,
        fx: &mut Vec<Effect>,
    ) {
        let after: BTreeMap<DisplayUuid, Option<WorkspaceNumber>> =
            self.displays.displays().iter().map(|d| (d.uuid.clone(), self.active_workspace_on(&d.uuid))).collect();
        if after == *before {
            return;
        }
        let mut changed_disp = None;
        let mut changed_count = 0usize;
        for (uuid, ws) in &after {
            if before.get(uuid) != Some(ws) {
                changed_disp = Some(uuid.clone());
                changed_count += 1;
            }
        }
        self.follow_own_switch_on((changed_count == 1).then_some(changed_disp).flatten(), fx);
    }
    pub(crate) fn is_native_fullscreen_window(&self, space: Option<SpaceId>) -> bool {
        let Some(s) = space else { return false };
        self.displays
            .displays()
            .iter()
            .any(|d| d.spaces.iter().any(|sp| sp.id == s && sp.kind == SpaceKind::Fullscreen))
    }
    pub(crate) fn is_excluded_native_space(&self, space: Option<SpaceId>) -> bool {
        let Some(s) = space else { return false };
        self.displays.displays().iter().any(|d| {
            d.spaces.iter().any(|sp| {
                sp.id == s
                    && (sp.kind == SpaceKind::Fullscreen
                        || (sp.kind == SpaceKind::User && self.virtual_ws.home_space(&d.uuid).is_some_and(|h| h != s)))
            })
        })
    }
    pub(crate) fn display_suspended(&self, uuid: &DisplayUuid) -> bool {
        self.virtual_ws.display_state(uuid).is_some_and(DisplayWorkspaceState::is_suspended)
    }
    pub(crate) fn display_suspension_error(&self, uuid: &DisplayUuid) -> Option<SwitchError> {
        match self.virtual_ws.display_state(uuid)?.suspension {
            DisplaySuspension::None => None,
            DisplaySuspension::Fullscreen => Some(SwitchError::DisplayInFullscreen(uuid.clone())),
            DisplaySuspension::NonPrimarySpace => Some(SwitchError::DisplayOnOtherSpace(uuid.clone())),
        }
    }
    pub(crate) fn workspace_display(&self, ws: WorkspaceNumber) -> Option<&DisplayInfo> {
        let uuid = self.virtual_ws.display_of(ws)?;
        self.displays.display(uuid)
    }
    pub(crate) fn active_workspace_on(&self, uuid: &DisplayUuid) -> Option<WorkspaceNumber> {
        self.virtual_ws.display_state(uuid).filter(|s| !s.is_suspended()).and_then(DisplayWorkspaceState::active)
    }
    pub(crate) fn workspace_label(&self, uuid: &DisplayUuid) -> String {
        self.active_workspace_on(uuid).map_or_else(String::new, |n| n.to_string())
    }
}
/// Returns the main display in `displays`, or the first display if none is marked main.
pub fn main_or_first_display(displays: &[DisplayInfo]) -> Option<&DisplayInfo> {
    displays.iter().find(|d| d.main).or_else(|| displays.first())
}
pub fn front_window(os: &dyn Observe) -> Option<WindowId> {
    match os.keyboard_window(os.frontmost()?) {
        AxAnswer::Known(w) => w,
        AxAnswer::Unknown => None,
    }
}
pub fn same_uuid_set(a: &[DisplayInfo], b: &[DisplayInfo]) -> bool {
    a.iter().map(|d| &d.uuid).collect::<BTreeSet<_>>() == b.iter().map(|d| &d.uuid).collect::<BTreeSet<_>>()
}
fn same_geometry(a: &[DisplayInfo], b: &[DisplayInfo]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|(x, y)| {
            x.uuid == y.uuid
                && x.frame == y.frame
                && x.visible_area == y.visible_area
                && x.backing_scale.to_bits() == y.backing_scale.to_bits()
        })
}
pub fn gaps_on(config: &Config, displays: &DisplayModel, display: &DisplayInfo) -> Gaps {
    let g = config.gaps_for(&displays.monitor(display));
    Gaps {
        horizontal: g.inner.horizontal as f64,
        vertical: g.inner.vertical as f64,
        top: g.outer.top as f64,
        bottom: g.outer.bottom as f64,
        left: g.outer.left as f64,
        right: g.outer.right as f64,
    }
}
pub fn area_of(display: &DisplayInfo, dock_autohides: bool) -> Rect {
    tiling_area(display.frame, display.visible_area, dock_autohides)
}
