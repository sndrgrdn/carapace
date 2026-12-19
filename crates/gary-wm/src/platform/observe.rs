use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use gary_wm_core::model::{
    AppInfo, DisplayInfo, DisplayUuid, DockSettings, InputCounters, ListedWindow, SpaceInfo,
    SpaceKind, WindowInfo,
};
use gary_wm_core::ports::{
    Apps, AxAnswer, AxQuery, Clock, Displays, ListScope, ObserveError, Pointer, Settings,
    WindowServer,
};
use gary_wm_core::time::{Instant, WallTime};
use gary_wm_frames::Time;
use gary_wm_macos::MainThread;
use gary_wm_macos::appkit::power as mac_power;
use gary_wm_macos::appkit::workspace;
use gary_wm_macos::ax::{
    self as mac_ax, Attribute, AxElement, AxError as SysAxError, MessagingTimeout,
};
use gary_wm_macos::event_tap::EventKind;
use gary_wm_macos::events::{MouseButton, input};
use gary_wm_macos::spi::{self as mac_spi, Connection, SpaceType};
use gary_wm_macos::{cursor, display as cg_display, process, window_list};
use gary_wm_types::{Pid, Point, Rect, Size, SpaceId, WindowId};

use super::executors::ax_frames::{
    ElementCache, SharedResponsiveness, current_frame_time, record_ax_outcome, window_answer,
};
use super::{lock, mono_now, stamp, uptime, wall, write_stderr};

pub const NSSCREEN_LAG_RETRY_DELAY: Duration = Duration::from_millis(20);

pub fn resolve_screens_with_retry<S>(
    expected_ids: &[u32],
    mut fetch_screens: impl FnMut() -> Vec<S>,
    display_id_of: impl Fn(&S) -> Option<u32>,
    mut sleep: impl FnMut(Duration),
) -> (Vec<S>, Vec<u32>) {
    let screens = fetch_screens();
    let missing = |list: &[S]| -> Vec<u32> {
        expected_ids
            .iter()
            .copied()
            .filter(|id| !list.iter().any(|s| display_id_of(s) == Some(*id)))
            .collect()
    };
    if missing(&screens).is_empty() {
        return (screens, Vec::new());
    }
    sleep(NSSCREEN_LAG_RETRY_DELAY);
    let retried = fetch_screens();
    let still_missing = missing(&retried);
    (retried, still_missing)
}

const DOCK: &str = "com.apple.dock";
const REFOCUS_KINDS: [EventKind; 8] = [
    EventKind::KeyDown,
    EventKind::LeftMouseDown,
    EventKind::LeftMouseUp,
    EventKind::RightMouseDown,
    EventKind::RightMouseUp,
    EventKind::OtherMouseDown,
    EventKind::OtherMouseUp,
    EventKind::LeftMouseDragged,
];

pub struct MacObserve {
    mtm: MainThread,
    conn: Connection,
    own_pid: Pid,
    boot_session_uuid: Option<String>,
    dock_pid: Cell<Option<Pid>>,
    multi_space: Cell<Option<bool>>,
    single_space: Cell<Option<SpaceId>>,
    radii: RefCell<BTreeMap<(WindowId, Pid), i32>>,
    cache: Arc<ElementCache>,
    responsiveness: SharedResponsiveness,
}

impl MacObserve {
    pub fn new(
        mtm: MainThread,
        cache: Arc<ElementCache>,
        responsiveness: SharedResponsiveness,
    ) -> Option<Self> {
        Some(Self {
            mtm,
            conn: Connection::query(),
            own_pid: process::own_pid()?,
            boot_session_uuid: process::boot_session_uuid(),
            dock_pid: Cell::new(None),
            multi_space: Cell::new(None),
            single_space: Cell::new(None),
            radii: RefCell::default(),
            cache,
            responsiveness,
        })
    }

