#![forbid(unsafe_code)]

use std::ops::Deref;

use gary_wm_types::{Point, Rect, WindowId};

use crate::InvariantViolation;
use crate::spi::borders::{BorderColor, BorderOrder, fitted_radius};

/// Committed `CALayer` stroke style on a border panel.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PanelStyle {
    pub width: f64,
    pub corner_radius: f64,
    pub color: BorderColor,
}

/// Last known geometry, layer style, and window level committed to AppKit and WindowServer.
///
/// During 120 Hz `Follow` moves, `ws_outer.origin` advances via `MoveOverlay` while
/// `appkit_outer` remains at the last AppKit `SetFrame` rectangle. Any subsequent `Place` or
/// `Update` checks `appkit_outer != outer` and emits `SetFrame` before `OrderRelative`,
/// preventing macOS 27's window coordinator from snapping the window back to a stale origin.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PanelSnapshot {
    pub appkit_outer: Rect,
    pub ws_outer: Rect,
    pub style: Option<PanelStyle>,
    pub level: Option<i32>,
}

/// Explicit lifecycle state of a single GPU border panel.
///
/// ```text
/// Created --(Update|Place)--> Shown --(Hide)--> Hidden --(Update|Place)--> Shown
///   |                           |                  |
///   +--(Follow)--> Hidden       +--(Follow)--> Shown  +--(Follow)--> Hidden
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BorderPanelState {
    Created,
    Hidden(PanelSnapshot),
    Shown(PanelSnapshot),
}

/// Input event processed by [`BorderPanelMachine`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BorderPanelEvent {
    Update {
        target: WindowId,
        target_level: i32,
        frame: Rect,
        corner_radius: i32,
        color: BorderColor,
        width: f64,
        order: BorderOrder,
    },
    Restyle {
        frame: Rect,
        corner_radius: i32,
        color: BorderColor,
        width: f64,
    },
    Place {
        target: WindowId,
        target_level: i32,
        frame: Rect,
        width: f64,
        order: BorderOrder,
    },
    Follow {
        frame: Rect,
        width: f64,
    },
    Hide,
}

/// Side effect returned by [`BorderPanelMachine::step`] for the AppKit/SkyLight shell to execute.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BorderPanelEffect {
    SetFrame { outer: Rect },
    MoveOverlay { origin: Point },
    SetBorderWidth(f64),
    SetCornerRadius(f64),
    SetBorderColor(BorderColor),
    SetLevel(i32),
    OrderRelative { mode: BorderOrder, target: WindowId },
    OrderOut,
}

/// Stack-allocated ordered effect batch returned by [`BorderPanelMachine::step`] (max 6 effects,
/// zero heap allocation on every update/place/follow/hide transition).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BorderPanelEffects {
    items: [BorderPanelEffect; 6],
    len: usize,
}

impl Default for BorderPanelEffects {
    fn default() -> Self {
        Self::new()
    }
}

impl BorderPanelEffects {
    const EMPTY: BorderPanelEffect = BorderPanelEffect::OrderOut;

    #[must_use]
    pub const fn new() -> Self {
        Self {
            items: [Self::EMPTY; 6],
            len: 0,
        }
    }

    pub(crate) fn push(&mut self, effect: BorderPanelEffect) {
        if let Some(slot) = self.items.get_mut(self.len) {
            *slot = effect;
            self.len += 1;
        }
    }

    #[must_use]
    pub fn as_slice(&self) -> &[BorderPanelEffect] {
        self.items.get(..self.len).unwrap_or(&[])
    }

    #[must_use]
    pub const fn len(&self) -> usize {
        self.len
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }
}

impl Deref for BorderPanelEffects {
    type Target = [BorderPanelEffect];

    fn deref(&self) -> &Self::Target {
        self.as_slice()
    }
}

impl<'a> IntoIterator for &'a BorderPanelEffects {
    type Item = &'a BorderPanelEffect;
    type IntoIter = std::slice::Iter<'a, BorderPanelEffect>;

    fn into_iter(self) -> Self::IntoIter {
        self.as_slice().iter()
    }
}

/// Computes the outer border rectangle expanding `frame` outward by `width` on all four sides.
#[must_use]
pub fn outer_frame(frame: Rect, width: f64) -> Rect {
    let w = if width.is_finite() {
        width.max(0.0)
    } else {
        0.0
    };
    let expanded = frame.inset_by(-w, -w);
    Rect::new(
        expanded.origin.x,
        expanded.origin.y,
        expanded.size.width.max(0.0),
        expanded.size.height.max(0.0),
    )
}

