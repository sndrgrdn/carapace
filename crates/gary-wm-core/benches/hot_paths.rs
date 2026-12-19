#![forbid(unsafe_code)]

use std::cell::Cell;
use std::collections::BTreeMap;
use std::hint::black_box;
use std::time::Duration;

use gary_wm_core::close_watch::CloseHintKind;
use gary_wm_core::event::{CommandId, CommandOrigin, Event, Input, SkyEvent, SkyKind};
use gary_wm_core::model::{AppInfo, DisplayInfo, DockSettings, InputCounters, ListedWindow, WindowInfo};
use gary_wm_core::ports::{
    Apps, AxAnswer, AxQuery, Clock, Displays, ListScope, Observe, ObserveError, Pointer, Settings, WindowServer,
};
use gary_wm_core::sim::{Driver, Op, WorldConfig};
use gary_wm_core::time::{Instant, WallTime};
use gary_wm_core::timer::Tokens;
use gary_wm_types::{Pid, Point, Rect, Size, SpaceId, WindowId};

#[expect(clippy::disallowed_methods, reason = "benchmark harness timing")]
fn now() -> std::time::Instant {
    std::time::Instant::now()
}

#[derive(Default, Clone, Copy)]
struct IpcCounts {
    total: usize,
    window: usize,
    window_batch: usize,
    window_frame: usize,
    window_ids: usize,
    window_list: usize,
    displays: usize,
    focused_window: usize,
    dock: usize,
    app: usize,
    other: usize,
}

struct CountingObserve<'a, O> {
    inner: &'a O,
    total: Cell<usize>,
    window: Cell<usize>,
    window_batch: Cell<usize>,
    window_frame: Cell<usize>,
    window_ids: Cell<usize>,
    window_list: Cell<usize>,
    displays: Cell<usize>,
    focused_window: Cell<usize>,
    dock: Cell<usize>,
    app: Cell<usize>,
    other: Cell<usize>,
}

impl<'a, O> CountingObserve<'a, O> {
    const fn new(inner: &'a O) -> Self {
        Self {
            inner,
            total: Cell::new(0),
            window: Cell::new(0),
            window_batch: Cell::new(0),
            window_frame: Cell::new(0),
            window_ids: Cell::new(0),
            window_list: Cell::new(0),
            displays: Cell::new(0),
            focused_window: Cell::new(0),
            dock: Cell::new(0),
            app: Cell::new(0),
            other: Cell::new(0),
        }
    }

    fn bump(&self, slot: &Cell<usize>) {
        self.total.set(self.total.get() + 1);
        slot.set(slot.get() + 1);
    }

    fn snapshot(&self) -> IpcCounts {
        IpcCounts {
            total: self.total.get(),
            window: self.window.get(),
            window_batch: self.window_batch.get(),
            window_frame: self.window_frame.get(),
            window_ids: self.window_ids.get(),
            window_list: self.window_list.get(),
            displays: self.displays.get(),
            focused_window: self.focused_window.get(),
            dock: self.dock.get(),
            app: self.app.get(),
            other: self.other.get(),
        }
    }
}

impl<O: Clock> Clock for CountingObserve<'_, O> {
    fn now(&self) -> Instant {
        self.inner.now()
    }
    fn wall(&self) -> WallTime {
        self.inner.wall()
    }
}

impl<O: WindowServer> WindowServer for CountingObserve<'_, O> {
    fn window_ids(&self) -> Result<Vec<WindowId>, ObserveError> {
        self.bump(&self.window_ids);
        self.inner.window_ids()
    }
    fn window(&self, id: WindowId) -> Result<Option<WindowInfo>, ObserveError> {
        self.bump(&self.window);
        self.inner.window(id)
    }
    fn windows_batch(&self, ids: &[WindowId]) -> Result<BTreeMap<WindowId, WindowInfo>, ObserveError> {
        self.bump(&self.window_batch);
        self.inner.windows_batch(ids)
    }
    fn window_frame(&self, id: WindowId) -> Result<Option<Rect>, ObserveError> {
        self.bump(&self.window_frame);
        self.inner.window_frame(id)
    }
    fn window_alpha(&self, id: WindowId) -> Option<f64> {
        self.bump(&self.other);
        self.inner.window_alpha(id)
    }
    fn window_list(&self, scope: ListScope) -> Result<Vec<ListedWindow>, ObserveError> {
        self.bump(&self.window_list);
        self.inner.window_list(scope)
    }
    fn space_window_ids(&self, space: SpaceId, include_minimized: bool) -> Result<Vec<WindowId>, ObserveError> {
        self.bump(&self.other);
        self.inner.space_window_ids(space, include_minimized)
    }
    fn focused_window(&self) -> Option<WindowId> {
        self.bump(&self.focused_window);
        self.inner.focused_window()
    }
    fn desktop_role_windows(&self, display_uuid: &str) -> Vec<WindowId> {
        self.bump(&self.other);
        self.inner.desktop_role_windows(display_uuid)
    }
    fn is_window_sticky(&self, w: WindowId) -> bool {
        self.bump(&self.other);
        self.inner.is_window_sticky(w)
    }
}

