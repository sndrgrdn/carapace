//! Chaos Tear model combining animations ON + 4-way tree edits (vertical/horizontal/accordion,
//! move, join-with, resize, fullscreen, flatten) + mid-animation interrupts + slow/hung Electron-
//! style AX timeouts + animated 3-finger GPU swipe transitions + exact tile-frame convergence checks.

mod actions;

use std::time::Duration;

pub use actions::ChaosAction;
use gary_wm_core::event::Event;
use gary_wm_core::ports::{Apps, Displays, WindowServer};
use gary_wm_core::power::PowerEvent;
use gary_wm_core::sim::{AxMode, Driver, Fault, Item, Op, WorldConfig};
use gary_wm_core::swipe::{SwipeDeviceId, SwipeTouch, SwipeTouchId, SwipeTouchPhase};
use gary_wm_core::timer::{TimerId, TimerKind};
use gary_wm_core::virtual_ws::DisplayWorkspaceState;
use gary_wm_types::{Rect, Size};
use serde::Serialize;
use tear_host::{Choice, Failure, Host, HostCtx, Hosts, Test, TestInfo, World};

const CHAOS_BUG: &str = "chaos-skip-convergence";
const DISPLAY_MAIN: Rect = Rect::new(0.0, 0.0, 1728.0, 1117.0);
const DISPLAY_SECOND: Rect = Rect::new(1728.0, 0.0, 1440.0, 900.0);

#[derive(Clone, Debug, Default, Serialize)]
pub struct ChaosSnap {
    pub windows: usize,
    pub parked: usize,
    pub timed_out_apps: usize,
    pub overview_open: bool,
}

pub struct ChaosApp {
    driver: Driver,
    bug_enabled: bool,
    overview_open: bool,
    second_display: bool,
    app_timed_out: [bool; 2],
    app_hidden: [bool; 2],
    refuses_resize_ids: Vec<gary_wm_types::WindowId>,
    min_size_ids: Vec<gary_wm_types::WindowId>,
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
    let limit = d.world.now.saturating_add(Duration::from_secs(15));
    let mut steps = 0usize;
    while !is_quiet(d) && d.world.now <= limit && steps < 5000 && d.deliver() {
        steps += 1;
        if let Err(v) = d.wm.check_invariants() {
            return Err(Failure::assert(
                "chaos-invariants-mid-step",
                format!("invariant violated mid-settle at step {steps}: {v:?}"),
            ));
        }
    }
    Ok(())
}

fn advance_past_tiler_scan(d: &mut Driver) -> Result<(), Failure> {
    let until = d.world.now.saturating_add(Duration::from_millis(5600));
    let mut steps = 0usize;
    while d.world.now < until && steps < 2000 && d.deliver() {
        steps += 1;
        if let Err(v) = d.wm.check_invariants() {
            return Err(Failure::assert(
                "chaos-invariants-tiler-scan",
                format!("invariant violated during TilerScan recovery: {v:?}"),
            ));
        }
    }
    settle_driver(d)
}

const CFG: &str = "\
workspaces = 4
[gaps]
inner = 8
outer = { top = 8, bottom = 8, left = 8, right = 8 }
[animations]
enabled = true
duration-ms = 150
[swipe]
enabled = true
fingers = 3
natural = true
animate = true
[borders]
width = 2
";

const CFG_ALT: &str = "\
workspaces = 4
[gaps]
inner = 14
outer = { top = 12, bottom = 12, left = 12, right = 12 }
[animations]
enabled = false
[swipe]
enabled = true
fingers = 3
natural = true
animate = true
[borders]
width = 3
";

impl ChaosApp {
    fn open_fresh(bug_enabled: bool) -> Result<Self, Failure> {
        let mut driver = Driver::new(WorldConfig {
            displays: vec![DISPLAY_MAIN],
            trusted: true,
            ..WorldConfig::default()
        });
        driver.world.apply(Op::WriteConfig(CFG.into()));
        driver.world.apply(Op::GrantScreenCapture);
        driver
            .world
            .apply(Op::LaunchApp(Some("com.example.superego".into())));
        driver
            .world
            .apply(Op::LaunchApp(Some("com.example.opencode".into())));
        driver
            .world
            .apply(Op::OpenWindow(0, Rect::new(8.0, 40.0, 800.0, 500.0)));
        driver
            .world
            .apply(Op::OpenWindow(1, Rect::new(8.0, 550.0, 800.0, 500.0)));
        driver.launch();
        settle_driver(&mut driver)?;
        Ok(Self {
            driver,
            bug_enabled,
            overview_open: false,
            second_display: false,
            app_timed_out: [false, false],
            app_hidden: [false, false],
            refuses_resize_ids: Vec::new(),
            min_size_ids: Vec::new(),
        })
    }

