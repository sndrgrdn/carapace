use super::{AxMode, Item, MS1, SimWindow, WM_PID, World};
use crate::effect::Effect;
use crate::event::{Completion, CreatedBorder, Event, SkyKind};
use crate::frames::{Turn, raise_at_turn};
use crate::model::{
    AppInfo, DisplayInfo, DisplayUuid, DockSettings, InputCounters, ListedWindow, SpaceInfo, SpaceKind, WindowInfo,
};
use crate::ports::{
    Apps, AxAnswer, AxError, AxOp, AxQuery, AxReply, AxSnapshot, BorderHandle, BorderRequest, Clock, Displays,
    FileError, FileOp, FileReply, FocusRequest, FramePass, FrameRequest, ListScope, ObserveError, Pointer, Progress,
    Request, ScanRequest, Settings, WindowServer,
};
use crate::time::{Instant, WallTime};
use crate::timer::TimerCommand;
use gary_wm_frames::{Attempts, FrameResult};
use gary_wm_types::{Pid, Point, Rect, Size, SpaceId, WindowId};
use std::collections::BTreeMap;
use std::time::Duration;

/// Simulated display-link clock state.
/// Transitions: `Stopped` <-> `Running { last_frame }`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum SimLink {
    #[default]
    Stopped,
    Running {
        last_frame: Option<Instant>,
    },
}
impl SimLink {
    pub(super) fn start(&mut self) {
        if let Self::Stopped = *self {
            *self = Self::Running { last_frame: None };
        }
    }
    pub(super) fn next_frame(&mut self, now: Instant, next: Option<Instant>) -> Option<Instant> {
        let Self::Running { last_frame } = *self else { return None };
        let frame = last_frame.map_or(now, |l| l.saturating_add(super::DISPLAY_FRAME)).max(now);
        next.is_none_or(|due| due > frame).then(|| {
            *self = Self::Running { last_frame: Some(frame) };
            frame
        })
    }
}

const AX_LAT: Duration = Duration::from_millis(5);
const AX_TO: Duration = Duration::from_secs(1);

