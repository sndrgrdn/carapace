#![forbid(unsafe_code)]

pub mod animation;
pub mod driver;
mod plain;
pub mod scheduler;
pub mod swift;
pub mod write_plan;

use std::collections::BTreeSet;
use std::fmt;

use gary_wm_types::{Pid, Rect, WindowId};

pub use animation::{AnimationClock, FrameAnimation, MAX_STEP_SECS, Spring};
pub use plain::{
    FailedRestores, FrameRecovery, FrameWrites, LatestPasses, PassId, Permit, RestoreProblem,
    WindowPosition, WriteState,
};
pub use scheduler::{Time, Work, dispatch_order};
pub use write_plan::{
    AxFailureKind, BOTTOM_EDGE_UNDERSHOOT_MARGIN, EWMA_ALPHA, EWMA_CAP_MS, EWMA_CLAMP_STEP_MS,
    FRAME_NOOP_TOLERANCE, HANG_BACKOFF, HANG_THRESHOLD, PidHealth, Responsiveness,
    SHRINK_UNDERSHOOT, SLOW_LANE_THRESHOLD_MS, ShrinkUndershoot, UNANSWERED_AFTER, WriteOp,
    WritePlan, WritePlanOptions, classify_ax_failure, plan_frame_write,
    plan_frame_write_with_options, plan_frame_write_with_policy,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InvariantViolation {
    PermitNotMinted,
    NegativeAge,
    PassFromTheFuture { window: WindowId },
    NonFiniteEwma { pid: Pid },
    EwmaOutOfRange { pid: Pid },
    BackoffBelowMinimum { pid: Pid },
}
impl fmt::Display for InvariantViolation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for InvariantViolation {}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrameJob {
    pub pid: Pid,
    pub id: WindowId,
    pub frame: Rect,
    pub permit: Option<Permit>,
    pub learn_minimums: bool,
    pub write_options: WritePlanOptions,
}
impl FrameJob {
    #[must_use]
    pub const fn new(pid: Pid, id: WindowId, frame: Rect) -> Self {
        Self {
            pid,
            id,
            frame,
            permit: None,
            learn_minimums: true,
            write_options: WritePlanOptions::new(),
        }
    }
    /// Attaches a frame-write [`Permit`] to this job.
    #[must_use]
    pub const fn with_permit(mut self, permit: Permit) -> Self {
        self.permit = Some(permit);
        self
    }
    /// Controls whether retried writes for this job may update learned minimum sizes.
    #[must_use]
    pub const fn with_learn_minimums(mut self, learn: bool) -> Self {
        self.learn_minimums = learn;
        self
    }
    /// Attaches [`WritePlanOptions`] used when planning Accessibility writes for this job.
    #[must_use]
    pub const fn with_write_options(mut self, options: WritePlanOptions) -> Self {
        self.write_options = options;
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Attempts {
    Skipped,
    Written,
    Retried,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrameResult {
    pub job: FrameJob,
    pub target: Rect,
    pub got: Option<Rect>,
    pub attempts: Attempts,
}
impl FrameResult {
    #[must_use]
    pub fn written(&self) -> bool {
        self.attempts != Attempts::Skipped
    }
    #[must_use]
    pub fn retried(&self) -> bool {
        self.attempts == Attempts::Retried
    }
    #[must_use]
    pub fn matched(&self) -> bool {
        self.got.is_some_and(|got| got.is_close(self.target, 2.0))
    }
}

#[must_use]
pub fn unreadable<'a>(results: impl IntoIterator<Item = &'a FrameResult>) -> BTreeSet<WindowId> {
    results
        .into_iter()
        .filter_map(|r| r.got.is_none().then_some(r.job.id))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver::{FrameScheduler, ManualClock, WindowIo, WriteOutcome};
    use gary_wm_types::Size;
    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex, mpsc};
    use std::time::Duration;

    struct FloorIo {
        min_w: f64,
        frames: Arc<Mutex<BTreeMap<WindowId, Rect>>>,
    }
    impl WindowIo for FloorIo {
        fn alive(&self, _: Pid) -> bool {
            true
        }
        fn read(&self, job: &FrameJob) -> Option<Rect> {
            self.frames.lock().unwrap().get(&job.id).copied()
        }
        fn write(&self, job: &FrameJob, _: Option<Rect>) -> WriteOutcome {
            let clamped = Rect::new(
                job.frame.origin.x,
                job.frame.origin.y,
                job.frame.size.width.max(self.min_w),
                job.frame.size.height,
            );
            self.frames.lock().unwrap().insert(job.id, clamped);
            WriteOutcome::Applied
        }
    }

    #[test]
    fn frame_job_builders_learn_minimums_gate_and_minimum_sizes_for() {
        let pid = Pid::new(10).unwrap();
        let w1 = WindowId::new(1).unwrap();
        let w2 = WindowId::new(2).unwrap();
        let permit = FrameWrites::new().permit().unwrap();
        let opts =
            WritePlanOptions::new().with_shrink_undershoot(ShrinkUndershoot::bottom_edge(1080.0));
        let job = FrameJob::new(pid, w1, Rect::new(0.0, 0.0, 200.0, 400.0))
            .with_permit(permit)
            .with_learn_minimums(false)
            .with_write_options(opts);
        assert_eq!(job.permit, Some(permit));
        assert!(!job.learn_minimums);
        assert_eq!(job.write_options, opts);

        let frames = Arc::new(Mutex::new(BTreeMap::from([
            (w1, Rect::new(0.0, 0.0, 500.0, 400.0)),
            (w2, Rect::new(0.0, 0.0, 500.0, 400.0)),
        ])));
        let sched = FrameScheduler::with_clock(
            FloorIo {
                min_w: 320.0,
                frames,
            },
            ManualClock::new(),
            Duration::ZERO,
        );

        let run = |jobs: Vec<FrameJob>| {
            let (tx, rx) = mpsc::channel();
            sched.submit_then(jobs, move |r| {
                drop(tx.send(r));
            });
            rx.recv_timeout(Duration::from_secs(2)).unwrap()
        };

        let _ = run(vec![
            FrameJob::new(pid, w1, Rect::new(0.0, 0.0, 200.0, 400.0)).with_learn_minimums(false),
        ]);
        let _ = run(vec![
            FrameJob::new(pid, w1, Rect::new(0.0, 0.0, 240.0, 400.0)).with_learn_minimums(false),
        ]);
        assert!(sched.minimum_sizes().is_empty());

        let _ = run(vec![
            FrameJob::new(pid, w1, Rect::new(0.0, 0.0, 200.0, 400.0)),
            FrameJob::new(pid, w2, Rect::new(0.0, 0.0, 200.0, 400.0)),
        ]);
        let _ = run(vec![
            FrameJob::new(pid, w1, Rect::new(0.0, 0.0, 240.0, 400.0)),
            FrameJob::new(pid, w2, Rect::new(0.0, 0.0, 240.0, 400.0)),
        ]);
        let only_w1 = sched.minimum_sizes_for(&[w1]);
        assert_eq!(only_w1.len(), 1);
        assert_eq!(only_w1.get(&w1), Some(&Size::new(320.0, 0.0)));
        assert!(!only_w1.contains_key(&w2));
        sched.shutdown();
    }
}
