use super::TitleQuery;
use crate::coordinator::Coordinator;
use crate::effect::{Effect, Reply};
use crate::model::{AppInfo, DisplayInfo};
use crate::ports::{AxOp, AxRequest, ListScope, Observe, Request, RequestId};
use crate::recovery::json_number;
use crate::root::{Owner, Wm};
use crate::virtual_ws::VirtualWorkspaces;
use crate::windows::WindowTable;
use gary_wm_commands::{
    DisplayFocus, Format, MonitorQuery, MonitorSpec, MonitorVariable, NonEmpty, Occupancy, Visibility, WindowQuery,
    WindowSelection, WindowVariable, WorkspaceFilter, WorkspaceQuery, WorkspaceSpec, WorkspaceVariable,
};
use gary_wm_config::WorkspaceNumber;
use gary_wm_types::{LayoutMode, Pid, Rect, WindowId, swift::text};
use std::collections::{BTreeMap, BTreeSet};

const INFINITE_ORIGIN: f64 = -f64::MAX / 2.0;

#[derive(Debug, Clone, PartialEq)]
pub struct WindowEntry {
    pub id: WindowId,
    pub pid: Pid,
    pub app: String,
    pub frame: Rect,
}
pub fn window_list(os: &dyn Observe, only: Option<&[WindowId]>, known: Option<&WindowTable>) -> Vec<WindowEntry> {
    window_list_opts(os, only, known, true)
}
fn window_list_opts(
    os: &dyn Observe,
    only: Option<&[WindowId]>,
    known: Option<&WindowTable>,
    need_names: bool,
) -> Vec<WindowEntry> {
    if only == Some(&[]) {
        return Vec::new();
    }
    let (dock, own, mut names) = (os.dock_pid(), os.own_pid(), BTreeMap::<Pid, String>::new());
    os.window_list(ListScope::All)
        .unwrap_or_default()
        .into_iter()
        .filter(|w| {
            only.is_none_or(|ids| ids.contains(&w.id))
                && w.level == 0
                && w.alpha > 0.0
                && Some(w.pid) != dock
                && w.pid != own
                && w.frame.width() > 40.0
                && w.frame.height() > 40.0
                && known
                    .and_then(|t| t.get(w.id))
                    .map_or_else(|| os.window(w.id).ok().flatten().is_some_and(|i| i.ordered_in), |win| win.ordered_in)
        })
        .map(|w| {
            let app = if !need_names {
                String::new()
            } else {
                known
                    .and_then(|t| t.get(w.id))
                    .and_then(|win| win.app_name.as_deref().map(str::to_owned))
                    .unwrap_or_else(|| {
                        names
                            .entry(w.pid)
                            .or_insert_with(|| os.app(w.pid).and_then(|a| a.name).unwrap_or_default())
                            .clone()
                    })
            };
            WindowEntry { id: w.id, pid: w.pid, app, frame: w.frame }
        })
        .collect()
}
fn ins<V: gary_wm_commands::Variable>(fmt: &Format<V>, m: &mut BTreeMap<V, String>, v: V, f: impl FnOnce() -> String) {
    if fmt.uses(v) {
        m.insert(v, f());
    }
}
fn matches_mon(ds: &[DisplayInfo], foc: Option<&DisplayInfo>, mons: &NonEmpty<MonitorSpec>, i: usize) -> bool {
    mons.iter().any(|s| match s {
        MonitorSpec::All => true,
        MonitorSpec::Focused => ds.get(i).is_some_and(|d| foc.is_some_and(|f| f.uuid == d.uuid)),
        MonitorSpec::Number(n) => usize::try_from(n.get() - 1).is_ok_and(|k| k == i),
    })
}
fn push_mon<V: gary_wm_commands::Variable>(
    fmt: &Format<V>,
    m: &mut BTreeMap<V, String>,
    keys: [V; 3],
    i: usize,
    d: &DisplayInfo,
) {
    ins(fmt, m, keys[0], || (i + 1).to_string());
    ins(fmt, m, keys[1], || d.name.clone());
    ins(fmt, m, keys[2], || d.main.to_string());
}
fn push_ws<V: gary_wm_commands::Variable + From<WorkspaceVariable>>(
    coord: Option<&Coordinator>,
    virtual_ws: &VirtualWorkspaces,
    foc: Option<&DisplayInfo>,
    n: WorkspaceNumber,
    d: &DisplayInfo,
    fmt: &Format<V>,
    m: &mut BTreeMap<V, String>,
) {
    let vis = virtual_ws.is_workspace_visible(n);
    let is_foc = foc.is_some_and(|f| f.uuid == d.uuid);
    ins(fmt, m, WorkspaceVariable::Workspace.into(), || n.to_string());
    ins(fmt, m, WorkspaceVariable::WorkspaceIsVisible.into(), || vis.to_string());
    ins(fmt, m, WorkspaceVariable::WorkspaceIsFocused.into(), || (vis && is_foc).to_string());
    ins(fmt, m, WorkspaceVariable::WorkspaceLayout.into(), || {
        coord.and_then(|c| c.workspace(n)).map_or("", |_| "dwindle").to_owned()
    });
}
impl Wm {
    pub(super) fn ensure_displays(&mut self, os: &dyn Observe, fx: &mut Vec<Effect>) {
        if self.displays.displays().is_empty() {
            self.reconcile_displays(os, fx);
        }
    }
    pub(super) fn cmd_list_workspaces(&mut self, q: &WorkspaceQuery, os: &dyn Observe, fx: &mut Vec<Effect>) -> String {
        self.ensure_displays(os, fx);
        let (ds, foc, coord) =
            (self.displays.displays(), self.focused_display(os), self.lifecycle.started().then_some(&self.coordinator));
        let occ: BTreeSet<WorkspaceNumber> = q.occupancy.map_or_else(BTreeSet::new, |_| {
            window_list_opts(os, None, coord.map(Coordinator::windows), false)
                .iter()
                .filter(|w| {
                    let sp = coord
                        .and_then(|c| c.windows().get(w.id))
                        .and_then(|x| x.space)
                        .or_else(|| os.window(w.id).ok().flatten().and_then(|i| i.space));
                    !self.is_excluded_native_space(sp)
                })
                .filter_map(|w| self.virtual_ws.workspace_of(w.id))
                .collect()
        });
        let mut rows = Vec::new();
        for (&n, disp_uuid) in self.virtual_ws.workspaces() {
            let Some(i) = ds.iter().position(|d| d.uuid == *disp_uuid) else { continue };
            let (Some(d), true) = (ds.get(i), matches_mon(ds, foc.as_ref(), &q.monitors, i)) else { continue };
            let vis = self.virtual_ws.is_workspace_visible(n);
            if matches!((q.visibility, vis), (Some(Visibility::Visible), false) | (Some(Visibility::Hidden), true))
                || matches!(
                    (q.occupancy, occ.contains(&n)),
                    (Some(Occupancy::Empty), true) | (Some(Occupancy::Occupied), false)
                )
            {
                continue;
            }
            let mut m = BTreeMap::new();
            push_mon(
                &q.format,
                &mut m,
                [WorkspaceVariable::MonitorId, WorkspaceVariable::MonitorName, WorkspaceVariable::MonitorIsMain],
                i,
                d,
            );
            push_ws(coord, &self.virtual_ws, foc.as_ref(), n, d, &q.format, &mut m);
            rows.push(m);
        }
        q.format.render(&rows)
    }
    pub(super) fn cmd_list_monitors(&mut self, q: &MonitorQuery, os: &dyn Observe, fx: &mut Vec<Effect>) -> String {
        self.ensure_displays(os, fx);
        let foc = self.focused_display(os);
        let rows: Vec<_> = self
            .displays
            .displays()
            .iter()
            .enumerate()
            .filter(|(_, d)| {
                q.focus.is_none_or(|w| (w == DisplayFocus::Focused) == foc.as_ref().is_some_and(|x| x.uuid == d.uuid))
            })
            .map(|(i, d)| {
                let mut m = BTreeMap::new();
                push_mon(
                    &q.format,
                    &mut m,
                    [MonitorVariable::MonitorId, MonitorVariable::MonitorName, MonitorVariable::MonitorIsMain],
                    i,
                    d,
                );
                m
            })
            .collect();
        q.format.render(&rows)
    }
    pub(super) fn cmd_list_windows(
        &mut self,
        q: WindowQuery,
        os: &dyn Observe,
        fx: &mut Vec<Effect>,
    ) -> Result<Reply, TitleQuery> {
        self.ensure_displays(os, fx);
        let (ds, foc_d) = (self.displays.displays(), self.focused_display(os));
        let focused = (q.windows == WindowSelection::Focused).then(|| self.focused_window_id(os));
        let only = focused.map(|f| f.into_iter().collect::<Vec<_>>());
        let f = &q.format;
        let (use_title, use_bundle, use_app) =
            (f.uses(WindowVariable::WindowTitle), f.uses(WindowVariable::AppBundleId), f.uses(WindowVariable::AppName));
        let need_app = q.app_bundle_id.is_some() || use_bundle;
        let need_layout = [
            WindowVariable::WindowIsFloating,
            WindowVariable::WindowIsFullscreen,
            WindowVariable::WindowParentContainerLayout,
            WindowVariable::WindowLayout,
        ]
        .into_iter()
        .any(|v| f.uses(v));
        let coord = self.lifecycle.started().then_some(&self.coordinator);
        let (mut apps, mut rows) = (BTreeMap::<Pid, Option<AppInfo>>::new(), Vec::new());
        for w in window_list_opts(os, only.as_deref(), coord.map(Coordinator::windows), use_app) {
            let win_space = coord
                .and_then(|c| c.windows().get(w.id))
                .and_then(|x| x.space)
                .or_else(|| os.window(w.id).ok().flatten().and_then(|i| i.space));
            let excluded = self.is_excluded_native_space(win_space);
            let n = (!excluded).then(|| self.virtual_ws.workspace_of(w.id)).flatten();
            let i = n
                .and_then(|ws| self.virtual_ws.display_of(ws))
                .and_then(|u| ds.iter().position(|d| d.uuid == *u))
                .or_else(|| {
                    let pt = gary_wm_types::Point::new(w.frame.mid_x(), w.frame.mid_y());
                    ds.iter().position(|d| d.frame.contains_point(pt))
                })
                .or_else(|| win_space.and_then(|sp| ds.iter().position(|d| d.spaces.iter().any(|s| s.id == sp))));
            let Some(i) = i else { continue };
            let Some(d) = ds.get(i) else { continue };
            if focused.is_none() && !matches_mon(ds, foc_d.as_ref(), &q.monitors, i) {
                continue;
            }
            let is_foc = foc_d.as_ref().is_some_and(|x| x.uuid == d.uuid);
            let vis = n.is_some_and(|ws| self.virtual_ws.is_workspace_visible(ws));
            let wanted = match &q.workspaces {
                WorkspaceFilter::Any => true,
                WorkspaceFilter::Only(specs) => specs.iter().any(|s| match s {
                    WorkspaceSpec::Focused => is_foc && vis,
                    WorkspaceSpec::Visible => vis,
                    WorkspaceSpec::Number(k) => n.is_some_and(|n| i64::try_from(n.get()).is_ok_and(|n| n == k.get())),
                }),
            };
            if !wanted {
                continue;
            }
            let app = need_app.then(|| apps.entry(w.pid).or_insert_with(|| os.app(w.pid)).clone()).flatten();
            let bundle = app.as_ref().and_then(|a| a.bundle_id.clone());
            if let Some(want) = &q.app_bundle_id
                && !bundle.as_deref().is_some_and(|b| text::equal(b, want.as_str()))
            {
                continue;
            }
            let mut m = BTreeMap::new();
            push_mon(
                f,
                &mut m,
                [WindowVariable::MonitorId, WindowVariable::MonitorName, WindowVariable::MonitorIsMain],
                i,
                d,
            );
            if let Some(n) = n {
                push_ws(coord, &self.virtual_ws, foc_d.as_ref(), n, d, f, &mut m);
            }
            ins(f, &mut m, WindowVariable::WindowId, || w.id.to_string());
            if use_title {
                m.insert(WindowVariable::WindowTitle, String::new());
            }
            if need_layout {
                let layout = if self.is_native_fullscreen_window(win_space) {
                    "fullscreen".to_owned()
                } else {
                    coord.map_or_else(|| "floating".to_owned(), |c| c.layout_name(w.id))
                };
                ins(f, &mut m, WindowVariable::WindowIsFloating, || (layout == "floating").to_string());
                ins(f, &mut m, WindowVariable::WindowIsFullscreen, || (layout == "fullscreen").to_string());
                ins(f, &mut m, WindowVariable::WindowParentContainerLayout, || layout.clone());
                ins(f, &mut m, WindowVariable::WindowLayout, || layout);
            }
            if use_app {
                m.insert(WindowVariable::AppName, app.and_then(|a| a.name).unwrap_or(w.app));
            }
            if use_bundle {
                m.insert(WindowVariable::AppBundleId, bundle.unwrap_or_default());
            }
            ins(f, &mut m, WindowVariable::AppPid, || w.pid.to_string());
            rows.push(((i, n.map_or(u64::MAX, WorkspaceNumber::get), w.id), w.pid, m));
        }
        if focused.is_some() && rows.is_empty() {
            return Ok(Reply::Error("no window is focused".into()));
        }
        rows.sort_by_key(|(k, _, _)| *k);
        if !(use_title && self.lifecycle.started()) || rows.is_empty() {
            return Ok(Reply::Ok(q.format.render(&rows.into_iter().map(|(_, _, v)| v).collect::<Vec<_>>())));
        }
        let (mut pending, mut values) = (BTreeMap::new(), Vec::with_capacity(rows.len()));
        for (idx, ((_, _, window), pid, row)) in rows.into_iter().enumerate() {
            let id = RequestId(self.tokens.issue());
            pending.insert(id, idx);
            values.push(row);
            self.req(Owner::Commands, Request::Ax(AxRequest { id, pid, window, op: AxOp::ReadTitle }), fx);
        }
        Err(TitleQuery { format: q.format, rows: values, pending })
    }
    pub(super) fn debug_state(&self, os: &dyn Observe) -> String {
        use serde_json::{Map, Value, json};
        let disp =
            |ws: Option<WorkspaceNumber>| ws.and_then(|n| self.virtual_ws.display_of(n)).map_or("", |u| u.as_str());
        let displays: Vec<Value> = self
            .displays
            .displays()
            .iter()
            .map(|d| {
                let state = self.virtual_ws.display_state(&d.uuid).copied().unwrap_or_default();
                json!({
                    "uuid": d.uuid.as_str(),
                    "active-workspace": state.active().map_or(0, WorkspaceNumber::get),
                    "fullscreen": state.is_fullscreen(),
                    "visible-area": frame_value(d.visible_area),
                })
            })
            .collect();
        let workspaces: Map<String, Value> = self
            .virtual_ws
            .workspaces()
            .iter()
            .map(|(n, u)| (n.to_string(), Value::String(u.as_str().to_owned())))
            .collect();
        let trees: Vec<Value> = self
            .coordinator
            .workspaces
            .iter()
            .map(|(ws_num, ws)| {
                let expected: Map<String, Value> =
                    ws.layout().frames.iter().map(|(id, f)| (id.to_string(), frame_value(*f))).collect();
                json!({
                    "display": disp(Some(*ws_num)),
                    "workspace": ws_num.get(),
                    "mode": if ws.root().mode() == LayoutMode::Accordion { "accordion" } else { "tiles" },
                    "windows": ws.windows().into_iter().map(WindowId::get).collect::<Vec<_>>(),
                    "focused": WindowId::raw(ws.focused()),
                    "fullscreen": WindowId::raw(ws.fullscreen()),
                    "expected": Value::Object(expected),
                })
            })
            .collect();
        let placements: Vec<Value> = self
            .coordinator
            .tracked_windows()
            .filter_map(|(id, t)| {
                let p = t.placement()?;
                Some(json!({
                    "id": id.get(),
                    "floating": p.floating,
                    "display": disp(p.workspace),
                    "workspace": p.workspace.map_or(0, WorkspaceNumber::get),
                }))
            })
            .collect();
        let parked: Vec<u32> = self.park_table.active_placements().map(|(id, _)| id.get()).collect();
        let animating: Vec<u32> =
            self.frames.running.as_ref().map_or_else(Vec::new, |r| r.entries.keys().map(|id| id.get()).collect());
        let minimums: Map<String, Value> =
            self.frames.learned.iter().map(|(id, s)| (id.to_string(), nums_value(&[s.width, s.height]))).collect();
        let windows: Vec<Value> = self
            .coordinator
            .windows()
            .iter()
            .map(|w| {
                let live = os.window(w.id).ok().flatten();
                let ws = self.virtual_ws.workspace_of(w.id);
                json!({
                    "id": w.id.get(),
                    "pid": w.pid.get(),
                    "app": w.app_name.as_deref().unwrap_or(""),
                    "bundle-id": w.bundle_id.as_deref().unwrap_or(""),
                    "frame": frame_value(w.frame),
                    "workspace": ws.map_or(0, WorkspaceNumber::get),
                    "normal": w.is_normal(),
                    "minimized": w.minimized,
                    "hidden": os.app(w.pid).is_some_and(|a| a.hidden),
                    "live-frame": live.map_or_else(|| Value::Array(Vec::new()), |i| frame_value(i.frame)),
                })
            })
            .collect();
        let state = json!({
            "enabled": self.enablement.is_enabled(),
            "focused": WindowId::raw(os.focused_window()),
            "displays": displays,
            "workspaces": Value::Object(workspaces),
            "trees": trees,
            "placements": placements,
            "parked": parked,
            "animating": animating,
            "dragging": WindowId::raw(self.drag.dragging()),
            "minimum-sizes": Value::Object(minimums),
            "windows": windows,
        });
        serde_json::to_string(&state).unwrap_or_default()
    }
}
fn nums_value(nums: &[f64]) -> serde_json::Value {
    serde_json::Value::Array(
        nums.iter()
            .copied()
            .map(|n| json_number(n).map_or(serde_json::Value::Null, serde_json::Value::Number))
            .collect(),
    )
}
fn frame_value(r: Rect) -> serde_json::Value {
    let inf = r.origin.x == INFINITE_ORIGIN
        && r.origin.y == INFINITE_ORIGIN
        && r.size.width == f64::MAX
        && r.size.height == f64::MAX;
    let v = [r.min_x(), r.min_y(), r.width(), r.height()];
    nums_value(if r.is_null() || inf || !v.iter().all(|x| x.is_finite()) { &[] } else { &v })
}