impl World {
    pub(super) fn set_mission_control(&mut self, open: bool) {
        if open {
            if let Some(id) = self.overview_window {
                if let Some(w) = self.windows.get_mut(&id)
                    && !w.visible
                {
                    w.visible = true;
                    self.sky(SkyKind::WindowUnhide, Some(id), Some(WM_PID), None);
                }
            } else if let Some(frame) = self.main_disp().and_then(|d| self.displays.get(&d).map(|d| d.frame)) {
                let id = self.next_win();
                self.overview_window = Some(id);
                self.windows.insert(
                    id,
                    SimWindow {
                        pid: WM_PID,
                        level: crate::coordinator::OVERVIEW_LEVEL,
                        frame,
                        min_size: Size::ZERO,
                        refuses_resize: false,
                        space: None,
                        visible: true,
                        minimized: false,
                        alpha: 1.0,
                    },
                );
                self.sky(SkyKind::WindowCreate, Some(id), Some(WM_PID), None);
            }
        } else if let Some(id) = self.overview_window
            && let Some(w) = self.windows.get_mut(&id)
            && w.visible
        {
            w.visible = false;
            self.sky(SkyKind::WindowHide, Some(id), Some(WM_PID), None);
        }
    }
    pub fn set_show_desktop(&mut self, open: bool) {
        if open {
            if let Some(id) = self.show_desktop_window {
                if let Some(w) = self.windows.get_mut(&id)
                    && !w.visible
                {
                    w.visible = true;
                    self.sky(SkyKind::WindowUnhide, Some(id), Some(WM_PID), None);
                }
            } else if let Some(frame) = self.main_disp().and_then(|d| self.displays.get(&d).map(|d| d.frame)) {
                let id = self.next_win();
                self.show_desktop_window = Some(id);
                self.windows.insert(
                    id,
                    SimWindow {
                        pid: WM_PID,
                        level: crate::coordinator::SHOW_DESKTOP_LEVEL,
                        frame,
                        min_size: Size::ZERO,
                        refuses_resize: false,
                        space: None,
                        visible: true,
                        minimized: false,
                        alpha: 1.0,
                    },
                );
                self.sky(SkyKind::WindowCreate, Some(id), Some(WM_PID), None);
            }
        } else if let Some(id) = self.show_desktop_window
            && let Some(w) = self.windows.get_mut(&id)
            && w.visible
        {
            w.visible = false;
            self.sky(SkyKind::WindowHide, Some(id), Some(WM_PID), None);
        }
    }
    pub fn add_user_space(&mut self, display: &DisplayUuid) -> Option<SpaceId> {
        self.create_space(display, SpaceKind::User)
    }
    pub fn switch_native_space(&mut self, display: &DisplayUuid, target: SpaceId) {
        self.switch(display, target, false);
    }
    pub fn resize_display(&mut self, display: &DisplayUuid, frame: Rect) {
        if let Some(d) = self.displays.get_mut(display) {
            d.frame = frame;
            self.emit(MS1, Event::ScreenParametersChanged);
        }
    }
    pub fn set_display_backing_scale(&mut self, display: &DisplayUuid, scale: f64) {
        if let Some(d) = self.displays.get_mut(display) {
            d.backing_scale = scale;
            self.emit(MS1, Event::ScreenParametersChanged);
        }
    }
    pub fn set_window_frame_raw(&mut self, id: WindowId, frame: Rect) {
        if let Some(w) = self.windows.get_mut(&id) {
            w.frame = frame;
        }
    }
    pub fn set_window_alpha(&mut self, id: WindowId, alpha: f64) {
        if let Some(w) = self.windows.get_mut(&id) {
            w.alpha = alpha;
        }
    }
    pub fn add_desktop_role_window(&mut self, display: &DisplayUuid) -> WindowId {
        let id = self.next_win();
        self.desktop_windows.entry(display.clone()).or_default().push(id);
        id
    }
    fn ax_call(&mut self, pid: Pid) -> Result<Duration, (Duration, AxError)> {
        match self.apps.get(&pid).map(|a| a.ax_mode) {
            None => Err((AX_LAT, AxError::AppGone)),
            Some(AxMode::Responsive) => Ok(AX_LAT),
            Some(AxMode::TimesOut | AxMode::Hangs) => Err((AX_TO, AxError::Timeout)),
            Some(AxMode::DiesOnNextCall) => {
                self.quit(pid);
                Err((AX_LAT, AxError::AppGone))
            }
        }
    }
    fn ax_ok(&self, pid: Pid) -> bool {
        self.trusted
            && matches!(self.apps.get(&pid).map(|a| a.ax_mode), Some(AxMode::Responsive | AxMode::DiesOnNextCall))
    }
    pub fn perform(&mut self, effect: &Effect) {
        match effect {
            Effect::Request(r) => self.submit(r),
            Effect::Timer(TimerCommand::Arm { id, after }) => {
                self.push(true, self.now.saturating_add(*after), Item::Event(Event::Timer(*id)))
            }
            Effect::Timer(TimerCommand::Cancel(id)) => {
                self.outbox.retain(|p| !(p.is_timer && p.item == Item::Event(Event::Timer(*id))))
            }
            Effect::FrameGate(g) => self.gate = g.clone(),
            Effect::FramePasses(p) => self.passes = p.clone(),
            Effect::WatchWindows(w) => self.watched = w.clone(),
            Effect::Covers(c) => self.covers = c.clone(),
            Effect::Placeholders(view) => self.placeholders = *view,
            Effect::CaptureWorkspace { id, .. } => self.push(
                false,
                self.now.saturating_add(Duration::from_millis(8)),
                Item::Event(Event::WorkspaceCaptured { id: *id, ok: self.screen_capture_authorized }),
            ),
            Effect::Exit => self.outbox.retain(|p| !p.is_timer),
            _ => {}
        }
    }
    fn submit(&mut self, req: &Request) {
        match req {
            Request::Ax(r) if r.op != AxOp::SuppressEnhancedUi => {
                let (d, result) = match self.ax_call(r.pid) {
                    Err((d, e)) => (d, Err(e)),
                    Ok(d) => (
                        d,
                        self.windows
                            .get(&r.window)
                            .filter(|w| w.pid == r.pid)
                            .cloned()
                            .ok_or(AxError::NoElement)
                            .and_then(|x| match r.op {
                                AxOp::Classify => Ok(AxReply::Snapshot(AxSnapshot {
                                    subrole: Some(
                                        self.subrole_overrides
                                            .get(&r.window)
                                            .cloned()
                                            .unwrap_or_else(|| "AXStandardWindow".into()),
                                    ),
                                    resizable: !x.refuses_resize,
                                    fullscreen_button: Some(true),
                                    close_button: Some(true),
                                })),
                                AxOp::ReadTitle => Ok(AxReply::Title(Some(format!("Window {}", r.window.get())))),
                                AxOp::SetPosition(at) => {
                                    self.set_frame(r.window, Rect::new(at.x, at.y, x.frame.width(), x.frame.height()))
                                        .ok_or(AxError::NoElement)?;
                                    Ok(AxReply::Done)
                                }
                                AxOp::SuppressEnhancedUi => Ok(AxReply::Done),
                            }),
                    ),
                };
                self.done(d, Completion::Ax { id: r.id, result });
            }
            Request::Focus(FocusRequest::Window { id, pid, window, same_app: _ }) => {
                let is_desktop = self.desktop_windows.values().any(|ws| ws.contains(window));
                let (d, result) = match self.ax_call(*pid) {
                    Ok(d) if is_desktop => {
                        self.front = Some(*pid);
                        self.key = None;
                        self.desktop_focused_pid = Some(*pid);
                        (d, Ok(()))
                    }
                    Ok(d) if self.windows.get(window).is_some_and(|w| w.pid == *pid && !w.minimized) => {
                        self.set_win_vis(*window, false, true);
                        self.activate(*pid, Some(*window));
                        (d, Ok(()))
                    }
                    Ok(d) => (d, Err(AxError::NoElement)),
                    Err((d, e)) => (d, Err(e)),
                };
                self.done(d, Completion::Focused { id: *id, result });
            }
            Request::Focus(FocusRequest::Activate(pid)) => self.activate(*pid, None),
            Request::Focus(FocusRequest::Raise(plan)) => {
                let focused = self.key;
                let turn = Turn {
                    on_screen: self
                        .window_list(ListScope::OnScreen)
                        .map(|l| l.iter().map(|w| w.id).collect())
                        .unwrap_or_default(),
                    focused,
                    focused_owner: focused.and_then(|f| self.windows.get(&f)).map(|w| w.pid),
                };
                for (pid, w) in raise_at_turn(plan, &self.gate, &self.passes, || turn) {
                    if self.apps.get(&pid).is_some_and(|a| a.ax_mode == AxMode::Responsive)
                        && self.windows.get(&w).is_some_and(|x| !x.minimized)
                    {
                        self.raise(w);
                    }
                }
            }
            Request::Frames(FrameRequest::Apply(p)) => self.frame_pass(p),
            Request::Frames(FrameRequest::Step { permit, jobs }) if self.gate.allows(*permit) => {
                for j in jobs {
                    if self.apps.get(&j.pid).is_some_and(|a| a.ax_mode == AxMode::Responsive)
                        && self.windows.get(&j.id).is_some_and(|w| w.pid == j.pid)
                    {
                        let _ = self.set_frame(j.id, j.frame);
                    }
                }
            }
            Request::LoadConfig(id) => {
                let result = Box::new(self.load_config());
                self.done(MS1, Completion::ConfigLoaded { id: *id, result });
            }
            Request::Border(b) => {
                self.border_requests.push(*b);
                match *b {
                    BorderRequest::Create { id, window, .. } => {
                        let border = self.windows.contains_key(&window).then(|| {
                            let win = self.next_win();
                            let handle = BorderHandle(self.ids.border);
                            self.ids.border += 1;
                            self.borders.insert(handle, (window, None));
                            CreatedBorder { handle, window: win }
                        });
                        self.done(MS1, Completion::BorderCreated { id, border });
                    }
                    BorderRequest::Draw { border, width, .. }
                    | BorderRequest::Restyle { border, width, .. }
                    | BorderRequest::Place { border, width, .. } => {
                        let _ = self.borders.get_mut(&border).map(|b| b.1 = Some(width));
                    }
                    BorderRequest::Follow { border, width, .. } => {
                        let _ = self.borders.get_mut(&border).map(|entry| {
                            if entry.1.is_some() {
                                entry.1 = Some(width);
                            }
                        });
                    }
                    BorderRequest::Hide(b) => {
                        let _ = self.borders.get_mut(&b).map(|entry| entry.1 = None);
                    }
                    BorderRequest::Destroy(b) => {
                        self.borders.remove(&b);
                    }
                }
            }
            Request::Spawn(s) => {
                let child = self.next_pid();
                self.done(MS1, Completion::Spawned { id: s.id, result: Ok(child) });
            }
            Request::File(f) => {
                let result = match &f.op {
                    FileOp::Read => {
                        self.files.get(&f.path).cloned().map(FileReply::Contents).ok_or(FileError::NotFound)
                    }
                    FileOp::Write(b) => {
                        if std::mem::take(&mut self.fail_next_file_write) {
                            Err(FileError::Io("simulated disk write failure".into()))
                        } else {
                            self.files.insert(f.path.clone(), b.clone());
                            Ok(FileReply::Done)
                        }
                    }
                    FileOp::Remove => {
                        self.files.remove(&f.path);
                        Ok(FileReply::Done)
                    }
                };
                self.done(MS1, Completion::File { id: f.id, result });
            }
            Request::Scan(ScanRequest::OtherTilers(id)) => {
                self.done(MS1, Completion::OtherTilers { id: *id, names: Vec::new() })
            }
            _ => {}
        }
    }
    fn frame_pass(&mut self, pass: &FramePass) {
        let (mut by_pid, mut results) =
            (BTreeMap::<Pid, (Duration, Vec<FrameResult>)>::new(), Vec::with_capacity(pass.jobs.len()));
        for job in &pass.jobs {
            let cur = self.windows.get(&job.id).filter(|w| w.pid == job.pid).map(|w| (w.frame, w.min_size));
            let target = cur.map_or(job.frame, |(_, m)| {
                let s = Size::new(job.frame.width(), job.frame.height()).grown_to(m);
                Rect::new(job.frame.min_x(), job.frame.min_y(), s.width, s.height)
            });
            let (got, attempts, done) = if !self.gate.allows(pass.permit) {
                (cur.map(|(f, _)| f), Attempts::Skipped, Duration::ZERO)
            } else {
                match self.ax_call(job.pid) {
                    Ok(d) => match cur {
                        None => (None, Attempts::Skipped, d),
                        Some((f, _)) if f == target => (Some(f), Attempts::Skipped, d),
                        Some(_) => {
                            let g = self.set_frame(job.id, job.frame);
                            let a = if g.is_some_and(|x| x.is_close(target, 2.0)) {
                                Attempts::Written
                            } else {
                                Attempts::Retried
                            };
                            (g, a, d)
                        }
                    },
                    Err((d, AxError::Timeout)) => (cur.map(|(f, _)| f), Attempts::Skipped, d),
                    Err(_) => (None, Attempts::Skipped, Duration::ZERO),
                }
            };
            let res = FrameResult { job: *job, target, got, attempts };
            let e = by_pid.entry(job.pid).or_default();
            e.0 = e.0.max(done);
            e.1.push(res);
            results.push(res);
        }
        let slowest = by_pid.values().map(|(d, _)| *d).max().unwrap_or_default();
        if pass.progress == Progress::PerProcess {
            let mut procs: Vec<_> = by_pid.into_values().collect();
            procs.sort_by_key(|(d, _)| *d);
            for (done, results) in procs {
                self.done(done, Completion::FrameProgress { id: pass.id, results });
            }
        }
        let minimums = pass
            .jobs
            .iter()
            .map(|j| {
                (
                    j.id,
                    self.windows
                        .get(&j.id)
                        .filter(|w| w.min_size.width > j.frame.width() || w.min_size.height > j.frame.height())
                        .map(|w| w.min_size),
                )
            })
            .collect();
        self.done(slowest, Completion::FramePass { id: pass.id, results, minimums });
    }
}
impl Clock for World {
    fn now(&self) -> Instant {
        self.now
    }
    fn wall(&self) -> WallTime {
        self.wall
    }
}
impl Pointer for World {
    fn cursor(&self) -> Point {
        self.cursor
    }
    fn left_button_down(&self) -> bool {
        self.flags.left_button_down
    }
    fn input_counters(&self) -> InputCounters {
        InputCounters::default()
    }
}
impl World {
    pub fn set_pointer(&mut self, left_button_down: bool, cursor: Point) {
        self.flags.left_button_down = left_button_down;
        self.cursor = cursor;
    }
    pub fn write_file(&mut self, path: impl Into<String>, bytes: Vec<u8>) {
        self.files.insert(path.into(), bytes);
    }
    pub fn read_file(&self, path: &str) -> Option<&[u8]> {
        self.files.get(path).map(Vec::as_slice)
    }
    pub fn set_desktop_focused(&mut self, pid: Option<Pid>) {
        self.desktop_focused_pid = pid;
    }
    pub fn set_key_focus_pid(&mut self, pid: Option<Pid>) {
        self.key_focus_override = pid;
    }
    pub fn open_modal(&mut self, app_index: usize, level: i32, frame: Rect) -> Option<WindowId> {
        let apps = self.user_apps();
        let &p = (!apps.is_empty()).then(|| &apps[app_index % apps.len()])?;
        let space = self.main_disp().and_then(|d| self.displays.get(&d).map(|d| d.current));
        let id = self.next_win();
        self.windows.insert(
            id,
            SimWindow {
                pid: p,
                level,
                frame,
                min_size: Size::ZERO,
                refuses_resize: true,
                space,
                visible: true,
                minimized: false,
                alpha: 1.0,
            },
        );
        self.stack.insert(0, id);
        self.sky(SkyKind::WindowCreate, Some(id), Some(p), space);
        Some(id)
    }
    pub fn reopen_window(&mut self, id: WindowId, app_index: usize, frame: Rect) -> bool {
        let apps = self.user_apps();
        let Some(&p) = (!apps.is_empty()).then(|| &apps[app_index % apps.len()]) else {
            return false;
        };
        let pt = Point::new(frame.mid_x(), frame.mid_y());
        let space = self
            .displays
            .iter()
            .find(|(_, d)| d.frame.contains_point(pt))
            .map(|(u, _)| u.clone())
            .or_else(|| self.main_disp())
            .and_then(|d| self.displays.get(&d).map(|d| d.current));
        self.windows.insert(
            id,
            SimWindow {
                pid: p,
                level: 0,
                frame,
                min_size: Size::ZERO,
                refuses_resize: false,
                space,
                visible: true,
                minimized: false,
                alpha: 1.0,
            },
        );
        self.stack.retain(|&w| w != id);
        self.stack.insert(0, id);
        self.sky(SkyKind::WindowCreate, Some(id), Some(p), space);
        self.activate(p, Some(id));
        true
    }
}
impl Settings for World {
    fn dock(&self) -> DockSettings {
        self.dock
    }
    fn reduce_motion(&self) -> bool {
        self.reduce_motion
    }
    fn boot_session_uuid(&self) -> Option<String> {
        self.boot_session_uuid.clone()
    }
    fn is_screen_locked(&self) -> bool {
        self.screen_locked
    }
    fn screen_capture_authorized(&self) -> bool {
        self.screen_capture_authorized
    }
}
impl AxQuery for World {
    fn trusted(&self) -> bool {
        self.trusted
    }
    fn keyboard_window(&self, pid: Pid) -> AxAnswer<Option<WindowId>> {
        if self.ax_ok(pid) {
            AxAnswer::Known(if self.front == Some(pid) { self.key } else { self.front_win(pid) })
        } else {
            AxAnswer::Unknown
        }
    }
    fn main_window(&self, pid: Pid) -> AxAnswer<Option<WindowId>> {
        if self.ax_ok(pid) { AxAnswer::Known(self.front_win(pid)) } else { AxAnswer::Unknown }
    }
    fn is_desktop_focused(&self, pid: Pid) -> bool {
        self.ax_ok(pid) && self.desktop_focused_pid == Some(pid)
    }
    fn ax_canary(&self) -> bool {
        self.trusted && self.ax_canary
    }
    fn is_minimize_disabled(&self, pid: Pid, w: WindowId) -> bool {
        self.ax_ok(pid) && self.minimize_disabled.contains(&w)
    }
    fn is_rescuable_modal(&self, pid: Pid, w: WindowId) -> bool {
        self.ax_ok(pid) && !self.non_rescuable_modals.contains(&w)
    }
}
impl WindowServer for World {
    fn window_ids(&self) -> Result<Vec<WindowId>, ObserveError> {
        Ok(self.windows.keys().copied().filter(|id| !self.inaccessible_windows.contains(id)).collect())
    }
    fn window(&self, id: WindowId) -> Result<Option<WindowInfo>, ObserveError> {
        if self.inaccessible_windows.contains(&id) {
            return Ok(None);
        }
        Ok(self.windows.get(&id).map(|w| {
            let o = self.ordered(w);
            WindowInfo {
                id,
                pid: w.pid,
                level: w.level,
                frame: w.frame,
                space: (!w.minimized).then_some(w.space).flatten(),
                ordered_in: o,
                document: w.level == 0,
                visible: o,
                minimized: w.minimized,
                parent: None,
                corner_radius: 10.0,
            }
        }))
    }
    fn window_alpha(&self, id: WindowId) -> Option<f64> {
        if self.inaccessible_windows.contains(&id) {
            return None;
        }
        self.windows.get(&id).map(|w| w.alpha)
    }
    fn window_list(&self, scope: ListScope) -> Result<Vec<ListedWindow>, ObserveError> {
        Ok(self
            .stack
            .iter()
            .filter_map(|&id| {
                let w = self.windows.get(&id)?;
                (scope == ListScope::All || (self.ordered(w) && w.space.is_some_and(|s| self.visible(s))))
                    .then_some(ListedWindow { id, pid: w.pid, level: w.level, frame: w.frame, alpha: w.alpha })
            })
            .collect())
    }
    fn space_window_ids(&self, space: SpaceId, include_min: bool) -> Result<Vec<WindowId>, ObserveError> {
        if !self.spaces.contains_key(&space) {
            return Err(ObserveError::Gone);
        }
        Ok(self
            .stack
            .iter()
            .copied()
            .filter(|id| self.windows.get(id).is_some_and(|w| w.space == Some(space) && (include_min || !w.minimized)))
            .collect())
    }
    fn focused_window(&self) -> Option<WindowId> {
        self.key
    }
    fn desktop_role_windows(&self, display_uuid: &str) -> Vec<WindowId> {
        self.desktop_windows.get(&DisplayUuid::new(display_uuid)).cloned().unwrap_or_default()
    }
    fn is_window_sticky(&self, w: WindowId) -> bool {
        self.sticky_windows.contains(&w)
    }
}
impl Displays for World {
    fn displays(&self) -> Result<Vec<DisplayInfo>, ObserveError> {
        self.displays_calls.set(self.displays_calls.get() + 1);
        if self.displays_empty {
            return Ok(Vec::new());
        }
        Ok(self
            .displays
            .iter()
            .map(|(uuid, d)| {
                let b = if !d.main {
                    0.0
                } else if self.dock.autohide {
                    4.0
                } else {
                    70.0
                };
                let t = if d.main || self.dock.separate_spaces { 33.0 } else { 0.0 };
                DisplayInfo {
                    uuid: uuid.clone(),
                    id: d.id,
                    frame: d.frame,
                    visible_area: Rect::new(
                        d.frame.min_x(),
                        d.frame.min_y() + t,
                        d.frame.width(),
                        (d.frame.height() - t - b).max(0.0),
                    ),
                    main: d.main,
                    spaces: d
                        .spaces
                        .iter()
                        .filter_map(|s| self.spaces.get(s).map(|(_, kind)| SpaceInfo { id: *s, kind: *kind }))
                        .collect(),
                    current: Some(d.current),
                    name: format!("Display {}", d.id),
                    backing_scale: d.backing_scale,
                }
            })
            .collect())
    }
    fn point_hits_dock(&self, at: Point) -> bool {
        !self.dock.autohide
            && self.dock_pid.is_some()
            && self
                .main_disp()
                .and_then(|m| self.displays.get(&m))
                .is_some_and(|d| d.frame.contains_point(at) && at.y >= d.frame.max_y() - 70.0)
    }
    fn screen_sizes(&self) -> Vec<Size> {
        self.displays.values().map(|d| d.frame.size).collect()
    }
    fn screen_refresh_interval(&self) -> Option<Duration> {
        (!self.displays.is_empty()).then_some(super::DISPLAY_FRAME)
    }
    fn displays_asleep(&self) -> bool {
        self.displays_asleep
    }
}
impl Apps for World {
    fn frontmost(&self) -> Option<Pid> {
        self.front
    }
    fn key_focus_pid(&self) -> Option<Pid> {
        self.key_focus_override
    }
    fn app(&self, pid: Pid) -> Option<AppInfo> {
        self.app_calls.set(self.app_calls.get() + 1);
        self.apps.get(&pid).map(|a| AppInfo {
            pid,
            bundle_id: a.bundle_id.clone(),
            name: Some(a.name.clone()),
            hidden: a.hidden,
            terminated: false,
            launched: Some(a.launched),
        })
    }
    fn dock_pid(&self) -> Option<Pid> {
        self.dock_pid
    }
    fn running_apps(&self, b: &str) -> Vec<Pid> {
        let mut f: Vec<_> = self
            .apps
            .iter()
            .filter(|(_, a)| a.bundle_id.as_deref() == Some(b))
            .map(|(&p, a)| (a.launched, p))
            .collect();
        f.sort();
        f.into_iter().map(|(_, p)| p).collect()
    }
    fn own_pid(&self) -> Pid {
        self.own_pid
    }
}
