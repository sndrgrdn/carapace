use super::{Blocker, GaryInsetsAuthority, GaryThemeAuthority, Owner, Phase, ReplyTo, Wm, log};
use crate::effect::{Effect, Level, Reply, Stream};
use crate::event::{CommandOrigin, ConfigLoad, Event};
use crate::hooks::{TRIGGER_CHAIN_LIMIT, TRIGGER_STEP_LIMIT, trigger_run};
use crate::hotkeys::HotkeysEvent;
use crate::notice::{NOTICE_LINE_LIMIT, Notice};
use crate::ports::{Observe, Request, RequestId};
use crate::theme::{ThemeCommand, ThemeConfig, ThemeEvent, ThemeOutput};
use crate::timer::{TimerCommand, TimerId};
use gary_wm_commands::{Subscribed, Subscription};
use gary_wm_config::Borders as BorderConfig;
use gary_wm_config::triggers::{TriggerKey, TriggerName};
use gary_wm_types::WindowId;
use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;

pub const SOCKET_ONLY: &str = "subscribe works only over the socket";
pub const NO_COMMANDS_BOUND: &str = "no commands bound";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Chain {
    pub(crate) requests: BTreeMap<RequestId, u32>,
    pub(crate) timers: BTreeMap<TimerId, u32>,
    pub(crate) focus: Option<(WindowId, u32)>,
    pub(crate) runs: u32,
    pub(crate) flood_said: bool,
}
impl Chain {
    pub(super) fn depth_of(&mut self, event: &Event) -> u32 {
        match event {
            Event::Completed(c) => self.requests.remove(&c.id()),
            Event::Timer(id) => self.timers.remove(id),
            _ => None,
        }
        .unwrap_or(0)
    }
    pub(super) fn record(&mut self, effects: &[Effect], depth: u32) {
        for e in effects {
            if let Effect::Request(r) = e
                && depth > 0
                && let Some(id) = r.answer_id()
            {
                self.requests.entry(id).or_insert(depth);
            }
            if let Effect::Timer(t) = e {
                match t {
                    TimerCommand::Arm { id, .. } if depth > 0 => {
                        self.timers.entry(*id).or_insert(depth);
                    }
                    TimerCommand::Cancel(id) => {
                        self.timers.remove(id);
                    }
                    _ => {}
                }
            }
        }
    }
    pub(crate) fn focus_changed(&mut self, focused: Option<WindowId>) -> u32 {
        match self.focus {
            Some((w, d)) if Some(w) == focused => {
                self.focus = None;
                d
            }
            _ => 0,
        }
    }
}
impl Wm {
    pub(crate) fn at_depth(
        &mut self,
        depth: u32,
        fx: &mut Vec<Effect>,
        work: impl FnOnce(&mut Self, &mut Vec<Effect>),
    ) {
        let outer = std::mem::replace(&mut self.depth, depth);
        let start = fx.len();
        work(self, fx);
        self.chain.record(fx.get(start..).unwrap_or_default(), depth);
        self.depth = outer;
    }
    pub(super) fn apply_config(&mut self, load: ConfigLoad, os: &dyn Observe, fx: &mut Vec<Effect>) -> Vec<String> {
        let mut warnings = Vec::new();
        match load {
            Ok(mut config) => {
                self.disk_gary_palette = Some(config.gary_palette.clone());
                self.disk_gary_insets = Some(config.gary_insets.clone());
                if matches!(self.gary_theme_authority, GaryThemeAuthority::Live { preview: true }) {
                    config.gary_palette = self.config.gary_palette.clone();
                }
                if self.gary_insets_authority == GaryInsetsAuthority::Live {
                    config.gary_insets = self.config.gary_insets.clone();
                }
                let started = self.lifecycle.started();
                let unchanged = started && self.config_error.is_none() && config == self.config;
                let previous = std::mem::replace(&mut self.config, config);
                self.config_error = None;
                if unchanged {
                    return warnings;
                }
                let e = self.theme_config();
                let theme = self.theme_input(e, fx);
                self.hotkeys_step(HotkeysEvent::ConfigApplied, os, fx);
                self.swipe_sync_config(os, fx);
                if started {
                    let workspace_plan_changed = self.config.workspaces != previous.workspaces
                        || self.config.workspace_displays != previous.workspace_displays;
                    let _ = self.coord_update_config(&previous, os, fx);
                    self.update_borders(os, fx);
                    self.frames_config_changed();
                    if workspace_plan_changed {
                        self.reconcile_virtual_workspaces(os, fx);
                    }
                }
                if let Some(change) = &theme.change {
                    self.hooks_theme_changed(change, os, fx);
                }
                warnings = theme.warnings;
                if !started || self.config.start_at_login != previous.start_at_login {
                    fx.push(Effect::LoginItem(self.config.start_at_login));
                }
                if started {
                    if !previous.status_item && self.config.status_item {
                        self.ui_status_item_enabled(fx);
                    }
                    self.ui_refresh(os, fx);
                }
            }
            Err(error) => {
                fx.push(log(Level::Warning, format!("config: {error}, keeping the previous config")));
                self.config_error = Some(error);
            }
        }
        let enabled = self.enablement.is_enabled();
        self.propagate_enabled(enabled, os, fx);
        warnings
    }
    fn set_gary_palette(&mut self, palette: gary_wm_config::GaryPalette, os: &dyn Observe, fx: &mut Vec<Effect>) {
        if self.config.gary_palette == palette {
            return;
        }
        self.config.gary_palette = palette;
        let ev = self.theme_config();
        let _ = self.theme_step(ev, os, fx);
    }

