# Wiring: how modules plug into the root

The root (`pkg/carapace/core/root.blood` and the `wm_*.blood` files) owns every machine in `Wm` and
is the sole caller of their state transitions. This document describes `Wm`, dispatch order,
settling, request ownership, and the cross-machine invariants enforced after every step.

## Root state (`Wm`)

```blood
pub struct Wm {
	pub config: carapace.config.Config,
	pub config_error: Option<carapace.config.Error>,
	pub config_path: str,
	pub socket_path: str,
	pub subscribed: bool,
	pub tokens: Tokens,
	pub now: Instant,
	pub wall: WallTime,
	pub last_wall: Option<WallTime>,
	pub sleep_wake: SleepWake,            // M28 (owns poll_timer)
	pub logout_guard: LogoutGuard,        // M28
	pub phase: Phase,                     // M0 (owns Blocker)
	pub lifecycle: Lifecycle,             // M1
	pub onboarding: Onboarding,           // M2
	pub enablement: Enablement,           // M3
	pub lines: std.VecDeque<CommandLine>,
	pub depth: u32,
	pub draining: bool,
	pub in_command: bool,
	pub chain: Chain,
	pub requests: std.OrderedMap<RequestId, Owner>,
	pub outbox: Vec<Outgoing>,
	pub virtual_ws: VirtualWorkspaces,    // M25
	pub park_table: ParkTable,            // M26 (owns display and retry_timer)
	pub pre_park_frames: std.OrderedMap<carapace.types.WindowId, carapace.types.Rect>,
	pub covers: Vec<CoverPlacement>,
	pub covers_displays_rev: u64,
	pub covers_key: Option<CoversKey>,
	pub modal_rescue: ModalRescue,        // M27
	pub close_watch: CloseWatch,          // M34
	pub hotkeys: Hotkeys,                 // M23
	pub swipe: SwipeRecognizer,           // M18 (owns SwipeTimer)
	pub swipe_tap_on: bool,
	pub swipe_transition: SwipeTransition,// M18 (owns timeout Token)
	pub screen_capture_prompted: bool,
	pub display_link_active: bool,
	pub frames: Frames,                   // M4, M20, M20b, minimums
	pub recovery: Recovery,               // M30, M31
	pub displays: DisplayModel,           // M6
	pub coordinator: Coordinator,         // M5, M7 (table), M8 to M9
	pub classifier: Classifier,           // M8 to M9
	pub focus: FocusTracker,              // M12 to M14
	pub drag: Drag,                       // M11
	pub ui: Ui,                           // M29 (owns UiTimers)
	pub borders: Borders,                 // M21, M22
	pub theme: Theme,
	pub hooks: Hooks,                     // M24
	pub follower: Follower,               // M16
	pub direct: DirectSwitch,             // M17
	pub commands: Commands,               // M33 (spawns)
	pub step_focused: Option<Option<carapace.types.WindowId>>,
}

pub fn Wm.step(mut wm: Wm, input: Input) -> Vec<Effect> needs { Observe }
pub fn Wm.check_invariants(wm: Wm) -> Result<(), carapace.types.InvariantViolation>
```

`WriteGate` lives inside `frames: Frames` rather than on `Wm` directly, so one permit table owns all
gating decisions (`state-machines.md` M4).

## Step, dispatch, and settle

`Wm.step` exits immediately after `Lifecycle.Gone` (replying `Reply.Closed` to `Event.Command`).
Otherwise it updates `wm.now = max(wm.now, input.now)`, feeds wall-clock deltas to
`sleep_wake.note_time_gap(prev_wall, input.wall, wm.now)` and updates `last_wall` and `wall`,
expires `logout_guard.expire(wm.now)` (resuming deferred journal saves on `BurstDetected` to
`Normal`), short-circuits idle `Event.DisplayFrame` ticks when no animation, swipe transition,
pending visible flush, or claim expiry needs work, caches per-step `Observe` reads, queues while
`Phase.Busy` unless `Wm.answers(event)` admits the event, and runs **dispatch** and **settle**:

- **dispatch.** Exhaustive `match` over `Event`, calling machines in fixed observer order. Timers
  route through `Wm.timer` (`TimerKind`), and completions route through `Wm.completed` after
  verifying `requests.get(id)` matches the completion's `Owner`.
