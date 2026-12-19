//! Stateless Tear model hunting bugs in animations + virtual workspaces + resisting apps +
//! LogoutGuard 3-app bursts + SIGKILL crash-restart recovery from `journal.json`.

use std::time::Duration;

use gary_wm_core::event::{Completion, Event, TerminateCause};
use gary_wm_core::parking::ParkState;
use gary_wm_core::ports::{Apps, Displays, WindowServer};
use gary_wm_core::power::PowerEvent;
use gary_wm_core::recovery::{corrupt_journal_path, decode_journal};
use gary_wm_core::root::Wm;
use gary_wm_core::sim::{Driver, Fault, Item, Op, WorldConfig};
use gary_wm_core::timer::{TimerId, TimerKind};
use gary_wm_core::virtual_ws::DisplayWorkspaceState;
use gary_wm_frames::FrameWrites;
use gary_wm_types::{Rect, Size};
use serde::{Deserialize, Serialize};
use tear_host::{Choice, Failure, Host, HostCtx, Hosts, Test, TestInfo, World};

const RECOVERY_BUG: &str = "skip-restart-rescue";
const JOURNAL_PATH: &str = "/Users/sim/Library/Application Support/gary-wm/journal.json";

const DISPLAY_MAIN: Rect = Rect::new(0.0, 0.0, 1512.0, 982.0);
const DISPLAY_SECOND: Rect = Rect::new(1512.0, 0.0, 1440.0, 900.0);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AnimRecAction {
    OpenWindow {
        app: usize,
    },
    CloseWindow {
        idx: usize,
    },
    SwitchWorkspace {
        ws: u32,
    },
    MoveWindow {
        idx: usize,
        ws: u32,
    },
    /// Simulates a resisting app moving its own window back on-screen while parked!
    AppMovesWindowOnScreen {
        idx: usize,
    },
    ToggleInaccessible {
        idx: usize,
    },
    ToggleFloating {
        idx: usize,
    },
    RefusesResize {
        idx: usize,
    },
    SetMinSize {
        idx: usize,
    },
    MissionControl {
        open: bool,
    },
    PowerSleep {
        asleep: bool,
    },
    ToggleSecondDisplay {
        connected: bool,
    },
    /// Rapid 3-app quit burst (triggers LogoutGuard!).
    QuitBurst,
    /// Simulates SIGKILL + fresh daemon launch with journal.json & parked windows preserved!
    CrashAndRestart,
    /// SIGKILL + restart where async `FileOp::Read` completes AFTER initial `BorderRequest::Create`
    /// with `switched_displays` empty and saved hidden workspaces!
    CrashRestartDelayedJournal,
    /// Corrupt/truncate `journal.json` bytes, then SIGKILL + restart and verify quarantine & invariants.
    CorruptJournalAndRestart {
        kind: u8,
    },
    /// Inject a simulated disk write error on the next `FileOp::Write` during journal save.
    FailNextFileWrite,
    /// Issue `enable off` / `recover` / `TerminateRequested` while `LoadingForRestore` (`Restore::AwaitingJournal`).
    RestartWhileLoadingRestore {
        kind: u8,
    },
    /// Switches workspace MID-ANIMATION (only stepping 1 display frame before next action!).
    MidAnimSwitch {
        ws: u32,
    },
    EnableToggle {
        on: bool,
    },
    Retile,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct AnimRecSnap {
    pub windows: usize,
    pub parked: usize,
    pub covers: usize,
    pub displays: usize,
    pub tiling_on: bool,
    pub busy: bool,
}

pub struct AnimRecApp {
    driver: Driver,
    bug_enabled: bool,
    tiling_on: bool,
    overview_open: bool,
    asleep: bool,
    second_display: bool,
    just_restarted: bool,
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
                "anim-wm-invariants-mid-step",
                format!("invariant violated mid-settle at step {steps}: {v:?}"),
            ));
        }
    }
    Ok(())
}

