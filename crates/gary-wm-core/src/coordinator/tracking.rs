use super::Tiling;
use super::tabs::{Departing, GHOSTTY, TAB_HANDOFF_SETTLE, TabEligibility, Tile, settle_cycles_for};
use crate::displays::FocusLookup;
use crate::effect::{Effect, Level, LogLine, Stamp, arm_timer, cancel_timer};
use crate::event::SkyKind;
use crate::modal_rescue::ModalRescueEvent;
use crate::model::DisplayUuid;
use crate::parking::{ParkEvent, ParkState};
use crate::ports::{AxError, AxOp, AxReply, AxRequest, AxSnapshot, Observe, Request, RequestId};
use crate::root::{Owner, Wm};
use crate::time::Instant;
use crate::timer::{TimerKind, Token, Tokens};
use crate::windows::{Change, Window, WindowEvent, WindowKind, window_kind};
use gary_wm_commands::{Command, LayoutName};
use gary_wm_config::{Config, WorkspaceNumber};
use gary_wm_types::{Point, WindowId};
use std::collections::BTreeMap;
use std::time::Duration;

const SETTLE_LIMIT: Duration = Duration::from_secs(1);
const CLASSIFY_RETRY: Duration = Duration::from_millis(200);
const TITLE_BAR_OPTIONAL: &str = "com.google.Chrome com.apple.ActivityMonitor org.gimp.gimp-2.10 com.valvesoftware.steam.helper org.alacritty net.kovidgoyal.kitty com.github.wez.wezterm com.googlecode.iterm2 org.qutebrowser.qutebrowser org.gnu.Emacs com.microsoft.VSCode com.vscodium company.thebrowser.Browser";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleRun {
    pub command: Command,
    pub implicit: Option<WindowId>,
}
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Classifier {
    pub(crate) pending: BTreeMap<Token, RuleRun>,
}
impl Classifier {
    pub fn owns_later(&self, token: Token) -> bool {
        self.pending.contains_key(&token)
    }
    pub fn take_rule(&mut self, token: Token) -> Option<RuleRun> {
        self.pending.remove(&token)
    }
    fn classify(
        &mut self,
        cfg: &Config,
        tokens: &mut Tokens,
        w: &Window,
        snap: &AxSnapshot,
        fx: &mut Vec<Effect>,
    ) -> (bool, bool) {
        let kind = window_kind(snap.subrole.as_deref()).unwrap_or(WindowKind::Panel);
        let bundle = w.bundle_id.as_deref();
        let (mut floats, mut cmds) = (None, Vec::new());
        for cmd in cfg
            .rules
            .iter()
            .filter(|r| r.matches(bundle))
            .flat_map(|r| r.run.iter().filter_map(|t| Command::parse(t).ok()))
        {
            match &cmd {
                Command::Layout { names, window: None } if names.len() == 1 => match names.first() {
                    LayoutName::Floating => floats = Some(true),
                    LayoutName::Tiling => floats = Some(false),
                    _ => cmds.push(cmd),
                },
                _ => cmds.push(cmd),
            }
        }
        let lacks_fs = !bundle.is_some_and(|b| TITLE_BAR_OPTIONAL.split(' ').any(|x| x == b))
            && snap.fullscreen_button != Some(true)
            && (bundle != Some(GHOSTTY) || snap.close_button == Some(true));
        let floating = kind != WindowKind::Normal
            || !snap.resizable
            || floats.unwrap_or(cfg.float_windows_without_fullscreen && lacks_fs);
        let runs_rules = !cmds.is_empty();
        for command in cmds {
            let t = arm_timer(tokens, fx, TimerKind::Later, Duration::ZERO);
            self.pending.insert(t, RuleRun { command, implicit: Some(w.id) });
        }
        (floating, runs_rules)
    }
}
#[derive(Debug, Clone, PartialEq)]
pub enum Tracked {
    Classifying {
        request: RequestId,
        deadline: Option<Instant>,
        floating: Option<bool>,
        adopt: Option<DisplayUuid>,
        tabs: TabEligibility,
    },
    Settling {
        deadline: Instant,
        floating: Option<bool>,
        retry: Option<Token>,
        adopt: Option<DisplayUuid>,
        tabs: TabEligibility,
    },
    Floating {
        tabs: TabEligibility,
    },
    Tiling(Tile),
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Placement {
    pub floating: bool,
    pub workspace: Option<WorkspaceNumber>,
}
impl Tracked {
    pub(crate) fn cancel_timers(&self, id: WindowId, fx: &mut Vec<Effect>) {
        cancel_timers(id, self, fx);
    }
    pub const fn tab_eligibility(&self) -> TabEligibility {
        match *self {
            Self::Classifying { tabs, .. } | Self::Settling { tabs, .. } | Self::Floating { tabs } => tabs,
            Self::Tiling(tile) => tile.tab_eligibility(),
        }
    }
    pub fn placement(&self) -> Option<Placement> {
        match self {
            Self::Classifying { .. } | Self::Settling { .. } => None,
            Self::Floating { .. } => Some(Placement { floating: true, workspace: None }),
            Self::Tiling(Tile::Tiled { workspace, .. }) => {
                Some(Placement { floating: false, workspace: Some(*workspace) })
            }
            Self::Tiling(Tile::Untiled { .. } | Tile::Held { .. }) => {
                Some(Placement { floating: false, workspace: None })
            }
        }
    }
}
impl Wm {
    pub(super) fn coord_handle(&mut self, event: WindowEvent, os: &dyn Observe, fx: &mut Vec<Effect>) {
        if event.window().is_none_or(|w| w.is_window_manager() || w.is_dock()) {
            self.coord_update_overview(os, fx);
        }
        let before = event.window().and_then(|w| self.coordinator.placement(w.id));
        let before_ws = event.window().and_then(|w| self.virtual_ws.workspace_of(w.id));
        let mut defer_park = false;
        match &event.change {
            Change::Removed(w) => {
                self.close_watch_window_removed(w.id, fx);
                if self.drag.dragging() == Some(w.id) {
                    self.drag_cancel(fx);
                }
                self.frames_forget_window(w.id, fx);
                self.virtual_ws.remove_window(w.id);
                drop(self.park_table.step(self.now, ParkEvent::WindowClosed(w.id)));
                self.cancel_park_restore_retry(w.id, fx);
                self.park_displays.remove(&w.id);
                drop(self.modal_rescue.step(self.now, ModalRescueEvent::WindowClosed(w.id)));
                self.pre_park_frames.remove(&w.id);
                if let Some(prev) = self.coordinator.tracked.remove(&w.id) {
                    cancel_timers(w.id, &prev, fx);
                    if let Tracked::Tiling(Tile::Tiled { workspace, .. }) = prev
                        && !self.coord_take_over_tile(w.id, workspace, os, fx)
                    {
                        self.coordinator.edit(workspace, |ws| ws.remove(w.id));
                    }
                    self.coord_settle_tabs(w.id, os, fx);
                }
            }
            Change::Added(w) | Change::Updated(w) => {
                let fast_moved = matches!(event.change, Change::Updated(_))
                    && matches!(event.cause, SkyKind::WindowMove | SkyKind::WindowResize)
                    && self.is_fast_moved_placed(w);
                if !fast_moved {
                    let w = w.clone();
                    defer_park = self.coord_track_window_with(&w, false, TabEligibility::Eligible, os, fx);
                }
            }
            Change::None => {}
        }
        self.borders_window(&event, fx);
        self.focus_on_window(&event, before, before_ws, os, fx);
        if matches!(event.cause, SkyKind::WindowMove | SkyKind::WindowResize)
            && let Some(w) = event.window().cloned()
        {
            let park_state = self.park_table.state(w.id).copied();
            if matches!(
                park_state,
                Some(
                    ParkState::Settling { .. }
                        | ParkState::Parked { .. }
                        | ParkState::Restoring { .. }
                        | ParkState::RestoreStalled { .. }
                )
            ) && matches!(event.change, Change::Added(_) | Change::Updated(_))
            {
                self.park_observed_frame(w.id, w.frame, os, fx);
            }
            if !self.park_table.is_parked_or_settling(w.id) && self.virtual_ws.is_window_visible(w.id) {
                self.drag_frame_changed(w.id, os, fx);
                if matches!(event.change, Change::Added(_) | Change::Updated(_)) {
                    self.recover_frame(os, &w);
                }
            }
        }
        self.focus_handled(event.cause, os, fx);
        match &event.change {
            Change::Added(w) | Change::Updated(w) => self.recovery_window_changed(w.id, fx),
            Change::Removed(_) => self.recovery_record(fx),
            Change::None => {}
        }
        self.follow_window(&event, os, fx);
        if defer_park && let Change::Added(w) | Change::Updated(w) = &event.change {
            self.park_if_on_hidden_workspace(w, os, fx);
        }
    }
    fn is_fast_moved_placed(&self, w: &Window) -> bool {
        if !self.tiling().is_on()
            || !w.is_normal()
            || self.is_excluded_native_space(w.space)
            || self.park_table.state(w.id).is_some()
        {
            return false;
        }
        let Some(ws) = self.virtual_ws.workspace_of(w.id) else {
            return false;
        };
        if !self.virtual_ws.is_workspace_visible(ws) {
            return false;
        }
        match self.coordinator.tracked.get(&w.id) {
            Some(Tracked::Tiling(Tile::Tiled { workspace, departing: None, .. })) => *workspace == ws,
            Some(Tracked::Floating { .. }) => true,
            _ => false,
        }
    }
    pub(crate) fn coord_track_window(&mut self, w: &Window, os: &dyn Observe, fx: &mut Vec<Effect>) {
        let _ = self.coord_track_window_with(w, true, TabEligibility::Eligible, os, fx);
    }
    pub(super) fn coord_track_window_with(
        &mut self,
        w: &Window,
        park_hidden: bool,
        default_tabs: TabEligibility,
        os: &dyn Observe,
        fx: &mut Vec<Effect>,
    ) -> bool {
        match self.coordinator.tracked.get(&w.id) {
            None | Some(Tracked::Classifying { .. } | Tracked::Settling { .. }) => {
                if !self.tiling().is_on() || !w.is_normal() || self.is_excluded_native_space(w.space) {
                    return false;
                }
                let (deadline, floating, adopt, tabs) = match self.coordinator.tracked.remove(&w.id) {
                    None => (None, None, self.coord_first_showing(os, w), default_tabs),
                    Some(Tracked::Classifying { deadline, floating, adopt, tabs, .. }) => {
                        (deadline, floating, adopt, tabs)
                    }
                    Some(Tracked::Settling { deadline, floating, retry, adopt, tabs }) => {
                        if let Some(t) = retry {
                            cancel_timer(fx, TimerKind::ClassifyRetry(w.id), t);
                        }
                        (Some(deadline), floating, adopt, tabs)
                    }
                    Some(other) => {
                        self.coordinator.tracked.insert(w.id, other);
                        return false;
                    }
                };
                let request = RequestId(self.tokens.issue());
                self.coordinator
                    .tracked
                    .insert(w.id, Tracked::Classifying { request, deadline, floating, adopt, tabs });
                self.req(
                    Owner::Coordinator,
                    Request::Ax(AxRequest { id: request, pid: w.pid, window: w.id, op: AxOp::Classify }),
                    fx,
                );
                false
            }
            Some(Tracked::Floating { .. } | Tracked::Tiling(_)) => self.coord_track_placed_with(w, park_hidden, os, fx),
        }
    }
    pub(super) fn coord_classified(
        &mut self,
        req: RequestId,
        result: &Result<AxReply, AxError>,
        os: &dyn Observe,
        fx: &mut Vec<Effect>,
    ) {
        let Some(id) =
            self.coordinator.tracked.iter().find_map(|(&id, t)| {
                matches!(t, Tracked::Classifying { request, .. } if *request == req).then_some(id)
            })
        else {
            return;
        };
        let Some(Tracked::Classifying { deadline, floating: cmd, adopt, tabs, .. }) =
            self.coordinator.tracked.remove(&id)
        else {
            return;
        };
        let Some(w) = self
            .coordinator
            .table
            .get(id)
            .cloned()
            .filter(|w| self.tiling().is_on() && w.is_normal() && !self.is_excluded_native_space(w.space))
        else {
            if let Some(dl) = deadline.or_else(|| cmd.map(|_| self.now.saturating_add(SETTLE_LIMIT))) {
                self.coord_settle_wait(id, dl, cmd, adopt, tabs, fx);
            }
            return;
        };
        let snap = match result {
            Ok(AxReply::Snapshot(s)) => Some(s),
            _ => None,
        };
        let unsettled = snap
            .is_none_or(|s| window_kind(s.subrole.as_deref()).is_none_or(|k| k == WindowKind::Normal && !s.resizable));
        if unsettled {
            let dl = deadline.unwrap_or_else(|| self.now.saturating_add(SETTLE_LIMIT));
            if self.now < dl {
                return self.coord_settle_wait(id, dl, cmd, adopt, tabs, fx);
            }
        }
        let sticky = self.is_sticky_or_pip(&w, os);
        let normal_resizable =
            snap.is_some_and(|s| window_kind(s.subrole.as_deref()) == Some(WindowKind::Normal) && s.resizable);
        let tab_candidate = !sticky && cmd.is_none() && normal_resizable && self.is_tab_handoff_candidate(&w, tabs, os);
        let (floating, runs_rules) = if sticky {
            (true, false)
        } else if tab_candidate {
            (false, false)
        } else {
            let (cfloat, runs) =
                snap.map_or((true, false), |s| self.classifier.classify(&self.config, &mut self.tokens, &w, s, fx));
            (cmd.unwrap_or(cfloat), runs)
        };
        let mut adopted = false;
        if !sticky
            && !tab_candidate
            && !runs_rules
            && let Some(target_uuid) = adopt
            && let Some(target_disp) = self.displays.display(&target_uuid).cloned()
            && let Some(target_ws) = self.active_workspace_on(&target_uuid)
            && let Some(cur_disp) = self
                .displays
                .display_containing(w.frame)
                .or_else(|| self.displays.display_containing_space(w.space))
                .cloned()
            && cur_disp.uuid != target_disp.uuid
        {
            self.virtual_ws.assign_window(id, target_ws);
            if floating {
                let origin = Point::new(
                    target_disp.frame.min_x() + (w.frame.min_x() - cur_disp.frame.min_x()).max(0.0),
                    target_disp.frame.min_y() + (w.frame.min_y() - cur_disp.frame.min_y()).max(0.0),
                );
                let req = RequestId(self.tokens.issue());
                self.req(
                    Owner::Coordinator,
                    Request::Ax(AxRequest { id: req, pid: w.pid, window: id, op: AxOp::SetPosition(origin) }),
                    fx,
                );
            }
            let app = w.app_name.clone().unwrap_or_else(|| "?".into());
            fx.push(Effect::Log(LogLine {
                level: Level::Info,
                message: format!(
                    "adopt: moved new window {} of {app} from display {} to the focused display {}",
                    id.get(),
                    cur_disp.id,
                    target_disp.id
                ),
                stamp: Stamp::TimeOfDay,
            }));
            adopted = true;
        }
        if self.virtual_ws.workspace_of(id).is_none()
            && let Some(ws) = self.default_workspace_for_window(&w, os)
        {
            self.virtual_ws.assign_window(id, ws);
        }
        self.coordinator
            .tracked
            .insert(id, if floating { Tracked::Floating { tabs } } else { Tracked::Tiling(Tile::Untiled { tabs }) });
        self.coord_track_placed(&w, os, fx);
        self.borders_mark_window(id);
        if adopted {
            self.focus_id(id, os, fx);
        }
    }
    pub(super) fn default_workspace_for_window(&self, w: &Window, os: &dyn Observe) -> Option<WorkspaceNumber> {
        let disp = self
            .displays
            .display_containing(w.frame)
            .or_else(|| self.displays.display_containing_space(w.space))
            .or_else(|| {
                self.displays.focused_display(os, &self.virtual_ws, FocusLookup::Window(self.focus.last_focused()))
            })
            .or_else(|| self.displays.main_or_first())?;
        self.virtual_ws
            .display_state(&disp.uuid)
            .and_then(|s| s.active())
            .or_else(|| self.virtual_ws.focused_workspace())
    }
    fn coord_settle_wait(
        &mut self,
        id: WindowId,
        deadline: Instant,
        floating: Option<bool>,
        adopt: Option<DisplayUuid>,
        tabs: TabEligibility,
        fx: &mut Vec<Effect>,
    ) {
        let retry = (self.now < deadline)
            .then(|| arm_timer(&mut self.tokens, fx, TimerKind::ClassifyRetry(id), CLASSIFY_RETRY));
        self.coordinator.tracked.insert(id, Tracked::Settling { deadline, floating, retry, adopt, tabs });
    }
    pub(super) fn coord_classify_retry(&mut self, id: WindowId, tok: Token, os: &dyn Observe, fx: &mut Vec<Effect>) {
        let Some(Tracked::Settling { deadline, floating, retry: Some(armed), adopt, tabs }) =
            self.coordinator.tracked.get(&id).cloned()
        else {
            return;
        };
        if armed != tok {
            return;
        }
        self.coordinator
            .tracked
            .insert(id, Tracked::Settling { deadline, floating, retry: None, adopt: adopt.clone(), tabs });
        if let Some(w) = self.coordinator.table.get(id).cloned() {
            self.coord_track_window(&w, os, fx);
        }
        if matches!(self.coordinator.tracked.get(&id), Some(Tracked::Settling { .. })) {
            self.coord_settle_wait(id, deadline, floating, adopt, tabs, fx);
        }
    }
    pub(crate) fn coord_track_placed(&mut self, w: &Window, os: &dyn Observe, fx: &mut Vec<Effect>) {
        let _ = self.coord_track_placed_with(w, true, os, fx);
    }
    fn coord_track_placed_with(
        &mut self,
        w: &Window,
        park_hidden: bool,
        os: &dyn Observe,
        fx: &mut Vec<Effect>,
    ) -> bool {
        let id = w.id;
        if self.virtual_ws.workspace_of(id).is_none()
            && w.is_normal()
            && !self.is_excluded_native_space(w.space)
            && let Some(ws) = self.default_workspace_for_window(w, os)
        {
            self.virtual_ws.assign_window(id, ws);
        }
        if self.is_sticky_or_pip(w, os) {
            if let Some(prev) = self.coordinator.tracked.get(&id).cloned()
                && matches!(prev, Tracked::Tiling(_))
            {
                if let Tracked::Tiling(Tile::Tiled { workspace, .. }) = prev {
                    self.coordinator.edit(workspace, |ws| ws.remove(id));
                }
                cancel_timers(id, &prev, fx);
                self.coordinator.tracked.insert(id, Tracked::Floating { tabs: prev.tab_eligibility() });
                if self.drag.dragging() == Some(id) {
                    self.drag_cancel(fx);
                }
                self.coord_settle_tabs(id, os, fx);
            }
            let sticky_pending_target = match self.park_table.state(id) {
                Some(ParkState::Restoring { target, .. }) if !self.park_restore_timers.contains_key(&id) => {
                    Some((!target.is_null()).then_some(*target))
                }
                Some(ParkState::RestoreStalled { target }) => Some((!target.is_null()).then_some(*target)),
                Some(ParkState::Settling { .. } | ParkState::Parked { .. }) => Some(None),
                _ => None,
            };
            if let Some(pending_target) = sticky_pending_target {
                if self.tiling().is_on() && !self.layout_paused() {
                    let disp = self
                        .virtual_ws
                        .workspace_of(id)
                        .and_then(|ws| self.workspace_display(ws).cloned())
                        .or_else(|| self.displays.main_or_first().cloned());
                    let saved = self.pre_park_frames.remove(&id).filter(|r| !r.is_null()).or(pending_target);
                    let target = match disp {
                        Some(d) => super::restore_frame_on_display(saved, w.frame, &d),
                        None => saved.unwrap_or(w.frame),
                    };
                    if let Some(target) = self.begin_unpark(id, target, fx) {
                        self.submit_park_jobs(vec![(id, target)], os, fx);
                    }
                }
            } else if !self.layout_paused() {
                self.pre_park_frames.remove(&id);
            }
            return false;
        }
        let Some(Tracked::Tiling(tile)) = self.coordinator.tracked.get(&id).cloned() else {
            let resume_floating_target = match self.park_table.state(id) {
                Some(ParkState::Restoring { target, .. }) if !self.park_restore_timers.contains_key(&id) => {
                    Some((!target.is_null()).then_some(*target))
                }
                Some(ParkState::RestoreStalled { target }) => Some((!target.is_null()).then_some(*target)),
                _ => None,
            };
            if let Some(pending_target) = resume_floating_target
                && self.tiling().is_on()
                && !self.layout_paused()
                && w.is_normal()
                && !self.is_excluded_native_space(w.space)
                && self.virtual_ws.is_window_visible(id)
                && let Some(disp) = self.virtual_ws.workspace_of(id).and_then(|ws| self.workspace_display(ws).cloned())
                && !self.display_suspended(&disp.uuid)
            {
                let saved = self.pre_park_frames.remove(&id).filter(|r| !r.is_null()).or(pending_target);
                let target = super::restore_frame_on_display(saved, w.frame, &disp);
                if let Some(target) = self.begin_unpark(id, target, fx) {
                    self.submit_park_jobs(vec![(id, target)], os, fx);
                }
                return false;
            }
            if park_hidden {
                self.park_if_on_hidden_workspace(w, os, fx);
                return false;
            }
            return true;
        };
        let tabs = tile.tab_eligibility();
        let old = match tile {
            Tile::Tiled { workspace, .. } => Some(workspace),
            Tile::Untiled { .. } | Tile::Held { .. } => None,
        };
        if let Some(old) = old
            && (w.minimized || !w.ordered_in)
        {
            if self.coord_take_over_tile(id, old, os, fx) {
                if self.drag.dragging() == Some(id) {
                    self.drag_cancel(fx);
                }
                return false;
            }
            let frame = self.coordinator.table.get(id).map_or(w.frame, |x| x.frame);
            let newcomer = self.coordinator.tracked.iter().any(|(&o, t)| {
                o != id
                    && matches!(t, Tracked::Classifying { .. } | Tracked::Settling { .. })
                    && self.coordinator.table.get(o).is_some_and(|x| x.pid == w.pid && x.frame.is_close(frame, 2.0))
            });
            if (w.space.is_none() && w.minimized && !w.ordered_in) || newcomer {
                if let Some(Tracked::Tiling(Tile::Tiled { workspace, departing: None, tabs })) =
                    self.coordinator.tracked.get(&id).cloned()
                {
                    let release = arm_timer(&mut self.tokens, fx, TimerKind::TabRelease(id), TAB_HANDOFF_SETTLE);
                    let settle_cycles = settle_cycles_for(w.bundle_id.as_deref());
                    let deadline = self.now.saturating_add(TAB_HANDOFF_SETTLE.saturating_mul(u32::from(settle_cycles)));
                    let departing = Departing { release, deadline, settle_cycles };
                    self.coordinator
                        .tracked
                        .insert(id, Tracked::Tiling(Tile::Tiled { workspace, departing: Some(departing), tabs }));
                }
                return false;
            }
        }
        self.coord_stop_departing(id, fx);
        let new = w.is_normal().then(|| self.coord_key_of(w, os, fx)).flatten();
        if let Tile::Held { host, release, .. } = tile {
            let still = new.is_some_and(|n| match self.coordinator.tracked.get(&host) {
                Some(Tracked::Tiling(Tile::Tiled { workspace, .. })) => *workspace == n,
                _ => false,
            });
            if still {
                return false;
            }
            cancel_timer(fx, TimerKind::TabRelease(id), release);
            self.release_held_as_standalone(id, os, fx);
            return false;
        } else if old == new {
            if park_hidden {
                self.park_if_on_hidden_workspace(w, os, fx);
                return false;
            }
            return true;
        }
        if let Some(old) = old {
            if new.is_none() && self.drag.dragging() == Some(id) {
                self.drag_cancel(fx);
            }
            self.coordinator.edit(old, |ws| ws.remove(id));
        }
        if let Some(new) = new
            && old.is_none()
            && self.coord_hold_as_tab(w, new, tabs, os, fx)
        {
            return false;
        }
        if let Some(new) = new {
            self.coordinator.edit(new, |ws| ws.insert(id));
        }
        self.coordinator.tracked.insert(
            id,
            Tracked::Tiling(new.map_or(Tile::Untiled { tabs }, |workspace| Tile::Tiled {
                workspace,
                departing: None,
                tabs,
            })),
        );
        if old.is_some() {
            self.coord_settle_tabs(id, os, fx);
        }
        if park_hidden {
            self.park_if_on_hidden_workspace(w, os, fx);
            return false;
        }
        true
    }
    fn park_if_on_hidden_workspace(&mut self, w: &Window, os: &dyn Observe, fx: &mut Vec<Effect>) {
        if !self.tiling().is_on()
            || self.layout_paused()
            || !w.is_normal()
            || self.is_excluded_native_space(w.space)
            || self.park_table.is_parked_or_settling(w.id)
        {
            return;
        }
        let Some(ws) = self.virtual_ws.workspace_of(w.id) else {
            return;
        };
        if self.virtual_ws.is_workspace_visible(ws) {
            return;
        }
        let Some(disp) = self.workspace_display(ws).cloned() else {
            return;
        };
        if !self.display_suspended(&disp.uuid) {
            self.park_workspace_windows(&[w.id], &disp, os, fx);
        }
    }
    pub(crate) fn coord_set_floating(
        &mut self,
        id: WindowId,
        floating: bool,
        os: &dyn Observe,
        fx: &mut Vec<Effect>,
    ) -> bool {
        match self.coordinator.tracked.get_mut(&id) {
            None => return false,
            Some(Tracked::Classifying { floating: f, .. } | Tracked::Settling { floating: f, .. }) => {
                *f = Some(floating);
                return true;
            }
            _ => {}
        }
        let (Some(w), Some(before)) = (self.coordinator.table.get(id).cloned(), self.coordinator.tracked.remove(&id))
        else {
            return false;
        };
        let tabs = before.tab_eligibility();
        let is_tiled = matches!(before, Tracked::Tiling(Tile::Tiled { .. }));
        if let Tracked::Tiling(Tile::Tiled { workspace, .. }) = before {
            self.coordinator.edit(workspace, |ws| ws.remove(id));
        }
        cancel_timers(id, &before, fx);
        let after = if floating { Tracked::Floating { tabs } } else { Tracked::Tiling(Tile::Untiled { tabs }) };
        self.coordinator.tracked.insert(id, after);
        if is_tiled {
            if floating {
                self.frames_stop_window_anim(id, fx);
                if self.drag.dragging() == Some(id) {
                    self.drag_cancel(fx);
                }
            }
            self.coord_settle_tabs(id, os, fx);
        }
        self.coord_track_window(&w, os, fx);
        true
    }
    fn coord_first_showing(&self, os: &dyn Observe, w: &Window) -> Option<DisplayUuid> {
        let seeded = self.coordinator.table.seeded_at()?;
        let Tiling::On { since } = self.tiling() else { return None };
        if w.first_seen <= seeded.max(since) {
            return None;
        }
        let last = self.focus.last_focused();
        if last == Some(w.id) {
            self.focus.display_before_focus().cloned()
        } else {
            self.displays.focused_display(os, &self.virtual_ws, FocusLookup::Window(last)).map(|d| d.uuid.clone())
        }
    }
}
pub(super) fn cancel_timers(id: WindowId, tracked: &Tracked, fx: &mut Vec<Effect>) {
    match tracked {
        Tracked::Settling { retry: Some(t), .. } => cancel_timer(fx, TimerKind::ClassifyRetry(id), *t),
        Tracked::Tiling(Tile::Held { release: t, .. }) => {
            cancel_timer(fx, TimerKind::TabRelease(id), *t);
        }
        Tracked::Tiling(Tile::Tiled { departing: Some(d), .. }) => {
            cancel_timer(fx, TimerKind::TabRelease(id), d.release);
        }
        _ => {}
    }
}

#[cfg(test)]
#[cfg(feature = "sim")]
mod tests {
    use crate::sim::{Driver, Op, WorldConfig};
    use gary_wm_types::Rect;
    use std::time::Duration;

