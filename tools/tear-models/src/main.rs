//! Tear model tests hunting state, lifecycle, and concurrency bugs in `gary-wm`.
//!
//! 1. `wm-virtual-ws`: stateless (`State = ()`) model driving `gary_wm_core::sim::Driver` across
//!    virtual workspaces, parking, sticky/PiP windows, Mission Control, sleep/wake/lock, display
//!    hotplug (including 0-display glitches), config reloads, and AX faults.
//! 2. `frame-scheduler-race`: concurrent (`concurrency: 2`, `parallel_round`) model driving
//!    `gary_wm_frames::FrameScheduler` across overlapping submits, animation steps, permit
//!    revocations, PID/window forgets, and flaky `WindowIo`.

#[cfg(target_os = "macos")]
mod border_panel_os;
mod close_watch_sim;
mod core_machines;
mod frame_scheduler_race;
mod frames_policy;
mod layout_tree;
#[cfg(target_os = "macos")]
mod macos_machines;
mod socket_race;
mod swipe;
mod types_config_cmds;
mod wm_anim_recovery;
mod wm_drags_faults;
mod wm_ghostty_tabs;
mod wm_motion_borders;
mod wm_multidisplay;
mod wm_tiling_chaos;

use std::time::Duration;

use gary_wm_core::event::Event;
use gary_wm_core::parking::{self, ParkState};
use gary_wm_core::ports::{Apps, Displays, WindowServer};
use gary_wm_core::power::PowerEvent;
use gary_wm_core::sim::{AxMode, Driver, Fault, Item, Op, WorldConfig};
use gary_wm_core::timer::{TimerId, TimerKind};
use gary_wm_core::virtual_ws::DisplayWorkspaceState;
use gary_wm_types::Rect;
use serde::{Deserialize, Serialize};
use tear_host::{Choice, Failure, Host, HostCtx, Hosts, Test, TestInfo, World, serve_tests};

// ============================================================================
// Model 1: Wm virtual-workspace & lifecycle bug hunter (stateless!)
// ============================================================================

const WM_BUG: &str = "skip-settle-invariants";

