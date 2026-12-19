use std::collections::BTreeMap;

use gary_wm_types::{ContainerOrientation, LayoutMode, Orientation, Rect, Size, WindowId};

use crate::tree::{Container, Node, Path, num};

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
        frames.remove(&id);
        let order = self.order.iter().copied().filter(|&o| o != id).collect();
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

impl Container {
    pub fn axis(&self, rect: Rect) -> Orientation {
        match self.orientation() {
            ContainerOrientation::Horizontal => Orientation::Horizontal,
            ContainerOrientation::Vertical => Orientation::Vertical,
            ContainerOrientation::Auto if rect.width() >= rect.height() => Orientation::Horizontal,
            ContainerOrientation::Auto => Orientation::Vertical,
        }
    }
    pub fn lay_out(
        &self,
        rect: Rect,
        gaps: Gaps,
        padding: f64,
        minimums: &BTreeMap<WindowId, Size>,
        into: &mut Layout,
    ) {
        let pass = Pass {
            gaps,
            padding,
            minimums,
            as_tiles: false,
        };
        self.lay_out_at(rect, &pass, &mut Vec::new(), into);
    }
    pub(crate) fn lay_out_frames(
        &self,
        rect: Rect,
        gaps: Gaps,
        padding: f64,
        minimums: &BTreeMap<WindowId, Size>,
        into: &mut Layout,
    ) -> bool {
        let pass = Pass {
            gaps,
            padding,
            minimums,
            as_tiles: false,
        };
        let mut roomy_ok = true;
        self.lay_out_impl(rect, &pass, None, into, Some(&mut roomy_ok));
        roomy_ok
    }
    pub(crate) fn lay_out_at(
        &self,
        rect: Rect,
        pass: &Pass<'_>,
        path: &mut Path,
        into: &mut Layout,
    ) {
        self.lay_out_impl(rect, pass, Some(path), into, None);
    }
    fn lay_out_impl(
        &self,
        rect: Rect,
        pass: &Pass<'_>,
        mut path: Option<&mut Path>,
        into: &mut Layout,
        mut roomy_ok: Option<&mut bool>,
    ) {
        if let Some(ref p) = path {
            into.container_rects.insert((*p).clone(), rect);
        }
        if let Some(ref mut ok) = roomy_ok {
            **ok &= rect.size.width >= 0.0 && rect.size.height >= 0.0;
        }
        let (axis, tiled) = (
            self.axis(rect),
            self.mode() == LayoutMode::Tiles || pass.as_tiles,
        );
        let gap = pass.gaps.inner(axis);
        let mins = |pad, fl| -> Vec<f64> {
            self.children()
                .map(|c| c.minimum_extent(axis, gap, pad, fl, pass.minimums))
                .collect()
        };
        let extents = mins(0.0, 0.0);
        let rects = if tiled {
            let preferred = mins(pass.padding, USABLE_EXTENT);
            self.tile_rects(rect, gap, &extents, &preferred)
        } else {
            self.accordion_rects(rect, pass.padding, &extents)
        };
        let len = self.len();
        if len == 0 {
            return;
        }
        let active = self.active_index();
        let mut visit = |i: usize| {
            let (Some(child), Some(&child_rect)) = (self.child(i), rects.get(i)) else {
                return;
            };
            match child {
                Node::Window(id) => {
                    if let Some(ref mut ok) = roomy_ok {
                        **ok &= child_rect.size.width >= 0.0 && child_rect.size.height >= 0.0;
                    }
                    into.frames.insert(*id, child_rect);
                    into.order.push(*id);
                }
                Node::Container(c) => {
                    if let Some(ref mut p) = path {
                        p.push(i);
                        c.lay_out_impl(child_rect, pass, Some(*p), into, roomy_ok.as_deref_mut());
                        p.pop();
                    } else {
                        c.lay_out_impl(child_rect, pass, None, into, roomy_ok.as_deref_mut());
                    }
                }
            }
        };
        visit(active);
        for d in 1..len {
            if let Some(prev) = active.checked_sub(d) {
                visit(prev);
            }
            let next = active + d;
            if next < len {
                visit(next);
            }
        }
    }
    fn tile_rects(&self, r: Rect, gap: f64, minimums: &[f64], preferred: &[f64]) -> Vec<Rect> {
        let h = self.axis(r) == Orientation::Horizontal;
        let (origin, extent) = if h {
            (r.min_x(), r.width())
        } else {
            (r.min_y(), r.height())
        };
        let avail = extent - gap * num::float(self.len().saturating_sub(1));
        let pref_fits =
            preferred.len() == self.len() && num::sum(preferred.iter().copied()) <= avail;
        let sizes: Vec<f64> = self.ratios_iter().map(|ratio| avail * ratio).collect();
        let (mut start, mut edge) = (origin, origin.round());
        let whole_gap = gap.is_finite() && gap.fract() == 0.0;
        fit(&sizes, if pref_fits { preferred } else { minimums }, avail)
            .into_iter()
            .map(|size| {
                let end = start + size;
                let a = if whole_gap { edge } else { start.round() };
                let b = if size >= 0.0 {
                    num::max(a, end.round())
                } else {
                    end.round()
                };
                start = end + gap;
                edge = (b + gap).round();
                if h {
                    Rect::new(a, r.min_y(), b - a, r.height())
                } else {
                    Rect::new(r.min_x(), a, r.width(), b - a)
                }
            })
            .collect()
    }
    pub fn accordion_rects(&self, r: Rect, padding: f64, minimums: &[f64]) -> Vec<Rect> {
        let Some(last) = self.len().checked_sub(1) else {
            return Vec::new();
        };
        let (active, h) = (self.active_index(), self.axis(r) == Orientation::Horizontal);
        let (x, y, w, ht) = (r.min_x(), r.min_y(), r.width(), r.height());
        let (extent, peeks) = (if h { w } else { ht }, num::float(last.min(2)));
        let content = num::max(
            extent / (peeks + 1.0),
            num::seq_max(minimums.iter().copied()).unwrap_or(0.0),
        );
        let p = if peeks > 0.0 {
            num::min(padding, num::max(0.0, (extent - content) / peeks))
        } else {
            0.0
        };
        (0..=last)
            .map(|i| {
                let (l, t) = match (i == 0, i == last) {
                    (true, true) => (0.0, 0.0),
                    (true, false) => (0.0, p),
                    (false, true) => (p, 0.0),
                    _ if active.checked_sub(1) == Some(i) => (0.0, 2.0 * p),
                    _ if active + 1 == i => (2.0 * p, 0.0),
                    _ => (p, p),
                };
                if h {
                    Rect::new(x + l, y, w - l - t, ht)
                } else {
                    Rect::new(x, y + l, w, ht - l - t)
                }
            })
            .collect()
    }
}

