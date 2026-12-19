use crate::chk;
use crate::coordinator::{Coordinator, Placement};
use crate::displays::{FocusLookup, FocusedBy};
use crate::effect::{Effect, Level, LogLine, arm_timer, cancel_timer};
use crate::event::SkyKind;
use crate::invariant::InvariantViolation;
use crate::model::{DisplayInfo, DisplayUuid, InputCounters};
use crate::ports::{AxAnswer, FocusRequest, Observe, Request, RequestId};
use crate::root::{Owner, Wm};
use crate::time::Instant;
use crate::timer::{TimerId, TimerKind, Token, Tokens};
use crate::virtual_ws::VirtualWorkspaces;
use crate::windows::{Change, WindowEvent, WindowTable};
use gary_wm_config::WorkspaceNumber;
use gary_wm_types::{Pid, WindowId};
use std::collections::BTreeSet;
use std::time::Duration;

const CLAIM: Duration = Duration::from_millis(500);
const FOCUS_SYNC: Duration = Duration::from_millis(20);
const REFOCUS_CHECK: Duration = Duration::from_millis(150);

#[derive(Debug, Clone, PartialEq, Eq)]
struct KeyboardWin {
    id: Option<WindowId>,
    pid: Option<Pid>,
    workspace: Option<WorkspaceNumber>,
    display: Option<DisplayUuid>,
    visible: bool,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LeavingWin {
    pub(crate) id: WindowId,
    pid: Pid,
    pub(crate) workspace: WorkspaceNumber,
    display: Option<DisplayUuid>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Repair {
    pub(crate) leaving: LeavingWin,
    removed: bool,
    input: InputCounters,
}
impl Repair {
    fn allows(&self, kb: Option<&KeyboardWin>, cur: &InputCounters) -> bool {
        let Some(kb) = kb else { return false };
        if self.input != *cur || self.input.dragged {
            return false;
        }
        kb.id.is_none()
            || kb.id == Some(self.leaving.id)
            || (kb.workspace.is_some() && !kb.visible)
            || (self.removed
                && kb.pid == Some(self.leaving.pid)
                && kb.workspace.is_some()
                && kb.workspace != Some(self.leaving.workspace)
                && kb.display.is_some()
                && self.leaving.display.is_some()
                && kb.display != self.leaving.display)
    }
}

/// Active focus claim state while waiting for macOS to reflect a focus request.
///
/// States: `None` <-> `Active { window, until }`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum ClaimState {
    #[default]
    None,
    Active {
        window: WindowId,
        until: Instant,
    },
}

/// Debounced focus synchronization timer state.
///
/// States: `Idle` <-> `Armed(Token)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum SyncState {
    #[default]
    Idle,
    Armed(Token),
}

/// Explicit refocus-repair state machine after a focused window closes or minimizes.
///
/// States:
/// - `Idle` — no refocus repair scheduled.
/// - `WaitingTimer { repair, token }` — armed `TimerKind::RefocusCheck(token)`.
/// - `WaitingTabRelease { repair, deadline }` — waiting for `repair.leaving.id`'s
///   departing tab release (falls back to `WaitingTimer` if departing ends early).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) enum RefocusState {
    #[default]
    Idle,
    WaitingTimer {
        repair: Repair,
        token: Token,
    },
    WaitingTabRelease {
        repair: Repair,
        deadline: Instant,
    },
}

/// Recently lost focus record used to correlate a subsequent close/minimize
/// with the same input counters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum FocusLoss {
    #[default]
    None,
    Lost {
        window: WindowId,
        input: InputCounters,
    },
}