    fn timed_ax<T>(
        &self,
        pid: Pid,
        call: impl FnOnce() -> Result<T, SysAxError>,
    ) -> (Result<T, SysAxError>, Duration) {
        let t0 = mono_now();
        let res = call();
        let elapsed = t0.elapsed();
        let _ = record_ax_outcome(
            &mut lock(&self.responsiveness),
            pid,
            current_frame_time(),
            elapsed,
            res.as_ref().err().copied(),
        );
        (res, elapsed)
    }

    fn to_window_info(&self, sys: mac_spi::WindowInfo, pid: Pid) -> WindowInfo {
        let r = if let Some(&cached) = self.radii.borrow().get(&(sys.id, pid)) {
            cached
        } else if sys.is_document {
            let val = self.conn.window_corner_radius(sys.id).unwrap_or(0);
            if val != 0 || (sys.is_ordered_in && !sys.frame.is_empty()) {
                self.radii.borrow_mut().insert((sys.id, pid), val);
            }
            val
        } else {
            0
        };
        let (space, sticky) = if let Some(single) = self.single_space.get() {
            (Some(single), mac_spi::is_sticky_window(sys.tags, 0))
        } else if self.multi_space.get() == Some(false) {
            (
                self.conn.window_space(sys.id),
                mac_spi::is_sticky_window(sys.tags, 0),
            )
        } else {
            let spaces = self.conn.window_spaces(sys.id);
            (
                spaces.first().copied(),
                mac_spi::is_sticky_window(sys.tags, spaces.len()),
            )
        };
        WindowInfo {
            id: sys.id,
            pid,
            level: sys.level,
            frame: sys.frame,
            space,
            ordered_in: sys.is_ordered_in,
            document: sys.is_document,
            visible: sys.is_visible,
            minimized: sys.is_minimized,
            sticky,
            parent: sys.parent,
            corner_radius: f64::from(r),
        }
    }
}

impl Clock for MacObserve {
    fn now(&self) -> Instant {
        uptime()
    }
    fn wall(&self) -> WallTime {
        wall()
    }
}

impl WindowServer for MacObserve {
    fn window_ids(&self) -> Result<Vec<WindowId>, ObserveError> {
        let ids = self.conn.all_window_ids();
        let live: BTreeSet<WindowId> = ids.iter().copied().collect();
        self.radii.borrow_mut().retain(|(w, _), _| live.contains(w));
        Ok(ids)
    }

    fn window(&self, id: WindowId) -> Result<Option<WindowInfo>, ObserveError> {
        let Some((sys, pid)) = self
            .conn
            .window_info(id)
            .and_then(|s| s.pid.map(|p| (s, p)))
        else {
            return Ok(None);
        };
        Ok(Some(self.to_window_info(sys, pid)))
    }

    fn windows_batch(
        &self,
        ids: &[WindowId],
    ) -> Result<BTreeMap<WindowId, WindowInfo>, ObserveError> {
        let mut out = BTreeMap::new();
        for sys in self.conn.window_infos(ids) {
            if let Some(pid) = sys.pid {
                out.insert(sys.id, self.to_window_info(sys, pid));
            }
        }
        Ok(out)
    }

    fn window_frame(&self, id: WindowId) -> Result<Option<Rect>, ObserveError> {
        Ok(self.conn.window_frame(id))
    }

    fn window_alpha(&self, id: WindowId) -> Option<f64> {
        self.conn.window_alpha(id)
    }

    fn window_list(&self, scope: ListScope) -> Result<Vec<ListedWindow>, ObserveError> {
        use window_list::ListOptions as O;
        let opts = match scope {
            ListScope::OnScreen => O::ON_SCREEN_ONLY.union(O::EXCLUDE_DESKTOP_ELEMENTS),
            ListScope::All => O::ALL,
        };
        let out = window_list::windows_slim(opts, None)
            .into_iter()
            .filter_map(|e| {
                Some(ListedWindow {
                    id: e.id?,
                    pid: e.pid?,
                    level: i32::try_from(e.layer?).ok()?,
                    frame: e.bounds.unwrap_or(Rect::NULL),
                    alpha: e.alpha.unwrap_or(0.0),
                })
            })
            .collect();
        Ok(out)
    }

