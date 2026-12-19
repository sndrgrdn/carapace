use std::collections::BTreeSet;
use std::fmt;

use gary_wm_types::{LayoutMode, Rect, WindowId};

use crate::geometry::Layout;
use crate::tree::{Active, Container, Node, Path};
use crate::workspace::{SettingError, Workspace};

pub const RATIO_SUM_TOLERANCE: f64 = 1e-6;
pub const DISPLAY_SCALE: f64 = 1e6;

#[derive(Clone, Debug, PartialEq)]
pub enum InvariantViolation {
    DuplicateWindow(WindowId),
    RatioNotPositive {
        path: Path,
        index: usize,
        ratio: f64,
    },
    RatiosDoNotSumToOne {
        path: Path,
        sum: f64,
    },
    ActiveOutOfRange {
        path: Path,
        active: usize,
        len: usize,
    },
    StaleActive {
        path: Path,
    },
    SettingOutOfDomain(SettingError),
    FocusedWindowMissing(WindowId),
    NoFocus,
    ActiveOffFocusPath {
        path: Path,
        active: usize,
        toward_focus: usize,
    },
    EmptyContainer {
        path: Path,
    },
    SingleChildContainer {
        path: Path,
    },
    FramesDoNotMatchWindows,
    OrderDoesNotMatchWindows,
    FullscreenNotFrontmost(WindowId),
    FrameNotFinite(WindowId),
    FrameOutsideArea {
        id: WindowId,
        frame: Rect,
        area: Rect,
    },
    FramesOverlap {
        first: WindowId,
        second: WindowId,
    },
}
impl fmt::Display for InvariantViolation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for InvariantViolation {}

type Checked = Result<(), InvariantViolation>;
use InvariantViolation as V;

enum SeenWindows {
    Small { buf: [WindowId; 32], len: usize },
    Large(BTreeSet<WindowId>),
}

impl SeenWindows {
    const fn new() -> Self {
        Self::Small {
            buf: [WindowId::MAX; 32],
            len: 0,
        }
    }
    fn insert(&mut self, id: WindowId) -> bool {
        match self {
            Self::Small { buf, len } => {
                if let Some(used) = buf.get(..*len)
                    && used.contains(&id)
                {
                    return false;
                }
                if let Some(slot) = buf.get_mut(*len) {
                    *slot = id;
                    *len += 1;
                    return true;
                }
                let mut set: BTreeSet<WindowId> = buf.iter().copied().collect();
                let inserted = set.insert(id);
                *self = Self::Large(set);
                inserted
            }
            Self::Large(set) => set.insert(id),
        }
    }
}

impl Container {
    pub fn check_invariants(&self) -> Checked {
        check_container(self, &mut Vec::new(), &mut SeenWindows::new())
    }
}

fn check_container(c: &Container, path: &mut Path, seen: &mut SeenWindows) -> Checked {
    match c.active() {
        Active::Child(active) if active >= c.len() && !(active == 0 && c.is_empty()) => {
            return Err(V::ActiveOutOfRange {
                path: path.clone(),
                active,
                len: c.len(),
            });
        }
        Active::AfterRemovedLast if c.is_empty() => {
            return Err(V::StaleActive { path: path.clone() });
        }
        _ => {}
    }
    let mut sum = 0.0;
    for (index, ratio) in c.ratios_iter().enumerate() {
        if !(ratio.is_finite() && ratio > 0.0) {
            return Err(V::RatioNotPositive {
                path: path.clone(),
                index,
                ratio,
            });
        }
        sum += ratio;
    }
    let near_one = (sum - 1.0).abs() <= RATIO_SUM_TOLERANCE;
    if !c.is_empty() && !near_one {
        return Err(V::RatiosDoNotSumToOne {
            path: path.clone(),
            sum,
        });
    }
    for (i, child) in c.children().enumerate() {
        match child {
            Node::Window(id) if !seen.insert(*id) => return Err(V::DuplicateWindow(*id)),
            Node::Container(inner) => {
                path.push(i);
                check_container(inner, path, seen)?;
                path.pop();
            }
            Node::Window(_) => {}
        }
    }
    Ok(())
}

