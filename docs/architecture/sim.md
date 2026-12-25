# The simulated macOS

`pkg/carapace/core/sim.blood` is a deterministic model of the macOS APIs Carapace calls. It
implements every tier-1 service in `bundle Observe`, accepts every tier-2 `Request`, runs timers,
and delivers events through an explicit outbox. Unit tests, scenario suites, and `pkg/verify`
proofs drive it with `Op` and `Fault` values through `Driver`.

## What it models

- **Clock.** `now: Instant` (monotonic) and `wall: WallTime`. Time advances through `Op.Advance(d)`
  or when `Driver.deliver` advances to the next due item. Synchronous ports return immediately.
  Latency is modeled on asynchronous operations (AX answers, frame passes, window moves).
- **Displays.** Ordered by `DisplayUuid`. Each display has a frame, visible area, main flag,
  Spaces (`>= 1`), current Space, and `backing_scale`. Visible area reserves a menu bar on the main
  display, and on every display when "Displays have separate Spaces" is on
  (`dock.separate_spaces`). Disconnecting a display moves its Spaces to the main display and emits
  `ScreenParametersChanged`.
- **Spaces.** Read-only `User` and `Fullscreen` kinds (`System` is also in `SpaceKind`).
  `Op.Fullscreen` moves a window into or out of a native fullscreen Space on its display, emitting
  `SpaceChange` and `ActiveSpaceChanged` so Carapace suspends tiling, switching, and parking on that
  display while the fullscreen Space is active.
- **Apps.** Pid, bundle id, name, launch timestamp, hidden state, frontmost state, and per-app AX
  fault behavior (`AxMode`: `Responsive`, `TimesOut`, `Hangs`, `DiesOnNextCall`). Carapace itself is
  registered under `OWN_PID` and owns border panel windows.
- **Windows.** Id, owner pid, level, frame, minimum size, `refuses_resize`, Space, visible,
  minimized, `alpha` (updated via `Op.SetWindowAlpha` or `set_window_alpha` for `CloseWatch`), and
  AX subrole overrides (`subrole_overrides`). Leaving a Space emits `WindowDestroy` on the old Space
  and `WindowCreate` on the new one.
- **SkyLight notifications.** Models all 15 `SkyKind` variants (`events.md`). Per-window kinds
  arrive only for windows in the last `Effect.WatchWindows` set.
- **Power, lock, and hardening probes.** `World` exposes `displays_asleep`, `displays_empty`,
  `screen_locked`, `reduce_motion`, `ax_canary`, `inaccessible_windows`, `sticky_windows`,
  `minimize_disabled`, `non_rescuable_modals`, `subrole_overrides`, `desktop_windows`,
  `fail_next_file_write`, `Op.GrantScreenCapture` (driving `Settings.screen_capture_authorized`),
  plus helpers for Show Desktop (`set_show_desktop`), secondary native User Spaces
  (`add_user_space`, `switch_native_space`), display resize and DPI changes (`resize_display`,
  `set_display_backing_scale`), and raw window frames (`set_window_frame_raw`).
- **Focus.** Frontmost app and key window. Focusing across Spaces switches when auto-swoosh is
  enabled, or activates only the app otherwise.
- **Mission Control.** A `WindowManager`-owned window at level 19, display-sized, ordered in while
  open (`Op.MissionControl(true)`) and ordered out when closed.
- **Input.** Cursor position, left button state, and `InputCounters`.
- **The Dock.** Tracked by `dock_pid` (with `Fault.RestartDock`).
- **Borders and placeholders.** `borders` maps each `BorderHandle` to `(WindowId, Option<f64>)`
  (hidden when `.None`, shown with width when `.Some(width)`). `Hide` clears visibility, `Draw`,
  `Restyle`, and `Place` show or update it, `Follow` updates shown width, and `Destroy` removes it.
  `border_requests: Vec<BorderRequest>` records every emitted border request for tests and
  `pkg/verify` models, and `placeholders: PlaceholderView` tracks the latest drag placeholder
  overlay state.
- **Files.** In-memory `std.OrderedMap<str, Vec<u8>>` holding `carapace.toml`, journal, and
  minimums files.
- **Shell platform simulation.** `launch_info()` loads config
  (`/Users/sim/.config/carapace/carapace.toml` and socket `/tmp/sim/carapace.sock`),
  `Op.WriteConfig` triggers watcher reloads, and `Effect.FrameGate` permits are enforced before
  simulated writes.
- **Frame passes.** Follow `carapace.frames` results: target is the requested frame grown to
  minimum size; `Skipped` when already settled, stale permit, or gone; `Written` when within 2
  points; `Retried` otherwise. Slow or hung apps finish asynchronously and emit `FrameProgress`
  and `FramePass`. Both tiled layout passes and off-screen parking and restore passes flow through
  `FramePass`.

## The display link (`SimLink`)

`Effect.DisplayLink(.Start)` starts `SimLink` at a 60 Hz frame cadence in `Driver.deliver`: while
active and no earlier outbox item is due, `deliver` advances the clock to `last + DISPLAY_FRAME`
(16.67 ms) and steps `Wm` with `Event.DisplayFrame`. `Stop` or `Drop` halts frame ticks.

## Delivery

Every asynchronous result or delayed macOS transition becomes an
`OutboxEntry { seq, due, is_timer, item }` in `World.outbox`. `World.deliver_next` picks the ready
entry (`due <= now`) with the smallest `(is_timer, due, seq)` key, so non-timer inputs run ahead of
timers due at the same timestamp and zero-delay timers run after already-queued inputs.

## Faults

`Fault` covers unresponsive, slow, or dying apps (`AppAx`), resize refusals (`RefusesResize`),
minimum window sizes (`MinimumSize`), dropped notifications (`DropNextNotification`), Dock restarts
(`RestartDock`), disabled WindowServer event streams (`NoWindowServerEvents`), and coalesced
appearance samples (`CoalesceNextAppearance`).

## Driving and test suites

`Driver` in `pkg/carapace/core/sim.blood` wraps `Wm` and `World` (`Driver.new`, `launch`,
`command`, `input`, `deliver`, `run`) across the core test and proof suites:

- `pkg/carapace/core/core_tests.blood`: unit, scenario, and regression tests covering virtual
  workspaces, off-screen parking and fight-back re-homing, sleep and wake settling, `LogoutGuard`,
  native fullscreen suspension, `ModalRescue`, `CloseWatch`, recovery journal salvage and restore,
  and fault injection.
- `pkg/carapace/core/core_verify_tests.blood`: `pkg/verify` state-space exploration (`Spec.explore`,
  `Spec.refine_out`, `Spec.liveness_of`, `ReachTracker`) and fail-first `verify.breaks` mutation
  gates over `Wm` invariants and reply totality.
- `pkg/carapace/core/core_chaos_verify_tests.blood`: `verify.explore_dpor` and randomized chaos
  schedules across tap-to-main and worker-to-main interleavings.
- `pkg/carapace/core/core_swipe_verify_tests.blood`: `pkg/verify` models for `SwipeRecognizer` and
  `SwipeTransition` kinematics, timeouts, and interrupts.
- `pkg/carapace/core/core_budget_tests.blood`: `@budget(max_heap_allocs: 0)` regression gates for
  hot paths.

Run the core suites with `blood test pkg/carapace/core`.
