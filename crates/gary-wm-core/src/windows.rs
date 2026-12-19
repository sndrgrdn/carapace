use crate::cx::Cx;
use crate::effect::{Effect, arm_timer, cancel_timer};
use crate::event::{SkyEvent, SkyKind};
use crate::model::WindowInfo;
use crate::time::{Instant, WallTime};
use crate::timer::{TimerId, TimerKind, Token};
use gary_wm_types::{Pid, Rect, SpaceId, WindowId};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

pub const WINDOW_MANAGER_BUNDLE: &str = "com.apple.WindowManager";
pub const DOCK_BUNDLE: &str = "com.apple.dock";
pub const MOVE_SETTLE: Duration = Duration::from_millis(100);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WindowKind {
    Normal,
    Dialog,
    Sheet,
    Panel,
}
pub fn window_kind(subrole: Option<&str>) -> Option<WindowKind> {
    Some(match subrole? {
        "AXStandardWindow" => WindowKind::Normal,
        "AXDialog" | "AXSystemDialog" => WindowKind::Dialog,
        "AXSheet" => WindowKind::Sheet,
        _ => WindowKind::Panel,
    })
}
#[derive(Debug, Clone, PartialEq)]
pub struct Window {
    pub id: WindowId,
    pub pid: Pid,
    pub first_seen: Instant,
    pub first_seen_wall: WallTime,
    pub app_name: Option<Arc<str>>,
    pub bundle_id: Option<Arc<str>>,
    pub frame: Rect,
    pub level: i32,
    pub space: Option<SpaceId>,
    pub ordered_in: bool,
    pub document: bool,
    pub visible: bool,
    pub minimized: bool,
    pub sticky: bool,
    pub corner_radius: f64,
}
impl Window {
    pub fn new(
        info: &WindowInfo,
        first_seen: Instant,
        first_seen_wall: WallTime,
        app_name: Option<Arc<str>>,
        bundle_id: Option<Arc<str>>,
    ) -> Self {
        let mut w = Self {
            id: info.id,
            pid: info.pid,
            first_seen,
            first_seen_wall,
            app_name,
            bundle_id,
            frame: Rect::ZERO,
            level: 0,
            space: info.space,
            ordered_in: false,
            document: false,
            visible: false,
            minimized: false,
            sticky: false,
            corner_radius: 0.0,
        };
        w.apply(info);
        w
    }
    pub fn is_normal(&self) -> bool {
        self.level == 0 && self.ordered_in && self.visible && self.document
    }
    pub fn is_window_manager(&self) -> bool {
        self.bundle_id.as_deref() == Some(WINDOW_MANAGER_BUNDLE)
    }
    pub fn is_dock(&self) -> bool {
        self.bundle_id.as_deref() == Some(DOCK_BUNDLE)
    }
    pub fn apply(&mut self, info: &WindowInfo) {
        self.frame = info.frame;
        self.level = info.level;
        self.ordered_in = info.ordered_in;
        self.document = info.document;
        self.visible = info.visible;
        self.minimized = info.minimized;
        self.sticky = info.sticky;
        if self.document && self.corner_radius == 0.0 {
            self.corner_radius = info.corner_radius.trunc();
        }
    }
    pub(crate) fn would_change(&self, info: &WindowInfo) -> bool {
        let next_radius =
            if info.document && self.corner_radius == 0.0 { info.corner_radius.trunc() } else { self.corner_radius };
        self.frame != info.frame
            || self.level != info.level
            || self.space != info.space
            || self.ordered_in != info.ordered_in
            || self.document != info.document
            || self.visible != info.visible
            || self.minimized != info.minimized
            || self.sticky != info.sticky
            || self.corner_radius.to_bits() != next_radius.to_bits()
    }
}
#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    Added(Window),
    Removed(Window),
    Updated(Window),
    None,
}
#[derive(Debug, Clone, PartialEq)]
pub struct WindowEvent {
    pub cause: SkyKind,
    pub change: Change,
    pub pid: Option<Pid>,
    pub space: Option<SpaceId>,
}
impl WindowEvent {
    pub fn window(&self) -> Option<&Window> {
        match &self.change {
            Change::Added(w) | Change::Removed(w) | Change::Updated(w) => Some(w),
            Change::None => None,
        }
    }
    pub fn is_removal(&self) -> bool {
        matches!(self.change, Change::Removed(_))
    }
}
#[derive(Debug, Clone, Default, PartialEq)]
#[must_use]
pub struct TableStep {
    pub effects: Vec<Effect>,
    pub published: Vec<WindowEvent>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RetirePolicy {
    #[default]
    Normal,
    PauseInaccessible,
}
#[derive(Debug, Clone, PartialEq)]
pub enum TableInput {
    Seed,
    Sky(SkyEvent),
    Reconcile,
    ReconcileDrift { check_frame: bool },
    ReconcileIds(Vec<WindowId>),
    Timer(TimerId),
}
#[derive(Debug, Clone, PartialEq, Default)]
pub struct WindowTable {
    pub(crate) windows: BTreeMap<WindowId, Window>,
    pub(crate) seeded: Option<(Instant, Pid)>,
    pub(crate) settling: BTreeMap<WindowId, Token>,
    pub(crate) watched: BTreeSet<WindowId>,
    pub(crate) watch_dirty: bool,
}
impl WindowTable {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn get(&self, id: WindowId) -> Option<&Window> {
        self.windows.get(&id)
    }
    pub fn contains(&self, id: WindowId) -> bool {
        self.windows.contains_key(&id)
    }
    pub fn iter(&self) -> impl Iterator<Item = &Window> {
        self.windows.values()
    }
    pub fn is_empty(&self) -> bool {
        self.windows.is_empty()
    }
    pub fn ids(&self) -> impl Iterator<Item = WindowId> + '_ {
        self.windows.keys().copied()
    }
    pub(crate) fn note_observed_frame(&mut self, id: WindowId, frame: Rect) {
        if !frame.is_null()
            && let Some(w) = self.windows.get_mut(&id)
        {
            w.frame = frame;
        }
    }
    pub const fn seeded_at(&self) -> Option<Instant> {
        match self.seeded {
            Some((at, _)) => Some(at),
            None => None,
        }
    }
    pub fn step(&mut self, cx: &mut Cx<'_>, input: TableInput) -> TableStep {
        self.step_with_policy(cx, input, RetirePolicy::Normal)
    }
    pub fn step_with_policy(&mut self, cx: &mut Cx<'_>, input: TableInput, retire: RetirePolicy) -> TableStep {
        let mut out = TableStep::default();
        match input {
            TableInput::Seed if self.seeded.is_none() => {
                let own_pid = cx.os.own_pid();
                self.seeded = Some((cx.now, own_pid));
                let ids = cx.os.window_ids().unwrap_or_default();
                let batch = cx.os.windows_batch(&ids).ok();
                for id in ids {
                    let info = match &batch {
                        Some(map) => map.get(&id).cloned(),
                        None => cx.os.window(id).ok().flatten(),
                    };
                    if let Some(info) = info
                        && let Some(w) = make_window_from_info(cx, info, None, cx.now, cx.wall, own_pid)
                    {
                        self.windows.insert(id, w);
                        self.watch_dirty = true;
                    }
                }
            }
            TableInput::Sky(e) => self.handle(cx, e, retire, &mut out),
            TableInput::Reconcile => {
                let Ok(live) = cx.os.window_ids() else { return out };
                self.retire_missing(cx, &live, retire, &mut out);
                self.reconcile_ids(cx, &live, retire, &mut out);
            }
            TableInput::ReconcileDrift { check_frame } => {
                let Ok(live) = cx.os.window_ids() else { return out };
                self.retire_missing(cx, &live, retire, &mut out);
                self.reconcile_drift_ids(cx, &live, check_frame, retire, &mut out);
            }
            TableInput::ReconcileIds(ids) => self.reconcile_ids(cx, &ids, retire, &mut out),
            TableInput::Timer(TimerId { kind: TimerKind::MoveSettle(w), token })
                if self.settling.get(&w) == Some(&token) =>
            {
                self.settling.remove(&w);
                self.refresh(cx, w, SkyKind::WindowUpdate, retire, &mut out);
            }
            TableInput::Seed | TableInput::Timer(_) => {}
        }
        out.effects.extend(self.sync_watch());
        out
    }
    fn may_retire_inaccessible(&self, cx: &Cx<'_>, id: WindowId, retire: RetirePolicy) -> bool {
        match retire {
            RetirePolicy::Normal => true,
            RetirePolicy::PauseInaccessible => {
                self.windows.get(&id).is_some_and(|w| cx.os.app(w.pid).is_none_or(|a| a.terminated))
            }
        }
    }
    pub fn sync_watch(&mut self) -> Option<Effect> {
        if !self.watch_dirty {
            return None;
        }
        self.watch_dirty = false;
        if self.windows.len() == self.watched.len() && self.windows.keys().eq(self.watched.iter()) {
            return None;
        }
        self.watched = self.windows.keys().copied().collect();
        Some(Effect::WatchWindows(self.watched.clone()))
    }
    fn handle(&mut self, cx: &mut Cx<'_>, e: SkyEvent, retire: RetirePolicy, out: &mut TableStep) {
        let cause = e.kind;
        let Some(id) = e.window else {
            let keep = matches!(
                cause,
                SkyKind::WindowCreate
                    | SkyKind::SpaceChange
                    | SkyKind::SpaceCreated
                    | SkyKind::SpaceDestroyed
                    | SkyKind::FrontApp
                    | SkyKind::WindowDestroy
            );
            out.published.push(WindowEvent {
                cause,
                change: Change::None,
                pid: e.pid,
                space: keep.then_some(e.space).flatten(),
            });
            return;
        };
        match cause {
            SkyKind::WindowCreate => {
                if self.windows.get(&id).is_some_and(|o| e.pid != Some(o.pid)) {
                    self.remove(id, SkyKind::WindowDestroy, None, out);
                }
                if self.windows.contains_key(&id) {
                    self.refresh(cx, id, cause, retire, out);
                } else {
                    self.add(cx, id, e.space, cause, e.pid, out);
                }
            }
            SkyKind::WindowDestroy => match cx.os.window(id) {
                Ok(Some(_)) => self.refresh(cx, id, cause, retire, out),
                Ok(None) if self.may_retire_inaccessible(cx, id, retire) => self.remove(id, cause, e.pid, out),
                Ok(None) | Err(_) => {
                    out.published.push(WindowEvent { cause, change: Change::None, pid: e.pid, space: None })
                }
            },
            SkyKind::WindowClose => self.remove(id, cause, e.pid, out),
            SkyKind::SpaceChange | SkyKind::SpaceCreated | SkyKind::SpaceDestroyed | SkyKind::FrontApp => {
                out.published.push(WindowEvent { cause, change: Change::None, pid: e.pid, space: e.space });
            }
            SkyKind::WindowTitle => {
                out.published.push(WindowEvent {
                    cause,
                    change: self.windows.get(&id).cloned().map_or(Change::None, Change::Updated),
                    pid: e.pid,
                    space: None,
                });
            }
            SkyKind::WindowMove | SkyKind::WindowResize => {
                if self.windows.contains_key(&id) {
                    self.moved(cx, id, cause, retire, out);
                } else {
                    out.published.push(WindowEvent { cause, change: Change::None, pid: e.pid, space: None });
                }
            }
            SkyKind::WindowReorder => {
                if let Some(existing) = self.windows.get(&id).cloned() {
                    let pid = existing.pid;
                    out.published.push(WindowEvent {
                        cause,
                        change: Change::Updated(existing),
                        pid: Some(pid),
                        space: None,
                    });
                } else {
                    out.published.push(WindowEvent { cause, change: Change::None, pid: e.pid, space: None });
                }
            }
            SkyKind::WindowUpdate | SkyKind::WindowLevel | SkyKind::WindowUnhide | SkyKind::WindowHide => {
                if self.windows.contains_key(&id) {
                    self.refresh(cx, id, cause, retire, out);
                } else {
                    out.published.push(WindowEvent { cause, change: Change::None, pid: e.pid, space: None });
                }
            }
        }
    }
    fn retire_missing(&mut self, cx: &mut Cx<'_>, live: &[WindowId], retire: RetirePolicy, out: &mut TableStep) {
        let live_set: BTreeSet<_> = live.iter().copied().collect();
        let missing: Vec<WindowId> = self.windows.keys().copied().filter(|id| !live_set.contains(id)).collect();
        if !missing.is_empty() {
            let missing_batch = cx.os.windows_batch(&missing).ok();
            for id in missing {
                let gone = match &missing_batch {
                    Some(map) => !map.contains_key(&id),
                    None => matches!(cx.os.window(id), Ok(None)),
                };
                if gone && self.may_retire_inaccessible(cx, id, retire) {
                    self.remove(id, SkyKind::WindowDestroy, None, out);
                }
            }
        }
    }
    fn reconcile_drift_ids(
        &mut self,
        cx: &mut Cx<'_>,
        ids: &[WindowId],
        check_frame: bool,
        retire: RetirePolicy,
        out: &mut TableStep,
    ) {
        if ids.is_empty() {
            return;
        }
        let batch = cx.os.windows_batch(ids).ok();
        let own_pid = cx.os.own_pid();
        for &id in ids {
            let info = match &batch {
                Some(map) => map.get(&id).cloned(),
                None => cx.os.window(id).ok().flatten(),
            };
            if let Some(existing) = self.windows.get(&id) {
                let Some(info) = info else {
                    self.refresh_with_info(cx, id, Ok(None), SkyKind::WindowUpdate, retire, out);
                    continue;
                };
                let state_changed = existing.level != info.level
                    || existing.space != info.space
                    || existing.ordered_in != info.ordered_in
                    || existing.document != info.document
                    || existing.visible != info.visible
                    || existing.minimized != info.minimized
                    || existing.sticky != info.sticky;
                let frame_changed = check_frame && !info.frame.is_null() && !existing.frame.is_close(info.frame, 1.0);
                if state_changed {
                    self.refresh_with_info(cx, id, Ok(Some(info)), SkyKind::WindowUpdate, retire, out);
                } else if frame_changed {
                    self.refresh_with_info(cx, id, Ok(Some(info)), SkyKind::WindowMove, retire, out);
                }
            } else {
                self.add_with_info(cx, id, info, own_pid, None, SkyKind::WindowCreate, None, out);
            }
        }
    }
    fn reconcile_ids(&mut self, cx: &mut Cx<'_>, ids: &[WindowId], retire: RetirePolicy, out: &mut TableStep) {
        if ids.is_empty() {
            return;
        }
        let batch = cx.os.windows_batch(ids).ok();
        let own_pid = cx.os.own_pid();
        for &id in ids {
            if self.windows.contains_key(&id) {
                let fetched = match &batch {
                    Some(map) => Ok(map.get(&id).cloned()),
                    None => cx.os.window(id),
                };
                if let Ok(Some(info)) = fetched {
                    self.stop_settling(id, out);
                    if self.windows.get(&id).is_some_and(|w| !w.would_change(&info)) {
                        continue;
                    }
                    self.refresh_with_info(cx, id, Ok(Some(info)), SkyKind::WindowUpdate, retire, out);
                } else {
                    self.refresh_with_info(cx, id, fetched, SkyKind::WindowUpdate, retire, out);
                }
            } else {
                match &batch {
                    Some(map) => {
                        self.add_with_info(
                            cx,
                            id,
                            map.get(&id).cloned(),
                            own_pid,
                            None,
                            SkyKind::WindowCreate,
                            None,
                            out,
                        );
                    }
                    None => self.add(cx, id, None, SkyKind::WindowCreate, None, out),
                }
            }
        }
    }
    fn refresh(&mut self, cx: &mut Cx<'_>, id: WindowId, cause: SkyKind, retire: RetirePolicy, out: &mut TableStep) {
        let fetched = cx.os.window(id);
        self.refresh_with_info(cx, id, fetched, cause, retire, out);
    }
    fn refresh_with_info(
        &mut self,
        cx: &mut Cx<'_>,
        id: WindowId,
        fetched: Result<Option<WindowInfo>, crate::ports::ObserveError>,
        cause: SkyKind,
        retire: RetirePolicy,
        out: &mut TableStep,
    ) {
        self.stop_settling(id, out);
        if !self.windows.contains_key(&id) {
            return;
        }
        let info = match fetched {
            Ok(Some(i)) => i,
            Ok(None) => {
                if self.may_retire_inaccessible(cx, id, retire) {
                    self.remove(id, cause, None, out);
                }
                return;
            }
            Err(_) => return,
        };
        let Some(w) = self.windows.get_mut(&id) else { return };
        w.apply(&info);
        w.space = info.space;
        let pid = w.pid;
        let snapshot = w.clone();
        out.published.push(WindowEvent { cause, change: Change::Updated(snapshot), pid: Some(pid), space: None });
    }
    fn moved(&mut self, cx: &mut Cx<'_>, id: WindowId, cause: SkyKind, retire: RetirePolicy, out: &mut TableStep) {
        if !self.windows.contains_key(&id) {
            return;
        }
        let Ok(Some(frame)) = cx.os.window_frame(id) else {
            return self.refresh(cx, id, cause, retire, out);
        };
        if frame.is_null() {
            return self.refresh(cx, id, cause, retire, out);
        }
        let Some(w) = self.windows.get_mut(&id) else { return };
        w.frame = frame;
        let pid = w.pid;
        let snapshot = w.clone();
        out.published.push(WindowEvent { cause, change: Change::Updated(snapshot), pid: Some(pid), space: None });
        self.stop_settling(id, out);
        let tok = arm_timer(cx.tokens, &mut out.effects, TimerKind::MoveSettle(id), MOVE_SETTLE);
        self.settling.insert(id, tok);
    }
    fn stop_settling(&mut self, id: WindowId, out: &mut TableStep) {
        if let Some(t) = self.settling.remove(&id) {
            cancel_timer(&mut out.effects, TimerKind::MoveSettle(id), t);
        }
    }
    fn add(
        &mut self,
        cx: &mut Cx<'_>,
        id: WindowId,
        space: Option<SpaceId>,
        cause: SkyKind,
        pid: Option<Pid>,
        out: &mut TableStep,
    ) {
        let own_pid = cx.os.own_pid();
        let info = cx.os.window(id).ok().flatten();
        self.add_with_info(cx, id, info, own_pid, space, cause, pid, out);
    }
    #[expect(clippy::too_many_arguments, reason = "internal helper factoring batched vs single add")]
    fn add_with_info(
        &mut self,
        cx: &mut Cx<'_>,
        id: WindowId,
        info: Option<WindowInfo>,
        own_pid: Pid,
        space: Option<SpaceId>,
        cause: SkyKind,
        pid: Option<Pid>,
        out: &mut TableStep,
    ) {
        match info.and_then(|i| make_window_from_info(cx, i, space, cx.now, cx.wall, own_pid)) {
            Some(w) => {
                let owner = w.pid;
                self.windows.insert(id, w.clone());
                self.watch_dirty = true;
                out.published.push(WindowEvent { cause, change: Change::Added(w), pid: Some(owner), space });
            }
            None => out.published.push(WindowEvent { cause, change: Change::None, pid, space }),
        }
    }
    fn remove(&mut self, id: WindowId, cause: SkyKind, pid: Option<Pid>, out: &mut TableStep) {
        self.stop_settling(id, out);
        match self.windows.remove(&id) {
            Some(w) => {
                self.watch_dirty = true;
                let owner = w.pid;
                out.published.push(WindowEvent { cause, change: Change::Removed(w), pid: Some(owner), space: None });
            }
            None => out.published.push(WindowEvent { cause, change: Change::None, pid, space: None }),
        }
    }
}
fn make_window_from_info(
    cx: &Cx<'_>,
    info: WindowInfo,
    space: Option<SpaceId>,
    first_seen: Instant,
    first_seen_wall: WallTime,
    own_pid: Pid,
) -> Option<Window> {
    if info.pid == own_pid || info.parent.is_some() {
        return None;
    }
    let (app_name, bundle_id) = match cx.os.app(info.pid) {
        Some(a) => (a.name.map(Arc::from), a.bundle_id.map(Arc::from)),
        None => (None, None),
    };
    let mut w = Window::new(&info, first_seen, first_seen_wall, app_name, bundle_id);
    w.space = space.or(info.space);
    Some(w)
}
