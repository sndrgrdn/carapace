mod io;
use crate::effect::{CoverPlacement, Effect, LinkCommand, LogLine, PlaceholderView, Reply};
use crate::event::{CommandId, CommandOrigin, Completion, ConfigLoad, Event, Input, LaunchInfo, SkyEvent, SkyKind};
use crate::model::{DisplayUuid, DockSettings, SpaceKind};
use crate::ports::{BorderHandle, BorderRequest};
use crate::root::Wm;
use crate::theme::AppearanceSample;
use crate::time::{Instant, WallTime};
use crate::timer::Tokens;
use gary_wm_config::{Color, Config, DEFAULT_TOML};
use gary_wm_frames::{FrameWrites, LatestPasses};
use gary_wm_types::{Pid, Point, Rect, Size, SpaceId, WindowId};
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

pub const DISPLAY_FRAME: Duration = Duration::from_nanos(16_666_667);
pub const START_APPEARANCE: AppearanceSample =
    AppearanceSample { dark: false, accent: Color::rgb(0.0, 122.0 / 255.0, 1.0), increase_contrast: false };
const MS1: Duration = Duration::from_millis(1);
const fn sim_pid(raw: i32) -> Pid {
    match Pid::new(raw) {
        Some(p) => p,
        None => Pid::ONE,
    }
}
const OWN_PID: Pid = sim_pid(100);
const DOCK_PID: Pid = sim_pid(101);
const WM_PID: Pid = sim_pid(102);
const CFG_PATH: &str = "/Users/sim/.config/gary/wm.toml";