fn finite_rect(r: Rect) -> bool {
    r.origin.x.is_finite()
        && r.origin.y.is_finite()
        && r.size.width.is_finite()
        && r.size.height.is_finite()
        && r.size.width >= 0.0
        && r.size.height >= 0.0
}

fn finite_color(c: BorderColor) -> bool {
    c.red.is_finite() && c.green.is_finite() && c.blue.is_finite() && c.alpha.is_finite()
}

/// Pure, deterministic state machine governing AppKit + SkyLight mutations for one `BorderPanel`.
///
/// States: `Created`, `Hidden(PanelSnapshot)`, `Shown(PanelSnapshot)`.
/// Events: `Update`, `Place`, `Follow`, `Hide`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BorderPanelMachine {
    state: BorderPanelState,
}

impl Default for BorderPanelMachine {
    fn default() -> Self {
        Self::new()
    }
}

impl BorderPanelMachine {
    /// Creates a machine in the initial `Created` (off-screen, hidden) state.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            state: BorderPanelState::Created,
        }
    }

    /// Current explicit state of the panel.
    #[must_use]
    pub const fn state(&self) -> BorderPanelState {
        self.state
    }

    /// Advances the state machine by one event and returns ordered effects for the shell.
    #[must_use]
    pub fn step(&mut self, event: BorderPanelEvent) -> BorderPanelEffects {
        let mut fx = BorderPanelEffects::new();
        match event {
            BorderPanelEvent::Update {
                target,
                target_level,
                frame,
                corner_radius,
                color,
                width,
                order,
            } => {
                if !finite_rect(frame) || !width.is_finite() || width < 0.0 || !finite_color(color)
                {
                    return self.hide_if_shown();
                }
                let outer = outer_frame(frame, width);
                let bounds = Rect::new(0.0, 0.0, outer.size.width, outer.size.height);
                let outer_r = fitted_radius(bounds, f64::from(corner_radius) + width);
                let prev = self.snapshot();

                if prev.is_none_or(|s| s.appkit_outer != outer || s.ws_outer != outer) {
                    fx.push(BorderPanelEffect::SetFrame { outer });
                }
                let prev_style = prev.and_then(|s| s.style);
                if prev_style.is_none_or(|st| st.width != width) {
                    fx.push(BorderPanelEffect::SetBorderWidth(width));
                }
                if prev_style.is_none_or(|st| st.corner_radius != outer_r) {
                    fx.push(BorderPanelEffect::SetCornerRadius(outer_r));
                }
                if prev_style.is_none_or(|st| st.color != color) {
                    fx.push(BorderPanelEffect::SetBorderColor(color));
                }
                if prev.and_then(|s| s.level) != Some(target_level) {
                    fx.push(BorderPanelEffect::SetLevel(target_level));
                }
                fx.push(BorderPanelEffect::OrderRelative {
                    mode: order,
                    target,
                });
                self.state = BorderPanelState::Shown(PanelSnapshot {
                    appkit_outer: outer,
                    ws_outer: outer,
                    style: Some(PanelStyle {
                        width,
                        corner_radius: outer_r,
                        color,
                    }),
                    level: Some(target_level),
                });
            }
            BorderPanelEvent::Restyle {
                frame,
                corner_radius,
                color,
                width,
            } => {
                if !finite_rect(frame) || !width.is_finite() || width < 0.0 || !finite_color(color)
                {
                    return self.hide_if_shown();
                }
                let BorderPanelState::Shown(mut snap) = self.state else {
                    return fx;
                };
                let outer = outer_frame(frame, width);
                let bounds = Rect::new(0.0, 0.0, outer.size.width, outer.size.height);
                let outer_r = fitted_radius(bounds, f64::from(corner_radius) + width);

                if snap.appkit_outer != outer || snap.ws_outer != outer {
                    fx.push(BorderPanelEffect::SetFrame { outer });
                    snap.appkit_outer = outer;
                    snap.ws_outer = outer;
                }
                let prev_style = snap.style;
                if prev_style.is_none_or(|st| st.width != width) {
                    fx.push(BorderPanelEffect::SetBorderWidth(width));
                }
                if prev_style.is_none_or(|st| st.corner_radius != outer_r) {
                    fx.push(BorderPanelEffect::SetCornerRadius(outer_r));
                }
                if prev_style.is_none_or(|st| st.color != color) {
                    fx.push(BorderPanelEffect::SetBorderColor(color));
                }
                snap.style = Some(PanelStyle {
                    width,
                    corner_radius: outer_r,
                    color,
                });
                self.state = BorderPanelState::Shown(snap);
            }
            BorderPanelEvent::Place {
                target,
                target_level,
                frame,
                width,
                order,
            } => {
                if !finite_rect(frame) || !width.is_finite() || width < 0.0 {
                    return self.hide_if_shown();
                }
                let outer = outer_frame(frame, width);
                let prev = self.snapshot();

                if prev.is_none_or(|s| s.appkit_outer != outer || s.ws_outer != outer) {
                    fx.push(BorderPanelEffect::SetFrame { outer });
                }
                if prev.and_then(|s| s.level) != Some(target_level) {
                    fx.push(BorderPanelEffect::SetLevel(target_level));
                }
                fx.push(BorderPanelEffect::OrderRelative {
                    mode: order,
                    target,
                });
                self.state = BorderPanelState::Shown(PanelSnapshot {
                    appkit_outer: outer,
                    ws_outer: outer,
                    style: prev.and_then(|s| s.style),
                    level: Some(target_level),
                });
            }
            BorderPanelEvent::Follow { frame, width } => {
                if !finite_rect(frame) || !width.is_finite() || width < 0.0 {
                    return fx;
                }
                let outer = outer_frame(frame, width);
                match self.state {
                    BorderPanelState::Shown(mut snap) => {
                        if snap.ws_outer == outer {
                            return fx;
                        }
                        if snap.ws_outer.size == outer.size {
                            fx.push(BorderPanelEffect::MoveOverlay {
                                origin: outer.origin,
                            });
                            snap.ws_outer = outer;
                        } else {
                            fx.push(BorderPanelEffect::SetFrame { outer });
                            snap.appkit_outer = outer;
                            snap.ws_outer = outer;
                        }
                        self.state = BorderPanelState::Shown(snap);
                    }
                    BorderPanelState::Hidden(mut snap) => {
                        if snap.appkit_outer != outer || snap.ws_outer != outer {
                            fx.push(BorderPanelEffect::SetFrame { outer });
                            snap.appkit_outer = outer;
                            snap.ws_outer = outer;
                            self.state = BorderPanelState::Hidden(snap);
                        }
                    }
                    BorderPanelState::Created => {
                        fx.push(BorderPanelEffect::SetFrame { outer });
                        self.state = BorderPanelState::Hidden(PanelSnapshot {
                            appkit_outer: outer,
                            ws_outer: outer,
                            style: None,
                            level: None,
                        });
                    }
                }
            }
            BorderPanelEvent::Hide => {
                return self.hide_if_shown();
            }
        }
        fx
    }

    /// Checks every structural invariant of the border panel state machine.
    pub fn check_invariants(&self) -> Result<(), InvariantViolation> {
        match self.state {
            BorderPanelState::Created => Ok(()),
            BorderPanelState::Hidden(snap) => check_snapshot(snap, false),
            BorderPanelState::Shown(snap) => check_snapshot(snap, true),
        }
    }

    const fn snapshot(&self) -> Option<PanelSnapshot> {
        match self.state {
            BorderPanelState::Created => None,
            BorderPanelState::Hidden(s) | BorderPanelState::Shown(s) => Some(s),
        }
    }

    fn hide_if_shown(&mut self) -> BorderPanelEffects {
        let mut fx = BorderPanelEffects::new();
        match self.state {
            BorderPanelState::Shown(snap) => {
                self.state = BorderPanelState::Hidden(snap);
                fx.push(BorderPanelEffect::OrderOut);
            }
            BorderPanelState::Created | BorderPanelState::Hidden(_) => {}
        }
        fx
    }
}

fn check_snapshot(snap: PanelSnapshot, must_have_level: bool) -> Result<(), InvariantViolation> {
    if !finite_rect(snap.appkit_outer) || !finite_rect(snap.ws_outer) {
        return Err(InvariantViolation(
            "border panel geometry must be finite and non-negative",
        ));
    }
    if snap.appkit_outer.size != snap.ws_outer.size {
        return Err(InvariantViolation(
            "border panel appkit_outer and ws_outer sizes diverged",
        ));
    }
    if let Some(st) = snap.style {
        if !st.width.is_finite() || st.width < 0.0 {
            return Err(InvariantViolation(
                "border panel width must be finite and non-negative",
            ));
        }
        if !st.corner_radius.is_finite() || st.corner_radius < 0.0 {
            return Err(InvariantViolation(
                "border panel corner radius must be finite and non-negative",
            ));
        }
        if !finite_color(st.color) {
            return Err(InvariantViolation(
                "border panel color channels must be finite",
            ));
        }
    }
    if must_have_level && snap.level.is_none() {
        return Err(InvariantViolation(
            "shown border panel must have a committed window level",
        ));
    }
    Ok(())
}