impl<O: Displays> Displays for CountingObserve<'_, O> {
    fn displays(&self) -> Result<Vec<DisplayInfo>, ObserveError> {
        self.bump(&self.displays);
        self.inner.displays()
    }
    fn point_hits_dock(&self, at: Point) -> bool {
        self.bump(&self.other);
        self.inner.point_hits_dock(at)
    }
    fn screen_sizes(&self) -> Vec<Size> {
        self.bump(&self.other);
        self.inner.screen_sizes()
    }
    fn screen_refresh_interval(&self) -> Option<Duration> {
        self.bump(&self.other);
        self.inner.screen_refresh_interval()
    }
    fn displays_asleep(&self) -> bool {
        self.bump(&self.other);
        self.inner.displays_asleep()
    }
}

impl<O: Pointer> Pointer for CountingObserve<'_, O> {
    fn cursor(&self) -> Point {
        self.bump(&self.other);
        self.inner.cursor()
    }
    fn left_button_down(&self) -> bool {
        self.bump(&self.other);
        self.inner.left_button_down()
    }
    fn input_counters(&self) -> InputCounters {
        self.bump(&self.other);
        self.inner.input_counters()
    }
}

impl<O: Apps> Apps for CountingObserve<'_, O> {
    fn frontmost(&self) -> Option<Pid> {
        self.bump(&self.other);
        self.inner.frontmost()
    }
    fn key_focus_pid(&self) -> Option<Pid> {
        self.bump(&self.other);
        self.inner.key_focus_pid()
    }
    fn app(&self, pid: Pid) -> Option<AppInfo> {
        self.bump(&self.app);
        self.inner.app(pid)
    }
    fn dock_pid(&self) -> Option<Pid> {
        self.bump(&self.other);
        self.inner.dock_pid()
    }
    fn running_apps(&self, bundle_id: &str) -> Vec<Pid> {
        self.bump(&self.other);
        self.inner.running_apps(bundle_id)
    }
    fn own_pid(&self) -> Pid {
        self.inner.own_pid()
    }
    fn is_process_alive(&self, pid: Pid) -> bool {
        self.inner.is_process_alive(pid)
    }
}

impl<O: Settings> Settings for CountingObserve<'_, O> {
    fn dock(&self) -> DockSettings {
        self.bump(&self.dock);
        self.inner.dock()
    }
    fn reduce_motion(&self) -> bool {
        self.bump(&self.other);
        self.inner.reduce_motion()
    }
    fn boot_session_uuid(&self) -> Option<String> {
        self.bump(&self.other);
        self.inner.boot_session_uuid()
    }
    fn is_screen_locked(&self) -> bool {
        self.bump(&self.other);
        self.inner.is_screen_locked()
    }
}

impl<O: AxQuery> AxQuery for CountingObserve<'_, O> {
    fn trusted(&self) -> bool {
        self.bump(&self.other);
        self.inner.trusted()
    }
    fn keyboard_window(&self, pid: Pid) -> AxAnswer<Option<WindowId>> {
        self.bump(&self.other);
        self.inner.keyboard_window(pid)
    }
    fn main_window(&self, pid: Pid) -> AxAnswer<Option<WindowId>> {
        self.bump(&self.other);
        self.inner.main_window(pid)
    }
    fn is_desktop_focused(&self, pid: Pid) -> bool {
        self.bump(&self.other);
        self.inner.is_desktop_focused(pid)
    }
    fn ax_canary(&self) -> bool {
        self.bump(&self.other);
        self.inner.ax_canary()
    }
    fn is_minimize_disabled(&self, pid: Pid, w: WindowId) -> bool {
        self.bump(&self.other);
        self.inner.is_minimize_disabled(pid, w)
    }
    fn is_rescuable_modal(&self, pid: Pid, w: WindowId) -> bool {
        self.bump(&self.other);
        self.inner.is_rescuable_modal(pid, w)
    }
}

