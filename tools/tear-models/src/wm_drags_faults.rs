//! Stateless Tear model hunting bugs in interactive window drags, multi-command triggers,
//! journal write failures, boot-session UUID changes, notification drops, Cmd+Tab switcher,
//! focus/layout commands, and clean quit vs crash-restart.

use std::time::Duration;

use gary_wm_core::event::{Event, TerminateCause};
use gary_wm_core::ports::{Apps, Displays, WindowServer};
use gary_wm_core::root::Wm;
use gary_wm_core::sim::{Driver, Item, Op, WorldConfig};
use gary_wm_core::timer::{TimerId, TimerKind};
use gary_wm_core::virtual_ws::DisplayWorkspaceState;
use gary_wm_frames::FrameWrites;
use gary_wm_types::{Point, Rect};
use serde::{Deserialize, Serialize};
use tear_host::{Choice, Failure, Host, HostCtx, Hosts, Test, TestInfo, World};

const DRAG_BUG: &str = "leave-drag-active";

const DISPLAY_MAIN: Rect = Rect::new(0.0, 0.0, 1512.0, 982.0);
const DISPLAY_SECOND: Rect = Rect::new(1512.0, 0.0, 1440.0, 900.0);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DragFaultAction {
    OpenWindow {
        app: usize,
    },
    CloseWindow {
        idx: usize,
    },
    /// Press left mouse button and drag a window to a new position!
    StartDrag {
        idx: usize,
        to_x: i32,
        to_y: i32,
    },
    /// Release left mouse button.
    EndDrag {
        at_x: i32,
        at_y: i32,
    },
    /// Switch workspace (even mid-drag!).
    SwitchWorkspace {
        ws: u32,
    },
    BackAndForth,
    MoveWindowToWs {
        idx: usize,
        ws: u32,
        follow: bool,
    },
    /// Run a chained multi-command trigger!
    TriggerCycle,
    TriggerLayout,
    FocusDir {
        right: bool,
    },
    MoveDir {
        right: bool,
    },
    ToggleFullscreenCmd,
    BalanceCmd,
    FlattenCmd,
    /// Inject a journal file-write failure before the next park!
    FailNextFileWrite,
    /// Simulate SkyLight dropping notifications!
    DropNotificationBurst,
    /// Cmd+Tab app switcher commit!
    AppSwitcherCommit,
    /// Toggle a second display (even mid-drag!).
    ToggleSecondDisplay {
        connected: bool,
    },
    /// Simulate clean quit + restart!
    CleanQuitAndRestart,
    /// Simulate SIGKILL + reboot (different boot_session_uuid)!
    CrashAndReboot,
    /// Simulate SIGKILL + same-boot restart!
    CrashSameBoot,
    Retile,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct DragFaultSnap {
    pub windows: usize,
    pub parked: usize,
    pub dragging: bool,
    pub busy: bool,
    pub tiling_on: bool,
    pub exited: bool,
}

pub struct DragFaultApp {
    driver: Driver,
    bug_enabled: bool,
    pointer_down: bool,
    second_display: bool,
    boot_seq: u32,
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
                "drag-wm-invariants-mid-step",
                format!("invariant violated mid-settle at step {steps}: {v:?}"),
            ));
        }
    }
    Ok(())
}

const CFG: &str = "\
workspaces = 4
[animations]
enabled = false
[borders]
width = 2
[triggers]
cycle = ['enable off', 'enable on', 'workspace 2']
rearrange = ['layout accordion', 'balance-sizes', 'layout tiles', 'retile']
[[rules]]
app-id = 'com.example.ruleapp'
run = ['move-window-to-workspace 2']
";

impl DragFaultApp {
    fn open_fresh(bug_enabled: bool) -> Result<Self, Failure> {
        if let Err(e) = gary_wm_config::Config::parse(CFG) {
            return Err(Failure::assert("valid-drag-cfg", format!("{e:?}")));
        }
        let mut driver = Driver::new(WorldConfig {
            displays: vec![DISPLAY_MAIN],
            trusted: true,
            ..WorldConfig::default()
        });
        driver.world.apply(Op::WriteConfig(CFG.into()));
        driver
            .world
            .apply(Op::LaunchApp(Some("com.example.alpha".into())));
        driver
            .world
            .apply(Op::LaunchApp(Some("com.example.ruleapp".into())));
        driver.launch();
        settle_driver(&mut driver)?;
        Ok(Self {
            driver,
            bug_enabled,
            pointer_down: false,
            second_display: false,
            boot_seq: 1,
        })
    }

