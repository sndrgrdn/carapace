use crate::displays::{DisplayModel, FocusLookup, FocusedBy};
use crate::effect::{Effect, arm_timer};
use crate::event::CommandOrigin;
use crate::model::DisplayUuid;
use crate::notice::{Notice, NoticeValue, WorkspaceItem, WorkspacesSnapshot};
use crate::ports::Observe;
use crate::root::{Line, ReplyTo, Wm};
use crate::theme::{Reported, ThemeChange};
use crate::timer::{TimerId, TimerKind, Token};
use gary_wm_commands::{EventName, Subscribed};
use gary_wm_config::WorkspaceNumber;
use gary_wm_config::triggers::{TriggerKey, TriggerName, Triggers};
use gary_wm_types::swift::text;
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

const HOOK_DEBOUNCE: Duration = Duration::from_millis(50);
pub const TRIGGER_CHAIN_LIMIT: u32 = 8;
pub const TRIGGER_STEP_LIMIT: u32 = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookRun {
    pub event: EventName,
    pub commands: Vec<String>,
    pub env: BTreeMap<String, String>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Started {
    workspaces: BTreeMap<DisplayUuid, String>,
    connected: BTreeSet<DisplayUuid>,
    focused: Option<DisplayUuid>,
    workspaces_snapshot: WorkspacesSnapshot,
    pub(crate) focus: Option<Token>,
    pub(crate) display_focus: Option<Token>,
}
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Hooks(pub(crate) Option<Box<Started>>);
fn theme_look_pairs(now: &Reported) -> [(&'static str, &'static str, String); 7] {
    [
        ("GARY_WM_THEME", "theme", now.theme.as_ref().map_or_else(String::new, ToString::to_string)),
        ("GARY_WM_APPEARANCE", "appearance", now.appearance.to_owned()),
        ("GARY_WM_ACCENT", "accent", now.accent.clone()),
        ("GARY_WM_THEME_ACTIVE_COLOR", "theme-active-color", now.active_color.clone()),
        ("GARY_WM_THEME_INACTIVE_COLOR", "theme-inactive-color", now.inactive_color.clone()),
        ("GARY_WM_THEME_WIDTH", "theme-width", now.width.clone()),
        ("GARY_WM_THEME_ACTIVE_WIDTH", "theme-active-width", now.active_width.clone()),
    ]
}
pub fn theme_variables(change: &ThemeChange) -> BTreeMap<String, String> {
    let mut vars: BTreeMap<String, String> =
        theme_look_pairs(&change.now).into_iter().map(|(var, _, val)| (var.to_owned(), val)).collect();
    vars.insert("GARY_WM_PREV_THEME".into(), change.prev.theme.as_ref().map_or_else(String::new, ToString::to_string));
    vars.insert("GARY_WM_THEME_REASON".into(), change.reason.name().to_owned());
    vars
}
pub fn trigger_run(triggers: &Triggers, name: &TriggerName, pairs: &[(TriggerKey, String)]) -> HookRun {
    let mut env = BTreeMap::from([("GARY_WM_TRIGGER".into(), name.to_string())]);
    env.extend(pairs.iter().map(|(k, v)| (k.variable(), v.clone())));
    HookRun { event: EventName::Trigger, commands: triggers.get(name).map(<[String]>::to_vec).unwrap_or_default(), env }
}
impl Hooks {
    pub const fn started(&self) -> bool {
        self.0.is_some()
    }
    pub fn snapshot(
        &self,
        events: &Subscribed,
        displays: &DisplayModel,
        mode: &str,
        theme: Option<&Reported>,
    ) -> Vec<Notice> {
        let Some(s) = &self.0 else { return Vec::new() };
        let mut order = Vec::new();
        let slice = match events {
            Subscribed::All => EventName::ALL,
            Subscribed::Named(names) => &names[..],
        };
        for &e in slice {
            if !order.contains(&e) {
                order.push(e);
            }
        }
        let ds = displays.displays();
        let mut out = Vec::new();
        for event in order {
            match event {
                EventName::WorkspaceChanged => {
                    for (i, d) in ds.iter().enumerate() {
                        if let Some(ws) = s.workspaces.get(&d.uuid) {
                            out.push(
                                Notice::from_static_fields(
                                    event,
                                    [("workspace", ws.clone()), ("display", (i + 1).to_string())],
                                )
                                .initial(),
                            );
                        }
                    }
                }
                EventName::FocusChanged => out.push(Notice::from_static_fields(event, []).initial()),
                EventName::FocusedDisplayChanged => {
                    if let Some(i) = s.focused.as_ref().and_then(|u| ds.iter().position(|d| d.uuid == *u)) {
                        out.push(Notice::from_static_fields(event, [("display", (i + 1).to_string())]).initial());
                    }
                }
                EventName::ModeChanged => {
                    out.push(Notice::from_static_fields(event, [("mode", mode.to_owned())]).initial());
                }
                EventName::DisplayChanged => {
                    out.push(Notice::from_static_fields(event, [("displays", s.connected.len().to_string())]).initial())
                }
                EventName::ThemeChanged => {
                    if let Some(now) = theme {
                        out.push(
                            Notice::from_static_fields(
                                event,
                                theme_look_pairs(now).into_iter().map(|(_, field, val)| (field, val)),
                            )
                            .initial(),
                        );
                    }
                }
                EventName::Workspaces => out.push(Notice::workspaces(&s.workspaces_snapshot).initial()),
                EventName::Startup | EventName::WorkspaceChanging | EventName::Trigger => {}
            }
        }
        out
    }
}
impl Wm {
    pub(crate) fn emit_hook_runs(&mut self, runs: Vec<HookRun>, depth: u32, os: &dyn Observe, fx: &mut Vec<Effect>) {
        fx.extend(runs.iter().map(|r| Effect::Notice(Notice::of(r))));
        let lines: Vec<Line> = runs
            .into_iter()
            .flat_map(|run| {
                let env = run.env;
                run.commands.into_iter().map(move |line| Line {
                    to: ReplyTo::Hook(line.clone()),
                    line,
                    origin: CommandOrigin::Hook,
                    env: env.clone(),
                    depth,
                })
            })
            .collect();
        if !lines.is_empty() {
            self.run_lines(lines, os, fx);
        }
    }
    fn hook_commands(&self, event: EventName) -> &[String] {
        let h = &self.config.hooks;
        match event {
            EventName::Startup => &h.startup,
            EventName::DisplayChanged => &h.display_changed,
            EventName::WorkspaceChanging => &h.workspace_changing,
            EventName::WorkspaceChanged => &h.workspace_changed,
            EventName::ModeChanged => &h.mode_changed,
            EventName::ThemeChanged => &h.theme_changed,
            EventName::FocusChanged => &h.focus_changed,
            EventName::FocusedDisplayChanged => &h.focused_display_changed,
            EventName::Trigger | EventName::Workspaces => &[],
        }
    }
    fn emit_static_hook<const N: usize>(
        &mut self,
        event: EventName,
        pairs: [(&'static str, &'static str, String); N],
        os: &dyn Observe,
        fx: &mut Vec<Effect>,
    ) {
        if matches!(event, EventName::Trigger | EventName::Workspaces) {
            return;
        }
        let cmds = self.hook_commands(event);
        if cmds.is_empty() {
            fx.push(Effect::Notice(Notice::from_static_fields(
                event,
                pairs.into_iter().map(|(_, field, val)| (field, val)),
            )));
            return;
        }
        let mut fields = BTreeMap::new();
        let mut vars = BTreeMap::new();
        for (var, field, val) in pairs {
            fields.insert(Cow::Borrowed(field), NoticeValue::Text(val.clone()));
            vars.insert(var.to_owned(), val);
        }
        fx.push(Effect::Notice(Notice { event, fields }));
        let cmds = cmds.to_vec();
        let depth = self.depth;
        let lines: Vec<Line> = cmds
            .into_iter()
            .map(|line| Line {
                to: ReplyTo::Hook(line.clone()),
                line,
                origin: CommandOrigin::Hook,
                env: vars.clone(),
                depth,
            })
            .collect();
        self.run_lines(lines, os, fx);
    }
    pub(crate) fn hooks_start(&mut self, os: &dyn Observe, fx: &mut Vec<Effect>) {
        if self.hooks.started() {
            return;
        }
        let lookup = FocusLookup::Front { pending: self.focus.pending(self.now, &self.coordinator) };
        let ds = self.displays.displays();
        let workspaces = ds.iter().map(|d| (d.uuid.clone(), self.workspace_label(&d.uuid))).collect();
        let connected = ds.iter().map(|d| d.uuid.clone()).collect();
        let focused = self.displays.focused_display(os, &self.virtual_ws, lookup).map(|d| d.uuid.clone());
        let workspaces_snapshot = self.compute_workspaces_snapshot(focused.as_ref());
        let initial_ws = Notice::workspaces(&workspaces_snapshot);
        self.hooks.0 = Some(Box::new(Started {
            workspaces,
            connected,
            focused,
            workspaces_snapshot,
            focus: None,
            display_focus: None,
        }));
        self.emit_static_hook(EventName::Startup, [], os, fx);
        fx.push(Effect::Notice(initial_ws));
    }
    fn focused_display_uuid<'a>(&'a self, hooks_focused: Option<&'a DisplayUuid>) -> Option<&'a DisplayUuid> {
        let ds = self.displays.displays();
        if let [only] = ds {
            return Some(&only.uuid);
        }
        if let FocusedBy::Display(u) = self.displays.focused_by()
            && ds.iter().any(|d| d.uuid == *u)
        {
            return Some(u);
        }
        if let Some(pending) = self.focus.pending(self.now, &self.coordinator)
            && let Some(ws) = self.virtual_ws.workspace_of(pending)
            && let Some(u) = self.virtual_ws.display_of(ws)
            && ds.iter().any(|d| d.uuid == *u)
        {
            return Some(u);
        }
        if let Some(u) = hooks_focused
            && ds.iter().any(|d| d.uuid == *u)
        {
            return Some(u);
        }
        if let Some(ws) = self.virtual_ws.focused_workspace()
            && let Some(u) = self.virtual_ws.display_of(ws)
            && ds.iter().any(|d| d.uuid == *u)
        {
            return Some(u);
        }
        self.displays.main_or_first().map(|d| &d.uuid)
    }
    fn workspace_is_occupied(&self, ws: WorkspaceNumber) -> bool {
        self.virtual_ws.managed_windows().any(|wid| {
            self.virtual_ws.workspace_of(wid) == Some(ws)
                && self.coordinator.windows().get(wid).is_some_and(|w| {
                    w.is_normal()
                        && !w.minimized
                        && !self.is_excluded_native_space(w.space)
                        && !self.close_watch.is_closing(wid)
                })
        })
    }
    fn workspaces_snapshot_matches(&self, snap: &WorkspacesSnapshot, hooks_focused: Option<&DisplayUuid>) -> bool {
        if snap.mode != self.hotkeys.mode() {
            return false;
        }
        let ds = self.displays.displays();
        let focused_disp = self.focused_display_uuid(hooks_focused);
        let mut idx = 0usize;
        for (&n, disp_uuid) in self.virtual_ws.workspaces() {
            let Some(mon_idx) = ds.iter().position(|d| d.uuid == *disp_uuid) else { continue };
            let Some(item) = snap.workspaces.get(idx) else { return false };
            idx += 1;
            let visible = self.virtual_ws.is_workspace_visible(n);
            let focused = visible && focused_disp.is_some_and(|u| u == disp_uuid);
            let occupied = self.workspace_is_occupied(n);
            if item.visible != visible
                || item.focused != focused
                || item.occupied != occupied
                || item.id.parse::<u64>().ok() != Some(n.get())
                || item.monitor.parse::<usize>().ok() != Some(mon_idx + 1)
            {
                return false;
            }
        }
        idx == snap.workspaces.len()
    }
    fn compute_workspaces_snapshot(&self, hooks_focused: Option<&DisplayUuid>) -> WorkspacesSnapshot {
        let ds = self.displays.displays();
        let focused_disp = self.focused_display_uuid(hooks_focused);
        let mut workspaces = Vec::new();
        for (&n, disp_uuid) in self.virtual_ws.workspaces() {
            let Some(i) = ds.iter().position(|d| d.uuid == *disp_uuid) else { continue };
            let visible = self.virtual_ws.is_workspace_visible(n);
            let focused = visible && focused_disp.is_some_and(|u| u == disp_uuid);
            workspaces.push(WorkspaceItem {
                id: n.to_string(),
                focused,
                visible,
                occupied: self.workspace_is_occupied(n),
                monitor: (i + 1).to_string(),
            });
        }
        WorkspacesSnapshot { mode: self.hotkeys.mode().to_owned(), workspaces }
    }
    pub(crate) fn workspaces_snapshot_is_synced(&self) -> bool {
        self.hooks
            .0
            .as_ref()
            .is_none_or(|s| self.workspaces_snapshot_matches(&s.workspaces_snapshot, s.focused.as_ref()))
    }
    pub(crate) fn hooks_sync_workspaces(&mut self, fx: &mut Vec<Effect>) {
        let Some(s) = self.hooks.0.as_ref() else { return };
        if self.workspaces_snapshot_matches(&s.workspaces_snapshot, s.focused.as_ref()) {
            return;
        }
        let hooks_focused = s.focused.clone();
        let next = self.compute_workspaces_snapshot(hooks_focused.as_ref());
        if let Some(s) = &mut self.hooks.0 {
            s.workspaces_snapshot = next;
            fx.push(Effect::Notice(Notice::workspaces(&s.workspaces_snapshot)));
        }
    }
    pub(crate) fn hooks_workspace_changing(
        &mut self,
        display: &DisplayUuid,
        from: Option<WorkspaceNumber>,
        to: WorkspaceNumber,
        os: &dyn Observe,
        fx: &mut Vec<Effect>,
    ) {
        if self.hooks.started()
            && let Some(i) = self.displays.displays().iter().position(|d| d.uuid == *display)
        {
            let prev = from.map_or_else(String::new, |n| n.to_string());
            self.emit_static_hook(
                EventName::WorkspaceChanging,
                [
                    ("GARY_WM_WORKSPACE", "workspace", to.to_string()),
                    ("GARY_WM_PREV_WORKSPACE", "prev-workspace", prev),
                    ("GARY_WM_DISPLAY", "display", (i + 1).to_string()),
                ],
                os,
                fx,
            );
        }
    }
    pub(crate) fn hooks_workspace_changed(
        &mut self,
        display: &DisplayUuid,
        from: Option<WorkspaceNumber>,
        to: WorkspaceNumber,
        os: &dyn Observe,
        fx: &mut Vec<Effect>,
    ) {
        let Some(s) = &mut self.hooks.0 else { return };
        let Some(i) = self.displays.displays().iter().position(|d| d.uuid == *display) else { return };
        let new = to.to_string();
        let prev = from.map_or_else(|| s.workspaces.get(display).cloned().unwrap_or_default(), |n| n.to_string());
        s.workspaces.insert(display.clone(), new.clone());
        self.emit_static_hook(
            EventName::WorkspaceChanged,
            [
                ("GARY_WM_WORKSPACE", "workspace", new),
                ("GARY_WM_PREV_WORKSPACE", "prev-workspace", prev),
                ("GARY_WM_DISPLAY", "display", (i + 1).to_string()),
            ],
            os,
            fx,
        );
    }
    pub(crate) fn hooks_focus_changed(&mut self, fx: &mut Vec<Effect>) {
        if let Some(s) = &mut self.hooks.0 {
            s.focus = Some(arm_timer(&mut self.tokens, fx, TimerKind::HookFocus, HOOK_DEBOUNCE));
            s.display_focus = Some(arm_timer(&mut self.tokens, fx, TimerKind::HookDisplayFocus, HOOK_DEBOUNCE));
        }
    }
    pub(crate) fn hooks_override_changed(&mut self, fx: &mut Vec<Effect>) {
        if let Some(s) = &mut self.hooks.0 {
            s.display_focus = Some(arm_timer(&mut self.tokens, fx, TimerKind::HookDisplayFocus, HOOK_DEBOUNCE));
        }
    }
    pub(crate) fn hooks_mode_changed(&mut self, mode: &str, prev: &str, os: &dyn Observe, fx: &mut Vec<Effect>) {
        if self.hooks.started() {
            self.emit_static_hook(
                EventName::ModeChanged,
                [("GARY_WM_MODE", "mode", mode.into()), ("GARY_WM_PREV_MODE", "prev-mode", prev.into())],
                os,
                fx,
            );
        }
    }
    pub(crate) fn hooks_theme_changed(&mut self, change: &ThemeChange, os: &dyn Observe, fx: &mut Vec<Effect>) {
        if self.hooks.started() {
            let [p0, p1, p2, p3, p4, p5, p6] = theme_look_pairs(&change.now);
            self.emit_static_hook(
                EventName::ThemeChanged,
                [
                    p0,
                    p1,
                    p2,
                    p3,
                    p4,
                    p5,
                    p6,
                    (
                        "GARY_WM_PREV_THEME",
                        "prev-theme",
                        change.prev.theme.as_ref().map_or_else(String::new, ToString::to_string),
                    ),
                    ("GARY_WM_THEME_REASON", "theme-reason", change.reason.name().to_owned()),
                ],
                os,
                fx,
            );
        }
    }
    pub(crate) fn hooks_timer(&mut self, id: TimerId, os: &dyn Observe, fx: &mut Vec<Effect>) {
        let Some(s) = &mut self.hooks.0 else { return };
        let slot = match id.kind {
            TimerKind::HookFocus => &mut s.focus,
            TimerKind::HookDisplayFocus => &mut s.display_focus,
            _ => return,
        };
        if *slot != Some(id.token) {
            return;
        }
        *slot = None;
        if id.kind == TimerKind::HookFocus {
            return self.emit_static_hook(EventName::FocusChanged, [], os, fx);
        }
        let lookup = FocusLookup::Front { pending: self.focus.pending(self.now, &self.coordinator) };
        let Some(now) = self.displays.focused_display(os, &self.virtual_ws, lookup).map(|d| d.uuid.clone()) else {
            return;
        };
        let Some(s) = self.hooks.0.as_mut() else { return };
        if s.focused.as_ref() != Some(&now) {
            let prev =
                s.focused.replace(now.clone()).and_then(|p| self.displays.displays().iter().position(|d| d.uuid == p));
            if let (Some(prev), Some(cur)) = (prev, self.displays.displays().iter().position(|d| d.uuid == now)) {
                self.emit_static_hook(
                    EventName::FocusedDisplayChanged,
                    [
                        ("GARY_WM_DISPLAY", "display", (cur + 1).to_string()),
                        ("GARY_WM_PREV_DISPLAY", "prev-display", (prev + 1).to_string()),
                    ],
                    os,
                    fx,
                );
            }
        }
    }
    pub(crate) fn hooks_displays_reconciled(&mut self, os: &dyn Observe, fx: &mut Vec<Effect>) {
        if !self.hooks.started() {
            return;
        }
        let ds: Vec<_> = self.displays.displays().iter().map(|d| d.uuid.clone()).collect();
        let now: BTreeSet<_> = ds.iter().cloned().collect();
        let labels: Vec<_> = ds.iter().map(|u| self.workspace_label(u)).collect();
        let mut display_change = None;
        let mut ws_changes: Vec<(usize, String, String)> = Vec::new();
        if let Some(s) = &mut self.hooks.0 {
            if now != s.connected {
                let (prev, count) = (s.connected.len(), now.len());
                s.connected = now.clone();
                display_change = Some((count, prev));
            }
            s.workspaces.retain(|u, _| now.contains(u));
            if s.focused.as_ref().is_some_and(|u| !now.contains(u)) {
                s.focused = None;
            }
            for (i, (uuid, new)) in ds.into_iter().zip(labels).enumerate() {
                let Some(old) = s.workspaces.get(&uuid).cloned() else {
                    s.workspaces.insert(uuid, new);
                    continue;
                };
                if !text::equal(&old, &new) {
                    s.workspaces.insert(uuid, new.clone());
                    ws_changes.push((i, new, old));
                }
            }
        }
        if let Some((count, prev)) = display_change {
            self.emit_static_hook(
                EventName::DisplayChanged,
                [
                    ("GARY_WM_DISPLAYS", "displays", count.to_string()),
                    ("GARY_WM_PREV_DISPLAYS", "prev-displays", prev.to_string()),
                ],
                os,
                fx,
            );
        }
        if !ws_changes.is_empty() {
            if self.config.hooks.workspace_changed.is_empty() {
                for (i, new, old) in ws_changes {
                    fx.push(Effect::Notice(Notice::from_static_fields(
                        EventName::WorkspaceChanged,
                        [("workspace", new), ("prev-workspace", old), ("display", (i + 1).to_string())],
                    )));
                }
            } else {
                let cmds = &self.config.hooks.workspace_changed;
                let runs = ws_changes
                    .into_iter()
                    .map(|(i, new, old)| HookRun {
                        event: EventName::WorkspaceChanged,
                        commands: cmds.clone(),
                        env: BTreeMap::from([
                            ("GARY_WM_WORKSPACE".into(), new),
                            ("GARY_WM_PREV_WORKSPACE".into(), old),
                            ("GARY_WM_DISPLAY".into(), (i + 1).to_string()),
                        ]),
                    })
                    .collect();
                self.emit_hook_runs(runs, self.depth, os, fx);
            }
        }
    }
}