struct Stats {
    p50_ns: u64,
    p95_ns: u64,
    p99_ns: u64,
    ipc: IpcCounts,
}

fn percentiles(times: &mut [u64]) -> (u64, u64, u64) {
    times.sort_unstable();
    let n = times.len();
    let at = |pct: usize| -> u64 {
        let idx = ((n.saturating_mul(pct)) / 100).min(n.saturating_sub(1));
        times.get(idx).copied().unwrap_or(0)
    };
    (at(50), at(95), at(99))
}

fn measure_with_setup<S>(
    samples: usize,
    mut setup: impl FnMut() -> S,
    mut run: impl FnMut(&mut S),
    ipc: IpcCounts,
) -> Stats {
    for _ in 0..3 {
        let mut s = setup();
        run(&mut s);
    }
    let mut times = Vec::with_capacity(samples);
    for _ in 0..samples {
        let mut s = setup();
        let start = now();
        run(&mut s);
        let ns = u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX);
        times.push(ns);
    }
    let (p50_ns, p95_ns, p99_ns) = percentiles(&mut times);
    Stats { p50_ns, p95_ns, p99_ns, ipc }
}

fn print_row(name: &str, s: &Stats) {
    println!(
        "{name:<36} p50={:>9} ns  p95={:>9} ns  p99={:>9} ns | IPC total={:>3} (win={} wbat={} wfrm={} wids={} wlist={} disp={} foc={} dock={} app={} oth={})",
        s.p50_ns,
        s.p95_ns,
        s.p99_ns,
        s.ipc.total,
        s.ipc.window,
        s.ipc.window_batch,
        s.ipc.window_frame,
        s.ipc.window_ids,
        s.ipc.window_list,
        s.ipc.displays,
        s.ipc.focused_window,
        s.ipc.dock,
        s.ipc.app,
        s.ipc.other
    );
}

const BENCH_CONFIG: &str = "\
workspaces = 4
[borders]
enabled = true
width = 3
[animations]
enabled = true
duration-ms = 150
";

fn settle_driver(d: &mut Driver, budget: Duration) {
    let deadline = d.world.now.saturating_add(budget);
    for _ in 0..4000 {
        let next = d.world.outbox.iter().map(|e| e.due).min();
        let Some(due) = next else { break };
        if due > deadline {
            break;
        }
        if !d.deliver() {
            break;
        }
    }
}

fn build_world(total_windows: usize, apps: usize) -> Driver {
    let mut d = Driver::new(WorldConfig::default());
    d.world.apply(Op::WriteConfig(BENCH_CONFIG.into()));
    d.world.apply(Op::GrantAccessibility);
    d.launch();
    settle_driver(&mut d, Duration::from_secs(2));
    for i in 0..apps {
        d.world.apply(Op::LaunchApp(Some(format!("com.bench.app{i}"))));
    }
    settle_driver(&mut d, Duration::from_millis(100));
    let per_ws = total_windows / 4;
    for idx in 0..total_windows {
        let app_idx = idx % apps;
        let offset = (idx as f64) * 12.0;
        d.world.apply(Op::OpenWindow(app_idx, Rect::new(40.0 + offset, 60.0 + offset, 600.0, 420.0)));
        settle_driver(&mut d, Duration::from_millis(80));
        let ws = (idx / per_ws).min(3) + 1;
        if ws > 1 {
            d.command(&format!("move-window-to-workspace {ws}"));
            settle_driver(&mut d, Duration::from_millis(80));
        }
    }
    settle_driver(&mut d, Duration::from_secs(3));
    d
}

