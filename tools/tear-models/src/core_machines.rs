//! Stateless Tear model directly exercising `gary-wm-core`'s pure state machines:
//! `ParkTable` (+ `plan_park`, `is_parked_at`, `active_cover_rects`, `order_back_to_front`),
//! `SleepWake`, `LogoutGuard`, `ModalRescue`, `VirtualWorkspaces`, and `Keymap`.

mod keymap;

use std::collections::BTreeSet;
use std::time::Duration;

use gary_wm_config::{Config, WorkspaceNumber};
use gary_wm_core::modal_rescue::{
    ModalRescue, ModalRescueEvent, center_on, is_offscreen_on_all_displays,
};
use gary_wm_core::model::{DisplayInfo, DisplayUuid, ListedWindow, SpaceInfo, SpaceKind};
use gary_wm_core::parking::{
    ParkAction, ParkEvent, ParkState, ParkTable, RESTORE_CONFIRM_TOLERANCE, active_cover_rects,
    is_parked_at, order_back_to_front, plan_park,
};
use gary_wm_core::power::{LogoutGuard, PowerEvent, SleepWake, SleepWakeAction};
use gary_wm_core::time::{Instant, WallTime};
use gary_wm_core::virtual_ws::VirtualWorkspaces;
use gary_wm_types::{Pid, Rect, Size, SpaceId, WindowId};
use serde::{Deserialize, Serialize};
use tear_host::{Choice, Failure, Host, HostCtx, Hosts, Test, TestInfo, World};

const CORE_BUG: &str = "core-machines-bug";

fn wid(n: u32) -> WindowId {
    WindowId::new(n).expect("non-zero wid")
}

fn pid(n: i32) -> Pid {
    Pid::new(n).expect("positive pid")
}

fn sid(n: u64) -> SpaceId {
    SpaceId::new(n).expect("non-zero space")
}

fn ws(n: u64) -> WorkspaceNumber {
    WorkspaceNumber::new(n).expect("non-zero ws")
}