#[derive(Debug, Clone, PartialEq)]
pub struct WorldConfig {
    pub displays: Vec<Rect>,
    pub dock: DockSettings,
    pub trusted: bool,
}
impl Default for WorldConfig {
    fn default() -> Self {
        Self { displays: vec![Rect::new(0.0, 0.0, 1512.0, 982.0)], dock: DockSettings::default(), trusted: true }
    }
}
#[derive(Debug, Clone, PartialEq)]
pub enum Op {
    ConnectDisplay(Rect),
    DisconnectDisplay(usize),
    LaunchApp(Option<String>),
    QuitApp(usize),
    HideApp(usize, bool),
    ActivateApp(usize),
    OpenWindow(usize, Rect),
    CloseWindow(usize),
    Minimize(usize, bool),
    MoveWindow(usize, Rect),
    SetWindowAlpha(usize, f64),
    Fullscreen(usize, bool),
    Advance(Duration),
    GrantAccessibility,
    GrantScreenCapture,
    WriteConfig(String),
    Inject(Fault),
    SetDark(bool),
    SetAccent(Color),
    SetIncreaseContrast(bool),
    MissionControl(bool),
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AxMode {
    Responsive,
    TimesOut,
    Hangs,
    DiesOnNextCall,
}
#[derive(Debug, Clone, PartialEq)]
pub enum Fault {
    AppAx(usize, AxMode),
    RefusesResize(usize),
    MinimumSize(usize, Size),
    DropNextNotification,
    RestartDock,
    NoWindowServerEvents,
    CoalesceNextAppearance,
}
#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    Event(Event),
}
#[derive(Debug, Clone, PartialEq)]
struct SimDisplay {
    id: u32,
    frame: Rect,
    main: bool,
    spaces: Vec<SpaceId>,
    current: SpaceId,
    backing_scale: f64,
}
#[derive(Debug, Clone, PartialEq)]
struct SimApp {
    bundle_id: Option<String>,
    name: String,
    hidden: bool,
    launched: WallTime,
    regular: bool,
    ax_mode: AxMode,
}
#[derive(Debug, Clone, PartialEq)]
struct SimWindow {
    pid: Pid,
    level: i32,
    frame: Rect,
    min_size: Size,
    refuses_resize: bool,
    space: Option<SpaceId>,
    visible: bool,
    minimized: bool,
    alpha: f64,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SimIds {
    window: u32,
    space: u64,
    pid: i32,
    display: u32,
    border: u64,
    seq: u64,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SimFlags {
    drop_next_notification: bool,
    window_server_events: bool,
    coalesce_next_appearance: bool,
    coalesced_appearance_pending: bool,
    left_button_down: bool,
}
#[derive(Debug, Clone, PartialEq)]
pub struct OutboxEntry {
    pub seq: u64,
    pub due: Instant,
    pub is_timer: bool,
    pub item: Item,
}

#[derive(Debug, Clone, PartialEq)]
pub struct World {
    pub now: Instant,
    pub wall: WallTime,
    pub own_pid: Pid,
    pub boot_session_uuid: Option<String>,
    pub displays_asleep: bool,
    pub displays_empty: bool,
    pub screen_locked: bool,
    pub reduce_motion: bool,
    pub ax_canary: bool,
    pub inaccessible_windows: BTreeSet<WindowId>,
    pub sticky_windows: BTreeSet<WindowId>,
    pub minimize_disabled: BTreeSet<WindowId>,
    pub non_rescuable_modals: BTreeSet<WindowId>,
    pub subrole_overrides: BTreeMap<WindowId, String>,
    pub desktop_windows: BTreeMap<DisplayUuid, Vec<WindowId>>,
    pub fail_next_file_write: bool,
    pub borders: BTreeMap<BorderHandle, (WindowId, Option<f64>)>,
    pub border_requests: Vec<BorderRequest>,
    pub placeholders: PlaceholderView,
    pub covers: Vec<CoverPlacement>,
    pub outbox: Vec<OutboxEntry>,
    pub gate: FrameWrites,
    pub app_calls: Cell<usize>,
    pub displays_calls: Cell<usize>,
    dock: DockSettings,
    trusted: bool,
    screen_capture_authorized: bool,
    dock_pid: Option<Pid>,
    ids: SimIds,
    flags: SimFlags,
    displays: BTreeMap<DisplayUuid, SimDisplay>,
    spaces: BTreeMap<SpaceId, (DisplayUuid, SpaceKind)>,
    apps: BTreeMap<Pid, SimApp>,
    windows: BTreeMap<WindowId, SimWindow>,
    stack: Vec<WindowId>,
    front: Option<Pid>,
    key: Option<WindowId>,
    desktop_focused_pid: Option<Pid>,
    key_focus_override: Option<Pid>,
    files: BTreeMap<String, Vec<u8>>,
    watched: BTreeSet<WindowId>,
    passes: LatestPasses,
    appearance: Option<AppearanceSample>,
    overview_window: Option<WindowId>,
    show_desktop_window: Option<WindowId>,
    cursor: Point,
}
fn nth<T: Clone>(xs: &[T], i: usize) -> Option<T> {
    (!xs.is_empty()).then(|| xs[i % xs.len()].clone())
}
macro_rules! next_id {
    ($s:expr, $f:ident, $T:ident, $fallback:expr) => {{
        let v = $s.ids.$f;
        $s.ids.$f += 1;
        $T::new(v).unwrap_or($fallback)
    }};
}
impl World {
    pub fn new(c: WorldConfig) -> Self {
        let mut w = Self {
            now: Instant::from_nanos(1_000_000_000),
            wall: WallTime::from_micros(1_800_000_000_000_000),
            own_pid: OWN_PID,
            boot_session_uuid: Some("sim-boot-1".into()),
            displays_asleep: false,
            displays_empty: false,
            screen_locked: false,
            reduce_motion: false,
            ax_canary: true,
            inaccessible_windows: BTreeSet::new(),
            sticky_windows: BTreeSet::new(),
            minimize_disabled: BTreeSet::new(),
            non_rescuable_modals: BTreeSet::new(),
            subrole_overrides: BTreeMap::new(),
            desktop_windows: BTreeMap::new(),
            fail_next_file_write: false,
            borders: BTreeMap::new(),
            border_requests: Vec::new(),
            placeholders: PlaceholderView::Hidden,
            covers: Vec::new(),
            outbox: Vec::new(),
            gate: FrameWrites::new(),
            app_calls: Cell::new(0),
            displays_calls: Cell::new(0),
            dock: c.dock,
            trusted: c.trusted,
            screen_capture_authorized: false,
            dock_pid: Some(DOCK_PID),
            ids: SimIds { window: 1000, space: 1, pid: 500, display: 1, border: 1, seq: 0 },
            flags: SimFlags {
                drop_next_notification: false,
                window_server_events: true,
                coalesce_next_appearance: false,
                coalesced_appearance_pending: false,
                left_button_down: false,
            },
            displays: BTreeMap::new(),
            spaces: BTreeMap::new(),
            apps: BTreeMap::new(),
            windows: BTreeMap::new(),
            stack: Vec::new(),
            front: None,
            key: None,
            desktop_focused_pid: None,
            key_focus_override: None,
            files: BTreeMap::new(),
            watched: BTreeSet::new(),
            passes: LatestPasses::default(),
            appearance: None,
            overview_window: None,
            show_desktop_window: None,
            cursor: Point::ZERO,
        };
        for (p, b, n) in [
            (OWN_PID, "com.sndrgrdn.gary-wm", "Gary WM"),
            (DOCK_PID, "com.apple.dock", "Dock"),
            (WM_PID, "com.apple.WindowManager", "WindowManager"),
        ] {
            w.apps.insert(
                p,
                SimApp {
                    bundle_id: Some(b.into()),
                    name: n.into(),
                    hidden: false,
                    launched: w.wall,
                    regular: false,
                    ax_mode: AxMode::Responsive,
                },
            );
        }
        let frames = if c.displays.is_empty() { WorldConfig::default().displays } else { c.displays };
        for (i, f) in frames.into_iter().enumerate() {
            w.add_display(f, i == 0);
        }
        w
    }
    pub fn window_ids_sorted(&self) -> Vec<WindowId> {
        self.windows.keys().copied().collect()
    }
    pub const fn drop_next_armed(&self) -> bool {
        self.flags.drop_next_notification
    }
    pub fn user_apps(&self) -> Vec<Pid> {
        self.apps.iter().filter(|(_, a)| a.regular).map(|(&p, _)| p).collect()
    }
    pub fn appearance(&self) -> AppearanceSample {
        self.appearance.unwrap_or(START_APPEARANCE)
    }
    pub fn advance(&mut self, by: Duration) {
        self.now = self.now.saturating_add(by);
        self.wall = self.wall.saturating_add(by);
    }
    fn push(&mut self, is_timer: bool, due: Instant, item: Item) {
        self.ids.seq += 1;
        self.outbox.push(OutboxEntry { seq: self.ids.seq, due, is_timer, item });
    }
    fn emit(&mut self, delay: Duration, ev: Event) {
        self.push(false, self.now.saturating_add(delay), Item::Event(ev));
    }
    fn done(&mut self, delay: Duration, c: Completion) {
        self.emit(delay, Event::Completed(c));
    }
    fn next_win(&mut self) -> WindowId {
        next_id!(self, window, WindowId, WindowId::MAX)
    }
    fn next_space(&mut self) -> SpaceId {
        next_id!(self, space, SpaceId, SpaceId::MAX)
    }
    fn next_pid(&mut self) -> Pid {
        next_id!(self, pid, Pid, Pid::MAX)
    }
    fn sky(&mut self, kind: SkyKind, window: Option<WindowId>, pid: Option<Pid>, space: Option<SpaceId>) {
        if !(kind.watched() && !window.is_some_and(|w| self.watched.contains(&w)))
            && self.flags.window_server_events
            && !std::mem::take(&mut self.flags.drop_next_notification)
        {
            self.emit(MS1, Event::WindowServer(SkyEvent { kind, window, pid, space }));
        }
    }
    fn ordered(&self, w: &SimWindow) -> bool {
        w.visible && !w.minimized && self.apps.get(&w.pid).is_some_and(|a| !a.hidden)
    }
    fn visible(&self, s: SpaceId) -> bool {
        self.spaces.get(&s).and_then(|(d, _)| self.displays.get(d)).is_some_and(|d| d.current == s)
    }
    fn main_disp(&self) -> Option<DisplayUuid> {
        self.displays.iter().find(|(_, d)| d.main).or_else(|| self.displays.iter().next()).map(|(u, _)| u.clone())
    }
    fn front_win(&self, pid: Pid) -> Option<WindowId> {
        self.stack.iter().copied().find(|id| {
            self.windows
                .get(id)
                .is_some_and(|w| w.pid == pid && self.ordered(w) && w.space.is_some_and(|s| self.visible(s)))
        })
    }
    fn nth_win(&self, i: usize) -> Option<WindowId> {
        let ws: Vec<_> = self
            .windows
            .iter()
            .filter(|(_, w)| self.apps.get(&w.pid).is_some_and(|a| a.regular))
            .map(|(&id, _)| id)
            .collect();
        nth(&ws, i)
    }
    fn nth_disp(&self, i: usize) -> Option<DisplayUuid> {
        nth(&self.displays.keys().cloned().collect::<Vec<_>>(), i)
    }
    pub fn deliver_next(&mut self) -> Option<Input> {
        let idx = self
            .outbox
            .iter()
            .enumerate()
            .filter(|(_, p)| p.due <= self.now)
            .min_by_key(|(_, p)| (p.is_timer, p.due, p.seq))?
            .0;
        let Item::Event(event) = self.outbox.remove(idx).item;
        Some(Input { now: self.now, wall: self.wall, event })
    }
    pub fn apply(&mut self, op: Op) {
        match op {
            Op::ConnectDisplay(f) => {
                self.add_display(f, false);
                self.emit(MS1, Event::ScreenParametersChanged);
            }
            Op::DisconnectDisplay(i) if self.displays.len() >= 2 => {
                let Some(gone) = self.nth_disp(i).and_then(|u| self.displays.remove(&u)) else { return };
                if gone.main
                    && let Some(d) = self.displays.values_mut().next()
                {
                    d.main = true;
                }
                if let Some(m) = self.main_disp() {
                    for &s in &gone.spaces {
                        if let Some((d, _)) = self.spaces.get_mut(&s) {
                            *d = m.clone();
                        }
                    }
                    if let Some(d) = self.displays.get_mut(&m) {
                        d.spaces.extend(&gone.spaces);
                    }
                }
                self.emit(MS1, Event::ScreenParametersChanged);
            }
            Op::LaunchApp(b) => {
                let pid = self.next_pid();
                let name = b.as_deref().and_then(|b| b.rsplit('.').next()).unwrap_or("App").to_owned();
                self.apps.insert(
                    pid,
                    SimApp {
                        bundle_id: b,
                        name,
                        hidden: false,
                        launched: self.wall,
                        regular: true,
                        ax_mode: AxMode::Responsive,
                    },
                );
                self.emit(MS1, Event::AppLaunched(pid));
                self.activate(pid, None);
            }
            Op::QuitApp(i) => {
                let _ = nth(&self.user_apps(), i).map(|p| self.quit(p));
            }
            Op::HideApp(i, h) => {
                let _ = nth(&self.user_apps(), i).map(|p| self.set_hidden(p, h));
            }
            Op::ActivateApp(i) => {
                let _ = nth(&self.user_apps(), i).map(|p| self.activate(p, None));
            }
            Op::OpenWindow(i, frame) => {
                let Some(p) = nth(&self.user_apps(), i) else { return };
                let pt = Point::new(frame.mid_x(), frame.mid_y());
                let space = self
                    .displays
                    .iter()
                    .find(|(_, d)| d.frame.contains_point(pt))
                    .map(|(u, _)| u.clone())
                    .or_else(|| self.main_disp())
                    .and_then(|d| self.displays.get(&d).map(|d| d.current));
                let id = self.next_win();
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
                self.stack.insert(0, id);
                self.sky(SkyKind::WindowCreate, Some(id), Some(p), space);
                self.activate(p, Some(id));
            }
            Op::CloseWindow(i) => {
                let _ = self.nth_win(i).map(|id| self.destroy_window(id));
            }
            Op::Minimize(i, m) => {
                let _ = self.nth_win(i).map(|id| self.set_win_vis(id, true, m));
            }
            Op::MoveWindow(i, f) => {
                let _ = self.nth_win(i).and_then(|id| self.set_frame(id, f));
            }
            Op::SetWindowAlpha(i, alpha) => {
                if let Some(id) = self.nth_win(i) {
                    self.set_window_alpha(id, alpha);
                }
            }
            Op::Fullscreen(i, enter) => {
                let Some(id) = self.nth_win(i) else { return };
                let Some(s) = self.windows.get(&id).and_then(|x| x.space) else { return };
                let Some((disp, kind)) = self.spaces.get(&s).cloned() else { return };
                if enter && kind == SpaceKind::User {
                    if let Some(full) = self.create_space(&disp, SpaceKind::Fullscreen) {
                        self.relocate(id, full);
                        self.switch(&disp, full, false);
                    }
                } else if !enter && kind == SpaceKind::Fullscreen {
                    self.destroy_space(s);
                }
            }
            Op::Advance(by) => self.advance(by),
            Op::GrantAccessibility => self.trusted = true,
            Op::GrantScreenCapture => self.screen_capture_authorized = true,
            Op::WriteConfig(text) => {
                self.files.insert(CFG_PATH.into(), text.into_bytes());
                let loaded = Box::new(self.load_config());
                self.emit(MS1, Event::ConfigChanged(loaded));
            }
            Op::Inject(f) => self.inject(f),
            Op::SetDark(v) => self.set_appearance(|s| s.dark = v),
            Op::SetAccent(v) => self.set_appearance(|s| s.accent = v),
            Op::SetIncreaseContrast(v) => self.set_appearance(|s| s.increase_contrast = v),
            Op::MissionControl(open) => self.set_mission_control(open),
            Op::DisconnectDisplay(_) => {}
        }
    }
    fn inject(&mut self, fault: Fault) {
        match fault {
            Fault::AppAx(i, m) => {
                if let Some(a) = nth(&self.user_apps(), i).and_then(|p| self.apps.get_mut(&p)) {
                    a.ax_mode = m;
                }
            }
            Fault::RefusesResize(i) => {
                if let Some(w) = self.nth_win(i).and_then(|id| self.windows.get_mut(&id)) {
                    w.refuses_resize = true;
                }
            }
            Fault::MinimumSize(i, s) => {
                if let Some(w) = self.nth_win(i).and_then(|id| self.windows.get_mut(&id)) {
                    w.min_size = s;
                }
            }
            Fault::DropNextNotification => self.flags.drop_next_notification = true,
            Fault::RestartDock => {
                let new = self.next_pid();
                let app = self.dock_pid.take().and_then(|o| self.apps.remove(&o)).unwrap_or_else(|| SimApp {
                    bundle_id: Some("com.apple.dock".into()),
                    name: "Dock".into(),
                    hidden: false,
                    launched: self.wall,
                    regular: false,
                    ax_mode: AxMode::Responsive,
                });
                self.apps.insert(new, app);
                self.dock_pid = Some(new);
            }
            Fault::NoWindowServerEvents => self.flags.window_server_events = false,
            Fault::CoalesceNextAppearance => self.flags.coalesce_next_appearance = true,
        }
    }
    fn set_appearance(&mut self, f: impl FnOnce(&mut AppearanceSample)) {
        let mut after = self.appearance();
        f(&mut after);
        if after != self.appearance() {
            self.appearance = Some(after);
            if std::mem::take(&mut self.flags.coalesced_appearance_pending)
                || !std::mem::take(&mut self.flags.coalesce_next_appearance)
            {
                self.emit(MS1, Event::Appearance(after));
            } else {
                self.flags.coalesced_appearance_pending = true;
            }
        }
    }
    fn add_display(&mut self, frame: Rect, main: bool) {
        let id = self.ids.display;
        self.ids.display += 1;
        let uuid = DisplayUuid::new(format!("display-{id:04}"));
        let space = self.next_space();
        self.spaces.insert(space, (uuid.clone(), SpaceKind::User));
        self.displays
            .insert(uuid, SimDisplay { id, frame, main, spaces: vec![space], current: space, backing_scale: 2.0 });
    }
    fn create_space(&mut self, display: &DisplayUuid, kind: SpaceKind) -> Option<SpaceId> {
        if !self.displays.contains_key(display) {
            return None;
        }
        let id = self.next_space();
        self.spaces.insert(id, (display.clone(), kind));
        if let Some(d) = self.displays.get_mut(display) {
            d.spaces.push(id);
        }
        self.sky(SkyKind::SpaceCreated, None, None, Some(id));
        Some(id)
    }
    fn destroy_space(&mut self, id: SpaceId) {
        let Some((disp, _)) = self.spaces.get(&id).cloned() else { return };
        let Some(d) = self.displays.get(&disp).cloned() else { return };
        let Some(refuge) = d
            .spaces
            .iter()
            .copied()
            .find(|&s| s != id && self.spaces.get(&s).is_some_and(|(_, k)| *k == SpaceKind::User))
        else {
            return;
        };
        if d.current == id {
            self.switch(&disp, refuge, false);
        }
        for w in self.windows.iter().filter(|(_, w)| w.space == Some(id)).map(|(&w, _)| w).collect::<Vec<_>>() {
            self.relocate(w, refuge);
        }
        self.spaces.remove(&id);
        if let Some(d) = self.displays.get_mut(&disp) {
            d.spaces.retain(|&s| s != id);
        }
        self.sky(SkyKind::SpaceDestroyed, None, None, Some(id));
    }
    fn switch(&mut self, display: &DisplayUuid, target: SpaceId, focus: bool) {
        let Some(d) = self.displays.get_mut(display).filter(|d| d.current != target) else { return };
        d.current = target;
        self.sky(SkyKind::SpaceChange, None, None, None);
        self.emit(MS1, Event::ActiveSpaceChanged);
        if !focus {
            return;
        }
        let on = |w: &SimWindow| w.space == Some(target) && self.ordered(w);
        if !self.front.is_some_and(|p| self.windows.values().any(|w| w.pid == p && on(w)))
            && let Some((w, p)) = self.stack.iter().copied().find_map(|id| {
                self.windows
                    .get(&id)
                    .filter(|w| on(w) && self.apps.get(&w.pid).is_some_and(|a| a.regular))
                    .map(|w| (id, w.pid))
            })
        {
            self.activate(p, Some(w));
        }
    }
    fn quit(&mut self, pid: Pid) {
        for id in self.windows.iter().filter(|(_, w)| w.pid == pid).map(|(&id, _)| id).collect::<Vec<_>>() {
            self.destroy_window(id);
        }
        self.apps.remove(&pid);
        if self.front == Some(pid) {
            (self.front, self.key) = (None, None);
        }
        self.emit(MS1, Event::AppTerminated(pid));
    }
    fn set_hidden(&mut self, pid: Pid, hidden: bool) {
        let Some(a) = self.apps.get_mut(&pid).filter(|a| a.hidden != hidden) else { return };
        a.hidden = hidden;
        let kind = if hidden { SkyKind::WindowHide } else { SkyKind::WindowUnhide };
        for id in self
            .windows
            .iter()
            .filter(|(_, w)| w.pid == pid && w.visible && !w.minimized)
            .map(|(&id, _)| id)
            .collect::<Vec<_>>()
        {
            self.sky(kind, Some(id), Some(pid), None);
        }
        if hidden && self.front == Some(pid) {
            (self.front, self.key) = (None, None);
        }
        self.emit(MS1, if hidden { Event::AppHidden(pid) } else { Event::AppUnhidden(pid) });
    }
    fn activate(&mut self, pid: Pid, window: Option<WindowId>) {
        if !self.apps.contains_key(&pid) {
            return;
        }
        self.set_hidden(pid, false);
        let target = window.or_else(|| self.front_win(pid)).or_else(|| {
            self.stack.iter().copied().find(|id| self.windows.get(id).is_some_and(|w| w.pid == pid && self.ordered(w)))
        });
        if let Some(id) = target {
            if let Some(s) = self.windows.get(&id).and_then(|w| w.space)
                && self.dock.auto_swoosh
                && !self.visible(s)
                && let Some((d, _)) = self.spaces.get(&s).cloned()
            {
                self.switch(&d, s, false);
            }
            self.raise(id);
        }
        self.key = target;
        if self.front != Some(pid) {
            self.front = Some(pid);
            self.sky(SkyKind::FrontApp, None, Some(pid), None);
            self.emit(MS1, Event::AppActivated(pid));
        }
    }
    fn destroy_window(&mut self, id: WindowId) {
        let Some(w) = self.windows.remove(&id) else { return };
        self.stack.retain(|&s| s != id);
        self.sky(SkyKind::WindowClose, Some(id), None, None);
        self.sky(SkyKind::WindowDestroy, Some(id), None, w.space);
        self.watched.remove(&id);
        if self.key == Some(id) {
            self.key = self.front.and_then(|p| self.front_win(p));
        }
    }
    fn set_win_vis(&mut self, id: WindowId, min: bool, val: bool) {
        let Some(w) = self.windows.get_mut(&id) else { return };
        let slot = if min { &mut w.minimized } else { &mut w.visible };
        if *slot != val {
            *slot = val;
            let (pid, hidden) = (w.pid, if min { val } else { !val });
            self.sky(if hidden { SkyKind::WindowHide } else { SkyKind::WindowUnhide }, Some(id), Some(pid), None);
            if hidden && self.key == Some(id) {
                self.key = self.front.and_then(|p| self.front_win(p));
            }
        }
    }
    fn raise(&mut self, window: WindowId) {
        if self.stack.first() != Some(&window) {
            self.stack.retain(|&w| w != window);
            self.stack.insert(0, window);
            let pid = self.windows.get(&window).map(|w| w.pid);
            self.sky(SkyKind::WindowReorder, Some(window), pid, None);
        }
    }
    fn set_frame(&mut self, id: WindowId, frame: Rect) -> Option<Rect> {
        let w = self.windows.get_mut(&id)?;
        let sz =
            if w.refuses_resize { w.frame.size } else { Size::new(frame.width(), frame.height()).grown_to(w.min_size) };
        let landed = Rect::new(frame.min_x(), frame.min_y(), sz.width, sz.height);
        let (old, pid) = (std::mem::replace(&mut w.frame, landed), w.pid);
        if old.origin != landed.origin {
            self.sky(SkyKind::WindowMove, Some(id), None, None);
        }
        if old.size != landed.size {
            self.sky(SkyKind::WindowResize, Some(id), Some(pid), None);
        }
        Some(landed)
    }
    fn relocate(&mut self, id: WindowId, to: SpaceId) {
        let Some(w) = self.windows.get_mut(&id) else { return };
        let (old, pid) = (w.space, w.pid);
        if old != Some(to) {
            w.space = Some(to);
            if let Some(old) = old {
                self.sky(SkyKind::WindowDestroy, Some(id), Some(pid), Some(old));
            }
            self.sky(SkyKind::WindowCreate, Some(id), Some(pid), Some(to));
        }
    }
    pub fn load_config(&mut self) -> ConfigLoad {
        let text = self.files.entry(CFG_PATH.into()).or_insert_with(|| DEFAULT_TOML.as_bytes().to_vec());
        Config::parse(&String::from_utf8_lossy(text))
    }
    pub fn launch_info(&mut self) -> LaunchInfo {
        LaunchInfo {
            config_path: CFG_PATH.into(),
            socket_path: "/tmp/sim/gary-wm.sock".into(),
            config: self.load_config(),
            support_directory: "/Users/sim/Library/Application Support/gary-wm".into(),
            journal_path: "/Users/sim/Library/Application Support/gary-wm/journal.json".into(),
            window_server_events: self.flags.window_server_events,
            appearance: self.appearance(),
        }
    }
}
#[derive(Debug)]
pub struct Driver {
    pub world: World,
    pub wm: Wm,
    pub effects: Vec<Effect>,
    pub replies: BTreeMap<CommandId, Vec<Reply>>,
    pub logs: Vec<LogLine>,
    pub exits: usize,
    commands: Tokens,
    link: io::SimLink,
}
impl Driver {
    pub fn new(config: WorldConfig) -> Self {
        Self {
            world: World::new(config),
            wm: Wm::new(),
            effects: Vec::new(),
            replies: BTreeMap::new(),
            logs: Vec::new(),
            exits: 0,
            commands: Tokens::new(),
            link: io::SimLink::Stopped,
        }
    }
    pub fn input(&mut self, event: Event) -> Vec<Effect> {
        self.step(Input { now: self.world.now, wall: self.world.wall, event })
    }
    pub fn step(&mut self, input: Input) -> Vec<Effect> {
        let effects = self.wm.step(input, &self.world);
        for effect in &effects {
            self.world.perform(effect);
            match effect {
                Effect::Reply { id, reply } => self.replies.entry(*id).or_default().push(reply.clone()),
                Effect::Log(line) => self.logs.push(line.clone()),
                Effect::Exit => self.exits += 1,
                Effect::DisplayLink(LinkCommand::Start) => self.link.start(),
                Effect::DisplayLink(LinkCommand::Stop | LinkCommand::Drop) => self.link = io::SimLink::Stopped,
                _ => {}
            }
        }
        self.effects.extend(effects.iter().cloned());
        effects
    }
    pub fn launch(&mut self) -> Vec<Effect> {
        let info = self.world.launch_info();
        self.input(Event::Launched(Box::new(info)))
    }
    pub fn command(&mut self, line: &str) -> CommandId {
        self.command_from(CommandOrigin::Socket, line)
    }
    pub fn command_from(&mut self, origin: CommandOrigin, line: &str) -> CommandId {
        let id = CommandId(self.commands.issue());
        self.input(Event::Command { id, origin, line: line.into() });
        id
    }
    pub fn deliver(&mut self) -> bool {
        let (now, next) = (self.world.now, self.world.outbox.iter().map(|p| p.due).min());
        if let Some(frame) = self.link.next_frame(now, next) {
            self.world.advance(frame.saturating_since(now));
            self.input(Event::DisplayFrame { timestamp: frame, duration: DISPLAY_FRAME });
            return true;
        }
        let Some(due) = next else { return false };
        if due > now {
            self.world.advance(due.saturating_since(now));
        }
        match self.world.deliver_next() {
            Some(input) => {
                self.step(input);
                true
            }
            None => !self.world.outbox.is_empty(),
        }
    }
    pub fn run(&mut self, limit: usize) -> usize {
        (0..limit).take_while(|_| self.deliver()).count()
    }
    pub fn reply(&self, id: CommandId) -> Option<&Reply> {
        match self.replies.get(&id).map(Vec::as_slice) {
            Some([r]) => Some(r),
            _ => None,
        }
    }
}
