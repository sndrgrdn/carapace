//! Tear model verifying `BorderPanelMachine` against a faithful macOS 27.3 AppKit + WindowServer
//! simulator.
//!
//! Catches the three real regressions discovered in the Tart VM plus the 120 Hz drag fast-path
//! contract:
//! 1. Stale-origin snap on `Follow -> Hide -> Place` or `Follow -> Place` (AppKit's
//!    `orderWindow:relativeTo:` resets the WindowServer frame back to AppKit's cached `ns_frame`
//!    whenever `MoveOverlay` moved the window behind AppKit's back without a resyncing `SetFrame`).
//! 2. Menu-bar clamping when thick borders (`active-width = 10..24`) extend above `y = 30.0`
//!    (`OverlayPanel` returns the requested outer rect verbatim).
//! 3. `BorderOrder::Below` vs `BorderOrder::Above` Z-ordering and matching target window level via
//!    AppKit `OrderRelative` (which macOS 27.3's `NSWMWindowCoordinator` honors, unlike
//!    `SLSTransactionOrderWindow`).
//! 4. 120 Hz `Follow` fast path: moving a visible same-size border emits ONLY `MoveOverlay` (zero
//!    `SetFrame`, `OrderRelative`, `SetLevel`, or `CALayer` property writes).

#![cfg(target_os = "macos")]

use std::collections::BTreeMap;

use gary_wm_macos::appkit::border_panel::{
    BorderPanelEffect, BorderPanelEvent, BorderPanelMachine, BorderPanelState, outer_frame,
};
use gary_wm_macos::spi::borders::{BorderColor, BorderOrder, fitted_radius};
use gary_wm_types::{Rect, WindowId};
use serde::{Deserialize, Serialize};
use tear_host::{Choice, Failure, Host, HostCtx, Hosts, Test, TestInfo, World};

const BORDER_BUG: &str = "border-panel-stale-origin";
const MENU_BAR_HEIGHT: f64 = 30.0;
const PANEL_WID: u32 = 9001;

fn wid(n: u32) -> WindowId {
    WindowId::new(n).expect("non-zero wid")
}

fn color_for(idx: u8) -> BorderColor {
    match idx % 4 {
        0 => BorderColor {
            red: 0.23,
            green: 0.51,
            blue: 0.96,
            alpha: 1.0,
        },
        1 => BorderColor {
            red: 0.39,
            green: 0.45,
            blue: 0.55,
            alpha: 1.0,
        },
        2 => BorderColor {
            red: 1.0,
            green: 0.0,
            blue: 0.0,
            alpha: 1.0,
        },
        _ => BorderColor {
            red: 0.1,
            green: 0.8,
            blue: 0.4,
            alpha: 0.85,
        },
    }
}

fn order_for(below: bool) -> BorderOrder {
    if below {
        BorderOrder::Below
    } else {
        BorderOrder::Above
    }
}

/// Faithful model of macOS 27.3 AppKit `OverlayPanel` + WindowServer Z-order and frame state.
struct SimMacOsPanelOs {
    /// Target windows currently on screen: front-to-back Z-order list (lower index = closer to front).
    z_order: Vec<WindowId>,
    target_levels: BTreeMap<WindowId, i32>,
    /// AppKit's cached `NSWindow._frame` (updated ONLY by `SetFrame`, never by `MoveOverlay`).
    appkit_frame: Rect,
    /// WindowServer's live composited frame (updated by BOTH `SetFrame` and `MoveOverlay`).
    ws_frame: Rect,
    /// Backing `CALayer` state.
    layer_width: f64,
    layer_radius: f64,
    layer_color: Option<BorderColor>,
    /// Panel's AppKit window level.
    panel_level: i32,
    panel_visible: bool,
    panel_id: WindowId,
}

impl SimMacOsPanelOs {
    fn new() -> Self {
        let mut target_levels = BTreeMap::new();
        let w1 = wid(101);
        let w2 = wid(102);
        let w3 = wid(103);
        target_levels.insert(w1, 0);
        target_levels.insert(w2, 0);
        target_levels.insert(w3, 3);
        Self {
            z_order: vec![w1, w2, w3],
            target_levels,
            appkit_frame: Rect::new(-9999.0, -9999.0, 1.0, 1.0),
            ws_frame: Rect::new(-9999.0, -9999.0, 1.0, 1.0),
            layer_width: 0.0,
            layer_radius: 0.0,
            layer_color: None,
            panel_level: 0,
            panel_visible: false,
            panel_id: wid(PANEL_WID),
        }
    }