    fn snap(&self) -> DragFaultSnap {
        DragFaultSnap {
            windows: self.driver.world.window_ids_sorted().len(),
            parked: self.driver.wm.park_table().active_placements().count(),
            dragging: self.driver.wm.drag().dragging().is_some(),
            busy: self.driver.wm.phase().is_busy(),
            tiling_on: self.driver.wm.enablement().is_enabled(),
            exited: self.driver.exits > 0,
        }
    }

    fn restart_daemon(&mut self, change_boot: bool) {
        if change_boot {
            self.boot_seq += 1;
            self.driver.world.boot_session_uuid = Some(format!("sim-boot-{}", self.boot_seq));
        }
        self.driver.wm = Wm::new();
        self.driver.exits = 0;
        self.driver.world.outbox.clear();
        self.driver.world.covers.clear();
        self.driver.world.borders.clear();
        self.driver.world.gate = FrameWrites::new();
        self.pointer_down = false;
        self.driver
            .world
            .set_pointer(false, Point::new(500.0, 500.0));
        self.driver.launch();
    }

    fn apply_action(&mut self, action: DragFaultAction) -> Result<DragFaultSnap, Failure> {
        match action {
            DragFaultAction::OpenWindow { app } => {
                self.driver
                    .world
                    .apply(Op::OpenWindow(app, Rect::new(100.0, 100.0, 500.0, 400.0)));
            }
            DragFaultAction::CloseWindow { idx } => {
                self.driver.world.apply(Op::CloseWindow(idx));
            }
            DragFaultAction::StartDrag { idx, to_x, to_y } => {
                let pt = Point::new(f64::from(to_x), f64::from(to_y));
                self.pointer_down = true;
                self.driver.world.set_pointer(true, pt);
                self.driver.world.apply(Op::MoveWindow(
                    idx,
                    Rect::new(f64::from(to_x), f64::from(to_y), 500.0, 400.0),
                ));
            }
            DragFaultAction::EndDrag { at_x, at_y } => {
                let pt = Point::new(f64::from(at_x), f64::from(at_y));
                self.pointer_down = false;
                self.driver.world.set_pointer(false, pt);
                self.driver.input(Event::LeftMouseUp { at: pt });
            }
            DragFaultAction::SwitchWorkspace { ws } => {
                self.driver.command(&format!("workspace {ws}"));
            }
            DragFaultAction::BackAndForth => {
                self.driver.command("workspace-back-and-forth");
            }
            DragFaultAction::MoveWindowToWs { idx, ws, follow } => {
                let ids = self.driver.world.window_ids_sorted();
                if let Some(&wid) = ids.get(idx) {
                    let flag = if follow { " --follow" } else { "" };
                    self.driver.command(&format!(
                        "move-window-to-workspace --window-id {}{flag} {ws}",
                        wid.get()
                    ));
                }
            }
            DragFaultAction::TriggerCycle => {
                self.driver.command("trigger cycle");
            }
            DragFaultAction::TriggerLayout => {
                self.driver.command("trigger rearrange");
            }
            DragFaultAction::FocusDir { right } => {
                self.driver
                    .command(if right { "focus right" } else { "focus left" });
            }
            DragFaultAction::MoveDir { right } => {
                self.driver
                    .command(if right { "move right" } else { "move left" });
            }
            DragFaultAction::ToggleFullscreenCmd => {
                self.driver.command("fullscreen");
            }
            DragFaultAction::BalanceCmd => {
                self.driver.command("balance-sizes");
            }
            DragFaultAction::FlattenCmd => {
                self.driver.command("flatten-workspace-tree");
            }
            DragFaultAction::FailNextFileWrite => {
                self.driver.world.fail_next_file_write = true;
            }
            DragFaultAction::DropNotificationBurst => {
                self.driver
                    .input(Event::NotificationsDropped { dropped: 5 });
            }
            DragFaultAction::AppSwitcherCommit => {
                self.driver.input(Event::AppSwitcherCommitted);
            }
            DragFaultAction::ToggleSecondDisplay { connected } => {
                self.second_display = connected;
                let cur_len = self.driver.world.displays().map_or(0, |d| d.len());
                if connected && cur_len < 2 {
                    self.driver.world.apply(Op::ConnectDisplay(DISPLAY_SECOND));
                } else if !connected && cur_len > 1 {
                    self.driver.world.apply(Op::DisconnectDisplay(1));
                }
            }
            DragFaultAction::CleanQuitAndRestart => {
                self.driver
                    .input(Event::TerminateRequested(TerminateCause::Quit));
                settle_driver(&mut self.driver)?;
                // Clean quit MUST restore all parked windows and exit!
                if self.driver.exits == 0 {
                    return Err(Failure::assert(
                        "clean-quit-exits",
                        "TerminateRequested(Quit) did not emit Effect::Exit after settling",
                    ));
                }
                self.restart_daemon(false);
            }
            DragFaultAction::CrashAndReboot => {
                self.restart_daemon(true);
            }
            DragFaultAction::CrashSameBoot => {
                self.restart_daemon(false);
            }
            DragFaultAction::Retile => {
                self.driver.command("retile");
            }
        }
        settle_driver(&mut self.driver)?;
        Ok(self.snap())
    }
}