pub fn fit(sizes: &[f64], minimums: &[f64], total: f64) -> Vec<f64> {
    let fits = num::sum(minimums.iter().copied()) <= total;
    if minimums.len() != sizes.len() || !fits {
        return sizes.to_vec();
    }
    let mut stack = [false; 32];
    if let Some(mask) = stack.get_mut(..sizes.len()) {
        fit_with_mask(sizes, minimums, total, mask)
    } else {
        let mut heap = vec![false; sizes.len()];
        fit_with_mask(sizes, minimums, total, &mut heap)
    }
}

fn fit_with_mask(sizes: &[f64], minimums: &[f64], total: f64, pinned: &mut [bool]) -> Vec<f64> {
    let mut result = sizes.to_vec();
    let mut pinned_count = 0usize;
    while let Some(short) = result
        .iter()
        .zip(minimums)
        .zip(pinned.iter())
        .position(|((&r, &m), &is_pinned)| !is_pinned && r < m)
    {
        if let Some(slot) = pinned.get_mut(short) {
            *slot = true;
        }
        pinned_count += 1;
        let free_count = sizes.len().saturating_sub(pinned_count);
        let left = total
            - num::sum(
                minimums
                    .iter()
                    .zip(pinned.iter())
                    .filter_map(|(&m, &p)| p.then_some(m)),
            );
        let weight = num::sum(
            sizes
                .iter()
                .zip(pinned.iter())
                .filter_map(|(&s, &p)| (!p).then_some(s)),
        );
        for (((r, &m), &s), &is_pinned) in result
            .iter_mut()
            .zip(minimums)
            .zip(sizes)
            .zip(pinned.iter())
        {
            *r = if is_pinned {
                m
            } else if weight > 0.0 {
                left * s / weight
            } else {
                left / num::float(free_count)
            };
        }
    }
    result
}

impl Node {
    pub fn minimum_extent(
        &self,
        axis: Orientation,
        gap: f64,
        padding: f64,
        floor: f64,
        minimums: &BTreeMap<WindowId, Size>,
    ) -> f64 {
        match self {
            Self::Window(id) => {
                let s = minimums.get(id).copied().unwrap_or(Size::ZERO);
                let known = if axis == Orientation::Horizontal {
                    s.width
                } else {
                    s.height
                };
                if known > 0.0 { known.ceil() } else { floor }
            }
            Self::Container(c) => {
                let along = c.orientation() == ContainerOrientation::from(axis);
                if !along {
                    return num::seq_max(
                        c.children()
                            .map(|ch| ch.minimum_extent(axis, gap, padding, floor, minimums)),
                    )
                    .unwrap_or(0.0);
                }
                match c.mode() {
                    LayoutMode::Tiles => {
                        if c.is_empty() {
                            return 0.0;
                        }
                        num::sum(
                            c.children()
                                .map(|ch| ch.minimum_extent(axis, gap, padding, floor, minimums)),
                        ) + gap * num::float(c.len() - 1)
                    }
                    LayoutMode::Accordion => {
                        let Some(largest) = num::seq_max(
                            c.children()
                                .map(|ch| ch.minimum_extent(axis, gap, padding, floor, minimums)),
                        ) else {
                            return 0.0;
                        };
                        largest + padding * num::float((c.len() - 1).min(2))
                    }
                }
            }
        }
    }
}
