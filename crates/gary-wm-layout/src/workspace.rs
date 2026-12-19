use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, OnceLock};

use gary_wm_types::{ContainerOrientation, LayoutMode, Orientation, Rect, Size, WindowId};

use crate::geometry::{Gaps, Layout};
use crate::tree::{Container, Node, Path};

pub const MAX_POINTS: f64 = 1e12;
pub const MIN_SHARE: f64 = 0.1;
pub const MINIMUM_RATIO: f64 = 0.1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Setting {
    Bounds,
    Gaps,
    AccordionPadding,
    FullscreenWidth,
    LoneWindowWidth,
    MinimumSize(WindowId),
}
impl fmt::Display for Setting {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bounds => f.write_str("bounds"),
            Self::Gaps => f.write_str("gaps"),
            Self::AccordionPadding => f.write_str("accordion padding"),
            Self::FullscreenWidth => f.write_str("fullscreen width"),
            Self::LoneWindowWidth => f.write_str("lone window width"),
            Self::MinimumSize(id) => write!(f, "minimum size of window {id}"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SettingError {
    NotFinite(Setting),
    TooLarge { setting: Setting, value: f64 },
    OutOfRange { setting: Setting, value: f64 },
}
impl fmt::Display for SettingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFinite(s) => write!(f, "{s} must be finite"),
            Self::TooLarge {
                setting: s,
                value: v,
            } => write!(f, "{s} {v} is larger than {MAX_POINTS} points"),
            Self::OutOfRange {
                setting: s,
                value: v,
            } => write!(f, "{s} {v} is out of range"),
        }
    }
}
impl std::error::Error for SettingError {}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Settings {
    pub(crate) bounds: Rect,
    pub(crate) gaps: Gaps,
    pub(crate) accordion_padding: f64,
    pub(crate) auto_orient_accordions: bool,
    pub(crate) fullscreen_width: f64,
    pub(crate) lone_window_width: Option<f64>,
    pub(crate) minimum_sizes: BTreeMap<WindowId, Size>,
}
impl Settings {
    fn check(&self) -> Result<(), SettingError> {
        check_all(&rect_vals(self.bounds), Setting::Bounds)?;
        check_all(&self.gaps.values(), Setting::Gaps)?;
        check_points(self.accordion_padding, Setting::AccordionPadding)?;
        check_share(self.fullscreen_width, Setting::FullscreenWidth)?;
        self.lone_window_width
            .map_or(Ok(()), |w| check_share(w, Setting::LoneWindowWidth))?;
        check_minimums(&self.minimum_sizes)
    }
}