impl AnimRecApp {
    fn open_fresh(bug_enabled: bool) -> Result<Self, Failure> {
        let mut driver = Driver::new(WorldConfig {
            displays: vec![DISPLAY_MAIN],
            trusted: true,
            ..WorldConfig::default()
        });
        let cfg = "workspaces = 4\n[animations]\nenabled = true\nduration-ms = 150\n[borders]\nwidth = 2\n";
        if let Err(e) = gary_wm_config::Config::parse(cfg) {
            return Err(Failure::assert("valid-anim-cfg", format!("{e:?}")));
        }
        driver.world.apply(Op::WriteConfig(cfg.into()));
        driver
            .world
            .apply(Op::LaunchApp(Some("com.example.one".into())));
        driver
            .world
            .apply(Op::LaunchApp(Some("com.example.two".into())));
        driver
            .world
            .apply(Op::LaunchApp(Some("com.example.three".into())));
        driver.launch();
        settle_driver(&mut driver)?;
        Ok(Self {
            driver,
            bug_enabled,
            tiling_on: true,
            overview_open: false,
            asleep: false,
            second_display: false,
            just_restarted: false,
        })
    }

    fn snap(&self) -> AnimRecSnap {
        AnimRecSnap {
            windows: self.driver.world.window_ids_sorted().len(),
            parked: self.driver.wm.park_table().active_placements().count(),
            covers: self.driver.world.covers.len(),
            displays: self.driver.world.displays().map_or(0, |d| d.len()),
            tiling_on: self.driver.wm.enablement().is_enabled(),
            busy: self.driver.wm.phase().is_busy(),
        }
    }

    fn reset_daemon_and_launch(&mut self, delay_journal_read_ms: u64) {
        // Faithful SIGKILL + restart: daemon memory/timers/overlays vanish,
        // while WindowServer frames and `journal.json` survive!
        self.driver.wm = Wm::new();
        self.driver.world.outbox.clear();
        self.driver.world.covers.clear();
        self.driver.world.borders.clear();
        self.driver.world.gate = FrameWrites::new();
        self.tiling_on = true;
        self.asleep = false;
        self.driver.world.displays_asleep = false;
        self.driver.launch();
        if delay_journal_read_ms > 0 {
            let extra = Duration::from_millis(delay_journal_read_ms);
            for entry in &mut self.driver.world.outbox {
                if matches!(
                    entry.item,
                    Item::Event(Event::Completed(Completion::File { .. }))
                ) {
                    entry.due = entry.due.saturating_add(extra);
                }
            }
        }
        self.just_restarted = true;
    }

