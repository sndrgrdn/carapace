# Wiring: how modules plug into the root

The root (`crates/gary-wm-core/src/root/`) owns every machine in `Wm` and is the sole caller of their
state transitions. This document describes `Wm`, dispatch order, settling, request ownership, and
the cross-machine invariants enforced after every step.

## Root state (`Wm`)

```rust
pub struct Wm {
    config: Config,
    config_error: Option<ConfigError>,
    config_path: String,
    socket_path: String,
    subscribed: bool,
    tokens: Tokens,
    now: Instant,
    wall: WallTime,
    last_wall: Option<WallTime>,
    sleep_wake: SleepWake,            // M28 (owns poll_timer)
    logout_guard: LogoutGuard,        // M28
    phase: Phase,                     // M0 (owns Blocker::{Reload, Restore, CommandRun})
    lifecycle: Lifecycle,             // M1
    onboarding: Onboarding,           // M2
    enablement: Enablement,           // M3
    lines: VecDeque<Line>,
    depth: u32,
    draining: bool,
    in_command: bool,
    chain: config::Chain,
    requests: BTreeMap<RequestId, Owner>,
    outbox: Vec<Outgoing>,
    virtual_ws: VirtualWorkspaces,    // M25
    park_table: ParkTable,            // M26 (owns display and retry_timer)
    pre_park_frames: BTreeMap<WindowId, Rect>,
    covers: Vec<CoverPlacement>,
    covers_displays_rev: u64,
    covers_key: Option<CoversKey>,
    modal_rescue: ModalRescue,        // M27
    close_watch: CloseWatch,          // M34
    hotkeys: Hotkeys,                 // M23
    swipe: SwipeRecognizer,           // M18 (owns SwipeTimer)
    swipe_tap_on: bool,
    swipe_transition: SwipeTransition,// M18 (owns timeout Token)
    screen_capture_prompted: bool,
    display_link_active: bool,
    frames: Frames,                   // M4, M20, M20b, minimums
    recovery: Recovery,               // M30, M31
    displays: DisplayModel,           // M6
    coordinator: Coordinator,         // M5, M7 (table), M8-M9
    classifier: Classifier,           // M8-M9
    focus: FocusTracker,              // M12-M14
    drag: Drag,                       // M11
    ui: Ui,                           // M29 (owns UiTimers)
    borders: Borders,                 // M21, M22
    theme: Theme,
    hooks: Hooks,                     // M24
    follower: Follower,               // M16
    direct: DirectSwitch,             // M17
    commands: Commands,               // M33 (spawns)
}
pub fn step(&mut self, input: Input, os: &dyn Observe) -> Vec<Effect>;
pub fn check_invariants(&self) -> Result<(), InvariantViolation>;
```

`WriteGate` lives inside `frames: Frames` rather than on `Wm` directly, so one permit table owns all
gating decisions (`state-machines.md` M4).

## Step, dispatch, and settle

`Wm::step` exits immediately after `Lifecycle::Gone` (replying `Reply::Closed` to `Event::Command`).
Otherwise it updates `self.now = self.now.max(input.now)`, feeds wall-clock deltas to
`sleep_wake.note_time_gap(prev_wall, input.wall, self.now)` and updates `last_wall` and `wall`,
expires `logout_guard.expire(self.now)` (resuming deferred journal saves on `BurstDetected -> Normal`),
short-circuits idle `Event::DisplayFrame` ticks when no animation, swipe transition, pending visible
flush, or claim expiry needs work, wraps `os` in a per-step `CachedObserve`, queues while
`Phase::Busy` unless `Wm::answers(&event)` admits the event, and runs **dispatch** and **settle**:

- **dispatch**: exhaustive `match` over `Event`, calling machines in fixed observer order. Timers
  route through `Wm::timer` (`TimerKind`), and completions route through `Wm::completed` after
  verifying `requests.get(&id)` matches the completion's `Owner`.