fn bench_display_frame_idle(base: &Driver) -> Stats {
    let ts = base.world.now.saturating_add(Duration::from_nanos(8_333_333));
    let dur = Duration::from_nanos(8_333_333);
    let input = Input { now: ts, wall: base.world.wall, event: Event::DisplayFrame { timestamp: ts, duration: dur } };
    let counting = CountingObserve::new(&base.world);
    let mut probe = base.wm.clone();
    black_box(probe.step(input.clone(), &counting));
    let ipc = counting.snapshot();

    let mut wm = base.wm.clone();
    let samples = 40;
    let iters = 100u64;
    for _ in 0..3 {
        for _ in 0..20 {
            black_box(wm.step(input.clone(), &base.world));
        }
    }
    let mut times = Vec::with_capacity(samples);
    for _ in 0..samples {
        let start = now();
        for _ in 0..iters {
            black_box(wm.step(input.clone(), &base.world));
        }
        let ns = u64::try_from(start.elapsed().as_nanos() / u128::from(iters)).unwrap_or(u64::MAX);
        times.push(ns);
    }
    let (p50_ns, p95_ns, p99_ns) = percentiles(&mut times);
    Stats { p50_ns, p95_ns, p99_ns, ipc }
}

fn bench_display_frame_active() -> Stats {
    let mut d = build_world(20, 4);
    let _ = d.command("flatten-workspace-tree");
    let _ = d.command("move right");
    let animating_windows = d.world.window_ids_sorted().iter().filter(|&&id| d.wm.frames().is_animating(id)).count();
    let mut active_count = animating_windows;
    for _ in 0..80 {
        active_count = d.world.window_ids_sorted().iter().filter(|&&id| d.wm.frames().is_animating(id)).count();
        if active_count > 0 {
            break;
        }
        if !d.deliver() {
            break;
        }
    }
    println!("  (display_frame_active setup: {active_count} windows animating)");
    let ts = d.world.now.saturating_add(Duration::from_nanos(8_333_333));
    let dur = Duration::from_nanos(8_333_333);
    let input = Input { now: ts, wall: d.world.wall, event: Event::DisplayFrame { timestamp: ts, duration: dur } };
    let counting = CountingObserve::new(&d.world);
    let mut probe = d.wm.clone();
    black_box(probe.step(input.clone(), &counting));
    let ipc = counting.snapshot();

    measure_with_setup(
        35,
        || d.wm.clone(),
        |wm| {
            black_box(wm.step(input.clone(), &d.world));
        },
        ipc,
    )
}

fn bench_window_move_burst(base: &Driver) -> Stats {
    let wins: Vec<WindowId> = base.wm.coordinator().windows().ids().take(20).collect();
    let events: Vec<Input> = wins
        .iter()
        .map(|&wid| Input {
            now: base.world.now,
            wall: base.world.wall,
            event: Event::WindowServer(SkyEvent {
                kind: SkyKind::WindowMove,
                window: Some(wid),
                pid: None,
                space: None,
            }),
        })
        .collect();

    let counting = CountingObserve::new(&base.world);
    let mut probe = base.wm.clone();
    for ev in &events {
        black_box(probe.step(ev.clone(), &counting));
    }
    let ipc = counting.snapshot();

    measure_with_setup(
        30,
        || base.wm.clone(),
        |wm| {
            for ev in &events {
                black_box(wm.step(ev.clone(), &base.world));
            }
        },
        ipc,
    )
}

fn bench_window_reorder_burst(base: &Driver) -> Stats {
    let wins: Vec<WindowId> = base.wm.coordinator().windows().ids().take(20).collect();
    let now_t = base.world.now;
    let wall_t = base.world.wall;

    let run_once = |wm: &mut gary_wm_core::root::Wm, os: &dyn Observe| {
        for &wid in &wins {
            black_box(wm.step(
                Input {
                    now: now_t,
                    wall: wall_t,
                    event: Event::WindowServer(SkyEvent {
                        kind: SkyKind::WindowReorder,
                        window: Some(wid),
                        pid: None,
                        space: None,
                    }),
                },
                os,
            ));
        }
    };

    let counting = CountingObserve::new(&base.world);
    let mut probe = base.wm.clone();
    run_once(&mut probe, &counting);
    let ipc = counting.snapshot();

    measure_with_setup(25, || base.wm.clone(), |wm| run_once(wm, &base.world), ipc)
}