    fn level_of(&self, target: WindowId) -> i32 {
        self.target_levels.get(&target).copied().unwrap_or(0)
    }

    fn apply_effects(&mut self, effects: &[BorderPanelEffect]) -> Result<(), Failure> {
        let mut saw_order_relative = false;
        for &effect in effects {
            match effect {
                BorderPanelEffect::SetFrame { outer } => {
                    if saw_order_relative {
                        return Err(Failure::assert(
                            "set-frame-before-order",
                            "SetFrame must precede OrderRelative so AppKit orders at the synced frame",
                        ));
                    }
                    // `OverlayPanel` overrides `constrainFrameRect:toScreen:` to return `outer` verbatim.
                    self.appkit_frame = outer;
                    self.ws_frame = outer;
                }
                BorderPanelEffect::MoveOverlay { origin } => {
                    // `SLSTransactionMoveWindowWithGroup` moves ONLY WindowServer's live frame;
                    // AppKit's cached `appkit_frame` stays at its previous origin!
                    self.ws_frame.origin = origin;
                }
                BorderPanelEffect::SetBorderWidth(w) => {
                    self.layer_width = w;
                }
                BorderPanelEffect::SetCornerRadius(r) => {
                    self.layer_radius = r;
                }
                BorderPanelEffect::SetBorderColor(c) => {
                    self.layer_color = Some(c);
                }
                BorderPanelEffect::SetLevel(lvl) => {
                    if saw_order_relative {
                        return Err(Failure::assert(
                            "set-level-before-order",
                            "SetLevel must precede OrderRelative",
                        ));
                    }
                    self.panel_level = lvl;
                }
                BorderPanelEffect::OrderRelative { mode, target } => {
                    saw_order_relative = true;
                    // Model macOS 27.3 AppKit `orderWindow:relativeTo:` syncing the window's
                    // frame back to AppKit's cached `NSWindow._frame`!
                    self.ws_frame = self.appkit_frame;
                    self.z_order.retain(|&w| w != self.panel_id);
                    let pos = self
                        .z_order
                        .iter()
                        .position(|&w| w == target)
                        .unwrap_or(self.z_order.len());
                    let insert_at = match mode {
                        BorderOrder::Above => pos,
                        BorderOrder::Below => (pos + 1).min(self.z_order.len()),
                    };
                    self.z_order.insert(insert_at, self.panel_id);
                    self.panel_visible = true;
                }
                BorderPanelEffect::OrderOut => {
                    self.z_order.retain(|&w| w != self.panel_id);
                    self.panel_visible = false;
                }
            }
        }
        Ok(())
    }

    fn panel_index(&self) -> Option<usize> {
        self.z_order.iter().position(|&w| w == self.panel_id)
    }

    fn target_index(&self, target: WindowId) -> Option<usize> {
        self.z_order.iter().position(|&w| w == target)
    }
}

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
    SetTargetLevel {
        target: u32,
        level: i32,
    },
    HostileInvalidUpdate,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct BorderOsSnap {
    pub visible: bool,
    pub ws_x: i64,
    pub ws_y: i64,
    pub appkit_synced: bool,
    pub level: i32,
}

/// Independent ground-truth specification of what must currently be visible on screen.
#[derive(Clone, Copy, Debug)]
struct Expected {
    visible: bool,
    target: Option<WindowId>,
    frame: Rect,
    width: f64,
    order: BorderOrder,
    style: Option<(f64, f64, BorderColor)>,
    level: i32,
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
            expected: Expected {
                visible: false,
                target: None,
                frame: Rect::new(8.0, 38.0, 500.0, 664.0),
                width: 4.0,
                order: BorderOrder::Above,
                style: None,
                level: 0,
            },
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
            // Simulate the real bug we caught in the VM: skipping SetFrame in Place when
            // ws_outer already matches outer while appkit_outer is stale!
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

