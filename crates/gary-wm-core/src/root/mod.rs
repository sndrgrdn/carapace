macro_rules! cx {
    ($wm:ident, $os:expr) => {
        $crate::cx::Cx { now: $wm.now, wall: $wm.wall, os: $os, config: &$wm.config, tokens: &mut $wm.tokens }
    };
}
mod close_watch;
mod config;
mod invariants;
mod types;
use crate::borders::Borders;
use crate::close_watch::CloseWatch;
pub use crate::commands::{Commands, Line, TitleQuery};
use crate::coordinator::{Classifier, Coordinator, Drag, Tiling};
use crate::displays::DisplayModel;
use crate::effect::{CoverPlacement, Effect, Level, LogLine, Reply, cancel_timer};
use crate::event::{CommandOrigin, Completion, Event, Input, SkyKind};
use crate::focus::FocusTracker;
use crate::follow::{DirectSwitch, Follower};
use crate::frames::Frames;
use crate::hooks::Hooks;
use crate::hotkeys::{Enabled, Hotkeys, HotkeysEvent};
use crate::lifecycle::{Enablement, Lifecycle, Onboarding, Since};
use crate::modal_rescue::{ModalRescue, ModalRescueEvent};
use crate::parking::{ParkEvent, ParkTable};
use crate::ports::{FrameRequest, Observe, Request, RequestId};
use crate::power::{LogoutGuard, LogoutState, PowerEvent, SleepWake};
use crate::recovery::Recovery;
use crate::theme::{Theme, ThemeEvent};
use crate::time::{Instant, WallTime};
use crate::timer::{TimerId, TimerKind, Tokens};
use crate::ui::{MenuAction, Ui};
use crate::virtual_ws::VirtualWorkspaces;
use gary_wm_config::{Config, ConfigError, GaryInsets, GaryPalette};
use gary_wm_types::{Rect, WindowId};
use std::collections::{BTreeMap, VecDeque};
pub(crate) use types::CoversKey;
pub use types::{Blocker, BusyOwner, Outgoing, Owner, Phase, ReplyTo};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum GaryThemeAuthority {
    #[default]
    Disk,
    Live {
        preview: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum GaryInsetsAuthority {
    #[default]
    Disk,
    Live,
}

pub const QUITTING_REPLY: &str = "gary-wm is quitting";
#[derive(Debug, Clone, Default)]
pub struct Wm {
    pub(crate) config: Config,
    pub(crate) disk_gary_palette: Option<GaryPalette>,
    pub(crate) disk_gary_insets: Option<GaryInsets>,
    pub(crate) gary_theme_authority: GaryThemeAuthority,
    pub(crate) gary_insets_authority: GaryInsetsAuthority,
    pub(crate) config_error: Option<ConfigError>,
    pub(crate) config_path: String,
    pub(crate) socket_path: String,
    pub(crate) subscribed: bool,
    pub(crate) tokens: Tokens,
    pub(crate) now: Instant,
    pub(crate) wall: WallTime,
    pub(crate) last_wall: Option<WallTime>,
    pub(crate) sleep_wake: SleepWake,
    pub(crate) logout_guard: LogoutGuard,
    pub(crate) phase: Phase,
    pub(crate) lifecycle: Lifecycle,
    pub(crate) onboarding: Onboarding,
    pub(crate) enablement: Enablement,
    pub(crate) lines: VecDeque<Line>,
    pub(crate) depth: u32,
    pub(crate) draining: bool,
    pub(crate) in_command: bool,
    pub(crate) chain: config::Chain,
    pub(crate) requests: BTreeMap<RequestId, Owner>,
    pub(crate) outbox: Vec<Outgoing>,
    pub(crate) virtual_ws: VirtualWorkspaces,
    pub(crate) park_table: ParkTable,
    pub(crate) pre_park_frames: BTreeMap<WindowId, Rect>,
    pub(crate) covers: Vec<CoverPlacement>,
    pub(crate) covers_displays_rev: u64,
    pub(crate) covers_key: Option<CoversKey>,
    pub(crate) modal_rescue: ModalRescue,
    pub(crate) close_watch: CloseWatch,
    pub(crate) hotkeys: Hotkeys,
    pub(crate) swipe: crate::swipe::SwipeRecognizer,
    pub(crate) swipe_tap_on: bool,
    pub(crate) swipe_transition: crate::swipe_transition::SwipeTransition,
    pub(crate) screen_capture_prompted: bool,
    pub(crate) display_link_active: bool,
    pub(crate) frames: Frames,
    pub(crate) recovery: Recovery,
    pub(crate) displays: DisplayModel,
    pub(crate) coordinator: Coordinator,
    pub(crate) classifier: Classifier,
    pub(crate) focus: FocusTracker,
    pub(crate) drag: Drag,
    pub(crate) ui: Ui,
    pub(crate) borders: Borders,
    pub(crate) theme: Theme,
    pub(crate) hooks: Hooks,
    pub(crate) follower: Follower,
    pub(crate) direct: DirectSwitch,
    pub(crate) commands: Commands,
}
impl Wm {
    pub fn new() -> Self {
        Self { subscribed: true, ..Self::default() }
    }
    pub fn step(&mut self, input: Input, os: &dyn Observe) -> Vec<Effect> {
        let mut fx = Vec::new();
        if matches!(self.lifecycle, Lifecycle::Gone) {
            if let Event::Command { id, .. } = input.event {
                fx.push(Effect::Reply { id, reply: Reply::Closed });
            }
            return fx;
        }
        let prev_claim = self.focus.claimed(self.now);
        self.now = self.now.max(input.now);
        if let Some(prev_wall) = self.last_wall {
            self.sleep_wake.note_time_gap(prev_wall, input.wall, self.now);
        }
        self.last_wall = Some(input.wall);
        self.wall = input.wall;
        let was_burst = self.logout_guard.state() != LogoutState::Normal;
        self.logout_guard.expire(self.now);
        if was_burst && self.logout_guard.state() == LogoutState::Normal {
            self.recovery_resume_after_logout_burst(&mut fx);
        }
        if matches!(input.event, Event::DisplayFrame { .. })
            && matches!(self.lifecycle, Lifecycle::Running)
            && !self.phase.is_busy()
            && fx.is_empty()
            && self.lines.is_empty()
            && self.frames.running.is_none()
            && !self.swipe_transition.needs_display_link()
            && !self.swipe_transition.is_pre_committing()
            && !self.display_link_active
            && self
                .coordinator
                .pending_flush
                .keys()
                .all(|&ws| self.coordinator.workspaces.contains_key(&ws) && !self.virtual_ws.is_workspace_visible(ws))
            && self.focus.claimed(self.now) == prev_claim
        {
            debug_assert_eq!(self.check_invariants(), Ok(()));
            return fx;
        }
        self.chain.runs = 0;
        self.chain.flood_said = false;
        let cached = crate::observe_cache::CachedObserve::new(os);
        let os: &dyn Observe = &cached;
        let mut work = VecDeque::new();
        let mut next = Some(input.event);
        while let Some(event) = next.take().or_else(|| work.pop_front()) {
            if matches!(self.lifecycle, Lifecycle::Gone) {
                break;
            }
            if self.phase.is_busy() && !self.answers(&event) {
                if let Phase::Busy { queued, .. } = &mut self.phase
                    && !matches!(event, Event::DisplayFrame { .. })
                {
                    queued.push_back(Input { now: self.now, wall: self.wall, event });
                }
                continue;
            }
            let is_display_frame = matches!(event, Event::DisplayFrame { .. });
            let was_swipe_active = !self.swipe_transition.is_idle();
            let depth = self.chain.depth_of(&event);
            self.at_depth(depth, &mut fx, |wm, fx| wm.dispatch(event, os, fx, &mut work));
            let check_workspaces = !is_display_frame
                || was_swipe_active
                || !self.swipe_transition.is_idle()
                || !work.is_empty()
                || self.focus.claimed(self.now) != prev_claim;
            self.settle(os, &mut fx, &mut work, check_workspaces);
        }
        let claim = self.focus.claimed(self.now);
        let table = self.coordinator.windows();
        self.chain.requests.retain(|id, _| self.requests.contains_key(id));
        if self.chain.focus.is_some_and(|(w, _)| claim != Some(w) || !table.contains(w)) {
            self.chain.focus = None;
        }
        debug_assert_eq!(self.check_invariants(), Ok(()));
        fx
    }
    fn answers(&self, event: &Event) -> bool {
        let Phase::Busy { blocker, .. } = &self.phase else { return true };
        match blocker {
            Blocker::Restore { .. } => self.recovery.accepts(event),
            Blocker::Reload { request, .. } => matches!(event, Event::Completed(c) if c.id() == *request),
            Blocker::CommandRun { titles, .. } => matches!(event, Event::Completed(c) if titles.owns_request(c.id())),
        }
    }
    pub(crate) fn enter_blocker(&mut self, blocker: Blocker) {
        if matches!(self.phase, Phase::Idle) {
            self.phase = Phase::Busy { blocker, queued: VecDeque::new(), replies: Vec::new() };
        }
    }
    pub(crate) fn enter_restore_blocker(&mut self, reply: Option<ReplyTo>) {
        match &mut self.phase {
            Phase::Idle => {
                self.phase = Phase::Busy {
                    blocker: Blocker::Restore { reply_to: reply },
                    queued: VecDeque::new(),
                    replies: Vec::new(),
                };
            }
            Phase::Busy { blocker: Blocker::Restore { reply_to }, .. } => {
                if reply.is_some() {
                    *reply_to = reply;
                }
            }
            Phase::Busy { .. } => {}
        }
    }
    pub(crate) fn release_busy_state(
        &mut self,
        replies: Vec<Outgoing>,
        queued: VecDeque<Input>,
        work: &mut VecDeque<Event>,
    ) {
        let existing = std::mem::take(&mut self.outbox);
        self.outbox = replies;
        self.outbox.extend(existing);
        for input in queued.into_iter().rev() {
            work.push_front(input.event);
        }
    }
    fn settle(&mut self, os: &dyn Observe, fx: &mut Vec<Effect>, work: &mut VecDeque<Event>, check_workspaces: bool) {
        self.resume_lines(os, fx);
        if matches!(self.lifecycle, Lifecycle::Starting) {
            self.lifecycle = Lifecycle::Running;
            self.hooks_start(os, fx);
            self.hotkeys_step(HotkeysEvent::Refresh, os, fx);
            self.ui_start(os, fx);
            fx.push(log(Level::Info, format!("app: status item up, listening on {}", self.socket_path)));
            fx.push(log(Level::Info, "STATUS:READY".into()));
            self.onboarding.on_trusted(fx);
        }
        while let Some(summary) = self.recovery.take_finished() {
            let text = format!("{summary}; gary-wm is disabled, `gary-wm enable on` tiles again");
            if matches!(self.phase, Phase::Busy { blocker: Blocker::Restore { .. }, .. })
                && let Phase::Busy { blocker: Blocker::Restore { reply_to }, queued, replies } =
                    std::mem::take(&mut self.phase)
            {
                self.release_busy_state(replies, queued, work);
                if let Some(to) = reply_to {
                    self.outbox.push((to, Reply::Ok(text)));
                }
                self.resume_lines(os, fx);
            }
        }
        self.flush(os, fx);
        self.swipe_check_pre_commit_done(os, fx);
        self.sync_display_link(fx);
        self.sync_covers(fx);
        self.borders_flush(os, fx);
        if check_workspaces {
            self.hooks_sync_workspaces(fx);
        } else {
            debug_assert!(self.workspaces_snapshot_is_synced());
        }
        let outbox = std::mem::take(&mut self.outbox);
        match &mut self.phase {
            Phase::Idle => send(outbox, fx),
            Phase::Busy { replies, .. } => replies.extend(outbox),
        }
        if !self.phase.is_busy() && matches!(self.lifecycle, Lifecycle::Quitting(_)) {
            for ev in work.drain(..) {
                if let Event::Command { id, .. } = ev {
                    fx.push(Effect::Reply { id, reply: Reply::Error(QUITTING_REPLY.into()) });
                }
            }
            self.lifecycle = Lifecycle::Gone;
            fx.push(Effect::Exit);
        }
    }
    fn dispatch(&mut self, event: Event, os: &dyn Observe, fx: &mut Vec<Effect>, work: &mut VecDeque<Event>) {
        let started = self.lifecycle.started();
        match event {
            Event::Launched(info) => {
                if matches!(self.lifecycle, Lifecycle::Launching) {
                    self.config_path = info.config_path;
                    self.socket_path = info.socket_path;
                    self.subscribed = info.window_server_events;
                    self.frames = Frames::new(info.support_directory);
                    self.recovery = Recovery::new(info.journal_path, self.wall);
                    self.theme_step(ThemeEvent::Launched(info.appearance), os, fx);
                    self.apply_config(info.config, os, fx);
                    if matches!(self.theme, Theme::Unstarted(..)) {
                        let e = self.theme_config();
                        self.theme_step(e, os, fx);
                    }
                    self.check_trust(os, fx);
                    if !self.lifecycle.started() {
                        self.onboarding.on_untrusted(fx);
                    }
                }
            }
            Event::TerminateRequested(_) => self.terminate(os, fx),
            Event::Timer(id) => self.timer(id, os, fx),
            Event::Completed(c) => self.completed(c, os, fx, work),
            Event::Command { id, origin, line } => {
                if self.lifecycle.takes_commands() {
                    if matches!(origin, CommandOrigin::Socket | CommandOrigin::Binding | CommandOrigin::Menu) {
                        self.reset_logout_guard(fx);
                    }
                    self.run_line(&line, origin, ReplyTo::Command(id), BTreeMap::new(), os, fx);
                } else {
                    fx.push(Effect::Reply { id, reply: Reply::Closed });
                }
            }
            Event::HotkeyMatched { commands } => {
                if started && self.lifecycle.takes_commands() {
                    self.reset_logout_guard(fx);
                    self.run_binding(commands, os, fx, work);
                }
            }
            Event::CloseHint(kind) => {
                if started {
                    self.close_watch_hint(kind, os, fx);
                }
            }
            Event::Onboarding(a) => {
                if !matches!(self.lifecycle, Lifecycle::Launching) {
                    self.onboarding.on_action(a, fx);
                }
            }
            Event::ConfigChanged(load) => {
                if !matches!(self.lifecycle, Lifecycle::Launching) {
                    self.apply_config(*load, os, fx);
                }
            }
            Event::GaryTheme { palette, preview } => {
                self.apply_gary_theme(palette, preview, os, fx);
            }
            Event::GaryInsets(insets) => {
                self.apply_gary_insets(insets, os, fx);
            }
            Event::GaryBusDisconnected => {
                self.handle_gary_bus_disconnected(os, fx);
            }
            Event::Appearance(s) => {
                self.theme_step(ThemeEvent::Appearance(s), os, fx);
            }
            Event::SocketFailed(why) => fx.push(log(Level::Warning, format!("socket: {why}"))),
            Event::NotificationsDropped { dropped } => {
                fx.push(log(
                    Level::Warning,
                    format!("events: {dropped} WindowServer notifications dropped, re-reading"),
                ));
                if started {
                    if !self.sleep_wake.is_layout_suspended() {
                        self.reconcile_displays(os, fx);
                    }
                    self.coord_reconcile(os, fx);
                }
            }
            Event::WindowServer(sky) => {
                if started {
                    if !self.sleep_wake.is_layout_suspended()
                        && matches!(sky.kind, SkyKind::SpaceChange | SkyKind::SpaceCreated | SkyKind::SpaceDestroyed)
                    {
                        self.reconcile_displays(os, fx);
                    }
                    self.coord_window_server(sky, os, fx);
                }
            }
            Event::AppHidden(pid) => {
                if started {
                    self.follow_app_gone(pid);
                    self.coord_reconcile(os, fx);
                }
            }
            Event::AppUnhidden(_) => {
                if started {
                    drop(self.park_table.step(self.now, ParkEvent::AppUnhidden));
                    self.coord_reconcile(os, fx);
                }
            }
            Event::AppLaunched(_) => {}
            Event::AppTerminated(pid) => {
                if started {
                    if self.logout_guard.note_app_terminated(self.now, pid) {
                        self.recovery_cancel_pending_save(fx);
                    }
                    self.follow_app_gone(pid);
                    fx.push(Effect::Request(Request::Frames(FrameRequest::Forget(pid))));
                }
            }
            Event::ActiveSpaceChanged => {
                if started {
                    if !self.sleep_wake.is_layout_suspended() {
                        self.reconcile_displays(os, fx);
                    }
                    self.recovery_record(fx);
                }
            }
            Event::ScreenParametersChanged => {
                if started {
                    self.swipe_transition_abort(fx);
                    if !self.sleep_wake.is_layout_suspended() {
                        self.reconcile_displays(os, fx);
                    }
                    self.frames_screens_changed(fx);
                    self.swipe_capture_wallpapers(os, fx);
                }
            }
            Event::Power(ev) => {
                if matches!(self.lifecycle, Lifecycle::Running) {
                    self.handle_power(ev, os, fx);
                }
            }
            Event::DisplayFrame { timestamp, duration } => {
                self.frames_display_frame(timestamp, duration, os, fx);
                self.swipe_transition_tick(timestamp, os, fx);
            }
            Event::AppActivated(pid) => {
                if started {
                    if self.coordinator.overview_active() {
                        self.coord_reconcile(os, fx);
                    }
                    self.follow_activated(pid, os, fx);
                }
            }
            Event::TapStarted { running } => self.hotkeys_step(HotkeysEvent::TapStarted { running }, os, fx),
            Event::SwipeFrame { device, touches } => {
                if started {
                    self.swipe_handle_frame(device, touches, os, fx);
                }
            }
            Event::SwipeTapDisabled => {
                if started {
                    self.swipe_reset(crate::swipe::SwipeEvent::TapReset, fx);
                }
            }
            Event::WorkspaceCaptured { id, ok } => {
                if started {
                    self.swipe_transition_captured(id, ok, os, fx);
                }
            }
            Event::AppSwitcherCommitted => {
                if started {
                    self.gate_switcher();
                }
            }
            Event::LeftMouseUp { at } => {
                if started {
                    self.gate_mouse_up(at, os);
                    self.close_watch_mouse_up(at, os, fx);
                }
            }
            Event::MenuOpened => {
                if started {
                    self.ui_menu_opened(os, fx);
                }
            }
            Event::MenuChosen(id) => {
                if started {
                    self.reset_logout_guard(fx);
                    match self.ui.choose(id) {
                        Err(line) => fx.push(Effect::Log(line)),
                        Ok(MenuAction::Run(lines)) => {
                            let ls = lines.into_iter().map(|line| Line {
                                to: ReplyTo::Menu(line.clone()),
                                line,
                                origin: CommandOrigin::Menu,
                                env: BTreeMap::new(),
                                depth: 0,
                            });
                            self.run_lines(ls, os, fx);
                        }
                        Ok(MenuAction::Quit) => self.terminate(os, fx),
                    }
                }
            }
        }
    }
    fn timer(&mut self, id: TimerId, os: &dyn Observe, fx: &mut Vec<Effect>) {
        match id.kind {
            TimerKind::TrustPoll if matches!(self.lifecycle, Lifecycle::AwaitingTrust { poll } if poll == id.token) => {
                self.check_trust(os, fx);
            }
            TimerKind::TrustPoll => {}
            TimerKind::MoveSettle(_)
            | TimerKind::ClassifyRetry(_)
            | TimerKind::TabRelease(_)
            | TimerKind::OverviewSettle
            | TimerKind::ParkRestoreRetry(_) => {
                self.coord_timer(id, os, fx);
            }
            TimerKind::AnimatorWatchdog => self.frames_timer(id, os, fx),
            TimerKind::JournalSave | TimerKind::RestorePoll => self.recovery_timer(id, os, fx),
            TimerKind::StatusRefresh => {
                if self.ui.refresh_token() == Some(id.token) {
                    self.hotkeys_step(HotkeysEvent::Refresh, os, fx);
                    self.ui_timer(id, os, fx);
                }
            }
            TimerKind::TilerScan => {
                if self.ui.scan_token() == Some(id.token) {
                    self.ui_timer(id, os, fx);
                    if !self.sleep_wake.is_layout_suspended() {
                        self.coord_reconcile_drift(os, fx);
                        self.probe_stalled_restores(os, fx);
                        self.probe_skipped_frames();
                    }
                }
            }
            TimerKind::BorderRefocus => self.borders_timer(id, os, fx),
            TimerKind::DragPoll => self.drag_timer(id, os, fx),
            TimerKind::FocusSync | TimerKind::RefocusCheck => self.focus_timer(id, os, fx),
            TimerKind::FollowGrace | TimerKind::FollowPoll => self.follow_timer(id, os, fx),
            TimerKind::HookFocus | TimerKind::HookDisplayFocus => self.hooks_timer(id, os, fx),
            TimerKind::WakeSettle if self.sleep_wake.matches_poll_timer(id.token) => {
                let _ = self.sleep_wake.take_poll_timer();
                self.wake_settle_tick(os, fx);
            }
            TimerKind::WakeSettle => {}
            TimerKind::SwipeTimeout => self.swipe_timer(id, os, fx),
            TimerKind::SwipeTransitionTimeout => self.swipe_transition_timeout(id, os, fx),
            TimerKind::CloseWatch => self.close_watch_timer(id, os, fx),
            TimerKind::Later => {
                if self.classifier.owns_later(id.token) {
                    self.run_rule(id.token, os, fx);
                }
            }
        }
    }
    fn completed(&mut self, c: Completion, os: &dyn Observe, fx: &mut Vec<Effect>, work: &mut VecDeque<Event>) {
        let id = c.id();
        let Some(&owner) = self.requests.get(&id) else { return };
        if !c.is_partial() {
            self.requests.remove(&id);
        }
        match owner {
            Owner::Reload => {
                if let Completion::ConfigLoaded { result, .. } = c {
                    self.reloaded(id, *result, os, fx, work);
                }
            }
            Owner::Coordinator => self.coord_completion(&c, os, fx),
            Owner::Frames => self.frames_completed(c, os, fx),
            Owner::Recovery => self.recovery_completed(c, os, fx),
            Owner::Focus => {
                if let Completion::Focused { id, .. } = c {
                    self.focus.requests.remove(&id);
                }
            }
            Owner::Commands => self.command_completed(&c, fx, work),
            Owner::Ui => {
                if let Completion::OtherTilers { id, names } = c {
                    self.ui_scanned(id, names, os, fx);
                }
            }
            Owner::Borders => {
                if let Completion::BorderCreated { id, border } = c {
                    self.borders_created(id, border, os, fx);
                }
            }
        }
    }
    pub(crate) fn terminate(&mut self, os: &dyn Observe, fx: &mut Vec<Effect>) {
        let before = self.lifecycle;
        self.lifecycle.terminate();
        if before != self.lifecycle {
            if let Some(tok) = self.sleep_wake.take_poll_timer() {
                cancel_timer(fx, TimerKind::WakeSettle, tok);
            }
            self.lines.clear();
            self.onboarding.close(fx);
            self.set_enabled(false, os, fx);
            self.theme_step(ThemeEvent::Shutdown, os, fx);
        }
    }
    pub(crate) fn set_enabled(&mut self, on: bool, os: &dyn Observe, fx: &mut Vec<Effect>) {
        self.set_enabled_with_restore_reply(on, None, os, fx);
    }
    pub(crate) fn set_enabled_with_restore_reply(
        &mut self,
        on: bool,
        restore_reply: Option<ReplyTo>,
        os: &dyn Observe,
        fx: &mut Vec<Effect>,
    ) {
        let started = self.lifecycle.started();
        if on && started {
            self.recovery_resume(os, fx);
        }
        let was = self.enablement.is_enabled();
        if started {
            self.enablement.set(self.now, on);
        } else {
            self.enablement.set_before_start(on);
        }
        self.propagate_enabled(was, os, fx);
        if !on && started {
            self.recovery_restore_with_reply(restore_reply, os, fx);
        }
    }
    pub(crate) const fn desired_write_state(&self) -> gary_wm_frames::WriteState {
        if !self.enablement.is_enabled() {
            gary_wm_frames::WriteState::Restoration
        } else if self.coordinator.overview_active() || self.sleep_wake.is_layout_suspended() {
            gary_wm_frames::WriteState::Overview
        } else {
            gary_wm_frames::WriteState::Layout
        }
    }
    pub(crate) fn frames_sync_gate(&mut self, cancel: bool, fx: &mut Vec<Effect>) {
        self.frames_update_gate(self.desired_write_state(), cancel, fx);
    }
    pub(crate) fn propagate_enabled(&mut self, was: bool, os: &dyn Observe, fx: &mut Vec<Effect>) {
        let on = self.enablement.is_enabled();
        self.hotkeys_step(HotkeysEvent::Enabled(Enabled::from(on)), os, fx);
        self.swipe_sync_tap(fx);
        self.frames_sync_gate(!on, fx);
        if !self.lifecycle.started() {
            return;
        }
        if !on {
            self.close_watch_reset(os, fx);
            self.swipe_transition_abort(fx);
            self.drag_cancel(fx);
            self.cancel_refocus(os, fx);
            self.cancel_all_park_restore_retries(fx);
            drop(self.modal_rescue.step(self.now, ModalRescueEvent::Clear));
        }
        if on != was {
            self.update_borders(os, fx);
            self.coord_tiling_changed(os, fx);
        }
    }
    fn check_trust(&mut self, os: &dyn Observe, fx: &mut Vec<Effect>) {
        self.lifecycle.check_trust(os, &mut self.tokens, fx);
        if self.lifecycle == Lifecycle::Starting {
            self.displays_start(os);
            self.covers_displays_rev = self.covers_displays_rev.wrapping_add(1);
            self.follow_install(os);
            self.frames_start(fx);
            self.frames_config_changed();
            let sub = self.subscribed;
            self.coord_seed(sub, os, fx);
            self.recovery_start(fx);
            if self.enablement.is_enabled() {
                self.recovery_resume(os, fx);
            }
            if sub {
                self.update_borders(os, fx);
            }
            if os.is_screen_locked() {
                self.handle_power(PowerEvent::ScreenLocked, os, fx);
            }
            self.swipe_sync_config(os, fx);
            self.coord_start_tiling(os, fx);
        }
    }
    pub(crate) const fn tiling(&self) -> Tiling {
        match self.enablement {
            Enablement::Enabled(Since::Launch) => Tiling::ON_AT_LAUNCH,
            Enablement::Enabled(Since::At(since)) => Tiling::On { since },
            Enablement::Disabled => Tiling::Off,
        }
    }
    pub(crate) fn req(&mut self, owner: Owner, r: Request, fx: &mut Vec<Effect>) {
        if let Some(id) = r.answer_id() {
            self.requests.entry(id).or_insert(owner);
        }
        fx.push(Effect::Request(r));
    }
    pub(crate) fn hotkeys_step(&mut self, event: HotkeysEvent, os: &dyn Observe, fx: &mut Vec<Effect>) {
        let mut cx = cx!(self, os);
        fx.extend(self.hotkeys.step(&mut cx, event));
        self.ui_sync_timers(fx);
    }
    pub(crate) fn sync_display_link(&mut self, fx: &mut Vec<Effect>) {
        let frames_need =
            self.frames.running.as_ref().is_some_and(|r| r.link == crate::frames::DisplayLinkState::Started);
        let wanted = frames_need || self.swipe_transition.needs_display_link();
        if wanted && !self.display_link_active {
            fx.push(Effect::DisplayLink(crate::effect::LinkCommand::Start));
            self.display_link_active = true;
        } else if !wanted && self.display_link_active {
            fx.push(Effect::DisplayLink(crate::effect::LinkCommand::Stop));
            self.display_link_active = false;
        }
    }
    pub(crate) fn drop_display_link(&mut self, fx: &mut Vec<Effect>) {
        fx.push(Effect::DisplayLink(crate::effect::LinkCommand::Drop));
        self.display_link_active = false;
    }
    pub(crate) const fn layout_paused(&self) -> bool {
        self.coordinator.overview_active() || self.sleep_wake.is_layout_suspended()
    }
    pub const fn sleep_wake(&self) -> &SleepWake {
        &self.sleep_wake
    }
    pub const fn logout_guard(&self) -> &LogoutGuard {
        &self.logout_guard
    }
    pub const fn config(&self) -> &Config {
        &self.config
    }
    pub const fn phase(&self) -> &Phase {
        &self.phase
    }
    pub const fn lifecycle(&self) -> Lifecycle {
        self.lifecycle
    }
    pub const fn enablement(&self) -> Enablement {
        self.enablement
    }
    pub const fn coordinator(&self) -> &Coordinator {
        &self.coordinator
    }
    pub const fn virtual_workspaces(&self) -> &VirtualWorkspaces {
        &self.virtual_ws
    }
    pub const fn park_table(&self) -> &ParkTable {
        &self.park_table
    }
    pub const fn modal_rescue(&self) -> &ModalRescue {
        &self.modal_rescue
    }
    pub fn covers(&self) -> &[CoverPlacement] {
        &self.covers
    }
    pub const fn theme(&self) -> &Theme {
        &self.theme
    }
    pub const fn recovery(&self) -> &Recovery {
        &self.recovery
    }
    pub const fn frames(&self) -> &Frames {
        &self.frames
    }
    pub const fn drag(&self) -> &crate::coordinator::Drag {
        &self.drag
    }
    pub const fn swipe_overlay_visible(&self) -> bool {
        self.swipe_transition.overlay_visible()
    }
}
pub(crate) fn log(level: Level, message: String) -> Effect {
    Effect::Log(LogLine::plain(level, message))
}
fn send(replies: Vec<Outgoing>, fx: &mut Vec<Effect>) {
    for (to, reply) in replies {
        match (to, reply) {
            (ReplyTo::Command(id), reply) => fx.push(Effect::Reply { id, reply }),
            (ReplyTo::Binding(c), Reply::Error(t)) => fx.push(log(Level::Warning, format!("{c}: {t}"))),
            (ReplyTo::Rule, Reply::Error(t)) => fx.push(log(Level::Warning, format!("rule: {t}"))),
            (ReplyTo::Menu(c), reply) => fx.extend(crate::ui::menu_reply(&c, &reply)),
            (ReplyTo::Hook(c), Reply::Error(t)) => fx.push(log(Level::Warning, format!("hook {c}: {t}"))),
            (
                ReplyTo::Binding(_) | ReplyTo::Rule | ReplyTo::Hook(_),
                Reply::Ok(_) | Reply::Stream(_) | Reply::Closed,
            ) => {}
        }
    }
}

#[cfg(test)]
#[cfg(feature = "sim")]
mod tests {
    use crate::sim::{Driver, Op, WorldConfig};
    use gary_wm_config::WorkspaceNumber;
    use gary_wm_types::Rect;
    use std::time::Duration;

    fn settle_for(d: &mut Driver, ms: u64) {
        let until = d.world.now.saturating_add(Duration::from_millis(ms));
        while d.world.now < until && d.deliver() {
            assert_eq!(d.wm.check_invariants(), Ok(()));
        }
    }

    #[test]
    fn settle_drains_chained_synchronous_restores_before_flushing_borders() {
        let mut d = Driver::new(WorldConfig::default());
        d.world.apply(Op::WriteConfig(
            "workspaces = 2\n[borders]\nwidth = 3\n[animations]\nenabled = false\n\
             [triggers]\ndouble-off = ['enable off', 'enable off']\n\
             off-on-ws2 = ['enable off', 'enable on', 'workspace 2']\n"
                .into(),
        ));
        d.world.apply(Op::GrantAccessibility);
        d.world.apply(Op::LaunchApp(Some("com.example.a".into())));
        d.world.apply(Op::OpenWindow(0, Rect::new(50.0, 50.0, 500.0, 400.0)));
        d.launch();
        settle_for(&mut d, 600);

        // Clear journal entries so `enable off` finishes its restore synchronously inside the same step.
        d.wm.recovery.entries.clear();

        // Chained ["enable off", "enable off"] via trigger (self.lines) must loop in settle() back to Idle.
        let id = d.command("trigger double-off");
        assert!(
            matches!(d.replies.get(&id).and_then(|v| v.last()), Some(crate::effect::Reply::Ok(_))),
            "unexpected reply: {:?}",
            d.replies.get(&id)
        );
        assert!(!d.wm.phase().is_busy());
        assert!(!d.wm.enablement().is_enabled());
        assert!(d.wm.lines.is_empty());
        assert_eq!(d.wm.check_invariants(), Ok(()));

        // Re-enable, clear journal entries again, and run ["enable off", "enable on", "workspace 2"]
        // with borders enabled: flush/sync_covers/borders_flush must run AFTER resumed lines.
        let _ = d.command("enable on");
        settle_for(&mut d, 400);
        d.wm.recovery.entries.clear();
        let id = d.command("trigger off-on-ws2");
        assert!(
            matches!(d.replies.get(&id).and_then(|v| v.last()), Some(crate::effect::Reply::Ok(_))),
            "unexpected reply: {:?}",
            d.replies.get(&id)
        );
        assert!(!d.wm.phase().is_busy());
        assert!(d.wm.enablement().is_enabled());
        assert!(d.wm.lines.is_empty());
        assert!(d.wm.virtual_ws.is_workspace_visible(WorkspaceNumber::new(2).expect("valid workspace")));
        assert!(d.wm.borders.active.as_ref().is_some_and(|a| a.pending.is_empty()));
        assert_eq!(d.wm.check_invariants(), Ok(()));
    }
}