- **settle**: runs command lines queued behind a finished operation, flushes dirty coordinator
  workspaces (`pending_flush`) through `Frames` once started and journal-ready, checks whether a
  swipe pre-commit completed (`swipe_check_pre_commit_done`), synchronizes `Effect::DisplayLink`
  (`sync_display_link`), syncs corner sliver covers (`Effect::Covers`, clearing when disabled,
  overview is open, or quitting), flushes pending border updates directly (`borders_flush`), syncs
  `workspaces` notices (`hooks_sync_workspaces`, skipped on no-op `DisplayFrame` ticks), finishes
  completed `Blocker::Restore` passes with restore summaries (`<summary>; gary-wm is disabled, \`gary-wm enable on\` tiles again`),
  drains outgoing replies in order (or holds them in `Phase::Busy::replies`), replays queued events
  when returning to `Idle`, and finalizes `Quitting -> Gone` (`Effect::Exit`).
- **`Phase::Busy` ownership**: `Phase::Busy` directly owns `Blocker::{Reload, Restore, CommandRun}`
  so at most one exclusive blocker exists at a time. Onboarding does not enter `Phase::Busy`.

## Observer order

- **WindowServer (window events)**: window table (`table_step`) -> coordinator handling (overview
  check, border updates, focus repair, window tracking/tab holds, off-screen modal rescue on
  create/update/unhide/add, refocus, parked-window `ParkTable::step(ObservedFrame)` & fight-back
  re-homing, drag tracking, frame recovery, focus sync) -> recovery journal (skipping
  parked/settling frames) -> follower gone-window scan -> settle flush and cover sync.
- **WindowServer (Space events) / `ActiveSpaceChanged` / `ScreenParametersChanged`**: display model
  reconcile (read-only fullscreen/non-primary Space detection, display topology, and `backing_scale`;
  clears frame minimums & landed cache on topology/scale changes) -> `virtual_ws.reconcile_displays`
  -> `apply_reconcile_delta` (re-clamp visible floating windows via `carry_floats_with_workspaces`,
  show newly visible and migrated visible workspaces, park newly hidden ones unless their display is
  suspended) -> display-focus hook debounce (if focused display changed) ->
  `note_active_workspace_changes` (`follow_own_switch_on`) -> `focus_displays_changed` ->
  `borders_workspaces_changed` -> `ui_refresh` -> `hooks_displays_reconciled` ->
  `frames.screens_changed` on screen parameter changes.
- **Workspace switches (`show_workspace`)**: synchronous `virtual_ws.switch` -> `workspace-changing`
  hook -> `follow_own_switch_on` -> `borders_workspaces_changed` -> show-before-hide (lay out incoming
  tiled windows / unpark incoming floating windows to `pre_park_frames` FIRST, arming 1 s
  `ParkRestoreRetry` timers, then flush recovery journal write-ahead and park outgoing non-sticky/PiP
  windows back-to-front via `ParkTable`, noting parked PIDs for stale-focus suppression) ->
  `workspace-changed` hook -> `ui_refresh` -> focus target (or Finder desktop-role window on empty
  workspace) -> cover sync.
- **Overview transitions**: `Closed -> Open` (layer 18/19 overlay shown) -> `frames_sync_gate`,
  `drag_cancel`, `follow_clear_pending`, `borders_overview`; `Open -> Settling(tok)` (overlay hidden)
  -> arm 350 ms `OverviewSettle` keeping layout paused & covers cleared; `Settling -> Open` on reopen
  (cancels timer); `Settling -> Closed` on timer fire -> release gate, flush dirty with snap, restore
  borders and covers.
- **`AppHidden` / `AppTerminated` / `AppActivated`**: `AppTerminated` feeds
  `logout_guard.note_app_terminated` (cancelling pending journal saves if a 3-app burst starts)
  before follower `AppGone` and frame `Forget(pid)`; explicit user commands (`Command` from
  socket/binding/menu, `HotkeyMatched`, `MenuChosen`) reset `logout_guard` and resume journal saving.
- **`Event::Power` / `TimerKind::WakeSettle`**: while `Lifecycle::Running`, `Event::Power` resets
  any active swipe and drives `sleep_wake.step_power`: `SuspendLayout` resets `CloseWatch`, marks
  workspaces dirty, switches the frame write gate to `Overview` (`suspended = true`, cancelling
  animations and in-flight passes), cancels park restore retry timers, cancels drags and pending
  follows, and lets `settle` clear corner covers; `ArmWakePoll` stores a `TimerKind::WakeSettle`
  (250 ms) token inside `SleepWakePhase::SettlingWake`. On `WakeSettle`, `step_wake_observation`
  re-arms until 2 consecutive matching non-empty awake topologies and `ax_canary == true`, then
  `ResumeAndReassertParked` restores the write gate, reconciles windows (under 30 s retirement
  grace) and displays, re-parks drifted hidden windows, snaps and flushes visible workspaces, and
  restores corner covers. `ui_sync_timers` updates `StatusRefresh` and `TilerScan` after every power
  transition.