    fn snap(&self) -> ChaosSnap {
        ChaosSnap {
            windows: self.driver.world.window_ids_sorted().len(),
            parked: self.driver.wm.park_table().active_placements().count(),
            timed_out_apps: self.app_timed_out.iter().filter(|&&b| b).count(),
            overview_open: self.overview_open,
        }
    }

    fn send_swipe_frames(&mut self, ids: [SwipeTouchId; 3], steps: u16, dx_step: f64) {
        for step in 0..steps {
            self.driver
                .world
                .apply(Op::Advance(Duration::from_millis(12)));
            let dx = f64::from(step) * dx_step;
            let touches = ids
                .iter()
                .enumerate()
                .map(|(i, &id)| SwipeTouch {
                    id,
                    x: (0.50 + dx).clamp(0.05, 0.95),
                    y: 0.50 + (i as f64) * 0.02,
                    phase: SwipeTouchPhase::Active,
                    resting: false,
                })
                .collect();
            self.driver.input(Event::SwipeFrame {
                device: SwipeDeviceId(1),
                touches,
            });
            let _ = self.driver.deliver();
        }
    }

    fn end_swipe(&mut self, ids: [SwipeTouchId; 3]) {
        self.driver
            .world
            .apply(Op::Advance(Duration::from_millis(12)));
        let touches = ids
            .iter()
            .map(|&id| SwipeTouch {
                id,
                x: 0.5,
                y: 0.5,
                phase: SwipeTouchPhase::Ended,
                resting: false,
            })
            .collect();
        self.driver.input(Event::SwipeFrame {
            device: SwipeDeviceId(1),
            touches,
        });
    }

    fn sleep_wake(&mut self) -> Result<(), Failure> {
        self.driver.world.displays_asleep = true;
        self.driver.input(Event::Power(PowerEvent::WillSleep));
        settle_driver(&mut self.driver)?;
        self.driver.world.displays_asleep = false;
        self.driver.input(Event::Power(PowerEvent::DidWake));
        Ok(())
    }

    fn send_animated_swipe(&mut self, right: bool, abort_mid: bool) -> Result<(), Failure> {
        let sign = if right { 1.0 } else { -1.0 };
        let ids = [SwipeTouchId(10), SwipeTouchId(11), SwipeTouchId(12)];
        self.send_swipe_frames(ids, if abort_mid { 7 } else { 12 }, 0.018 * sign);
        if abort_mid {
            self.driver.command("workspace 1");
            return settle_driver(&mut self.driver);
        }
        self.end_swipe(ids);
        settle_driver(&mut self.driver)
    }

