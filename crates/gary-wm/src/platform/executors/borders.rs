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

use super::done;
use crate::platform::Seam;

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

/// Maps core [`CoverPlacement`] records into [`CoverSpec`] values.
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
    cover_set: CoverPanelSet,
    next: u64,
    stopped: bool,
}

impl BorderWorker {
    pub fn start(seam: Seam) -> Self {
        Self {
            seam,
            borders: BTreeMap::new(),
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
                self.borders.remove(&h);
            }
            R::Draw {
                border,
                target,
                frame,
                corner_radius,
                color:
                    Color {
                        red,
                        green,
                        blue,
                        alpha,
                    },
                width,
                order,
            } => {
                if let Some(panel) = self.borders.get_mut(&border) {
                    panel.update(
                        mtm,
                        target,
                        frame,
                        corner_radius,
                        BorderColor {
                            red,
                            green,
                            blue,
                            alpha,
                        },
                        width,
                        border_order(order),
                    );
                }
            }
            R::Restyle {
                border,
                frame,
                corner_radius,
                color:
                    Color {
                        red,
                        green,
                        blue,
                        alpha,
                    },
                width,
            } => {
                if let Some(panel) = self.borders.get_mut(&border) {
                    panel.restyle(
                        mtm,
                        frame,
                        corner_radius,
                        BorderColor {
                            red,
                            green,
                            blue,
                            alpha,
                        },
                        width,
                    );
                }
            }
            R::Place {
                border,
                target,
                frame,
                width,
                order,
            } => {
                if let Some(panel) = self.borders.get_mut(&border) {
                    panel.place(mtm, target, frame, width, border_order(order));
                }
            }
            R::Follow {
                border,
                frame,
                width,
            } => {
                if let Some(panel) = self.borders.get_mut(&border) {
                    panel.follow(mtm, frame, width);
                }
            }
            R::Hide(h) => {
                if let Some(panel) = self.borders.get_mut(&h) {
                    panel.hide();
                }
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
    }
}