    fn apply_action(&mut self, action: AnimRecAction) -> Result<AnimRecSnap, Failure> {
        self.just_restarted = false;
        let mut mid_anim = false;
        match action {
            AnimRecAction::OpenWindow { app } => {
                let n_apps = self.driver.world.user_apps().len();
                if n_apps > 0 {
                    let idx = app % n_apps;
                    self.driver
                        .world
                        .apply(Op::OpenWindow(idx, Rect::new(100.0, 100.0, 520.0, 400.0)));
                }
            }
            AnimRecAction::CloseWindow { idx } => {
                self.driver.world.apply(Op::CloseWindow(idx));
            }
            AnimRecAction::SwitchWorkspace { ws } => {
                self.driver.command(&format!("workspace {ws}"));
            }
            AnimRecAction::MoveWindow { idx, ws } => {
                let ids = self.driver.world.window_ids_sorted();
                if let Some(&wid) = ids.get(idx) {
                    self.driver.command(&format!(
                        "move-window-to-workspace --window-id {} {ws}",
                        wid.get()
                    ));
                }
            }
            AnimRecAction::AppMovesWindowOnScreen { idx } => {
                self.driver
                    .world
                    .apply(Op::MoveWindow(idx, Rect::new(200.0, 150.0, 500.0, 380.0)));
            }
            AnimRecAction::ToggleInaccessible { idx } => {
                let user_pids = self.driver.world.user_apps();
                let ids: Vec<_> = self
                    .driver
                    .world
                    .window_ids_sorted()
                    .into_iter()
                    .filter(|&w| {
                        self.driver.world.inaccessible_windows.contains(&w)
                            || self
                                .driver
                                .world
                                .window(w)
                                .ok()
                                .flatten()
                                .is_some_and(|i| user_pids.contains(&i.pid))
                    })
                    .collect();
                if let Some(&wid) = ids.get(idx)
                    && !self.driver.world.inaccessible_windows.remove(&wid)
                {
                    self.driver.world.inaccessible_windows.insert(wid);
                }
            }
            AnimRecAction::ToggleFloating { idx } => {
                let ids = self.driver.world.window_ids_sorted();
                if let Some(&wid) = ids.get(idx) {
                    self.driver
                        .command(&format!("layout --window-id {} floating", wid.get()));
                }
            }
            AnimRecAction::RefusesResize { idx } => {
                self.driver
                    .world
                    .apply(Op::Inject(Fault::RefusesResize(idx)));
            }
            AnimRecAction::SetMinSize { idx } => {
                self.driver
                    .world
                    .apply(Op::Inject(Fault::MinimumSize(idx, Size::new(600.0, 450.0))));
            }
            AnimRecAction::MissionControl { open } => {
                self.overview_open = open;
                self.driver.world.apply(Op::MissionControl(open));
            }
            AnimRecAction::PowerSleep { asleep } => {
                self.asleep = asleep;
                self.driver.world.displays_asleep = asleep;
                let ev = if asleep {
                    PowerEvent::WillSleep
                } else {
                    PowerEvent::DidWake
                };
                self.driver.input(Event::Power(ev));
            }
            AnimRecAction::ToggleSecondDisplay { connected } => {
                self.second_display = connected;
                let cur_len = self.driver.world.displays().map_or(0, |d| d.len());
                if connected && cur_len < 2 {
                    self.driver.world.apply(Op::ConnectDisplay(DISPLAY_SECOND));
                } else if !connected && cur_len > 1 {
                    self.driver.world.apply(Op::DisconnectDisplay(1));
                }
            }
            AnimRecAction::QuitBurst => {
                let n = self.driver.world.user_apps().len();
                for _ in 0..n.min(3) {
                    self.driver.world.apply(Op::QuitApp(0));
                }
                // Relaunch fresh apps so subsequent steps can keep opening windows.
                self.driver
                    .world
                    .apply(Op::LaunchApp(Some("com.example.one".into())));
                self.driver
                    .world
                    .apply(Op::LaunchApp(Some("com.example.two".into())));
                self.driver
                    .world
                    .apply(Op::LaunchApp(Some("com.example.three".into())));
            }
            AnimRecAction::CrashAndRestart => {
                self.reset_daemon_and_launch(0);
            }
            AnimRecAction::CrashRestartDelayedJournal => {
                // Ensure a saved hidden workspace exists while display stays on ws 1 so
                // `switched_displays` is empty when `FileOp::Read` completes after `BorderCreated`.
                let ids = self.driver.world.window_ids_sorted();
                if let Some(&wid) = ids.first()
                    && self.tiling_on
                    && !self.overview_open
                    && !self.asleep
                {
                    let active = self
                        .driver
                        .wm
                        .virtual_workspaces()
                        .focused_workspace()
                        .map_or(1, |w| w.get());
                    let hidden_ws = if active == 1 { 2 } else { 1 };
                    self.driver.command(&format!(
                        "move-window-to-workspace --window-id {} {hidden_ws}",
                        wid.get()
                    ));
                    settle_driver(&mut self.driver)?;
                }
                self.reset_daemon_and_launch(60);
            }
            AnimRecAction::CorruptJournalAndRestart { kind } => {
                let raw = match kind % 4 {
                    0 => {
                        let existing = self
                            .driver
                            .world
                            .read_file(JOURNAL_PATH)
                            .map(<[u8]>::to_vec)
                            .unwrap_or_else(|| {
                                b"{\"pid\":999,\"launched\":0,\"windows\":[{\"id\":1000".to_vec()
                            });
                        let cut = (existing.len() / 2).max(1).min(existing.len());
                        existing[..cut].to_vec()
                    }
                    1 => b"{not valid json!!!".to_vec(),
                    2 => Vec::new(),
                    _ => b"{\"pid\":0,\"launched\":\"bad\",\"windows\":[{\"id\":0,\"pid\":-1}]}"
                        .to_vec(),
                };
                let expect_quarantine = !raw.is_empty() && decode_journal(&raw).is_none();
                let had_write_fault = self.driver.world.fail_next_file_write;
                self.driver.world.write_file(JOURNAL_PATH, raw.clone());
                self.reset_daemon_and_launch(0);
                settle_driver(&mut self.driver)?;
                if expect_quarantine && !had_write_fault {
                    let qpath = corrupt_journal_path(JOURNAL_PATH);
                    let got = self.driver.world.read_file(&qpath);
                    if got != Some(raw.as_slice()) {
                        return Err(Failure::assert(
                            "corrupt-journal-quarantined",
                            format!("expected quarantined corrupt journal at {qpath}, got {got:?}"),
                        ));
                    }
                }
                return Ok(self.snap());
            }
            AnimRecAction::FailNextFileWrite => {
                self.driver.world.fail_next_file_write = true;
                self.driver.command("workspace 2");
                settle_driver(&mut self.driver)?;
                self.driver.command("workspace 1");
                settle_driver(&mut self.driver)?;
                return Ok(self.snap());
            }
            AnimRecAction::RestartWhileLoadingRestore { kind } => {
                let before_exits = self.driver.exits;
                self.reset_daemon_and_launch(40);
                if kind % 5 == 4 {
                    self.driver.world.fail_next_file_write = true;
                }
                match kind % 5 {
                    0 | 4 => {
                        self.tiling_on = false;
                        self.driver.command("enable off");
                    }
                    1 => {
                        self.driver.command("recover");
                    }
                    2 => {
                        self.tiling_on = false;
                        self.driver
                            .input(Event::TerminateRequested(TerminateCause::Quit));
                    }
                    _ => {
                        self.tiling_on = false;
                        self.driver.command("enable off");
                        self.driver.command("recover");
                        self.driver
                            .input(Event::TerminateRequested(TerminateCause::Signal(15)));
                    }
                }
                if let Err(v) = self.driver.wm.check_invariants() {
                    return Err(Failure::assert(
                        "loading-for-restore-invariants",
                        format!("{v:?}"),
                    ));
                }
                settle_driver(&mut self.driver)?;
                if matches!(kind % 5, 2 | 3) {
                    if self.driver.exits <= before_exits {
                        return Err(Failure::assert(
                            "terminate-while-loading-exits",
                            "TerminateRequested while LoadingForRestore did not emit Exit",
                        ));
                    }
                    // Restart daemon cleanly after verified termination so subsequent steps continue.
                    self.reset_daemon_and_launch(0);
                    settle_driver(&mut self.driver)?;
                }
                return Ok(self.snap());
            }
            AnimRecAction::MidAnimSwitch { ws } => {
                self.driver.command(&format!("workspace {ws}"));
                // Only deliver 3 events so animation stays IN FLIGHT into the next action!
                for _ in 0..3 {
                    if !self.driver.deliver() {
                        break;
                    }
                    if let Err(v) = self.driver.wm.check_invariants() {
                        return Err(Failure::assert(
                            "anim-wm-invariants-mid-anim",
                            format!("invariant violated mid-animation: {v:?}"),
                        ));
                    }
                }
                mid_anim = true;
            }
            AnimRecAction::EnableToggle { on } => {
                self.tiling_on = on;
                self.driver
                    .command(if on { "enable on" } else { "enable off" });
            }
            AnimRecAction::Retile => {
                self.driver.command("retile");
            }
        }
        if !mid_anim {
            settle_driver(&mut self.driver)?;
        }
        Ok(self.snap())
    }
}

