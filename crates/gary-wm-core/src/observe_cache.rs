use crate::model::{AppInfo, DisplayInfo, DockSettings, InputCounters, ListedWindow, WindowInfo};
use crate::ports::{
    Apps, AxAnswer, AxQuery, Clock, Displays, ListScope, Observe, ObserveError, Pointer, Settings, WindowServer,
};
use crate::time::{Instant, WallTime};
use gary_wm_types::{Pid, Point, Rect, Size, SpaceId, WindowId};
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::BTreeMap;
use std::time::Duration;

type SpaceWindowsCache = RefCell<BTreeMap<(SpaceId, bool), Result<Vec<WindowId>, ObserveError>>>;
type FrameEntry = (WindowId, Result<Option<Rect>, ObserveError>);

#[derive(Default)]
struct ObserveSlots {
    window_ids: OnceCell<Result<Vec<WindowId>, ObserveError>>,
    windows: RefCell<BTreeMap<WindowId, Result<Option<WindowInfo>, ObserveError>>>,
    window_frames: RefCell<BTreeMap<WindowId, Result<Option<Rect>, ObserveError>>>,
    window_alphas: RefCell<BTreeMap<WindowId, Option<f64>>>,
    window_list_on_screen: OnceCell<Result<Vec<ListedWindow>, ObserveError>>,
    window_list_all: OnceCell<Result<Vec<ListedWindow>, ObserveError>>,
    space_window_ids: SpaceWindowsCache,
    desktop_role_windows: RefCell<BTreeMap<String, Vec<WindowId>>>,
    sticky_windows: RefCell<BTreeMap<WindowId, bool>>,
    displays: OnceCell<Result<Vec<DisplayInfo>, ObserveError>>,
    screen_sizes: OnceCell<Vec<Size>>,
    screen_refresh_interval: OnceCell<Option<Duration>>,
    displays_asleep: OnceCell<bool>,
    cursor: OnceCell<Point>,
    input_counters: OnceCell<InputCounters>,
    frontmost: OnceCell<Option<Pid>>,
    key_focus_pid: OnceCell<Option<Pid>>,
    apps: RefCell<BTreeMap<Pid, Option<AppInfo>>>,
    dock_pid: OnceCell<Option<Pid>>,
    running_apps: RefCell<BTreeMap<String, Vec<Pid>>>,
    own_pid: OnceCell<Pid>,
    process_alive: RefCell<BTreeMap<Pid, bool>>,
    dock: OnceCell<DockSettings>,
    reduce_motion: OnceCell<bool>,
    boot_session_uuid: OnceCell<Option<String>>,
    is_screen_locked: OnceCell<bool>,
    screen_capture_authorized: OnceCell<bool>,
    trusted: OnceCell<bool>,
    keyboard_windows: RefCell<BTreeMap<Pid, AxAnswer<Option<WindowId>>>>,
    main_windows: RefCell<BTreeMap<Pid, AxAnswer<Option<WindowId>>>>,
    desktop_focused: RefCell<BTreeMap<Pid, bool>>,
    ax_canary: OnceCell<bool>,
    minimize_disabled: RefCell<BTreeMap<(Pid, WindowId), bool>>,
    rescuable_modals: RefCell<BTreeMap<(Pid, WindowId), bool>>,
}

/// Ephemeral per-step memoizing wrapper over `&dyn Observe`.
///
/// `Wm::step` is pure and synchronous; OS side effects run only after `step()`
/// returns. Caching each `Observe` query for the duration of one step avoids
/// duplicate IPC calls and eliminates intra-step observation drift while keeping
/// zero-IPC steps (such as 120 Hz `DisplayFrame` ticks) free of cache setup cost.
pub(crate) struct CachedObserve<'a> {
    inner: &'a dyn Observe,
    first_alpha: Cell<Option<(WindowId, Option<f64>)>>,
    first_frame: Cell<Option<FrameEntry>>,
    focused_window: Cell<Option<Option<WindowId>>>,
    left_button_down: Cell<Option<bool>>,
    slots: OnceCell<Box<ObserveSlots>>,
}