impl Workspace {
    pub fn check_invariants(&self) -> Checked {
        self.settings_check().map_err(V::SettingOutOfDomain)?;
        self.root().check_invariants()?;
        self.check_focus()?;
        check_shape(self.root(), &mut Vec::new())?;
        let cached = self.cached_layouts();
        self.check_layout_inner(&cached.effective, cached.tiled_roomy_ok)
    }
    fn check_focus(&self) -> Checked {
        let Some(focused) = self.focused() else {
            return if self.is_empty() {
                Ok(())
            } else {
                Err(V::NoFocus)
            };
        };
        check_focus_in(self.root(), focused, &mut Vec::new())
            .unwrap_or(Err(V::FocusedWindowMissing(focused)))
    }
    #[cfg(test)]
    pub(crate) fn check_layout(&self, layout: &Layout, tiled: &Layout) -> Checked {
        let ok = |r: &Rect| r.size.width >= 0.0 && r.size.height >= 0.0;
        let tiled_ok = tiled.container_rects().all(|(_, r)| ok(r)) && tiled.frames.values().all(ok);
        self.check_layout_inner(layout, tiled_ok)
    }
    fn check_layout_inner(&self, layout: &Layout, tiled_ok: bool) -> Checked {
        let mut tree_count = 0usize;
        self.try_for_each_window(|id| {
            tree_count += 1;
            if layout.frames.contains_key(&id) {
                Ok(())
            } else {
                Err(V::FramesDoNotMatchWindows)
            }
        })?;
        if tree_count != layout.frames.len() {
            return Err(V::FramesDoNotMatchWindows);
        }
        if layout.order.len() != layout.frames.len() {
            return Err(V::OrderDoesNotMatchWindows);
        }
        if layout.order.len() <= 32 {
            for (i, &id) in layout.order.iter().enumerate() {
                if !layout.frames.contains_key(&id)
                    || layout.order.get(..i).is_some_and(|head| head.contains(&id))
                {
                    return Err(V::OrderDoesNotMatchWindows);
                }
            }
        } else {
            let mut seen = BTreeSet::new();
            for &id in &layout.order {
                if !layout.frames.contains_key(&id) || !seen.insert(id) {
                    return Err(V::OrderDoesNotMatchWindows);
                }
            }
        }
        if let Some(id) = self.fullscreen()
            && layout.order.first() != Some(&id)
        {
            return Err(V::FullscreenNotFrontmost(id));
        }
        if let Some(&id) = layout
            .frames
            .iter()
            .find_map(|(id, &f)| (!rect_fields(f).iter().all(|v| v.is_finite())).then_some(id))
        {
            return Err(V::FrameNotFinite(id));
        }
        if self.is_roomy_inner(layout, tiled_ok) {
            let area = self.gaps().inset(self.bounds());
            for (&id, &frame) in &layout.frames {
                if frame.min_x() < area.min_x() - 1.0
                    || frame.min_y() < area.min_y() - 1.0
                    || frame.max_x() > area.max_x() + 1.0
                    || frame.max_y() > area.max_y() + 1.0
                {
                    return Err(V::FrameOutsideArea { id, frame, area });
                }
            }
            if self.fullscreen().is_none() && !has_accordion(self.root()) {
                for (i, (&first, &a)) in layout.frames.iter().enumerate() {
                    for (&second, &b) in layout.frames.iter().skip(i + 1) {
                        let s = a.intersection(b);
                        if !s.is_null() && s.width() > 1.0 && s.height() > 1.0 {
                            return Err(V::FramesOverlap { first, second });
                        }
                    }
                }
            }
        }
        Ok(())
    }
    fn is_roomy_inner(&self, layout: &Layout, tiled_ok: bool) -> bool {
        let sc = |v: f64| v.abs() <= DISPLAY_SCALE;
        let ok = |r: &Rect| r.size.width >= 0.0 && r.size.height >= 0.0;
        tiled_ok
            && rect_fields(self.bounds()).into_iter().all(sc)
            && self.gaps().values().into_iter().all(sc)
            && sc(self.accordion_padding())
            && self
                .minimum_sizes()
                .values()
                .all(|s| sc(s.width) && sc(s.height))
            && self.accordion_padding() >= 0.0
            && self.gaps().horizontal >= 0.0
            && self.gaps().vertical >= 0.0
            && layout.frames.values().all(ok)
    }
}

fn check_focus_in(c: &Container, focused: WindowId, path: &mut Path) -> Option<Checked> {
    let toward_focus = c.children().position(|ch| ch.contains_window(focused))?;
    if c.active() == Active::AfterRemovedLast {
        return Some(Err(V::StaleActive { path: path.clone() }));
    }
    let active = c.active_index();
    if active != toward_focus {
        return Some(Err(V::ActiveOffFocusPath {
            path: path.clone(),
            active,
            toward_focus,
        }));
    }
    match c.child(toward_focus)? {
        Node::Window(_) => Some(Ok(())),
        Node::Container(inner) => {
            path.push(toward_focus);
            let res = check_focus_in(inner, focused, path);
            path.pop();
            res
        }
    }
}

