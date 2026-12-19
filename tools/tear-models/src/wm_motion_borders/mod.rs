//! End-to-end Tear model exercising `Wm` across every non-multi-monitor motion path verified in
//! the Tart VM, piping every emitted `BorderRequest` through the real `BorderPanelMachine` (on
//! macOS) and a simulated macOS 27.3 AppKit/WindowServer layer:
//!
//! - Mouse drag-to-swap (mid-drag `PlaceholderView::Shown` + `BorderRequest::Follow`, clean
//!   `PlaceholderView::Hidden` and aligned borders after drop)
//! - Mouse edge drag-to-resize (resizing a tiled split + border resync)
//! - Floating window drag + workspace switch (`follow -> hide -> place` stale-origin regression)
//!   and `floating <-> tiling` toggle
//! - Border `order = 'above' | 'below'`, thick `active-width = 10` near menu bar, `enabled`,
//!   `exclude-apps`, dark/light appearance
//! - Mission Control (`overview`), native macOS fullscreen enter/exit, app hide/unhide (`Cmd+H`),
//!   minimize/unminimize, open & close mid-animation
//! - `[animations] enabled = false`, `reduce_motion = true/false`, rapid back-to-back moves

mod sim_panel;

pub(crate) use self::sim_panel::{
    verify_workspaces_notice_stream, verify_workspaces_snapshot_matches,
};

use std::collections::BTreeMap;
use std::time::Duration;

use gary_wm_config::BorderOrder as CfgOrder;
use gary_wm_core::effect::PlaceholderView;
use gary_wm_core::event::Event;
use gary_wm_core::ports::{BorderHandle, BorderRequest, WindowServer};
use gary_wm_core::sim::{Driver, Item, Op, WorldConfig};
use gary_wm_core::timer::{TimerId, TimerKind};
use gary_wm_types::{Point, Rect, WindowId};
use serde::{Deserialize, Serialize};
use tear_host::{Choice, Failure, Host, HostCtx, Hosts, Test, TestInfo, World};

use self::sim_panel::{SimPanel, verify_settled};