impl<'a> CachedObserve<'a> {
    pub(crate) const fn new(inner: &'a dyn Observe) -> Self {
        Self {
            inner,
            first_alpha: Cell::new(None),
            first_frame: Cell::new(None),
            focused_window: Cell::new(None),
            left_button_down: Cell::new(None),
            slots: OnceCell::new(),
        }
    }
    fn slots(&self) -> &ObserveSlots {
        self.slots.get_or_init(|| Box::new(ObserveSlots::default()))
    }
}

fn cached_map<K: Ord, V: Clone>(map: &RefCell<BTreeMap<K, V>>, key: K, fetch: impl FnOnce() -> V) -> V {
    if let Some(hit) = map.borrow().get(&key) {
        return hit.clone();
    }
    let val = fetch();
    map.borrow_mut().insert(key, val.clone());
    val
}

fn cached_str_map<V: Clone>(map: &RefCell<BTreeMap<String, V>>, key: &str, fetch: impl FnOnce() -> V) -> V {
    if let Some(hit) = map.borrow().get(key) {
        return hit.clone();
    }
    let val = fetch();
    map.borrow_mut().insert(key.to_owned(), val.clone());
    val
}

impl Clock for CachedObserve<'_> {
    fn now(&self) -> Instant {
        self.inner.now()
    }
    fn wall(&self) -> WallTime {
        self.inner.wall()
    }
}

impl WindowServer for CachedObserve<'_> {
    fn window_ids(&self) -> Result<Vec<WindowId>, ObserveError> {
        self.slots().window_ids.get_or_init(|| self.inner.window_ids()).clone()
    }
    fn window(&self, id: WindowId) -> Result<Option<WindowInfo>, ObserveError> {
        cached_map(&self.slots().windows, id, || self.inner.window(id))
    }
    fn windows_batch(&self, ids: &[WindowId]) -> Result<BTreeMap<WindowId, WindowInfo>, ObserveError> {
        let slots = self.slots();
        let mut missing = Vec::new();
        {
            let cache = slots.windows.borrow();
            for &id in ids {
                if !cache.contains_key(&id) {
                    missing.push(id);
                }
            }
        }
        if !missing.is_empty() {
            let fetched = self.inner.windows_batch(&missing)?;
            let mut cache = slots.windows.borrow_mut();
            for id in missing {
                cache.insert(id, Ok(fetched.get(&id).cloned()));
            }
        }
        let cache = slots.windows.borrow();
        let mut out = BTreeMap::new();
        for &id in ids {
            if let Some(res) = cache.get(&id) {
                match res {
                    Ok(Some(info)) => {
                        out.insert(id, info.clone());
                    }
                    Ok(None) => {}
                    Err(err) => return Err(*err),
                }
            }
        }
        Ok(out)
    }
    fn window_frame(&self, id: WindowId) -> Result<Option<Rect>, ObserveError> {
        if let Some(slots) = self.slots.get()
            && let Some(hit) = slots.windows.borrow().get(&id)
        {
            return match hit {
                Ok(info) => Ok(info.as_ref().map(|i| i.frame)),
                Err(err) => Err(*err),
            };
        }
        if let Some((cached_id, val)) = self.first_frame.get() {
            if cached_id == id {
                return val;
            }
            return cached_map(&self.slots().window_frames, id, || self.inner.window_frame(id));
        }
        let val = self.inner.window_frame(id);
        self.first_frame.set(Some((id, val)));
        val
    }
    fn window_alpha(&self, id: WindowId) -> Option<f64> {
        if let Some((cached_id, val)) = self.first_alpha.get() {
            if cached_id == id {
                return val;
            }
            return cached_map(&self.slots().window_alphas, id, || self.inner.window_alpha(id));
        }
        let val = self.inner.window_alpha(id);
        self.first_alpha.set(Some((id, val)));
        val
    }
    fn window_list(&self, scope: ListScope) -> Result<Vec<ListedWindow>, ObserveError> {
        let slots = self.slots();
        let slot = match scope {
            ListScope::OnScreen => &slots.window_list_on_screen,
            ListScope::All => &slots.window_list_all,
        };
        slot.get_or_init(|| self.inner.window_list(scope)).clone()
    }
    fn space_window_ids(&self, space: SpaceId, include_minimized: bool) -> Result<Vec<WindowId>, ObserveError> {
        cached_map(&self.slots().space_window_ids, (space, include_minimized), || {
            self.inner.space_window_ids(space, include_minimized)
        })
    }
    fn focused_window(&self) -> Option<WindowId> {
        if let Some(hit) = self.focused_window.get() {
            return hit;
        }
        let val = self.inner.focused_window();
        self.focused_window.set(Some(val));
        val
    }
    fn desktop_role_windows(&self, display_uuid: &str) -> Vec<WindowId> {
        cached_str_map(&self.slots().desktop_role_windows, display_uuid, || {
            self.inner.desktop_role_windows(display_uuid)
        })
    }
    fn is_window_sticky(&self, w: WindowId) -> bool {
        cached_map(&self.slots().sticky_windows, w, || self.inner.is_window_sticky(w))
    }
}

