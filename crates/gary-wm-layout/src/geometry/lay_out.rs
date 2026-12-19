use std::collections::BTreeMap;

use gary_wm_types::{ContainerOrientation, LayoutMode, Orientation, Rect, Size, WindowId};

use super::{Gaps, Layout, Pass, USABLE_EXTENT};
use crate::tree::{Container, Node, Path, num};

const SMALL_CHILDREN: usize = 32;
const SMALL_NODES: usize = 64;

enum SmallBuf<T, const N: usize> {
    Inline { buf: [T; N], len: usize },
    Heap(Vec<T>),
}

impl<T: Copy, const N: usize> SmallBuf<T, N> {
    const fn new(fill: T) -> Self {
        Self::Inline {
            buf: [fill; N],
            len: 0,
        }
    }
    fn len(&self) -> usize {
        match self {
            Self::Inline { len, .. } => *len,
            Self::Heap(v) => v.len(),
        }
    }
    fn truncate(&mut self, new_len: usize) {
        match self {
            Self::Inline { len, .. } => *len = (*len).min(new_len),
            Self::Heap(v) => v.truncate(new_len),
        }
    }
    fn push(&mut self, value: T) {
        match self {
            Self::Inline { buf, len } => {
                if let Some(slot) = buf.get_mut(*len) {
                    *slot = value;
                    *len += 1;
                } else {
                    let mut v = Vec::with_capacity(N.saturating_mul(2).max(1));
                    v.extend_from_slice(buf);
                    v.push(value);
                    *self = Self::Heap(v);
                }
            }
            Self::Heap(v) => v.push(value),
        }
    }
    fn prepare(&mut self, new_len: usize, fill: T) -> &mut [T] {
        match self {
            Self::Inline { len, .. } if new_len <= N => *len = new_len,
            Self::Inline { .. } => *self = Self::Heap(vec![fill; new_len]),
            Self::Heap(v) => v.resize(new_len, fill),
        }
        self.as_mut_slice()
    }
    fn extend_slots(&mut self, additional: usize, fill: T) -> &mut [T] {
        let base = self.len();
        let new_len = base.saturating_add(additional);
        match self {
            Self::Inline { len, .. } if new_len <= N => *len = new_len,
            Self::Inline { buf, len } => {
                let mut v = Vec::with_capacity(new_len.max(N.saturating_mul(2)));
                if let Some(used) = buf.get(..*len) {
                    v.extend_from_slice(used);
                }
                v.resize(new_len, fill);
                *self = Self::Heap(v);
            }
            Self::Heap(v) => v.resize(new_len, fill),
        }
        self.as_mut_slice().get_mut(base..).unwrap_or(&mut [])
    }
    fn as_slice(&self) -> &[T] {
        match self {
            Self::Inline { buf, len } => buf.get(..*len).unwrap_or(&[]),
            Self::Heap(v) => v.as_slice(),
        }
    }
    fn as_mut_slice(&mut self) -> &mut [T] {
        match self {
            Self::Inline { buf, len } => buf.get_mut(..*len).unwrap_or(&mut []),
            Self::Heap(v) => v.as_mut_slice(),
        }
    }
    fn get(&self, idx: usize) -> Option<&T> {
        self.as_slice().get(idx)
    }
    fn get_mut(&mut self, idx: usize) -> Option<&mut T> {
        self.as_mut_slice().get_mut(idx)
    }
}

#[derive(Clone, Copy)]
struct NodeExtent {
    h_min: f64,
    h_pref: f64,
    v_min: f64,
    v_pref: f64,
    subtree_len: usize,
}
impl NodeExtent {
    const ZERO: Self = Self {
        h_min: 0.0,
        h_pref: 0.0,
        v_min: 0.0,
        v_pref: 0.0,
        subtree_len: 0,
    };
    fn min(self, axis: Orientation) -> f64 {
        if axis == Orientation::Horizontal {
            self.h_min
        } else {
            self.v_min
        }
    }
    fn pref(self, axis: Orientation) -> f64 {
        if axis == Orientation::Horizontal {
            self.h_pref
        } else {
            self.v_pref
        }
    }
}