    fn apply_action(&mut self, action: ChaosAction) -> Result<ChaosSnap, Failure> {
        let drop_was_armed = self.driver.world.drop_next_armed();
        let mut tiler_scanned = false;
        match action {
            ChaosAction::OpenWindow { app } => {
                self.driver
                    .world
                    .apply(Op::OpenWindow(app, Rect::new(100.0, 100.0, 600.0, 500.0)));
            }
            ChaosAction::CloseWindow { idx } => {
                let ids = self.driver.world.window_ids_sorted();
                if let Some(&wid) = ids.get(idx) {
                    self.refuses_resize_ids.retain(|&id| id != wid);
                    self.min_size_ids.retain(|&id| id != wid);
                }
                self.driver.world.apply(Op::CloseWindow(idx));
            }
            ChaosAction::LayoutVertical => {
                self.driver.command("layout vertical");
            }
            ChaosAction::LayoutHorizontal => {
                self.driver.command("layout horizontal");
            }
            ChaosAction::LayoutAccordion => {
                self.driver.command("layout accordion");
            }
            ChaosAction::LayoutTiles => {
                self.driver.command("layout tiles");
            }
            ChaosAction::MoveDir { dir } => {
                self.driver.command(&format!("move {}", dir.word()));
            }
            ChaosAction::JoinDir { dir } => {
                self.driver.command(&format!("join-with {}", dir.word()));
            }
            ChaosAction::FocusDir { dir } => {
                self.driver.command(&format!("focus {}", dir.word()));
            }
            ChaosAction::Resize { grow } => {
                self.driver.command(if grow {
                    "resize smart +80"
                } else {
                    "resize smart -80"
                });
            }
            ChaosAction::ToggleFullscreen => {
                self.driver.command("fullscreen");
            }
            ChaosAction::ToggleFloating { idx } => {
                let ids = self.driver.world.window_ids_sorted();
                if let Some(&wid) = ids.get(idx) {
                    self.driver
                        .command(&format!("layout --window-id {} floating tiling", wid.get()));
                }
            }
            ChaosAction::BalanceSizes => {
                self.driver.command("balance-sizes");
            }
            ChaosAction::FlattenTree => {
                self.driver.command("flatten-workspace-tree");
            }
            ChaosAction::SwitchWorkspace { ws } => {
                self.driver.command(&format!("workspace {ws}"));
            }
            ChaosAction::MoveWindowToWs { idx, ws, follow } => {
                let ids = self.driver.world.window_ids_sorted();
                if let Some(&wid) = ids.get(idx) {
                    let flag = if follow { " --follow" } else { "" };
                    self.driver.command(&format!(
                        "move-window-to-workspace --window-id {}{flag} {ws}",
                        wid.get()
                    ));
                }
            }
            ChaosAction::MidAnimMove { dir } => {
                self.driver.command("layout vertical");
                let _ = self.driver.deliver();
                let _ = self.driver.deliver();
                self.driver.command(&format!("move {}", dir.word()));
            }
            ChaosAction::MidAnimAxTimeout { app } => {
                self.driver.command("layout vertical");
                settle_driver(&mut self.driver)?;
                self.driver.command("move right");
                // Step 2 display frames so windows move partway through the 150ms spring, then
                // stall `app` so its final FramePass gets skipped with the stale mid-anim frame!
                let _ = self.driver.deliver();
                let _ = self.driver.deliver();
                if app < self.app_timed_out.len() {
                    self.app_timed_out[app] = true;
                }
                self.driver
                    .world
                    .apply(Op::Inject(Fault::AppAx(app, AxMode::TimesOut)));
                settle_driver(&mut self.driver)?;
                // Now recover the app and let TilerScan rescue any skipped frame!
                if app < self.app_timed_out.len() {
                    self.app_timed_out[app] = false;
                }
                self.driver
                    .world
                    .apply(Op::Inject(Fault::AppAx(app, AxMode::Responsive)));
                advance_past_tiler_scan(&mut self.driver)?;
                tiler_scanned = true;
            }
            ChaosAction::SetAxTimeout { app, timed_out } => {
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
                    advance_past_tiler_scan(&mut self.driver)?;
                    tiler_scanned = true;
                }
            }
            ChaosAction::ToggleMinSize { idx } => {
                let ids = self.driver.world.window_ids_sorted();
                if let Some(&wid) = ids.get(idx) {
                    if let Some(pos) = self.min_size_ids.iter().position(|&id| id == wid) {
                        self.min_size_ids.remove(pos);
                        self.driver
                            .world
                            .apply(Op::Inject(Fault::MinimumSize(idx, Size::ZERO)));
                    } else {
                        self.min_size_ids.push(wid);
                        self.driver
                            .world
                            .apply(Op::Inject(Fault::MinimumSize(idx, Size::new(500.0, 400.0))));
                    }
                    self.driver.command("retile");
                }
            }
            ChaosAction::ToggleRefusesResize { idx } => {
                let ids = self.driver.world.window_ids_sorted();
                if let Some(&wid) = ids.get(idx)
                    && !self.refuses_resize_ids.contains(&wid)
                {
                    self.refuses_resize_ids.push(wid);
                    self.driver
                        .world
                        .apply(Op::Inject(Fault::RefusesResize(idx)));
                }
            }
            ChaosAction::AnimatedSwipe { right, abort_mid } => {
                self.send_animated_swipe(right, abort_mid)?;
            }
            ChaosAction::AppSelfMutatesFrame { idx } => {
                self.driver
                    .world
                    .apply(Op::MoveWindow(idx, Rect::new(40.0, 220.0, 910.0, 610.0)));
            }
            ChaosAction::ToggleSecondDisplay { connected } => {
                self.second_display = connected;
                let cur = self.driver.world.displays().map_or(0, |d| d.len());
                if connected && cur < 2 {
                    self.driver.world.apply(Op::ConnectDisplay(DISPLAY_SECOND));
                } else if !connected && cur > 1 {
                    self.driver.world.apply(Op::DisconnectDisplay(1));
                }
            }
            ChaosAction::MidAnimSwitchWithTimeout { ws } => {
                self.driver.command("layout vertical");
                let _ = self.driver.deliver();
                self.driver.command(&format!("workspace {ws}"));
                let _ = self.driver.deliver();
                self.app_timed_out[1] = true;
                self.driver
                    .world
                    .apply(Op::Inject(Fault::AppAx(1, AxMode::TimesOut)));
                settle_driver(&mut self.driver)?;
                self.driver.command("workspace 1");
                settle_driver(&mut self.driver)?;
                self.app_timed_out[1] = false;
                self.driver
                    .world
                    .apply(Op::Inject(Fault::AppAx(1, AxMode::Responsive)));
                advance_past_tiler_scan(&mut self.driver)?;
                tiler_scanned = true;
            }
            ChaosAction::MidSwipeInterrupt { kind } => {
                let ids = [SwipeTouchId(20), SwipeTouchId(21), SwipeTouchId(22)];
                self.send_swipe_frames(ids, 6, -0.02);
                match kind {
                    0 => {
                        self.overview_open = true;
                        self.driver.world.apply(Op::MissionControl(true));
                        settle_driver(&mut self.driver)?;
                        self.overview_open = false;
                        self.driver.world.apply(Op::MissionControl(false));
                        if self.driver.wm.coordinator().overview_active() {
                            advance_past_tiler_scan(&mut self.driver)?;
                        }
                    }
                    1 => self.driver.world.apply(Op::Inject(Fault::RestartDock)),
                    _ => self.sleep_wake()?,
                }
                self.end_swipe(ids);
            }
            ChaosAction::MidAnimReloadConfig { alt } => {
                self.driver.command("layout vertical");
                let _ = self.driver.deliver();
                self.driver
                    .world
                    .apply(Op::WriteConfig(if alt { CFG_ALT } else { CFG }.into()));
                self.driver.command("reload-config");
            }
            ChaosAction::NativeFullscreen { idx, enter } => {
                self.driver.world.apply(Op::Fullscreen(idx, enter))
            }
            ChaosAction::ActivateApp { app } => self.driver.world.apply(Op::ActivateApp(app)),
            ChaosAction::RestartDock => self.driver.world.apply(Op::Inject(Fault::RestartDock)),
            ChaosAction::HideApp { app, hidden } => {
                if app < self.app_hidden.len() {
                    self.app_hidden[app] = hidden;
                }
                self.driver.world.apply(Op::HideApp(app, hidden));
            }
            ChaosAction::MinimizeWindow { idx, minimized } => {
                self.driver.world.apply(Op::Minimize(idx, minimized))
            }
            ChaosAction::DropNextNotification => self
                .driver
                .world
                .apply(Op::Inject(Fault::DropNextNotification)),
            ChaosAction::MissionControl { open } => {
                self.overview_open = open;
                self.driver.world.apply(Op::MissionControl(open));
                if !open && self.driver.wm.coordinator().overview_active() {
                    advance_past_tiler_scan(&mut self.driver)?;
                    tiler_scanned = true;
                }
            }
            ChaosAction::SleepWake => self.sleep_wake()?,
            ChaosAction::Retile => {
                self.driver.command("retile");
            }
        }
        settle_driver(&mut self.driver)?;
        if drop_was_armed && !self.driver.world.drop_next_armed() && !tiler_scanned {
            advance_past_tiler_scan(&mut self.driver)?;
        }
        Ok(self.snap())
    }
}