    fn settle_for(d: &mut Driver, ms: u64) {
        let until = d.world.now.saturating_add(Duration::from_millis(ms));
        while d.world.now < until && d.deliver() {
            assert_eq!(d.wm.check_invariants(), Ok(()));
        }
    }

    #[test]
    fn parked_window_turning_sticky_unparks_and_consumes_pre_park_frame() {
        let mut d = Driver::new(WorldConfig::default());
        d.world.apply(Op::WriteConfig("workspaces = 2\n[animations]\nenabled = false\n".into()));
        d.world.apply(Op::GrantAccessibility);
        d.world.apply(Op::LaunchApp(Some("com.example.a".into())));
        d.world.apply(Op::OpenWindow(0, Rect::new(100.0, 100.0, 500.0, 400.0)));
        d.launch();
        settle_for(&mut d, 600);
        let wid = d.world.window_ids_sorted()[0];

        d.command("workspace 2");
        settle_for(&mut d, 400);
        assert!(d.wm.park_table.is_parked_or_settling(wid));

        d.world.sticky_windows.insert(wid);
        let cur_frame = d.wm.coordinator().windows().get(wid).unwrap().frame;
        d.world.apply(Op::MoveWindow(
            0,
            Rect::new(cur_frame.origin.x + 1.0, cur_frame.origin.y, cur_frame.size.width, cur_frame.size.height),
        ));
        settle_for(&mut d, 400);
        assert!(!d.wm.park_table.is_parked_or_settling(wid));
        assert!(!d.wm.pre_park_frames.contains_key(&wid));
        assert_eq!(d.wm.coordinator().is_floating(wid), Some(true));
        assert_eq!(d.wm.check_invariants(), Ok(()));
    }

