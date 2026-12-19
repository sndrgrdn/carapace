//! Stateless Tear model hunting multi-display virtual-workspace bugs:
//! 2 displays with workspaces split across both, parking on Display 2, disconnecting Display 2
//! (orphaning workspaces onto Display 1), switching/moving windows while orphaned, reconnecting
//! Display 2 (restoring orphaned workspaces), per-display native fullscreen, and all 4 power
//! suspension reasons (SystemSleep, DisplaysAsleep, SessionInactive, ScreenLocked).

use std::time::Duration;

use gary_wm_config::Config;
use gary_wm_config::gary::{GaryEnv, parse_insets};
use gary_wm_core::event::Event;
use gary_wm_core::parking::ParkState;
use gary_wm_core::ports::{Apps, Displays, WindowServer};
use gary_wm_core::power::PowerEvent;
use gary_wm_core::sim::{Driver, Item, Op, WorldConfig};
use gary_wm_core::time::WallTime;
use gary_wm_core::timer::{TimerId, TimerKind};
use gary_wm_core::virtual_ws::DisplayWorkspaceState;
use gary_wm_types::Rect;
use serde::{Deserialize, Serialize};
use tear_host::{Choice, Failure, Host, HostCtx, Hosts, Test, TestInfo, World};

use crate::wm_motion_borders::{
    verify_workspaces_notice_stream, verify_workspaces_snapshot_matches,
};

const MULTI_BUG: &str = "multi-display-bug";