impl Displays for CachedObserve<'_> {
    fn displays(&self) -> Result<Vec<DisplayInfo>, ObserveError> {
        self.slots().displays.get_or_init(|| self.inner.displays()).clone()
    }
    fn point_hits_dock(&self, at: Point) -> bool {
        self.inner.point_hits_dock(at)
    }
    fn screen_sizes(&self) -> Vec<Size> {
        self.slots().screen_sizes.get_or_init(|| self.inner.screen_sizes()).clone()
    }
    fn screen_refresh_interval(&self) -> Option<Duration> {
        *self.slots().screen_refresh_interval.get_or_init(|| self.inner.screen_refresh_interval())
    }
    fn displays_asleep(&self) -> bool {
        *self.slots().displays_asleep.get_or_init(|| self.inner.displays_asleep())
    }
}

impl Pointer for CachedObserve<'_> {
    fn cursor(&self) -> Point {
        *self.slots().cursor.get_or_init(|| self.inner.cursor())
    }
    fn left_button_down(&self) -> bool {
        if let Some(hit) = self.left_button_down.get() {
            return hit;
        }
        let val = self.inner.left_button_down();
        self.left_button_down.set(Some(val));
        val
    }
    fn input_counters(&self) -> InputCounters {
        *self.slots().input_counters.get_or_init(|| self.inner.input_counters())
    }
}

impl Apps for CachedObserve<'_> {
    fn frontmost(&self) -> Option<Pid> {
        *self.slots().frontmost.get_or_init(|| self.inner.frontmost())
    }
    fn key_focus_pid(&self) -> Option<Pid> {
        *self.slots().key_focus_pid.get_or_init(|| self.inner.key_focus_pid())
    }
    fn app(&self, pid: Pid) -> Option<AppInfo> {
        cached_map(&self.slots().apps, pid, || self.inner.app(pid))
    }
    fn dock_pid(&self) -> Option<Pid> {
        *self.slots().dock_pid.get_or_init(|| self.inner.dock_pid())
    }
    fn running_apps(&self, bundle_id: &str) -> Vec<Pid> {
        cached_str_map(&self.slots().running_apps, bundle_id, || self.inner.running_apps(bundle_id))
    }
    fn own_pid(&self) -> Pid {
        *self.slots().own_pid.get_or_init(|| self.inner.own_pid())
    }
    fn is_process_alive(&self, pid: Pid) -> bool {
        cached_map(&self.slots().process_alive, pid, || self.inner.is_process_alive(pid))
    }
}

