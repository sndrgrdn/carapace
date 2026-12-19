use std::collections::BTreeMap;
use std::time::Duration;

use gary_wm_config::Color;
use gary_wm_core::effect::CoverPlacement;
use gary_wm_core::event::{Completion, CreatedBorder};
use gary_wm_core::parking::ParkingCorner;
use gary_wm_core::ports::{BorderHandle, BorderRequest};
use gary_wm_macos::MainThread;
use gary_wm_macos::appkit::border_panel::{BorderPanel, CoverPanelSet};
use gary_wm_macos::spi::{BorderColor, BorderOrder, CoverColor, CoverKey, CoverSpec};
use gary_wm_types::{Rect, WindowId};

use super::done;
use crate::platform::Seam;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DrawSpec {
    pub target: WindowId,
    pub frame: Rect,
    pub corner_radius: i32,
    pub color: Color,
    pub width: f64,
    pub order: gary_wm_config::BorderOrder,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PendingOp {
    Draw(DrawSpec),
    Place(WindowId, Rect, f64, gary_wm_config::BorderOrder),
    Follow(Rect, f64),
    Hide,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LastState {
    Hidden,
    Drawn(DrawSpec),
}

pub fn coalesce(pending: &mut BTreeMap<BorderHandle, PendingOp>, h: BorderHandle, op: PendingOp) {
    let merged = match (pending.get(&h).copied(), op) {
        (Some(PendingOp::Draw(mut d)), PendingOp::Place(t, f, w, o)) => {
            d.target = t;
            d.frame = f;
            d.width = w;
            d.order = o;
            PendingOp::Draw(d)
        }
        (Some(PendingOp::Draw(mut d)), PendingOp::Follow(f, w)) => {
            d.frame = f;
            d.width = w;
            PendingOp::Draw(d)
        }
        (Some(PendingOp::Place(t, _, _, o)), PendingOp::Follow(f, w)) => {
            PendingOp::Place(t, f, w, o)
        }
        (_, next) => next,
    };
    pending.insert(h, merged);
}

pub fn is_noop(last: Option<&LastState>, op: &PendingOp) -> bool {
    match (last, op) {
        (Some(LastState::Drawn(a)), PendingOp::Draw(b)) => a == b,
        (Some(LastState::Drawn(d)), PendingOp::Follow(f, w)) => d.frame == *f && d.width == *w,
        (Some(LastState::Hidden), PendingOp::Hide) => true,
        _ => false,
    }
}

const fn border_order(o: gary_wm_config::BorderOrder) -> BorderOrder {
    match o {
        gary_wm_config::BorderOrder::Below => BorderOrder::Below,
        gary_wm_config::BorderOrder::Above => BorderOrder::Above,
    }
}

const fn corner_slot(corner: ParkingCorner) -> u8 {
    match corner {
        ParkingCorner::BottomRight => 0,
        ParkingCorner::BottomLeft => 1,
        ParkingCorner::TopRight => 2,
        ParkingCorner::TopLeft => 3,
        ParkingCorner::BottomEdge => 4,
    }
}

/// Returns the solid corner sliver cover colour for the active appearance.
#[must_use]
pub const fn cover_color(dark: bool) -> CoverColor {
    if dark {
        CoverColor {
            red: 30.0 / 255.0,
            green: 30.0 / 255.0,
            blue: 36.0 / 255.0,
            alpha: 1.0,
        }
    } else {
        CoverColor {
            red: 230.0 / 255.0,
            green: 230.0 / 255.0,
            blue: 235.0 / 255.0,
            alpha: 1.0,
        }
    }
}

/// Maps core [`CoverPlacement`] records into SkyLight [`CoverSpec`] values.
#[must_use]
pub fn cover_specs(placements: &[CoverPlacement]) -> Vec<CoverSpec> {
    placements
        .iter()
        .map(|p| CoverSpec {
            key: CoverKey::new(p.display.as_str(), corner_slot(p.corner)),
            frame: p.frame,
            scale: p.scale,
            color: cover_color(p.dark),
        })
        .collect()
}

/// Main-thread executor for GPU `CALayer` border panels and corner sliver covers.
pub struct BorderWorker {
    seam: Seam,
    borders: BTreeMap<BorderHandle, BorderPanel>,
    last: BTreeMap<BorderHandle, LastState>,
    cover_set: CoverPanelSet,
    next: u64,
    stopped: bool,
}

impl BorderWorker {
    pub fn start(seam: Seam) -> Self {
        Self {
            seam,
            borders: BTreeMap::new(),
            last: BTreeMap::new(),
            cover_set: CoverPanelSet::new(),
            next: 1,
            stopped: false,
        }
    }

    pub fn send(&mut self, mtm: MainThread, req: BorderRequest) {
        if self.stopped {
            return;
        }
        use BorderRequest as R;
        match req {
            R::Create { id, .. } => {
                let border = BorderPanel::create(mtm).map(|panel| {
                    let handle = BorderHandle(self.next);
                    self.next = self.next.wrapping_add(1);
                    let window = panel.window();
                    self.borders.insert(handle, panel);
                    CreatedBorder { handle, window }
                });
                done(&self.seam, Completion::BorderCreated { id, border });
            }
            R::Destroy(h) => {
                self.last.remove(&h);
                self.borders.remove(&h);
            }
            R::Draw {
                border,
                target,
                frame,
                corner_radius,
                color,
                width,
                order,
            } => {
                let spec = DrawSpec {
                    target,
                    frame,
                    corner_radius,
                    color,
                    width,
                    order,
                };
                let op = PendingOp::Draw(spec);
                if is_noop(self.last.get(&border), &op) {
                    return;
                }
                let Some(panel) = self.borders.get_mut(&border) else {
                    return;
                };
                let Color {
                    red,
                    green,
                    blue,
                    alpha,
                } = spec.color;
                panel.update(
                    mtm,
                    spec.target,
                    spec.frame,
                    spec.corner_radius,
                    BorderColor {
                        red,
                        green,
                        blue,
                        alpha,
                    },
                    spec.width,
                    border_order(spec.order),
                );
                self.last.insert(border, LastState::Drawn(spec));
            }
            R::Place {
                border,
                target,
                frame,
                width,
                order,
            } => {
                let op = PendingOp::Place(target, frame, width, order);
                if is_noop(self.last.get(&border), &op) {
                    return;
                }
                let Some(panel) = self.borders.get_mut(&border) else {
                    return;
                };
                panel.place(mtm, target, frame, width, border_order(order));
                if let Some(LastState::Drawn(d)) = self.last.get_mut(&border) {
                    d.target = target;
                    d.frame = frame;
                    d.width = width;
                    d.order = order;
                } else {
                    self.last.remove(&border);
                }
            }
            R::Follow {
                border,
                frame,
                width,
            } => {
                let op = PendingOp::Follow(frame, width);
                if is_noop(self.last.get(&border), &op) {
                    return;
                }
                let Some(panel) = self.borders.get_mut(&border) else {
                    return;
                };
                panel.follow(mtm, frame, width);
                if let Some(LastState::Drawn(d)) = self.last.get_mut(&border) {
                    d.frame = frame;
                    d.width = width;
                }
            }
            R::Hide(h) => {
                let op = PendingOp::Hide;
                if is_noop(self.last.get(&h), &op) {
                    return;
                }
                let Some(panel) = self.borders.get_mut(&h) else {
                    return;
                };
                panel.hide();
                self.last.insert(h, LastState::Hidden);
            }
        }
    }

    pub fn set_covers(&mut self, mtm: MainThread, covers: Vec<CoverSpec>) {
        if self.stopped {
            return;
        }
        self.cover_set.sync(mtm, &covers);
    }

    pub fn stop(&mut self, _within: Duration) {
        self.stopped = true;
        self.cover_set.clear();
        self.borders.clear();
        self.last.clear();
    }
}