fn bench_window_create_with_parked(base: &Driver, same_pid_as_parked: bool) -> Stats {
    let mut world = base.world.clone();
    if !same_pid_as_parked {
        world.apply(Op::LaunchApp(Some("com.bench.unparked".into())));
    }
    let target_app_idx = if same_pid_as_parked { 0 } else { world.user_apps().len().saturating_sub(1) };
    let before_ids = world.window_ids_sorted();
    world.apply(Op::OpenWindow(target_app_idx, Rect::new(120.0, 120.0, 500.0, 400.0)));
    let new_id = world.window_ids_sorted().into_iter().find(|id| !before_ids.contains(id)).unwrap_or(WindowId::MAX);
    let pid = world.window(new_id).ok().flatten().map(|w| w.pid);
    let space = world.window(new_id).ok().flatten().and_then(|w| w.space);
    let input = Input {
        now: world.now,
        wall: world.wall,
        event: Event::WindowServer(SkyEvent { kind: SkyKind::WindowCreate, window: Some(new_id), pid, space }),
    };

    let counting = CountingObserve::new(&world);
    let mut probe = base.wm.clone();
    black_box(probe.step(input.clone(), &counting));
    let ipc = counting.snapshot();

    measure_with_setup(
        35,
        || base.wm.clone(),
        |wm| {
            black_box(wm.step(input.clone(), &world));
        },
        ipc,
    )
}

fn bench_reconcile_40(base40: &Driver) -> Stats {
    let input =
        Input { now: base40.world.now, wall: base40.world.wall, event: Event::NotificationsDropped { dropped: 1 } };

    let counting = CountingObserve::new(&base40.world);
    let mut probe = base40.wm.clone();
    black_box(probe.step(input.clone(), &counting));
    let ipc = counting.snapshot();

    measure_with_setup(
        25,
        || base40.wm.clone(),
        |wm| {
            black_box(wm.step(input.clone(), &base40.world));
        },
        ipc,
    )
}

fn bench_workspace_switch(base: &Driver) -> Stats {
    let mut toks = Tokens::new();
    let input = Input {
        now: base.world.now,
        wall: base.world.wall,
        event: Event::Command {
            id: CommandId(toks.issue()),
            origin: CommandOrigin::Socket,
            line: "workspace 2".into(),
        },
    };

    let counting = CountingObserve::new(&base.world);
    let mut probe = base.wm.clone();
    black_box(probe.step(input.clone(), &counting));
    let ipc = counting.snapshot();

    measure_with_setup(
        30,
        || base.wm.clone(),
        |wm| {
            black_box(wm.step(input.clone(), &base.world));
        },
        ipc,
    )
}

fn bench_check_invariants_40(base40: &Driver) -> Stats {
    let samples = 40;
    let iters = 50u64;
    for _ in 0..3 {
        black_box(base40.wm.check_invariants().is_ok());
    }
    let mut times = Vec::with_capacity(samples);
    for _ in 0..samples {
        let start = now();
        for _ in 0..iters {
            black_box(base40.wm.check_invariants().is_ok());
        }
        let ns = u64::try_from(start.elapsed().as_nanos() / u128::from(iters)).unwrap_or(u64::MAX);
        times.push(ns);
    }
    let (p50_ns, p95_ns, p99_ns) = percentiles(&mut times);
    Stats { p50_ns, p95_ns, p99_ns, ipc: IpcCounts::default() }
}

#[expect(clippy::expect_used, reason = "benchmark setup")]
fn bench_close_watch_tick(base: &Driver) -> Stats {
    let mut armed = base.wm.clone();
    let fx = armed.step(
        Input { now: base.world.now, wall: base.world.wall, event: Event::CloseHint(CloseHintKind::Window) },
        &base.world,
    );
    let timer_id = fx
        .into_iter()
        .find_map(|e| match e {
            gary_wm_core::effect::Effect::Timer(gary_wm_core::timer::TimerCommand::Arm { id, .. })
                if id.kind == gary_wm_core::timer::TimerKind::CloseWatch =>
            {
                Some(id)
            }
            _ => None,
        })
        .expect("CloseWatch timer armed");
    let tick_at = base.world.now.saturating_add(Duration::from_millis(16));
    let input = Input { now: tick_at, wall: base.world.wall, event: Event::Timer(timer_id) };

    let counting = CountingObserve::new(&base.world);
    let mut probe = armed.clone();
    black_box(probe.step(input.clone(), &counting));
    let ipc = counting.snapshot();

    measure_with_setup(
        35,
        || armed.clone(),
        |wm| {
            black_box(wm.step(input.clone(), &base.world));
        },
        ipc,
    )
}