pub struct DragFaultHost;

impl Host for DragFaultHost {
    type App = DragFaultApp;
    type Action = DragFaultAction;
    type Reply = DragFaultSnap;
    type Snap = DragFaultSnap;

    fn open(&self, ctx: &HostCtx) -> Result<DragFaultApp, Failure> {
        DragFaultApp::open_fresh(ctx.bug.as_deref() == Some(DRAG_BUG))
    }

    fn act(
        &self,
        app: &mut DragFaultApp,
        action: DragFaultAction,
        _ctx: &HostCtx,
    ) -> Result<DragFaultSnap, Failure> {
        app.apply_action(action)
    }

    fn observe(&self, app: &DragFaultApp, _ctx: &HostCtx) -> Option<DragFaultSnap> {
        Some(app.snap())
    }
}

pub struct WmDragsFaultsTest;

impl Test for WmDragsFaultsTest {
    type State = ();
    type Action = DragFaultAction;

    fn info(&self) -> TestInfo {
        TestInfo {
            id: "wm-drags-faults".to_owned(),
            description: Some(
                "Interactive drags, rules, triggers, journal write faults, boot-session reboot, and clean quit model"
                    .to_owned(),
            ),
            max_steps: Some(25),
            bug: Some(DRAG_BUG.to_owned()),
            services: None,
            hosts: vec!["df".to_owned()],
            concurrency: None,
            allow_pending: None,
            processes: None,
            cover: None,
        }
    }

    fn hosts(&self) -> Hosts {
        Hosts::new().host("df", DragFaultHost)
    }

    fn state(&self) {}