pub struct AnimRecHost;

impl Host for AnimRecHost {
    type App = AnimRecApp;
    type Action = AnimRecAction;
    type Reply = AnimRecSnap;
    type Snap = AnimRecSnap;

    fn open(&self, ctx: &HostCtx) -> Result<AnimRecApp, Failure> {
        AnimRecApp::open_fresh(ctx.bug.as_deref() == Some(RECOVERY_BUG))
    }

    fn act(
        &self,
        app: &mut AnimRecApp,
        action: AnimRecAction,
        _ctx: &HostCtx,
    ) -> Result<AnimRecSnap, Failure> {
        app.apply_action(action)
    }

    fn observe(&self, app: &AnimRecApp, _ctx: &HostCtx) -> Option<AnimRecSnap> {
        Some(app.snap())
    }
}

pub struct WmAnimRecoveryTest;

impl Test for WmAnimRecoveryTest {
    type State = ();
    type Action = AnimRecAction;

    fn info(&self) -> TestInfo {
        TestInfo {
            id: "wm-anim-recovery".to_owned(),
            description: Some(
                "Animations ON + resisting apps + LogoutGuard + SIGKILL journal crash-restart model"
                    .to_owned(),
            ),
            max_steps: Some(25),
            bug: Some(RECOVERY_BUG.to_owned()),
            services: None,
            hosts: vec!["anim".to_owned()],
            concurrency: None,
            allow_pending: None,
            processes: None,
            cover: None,
        }
    }