- **settle.** Runs command lines queued behind a finished operation, flushes dirty coordinator
  workspaces (`pending_flush`) through `Frames` once started and journal-ready, checks whether a
  swipe pre-commit completed (`swipe_check_pre_commit_done`), synchronizes `Effect.DisplayLink`
  (`sync_display_link`), syncs corner sliver covers (`Effect.Covers`, clearing when disabled,
  overview is open, or quitting), flushes pending border updates directly (`borders_flush`), syncs
  `workspaces` notices (`hooks_sync_workspaces`, skipped on no-op `DisplayFrame` ticks), finishes
  completed `Blocker.Restore` passes with restore summaries, drains outgoing replies in order (or
  holds them in `Phase.Busy.replies`), replays queued events when returning to `Idle`, and finalizes
  `Quitting` to `Gone` (`Effect.Exit`).
- **`Phase.Busy` ownership.** `Phase.Busy` directly owns `Blocker` (`Reload`, `Restore`, or
  `CommandRun`) so at most one exclusive blocker exists at a time. Onboarding does not enter
  `Phase.Busy`.

## Observer order

- **WindowServer (window events).** Window table (`table_step`), then coordinator handling
  (overview check, border updates, focus repair, window tracking and tab holds, off-screen modal
  rescue on create, update, unhide, and add, refocus, parked-window `ParkTable` frame observation
  and fight-back re-homing, drag tracking, frame recovery, focus sync), then recovery journal
  (skipping parked and settling frames), then follower gone-window scan, then settle flush and cover
  sync.
- **WindowServer (Space events), `ActiveSpaceChanged`, and `ScreenParametersChanged`.** Display
  model reconcile (read-only fullscreen and non-primary Space detection, display topology, and
  `backing_scale`; clears frame minimums and landed cache on topology or scale changes), then
  `virtual_ws.reconcile_displays`, then `apply_reconcile_delta` (re-clamp visible floating windows
  via `carry_floats_with_workspaces`, show newly visible and migrated visible workspaces, park newly
  hidden ones unless their display is suspended), then display-focus hook debounce (if focused
  display changed), then `note_active_workspace_changes` (`follow_own_switch_on`), then
  `focus_displays_changed`, `borders_workspaces_changed`, `ui_refresh`, `hooks_displays_reconciled`,
  and `frames.screens_changed` on screen parameter changes.
- **Workspace switches (`show_workspace`).** Synchronous `virtual_ws.switch`, then
  `workspace-changing` hook, `follow_own_switch_on`, `borders_workspaces_changed`, then
  show-before-hide (lay out incoming tiled windows and unpark incoming floating windows to
  `pre_park_frames` first, arming 1 s `ParkRestoreRetry` timers, then flush recovery journal
  write-ahead and park outgoing non-sticky and non-PiP windows back-to-front via `ParkTable`, noting
  parked PIDs for stale-focus suppression), then `workspace-changed` hook, `ui_refresh`, focus
  target (or Finder desktop-role window on empty workspace), and cover sync.
- **Overview transitions.** `Closed` to `Open` (layer 18 or 19 overlay shown) runs
  `frames_sync_gate`, `drag_cancel`, `follow_clear_pending`, and `borders_overview`. `Open` to
  `Settling(tok)` (overlay hidden) arms 350 ms `OverviewSettle` keeping layout paused and covers
  cleared. `Settling` to `Open` on reopen cancels the timer. `Settling` to `Closed` on timer fire
  releases the gate, flushes dirty workspaces with snap, and restores borders and covers.
- **`AppHidden`, `AppTerminated`, and `AppActivated`.** `AppTerminated` feeds
  `logout_guard.note_app_terminated` (cancelling pending journal saves if a 3-app burst starts)
  before follower `AppGone` and frame `Forget(pid)`. Explicit user commands (`Command` from socket,
  binding, or menu, `HotkeyMatched`, `MenuChosen`) reset `logout_guard` and resume journal saving.
