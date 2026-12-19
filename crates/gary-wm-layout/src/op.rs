use std::collections::{BTreeMap, BTreeSet};

use gary_wm_types::{
    ContainerOrientation, Direction, LayoutMode, Orientation, Rect, Rotation, Size, WindowId,
};

use crate::geometry::Gaps;
use crate::workspace::{Focus, Lost, SettingError, Workspace};

#[derive(Clone, Debug, PartialEq)]
pub enum Op {
    Insert(WindowId),
    Remove(WindowId),
    Focus(WindowId),
    FocusToward {
        direction: Direction,
        wrapping: bool,
    },
    Move(Direction),
    Join(Direction),
    ResizeBy {
        delta: f64,
        along: Option<Orientation>,
    },
    ResizeTo {
        id: WindowId,
        size: Size,
        edges: BTreeSet<Direction>,
    },
    SetLayout {
        mode: Option<LayoutMode>,
        orientation: Option<ContainerOrientation>,
    },
    ToggleFullscreen,
    BalanceSizes,
    Swap(WindowId, WindowId),
    Split {
        target: WindowId,
        id: WindowId,
        side: Direction,
    },
    Flatten,
    Rotate(Rotation),
    Replace {
        old: WindowId,
        new: WindowId,
    },
    SetDefaultLayout(LayoutMode),
    SetBounds(Rect),
    SetGaps(Gaps),
    SetAccordionPadding(f64),
    SetAutoOrientAccordions(bool),
    SetFullscreenWidth(f64),
    SetLoneWindowWidth(Option<f64>),
    SetMinimumSizes(BTreeMap<WindowId, Size>),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Outcome {
    Done,
    Changed(bool),
    Setting(Result<(), SettingError>),
    Lost,
}

impl Workspace {
    pub fn apply(&mut self, op: &Op) -> Outcome {
        let done = |r: Result<(), Lost>| r.map_or(Outcome::Lost, |()| Outcome::Done);
        let chg = |r: Result<bool, Lost>| r.map_or(Outcome::Lost, Outcome::Changed);
        match op {
            Op::Insert(id) => done(self.transact(|ws| ws.insert_window(*id))),
            Op::Remove(id) => done(self.transact(|ws| ws.remove_window(*id))),
            Op::Focus(id) => done(self.transact(|ws| ws.focus_window(*id))),
            Op::FocusToward {
                direction: d,
                wrapping: w,
            } => chg(self.transact(|ws| ws.focus_toward_inner(*d, *w))),
            Op::Move(dir) => chg(self.transact(|ws| ws.move_in_tree(*dir))),
            Op::Join(dir) => chg(self.transact(|ws| ws.join_in_tree(*dir))),
            Op::ResizeBy { delta, along } => {
                chg(self.transact(|ws| ws.resize_focused(*delta, *along)))
            }
            Op::ResizeTo { id, size, edges } => {
                chg(self.transact(|ws| ws.resize_window_to(*id, *size, edges)))
            }
            Op::SetLayout { mode, orientation } => {
                done(self.transact(|ws| ws.set_layout_inner(*mode, *orientation)))
            }
            Op::ToggleFullscreen => done(self.transact(|ws| {
                ws.focus = match ws.focus {
                    Focus::Nothing => Focus::Nothing,
                    Focus::Window(id) => Focus::Fullscreen(id),
                    Focus::Fullscreen(id) => Focus::Window(id),
                };
                Some(())
            })),
            Op::BalanceSizes => done(self.transact(|ws| {
                ws.end_fullscreen();
                ws.root.balance();
                Some(())
            })),
            Op::Swap(a, b) => chg(self.transact(|ws| ws.swap_windows(*a, *b))),
            Op::Split { target, id, side } => {
                chg(self.transact(|ws| ws.split_window(*target, *id, *side)))
            }
            Op::Flatten => done(self.transact(Self::flatten_inner)),
            Op::Rotate(rotation) => chg(self.transact(|ws| ws.rotate_tree(*rotation))),
            Op::Replace { old, new } => done(self.transact(|ws| ws.replace_window(*old, *new))),
            Op::SetDefaultLayout(m) => done(self.transact(|ws| ws.set_default_layout_inner(*m))),
            Op::SetBounds(b) => Outcome::Setting(self.set_bounds(*b)),
            Op::SetGaps(g) => Outcome::Setting(self.set_gaps(*g)),
            Op::SetAccordionPadding(p) => Outcome::Setting(self.set_accordion_padding(*p)),
            Op::SetAutoOrientAccordions(a) => {
                self.set_auto_orient_accordions(*a);
                Outcome::Done
            }
            Op::SetFullscreenWidth(s) => Outcome::Setting(self.set_fullscreen_width(*s)),
            Op::SetLoneWindowWidth(s) => Outcome::Setting(self.set_lone_window_width(*s)),
            Op::SetMinimumSizes(s) => Outcome::Setting(self.set_minimum_sizes(s.clone())),
        }
    }
}