const MOTION_BUG: &str = "drop-follow-place-sync";
const DISPLAY_MAIN: Rect = Rect::new(0.0, 0.0, 1024.0, 768.0);
const APP_A_BUNDLE: &str = "com.example.Alpha";
pub(super) const APP_B_BUNDLE: &str = "com.example.Beta";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MotionAction {
    OpenWindow {
        app: usize,
    },
    CloseWindow {
        idx: usize,
    },
    /// Drag a window's position (swap if tiled, follow if floating) and release.
    DragSwapOrMove {
        idx: usize,
        to_x: i32,
        to_y: i32,
    },
    /// Edge drag-to-resize a tiled window while pointer is down, then release.
    EdgeResize {
        idx: usize,
        dw: i32,
        dh: i32,
    },
    /// Float a window, drag it, switch workspace away (hide), switch back (place).
    FloatDragWorkspaceCycle {
        idx: usize,
        dx: i32,
        dy: i32,
    },
    ToggleFloating {
        idx: usize,
    },
    SwitchWorkspace {
        ws: u32,
    },
    MoveWindowToWs {
        idx: usize,
        ws: u32,
    },
    SwitchMode {
        service: bool,
    },
    MoveDir {
        right: bool,
    },
    LayoutMode {
        vertical: bool,
    },
    BalanceSizes,
    /// Open or close a window mid-animation (only advancing 1 frame before mutation).
    OpenMidAnim {
        app: usize,
    },
    CloseMidAnim {
        idx: usize,
    },
    MissionControl {
        open: bool,
    },
    Fullscreen {
        idx: usize,
        on: bool,
    },
    Minimize {
        idx: usize,
        minimized: bool,
    },
    HideApp {
        app: usize,
        hidden: bool,
    },
    SetDark {
        dark: bool,
    },
    SetReduceMotion {
        on: bool,
    },
    ReloadBordersCfg {
        enabled: bool,
        below: bool,
        thick: bool,
        exclude_beta: bool,
        animations: bool,
    },
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct MotionSnap {
    pub windows: usize,
    pub visible_borders: usize,
    pub placeholders_shown: bool,
    pub overview: bool,
    pub reduce_motion: bool,
    pub active_ws: u64,
}

fn config_toml(
    enabled: bool,
    below: bool,
    thick: bool,
    exclude_beta: bool,
    animations: bool,
) -> String {
    let order = if below { "below" } else { "above" };
    let (w, aw) = if thick { (6, 10) } else { (4, 4) };
    let excl = if exclude_beta {
        format!("exclude-apps = ['{APP_B_BUNDLE}']")
    } else {
        "exclude-apps = []".to_owned()
    };
    format!(
        "workspaces = 4\n\
         default-layout = 'tiles'\n\
         [mode.main]\n\
         [mode.service]\n\
         [animations]\n\
         enabled = {animations}\n\
         duration-ms = 120\n\
         [borders]\n\
         enabled = {enabled}\n\
         width = {w}\n\
         active-width = {aw}\n\
         order = '{order}'\n\
         active-color = '#3b82f6'\n\
         inactive-color = '#64748b'\n\
         {excl}\n"
    )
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

pub struct MotionApp {
    driver: Driver,
    panels: BTreeMap<BorderHandle, SimPanel>,
    overview: bool,
    borders_enabled: bool,
    border_order: CfgOrder,
    exclude_beta: bool,
    expected_mode: String,
    checked_effects: usize,
    last_ws_notice_line: Option<String>,
    bug_enabled: bool,
}

impl MotionApp {
    fn open_fresh(bug_enabled: bool) -> Result<Self, Failure> {
        let mut driver = Driver::new(WorldConfig {
            displays: vec![DISPLAY_MAIN],
            ..WorldConfig::default()
        });
        driver.world.apply(Op::WriteConfig(config_toml(
            true, false, false, false, true,
        )));
        driver.world.apply(Op::LaunchApp(Some(APP_A_BUNDLE.into())));
        driver.world.apply(Op::LaunchApp(Some(APP_B_BUNDLE.into())));
        driver.launch();
        let mut app = Self {
            driver,
            panels: BTreeMap::new(),
            overview: false,
            borders_enabled: true,
            border_order: CfgOrder::Above,
            exclude_beta: false,
            expected_mode: "main".to_owned(),
            checked_effects: 0,
            last_ws_notice_line: None,
            bug_enabled,
        };
        app.settle()?;
        app.driver
            .world
            .apply(Op::OpenWindow(0, Rect::new(40.0, 60.0, 480.0, 600.0)));
        app.driver
            .world
            .apply(Op::OpenWindow(1, Rect::new(520.0, 60.0, 480.0, 600.0)));
        app.settle()?;
        Ok(app)
    }

    fn drain_borders(&mut self) -> Result<(), Failure> {
        let reqs = std::mem::take(&mut self.driver.world.border_requests);
        for req in reqs {
            match req {
                BorderRequest::Destroy(h) => {
                    self.panels.remove(&h);
                }
                BorderRequest::Create { .. } => {}
                BorderRequest::Draw { border, .. }
                | BorderRequest::Restyle { border, .. }
                | BorderRequest::Place { border, .. }
                | BorderRequest::Follow { border, .. }
                | BorderRequest::Hide(border) => {
                    self.panels
                        .entry(border)
                        .or_insert_with(SimPanel::new)
                        .apply_request(req, self.bug_enabled)?;
                }
            }
        }
        Ok(())
    }

    fn step_one(&mut self) -> Result<bool, Failure> {
        let delivered = self.driver.deliver();
        self.drain_borders()?;
        self.driver
            .wm
            .check_invariants()
            .map_err(|e| Failure::assert("wm-invariants", format!("{e}")))?;
        Ok(delivered)
    }

    fn settle(&mut self) -> Result<(), Failure> {
        let limit = self
            .driver
            .world
            .now
            .saturating_add(Duration::from_secs(15));
        let mut steps = 0usize;
        while !is_quiet(&self.driver)
            && self.driver.world.now <= limit
            && steps < 4000
            && self.step_one()?
        {
            steps += 1;
        }
        self.drain_borders()?;
        self.driver
            .wm
            .check_invariants()
            .map_err(|e| Failure::assert("wm-invariants", format!("{e}")))?;
        Ok(())
    }

    fn active_ws(&self) -> u64 {
        self.driver
            .wm
            .virtual_workspaces()
            .focused_workspace()
            .map_or(1, |w| w.get())
    }

    fn frame_of(&self, wid: WindowId) -> Option<Rect> {
        self.driver
            .world
            .window(wid)
            .ok()
            .flatten()
            .map(|info| info.frame)
    }

    fn snap(&self) -> MotionSnap {
        MotionSnap {
            windows: self.driver.world.window_ids_sorted().len(),
            visible_borders: self.panels.values().filter(|p| p.visible).count(),
            placeholders_shown: matches!(
                self.driver.world.placeholders,
                PlaceholderView::Shown { .. }
            ),
            overview: self.overview,
            reduce_motion: self.driver.world.reduce_motion,
            active_ws: self.active_ws(),
        }
    }

    fn apply_action(&mut self, action: MotionAction) -> Result<MotionSnap, Failure> {
        match action {
            MotionAction::OpenWindow { app } => {
                if self.driver.world.window_ids_sorted().len() < 4 {
                    self.driver
                        .world
                        .apply(Op::OpenWindow(app, Rect::new(80.0, 80.0, 420.0, 400.0)));
                }
            }
            MotionAction::CloseWindow { idx } => {
                if !self.driver.world.window_ids_sorted().is_empty() {
                    self.driver.world.apply(Op::CloseWindow(idx));
                }
            }
            MotionAction::DragSwapOrMove { idx, to_x, to_y } => {
                let ids = self.driver.world.window_ids_sorted();
                if let Some(&wid) = ids.get(idx % ids.len().max(1))
                    && let Some(cur) = self.frame_of(wid)
                {
                    let pt = Point::new(f64::from(to_x), f64::from(to_y));
                    self.driver.world.set_pointer(true, pt);
                    self.driver.world.apply(Op::MoveWindow(
                        idx % ids.len(),
                        Rect::new(f64::from(to_x), f64::from(to_y), cur.width(), cur.height()),
                    ));
                    for _ in 0..8 {
                        if !self.step_one()? {
                            break;
                        }
                    }
                    if let PlaceholderView::Shown { below, .. } = self.driver.world.placeholders
                        && let Some(dragged) = self.driver.wm.drag().dragging()
                        && below != dragged
                    {
                        return Err(Failure::assert(
                            "placeholder-below-dragged",
                            format!("placeholder below {below:?} != dragged {dragged:?}"),
                        ));
                    }
                    self.driver.world.set_pointer(false, pt);
                    self.driver.input(Event::LeftMouseUp { at: pt });
                }
            }
            MotionAction::EdgeResize { idx, dw, dh } => {
                let ids = self.driver.world.window_ids_sorted();
                if let Some(&wid) = ids.get(idx % ids.len().max(1))
                    && let Some(cur) = self.frame_of(wid)
                {
                    let new_w = (cur.width() + f64::from(dw)).clamp(200.0, 900.0);
                    let new_h = (cur.height() + f64::from(dh)).clamp(140.0, 680.0);
                    let edge_pt = Point::new(cur.origin.x + new_w, cur.origin.y + new_h / 2.0);
                    self.driver.world.set_pointer(true, edge_pt);
                    self.driver.world.apply(Op::MoveWindow(
                        idx % ids.len(),
                        Rect::new(cur.origin.x, cur.origin.y, new_w, new_h),
                    ));
                    for _ in 0..6 {
                        if !self.step_one()? {
                            break;
                        }
                    }
                    self.driver.world.set_pointer(false, edge_pt);
                    self.driver.input(Event::LeftMouseUp { at: edge_pt });
                }
            }
            MotionAction::FloatDragWorkspaceCycle { idx, dx, dy } => {
                let ids = self.driver.world.window_ids_sorted();
                if !ids.is_empty() {
                    let slot = idx % ids.len();
                    let wid = ids[slot];
                    let start_ws = self.active_ws();
                    let other_ws = if start_ws == 1 { 2 } else { 1 };
                    self.driver
                        .command(&format!("layout floating --window-id {}", wid.get()));
                    self.settle()?;
                    if let Some(cur) = self.frame_of(wid) {
                        let nx = (cur.origin.x + f64::from(dx)).clamp(20.0, 560.0);
                        let ny = (cur.origin.y + f64::from(dy)).clamp(38.0, 360.0);
                        let pt = Point::new(nx + 60.0, ny + 12.0);
                        self.driver.world.set_pointer(true, pt);
                        self.driver.world.apply(Op::MoveWindow(
                            slot,
                            Rect::new(nx, ny, cur.width().min(420.0), cur.height().min(300.0)),
                        ));
                        for _ in 0..6 {
                            if !self.step_one()? {
                                break;
                            }
                        }
                        self.driver.world.set_pointer(false, pt);
                        self.driver.input(Event::LeftMouseUp { at: pt });
                        self.settle()?;
                        self.driver.command(&format!("workspace {other_ws}"));
                        self.settle()?;
                        self.driver.command(&format!("workspace {start_ws}"));
                        self.settle()?;
                    }
                }
            }
            MotionAction::ToggleFloating { idx } => {
                let ids = self.driver.world.window_ids_sorted();
                if let Some(&wid) = ids.get(idx % ids.len().max(1)) {
                    let cmd = if self.driver.wm.coordinator().is_floating(wid) == Some(true) {
                        format!("layout tiling --window-id {}", wid.get())
                    } else {
                        format!("layout floating --window-id {}", wid.get())
                    };
                    self.driver.command(&cmd);
                }
            }
            MotionAction::SwitchWorkspace { ws } => {
                self.driver.command(&format!("workspace {ws}"));
            }
            MotionAction::MoveWindowToWs { idx, ws } => {
                let ids = self.driver.world.window_ids_sorted();
                if let Some(&wid) = ids.get(idx % ids.len().max(1)) {
                    self.driver.command(&format!(
                        "move-window-to-workspace --window-id {} {ws}",
                        wid.get()
                    ));
                }
            }
            MotionAction::SwitchMode { service } => {
                let mode = if service { "service" } else { "main" };
                self.expected_mode = mode.to_owned();
                self.driver.command(&format!("mode {mode}"));
            }
            MotionAction::MoveDir { right } => {
                self.driver
                    .command(if right { "move right" } else { "move left" });
            }
            MotionAction::LayoutMode { vertical } => {
                self.driver.command(if vertical {
                    "layout v_tiles"
                } else {
                    "layout h_tiles"
                });
            }
            MotionAction::BalanceSizes => {
                self.driver.command("balance-sizes");
            }
            MotionAction::OpenMidAnim { app } => {
                self.driver.command("layout v_tiles");
                let _ = self.step_one()?;
                if self.driver.world.window_ids_sorted().len() < 4 {
                    self.driver
                        .world
                        .apply(Op::OpenWindow(app, Rect::new(90.0, 90.0, 400.0, 350.0)));
                }
                let _ = self.step_one()?;
                self.driver.command("layout h_tiles");
            }
            MotionAction::CloseMidAnim { idx } => {
                if self.driver.world.window_ids_sorted().len() > 1 {
                    self.driver.command("layout v_tiles");
                    let _ = self.step_one()?;
                    self.driver.world.apply(Op::CloseWindow(idx));
                    let _ = self.step_one()?;
                    self.driver.command("layout h_tiles");
                }
            }
            MotionAction::MissionControl { open } => {
                self.overview = open;
                self.driver.world.apply(Op::MissionControl(open));
            }
            MotionAction::Fullscreen { idx, on } => {
                if !self.driver.world.window_ids_sorted().is_empty() {
                    self.driver.world.apply(Op::Fullscreen(idx, on));
                }
            }
            MotionAction::Minimize { idx, minimized } => {
                if !self.driver.world.window_ids_sorted().is_empty() {
                    self.driver.world.apply(Op::Minimize(idx, minimized));
                }
            }
            MotionAction::HideApp { app, hidden } => {
                self.driver.world.apply(Op::HideApp(app, hidden));
            }
            MotionAction::SetDark { dark } => {
                self.driver.world.apply(Op::SetDark(dark));
            }
            MotionAction::SetReduceMotion { on } => {
                self.driver.world.reduce_motion = on;
            }
            MotionAction::ReloadBordersCfg {
                enabled,
                below,
                thick,
                exclude_beta,
                animations,
            } => {
                self.borders_enabled = enabled;
                self.border_order = if below {
                    CfgOrder::Below
                } else {
                    CfgOrder::Above
                };
                self.exclude_beta = exclude_beta;
                self.expected_mode = "main".to_owned();
                self.driver.world.apply(Op::WriteConfig(config_toml(
                    enabled,
                    below,
                    thick,
                    exclude_beta,
                    animations,
                )));
                self.driver.command("reload-config");
            }
        }
        self.settle()?;
        self.verify_ws_notices_dedup()?;
        self.check_settled()?;
        Ok(self.snap())
    }

    fn verify_ws_notices_dedup(&mut self) -> Result<(), Failure> {
        sim_panel::verify_workspaces_notice_stream(
            &self.driver,
            &mut self.checked_effects,
            &mut self.last_ws_notice_line,
        )
    }

    fn check_settled(&self) -> Result<(), Failure> {
        verify_settled(
            &self.driver,
            &self.panels,
            self.overview,
            self.borders_enabled,
            self.border_order,
            self.exclude_beta,
            &self.expected_mode,
        )
    }
}

pub struct MotionHost;

impl Host for MotionHost {
    type App = MotionApp;
    type Action = MotionAction;
    type Reply = MotionSnap;
    type Snap = MotionSnap;

    fn open(&self, ctx: &HostCtx) -> Result<MotionApp, Failure> {
        MotionApp::open_fresh(ctx.bug.as_deref() == Some(MOTION_BUG))
    }

    fn act(
        &self,
        app: &mut MotionApp,
        action: MotionAction,
        _ctx: &HostCtx,
    ) -> Result<MotionSnap, Failure> {
        app.apply_action(action)
    }

    fn observe(&self, app: &MotionApp, _ctx: &HostCtx) -> Option<MotionSnap> {
        Some(app.snap())
    }
}

pub struct WmMotionBordersTest;

impl Test for WmMotionBordersTest {
    type State = ();
    type Action = MotionAction;

    fn info(&self) -> TestInfo {
        TestInfo {
            id: "wm-motion-borders".to_owned(),
            description: Some(
                "End-to-end Wm motion, drags, placeholders, floating follow->hide->place, borders, fullscreen, Mission Control, reduce-motion"
                    .to_owned(),
            ),
            max_steps: Some(25),
            bug: Some(MOTION_BUG.to_owned()),
            services: None,
            hosts: vec!["motion".to_owned()],
            concurrency: None,
            allow_pending: None,
            processes: None,
            cover: None,
        }
    }

    fn hosts(&self) -> Hosts {
        Hosts::new().host("motion", MotionHost)
    }

    fn state(&self) {}

    fn choices(&self, _w: &World<'_, ()>) -> Vec<Choice<MotionAction>> {
        vec![
            Choice::exact(MotionAction::OpenWindow { app: 0 }),
            Choice::exact(MotionAction::OpenWindow { app: 1 }),
            Choice::exact(MotionAction::CloseWindow { idx: 0 }),
            Choice::exact(MotionAction::DragSwapOrMove {
                idx: 0,
                to_x: 760,
                to_y: 350,
            })
            .weight(2),
            Choice::exact(MotionAction::DragSwapOrMove {
                idx: 1,
                to_x: 180,
                to_y: 300,
            }),
            Choice::exact(MotionAction::EdgeResize {
                idx: 0,
                dw: 140,
                dh: 0,
            })
            .weight(2),
            Choice::exact(MotionAction::EdgeResize {
                idx: 0,
                dw: 0,
                dh: 110,
            }),
            Choice::exact(MotionAction::FloatDragWorkspaceCycle {
                idx: 0,
                dx: 160,
                dy: 120,
            })
            .weight(3),
            Choice::exact(MotionAction::ToggleFloating { idx: 0 }).weight(2),
            Choice::exact(MotionAction::ToggleFloating { idx: 1 }),
            Choice::exact(MotionAction::SwitchWorkspace { ws: 1 }).weight(2),
            Choice::exact(MotionAction::SwitchWorkspace { ws: 2 }).weight(2),
            Choice::exact(MotionAction::SwitchWorkspace { ws: 3 }),
            Choice::exact(MotionAction::MoveWindowToWs { idx: 0, ws: 2 }),
            Choice::exact(MotionAction::MoveWindowToWs { idx: 0, ws: 3 }),
            Choice::exact(MotionAction::SwitchMode { service: true }),
            Choice::exact(MotionAction::SwitchMode { service: false }),
            Choice::exact(MotionAction::MoveDir { right: true }),
            Choice::exact(MotionAction::MoveDir { right: false }),
            Choice::exact(MotionAction::LayoutMode { vertical: true }),
            Choice::exact(MotionAction::LayoutMode { vertical: false }),
            Choice::exact(MotionAction::BalanceSizes),
            Choice::exact(MotionAction::OpenMidAnim { app: 0 }),
            Choice::exact(MotionAction::CloseMidAnim { idx: 1 }),
            Choice::exact(MotionAction::MissionControl { open: true }),
            Choice::exact(MotionAction::MissionControl { open: false }).weight(2),
            Choice::exact(MotionAction::Fullscreen { idx: 0, on: true }),
            Choice::exact(MotionAction::Fullscreen { idx: 0, on: false }).weight(2),
            Choice::exact(MotionAction::Minimize {
                idx: 0,
                minimized: true,
            }),
            Choice::exact(MotionAction::Minimize {
                idx: 0,
                minimized: false,
            }),
            Choice::exact(MotionAction::HideApp {
                app: 0,
                hidden: true,
            }),
            Choice::exact(MotionAction::HideApp {
                app: 0,
                hidden: false,
            }),
            Choice::exact(MotionAction::SetDark { dark: true }),
            Choice::exact(MotionAction::SetDark { dark: false }),
            Choice::exact(MotionAction::SetReduceMotion { on: true }),
            Choice::exact(MotionAction::SetReduceMotion { on: false }),
            Choice::exact(MotionAction::ReloadBordersCfg {
                enabled: true,
                below: true,
                thick: true,
                exclude_beta: false,
                animations: true,
            })
            .weight(2),
            Choice::exact(MotionAction::ReloadBordersCfg {
                enabled: true,
                below: false,
                thick: false,
                exclude_beta: true,
                animations: false,
            }),
            Choice::exact(MotionAction::ReloadBordersCfg {
                enabled: false,
                below: false,
                thick: false,
                exclude_beta: false,
                animations: true,
            }),
            Choice::exact(MotionAction::ReloadBordersCfg {
                enabled: true,
                below: false,
                thick: false,
                exclude_beta: false,
                animations: true,
            })
            .weight(2),
        ]
    }

    fn act(&self, w: &mut World<'_, ()>, action: MotionAction) -> Result<(), Failure> {
        w.send("motion", action);
        Ok(())
    }

    fn check(&self, w: &World<'_, ()>) -> Result<(), Failure> {
        w.app::<MotionApp>("motion").check_settled()
    }
}