struct LayoutScratch {
    extents: SmallBuf<NodeExtent, SMALL_NODES>,
    rects: SmallBuf<Rect, SMALL_CHILDREN>,
    child_indices: SmallBuf<usize, SMALL_CHILDREN>,
    sizes: SmallBuf<f64, SMALL_CHILDREN>,
    mins: SmallBuf<f64, SMALL_CHILDREN>,
    fitted: SmallBuf<f64, SMALL_CHILDREN>,
    pinned: SmallBuf<bool, SMALL_CHILDREN>,
}
impl LayoutScratch {
    fn new() -> Self {
        Self {
            extents: SmallBuf::new(NodeExtent::ZERO),
            rects: SmallBuf::new(Rect::ZERO),
            child_indices: SmallBuf::new(0),
            sizes: SmallBuf::new(0.0),
            mins: SmallBuf::new(0.0),
            fitted: SmallBuf::new(0.0),
            pinned: SmallBuf::new(false),
        }
    }
}

struct LayoutCtx<'a> {
    pass: &'a Pass<'a>,
    path: Option<&'a mut Path>,
    into: &'a mut Layout,
    roomy_ok: Option<&'a mut bool>,
    scratch: LayoutScratch,
}

#[derive(Clone, Copy, Default)]
struct ExtentAcc {
    sum: f64,
    max: Option<f64>,
}
impl ExtentAcc {
    fn push(&mut self, x: f64) {
        self.sum += x;
        self.max = fold_max(self.max, x);
    }
    fn finish(self, mode: LayoutMode, along: bool, gap: f64, padding: f64, len: usize) -> f64 {
        if !along {
            return self.max.unwrap_or(0.0);
        }
        match mode {
            LayoutMode::Tiles => {
                if len == 0 {
                    0.0
                } else {
                    self.sum + gap * num::float(len.saturating_sub(1))
                }
            }
            LayoutMode::Accordion => {
                let Some(largest) = self.max else {
                    return 0.0;
                };
                largest + padding * num::float(len.saturating_sub(1).min(2))
            }
        }
    }
}

fn fold_max(acc: Option<f64>, x: f64) -> Option<f64> {
    Some(match acc {
        None => x,
        Some(r) if r < x => x,
        Some(r) => r,
    })
}

fn window_extent(known: f64) -> (f64, f64) {
    if known > 0.0 {
        let ceil = known.ceil();
        (ceil, ceil)
    } else {
        (0.0, USABLE_EXTENT)
    }
}

fn fill_container_extents(
    c: &Container,
    pass: &Pass<'_>,
    table: &mut SmallBuf<NodeExtent, SMALL_NODES>,
    window_count: &mut usize,
) -> NodeExtent {
    let idx = table.len();
    table.push(NodeExtent::ZERO);
    let len = c.len();
    if len == 0 {
        let entry = NodeExtent {
            subtree_len: 1,
            ..NodeExtent::ZERO
        };
        if let Some(slot) = table.get_mut(idx) {
            *slot = entry;
        }
        return entry;
    }
    let (mut h_min, mut h_pref, mut v_min, mut v_pref) = (
        ExtentAcc::default(),
        ExtentAcc::default(),
        ExtentAcc::default(),
        ExtentAcc::default(),
    );
    for child in c.children() {
        let ch = match child {
            Node::Window(id) => {
                *window_count += 1;
                let s = if pass.minimums.is_empty() {
                    Size::ZERO
                } else {
                    pass.minimums.get(id).copied().unwrap_or(Size::ZERO)
                };
                let (h_min, h_pref) = window_extent(s.width);
                let (v_min, v_pref) = window_extent(s.height);
                let entry = NodeExtent {
                    h_min,
                    h_pref,
                    v_min,
                    v_pref,
                    subtree_len: 1,
                };
                table.push(entry);
                entry
            }
            Node::Container(inner) => fill_container_extents(inner, pass, table, window_count),
        };
        h_min.push(ch.h_min);
        h_pref.push(ch.h_pref);
        v_min.push(ch.v_min);
        v_pref.push(ch.v_pref);
    }
    let (mode, h_along, v_along) = (
        c.mode(),
        c.orientation() == ContainerOrientation::Horizontal,
        c.orientation() == ContainerOrientation::Vertical,
    );
    let entry = NodeExtent {
        h_min: h_min.finish(mode, h_along, pass.gaps.horizontal, 0.0, len),
        h_pref: h_pref.finish(mode, h_along, pass.gaps.horizontal, pass.padding, len),
        v_min: v_min.finish(mode, v_along, pass.gaps.vertical, 0.0, len),
        v_pref: v_pref.finish(mode, v_along, pass.gaps.vertical, pass.padding, len),
        subtree_len: table.len().saturating_sub(idx),
    };
    if let Some(slot) = table.get_mut(idx) {
        *slot = entry;
    }
    entry
}