/// Explicit refocus suppression for the window that was focused when refocus was cancelled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum IgnoredFocus {
    #[default]
    None,
    Suppressed {
        window: WindowId,
        input: InputCounters,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FocusTracker {
    last: Option<WindowId>,
    display_before: Option<DisplayUuid>,
    claim: ClaimState,
    sync: SyncState,
    pub(crate) refocus: RefocusState,
    loss: FocusLoss,
    ignored: IgnoredFocus,
    pub(crate) minimized: BTreeSet<WindowId>,
    pub(crate) requests: BTreeSet<RequestId>,
}
impl FocusTracker {
    pub const fn last_focused(&self) -> Option<WindowId> {
        self.last
    }
    pub const fn display_before_focus(&self) -> Option<&DisplayUuid> {
        self.display_before.as_ref()
    }
    pub const fn claimed(&self, now: Instant) -> Option<WindowId> {
        match self.claim {
            ClaimState::Active { window, until } if now.as_nanos() < until.as_nanos() => Some(window),
            ClaimState::None | ClaimState::Active { .. } => None,
        }
    }
    pub fn pending(&self, now: Instant, coordinator: &Coordinator) -> Option<WindowId> {
        self.claimed(now).filter(|w| coordinator.windows().contains(*w))
    }
    pub fn owns_request(&self, id: RequestId) -> bool {
        self.requests.contains(&id)
    }
    pub fn check_invariants(&self, tokens: &Tokens, table: &WindowTable) -> Result<(), InvariantViolation> {
        const S: &str = "FocusTracker";
        if let SyncState::Armed(tok) = self.sync {
            chk!(tokens.issued(tok), S, "sync_token");
        }
        if let RefocusState::WaitingTimer { token, .. } = &self.refocus {
            chk!(tokens.issued(*token), S, "refocus_token");
        }
        chk!(self.minimized.iter().all(|id| table.contains(*id)), S, "minimized");
        chk!(self.requests.iter().all(|id| tokens.issued(id.0)), S, "requests");
        Ok(())
    }
}
fn kb_window(os: &dyn Observe, virtual_ws: &VirtualWorkspaces) -> Option<KeyboardWin> {
    let AxAnswer::Known(id) = os.keyboard_window(os.frontmost()?) else { return None };
    let info = id.and_then(|w| os.window(w).ok().flatten());
    let workspace = id.and_then(|w| virtual_ws.workspace_of(w));
    let visible = workspace.is_some_and(|ws| virtual_ws.is_workspace_visible(ws));
    let display = workspace.filter(|_| visible).and_then(|ws| virtual_ws.display_of(ws).cloned());
    Some(KeyboardWin { id, pid: info.map(|i| i.pid), workspace, display, visible })
}
impl Wm {
    pub(crate) fn check_release_fallback(&mut self, fx: &mut Vec<Effect>) {
        if let RefocusState::WaitingTabRelease { repair, deadline } = &self.focus.refocus
            && self.coordinator.departing_deadline(repair.leaving.id) != Some(*deadline)
        {
            let delay = deadline.saturating_since(self.now);
            let RefocusState::WaitingTabRelease { repair, .. } = std::mem::take(&mut self.focus.refocus) else {
                return;
            };
            let token = arm_timer(&mut self.tokens, fx, TimerKind::RefocusCheck, delay);
            self.focus.refocus = RefocusState::WaitingTimer { repair, token };
        }
    }
    pub(crate) fn focus_on_window(
        &mut self,
        ev: &WindowEvent,
        before: Option<Placement>,
        before_ws: Option<WorkspaceNumber>,
        os: &dyn Observe,
        fx: &mut Vec<Effect>,
    ) {
        self.check_release_fallback(fx);
        let Some(w) = ev.window() else { return };
        let removed = matches!(ev.change, Change::Removed(_));
        let minimized = !removed && w.minimized && self.focus.minimized.insert(w.id);
        if removed || !w.minimized {
            self.focus.minimized.remove(&w.id);
        }
        if !(removed || minimized) {
            return;
        }
        let input = os.input_counters();
        let owner = self.focus.claimed(self.now).or(self.focus.last);
        let ignored = matches!(
            self.focus.ignored,
            IgnoredFocus::Suppressed { window, input: ii } if window == w.id && ii == input
        );
        let lost = matches!(
            self.focus.loss,
            FocusLoss::Lost { window, input: li } if window == w.id && li == input
        );
        let had = !input.dragged && !ignored && (Some(w.id) == owner || lost);
        let repair = before.filter(|_| had).and_then(|p| {
            let workspace = p.workspace.or(before_ws).or_else(|| self.virtual_ws.workspace_of(w.id)).or_else(|| {
                self.displays.display_containing(w.frame).and_then(|d| self.active_workspace_on(&d.uuid))
            })?;
            Some(Repair {
                leaving: LeavingWin {
                    id: w.id,
                    pid: w.pid,
                    workspace,
                    display: self.virtual_ws.display_of(workspace).cloned(),
                },
                removed,
                input,
            })
        });
        if matches!(self.focus.loss, FocusLoss::Lost { window, .. } if window == w.id) {
            self.focus.loss = FocusLoss::None;
        }
        if let Some(repair) = repair {
            self.clear_refocus(fx);
            let (id, ws) = (repair.leaving.id, repair.leaving.workspace);
            let departing = self.coordinator.departing_deadline(id);
            let Some(succ) = self.coordinator.workspace(ws).and_then(|w| w.focused()) else { return };
            if self.drag.dragging().is_some() || os.left_button_down() || (succ == id && departing.is_none()) {
                return;
            }
            self.focus.refocus = match departing {
                Some(deadline) => RefocusState::WaitingTabRelease { repair, deadline },
                None => {
                    let token = arm_timer(&mut self.tokens, fx, TimerKind::RefocusCheck, REFOCUS_CHECK);
                    RefocusState::WaitingTimer { repair, token }
                }
            };
        }
    }
    pub(crate) fn focus_handled(&mut self, kind: SkyKind, os: &dyn Observe, fx: &mut Vec<Effect>) {
        self.check_release_fallback(fx);
        if matches!(kind, SkyKind::FrontApp | SkyKind::WindowReorder | SkyKind::WindowCreate) {
            self.sync_focus(os, fx);
        }
        if matches!(kind, SkyKind::FrontApp | SkyKind::WindowReorder) {
            if let SyncState::Armed(t) = self.focus.sync {
                cancel_timer(fx, TimerKind::FocusSync, t);
            }
            self.focus.sync = SyncState::Armed(arm_timer(&mut self.tokens, fx, TimerKind::FocusSync, FOCUS_SYNC));
        }
    }
    pub(crate) fn focus_displays_changed(&mut self, before: &[DisplayInfo], os: &dyn Observe, fx: &mut Vec<Effect>) {
        self.check_release_fallback(fx);
        let now = self.displays.displays();
        if before.len() != now.len()
            || before.iter().zip(now).any(|(a, b)| a.uuid != b.uuid || a.frame != b.frame || a.current != b.current)
        {
            self.cancel_refocus(os, fx);
        }
    }
    pub(crate) fn focus_tab_released(&mut self, id: WindowId, os: &dyn Observe, fx: &mut Vec<Effect>) {
        if matches!(&self.focus.refocus, RefocusState::WaitingTabRelease { repair, .. } if repair.leaving.id == id) {
            self.run_refocus_check(os, fx);
        }
    }
    pub(crate) fn focus_timer(&mut self, t: TimerId, os: &dyn Observe, fx: &mut Vec<Effect>) {
        self.check_release_fallback(fx);
        match t.kind {
            TimerKind::FocusSync if self.focus.sync == SyncState::Armed(t.token) => {
                self.focus.sync = SyncState::Idle;
                self.sync_focus(os, fx);
            }
            TimerKind::RefocusCheck if matches!(self.focus.refocus, RefocusState::WaitingTimer { token, .. } if token == t.token) =>
            {
                self.run_refocus_check(os, fx);
            }
            _ => {}
        }
    }
    fn send_focus(&mut self, pid: Pid, window: WindowId, track: bool, os: &dyn Observe, fx: &mut Vec<Effect>) {
        if self.displays.set_focus_override(FocusedBy::Window) {
            self.hooks_override_changed(fx);
        }
        if let Some(disp) = self.displays.display_of_window(os, &self.virtual_ws, window) {
            let uuid = disp.uuid.clone();
            self.follow_own_switch_on(Some(uuid), fx);
        }
        let id = RequestId(self.tokens.issue());
        if track {
            self.focus.requests.insert(id);
        }
        let same_app = os.frontmost() == Some(pid);
        self.req(Owner::Focus, Request::Focus(FocusRequest::Window { id, pid, window, same_app }), fx);
    }
    pub(crate) fn focus_id(&mut self, id: WindowId, os: &dyn Observe, fx: &mut Vec<Effect>) {
        self.check_release_fallback(fx);
        self.chain.focus = (self.depth > 0).then_some((id, self.depth));
        self.cancel_refocus(os, fx);
        let Some(pid) = self.coordinator.windows().get(id).map(|w| w.pid) else { return };
        if let Some(ws) = self.virtual_ws.workspace_of(id)
            && self.virtual_ws.is_workspace_visible(ws)
        {
            drop(self.virtual_ws.switch(ws));
        }
        self.focus.claim = ClaimState::Active { window: id, until: self.now.saturating_add(CLAIM) };
        self.send_focus(pid, id, true, os, fx);
    }
    pub(crate) fn focus_window(&mut self, pid: Pid, id: WindowId, os: &dyn Observe, fx: &mut Vec<Effect>) {
        if self.coordinator.windows().contains(id) {
            self.focus_id(id, os, fx);
        } else {
            self.send_focus(pid, id, false, os, fx);
        }
    }
    pub(crate) fn sync_focus(&mut self, os: &dyn Observe, fx: &mut Vec<Effect>) {
        self.check_release_fallback(fx);
        let id = os.focused_window();
        let deferring = self.focus.claimed(self.now).is_some_and(|c| Some(c) != id);
        if id != self.focus.last {
            self.focus.display_before = self
                .displays
                .focused_display(os, &self.virtual_ws, FocusLookup::Window(self.focus.last))
                .map(|d| d.uuid.clone());
            if !deferring {
                let input = os.input_counters();
                let departed = self.focus.last.and_then(|w| os.window(w).ok().flatten()).is_none_or(|p| p.minimized);
                if let Some(from) = self.focus.last {
                    let ign = matches!(
                        self.focus.ignored,
                        IgnoredFocus::Suppressed { window, input: i } if window == from && i == input
                    );
                    self.focus.loss = if !ign && (id.is_none() || departed) {
                        FocusLoss::Lost { window: from, input }
                    } else {
                        FocusLoss::None
                    };
                } else if matches!(self.focus.loss, FocusLoss::Lost { input: i, .. } if i != input) {
                    self.focus.loss = FocusLoss::None;
                }
                if id.is_some() {
                    self.focus.ignored = IgnoredFocus::None;
                }
                let disallowed = match &self.focus.refocus {
                    RefocusState::WaitingTimer { repair, .. } | RefocusState::WaitingTabRelease { repair, .. } => {
                        !repair.allows(kb_window(os, &self.virtual_ws).as_ref(), &input)
                    }
                    RefocusState::Idle => false,
                };
                if disallowed {
                    self.clear_refocus(fx);
                }
            }
            self.focus.last = id;
            if id.is_some() && self.displays.set_focus_override(FocusedBy::Window) {
                self.hooks_override_changed(fx);
            }
            let depth = self.chain.focus_changed(id).max(self.depth);
            self.at_depth(depth, fx, |wm, fx| wm.hooks_focus_changed(fx));
        }
        if deferring {
            return;
        }
        self.focus.claim = ClaimState::None;
        if let Some(id) = id {
            if let Some(ws) = self.virtual_ws.workspace_of(id)
                && self.virtual_ws.is_workspace_visible(ws)
            {
                drop(self.virtual_ws.switch(ws));
            }
            if let Some(key) = self.coordinator.workspace_of(id)
                && self.coordinator.workspace(key).and_then(|w| w.focused()) != Some(id)
            {
                let _ = self.coordinator.edit(key, |w| w.focus(id));
            }
        }
    }
    pub(crate) fn cancel_refocus(&mut self, os: &dyn Observe, fx: &mut Vec<Effect>) {
        self.clear_refocus(fx);
        self.focus.loss = FocusLoss::None;
        let input = os.input_counters();
        self.focus.ignored = match self.focus.last {
            Some(window) => IgnoredFocus::Suppressed { window, input },
            None => IgnoredFocus::None,
        };
    }
    fn clear_refocus(&mut self, fx: &mut Vec<Effect>) {
        if let RefocusState::WaitingTimer { token, .. } = std::mem::take(&mut self.focus.refocus) {
            cancel_timer(fx, TimerKind::RefocusCheck, token);
        }
    }
    fn run_refocus_check(&mut self, os: &dyn Observe, fx: &mut Vec<Effect>) {
        let repair = match std::mem::take(&mut self.focus.refocus) {
            RefocusState::WaitingTimer { repair, .. } | RefocusState::WaitingTabRelease { repair, .. } => repair,
            RefocusState::Idle => return,
        };
        let (id, ws) = (repair.leaving.id, repair.leaving.workspace);
        if !self.enablement.is_enabled()
            || self.layout_paused()
            || !self.virtual_ws.is_workspace_visible(ws)
            || *self.displays.focused_by() != FocusedBy::Window
            || os.left_button_down()
        {
            return;
        }
        let Some(target) = self.coordinator.workspace(ws).and_then(|w| w.focused()) else { return };
        let Some(w) = self.coordinator.windows().get(target).filter(|w| w.is_normal()) else { return };
        if target == id
            || !repair.allows(kb_window(os, &self.virtual_ws).as_ref(), &os.input_counters())
            || !os.app(w.pid).is_some_and(|a| !a.hidden && !a.terminated)
        {
            return;
        }
        fx.push(Effect::Log(LogLine::stamped(
            Level::Info,
            format!("focus: {id} left workspace {ws}, focused {target}"),
        )));
        self.focus_id(target, os, fx);
    }
}

#[cfg(test)]
#[cfg(feature = "sim")]
mod tests {
    use crate::event::{Event, Input, SkyEvent, SkyKind};
    use crate::sim::{Driver, Op, WorldConfig};
    use crate::time::WallTime;
    use gary_wm_types::Rect;
    use std::time::Duration;

    fn settle_for(d: &mut Driver, ms: u64) {
        let until = d.world.now.saturating_add(Duration::from_millis(ms));
        while d.world.now < until && d.deliver() {
            assert_eq!(d.wm.check_invariants(), Ok(()));
        }
    }

    #[test]
    fn focus_claim_uses_monotonic_instant_ignoring_wall_clock_jumps() {
        let mut d = Driver::new(WorldConfig::default());
        d.world.apply(Op::WriteConfig("workspaces = 1\n[animations]\nenabled = false\n".into()));
        d.world.apply(Op::GrantAccessibility);
        d.world.apply(Op::LaunchApp(Some("com.example.a".into())));
        d.world.apply(Op::OpenWindow(0, Rect::new(50.0, 50.0, 400.0, 300.0)));
        d.world.apply(Op::OpenWindow(0, Rect::new(500.0, 50.0, 400.0, 300.0)));
        d.launch();
        settle_for(&mut d, 600);

        let wins = d.world.window_ids_sorted();
        let (w0, w1) = (wins[0], wins[1]);
        let current = crate::ports::WindowServer::focused_window(&d.world);
        let target = if current == Some(w0) { w1 } else { w0 };
        let mut fx = Vec::new();
        d.wm.focus_id(target, &d.world, &mut fx);
        assert_eq!(d.wm.focus.claimed(d.wm.now), Some(target));

        // Forward wall-clock jump (+1 hour, e.g. NTP/DST) with only 100 ms monotonic elapsed:
        // claim must still be active and deferring!
        let plus_100ms = d.wm.now.saturating_add(Duration::from_millis(100));
        let jumped_forward = WallTime::from_micros(d.world.wall.as_micros() + 3_600_000_000);
        let _ = d.wm.step(
            Input {
                now: plus_100ms,
                wall: jumped_forward,
                event: Event::WindowServer(SkyEvent {
                    kind: SkyKind::WindowReorder,
                    window: Some(target),
                    pid: None,
                    space: None,
                }),
            },
            &d.world,
        );
        assert_eq!(d.wm.focus.claimed(d.wm.now), Some(target));

        // Backward wall-clock jump (-1 hour) at +200 ms monotonic: claim must still be active!
        let plus_200ms = plus_100ms.saturating_add(Duration::from_millis(100));
        let jumped_back = WallTime::from_micros(d.world.wall.as_micros() - 3_600_000_000);
        let _ = d.wm.step(
            Input {
                now: plus_200ms,
                wall: jumped_back,
                event: Event::WindowServer(SkyEvent {
                    kind: SkyKind::WindowReorder,
                    window: Some(target),
                    pid: None,
                    space: None,
                }),
            },
            &d.world,
        );
        assert_eq!(d.wm.focus.claimed(d.wm.now), Some(target));

        // Advancing monotonic time past CLAIM (500 ms) expires the claim cleanly.
        assert_eq!(d.wm.focus.claimed(plus_200ms.saturating_add(Duration::from_millis(400))), None);
    }
}