                // Pin the 120 Hz zero-overhead fast path: visible same-size origin follow MUST
                // emit ONLY MoveOverlay (zero SetFrame, OrderRelative, SetLevel, or CALayer ops)!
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
                let target_id = self.expected.target.unwrap_or_else(|| wid(101));
                let target_level = self.os.level_of(target_id);
                let width_f = self.expected.width;
                if !self.expected.visible {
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
                }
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
            BorderOsAction::SetTargetLevel { target, level } => {
                let tid = wid(target);
                self.os.target_levels.insert(tid, level);
                // Re-place if currently shown on this target so the OS level stays in sync.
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
        }
        self.verify_os_state()?;
        Ok(self.snap())
    }

    fn verify_os_state(&self) -> Result<(), Failure> {
        self.machine
            .check_invariants()
            .map_err(|e| Failure::assert("border-panel-invariants", e.0))?;

        let machine_shown = matches!(self.machine.state(), BorderPanelState::Shown(_));
        if machine_shown != self.expected.visible || self.os.panel_visible != self.expected.visible
        {
            return Err(Failure::assert(
                "visibility-matches",
                format!(
                    "expected visible={}, machine_shown={machine_shown}, os_visible={}",
                    self.expected.visible, self.os.panel_visible
                ),
            ));
        }

        if !self.expected.visible {
            if self.os.panel_index().is_some() {
                return Err(Failure::assert(
                    "hidden-not-in-zorder",
                    "hidden border panel is still present in WindowServer Z-order",
                ));
            }
            return Ok(());
        }

        let want_outer = outer_frame(self.expected.frame, self.expected.width);
        if self.os.ws_frame != want_outer {
            return Err(Failure::assert(
                "ws-frame-exact",
                format!(
                    "WindowServer border frame {:?} != expected outer {:?} (appkit_frame={:?})",
                    self.os.ws_frame, want_outer, self.os.appkit_frame
                ),
            ));
        }
        // Explicitly verify thick borders near the menu bar were NOT clamped down to MENU_BAR_HEIGHT!
        if self.expected.frame.origin.y - self.expected.width < MENU_BAR_HEIGHT
            && self.os.ws_frame.origin.y >= MENU_BAR_HEIGHT
        {
            return Err(Failure::assert(
                "no-menubar-clamping",
                format!(
                    "border extending above menu bar (expected y={}) was clamped to {}",
                    want_outer.origin.y, self.os.ws_frame.origin.y
                ),
            ));
        }

        if self.os.panel_level != self.expected.level {
            return Err(Failure::assert(
                "panel-level-matches-target",
                format!(
                    "panel level {} != expected target level {}",
                    self.os.panel_level, self.expected.level
                ),
            ));
        }

        if let Some(target) = self.expected.target {
            let p_idx = self
                .os
                .panel_index()
                .ok_or_else(|| Failure::assert("visible-in-zorder", "missing from Z-order"))?;
            let t_idx = self
                .os
                .target_index(target)
                .ok_or_else(|| Failure::assert("target-in-zorder", "target missing"))?;
            match self.expected.order {
                BorderOrder::Above if !(p_idx < t_idx) => {
                    return Err(Failure::assert(
                        "order-above-zorder",
                        format!("Above border idx {p_idx} must be < target idx {t_idx}"),
                    ));
                }
                BorderOrder::Below if !(p_idx > t_idx) => {
                    return Err(Failure::assert(
                        "order-below-zorder",
                        format!("Below border idx {p_idx} must be > target idx {t_idx}"),
                    ));
                }
                _ => {}
            }
        }

        if let Some((w, r, c)) = self.expected.style
            && (self.os.layer_width != w
                || self.os.layer_radius != r
                || self.os.layer_color != Some(c))
        {
            return Err(Failure::assert(
                "calayer-style-matches",
                format!(
                    "CALayer style ({}, {}, {:?}) != expected ({w}, {r}, {c:?})",
                    self.os.layer_width, self.os.layer_radius, self.os.layer_color
                ),
            ));
        }

        Ok(())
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
                "BorderPanelMachine against simulated macOS 27.3 AppKit/WindowServer (stale-origin sync, menu-bar clamping, Above/Below Z-order, 120 Hz follow fast path)"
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
        // Thick border on menu-bar-hugging windows (y=30..38 with width=10..16 -> outer y < 30!).
        for (target, x, y, w, h, width, below) in [
            (101, 8, 38, 500, 664, 10, false),
            (101, 8, 30, 500, 664, 16, true),
            (102, 516, 38, 500, 664, 4, true),
            (102, 200, 120, 200, 140, 4, false), // tiny window
            (103, 100, 80, 1, 1, 6, true),       // degenerate 1x1 window
            (103, 0, 30, 0, 0, 10, false),       // 0x0 window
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
        }
        // Same-size 120 Hz origin follow moves (fast path!).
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
        // Resize follow moves (size change -> must sync AppKit!).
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
        // Direct compound regression probes (Follow -> Hide -> Place).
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