fn accordion_peek(r: Rect, axis: Orientation, last: usize, padding: f64, max_min: f64) -> f64 {
    let extent = if axis == Orientation::Horizontal {
        r.width()
    } else {
        r.height()
    };
    let peeks = num::float(last.min(2));
    let content = num::max(extent / (peeks + 1.0), max_min);
    if peeks > 0.0 {
        num::min(padding, num::max(0.0, (extent - content) / peeks))
    } else {
        0.0
    }
}

fn accordion_child_rect(
    r: Rect,
    axis: Orientation,
    last: usize,
    active: usize,
    p: f64,
    i: usize,
) -> Rect {
    let (l, t) = match (i == 0, i == last) {
        (true, true) => (0.0, 0.0),
        (true, false) => (0.0, p),
        (false, true) => (p, 0.0),
        _ if active.checked_sub(1) == Some(i) => (0.0, 2.0 * p),
        _ if active + 1 == i => (2.0 * p, 0.0),
        _ => (p, p),
    };
    if axis == Orientation::Horizontal {
        Rect::new(r.min_x() + l, r.min_y(), r.width() - l - t, r.height())
    } else {
        Rect::new(r.min_x(), r.min_y() + l, r.width(), r.height() - l - t)
    }
}

fn visit_from_active(len: usize, active: usize, mut f: impl FnMut(usize)) {
    f(active);
    for d in 1..len {
        if let Some(prev) = active.checked_sub(d) {
            f(prev);
        }
        let next = active + d;
        if next < len {
            f(next);
        }
    }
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
        self.lay_out_root(rect, &pass, None, into, Some(&mut roomy_ok));
        roomy_ok
    }
    pub(crate) fn lay_out_at(
        &self,
        rect: Rect,
        pass: &Pass<'_>,
        path: &mut Path,
        into: &mut Layout,
    ) {
        self.lay_out_root(rect, pass, Some(path), into, None);
    }
    fn lay_out_root(
        &self,
        rect: Rect,
        pass: &Pass<'_>,
        path: Option<&mut Path>,
        into: &mut Layout,
        roomy_ok: Option<&mut bool>,
    ) {
        if self.is_empty() {
            if let Some(p) = path {
                into.container_rects.insert(p.clone(), rect);
            }
            if let Some(ok) = roomy_ok {
                *ok &= rect.size.width >= 0.0 && rect.size.height >= 0.0;
            }
            return;
        }
        let mut scratch = LayoutScratch::new();
        let mut window_count = 0;
        fill_container_extents(self, pass, &mut scratch.extents, &mut window_count);
        into.order.reserve(window_count);
        let mut ctx = LayoutCtx {
            pass,
            path,
            into,
            roomy_ok,
            scratch,
        };
        self.lay_out_impl(0, rect, &mut ctx);
    }
    fn lay_out_impl(&self, node_idx: usize, rect: Rect, ctx: &mut LayoutCtx<'_>) {
        if let Some(ref p) = ctx.path {
            ctx.into.container_rects.insert((*p).clone(), rect);
        }
        if let Some(ref mut ok) = ctx.roomy_ok {
            **ok &= rect.size.width >= 0.0 && rect.size.height >= 0.0;
        }
        let len = self.len();
        if len == 0 {
            return;
        }
        let child_base = ctx.scratch.child_indices.len();
        let mut cursor = node_idx + 1;
        let child_slots = ctx.scratch.child_indices.extend_slots(len, 0);
        for slot in child_slots {
            *slot = cursor;
            cursor += ctx.scratch.extents.get(cursor).map_or(1, |e| e.subtree_len);
        }
        let axis = self.axis(rect);
        let tiled = self.mode() == LayoutMode::Tiles || ctx.pass.as_tiles;
        let active = self.active_index();
        if tiled {
            let rect_base = ctx.scratch.rects.len();
            self.push_tile_rects(
                rect,
                axis,
                ctx.pass.gaps.inner(axis),
                child_base,
                &mut ctx.scratch,
            );
            visit_from_active(len, active, |i| {
                let (Some(child), Some(&child_rect), Some(&child_idx)) = (
                    self.child(i),
                    ctx.scratch.rects.get(rect_base + i),
                    ctx.scratch.child_indices.get(child_base + i),
                ) else {
                    return;
                };
                visit_child(child, child_idx, i, child_rect, ctx);
            });
            ctx.scratch.rects.truncate(rect_base);
        } else {
            let max_min = num::seq_max(
                ctx.scratch
                    .child_indices
                    .as_slice()
                    .get(child_base..)
                    .into_iter()
                    .flatten()
                    .filter_map(|&idx| ctx.scratch.extents.get(idx).map(|e| e.min(axis))),
            )
            .unwrap_or(0.0);
            let last = len.saturating_sub(1);
            let p = accordion_peek(rect, axis, last, ctx.pass.padding, max_min);
            visit_from_active(len, active, |i| {
                let (Some(child), Some(&child_idx)) =
                    (self.child(i), ctx.scratch.child_indices.get(child_base + i))
                else {
                    return;
                };
                let child_rect = accordion_child_rect(rect, axis, last, active, p, i);
                visit_child(child, child_idx, i, child_rect, ctx);
            });
        }
        ctx.scratch.child_indices.truncate(child_base);
    }
    fn push_tile_rects(
        &self,
        r: Rect,
        axis: Orientation,
        gap: f64,
        child_base: usize,
        scratch: &mut LayoutScratch,
    ) {
        let len = self.len();
        let h = axis == Orientation::Horizontal;
        let (origin, extent) = if h {
            (r.min_x(), r.width())
        } else {
            (r.min_y(), r.height())
        };
        let avail = extent - gap * num::float(len.saturating_sub(1));
        let child_slice = scratch
            .child_indices
            .as_slice()
            .get(child_base..child_base + len)
            .unwrap_or(&[]);
        let extents = scratch.extents.as_slice();
        let pref_sum = num::sum(
            child_slice
                .iter()
                .filter_map(|&idx| extents.get(idx).map(|e| e.pref(axis))),
        );
        let pref_fits = child_slice.len() == len && pref_sum <= avail;
        let mins = scratch.mins.prepare(child_slice.len(), 0.0);
        for (slot, &idx) in mins.iter_mut().zip(child_slice) {
            *slot = extents
                .get(idx)
                .map_or(0.0, |e| if pref_fits { e.pref(axis) } else { e.min(axis) });
        }
        let sizes = scratch.sizes.prepare(len, 0.0);
        for (slot, ratio) in sizes.iter_mut().zip(self.ratios_iter()) {
            *slot = avail * ratio;
        }
        let use_fitted = fit_into_scratch(
            scratch.sizes.as_slice(),
            scratch.mins.as_slice(),
            avail,
            pref_fits,
            &mut scratch.fitted,
            &mut scratch.pinned,
        );
        let final_sizes = if use_fitted {
            scratch.fitted.as_slice()
        } else {
            scratch.sizes.as_slice()
        };
        let (mut start, mut edge) = (origin, origin.round());
        let whole_gap = gap.is_finite() && gap.fract() == 0.0;
        let rect_slots = scratch.rects.extend_slots(final_sizes.len(), Rect::ZERO);
        for (slot, &size) in rect_slots.iter_mut().zip(final_sizes) {
            let end = start + size;
            let a = if whole_gap { edge } else { start.round() };
            let b = if size >= 0.0 {
                num::max(a, end.round())
            } else {
                end.round()
            };
            start = end + gap;
            edge = (b + gap).round();
            *slot = if h {
                Rect::new(a, r.min_y(), b - a, r.height())
            } else {
                Rect::new(r.min_x(), a, r.width(), b - a)
            };
        }
    }
    pub fn accordion_rects(&self, r: Rect, padding: f64, minimums: &[f64]) -> Vec<Rect> {
        let Some(last) = self.len().checked_sub(1) else {
            return Vec::new();
        };
        let (active, axis) = (self.active_index(), self.axis(r));
        let max_min = num::seq_max(minimums.iter().copied()).unwrap_or(0.0);
        let p = accordion_peek(r, axis, last, padding, max_min);
        (0..=last)
            .map(|i| accordion_child_rect(r, axis, last, active, p, i))
            .collect()
    }
}