    fn choices(&self, w: &World<'_, ()>) -> Vec<Choice<DragFaultAction>> {
        let app = w.app::<DragFaultApp>("df");
        let n = app.driver.world.window_ids_sorted().len();
        let mut c = Vec::new();

        if n < 5 {
            c.push(Choice::exact(DragFaultAction::OpenWindow { app: 0 }).weight(3));
            c.push(Choice::exact(DragFaultAction::OpenWindow { app: 1 }).weight(3));
        }
        if n > 0 {
            let max_i = n.min(3);
            for idx in 0..max_i {
                c.push(Choice::exact(DragFaultAction::CloseWindow { idx }));
                c.push(
                    Choice::exact(DragFaultAction::StartDrag {
                        idx,
                        to_x: 300 + (idx as i32) * 200,
                        to_y: 200,
                    })
                    .weight(2),
                );
                c.push(Choice::exact(DragFaultAction::MoveWindowToWs {
                    idx,
                    ws: 2,
                    follow: false,
                }));
                c.push(Choice::exact(DragFaultAction::MoveWindowToWs {
                    idx,
                    ws: 1,
                    follow: true,
                }));
            }
        }
        if app.pointer_down {
            c.push(
                Choice::exact(DragFaultAction::EndDrag {
                    at_x: 400,
                    at_y: 250,
                })
                .weight(4),
            );
        }
        for ws in 1..=3 {
            c.push(Choice::exact(DragFaultAction::SwitchWorkspace { ws }).weight(2));
        }
        c.push(Choice::exact(DragFaultAction::BackAndForth));
        c.push(Choice::exact(DragFaultAction::TriggerCycle).weight(2));
        c.push(Choice::exact(DragFaultAction::TriggerLayout));
        c.push(Choice::exact(DragFaultAction::FocusDir { right: true }));
        c.push(Choice::exact(DragFaultAction::FocusDir { right: false }));
        c.push(Choice::exact(DragFaultAction::MoveDir { right: true }));
        c.push(Choice::exact(DragFaultAction::ToggleFullscreenCmd));
        c.push(Choice::exact(DragFaultAction::BalanceCmd));
        c.push(Choice::exact(DragFaultAction::FlattenCmd));
        c.push(Choice::exact(DragFaultAction::FailNextFileWrite).weight(2));
        c.push(Choice::exact(DragFaultAction::DropNotificationBurst));
        c.push(Choice::exact(DragFaultAction::AppSwitcherCommit));
        c.push(Choice::exact(DragFaultAction::ToggleSecondDisplay {
            connected: !app.second_display,
        }));
        c.push(Choice::exact(DragFaultAction::CleanQuitAndRestart).weight(2));
        c.push(Choice::exact(DragFaultAction::CrashAndReboot));
        c.push(Choice::exact(DragFaultAction::CrashSameBoot).weight(2));
        c.push(Choice::exact(DragFaultAction::Retile));
        c
    }

    fn act(&self, w: &mut World<'_, ()>, action: DragFaultAction) -> Result<(), Failure> {
        w.send("df", action);
        Ok(())
    }

    fn check(&self, w: &World<'_, ()>) -> Result<(), Failure> {
        let app = w.app::<DragFaultApp>("df");
        let d = &app.driver;

        if app.bug_enabled && app.pointer_down {
            return Err(Failure::assert(
                "planted-drag-bug",
                "planted drag bug triggered while pointer down",
            ));
        }

        if let Err(v) = d.wm.check_invariants() {
            return Err(Failure::assert("drag-wm-invariants", format!("{v:?}")));
        }

        // After LeftMouseUp (pointer_down == false), drag state MUST NOT stay active!
        if !app.pointer_down && d.wm.drag().dragging().is_some() {
            return Err(Failure::assert(
                "drag-clears-on-mouseup",
                format!(
                    "pointer is up but drag is still active: {:?}",
                    d.wm.drag().dragging()
                ),
            ));
        }

        // Never remain wedged busy after settling.
        if is_quiet(d) && d.wm.phase().is_busy() {
            return Err(Failure::assert(
                "drag-not-wedged-busy",
                format!("Wm wedged busy: {:?}", d.wm.phase()),
            ));
        }

        // Visible windows must stay on-screen when pointer is up & settled.
        let displays = d.world.displays().unwrap_or_default();
        if !is_quiet(d)
            || app.pointer_down
            || !d.wm.enablement().is_enabled()
            || displays.is_empty()
        {
            return Ok(());
        }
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
            let Some(disp_uuid) = vws.display_of(ws) else {
                continue;
            };
            if vws
                .display_state(disp_uuid)
                .is_some_and(DisplayWorkspaceState::is_suspended)
            {
                continue;
            }
            if vws.is_workspace_visible(ws) {
                let onscreen = displays.iter().any(|disp| {
                    let inter = info.frame.intersection(disp.visible_area);
                    inter.width() > 20.0 && inter.height() > 20.0
                });
                if !onscreen {
                    return Err(Failure::assert(
                        "drag-visible-window-onscreen",
                        format!(
                            "visible ws {} window {wid:?} stranded off-screen at {:?} (park_state={:?})",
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
