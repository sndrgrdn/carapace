//! Tear model verifying `BorderPanelMachine` against a faithful macOS 27.3 AppKit + WindowServer
//! simulator.
//!
//! Catches the real regressions discovered in the Tart VM plus `Restyle` and the 120 Hz drag
//! fast-path contracts:
//! 1. Stale-origin snap on `Follow -> Hide -> Place` or `Follow -> Place`.
//! 2. `Follow -> Restyle`: emits `SetFrame` to resync AppKit without `OrderRelative`.
//! 3. `Restyle` while `Hidden`/`Created` is a silent no-op; hostile NaN/negative-width `Restyle`
//!    hides cleanly if shown.
//! 4. Menu-bar clamping when thick borders (`active-width = 10..24`) extend above `y = 30.0`.
//! 5. `BorderOrder::Below` vs `BorderOrder::Above` Z-ordering and target window level.
//! 6. 120 Hz `Follow` fast path: visible same-size origin follow emits ONLY `MoveOverlay`.

#![cfg(target_os = "macos")]

mod sim_os;

use gary_wm_macos::appkit::border_panel::{
    BorderPanelEffect, BorderPanelEvent, BorderPanelMachine, outer_frame,
};
use gary_wm_macos::spi::borders::{BorderColor, BorderOrder, fitted_radius};
use gary_wm_types::Rect;
use serde::{Deserialize, Serialize};
use tear_host::{Choice, Failure, Host, HostCtx, Hosts, Test, TestInfo, World};

use self::sim_os::{Expected, SimMacOsPanelOs, color_for, order_for, verify_os_state, wid};

