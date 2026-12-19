//! Stateful Tear model hammering `SwipeTransition` across hostile interactive swipe schedules:
//! captures failing/timing out, fast flicks released before capture lands, boundary rubber-banding,
//! mid-flight re-grabs during Cancelling, hung AX pre-commits hitting deadlines, display/power
//! aborts, NaN/Inf hostile deltas, and 120Hz frame ticks.

use std::time::Duration;

use gary_wm_config::WorkspaceNumber;
use gary_wm_core::effect::SwipeOverlayCommand;
use gary_wm_core::model::DisplayUuid;
use gary_wm_core::swipe_transition::{
    CaptureId, MAX_SETTLE_DURATION, RUBBER_BAND_MAX, SwipeSession, SwipeTransition,
    TransitionEffect, TransitionEvent, TransitionState,
};
use gary_wm_core::time::Instant;
use gary_wm_core::timer::Tokens;
use gary_wm_types::Rect;
use serde::{Deserialize, Serialize};
use tear_host::{Choice, Failure, Host, HostCtx, Hosts, Test, TestInfo, World};

const TRANSITION_BUG: &str = "swipe-transition-leak-overlay";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TransitionAction {
    Begin {
        origin: u64,
        wrap_around: bool,
        natural: bool,
        dx_milli: i32,
        vx_milli: i32,
    },
    Move {
        dx_milli: i32,
        vx_milli: i32,
    },
    MoveHostileNan,
    Release {
        dx_milli: i32,
        vx_milli: i32,
    },
    Cancel,
    CaptureFinish {
        ok: bool,
        stale_id: bool,
    },
    Tick120Hz {
        frames: u8,
    },
    PreCommitDone,
    Timeout,
    Abort,
    AdvancePastCap,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct TransitionSnap {
    pub state: String,
    pub overlay_shown: bool,
    pub pre_commits: u64,
    pub fallbacks: u64,
}

pub struct TransitionApp {
    tr: SwipeTransition,
    tokens: Tokens,
    now: Instant,
    last_capture: Option<CaptureId>,
    overlay_shown: bool,
    timeout_armed: bool,
    pre_commits: u64,
    fallbacks: u64,
    bug_enabled: bool,
    violation: Option<String>,
}

impl TransitionApp {
    fn open(bug_enabled: bool) -> Self {
        Self {
            tr: SwipeTransition::new(),
            tokens: Tokens::new(),
            now: Instant::from_nanos(1_000_000_000),
            last_capture: None,
            overlay_shown: false,
            timeout_armed: false,
            pre_commits: 0,
            fallbacks: 0,
            bug_enabled,
            violation: None,
        }
    }

    fn make_session(origin: u64, wrap_around: bool, natural: bool) -> SwipeSession {
        let total = 4_u64;
        let prev = if origin > 1 {
            WorkspaceNumber::new(origin - 1)
        } else if wrap_around {
            WorkspaceNumber::new(total)
        } else {
            None
        };
        let next = if origin < total {
            WorkspaceNumber::new(origin + 1)
        } else if wrap_around {
            WorkspaceNumber::new(1)
        } else {
            None
        };
        SwipeSession {
            display: DisplayUuid::new("disp-1"),
            viewport: Rect::new(0.0, 32.0, 1512.0, 950.0),
            scale: 2.0,
            origin: WorkspaceNumber::new(origin)
                .or_else(|| WorkspaceNumber::new(1))
                .expect("1 is valid"),
            prev,
            next,
            natural,
        }
    }

    fn apply_effects(&mut self, effects: Vec<TransitionEffect>) {
        let max_bound = 1.0 + RUBBER_BAND_MAX + 1e-6;
        for eff in effects {
            match eff {
                TransitionEffect::CaptureCurrent { id, .. } => {
                    self.last_capture = Some(id);
                }
                TransitionEffect::Overlay(SwipeOverlayCommand::Show { offset, .. }) => {
                    if self.overlay_shown {
                        self.violation = Some("double ShowOverlay without HideOverlay".into());
                    }
                    if !offset.is_finite() || offset.abs() > max_bound {
                        self.violation = Some(format!("ShowOverlay out-of-bounds offset {offset}"));
                    }
                    self.overlay_shown = true;
                }
                TransitionEffect::Overlay(SwipeOverlayCommand::Update { offset }) => {
                    if !self.overlay_shown {
                        self.violation = Some("UpdateOverlay while overlay hidden".into());
                    }
                    if !offset.is_finite() || offset.abs() > max_bound * 1.5 {
                        self.violation =
                            Some(format!("UpdateOverlay non-finite/huge offset {offset}"));
                    }
                }
                TransitionEffect::Overlay(SwipeOverlayCommand::Hide) => {
                    if !self.overlay_shown {
                        self.violation = Some("HideOverlay while already hidden".into());
                    }
                    if !self.bug_enabled {
                        self.overlay_shown = false;
                    }
                }
                TransitionEffect::StartPreCommit { .. } => {
                    self.pre_commits += 1;
                }
                TransitionEffect::InstantFallback { .. } => {
                    self.fallbacks += 1;
                }
                TransitionEffect::RefreshSnapshot { .. } => {}
                TransitionEffect::ArmTimeout { .. } => {
                    self.timeout_armed = true;
                }
                TransitionEffect::CancelTimeout(_) => {
                    self.timeout_armed = false;
                }
            }
        }
    }

    fn act(&mut self, action: TransitionAction) -> TransitionSnap {
        match action {
            TransitionAction::Begin {
                origin,
                wrap_around,
                natural,
                dx_milli,
                vx_milli,
            } => {
                self.now = self.now.saturating_add(Duration::from_millis(8));
                let capture_id = CaptureId(self.tokens.issue());
                let session = Self::make_session(origin, wrap_around, natural);
                let fx = self.tr.step(
                    TransitionEvent::Begin {
                        now: self.now,
                        session,
                        capture_id,
                        dx: f64::from(dx_milli) / 1000.0,
                        velocity_x: f64::from(vx_milli) / 1000.0,
                    },
                    &mut self.tokens,
                );
                self.apply_effects(fx);
            }
            TransitionAction::Move { dx_milli, vx_milli } => {
                self.now = self.now.saturating_add(Duration::from_millis(8));
                let fx = self.tr.step(
                    TransitionEvent::Move {
                        dx: f64::from(dx_milli) / 1000.0,
                        velocity_x: f64::from(vx_milli) / 1000.0,
                    },
                    &mut self.tokens,
                );
                self.apply_effects(fx);
            }
            TransitionAction::MoveHostileNan => {
                self.now = self.now.saturating_add(Duration::from_millis(8));
                let fx = self.tr.step(
                    TransitionEvent::Move {
                        dx: f64::NAN,
                        velocity_x: f64::INFINITY,
                    },
                    &mut self.tokens,
                );
                self.apply_effects(fx);
            }
            TransitionAction::Release { dx_milli, vx_milli } => {
                self.now = self.now.saturating_add(Duration::from_millis(8));
                let fx = self.tr.step(
                    TransitionEvent::Release {
                        now: self.now,
                        dx: f64::from(dx_milli) / 1000.0,
                        velocity_x: f64::from(vx_milli) / 1000.0,
                    },
                    &mut self.tokens,
                );
                self.apply_effects(fx);
            }
            TransitionAction::Cancel => {
                self.now = self.now.saturating_add(Duration::from_millis(8));
                let fx = self
                    .tr
                    .step(TransitionEvent::Cancel { now: self.now }, &mut self.tokens);
                self.apply_effects(fx);
            }
            TransitionAction::CaptureFinish { ok, stale_id } => {
                self.now = self.now.saturating_add(Duration::from_millis(10));
                let id = if stale_id {
                    CaptureId(self.tokens.issue())
                } else {
                    self.last_capture
                        .unwrap_or_else(|| CaptureId(self.tokens.issue()))
                };
                let fx = self.tr.step(
                    TransitionEvent::CaptureFinished {
                        now: self.now,
                        id,
                        ok,
                    },
                    &mut self.tokens,
                );
                self.apply_effects(fx);
            }
            TransitionAction::Tick120Hz { frames } => {
                for _ in 0..frames {
                    self.now = self.now.saturating_add(Duration::from_millis(8));
                    let fx = self
                        .tr
                        .step(TransitionEvent::Tick { now: self.now }, &mut self.tokens);
                    self.apply_effects(fx);
                }
            }
            TransitionAction::PreCommitDone => {
                self.now = self.now.saturating_add(Duration::from_millis(8));
                let fx = self.tr.step(
                    TransitionEvent::PreCommitDone { now: self.now },
                    &mut self.tokens,
                );
                self.apply_effects(fx);
            }
            TransitionAction::Timeout => {
                self.now = self.now.saturating_add(MAX_SETTLE_DURATION);
                let token = self.tr.timeout().unwrap_or_else(|| self.tokens.issue());
                let fx = self.tr.step(
                    TransitionEvent::Timeout {
                        now: self.now,
                        token,
                    },
                    &mut self.tokens,
                );
                self.apply_effects(fx);
                self.timeout_armed = false;
            }
            TransitionAction::Abort => {
                let fx = self.tr.step(TransitionEvent::Abort, &mut self.tokens);
                self.apply_effects(fx);
            }
            TransitionAction::AdvancePastCap => {
                self.now = self
                    .now
                    .saturating_add(MAX_SETTLE_DURATION + Duration::from_millis(50));
                let fx = self
                    .tr
                    .step(TransitionEvent::Tick { now: self.now }, &mut self.tokens);
                self.apply_effects(fx);
            }
        }
        self.snap()
    }

    fn snap(&self) -> TransitionSnap {
        let state = match self.tr.state() {
            TransitionState::Idle => "Idle",
            TransitionState::Capturing { .. } => "Capturing",
            TransitionState::Dragging { .. } => "Dragging",
            TransitionState::Settling { .. } => "Settling",
            TransitionState::Cancelling { .. } => "Cancelling",
        };
        TransitionSnap {
            state: state.to_owned(),
            overlay_shown: self.overlay_shown,
            pre_commits: self.pre_commits,
            fallbacks: self.fallbacks,
        }
    }
}

pub struct TransitionHost;

impl Host for TransitionHost {
    type App = TransitionApp;
    type Action = TransitionAction;
    type Reply = TransitionSnap;
    type Snap = TransitionSnap;

    fn open(&self, ctx: &HostCtx) -> Result<TransitionApp, Failure> {
        Ok(TransitionApp::open(
            ctx.bug.as_deref() == Some(TRANSITION_BUG),
        ))
    }

    fn act(
        &self,
        app: &mut TransitionApp,
        action: TransitionAction,
        _ctx: &HostCtx,
    ) -> Result<TransitionSnap, Failure> {
        Ok(app.act(action))
    }

    fn observe(&self, app: &TransitionApp, _ctx: &HostCtx) -> Option<TransitionSnap> {
        Some(app.snap())
    }
}

pub struct SwipeTransitionTest;

impl Test for SwipeTransitionTest {
    type State = ();
    type Action = TransitionAction;

    fn info(&self) -> TestInfo {
        TestInfo {
            id: "swipe-transition".to_owned(),
            description: Some(
                "Stateful GPU swipe transition state machine: capture races, rubber-banding, mid-flight re-grab, pre-commit deadlines, and overlay leak freedom"
                    .to_owned(),
            ),
            max_steps: Some(35),
            bug: Some(TRANSITION_BUG.to_owned()),
            services: None,
            hosts: vec!["tr".to_owned()],
            concurrency: None,
            allow_pending: None,
            processes: None,
            cover: None,
        }
    }

    fn hosts(&self) -> Hosts {
        Hosts::new().host("tr", TransitionHost)
    }

    fn state(&self) {}

    fn choices(&self, _w: &World<'_, ()>) -> Vec<Choice<TransitionAction>> {
        vec![
            Choice::exact(TransitionAction::Begin {
                origin: 1,
                wrap_around: false,
                natural: true,
                dx_milli: -30,
                vx_milli: -400,
            })
            .weight(3),
            Choice::exact(TransitionAction::Begin {
                origin: 1,
                wrap_around: false,
                natural: true,
                dx_milli: 40,
                vx_milli: 500,
            })
            .weight(2),
            Choice::exact(TransitionAction::Begin {
                origin: 2,
                wrap_around: false,
                natural: true,
                dx_milli: -25,
                vx_milli: -300,
            })
            .weight(3),
            Choice::exact(TransitionAction::Begin {
                origin: 4,
                wrap_around: true,
                natural: false,
                dx_milli: 30,
                vx_milli: 600,
            })
            .weight(2),
            Choice::exact(TransitionAction::Move {
                dx_milli: -180,
                vx_milli: -1200,
            })
            .weight(3),
            Choice::exact(TransitionAction::Move {
                dx_milli: 220,
                vx_milli: 1400,
            })
            .weight(2),
            Choice::exact(TransitionAction::Move {
                dx_milli: -40,
                vx_milli: 100,
            })
            .weight(2),
            Choice::exact(TransitionAction::MoveHostileNan),
            Choice::exact(TransitionAction::Release {
                dx_milli: -200,
                vx_milli: -1500,
            })
            .weight(3),
            Choice::exact(TransitionAction::Release {
                dx_milli: -30,
                vx_milli: 0,
            })
            .weight(3),
            Choice::exact(TransitionAction::Release {
                dx_milli: 350,
                vx_milli: 1800,
            })
            .weight(2),
            Choice::exact(TransitionAction::Cancel).weight(2),
            Choice::exact(TransitionAction::CaptureFinish {
                ok: true,
                stale_id: false,
            })
            .weight(4),
            Choice::exact(TransitionAction::CaptureFinish {
                ok: false,
                stale_id: false,
            })
            .weight(2),
            Choice::exact(TransitionAction::CaptureFinish {
                ok: true,
                stale_id: true,
            }),
            Choice::exact(TransitionAction::Tick120Hz { frames: 6 }).weight(3),
            Choice::exact(TransitionAction::Tick120Hz { frames: 30 }).weight(3),
            Choice::exact(TransitionAction::PreCommitDone).weight(3),
            Choice::exact(TransitionAction::Timeout).weight(2),
            Choice::exact(TransitionAction::Abort).weight(2),
            Choice::exact(TransitionAction::AdvancePastCap).weight(2),
        ]
    }

    fn act(&self, w: &mut World<'_, ()>, action: TransitionAction) -> Result<(), Failure> {
        w.send("tr", action);
        Ok(())
    }

    fn check(&self, w: &World<'_, ()>) -> Result<(), Failure> {
        let app = w.app::<TransitionApp>("tr");
        if let Some(err) = &app.violation {
            return Err(Failure::assert(
                "swipe-transition-effect-protocol",
                err.clone(),
            ));
        }
        if let Err(v) = app.tr.check_invariants(&app.tokens) {
            return Err(Failure::assert(
                "swipe-transition-invariants",
                format!("{v:?}"),
            ));
        }
        if app.overlay_shown != app.tr.overlay_visible() {
            return Err(Failure::assert(
                "overlay-visibility-sync",
                format!(
                    "overlay_shown={} != tr.overlay_visible()={} in state {:?}",
                    app.overlay_shown,
                    app.tr.overlay_visible(),
                    app.tr.state()
                ),
            ));
        }
        Ok(())
    }
}