#[expect(clippy::expect_used, reason = "benchmark setup")]
fn bench_close_watch_early_retile(base: &Driver) -> Stats {
    let mut world = base.world.clone();
    let focused = WindowServer::focused_window(&world).expect("focused window");
    let mut armed = base.wm.clone();
    let fx =
        armed.step(Input { now: world.now, wall: world.wall, event: Event::CloseHint(CloseHintKind::Window) }, &world);
    let timer_id = fx
        .into_iter()
        .find_map(|e| match e {
            gary_wm_core::effect::Effect::Timer(gary_wm_core::timer::TimerCommand::Arm { id, .. })
                if id.kind == gary_wm_core::timer::TimerKind::CloseWatch =>
            {
                Some(id)
            }
            _ => None,
        })
        .expect("CloseWatch timer armed");
    world.set_window_alpha(focused, 0.45);
    let tick_at = world.now.saturating_add(Duration::from_millis(16));
    let input = Input { now: tick_at, wall: world.wall, event: Event::Timer(timer_id) };

    let counting = CountingObserve::new(&world);
    let mut probe = armed.clone();
    black_box(probe.step(input.clone(), &counting));
    let ipc = counting.snapshot();

    measure_with_setup(
        30,
        || armed.clone(),
        |wm| {
            black_box(wm.step(input.clone(), &world));
        },
        ipc,
    )
}

fn bench_insets_reload(base: &Driver, changed: bool) -> Stats {
    let mut cfg = base.wm.config().clone();
    if changed {
        cfg.gary_insets
            .displays
            .insert("1".into(), gary_wm_config::ScreenInsets { top: 36, bottom: 0, left: 0, right: 0 });
    }
    let input = Input { now: base.world.now, wall: base.world.wall, event: Event::ConfigChanged(Box::new(Ok(cfg))) };

    let counting = CountingObserve::new(&base.world);
    let mut probe = base.wm.clone();
    black_box(probe.step(input.clone(), &counting));
    let ipc = counting.snapshot();

    measure_with_setup(
        30,
        || base.wm.clone(),
        |wm| {
            black_box(wm.step(input.clone(), &base.world));
        },
        ipc,
    )
}

fn bench_command_list_workspaces_json(base: &Driver) -> Stats {
    let mut toks = Tokens::new();
    let input = Input {
        now: base.world.now,
        wall: base.world.wall,
        event: Event::Command {
            id: CommandId(toks.issue()),
            origin: CommandOrigin::Socket,
            line: "list-workspaces --all --json".into(),
        },
    };
    let counting = CountingObserve::new(&base.world);
    let mut probe = base.wm.clone();
    black_box(probe.step(input.clone(), &counting));
    let ipc = counting.snapshot();

    measure_with_setup(
        35,
        || base.wm.clone(),
        |wm| {
            black_box(wm.step(input.clone(), &base.world));
        },
        ipc,
    )
}

fn main() {
    let base20 = build_world(20, 4);
    let base40 = build_world(40, 4);

    println!("=== gary-wm-core hot-path microbenchmarks ===");
    print_row("display_frame_idle_20w", &bench_display_frame_idle(&base20));
    print_row("display_frame_active_20w", &bench_display_frame_active());
    print_row("window_move_burst_20w", &bench_window_move_burst(&base20));
    print_row("window_reorder_burst_20w", &bench_window_reorder_burst(&base20));
    print_row("window_create_parked_other_pid", &bench_window_create_with_parked(&base20, false));
    print_row("window_create_parked_same_pid", &bench_window_create_with_parked(&base20, true));
    print_row("reconcile_40w", &bench_reconcile_40(&base40));
    print_row("workspace_switch_20w", &bench_workspace_switch(&base20));
    print_row("close_watch_tick_watching_20w", &bench_close_watch_tick(&base20));
    print_row("close_watch_early_retile_20w", &bench_close_watch_early_retile(&base20));
    print_row("insets_reload_unchanged_20w", &bench_insets_reload(&base20, false));
    print_row("insets_reload_changed_20w", &bench_insets_reload(&base20, true));
    print_row("cmd_list_workspaces_json_20w", &bench_command_list_workspaces_json(&base20));
    print_row("wm_check_invariants_40w", &bench_check_invariants_40(&base40));
}
