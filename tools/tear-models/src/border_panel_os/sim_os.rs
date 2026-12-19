use std::collections::BTreeMap;

use gary_wm_macos::appkit::border_panel::{
    BorderPanelEffect, BorderPanelMachine, BorderPanelState, outer_frame,
};
use gary_wm_macos::spi::borders::{BorderColor, BorderOrder};
use gary_wm_types::{Rect, WindowId};
use tear_host::Failure;

pub(super) const PANEL_WID: u32 = 9001;
const MENU_BAR_HEIGHT: f64 = 30.0;

#[derive(Clone, Copy, Debug)]
pub(super) struct Expected {
    pub(super) visible: bool,
    pub(super) target: Option<WindowId>,
    pub(super) frame: Rect,
    pub(super) width: f64,
    pub(super) order: BorderOrder,
    pub(super) style: Option<(f64, f64, BorderColor)>,
    pub(super) level: i32,
}

impl Expected {
    pub(super) fn initial() -> Self {
        Self {
            visible: false,
            target: None,
            frame: Rect::new(8.0, 38.0, 500.0, 664.0),
            width: 4.0,
            order: BorderOrder::Above,
            style: None,
            level: 0,
        }
    }
}

pub(super) fn verify_os_state(
    machine: &BorderPanelMachine,
    os: &SimMacOsPanelOs,
    expected: &Expected,
) -> Result<(), Failure> {
    machine
        .check_invariants()
        .map_err(|e| Failure::assert("border-panel-invariants", e.0))?;

    let machine_shown = matches!(machine.state(), BorderPanelState::Shown(_));
    if machine_shown != expected.visible || os.panel_visible != expected.visible {
        return Err(Failure::assert(
            "visibility-matches",
            format!(
                "expected visible={}, machine_shown={machine_shown}, os_visible={}",
                expected.visible, os.panel_visible
            ),
        ));
    }

    if !expected.visible {
        if os.panel_index().is_some() {
            return Err(Failure::assert(
                "hidden-not-in-zorder",
                "hidden border panel is still present in WindowServer Z-order",
            ));
        }
        return Ok(());
    }

    let want_outer = outer_frame(expected.frame, expected.width);
    if os.ws_frame != want_outer {
        return Err(Failure::assert(
            "ws-frame-exact",
            format!(
                "WindowServer border frame {:?} != expected outer {:?} (appkit_frame={:?})",
                os.ws_frame, want_outer, os.appkit_frame
            ),
        ));
    }
    if expected.frame.origin.y - expected.width < MENU_BAR_HEIGHT
        && os.ws_frame.origin.y >= MENU_BAR_HEIGHT
    {
        return Err(Failure::assert(
            "no-menubar-clamping",
            format!(
                "border extending above menu bar (expected y={}) was clamped to {}",
                want_outer.origin.y, os.ws_frame.origin.y
            ),
        ));
    }

    if os.panel_level != expected.level {
        return Err(Failure::assert(
            "panel-level-matches-target",
            format!(
                "panel level {} != expected target level {}",
                os.panel_level, expected.level
            ),
        ));
    }

    if let Some(target) = expected.target {
        let p_idx = os
            .panel_index()
            .ok_or_else(|| Failure::assert("visible-in-zorder", "missing from Z-order"))?;
        let t_idx = os
            .target_index(target)
            .ok_or_else(|| Failure::assert("target-in-zorder", "target missing"))?;
        match expected.order {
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

    if let Some((w, r, c)) = expected.style
        && (os.layer_width != w || os.layer_radius != r || os.layer_color != Some(c))
    {
        return Err(Failure::assert(
            "calayer-style-matches",
            format!(
                "CALayer style ({}, {}, {:?}) != expected ({w}, {r}, {c:?})",
                os.layer_width, os.layer_radius, os.layer_color
            ),
        ));
    }

    Ok(())
}

pub(super) fn wid(n: u32) -> WindowId {
    WindowId::new(n).expect("non-zero wid")
}

pub(super) fn color_for(idx: u8) -> BorderColor {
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

pub(super) fn order_for(below: bool) -> BorderOrder {
    if below {
        BorderOrder::Below
    } else {
        BorderOrder::Above
    }
}

/// Faithful model of macOS 27.3 AppKit `OverlayPanel` + WindowServer Z-order and frame state.
pub(super) struct SimMacOsPanelOs {
    /// Target windows currently on screen: front-to-back Z-order list (lower index = closer to front).
    pub(super) z_order: Vec<WindowId>,
    pub(super) target_levels: BTreeMap<WindowId, i32>,
    /// AppKit's cached `NSWindow._frame` (updated ONLY by `SetFrame`, never by `MoveOverlay`).
    pub(super) appkit_frame: Rect,
    /// WindowServer's live composited frame (updated by BOTH `SetFrame` and `MoveOverlay`).
    pub(super) ws_frame: Rect,
    /// Backing `CALayer` state.
    pub(super) layer_width: f64,
    pub(super) layer_radius: f64,
    pub(super) layer_color: Option<BorderColor>,
    /// Panel's AppKit window level.
    pub(super) panel_level: i32,
    pub(super) panel_visible: bool,
    pub(super) panel_id: WindowId,
}

impl SimMacOsPanelOs {
    pub(super) fn new() -> Self {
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

    pub(super) fn level_of(&self, target: WindowId) -> i32 {
        self.target_levels.get(&target).copied().unwrap_or(0)
    }

    pub(super) fn apply_effects(&mut self, effects: &[BorderPanelEffect]) -> Result<(), Failure> {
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

    pub(super) fn panel_index(&self) -> Option<usize> {
        self.z_order.iter().position(|&w| w == self.panel_id)
    }

    pub(super) fn target_index(&self, target: WindowId) -> Option<usize> {
        self.z_order.iter().position(|&w| w == target)
    }
}