    #[test]
    fn unminimizing_window_on_hidden_workspace_parks_it() {
        let mut d = Driver::new(WorldConfig::default());
        d.world.apply(Op::WriteConfig("workspaces = 2\n[animations]\nenabled = false\n".into()));
        d.world.apply(Op::GrantAccessibility);
        d.world.apply(Op::LaunchApp(Some("com.example.a".into())));
        d.world.apply(Op::OpenWindow(0, Rect::new(100.0, 100.0, 500.0, 400.0)));
        d.launch();
        settle_for(&mut d, 600);
        let wid = d.world.window_ids_sorted()[0];

        d.world.apply(Op::Minimize(0, true));
        settle_for(&mut d, 200);
        d.command("workspace 2");
        settle_for(&mut d, 300);
        assert!(!d.wm.park_table.is_parked_or_settling(wid));

        d.world.apply(Op::Minimize(0, false));
        settle_for(&mut d, 400);
        assert!(d.wm.park_table.is_parked_or_settling(wid), "unminimizing a window on a hidden workspace must park it");
        assert_eq!(d.wm.check_invariants(), Ok(()));
    }

    #[test]
    fn non_direct_activation_pending_follow_unminimizes_and_switches_without_parking() {
        let mut d = Driver::new(WorldConfig::default());
        d.world.apply(Op::WriteConfig("workspaces = 2\n[animations]\nenabled = false\n".into()));
        d.world.apply(Op::GrantAccessibility);
        d.world.apply(Op::LaunchApp(Some("com.example.a".into())));
        d.world.apply(Op::OpenWindow(0, Rect::new(100.0, 100.0, 500.0, 400.0)));
        d.launch();
        settle_for(&mut d, 600);
        let w0 = d.world.window_ids_sorted()[0];

        d.world.apply(Op::Minimize(0, true));
        settle_for(&mut d, 200);
        d.command("workspace 2");
        settle_for(&mut d, 200);
        d.world.apply(Op::LaunchApp(Some("com.example.b".into())));
        d.world.apply(Op::OpenWindow(1, Rect::new(150.0, 150.0, 500.0, 400.0)));
        settle_for(&mut d, 2500);

        d.world.apply(Op::ActivateApp(0));
        settle_for(&mut d, 100);
        assert!(matches!(d.wm.follower.phase, crate::follow::FollowPhase::Polling(_)));

        d.world.apply(Op::Minimize(0, false));
        settle_for(&mut d, 400);
        assert!(
            d.wm.virtual_ws.is_workspace_visible(gary_wm_config::WorkspaceNumber::new(1).unwrap()),
            "PendingFollow must switch to workspace 1 when the activated app unminimizes"
        );
        assert!(!d.wm.park_table.is_parked_or_settling(w0), "followed unminimized window must not be parked");
        assert_eq!(d.wm.check_invariants(), Ok(()));
    }
}