- **`Event.Power` and `TimerKind.WakeSettle`.** While `Lifecycle.Running`, `Event.Power` resets any
  active swipe and drives `sleep_wake.step_power`. `SuspendLayout` resets `CloseWatch`, marks
  workspaces dirty, switches the frame write gate to `Overview` (`suspended = true`, cancelling
  animations and in-flight passes), cancels park restore retry timers, cancels drags and pending
  follows, and lets `settle` clear corner covers. `ArmWakePoll` stores a `TimerKind.WakeSettle`
  (250 ms) token inside `SettlingWake`. On `WakeSettle`, `step_wake_observation` re-arms until 2
  consecutive matching non-empty awake topologies and `ax_canary == true`, then
  `ResumeAndReassertParked` restores the write gate, reconciles windows (under 30 s retirement
  grace) and displays, re-parks drifted hidden windows, snaps and flushes visible workspaces, and
  restores corner covers. `ui_sync_timers` updates `StatusRefresh` and `TilerScan` after every power
  transition.
- **`CloseWatch` (`root_close_watch.blood`).** `Event.CloseHint(kind)` arms watching on the focused
  window (`CloseHintKind.Window`) or all visible normal windows of the focused app
  (`CloseHintKind.App`). `Event.LeftMouseUp { at }` runs `gate_mouse_up` and then
  `close_watch_mouse_up` (checking the top-left `84 x 42` pt titlebar zone). `TimerKind.CloseWatch`
  polls `WindowServer.window_alpha` in place via `close_watch.step_tick_into`, hiding borders on
  `HideBorder`, untiling and retiling siblings early on `EarlyClose`, re-tracking on `AbortClose`,
  and reconciling on `CloseTimedOut`. Window removals clear watched entries via
  `close_watch_window_removed`, and disabling, sleep or lock, or overview open calls
  `close_watch_reset`.
- **Trackpad swipes (`wm_swipe.blood`).** `Event.SwipeFrame` feeds `SwipeRecognizer` (with its owned
  single-arm `SwipeTimer`) and drives `SwipeTransition` (with its owned timeout `Token`).
  `Event.WorkspaceCaptured` advances `SwipeTransition.Capturing`, `Event.DisplayFrame` steps both
  `Frames` springs and `SwipeTransition` springs, and `Event.SwipeTapDisabled` or
  `Event.ScreenParametersChanged` resets swipe state cleanly.
- **Periodic UI timers (`TimerKind.StatusRefresh`, `TimerKind.TilerScan`).** `StatusRefresh`
  triggers `HotkeysEvent.Refresh` and `ui_timer` only when its token matches `ui.refresh_token()`.
  `TilerScan` runs `ui_timer` and, while awake, `coord_reconcile_drift`, `probe_stalled_restores`,
  and `probe_skipped_frames`.
- **`Start` sequence.** Follower install, display model start, frames start and config sync,
  coordinator seed, recovery start or resume, classifier and borders startup, startup screen-lock
  check (`if Settings.is_screen_locked() { handle_power(.ScreenLocked) }`), start tiling,
  synchronous virtual workspace reconciliation, and `finish_start` (hooks start, hotkey refresh
  starts the tap, UI starts, readiness logs emit `STATUS:READY`, and onboarding closes).
- **`Enable` sequence.** Recovery resume (on enable), `Enablement.set`, hotkeys `Enabled`, frame
  gate `Enabled`, coordinator enable or disable, drag and refocus cancel and borders update,
  reconcile displays on rising edge, and recovery restore (on disable, after gate flips to
  `Restoration`, unparking any parked windows).
- **`ConfigChanged` and reload.** Update config, load hotkeys, resolve theme (appearance, overrides,
  `theme-changed` hook), update coordinator, borders, and virtual workspace config, sync login item,
  and propagate changes.
- **`TerminateRequested`.** Closes onboarding, disables tiling (`Restore`), and exits once settled.

## Requests, commands, and timers

- **Requests (`adopt`).** Answered requests register into
  `wm.requests: std.OrderedMap<RequestId, Owner>`. Frame passes always belong to `Owner.Frames`.
  Every registered request stays active until its completion arrives or is cleaned up with its
  cancelled state.
- **Command host and lines.** `Event.Command` replies are tracked by `CommandId` and ordered through
  `wm.outbox`. Trigger, hook, and menu command chains propagate `depth` (`TRIGGER_CHAIN_LIMIT` = 8,
  `TRIGGER_STEP_LIMIT` = 64) across async completions, timers, and workspace switches.
- **Timers.** `Tokens` issues strictly monotonic, non-reused `Token` values. Cancelled timers need
  no cancellation flag in machines because stale tokens fail state equality checks on delivery.
