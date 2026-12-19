use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use gary_wm_types::{Rect, WindowId};

use crate::InvariantViolation;
use crate::swift::describe_rect;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteState {
    Layout,
    Overview,
    Restoration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Permit(u64);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameWrites {
    state: WriteState,
    generation: u64,
}
impl Default for FrameWrites {
    fn default() -> Self {
        Self::new()
    }
}
impl FrameWrites {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            state: WriteState::Layout,
            generation: 0,
        }
    }
    #[must_use]
    pub const fn state(&self) -> WriteState {
        self.state
    }
    #[must_use]
    pub const fn generation(&self) -> u64 {
        self.generation
    }
    #[must_use]
    pub const fn permit(&self) -> Option<Permit> {
        match self.state {
            WriteState::Layout | WriteState::Restoration => Some(Permit(self.generation)),
            WriteState::Overview => None,
        }
    }
    #[must_use]
    pub fn allows(&self, permit: Permit) -> bool {
        self.permit() == Some(permit)
    }
    pub const fn check_invariants(&self) -> Result<(), InvariantViolation> {
        if !matches!(self.state, WriteState::Layout) && self.generation == 0 {
            Err(InvariantViolation::PermitNotMinted)
        } else {
            Ok(())
        }
    }
    pub fn transition(&mut self, to: WriteState) -> bool {
        if self.state == to {
            return false;
        }
        self.generation = self.generation.wrapping_add(1);
        self.state = to;
        true
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PassId(u64);
impl PassId {
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LatestPasses {
    begun: u64,
    newest: BTreeMap<WindowId, PassId>,
}
impl LatestPasses {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
    pub fn begin(&mut self, ids: &[WindowId]) -> PassId {
        self.begun = self.begun.wrapping_add(1);
        let pass = PassId(self.begun);
        for &id in ids {
            self.newest.insert(id, pass);
        }
        pass
    }
    #[must_use]
    pub fn is_latest(&self, pass: PassId, ids: &[WindowId]) -> bool {
        ids.iter()
            .all(|id| self.newest.get(id).is_none_or(|&n| n <= pass))
    }
    #[must_use]
    pub const fn newest(&self) -> &BTreeMap<WindowId, PassId> {
        &self.newest
    }
    pub fn forget(&mut self, id: WindowId) {
        self.newest.remove(&id);
    }
    pub fn check_invariants(&self) -> Result<(), InvariantViolation> {
        match self.newest.iter().find(|(_, p)| p.0 > self.begun) {
            Some((&window, _)) => Err(InvariantViolation::PassFromTheFuture { window }),
            None => Ok(()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WindowPosition {
    pub frame: Rect,
}
impl WindowPosition {
    #[must_use]
    pub const fn new(frame: Rect) -> Self {
        Self { frame }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct FailedRestores {
    left_at: BTreeMap<WindowId, WindowPosition>,
}
impl FailedRestores {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
    pub fn remember(&mut self, id: WindowId, position: WindowPosition) {
        self.left_at.insert(id, position);
    }
    #[must_use]
    pub fn moved_by_hand(&self, id: WindowId, now: WindowPosition) -> bool {
        self.left_at.get(&id).is_some_and(|&left| left != now)
    }
    pub fn keep(&mut self, ids: &BTreeSet<WindowId>) {
        self.left_at.retain(|id, _| ids.contains(id));
    }
    pub fn clear(&mut self) {
        self.left_at.clear();
    }
    #[must_use]
    pub fn ids(&self) -> BTreeSet<WindowId> {
        self.left_at.keys().copied().collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RestoreProblem {
    Closed,
    MovedByHand,
    DisplayGone,
    NoAnswer { seconds: i64 },
    Unreadable { wanted: Rect },
    WrongFrame { got: Rect, wanted: Rect },
}
impl RestoreProblem {
    #[must_use]
    pub const fn retries(&self) -> bool {
        matches!(self, Self::DisplayGone | Self::NoAnswer { .. })
    }
}
impl fmt::Display for RestoreProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Closed => f.write_str("closed"),
            Self::MovedByHand => f.write_str("moved by hand since the last try, leaving it there"),
            Self::DisplayGone => f.write_str("its display is gone"),
            Self::NoAnswer { seconds } => write!(f, "no answer within {seconds} s"),
            Self::Unreadable { wanted } => {
                write!(f, "unreadable, wanted {}", describe_rect(*wanted))
            }
            Self::WrongFrame { got, wanted } => write!(
                f,
                "frame {}, wanted {}",
                describe_rect(*got),
                describe_rect(*wanted)
            ),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct FrameRecovery {
    state: Option<(Rect, u8)>,
}
impl FrameRecovery {
    #[must_use]
    pub const fn new() -> Self {
        Self { state: None }
    }
    pub fn should_reapply(&mut self, tile: Rect, resting: bool, eligible: bool) -> bool {
        if !eligible
            || ![
                tile.origin.x,
                tile.origin.y,
                tile.size.width,
                tile.size.height,
            ]
            .iter()
            .all(|v| v.is_finite())
        {
            return false;
        }
        let spent = match self.state {
            Some((known, spent)) if known == tile && !resting => spent,
            _ => 0,
        };
        let reapply = !resting && spent < 3;
        self.state = Some((tile, spent + u8::from(reapply)));
        reapply
    }
}