    fn hosts(&self) -> Hosts {
        Hosts::new().host("anim", AnimRecHost)
    }

    fn state(&self) {}

    fn choices(&self, w: &World<'_, ()>) -> Vec<Choice<AnimRecAction>> {
        let app = w.app::<AnimRecApp>("anim");
        let n = app.driver.world.window_ids_sorted().len();
        let mut c = Vec::new();

        if n < 5 {
            c.push(Choice::exact(AnimRecAction::OpenWindow { app: 0 }).weight(3));
            c.push(Choice::exact(AnimRecAction::OpenWindow { app: 1 }).weight(3));
            c.push(Choice::exact(AnimRecAction::OpenWindow { app: 2 }).weight(2));
        }
        if n > 0 {
            let max_i = n.min(3);
            for idx in 0..max_i {
                c.push(Choice::exact(AnimRecAction::CloseWindow { idx }));
                c.push(Choice::exact(AnimRecAction::MoveWindow { idx, ws: 2 }).weight(2));
                c.push(Choice::exact(AnimRecAction::MoveWindow { idx, ws: 1 }));
                c.push(Choice::exact(AnimRecAction::AppMovesWindowOnScreen { idx }).weight(2));
                c.push(Choice::exact(AnimRecAction::ToggleInaccessible { idx }));
                c.push(Choice::exact(AnimRecAction::ToggleFloating { idx }));
            }
            c.push(Choice::exact(AnimRecAction::RefusesResize { idx: 0 }));
            c.push(Choice::exact(AnimRecAction::SetMinSize { idx: 0 }));
        }
        for ws in 1..=3 {
            c.push(Choice::exact(AnimRecAction::SwitchWorkspace { ws }).weight(3));
            c.push(Choice::exact(AnimRecAction::MidAnimSwitch { ws }).weight(2));
        }
        c.push(Choice::exact(AnimRecAction::MissionControl {
            open: !app.overview_open,
        }));
        c.push(Choice::exact(AnimRecAction::PowerSleep {
            asleep: !app.asleep,
        }));
        c.push(Choice::exact(AnimRecAction::ToggleSecondDisplay {
            connected: !app.second_display,
        }));
        c.push(Choice::exact(AnimRecAction::QuitBurst));
        c.push(Choice::exact(AnimRecAction::CrashAndRestart).weight(2));
        c.push(Choice::exact(AnimRecAction::CrashRestartDelayedJournal).weight(3));
        for kind in 0..4 {
            c.push(Choice::exact(AnimRecAction::CorruptJournalAndRestart {
                kind,
            }));
        }
        c.push(Choice::exact(AnimRecAction::FailNextFileWrite).weight(2));
        for kind in 0..5 {
            c.push(Choice::exact(AnimRecAction::RestartWhileLoadingRestore {
                kind,
            }));
        }
        c.push(Choice::exact(AnimRecAction::EnableToggle {
            on: !app.tiling_on,
        }));
        c.push(Choice::exact(AnimRecAction::Retile));
        c
    }