const DISPLAY_MAIN: Rect = Rect::new(0.0, 0.0, 1512.0, 982.0);
const DISPLAY_SECOND: Rect = Rect::new(1512.0, 0.0, 1440.0, 900.0);
const WIN_FRAME_A: Rect = Rect::new(80.0, 80.0, 500.0, 400.0);
const WIN_FRAME_B: Rect = Rect::new(620.0, 120.0, 480.0, 380.0);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum WmAction {
    OpenWindow { app: usize, alt_frame: bool },
    CloseWindow { idx: usize },
    MinimizeWindow { idx: usize, minimized: bool },
    FullscreenWindow { idx: usize, on: bool },
    SwitchWorkspace { ws: u32 },
    MoveWindow { idx: usize, ws: u32, follow: bool },
    ToggleFloating { idx: usize },
    ToggleSticky { idx: usize },
    ToggleTiling { on: bool },
    MissionControl { open: bool },
    PowerSleep { asleep: bool },
    ScreenLock { locked: bool },
    DisplayCount { count: u8 },
    ReloadWorkspaceCount { count: u8 },
    ActivateApp { app: usize },
    HideApp { app: usize, hidden: bool },
    QuitApp { app: usize },
    AxTimeout { app: usize, timed_out: bool },
    DropNextNotification,
    Retile,
    Advance35s,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct WmSnap {
    pub tiling_on: bool,
    pub busy: bool,
    pub displays: usize,
    pub windows: usize,
    pub parked: usize,
    pub covers: usize,
    pub suspended: bool,
    pub overview_open: bool,
}

pub struct WmApp {
    driver: Driver,
    bug_enabled: bool,
    tiling_on: bool,
    overview_open: bool,
    asleep: bool,
    locked: bool,
    display_count: u8,
    ws_count: u8,
    app_timed_out: [bool; 2],
}

fn is_repeating_ui_timer(item: &Item) -> bool {
    matches!(
        item,
        Item::Event(Event::Timer(TimerId {
            kind: TimerKind::StatusRefresh | TimerKind::TilerScan,
            ..
        }))
    )
}

fn is_quiet(d: &Driver) -> bool {
    !d.wm.phase().is_busy()
        && d.world
            .outbox
            .iter()
            .all(|p| is_repeating_ui_timer(&p.item))
}

fn settle_driver(d: &mut Driver) -> Result<(), Failure> {
    let limit = d.world.now.saturating_add(Duration::from_secs(20));
    let mut steps = 0usize;
    while !is_quiet(d) && d.world.now <= limit && steps < 4000 && d.deliver() {
        steps += 1;
        if let Err(v) = d.wm.check_invariants() {
            return Err(Failure::assert(
                "wm-invariants-mid-step",
                format!("invariant violated mid-settle at step {steps}: {v:?}"),
            ));
        }
    }
    Ok(())
}

impl WmApp {
    fn open_fresh(bug_enabled: bool) -> Result<Self, Failure> {
        let mut driver = Driver::new(WorldConfig {
            displays: vec![DISPLAY_MAIN],
            trusted: true,
            ..WorldConfig::default()
        });
        driver.world.apply(Op::WriteConfig(
            "workspaces = 4\n[animations]\nenabled = false\n[borders]\nwidth = 2\n".into(),
        ));
        driver
            .world
            .apply(Op::LaunchApp(Some("com.example.alpha".into())));
        driver
            .world
            .apply(Op::LaunchApp(Some("com.example.beta".into())));
        driver.launch();
        settle_driver(&mut driver)?;
        Ok(Self {
            driver,
            bug_enabled,
            tiling_on: true,
            overview_open: false,
            asleep: false,
            locked: false,
            display_count: 1,
            ws_count: 4,
            app_timed_out: [false, false],
        })
    }

    fn snap(&self) -> WmSnap {
        WmSnap {
            tiling_on: self.driver.wm.enablement().is_enabled(),
            busy: self.driver.wm.phase().is_busy(),
            displays: self.driver.world.displays().map_or(0, |d| d.len()),
            windows: self.driver.world.window_ids_sorted().len(),
            parked: self.driver.wm.park_table().active_placements().count(),
            covers: self.driver.world.covers.len(),
            suspended: self.driver.wm.sleep_wake().is_layout_suspended(),
            overview_open: self.overview_open,
        }
    }

    fn apply_action(&mut self, action: WmAction) -> Result<WmSnap, Failure> {
        match action {
            WmAction::OpenWindow { app, alt_frame } => {
                let frame = if alt_frame { WIN_FRAME_B } else { WIN_FRAME_A };
                self.driver.world.apply(Op::OpenWindow(app, frame));
            }
            WmAction::CloseWindow { idx } => {
                self.driver.world.apply(Op::CloseWindow(idx));
            }
            WmAction::MinimizeWindow { idx, minimized } => {
                self.driver.world.apply(Op::Minimize(idx, minimized));
            }
            WmAction::FullscreenWindow { idx, on } => {
                self.driver.world.apply(Op::Fullscreen(idx, on));
            }
            WmAction::SwitchWorkspace { ws } => {
                self.driver.command(&format!("workspace {ws}"));
            }
            WmAction::MoveWindow { idx, ws, follow } => {
                let ids = self.driver.world.window_ids_sorted();
                if let Some(&wid) = ids.get(idx) {
                    let flag = if follow { " --follow" } else { "" };
                    self.driver.command(&format!(
                        "move-window-to-workspace --window-id {}{flag} {ws}",
                        wid.get()
                    ));
                }
            }
            WmAction::ToggleFloating { idx } => {
                let ids = self.driver.world.window_ids_sorted();
                if let Some(&wid) = ids.get(idx) {
                    self.driver
                        .command(&format!("layout --window-id {} floating", wid.get()));
                }
            }
            WmAction::ToggleSticky { idx } => {
                let ids = self.driver.world.window_ids_sorted();
                if let Some(&wid) = ids.get(idx) {
                    if !self.driver.world.sticky_windows.remove(&wid) {
                        self.driver.world.sticky_windows.insert(wid);
                    }
                    // Notify WM via WindowUpdate so it observes the sticky state change.
                    self.driver.command("retile");
                }
            }
            WmAction::ToggleTiling { on } => {
                self.tiling_on = on;
                self.driver
                    .command(if on { "enable on" } else { "enable off" });
            }
            WmAction::MissionControl { open } => {
                self.overview_open = open;
                self.driver.world.apply(Op::MissionControl(open));
            }
            WmAction::PowerSleep { asleep } => {
                self.asleep = asleep;
                self.driver.world.displays_asleep = asleep;
                let ev = if asleep {
                    PowerEvent::WillSleep
                } else {
                    PowerEvent::DidWake
                };
                self.driver.input(Event::Power(ev));
            }
            WmAction::ScreenLock { locked } => {
                self.locked = locked;
                self.driver.world.screen_locked = locked;
                let ev = if locked {
                    PowerEvent::ScreenLocked
                } else {
                    PowerEvent::ScreenUnlocked
                };
                self.driver.input(Event::Power(ev));
            }
            WmAction::DisplayCount { count } => {
                self.display_count = count;
                let cur_len = self.driver.world.displays().map_or(0, |d| d.len());
                match count {
                    0 => {
                        self.driver.world.displays_empty = true;
                        self.driver.input(Event::ScreenParametersChanged);
                    }
                    1 => {
                        self.driver.world.displays_empty = false;
                        if cur_len > 1 {
                            self.driver.world.apply(Op::DisconnectDisplay(1));
                        } else {
                            self.driver.input(Event::ScreenParametersChanged);
                        }
                    }
                    _ => {
                        self.driver.world.displays_empty = false;
                        if cur_len < 2 {
                            self.driver.world.apply(Op::ConnectDisplay(DISPLAY_SECOND));
                        } else {
                            self.driver.input(Event::ScreenParametersChanged);
                        }
                    }
                }
            }
            WmAction::ReloadWorkspaceCount { count } => {
                self.ws_count = count;
                self.driver.world.apply(Op::WriteConfig(format!(
                    "workspaces = {count}\n[animations]\nenabled = false\n[borders]\nwidth = 2\n"
                )));
                self.driver.command("reload-config");
            }
            WmAction::ActivateApp { app } => {
                self.driver.world.apply(Op::ActivateApp(app));
            }
            WmAction::HideApp { app, hidden } => {
                self.driver.world.apply(Op::HideApp(app, hidden));
            }
            WmAction::QuitApp { app } => {
                self.driver.world.apply(Op::QuitApp(app));
            }
            WmAction::AxTimeout { app, timed_out } => {
                if app < self.app_timed_out.len() {
                    self.app_timed_out[app] = timed_out;
                }
                let mode = if timed_out {
                    AxMode::TimesOut
                } else {
                    AxMode::Responsive
                };
                self.driver.world.apply(Op::Inject(Fault::AppAx(app, mode)));
                if !timed_out {
                    // Advance past one 5 s TilerScan interval so stalled restores are probed
                    // automatically once the app becomes responsive again.
                    let until = self
                        .driver
                        .world
                        .now
                        .saturating_add(Duration::from_millis(5500));
                    let mut steps = 0usize;
                    while self.driver.world.now < until && steps < 1000 && self.driver.deliver() {
                        steps += 1;
                    }
                }
            }
            WmAction::DropNextNotification => {
                self.driver
                    .world
                    .apply(Op::Inject(Fault::DropNextNotification));
            }
            WmAction::Retile => {
                self.driver.command("retile");
            }
            WmAction::Advance35s => {
                // Advance in two 18 s ticks to avoid triggering wall-clock time-gap grace unexpectedly.
                self.driver
                    .world
                    .apply(Op::Advance(Duration::from_secs(18)));
                settle_driver(&mut self.driver)?;
                self.driver
                    .world
                    .apply(Op::Advance(Duration::from_secs(18)));
            }
        }
        settle_driver(&mut self.driver)?;
        Ok(self.snap())
    }
}

pub struct WmHost;

impl Host for WmHost {
    type App = WmApp;
    type Action = WmAction;
    type Reply = WmSnap;
    type Snap = WmSnap;

    fn open(&self, ctx: &HostCtx) -> Result<WmApp, Failure> {
        WmApp::open_fresh(ctx.bug.as_deref() == Some(WM_BUG))
    }

    fn act(&self, app: &mut WmApp, action: WmAction, _ctx: &HostCtx) -> Result<WmSnap, Failure> {
        app.apply_action(action)
    }

    fn observe(&self, app: &WmApp, _ctx: &HostCtx) -> Option<WmSnap> {
        Some(app.snap())
    }
}

pub struct WmVirtualWsTest;

impl Test for WmVirtualWsTest {
    type State = ();
    type Action = WmAction;

    fn info(&self) -> TestInfo {
        TestInfo {
            id: "wm-virtual-ws".to_owned(),
            description: Some(
                "Stateless virtual-workspace, parking, sleep/wake, hotplug, and fault model"
                    .to_owned(),
            ),
            max_steps: Some(25),
            bug: Some(WM_BUG.to_owned()),
            services: None,
            hosts: vec!["wm".to_owned()],
            concurrency: None,
            allow_pending: None,
            processes: None,
            cover: None,
        }
    }

    fn hosts(&self) -> Hosts {
        Hosts::new().host("wm", WmHost)
    }

    fn state(&self) {}

    fn choices(&self, w: &World<'_, ()>) -> Vec<Choice<WmAction>> {
        let app = w.app::<WmApp>("wm");
        let n_wins = app.driver.world.window_ids_sorted().len();
        let mut c = Vec::new();

        if n_wins < 5 {
            c.push(
                Choice::exact(WmAction::OpenWindow {
                    app: 0,
                    alt_frame: false,
                })
                .weight(3),
            );
            c.push(
                Choice::exact(WmAction::OpenWindow {
                    app: 1,
                    alt_frame: true,
                })
                .weight(3),
            );
        }
        if n_wins > 0 {
            let max_idx = n_wins.min(3);
            for idx in 0..max_idx {
                c.push(Choice::exact(WmAction::CloseWindow { idx }));
                c.push(Choice::exact(WmAction::MinimizeWindow {
                    idx,
                    minimized: true,
                }));
                c.push(Choice::exact(WmAction::MinimizeWindow {
                    idx,
                    minimized: false,
                }));
                c.push(
                    Choice::exact(WmAction::MoveWindow {
                        idx,
                        ws: 2,
                        follow: false,
                    })
                    .weight(2),
                );
                c.push(Choice::exact(WmAction::MoveWindow {
                    idx,
                    ws: 2,
                    follow: true,
                }));
                c.push(Choice::exact(WmAction::MoveWindow {
                    idx,
                    ws: 1,
                    follow: false,
                }));
                c.push(Choice::exact(WmAction::ToggleFloating { idx }));
                c.push(Choice::exact(WmAction::ToggleSticky { idx }));
            }
            c.push(Choice::exact(WmAction::FullscreenWindow {
                idx: 0,
                on: true,
            }));
            c.push(Choice::exact(WmAction::FullscreenWindow {
                idx: 0,
                on: false,
            }));
        }
        for ws in 1..=3 {
            c.push(Choice::exact(WmAction::SwitchWorkspace { ws }).weight(3));
        }
        c.push(Choice::exact(WmAction::ToggleTiling { on: !app.tiling_on }).weight(2));
        c.push(
            Choice::exact(WmAction::MissionControl {
                open: !app.overview_open,
            })
            .weight(2),
        );
        c.push(Choice::exact(WmAction::PowerSleep {
            asleep: !app.asleep,
        }));
        c.push(Choice::exact(WmAction::ScreenLock {
            locked: !app.locked,
        }));
        for count in [0u8, 1, 2] {
            if count != app.display_count {
                c.push(Choice::exact(WmAction::DisplayCount { count }));
            }
        }
        let next_ws = if app.ws_count == 4 { 2 } else { 4 };
        c.push(Choice::exact(WmAction::ReloadWorkspaceCount {
            count: next_ws,
        }));
        c.push(Choice::exact(WmAction::ActivateApp { app: 0 }));
        c.push(Choice::exact(WmAction::ActivateApp { app: 1 }));
        c.push(Choice::exact(WmAction::HideApp {
            app: 0,
            hidden: true,
        }));
        c.push(Choice::exact(WmAction::HideApp {
            app: 0,
            hidden: false,
        }));
        c.push(Choice::exact(WmAction::AxTimeout {
            app: 0,
            timed_out: true,
        }));
        c.push(Choice::exact(WmAction::AxTimeout {
            app: 0,
            timed_out: false,
        }));
        c.push(Choice::exact(WmAction::DropNextNotification));
        c.push(Choice::exact(WmAction::Retile));
        c.push(Choice::exact(WmAction::Advance35s));
        c
    }

    fn act(&self, w: &mut World<'_, ()>, action: WmAction) -> Result<(), Failure> {
        w.send("wm", action);
        Ok(())
    }

    fn check(&self, w: &World<'_, ()>) -> Result<(), Failure> {
        let app = w.app::<WmApp>("wm");
        let d = &app.driver;

        if app.bug_enabled && d.world.window_ids_sorted().len() >= 2 {
            return Err(Failure::assert(
                "planted-bug",
                "planted bug active with >= 2 windows",
            ));
        }

        // 1. Core check_invariants must ALWAYS pass.
        if let Err(v) = d.wm.check_invariants() {
            return Err(Failure::assert("wm-invariants", format!("{v:?}")));
        }

        // 2. When settled, Wm must never remain wedged in Phase::Busy.
        if is_quiet(d) && d.wm.phase().is_busy() {
            return Err(Failure::assert(
                "not-wedged-busy",
                format!("Wm wedged busy: {:?}", d.wm.phase()),
            ));
        }

        // 3. When tiling is off, overview open, or sleep/wake suspended, covers must be cleared.
        let paused = !d.wm.enablement().is_enabled()
            || app.overview_open
            || d.wm.sleep_wake().is_layout_suspended();
        if paused && !d.world.covers.is_empty() {
            return Err(Failure::assert(
                "covers-cleared-when-paused",
                format!(
                    "expected 0 covers while paused (tiling={}, overview={}, suspended={}), got {:?}",
                    d.wm.enablement().is_enabled(),
                    app.overview_open,
                    d.wm.sleep_wake().is_layout_suspended(),
                    d.world.covers
                ),
            ));
        }

        // 4. Sticky windows must never remain in ParkTable once unpaused and settled
        //    (unless their app is currently in AxMode::TimesOut and waiting in RestoreStalled).
        if !paused && is_quiet(d) {
            for &wid in &d.world.sticky_windows {
                let st = d.wm.park_table().state(wid);
                let timed_out = d
                    .world
                    .window(wid)
                    .ok()
                    .flatten()
                    .and_then(|info| d.world.app(info.pid))
                    .is_some_and(|a| {
                        a.bundle_id.as_deref().is_some_and(|b| {
                            (b == "com.example.alpha" && app.app_timed_out[0])
                                || (b == "com.example.beta" && app.app_timed_out[1])
                        })
                    });
                let allowed = timed_out && matches!(st, Some(ParkState::RestoreStalled { .. }));
                if st.is_some() && !allowed {
                    return Err(Failure::assert(
                        "sticky-never-parked",
                        format!("sticky window {wid:?} still in ParkTable after unpause: {st:?}"),
                    ));
                }
            }
        }

        // 5. When settled, active, awake, with displays and no AX timeouts, check actual window geometry!
        let displays = d.world.displays().unwrap_or_default();
        if !is_quiet(d)
            || paused
            || displays.is_empty()
            || d.world.displays_asleep
            || d.world.screen_locked
        {
            return Ok(());
        }

        let vws = d.wm.virtual_workspaces();
        let all_res = d.world.window_ids_sorted();
        for wid in all_res {
            let Ok(Some(info)) = d.world.window(wid) else {
                continue;
            };
            let app_hidden = d.world.app(info.pid).is_some_and(|a| a.hidden);
            if !info.is_normal() || info.minimized || app_hidden {
                continue;
            }
            if d.world.sticky_windows.contains(&wid) {
                continue;
            }
            let Some(ws) = vws.workspace_of(wid) else {
                continue;
            };
            // Skip displays currently suspended (native fullscreen or non-primary native Space).
            let Some(disp_uuid) = vws.display_of(ws) else {
                continue;
            };
            if vws
                .display_state(disp_uuid)
                .is_some_and(DisplayWorkspaceState::is_suspended)
            {
                continue;
            }
            // Skip windows sitting on a native Fullscreen or non-home native Space.
            if let Some(sp) = info.space
                && vws.home_space(disp_uuid).is_some_and(|home| home != sp)
            {
                continue;
            }
            // Skip windows belonging to an app CURRENTLY injected with AxMode::TimesOut.
            let is_app_timed_out = d.world.app(info.pid).is_some_and(|a| {
                a.bundle_id.as_deref().is_some_and(|b| {
                    (b == "com.example.alpha" && app.app_timed_out[0])
                        || (b == "com.example.beta" && app.app_timed_out[1])
                })
            });
            if is_app_timed_out {
                continue;
            }
            // Skip windows actively retrying restore within their 1 s retry window.
            if d.wm
                .park_table()
                .state(wid)
                .is_some_and(|st| matches!(st, ParkState::Restoring { .. }))
            {
                continue;
            }

            if vws.is_workspace_visible(ws) {
                // Visible-workspace window must NOT be stranded at a 2 pt parking corner!
                let onscreen = displays.iter().any(|disp| {
                    let inter = info.frame.intersection(disp.visible_area);
                    inter.width() > 20.0 && inter.height() > 20.0
                });
                if !onscreen {
                    return Err(Failure::assert(
                        "visible-window-onscreen",
                        format!(
                            "visible ws {} window {wid:?} stranded off-screen at {:?} (park={:?}, displays={displays:?})",
                            ws.get(),
                            info.frame,
                            d.wm.park_table().state(wid),
                        ),
                    ));
                }
            } else {
                // Hidden-workspace non-sticky normal window must be parked.
                match d.wm.park_table().state(wid) {
                    Some(ParkState::Parked { planned, .. }) => {
                        let parked_ok = displays
                            .iter()
                            .any(|disp| parking::is_parked_at(info.frame, planned, disp));
                        if !parked_ok {
                            return Err(Failure::assert(
                                "hidden-window-parked-at-corner",
                                format!(
                                    "hidden ws {} window {wid:?} marked Parked but frame {:?} does not match {:?}",
                                    ws.get(),
                                    info.frame,
                                    planned.frame
                                ),
                            ));
                        }
                    }
                    Some(ParkState::Settling { .. }) => {}
                    other => {
                        return Err(Failure::assert(
                            "hidden-window-in-park-table",
                            format!(
                                "hidden ws {} normal window {wid:?} at {:?} is NOT in ParkTable (state={other:?})",
                                ws.get(),
                                info.frame
                            ),
                        ));
                    }
                }
            }
        }

        Ok(())
    }
}

fn main() {
    let mut tests: Vec<Box<dyn tear_host::ErasedTest>> = vec![
        Box::new(WmVirtualWsTest),
        Box::new(frame_scheduler_race::FrameSchedulerRaceTest),
        Box::new(layout_tree::LayoutTreeTest),
        Box::new(wm_anim_recovery::WmAnimRecoveryTest),
        Box::new(socket_race::SocketRaceTest),
        Box::new(wm_drags_faults::WmDragsFaultsTest),
        Box::new(wm_ghostty_tabs::WmGhosttyTabsTest),
        Box::new(wm_motion_borders::WmMotionBordersTest),
        Box::new(frames_policy::FramesPolicyTest),
        Box::new(wm_multidisplay::WmMultiDisplayTest),
        Box::new(wm_tiling_chaos::WmTilingChaosTest),
        Box::new(types_config_cmds::TypesConfigCommandsTest),
        Box::new(core_machines::CoreMachinesDirectTest),
        Box::new(close_watch_sim::CloseWatchSimTest),
        Box::new(swipe::SwipeCgEventTest),
        Box::new(swipe::SwipeMultitouchTest),
        Box::new(swipe::SwipeTransitionTest),
    ];
    #[cfg(target_os = "macos")]
    {
        tests.push(Box::new(macos_machines::MacosMachinesTest));
        tests.push(Box::new(border_panel_os::BorderPanelOsTest));
    }
    if let Err(err) = serve_tests(tests) {
        eprintln!("gary-wm tear host error: {err}");
        std::process::exit(1);
    }
}
