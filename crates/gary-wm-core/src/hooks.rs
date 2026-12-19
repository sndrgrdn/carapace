use crate::displays::{DisplayModel, FocusLookup, FocusedBy};
use crate::effect::{Effect, arm_timer};
use crate::event::CommandOrigin;
use crate::model::DisplayUuid;
use crate::notice::{Notice, WorkspaceItem, WorkspacesSnapshot};
use crate::ports::Observe;
use crate::root::{Line, ReplyTo, Wm};
use crate::theme::{Reported, ThemeChange};
use crate::timer::{TimerId, TimerKind, Token};
use gary_wm_commands::{EventName, Subscribed};
use gary_wm_config::WorkspaceNumber;
use gary_wm_config::triggers::{TriggerKey, TriggerName, Triggers};
use gary_wm_types::swift::text;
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
fn env<const N: usize>(pairs: [(&str, String); N]) -> BTreeMap<String, String> {
    pairs.into_iter().map(|(k, v)| (k.to_owned(), v)).collect()
}
fn theme_look_vars(now: &Reported) -> BTreeMap<String, String> {
    env([
        ("GARY_WM_THEME", now.theme.as_ref().map_or_else(String::new, ToString::to_string)),
        ("GARY_WM_APPEARANCE", now.appearance.to_owned()),
        ("GARY_WM_ACCENT", now.accent.clone()),
        ("GARY_WM_THEME_ACTIVE_COLOR", now.active_color.clone()),
        ("GARY_WM_THEME_INACTIVE_COLOR", now.inactive_color.clone()),
        ("GARY_WM_THEME_WIDTH", now.width.clone()),
        ("GARY_WM_THEME_ACTIVE_WIDTH", now.active_width.clone()),
    ])
}
pub fn theme_variables(change: &ThemeChange) -> BTreeMap<String, String> {
    let mut vars = theme_look_vars(&change.now);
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
        let make = |e, vars| Notice::from_variables(e, &vars).initial();
        let mut out = Vec::new();
        for event in order {
            match event {
                EventName::WorkspaceChanged => {
                    for (i, d) in ds.iter().enumerate() {
                        if let Some(ws) = s.workspaces.get(&d.uuid) {
                            out.push(make(
                                event,
                                env([("GARY_WM_WORKSPACE", ws.clone()), ("GARY_WM_DISPLAY", (i + 1).to_string())]),
                            ));
                        }
                    }
                }
                EventName::FocusChanged => out.push(make(event, BTreeMap::new())),
                EventName::FocusedDisplayChanged => {
                    if let Some(i) = s.focused.as_ref().and_then(|u| ds.iter().position(|d| d.uuid == *u)) {
                        out.push(make(event, env([("GARY_WM_DISPLAY", (i + 1).to_string())])));
                    }
                }
                EventName::ModeChanged => out.push(make(event, env([("GARY_WM_MODE", mode.to_owned())]))),
                EventName::DisplayChanged => {
                    out.push(make(event, env([("GARY_WM_DISPLAYS", s.connected.len().to_string())])))
                }
                EventName::ThemeChanged => {
                    if let Some(now) = theme {
                        out.push(make(event, theme_look_vars(now)));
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
    fn emit_hook(&mut self, event: EventName, vars: BTreeMap<String, String>, os: &dyn Observe, fx: &mut Vec<Effect>) {
        let h = &self.config.hooks;
        let cmds = match event {
            EventName::Startup => &h.startup,
            EventName::DisplayChanged => &h.display_changed,
            EventName::WorkspaceChanging => &h.workspace_changing,
            EventName::WorkspaceChanged => &h.workspace_changed,
            EventName::ModeChanged => &h.mode_changed,
            EventName::ThemeChanged => &h.theme_changed,
            EventName::FocusChanged => &h.focus_changed,
            EventName::FocusedDisplayChanged => &h.focused_display_changed,
            EventName::Trigger | EventName::Workspaces => return,
        }
        .clone();
        self.emit_hook_runs(vec![HookRun { event, commands: cmds, env: vars }], self.depth, os, fx);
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
        self.emit_hook(EventName::Startup, BTreeMap::new(), os, fx);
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
            self.emit_hook(
                EventName::WorkspaceChanging,
                env([
                    ("GARY_WM_WORKSPACE", to.to_string()),
                    ("GARY_WM_PREV_WORKSPACE", prev),
                    ("GARY_WM_DISPLAY", (i + 1).to_string()),
                ]),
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
        self.emit_hook(
            EventName::WorkspaceChanged,
            env([
                ("GARY_WM_WORKSPACE", new),
                ("GARY_WM_PREV_WORKSPACE", prev),
                ("GARY_WM_DISPLAY", (i + 1).to_string()),
            ]),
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
            self.emit_hook(
                EventName::ModeChanged,
                env([("GARY_WM_MODE", mode.into()), ("GARY_WM_PREV_MODE", prev.into())]),
                os,
                fx,
            );
        }
    }
    pub(crate) fn hooks_theme_changed(&mut self, change: &ThemeChange, os: &dyn Observe, fx: &mut Vec<Effect>) {
        if self.hooks.started() {
            self.emit_hook(EventName::ThemeChanged, theme_variables(change), os, fx);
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
            return self.emit_hook(EventName::FocusChanged, BTreeMap::new(), os, fx);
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
                self.emit_hook(
                    EventName::FocusedDisplayChanged,
                    env([("GARY_WM_DISPLAY", (cur + 1).to_string()), ("GARY_WM_PREV_DISPLAY", (prev + 1).to_string())]),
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
        let mut runs = Vec::new();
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
                    runs.push(HookRun {
                        event: EventName::WorkspaceChanged,
                        commands: self.config.hooks.workspace_changed.clone(),
                        env: env([
                            ("GARY_WM_WORKSPACE", new),
                            ("GARY_WM_PREV_WORKSPACE", old),
                            ("GARY_WM_DISPLAY", (i + 1).to_string()),
                        ]),
                    });
                }
            }
        }
        if let Some((count, prev)) = display_change {
            self.emit_hook(
                EventName::DisplayChanged,
                env([("GARY_WM_DISPLAYS", count.to_string()), ("GARY_WM_PREV_DISPLAYS", prev.to_string())]),
                os,
                fx,
            );
        }
        if !runs.is_empty() {
            self.emit_hook_runs(runs, self.depth, os, fx);
        }
    }
}