    fn set_gary_insets(&mut self, insets: gary_wm_config::GaryInsets, os: &dyn Observe, fx: &mut Vec<Effect>) {
        if self.config.gary_insets == insets {
            return;
        }
        let previous = self.config.clone();
        self.config.gary_insets = insets;
        if self.lifecycle.started() {
            let _ = self.coord_update_config(&previous, os, fx);
        }
    }

    pub(super) fn apply_gary_theme(
        &mut self,
        palette: gary_wm_config::GaryPalette,
        preview: bool,
        os: &dyn Observe,
        fx: &mut Vec<Effect>,
    ) {
        self.gary_theme_authority = GaryThemeAuthority::Live { preview };
        self.set_gary_palette(palette, os, fx);
    }

    pub(super) fn apply_gary_insets(
        &mut self,
        insets: gary_wm_config::GaryInsets,
        os: &dyn Observe,
        fx: &mut Vec<Effect>,
    ) {
        self.gary_insets_authority = GaryInsetsAuthority::Live;
        self.set_gary_insets(insets, os, fx);
    }

    pub(super) fn handle_gary_bus_disconnected(&mut self, os: &dyn Observe, fx: &mut Vec<Effect>) {
        self.gary_theme_authority = GaryThemeAuthority::Disk;
        self.gary_insets_authority = GaryInsetsAuthority::Disk;
        if let Some(disk_palette) = self.disk_gary_palette.clone() {
            self.set_gary_palette(disk_palette, os, fx);
        }
        if let Some(disk_insets) = self.disk_gary_insets.clone() {
            self.set_gary_insets(disk_insets, os, fx);
        }
    }