fn visit_child(
    child: &Node,
    child_idx: usize,
    index: usize,
    child_rect: Rect,
    ctx: &mut LayoutCtx<'_>,
) {
    match child {
        Node::Window(id) => {
            if let Some(ref mut ok) = ctx.roomy_ok {
                **ok &= child_rect.size.width >= 0.0 && child_rect.size.height >= 0.0;
            }
            ctx.into.frames.insert(*id, child_rect);
            ctx.into.order.push(*id);
        }
        Node::Container(c) => {
            if let Some(ref mut p) = ctx.path {
                p.push(index);
                c.lay_out_impl(child_idx, child_rect, ctx);
                if let Some(ref mut p) = ctx.path {
                    p.pop();
                }
            } else {
                c.lay_out_impl(child_idx, child_rect, ctx);
            }
        }
    }
}

fn needs_fit(sizes: &[f64], minimums: &[f64], total: f64, known_fits: bool) -> bool {
    minimums.len() == sizes.len()
        && sizes.iter().zip(minimums).any(|(&s, &m)| s < m)
        && (known_fits || num::sum(minimums.iter().copied()) <= total)
}

pub fn fit(sizes: &[f64], minimums: &[f64], total: f64) -> Vec<f64> {
    let mut result = sizes.to_vec();
    if !needs_fit(sizes, minimums, total, false) {
        return result;
    }
    let mut stack = [false; SMALL_CHILDREN];
    if let Some(mask) = stack.get_mut(..sizes.len()) {
        fit_in_place(sizes, minimums, total, &mut result, mask);
    } else {
        let mut heap = vec![false; sizes.len()];
        fit_in_place(sizes, minimums, total, &mut result, &mut heap);
    }
    result
}