    fn space_window_ids(&self, space: SpaceId, min: bool) -> Result<Vec<WindowId>, ObserveError> {
        Ok(self.conn.space_window_ids(space, min))
    }
    fn focused_window(&self) -> Option<WindowId> {
        if let Some(space) = self.single_space.get() {
            return self.conn.focused_window_single_space(space);
        }
        self.conn.focused_window()
    }
    fn desktop_role_windows(&self, display_uuid: &str) -> Vec<WindowId> {
        self.conn.desktop_role_windows(display_uuid)
    }
    fn is_window_sticky(&self, w: WindowId) -> bool {
        if self.multi_space.get() == Some(false) {
            let tags = self.conn.window_tags(w).unwrap_or(0);
            return mac_spi::is_sticky_window(tags, 0);
        }
        self.conn.is_window_sticky(w)
    }
}

impl Displays for MacObserve {
    fn screen_sizes(&self) -> Vec<Size> {
        workspace::screens(self.mtm)
            .into_iter()
            .map(|s| s.frame.size)
            .collect()
    }
    fn screen_refresh_interval(&self) -> Option<Duration> {
        workspace::screen_refresh_interval(self.mtm)
    }

    fn displays(&self) -> Result<Vec<DisplayInfo>, ObserveError> {
        let listed = self.conn.displays();
        if listed.is_empty() {
            return Err(ObserveError::Unavailable);
        }
        let total_spaces: usize = listed.iter().map(|d| d.spaces.len()).sum();
        self.multi_space.set(Some(total_spaces > 1));
        self.single_space.set(
            (total_spaces == 1)
                .then(|| {
                    listed
                        .first()
                        .and_then(|d| d.spaces.first())
                        .and_then(|s| s.id)
                })
                .flatten(),
        );
        let online: Vec<_> = listed
            .into_iter()
            .filter_map(|e| {
                let id = e.display_id.filter(|&i| cg_display::is_online(i))?;
                Some((id, e))
            })
            .collect();
        let expected_ids: Vec<u32> = online.iter().map(|(id, _)| id.get()).collect();
        let (all, still_missing) = resolve_screens_with_retry(
            &expected_ids,
            || workspace::screens(self.mtm),
            |s| s.display_number,
            |d| {
                #[expect(
                    clippy::disallowed_methods,
                    reason = "bounded 20ms NSScreen hotplug lag retry"
                )]
                std::thread::sleep(d);
            },
        );
        if !still_missing.is_empty() {
            write_stderr(&format!(
                "{} displays: NSScreen lagged behind SkyLight for display(s) {:?}; using full bounds\n",
                stamp(),
                still_missing
            ));
        }
        let fallback_scale = all.first().map_or(2.0, |s| s.backing_scale);
        let pframe = all.first().map(|s| s.frame);
        let by_num: BTreeMap<u32, (Rect, String, f64)> = all
            .into_iter()
            .filter_map(|s| {
                Some((
                    s.display_number?,
                    (s.visible_frame, s.name, s.backing_scale),
                ))
            })
            .collect();
        let out = online
            .into_iter()
            .map(|(id, e)| {
                let bounds = cg_display::bounds(id);
                let scr = by_num.get(&id.get());
                let visible_area = match (scr, pframe) {
                    (Some((v, _, _)), Some(p)) => {
                        Rect::new(v.min_x(), p.max_y() - v.max_y(), v.width(), v.height())
                    }
                    _ => bounds,
                };
                let spaces = e
                    .spaces
                    .into_iter()
                    .filter_map(|s| {
                        let kind = match s.space_type {
                            SpaceType::User => SpaceKind::User,
                            SpaceType::Fullscreen => SpaceKind::Fullscreen,
                            _ => SpaceKind::System,
                        };
                        Some(SpaceInfo { id: s.id?, kind })
                    })
                    .collect();
                DisplayInfo {
                    uuid: DisplayUuid::new(e.uuid),
                    id: id.get(),
                    frame: bounds,
                    visible_area,
                    main: cg_display::is_main(id),
                    spaces,
                    current: e.current_space,
                    name: scr.map_or_else(String::new, |s| s.1.clone()),
                    backing_scale: scr.map_or(fallback_scale, |s| s.2),
                }
            })
            .collect();
        Ok(out)
    }

    fn point_hits_dock(&self, at: Point) -> bool {
        self.dock_pid()
            .is_some_and(|dock| self.conn.point_hits_dock(at, dock))
    }
    fn displays_asleep(&self) -> bool {
        mac_power::displays_asleep()
    }
}

