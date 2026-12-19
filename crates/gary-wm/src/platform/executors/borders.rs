use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

use gary_wm_config::Color;
use gary_wm_core::effect::{CoverPlacement, Level};
use gary_wm_core::event::{Completion, CreatedBorder};
use gary_wm_core::parking::ParkingCorner;
use gary_wm_core::ports::{BorderHandle, BorderRequest, RequestId};
use gary_wm_macos::process;
use gary_wm_macos::spi::{
    Border, BorderColor, BorderOrder, CoverColor, CoverKey, CoverSet, CoverSpec,
};
use gary_wm_types::{Rect, WindowId};

use super::done;
use crate::platform::{Seam, bounded, lock};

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

enum BorderAction {
    Create { id: RequestId, scale: f64 },
    Destroy(BorderHandle),
}

#[derive(Default)]
struct BorderQueue {
    actions: VecDeque<BorderAction>,
    pending: BTreeMap<BorderHandle, PendingOp>,
    covers: Option<Vec<CoverSpec>>,
    stopped: bool,
}

pub struct BorderWorker {
    shared: Arc<(Mutex<BorderQueue>, Condvar)>,
    thread: Option<thread::JoinHandle<()>>,
}

impl BorderWorker {
    pub fn start(seam: Seam) -> Self {
        let shared = Arc::new((Mutex::new(BorderQueue::default()), Condvar::new()));
        let s = Arc::clone(&shared);
        let thread = thread::Builder::new()
            .name("gary-wm.borders".into())
            .spawn(move || {
                let _ = process::set_current_thread_user_interactive();
                let mut borders: BTreeMap<BorderHandle, Border> = BTreeMap::new();
                let mut last: BTreeMap<BorderHandle, LastState> = BTreeMap::new();
                let mut cover_set = CoverSet::new();
                let mut next = 1u64;
                loop {
                    let (actions, pending, covers, stopped) = {
                        let mut q = lock(&s.0);
                        while q.actions.is_empty()
                            && q.pending.is_empty()
                            && q.covers.is_none()
                            && !q.stopped
                        {
                            q =
                                s.1.wait(q)
                                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                        }
                        if q.stopped {
                            (VecDeque::new(), BTreeMap::new(), None, true)
                        } else {
                            (
                                std::mem::take(&mut q.actions),
                                std::mem::take(&mut q.pending),
                                q.covers.take(),
                                false,
                            )
                        }
                    };
                    if stopped {
                        cover_set.clear();
                        borders.clear();
                        return;
                    }
                    if let Some(desired) = covers
                        && let Err(err) = cover_set.sync(&desired)
                    {
                        seam.log(Level::Warning, err.to_string());
                    }
                    for action in actions {
                        match action {
                            BorderAction::Create { id, scale } => {
                                let border = Border::create(scale).ok().map(|b| {
                                    let handle = BorderHandle(next);
                                    next = next.wrapping_add(1);
                                    let windows = b.windows();
                                    borders.insert(handle, b);
                                    CreatedBorder { handle, windows }
                                });
                                done(&seam, Completion::BorderCreated { id, border });
                            }
                            BorderAction::Destroy(h) => {
                                last.remove(&h);
                                borders.remove(&h);
                            }
                        }
                    }
                    for (h, op) in pending {
                        if is_noop(last.get(&h), &op) {
                            continue;
                        }
                        let Some(b) = borders.get_mut(&h) else {
                            continue;
                        };
                        match op {
                            PendingOp::Draw(spec) => {
                                let Color {
                                    red,
                                    green,
                                    blue,
                                    alpha,
                                } = spec.color;
                                b.update(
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
                                last.insert(h, LastState::Drawn(spec));
                            }
                            PendingOp::Place(t, f, w, o) => {
                                b.place(t, f, w, border_order(o));
                                if let Some(LastState::Drawn(d)) = last.get_mut(&h) {
                                    d.target = t;
                                    d.frame = f;
                                    d.width = w;
                                    d.order = o;
                                } else {
                                    last.remove(&h);
                                }
                            }
                            PendingOp::Follow(f, w) => {
                                b.follow(f, w);
                                if let Some(LastState::Drawn(d)) = last.get_mut(&h) {
                                    d.frame = f;
                                    d.width = w;
                                }
                            }
                            PendingOp::Hide => {
                                b.hide();
                                last.insert(h, LastState::Hidden);
                            }
                        }
                    }
                }
            })
            .ok();
        Self { shared, thread }
    }

    pub fn send(&self, req: BorderRequest) {
        use BorderRequest as R;
        let mut q = lock(&self.shared.0);
        match req {
            R::Create { id, scale, .. } => q.actions.push_back(BorderAction::Create { id, scale }),
            R::Destroy(h) => {
                q.pending.remove(&h);
                q.actions.push_back(BorderAction::Destroy(h));
            }
            R::Draw {
                border,
                target,
                frame,
                corner_radius,
                color,
                width,
                order,
            } => coalesce(
                &mut q.pending,
                border,
                PendingOp::Draw(DrawSpec {
                    target,
                    frame,
                    corner_radius,
                    color,
                    width,
                    order,
                }),
            ),
            R::Place {
                border,
                target,
                frame,
                width,
                order,
            } => coalesce(
                &mut q.pending,
                border,
                PendingOp::Place(target, frame, width, order),
            ),
            R::Follow {
                border,
                frame,
                width,
            } => coalesce(&mut q.pending, border, PendingOp::Follow(frame, width)),
            R::Hide(h) => coalesce(&mut q.pending, h, PendingOp::Hide),
        }
        drop(q);
        self.shared.1.notify_one();
    }

    pub fn set_covers(&self, covers: Vec<CoverSpec>) {
        {
            let mut q = lock(&self.shared.0);
            if q.stopped {
                return;
            }
            q.covers = Some(covers);
        }
        self.shared.1.notify_one();
    }

    pub fn stop(&mut self, within: Duration) {
        {
            let mut q = lock(&self.shared.0);
            q.stopped = true;
            q.actions.clear();
            q.pending.clear();
            q.covers = None;
        }
        self.shared.1.notify_all();
        if let Some(h) = self.thread.take() {
            let _ = bounded("gary-wm.borders-stop", within, move || {
                let _ok = h.join();
            });
        }
    }
}