- **`CloseWatch` (`root/close_watch.rs`)**: `Event::CloseHint(kind)` arms watching on the focused
  window (`CloseHintKind::Window`) or all visible normal windows of the focused app
  (`CloseHintKind::App`); `Event::LeftMouseUp { at }` runs `gate_mouse_up` and then
  `close_watch_mouse_up` (checking the top-left `84 x 42` pt titlebar zone). `TimerKind::CloseWatch`
  polls `os.window_alpha` in place via `close_watch.step_tick_into`, hiding borders on `HideBorder`,
  untiling and retiling siblings early on `EarlyClose`, re-tracking on `AbortClose`, and reconciling
  on `CloseTimedOut`. Window removals clear watched entries via `close_watch_window_removed`, and
  disabling, sleep or lock, or overview open calls `close_watch_reset`.
- **Trackpad swipes (`swipe/wm.rs`)**: `Event::SwipeFrame` feeds `SwipeRecognizer` (with its owned
  single-arm `SwipeTimer`) and drives `SwipeTransition` (with its owned timeout `Token`).
  `Event::WorkspaceCaptured` advances `SwipeTransition::Capturing`, `Event::DisplayFrame` steps both
  `Frames` springs and `SwipeTransition` springs, and `Event::SwipeTapDisabled` or
  `Event::ScreenParametersChanged` resets swipe state cleanly.
- **Periodic UI timers (`TimerKind::StatusRefresh`, `TimerKind::TilerScan`)**: `StatusRefresh`
  triggers `HotkeysEvent::Refresh` and `ui_timer` only when its token matches `ui.refresh_token()`.
  `TilerScan` runs `ui_timer` and, while awake, `coord_reconcile_drift`, `probe_stalled_restores`,
  and `probe_skipped_frames`.
- **`Start` sequence**: follower install -> display model start -> frames start + config sync ->
  coordinator seed -> recovery start/resume -> classifier & borders startup -> startup screen-lock
  check (`if os.is_screen_locked() { handle_power(PowerEvent::ScreenLocked) }`) -> start tiling ->
  synchronous virtual workspace reconciliation -> `finish_start` (hooks start, hotkey refresh starts
  the tap, UI starts, readiness logs emit `STATUS:READY`, and onboarding closes).
- **`Enable` sequence**: recovery resume (on enable) -> `Enablement::set` -> hotkeys `Enabled` ->
  frame gate `Enabled` -> coordinator enable/disable -> drag/refocus cancel & borders update ->
  reconcile displays on rising edge -> recovery restore (on disable, after gate flips to
  `Restoration`, unparking any parked windows).
- **`ConfigChanged` / reload**: update config -> hotkeys load -> theme resolution (appearance,
  palette, overrides, `theme-changed` hook) -> coordinator/borders/virtual workspace config updates
  -> login item sync -> propagation.
- **`TerminateRequested`**: closes onboarding, disables tiling (`Restore`), and exits once settled.

## Requests, commands, and timers

- **Requests (`Requests::adopt`)**: answered requests register into `self.requests: BTreeMap<RequestId, Owner>`.
  Frame passes always belong to `Owner::Frames`. Every registered request stays active until its
  completion arrives or is cleaned up with its cancelled state.
- **Command host & lines**: `Event::Command` replies are tracked by `CommandId` and ordered through
  `self.outbox`. Trigger, hook, and menu command chains propagate `depth` (`TRIGGER_CHAIN_LIMIT` = 8,
  `TRIGGER_STEP_LIMIT` = 64) across async completions, timers, and workspace switches.
- **Timers**: `Tokens` issues strictly monotonic, non-reused `Token` values. Cancelled timers need no
  cancellation flag in machines because stale tokens fail state equality checks on delivery.
- **Snap marks**: layout edits, overview resume, reloads, and recovery mark affected workspaces to
  snap rather than animate on the next frame pass.
- **Workspace hook state**: `WorkspaceHookState` retains keys per connected display so returning
  displays compare against their previous workspace announcement without emitting false transitions.