impl Settings for CachedObserve<'_> {
    fn dock(&self) -> DockSettings {
        *self.slots().dock.get_or_init(|| self.inner.dock())
    }
    fn reduce_motion(&self) -> bool {
        *self.slots().reduce_motion.get_or_init(|| self.inner.reduce_motion())
    }
    fn boot_session_uuid(&self) -> Option<String> {
        self.slots().boot_session_uuid.get_or_init(|| self.inner.boot_session_uuid()).clone()
    }
    fn is_screen_locked(&self) -> bool {
        *self.slots().is_screen_locked.get_or_init(|| self.inner.is_screen_locked())
    }
    fn screen_capture_authorized(&self) -> bool {
        *self.slots().screen_capture_authorized.get_or_init(|| self.inner.screen_capture_authorized())
    }
}

impl AxQuery for CachedObserve<'_> {
    fn trusted(&self) -> bool {
        *self.slots().trusted.get_or_init(|| self.inner.trusted())
    }
    fn keyboard_window(&self, pid: Pid) -> AxAnswer<Option<WindowId>> {
        cached_map(&self.slots().keyboard_windows, pid, || self.inner.keyboard_window(pid))
    }
    fn main_window(&self, pid: Pid) -> AxAnswer<Option<WindowId>> {
        cached_map(&self.slots().main_windows, pid, || self.inner.main_window(pid))
    }
    fn is_desktop_focused(&self, pid: Pid) -> bool {
        cached_map(&self.slots().desktop_focused, pid, || self.inner.is_desktop_focused(pid))
    }
    fn ax_canary(&self) -> bool {
        *self.slots().ax_canary.get_or_init(|| self.inner.ax_canary())
    }
    fn is_minimize_disabled(&self, pid: Pid, w: WindowId) -> bool {
        cached_map(&self.slots().minimize_disabled, (pid, w), || self.inner.is_minimize_disabled(pid, w))
    }
    fn is_rescuable_modal(&self, pid: Pid, w: WindowId) -> bool {
        cached_map(&self.slots().rescuable_modals, (pid, w), || self.inner.is_rescuable_modal(pid, w))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    struct StubObserve {
        calls: RefCell<BTreeMap<&'static str, usize>>,
        frame_calls: Cell<usize>,
        batch_calls: Cell<usize>,
    }

    impl StubObserve {
        fn new() -> Self {
            Self { calls: RefCell::new(BTreeMap::new()), frame_calls: Cell::new(0), batch_calls: Cell::new(0) }
        }
        fn hit(&self, key: &'static str) {
            *self.calls.borrow_mut().entry(key).or_default() += 1;
        }
        fn count(&self, key: &'static str) -> usize {
            self.calls.borrow().get(key).copied().unwrap_or(0)
        }
    }

    impl Clock for StubObserve {
        fn now(&self) -> Instant {
            Instant::ZERO
        }
        fn wall(&self) -> WallTime {
            WallTime::from_micros(0)
        }
    }
    impl WindowServer for StubObserve {
        fn window_ids(&self) -> Result<Vec<WindowId>, ObserveError> {
            self.hit("window_ids");
            Ok(vec![WindowId::new(1).unwrap(), WindowId::new(2).unwrap()])
        }
        fn window(&self, id: WindowId) -> Result<Option<WindowInfo>, ObserveError> {
            self.hit("window");
            Ok(Some(WindowInfo {
                id,
                pid: Pid::ONE,
                level: 0,
                frame: Rect::new(10.0, 20.0, 300.0, 200.0),
                space: SpaceId::new(1),
                ordered_in: true,
                document: true,
                visible: true,
                minimized: false,
                sticky: false,
                parent: None,
                corner_radius: 8.0,
            }))
        }
        fn windows_batch(&self, ids: &[WindowId]) -> Result<BTreeMap<WindowId, WindowInfo>, ObserveError> {
            self.batch_calls.set(self.batch_calls.get() + 1);
            let mut out = BTreeMap::new();
            for &id in ids {
                out.insert(
                    id,
                    WindowInfo {
                        id,
                        pid: Pid::ONE,
                        level: 0,
                        frame: Rect::new(10.0, 20.0, 300.0, 200.0),
                        space: SpaceId::new(1),
                        ordered_in: true,
                        document: true,
                        visible: true,
                        minimized: false,
                        sticky: false,
                        parent: None,
                        corner_radius: 8.0,
                    },
                );
            }
            Ok(out)
        }
        fn window_frame(&self, _id: WindowId) -> Result<Option<Rect>, ObserveError> {
            self.frame_calls.set(self.frame_calls.get() + 1);
            Ok(Some(Rect::new(10.0, 20.0, 300.0, 200.0)))
        }
        fn window_alpha(&self, _id: WindowId) -> Option<f64> {
            self.hit("window_alpha");
            Some(1.0)
        }
        fn window_list(&self, scope: ListScope) -> Result<Vec<ListedWindow>, ObserveError> {
            self.hit(match scope {
                ListScope::All => "window_list_all",
                ListScope::OnScreen => "window_list_on_screen",
            });
            Ok(Vec::new())
        }
        fn space_window_ids(&self, _space: SpaceId, _inc: bool) -> Result<Vec<WindowId>, ObserveError> {
            self.hit("space_window_ids");
            Ok(Vec::new())
        }
        fn focused_window(&self) -> Option<WindowId> {
            self.hit("focused_window");
            WindowId::new(1)
        }
        fn desktop_role_windows(&self, _display_uuid: &str) -> Vec<WindowId> {
            self.hit("desktop_role_windows");
            Vec::new()
        }
        fn is_window_sticky(&self, _w: WindowId) -> bool {
            self.hit("is_window_sticky");
            false
        }
    }
    impl Displays for StubObserve {
        fn displays(&self) -> Result<Vec<DisplayInfo>, ObserveError> {
            self.hit("displays");
            Ok(Vec::new())
        }
        fn point_hits_dock(&self, _at: Point) -> bool {
            false
        }
        fn screen_sizes(&self) -> Vec<Size> {
            self.hit("screen_sizes");
            Vec::new()
        }
        fn screen_refresh_interval(&self) -> Option<Duration> {
            self.hit("screen_refresh_interval");
            None
        }
        fn displays_asleep(&self) -> bool {
            self.hit("displays_asleep");
            false
        }
    }
    impl Pointer for StubObserve {
        fn cursor(&self) -> Point {
            self.hit("cursor");
            Point::ZERO
        }
        fn left_button_down(&self) -> bool {
            self.hit("left_button_down");
            false
        }
        fn input_counters(&self) -> InputCounters {
            self.hit("input_counters");
            InputCounters::default()
        }
    }
    impl Apps for StubObserve {
        fn frontmost(&self) -> Option<Pid> {
            self.hit("frontmost");
            Some(Pid::ONE)
        }
        fn key_focus_pid(&self) -> Option<Pid> {
            self.hit("key_focus_pid");
            Some(Pid::ONE)
        }
        fn app(&self, _pid: Pid) -> Option<AppInfo> {
            self.hit("app");
            None
        }
        fn dock_pid(&self) -> Option<Pid> {
            self.hit("dock_pid");
            None
        }
        fn running_apps(&self, _bundle_id: &str) -> Vec<Pid> {
            self.hit("running_apps");
            Vec::new()
        }
        fn own_pid(&self) -> Pid {
            self.hit("own_pid");
            Pid::ONE
        }
        fn is_process_alive(&self, _pid: Pid) -> bool {
            self.hit("is_process_alive");
            true
        }
    }
    impl Settings for StubObserve {
        fn dock(&self) -> DockSettings {
            self.hit("dock");
            DockSettings::default()
        }
        fn reduce_motion(&self) -> bool {
            self.hit("reduce_motion");
            false
        }
        fn boot_session_uuid(&self) -> Option<String> {
            self.hit("boot_session_uuid");
            Some("boot-1".into())
        }
        fn is_screen_locked(&self) -> bool {
            self.hit("is_screen_locked");
            false
        }
    }
    impl AxQuery for StubObserve {
        fn trusted(&self) -> bool {
            self.hit("trusted");
            true
        }
        fn keyboard_window(&self, _pid: Pid) -> AxAnswer<Option<WindowId>> {
            self.hit("keyboard_window");
            AxAnswer::Unknown
        }
        fn main_window(&self, _pid: Pid) -> AxAnswer<Option<WindowId>> {
            self.hit("main_window");
            AxAnswer::Unknown
        }
        fn is_desktop_focused(&self, _pid: Pid) -> bool {
            self.hit("is_desktop_focused");
            false
        }
        fn ax_canary(&self) -> bool {
            self.hit("ax_canary");
            true
        }
        fn is_minimize_disabled(&self, _pid: Pid, _w: WindowId) -> bool {
            self.hit("is_minimize_disabled");
            false
        }
        fn is_rescuable_modal(&self, _pid: Pid, _w: WindowId) -> bool {
            self.hit("is_rescuable_modal");
            true
        }
    }

    #[test]
    fn every_observe_method_is_called_at_most_once_per_key() {
        let stub = StubObserve::new();
        let cache = CachedObserve::new(&stub);
        let w1 = WindowId::new(1).unwrap();
        let w2 = WindowId::new(2).unwrap();
        let w3 = WindowId::new(3).unwrap();
        let s1 = SpaceId::new(1).unwrap();

        for _ in 0..3 {
            assert!(cache.window_ids().is_ok());
            assert!(cache.window(w1).is_ok());
            assert!(cache.window_frame(w1).is_ok());
            assert!(cache.window_frame(w3).is_ok());
            assert_eq!(cache.window_alpha(w1), Some(1.0));
            assert_eq!(cache.window_alpha(w2), Some(1.0));
            assert!(cache.windows_batch(&[w1, w2]).is_ok());
            assert!(cache.window_list(ListScope::All).is_ok());
            assert!(cache.window_list(ListScope::OnScreen).is_ok());
            assert!(cache.space_window_ids(s1, true).is_ok());
            let _ = cache.focused_window();
            let _ = cache.desktop_role_windows("d1");
            let _ = cache.is_window_sticky(w1);
            assert!(cache.displays().is_ok());
            let _ = cache.screen_sizes();
            let _ = cache.screen_refresh_interval();
            let _ = cache.displays_asleep();
            let _ = cache.cursor();
            let _ = cache.left_button_down();
            let _ = cache.input_counters();
            let _ = cache.frontmost();
            let _ = cache.key_focus_pid();
            let _ = cache.app(Pid::ONE);
            let _ = cache.dock_pid();
            let _ = cache.running_apps("com.example");
            let _ = cache.own_pid();
            let _ = cache.is_process_alive(Pid::ONE);
            let _ = cache.dock();
            let _ = cache.reduce_motion();
            let _ = cache.boot_session_uuid();
            let _ = cache.is_screen_locked();
            let _ = cache.trusted();
            let _ = cache.keyboard_window(Pid::ONE);
            let _ = cache.main_window(Pid::ONE);
            let _ = cache.is_desktop_focused(Pid::ONE);
            let _ = cache.ax_canary();
            let _ = cache.is_minimize_disabled(Pid::ONE, w1);
            let _ = cache.is_rescuable_modal(Pid::ONE, w1);
        }

        for (&method, &count) in &*stub.calls.borrow() {
            let expected = if method == "window_alpha" { 2 } else { 1 };
            assert_eq!(count, expected, "method {method} should be called {expected} time(s), got {count}");
        }
        assert_eq!(stub.count("window"), 1);
        assert_eq!(stub.batch_calls.get(), 1);
        // w1 frame is satisfied from cached window(w1); only w3 calls window_frame once.
        assert_eq!(stub.frame_calls.get(), 1);
    }
}
