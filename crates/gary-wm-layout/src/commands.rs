use std::collections::{BTreeMap, BTreeSet};

use gary_wm_types::{
    ContainerOrientation, Direction, LayoutMode, Orientation, Rect, Rotation, Size, WindowId,
};

use crate::geometry::{Gaps, Layout, Pass};
use crate::op::{Op, Outcome};
use crate::tree::{Container, Node, OrientationChoice, Path, num};
use crate::workspace::{Focus, MINIMUM_RATIO, Workspace, child_path, parent, root_orientation};

fn extent(r: Rect, a: Orientation) -> f64 {
    if a == Orientation::Horizontal {
        r.width()
    } else {
        r.height()
    }
}
fn step(i: usize, fwd: bool) -> Option<usize> {
    if fwd { Some(i + 1) } else { i.checked_sub(1) }
}
fn pair_node(axis: Orientation, first: Node, second: Node) -> Node {
    Node::Container(Container::with_children(
        axis.into(),
        LayoutMode::Tiles,
        vec![first, second],
    ))
}

macro_rules! op_methods {
    (void: $($vn:ident($($va:ident: $vt:ty),*) => $vo:expr),+ $(,)?;
     bool: $($bn:ident($($ba:ident: $bt:ty),*) => $bo:expr),+ $(,)?) => {
        $(pub fn $vn(&mut self, $($va: $vt),*) { let _ = self.apply(&$vo); })+
        $(pub fn $bn(&mut self, $($ba: $bt),*) -> bool { self.apply(&$bo) == Outcome::Changed(true) })+
    };
}

