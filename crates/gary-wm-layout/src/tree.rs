use std::collections::BTreeSet;
use std::fmt;

use gary_wm_types::{ContainerOrientation, LayoutMode, Orientation, Rect, Rotation, WindowId};

pub(crate) mod num {
    pub(crate) fn max(x: f64, y: f64) -> f64 {
        if y >= x { y } else { x }
    }
    pub(crate) fn min(x: f64, y: f64) -> f64 {
        if y < x { y } else { x }
    }
    pub(crate) fn seq_max(v: impl IntoIterator<Item = f64>) -> Option<f64> {
        v.into_iter().reduce(|r, x| if r < x { x } else { r })
    }
    pub(crate) fn seq_min(v: impl IntoIterator<Item = f64>) -> Option<f64> {
        v.into_iter().reduce(|r, x| if x < r { x } else { r })
    }
    pub(crate) fn sum(v: impl IntoIterator<Item = f64>) -> f64 {
        v.into_iter().fold(0.0, |a, b| a + b)
    }
    pub(crate) fn float(n: usize) -> f64 {
        n as f64
    }
}

pub type Path = Vec<usize>;

#[derive(Clone, Debug, PartialEq)]
pub enum Node {
    Window(WindowId),
    Container(Container),
}
impl Node {
    pub fn windows(&self) -> Vec<WindowId> {
        let mut out = Vec::new();
        self.collect_windows(&mut out);
        out
    }
    fn collect_windows(&self, out: &mut Vec<WindowId>) {
        match self {
            Self::Window(id) => out.push(*id),
            Self::Container(c) => c.children().for_each(|n| n.collect_windows(out)),
        }
    }
    pub fn for_each_window(&self, f: &mut impl FnMut(WindowId)) {
        match self {
            Self::Window(id) => f(*id),
            Self::Container(c) => c.for_each_window(f),
        }
    }
    pub(crate) fn contains_window(&self, target: WindowId) -> bool {
        match self {
            Self::Window(id) => *id == target,
            Self::Container(c) => c.contains_window(target),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum OrientationChoice {
    #[default]
    Inherited,
    Chosen,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Active {
    Child(usize),
    AfterRemovedLast,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TreeError {
    RatioCount { expected: usize, got: usize },
    RatioNotPositive { index: usize, ratio: f64 },
    RatiosDoNotSumToOne { sum: f64 },
    DuplicateWindow(WindowId),
    IndexOutOfRange { index: usize, len: usize },
}
impl fmt::Display for TreeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for TreeError {}

#[derive(Clone, Debug, PartialEq)]
pub struct Container {
    pub(crate) orientation: ContainerOrientation,
    pub(crate) mode: LayoutMode,
    pub(crate) choice: OrientationChoice,
    entries: Vec<(Node, f64)>,
    active: Active,
}

macro_rules! c_getters {
    ($($name:ident($s:ident) -> $ty:ty { $($body:tt)* }),+ $(,)?) => {$(
        pub fn $name(&self) -> $ty { let $s = self; $($body)* }
    )+};
}

impl Container {
    pub fn new(
        orientation: ContainerOrientation,
        mode: LayoutMode,
        children: Vec<Node>,
    ) -> Result<Self, TreeError> {
        let c = Self::with_children(orientation, mode, children);
        let mut seen = BTreeSet::new();
        if let Some(id) = c.windows().into_iter().find(|&id| !seen.insert(id)) {
            return Err(TreeError::DuplicateWindow(id));
        }
        Ok(c)
    }
    pub(crate) fn with_children(
        orientation: ContainerOrientation,
        mode: LayoutMode,
        children: Vec<Node>,
    ) -> Self {
        let ratio = 1.0 / num::float(children.len());
        let entries = children.into_iter().map(|n| (n, ratio)).collect();
        Self {
            orientation,
            mode,
            choice: OrientationChoice::Inherited,
            entries,
            active: Active::Child(0),
        }
    }
    pub fn empty(orientation: ContainerOrientation) -> Self {
        Self::with_children(orientation, LayoutMode::Tiles, Vec::new())
    }
    c_getters! {
        orientation(s) -> ContainerOrientation { s.orientation },
        mode(s) -> LayoutMode { s.mode },
        orientation_choice(s) -> OrientationChoice { s.choice },
        len(s) -> usize { s.entries.len() },
        is_empty(s) -> bool { s.entries.is_empty() },
        ratios(s) -> Vec<f64> { s.entries.iter().map(|e| e.1).collect() },
        active(s) -> Active { s.active },
        active_index(s) -> usize { s.raw_active().min(s.entries.len().saturating_sub(1)) },
        raw_active(s) -> usize { match s.active { Active::Child(i) => i, Active::AfterRemovedLast => s.entries.len() } },
        windows(s) -> Vec<WindowId> { let mut out = Vec::new(); s.children().for_each(|c| c.collect_windows(&mut out)); out },
    }
    pub fn children(&self) -> impl DoubleEndedIterator<Item = &Node> + ExactSizeIterator + Clone {
        self.entries.iter().map(|e| &e.0)
    }
    pub fn ratios_iter(
        &self,
    ) -> impl DoubleEndedIterator<Item = f64> + ExactSizeIterator + Clone + '_ {
        self.entries.iter().map(|e| e.1)
    }
    pub fn for_each_window(&self, f: &mut impl FnMut(WindowId)) {
        for (node, _) in &self.entries {
            node.for_each_window(f);
        }
    }
    pub fn try_for_each_window<E>(
        &self,
        f: &mut impl FnMut(WindowId) -> Result<(), E>,
    ) -> Result<(), E> {
        for (node, _) in &self.entries {
            match node {
                Node::Window(id) => f(*id)?,
                Node::Container(c) => c.try_for_each_window(f)?,
            }
        }
        Ok(())
    }
    pub(crate) fn has_any_window(&self) -> bool {
        self.entries.iter().any(|(node, _)| match node {
            Node::Window(_) => true,
            Node::Container(c) => c.has_any_window(),
        })
    }
    pub(crate) fn contains_window(&self, target: WindowId) -> bool {
        self.entries
            .iter()
            .any(|(node, _)| node.contains_window(target))
    }
    pub fn child(&self, index: usize) -> Option<&Node> {
        self.entries.get(index).map(|e| &e.0)
    }
    pub fn ratio(&self, index: usize) -> Option<f64> {
        self.entries.get(index).map(|e| e.1)
    }
    fn set_raw_active(&mut self, raw: usize) {
        self.active = if raw >= self.entries.len() && !self.entries.is_empty() {
            Active::AfterRemovedLast
        } else {
            Active::Child(raw)
        };
    }
    pub fn set_active(&mut self, index: usize) -> Result<(), TreeError> {
        if index >= self.entries.len() {
            return Err(TreeError::IndexOutOfRange {
                index,
                len: self.entries.len(),
            });
        }
        self.active = Active::Child(index);
        Ok(())
    }
    pub fn set_ratios(&mut self, ratios: &[f64]) -> Result<(), TreeError> {
        if ratios.len() != self.entries.len() {
            return Err(TreeError::RatioCount {
                expected: self.entries.len(),
                got: ratios.len(),
            });
        }
        if let Some((index, &ratio)) = ratios
            .iter()
            .enumerate()
            .find(|(_, r)| !(r.is_finite() && **r > 0.0))
        {
            return Err(TreeError::RatioNotPositive { index, ratio });
        }
        let sum = ratios.iter().sum::<f64>();
        if !ratios.is_empty() && (sum - 1.0).abs() > crate::RATIO_SUM_TOLERANCE {
            return Err(TreeError::RatiosDoNotSumToOne { sum });
        }
        self.entries
            .iter_mut()
            .zip(ratios)
            .for_each(|(e, &r)| e.1 = r);
        Ok(())
    }
    #[cfg(test)]
    pub(crate) fn set_ratios_unchecked(&mut self, r: &[f64]) {
        self.entries.iter_mut().zip(r).for_each(|(e, &v)| e.1 = v);
    }
    #[cfg(test)]
    pub(crate) fn set_active_unchecked(&mut self, active: Active) {
        self.active = active;
    }
    pub(crate) fn insert(&mut self, node: Node, index: usize) -> Option<()> {
        (index <= self.entries.len()).then_some(())?;
        let n = num::float(self.entries.len());
        self.entries
            .iter_mut()
            .for_each(|e| e.1 = e.1 * n / (n + 1.0));
        self.entries.insert(index, (node, 1.0 / (n + 1.0)));
        let raw = self.raw_active();
        self.set_raw_active(raw + usize::from(index <= raw && self.entries.len() > 1));
        Some(())
    }
    pub(crate) fn remove(&mut self, index: usize) -> Option<Node> {
        (index < self.entries.len()).then_some(())?;
        let (raw, (node, ratio)) = (self.raw_active(), self.entries.remove(index));
        let (rest, share) = (1.0 - ratio, 1.0 / num::float(self.entries.len()));
        self.entries
            .iter_mut()
            .for_each(|e| e.1 = if rest > 0.0 { e.1 / rest } else { share });
        self.set_raw_active(raw - usize::from(index < raw));
        Some(node)
    }
    pub(crate) fn replace(&mut self, index: usize, node: Node) -> Option<()> {
        self.entries.get_mut(index).map(|e| e.0 = node)
    }
    pub(crate) fn map_ratios(&mut self, mut f: impl FnMut(usize, f64) -> f64) {
        self.entries
            .iter_mut()
            .enumerate()
            .for_each(|(i, e)| e.1 = f(i, e.1));
    }
    pub(crate) fn balance(&mut self) {
        let share = 1.0 / num::float(self.entries.len());
        for (node, ratio) in &mut self.entries {
            *ratio = share;
            if let Node::Container(c) = node {
                c.balance();
            }
        }
    }
    pub fn path_of(&self, id: WindowId) -> Option<Path> {
        for (i, child) in self.children().enumerate() {
            match child {
                Node::Window(w) if *w == id => return Some(vec![i]),
                Node::Container(c) => {
                    if let Some(mut p) = c.path_of(id) {
                        p.insert(0, i);
                        return Some(p);
                    }
                }
                Node::Window(_) => {}
            }
        }
        None
    }
    pub fn most_recent_window(&self) -> Option<WindowId> {
        let mut c = self;
        loop {
            match c.child(c.active_index())? {
                Node::Window(id) => return Some(*id),
                Node::Container(inner) => c = inner,
            }
        }
    }
    pub(crate) fn node_at(&self, path: &[usize]) -> Option<&Node> {
        let (&first, rest) = path.split_first()?;
        let mut node = self.child(first)?;
        for &idx in rest {
            match node {
                Node::Container(c) => node = c.child(idx)?,
                Node::Window(_) => return None,
            }
        }
        Some(node)
    }
    pub fn container_at(&self, path: &[usize]) -> Option<&Self> {
        if path.is_empty() {
            return Some(self);
        }
        match self.node_at(path)? {
            Node::Container(c) => Some(c),
            Node::Window(_) => None,
        }
    }
    pub(crate) fn container_at_mut(&mut self, path: &[usize]) -> Option<&mut Self> {
        let mut c = self;
        for &idx in path {
            match &mut c.entries.get_mut(idx)?.0 {
                Node::Container(inner) => c = inner,
                Node::Window(_) => return None,
            }
        }
        Some(c)
    }
    pub(crate) fn rotate_with(
        &mut self,
        path: &mut Vec<usize>,
        layout: &crate::geometry::Layout,
        fallback: Rect,
        rotation: Rotation,
    ) {
        let rect = layout.container_rect(path).unwrap_or(fallback);
        let axis = self.axis(rect);
        for (i, (node, _)) in self.entries.iter_mut().enumerate() {
            if let Node::Container(child) = node {
                path.push(i);
                child.rotate_with(path, layout, fallback, rotation);
                path.pop();
            }
        }
        let reverse = match rotation {
            Rotation::Clockwise => axis == Orientation::Vertical,
            Rotation::CounterClockwise => axis == Orientation::Horizontal,
        };
        if self.orientation == ContainerOrientation::Auto {
            self.choice = OrientationChoice::Chosen;
        }
        self.orientation = axis.opposite().into();
        if reverse && !self.entries.is_empty() {
            let active = self.active_index();
            self.entries.reverse();
            self.set_raw_active(self.entries.len().saturating_sub(1 + active));
        }
    }
    pub(crate) fn normalize(&mut self) {
        let active_index = self.active_index();
        let (mut entries, mut new_active) = (Vec::new(), 0);
        for (i, (node, ratio)) in std::mem::take(&mut self.entries).into_iter().enumerate() {
            if i == active_index {
                new_active = entries.len();
            }
            let node = match node {
                Node::Container(mut c) => {
                    c.normalize();
                    if c.entries.len() == 1 {
                        c.entries.remove(0).0
                    } else {
                        Node::Container(c)
                    }
                }
                w => w,
            };
            match node {
                Node::Container(c) if c.entries.is_empty() => {}
                Node::Container(c)
                    if c.orientation == self.orientation
                        && self.orientation != ContainerOrientation::Auto
                        && c.mode == self.mode =>
                {
                    if i == active_index {
                        new_active += c.active_index();
                    }
                    if c.choice == OrientationChoice::Chosen {
                        self.choice = OrientationChoice::Chosen;
                    }
                    entries.extend(c.entries.into_iter().map(|(n, r)| (n, r * ratio)));
                }
                node => entries.push((node, ratio)),
            }
        }
        let total = num::sum(entries.iter().map(|e| e.1));
        entries.iter_mut().for_each(|e| e.1 /= total);
        self.entries = entries;
        self.set_raw_active(new_active);
    }
}