fn rect_vals(r: Rect) -> [f64; 4] {
    [r.origin.x, r.origin.y, r.size.width, r.size.height]
}
fn check_points(value: f64, setting: Setting) -> Result<(), SettingError> {
    if !value.is_finite() {
        Err(SettingError::NotFinite(setting))
    } else if value.abs() > MAX_POINTS {
        Err(SettingError::TooLarge { setting, value })
    } else {
        Ok(())
    }
}
fn check_all(vals: &[f64], s: Setting) -> Result<(), SettingError> {
    vals.iter().try_for_each(|&v| check_points(v, s))
}
fn check_minimums(sizes: &BTreeMap<WindowId, Size>) -> Result<(), SettingError> {
    sizes
        .iter()
        .try_for_each(|(&id, &s)| check_all(&[s.width, s.height], Setting::MinimumSize(id)))
}
fn check_share(value: f64, setting: Setting) -> Result<(), SettingError> {
    (MIN_SHARE..=1.0)
        .contains(&value)
        .then_some(())
        .ok_or(SettingError::OutOfRange { setting, value })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Focus {
    Nothing,
    Window(WindowId),
    Fullscreen(WindowId),
}
impl Focus {
    pub fn window(self) -> Option<WindowId> {
        match self {
            Self::Nothing => None,
            Self::Window(id) | Self::Fullscreen(id) => Some(id),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Lost;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WorkspaceSpec {
    pub bounds: Rect,
    pub gaps: Gaps,
    pub accordion_padding: f64,
    pub auto_orient_accordions: bool,
    pub default_layout: LayoutMode,
}
macro_rules! spec_with { ($($f:ident: $ty:ty),+ $(,)?) => {$( pub fn $f(self, $f: $ty) -> Self { Self { $f, ..self } } )+}; }
impl WorkspaceSpec {
    pub fn new(bounds: Rect) -> Self {
        Self {
            bounds,
            gaps: Gaps::ZERO,
            accordion_padding: 30.0,
            auto_orient_accordions: false,
            default_layout: LayoutMode::Tiles,
        }
    }
    spec_with!(bounds: Rect, gaps: Gaps, accordion_padding: f64, auto_orient_accordions: bool, default_layout: LayoutMode);
}

#[derive(Clone)]
pub(crate) struct CachedLayouts {
    pub(crate) effective: Arc<Layout>,
    pub(crate) tiled_roomy_ok: bool,
}

#[derive(Default)]
pub(crate) struct LayoutCache(OnceLock<CachedLayouts>);

impl LayoutCache {
    pub(crate) fn clear(&mut self) {
        self.0 = OnceLock::new();
    }
    fn get_or_init(&self, f: impl FnOnce() -> CachedLayouts) -> &CachedLayouts {
        self.0.get_or_init(f)
    }
}
impl Clone for LayoutCache {
    fn clone(&self) -> Self {
        let next = OnceLock::new();
        if let Some(val) = self.0.get() {
            let _ok = next.set(val.clone()).is_ok();
        }
        Self(next)
    }
}
impl PartialEq for LayoutCache {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}
impl fmt::Debug for LayoutCache {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("LayoutCache")
    }
}

fn same_f64(a: f64, b: f64) -> bool {
    a.to_bits() == b.to_bits()
}
fn same_opt_f64(a: Option<f64>, b: Option<f64>) -> bool {
    match (a, b) {
        (Some(x), Some(y)) => same_f64(x, y),
        (None, None) => true,
        _ => false,
    }
}
fn same_rect(a: Rect, b: Rect) -> bool {
    same_f64(a.origin.x, b.origin.x)
        && same_f64(a.origin.y, b.origin.y)
        && same_f64(a.size.width, b.size.width)
        && same_f64(a.size.height, b.size.height)
}
fn same_gaps(a: Gaps, b: Gaps) -> bool {
    a.values()
        .iter()
        .zip(b.values())
        .all(|(&x, y)| same_f64(x, y))
}
fn same_minimums(a: &BTreeMap<WindowId, Size>, b: &BTreeMap<WindowId, Size>) -> bool {
    a.len() == b.len()
        && a.iter().zip(b.iter()).all(|((ka, sa), (kb, sb))| {
            ka == kb && same_f64(sa.width, sb.width) && same_f64(sa.height, sb.height)
        })
}

#[derive(Clone, Debug, PartialEq)]
pub struct Workspace {
    pub(crate) settings: Settings,
    pub(crate) default_layout: LayoutMode,
    pub(crate) root: Container,
    pub(crate) focus: Focus,
    pub(crate) cache: LayoutCache,
}
macro_rules! ws_getters { ($($n:ident($s:ident) -> $t:ty { $b:expr }),+ $(,)?) => {$( pub fn $n(&self) -> $t { let $s = self; $b } )+}; }
impl Workspace {
    pub fn new(spec: WorkspaceSpec) -> Result<Self, SettingError> {
        let settings = Settings {
            bounds: spec.bounds,
            gaps: spec.gaps,
            accordion_padding: spec.accordion_padding,
            auto_orient_accordions: spec.auto_orient_accordions,
            fullscreen_width: 1.0,
            lone_window_width: None,
            minimum_sizes: BTreeMap::new(),
        };
        settings.check()?;
        let mode = spec.default_layout;
        let root = Container::with_children(
            root_orientation(mode, spec.auto_orient_accordions),
            mode,
            Vec::new(),
        );
        let ws = Self {
            settings,
            default_layout: mode,
            root,
            focus: Focus::Nothing,
            cache: LayoutCache::default(),
        };
        debug_assert_eq!(ws.check_invariants(), Ok(()));
        Ok(ws)
    }
    pub(crate) fn transact<T>(
        &mut self,
        change: impl FnOnce(&mut Self) -> Option<T>,
    ) -> Result<T, Lost> {
        let mut next = self.clone();
        next.cache.clear();
        let out = change(&mut next)
            .inspect(|_| {
                next.cache.clear();
                *self = next;
            })
            .ok_or(Lost);
        debug_assert_eq!(self.check_invariants(), Ok(()));
        out
    }
    ws_getters! {
        default_layout(s) -> LayoutMode { s.default_layout },
        root(s) -> &Container { &s.root },
        focus_state(s) -> Focus { s.focus },
        focused(s) -> Option<WindowId> { s.focus.window() },
        fullscreen(s) -> Option<WindowId> { match s.focus { Focus::Fullscreen(id) => Some(id), _ => None } },
        windows(s) -> Vec<WindowId> { s.root.windows() },
        is_empty(s) -> bool { !s.root.has_any_window() },
        bounds(s) -> Rect { s.settings.bounds },
        gaps(s) -> Gaps { s.settings.gaps },
        accordion_padding(s) -> f64 { s.settings.accordion_padding },
        auto_orient_accordions(s) -> bool { s.settings.auto_orient_accordions },
        fullscreen_width(s) -> f64 { s.settings.fullscreen_width },
        lone_window_width(s) -> Option<f64> { s.settings.lone_window_width },
        minimum_sizes(s) -> &BTreeMap<WindowId, Size> { &s.settings.minimum_sizes },
    }
    pub fn for_each_window(&self, mut f: impl FnMut(WindowId)) {
        self.root.for_each_window(&mut f);
    }
    pub fn try_for_each_window<E>(
        &self,
        mut f: impl FnMut(WindowId) -> Result<(), E>,
    ) -> Result<(), E> {
        self.root.try_for_each_window(&mut f)
    }
    pub fn set_bounds(&mut self, b: Rect) -> Result<(), SettingError> {
        let unchanged = same_rect(self.settings.bounds, b);
        self.set_ok(check_all(&rect_vals(b), Setting::Bounds), unchanged, |s| {
            s.bounds = b
        })
    }
    pub fn set_gaps(&mut self, g: Gaps) -> Result<(), SettingError> {
        let unchanged = same_gaps(self.settings.gaps, g);
        self.set_ok(check_all(&g.values(), Setting::Gaps), unchanged, |s| {
            s.gaps = g
        })
    }
    pub fn set_accordion_padding(&mut self, p: f64) -> Result<(), SettingError> {
        let unchanged = same_f64(self.settings.accordion_padding, p);
        self.set_ok(check_points(p, Setting::AccordionPadding), unchanged, |s| {
            s.accordion_padding = p
        })
    }
    pub fn set_fullscreen_width(&mut self, w: f64) -> Result<(), SettingError> {
        let unchanged = same_f64(self.settings.fullscreen_width, w);
        self.set_ok(check_share(w, Setting::FullscreenWidth), unchanged, |s| {
            s.fullscreen_width = w
        })
    }
    pub fn set_lone_window_width(&mut self, w: Option<f64>) -> Result<(), SettingError> {
        let unchanged = same_opt_f64(self.settings.lone_window_width, w);
        self.set_ok(
            w.map_or(Ok(()), |v| check_share(v, Setting::LoneWindowWidth)),
            unchanged,
            |s| s.lone_window_width = w,
        )
    }
    pub fn set_minimum_sizes(&mut self, m: BTreeMap<WindowId, Size>) -> Result<(), SettingError> {
        let unchanged = same_minimums(&self.settings.minimum_sizes, &m);
        self.set_ok(check_minimums(&m), unchanged, |s| s.minimum_sizes = m)
    }
    pub fn set_auto_orient_accordions(&mut self, a: bool) {
        let unchanged = self.settings.auto_orient_accordions == a;
        let _ok = self.set_ok(Ok(()), unchanged, |s| s.auto_orient_accordions = a);
    }
    pub fn contains(&self, id: WindowId) -> bool {
        self.root.path_of(id).is_some()
    }
    pub fn container_of(&self, id: WindowId) -> Option<&Container> {
        self.root.container_at(parent(&self.root.path_of(id)?))
    }
    pub fn container_axis_of(&self, id: WindowId) -> Option<Orientation> {
        self.axis_of_container(parent(&self.root.path_of(id)?))
    }
    pub fn layout_container_of(&self, id: WindowId) -> Option<(Container, Orientation)> {
        let path = self.root.path_of(id)?;
        let cp = parent(&path);
        Some((
            self.root.container_at(cp)?.clone(),
            self.axis_of_container(cp)?,
        ))
    }
    pub(crate) fn axis_of_container(&self, path: &[usize]) -> Option<Orientation> {
        self.axis_of_container_in(path, &self.tiled_layout())
    }
    pub(crate) fn axis_of_container_in(
        &self,
        path: &[usize],
        layout: &Layout,
    ) -> Option<Orientation> {
        Some(
            self.root
                .container_at(path)?
                .axis(self.rect_at(path, layout)),
        )
    }
    pub fn rect_at(&self, path: &[usize], layout: &Layout) -> Rect {
        layout
            .container_rect(path)
            .unwrap_or_else(|| self.inset_bounds())
    }
    pub(crate) fn inset_bounds(&self) -> Rect {
        self.settings.gaps.inset(self.settings.bounds)
    }
    fn set_ok(
        &mut self,
        check: Result<(), SettingError>,
        unchanged: bool,
        f: impl FnOnce(&mut Settings),
    ) -> Result<(), SettingError> {
        check?;
        if unchanged {
            return Ok(());
        }
        f(&mut self.settings);
        self.cache.clear();
        debug_assert_eq!(self.check_invariants(), Ok(()));
        Ok(())
    }
    pub(crate) fn settings_check(&self) -> Result<(), SettingError> {
        self.settings.check()
    }
    pub(crate) fn end_fullscreen(&mut self) {
        if let Focus::Fullscreen(id) = self.focus {
            self.focus = Focus::Window(id);
        }
    }
    pub(crate) fn resolving_auto(
        &self,
        container: &Container,
        path: &[usize],
        layout: &Layout,
    ) -> Container {
        let mut resolved = container.clone();
        resolved.orientation = container.axis(self.rect_at(path, layout)).into();
        for (index, child) in container.children().enumerate() {
            if let Node::Container(inner) = child {
                let next = child_path(path, index);
                let _ = resolved.replace(
                    index,
                    Node::Container(self.resolving_auto(inner, &next, layout)),
                );
            }
        }
        resolved
    }
    /// Computes the tiled layout including per-container rectangles (`container_rects`).
    pub fn tiled_layout(&self) -> Layout {
        let (mut r, s) = (Layout::default(), &self.settings);
        self.root.lay_out(
            self.inset_bounds(),
            s.gaps,
            s.accordion_padding,
            &s.minimum_sizes,
            &mut r,
        );
        r
    }
    pub(crate) fn cached_layouts(&self) -> &CachedLayouts {
        self.cache.get_or_init(|| {
            let (mut r, s, whole) = (Layout::default(), &self.settings, self.inset_bounds());
            let tiled_roomy_ok = self.root.lay_out_frames(
                whole,
                s.gaps,
                s.accordion_padding,
                &s.minimum_sizes,
                &mut r,
            );
            if let Some(fs) = self.fullscreen() {
                r.frames
                    .insert(fs, narrowed(whole, self.settings.fullscreen_width));
                r.order.retain(|id| *id != fs);
                r.order.insert(0, fs);
            } else if r.frames.len() == 1
                && let Some((&id, &frame)) = r.frames.first_key_value()
                && frame.is_close(whole, 1.0)
            {
                let share = self
                    .settings
                    .lone_window_width
                    .unwrap_or(self.settings.fullscreen_width);
                r.frames.insert(id, narrowed(frame, share));
            }
            CachedLayouts {
                effective: Arc::new(r),
                tiled_roomy_ok,
            }
        })
    }
    /// Returns the cached effective layout (`frames` and `order`; `container_rects` is
    /// populated only by [`Self::tiled_layout`]).
    pub fn layout_arc(&self) -> Arc<Layout> {
        Arc::clone(&self.cached_layouts().effective)
    }
    /// Returns the cached effective layout, omitting `exclude` if present.
    ///
    /// Shares the cached [`Arc`] without cloning when `exclude` is `None` or absent
    /// from the layout (`container_rects` is already empty on the cached layout).
    pub fn layout_arc_excluding(&self, exclude: Option<WindowId>) -> Arc<Layout> {
        let layout = &self.cached_layouts().effective;
        match exclude {
            Some(id) if layout.frames.contains_key(&id) => Arc::new(layout.excluding(Some(id))),
            _ => Arc::clone(layout),
        }
    }
    /// Borrows the cached effective layout (`frames` and `order`; `container_rects` is
    /// populated only by [`Self::tiled_layout`]).
    pub fn layout_ref(&self) -> &Layout {
        &self.cached_layouts().effective
    }
    /// Clones the cached effective layout (`frames` and `order`; `container_rects` is
    /// populated only by [`Self::tiled_layout`]).
    pub fn layout(&self) -> Layout {
        (*self.cached_layouts().effective).clone()
    }
}

fn narrowed(f: Rect, share: f64) -> Rect {
    let narrows = share < 1.0;
    if !narrows {
        return f;
    }
    let w = (f.width() * share).round();
    Rect::new(
        f.min_x() + ((f.width() - w) / 2.0).round(),
        f.min_y(),
        w,
        f.height(),
    )
}
pub(crate) fn root_orientation(mode: LayoutMode, auto: bool) -> ContainerOrientation {
    if mode == LayoutMode::Accordion && auto {
        ContainerOrientation::Auto
    } else {
        ContainerOrientation::Horizontal
    }
}
pub(crate) fn parent(path: &[usize]) -> &[usize] {
    path.split_last().map_or(&[], |(_, rest)| rest)
}
pub(crate) fn child_path(path: &[usize], index: usize) -> Path {
    let mut out = path.to_vec();
    out.push(index);
    out
}
