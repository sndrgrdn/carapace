use std::collections::BTreeSet;
use std::time::Duration;

use gary_wm_types::{Pid, Rect};

use crate::FrameJob;

pub const DEFAULT_SETTLE: Duration = Duration::from_millis(100);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Time(Duration);

impl Time {
    pub const ZERO: Self = Self(Duration::ZERO);

    #[must_use]
    pub const fn from_duration(since: Duration) -> Self {
        Self(since)
    }

    #[must_use]
    pub const fn since_origin(self) -> Duration {
        self.0
    }

    #[must_use]
    pub fn saturating_add(self, by: Duration) -> Self {
        Self(self.0.saturating_add(by))
    }
}

pub(crate) fn pid_sort_key(pid: Pid, focus_first: Option<Pid>, slow: &BTreeSet<Pid>) -> (u8, Pid) {
    let tier = if focus_first == Some(pid) {
        0u8
    } else if slow.contains(&pid) {
        2u8
    } else {
        1u8
    };
    (tier, pid)
}

/// Orders distinct PIDs for frame-write dispatch: `focus_first` (when present in `pids`),
/// then non-slow PIDs in ascending order, then slow PIDs in ascending order.
#[must_use]
pub fn dispatch_order(pids: &[Pid], focus_first: Option<Pid>, slow: &BTreeSet<Pid>) -> Vec<Pid> {
    if pids.is_empty() {
        return Vec::new();
    }
    let mut ordered = pids.to_vec();
    ordered.sort_unstable();
    ordered.dedup();
    if focus_first.is_some() || !slow.is_empty() {
        ordered.sort_unstable_by_key(|&pid| pid_sort_key(pid, focus_first, slow));
    }
    ordered
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Work {
    Begin,
    Prepare,
    BeforeBatch,
    AfterBatch,
    Read(FrameJob),
    Write {
        job: FrameJob,
        current: Option<Rect>,
    },
    StepWrite(FrameJob),
    Move(FrameJob),
    WaitUntil(Time),
    Alive,
}
