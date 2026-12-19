//! Stateless Tear model hammering Ghostty's 3-cycle native tab handoff (`Tile::Held`,
//! `Departing`, `TabRelease` timers) combined with workspace switches, parking, rules,
//! minimize, hide, close, and rapid tab creation at identical frames!

use std::time::Duration;

use gary_wm_core::event::{Event, SkyEvent, SkyKind};
use gary_wm_core::ports::{Apps, Displays, WindowServer};
use gary_wm_core::sim::{Driver, Item, Op, WorldConfig};
use gary_wm_core::timer::{TimerId, TimerKind};
use gary_wm_types::Rect;
use serde::{Deserialize, Serialize};
use tear_host::{Choice, Failure, Host, HostCtx, Hosts, Test, TestInfo, World};

const TABS_BUG: &str = "ghostty-tab-bug";
const DISPLAY_MAIN: Rect = Rect::new(0.0, 0.0, 1512.0, 982.0);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TabsAction {
    /// Open a Ghostty window at the EXACT frame of an existing window (triggers tab handoff!).
    OpenTabOnWindow {
        host_idx: usize,
    },
    /// Open a fresh standalone Ghostty window at a distinct frame.
    OpenFreshGhostty,
    /// Open a second app's window (e.g. Safari/normal 1-cycle tab app) at an existing frame or fresh.
    OpenTabOtherApp {
        host_idx: usize,
    },
    /// Hide a single window via SkyLight WindowHide (how macOS native tab switching hides inactive tabs!).
    HideWindow {
        idx: usize,
    },
    /// Unhide a single window via SkyLight WindowUnhide.
    UnhideWindow {
        idx: usize,
    },
    /// Close a window (triggers Departing / TabRelease / takeover!).
    CloseWindow {
        idx: usize,
    },
    MinimizeWindow {
        idx: usize,
        minimized: bool,
    },
    SwitchWorkspace {
        ws: u32,
    },
    MoveWindowToWs {
        idx: usize,
        ws: u32,
    },
    ToggleFloating {
        idx: usize,
    },
    /// Advance 600 ms (mid-1s TabRelease hold!).
    Step600ms,
    /// Advance 1200 ms (crosses one TabRelease settle cycle!).
    Step1200ms,
    /// Full settle until quiet!
    SettleAll,
    Retile,
    /// Open 2-3 newcomers of the same PID onto one tiled host, wait for `Tile::Held`,
    /// then minimize/relocate/close/float/hide the host while all newcomers are co-held.
    BurstCoHeldTabs {
        host_idx: usize,
        newcomers: u8,
        host_op: u8,
    },
    /// Arm `FocusTracker::RefocusState::WaitingTabRelease` on a minimized departing host,
    /// then run `move-window-to-workspace` (`Follow::Stay`) on it.
    RelocateMinimizedDeparting,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct TabsSnap {
    pub windows: usize,
    pub parked: usize,
    pub busy: bool,
}

pub struct TabsApp {
    driver: Driver,
    bug_enabled: bool,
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

fn step_for(d: &mut Driver, dur: Duration) -> Result<(), Failure> {
    let until = d.world.now.saturating_add(dur);
    let mut steps = 0usize;
    while d.world.now < until && steps < 1000 {
        let next_due = d.world.outbox.iter().map(|p| p.due).min();
        if next_due.is_none_or(|due| due > until) {
            d.world.advance(until.saturating_since(d.world.now));
            break;
        }
        if !d.deliver() {
            break;
        }
        steps += 1;
        if let Err(v) = d.wm.check_invariants() {
            return Err(Failure::assert(
                "tabs-wm-invariants-mid-step",
                format!("invariant violated at step {steps}: {v:?}"),
            ));
        }
    }
    if let Err(v) = d.wm.check_invariants() {
        return Err(Failure::assert(
            "tabs-wm-invariants",
            format!("invariant violated: {v:?}"),
        ));
    }
    Ok(())
}

fn settle_all(d: &mut Driver) -> Result<(), Failure> {
    let limit = d.world.now.saturating_add(Duration::from_secs(12));
    let mut steps = 0usize;
    while !is_quiet(d) && d.world.now <= limit && steps < 4000 && d.deliver() {
        steps += 1;
        if let Err(v) = d.wm.check_invariants() {
            return Err(Failure::assert(
                "tabs-wm-invariants-settle",
                format!("invariant violated mid-settle at step {steps}: {v:?}"),
            ));
        }
    }
    Ok(())
}

const TABS_CFG: &str = "\
workspaces = 3
[animations]
enabled = true
[[rules]]
app-id = 'com.mitchellh.ghostty'
run = ['move-window-to-workspace 2']
";

impl TabsApp {
    fn open_fresh(bug_enabled: bool) -> Result<Self, Failure> {
        if let Err(e) = gary_wm_config::Config::parse(TABS_CFG) {
            return Err(Failure::assert("valid-tabs-cfg", format!("{e:?}")));
        }
        let mut driver = Driver::new(WorldConfig {
            displays: vec![DISPLAY_MAIN],
            trusted: true,
            ..WorldConfig::default()
        });
        driver.world.apply(Op::WriteConfig(TABS_CFG.into()));
        driver
            .world
            .apply(Op::LaunchApp(Some("com.mitchellh.ghostty".into())));
        driver
            .world
            .apply(Op::LaunchApp(Some("com.apple.Safari".into())));
        driver.launch();
        settle_all(&mut driver)?;
        Ok(Self {
            driver,
            bug_enabled,
        })
    }

    fn snap(&self) -> TabsSnap {
        TabsSnap {
            windows: self.driver.world.window_ids_sorted().len(),
            parked: self.driver.wm.park_table().active_placements().count(),
            busy: self.driver.wm.phase().is_busy(),
        }
    }

    fn apply_action(&mut self, action: TabsAction) -> Result<TabsSnap, Failure> {
        match action {
            TabsAction::OpenTabOnWindow { host_idx } => {
                let ids = self.driver.world.window_ids_sorted();
                let frame = ids
                    .get(host_idx)
                    .and_then(|&w| self.driver.world.window(w).ok().flatten())
                    .map_or(Rect::new(8.0, 41.0, 1496.0, 863.0), |i| i.frame);
                self.driver.world.apply(Op::OpenWindow(0, frame));
                step_for(&mut self.driver, Duration::from_millis(50))?;
            }
            TabsAction::OpenFreshGhostty => {
                self.driver
                    .world
                    .apply(Op::OpenWindow(0, Rect::new(120.0, 120.0, 600.0, 400.0)));
                step_for(&mut self.driver, Duration::from_millis(50))?;
            }
            TabsAction::OpenTabOtherApp { host_idx } => {
                let ids = self.driver.world.window_ids_sorted();
                let frame = ids
                    .get(host_idx)
                    .and_then(|&w| self.driver.world.window(w).ok().flatten())
                    .map_or(Rect::new(100.0, 100.0, 700.0, 500.0), |i| i.frame);
                self.driver.world.apply(Op::OpenWindow(1, frame));
                step_for(&mut self.driver, Duration::from_millis(50))?;
            }
            TabsAction::HideWindow { idx } => {
                let ids = self.driver.world.window_ids_sorted();
                if let Some(&wid) = ids.get(idx)
                    && let Ok(Some(info)) = self.driver.world.window(wid)
                {
                    self.driver.input(Event::WindowServer(SkyEvent {
                        kind: SkyKind::WindowHide,
                        window: Some(wid),
                        pid: Some(info.pid),
                        space: info.space,
                    }));
                }
                step_for(&mut self.driver, Duration::from_millis(50))?;
            }
            TabsAction::UnhideWindow { idx } => {
                let ids = self.driver.world.window_ids_sorted();
                if let Some(&wid) = ids.get(idx)
                    && let Ok(Some(info)) = self.driver.world.window(wid)
                {
                    self.driver.input(Event::WindowServer(SkyEvent {
                        kind: SkyKind::WindowUnhide,
                        window: Some(wid),
                        pid: Some(info.pid),
                        space: info.space,
                    }));
                }
                step_for(&mut self.driver, Duration::from_millis(50))?;
            }
            TabsAction::CloseWindow { idx } => {
                self.driver.world.apply(Op::CloseWindow(idx));
                step_for(&mut self.driver, Duration::from_millis(50))?;
            }
            TabsAction::MinimizeWindow { idx, minimized } => {
                self.driver.world.apply(Op::Minimize(idx, minimized));
                step_for(&mut self.driver, Duration::from_millis(50))?;
            }
            TabsAction::SwitchWorkspace { ws } => {
                self.driver.command(&format!("workspace {ws}"));
                step_for(&mut self.driver, Duration::from_millis(80))?;
            }
            TabsAction::MoveWindowToWs { idx, ws } => {
                let ids = self.driver.world.window_ids_sorted();
                if let Some(&wid) = ids.get(idx) {
                    self.driver.command(&format!(
                        "move-window-to-workspace --window-id {} {ws}",
                        wid.get()
                    ));
                }
                step_for(&mut self.driver, Duration::from_millis(80))?;
            }
            TabsAction::ToggleFloating { idx } => {
                let ids = self.driver.world.window_ids_sorted();
                if let Some(&wid) = ids.get(idx) {
                    self.driver
                        .command(&format!("layout --window-id {} floating", wid.get()));
                }
                step_for(&mut self.driver, Duration::from_millis(50))?;
            }
            TabsAction::Step600ms => {
                step_for(&mut self.driver, Duration::from_millis(600))?;
            }
            TabsAction::Step1200ms => {
                step_for(&mut self.driver, Duration::from_millis(1200))?;
            }
            TabsAction::SettleAll => {
                settle_all(&mut self.driver)?;
            }
            TabsAction::Retile => {
                self.driver.command("retile");
                step_for(&mut self.driver, Duration::from_millis(50))?;
            }
            TabsAction::BurstCoHeldTabs {
                host_idx,
                newcomers,
                host_op,
            } => {
                let ids = self.driver.world.window_ids_sorted();
                let tiled_hosts: Vec<_> = ids
                    .iter()
                    .copied()
                    .filter(|&w| self.driver.wm.coordinator().workspace_of(w).is_some())
                    .collect();
                if let Some(&host) = tiled_hosts.get(host_idx % tiled_hosts.len().max(1))
                    && let Ok(Some(info)) = self.driver.world.window(host)
                {
                    let app_idx = self
                        .driver
                        .world
                        .user_apps()
                        .iter()
                        .position(|&p| p == info.pid)
                        .unwrap_or(0);
                    let count = usize::from(newcomers.clamp(2, 3));
                    let avail = 8usize.saturating_sub(self.driver.world.window_ids_sorted().len());
                    for _ in 0..count.min(avail) {
                        self.driver.world.apply(Op::OpenWindow(app_idx, info.frame));
                    }
                    // Deliver just enough for AxOp::Classify (~5ms) so newcomers enter Tile::Held
                    // while still well inside the 1000ms TAB_HANDOFF_SETTLE window.
                    step_for(&mut self.driver, Duration::from_millis(20))?;
                    let cur_ids = self.driver.world.window_ids_sorted();
                    if let Some(pos) = cur_ids.iter().position(|&w| w == host) {
                        match host_op % 5 {
                            0 => self.driver.world.apply(Op::Minimize(pos, true)),
                            1 => {
                                let cur_ws = self
                                    .driver
                                    .wm
                                    .virtual_workspaces()
                                    .workspace_of(host)
                                    .map_or(1, |w| w.get());
                                let target_ws = if cur_ws == 1 { 2 } else { 1 };
                                self.driver.command(&format!(
                                    "move-window-to-workspace --window-id {} {target_ws}",
                                    host.get()
                                ));
                            }
                            2 => self.driver.world.apply(Op::CloseWindow(pos)),
                            3 => {
                                self.driver.command(&format!(
                                    "layout --window-id {} floating",
                                    host.get()
                                ));
                            }
                            _ => {
                                self.driver.input(Event::WindowServer(SkyEvent {
                                    kind: SkyKind::WindowHide,
                                    window: Some(host),
                                    pid: Some(info.pid),
                                    space: info.space,
                                }));
                            }
                        }
                    }
                    step_for(&mut self.driver, Duration::from_millis(120))?;
                }
            }
            TabsAction::RelocateMinimizedDeparting => {
                // Ensure a focused visible tiled window exists with a sibling so FocusTracker arms
                // WaitingTabRelease when the host minimizes while a same-PID newcomer is classifying.
                settle_all(&mut self.driver)?;
                let mut ids = self.driver.world.window_ids_sorted();
                let cur_ws = self
                    .driver
                    .wm
                    .virtual_workspaces()
                    .focused_workspace()
                    .map_or(1, |w| w.get());
                let tiled_on_cur: Vec<_> = ids
                    .iter()
                    .copied()
                    .filter(|&w| {
                        self.driver
                            .wm
                            .coordinator()
                            .workspace_of(w)
                            .is_some_and(|ws| ws.get() == cur_ws)
                    })
                    .collect();
                if tiled_on_cur.len() < 2 && ids.len() < 6 {
                    self.driver
                        .world
                        .apply(Op::OpenWindow(1, Rect::new(40.0, 60.0, 500.0, 400.0)));
                    self.driver
                        .world
                        .apply(Op::OpenWindow(1, Rect::new(600.0, 60.0, 500.0, 400.0)));
                    settle_all(&mut self.driver)?;
                    ids = self.driver.world.window_ids_sorted();
                }
                let focused = WindowServer::focused_window(&self.driver.world);
                if let Some(host) = focused
                    && let Some(host_ws) = self.driver.wm.coordinator().workspace_of(host)
                    && self
                        .driver
                        .wm
                        .virtual_workspaces()
                        .is_workspace_visible(host_ws)
                    && ids
                        .iter()
                        .filter(|&&w| self.driver.wm.coordinator().workspace_of(w) == Some(host_ws))
                        .count()
                        >= 2
                    && let Ok(Some(info)) = self.driver.world.window(host)
                    && let Some(pos) = ids.iter().position(|&w| w == host)
                {
                    let app_idx = self
                        .driver
                        .world
                        .user_apps()
                        .iter()
                        .position(|&p| p == info.pid)
                        .unwrap_or(0);
                    // Open same-PID newcomer at host's exact frame, advance only 2ms so WindowCreate
                    // puts newcomer into Tracked::Classifying (AX reply is at 5ms).
                    self.driver.world.apply(Op::OpenWindow(app_idx, info.frame));
                    step_for(&mut self.driver, Duration::from_millis(2))?;
                    // Re-claim focus on `host` before minimizing so FocusTracker arms WaitingTabRelease.
                    self.driver.command(&format!(
                        "move-window-to-workspace --follow --window-id {} {}",
                        host.get(),
                        host_ws.get()
                    ));
                    self.driver.world.apply(Op::Minimize(pos, true));
                    step_for(&mut self.driver, Duration::from_millis(2))?;
                    let was_departing = self
                        .driver
                        .wm
                        .coordinator()
                        .departing_deadline(host)
                        .is_some();
                    // Now relocate the minimized departing host via implicit focused window (`Follow::Stay`,
                    // no `--window-id`) while `focus.pending` still points at `host` and `WaitingTabRelease`
                    // is armed!
                    let target_ws = if host_ws.get() == 1 { 2 } else { 1 };
                    let cmd_id = self
                        .driver
                        .command(&format!("move-window-to-workspace {target_ws}"));
                    if !was_departing {
                        return Err(Failure::assert(
                            "relocate-precondition-departing",
                            format!("expected host {host} to be departing before relocate"),
                        ));
                    }
                    if self
                        .driver
                        .wm
                        .coordinator()
                        .departing_deadline(host)
                        .is_some()
                    {
                        return Err(Failure::assert(
                            "relocate-clears-departing",
                            format!(
                                "departing host {host} stayed departing after relocate (reply={:?}, phase={:?}, ws={:?})",
                                self.driver.reply(cmd_id),
                                self.driver.wm.phase(),
                                self.driver.wm.virtual_workspaces().workspace_of(host),
                            ),
                        ));
                    }
                    if let Err(v) = self.driver.wm.check_invariants() {
                        return Err(Failure::assert(
                            "relocate-departing-invariants",
                            format!(
                                "invariant broken immediately after move-window-to-workspace: {v:?}"
                            ),
                        ));
                    }
                    step_for(&mut self.driver, Duration::from_millis(400))?;
                }
            }
        }
        Ok(self.snap())
    }
}

pub struct TabsHost;

impl Host for TabsHost {
    type App = TabsApp;
    type Action = TabsAction;
    type Reply = TabsSnap;
    type Snap = TabsSnap;

    fn open(&self, ctx: &HostCtx) -> Result<TabsApp, Failure> {
        TabsApp::open_fresh(ctx.bug.as_deref() == Some(TABS_BUG))
    }

    fn act(
        &self,
        app: &mut TabsApp,
        action: TabsAction,
        _ctx: &HostCtx,
    ) -> Result<TabsSnap, Failure> {
        app.apply_action(action)
    }

    fn observe(&self, app: &TabsApp, _ctx: &HostCtx) -> Option<TabsSnap> {
        Some(app.snap())
    }
}

pub struct WmGhosttyTabsTest;

impl Test for WmGhosttyTabsTest {
    type State = ();
    type Action = TabsAction;

    fn info(&self) -> TestInfo {
        TestInfo {
            id: "wm-ghostty-tabs".to_owned(),
            description: Some(
                "Ghostty 3-cycle native tab handoff, rules, hide/unhide, and workspace-switch race model"
                    .to_owned(),
            ),
            max_steps: Some(25),
            bug: Some(TABS_BUG.to_owned()),
            services: None,
            hosts: vec!["tabs".to_owned()],
            concurrency: None,
            allow_pending: None,
            processes: None,
            cover: None,
        }
    }

    fn hosts(&self) -> Hosts {
        Hosts::new().host("tabs", TabsHost)
    }

    fn state(&self) {}

    fn choices(&self, w: &World<'_, ()>) -> Vec<Choice<TabsAction>> {
        let app = w.app::<TabsApp>("tabs");
        let n = app.driver.world.window_ids_sorted().len();
        let mut c = Vec::new();

        if n < 6 {
            c.push(Choice::exact(TabsAction::OpenFreshGhostty).weight(3));
            c.push(Choice::exact(TabsAction::OpenTabOtherApp { host_idx: 0 }).weight(2));
            for idx in 0..n.min(3) {
                c.push(Choice::exact(TabsAction::OpenTabOnWindow { host_idx: idx }).weight(3));
            }
        }
        if n > 0 {
            for idx in 0..n.min(3) {
                c.push(Choice::exact(TabsAction::HideWindow { idx }).weight(2));
                c.push(Choice::exact(TabsAction::UnhideWindow { idx }).weight(2));
                c.push(Choice::exact(TabsAction::CloseWindow { idx }).weight(2));
                c.push(Choice::exact(TabsAction::MinimizeWindow {
                    idx,
                    minimized: true,
                }));
                c.push(Choice::exact(TabsAction::MinimizeWindow {
                    idx,
                    minimized: false,
                }));
                c.push(Choice::exact(TabsAction::MoveWindowToWs { idx, ws: 1 }));
                c.push(Choice::exact(TabsAction::MoveWindowToWs { idx, ws: 2 }));
                c.push(Choice::exact(TabsAction::ToggleFloating { idx }));
            }
        }
        for ws in 1..=3 {
            c.push(Choice::exact(TabsAction::SwitchWorkspace { ws }).weight(2));
        }
        c.push(Choice::exact(TabsAction::Step600ms).weight(2));
        c.push(Choice::exact(TabsAction::Step1200ms).weight(2));
        c.push(Choice::exact(TabsAction::SettleAll).weight(2));
        c.push(Choice::exact(TabsAction::Retile));
        for host_op in 0..5 {
            c.push(
                Choice::exact(TabsAction::BurstCoHeldTabs {
                    host_idx: 0,
                    newcomers: 2 + (host_op % 2),
                    host_op,
                })
                .weight(2),
            );
        }
        c.push(Choice::exact(TabsAction::RelocateMinimizedDeparting).weight(3));
        c
    }

    fn act(&self, w: &mut World<'_, ()>, action: TabsAction) -> Result<(), Failure> {
        w.send("tabs", action);
        Ok(())
    }

    fn check(&self, w: &World<'_, ()>) -> Result<(), Failure> {
        let app = w.app::<TabsApp>("tabs");
        let d = &app.driver;

        if app.bug_enabled && d.world.window_ids_sorted().len() >= 3 {
            return Err(Failure::assert(
                "planted-tabs-bug",
                "planted tabs bug triggered with >= 3 windows",
            ));
        }

        if let Err(v) = d.wm.check_invariants() {
            return Err(Failure::assert("tabs-wm-invariants", format!("{v:?}")));
        }

        // When settled, visible windows must be on-screen and not orphaned at a parking corner!
        if !is_quiet(d) {
            return Ok(());
        }
        let displays = d.world.displays().unwrap_or_default();
        let vws = d.wm.virtual_workspaces();
        for wid in d.world.window_ids_sorted() {
            let Ok(Some(info)) = d.world.window(wid) else {
                continue;
            };
            let app_hidden = d.world.app(info.pid).is_some_and(|a| a.hidden);
            if !info.is_normal() || info.minimized || app_hidden {
                continue;
            }
            let Some(ws) = vws.workspace_of(wid) else {
                continue;
            };
            if vws.is_workspace_visible(ws) {
                let onscreen = displays.iter().any(|disp| {
                    let inter = info.frame.intersection(disp.visible_area);
                    inter.width() > 20.0 && inter.height() > 20.0
                });
                if !onscreen {
                    return Err(Failure::assert(
                        "tabs-visible-window-onscreen",
                        format!(
                            "settled visible ws {} window {wid:?} stranded off-screen at {:?} (park={:?})",
                            ws.get(),
                            info.frame,
                            d.wm.park_table().state(wid)
                        ),
                    ));
                }
            }
        }
        Ok(())
    }
}
