use crate::effect::Effect;
use crate::model::{DisplayInfo, DisplayUuid, SpaceKind};
use crate::parking::ParkEvent;
use crate::ports::{AxAnswer, Observe};
use crate::root::Wm;
use crate::virtual_ws::{DisplaySuspension, DisplayWorkspaceState, SwitchError, VirtualWorkspaces};
use gary_wm_config::{Config, GaryInsets, Monitor, ScreenInsets, WorkspaceNumber};
use gary_wm_layout::{Gaps, tiling_area};
use gary_wm_types::{Pid, Point, Rect, SpaceId, WindowId};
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

/// Unions per-edge reserved shell insets with a display's usable area by taking the per-edge
/// maximum against `frame`, so overlapping macOS menu-bar/notch and Gary bar bands never double-pad.
#[must_use]
pub fn apply_screen_insets(frame: Rect, area: Rect, insets: ScreenInsets) -> Rect {
    if insets.is_empty() {
        return area;
    }
    let left = area.min_x().max(frame.min_x() + insets.left.max(0) as f64);
    let top = area.min_y().max(frame.min_y() + insets.top.max(0) as f64);
    let right = area.max_x().min(frame.max_x() - insets.right.max(0) as f64);
    let bottom = area.max_y().min(frame.max_y() - insets.bottom.max(0) as f64);
    if right > left + 1.0 && bottom > top + 1.0 { Rect::new(left, top, right - left, bottom - top) } else { area }
}

/// Unions `display.visible_area` with any live Gary shell insets whose owning PID (if declared)
/// is still running.
#[must_use]
pub fn effective_visible_area(display: &DisplayInfo, insets: &GaryInsets, os: &dyn Observe) -> Rect {
    if insets.is_empty() {
        return display.visible_area;
    }
    if let Some(raw_pid) = insets.pid {
        let alive = i32::try_from(raw_pid).ok().and_then(Pid::new).is_some_and(|pid| os.is_process_alive(pid));
        if !alive {
            return display.visible_area;
        }
    }
    apply_screen_insets(display.frame, display.visible_area, insets.for_display(display.id, display.uuid.as_str()))
}

/// Computes the usable tiling area for `display`, unioning macOS `visible_area` with any live
/// Gary shell insets whose owning PID (if declared) is still running.
#[must_use]
pub fn area_of_with_insets(display: &DisplayInfo, dock_autohides: bool, insets: &GaryInsets, os: &dyn Observe) -> Rect {
    let base = area_of(display, dock_autohides);
    if insets.is_empty() {
        return base;
    }
    if let Some(raw_pid) = insets.pid {
        let alive = i32::try_from(raw_pid).ok().and_then(Pid::new).is_some_and(|pid| os.is_process_alive(pid));
        if !alive {
            return base;
        }
    }
    apply_screen_insets(display.frame, base, insets.for_display(display.id, display.uuid.as_str()))
}

#[cfg(test)]
mod tests {
    use super::{apply_screen_insets, area_of_with_insets};
    use gary_wm_config::{GaryInsets, ScreenInsets};
    use gary_wm_types::Rect;
    use std::collections::BTreeMap;

    #[test]
    fn screen_insets_union_without_double_counting_and_reject_hostile_collapse() {
        let notched_frame = Rect::new(0.0, 0.0, 1728.0, 1117.0);
        let notched_vis = Rect::new(0.0, 32.0, 1728.0, 1085.0);
        let same_bar = ScreenInsets { top: 32, bottom: 0, left: 0, right: 0 };
        assert_eq!(apply_screen_insets(notched_frame, notched_vis, same_bar), notched_vis);

        let taller_bar = ScreenInsets { top: 40, bottom: 0, left: 0, right: 0 };
        assert_eq!(apply_screen_insets(notched_frame, notched_vis, taller_bar), Rect::new(0.0, 40.0, 1728.0, 1077.0));

        let ext_frame = Rect::new(1728.0, 0.0, 2560.0, 1440.0);
        let ext_autohide = Rect::new(1728.0, 0.0, 2560.0, 1440.0);
        assert_eq!(apply_screen_insets(ext_frame, ext_autohide, same_bar), Rect::new(1728.0, 32.0, 2560.0, 1408.0));

        let ext_visible_mb = Rect::new(1728.0, 25.0, 2560.0, 1415.0);
        assert_eq!(apply_screen_insets(ext_frame, ext_visible_mb, same_bar), Rect::new(1728.0, 32.0, 2560.0, 1408.0));

        let all_edges = ScreenInsets { top: 42, bottom: 52, left: 48, right: 16 };
        assert_eq!(apply_screen_insets(ext_frame, ext_autohide, all_edges), Rect::new(1776.0, 42.0, 2496.0, 1346.0));

        let hostile = ScreenInsets { top: 9000, bottom: 0, left: 0, right: 0 };
        assert_eq!(apply_screen_insets(notched_frame, notched_vis, hostile), notched_vis);
    }

    #[cfg(feature = "sim")]
    #[test]
    fn dead_gary_pid_insets_are_ignored_and_live_pid_applies() {
        use crate::model::{DisplayInfo, DisplayUuid};
        use crate::ports::Apps;
        use crate::sim::{Op, World, WorldConfig};

        let mut w = World::new(WorldConfig::default());
        w.apply(Op::LaunchApp(Some("com.sndrgrdn.gary".into())));
        let live_pid = w.running_apps("com.sndrgrdn.gary")[0].get().cast_unsigned();
        let display = DisplayInfo {
            uuid: DisplayUuid::new("EXT-UUID"),
            id: 2,
            frame: Rect::new(0.0, 0.0, 2560.0, 1440.0),
            visible_area: Rect::new(0.0, 0.0, 2560.0, 1440.0),
            main: false,
            spaces: Vec::new(),
            current: None,
            name: "Studio Display XDR".into(),
            backing_scale: 2.0,
        };
        let mut displays = BTreeMap::new();
        displays.insert("cg-2".into(), ScreenInsets { top: 32, bottom: 0, left: 0, right: 0 });

        let live_insets = GaryInsets { pid: Some(live_pid), displays: displays.clone() };
        assert_eq!(area_of_with_insets(&display, true, &live_insets, &w), Rect::new(0.0, 32.0, 2560.0, 1408.0));

        let dead_insets = GaryInsets { pid: Some(999_999), displays };
        assert_eq!(area_of_with_insets(&display, true, &dead_insets, &w), display.visible_area);
    }
}
