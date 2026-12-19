use std::time::Duration;

use gary_wm_core::event::TerminateCause;
use gary_wm_core::invariant::InvariantViolation;

pub const QUIT_PATIENCE: Duration = Duration::from_secs(10);
pub const ABORT_RETRY: Duration = Duration::from_millis(100);

/// Explicit lifecycle phases of the AppKit host shell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppPhase {
    NotLaunched {
        pending_signal: Option<i32>,
    },
    Running {
        pending_signal: Option<i32>,
    },
    Quitting {
        cause: TerminateCause,
        deadline: u64,
    },
    Stopped,
}

impl Default for AppPhase {
    fn default() -> Self {
        Self::NotLaunched {
            pending_signal: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppEvent {
    DidFinishLaunching,
    StartFailed,
    Signal(i32),
    ShouldTerminate,
    DriverStopped,
    Deadline(u64),
    AbortRefused,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppAction {
    StartDriver,
    Deliver(TerminateCause),
    AnswerNow,
    AnswerLater,
    ReplyTerminate,
    Terminate,
    Abort,
    ArmDeadline(u64, Duration),
}

/// Explicit state machine governing AppKit launch, signal, quit, and abort-deadline coordination.
///
/// States:
/// - `NotLaunched { pending_signal }`: before `applicationDidFinishLaunching:`.
/// - `Running { pending_signal }`: driver started and pumping events.
/// - `Quitting { cause, deadline }`: waiting on core exit with active deadline token `>= 1`.
/// - `Stopped`: driver exited or never launched before termination.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AppMachine {
    phase: AppPhase,
}

impl AppMachine {
    pub const fn new() -> Self {
        Self {
            phase: AppPhase::NotLaunched {
                pending_signal: None,
            },
        }
    }

    pub const fn phase(&self) -> AppPhase {
        self.phase
    }

    pub fn check_invariants(&self) -> Result<(), InvariantViolation> {
        match self.phase {
            AppPhase::NotLaunched { .. } | AppPhase::Running { .. } | AppPhase::Stopped => Ok(()),
            AppPhase::Quitting { deadline, .. } => {
                if deadline == 0 {
                    return Err(InvariantViolation::new(
                        "AppMachine",
                        "quitting phase has zero deadline token",
                    ));
                }
                Ok(())
            }
        }
    }

    pub fn step(&mut self, event: AppEvent) -> Vec<AppAction> {
        use {AppAction as A, AppEvent as E, AppPhase as P};
        let actions = match (self.phase, event) {
            (P::NotLaunched { pending_signal }, E::DidFinishLaunching) => {
                self.phase = P::Running { pending_signal };
                vec![A::StartDriver]
            }
            (P::NotLaunched { .. }, E::Signal(n)) => {
                self.phase = P::NotLaunched {
                    pending_signal: Some(n),
                };
                vec![A::Terminate]
            }
            (P::NotLaunched { .. }, E::ShouldTerminate) => {
                self.phase = P::Stopped;
                vec![A::AnswerNow]
            }
            (
                P::NotLaunched { .. },
                E::StartFailed | E::DriverStopped | E::Deadline(_) | E::AbortRefused,
            ) => vec![],
            (P::Running { .. }, E::Signal(n)) => {
                self.phase = P::Running {
                    pending_signal: Some(n),
                };
                vec![A::Terminate]
            }
            (P::Running { .. }, E::StartFailed | E::DriverStopped) => {
                self.phase = P::Stopped;
                vec![A::Terminate]
            }
            (P::Running { pending_signal }, E::ShouldTerminate) => {
                let cause = pending_signal.map_or(TerminateCause::Quit, TerminateCause::Signal);
                self.phase = P::Quitting { cause, deadline: 1 };
                vec![
                    A::Deliver(cause),
                    A::AnswerLater,
                    A::ArmDeadline(1, QUIT_PATIENCE),
                ]
            }
            (P::Running { .. }, E::DidFinishLaunching | E::Deadline(_) | E::AbortRefused) => {
                vec![]
            }
            (P::Quitting { .. }, E::ShouldTerminate) => vec![A::Abort, A::AnswerLater],
            (P::Quitting { .. }, E::Signal(_)) => vec![A::Abort],
            (P::Quitting { deadline, .. }, E::Deadline(t)) => {
                if t == deadline {
                    vec![A::Abort]
                } else {
                    vec![]
                }
            }
            (P::Quitting { cause, deadline }, E::AbortRefused) => {
                let next = deadline.saturating_add(1);
                self.phase = P::Quitting {
                    cause,
                    deadline: next,
                };
                vec![A::ArmDeadline(next, ABORT_RETRY)]
            }
            (P::Quitting { .. }, E::DriverStopped) => {
                self.phase = P::Stopped;
                vec![A::ReplyTerminate]
            }
            (P::Quitting { .. }, E::DidFinishLaunching | E::StartFailed) => vec![],
            (P::Stopped, E::ShouldTerminate) => vec![A::AnswerNow],
            (
                P::Stopped,
                E::DidFinishLaunching
                | E::StartFailed
                | E::Signal(_)
                | E::DriverStopped
                | E::Deadline(_)
                | E::AbortRefused,
            ) => vec![],
        };
        debug_assert_eq!(self.check_invariants(), Ok(()));
        actions
    }
}
