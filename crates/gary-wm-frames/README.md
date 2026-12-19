# gary-wm-frames

Frame-write scheduling for Gary WM: per-app queues, permits, passes, recovery and animation.

- `scheduler`: the frame-write scheduler as a deterministic state machine, `Scheduler::step(Event) -> Vec<Effect>`.
- `driver`: `FrameScheduler`, which runs a `Scheduler` on a worker thread per process through the caller's `WindowIo`, with an injected `Clock`.
- Plain data: `FrameWrites`, `LatestPasses`, `PendingLayouts`, `FailedRestores`, `FrameRecovery`, and the springs in `animation`.

## Observing the driver

`FrameScheduler::outstanding()` lists the work handed out and not yet completed, by process. `FrameScheduler::is_quiet()` says there is nothing left to do: no work outstanding and no callback running or waiting, so every batch submitted before has completed and its callbacks have returned. `is_poisoned()` and `take_panics()` report panics caught in the window server or a callback. Each `DriverPanic` says where: `PanicSite::Io { pid, call }` (the `IoCall` that panicked), `PanicSite::Progress` or `PanicSite::Completion`.

## Invariants

Every stateful type has a `check_invariants`, and a `debug_assert!` runs it after every change:
- `Scheduler`, after every `step`.
- The driver's state, under its lock.
- `FrameWrites`, `LatestPasses`, `FrameRecovery` and `FrameAnimation`, after each mutating method.

The rules they check are named in `InvariantViolation`. `PendingLayouts` and `FailedRestores` have none: every value of their fields is a legal state.