const BORDER_BUG: &str = "border-panel-stale-origin";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum BorderOsAction {
    Update {
        target: u32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        corner_radius: i32,
        color_idx: u8,
        width: u8,
        below: bool,
    },
    Restyle {
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        corner_radius: i32,
        color_idx: u8,
        width: u8,
    },
    Place {
        target: u32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        width: u8,
        below: bool,
    },
    Follow {
        dx: i32,
        dy: i32,
        dw: i32,
        dh: i32,
        width: u8,
    },
    Hide,
    /// Compound regression probe: visible Follow -> Hide (workspace switch) -> Place (switch back).
    FollowHidePlace {
        dx: i32,
        dy: i32,
        below: bool,
    },
    /// Compound regression probe: visible Follow (MoveOverlay) -> Restyle (SetFrame without OrderRelative).
    FollowThenRestyle {
        dx: i32,
        dy: i32,
        color_idx: u8,
        width: u8,
    },
    SetTargetLevel {
        target: u32,
        level: i32,
    },
    HostileInvalidUpdate,
    HostileInvalidRestyle {
        kind: u8,
    },
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct BorderOsSnap {
    pub visible: bool,
    pub ws_x: i64,
    pub ws_y: i64,
    pub appkit_synced: bool,
    pub level: i32,
}

pub struct BorderOsApp {
    machine: BorderPanelMachine,
    os: SimMacOsPanelOs,
    expected: Expected,
    bug_enabled: bool,
}

impl BorderOsApp {
    fn open_fresh(bug_enabled: bool) -> Self {
        Self {
            machine: BorderPanelMachine::new(),
            os: SimMacOsPanelOs::new(),
            expected: Expected::initial(),
            bug_enabled,
        }
    }

    fn snap(&self) -> BorderOsSnap {
        BorderOsSnap {
            visible: self.os.panel_visible,
            ws_x: self.os.ws_frame.origin.x as i64,
            ws_y: self.os.ws_frame.origin.y as i64,
            appkit_synced: self.os.appkit_frame == self.os.ws_frame,
            level: self.os.panel_level,
        }
    }

    fn run_step(&mut self, event: BorderPanelEvent) -> Result<Vec<BorderPanelEffect>, Failure> {
        let mut fx = self.machine.step(event).as_slice().to_vec();
        if self.bug_enabled
            && matches!(event, BorderPanelEvent::Place { .. })
            && self.os.appkit_frame != self.os.ws_frame
        {
            fx.retain(|e| !matches!(e, BorderPanelEffect::SetFrame { .. }));
        }
        self.machine
            .check_invariants()
            .map_err(|e| Failure::assert("border-panel-invariants", e.0))?;
        self.os.apply_effects(&fx)?;
        Ok(fx)
    }

    fn apply_action(&mut self, action: BorderOsAction) -> Result<BorderOsSnap, Failure> {
        match action {
            BorderOsAction::Update {
                target,
                x,
                y,
                w,
                h,
                corner_radius,
                color_idx,
                width,
                below,
            } => {
                let target_id = wid(target);
                let target_level = self.os.level_of(target_id);
                let frame = Rect::new(f64::from(x), f64::from(y), f64::from(w), f64::from(h));
                let width_f = f64::from(width);
                let color = color_for(color_idx);
                let order = order_for(below);
                let outer = outer_frame(frame, width_f);
                let outer_r = fitted_radius(
                    Rect::new(0.0, 0.0, outer.size.width, outer.size.height),
                    f64::from(corner_radius) + width_f,
                );

                let _fx = self.run_step(BorderPanelEvent::Update {
                    target: target_id,
                    target_level,
                    frame,
                    corner_radius,
                    color,
                    width: width_f,
                    order,
                })?;

                self.expected.visible = true;
                self.expected.target = Some(target_id);
                self.expected.frame = frame;
                self.expected.width = width_f;
                self.expected.order = order;
                self.expected.style = Some((width_f, outer_r, color));
                self.expected.level = target_level;
            }
            BorderOsAction::Restyle {
                x,
                y,
                w,
                h,
                corner_radius,
                color_idx,
                width,
            } => {
                let was_visible = self.expected.visible;
                let frame = Rect::new(f64::from(x), f64::from(y), f64::from(w), f64::from(h));
                let width_f = f64::from(width);
                let color = color_for(color_idx);
                let outer = outer_frame(frame, width_f);
                let outer_r = fitted_radius(
                    Rect::new(0.0, 0.0, outer.size.width, outer.size.height),
                    f64::from(corner_radius) + width_f,
                );
                let z_before = self.os.z_order.clone();

                let fx = self.run_step(BorderPanelEvent::Restyle {
                    frame,
                    corner_radius,
                    color,
                    width: width_f,
                })?;

                if fx
                    .iter()
                    .any(|e| matches!(e, BorderPanelEffect::OrderRelative { .. }))
                {
                    return Err(Failure::assert(
                        "restyle-never-orders-relative",
                        format!("Restyle must never emit OrderRelative, got {fx:?}"),
                    ));
                }
                if self.os.z_order != z_before {
                    return Err(Failure::assert(
                        "restyle-preserves-zorder",
                        "Restyle mutated Z-order",
                    ));
                }
                if !was_visible {
                    if !fx.is_empty() {
                        return Err(Failure::assert(
                            "restyle-hidden-noop",
                            format!(
                                "Restyle while hidden/created must emit no effects, got {fx:?}"
                            ),
                        ));
                    }
                } else {
                    self.expected.frame = frame;
                    self.expected.width = width_f;
                    self.expected.style = Some((width_f, outer_r, color));
                }
            }
            BorderOsAction::Place {
                target,
                x,
                y,
                w,
                h,
                width,
                below,
            } => {
                let target_id = wid(target);
                let target_level = self.os.level_of(target_id);
                let frame = Rect::new(f64::from(x), f64::from(y), f64::from(w), f64::from(h));
                let width_f = f64::from(width);
                let order = order_for(below);

                let _fx = self.run_step(BorderPanelEvent::Place {
                    target: target_id,
                    target_level,
                    frame,
                    width: width_f,
                    order,
                })?;

                self.expected.visible = true;
                self.expected.target = Some(target_id);
                self.expected.frame = frame;
                self.expected.width = width_f;
                self.expected.order = order;
                self.expected.level = target_level;
            }
            BorderOsAction::Follow {
                dx,
                dy,
                dw,
                dh,
                width,
            } => {
                let was_visible = self.expected.visible;
                let prev_outer = outer_frame(self.expected.frame, self.expected.width);
                let next_frame = Rect::new(
                    self.expected.frame.origin.x + f64::from(dx),
                    self.expected.frame.origin.y + f64::from(dy),
                    (self.expected.frame.size.width + f64::from(dw)).max(1.0),
                    (self.expected.frame.size.height + f64::from(dh)).max(1.0),
                );
                let width_f = f64::from(width);
                let next_outer = outer_frame(next_frame, width_f);
                let same_size = prev_outer.size == next_outer.size;
                let moved = prev_outer != next_outer;

                let fx = self.run_step(BorderPanelEvent::Follow {
                    frame: next_frame,
                    width: width_f,
                })?;

                if was_visible
                    && same_size
                    && moved
                    && fx.as_slice()
                        != [BorderPanelEffect::MoveOverlay {
                            origin: next_outer.origin,
                        }]
                {
                    return Err(Failure::assert(
                        "follow-120hz-fast-path",
                        format!("visible same-size Follow must emit ONLY MoveOverlay, got {fx:?}"),
                    ));
                }
                if was_visible && !moved && !fx.is_empty() {
                    return Err(Failure::assert(
                        "follow-noop-silent",
                        format!("identical Follow must emit no effects, got {fx:?}"),
                    ));
                }

                self.expected.frame = next_frame;
                self.expected.width = width_f;
            }
            BorderOsAction::Hide => {
                let was_visible = self.expected.visible;
                let fx = self.run_step(BorderPanelEvent::Hide)?;
                if !was_visible && !fx.is_empty() {
                    return Err(Failure::assert(
                        "hide-idempotent",
                        format!("Hide while already hidden must be no-op, got {fx:?}"),
                    ));
                }
                self.expected.visible = false;
            }
            BorderOsAction::FollowHidePlace { dx, dy, below } => {
                self.ensure_visible()?;
                let target_id = self.expected.target.unwrap_or_else(|| wid(101));
                let target_level = self.os.level_of(target_id);
                let width_f = self.expected.width;
                let dragged = Rect::new(
                    self.expected.frame.origin.x + f64::from(dx),
                    self.expected.frame.origin.y + f64::from(dy),
                    self.expected.frame.size.width,
                    self.expected.frame.size.height,
                );
                let _ = self.run_step(BorderPanelEvent::Follow {
                    frame: dragged,
                    width: width_f,
                })?;
                let _ = self.run_step(BorderPanelEvent::Hide)?;
                let order = order_for(below);
                let _ = self.run_step(BorderPanelEvent::Place {
                    target: target_id,
                    target_level,
                    frame: dragged,
                    width: width_f,
                    order,
                })?;
                self.expected.visible = true;
                self.expected.frame = dragged;
                self.expected.order = order;
                self.expected.level = target_level;
            }
            BorderOsAction::FollowThenRestyle {
                dx,
                dy,
                color_idx,
                width,
            } => {
                self.ensure_visible()?;
                let follow_w = self.expected.width;
                let dragged = Rect::new(
                    self.expected.frame.origin.x + f64::from(dx),
                    self.expected.frame.origin.y + f64::from(dy),
                    self.expected.frame.size.width,
                    self.expected.frame.size.height,
                );
                let follow_fx = self.run_step(BorderPanelEvent::Follow {
                    frame: dragged,
                    width: follow_w,
                })?;
                if (dx != 0 || dy != 0)
                    && !matches!(
                        follow_fx.as_slice(),
                        [BorderPanelEffect::MoveOverlay { .. }]
                    )
                {
                    return Err(Failure::assert(
                        "follow-restyle-precondition-move-overlay",
                        format!("expected MoveOverlay on Follow, got {follow_fx:?}"),
                    ));
                }
                let new_w = f64::from(width);
                let new_color = color_for(color_idx);
                let outer = outer_frame(dragged, new_w);
                let outer_r = fitted_radius(
                    Rect::new(0.0, 0.0, outer.size.width, outer.size.height),
                    12.0 + new_w,
                );
                let restyle_fx = self.run_step(BorderPanelEvent::Restyle {
                    frame: dragged,
                    corner_radius: 12,
                    color: new_color,
                    width: new_w,
                })?;
                if restyle_fx
                    .iter()
                    .any(|e| matches!(e, BorderPanelEffect::OrderRelative { .. }))
                {
                    return Err(Failure::assert(
                        "follow-restyle-no-order-relative",
                        format!("Follow -> Restyle emitted OrderRelative: {restyle_fx:?}"),
                    ));
                }
                if (dx != 0 || dy != 0 || new_w != follow_w)
                    && !restyle_fx.contains(&BorderPanelEffect::SetFrame { outer })
                {
                    return Err(Failure::assert(
                        "follow-restyle-resyncs-set-frame",
                        format!(
                            "Follow -> Restyle must emit SetFrame({outer:?}), got {restyle_fx:?}"
                        ),
                    ));
                }
                if self.os.appkit_frame != outer || self.os.ws_frame != outer {
                    return Err(Failure::assert(
                        "follow-restyle-appkit-synced",
                        format!(
                            "after Follow -> Restyle appkit={:?} ws={:?} expected={outer:?}",
                            self.os.appkit_frame, self.os.ws_frame
                        ),
                    ));
                }
                self.expected.frame = dragged;
                self.expected.width = new_w;
                self.expected.style = Some((new_w, outer_r, new_color));
            }
            BorderOsAction::SetTargetLevel { target, level } => {
                let tid = wid(target);
                self.os.target_levels.insert(tid, level);
                if self.expected.visible && self.expected.target == Some(tid) {
                    let _ = self.run_step(BorderPanelEvent::Place {
                        target: tid,
                        target_level: level,
                        frame: self.expected.frame,
                        width: self.expected.width,
                        order: self.expected.order,
                    })?;
                    self.expected.level = level;
                }
            }
            BorderOsAction::HostileInvalidUpdate => {
                let tid = wid(101);
                let _ = self.run_step(BorderPanelEvent::Update {
                    target: tid,
                    target_level: 0,
                    frame: Rect::new(f64::NAN, 38.0, -5.0, 100.0),
                    corner_radius: -999,
                    color: BorderColor {
                        red: f64::INFINITY,
                        green: 0.0,
                        blue: 0.0,
                        alpha: 1.0,
                    },
                    width: -4.0,
                    order: BorderOrder::Below,
                })?;
                self.expected.visible = false;
            }
            BorderOsAction::HostileInvalidRestyle { kind } => {
                let was_visible = self.expected.visible;
                let (frame, width, color) = match kind % 5 {
                    0 => (Rect::new(f64::NAN, 38.0, 500.0, 400.0), 4.0, color_for(0)),
                    1 => (Rect::new(10.0, 38.0, -25.0, 400.0), 4.0, color_for(0)),
                    2 => (Rect::new(10.0, 38.0, 500.0, 400.0), -3.0, color_for(0)),
                    3 => (Rect::new(10.0, 38.0, 500.0, 400.0), f64::NAN, color_for(0)),
                    _ => (
                        Rect::new(10.0, 38.0, 500.0, 400.0),
                        4.0,
                        BorderColor {
                            red: f64::INFINITY,
                            green: 0.0,
                            blue: 0.0,
                            alpha: 1.0,
                        },
                    ),
                };
                let fx = self.run_step(BorderPanelEvent::Restyle {
                    frame,
                    corner_radius: 12,
                    color,
                    width,
                })?;
                let expected_fx: &[BorderPanelEffect] = if was_visible {
                    &[BorderPanelEffect::OrderOut]
                } else {
                    &[]
                };
                if fx.as_slice() != expected_fx {
                    return Err(Failure::assert(
                        "hostile-restyle-hides-cleanly",
                        format!(
                            "hostile Restyle (was_visible={was_visible}) expected {expected_fx:?}, got {fx:?}"
                        ),
                    ));
                }
                self.expected.visible = false;
            }
        }
        self.verify_os_state()?;
        Ok(self.snap())
    }

    fn ensure_visible(&mut self) -> Result<(), Failure> {
        if self.expected.visible {
            return Ok(());
        }
        let target_id = self.expected.target.unwrap_or_else(|| wid(101));
        let target_level = self.os.level_of(target_id);
        let width_f = self.expected.width;
        let _ = self.run_step(BorderPanelEvent::Update {
            target: target_id,
            target_level,
            frame: self.expected.frame,
            corner_radius: 12,
            color: color_for(0),
            width: width_f,
            order: BorderOrder::Above,
        })?;
        let outer = outer_frame(self.expected.frame, width_f);
        let r = fitted_radius(
            Rect::new(0.0, 0.0, outer.size.width, outer.size.height),
            12.0 + width_f,
        );
        self.expected.visible = true;
        self.expected.target = Some(target_id);
        self.expected.order = BorderOrder::Above;
        self.expected.style = Some((width_f, r, color_for(0)));
        self.expected.level = target_level;
        Ok(())
    }

    fn verify_os_state(&self) -> Result<(), Failure> {
        verify_os_state(&self.machine, &self.os, &self.expected)
    }
}

pub struct BorderOsHost;

impl Host for BorderOsHost {
    type App = BorderOsApp;
    type Action = BorderOsAction;
    type Reply = BorderOsSnap;
    type Snap = BorderOsSnap;

    fn open(&self, ctx: &HostCtx) -> Result<BorderOsApp, Failure> {
        Ok(BorderOsApp::open_fresh(
            ctx.bug.as_deref() == Some(BORDER_BUG),
        ))
    }

    fn act(
        &self,
        app: &mut BorderOsApp,
        action: BorderOsAction,
        _ctx: &HostCtx,
    ) -> Result<BorderOsSnap, Failure> {
        app.apply_action(action)
    }

    fn observe(&self, app: &BorderOsApp, _ctx: &HostCtx) -> Option<BorderOsSnap> {
        Some(app.snap())
    }
}

pub struct BorderPanelOsTest;

impl Test for BorderPanelOsTest {
    type State = ();
    type Action = BorderOsAction;

    fn info(&self) -> TestInfo {
        TestInfo {
            id: "border-panel-os".to_owned(),
            description: Some(
                "BorderPanelMachine against simulated macOS 27.3 AppKit/WindowServer (Restyle, stale-origin sync, menu-bar clamping, Above/Below Z-order, 120 Hz follow fast path)"
                    .to_owned(),
            ),
            max_steps: Some(30),
            bug: Some(BORDER_BUG.to_owned()),
            services: None,
            hosts: vec!["border-os".to_owned()],
            concurrency: None,
            allow_pending: None,
            processes: None,
            cover: None,
        }
    }

    fn hosts(&self) -> Hosts {
        Hosts::new().host("border-os", BorderOsHost)
    }

    fn state(&self) {}

    fn choices(&self, _w: &World<'_, ()>) -> Vec<Choice<BorderOsAction>> {
        let mut c = Vec::new();
        for (target, x, y, w, h, width, below) in [
            (101, 8, 38, 500, 664, 10, false),
            (101, 8, 30, 500, 664, 16, true),
            (102, 516, 38, 500, 664, 4, true),
            (102, 200, 120, 200, 140, 4, false),
            (103, 100, 80, 1, 1, 6, true),
            (103, 0, 30, 0, 0, 10, false),
        ] {
            c.push(
                Choice::exact(BorderOsAction::Update {
                    target,
                    x,
                    y,
                    w,
                    h,
                    corner_radius: 12,
                    color_idx: (target % 4) as u8,
                    width,
                    below,
                })
                .weight(2),
            );
            c.push(Choice::exact(BorderOsAction::Place {
                target,
                x,
                y,
                w,
                h,
                width,
                below: !below,
            }));
            c.push(Choice::exact(BorderOsAction::Restyle {
                x,
                y,
                w,
                h,
                corner_radius: 10,
                color_idx: ((target + 1) % 4) as u8,
                width,
            }));
        }
        for (dx, dy) in [(160, 120), (-80, 40), (0, 0), (12, -10)] {
            c.push(
                Choice::exact(BorderOsAction::Follow {
                    dx,
                    dy,
                    dw: 0,
                    dh: 0,
                    width: 4,
                })
                .weight(2),
            );
        }
        c.push(Choice::exact(BorderOsAction::Follow {
            dx: 0,
            dy: 0,
            dw: 120,
            dh: -40,
            width: 4,
        }));
        c.push(Choice::exact(BorderOsAction::Follow {
            dx: 10,
            dy: 10,
            dw: -100,
            dh: -100,
            width: 10,
        }));
        c.push(Choice::exact(BorderOsAction::Hide).weight(2));
        for below in [false, true] {
            c.push(
                Choice::exact(BorderOsAction::FollowHidePlace {
                    dx: 160,
                    dy: 120,
                    below,
                })
                .weight(2),
            );
        }
        for (dx, dy, color_idx, width) in [(120, 80, 2, 6), (-60, 20, 1, 4), (0, 0, 3, 10)] {
            c.push(
                Choice::exact(BorderOsAction::FollowThenRestyle {
                    dx,
                    dy,
                    color_idx,
                    width,
                })
                .weight(2),
            );
        }
        c.push(Choice::exact(BorderOsAction::SetTargetLevel {
            target: 101,
            level: 3,
        }));
        c.push(Choice::exact(BorderOsAction::SetTargetLevel {
            target: 101,
            level: 0,
        }));
        c.push(Choice::exact(BorderOsAction::SetTargetLevel {
            target: 103,
            level: 25,
        }));
        c.push(Choice::exact(BorderOsAction::HostileInvalidUpdate));
        for kind in 0..5 {
            c.push(Choice::exact(BorderOsAction::HostileInvalidRestyle {
                kind,
            }));
        }
        c
    }

    fn act(&self, w: &mut World<'_, ()>, action: BorderOsAction) -> Result<(), Failure> {
        w.send("border-os", action);
        Ok(())
    }

    fn check(&self, w: &World<'_, ()>) -> Result<(), Failure> {
        w.app::<BorderOsApp>("border-os").verify_os_state()
    }
}