- **Snap marks.** Layout edits, overview resume, reloads, and recovery mark affected workspaces to
  snap rather than animate on the next frame pass.
- **Workspace hook state.** `WorkspaceHookState` retains keys per connected display so returning
  displays compare against their previous workspace announcement without emitting false transitions.

## Reply contract and lifecycle answers

Every `Event.Command { id, .. }` receives exactly one `Effect.Reply { id, reply }` in arrival
order:

| Lifecycle | Answer |
|---|---|
| `Launching` (before `Launched`) | `Reply.Closed` |
| `AwaitingTrust`, `Starting`, `Running` | Normal command reply (or queued behind `Busy`) |
| `Quitting` (commands queued behind restore) | `Reply.Error("carapace is quitting")` before `Effect.Exit` |
| `Gone` (after `Effect.Exit`) | `Reply.Closed` |

The shell socket bridge maps `Reply.Closed` cleanly to `carapace.socket.NO_REPLY`
(`no reply from the app`), never leaving a client hanging across launch or shutdown transitions.

## Lost notifications and error paths

- **Lost SkyLight notifications.** `Event.NotificationsDropped { dropped }` logs a warning and
  re-reads displays and window state so dropped kernel events do not leave state stale.
- **Logs and beep.** `Effect.Log` writes `Info` and `Debug` to stdout and `Warning` to stderr (with
  `Stamp.TimeOfDay` adding `HH:MM:SS.mmm` prefixes); failed menu commands log and emit
  `Effect.Beep`.

## Cross-machine invariants (`Wm.check_invariants`)

Checked after every `Wm.step` in tests and `pkg/verify` models
(`pkg/carapace/core/root_invariants.blood`):

- Each individual subsystem's `check_invariants()` passes (`Tokens`, `Hotkeys`, `SwipeRecognizer`
  and `check_timer_invariants`, `SwipeTransition`, `Theme`, `VirtualWorkspaces`, `ParkTable`,
  `ModalRescue`, `CloseWatch`, `SleepWake`, `LogoutGuard`, `FocusTracker`, `Follower`,
  `DirectSwitch`, `FrameWrites`, and `LatestPasses`).
- `Phase.Busy` owns its active `Blocker` (`Blocker.Restore` iff `recovery.is_restoring()`); all
  pending `CommandId`s across `blocker.reply_to()`, `queued`, and `replies` are unique.
- Every registered `RequestId` was issued by `wm.tokens`, maps to the matching `Owner`, and
  corresponds to a live wait (checked in both directions across `Reload`, `Ui`, `Borders`,
  `Commands`, `Coordinator`, `Frames`, `Recovery`, and `Focus`).
- Frame write gate state equals `desired_write_state()`; restore passes carry the `Restoration` gate
  permit; `display_link_active` matches whether `Frames` or `SwipeTransition` needs the display
  link; `!wm.draining` and `!wm.in_command`; `sleep_wake.poll_timer()` is `.Some` iff
  `Lifecycle.Running` and `sleep_wake` is in `SettlingWake`.
- `UiTimers.Started { refresh, scan }` arms `refresh` iff `wants_status_refresh()` and `scan` iff
  `wants_tiler_scan()`.
- `CloseWatch` is idle unless `Lifecycle.Running`, enabled, and not layout-paused, and every watched
  window exists in `WindowTable`.
- `ParkTable` restore timers are empty while `layout_paused()`, and every `Tile.Held` points at a
  live `Tile.Tiled` host with an issued `release` token.
- Corner covers are empty whenever quitting, disabled, overview is open, or layout is suspended;
  active borders have `pending.is_empty()` and every `Shown` border belongs to a live, visible,
  non-parked, non-close-suppressed document window while overview is closed.
- Recovery recording entries match the window table whenever no logout burst is active.
- Active drag, focus tracker, follower, direct-switch gate, borders, `virtual_ws` (via zero-alloc
  `managed_windows()`), `park_table`, and tracked windows agree with the window table and display
  model.
- `pkg/carapace/core/core_tests.blood`, `core_verify_tests.blood`, `core_chaos_verify_tests.blood`,
  and `core_swipe_verify_tests.blood` drive these invariants through `Driver` and `pkg/verify`.
