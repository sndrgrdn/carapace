//! Stateless Tear model exercising `gary-wm-macos` pure state machines and SPI helpers:
//! `FocusCircuitBreaker`, `EnhancedUiState`, `spi::events::decode`, `spi::borders`,
//! `spi::covers::sanitize_*`, and `spi::focus::build_*_event_record`.

#![cfg(target_os = "macos")]

use gary_wm_macos::spi::ax_private::{EnhancedUiAction, EnhancedUiPidStatus, EnhancedUiState};
use gary_wm_macos::spi::borders::{fitted_radius, layout_edges};
use gary_wm_macos::spi::covers::{sanitize_cover_frame, sanitize_cover_scale};
use gary_wm_macos::spi::events::{self, EventKind};
use gary_wm_macos::spi::focus::{
    FOCUS_CIRCUIT_BREAKER_THRESHOLD, FOCUS_EVENT_RECORD_LEN, FocusBreakerEvent,
    FocusCircuitBreaker, FocusStrategy, build_focus_event_record, build_handoff_event_record,
    same_app_focus_event_records,
};
use gary_wm_types::{Pid, Rect, Size, SpaceId, WindowId};
use serde::{Deserialize, Serialize};
use tear_host::{Choice, Failure, Host, HostCtx, Hosts, Test, TestInfo, World};

const MACOS_BUG: &str = "macos-machines-bug";

