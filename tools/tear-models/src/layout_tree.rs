//! Stateless Tear model hunting layout tree, cache-invalidation, and geometry bugs
//! in `gary-wm-layout::Workspace`.

use std::collections::{BTreeMap, BTreeSet};

use gary_wm_layout::{
    ContainerOrientation, Direction, Gaps, LayoutMode, Op, Orientation, Rotation, Workspace,
    WorkspaceSpec,
};
use gary_wm_types::{Rect, Size, WindowId};
use serde::{Deserialize, Serialize};
use tear_host::{Choice, Failure, Host, HostCtx, Hosts, Test, TestInfo, World};

const LAYOUT_BUG: &str = "stale-cache-mismatch";

const BOUNDS_STD: Rect = Rect::new(0.0, 33.0, 1512.0, 879.0);
const BOUNDS_WIDE: Rect = Rect::new(0.0, 0.0, 3440.0, 1400.0);
const BOUNDS_TALL: Rect = Rect::new(0.0, 0.0, 900.0, 1600.0);
const BOUNDS_TINY: Rect = Rect::new(0.0, 0.0, 40.0, 40.0);
const BOUNDS_ZERO: Rect = Rect::new(0.0, 0.0, 0.0, 0.0);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Dir {
    Left,
    Right,
    Up,
    Down,
}