fn fit_into_scratch(
    sizes: &[f64],
    minimums: &[f64],
    total: f64,
    known_fits: bool,
    fitted: &mut SmallBuf<f64, SMALL_CHILDREN>,
    pinned: &mut SmallBuf<bool, SMALL_CHILDREN>,
) -> bool {
    if !needs_fit(sizes, minimums, total, known_fits) {
        return false;
    }
    let fitted_slice = fitted.prepare(sizes.len(), 0.0);
    fitted_slice.copy_from_slice(sizes);
    let pinned_slice = pinned.prepare(sizes.len(), false);
    pinned_slice.fill(false);
    fit_in_place(sizes, minimums, total, fitted_slice, pinned_slice);
    true
}

fn fit_in_place(
    sizes: &[f64],
    minimums: &[f64],
    total: f64,
    result: &mut [f64],
    pinned: &mut [bool],
) {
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
        let mut pinned_sum = 0.0;
        let mut weight = 0.0;
        for ((&s, &m), &is_pinned) in sizes.iter().zip(minimums).zip(pinned.iter()) {
            if is_pinned {
                pinned_sum += m;
            } else {
                weight += s;
            }
        }
        let left = total - pinned_sum;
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

#[cfg(test)]
mod tests {
    use super::*;

    fn wid(raw: u32) -> WindowId {
        WindowId::new(raw).unwrap()
    }

    fn assert_same_bits(actual: f64, expected: f64, label: &str) {
        assert_eq!(
            actual.to_bits(),
            expected.to_bits(),
            "{label}: actual={actual:?} expected={expected:?}"
        );
    }

    fn verify_subtree_extents(
        node: &Node,
        idx: usize,
        pass: &Pass<'_>,
        table: &[NodeExtent],
    ) -> usize {
        let entry = table[idx];
        assert_same_bits(
            entry.h_min,
            node.minimum_extent(
                Orientation::Horizontal,
                pass.gaps.horizontal,
                0.0,
                0.0,
                pass.minimums,
            ),
            "h_min",
        );
        assert_same_bits(
            entry.h_pref,
            node.minimum_extent(
                Orientation::Horizontal,
                pass.gaps.horizontal,
                pass.padding,
                USABLE_EXTENT,
                pass.minimums,
            ),
            "h_pref",
        );
        assert_same_bits(
            entry.v_min,
            node.minimum_extent(
                Orientation::Vertical,
                pass.gaps.vertical,
                0.0,
                0.0,
                pass.minimums,
            ),
            "v_min",
        );
        assert_same_bits(
            entry.v_pref,
            node.minimum_extent(
                Orientation::Vertical,
                pass.gaps.vertical,
                pass.padding,
                USABLE_EXTENT,
                pass.minimums,
            ),
            "v_pref",
        );
        let mut cursor = idx + 1;
        if let Node::Container(c) = node {
            for child in c.children() {
                cursor = verify_subtree_extents(child, cursor, pass, table);
            }
        }
        assert_eq!(entry.subtree_len, cursor - idx);
        cursor
    }

    #[test]
    fn small_buf_transitions_inline_to_heap() {
        let mut buf: SmallBuf<usize, 4> = SmallBuf::new(0);
        for i in 0..6 {
            buf.push(i * 10);
        }
        assert_eq!(buf.as_slice(), &[0, 10, 20, 30, 40, 50]);
        buf.truncate(3);
        assert_eq!(buf.as_slice(), &[0, 10, 20]);

        let mut ext: SmallBuf<usize, 4> = SmallBuf::new(0);
        ext.extend_slots(2, 0).copy_from_slice(&[1, 2]);
        ext.extend_slots(4, 0).copy_from_slice(&[3, 4, 5, 6]);
        assert_eq!(ext.as_slice(), &[1, 2, 3, 4, 5, 6]);

        let mut prep: SmallBuf<usize, 4> = SmallBuf::new(0);
        prep.prepare(5, 0).copy_from_slice(&[7, 8, 9, 10, 11]);
        assert_eq!(prep.as_slice(), &[7, 8, 9, 10, 11]);
        prep.prepare(2, 0).fill(42);
        assert_eq!(prep.as_slice(), &[42, 42]);
    }

    #[test]
    fn bottom_up_extents_match_recursive_minimum_extent_bit_for_bit() {
        let acc = Container::with_children(
            ContainerOrientation::Auto,
            LayoutMode::Accordion,
            vec![
                Node::Window(wid(1)),
                Node::Window(wid(2)),
                Node::Window(wid(3)),
            ],
        );
        let empty = Container::empty(ContainerOrientation::Vertical);
        let deep_row = Container::with_children(
            ContainerOrientation::Horizontal,
            LayoutMode::Tiles,
            (4..=40).map(|i| Node::Window(wid(i))).collect(),
        );
        let vert_acc = Container::with_children(
            ContainerOrientation::Vertical,
            LayoutMode::Accordion,
            vec![
                Node::Container(acc),
                Node::Container(deep_row),
                Node::Window(wid(41)),
            ],
        );
        let root = Container::with_children(
            ContainerOrientation::Horizontal,
            LayoutMode::Tiles,
            vec![
                Node::Container(empty),
                Node::Container(vert_acc),
                Node::Window(wid(42)),
            ],
        );
        let mins = BTreeMap::from([
            (wid(1), Size::new(300.2, 0.0)),
            (wid(2), Size::new(0.0, 210.7)),
            (wid(5), Size::new(140.0, 180.0)),
            (wid(39), Size::new(50.1, 90.9)),
            (wid(42), Size::new(0.0, 0.0)),
        ]);
        let pass = Pass {
            gaps: Gaps {
                horizontal: 7.5,
                vertical: 11.0,
                ..Gaps::ZERO
            },
            padding: 24.0,
            minimums: &mins,
            as_tiles: false,
        };
        let mut table = SmallBuf::new(NodeExtent::ZERO);
        let mut window_count = 0;
        fill_container_extents(&root, &pass, &mut table, &mut window_count);
        assert_eq!(window_count, 42);
        let root_node = Node::Container(root);
        let consumed = verify_subtree_extents(&root_node, 0, &pass, table.as_slice());
        assert_eq!(consumed, table.len());
    }
}