fn pid(n: i32) -> Pid {
    Pid::new(n).expect("positive pid")
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MacosAction {
    FocusSuccess,
    FocusFailure,
    EnhancedBeginBurst {
        pid: i32,
        assistive: bool,
    },
    EnhancedNoteDisabled {
        pid: i32,
    },
    EnhancedNoteAlreadyOff {
        pid: i32,
    },
    EnhancedNoteUnsupported {
        pid: i32,
    },
    EnhancedDueRestores,
    EnhancedForgetPid {
        pid: i32,
    },
    AdvanceNanos {
        nanos: u64,
    },
    CheckSpiEventDecode {
        kind_idx: usize,
        has_win: bool,
        has_space: bool,
    },
    CheckBordersAndCovers {
        w: i16,
        h: i16,
        radius: i16,
        border: u8,
        scale_kind: u8,
    },
    CheckFocusRecords {
        wid: u32,
    },
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct MacosSnap {
    pub breaker_open: bool,
    pub breaker_streak: u8,
    pub next_restore: Option<u64>,
}

pub struct MacosApp {
    breaker: FocusCircuitBreaker,
    enhanced: EnhancedUiState,
    now_nanos: u64,
    bug_enabled: bool,
}

impl MacosApp {
    fn open_fresh(bug_enabled: bool) -> Self {
        Self {
            breaker: FocusCircuitBreaker::new(),
            enhanced: EnhancedUiState::new(),
            now_nanos: 1_000_000_000,
            bug_enabled,
        }
    }

    fn snap(&self) -> MacosSnap {
        MacosSnap {
            breaker_open: self.breaker.is_open(),
            breaker_streak: self.breaker.consecutive_failures(),
            next_restore: self.enhanced.next_restore_nanos(),
        }
    }

    fn apply_action(&mut self, action: MacosAction) -> Result<MacosSnap, Failure> {
        match action {
            MacosAction::FocusSuccess => {
                let was_open = self.breaker.is_open();
                let strategy = self.breaker.step(FocusBreakerEvent::Succeeded);
                let expected = if was_open {
                    FocusStrategy::PublicFallback
                } else {
                    FocusStrategy::PrivateSpi
                };
                if strategy != expected {
                    return Err(Failure::assert(
                        "breaker-success-strategy",
                        format!("{strategy:?} != {expected:?}"),
                    ));
                }
                if !was_open && self.breaker.consecutive_failures() != 0 {
                    return Err(Failure::assert(
                        "breaker-success-resets-streak",
                        "streak not reset",
                    ));
                }
            }
            MacosAction::FocusFailure => {
                let prev_open = self.breaker.is_open();
                let prev_streak = self.breaker.consecutive_failures();
                let strategy = self.breaker.step(FocusBreakerEvent::Failed);
                let should_open = prev_open || prev_streak + 1 >= FOCUS_CIRCUIT_BREAKER_THRESHOLD;
                let expected = if should_open {
                    FocusStrategy::PublicFallback
                } else {
                    FocusStrategy::PrivateSpi
                };
                if strategy != expected || self.breaker.is_open() != should_open {
                    return Err(Failure::assert(
                        "breaker-failure-threshold",
                        format!("strategy={strategy:?}, open={}", self.breaker.is_open()),
                    ));
                }
                if self.bug_enabled {
                    return Err(Failure::assert(
                        "macos-planted-bug",
                        "planted bug triggered in focus breaker",
                    ));
                }
            }
            MacosAction::EnhancedBeginBurst { pid: p, assistive } => {
                let p = pid(p);
                let before = self.enhanced.status(p);
                let got = self.enhanced.begin_burst(p, self.now_nanos, assistive);
                if assistive && got != EnhancedUiAction::Skip {
                    return Err(Failure::assert(
                        "enhanced-assistive-skips",
                        format!("expected Skip, got {got:?}"),
                    ));
                }
                if !assistive
                    && matches!(before, EnhancedUiPidStatus::Unsupported)
                    && got != EnhancedUiAction::Skip
                {
                    return Err(Failure::assert(
                        "enhanced-unsupported-skips",
                        format!("expected Skip, got {got:?}"),
                    ));
                }
                if !assistive
                    && matches!(before, EnhancedUiPidStatus::Suppressed { .. })
                    && got != EnhancedUiAction::ExtendHold
                {
                    return Err(Failure::assert(
                        "enhanced-suppressed-extends",
                        format!("expected ExtendHold, got {got:?}"),
                    ));
                }
            }
            MacosAction::EnhancedNoteDisabled { pid: p } => {
                let p = pid(p);
                self.enhanced.note_disabled(p, self.now_nanos);
                if !matches!(
                    self.enhanced.status(p),
                    EnhancedUiPidStatus::Suppressed { .. }
                ) {
                    return Err(Failure::assert(
                        "enhanced-note-disabled",
                        "status not Suppressed",
                    ));
                }
            }
            MacosAction::EnhancedNoteAlreadyOff { pid: p } => {
                let p = pid(p);
                self.enhanced.note_already_off(p, self.now_nanos);
                if !matches!(
                    self.enhanced.status(p),
                    EnhancedUiPidStatus::ConfirmedOff { .. }
                ) {
                    return Err(Failure::assert(
                        "enhanced-note-already-off",
                        "status not ConfirmedOff",
                    ));
                }
            }
            MacosAction::EnhancedNoteUnsupported { pid: p } => {
                let p = pid(p);
                self.enhanced.note_unsupported(p);
                if self.enhanced.status(p) != EnhancedUiPidStatus::Unsupported {
                    return Err(Failure::assert(
                        "enhanced-note-unsupported",
                        "status not Unsupported",
                    ));
                }
            }
            MacosAction::EnhancedDueRestores => {
                let due = self.enhanced.due_restores(self.now_nanos);
                for p in &due {
                    if self.enhanced.status(*p) != EnhancedUiPidStatus::Idle {
                        return Err(Failure::assert(
                            "enhanced-due-clears-status",
                            format!("{p:?} still active after due_restores"),
                        ));
                    }
                }
                if !self.enhanced.due_restores(self.now_nanos).is_empty() {
                    return Err(Failure::assert(
                        "enhanced-due-idempotent",
                        "second due_restores at same timestamp was non-empty",
                    ));
                }
            }
            MacosAction::EnhancedForgetPid { pid: p } => {
                let p = pid(p);
                self.enhanced.forget_pid(p);
                if self.enhanced.status(p) != EnhancedUiPidStatus::Idle {
                    return Err(Failure::assert(
                        "enhanced-forget-clears",
                        "status not Idle after forget",
                    ));
                }
            }
            MacosAction::AdvanceNanos { nanos } => {
                self.now_nanos = self.now_nanos.saturating_add(nanos);
            }
            MacosAction::CheckSpiEventDecode {
                kind_idx,
                has_win,
                has_space,
            } => {
                let kind = EventKind::ALL[kind_idx % EventKind::ALL.len()];
                let w =
                    WindowId::raw(has_win.then(|| WindowId::new(42).expect("wid"))).to_ne_bytes();
                let s =
                    SpaceId::raw(has_space.then(|| SpaceId::new(7).expect("sid"))).to_ne_bytes();
                let payload = match kind.raw() {
                    1325 | 1326 => [&s[..], &w[..]].concat(),
                    1327 | 1328 => s.to_vec(),
                    1401 | 1508 => Vec::new(),
                    _ => w.to_vec(),
                };
                match events::decode(kind.raw(), &payload) {
                    Some((decoded_kind, _, _)) if decoded_kind == kind => {}
                    other => {
                        return Err(Failure::assert(
                            "spi-event-decode",
                            format!("kind {kind:?} decoded as {other:?}"),
                        ));
                    }
                }
                if !payload.is_empty()
                    && events::decode(kind.raw(), &payload[..payload.len() - 1]).is_some()
                {
                    return Err(Failure::assert(
                        "spi-event-short-rejected",
                        format!("short payload accepted for {kind:?}"),
                    ));
                }
            }
            MacosAction::CheckBordersAndCovers {
                w,
                h,
                radius,
                border,
                scale_kind,
            } => {
                let frame = Rect::new(0.0, 0.0, f64::from(w), f64::from(h));
                let r = fitted_radius(frame, f64::from(radius));
                if !r.is_finite() || r < 0.0 {
                    return Err(Failure::assert(
                        "border-fitted-radius",
                        format!("invalid radius {r:?} for {frame:?}"),
                    ));
                }
                for e in layout_edges(
                    Size::new(f64::from(w.max(0)), f64::from(h.max(0))),
                    r,
                    f64::from(border),
                ) {
                    if !e.is_empty()
                        && !(e.origin.x.is_finite() && e.size.width >= 0.0 && e.size.height >= 0.0)
                    {
                        return Err(Failure::assert(
                            "border-edges-finite",
                            format!("invalid edge {e:?}"),
                        ));
                    }
                }
                let scale = match scale_kind % 5 {
                    0 => f64::NAN,
                    1 => f64::INFINITY,
                    2 => -2.0,
                    3 => 0.0,
                    _ => 2.0,
                };
                let safe_scale = sanitize_cover_scale(scale);
                if !safe_scale.is_finite() || safe_scale < 1.0 {
                    return Err(Failure::assert(
                        "cover-scale-sanitized",
                        format!("bad scale {safe_scale:?}"),
                    ));
                }
                if let Some(cf) = sanitize_cover_frame(frame)
                    && !(cf.size.width > 0.0
                        && cf.size.height > 0.0
                        && cf.origin.x.is_finite()
                        && cf.origin.y.is_finite())
                {
                    return Err(Failure::assert(
                        "cover-frame-sanitized",
                        format!("bad cover frame {cf:?}"),
                    ));
                }
            }
            MacosAction::CheckFocusRecords { wid: raw } => {
                let w = WindowId::new(raw.max(1)).expect("non-zero");
                let r1 = build_focus_event_record(w, 1);
                let r2 = build_handoff_event_record(w, 8);
                let batch = same_app_focus_event_records(w);
                if r1.len() != FOCUS_EVENT_RECORD_LEN
                    || r2.len() != FOCUS_EVENT_RECORD_LEN
                    || batch.len() != 4
                    || batch.iter().any(|r| r.len() != FOCUS_EVENT_RECORD_LEN)
                {
                    return Err(Failure::assert(
                        "focus-record-lengths",
                        "unexpected SPI record length",
                    ));
                }
            }
        }
        Ok(self.snap())
    }
}

pub struct MacosHost;

impl Host for MacosHost {
    type App = MacosApp;
    type Action = MacosAction;
    type Reply = MacosSnap;
    type Snap = MacosSnap;

    fn open(&self, ctx: &HostCtx) -> Result<MacosApp, Failure> {
        Ok(MacosApp::open_fresh(ctx.bug.as_deref() == Some(MACOS_BUG)))
    }

    fn act(
        &self,
        app: &mut MacosApp,
        action: MacosAction,
        _ctx: &HostCtx,
    ) -> Result<MacosSnap, Failure> {
        app.apply_action(action)
    }

    fn observe(&self, app: &MacosApp, _ctx: &HostCtx) -> Option<MacosSnap> {
        Some(app.snap())
    }
}

pub struct MacosMachinesTest;

impl Test for MacosMachinesTest {
    type State = ();
    type Action = MacosAction;

    fn info(&self) -> TestInfo {
        TestInfo {
            id: "macos-machines".to_owned(),
            description: Some(
                "gary-wm-macos FocusCircuitBreaker, EnhancedUiState, SPI event decode, borders, and cover sanitization"
                    .to_owned(),
            ),
            max_steps: Some(30),
            bug: Some(MACOS_BUG.to_owned()),
            services: None,
            hosts: vec!["macos".to_owned()],
            concurrency: None,
            allow_pending: None,
            processes: None,
            cover: None,
        }
    }

    fn hosts(&self) -> Hosts {
        Hosts::new().host("macos", MacosHost)
    }

    fn state(&self) {}

    fn choices(&self, _w: &World<'_, ()>) -> Vec<Choice<MacosAction>> {
        let mut c = vec![
            Choice::exact(MacosAction::FocusSuccess).weight(2),
            Choice::exact(MacosAction::FocusFailure).weight(2),
            Choice::exact(MacosAction::EnhancedDueRestores).weight(2),
            Choice::exact(MacosAction::AdvanceNanos { nanos: 500_000_000 }).weight(2),
            Choice::exact(MacosAction::AdvanceNanos {
                nanos: 120_000_000_000,
            }),
        ];
        for p in 1..=3 {
            c.push(
                Choice::exact(MacosAction::EnhancedBeginBurst {
                    pid: p,
                    assistive: false,
                })
                .weight(2),
            );
            c.push(Choice::exact(MacosAction::EnhancedBeginBurst {
                pid: p,
                assistive: true,
            }));
            c.push(Choice::exact(MacosAction::EnhancedNoteDisabled { pid: p }));
            c.push(Choice::exact(MacosAction::EnhancedNoteAlreadyOff {
                pid: p,
            }));
            c.push(Choice::exact(MacosAction::EnhancedNoteUnsupported {
                pid: p,
            }));
            c.push(Choice::exact(MacosAction::EnhancedForgetPid { pid: p }));
        }
        for k in 0..EventKind::ALL.len() {
            c.push(Choice::exact(MacosAction::CheckSpiEventDecode {
                kind_idx: k,
                has_win: k % 2 == 0,
                has_space: k % 3 == 0,
            }));
        }
        for s in 0..5 {
            c.push(Choice::exact(MacosAction::CheckBordersAndCovers {
                w: if s == 0 { -10 } else { 400 },
                h: if s == 1 { 0 } else { 300 },
                radius: 20,
                border: 3,
                scale_kind: s,
            }));
        }
        c.push(Choice::exact(MacosAction::CheckFocusRecords { wid: 777 }));
        c
    }

    fn act(&self, w: &mut World<'_, ()>, action: MacosAction) -> Result<(), Failure> {
        w.send("macos", action);
        Ok(())
    }

    fn check(&self, w: &World<'_, ()>) -> Result<(), Failure> {
        let app = w.app::<MacosApp>("macos");
        if let Err(v) = app.breaker.check_invariants() {
            return Err(Failure::assert("breaker-invariants", format!("{v:?}")));
        }
        if let Err(v) = app.enhanced.check_invariants() {
            return Err(Failure::assert("enhanced-ui-invariants", format!("{v:?}")));
        }
        Ok(())
    }
}