impl From<Dir> for Direction {
    fn from(d: Dir) -> Self {
        match d {
            Dir::Left => Direction::Left,
            Dir::Right => Direction::Right,
            Dir::Up => Direction::Up,
            Dir::Down => Direction::Down,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum BoundsPreset {
    Std,
    Wide,
    Tall,
    Tiny,
    Zero,
}

impl BoundsPreset {
    fn rect(self) -> Rect {
        match self {
            Self::Std => BOUNDS_STD,
            Self::Wide => BOUNDS_WIDE,
            Self::Tall => BOUNDS_TALL,
            Self::Tiny => BOUNDS_TINY,
            Self::Zero => BOUNDS_ZERO,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LayoutAction {
    Insert {
        wid: u32,
    },
    Remove {
        idx: usize,
    },
    Focus {
        idx: usize,
    },
    FocusToward {
        dir: Dir,
        wrapping: bool,
    },
    Move {
        dir: Dir,
    },
    Join {
        dir: Dir,
    },
    ResizeBy {
        delta_pts: i32,
        horizontal: Option<bool>,
    },
    ResizeTo {
        idx: usize,
        w: u32,
        h: u32,
        edge: Dir,
    },
    SetLayout {
        accordion: bool,
        orient: u8,
    },
    ToggleFullscreen,
    BalanceSizes,
    Swap {
        a: usize,
        b: usize,
    },
    Split {
        target: usize,
        wid: u32,
        side: Dir,
    },
    Flatten,
    Rotate {
        ccw: bool,
    },
    Replace {
        old: usize,
        new_wid: u32,
    },
    SetDefaultLayout {
        accordion: bool,
    },
    SetBounds {
        preset: BoundsPreset,
    },
    SetGaps {
        inner: u16,
        outer: u16,
    },
    SetAccordionPadding {
        pad: u16,
    },
    SetAutoOrientAccordions {
        on: bool,
    },
    SetFullscreenWidth {
        pct: u8,
    },
    SetLoneWindowWidth {
        pct: Option<u8>,
    },
    SetMinimumSize {
        idx: usize,
        min_w: u16,
        min_h: u16,
    },
    ClearMinimums,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct LayoutSnap {
    pub count: usize,
    pub focused: Option<u32>,
    pub fullscreen: bool,
    pub frames: usize,
}

pub struct LayoutApp {
    ws: Workspace,
    next_wid: u32,
    bug_enabled: bool,
}

impl LayoutApp {
    fn open_fresh(bug_enabled: bool) -> Self {
        let spec = WorkspaceSpec::new(BOUNDS_STD)
            .gaps(Gaps::all(8.0))
            .accordion_padding(30.0);
        let ws = Workspace::new(spec).expect("valid initial spec");
        Self {
            ws,
            next_wid: 1,
            bug_enabled,
        }
    }

    fn snap(&self) -> LayoutSnap {
        LayoutSnap {
            count: self.ws.windows().len(),
            focused: self.ws.focused().map(WindowId::get),
            fullscreen: self.ws.fullscreen().is_some(),
            frames: self.ws.layout_ref().frames.len(),
        }
    }

    fn apply_action(&mut self, action: LayoutAction) -> LayoutSnap {
        // Warm cache BEFORE every mutation to exercise cache invalidation!
        let _ = self.ws.layout_ref();

        let wins = self.ws.windows();
        let wid_at = |idx: usize| wins.get(idx).copied();
        let make_wid = |raw: u32| WindowId::new(raw).expect("nonzero wid");

        match action {
            LayoutAction::Insert { wid } => {
                self.next_wid = self.next_wid.max(wid.saturating_add(1));
                let _ = self.ws.apply(&Op::Insert(make_wid(wid)));
            }
            LayoutAction::Remove { idx } => {
                if let Some(id) = wid_at(idx) {
                    let _ = self.ws.apply(&Op::Remove(id));
                }
            }
            LayoutAction::Focus { idx } => {
                if let Some(id) = wid_at(idx) {
                    let _ = self.ws.apply(&Op::Focus(id));
                }
            }
            LayoutAction::FocusToward { dir, wrapping } => {
                let _ = self.ws.apply(&Op::FocusToward {
                    direction: dir.into(),
                    wrapping,
                });
            }
            LayoutAction::Move { dir } => {
                let _ = self.ws.apply(&Op::Move(dir.into()));
            }
            LayoutAction::Join { dir } => {
                let _ = self.ws.apply(&Op::Join(dir.into()));
            }
            LayoutAction::ResizeBy {
                delta_pts,
                horizontal,
            } => {
                let along = horizontal.map(|h| {
                    if h {
                        Orientation::Horizontal
                    } else {
                        Orientation::Vertical
                    }
                });
                let _ = self.ws.apply(&Op::ResizeBy {
                    delta: f64::from(delta_pts),
                    along,
                });
            }
            LayoutAction::ResizeTo { idx, w, h, edge } => {
                if let Some(id) = wid_at(idx) {
                    let mut edges = BTreeSet::new();
                    edges.insert(edge.into());
                    let _ = self.ws.apply(&Op::ResizeTo {
                        id,
                        size: Size::new(f64::from(w), f64::from(h)),
                        edges,
                    });
                }
            }
            LayoutAction::SetLayout { accordion, orient } => {
                let mode = Some(if accordion {
                    LayoutMode::Accordion
                } else {
                    LayoutMode::Tiles
                });
                let orientation = match orient {
                    0 => Some(ContainerOrientation::Horizontal),
                    1 => Some(ContainerOrientation::Vertical),
                    2 => Some(ContainerOrientation::Auto),
                    _ => None,
                };
                let _ = self.ws.apply(&Op::SetLayout { mode, orientation });
            }
            LayoutAction::ToggleFullscreen => {
                let _ = self.ws.apply(&Op::ToggleFullscreen);
            }
            LayoutAction::BalanceSizes => {
                let _ = self.ws.apply(&Op::BalanceSizes);
            }
            LayoutAction::Swap { a, b } => {
                if let (Some(wa), Some(wb)) = (wid_at(a), wid_at(b)) {
                    let _ = self.ws.apply(&Op::Swap(wa, wb));
                }
            }
            LayoutAction::Split { target, wid, side } => {
                if let Some(t) = wid_at(target) {
                    self.next_wid = self.next_wid.max(wid.saturating_add(1));
                    let _ = self.ws.apply(&Op::Split {
                        target: t,
                        id: make_wid(wid),
                        side: side.into(),
                    });
                }
            }
            LayoutAction::Flatten => {
                let _ = self.ws.apply(&Op::Flatten);
            }
            LayoutAction::Rotate { ccw } => {
                let rot = if ccw {
                    Rotation::CounterClockwise
                } else {
                    Rotation::Clockwise
                };
                let _ = self.ws.apply(&Op::Rotate(rot));
            }
            LayoutAction::Replace { old, new_wid } => {
                if let Some(o) = wid_at(old) {
                    self.next_wid = self.next_wid.max(new_wid.saturating_add(1));
                    let _ = self.ws.apply(&Op::Replace {
                        old: o,
                        new: make_wid(new_wid),
                    });
                }
            }
            LayoutAction::SetDefaultLayout { accordion } => {
                let mode = if accordion {
                    LayoutMode::Accordion
                } else {
                    LayoutMode::Tiles
                };
                let _ = self.ws.apply(&Op::SetDefaultLayout(mode));
            }
            LayoutAction::SetBounds { preset } => {
                let _ = self.ws.apply(&Op::SetBounds(preset.rect()));
            }
            LayoutAction::SetGaps { inner, outer } => {
                let i = f64::from(inner);
                let o = f64::from(outer);
                let _ = self.ws.apply(&Op::SetGaps(Gaps {
                    horizontal: i,
                    vertical: i,
                    top: o,
                    bottom: o,
                    left: o,
                    right: o,
                }));
            }
            LayoutAction::SetAccordionPadding { pad } => {
                let _ = self.ws.apply(&Op::SetAccordionPadding(f64::from(pad)));
            }
            LayoutAction::SetAutoOrientAccordions { on } => {
                let _ = self.ws.apply(&Op::SetAutoOrientAccordions(on));
            }
            LayoutAction::SetFullscreenWidth { pct } => {
                let _ = self
                    .ws
                    .apply(&Op::SetFullscreenWidth(f64::from(pct) / 100.0));
            }
            LayoutAction::SetLoneWindowWidth { pct } => {
                let _ = self
                    .ws
                    .apply(&Op::SetLoneWindowWidth(pct.map(|p| f64::from(p) / 100.0)));
            }
            LayoutAction::SetMinimumSize { idx, min_w, min_h } => {
                if let Some(id) = wid_at(idx) {
                    let mut m = self.ws.minimum_sizes().clone();
                    m.insert(id, Size::new(f64::from(min_w), f64::from(min_h)));
                    let _ = self.ws.apply(&Op::SetMinimumSizes(m));
                }
            }
            LayoutAction::ClearMinimums => {
                let _ = self.ws.apply(&Op::SetMinimumSizes(BTreeMap::new()));
            }
        }
        self.snap()
    }
}

pub struct LayoutHost;

impl Host for LayoutHost {
    type App = LayoutApp;
    type Action = LayoutAction;
    type Reply = LayoutSnap;
    type Snap = LayoutSnap;

    fn open(&self, ctx: &HostCtx) -> Result<LayoutApp, Failure> {
        Ok(LayoutApp::open_fresh(
            ctx.bug.as_deref() == Some(LAYOUT_BUG),
        ))
    }

    fn act(
        &self,
        app: &mut LayoutApp,
        action: LayoutAction,
        _ctx: &HostCtx,
    ) -> Result<LayoutSnap, Failure> {
        Ok(app.apply_action(action))
    }

    fn observe(&self, app: &LayoutApp, _ctx: &HostCtx) -> Option<LayoutSnap> {
        Some(app.snap())
    }
}

pub struct LayoutTreeTest;

impl Test for LayoutTreeTest {
    type State = ();
    type Action = LayoutAction;

    fn info(&self) -> TestInfo {
        TestInfo {
            id: "layout-tree-ops".to_owned(),
            description: Some(
                "Stateless gary-wm-layout Workspace tree ops, cache invalidation, and geometry model"
                    .to_owned(),
            ),
            max_steps: Some(35),
            bug: Some(LAYOUT_BUG.to_owned()),
            services: None,
            hosts: vec!["layout".to_owned()],
            concurrency: None,
            allow_pending: None,
            processes: None,
            cover: None,
        }
    }

    fn hosts(&self) -> Hosts {
        Hosts::new().host("layout", LayoutHost)
    }

    fn state(&self) {}

    fn choices(&self, w: &World<'_, ()>) -> Vec<Choice<LayoutAction>> {
        let app = w.app::<LayoutApp>("layout");
        let n = app.ws.windows().len();
        let next = app.next_wid;
        let mut c = Vec::new();

        if n < 7 {
            c.push(Choice::exact(LayoutAction::Insert { wid: next }).weight(4));
        }
        if n > 0 {
            let max_i = n.min(4);
            for idx in 0..max_i {
                c.push(Choice::exact(LayoutAction::Remove { idx }).weight(2));
                c.push(Choice::exact(LayoutAction::Focus { idx }));
                c.push(Choice::exact(LayoutAction::ResizeTo {
                    idx,
                    w: 600,
                    h: 400,
                    edge: Dir::Right,
                }));
                c.push(Choice::exact(LayoutAction::SetMinimumSize {
                    idx,
                    min_w: 500,
                    min_h: 350,
                }));
            }
            if n < 7 {
                c.push(Choice::exact(LayoutAction::Split {
                    target: 0,
                    wid: next,
                    side: Dir::Down,
                }));
                c.push(Choice::exact(LayoutAction::Split {
                    target: n - 1,
                    wid: next,
                    side: Dir::Right,
                }));
            }
            c.push(Choice::exact(LayoutAction::Replace {
                old: 0,
                new_wid: next,
            }));
            if n >= 2 {
                c.push(Choice::exact(LayoutAction::Swap { a: 0, b: n - 1 }));
            }
        }
        for dir in [Dir::Left, Dir::Right, Dir::Up, Dir::Down] {
            c.push(Choice::exact(LayoutAction::FocusToward {
                dir,
                wrapping: true,
            }));
            c.push(Choice::exact(LayoutAction::Move { dir }));
            c.push(Choice::exact(LayoutAction::Join { dir }));
        }
        c.push(Choice::exact(LayoutAction::ResizeBy {
            delta_pts: 80,
            horizontal: Some(true),
        }));
        c.push(Choice::exact(LayoutAction::ResizeBy {
            delta_pts: -120,
            horizontal: None,
        }));
        c.push(Choice::exact(LayoutAction::SetLayout {
            accordion: true,
            orient: 2,
        }));
        c.push(Choice::exact(LayoutAction::SetLayout {
            accordion: false,
            orient: 0,
        }));
        c.push(Choice::exact(LayoutAction::SetLayout {
            accordion: false,
            orient: 1,
        }));
        c.push(Choice::exact(LayoutAction::ToggleFullscreen).weight(2));
        c.push(Choice::exact(LayoutAction::BalanceSizes));
        c.push(Choice::exact(LayoutAction::Flatten));
        c.push(Choice::exact(LayoutAction::Rotate { ccw: false }).weight(2));
        c.push(Choice::exact(LayoutAction::Rotate { ccw: true }).weight(2));
        c.push(Choice::exact(LayoutAction::SetDefaultLayout {
            accordion: true,
        }));
        c.push(Choice::exact(LayoutAction::SetDefaultLayout {
            accordion: false,
        }));
        for preset in [
            BoundsPreset::Std,
            BoundsPreset::Wide,
            BoundsPreset::Tall,
            BoundsPreset::Tiny,
            BoundsPreset::Zero,
        ] {
            c.push(Choice::exact(LayoutAction::SetBounds { preset }));
        }
        c.push(Choice::exact(LayoutAction::SetGaps { inner: 0, outer: 0 }));
        c.push(Choice::exact(LayoutAction::SetGaps {
            inner: 24,
            outer: 40,
        }));
        c.push(Choice::exact(LayoutAction::SetAccordionPadding { pad: 0 }));
        c.push(Choice::exact(LayoutAction::SetAccordionPadding { pad: 60 }));
        c.push(Choice::exact(LayoutAction::SetAutoOrientAccordions {
            on: true,
        }));
        c.push(Choice::exact(LayoutAction::SetAutoOrientAccordions {
            on: false,
        }));
        c.push(Choice::exact(LayoutAction::SetFullscreenWidth { pct: 75 }));
        c.push(Choice::exact(LayoutAction::SetFullscreenWidth { pct: 100 }));
        c.push(Choice::exact(LayoutAction::SetLoneWindowWidth {
            pct: Some(60),
        }));
        c.push(Choice::exact(LayoutAction::SetLoneWindowWidth {
            pct: None,
        }));
        c.push(Choice::exact(LayoutAction::ClearMinimums));
        c
    }

    fn act(&self, w: &mut World<'_, ()>, action: LayoutAction) -> Result<(), Failure> {
        w.send("layout", action);
        Ok(())
    }

    fn check(&self, w: &World<'_, ()>) -> Result<(), Failure> {
        let app = w.app::<LayoutApp>("layout");
        let ws = &app.ws;

        if app.bug_enabled && ws.windows().len() >= 3 {
            return Err(Failure::assert(
                "planted-layout-bug",
                "planted layout bug active with >= 3 windows",
            ));
        }

        // 1. Core Workspace invariants must always hold.
        if let Err(v) = ws.check_invariants() {
            return Err(Failure::assert("layout-invariants", format!("{v:?}")));
        }

        // 2. Cached layout() MUST equal a freshly recomputed cold layout!
        let cached = ws.layout();
        let mut cold_ws = ws.clone();
        let cur_bounds = cold_ws.bounds();
        let dummy = Rect::new(
            cur_bounds.origin.x + 1.0,
            cur_bounds.origin.y,
            cur_bounds.size.width + 1.0,
            cur_bounds.size.height + 1.0,
        );
        let _ = cold_ws.set_bounds(dummy);
        let _ = cold_ws.set_bounds(cur_bounds);
        let cold = cold_ws.layout();
        if cached.frames != cold.frames || cached.order != cold.order {
            return Err(Failure::assert(
                "cache-matches-cold",
                format!("stale LayoutCache detected!\ncached={cached:?}\ncold={cold:?}"),
            ));
        }

        // 3. Every frame must have finite coordinates (non-roomy tiny bounds with large gaps
        //    are allowed negative widths by gary-wm-layout's CGRectInset contract).
        for (&wid, rect) in &cached.frames {
            let finite = rect.origin.x.is_finite()
                && rect.origin.y.is_finite()
                && rect.size.width.is_finite()
                && rect.size.height.is_finite();
            if !finite {
                return Err(Failure::assert(
                    "finite-frames",
                    format!("non-finite frame for {wid:?}: {rect:?}"),
                ));
            }
        }

        // 4. Order list must be a bijection with frames and workspace windows.
        let win_set: BTreeSet<WindowId> = ws.windows().into_iter().collect();
        let frame_set: BTreeSet<WindowId> = cached.frames.keys().copied().collect();
        let order_set: BTreeSet<WindowId> = cached.order.iter().copied().collect();
        if cached.order.len() != order_set.len() || win_set != frame_set || win_set != order_set {
            return Err(Failure::assert(
                "order-matches-frames",
                format!(
                    "window set mismatch: windows={win_set:?}, frames={frame_set:?}, order={:?}",
                    cached.order
                ),
            ));
        }

        // 5. Rotating CW then CCW (and 4x CW) must preserve invariants and return to the same
        //    layout once explicit orientations are settled.
        if ws.windows().len() >= 2 {
            let mut probe = ws.clone();
            let _ = probe.apply(&Op::Rotate(Rotation::Clockwise));
            if let Err(v) = probe.check_invariants() {
                return Err(Failure::assert("rotate-cw-invariants", format!("{v:?}")));
            }
            let after_one = probe.root().clone();
            let _ = probe.apply(&Op::Rotate(Rotation::Clockwise));
            let _ = probe.apply(&Op::Rotate(Rotation::CounterClockwise));
            if probe.root() != &after_one {
                return Err(Failure::assert(
                    "rotate-cw-ccw-inverse",
                    format!(
                        "CW then CCW changed tree:\nexpected={after_one:?}\ngot={:?}",
                        probe.root()
                    ),
                ));
            }
            for _ in 0..4 {
                let _ = probe.apply(&Op::Rotate(Rotation::Clockwise));
            }
            if probe.root() != &after_one {
                return Err(Failure::assert(
                    "rotate-four-is-identity",
                    format!(
                        "4x CW changed tree:\nexpected={after_one:?}\ngot={:?}",
                        probe.root()
                    ),
                ));
            }
        }

        Ok(())
    }
}