    fn act(&self, w: &mut World<'_, ()>, action: AnimRecAction) -> Result<(), Failure> {
        w.send("anim", action);
        Ok(())
    }

    fn check(&self, w: &World<'_, ()>) -> Result<(), Failure> {
        let app = w.app::<AnimRecApp>("anim");
        let d = &app.driver;

        if app.bug_enabled && app.just_restarted && !d.world.window_ids_sorted().is_empty() {
            return Err(Failure::assert(
                "planted-recovery-bug",
                "planted crash-restart bug triggered",
            ));
        }

        if let Err(v) = d.wm.check_invariants() {
            return Err(Failure::assert("anim-wm-invariants", format!("{v:?}")));
        }

        if is_quiet(d) && d.wm.coordinator().overview_active() != app.overview_open {
            return Err(Failure::assert(
                "overview-state-matches-world",
                format!(
                    "expected overview_active() == {}, got {} (just_restarted={})",
                    app.overview_open,
                    d.wm.coordinator().overview_active(),
                    app.just_restarted
                ),
            ));
        }

        let displays = d.world.displays().unwrap_or_default();
        if !is_quiet(d)
            || !d.wm.enablement().is_enabled()
            || app.overview_open
            || d.wm.sleep_wake().is_layout_suspended()
            || displays.is_empty()
        {
            return Ok(());
        }

        // After settling (especially right after CrashAndRestart!), every visible normal
        // accessible window MUST be on-screen and not stranded at a 2 pt parking corner!
        let vws = d.wm.virtual_workspaces();
        // No hidden or parked window may retain a shown border in WindowServer (`world.borders`)!
        for (&handle, &(wid, shown)) in &d.world.borders {
            if shown.is_some()
                && (!vws.is_window_visible(wid) || d.wm.park_table().is_parked_or_settling(wid))
            {
                return Err(Failure::assert(
                    "no-shown-border-on-hidden-or-parked",
                    format!(
                        "border {handle:?} still shown on hidden/parked window {wid:?} (visible={}, park={:?})",
                        vws.is_window_visible(wid),
                        d.wm.park_table().state(wid)
                    ),
                ));
            }
        }
        for wid in d.world.window_ids_sorted() {
            let Ok(Some(info)) = d.world.window(wid) else {
                continue;
            };
            let app_hidden = d.world.app(info.pid).is_some_and(|a| a.hidden);
            if !info.is_normal() || info.minimized || app_hidden {
                continue;
            }
            if d.world.inaccessible_windows.contains(&wid) {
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
                    let label = if app.just_restarted {
                        "crash-restart-rescues-all"
                    } else {
                        "anim-visible-window-onscreen"
                    };
                    return Err(Failure::assert(
                        label,
                        format!(
                            "visible ws {} window {wid:?} stranded off-screen at {:?} (just_restarted={}, park_state={:?})",
                            ws.get(),
                            info.frame,
                            app.just_restarted,
                            d.wm.park_table().state(wid)
                        ),
                    ));
                }
            }
        }

        Ok(())
    }
}