    pub(crate) fn start_reload(&mut self, to: ReplyTo, fx: &mut Vec<Effect>) {
        if !self.phase.is_busy() {
            let id = RequestId(self.tokens.issue());
            self.enter_blocker(Blocker::Reload { request: id, reply_to: to });
            self.req(Owner::Reload, Request::LoadConfig(id), fx);
        }
    }
    pub(super) fn reloaded(
        &mut self,
        id: RequestId,
        load: ConfigLoad,
        os: &dyn Observe,
        fx: &mut Vec<Effect>,
        work: &mut VecDeque<Event>,
    ) {
        if !matches!(self.phase, Phase::Busy { blocker: Blocker::Reload { request, .. }, .. } if request == id) {
            return;
        }
        let Phase::Busy { blocker: Blocker::Reload { reply_to, .. }, queued, replies } =
            std::mem::take(&mut self.phase)
        else {
            return;
        };
        self.release_busy_state(replies, queued, work);
        let mut reply = match &load {
            Ok(_) => Reply::Ok(format!("reloaded {}", self.config_path)),
            Err(error) => Reply::Error(format!("config: {error}")),
        };
        let warnings = self.apply_config(load, os, fx);
        if let Reply::Ok(text) = &mut reply {
            for w in warnings {
                text.push('\n');
                text.push_str(&w);
            }
        }
        self.outbox.push((reply_to, reply));
    }
    pub fn look(&self) -> BorderConfig {
        self.theme.resolved().map_or_else(|| self.config.borders.clone(), |r| r.onto(&self.config.borders))
    }
    fn theme_input(&mut self, event: ThemeEvent, fx: &mut Vec<Effect>) -> ThemeOutput {
        let out = self.theme.step(event);
        debug_assert_eq!(self.theme.check_invariants(), Ok(()));
        fx.extend(out.warnings.iter().map(|w| log(Level::Warning, w.clone())));
        out
    }
    pub(super) fn theme_step(&mut self, event: ThemeEvent, os: &dyn Observe, fx: &mut Vec<Effect>) -> ThemeOutput {
        let before = self.look();
        let out = self.theme_input(event, fx);
        let look = self.look();
        if look != before {
            self.borders_redraw(look, os, fx);
        }
        if let Some(change) = &out.change {
            self.hooks_theme_changed(change, os, fx);
        }
        out
    }
    pub(super) fn theme_config(&self) -> ThemeEvent {
        ThemeEvent::Config(Arc::new(ThemeConfig {
            borders: self.config.borders.clone(),
            base: self.config.border_specs,
            themes: self.config.themes.clone(),
            selection: self.config.theme.clone(),
            gary_palette: self.config.gary_palette.clone(),
        }))
    }
    pub(crate) fn theme_command(&mut self, cmd: ThemeCommand, to: ReplyTo, os: &dyn Observe, fx: &mut Vec<Effect>) {
        let out = self.theme_step(ThemeEvent::Command(cmd), os, fx);
        self.outbox.push((to, out.reply.unwrap_or_else(|| Reply::Error("theme: no answer".into()))));
    }
    pub(crate) fn list_themes(&mut self, json: bool, to: ReplyTo) {
        let names = self.config.themes.names().map(|n| n.as_str());
        let text = if json {
            let arr: Vec<serde_json::Value> = names.map(|n| serde_json::Value::String(n.to_owned())).collect();
            serde_json::to_string(&arr).unwrap_or_else(|_| "[]".into())
        } else {
            names.collect::<Vec<_>>().join("\n")
        };
        self.outbox.push((to, Reply::Ok(text)));
    }
    pub fn snapshot(&self, events: &Subscribed) -> Vec<Notice> {
        let theme = self.theme.reported();
        self.hooks.snapshot(events, &self.displays, theme.as_ref())
    }
    pub(crate) fn subscribe(&mut self, sub: &Subscription, origin: CommandOrigin, to: ReplyTo) {
        let reply = match origin {
            CommandOrigin::Socket => Reply::Stream(Stream {
                events: sub.events.clone(),
                initial: if sub.send_initial { self.snapshot(&sub.events) } else { Vec::new() },
            }),
            _ => Reply::Error(SOCKET_ONLY.into()),
        };
        self.outbox.push((to, reply));
    }
    pub(crate) fn run_trigger(
        &mut self,
        name: &TriggerName,
        pairs: &[(TriggerKey, String)],
        to: ReplyTo,
        os: &dyn Observe,
        fx: &mut Vec<Effect>,
    ) {
        if self.depth >= TRIGGER_CHAIN_LIMIT {
            return self.outbox.push((
                to,
                Reply::Error(format!("trigger {name}: more than {TRIGGER_CHAIN_LIMIT} triggers deep; not run")),
            ));
        }
        let run = trigger_run(&self.config.triggers, name, pairs);
        let len = Notice::of(&run).line().len();
        if len > NOTICE_LINE_LIMIT {
            return self.outbox.push((
                to,
                Reply::Error(format!(
                    "trigger {name}: its notice would be a {len}-byte line, longer than the {NOTICE_LINE_LIMIT} bytes a stream line may be; not run"
                )),
            ));
        }
        if self.chain.runs < TRIGGER_STEP_LIMIT {
            self.chain.runs += 1;
        } else {
            if !std::mem::replace(&mut self.chain.flood_said, true) || matches!(to, ReplyTo::Command(_)) {
                self.outbox.push((
                    to,
                    Reply::Error(format!(
                        "trigger {name}: more than {TRIGGER_STEP_LIMIT} triggers in one step; not run"
                    )),
                ));
            }
            return;
        }
        self.outbox.push((to, Reply::Ok(if run.commands.is_empty() { NO_COMMANDS_BOUND } else { "" }.to_owned())));
        self.emit_hook_runs(vec![run], self.depth.saturating_add(1), os, fx);
    }
}