impl Pointer for MacObserve {
    fn cursor(&self) -> Point {
        cursor::location().unwrap_or(Point::ZERO)
    }
    fn left_button_down(&self) -> bool {
        input::button_down(MouseButton::Left)
    }
    fn input_counters(&self) -> InputCounters {
        let drag = input::seconds_since_last(EventKind::LeftMouseDragged);
        let click = input::seconds_since_last(EventKind::LeftMouseDown);
        let key = input::seconds_since_last(EventKind::KeyDown);
        InputCounters {
            counts: REFOCUS_KINDS.map(input::counter),
            dragged: drag < click.min(key),
        }
    }
}

impl Apps for MacObserve {
    fn frontmost(&self) -> Option<Pid> {
        workspace::frontmost_pid()
    }
    fn key_focus_pid(&self) -> Option<Pid> {
        mac_spi::key_focus_pid()
    }
    fn app(&self, pid: Pid) -> Option<AppInfo> {
        let info = workspace::running_app(pid)?;
        Some(AppInfo {
            pid: info.pid,
            bundle_id: info.bundle_id,
            name: info.name,
            hidden: info.hidden,
            terminated: info.terminated,
            launched: info.launch_epoch_micros.map(WallTime::from_micros),
        })
    }
    fn dock_pid(&self) -> Option<Pid> {
        let cur = self.dock_pid.get().filter(|&p| process::is_alive(p));
        let pid = cur.or_else(|| self.running_apps(DOCK).first().copied());
        self.dock_pid.set(pid);
        pid
    }
    fn running_apps(&self, id: &str) -> Vec<Pid> {
        workspace::running_apps_by_bundle_id(id)
    }
    fn own_pid(&self) -> Pid {
        self.own_pid
    }
    fn is_process_alive(&self, pid: Pid) -> bool {
        process::is_alive(pid)
    }
}

impl Settings for MacObserve {
    fn dock(&self) -> DockSettings {
        let p = |k: &str| process::app_bool_preference(k, DOCK);
        DockSettings {
            autohide: p("autohide").unwrap_or(false),
            auto_swoosh: p("workspaces-auto-swoosh").unwrap_or(true),
            separate_spaces: workspace::screens_have_separate_spaces(self.mtm),
        }
    }
    fn reduce_motion(&self) -> bool {
        workspace::reduce_motion()
    }
    fn boot_session_uuid(&self) -> Option<String> {
        self.boot_session_uuid.clone()
    }
    fn is_screen_locked(&self) -> bool {
        mac_power::is_screen_locked()
    }
    fn screen_capture_authorized(&self) -> bool {
        gary_wm_macos::capture::screen_capture_authorized()
    }
}

#[must_use]
pub fn is_rescuable_modal_subrole(subrole: Option<&str>) -> bool {
    matches!(
        subrole,
        Some("AXStandardWindow" | "AXDialog" | "AXSystemDialog" | "AXSheet")
    )
}