fn check_shape(c: &Container, path: &mut Path) -> Checked {
    if !path.is_empty() {
        if c.is_empty() {
            return Err(V::EmptyContainer { path: path.clone() });
        }
        if c.len() == 1 {
            return Err(V::SingleChildContainer { path: path.clone() });
        }
    }
    for (i, child) in c.children().enumerate() {
        if let Node::Container(inner) = child {
            path.push(i);
            check_shape(inner, path)?;
            path.pop();
        }
    }
    Ok(())
}
fn rect_fields(r: Rect) -> [f64; 4] {
    [r.origin.x, r.origin.y, r.size.width, r.size.height]
}
fn has_accordion(c: &Container) -> bool {
    c.mode() == LayoutMode::Accordion
        || c.children()
            .any(|ch| matches!(ch, Node::Container(i) if has_accordion(i)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::num;
    use crate::{
        ContainerOrientation as CO, Focus, Setting, SettingError, TreeError, WorkspaceSpec,
    };

    fn w(raw: u32) -> WindowId {
        WindowId::new(raw).unwrap()
    }
    fn r(x: f64, y: f64, w: f64, h: f64) -> Rect {
        Rect::new(x, y, w, h)
    }
    fn tiles(n: u32) -> Workspace {
        let mut ws = Workspace::new(WorkspaceSpec::new(r(0.0, 0.0, 1000.0, 600.0))).unwrap();
        (1..=n).for_each(|i| ws.insert(w(i)));
        ws.flatten();
        ws
    }
    fn bad_ws<R>(n: u32, f: impl FnOnce(&mut Workspace) -> R, err: V) {
        let mut ws = tiles(n);
        let _ = f(&mut ws);
        assert_eq!(ws.check_invariants(), Err(err));
    }
    fn bad_l<R>(ws: &Workspace, f: impl FnOnce(&mut Layout) -> R, err: V) {
        let mut l = ws.layout();
        let _ = f(&mut l);
        assert_eq!(ws.check_layout(&l, &ws.tiled_layout()), Err(err));
    }

    #[test]
    fn float_helpers_and_invariants_refusal() {
        let ok = num::max(0.1, f64::NAN) == 0.1
            && num::max(f64::NAN, 0.1).is_nan()
            && num::max(0.0, -0.0).is_sign_negative()
            && num::min(0.0, -0.0).is_sign_positive()
            && num::sum([-0.0]).is_sign_positive()
            && num::seq_max([1.0, 3.0, 2.0]) == Some(3.0)
            && num::seq_min([2.0, 1.0, 3.0]) == Some(1.0)
            && num::seq_max([f64::NAN, 3.0]).is_some_and(f64::is_nan)
            && num::seq_max([]).is_none();
        assert!(ok);
        let p = || vec![];
        bad_ws(
            2,
            |ws| ws.root.insert(Node::Window(w(1)), 2),
            V::DuplicateWindow(w(1)),
        );
        bad_ws(
            2,
            |ws| ws.root.set_ratios_unchecked(&[0.0, 1.0]),
            V::RatioNotPositive {
                path: p(),
                index: 0,
                ratio: 0.0,
            },
        );
        bad_ws(
            2,
            |ws| ws.root.set_ratios_unchecked(&[0.5, 0.6]),
            V::RatiosDoNotSumToOne {
                path: p(),
                sum: 1.1,
            },
        );
        bad_ws(
            2,
            |ws| ws.root.set_active_unchecked(Active::Child(3)),
            V::ActiveOutOfRange {
                path: p(),
                active: 3,
                len: 2,
            },
        );
        let oor = SettingError::OutOfRange {
            setting: Setting::FullscreenWidth,
            value: 5.0,
        };
        bad_ws(
            1,
            |ws| ws.settings.fullscreen_width = 5.0,
            V::SettingOutOfDomain(oor),
        );
        bad_ws(
            2,
            |ws| ws.focus = Focus::Window(w(9)),
            V::FocusedWindowMissing(w(9)),
        );
        bad_ws(2, |ws| ws.focus = Focus::Nothing, V::NoFocus);
        bad_ws(
            3,
            |ws| ws.root.set_active(0).unwrap(),
            V::ActiveOffFocusPath {
                path: p(),
                active: 0,
                toward_focus: 2,
            },
        );
        bad_ws(
            0,
            |ws| ws.root.set_active_unchecked(Active::AfterRemovedLast),
            V::StaleActive { path: p() },
        );
        bad_ws(
            3,
            |ws| ws.root.set_active_unchecked(Active::AfterRemovedLast),
            V::StaleActive { path: p() },
        );
        let ins = |ws: &mut Workspace, node: Node| {
            ws.root.insert(node, 2);
            ws.root.set_active(1).unwrap();
        };
        let empty = Node::Container(Container::empty(CO::Vertical));
        let one = Node::Container(Container::with_children(
            CO::Vertical,
            LayoutMode::Tiles,
            vec![Node::Window(w(3))],
        ));
        bad_ws(2, |ws| ins(ws, empty), V::EmptyContainer { path: vec![2] });
        bad_ws(
            2,
            |ws| ins(ws, one),
            V::SingleChildContainer { path: vec![2] },
        );
        let (ws, out, area) = (
            tiles(3),
            r(2000.0, 0.0, 100.0, 100.0),
            r(0.0, 0.0, 1000.0, 600.0),
        );
        assert_eq!(ws.check_layout(&ws.layout(), &ws.tiled_layout()), Ok(()));
        bad_l(
            &ws,
            |l| l.frames.insert(w(9), r(0.0, 0.0, 10.0, 10.0)),
            V::FramesDoNotMatchWindows,
        );
        bad_l(
            &ws,
            |l| l.order = vec![w(1), w(1), w(2)],
            V::OrderDoesNotMatchWindows,
        );
        bad_l(
            &ws,
            |l| l.frames.insert(w(1), r(f64::NAN, 0.0, 10.0, 10.0)),
            V::FrameNotFinite(w(1)),
        );
        bad_l(
            &ws,
            |l| l.frames.insert(w(1), out),
            V::FrameOutsideArea {
                id: w(1),
                frame: out,
                area,
            },
        );
        bad_l(
            &ws,
            |l| l.frames.insert(w(2), l.frames[&w(1)]),
            V::FramesOverlap {
                first: w(1),
                second: w(2),
            },
        );
        let mut fs = tiles(2);
        fs.toggle_fullscreen();
        bad_l(&fs, |l| l.order.reverse(), V::FullscreenNotFrontmost(w(2)));
    }

    #[test]
    fn private_edge_cases() {
        let (mut ws, before) = (tiles(3), format!("{:?}", tiles(3)));
        assert_eq!(
            ws.transact(|ws| {
                ws.toggle_fullscreen();
                None::<bool>
            }),
            Err(crate::workspace::Lost)
        );
        assert_eq!(format!("{ws:?}"), before);
        let mut ws = tiles(2);
        ws.root.set_ratios(&[0.05, 0.95]).unwrap();
        ws.focus(w(1));
        assert!(
            !ws.resize_by(-10.0, None)
                && ws.resize_by(100.0, None)
                && (ws.root.ratios()[0] - 0.15).abs() <= 1e-9
        );
        let mut tol = tiles(2);
        tol.root.set_ratios(&[0.899_999_5, 0.1]).unwrap();
        tol.focus(w(1));
        assert!(tol.resize_by(-800.0, None) && tol.check_invariants().is_ok());
        let mut ws = tiles(4);
        let mk = |o, ch| Container::with_children(o, LayoutMode::Tiles, ch);
        let col = |a, b| {
            Node::Container(mk(
                CO::Vertical,
                vec![Node::Window(w(a)), Node::Window(w(b))],
            ))
        };
        ws.root = mk(CO::Horizontal, vec![col(1, 2), col(3, 4)]);
        ws.focus(w(1));
        ws.flatten();
        assert_eq!(ws.windows(), vec![w(1), w(2), w(3), w(4)]);
        let mut c = Container::new(
            CO::Horizontal,
            LayoutMode::Tiles,
            vec![Node::Window(w(1)), Node::Window(w(2))],
        )
        .unwrap();
        assert!(matches!(
            c.set_ratios(&[f64::NAN, -3.0]),
            Err(TreeError::RatioNotPositive { index: 0, .. })
        ));
        assert_eq!(
            c.set_ratios(&[0.5, 0.6]),
            Err(TreeError::RatiosDoNotSumToOne { sum: 1.1 })
        );
        let dup = Container::new(
            CO::Vertical,
            LayoutMode::Tiles,
            vec![Node::Window(w(1)), Node::Window(w(1))],
        );
        assert_eq!(dup.unwrap_err(), TreeError::DuplicateWindow(w(1)));
    }
}