pub struct ChaosHost;

impl Host for ChaosHost {
    type App = ChaosApp;
    type Action = ChaosAction;
    type Reply = ChaosSnap;
    type Snap = ChaosSnap;

    fn open(&self, ctx: &HostCtx) -> Result<ChaosApp, Failure> {
        ChaosApp::open_fresh(ctx.bug.as_deref() == Some(CHAOS_BUG))
    }

    fn act(
        &self,
        app: &mut ChaosApp,
        action: ChaosAction,
        _ctx: &HostCtx,
    ) -> Result<ChaosSnap, Failure> {
        app.apply_action(action)
    }

    fn observe(&self, app: &ChaosApp, _ctx: &HostCtx) -> Option<ChaosSnap> {
        Some(app.snap())
    }
}

pub struct WmTilingChaosTest;

impl Test for WmTilingChaosTest {
    type State = ();
    type Action = ChaosAction;

    fn info(&self) -> TestInfo {
        TestInfo {
            id: "wm-tiling-chaos".to_owned(),
            description: Some(
                "Animations ON + 4-way layout/move/join/resize + mid-anim AX timeouts + animated swipes + exact tile-frame convergence"
                    .to_owned(),
            ),
            max_steps: Some(25),
            bug: Some(CHAOS_BUG.to_owned()),
            services: None,
            hosts: vec!["chaos".to_owned()],
            concurrency: None,
            allow_pending: None,
            processes: None,
            cover: None,
        }
    }

