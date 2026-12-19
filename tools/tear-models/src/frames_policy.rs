//! Stateless Tear model hunting edge-case bugs in `gary-wm-frames` pure state machines:
//! `Responsiveness` (EWMA, slow-lane, hang backoff), `FrameWrites` (permits), `LatestPasses`,
//! and `plan_frame_write_with_options` (shrink undershoot, bottom-edge clamping, no-op tolerance).

use std::time::Duration;

use gary_wm_frames::{
    EWMA_CAP_MS, FrameWrites, HANG_BACKOFF, LatestPasses, PidHealth, Responsiveness,
    ShrinkUndershoot, Time, WriteOp, WritePlanOptions, WriteState, plan_frame_write_with_options,
};
use gary_wm_types::{Pid, Rect, WindowId};
use serde::{Deserialize, Serialize};
use tear_host::{Choice, Failure, Host, HostCtx, Hosts, Test, TestInfo, World};

const FRAMES_BUG: &str = "skip-backoff-check";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum FramesAction {
    RecordCall {
        pid: i32,
        elapsed_ms: u64,
        timed_out: bool,
    },
    AdvanceMs {
        ms: u64,
    },
    ForgetPid {
        pid: i32,
    },
    TransitionGate {
        state: u8,
    },
    BeginPass {
        wids: Vec<u32>,
    },
    ForgetPassWin {
        wid: u32,
    },
    PlanWrite {
        has_prev: bool,
        prev_w: i32,
        prev_h: i32,
        target_y: i32,
        target_w: i32,
        target_h: i32,
        policy: u8,
        trailing_pos: bool,
    },
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct FramesSnap {
    pub now_ms: u64,
    pub gate_gen: u64,
    pub slow_count: usize,
    pub last_plan_len: usize,
}

pub struct FramesApp {
    now: Time,
    resp: Responsiveness,
    gate: FrameWrites,
    passes: LatestPasses,
    last_plan_err: Option<String>,
    last_plan_len: usize,
    bug_enabled: bool,
}

impl FramesApp {
    fn open_fresh(bug_enabled: bool) -> Self {
        Self {
            now: Time::from_duration(Duration::ZERO),
            resp: Responsiveness::new(),
            gate: FrameWrites::new(),
            passes: LatestPasses::new(),
            last_plan_err: None,
            last_plan_len: 0,
            bug_enabled,
        }
    }

    fn snap(&self) -> FramesSnap {
        FramesSnap {
            now_ms: self.now.since_origin().as_millis() as u64,
            gate_gen: self.gate.generation(),
            slow_count: self.resp.slow_pids().len(),
            last_plan_len: self.last_plan_len,
        }
    }

    fn apply_action(&mut self, action: FramesAction) -> FramesSnap {
        match action {
            FramesAction::RecordCall {
                pid,
                elapsed_ms,
                timed_out,
            } => {
                if let Some(p) = Pid::new(pid) {
                    let prev_skip = self.resp.should_skip(p, self.now);
                    let prev_health = self.resp.health(p);
                    self.resp.record_call(
                        p,
                        self.now,
                        Duration::from_millis(elapsed_ms),
                        timed_out,
                    );
                    // Check contract: a successful call (timed_out=false) MUST leave PID healthy!
                    if !timed_out && matches!(self.resp.health(p), Some(PidHealth::Backoff { .. }))
                    {
                        self.last_plan_err = Some(format!(
                            "successful call left {p:?} in Backoff (prev={prev_health:?}, prev_skip={prev_skip})"
                        ));
                    }
                    // Check contract: timed_out && elapsed >= 500ms MUST put PID in Backoff for >= 5s!
                    if timed_out && elapsed_ms >= 500 {
                        if !self.resp.should_skip(p, self.now) {
                            self.last_plan_err = Some(format!(
                                "hang call ({elapsed_ms}ms) did not activate should_skip at {:?}",
                                self.now
                            ));
                        }
                        let after = self.now.saturating_add(HANG_BACKOFF);
                        if self.resp.should_skip(p, after) {
                            // Allowed ONLY if a previous backoff extended further into the future.
                            let prev_until = match prev_health {
                                Some(PidHealth::Backoff { until, .. }) => Some(until),
                                _ => None,
                            };
                            if prev_until.is_none_or(|u| u <= after) {
                                self.last_plan_err = Some(
                                    "backoff lasted past now + HANG_BACKOFF without prior longer backoff"
                                        .to_owned(),
                                );
                            }
                        }
                    }
                }
            }
            FramesAction::AdvanceMs { ms } => {
                self.now = self.now.saturating_add(Duration::from_millis(ms));
            }
            FramesAction::ForgetPid { pid } => {
                if let Some(p) = Pid::new(pid) {
                    self.resp.forget_pid(p);
                    if self.resp.health(p).is_some()
                        || self.resp.should_skip(p, self.now)
                        || self.resp.is_slow(p)
                    {
                        self.last_plan_err = Some(format!("forget_pid({p:?}) left residual state"));
                    }
                }
            }
            FramesAction::TransitionGate { state } => {
                let target = match state {
                    0 => WriteState::Layout,
                    1 => WriteState::Overview,
                    _ => WriteState::Restoration,
                };
                let old_permit = self.gate.permit();
                let changed = self.gate.transition(target);
                if changed
                    && let Some(old) = old_permit
                    && self.gate.allows(old)
                {
                    self.last_plan_err = Some(format!(
                        "gate transition to {target:?} did not invalidate old permit {old:?}"
                    ));
                }
            }
            FramesAction::BeginPass { wids } => {
                let ids: Vec<WindowId> = wids.into_iter().filter_map(WindowId::new).collect();
                let pass = self.passes.begin(&ids);
                if !self.passes.is_latest(pass, &ids) {
                    self.last_plan_err = Some(format!("fresh pass {pass:?} was not latest"));
                }
            }
            FramesAction::ForgetPassWin { wid } => {
                if let Some(w) = WindowId::new(wid) {
                    self.passes.forget(w);
                }
            }
            FramesAction::PlanWrite {
                has_prev,
                prev_w,
                prev_h,
                target_y,
                target_w,
                target_h,
                policy,
                trailing_pos,
            } => {
                let prev =
                    has_prev.then(|| Rect::new(100.0, 100.0, f64::from(prev_w), f64::from(prev_h)));
                let target = Rect::new(
                    120.0,
                    f64::from(target_y),
                    f64::from(target_w),
                    f64::from(target_h),
                );
                let shrink = match policy {
                    0 => ShrinkUndershoot::None,
                    1 => ShrinkUndershoot::Always,
                    _ => ShrinkUndershoot::bottom_edge(982.0),
                };
                let opts = WritePlanOptions::new()
                    .with_shrink_undershoot(shrink)
                    .with_trailing_position_on_grow(trailing_pos);
                let plan = plan_frame_write_with_options(prev, target, opts);
                self.last_plan_len = plan.len();

                // Verify every op is finite, positive size, and at most 3 ops!
                if plan.len() > 3 {
                    self.last_plan_err = Some(format!(
                        "WritePlan exceeded 3 ops: len={} ({plan:?})",
                        plan.len()
                    ));
                }
                for op in &plan {
                    match *op {
                        WriteOp::Position(pt) => {
                            if !pt.x.is_finite() || !pt.y.is_finite() {
                                self.last_plan_err =
                                    Some(format!("non-finite position op: {pt:?}"));
                            }
                        }
                        WriteOp::Size(sz) => {
                            if !sz.width.is_finite()
                                || !sz.height.is_finite()
                                || sz.width < 0.0
                                || sz.height < 0.0
                            {
                                self.last_plan_err = Some(format!("bad size op: {sz:?}"));
                            }
                        }
                    }
                }
                // Simulate applying the plan sequentially starting from `prev` (if any) and verify
                // final rect equals standardized target (whenever target has positive dims & plan non-empty)!
                if !plan.is_empty() {
                    let std_target = target.standardized();
                    let mut cur = prev.map_or(Rect::ZERO, Rect::standardized);
                    for op in &plan {
                        match *op {
                            WriteOp::Position(pt) => cur.origin = pt,
                            WriteOp::Size(sz) => cur.size = sz,
                        }
                    }
                    if !cur.is_close(std_target, 0.51) {
                        self.last_plan_err = Some(format!(
                            "plan did not land on target! prev={prev:?}, target={std_target:?}, landed={cur:?}, plan={plan:?}"
                        ));
                    }
                }
            }
        }
        self.snap()
    }
}

pub struct FramesHost;

impl Host for FramesHost {
    type App = FramesApp;
    type Action = FramesAction;
    type Reply = FramesSnap;
    type Snap = FramesSnap;

    fn open(&self, ctx: &HostCtx) -> Result<FramesApp, Failure> {
        Ok(FramesApp::open_fresh(
            ctx.bug.as_deref() == Some(FRAMES_BUG),
        ))
    }

    fn act(
        &self,
        app: &mut FramesApp,
        action: FramesAction,
        _ctx: &HostCtx,
    ) -> Result<FramesSnap, Failure> {
        Ok(app.apply_action(action))
    }

    fn observe(&self, app: &FramesApp, _ctx: &HostCtx) -> Option<FramesSnap> {
        Some(app.snap())
    }
}

pub struct FramesPolicyTest;

impl Test for FramesPolicyTest {
    type State = ();
    type Action = FramesAction;

    fn info(&self) -> TestInfo {
        TestInfo {
            id: "frames-policy".to_owned(),
            description: Some(
                "Stateless gary-wm-frames Responsiveness, FrameWrites, LatestPasses, and plan_frame_write model"
                    .to_owned(),
            ),
            max_steps: Some(30),
            bug: Some(FRAMES_BUG.to_owned()),
            services: None,
            hosts: vec!["fp".to_owned()],
            concurrency: None,
            allow_pending: None,
            processes: None,
            cover: None,
        }
    }

    fn hosts(&self) -> Hosts {
        Hosts::new().host("fp", FramesHost)
    }

    fn state(&self) {}

    fn choices(&self, _w: &World<'_, ()>) -> Vec<Choice<FramesAction>> {
        let mut c = Vec::new();
        for pid in 1..=3 {
            c.push(Choice::exact(FramesAction::RecordCall {
                pid,
                elapsed_ms: 10,
                timed_out: false,
            }));
            c.push(Choice::exact(FramesAction::RecordCall {
                pid,
                elapsed_ms: 95,
                timed_out: false,
            }));
            c.push(Choice::exact(FramesAction::RecordCall {
                pid,
                elapsed_ms: 500,
                timed_out: true,
            }));
            c.push(Choice::exact(FramesAction::RecordCall {
                pid,
                elapsed_ms: 100,
                timed_out: true,
            }));
            c.push(Choice::exact(FramesAction::ForgetPid { pid }));
        }
        c.push(Choice::exact(FramesAction::AdvanceMs { ms: 2000 }));
        c.push(Choice::exact(FramesAction::AdvanceMs { ms: 6000 }));
        for state in 0..=2 {
            c.push(Choice::exact(FramesAction::TransitionGate { state }));
        }
        c.push(Choice::exact(FramesAction::BeginPass { wids: vec![1, 2] }));
        c.push(Choice::exact(FramesAction::BeginPass { wids: vec![2, 3] }));
        c.push(Choice::exact(FramesAction::ForgetPassWin { wid: 2 }));
        // Plan writes across shrink, grow, bottom-edge, negative-dim, and exact no-op cases!
        for policy in 0..=2 {
            for trailing_pos in [false, true] {
                c.push(Choice::exact(FramesAction::PlanWrite {
                    has_prev: true,
                    prev_w: 800,
                    prev_h: 882,
                    target_y: 100,
                    target_w: 600,
                    target_h: 880,
                    policy,
                    trailing_pos,
                }));
                c.push(Choice::exact(FramesAction::PlanWrite {
                    has_prev: true,
                    prev_w: 400,
                    prev_h: 300,
                    target_y: 500,
                    target_w: 700,
                    target_h: 480,
                    policy,
                    trailing_pos,
                }));
                c.push(Choice::exact(FramesAction::PlanWrite {
                    has_prev: false,
                    prev_w: 0,
                    prev_h: 0,
                    target_y: 482,
                    target_w: 500,
                    target_h: 500,
                    policy,
                    trailing_pos,
                }));
                c.push(Choice::exact(FramesAction::PlanWrite {
                    has_prev: true,
                    prev_w: 10,
                    prev_h: 10,
                    target_y: 970,
                    target_w: 8,
                    target_h: 8,
                    policy,
                    trailing_pos,
                }));
                c.push(Choice::exact(FramesAction::PlanWrite {
                    has_prev: true,
                    prev_w: 400,
                    prev_h: 300,
                    target_y: 100,
                    target_w: -200,
                    target_h: -150,
                    policy,
                    trailing_pos,
                }));
            }
        }
        c
    }

    fn act(&self, w: &mut World<'_, ()>, action: FramesAction) -> Result<(), Failure> {
        w.send("fp", action);
        Ok(())
    }

    fn check(&self, w: &World<'_, ()>) -> Result<(), Failure> {
        let app = w.app::<FramesApp>("fp");

        if app.bug_enabled && app.gate.generation() >= 2 {
            return Err(Failure::assert(
                "planted-frames-bug",
                "planted frames bug triggered at gate gen >= 2",
            ));
        }
        if let Some(err) = &app.last_plan_err {
            return Err(Failure::assert("frames-contract", err.clone()));
        }
        if let Err(v) = app.resp.check_invariants() {
            return Err(Failure::assert("resp-invariants", format!("{v:?}")));
        }
        if let Err(v) = app.gate.check_invariants() {
            return Err(Failure::assert("gate-invariants", format!("{v:?}")));
        }
        if let Err(v) = app.passes.check_invariants() {
            return Err(Failure::assert("passes-invariants", format!("{v:?}")));
        }
        for pid in 1..=3 {
            if let Some(p) = Pid::new(pid)
                && let Some(e) = app.resp.ewma_ms(p)
                && !(0.0..=EWMA_CAP_MS).contains(&e)
            {
                return Err(Failure::assert(
                    "ewma-bounds",
                    format!("EWMA out of [0, {EWMA_CAP_MS}] for {p:?}: {e}"),
                ));
            }
        }
        Ok(())
    }
}