impl Workspace {
    op_methods! {
        void:
            insert(id: WindowId) => Op::Insert(id),
            remove(id: WindowId) => Op::Remove(id),
            set_default_layout(mode: LayoutMode) => Op::SetDefaultLayout(mode),
            replace(old: WindowId, new: WindowId) => Op::Replace { old, new },
            flatten() => Op::Flatten,
            focus(id: WindowId) => Op::Focus(id),
            balance_sizes() => Op::BalanceSizes,
            set_mode(mode: LayoutMode) => Op::SetLayout { mode: Some(mode), orientation: None },
            set_orientation(o: ContainerOrientation) => Op::SetLayout { mode: None, orientation: Some(o) },
            set_layout(mode: Option<LayoutMode>, orientation: Option<ContainerOrientation>) => Op::SetLayout { mode, orientation },
            toggle_fullscreen() => Op::ToggleFullscreen;
        bool:
            focus_toward(direction: Direction, wrapping: bool) => Op::FocusToward { direction, wrapping },
            swap(first: WindowId, second: WindowId) => Op::Swap(first, second),
            split(target: WindowId, id: WindowId, side: Direction) => Op::Split { target, id, side },
            move_focused(direction: Direction) => Op::Move(direction),
            join(direction: Direction) => Op::Join(direction),
            rotate(rotation: Rotation) => Op::Rotate(rotation),
            resize_by(delta: f64, along: Option<Orientation>) => Op::ResizeBy { delta, along },
    }
    pub fn can_split(&self, target: WindowId, id: WindowId) -> bool {
        id != target && self.contains(id) && self.contains(target)
    }
    pub fn resize_to(&mut self, id: WindowId, size: Size, edges: &BTreeSet<Direction>) -> bool {
        self.transact(|ws| ws.resize_window_to(id, size, edges))
            .unwrap_or(false)
    }
    pub fn edge_window(&self, side: Direction) -> Option<WindowId> {
        let (layout, mut c, mut path) = (self.tiled_layout(), &self.root, Vec::new());
        while !c.is_empty() {
            let idx = if self.axis_of_container_in(&path, &layout)? != side.orientation() {
                c.active_index()
            } else if side.is_forward() {
                c.len() - 1
            } else {
                0
            };
            match c.child(idx)? {
                Node::Window(id) => return Some(*id),
                Node::Container(inner) => {
                    c = inner;
                    path = child_path(&path, idx);
                }
            }
        }
        None
    }
    pub fn neighbor(&self, id: WindowId, direction: Direction) -> Option<WindowId> {
        let tiled = self.tiled_layout();
        let (mut layout, mins) = (Layout::default(), BTreeMap::new());
        let pass = Pass {
            gaps: Gaps::ZERO,
            padding: 0.0,
            minimums: &mins,
            as_tiles: true,
        };
        self.resolving_auto(&self.root, &[], &tiled).lay_out_at(
            self.settings.bounds,
            &pass,
            &mut Vec::new(),
            &mut layout,
        );
        let from = *layout.frames.get(&id)?;
        let mut best: Option<(WindowId, f64)> = None;
        for &other in &layout.order {
            let Some(&to) = (other != id).then(|| layout.frames.get(&other)).flatten() else {
                continue;
            };
            let dist = match direction {
                Direction::Left => from.mid_x() - to.mid_x(),
                Direction::Right => to.mid_x() - from.mid_x(),
                Direction::Up => from.mid_y() - to.mid_y(),
                Direction::Down => to.mid_y() - from.mid_y(),
            };
            let overlaps = if direction.orientation() == Orientation::Horizontal {
                num::min(from.max_y(), to.max_y()) > num::max(from.min_y(), to.min_y())
            } else {
                num::min(from.max_x(), to.max_x()) > num::max(from.min_x(), to.min_x())
            };
            if dist > 0.0 && overlaps && best.is_none_or(|(_, d)| dist < d) {
                best = Some((other, dist));
            }
        }
        best.map(|(w, _)| w)
    }
    pub(crate) fn insert_window(&mut self, id: WindowId) -> Option<()> {
        if self.contains(id) {
            return Some(());
        }
        let Some((focused, path)) = self.focused_path() else {
            let end = self.root.len();
            self.root.insert(Node::Window(id), end)?;
            return self.focus_window(id);
        };
        let layout = self.tiled_layout();
        let leaf = layout
            .frames
            .get(&focused)
            .copied()
            .unwrap_or_else(|| self.inset_bounds());
        let axis = if leaf.width() >= leaf.height() {
            Orientation::Horizontal
        } else {
            Orientation::Vertical
        };
        let (pp, idx) = (parent(&path), *path.last()?);
        let joins = self.axis_of_container_in(pp, &layout)? == axis
            || self.root.container_at(pp)?.len() == 1;
        let p = self.at_mut(pp)?;
        if p.len() == 1 && p.orientation != ContainerOrientation::Auto {
            p.orientation = axis.into();
        }
        if joins || p.mode == LayoutMode::Accordion {
            p.insert(Node::Window(id), idx + 1)?;
        } else {
            p.replace(
                idx,
                pair_node(axis, Node::Window(focused), Node::Window(id)),
            )?;
        }
        self.focus_window(id)
    }
    pub(crate) fn remove_window(&mut self, id: WindowId) -> Option<()> {
        let Some(path) = self.root.path_of(id) else {
            return Some(());
        };
        self.at_mut(parent(&path))?.remove(*path.last()?)?;
        self.normalize();
        if self.focused() == Some(id) {
            self.focus = Focus::Nothing;
            if let Some(next) = self
                .root
                .most_recent_window()
                .or_else(|| self.root.windows().first().copied())
            {
                self.focus_window(next)?;
            }
        }
        Some(())
    }
    pub(crate) fn replace_window(&mut self, old: WindowId, new: WindowId) -> Option<()> {
        let Some(path) = self.root.path_of(old) else {
            return Some(());
        };
        if self.contains(new) {
            return Some(());
        }
        self.leaf_replace(&path, Node::Window(new))?;
        self.focus = match self.focus {
            Focus::Window(id) if id == old => Focus::Window(new),
            Focus::Fullscreen(id) if id == old => Focus::Fullscreen(new),
            other => other,
        };
        self.settings.minimum_sizes.remove(&old);
        Some(())
    }
    pub(crate) fn set_default_layout_inner(&mut self, mode: LayoutMode) -> Option<()> {
        if self.default_layout == mode {
            return Some(());
        }
        let ids = self.root.windows();
        self.default_layout = mode;
        self.rebuild(&ids)
    }
    pub(crate) fn flatten_inner(&mut self) -> Option<()> {
        self.end_fullscreen();
        let ids = self.root.windows();
        self.rebuild(&ids)
    }
    pub(crate) fn focus_window(&mut self, id: WindowId) -> Option<()> {
        let Some(path) = self.root.path_of(id) else {
            return Some(());
        };
        self.focus = match self.focus {
            Focus::Fullscreen(cur) if cur == id => Focus::Fullscreen(id),
            _ => Focus::Window(id),
        };
        for (depth, &idx) in path.iter().enumerate() {
            self.at_mut(path.get(..depth)?)?.set_active(idx).ok()?;
        }
        Some(())
    }
    pub(crate) fn focus_toward_inner(&mut self, dir: Direction, wrapping: bool) -> Option<bool> {
        let Some(focused) = self.focused() else {
            return Some(false);
        };
        let target = self
            .neighbor(focused, dir)
            .or_else(|| wrapping.then(|| self.edge_window(dir.opposite())).flatten());
        match target {
            Some(t) if t != focused => {
                self.focus_window(t)?;
                Some(true)
            }
            _ => Some(false),
        }
    }
    pub(crate) fn set_layout_inner(
        &mut self,
        mode: Option<LayoutMode>,
        orientation: Option<ContainerOrientation>,
    ) -> Option<()> {
        self.end_fullscreen();
        let Some(path) = self.focused().and_then(|f| self.root.path_of(f)) else {
            return Some(());
        };
        let auto = self.settings.auto_orient_accordions;
        let c = self.at_mut(parent(&path))?;
        if let Some(m) = mode {
            if m == LayoutMode::Accordion
                && c.mode != LayoutMode::Accordion
                && auto
                && c.choice != OrientationChoice::Chosen
            {
                c.orientation = ContainerOrientation::Auto;
            }
            c.mode = m;
        }
        if let Some(o) = orientation {
            c.orientation = o;
            c.choice = OrientationChoice::Chosen;
        }
        self.normalize();
        Some(())
    }
    pub(crate) fn swap_windows(&mut self, first: WindowId, second: WindowId) -> Option<bool> {
        if first == second {
            return Some(false);
        }
        let (Some(a), Some(b)) = (self.root.path_of(first), self.root.path_of(second)) else {
            return Some(false);
        };
        self.leaf_replace(&a, Node::Window(second))?;
        self.leaf_replace(&b, Node::Window(first))?;
        if let Some(f) = self.focused() {
            self.focus_window(f)?;
        }
        Some(true)
    }
    pub(crate) fn split_window(
        &mut self,
        target: WindowId,
        id: WindowId,
        side: Direction,
    ) -> Option<bool> {
        if !self.can_split(target, id) {
            return Some(false);
        }
        let (Some(path), Some(mut dest)) = (self.root.path_of(id), self.root.path_of(target))
        else {
            return Some(false);
        };
        self.end_fullscreen();
        self.detach(&path, &mut dest)?;
        let (a, b) = if side.is_forward() {
            (target, id)
        } else {
            (id, target)
        };
        self.leaf_replace(
            &dest,
            pair_node(side.orientation(), Node::Window(a), Node::Window(b)),
        )?;
        self.normalize();
        if let Some(f) = self.focused() {
            self.focus_window(f)?;
        }
        Some(true)
    }
    pub(crate) fn move_in_tree(&mut self, dir: Direction) -> Option<bool> {
        self.end_fullscreen();
        let Some((focused, path)) = self.focused_path() else {
            return Some(false);
        };
        let (axis, fwd, layout) = (dir.orientation(), dir.is_forward(), self.tiled_layout());
        let (pp, idx) = (parent(&path).to_vec(), *path.last()?);
        let sib =
            step(idx, fwd).and_then(|s| self.root.container_at(&pp)?.child(s).map(|n| (s, n)));
        let anc = (0..path.len().saturating_sub(1)).rev().find(|&d| {
            path.get(..d)
                .and_then(|p| self.axis_of_container_in(p, &layout))
                == Some(axis)
        });
        if self.axis_of_container_in(&pp, &layout)? == axis
            && let Some((sib, sib_node)) = sib
        {
            if let Node::Window(other) = sib_node {
                return self.swap_windows(focused, *other);
            }
            let mut dest = child_path(&pp, sib);
            while let Some(Node::Container(c)) = self.root.node_at(&dest)
                && self.axis_of_container_in(&dest, &layout)? != axis
            {
                dest.push(c.active_index());
            }
            self.detach(&path, &mut dest)?;
            if let Some(Node::Container(_)) = self.root.node_at(&dest) {
                let c = self.at_mut(&dest)?;
                let at = if fwd { 0 } else { c.len() };
                c.insert(Node::Window(focused), at)?;
            } else {
                self.at_mut(parent(&dest))?
                    .insert(Node::Window(focused), *dest.last()? + 1)?;
            }
        } else if let Some(d) = anc {
            let mut outer = path.get(..=d)?.to_vec();
            self.detach(&path, &mut outer)?;
            self.at_mut(parent(&outer))?
                .insert(Node::Window(focused), *outer.last()? + usize::from(fwd))?;
        } else if self.root.len() > 1
            && (self.axis_of_container_in(&[], &layout)? != axis
                || self.root.mode() == LayoutMode::Accordion)
        {
            self.at_mut(&pp)?.remove(idx)?;
            let old = std::mem::replace(&mut self.root, Container::empty(axis.into()));
            self.root = Container::with_children(
                axis.into(),
                LayoutMode::Tiles,
                vec![Node::Container(old)],
            );
            self.root.insert(Node::Window(focused), usize::from(fwd))?;
        } else {
            return Some(false);
        }
        self.normalize();
        self.focus_window(focused)?;
        Some(true)
    }
    pub(crate) fn rotate_tree(&mut self, rotation: Rotation) -> Option<bool> {
        if self.root.len() < 2 {
            return Some(false);
        }
        self.end_fullscreen();
        let layout = self.tiled_layout();
        let fallback = self.inset_bounds();
        self.root
            .rotate_with(&mut Vec::new(), &layout, fallback, rotation);
        self.normalize();
        if let Some(f) = self.focused() {
            self.focus_window(f)?;
        }
        Some(true)
    }
    pub(crate) fn join_in_tree(&mut self, dir: Direction) -> Option<bool> {
        self.end_fullscreen();
        let Some((focused, path)) = self.focused_path() else {
            return Some(false);
        };
        let (fwd, layout) = (dir.is_forward(), self.tiled_layout());
        let depth = (0..path.len()).rev().find(|&d| {
            let (Some(pre), Some(&idx)) = (path.get(..d), path.get(d)) else {
                return false;
            };
            self.axis_of_container_in(pre, &layout) == Some(dir.orientation())
                && step(idx, fwd)
                    .is_some_and(|n| self.root.container_at(pre).is_some_and(|c| n < c.len()))
        });
        let Some(depth) = depth else {
            return Some(false);
        };
        let mut target = path.get(..depth)?.to_vec();
        target.push(step(*path.get(depth)?, fwd)?);
        self.detach(&path, &mut target)?;
        let across = dir.orientation().opposite();
        if matches!(self.root.node_at(&target)?, Node::Container(_))
            && self.axis_of_container(&target)? == across
        {
            let c = self.at_mut(&target)?;
            let at = if fwd { 0 } else { c.len() };
            c.insert(Node::Window(focused), at)?;
        } else {
            let node = self.root.node_at(&target)?.clone();
            let (a, b) = if fwd {
                (Node::Window(focused), node)
            } else {
                (node, Node::Window(focused))
            };
            self.leaf_replace(&target, pair_node(across, a, b))?;
        }
        self.normalize();
        self.focus_window(focused)?;
        Some(true)
    }
    pub(crate) fn resize_focused(&mut self, delta: f64, axis: Option<Orientation>) -> Option<bool> {
        self.end_fullscreen();
        let Some((focused, mut path)) = self.focused_path() else {
            return Some(false);
        };
        let layout = self.tiled_layout();
        while let Some(idx) = path.pop() {
            let (p, rect) = (self.root.container_at(&path)?, self.rect_at(&path, &layout));
            let along = p.axis(rect);
            if p.mode() != LayoutMode::Tiles || p.len() <= 1 || axis.unwrap_or(along) != along {
                continue;
            }
            let gap = self.settings.gaps.inner(along);
            let avail = extent(rect, along) - gap * num::float(p.len() - 1);
            if !avail.is_finite() || avail <= 0.0 {
                continue;
            }
            let ratios = p.ratios();
            let old = *ratios.get(idx)?;
            let lower = self.child_floor(p, idx, along, gap, avail, old)?;
            let min_other = num::seq_min(
                ratios
                    .iter()
                    .enumerate()
                    .filter(|&(i, _)| i != idx)
                    .map(|(_, &r)| r),
            )?;
            let upper = num::max(old, 1.0 - MINIMUM_RATIO * (1.0 - old) / min_other);
            let new = num::min(num::max(old + delta / avail, lower), upper);
            let moved = (new - old).abs() > 1e-9;
            if !moved {
                return Some(false);
            }
            let (old_root, old_frame) = (
                self.root.clone(),
                self.tiled_layout().frames.get(&focused).copied(),
            );
            let other_sum = num::sum(
                ratios
                    .iter()
                    .enumerate()
                    .filter(|&(i, _)| i != idx)
                    .map(|(_, &r)| r),
            );
            if other_sum <= 0.0 {
                return Some(false);
            }
            let scale = (1.0 - new) / other_sum;
            self.at_mut(&path)?
                .map_ratios(|i, r| if i == idx { new } else { r * scale });
            if self.tiled_layout().frames.get(&focused).copied() == old_frame {
                self.root = old_root;
                return Some(false);
            }
            return Some(true);
        }
        Some(false)
    }
    pub(crate) fn resize_window_to(
        &mut self,
        id: WindowId,
        size: Size,
        edges: &BTreeSet<Direction>,
    ) -> Option<bool> {
        if self.fullscreen().is_some() {
            return Some(false);
        }
        let Some(frame) = self.tiled_layout().frames.get(&id).copied() else {
            return Some(false);
        };
        let mut did = false;
        for axis in [Orientation::Horizontal, Orientation::Vertical] {
            let delta = if axis == Orientation::Horizontal {
                size.width - frame.width()
            } else {
                size.height - frame.height()
            };
            let differs = delta.abs() >= 0.5;
            if !differs {
                continue;
            }
            if self.resize_along(
                id,
                delta,
                axis,
                edges.iter().copied().find(|e| e.orientation() == axis),
            )? {
                did = true;
            }
        }
        Some(did)
    }
    fn resize_along(
        &mut self,
        id: WindowId,
        delta: f64,
        axis: Orientation,
        edge: Option<Direction>,
    ) -> Option<bool> {
        let Some(mut path) = self.root.path_of(id) else {
            return Some(false);
        };
        let (layout, gap) = (self.tiled_layout(), self.settings.gaps.inner(axis));
        while let Some(idx) = path.pop() {
            let p = self.root.container_at(&path)?;
            let sides = match edge {
                Some(e) if e.is_forward() => vec![Some(idx + 1)],
                Some(_) => vec![idx.checked_sub(1)],
                None => vec![idx.checked_sub(1), Some(idx + 1)],
            };
            let nbrs: Vec<usize> = sides
                .into_iter()
                .flatten()
                .filter(|&n| n < p.len())
                .collect();
            let rect = self.rect_at(&path, &layout);
            if p.mode() != LayoutMode::Tiles || nbrs.is_empty() || p.axis(rect) != axis {
                continue;
            }
            let avail = extent(rect, axis) - gap * num::float(p.len() - 1);
            if !avail.is_finite() || avail <= 0.0 {
                continue;
            }
            let orig = p.ratios();
            let (mut ratios, share) = (orig.clone(), delta / avail / num::float(nbrs.len()));
            for &n in &nbrs {
                let s = if share > 0.0 {
                    num::min(
                        share,
                        *ratios.get(n)?
                            - self.child_floor(p, n, axis, gap, avail, *orig.get(n)?)?,
                    )
                } else {
                    num::max(
                        share,
                        self.child_floor(p, idx, axis, gap, avail, *orig.get(idx)?)?
                            - *ratios.get(idx)?,
                    )
                };
                *ratios.get_mut(idx)? += s;
                *ratios.get_mut(n)? -= s;
            }
            if !ratios.iter().zip(&orig).any(|(a, b)| (a - b).abs() > 1e-9) {
                return Some(false);
            }
            self.at_mut(&path)?.set_ratios(&ratios).ok()?;
            return Some(true);
        }
        Some(false)
    }
    fn child_floor(
        &self,
        p: &Container,
        i: usize,
        axis: Orientation,
        gap: f64,
        avail: f64,
        old: f64,
    ) -> Option<f64> {
        let s = p.child(i)?.minimum_extent(
            axis,
            gap,
            self.settings.accordion_padding,
            0.0,
            &self.settings.minimum_sizes,
        );
        Some(num::min(old, num::max(MINIMUM_RATIO, s / avail)))
    }
    fn at_mut(&mut self, p: &[usize]) -> Option<&mut Container> {
        self.root.container_at_mut(p)
    }
    fn leaf_replace(&mut self, path: &[usize], node: Node) -> Option<()> {
        self.at_mut(parent(path))?.replace(*path.last()?, node)
    }
    fn focused_path(&self) -> Option<(WindowId, Path)> {
        self.focused()
            .and_then(|f| self.root.path_of(f).map(|p| (f, p)))
    }
    fn normalize(&mut self) {
        self.root.normalize();
        if self.root.len() == 1
            && let Some(Node::Container(only)) = self.root.child(0)
        {
            self.root = only.clone();
        }
    }
    fn detach(&mut self, path: &[usize], other: &mut Path) -> Option<()> {
        let (&idx, prefix) = path.split_last()?;
        let level = prefix.len();
        self.at_mut(prefix)?.remove(idx)?;
        if other.len() > level
            && other.get(..level) == Some(prefix)
            && let Some(slot) = other.get_mut(level)
            && *slot > idx
        {
            *slot -= 1;
        }
        Some(())
    }
    fn rebuild(&mut self, ids: &[WindowId]) -> Option<()> {
        let mode = self.default_layout;
        self.root = Container::with_children(
            root_orientation(mode, self.settings.auto_orient_accordions),
            mode,
            ids.iter().copied().map(Node::Window).collect(),
        );
        self.focused().map_or(Some(()), |f| self.focus_window(f))
    }
}