fn make_display(idx: u32, x: f64, y: f64, w: f64, h: f64, main: bool, fs: bool) -> DisplayInfo {
    let user = SpaceInfo {
        id: sid(u64::from(idx) * 10 + 1),
        kind: SpaceKind::User,
    };
    let full = SpaceInfo {
        id: sid(u64::from(idx) * 10 + 2),
        kind: SpaceKind::Fullscreen,
    };
    DisplayInfo {
        uuid: DisplayUuid::new(format!("D{idx}")),
        id: idx,
        frame: Rect::new(x, y, w, h),
        visible_area: Rect::new(x, y + 25.0, w, h - 25.0),
        main,
        spaces: if fs { vec![user, full] } else { vec![user] },
        current: Some(if fs { full.id } else { user.id }),
        name: format!("Display {idx}"),
        backing_scale: 2.0,
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CoreMachAction {
    ParkRequest {
        w: u32,
        width: u16,
        height: u16,
    },
    UnparkRequest {
        w: u32,
    },
    ParkObserved {
        w: u32,
        kind: u8,
    },
    ParkRestoreTick {
        w: u32,
    },
    ParkRetryStalled {
        w: u32,
    },
    ParkClearRestoring,
    ParkAppUnhidden,
    ParkTopologyChanged,
    ParkWindowClosed {
        w: u32,
    },
    CheckPlanParkGeometry {
        layout: u8,
    },
    PowerEvent {
        idx: usize,
    },
    WakeObservation {
        empty_displays: bool,
        asleep: bool,
        canary: bool,
    },
    PowerTimeGap {
        jump_secs: u64,
    },
    LogoutTerminate {
        pid: i32,
    },
    LogoutReset,
    LogoutExpire,
    ModalScan {
        offscreen: bool,
        layer: i32,
    },
    ModalNoteRestored {
        w: u32,
    },
    ModalWindowClosed {
        w: u32,
    },
    VwsReconcile {
        count: u8,
        d1_fs: bool,
        d2_fs: bool,
    },
    VwsSwitch {
        ws: u64,
    },
    VwsStep {
        forward: bool,
    },
    VwsMoveWindow {
        w: u32,
        ws: u64,
    },
    VwsRemoveWindow {
        w: u32,
    },
    AdvanceMs {
        ms: u64,
    },
    Keymap(keymap::KeymapAction),
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct CoreMachSnap {
    pub park_len: usize,
    pub vws_managed: usize,
    pub sleep_suspended: bool,
    pub logout_burst: bool,
}

pub struct CoreMachApp {
    now: Instant,
    wall: WallTime,
    tokens: gary_wm_core::timer::Tokens,
    cfg: Config,
    displays: Vec<DisplayInfo>,
    park: ParkTable,
    sleep_wake: SleepWake,
    logout: LogoutGuard,
    modal: ModalRescue,
    vws: VirtualWorkspaces,
    keymap: keymap::KeymapHarness,
    bug_enabled: bool,
}

impl CoreMachApp {
    fn open_fresh(bug_enabled: bool) -> Self {
        let displays = vec![
            make_display(1, 0.0, 0.0, 1440.0, 900.0, true, false),
            make_display(2, 1440.0, 0.0, 1440.0, 900.0, false, false),
        ];
        let cfg = Config::parse("workspaces = 4\n").expect("valid cfg");
        let mut vws = VirtualWorkspaces::new();
        let _ = vws.reconcile_displays(&displays, &cfg);
        Self {
            now: Instant::from_nanos(1_000_000_000),
            wall: WallTime::from_micros(1_700_000_000_000_000),
            tokens: gary_wm_core::timer::Tokens::new(),
            cfg,
            displays,
            park: ParkTable::new(),
            sleep_wake: SleepWake::new(),
            logout: LogoutGuard::new(),
            modal: ModalRescue::new(),
            vws,
            keymap: keymap::KeymapHarness::new(),
            bug_enabled,
        }
    }

    fn snap(&self) -> CoreMachSnap {
        CoreMachSnap {
            park_len: self.park.len(),
            vws_managed: self.vws.managed_windows().count(),
            sleep_suspended: self.sleep_wake.is_layout_suspended(),
            logout_burst: self.logout.is_burst_active(self.now),
        }
    }

    fn apply_action(&mut self, action: CoreMachAction) -> Result<CoreMachSnap, Failure> {
        let primary = self.displays[0].clone();
        match action {
            CoreMachAction::ParkRequest { w, width, height } => {
                let w = wid(w);
                let planned = plan_park(
                    Size::new(f64::from(width), f64::from(height)),
                    &primary,
                    &self.displays,
                );
                let was_exempt = self.park.is_exempt(w);
                let fx = self.park.step(
                    self.now,
                    ParkEvent::ParkRequested {
                        window: w,
                        planned,
                        display: primary.uuid.clone(),
                    },
                );
                if was_exempt && !fx.is_empty() {
                    return Err(Failure::assert(
                        "exempt-ignores-park",
                        "exempt window emitted action on ParkRequested",
                    ));
                }
                if !was_exempt && !fx.contains(&ParkAction::WritePark { window: w, planned }) {
                    return Err(Failure::assert(
                        "park-emits-write",
                        format!("unexpected park fx: {fx:?}"),
                    ));
                }
            }
            CoreMachAction::UnparkRequest { w } => {
                let w = wid(w);
                let target = Rect::new(100.0, 100.0, 500.0, 400.0);
                let was_exempt = self.park.is_exempt(w);
                let fx = self
                    .park
                    .step(self.now, ParkEvent::UnparkRequested { window: w, target });
                if !was_exempt {
                    let tok = self.tokens.issue();
                    let _ = self.park.set_restore_timer(w, tok);
                }
                if was_exempt && !fx.is_empty() {
                    return Err(Failure::assert(
                        "exempt-ignores-unpark",
                        "exempt window emitted action on UnparkRequested",
                    ));
                }
                if !was_exempt && !fx.contains(&ParkAction::WriteRestore { window: w, target }) {
                    return Err(Failure::assert(
                        "unpark-emits-restore",
                        format!("unexpected unpark fx: {fx:?}"),
                    ));
                }
            }
            CoreMachAction::ParkObserved { w, kind } => {
                let w = wid(w);
                let vis = primary.visible_area;
                let frame = match (kind % 5, self.park.state(w).cloned()) {
                    (
                        0,
                        Some(
                            ParkState::Settling { planned, .. } | ParkState::Parked { planned, .. },
                        ),
                    ) => planned.frame,
                    (
                        1,
                        Some(
                            ParkState::Settling { planned, .. } | ParkState::Parked { planned, .. },
                        ),
                    ) => Rect::new(
                        planned.frame.min_x(),
                        vis.min_y(),
                        planned.frame.width(),
                        planned.frame.height(),
                    ),
                    (
                        2,
                        Some(
                            ParkState::Restoring { target, .. }
                            | ParkState::RestoreStalled { target },
                        ),
                    ) => Rect::new(
                        target.min_x() + 5.0,
                        target.min_y() - 5.0,
                        target.width(),
                        target.height(),
                    ),
                    (
                        3,
                        Some(
                            ParkState::Restoring { target, .. }
                            | ParkState::RestoreStalled { target },
                        ),
                    ) => Rect::new(
                        target.min_x() + RESTORE_CONFIRM_TOLERANCE + 20.0,
                        target.min_y(),
                        target.width(),
                        target.height(),
                    ),
                    _ => Rect::new(vis.min_x() + 40.0, vis.min_y() + 40.0, 500.0, 400.0),
                };
                let _ = self.park.step(
                    self.now,
                    ParkEvent::ObservedFrame {
                        window: w,
                        frame,
                        display: primary,
                    },
                );
            }
            CoreMachAction::ParkRestoreTick { w } => {
                let w = wid(w);
                let before = self.park.state(w).cloned();
                let token = self
                    .park
                    .restore_timer(w)
                    .unwrap_or_else(|| self.tokens.issue());
                let fx = self
                    .park
                    .step(self.now, ParkEvent::RestoreTick { window: w, token });
                if fx
                    .iter()
                    .any(|a| matches!(a, ParkAction::RetryRestore { .. }))
                {
                    let tok = self.tokens.issue();
                    let _ = self.park.set_restore_timer(w, tok);
                }
                if let Some(ParkState::Restoring { target, .. }) = before
                    && fx == vec![ParkAction::Abandoned { window: w }]
                    && self.park.state(w) != Some(&ParkState::RestoreStalled { target })
                {
                    return Err(Failure::assert(
                        "abandoned-enters-stalled",
                        format!("expected RestoreStalled, got {:?}", self.park.state(w)),
                    ));
                }
            }
            CoreMachAction::ParkRetryStalled { w } => {
                let w = wid(w);
                let before = self.park.state(w).cloned();
                let target = Rect::new(120.0, 120.0, 520.0, 410.0);
                let fx = self
                    .park
                    .step(self.now, ParkEvent::RetryStalled { window: w, target });
                if let Some(ParkState::RestoreStalled { .. }) = before
                    && (fx != vec![ParkAction::RetryRestore { window: w, target }]
                        || self.park.state(w) != Some(&ParkState::RestoreStalled { target }))
                {
                    return Err(Failure::assert(
                        "retry-stalled-emits",
                        format!("unexpected fx/state: {fx:?} / {:?}", self.park.state(w)),
                    ));
                }
            }
            CoreMachAction::ParkClearRestoring => {
                let _ = self.park.step(self.now, ParkEvent::ClearRestoring);
                if self.park.stalled_restores().next().is_some()
                    || self.park.restoring_windows().next().is_some()
                {
                    return Err(Failure::assert(
                        "clear-restoring-empties",
                        "restoring/stalled entries left after ClearRestoring",
                    ));
                }
            }
            CoreMachAction::ParkAppUnhidden => {
                let _ = self.park.step(self.now, ParkEvent::AppUnhidden);
                if !self.park.in_unhide_grace(self.now) {
                    return Err(Failure::assert(
                        "unhide-arms-grace",
                        "AppUnhidden did not arm unhide grace",
                    ));
                }
            }
            CoreMachAction::ParkTopologyChanged => {
                let _ = self.park.step(self.now, ParkEvent::TopologyChanged);
            }
            CoreMachAction::ParkWindowClosed { w } => {
                let w = wid(w);
                let _ = self.park.step(self.now, ParkEvent::WindowClosed(w));
                if self.park.state(w).is_some() || self.park.last_truce_at(w).is_some() {
                    return Err(Failure::assert(
                        "close-clears-park",
                        "WindowClosed left park state",
                    ));
                }
            }
            CoreMachAction::CheckPlanParkGeometry { layout } => {
                let disps = match layout % 3 {
                    0 => vec![make_display(1, 0.0, 0.0, 1440.0, 900.0, true, false)],
                    1 => vec![
                        make_display(1, 0.0, 0.0, 1440.0, 900.0, true, false),
                        make_display(2, 1440.0, 0.0, 1440.0, 900.0, false, false),
                    ],
                    _ => vec![
                        make_display(1, -1440.0, 0.0, 1440.0, 900.0, false, false),
                        make_display(2, 0.0, 0.0, 1440.0, 900.0, true, false),
                        make_display(3, 1440.0, 0.0, 1440.0, 900.0, false, false),
                    ],
                };
                let mut rev = disps.clone();
                rev.reverse();
                let mut dup = disps.clone();
                dup.push(disps[0].clone());
                let sz = Size::new(800.0, 600.0);
                let p1 = plan_park(sz, &disps[0], &disps);
                let p2 = plan_park(sz, &disps[0], &rev);
                let p3 = plan_park(sz, &disps[0], &dup);
                if p1 != p2 || p1 != p3 {
                    return Err(Failure::assert(
                        "plan-park-order-dup-invariant",
                        format!("order/dup changed plan: {p1:?} vs {p2:?} vs {p3:?}"),
                    ));
                }
                if !is_parked_at(p1.frame, &p1, &disps[0]) {
                    return Err(Failure::assert(
                        "plan-park-self-confirms",
                        format!("planned frame failed is_parked_at: {p1:?}"),
                    ));
                }
                let covers = active_cover_rects(&[(&disps[0], &p1)]);
                if covers.len() != 1 {
                    return Err(Failure::assert(
                        "cover-rect-created",
                        format!("expected 1 cover, got {}", covers.len()),
                    ));
                }
                let ordered =
                    order_back_to_front(&[wid(1), wid(2), wid(3), wid(2)], &[wid(3), wid(1)]);
                if ordered != vec![wid(2), wid(1), wid(3)] {
                    return Err(Failure::assert(
                        "order-back-to-front",
                        format!("unexpected order: {ordered:?}"),
                    ));
                }
                if self.bug_enabled {
                    return Err(Failure::assert(
                        "core-machines-planted-bug",
                        "planted bug triggered in plan_park",
                    ));
                }
            }
            CoreMachAction::PowerEvent { idx } => {
                let ev = PowerEvent::ALL[idx % PowerEvent::ALL.len()];
                let _ = self.sleep_wake.step_power(ev);
            }
            CoreMachAction::WakeObservation {
                empty_displays,
                asleep,
                canary,
            } => {
                let disps = if empty_displays {
                    Vec::new()
                } else {
                    self.displays.clone()
                };
                let actions = self
                    .sleep_wake
                    .step_wake_observation(self.now, &disps, asleep, canary);
                if actions.contains(&SleepWakeAction::ResumeAndReassertParked)
                    && (empty_displays || asleep || !canary)
                {
                    return Err(Failure::assert(
                        "wake-requires-ready",
                        "resumed while displays empty/asleep or canary false",
                    ));
                }
            }
            CoreMachAction::PowerTimeGap { jump_secs } => {
                let prev = self.wall;
                let jump_us = i64::try_from(jump_secs)
                    .unwrap_or(0)
                    .saturating_mul(1_000_000);
                self.wall = WallTime::from_micros(prev.as_micros().saturating_add(jump_us));
                self.sleep_wake.note_time_gap(prev, self.wall, self.now);
            }
            CoreMachAction::LogoutTerminate { pid: p } => {
                let _ = self.logout.note_app_terminated(self.now, pid(p));
            }
            CoreMachAction::LogoutReset => {
                self.logout.reset();
                if self.logout.is_burst_active(self.now) {
                    return Err(Failure::assert(
                        "logout-reset-clears",
                        "burst still active after reset",
                    ));
                }
            }
            CoreMachAction::LogoutExpire => {
                self.logout.expire(self.now);
            }
            CoreMachAction::ModalScan { offscreen, layer } => {
                let frame = if offscreen {
                    Rect::new(5000.0, 5000.0, 300.0, 200.0)
                } else {
                    Rect::new(200.0, 200.0, 300.0, 200.0)
                };
                if is_offscreen_on_all_displays(frame, &self.displays) != offscreen {
                    return Err(Failure::assert(
                        "modal-offscreen-check",
                        format!("offscreen check mismatch for {frame:?}"),
                    ));
                }
                let listed = vec![ListedWindow {
                    id: wid(99),
                    pid: pid(1),
                    frame,
                    level: layer,
                    alpha: 1.0,
                }];
                let parked_pids = BTreeSet::from([pid(1)]);
                let parked_windows = BTreeSet::from([wid(1)]);
                let rescued = self.modal.step(
                    self.now,
                    ModalRescueEvent::Scan {
                        displays: &self.displays,
                        active_display: &primary,
                        parked_pids: &parked_pids,
                        parked_windows: &parked_windows,
                        listed: &listed,
                    },
                );
                for (_, rw, pt) in rescued {
                    let expected = center_on(frame.size, primary.visible_area);
                    if rw != wid(99) || pt != expected {
                        return Err(Failure::assert(
                            "modal-rescue-center",
                            format!("unexpected rescue ({rw:?}, {pt:?})"),
                        ));
                    }
                }
            }
            CoreMachAction::ModalNoteRestored { w } => {
                let _ = self
                    .modal
                    .step(self.now, ModalRescueEvent::NoteRestored(wid(w)));
            }
            CoreMachAction::ModalWindowClosed { w } => {
                let _ = self
                    .modal
                    .step(self.now, ModalRescueEvent::WindowClosed(wid(w)));
            }
            CoreMachAction::VwsReconcile {
                count,
                d1_fs,
                d2_fs,
            } => {
                let disps = match count % 3 {
                    0 => Vec::new(),
                    1 => vec![make_display(1, 0.0, 0.0, 1440.0, 900.0, true, d1_fs)],
                    _ => vec![
                        make_display(1, 0.0, 0.0, 1440.0, 900.0, true, d1_fs),
                        make_display(2, 1440.0, 0.0, 1440.0, 900.0, false, d2_fs),
                    ],
                };
                let _ = self.vws.reconcile_displays(&disps, &self.cfg);
            }
            CoreMachAction::VwsSwitch { ws: n } => {
                let _ = self.vws.switch(ws(n));
            }
            CoreMachAction::VwsStep { forward } => {
                let _ = self.vws.step_on_display(&DisplayUuid::new("D1"), forward);
            }
            CoreMachAction::VwsMoveWindow { w, ws: n } => {
                let w = wid(w);
                if self.vws.workspace_of(w).is_none() {
                    self.vws.assign_window(w, ws(n));
                } else {
                    let _ = self.vws.move_window(w, ws(n));
                }
            }
            CoreMachAction::VwsRemoveWindow { w } => {
                self.vws.remove_window(wid(w));
            }
            CoreMachAction::AdvanceMs { ms } => {
                self.now = self.now.saturating_add(Duration::from_millis(ms));
                let delta_us = i64::try_from(ms).unwrap_or(0).saturating_mul(1_000);
                self.wall = WallTime::from_micros(self.wall.as_micros().saturating_add(delta_us));
            }
            CoreMachAction::Keymap(ka) => {
                self.keymap.apply(ka)?;
            }
        }
        Ok(self.snap())
    }
}

pub struct CoreMachHost;

impl Host for CoreMachHost {
    type App = CoreMachApp;
    type Action = CoreMachAction;
    type Reply = CoreMachSnap;
    type Snap = CoreMachSnap;

    fn open(&self, ctx: &HostCtx) -> Result<CoreMachApp, Failure> {
        Ok(CoreMachApp::open_fresh(
            ctx.bug.as_deref() == Some(CORE_BUG),
        ))
    }

    fn act(
        &self,
        app: &mut CoreMachApp,
        action: CoreMachAction,
        _ctx: &HostCtx,
    ) -> Result<CoreMachSnap, Failure> {
        app.apply_action(action)
    }

    fn observe(&self, app: &CoreMachApp, _ctx: &HostCtx) -> Option<CoreMachSnap> {
        Some(app.snap())
    }
}

pub struct CoreMachinesDirectTest;

impl Test for CoreMachinesDirectTest {
    type State = ();
    type Action = CoreMachAction;

    fn info(&self) -> TestInfo {
        TestInfo {
            id: "core-machines-direct".to_owned(),
            description: Some(
                "Direct state-machine model for ParkTable, SleepWake, LogoutGuard, ModalRescue, and VirtualWorkspaces"
                    .to_owned(),
            ),
            max_steps: Some(35),
            bug: Some(CORE_BUG.to_owned()),
            services: None,
            hosts: vec!["core".to_owned()],
            concurrency: None,
            allow_pending: None,
            processes: None,
            cover: None,
        }
    }

    fn hosts(&self) -> Hosts {
        Hosts::new().host("core", CoreMachHost)
    }

    fn state(&self) {}

    fn choices(&self, _w: &World<'_, ()>) -> Vec<Choice<CoreMachAction>> {
        let mut c = Vec::new();
        for w in 1..=3 {
            c.push(
                Choice::exact(CoreMachAction::ParkRequest {
                    w,
                    width: 600,
                    height: 400,
                })
                .weight(2),
            );
            c.push(Choice::exact(CoreMachAction::UnparkRequest { w }).weight(2));
            for kind in 0..5 {
                c.push(Choice::exact(CoreMachAction::ParkObserved { w, kind }));
            }
            c.push(Choice::exact(CoreMachAction::ParkRestoreTick { w }).weight(2));
            c.push(Choice::exact(CoreMachAction::ParkRetryStalled { w }));
            c.push(Choice::exact(CoreMachAction::ParkWindowClosed { w }));
            c.push(Choice::exact(CoreMachAction::VwsMoveWindow {
                w,
                ws: u64::from(w),
            }));
            c.push(Choice::exact(CoreMachAction::VwsMoveWindow { w, ws: 4 }));
            c.push(Choice::exact(CoreMachAction::VwsRemoveWindow { w }));
            c.push(Choice::exact(CoreMachAction::ModalNoteRestored { w }));
            c.push(Choice::exact(CoreMachAction::ModalWindowClosed { w }));
        }
        c.push(Choice::exact(CoreMachAction::ParkClearRestoring));
        c.push(Choice::exact(CoreMachAction::ParkAppUnhidden));
        c.push(Choice::exact(CoreMachAction::ParkTopologyChanged));
        for layout in 0..3 {
            c.push(Choice::exact(CoreMachAction::CheckPlanParkGeometry {
                layout,
            }));
        }
        for idx in 0..PowerEvent::ALL.len() {
            c.push(Choice::exact(CoreMachAction::PowerEvent { idx }));
        }
        c.push(
            Choice::exact(CoreMachAction::WakeObservation {
                empty_displays: false,
                asleep: false,
                canary: true,
            })
            .weight(2),
        );
        c.push(Choice::exact(CoreMachAction::WakeObservation {
            empty_displays: true,
            asleep: false,
            canary: true,
        }));
        c.push(Choice::exact(CoreMachAction::WakeObservation {
            empty_displays: false,
            asleep: true,
            canary: false,
        }));
        c.push(Choice::exact(CoreMachAction::PowerTimeGap {
            jump_secs: 45,
        }));
        for p in 1..=4 {
            c.push(Choice::exact(CoreMachAction::LogoutTerminate { pid: p }));
        }
        c.push(Choice::exact(CoreMachAction::LogoutReset));
        c.push(Choice::exact(CoreMachAction::LogoutExpire));
        c.push(Choice::exact(CoreMachAction::ModalScan {
            offscreen: true,
            layer: 0,
        }));
        c.push(Choice::exact(CoreMachAction::ModalScan {
            offscreen: false,
            layer: 3,
        }));
        c.push(Choice::exact(CoreMachAction::VwsReconcile {
            count: 0,
            d1_fs: false,
            d2_fs: false,
        }));
        c.push(Choice::exact(CoreMachAction::VwsReconcile {
            count: 1,
            d1_fs: true,
            d2_fs: false,
        }));
        c.push(Choice::exact(CoreMachAction::VwsReconcile {
            count: 2,
            d1_fs: false,
            d2_fs: true,
        }));
        c.push(Choice::exact(CoreMachAction::VwsReconcile {
            count: 2,
            d1_fs: false,
            d2_fs: false,
        }));
        for n in 1..=4 {
            c.push(Choice::exact(CoreMachAction::VwsSwitch { ws: n }));
        }
        c.push(Choice::exact(CoreMachAction::VwsStep { forward: true }));
        c.push(Choice::exact(CoreMachAction::VwsStep { forward: false }));
        c.push(Choice::exact(CoreMachAction::AdvanceMs { ms: 2500 }).weight(2));
        c.push(Choice::exact(CoreMachAction::AdvanceMs { ms: 35_000 }));
        keymap::push_keymap_choices(&mut c);
        c
    }

    fn act(&self, w: &mut World<'_, ()>, action: CoreMachAction) -> Result<(), Failure> {
        w.send("core", action);
        Ok(())
    }

    fn check(&self, w: &World<'_, ()>) -> Result<(), Failure> {
        let app = w.app::<CoreMachApp>("core");
        if let Err(v) = app.park.check_invariants(&app.tokens) {
            return Err(Failure::assert("park-invariants", format!("{v:?}")));
        }
        if let Err(v) = app.sleep_wake.check_invariants(&app.tokens) {
            return Err(Failure::assert("sleep-wake-invariants", format!("{v:?}")));
        }
        if let Err(v) = app.logout.check_invariants() {
            return Err(Failure::assert("logout-guard-invariants", format!("{v:?}")));
        }
        if let Err(v) = app.modal.check_invariants() {
            return Err(Failure::assert("modal-rescue-invariants", format!("{v:?}")));
        }
        if let Err(v) = app.vws.check_invariants() {
            return Err(Failure::assert("virtual-ws-invariants", format!("{v:?}")));
        }
        if let Err(v) = app.keymap.km.check_invariants() {
            return Err(Failure::assert("keymap-invariants", format!("{v:?}")));
        }
        Ok(())
    }
}
