use crate::invariant::{InvariantViolation, ensure};
use gary_wm_types::WindowId;
use std::fmt;
use std::num::NonZeroU64;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Token(NonZeroU64);

impl Token {
    pub const fn get(self) -> u64 {
        self.0.get()
    }
}
impl fmt::Display for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "#{}", self.0)
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tokens {
    next: NonZeroU64,
}
impl Default for Tokens {
    fn default() -> Self {
        Self::new()
    }
}
impl Tokens {
    pub const fn new() -> Self {
        Self { next: NonZeroU64::MIN }
    }
    pub fn issue(&mut self) -> Token {
        let token = Token(self.next);
        self.next = self.next.checked_add(1).unwrap_or(NonZeroU64::MAX);
        token
    }
    pub fn issued(&self, token: Token) -> bool {
        token.0 < self.next || self.next == NonZeroU64::MAX
    }
    pub fn check_invariants(&self) -> Result<(), InvariantViolation> {
        ensure(self.next.get() >= 1, "Tokens", || "next token is zero".into())
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TimerKind {
    Later,
    TrustPoll,
    MoveSettle(WindowId),
    ClassifyRetry(WindowId),
    TabRelease(WindowId),
    DragPoll,
    FocusSync,
    RefocusCheck,
    FollowGrace,
    FollowPoll,
    AnimatorWatchdog,
    BorderRefocus,
    HookFocus,
    HookDisplayFocus,
    JournalSave,
    RestorePoll,
    StatusRefresh,
    TilerScan,
    WakeSettle,
    OverviewSettle,
    ParkRestoreRetry(WindowId),
    SwipeTimeout,
    SwipeTransitionTimeout,
    CloseWatch,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TimerId {
    pub kind: TimerKind,
    pub token: Token,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimerCommand {
    Arm { id: TimerId, after: Duration },
    Cancel(TimerId),
}