    fn hosts(&self) -> Hosts {
        Hosts::new().host("chaos", ChaosHost)
    }

    fn state(&self) {}

    fn choices(&self, w: &World<'_, ()>) -> Vec<Choice<ChaosAction>> {
        let app = w.app::<ChaosApp>("chaos");
        actions::build_choices(
            app.driver.world.window_ids_sorted().len(),
            app.app_timed_out,
            app.app_hidden,
            app.second_display,
            app.overview_open,
        )
    }

    fn act(&self, w: &mut World<'_, ()>, action: ChaosAction) -> Result<(), Failure> {
        w.send("chaos", action);
        Ok(())
    }

    fn check(&self, w: &World<'_, ()>) -> Result<(), Failure> {
        let app = w.app::<ChaosApp>("chaos");
        let d = &app.driver;

        if app.bug_enabled && d.world.window_ids_sorted().len() >= 2 {
            return Err(Failure::assert(
                "planted-bug",
                "planted chaos bug active with >= 2 windows",
            ));
        }

        if let Err(v) = d.wm.check_invariants() {
            return Err(Failure::assert("chaos-invariants", format!("{v:?}")));
        }

        if !is_quiet(d) {
            return Ok(());
        }

        // Swipe overlay curtain must never remain stuck visible once settled.
        if d.wm.swipe_overlay_visible() {
            return Err(Failure::assert(
                "swipe-overlay-not-stuck",
                "swipe transition overlay still visible after settle",
            ));
        }

        let paused = !d.wm.enablement().is_enabled()
            || app.overview_open
            || d.wm.sleep_wake().is_layout_suspended();
        let displays = d.world.displays().unwrap_or_default();
        if paused || displays.is_empty() || d.world.displays_asleep || d.world.screen_locked {
            return Ok(());
        }

        // Strict tile-frame convergence check: every visible, tiled, responsive, resizable window
        // without an active min-size clamp MUST match its expected layout rect within 2.5 pt!
        let vws = d.wm.virtual_workspaces();
        for wid in d.world.window_ids_sorted() {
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
            let Some(ws_num) = vws.workspace_of(wid) else {
                continue;
            };
            let Some(disp_uuid) = vws.display_of(ws_num) else {
                continue;
            };
            if vws
                .display_state(disp_uuid)
                .is_some_and(DisplayWorkspaceState::is_suspended)
            {
                continue;
            }
            let is_app_timed_out = d.world.app(info.pid).is_some_and(|a| {
                a.bundle_id.as_deref().is_some_and(|b| {
                    (b == "com.example.superego" && app.app_timed_out[0])
                        || (b == "com.example.opencode" && app.app_timed_out[1])
                })
            });
            if is_app_timed_out {
                continue;
            }
            if !vws.is_workspace_visible(ws_num) {
                // Hidden-workspace responsive, non-exempt, non-native-fullscreen window must be parked!
                let native_fs = displays
                    .iter()
                    .find(|disp| disp.uuid == *disp_uuid)
                    .is_some_and(|disp| disp.current.is_some() && info.space != disp.current);
                if !native_fs
                    && !d.wm.park_table().is_exempt(wid)
                    && !app.refuses_resize_ids.contains(&wid)
                    && !d.wm.park_table().is_parked_or_settling(wid)
                {
                    return Err(Failure::assert(
                        "hidden-window-is-parked",
                        format!(
                            "hidden window {wid:?} on ws {} is NOT parked: live={:?}, park={:?}",
                            ws_num.get(),
                            info.frame,
                            d.wm.park_table().state(wid),
                        ),
                    ));
                }
                continue;
            }
            if d.wm.coordinator().is_floating(wid) != Some(false) {
                continue;
            }
            if app.refuses_resize_ids.contains(&wid) || app.min_size_ids.contains(&wid) {
                continue;
            }
            let Some(ws) = d.wm.coordinator().workspace(ws_num) else {
                continue;
            };
            let Some(&expected) = ws.layout_arc().frames.get(&wid) else {
                continue;
            };
            if !info.frame.is_close(expected, 2.5) {
                return Err(Failure::assert(
                    "exact-tile-convergence",
                    format!(
                        "visible tiled window {wid:?} on ws {} did not converge: live={:?}, expected={:?}, park={:?}",
                        ws_num.get(),
                        info.frame,
                        expected,
                        d.wm.park_table().state(wid),
                    ),
                ));
            }
        }

        Ok(())
    }
}