const DISPLAY_1: Rect = Rect::new(0.0, 0.0, 1512.0, 982.0);
const DISPLAY_2: Rect = Rect::new(1512.0, 0.0, 1440.0, 900.0);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MultiAction {
    OpenOnDisplay1 {
        app: usize,
    },
    OpenOnDisplay2 {
        app: usize,
    },
    CloseWindow {
        idx: usize,
    },
    SwitchWorkspace {
        ws: u32,
    },
    MoveWindowToWs {
        idx: usize,
        ws: u32,
        follow: bool,
    },
    ToggleFloating {
        idx: usize,
    },
    FullscreenWindow {
        idx: usize,
        on: bool,
    },
    ConnectDisplay2,
    DisconnectDisplay2,
    Power {
        event: u8,
    },
    /// Swap display-to-workspace assignments via config reload!
    ReloadMonitorMap {
        split: bool,
    },
    /// Focus across displays (`focus-monitor next` / `focus-monitor prev`).
    FocusMonitor {
        next: bool,
    },
    /// Apply live per-display `insets.json` config reload via `Config::parse_with_gary`.
    ReloadLiveInsets {
        top: u16,
        bottom: u16,
    },
    /// Jump `WallTime` backward after launch and verify `coord_first_showing` cross-display adoption
    /// still works monotonically.
    BackwardWallJumpAndAdopt,
    Retile,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct MultiSnap {
    pub displays: usize,
    pub windows: usize,
    pub parked: usize,
    pub orphaned: usize,
    pub covers: usize,
    pub suspended: bool,
}

pub struct MultiApp {
    driver: Driver,
    bug_enabled: bool,
    display2_connected: bool,
    split_cfg: bool,
    power_mask: u8,
    checked_effects: usize,
    last_ws_notice_line: Option<String>,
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
    while !is_quiet(d) && d.world.now <= limit && steps < 4000 && d.deliver() {
        steps += 1;
        if let Err(v) = d.wm.check_invariants() {
            return Err(Failure::assert(
                "multi-wm-invariants-mid-step",
                format!("invariant violated mid-settle at step {steps}: {v:?}"),
            ));
        }
    }
    Ok(())
}

const CFG_SPLIT: &str = "\
workspaces = 4
[animations]
enabled = false
[borders]
width = 2
[workspace-to-display]
1 = 'main'
2 = 'main'
3 = 'secondary'
4 = 'secondary'
";

const CFG_ALL_MAIN: &str = "\
workspaces = 4
[animations]
enabled = false
[borders]
width = 2
";

impl MultiApp {
    fn open_fresh(bug_enabled: bool) -> Result<Self, Failure> {
        if let Err(e) = gary_wm_config::Config::parse(CFG_SPLIT) {
            return Err(Failure::assert("valid-split-cfg", format!("{e:?}")));
        }
        if let Err(e) = gary_wm_config::Config::parse(CFG_ALL_MAIN) {
            return Err(Failure::assert("valid-main-cfg", format!("{e:?}")));
        }
        let mut driver = Driver::new(WorldConfig {
            displays: vec![DISPLAY_1, DISPLAY_2],
            trusted: true,
            ..WorldConfig::default()
        });
        driver.world.apply(Op::WriteConfig(CFG_SPLIT.into()));
        driver
            .world
            .apply(Op::LaunchApp(Some("com.example.a".into())));
        driver
            .world
            .apply(Op::LaunchApp(Some("com.example.b".into())));
        driver.launch();
        settle_driver(&mut driver)?;
        Ok(Self {
            driver,
            bug_enabled,
            display2_connected: true,
            split_cfg: true,
            power_mask: 0,
            checked_effects: 0,
            last_ws_notice_line: None,
        })
    }

    fn snap(&self) -> MultiSnap {
        MultiSnap {
            displays: self.driver.world.displays().map_or(0, |d| d.len()),
            windows: self.driver.world.window_ids_sorted().len(),
            parked: self.driver.wm.park_table().active_placements().count(),
            orphaned: self.driver.wm.virtual_workspaces().orphaned_from().len(),
            covers: self.driver.world.covers.len(),
            suspended: self.driver.wm.sleep_wake().is_layout_suspended(),
        }
    }

    fn apply_action(&mut self, action: MultiAction) -> Result<MultiSnap, Failure> {
        match action {
            MultiAction::OpenOnDisplay1 { app } => {
                self.driver
                    .world
                    .apply(Op::OpenWindow(app, Rect::new(100.0, 100.0, 500.0, 400.0)));
            }
            MultiAction::OpenOnDisplay2 { app } => {
                self.driver
                    .world
                    .apply(Op::OpenWindow(app, Rect::new(1600.0, 100.0, 500.0, 400.0)));
            }
            MultiAction::CloseWindow { idx } => {
                self.driver.world.apply(Op::CloseWindow(idx));
            }
            MultiAction::SwitchWorkspace { ws } => {
                self.driver.command(&format!("workspace {ws}"));
            }
            MultiAction::MoveWindowToWs { idx, ws, follow } => {
                let ids = self.driver.world.window_ids_sorted();
                if let Some(&wid) = ids.get(idx) {
                    let flag = if follow { " --follow" } else { "" };
                    self.driver.command(&format!(
                        "move-window-to-workspace --window-id {}{flag} {ws}",
                        wid.get()
                    ));
                }
            }
            MultiAction::ToggleFloating { idx } => {
                let ids = self.driver.world.window_ids_sorted();
                if let Some(&wid) = ids.get(idx) {
                    self.driver
                        .command(&format!("layout --window-id {} floating", wid.get()));
                }
            }
            MultiAction::FullscreenWindow { idx, on } => {
                self.driver.world.apply(Op::Fullscreen(idx, on));
            }
            MultiAction::ConnectDisplay2 => {
                if !self.display2_connected {
                    self.display2_connected = true;
                    self.driver.world.apply(Op::ConnectDisplay(DISPLAY_2));
                }
            }
            MultiAction::DisconnectDisplay2 => {
                if self.display2_connected {
                    self.display2_connected = false;
                    self.driver.world.apply(Op::DisconnectDisplay(1));
                }
            }
            MultiAction::Power { event } => {
                let ev = match event {
                    0 => {
                        self.power_mask |= 1;
                        self.driver.world.displays_asleep = true;
                        PowerEvent::WillSleep
                    }
                    1 => {
                        self.power_mask &= !1;
                        self.driver.world.displays_asleep = (self.power_mask & 3) != 0;
                        PowerEvent::DidWake
                    }
                    2 => {
                        self.power_mask |= 2;
                        self.driver.world.displays_asleep = true;
                        PowerEvent::ScreensDidSleep
                    }
                    3 => {
                        self.power_mask &= !2;
                        self.driver.world.displays_asleep = (self.power_mask & 3) != 0;
                        PowerEvent::ScreensDidWake
                    }
                    4 => {
                        self.power_mask |= 4;
                        PowerEvent::SessionResigned
                    }
                    5 => {
                        self.power_mask &= !4;
                        PowerEvent::SessionBecameActive
                    }
                    6 => {
                        self.power_mask |= 8;
                        self.driver.world.screen_locked = true;
                        PowerEvent::ScreenLocked
                    }
                    _ => {
                        self.power_mask &= !8;
                        self.driver.world.screen_locked = false;
                        PowerEvent::ScreenUnlocked
                    }
                };
                self.driver.input(Event::Power(ev));
            }
            MultiAction::ReloadMonitorMap { split } => {
                self.split_cfg = split;
                self.driver.world.apply(Op::WriteConfig(
                    if split { CFG_SPLIT } else { CFG_ALL_MAIN }.into(),
                ));
                self.driver.command("reload-config");
            }
            MultiAction::FocusMonitor { next } => {
                self.driver.command(if next {
                    "focus-monitor next"
                } else {
                    "focus-monitor prev"
                });
            }
            MultiAction::ReloadLiveInsets { top, bottom } => {
                let toml = if self.split_cfg {
                    CFG_SPLIT
                } else {
                    CFG_ALL_MAIN
                };
                let json = format!(
                    r#"{{"pid":4242,"displays":{{"*":{{"top":{top},"bottom":{bottom}}}}}}}"#
                );
                let env = GaryEnv {
                    insets: parse_insets(&json).ok_or_else(|| {
                        Failure::assert("valid-live-insets-json", format!("failed to parse {json}"))
                    })?,
                    ..GaryEnv::default()
                };
                let cfg = Config::parse_with_gary(toml, &env)
                    .map_err(|e| Failure::assert("valid-insets-config", format!("{e:?}")))?;
                self.driver.input(Event::ConfigChanged(Box::new(Ok(cfg))));
            }
            MultiAction::BackwardWallJumpAndAdopt => {
                let disps = self.driver.world.displays().unwrap_or_default();
                let active_and_clean = self.display2_connected
                    && disps.len() >= 2
                    && !self.driver.wm.sleep_wake().is_layout_suspended()
                    && !self.driver.world.displays_asleep
                    && !self.driver.world.screen_locked
                    && self.driver.world.window_ids_sorted().len() < 6;
                if active_and_clean {
                    // Focus display 2 and check it is not suspended (e.g. native fullscreen).
                    self.driver.command("focus-monitor 2");
                    settle_driver(&mut self.driver)?;
                    let disp2_uuid = disps[1].uuid.clone();
                    let target_ws = self
                        .driver
                        .wm
                        .virtual_workspaces()
                        .display_state(&disp2_uuid)
                        .and_then(DisplayWorkspaceState::active);
                    let suspended = self
                        .driver
                        .wm
                        .virtual_workspaces()
                        .display_state(&disp2_uuid)
                        .is_some_and(DisplayWorkspaceState::is_suspended);
                    if let Some(target_ws) = target_ws
                        && !suspended
                    {
                        // Jump WallTime backward 3 hours while monotonic Instant advances slightly.
                        let back_us = self
                            .driver
                            .world
                            .wall
                            .as_micros()
                            .saturating_sub(3 * 3_600 * 1_000_000);
                        self.driver.world.wall = WallTime::from_micros(back_us);
                        self.driver.world.now = self
                            .driver
                            .world
                            .now
                            .saturating_add(Duration::from_millis(5));
                        let before_ids = self.driver.world.window_ids_sorted();
                        // Open a new window on Display 1 while Display 2 is focused!
                        self.driver
                            .world
                            .apply(Op::OpenWindow(0, Rect::new(100.0, 100.0, 500.0, 400.0)));
                        let new_wid = self
                            .driver
                            .world
                            .window_ids_sorted()
                            .into_iter()
                            .find(|id| !before_ids.contains(id));
                        settle_driver(&mut self.driver)?;
                        if let Some(wid) = new_wid {
                            let assigned = self.driver.wm.virtual_workspaces().workspace_of(wid);
                            if assigned != Some(target_ws) {
                                return Err(Failure::assert(
                                    "backward-walltime-adopts-cross-display",
                                    format!(
                                        "window {wid} opened after backward WallTime jump landed on {assigned:?}, expected focused display 2 workspace {target_ws:?}"
                                    ),
                                ));
                            }
                        }
                    }
                }
            }
            MultiAction::Retile => {
                self.driver.command("retile");
            }
        }
        settle_driver(&mut self.driver)?;
        verify_workspaces_notice_stream(
            &self.driver,
            &mut self.checked_effects,
            &mut self.last_ws_notice_line,
        )?;
        Ok(self.snap())
    }
}

pub struct MultiHost;

impl Host for MultiHost {
    type App = MultiApp;
    type Action = MultiAction;
    type Reply = MultiSnap;
    type Snap = MultiSnap;

    fn open(&self, ctx: &HostCtx) -> Result<MultiApp, Failure> {
        MultiApp::open_fresh(ctx.bug.as_deref() == Some(MULTI_BUG))
    }

    fn act(
        &self,
        app: &mut MultiApp,
        action: MultiAction,
        _ctx: &HostCtx,
    ) -> Result<MultiSnap, Failure> {
        app.apply_action(action)
    }

    fn observe(&self, app: &MultiApp, _ctx: &HostCtx) -> Option<MultiSnap> {
        Some(app.snap())
    }
}

pub struct WmMultiDisplayTest;

impl Test for WmMultiDisplayTest {
    type State = ();
    type Action = MultiAction;

    fn info(&self) -> TestInfo {
        TestInfo {
            id: "wm-multidisplay-orphan".to_owned(),
            description: Some(
                "Multi-display workspace assignment, orphan/restore on hotplug, fullscreen, and all 4 power states"
                    .to_owned(),
            ),
            max_steps: Some(25),
            bug: Some(MULTI_BUG.to_owned()),
            services: None,
            hosts: vec!["multi".to_owned()],
            concurrency: None,
            allow_pending: None,
            processes: None,
            cover: None,
        }
    }

    fn hosts(&self) -> Hosts {
        Hosts::new().host("multi", MultiHost)
    }

    fn state(&self) {}

    fn choices(&self, w: &World<'_, ()>) -> Vec<Choice<MultiAction>> {
        let app = w.app::<MultiApp>("multi");
        let n = app.driver.world.window_ids_sorted().len();
        let mut c = Vec::new();

        if n < 6 {
            c.push(Choice::exact(MultiAction::OpenOnDisplay1 { app: 0 }).weight(3));
            if app.display2_connected {
                c.push(Choice::exact(MultiAction::OpenOnDisplay2 { app: 1 }).weight(3));
            }
        }
        if n > 0 {
            for idx in 0..n.min(3) {
                c.push(Choice::exact(MultiAction::CloseWindow { idx }));
                c.push(Choice::exact(MultiAction::MoveWindowToWs {
                    idx,
                    ws: 2,
                    follow: false,
                }));
                c.push(
                    Choice::exact(MultiAction::MoveWindowToWs {
                        idx,
                        ws: 3,
                        follow: false,
                    })
                    .weight(2),
                );
                c.push(Choice::exact(MultiAction::MoveWindowToWs {
                    idx,
                    ws: 4,
                    follow: true,
                }));
                c.push(Choice::exact(MultiAction::ToggleFloating { idx }));
            }
            c.push(Choice::exact(MultiAction::FullscreenWindow {
                idx: 0,
                on: true,
            }));
            c.push(Choice::exact(MultiAction::FullscreenWindow {
                idx: 0,
                on: false,
            }));
        }
        for ws in 1..=4 {
            c.push(Choice::exact(MultiAction::SwitchWorkspace { ws }).weight(2));
        }
        if app.display2_connected {
            c.push(Choice::exact(MultiAction::DisconnectDisplay2).weight(3));
        } else {
            c.push(Choice::exact(MultiAction::ConnectDisplay2).weight(3));
        }
        for ev in 0..8 {
            c.push(Choice::exact(MultiAction::Power { event: ev }));
        }
        c.push(Choice::exact(MultiAction::ReloadMonitorMap {
            split: !app.split_cfg,
        }));
        c.push(Choice::exact(MultiAction::FocusMonitor { next: true }).weight(2));
        c.push(Choice::exact(MultiAction::FocusMonitor { next: false }));
        c.push(Choice::exact(MultiAction::ReloadLiveInsets { top: 38, bottom: 0 }).weight(2));
        c.push(Choice::exact(MultiAction::ReloadLiveInsets {
            top: 0,
            bottom: 44,
        }));
        c.push(Choice::exact(MultiAction::BackwardWallJumpAndAdopt).weight(2));
        c.push(Choice::exact(MultiAction::Retile));
        c
    }

    fn act(&self, w: &mut World<'_, ()>, action: MultiAction) -> Result<(), Failure> {
        w.send("multi", action);
        Ok(())
    }

    fn check(&self, w: &World<'_, ()>) -> Result<(), Failure> {
        let app = w.app::<MultiApp>("multi");
        let d = &app.driver;

        if app.bug_enabled && !app.display2_connected && !d.world.window_ids_sorted().is_empty() {
            return Err(Failure::assert(
                "planted-multi-bug",
                "planted multi-display bug triggered",
            ));
        }

        if let Err(v) = d.wm.check_invariants() {
            return Err(Failure::assert("multi-wm-invariants", format!("{v:?}")));
        }

        let displays = d.world.displays().unwrap_or_default();
        if !is_quiet(d)
            || !d.wm.enablement().is_enabled()
            || d.wm.sleep_wake().is_layout_suspended()
            || d.world.displays_asleep
            || d.world.screen_locked
            || displays.is_empty()
        {
            return Ok(());
        }

        verify_workspaces_snapshot_matches(d, "main")?;

        let vws = d.wm.virtual_workspaces();
        // Every window on a visible non-suspended display must be on-screen (not stranded at 2pt corner)!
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
            let Some(disp_uuid) = vws.display_of(ws) else {
                continue;
            };
            if vws
                .display_state(disp_uuid)
                .is_some_and(DisplayWorkspaceState::is_suspended)
            {
                continue;
            }
            if let Some(sp) = info.space
                && vws.home_space(disp_uuid).is_some_and(|home| home != sp)
            {
                continue;
            }
            if vws.is_workspace_visible(ws)
                && !matches!(
                    d.wm.park_table().state(wid),
                    Some(ParkState::Exempt | ParkState::Restoring { .. })
                )
            {
                let onscreen = displays.iter().any(|disp| {
                    let inter = info.frame.intersection(disp.visible_area);
                    inter.width() > 20.0 && inter.height() > 20.0
                });
                if !onscreen {
                    return Err(Failure::assert(
                        "multi-visible-window-onscreen",
                        format!(
                            "visible ws {} window {wid:?} stranded off-screen at {:?} (displays={}, park={:?})",
                            ws.get(),
                            info.frame,
                            displays.len(),
                            d.wm.park_table().state(wid)
                        ),
                    ));
                }
            }
        }
        Ok(())
    }
}