## Reply contract and lifecycle answers

Every `Event::Command { id, .. }` receives exactly one `Effect::Reply { id, reply }` in arrival
order:

| Lifecycle | Answer |
|---|---|
| `Launching` (before `Launched`) | `Reply::Closed` |
| `AwaitingTrust`, `Starting`, `Running` | Normal command reply (or queued behind `Busy`) |
| `Quitting` (commands queued behind restore) | `Reply::Error("gary-wm is quitting")` before `Effect::Exit` |
| `Gone` (after `Effect::Exit`) | `Reply::Closed` |

The shell socket bridge maps `Reply::Closed` cleanly to `gary_wm_socket::NO_REPLY` (`no reply from the app`),
never leaving a client hanging across launch or shutdown transitions.

## Lost notifications and error paths

- **Lost SkyLight notifications**: `Event::NotificationsDropped { dropped }` logs a warning and
  re-reads displays and window state so dropped kernel events do not wedge state.
- **Logs & beep**: `Effect::Log` writes `Info`/`Debug` to stdout and `Warning` to stderr (with
  `Stamp::TimeOfDay` adding `HH:MM:SS.mmm` prefixes); failed menu commands log and emit `Effect::Beep`.

## Cross-machine invariants (`Wm::check_invariants`)

Checked after every `Wm::step` in tests and debug builds (`debug_assert_eq!(self.check_invariants(), Ok(()))`
in `crates/gary-wm-core/src/root/invariants.rs`):
- Each individual subsystem's `check_invariants()` passes (`Tokens`, `Hotkeys`, `SwipeRecognizer` +
  `check_timer_invariants`, `SwipeTransition`, `Theme`, `VirtualWorkspaces`, `ParkTable`,
  `ModalRescue`, `CloseWatch`, `SleepWake`, `LogoutGuard`, `FocusTracker`, `Follower`,
  `DirectSwitch`, `FrameWrites`, and `LatestPasses`).
- `Phase::Busy` owns its active `Blocker` (`Blocker::Restore` iff `recovery.is_restoring()`); all
  pending `CommandId`s across `blocker.reply_to()`, `queued`, and `replies` are unique.
- Every registered `RequestId` was issued by `self.tokens`, maps to the matching `Owner`, and
  corresponds to a live wait (checked in both directions across `Reload`, `Ui`, `Borders`,
  `Commands`, `Coordinator`, `Frames`, `Recovery`, and `Focus`).
- Frame write gate state equals `Wm::desired_write_state()`; restore passes carry the `Restoration`
  gate permit; `display_link_active` matches whether `Frames` or `SwipeTransition` needs the display
  link; `!self.draining` and `!self.in_command`; `sleep_wake.poll_timer()` is `Some` iff
  `Lifecycle::Running` and `sleep_wake` is in `SettlingWake`.
- `UiTimers::Started { refresh, scan }` arms `refresh` iff `wants_status_refresh()` and `scan` iff
  `wants_tiler_scan()`.
- `CloseWatch` is idle unless `Lifecycle::Running`, enabled, and not layout-paused, and every watched
  window exists in `WindowTable`.
- `ParkTable` restore timers are empty while `layout_paused()`, and every `Tile::Held` points at a
  live `Tile::Tiled` host with an issued `release` token.
- Corner covers are empty whenever quitting, disabled, overview is open, or layout is suspended;
  active borders have `pending.is_empty()` and every `Shown` border belongs to a live, visible,
  non-parked, non-close-suppressed document window while overview is closed.
- Recovery recording entries match the window table whenever no logout burst is active.
- Active drag, focus tracker, follower, direct-switch gate, borders, `virtual_ws` (via zero-alloc
  `managed_windows()`), `park_table`, and tracked windows agree with the window table and display
  model.
- `crates/gary-wm-core/tests/all/` (`virtual_workspaces.rs`, `virtual_ws_regressions.rs`,
  `parking.rs`, `power.rs`, `wm_scenarios.rs`, `events_and_theme.rs`, `phase2_3_wiring.rs`,
  `phase4_power_wiring.rs`, `hardening_wave_b.rs`, `hardening_wave_b_regressions.rs`, and
  `wave3a_regressions.rs`) drive these invariants through `sim::Driver`.
