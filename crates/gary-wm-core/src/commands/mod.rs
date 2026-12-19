mod queries;
mod workspaces;
use crate::coordinator::FlushMode;
use crate::displays::{FocusedBy, front_window};
use crate::effect::{Effect, Level, LogLine, Reply};
use crate::event::{CommandOrigin, Completion, Event};
use crate::hotkeys::HotkeysEvent;
use crate::model::DisplayInfo;
use crate::ports::{AxReply, FocusRequest, ListScope, Observe, Request, RequestId, SpawnRequest};
use crate::root::{Blocker, Owner, Phase, ReplyTo, Wm};
use crate::timer::Token;
use gary_wm_commands::{
    BoundariesAction, Command, FocusEdge, LayoutName, ModeList, MonitorTarget, ResizeDimension, Toggle, WindowVariable,
    WorkspaceTarget, direction_word, next_layout,
};
use gary_wm_layout::{Op, Outcome as LayoutOutcome, Workspace};
use gary_wm_types::{Direction, Orientation, WindowId, swift::text};
pub use queries::{WindowEntry, window_list};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
pub use workspaces::TitleQuery;

const NOT_RUNNING: &str = "tiling is not running";
const FINDER: &str = "com.apple.finder";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub line: String,
    pub origin: CommandOrigin,
    pub to: ReplyTo,
    pub env: BTreeMap<String, String>,
    pub depth: u32,
}
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Commands {
    pub(crate) spawns: BTreeSet<RequestId>,
}
impl Commands {
    pub fn owns_spawn(&self, id: RequestId) -> bool {
        self.spawns.contains(&id)
    }
}
impl Wm {
    fn in_cmd<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        let prev = std::mem::replace(&mut self.in_command, true);
        let out = f(self);
        self.in_command = prev;
        out
    }
    pub(crate) fn run_line(
        &mut self,
        line: &str,
        origin: CommandOrigin,
        to: ReplyTo,
        env: BTreeMap<String, String>,
        os: &dyn Observe,
        fx: &mut Vec<Effect>,
    ) {
        if matches!(origin, CommandOrigin::Socket | CommandOrigin::Menu) && line == "recover" {
            if self.recovery.recoverable() == 0 {
                self.outbox.push((to, Reply::Error("no windows from a previous session to restore".into())));
            } else {
                self.set_enabled_with_restore_reply(false, Some(to), os, fx);
            }
            return;
        }
        match Command::parse(line) {
            Ok(cmd) => self.run_command(cmd, origin, to, None, env, os, fx),
            Err(err) => self.outbox.push((to, Reply::Error(err.to_string()))),
        }
    }
    #[expect(clippy::too_many_arguments, reason = "command invocation context")]
    fn run_command(
        &mut self,
        cmd: Command,
        origin: CommandOrigin,
        to: ReplyTo,
        implicit: Option<WindowId>,
        env: BTreeMap<String, String>,
        os: &dyn Observe,
        fx: &mut Vec<Effect>,
    ) {
        match cmd {
            Command::Enable(t) => {
                let on = match t {
                    Toggle::On => true,
                    Toggle::Off => false,
                    Toggle::Toggle => !self.enablement.is_enabled(),
                };
                self.set_enabled(on, os, fx);
                self.outbox.push((to, Reply::Ok(if on { "enabled" } else { "disabled" }.into())));
            }
            Command::ReloadConfig => self.start_reload(to, fx),
            Command::Mode(name) => {
                let name = name.as_str().to_owned();
                let reply = if self.config.modes.contains_key(&name) {
                    self.hotkeys_step(HotkeysEvent::SetMode(name.clone()), os, fx);
                    Reply::Ok(format!("mode {name}"))
                } else {
                    Reply::Error(format!("no mode '{name}' in the config"))
                };
                self.outbox.push((to, reply));
            }
            Command::Trigger(t) => self.run_trigger(&t.name, &t.pairs, to, os, fx),
            Command::Subscribe(sub) => self.subscribe(&sub, origin, to),
            Command::Theme(c) => self.theme_command(c, to, os, fx),
            Command::ListThemes { json } => self.list_themes(json, to),
            other => {
                let outcome = self.in_cmd(|wm| {
                    if wm.phase.is_busy() {
                        Ok(Reply::Error("a command is still running".into()))
                    } else {
                        wm.dispatch_command(other, implicit, env, os, fx)
                    }
                });
                match outcome {
                    Ok(r) => self.outbox.push((to, r)),
                    Err(titles) => self.enter_blocker(Blocker::CommandRun { reply_to: to, titles }),
                }
            }
        }
    }
    pub(crate) fn run_binding(
        &mut self,
        cmds: Vec<String>,
        mode_after: Option<String>,
        os: &dyn Observe,
        fx: &mut Vec<Effect>,
        work: &mut VecDeque<Event>,
    ) {
        let mut rest = cmds.into_iter();
        while let Some(line) = rest.next() {
            let to = ReplyTo::Binding(line.clone());
            match Command::parse(&line) {
                Ok(cmd) => self.run_command(cmd, CommandOrigin::Binding, to, None, BTreeMap::new(), os, fx),
                Err(e) => self.outbox.push((to, Reply::Error(e.to_string()))),
            }
            if self.phase.is_busy() {
                let commands: Vec<String> = rest.collect();
                if !commands.is_empty() || mode_after.is_some() {
                    work.push_front(Event::HotkeyMatched { commands, mode_after });
                }
                return;
            }
        }
        self.hotkeys_step(HotkeysEvent::BatchRan { predicted: mode_after.is_some() }, os, fx);
    }
    pub(crate) fn run_lines(&mut self, lines: impl IntoIterator<Item = Line>, os: &dyn Observe, fx: &mut Vec<Effect>) {
        let before = self.lines.len();
        self.lines.extend(lines);
        if !(self.draining && self.lines.len() > before && self.lines.range(before..).all(|l| l.depth > 0)) {
            self.resume_lines(os, fx);
        }
    }
    pub(crate) fn resume_lines(&mut self, os: &dyn Observe, fx: &mut Vec<Effect>) {
        while !self.phase.is_busy() && self.lifecycle.takes_commands() && !self.in_command {
            let Some(l) = self.lines.pop_front() else { return };
            let draining = std::mem::replace(&mut self.draining, true);
            self.at_depth(l.depth, fx, |wm, fx| wm.run_line(&l.line, l.origin, l.to, l.env, os, fx));
            self.draining = draining;
        }
    }
    pub(crate) fn run_rule(&mut self, token: Token, os: &dyn Observe, fx: &mut Vec<Effect>) {
        if let Some(r) = self.classifier.take_rule(token) {
            self.run_command(r.command, CommandOrigin::Rule, ReplyTo::Rule, r.implicit, BTreeMap::new(), os, fx);
        }
    }
    pub(crate) fn command_completed(&mut self, c: &Completion, fx: &mut Vec<Effect>, work: &mut VecDeque<Event>) {
        match c {
            Completion::Spawned { id, result } => {
                if self.commands.spawns.remove(id)
                    && let Err(e) = result
                {
                    fx.push(Effect::Log(LogLine::plain(Level::Warning, format!("exec /bin/sh: {e}"))));
                }
            }
            Completion::Ax { id, result } => {
                let done = match &mut self.phase {
                    Phase::Busy { blocker: Blocker::CommandRun { titles, .. }, .. } => {
                        let Some(row) = titles.pending.remove(id) else { return };
                        if let (Ok(AxReply::Title(Some(t))), Some(vals)) = (result, titles.rows.get_mut(row)) {
                            vals.insert(WindowVariable::WindowTitle, t.clone());
                        }
                        titles.pending.is_empty()
                    }
                    Phase::Idle | Phase::Busy { .. } => false,
                };
                if done
                    && let Phase::Busy { blocker: Blocker::CommandRun { reply_to, titles }, queued, replies } =
                        std::mem::take(&mut self.phase)
                {
                    let text = titles.format.render(&titles.rows);
                    self.release_busy_state(replies, queued, work);
                    self.outbox.push((reply_to, Reply::Ok(text)));
                }
            }
            _ => {}
        }
    }
    fn dispatch_command(
        &mut self,
        mut cmd: Command,
        mut window: Option<WindowId>,
        env: BTreeMap<String, String>,
        os: &dyn Observe,
        fx: &mut Vec<Effect>,
    ) -> Result<Reply, TitleQuery> {
        if let Some(id) = cmd.window() {
            let known = self.lifecycle.started().then(|| self.coordinator.windows());
            let info = os.window(id).ok().flatten();
            let space =
                info.as_ref().and_then(|i| i.space).or_else(|| known.and_then(|t| t.get(id)).and_then(|w| w.space));
            let ok = window_list(os, Some(&[id]), known).iter().any(|w| w.id == id)
                && !info.as_ref().is_some_and(|i| i.minimized)
                && !self.is_excluded_native_space(space)
                && self.lifecycle.started()
                && self.coordinator.is_floating(id).is_some()
                && self.virtual_ws.workspace_of(id).is_some();
            if !ok {
                return Ok(Reply::Error(format!(
                    "window {id} is not a managed window on a numbered workspace; see `gary-wm list-windows --all`"
                )));
            }
            if let Command::MoveWindowToWorkspace { target, .. } = &mut cmd {
                let rel = self.virtual_ws.workspace_of(id);
                match self.resolve_workspace(*target, rel, os, fx) {
                    Ok(n) => {
                        *target = WorkspaceTarget::Number(
                            gary_wm_commands::Ordinal::new(i64::try_from(n.get()).unwrap_or(i64::MAX))
                                .unwrap_or(gary_wm_commands::Ordinal::MAX),
                        );
                    }
                    Err(t) => return Ok(Reply::Error(t)),
                }
            }
            window = Some(id);
        }
        let reply = match cmd {
            Command::Workspace(t) => self.switch_workspace(t, os, fx),
            Command::WorkspaceBackAndForth => self.back_and_forth_workspace(os, fx),
            Command::MoveWindowToWorkspace { target, follow, .. } => {
                let w = window.or_else(|| self.focused_window_id(os));
                self.move_window_to_workspace(target, follow, w, os, fx)
            }
            Command::MoveWindowToDisplay { target, follow, .. } => {
                let w = window.or_else(|| self.focused_window_id(os));
                self.move_window_to_display(target, follow, w, os, fx)
            }
            Command::Focus { direction, edge } => self.cmd_focus(direction, edge, os, fx),
            Command::FocusMonitor(t) => self.cmd_focus_monitor(Ok(t), os, fx),
            Command::FocusMonitorNumber(n) => self.cmd_focus_monitor(Err(n.get()), os, fx),
            Command::Layout { names, .. } => self.cmd_layout(&names, window, os, fx),
            Command::Move(d) => self.cmd_tree(&format!("move {}", direction_word(d)), Op::Move(d), os, fx),
            Command::JoinWith(d) => self.cmd_tree(&format!("join-with {}", direction_word(d)), Op::Join(d), os, fx),
            Command::Resize { dimension, by } => {
                let along = match dimension {
                    ResizeDimension::Smart => None,
                    ResizeDimension::Width => Some(Orientation::Horizontal),
                    ResizeDimension::Height => Some(Orientation::Vertical),
                };
                #[expect(clippy::cast_precision_loss, reason = "matches CGFloat(Int)")]
                let op = Op::ResizeBy { delta: by as f64, along };
                self.cmd_tree(&format!("resize {} {by}", dimension.as_str()), op, os, fx)
            }
            Command::Fullscreen => self.cmd_tree("fullscreen", Op::ToggleFullscreen, os, fx),
            Command::FlattenWorkspaceTree => self.cmd_tree("flatten-workspace-tree", Op::Flatten, os, fx),
            Command::BalanceSizes => self.cmd_tree("balance-sizes", Op::BalanceSizes, os, fx),
            Command::Retile if self.lifecycle.started() => {
                self.coord_reconcile(os, fx);
                Reply::Ok("retiled".into())
            }
            Command::ClearMinimumSizes if self.lifecycle.started() => {
                self.frames_forget_minimums(fx);
                self.coordinator.mark_all_flush(FlushMode::Animate);
                Reply::Ok("cleared minimum sizes".into())
            }
            Command::DebugState if self.lifecycle.started() => {
                self.reconcile_displays(os, fx);
                Reply::Ok(self.debug_state(os))
            }
            Command::Retile | Command::ClearMinimumSizes | Command::DebugState => Reply::Error(NOT_RUNNING.into()),
            Command::ListWindows(q) => return self.cmd_list_windows(q, os, fx),
            Command::ListWorkspaces(q) => Reply::Ok(self.cmd_list_workspaces(&q, os, fx)),
            Command::ListMonitors(q) => Reply::Ok(self.cmd_list_monitors(&q, os, fx)),
            Command::ListModes(ModeList::Current) => Reply::Ok(self.hotkeys.mode().to_owned()),
            Command::ListModes(ModeList::All) => {
                let mut names: Vec<&str> = self.config.modes.keys().map(String::as_str).collect();
                names.sort_by(|a, b| text::compare(a, b));
                let (m, o): (Vec<_>, Vec<_>) = names.into_iter().partition(|n| *n == "main");
                Reply::Ok(m.into_iter().chain(o).collect::<Vec<_>>().join("\n"))
            }
            Command::ExecAndForget(shell) => {
                let id = RequestId(self.tokens.issue());
                self.commands.spawns.insert(id);
                self.req(
                    Owner::Commands,
                    Request::Spawn(SpawnRequest { id, command: shell.as_str().to_owned(), env }),
                    fx,
                );
                Reply::Ok(String::new())
            }
            _ => Reply::Error(format!("'{cmd}' is run by the root")),
        };
        Ok(reply)
    }
    fn apply_on(&mut self, win: WindowId, name: &str, op: &Op, fx: &mut Vec<Effect>) -> Option<LayoutOutcome> {
        if !self.lifecycle.started() {
            return None;
        }
        let ws = self.coordinator.workspace_of(win);
        let out = self.coordinator.command_on(win, |w| w.apply(op))?;
        if out == LayoutOutcome::Lost {
            let s = ws.map_or_else(|| "none".to_owned(), |s| s.to_string());
            fx.push(Effect::Log(LogLine::plain(
                Level::Warning,
                format!("{name}: the layout lost its way in the tree of workspace {s}; nothing changed"),
            )));
        }
        Some(out)
    }
    fn cmd_tree(&mut self, name: &str, op: Op, os: &dyn Observe, fx: &mut Vec<Effect>) -> Reply {
        if !self.lifecycle.started() {
            return Reply::Error(NOT_RUNNING.into());
        }
        let changed = match self.effective_focused(os).and_then(|w| self.apply_on(w, name, &op, fx)) {
            None => return Reply::Error(format!("{name}: the focused window is not tiled")),
            Some(LayoutOutcome::Changed(c)) => c,
            Some(LayoutOutcome::Done | LayoutOutcome::Setting(_)) => true,
            Some(LayoutOutcome::Lost) => !matches!(op, Op::Move(_) | Op::Join(_) | Op::ResizeBy { .. }),
        };
        Reply::Ok(if changed { name.to_owned() } else { format!("{name}: nothing to do") })
    }
    fn cmd_layout(
        &mut self,
        names: &gary_wm_commands::NonEmpty<LayoutName>,
        window: Option<WindowId>,
        os: &dyn Observe,
        fx: &mut Vec<Effect>,
    ) -> Reply {
        if !self.lifecycle.started() {
            return Reply::Error(NOT_RUNNING.into());
        }
        let id = window.or_else(|| self.effective_focused(os));
        let (Some(id), Some(floating)) = (id, id.and_then(|id| self.coordinator.is_floating(id))) else {
            return Reply::Error("layout: no window gary-wm manages is focused".into());
        };
        let mut cur = vec![if floating { LayoutName::Floating } else { LayoutName::Tiling }];
        if !floating && let Some((c, axis)) = self.coordinator.layout_container(id) {
            cur.extend(LayoutName::describing(c.mode(), c.orientation(), axis));
        }
        let name = next_layout(names, &cur);
        match name {
            LayoutName::Floating | LayoutName::Tiling => {
                self.coord_set_floating(id, name == LayoutName::Floating, os, fx);
            }
            _ => {
                if floating {
                    self.coord_set_floating(id, false, os, fx);
                }
                let _ = self.apply_on(
                    id,
                    &format!("layout {name}"),
                    &Op::SetLayout { mode: name.mode(), orientation: name.orientation() },
                    fx,
                );
            }
        }
        Reply::Ok(format!("layout {name}"))
    }
    fn cmd_focus(&mut self, dir: Direction, edge: FocusEdge, os: &dyn Observe, fx: &mut Vec<Effect>) -> Reply {
        if self.lifecycle.started() {
            self.cancel_refocus(os, fx);
        }
        let (outer, action) = match edge {
            FocusEdge::Workspace(a) => (false, BoundariesAction::from(a)),
            FocusEdge::AllMonitorsOuterFrame(a) => (true, a),
        };
        let mut tree_focus = |wm: &mut Self, wrapping: bool| -> Option<Option<WindowId>> {
            let w = wm.effective_focused(os)?;
            if wm.apply_on(
                w,
                &format!("focus {}", direction_word(dir)),
                &Op::FocusToward { direction: dir, wrapping },
                fx,
            )? != LayoutOutcome::Changed(true)
            {
                return Some(None);
            }
            Some(wm.coordinator.workspace_of(w).and_then(|s| wm.coordinator.workspace(s)).and_then(Workspace::focused))
        };
        let Some(found) = tree_focus(self, false) else {
            return self.focus_on_screen(dir, os, fx);
        };
        if let Some(id) = found {
            return self.cmd_focus_window(id, os, fx);
        }
        if outer
            && let Some(from) = self
                .effective_focused(os)
                .and_then(|w| self.displays.display_of_window(os, &self.virtual_ws, w).cloned())
            && let Some(d) = step_display(
                &displays_in_line(&from, dir.orientation(), self.displays.displays()),
                &from,
                dir.is_forward(),
                action == BoundariesAction::WrapAroundAllMonitors,
            )
        {
            let w = self
                .lifecycle
                .started()
                .then(|| {
                    self.active_workspace_on(&d.uuid)
                        .and_then(|ws| self.coordinator.workspace(ws))
                        .and_then(|w| w.edge_window(dir.opposite()))
                })
                .flatten();
            return self.cmd_focus_display(&d, w, os, fx);
        }
        let word = direction_word(dir);
        match action {
            BoundariesAction::Stop | BoundariesAction::WrapAroundAllMonitors => Reply::Ok(format!("no window {word}")),
            BoundariesAction::Fail => Reply::Error(format!("no window {word}")),
            BoundariesAction::WrapAroundTheWorkspace => match tree_focus(self, true) {
                Some(Some(id)) => self.cmd_focus_window(id, os, fx),
                _ => Reply::Ok("no window to wrap around to".into()),
            },
        }
    }
    fn cmd_focus_monitor(
        &mut self,
        which: Result<MonitorTarget, i64>,
        os: &dyn Observe,
        fx: &mut Vec<Effect>,
    ) -> Reply {
        self.reconcile_displays(os, fx);
        let display = match which {
            Err(n) => {
                let all = self.displays.displays();
                match usize::try_from(n - 1).ok().and_then(|i| all.get(i)).cloned() {
                    Some(d) => d,
                    None => return Reply::Error(format!("no display {n}, there are {}", all.len())),
                }
            }
            Ok(target) => {
                let Some(from) = self.focused_display(os) else { return Reply::Error("no display".into()) };
                let line = match target.direction() {
                    Some(dir) => displays_in_line(&from, dir.orientation(), self.displays.displays()),
                    None => {
                        let mut l = self.displays.displays().to_vec();
                        l.sort_by(|a, b| {
                            (a.frame.min_x(), a.frame.min_y())
                                .partial_cmp(&(b.frame.min_x(), b.frame.min_y()))
                                .unwrap_or(std::cmp::Ordering::Equal)
                        });
                        l
                    }
                };
                let fwd = target.direction().map_or(target == MonitorTarget::Next, Direction::is_forward);
                match step_display(&line, &from, fwd, false) {
                    Some(d) => d,
                    None => {
                        return Reply::Error(if target.direction().is_none() {
                            format!("no {target} display")
                        } else {
                            format!("no display {target} of the focused one")
                        });
                    }
                }
            }
        };
        let w = self
            .lifecycle
            .started()
            .then(|| {
                self.active_workspace_on(&display.uuid)
                    .and_then(|ws| self.coordinator.workspace(ws))
                    .and_then(Workspace::focused)
            })
            .flatten();
        self.cmd_focus_display(&display, w, os, fx)
    }
    pub(super) fn cmd_focus_display(
        &mut self,
        display: &DisplayInfo,
        window: Option<WindowId>,
        os: &dyn Observe,
        fx: &mut Vec<Effect>,
    ) -> Reply {
        if self.lifecycle.started() {
            self.cancel_refocus(os, fx);
        }
        if let Some(w) = window {
            return self.cmd_focus_window(w, os, fx);
        }
        if let Some(ws) = self.active_workspace_on(&display.uuid) {
            drop(self.virtual_ws.switch(ws));
        }
        self.focus_desktop(display, os, fx);
        if self.displays.set_focus_override(FocusedBy::Display(display.uuid.clone())) {
            self.hooks_override_changed(fx);
        }
        let ord = self.displays.displays().iter().position(|d| d.uuid == display.uuid).unwrap_or(0) + 1;
        Reply::Ok(format!("focused display {ord}"))
    }
    fn cmd_focus_window(&mut self, id: WindowId, os: &dyn Observe, fx: &mut Vec<Effect>) -> Reply {
        let Some(app) = self
            .lifecycle
            .started()
            .then(|| self.coordinator.windows().get(id).map(|w| w.app_name.clone().unwrap_or_default()))
            .flatten()
        else {
            return Reply::Error(format!("window {id} is gone"));
        };
        self.focus_id(id, os, fx);
        Reply::Ok(format!("focused window {id} {app}"))
    }
    fn focus_on_screen(&mut self, dir: Direction, os: &dyn Observe, fx: &mut Vec<Effect>) -> Reply {
        self.reconcile_displays(os, fx);
        let Some(main) = self.displays.main_or_first() else {
            return Reply::Error("no display".into());
        };
        let visible_ids: Option<Vec<WindowId>> = if self.lifecycle.started() {
            Some(self.virtual_ws.visible_windows().into_iter().collect())
        } else {
            main.current.and_then(|s| os.space_window_ids(s, false).ok())
        };
        let windows =
            window_list(os, visible_ids.as_deref(), self.lifecycle.started().then(|| self.coordinator.windows()));
        let front = self.focused_window_id(os);
        let Some(front) = windows.iter().find(|w| Some(w.id) == front) else {
            return Reply::Error("no focused window".into());
        };
        let (x0, y0) = (front.frame.mid_x(), front.frame.mid_y());
        let dist = |w: &WindowEntry| (w.frame.mid_x() - x0).hypot(w.frame.mid_y() - y0);
        let Some(next) = windows
            .iter()
            .filter(|w| {
                let (dx, dy) = (w.frame.mid_x() - x0, w.frame.mid_y() - y0);
                match dir {
                    Direction::Left => dx < 0.0 && dx.abs() >= dy.abs(),
                    Direction::Right => dx > 0.0 && dx.abs() >= dy.abs(),
                    Direction::Up => dy < 0.0 && dy.abs() >= dx.abs(),
                    Direction::Down => dy > 0.0 && dy.abs() >= dx.abs(),
                }
            })
            .min_by(|a, b| dist(a).partial_cmp(&dist(b)).unwrap_or(std::cmp::Ordering::Equal))
            .cloned()
        else {
            return Reply::Error(format!("no window {}", direction_word(dir)));
        };
        self.focus_window(next.pid, next.id, os, fx);
        Reply::Ok(format!("focused window {} {}", next.id, next.app))
    }
    pub(super) fn focus_desktop(&mut self, display: &DisplayInfo, os: &dyn Observe, fx: &mut Vec<Effect>) {
        let (Some(finder), Some(front)) = (os.running_apps(FINDER).first().copied(), os.frontmost()) else { return };
        let active_ws = self.active_workspace_on(&display.uuid);
        if active_ws.is_some() && front_window(os).and_then(|w| self.virtual_ws.workspace_of(w)) == active_ws {
            return;
        }
        let known = self.lifecycle.started().then(|| self.coordinator.windows());
        let has_visible_finder_win = os.window_list(ListScope::OnScreen).unwrap_or_default().iter().any(|w| {
            w.pid == finder
                && w.level == 0
                && known.and_then(|t| t.get(w.id)).is_some_and(crate::windows::Window::is_normal)
                && !self.park_table.is_parked_or_settling(w.id)
                && self.virtual_ws.workspace_of(w.id).is_none_or(|ws| self.virtual_ws.is_workspace_visible(ws))
        });
        let desktop_wid = os.desktop_role_windows(display.uuid.as_str()).into_iter().next();
        if front == finder && (os.is_desktop_focused(finder) || has_visible_finder_win || desktop_wid.is_none()) {
            return;
        }
        let app = os.app(front).and_then(|a| a.name).unwrap_or_else(|| "the front app".into());
        if let Some(desktop_wid) = desktop_wid {
            fx.push(Effect::Log(LogLine::plain(
                Level::Info,
                format!("focus: focused Finder desktop window {desktop_wid} in place of {app}"),
            )));
            self.follow_own_switch_on(Some(display.uuid.clone()), fx);
            let id = RequestId(self.tokens.issue());
            self.req(
                Owner::Focus,
                Request::Focus(FocusRequest::Window {
                    id,
                    pid: finder,
                    window: desktop_wid,
                    same_app: front == finder,
                }),
                fx,
            );
        } else if !has_visible_finder_win {
            fx.push(Effect::Log(LogLine::plain(
                Level::Info,
                format!("focus: activated Finder in place of {app}, which has no window here"),
            )));
            self.follow_own_switch_on(Some(display.uuid.clone()), fx);
            fx.push(Effect::Request(Request::Focus(FocusRequest::Activate(finder))));
        } else {
            fx.push(Effect::Log(LogLine::plain(
                Level::Info,
                format!("focus: left the keyboard with {app}, activating Finder would show its window"),
            )));
        }
    }
}
fn step_display(line: &[DisplayInfo], from: &DisplayInfo, fwd: bool, wrap: bool) -> Option<DisplayInfo> {
    let i = line.iter().position(|d| d.uuid == from.uuid)?;
    (if fwd { i.checked_add(1) } else { i.checked_sub(1) })
        .and_then(|j| line.get(j))
        .or_else(|| wrap.then(|| if fwd { line.first() } else { line.last() }).flatten())
        .cloned()
}
fn displays_in_line(from: &DisplayInfo, axis: Orientation, all: &[DisplayInfo]) -> Vec<DisplayInfo> {
    let (horiz, f) = (axis == Orientation::Horizontal, from.frame);
    let mut line: Vec<DisplayInfo> = all
        .iter()
        .filter(|d| {
            let g = d.frame;
            d.uuid == from.uuid
                || if horiz {
                    g.max_y().min(f.max_y()) > g.min_y().max(f.min_y())
                } else {
                    g.max_x().min(f.max_x()) > g.min_x().max(f.min_x())
                }
        })
        .cloned()
        .collect();
    line.sort_by(|a, b| {
        let (x, y) = if horiz { (a.frame.min_x(), b.frame.min_x()) } else { (a.frame.min_y(), b.frame.min_y()) };
        x.partial_cmp(&y).unwrap_or(std::cmp::Ordering::Equal)
    });
    line
}