pub const fn canary_error_ok(err: SysAxError) -> bool {
    matches!(
        err,
        SysAxError::NoValue | SysAxError::AttributeUnsupported | SysAxError::NotImplemented
    )
}

/// Runs a main-thread Accessibility query only when `pid` is neither `own_pid` nor currently in
/// hang backoff under `responsiveness`.
pub fn ax_query_if_responsive<T>(
    pid: Pid,
    own_pid: Pid,
    responsiveness: &SharedResponsiveness,
    now: Time,
    fallback: T,
    body: impl FnOnce() -> T,
) -> T {
    if pid == own_pid || lock(responsiveness).should_skip(pid, now) {
        return fallback;
    }
    body()
}

impl AxQuery for MacObserve {
    fn trusted(&self) -> bool {
        mac_ax::is_process_trusted()
    }
    fn keyboard_window(&self, pid: Pid) -> AxAnswer<Option<WindowId>> {
        window_answer(pid, Attribute::FocusedWindow, &self.responsiveness)
    }
    fn main_window(&self, pid: Pid) -> AxAnswer<Option<WindowId>> {
        window_answer(pid, Attribute::MainWindow, &self.responsiveness)
    }
    fn is_desktop_focused(&self, pid: Pid) -> bool {
        mac_spi::is_desktop_focused(pid)
    }
    fn ax_canary(&self) -> bool {
        if !mac_ax::is_process_trusted() {
            return false;
        }
        let Some(pid) = workspace::frontmost_pid().filter(|&p| p != self.own_pid) else {
            return true;
        };
        let app = AxElement::application(pid);
        let timeout = MessagingTimeout::from_secs(0.08).unwrap_or(MessagingTimeout::QUICK);
        let _ok = app.set_messaging_timeout(timeout);
        match app.attribute(Attribute::FocusedWindow) {
            Ok(_) => true,
            Err(err) => canary_error_ok(err),
        }
    }
    fn is_minimize_disabled(&self, pid: Pid, w: WindowId) -> bool {
        ax_query_if_responsive(
            pid,
            self.own_pid,
            &self.responsiveness,
            current_frame_time(),
            false,
            || {
                self.cache
                    .with_element_timeout(pid, w, MessagingTimeout::QUICK, |el| {
                        let (btn_res, elapsed) =
                            self.timed_ax(pid, || el.element(Attribute::MinimizeButton));
                        let button = match btn_res {
                            Ok(Some(b)) => b,
                            Ok(None) => return (false, None),
                            Err(e) => return (false, Some((e, elapsed))),
                        };
                        let _ok = button.set_messaging_timeout(MessagingTimeout::QUICK);
                        let (enabled_res, _) =
                            self.timed_ax(pid, || button.bool(Attribute::Enabled));
                        (matches!(enabled_res, Ok(Some(false))), None)
                    })
                    .ok()
                    .flatten()
                    .unwrap_or(false)
            },
        )
    }
    fn is_rescuable_modal(&self, pid: Pid, w: WindowId) -> bool {
        ax_query_if_responsive(
            pid,
            self.own_pid,
            &self.responsiveness,
            current_frame_time(),
            false,
            || {
                self.cache
                    .with_element_timeout(pid, w, MessagingTimeout::QUICK, |el| {
                        let (pos_res, elapsed) =
                            self.timed_ax(pid, || el.is_attribute_settable(Attribute::Position));
                        match pos_res {
                            Ok(true) => {}
                            Ok(false) => return (false, None),
                            Err(e) => return (false, Some((e, elapsed))),
                        }
                        let (subrole_res, elapsed1) =
                            self.timed_ax(pid, || el.string(Attribute::Subrole));
                        match subrole_res {
                            Ok(subrole) => (is_rescuable_modal_subrole(subrole.as_deref()), None),
                            Err(e) => (false, Some((e, elapsed1))),
                        }
                    })
                    .ok()
                    .flatten()
                    .unwrap_or(false)
            },
        )
    }
}
