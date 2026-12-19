mod lay_out;

use std::collections::BTreeMap;

use gary_wm_types::{Orientation, Rect, Size, WindowId};

use crate::tree::Path;

pub use lay_out::fit;

pub const USABLE_EXTENT: f64 = 100.0;

pub fn tiling_area(f: Rect, v: Rect, dock_autohides: bool) -> Rect {
    if !dock_autohides {
        v
    } else {
        Rect::new(f.min_x(), v.min_y(), f.width(), f.max_y() - v.min_y())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Gaps {
    pub horizontal: f64,
    pub vertical: f64,
    pub top: f64,
    pub bottom: f64,
    pub left: f64,
    pub right: f64,
}
impl Gaps {
    pub const ZERO: Self = Self::all(0.0);
    pub const fn all(g: f64) -> Self {
        Self {
            horizontal: g,
            vertical: g,
            top: g,
            bottom: g,
            left: g,
            right: g,
        }
    }
    pub fn inner(&self, axis: Orientation) -> f64 {
        if axis == Orientation::Horizontal {
            self.horizontal
        } else {
            self.vertical
        }
    }
    pub fn inset(&self, r: Rect) -> Rect {
        let (x, y, w, h) = (r.min_x(), r.min_y(), r.width(), r.height());
        Rect::new(
            x + self.left,
            y + self.top,
            w - self.left - self.right,
            h - self.top - self.bottom,
        )
    }
    pub fn values(&self) -> [f64; 6] {
        [
            self.horizontal,
            self.vertical,
            self.top,
            self.bottom,
            self.left,
            self.right,
        ]
    }
}

#[derive(Clone, Debug, Default)]
pub struct Layout {
    pub frames: BTreeMap<WindowId, Rect>,
    pub order: Vec<WindowId>,
    pub(crate) container_rects: BTreeMap<Path, Rect>,
}
impl Layout {
    pub fn new(frames: BTreeMap<WindowId, Rect>, order: Vec<WindowId>) -> Self {
        Self {
            frames,
            order,
            container_rects: BTreeMap::new(),
        }
    }
    /// Clones `frames` and `order`, omitting `id` if present. Clears `container_rects`.
    pub fn excluding(&self, id: Option<WindowId>) -> Self {
        let Some(id) = id else {
            return Self {
                frames: self.frames.clone(),
                order: self.order.clone(),
                container_rects: BTreeMap::new(),
            };
        };
        let mut frames = self.frames.clone();
        let removed = frames.remove(&id).is_some();
        let mut order = Vec::with_capacity(self.order.len().saturating_sub(usize::from(removed)));
        order.extend(self.order.iter().copied().filter(|&o| o != id));
        Self {
            frames,
            order,
            container_rects: BTreeMap::new(),
        }
    }
    /// Consumes `self`, omitting `id` if present and clearing `container_rects`
    /// to match [`Self::excluding`].
    pub fn into_excluding(mut self, id: Option<WindowId>) -> Self {
        if let Some(id) = id {
            self.frames.remove(&id);
            self.order.retain(|o| *o != id);
        }
        self.container_rects.clear();
        self
    }
    /// Returns the rectangle of the container at `path`.
    ///
    /// Populated only by [`crate::Workspace::tiled_layout`] and
    /// [`crate::Container::lay_out`]; empty on [`crate::Workspace::layout`] and
    /// after [`Self::excluding`] / [`Self::into_excluding`].
    pub fn container_rect(&self, path: &[usize]) -> Option<Rect> {
        self.container_rects.get(path).copied()
    }
    /// Iterates container rectangles recorded by [`crate::Workspace::tiled_layout`]
    /// or [`crate::Container::lay_out`].
    pub fn container_rects(&self) -> impl Iterator<Item = (&Path, &Rect)> {
        self.container_rects.iter()
    }
    pub fn raises(&self, current: &[WindowId]) -> Vec<WindowId> {
        let stack: Vec<WindowId> = self
            .order
            .iter()
            .copied()
            .filter(|&id| self.frames.keys().any(|&o| o != id && self.overlaps(o, id)))
            .collect();
        let settled = stack
            .iter()
            .enumerate()
            .filter(|&(i, &w)| {
                !stack
                    .get(..i)
                    .is_some_and(|head| head.iter().any(|&e| self.overlaps(e, w)))
            })
            .all(|(_, &w)| {
                current
                    .iter()
                    .find(|c| stack.contains(c) && self.overlaps(**c, w))
                    == Some(&w)
            });
        if settled {
            return Vec::new();
        }
        let mut pos = BTreeMap::new();
        for (i, &id) in current.iter().enumerate() {
            pos.entry(id).or_insert(i);
        }
        let n = (0..=stack.len())
            .find(|&n| {
                (n..stack.len()).all(|i| {
                    ((i + 1)..stack.len()).all(|j| {
                        !self.shows_order(&stack, i, j)
                            || matches!(
                                (
                                    stack.get(i).and_then(|id| pos.get(id)),
                                    stack.get(j).and_then(|id| pos.get(id)),
                                ),
                                (Some(a), Some(b)) if a < b
                            )
                    })
                })
            })
            .unwrap_or(stack.len());
        stack.iter().take(n).rev().copied().collect()
    }
    pub fn has_overlaps(&self) -> bool {
        self.order.iter().enumerate().any(|(i, first)| {
            self.frames.get(first).is_some_and(|&a| {
                self.order
                    .get(i + 1..)
                    .into_iter()
                    .flatten()
                    .filter_map(|s| self.frames.get(s))
                    .any(|&b| !a.intersection(b).is_empty())
            })
        })
    }
    pub fn requires_pass(&self, previous: &Self) -> bool {
        self.frames != previous.frames
            || (self.order != previous.order && (self.has_overlaps() || previous.has_overlaps()))
    }
    fn overlaps(&self, a: WindowId, b: WindowId) -> bool {
        matches!((self.frames.get(&a), self.frames.get(&b)), (Some(&a), Some(&b)) if !a.intersection(b).is_empty())
    }
    fn shows_order(&self, stack: &[WindowId], i: usize, j: usize) -> bool {
        let frame = |idx: usize| stack.get(idx).and_then(|id| self.frames.get(id)).copied();
        let (Some(a), Some(b)) = (frame(i), frame(j)) else {
            return false;
        };
        let shared = a.intersection(b);
        if shared.is_empty() {
            return false;
        }
        let mut rest = vec![shared];
        for cover in (0..i).filter_map(frame) {
            rest = rest
                .into_iter()
                .flat_map(|r| subtracting(r, cover))
                .collect();
            if rest.is_empty() {
                return false;
            }
        }
        !rest.is_empty()
    }
}
impl PartialEq for Layout {
    fn eq(&self, other: &Self) -> bool {
        self.frames == other.frames && self.order == other.order
    }
}

fn subtracting(r: Rect, other: Rect) -> Vec<Rect> {
    let c = r.intersection(other);
    if c.is_empty() {
        return vec![r];
    }
    let (rx, ry, rw, rh) = (r.min_x(), r.min_y(), r.width(), r.height());
    let (cx, cy, cw, ch) = (c.min_x(), c.min_y(), c.width(), c.height());
    [
        (cy > ry, Rect::new(rx, ry, rw, cy - ry)),
        (
            cy + ch < ry + rh,
            Rect::new(rx, cy + ch, rw, ry + rh - (cy + ch)),
        ),
        (cx > rx, Rect::new(rx, cy, cx - rx, ch)),
        (
            cx + cw < rx + rw,
            Rect::new(cx + cw, cy, rx + rw - (cx + cw), ch),
        ),
    ]
    .into_iter()
    .filter_map(|(ok, rect)| ok.then_some(rect))
    .collect()
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Pass<'a> {
    pub gaps: Gaps,
    pub padding: f64,
    pub minimums: &'a BTreeMap<WindowId, Size>,
    pub as_tiles: bool,
}
