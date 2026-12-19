//! Tear model for `CloseWatch` and end-to-end early close-fade handling in `Wm`.
//!
//! Exercises:
//! 1. Direct `CloseWatch` state machine under arbitrary arm, alpha fade, hostile
//!    non-finite/out-of-range alpha, recovery, timeout, stale token, remove, and reset
//!    schedules.
//! 2. Full `Wm` (`Driver`) with tiled windows, borders enabled, `CloseHint(Window/App)`,
//!    titlebar `LeftMouseUp`, `SetWindowAlpha`, `CloseWindow`, `MoveWindow`, `MissionControl`,
//!    and `enable off/on`, verifying `Wm::check_invariants` and border-suppression contracts
//!    after every step.

use std::collections::BTreeMap;
use std::time::Duration;

use gary_wm_core::close_watch::{
    CloseHintKind, CloseWatch, CloseWatchAction, CloseWatchEvent, CloseWatchState,
};
use gary_wm_core::effect::Effect;
use gary_wm_core::event::Event;
use gary_wm_core::sim::{Driver, Op, WorldConfig};
use gary_wm_core::time::Instant;
use gary_wm_core::timer::{TimerCommand, TimerKind, Token, Tokens};
use gary_wm_types::{Point, Rect, WindowId};
use serde::{Deserialize, Serialize};
use tear_host::{Choice, Failure, Host, HostCtx, Hosts, Test, TestInfo, World};

const CLOSE_WATCH_BUG: &str = "close-watch-bug";

fn wid(n: u32) -> WindowId {
    WindowId::new(n).expect("non-zero wid")
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CloseWatchTestAction {
    UnitArm { w: u32, baseline_kind: u8 },
    UnitTick { a1_kind: u8, a2_kind: u8, stale: bool, dt_ms: u64 },
    UnitRemove { w: u32 },
    UnitReset,
    SimOpenWindow { app: usize },
    SimCloseHint { app_scope: bool },
    SimTitlebarClick { win_idx: usize },
    SimSetAlpha { win_idx: usize, alpha_kind: u8 },
    SimCloseWindow { win_idx: usize },
    SimMoveWindow { win_idx: usize },
    SimMissionControl { open: bool },
    SimEnable { on: bool },
    SimAdvance { ms: u64 },
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct CloseWatchSnap {
    pub unit_idle: bool,
    pub wm_idle: bool,
    pub wm_windows: usize,
}

fn alpha_from_kind(kind: u8) -> Option<f64> {
    match kind % 10 {
        0 => Some(1.0),
        1 => Some(0.99),
        2 => Some(0.95),
        3 => Some(0.85),
        4 => Some(0.60),
        5 => Some(0.45),
        6 => Some(0.02),
        7 => Some(0.0),
        8 => None,
        _ => Some(f64::NAN),
    }
}

fn baseline_from_kind(kind: u8) -> f64 {
    match kind % 6 {
        0 => 1.0,
        1 => 0.80,
        2 => 0.50,
        3 => 0.05,
        4 => 0.0,
        _ => f64::INFINITY,
    }
}

pub struct CloseWatchApp {
    unit: CloseWatch,
    tokens: Tokens,
    unit_now: Instant,
    unit_active_token: Option<Token>,
    driver: Driver,
    bug_enabled: bool,
}

impl CloseWatchApp {
    fn open_fresh(bug_enabled: bool) -> Self {
        let mut driver = Driver::new(WorldConfig::default());
        driver.world.apply(Op::WriteConfig(
            "workspaces = 2\n[borders]\nwidth = 3\n[animations]\nenabled = false\n".into(),
        ));
        driver.world.apply(Op::GrantAccessibility);
        driver.world.apply(Op::LaunchApp(Some("com.test.alpha".into())));
        driver.world.apply(Op::LaunchApp(Some("com.test.beta".into())));
        driver.world.apply(Op::OpenWindow(0, Rect::new(40.0, 60.0, 500.0, 400.0)));
        driver.world.apply(Op::OpenWindow(1, Rect::new(600.0, 60.0, 500.0, 400.0)));
        driver.launch();
        settle_driver(&mut driver, 600);
        Self {
            unit: CloseWatch::new(),
            tokens: Tokens::new(),
            unit_now: Instant::from_nanos(1_000_000_000),
            unit_active_token: None,
            driver,
            bug_enabled,
        }
    }

    fn snap(&self) -> CloseWatchSnap {
        CloseWatchSnap {
            unit_idle: self.unit.is_idle(),
            wm_idle: self.driver.wm.close_watch().is_idle(),
            wm_windows: self.driver.world.window_ids_sorted().len(),
        }
    }

    fn sync_unit_token(&mut self, effects: &[Effect]) {
        for e in effects {
            match e {
                Effect::Timer(TimerCommand::Arm { id, .. }) if id.kind == TimerKind::CloseWatch => {
                    self.unit_active_token = Some(id.token);
                }
                Effect::Timer(TimerCommand::Cancel(id))
                    if id.kind == TimerKind::CloseWatch && self.unit_active_token == Some(id.token) =>
                {
                    self.unit_active_token = None;
                }
                _ => {}
            }
        }
        if self.unit.is_idle() {
            self.unit_active_token = None;
        }
    }

    fn apply_action(&mut self, action: CloseWatchTestAction) -> Result<CloseWatchSnap, Failure> {
        if self.bug_enabled {
            return Err(Failure::assert("close-watch-injected-bug", "injected bug"));
        }
        match action {
            CloseWatchTestAction::UnitArm { w, baseline_kind } => {
                let w = wid(w);
                let out = self.unit.step(
                    CloseWatchEvent::Arm {
                        window: w,
                        baseline: baseline_from_kind(baseline_kind),
                        now: self.unit_now,
                    },
                    &mut self.tokens,
                );
                self.sync_unit_token(&out.effects);
            }
            CloseWatchTestAction::UnitTick { a1_kind, a2_kind, stale, dt_ms } => {
                self.unit_now = self.unit_now.saturating_add(Duration::from_millis(dt_ms));
                let token = if stale {
                    self.tokens.issue()
                } else {
                    self.unit_active_token.unwrap_or_else(|| self.tokens.issue())
                };
                let mut alphas = BTreeMap::new();
                alphas.insert(wid(1), alpha_from_kind(a1_kind));
                alphas.insert(wid(2), alpha_from_kind(a2_kind));
                let was_closing_1 = self.unit.is_closing(wid(1));
                let was_closing_2 = self.unit.is_closing(wid(2));
                let out = self.unit.step(
                    CloseWatchEvent::Tick { token, now: self.unit_now, alphas },
                    &mut self.tokens,
                );
                if stale && !out.actions.is_empty() {
                    return Err(Failure::assert("stale-tick-acted", format!("{:?}", out.actions)));
                }
                if was_closing_1 && out.actions.contains(&CloseWatchAction::EarlyClose(wid(1))) {
                    return Err(Failure::assert("double-early-close-1", "EarlyClose emitted twice"));
                }
                if was_closing_2 && out.actions.contains(&CloseWatchAction::EarlyClose(wid(2))) {
                    return Err(Failure::assert("double-early-close-2", "EarlyClose emitted twice"));
                }
                self.sync_unit_token(&out.effects);
            }
            CloseWatchTestAction::UnitRemove { w } => {
                let out = self.unit.step(CloseWatchEvent::WindowRemoved(wid(w)), &mut self.tokens);
                if !out.actions.is_empty() {
                    return Err(Failure::assert("remove-emitted-action", format!("{:?}", out.actions)));
                }
                self.sync_unit_token(&out.effects);
            }
            CloseWatchTestAction::UnitReset => {
                let suppressed: Vec<WindowId> = self
                    .unit
                    .windows()
                    .filter(|&w| self.unit.is_border_suppressed(w))
                    .collect();
                let out = self.unit.step(CloseWatchEvent::Reset, &mut self.tokens);
                for w in suppressed {
                    let recovered = out.actions.contains(&CloseWatchAction::RestoreBorder(w))
                        || out.actions.contains(&CloseWatchAction::AbortClose(w));
                    if !recovered {
                        return Err(Failure::assert(
                            "reset-dropped-suppressed-window",
                            format!("suppressed {w} missing recovery action in {:?}", out.actions),
                        ));
                    }
                }
                self.sync_unit_token(&out.effects);
            }
            CloseWatchTestAction::SimOpenWindow { app } => {
                if self.driver.world.window_ids_sorted().len() < 4 {
                    self.driver
                        .world
                        .apply(Op::OpenWindow(app % 2, Rect::new(100.0, 100.0, 500.0, 400.0)));
                    settle_driver(&mut self.driver, 80);
                }
            }
            CloseWatchTestAction::SimCloseHint { app_scope } => {
                let kind = if app_scope { CloseHintKind::App } else { CloseHintKind::Window };
                self.driver.input(Event::CloseHint(kind));
            }
            CloseWatchTestAction::SimTitlebarClick { win_idx } => {
                let wins = self.driver.world.window_ids_sorted();
                if let Some(&w) = wins.get(win_idx % wins.len().max(1))
                    && let Some(win) = self.driver.wm.coordinator().windows().get(w)
                {
                    let f = win.frame;
                    self.driver.input(Event::LeftMouseUp {
                        at: Point::new(f.min_x() + 18.0, f.min_y() + 18.0),
                    });
                }
            }
            CloseWatchTestAction::SimSetAlpha { win_idx, alpha_kind } => {
                if let Some(a) = alpha_from_kind(alpha_kind) {
                    let wins = self.driver.world.window_ids_sorted();
                    if let Some(&w) = wins.get(win_idx % wins.len().max(1)) {
                        self.driver.world.set_window_alpha(w, a);
                    }
                }
            }
            CloseWatchTestAction::SimCloseWindow { win_idx } => {
                let wins = self.driver.world.window_ids_sorted();
                if !wins.is_empty() {
                    self.driver.world.apply(Op::CloseWindow(win_idx % wins.len()));
                    settle_driver(&mut self.driver, 40);
                }
            }
            CloseWatchTestAction::SimMoveWindow { win_idx } => {
                let wins = self.driver.world.window_ids_sorted();
                if !wins.is_empty() {
                    self.driver
                        .world
                        .apply(Op::MoveWindow(win_idx % wins.len(), Rect::new(120.0, 90.0, 500.0, 400.0)));
                    settle_driver(&mut self.driver, 30);
                }
            }
            CloseWatchTestAction::SimMissionControl { open } => {
                self.driver.world.apply(Op::MissionControl(open));
                settle_driver(&mut self.driver, 60);
            }
            CloseWatchTestAction::SimEnable { on } => {
                self.driver.command(if on { "enable on" } else { "enable off" });
                settle_driver(&mut self.driver, 80);
            }
            CloseWatchTestAction::SimAdvance { ms } => {
                settle_driver(&mut self.driver, ms);
            }
        }
        Ok(self.snap())
    }
}

fn settle_driver(d: &mut Driver, ms: u64) {
    let until = d.world.now.saturating_add(Duration::from_millis(ms));
    for _ in 0..200 {
        let Some(due) = d.world.outbox.iter().map(|e| e.due).min() else { break };
        if due > until || !d.deliver() {
            break;
        }
    }
}

pub struct CloseWatchHost;

impl Host for CloseWatchHost {
    type App = CloseWatchApp;
    type Action = CloseWatchTestAction;
    type Reply = CloseWatchSnap;
    type Snap = CloseWatchSnap;

    fn open(&self, ctx: &HostCtx) -> Result<CloseWatchApp, Failure> {
        Ok(CloseWatchApp::open_fresh(ctx.bug.as_deref() == Some(CLOSE_WATCH_BUG)))
    }

    fn act(
        &self,
        app: &mut CloseWatchApp,
        action: CloseWatchTestAction,
        _ctx: &HostCtx,
    ) -> Result<CloseWatchSnap, Failure> {
        app.apply_action(action)
    }

    fn observe(&self, app: &CloseWatchApp, _ctx: &HostCtx) -> Option<CloseWatchSnap> {
        Some(app.snap())
    }
}

pub struct CloseWatchSimTest;

impl Test for CloseWatchSimTest {
    type State = ();
    type Action = CloseWatchTestAction;

    fn info(&self) -> TestInfo {
        TestInfo {
            id: "close-watch-sim".to_owned(),
            description: Some(
                "CloseWatch direct state machine and end-to-end Wm close-fade border/retile invariants".to_owned(),
            ),
            max_steps: Some(35),
            bug: Some(CLOSE_WATCH_BUG.to_owned()),
            services: None,
            hosts: vec!["cw".to_owned()],
            concurrency: None,
            allow_pending: None,
            processes: None,
            cover: None,
        }
    }

    fn hosts(&self) -> Hosts {
        Hosts::new().host("cw", CloseWatchHost)
    }

    fn state(&self) {}

    fn choices(&self, _w: &World<'_, ()>) -> Vec<Choice<CloseWatchTestAction>> {
        let mut c = Vec::new();
        for w in 1..=2 {
            for baseline_kind in [0, 1, 3, 5] {
                c.push(Choice::exact(CloseWatchTestAction::UnitArm { w, baseline_kind }));
            }
            c.push(Choice::exact(CloseWatchTestAction::UnitRemove { w }));
        }
        for (a1, a2, dt) in [(0, 3, 16), (3, 5, 16), (5, 7, 16), (0, 2, 16), (7, 8, 400), (9, 6, 800)] {
            c.push(
                Choice::exact(CloseWatchTestAction::UnitTick {
                    a1_kind: a1,
                    a2_kind: a2,
                    stale: false,
                    dt_ms: dt,
                })
                .weight(2),
            );
        }
        c.push(Choice::exact(CloseWatchTestAction::UnitTick {
            a1_kind: 7,
            a2_kind: 7,
            stale: true,
            dt_ms: 16,
        }));
        c.push(Choice::exact(CloseWatchTestAction::UnitReset));

        c.push(Choice::exact(CloseWatchTestAction::SimOpenWindow { app: 0 }));
        c.push(Choice::exact(CloseWatchTestAction::SimOpenWindow { app: 1 }));
        c.push(Choice::exact(CloseWatchTestAction::SimCloseHint { app_scope: false }).weight(3));
        c.push(Choice::exact(CloseWatchTestAction::SimCloseHint { app_scope: true }).weight(2));
        c.push(Choice::exact(CloseWatchTestAction::SimTitlebarClick { win_idx: 0 }));
        c.push(Choice::exact(CloseWatchTestAction::SimTitlebarClick { win_idx: 1 }));
        for win_idx in 0..2 {
            for alpha_kind in [0, 3, 5, 7, 9] {
                c.push(
                    Choice::exact(CloseWatchTestAction::SimSetAlpha { win_idx, alpha_kind }).weight(2),
                );
            }
            c.push(Choice::exact(CloseWatchTestAction::SimCloseWindow { win_idx }));
            c.push(Choice::exact(CloseWatchTestAction::SimMoveWindow { win_idx }));
        }
        c.push(Choice::exact(CloseWatchTestAction::SimMissionControl { open: true }));
        c.push(Choice::exact(CloseWatchTestAction::SimMissionControl { open: false }));
        c.push(Choice::exact(CloseWatchTestAction::SimEnable { on: false }));
        c.push(Choice::exact(CloseWatchTestAction::SimEnable { on: true }));
        c.push(Choice::exact(CloseWatchTestAction::SimAdvance { ms: 20 }).weight(3));
        c.push(Choice::exact(CloseWatchTestAction::SimAdvance { ms: 420 }));
        c
    }

    fn act(&self, w: &mut World<'_, ()>, action: CloseWatchTestAction) -> Result<(), Failure> {
        w.send("cw", action);
        Ok(())
    }

    fn check(&self, w: &World<'_, ()>) -> Result<(), Failure> {
        let app = w.app::<CloseWatchApp>("cw");
        if let Err(v) = app.unit.check_invariants(&app.tokens) {
            return Err(Failure::assert("unit-close-watch-invariants", format!("{v:?}")));
        }
        let has_windows = app.unit.windows().next().is_some();
        if app.unit.is_idle() == has_windows {
            return Err(Failure::assert(
                "unit-idle-matches-windows",
                format!("idle={} has_windows={has_windows}", app.unit.is_idle()),
            ));
        }
        if matches!(app.unit.state(), CloseWatchState::Active { .. }) && app.unit_active_token.is_none() {
            return Err(Failure::assert("unit-active-without-timer", "Active state has no armed poll timer"));
        }
        for w in app.unit.windows() {
            if app.unit.is_closing(w) && !app.unit.is_border_suppressed(w) {
                return Err(Failure::assert(
                    "closing-must-suppress-border",
                    format!("window {w} is Closing without border suppression"),
                ));
            }
        }
        if let Err(v) = app.driver.wm.check_invariants() {
            return Err(Failure::assert("wm-close-watch-invariants", format!("{v:?}")));
        }
        Ok(())
    }
}
