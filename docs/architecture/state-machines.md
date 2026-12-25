# State machines of the window manager

Every phased behavior in `carapace.core` is an explicit state machine: an enum or struct of enums
with an exhaustive transition function, returning `Vec<Effect>` and checked by `check_invariants`.

## Shared conventions

- **The step.** `Wm.step(mut wm: Wm, input: Input) -> Vec<Effect> needs { Observe }` drives each
  machine through explicit transition functions in `pkg/carapace/core/`. Machines read synchronous
  platform state via `bundle Observe` (`ports.blood`) and take explicit immutable views of sibling
  state when needed. Effects are returned as values, never performed inside transitions.
- **Time.** Each `step` receives `Input { now: Instant, wall: WallTime, event: Event }`
  (`events.md`). `Instant` is monotonic nanoseconds since boot excluding sleep. `WallTime` is
  microseconds since 1970 (journal timestamps and app launch dates). The root keeps
  `wm.now = max(wm.now, input.now)`.
- **Timers.** A waiting state stores the `Token` of its armed timer from `wm.tokens`. On
  `Event.Timer(id)`, a machine acts only when `id.token` equals its stored token; stale fires are
  ignored without cancel flags. `Arm { after: Duration.ZERO }` schedules a turn after already-queued
  inputs.
- **Requests.** Answered requests carry a `RequestId` from `wm.tokens`. The root records the `Owner`
  by `Request.answer_id` and routes `Completion` back by `Completion.id`; unknown or mismatched
  completions are ignored.
- **Per-key machines** use `std.OrderedMap<Key, State>` where an absent key is the idle state and
  key removal returns to idle. Iteration order is deterministic.
- **Blocking operations** enter `Phase.Busy` (owning a `Blocker`: `Reload`, `Restore`, or
  `CommandRun`) until their completion or timeout finishes.
- **Totality.** Transitions handle every state and event pair explicitly with no wildcard `_` over
  internal enums; unexpected pairs leave state unchanged.
- **Invariants.** Every stateful machine exposes
  `check_invariants(self) -> Result<(), InvariantViolation>`, composed by `Wm.check_invariants` and
  asserted in tests and `pkg/verify` proofs after every `Wm.step`.

---

## M0 Root dispatch and Busy

**Code.** `pkg/carapace/core/root.blood` (`Wm.step`, `settle`, `Phase`, `Blocker`, `Owner`, `ReplyTo`).

**States.** `Phase.Idle` and
`Phase.Busy { blocker: Blocker, queued: std.VecDeque<Input>, replies: Vec<Outgoing> }`. `Phase.Busy`
directly owns its active blocker state (`Blocker.Reload { request, reply_to }`,
`Blocker.Restore { reply_to }`, or `Blocker.CommandRun { reply_to, titles }`), making multiple
concurrent blockers or stray reply waitlists unrepresentable. While Busy, only inputs matching
`Wm.answers(event)` run immediately; `DisplayFrame` ticks are dropped, and other inputs queue in
arrival order. When the blocking operation finishes, queued replies flush and queued inputs replay
in order at the completion time.

| From | Input | To | Effects |
|---|---|---|---|
| any | `Command { id, .. }`, lifecycle `Gone` | same | `Reply { id, reply: .Closed }` |
| any | other input, lifecycle `Gone` | same | none |
| `Idle` | input; nothing blocks after | `Idle` | step effects, gate sync, replies |
| `Idle` | input; blocker `b` entered | `Busy { b, [], held }` | step effects, gate sync; replies held |
| `Busy { b }` | `Completed` or `Timer` accepted by `b` | `Busy { b }` or `Idle` | on `Idle`: flush held replies, then replay queued inputs |
| `Busy { b }` | `DisplayFrame` | `Busy { b }` | dropped |
| `Busy { b }` | other input | `Busy { b, queued + input }` | queued FIFO |
| `Idle` | lifecycle `Quitting` after settle | `Idle` | remaining commands answered `"carapace is quitting"`; restored emits `Exit` |

```blood
pub enum Blocker {
	Reload { request: RequestId, reply_to: ReplyTo },
	Restore { reply_to: Option<ReplyTo> },
	CommandRun { reply_to: ReplyTo, titles: TitleQuery },
}

pub enum Phase {
	Idle,
	Busy { blocker: Blocker, queued: std.VecDeque<Input>, replies: Vec<Outgoing> },
}

pub enum ReplyTo { Command(CommandId), Binding(str), Hook(str), Menu(str), Rule }
```

**Invariants.** `Blocker.Restore` holds iff `recovery.is_restoring()`; every `CommandId` across
the active blocker, `queued`, and `replies` is unique; every registered request was issued by
`wm.tokens` and is still awaited by its owner.

---

## M1 Application lifecycle

**Code.** `pkg/carapace/core/lifecycle.blood` (`Lifecycle`, `Started`).

**States.** `Launching`, `AwaitingTrust { poll: Token }`, `Starting`, `Running`, `Quitting(Started)`,
`Gone`. Starting enters immediately on `Launched` when Accessibility is trusted, or after `TrustPoll`
succeeds. `Starting` reconciles virtual workspaces synchronously, then transitions to `Running`,
logs `app: status item up, listening on <socket>` and `STATUS:READY`, starts status refresh and
hotkeys, and closes onboarding. `TerminateRequested` disables tiling (triggering journal restore if
started) and moves to `Gone` once restore completes.

```blood
pub enum Started { Never, Yes }
pub enum Lifecycle { Launching, AwaitingTrust { poll: Token }, Starting, Running, Quitting(Started), Gone }
```

**Invariants.** `Launching` implies onboarding closed, `Enablement.Enabled(.Launch)`, no reload,
and `Phase.Idle`; `Quitting` implies disabled; `Gone` implies idle, disabled, and onboarding closed.

---

## M2 Onboarding and permissions

**Code.** `pkg/carapace/core/lifecycle.blood` (`Onboarding`).

**States.** `Closed`, `Accessibility`.

| From | Event | To | Effects |
|---|---|---|---|
| `Closed` | `Untrusted` | `Accessibility` | `OnboardingView.Accessibility` |
| `Accessibility` | `Trusted` | `Closed` | `OnboardingView.Closed` |
| `Accessibility` | `OpenAccessibilitySettings` | `Accessibility` | `Open(ACCESSIBILITY_SETTINGS)` |
| `Accessibility` | `WindowClosed` | `Closed` | none |
| any | `Terminate` | `Closed` | `OnboardingView.Closed` if open |

```blood
pub enum Onboarding {
	Closed,
	Accessibility,
}
```

**Invariants.** `Onboarding` never owns asynchronous requests and never enters `Phase.Busy`.

---

## M3 Enablement

**Code.** `pkg/carapace/core/lifecycle.blood` (`Enablement`, `Since`).

```blood
pub enum Since { Launch, At(Instant) }
pub enum Enablement { Enabled(Since), Disabled }
```

Turning on from `Disabled` sets `Enabled(.At(now))` using monotonic `Instant`; turning off sets
`Disabled`. On every `set_enabled`, the root updates hotkeys, updates the frame write gate (`M4`),
updates coordinator tiling state, reconciles displays and virtual workspaces on rising edges after
startup, and triggers recovery restore (unparking any parked windows) when disabling after startup.

---

## M4 Write gate (frame permits)

**Code.** `pkg/carapace/core/frames_core.blood`, `pkg/carapace/core/root.blood` (`desired_write_state`), `pkg/carapace/frames/lib.blood` (`FrameWrites`, `WriteState`).

Derived directly from single sources of truth (`enablement.is_enabled()`,
`coordinator.overview_active()`, `sleep_wake.is_layout_suspended()`):
- `!enabled` maps to `WriteState.Restoration`.
- `overview || suspended` maps to `WriteState.Overview`.
- Otherwise `WriteState.Layout`.

Every state transition advances `FrameWrites` to a new `Permit`, emits `Effect.FrameGate(writes)`,
and cancels pending `carapace.frames` work via `Request.Frames(.Cancel)`. Frame passes carry the
active `Permit`, and the driver re-checks the gate before every AX write.

---

## M5 Overview (Mission Control and Show Desktop) and the dirty layout queue

**Code.** `pkg/carapace/core/coordinator_state.blood` (`OverviewState`, `FlushMode`, `OVERVIEW_LEVEL`, `SHOW_DESKTOP_LEVEL`, `OVERVIEW_EXIT_SETTLE`, `pending_flush`).

```blood
pub enum OverviewState {
	Closed,
	Open,
	Settling(Token),
}

pub enum FlushMode {
	Animate,
	Snap,
}
```

Dirty workspaces are tracked in one `pending_flush: std.OrderedMap<WorkspaceNumber, FlushMode>`
(where `Snap` monotonically overrides `Animate`). Detection checks `WindowTable` for an ordered-in
`WindowManager` or `Dock` window at level 19 (Mission Control) or level 18 (Show Desktop) matching a
display's dimensions. Opening transitions `Closed` to `Open` (cancelling active drags, switching the
write gate to `Overview`, clearing covers, and hiding borders). When the overlay disappears,
`Open` transitions to `Settling(tok)`, holding layout paused and covers cleared for
`OVERVIEW_EXIT_SETTLE` (350 ms via `TimerKind.OverviewSettle`). Re-opening during `Settling` cancels
the timer and returns to `Open`. Firing `OverviewSettle(tok)` transitions to `Closed`, upgrading
pending flushes to `FlushMode.Snap`, re-asserting parking and unparking, and restoring borders and
covers.

---

## M6 Display model and focus override

**Code.** `pkg/carapace/core/displays.blood` (`DisplayModel`, `FocusedBy`, `FocusLookup`).

```blood
pub enum FocusedBy { Window, Display(DisplayUuid) }
```

`DisplayModel` maintains connected displays, read-only native Space snapshots (used to detect
`SpaceKind.Fullscreen` per display), and focus override. `FocusedBy.Display(uuid)` clears
automatically if that display disconnects.

---

## M7 Window table and move settling

**Code.** `pkg/carapace/core/windows.blood` (`WindowTable`, `Window`, `WindowEvent`).

Tracks all live non-own windows, emits `Effect.WatchWindows` whenever the window set changes, and
re-reads moved or resized windows after a 100 ms `MoveSettle(id)` timer. `WindowDestroy` triggers a
`window()` check so Space departures are distinguished from actual window closes. Under
`RetirePolicy.PauseInaccessible` (active during `M28` sleep and wake suspension and 30 s post-wake
or wall-gap grace), rescans and transient `.Ok(.None)` refreshes do not retire windows whose owning
app is still alive, while explicit `WindowClose` and terminated apps still retire cleanly.

**Invariants.** No table entry belongs to `Apps.own_pid()`; `MoveSettle` tokens belong to live table
entries; `last_watch` matches the keys of the table at the end of `Wm.step`.

---

## M8 and M9 Tracking (classification, placement, tabs, synchronous adoption)

**Code.** `pkg/carapace/core/coordinator_state.blood` and `pkg/carapace/core/wm_coordinator.blood` (`Tracked`, `Classifier`, `Departing`, `TabEligibility`, `Tile`).

```blood
pub struct Departing {
	pub release: Token,
	pub deadline: Instant,
	pub settle_cycles: u8,
}

pub enum TabEligibility {
	Eligible,
	Standalone,
}

pub enum Tile {
	Untiled { tabs: TabEligibility },
	Held { host: carapace.types.WindowId, release: Token, settle_cycles: u8 },
	Tiled { workspace: carapace.config.WorkspaceNumber, departing: Option<Departing>, tabs: TabEligibility },
}

pub enum Tracked {
	Classifying { request: RequestId, deadline: Option<Instant>, floating: Option<bool>, adopt: Option<DisplayUuid>, tabs: TabEligibility },
	Settling { deadline: Instant, floating: Option<bool>, retry: Option<Token>, adopt: Option<DisplayUuid>, tabs: TabEligibility },
	Floating { tabs: TabEligibility },
	Tiling(Tile),
}
```

New normal windows issue an asynchronous `AxOp.Classify` request. Unsettled non-resizable normal
windows retry every 200 ms (`ClassifyRetry`) up to `SETTLE_LIMIT` (1 s). Sticky and PiP windows
(`WindowInfo.sticky`, `com.apple.pipagent`, or Firefox and Zen with `is_minimize_disabled`) stay
floating and are excluded from parking across workspace switches. Before user rules are evaluated,
windows arriving over an existing tiled frame of the same pid (within 2.0 pt) are detected as native
tab candidates and held in `Tile.Held` for `TAB_HANDOFF_SETTLE` (1 s via `TabRelease`), preventing
`[[rules]]` (`move-window-to-workspace` or `layout floating`) from hijacking native tab switches. If
the hold expires without host departure, the window is re-classified with
`TabEligibility.Standalone` so rules still apply and it can never subsequently hijack another host's
tile (`Tile.Held` omits `TabEligibility`, making held and standalone unrepresentable). Replacement
candidates are cross-checked against `WindowServer.window_list(.All)`. Ghostty
(`com.mitchellh.ghostty`) uses `GHOSTTY_SETTLE_CYCLES` (3) settle cycles on `Tile.Held` and
`Departing`, and Arc (`company.thebrowser.Browser`) is included in `TITLE_BAR_OPTIONAL`. Disabling
tiling aborts active `Settling` states and cancels their timers.

---

## M10 and M15 (folded or removed slots)

M10 (async border facts retry) is unified into `Classifier` updates in M8 and M9. M15
(`focus-follows-mouse`) is not part of Carapace; numbering below stays stable.

---

## M18 Trackpad workspace swipe recognizer and transition compositor

**Code.** `pkg/carapace/core/swipe.blood` (`SwipeRecognizer`, `SwipeState`, `SwipeEvent`, `SwipeTimer`),
`pkg/carapace/core/swipe_transition.blood` (`SwipeTransition`, `TransitionState`, `TransitionEvent`, `TransitionEffect`),
`pkg/carapace/core/wm_swipe.blood`, `apps/carapace_daemon/taps_swipe.blood`.

1. **`SwipeRecognizer`.** Per-device (`std.OrderedMap<SwipeDeviceId, SwipeState>`) explicit state
   machine fed by a main-thread `ListenOnly` HID `CGEventTap` on gesture events (type 29) decoded
   via `NSEvent.allTouches`:
   - **Idle** (device absent): no active gesture.
   - **Tracking:** anchors each active non-resting touch by `SwipeTouchId`; filters stationary
     bottom-edge palms, rejects more than `config.fingers` non-palm contacts, enforces per-frame
     teleport bounds and vertical scroll suppression, and requires coherent horizontal travel.
   - **Engaged** (interactive animated mode): streams continuous `Move` deltas and EMA velocity
     until fingers lift (`Release`) or disqualify (`Cancel`).
   - **Triggered** (instant fallback mode): emits one `SwipeDir` (`Prev` or `Next`) and latches
     until lift, cancel, or `TimerKind.SwipeTimeout` (250 ms).
   - **Suppressed:** latches until lift when disqualified or blocked during drags, Mission Control,
     sleep, or disabled tiling.
   - **Owned timeout (`SwipeTimer`: `Disarmed`, `Armed { token, deadline_ms }`).** `SwipeRecognizer`
     owns its single-arm `TimerKind.SwipeTimeout` token via `sync_timer` and `on_timer`, avoiding
     cancel and re-arm churn on 120 Hz frames and checking token validity in
     `check_timer_invariants`.
2. **`SwipeTransition`.** Explicit 120fps GPU-curtain state machine (`Idle`, `Capturing`, `Dragging`,
   `Settling`, `Cancelling`) driving a `CALayer` overlay (`NSWindowSharingNone`) with logarithmic
   boundary rubber-banding, critically damped spring physics, mid-flight re-grab during `Cancelling`,
   immediate interrupt on `Begin` during `Settling` (so rapid consecutive swipes are never dropped),
   hidden AX pre-commit during `Settling`, and hard timeout caps (`CAPTURE_TIMEOUT`,
   `PRE_COMMIT_DEADLINE`, `MAX_SETTLE_DURATION`) so the overlay cannot remain stuck on screen.
   `Capturing`, `Settling`, and `Cancelling` directly own their `timeout: Token` and emit
   `TransitionEffect.ArmTimeout` and `TransitionEffect.CancelTimeout`, validated by
   `check_invariants`.

Both reset cleanly on `PowerEvent` (sleep, wake, or lock), `ScreenParametersChanged`,
`Event.SwipeTapDisabled`, external workspace switches, disable, and quit.

---

## M11 Drag and drop placeholders

**Code.** `pkg/carapace/core/coordinator_state.blood` (`Drag`, `DragState`).

```blood
pub enum DragState {
	Idle,
	Active {
		window: carapace.types.WindowId,
		start: carapace.types.Rect,
		placeholders: PlaceholderView,
		polls: Vec<Token>,
	},
}
```

When tiling is enabled and overview is closed, moving or resizing a tiled window while the left
mouse button is held enters `DragState.Active`, arms a 50 ms `DragPoll` timer, and updates
`Effect.Placeholders` (`PlaceholderView.Shown` or `Hidden`). On pointer release, moved window edges
resize the tile and center moves over another tile swap windows. Removal, float, unmap, overview
open, or disable cancels the drag, cancels its `DragPoll` timers, and hides placeholders.

---

## M12 to M14 Focus claim, sync debounce, and refocus repair

**Code.** `pkg/carapace/core/focus.blood` (`FocusTracker`, `ClaimState`, `SyncState`, `RefocusState`, `FocusLoss`, `IgnoredFocus`, `Repair`).

```blood
pub enum ClaimState { None, Active { window: carapace.types.WindowId, until: Instant } }
pub enum SyncState { Idle, Armed(Token) }
pub enum RefocusState {
	Idle,
	WaitingTimer { repair: Repair, token: Token },
	WaitingTabRelease { repair: Repair, deadline: Instant },
}
pub enum FocusLoss { None, Lost { window: carapace.types.WindowId, input: InputCounters } }
pub enum IgnoredFocus { None, Suppressed { window: carapace.types.WindowId, input: InputCounters } }
```

- **M12 Focus claim (`ClaimState`).** `focus_id` enters `ClaimState.Active` with a 500 ms monotonic
  `Instant` deadline so transient OS focus lag does not clobber a pending focus switch and
  wall-clock steps (NTP or DST) never affect claims.
- **M13 Sync debounce (`SyncState`).** Front-app and reorder events arm a 20 ms `FocusSync` debounce
  timer (`SyncState.Armed(Token)`) before syncing focused window state.
- **M14 Refocus repair (`RefocusState`, `FocusLoss`, `IgnoredFocus`).** When a focused tiled window
  closes or minimizes, `FocusTracker` captures `InputCounters` in `Repair` and enters either
  `WaitingTimer` (150 ms `RefocusCheck`) or `WaitingTabRelease` (falling back to `WaitingTimer` via
  `check_release_fallback` if departing ends early). If no user keyboard or mouse activity occurred,
  focus moves to the workspace successor.

**Invariants.** `FocusTracker.check_invariants` verifies issued `sync`, `refocus`, and `requests`
tokens and confirms every `minimized` window exists in `WindowTable`.

---

## M16 Activation follower and M17 Direct switch gate

**Code.** `pkg/carapace/core/follow.blood` (`Follower`, `FollowPhase`, `SwitchOrigin`, `LoopGuard`, `TrackedFront`, `GraceFollow`, `PendingFollow`, `DirectSwitch`).

```blood
pub enum FollowPhase {
	Idle,
	Grace(GraceFollow),
	Polling(PendingFollow),
}

pub enum SwitchOrigin {
	None,
	ArrivalPending { at: Instant, display: Option<DisplayUuid> },
	Settled { at: Instant, display: Option<DisplayUuid> },
}

pub enum LoopGuard {
	Watching { recent: Vec<(Instant, str)> },
	Paused { until: Instant },
}
```

`Follower` monitors app activations when `follow-app-activation` is enabled. Activations are ignored
immediately when Finder's desktop wallpaper is focused (`AxQuery.is_desktop_focused`), when another
process holds SkyLight keyboard focus (`Apps.key_focus_pid`, such as Spotlight or Raycast), when a
non-direct activation arrives within `POST_PARK_STALE_FOCUS` (750 ms) after parking that process's
window, or when macOS auto-activates a hidden or parked sibling of the same PID within
`SIBLING_HANDOFF` (1,500 ms) of a window close. Post-destroy auto-activation of another app is
guarded for `GONE_WINDOW` (2 s). `SwitchOrigin` tracks arrival suppression (`ArrivalPending` to
`Settled`) and bounce suppression (`SAME_DISPLAY_BOUNCE` = 200 ms, `CROSS_DISPLAY_BOUNCE` =
1,000 ms). `FollowPhase` transitions explicitly between `Idle`, `Grace` (250 ms via `FollowGrace`),
and `Polling` (every 250 ms via `FollowPoll` up to `PENDING_FOLLOW_WINDOW` = 1,750 ms), cancelling
the prior timer immediately on superseding activations, own workspace switches, or overview or sleep
clear. `LoopGuard` transitions `Watching` to `Paused` for 5 s after four follows within 3 s and
returns to `Watching` once the pause expires. When the target window sits on a hidden virtual
workspace, `Follower` calls `show_workspace` synchronously and focuses the window immediately.

`DirectSwitch` (`M17`) records `AppSwitcherCommitted` and synchronous Dock-hit `LeftMouseUp`
timestamps directly without a zero-delay timer bounce, expiring after 350 ms and ignoring Dock
clicks for Finder.

---

## M19 (retired)

M19 (native Dock-swipe Space switcher) was retired with the cutover to virtual workspaces (`M25`,
`M26`).

---

## M20 Frame passes, M20b Animator, and driver phases

**Code.** `pkg/carapace/core/frames_core.blood` (`Frames`, `DisplayLinkState`, `MinimumsLoad`, `Running`, `InFlight`) and `pkg/carapace/frames/scheduler.blood` (`DriverPhase`).

```blood
pub enum DisplayLinkState { Idle, Started }
pub enum MinimumsLoad { Unstarted, Loading(RequestId), Loaded }
// In carapace.frames:
pub enum DriverPhase { Running, Poisoned, Shutdown { poisoned: bool } }
```

When animations are enabled (`!reduce_motion`, duration > 0, not snapped), `Frames` requests the
display link (`DisplayLinkState.Started`), steps springs immediately using `AnimationClock` and
`Displays.screen_refresh_interval()`, glides on each `Event.DisplayFrame` until settled (with a 2 s
`AnimatorWatchdog`), and writes final passes gated by `FrameWrites`. `MinimumsLoad` tracks async
loading of persisted per-app minimum sizes. Outside the core, `DriverPhase` ensures a failed I/O or
callback worker stops further writes without hanging callers, and `shutdown` exits settle waits
cleanly.

---

## M21 and M22 Borders

**Code.** `pkg/carapace/core/borders.blood` (`Borders`, `BorderWindow`, `Pending`, `Active`).

```blood
pub enum BorderWindow {
	Uncreated,
	Creating { request: RequestId, scale: f64 },
	Failed { scale: f64 },
	Hidden { border: CreatedBorder, scale: f64, drawn: Option<Look> },
	Shown { border: CreatedBorder, scale: f64, drawn: Look },
}
```

Accumulates pending border changes (`refocus`, `all`, `ids`, `moved`) and flushes once directly at
the end of `Wm.settle` after `flush()` and `sync_covers()` (with a 20 ms `BorderRefocus` debounce on
focus, reorder, and workspace changes), creating a GPU border panel window asynchronously and
updating or hiding it when windows are parked on hidden virtual workspaces, resize, restyle via
themes, or enter Overview.

---

## M23 Hotkeys (`Keymap`) and app switcher

**Code.** `pkg/carapace/core/hotkeys.blood` (`Hotkeys`, `Keymap`, `Enabled`, `AppSwitcher`).

```blood
pub enum AppSwitcher { Idle, Showing }
```

Matches hotkey presses on the tap thread against loaded `[bindings]` entries, emits `CloseHint` for
non-swallowed close chords (`Cmd-W`, `Cmd-Q`, `Ctrl-D`, `Enter`), and tracks `Cmd-Tab` state to emit
`AppSwitcherCommitted`. `Keymap.apply` handles `Load(Bindings)` and `SetEnabled(Enabled)`, and
`Keymap.check_invariants` asserts that every loaded key code is a known `Key`.

---

## M24 Hooks, triggers, and M24b Config reload

**Code.** `pkg/carapace/core/hooks.blood` (`Hooks`), `pkg/carapace/core/theme.blood` (`Theme`), `pkg/carapace/core/root_config.blood`, `pkg/carapace/core/root.blood` (`Blocker.Reload`).

- **M24 Hooks and triggers.** `HookFocus` and `HookDisplayFocus` 50 ms debounces, `WorkspaceHooks`
  tracking per-display workspace hook variables, `theme-changed` notifications, and trigger
  execution bounded at `TRIGGER_CHAIN_LIMIT` (8) depth and `TRIGGER_STEP_LIMIT` (64) per step,
  emitting `Effect.Notice` for socket subscribers alongside `Spawn` hook commands.
- **M24b Config reload.** Reads `carapace.toml` at launch (`Launched`), via filesystem watcher
  (`ConfigChanged`), or via `reload-config` (`Blocker.Reload`). Errors preserve the active config
  and report diagnostics in status, menu, and CLI replies.

---

## M25 Virtual workspaces and M26 Window parking

- **M25 `VirtualWorkspaces`** (`pkg/carapace/core/virtual_ws.blood`): owns display-to-workspace
  assignments (`1..=workspaces`), active workspace per display, window-to-workspace membership,
  `last_focused_workspace` for `workspace-back-and-forth`, disconnected display orphan history
  (preserved across transient 0-display KVM or clamshell glitches), per-display primary native
  `SpaceKind.User` `home_space` tracking, and explicit `DisplaySuspension` (`None`, `Fullscreen`,
  `NonPrimarySpace`) suspension (suspending virtual workspaces on both native fullscreen and
  secondary native Desktop Spaces). Switching (`switch`), stepping (`step_on_display`), moving
  windows (`move_window`), and display topology reconciliation (`reconcile_displays`) are
  synchronous, pure transitions returning deltas (`show`, `park`, `newly_visible`, `newly_hidden`).
- **M26 `ParkTable` and planner** (`pkg/carapace/core/parking.blood`,
  `pkg/carapace/core/parking_geometry.blood`): plans off-screen parking coordinates per window
  (`plan_park`) using `max(server, known)` window dimensions, picking the minimal-bleed corner or
  bottom-edge fallback across all connected displays and breaking equal-bleed ties away from fixed
  Dock edges (`inset > 4.0 pt`). `is_parked_at` accepts upward AppKit Y-clamping on both side
  corners and `BottomEdge` (within `COVER_HEIGHT`). Computes corner sliver cover strips
  (`active_cover_rects` to `Effect.Covers`), orders parking passes back-to-front
  (`order_back_to_front`), and tracks each window through `Visible`, `Settling`, `Parked`,
  `Restoring`, and `Visible` (plus `RestoreStalled` and `Exempt`). `ParkState.Settling` and
  `ParkState.Parked` directly own `display: DisplayUuid`, and `ParkState.Restoring` directly owns
  `retry_timer: Option<Token>` (emitting `ParkAction.CancelRestoreTimer` whenever a restoring entry
  completes, clears, or is replaced, and checked by `ParkTable.check_invariants`). `Restoring`
  retries up to `RESTORE_MAX_RETRIES` (3) times at `RESTORE_RETRY_INTERVAL` (1 s via
  `TimerKind.ParkRestoreRetry`, suspended while `layout_paused()`) before emitting
  `ParkAction.Abandoned` and entering `RestoreStalled { target }`, stopping 1 s retries while
  letting periodic `TilerScan` (`ParkEvent.RetryStalled`), workspace switches, or `retile` rescue
  the window once an unresponsive app recovers. Parking cancels in-flight spring animations for
  parked windows and ignores stale `FramePass` completions via `LatestPasses`. During `Parked`,
  external moves back on-screen trigger re-parking (`WritePark`); after 3 fight-back strikes
  outside the repeat-exemption window, `ParkTable` emits `RehomeToVisible` (which also restores
  floating windows on-screen).
- **M27 `ModalRescue`** (`pkg/carapace/core/modal_rescue.blood`): tracks recently restored or
  rescued windows (`RECENT_RESTORE_WINDOW` = 5 s) and scans `ListScope.All` on window create,
  update, and unhide events while tiling is enabled and overview is closed. Any window on layer `0`,
  `3`, or `8` with `alpha > 0.0` owned by a PID with parked windows (and not itself parked or
  recently restored) whose center is outside all displays and whose overlap with every display is
  `<= 2.0` pt is verified via `AxQuery.is_rescuable_modal(pid, wid)` before centering onto the
  active display's visible area via `AxOp.SetPosition`.
- **M28 `SleepWake` and `LogoutGuard`** (`pkg/carapace/core/power.blood`):
  - `SleepWake` tracks `Awake { grace_until }`, `Suspended { reasons }` (non-empty set of
    `SuspensionReason` covering `SystemSleep`, `DisplaysAsleep`, `SessionInactive`, `ScreenLocked`),
    and `SettlingWake { last_match, ax_canary_passed, poll_timer }`. `SettlingWake` owns its
    `poll_timer: Option<Token>` directly (emitting `SleepWakeAction.CancelWakePoll(Token)` on
    re-suspend or resume, verified by `SleepWake.check_invariants`). Entering `Suspended` emits
    `SuspendLayout` (revoking the layout write permit, stopping animations and drags, and clearing
    corner covers). Clearing the final reason enters `SettlingWake` and polls
    `TimerKind.WakeSettle` every 250 ms (`WAKE_TOPOLOGY_SETTLE_POLL`) until
    `WAKE_TOPOLOGY_REQUIRED_MATCHES` (2) consecutive identical non-empty awake `TopologySignature`s
    and `AxQuery.ax_canary() == true` are observed, then emits `ResumeAndReassertParked` (releasing
    the gate, reconciling windows and displays, re-parking any hidden windows that drifted during
    sleep, flushing visible layouts, and restoring covers) while arming a 30 s `INACCESSIBLE_GRACE`
    window. Unobserved wall-clock jumps exceeding 30 s while `Awake` also extend `grace_until` via
    `note_time_gap`.
  - `LogoutGuard` tracks distinct terminated PIDs within `LOGOUT_BURST_WINDOW` (30 s); once
    `LOGOUT_BURST_APPS` (3) distinct apps terminate in the window, it enters
    `LogoutState.BurstDetected { since }`, cancelling pending journal saves and freezing destructive
    recovery journal updates until either an explicit user command (`reset()`) or 30 s expiry
    (`expire()`) restores `LogoutState.Normal` and resumes journal saving.

---

## M29 Status item, menu, and tiler scan

**Code.** `pkg/carapace/core/ui.blood` (`Ui`, `UiTimers`).

```blood
pub enum UiTimers {
	Unstarted,
	Started { refresh: Option<Token>, scan: Option<Token> },
}
```

`UiTimers` gates periodic wakeups to avoid idle polling:
- `StatusRefresh` (0.5 s) is armed only when
  `!sleep_wake.is_layout_suspended() && (config.status_item || !hotkeys.active())`.
- `TilerScan` (5 s) is armed only when `!sleep_wake.is_layout_suspended()`, driving
  `TableInput.ReconcileDrift`, live-frame `probe_stalled_restores`, and `probe_skipped_frames`.
- `ScanRequest.OtherTilers` runs on `TilerScan` only when
  `!sleep_wake.is_layout_suspended() && (config.status_item || !ui.other_tilers.is_empty())`.

`Ui` computes `StatusView` (title, `status_item` visibility, disabled appearance, error `!` marker)
and builds `MenuModel` synchronously on `MenuOpened`.

---

## M30 and M31 Recovery journal and restore

**Code.** `pkg/carapace/core/recovery.blood` and `pkg/carapace/core/recovery_codec.blood` (`Recovery`, `Mode`, `Phase` (`Unstarted`, `Loading`, `LoadingForRestore`, `Started`), `Run`, `Restore`).

Records each managed window's original on-screen frame, current virtual workspace (`workspace`),
per-display `activeWorkspaces`, and `bootSessionUUID` to `journal.json` (0.5 s `JournalSave`
debounce, plus an immediate un-debounced pre-park write-ahead `FileOp.Write` emitted before
`park_workspace_windows` moves any window off-screen; tracks journal write errors cleanly without
panicking; skips parked and settling frames so parked coordinates never overwrite pre-tiling frames,
and tolerates legacy `spaceID` fields). On startup, journals from a different `bootSessionUUID` are
ignored, corrupt files are salvaged entry-by-entry (`salvage_journal`) while quarantining raw bytes
to `journal.corrupt.json`, matching-boot journals restore saved `activeWorkspaces` and per-window
workspace assignments across restarts and upgrades, and any live normal window stranded off-screen
or at parked coordinates on a visible workspace is auto-rescued. On disable (`enable off`), quit, or
`recover`, `Recovery` unparks any parked windows in `ParkTable` and restores every journaled
window's original frame directly inside `Blocker.Restore` under the `Restoration` write-gate permit
(`M4`) with differentiated answer timeouts (`PAUSE_ANSWER_TIMEOUT` = 10 s, `QUIT_ANSWER_TIMEOUT` =
15 s), confirming arrival via both `FrameResult` and `WindowServer.window_list(.All)` within
`RESTORE_CONFIRM_TOLERANCE` (64 pt). A `SIGKILL`-safe child watchdog
(`carapace-daemon --recover-parked <journal_path>`) rescues parked windows in parallel per PID if
the daemon exits without signalling clean shutdown.

---

## M32 to M35 Shell runtime, command runs, close-fade watch, and socket connections

- **M32 Shell facilities and `AppMachine`** (`apps/carapace_daemon/`): `MultiWatchState`
  (`config_watch.blood`, coalesced 100 ms debounce), `TapLifecycle` (`taps_swipe.blood`), and worker
  lanes (`workers.blood`). In `apps/carapace_daemon/app_machine.blood`, `AppMachine` manages the
  AppKit delegate lifecycle across `NotLaunched`, `Running`, `Quitting`, and `Stopped` with
  exhaustive transitions and `AppMachine.check_invariants()`. During `Quitting`, `AppMachine`
  delivers `TerminateCause` to the core driver, answers AppKit with `TerminateReply.Later`, arms
  `QUIT_PATIENCE` (10 s) and `ABORT_RETRY` (100 ms) deadlines, and completes shutdown once
  `DriverStopped` arrives.
- **M33 Command runs** (`pkg/carapace/core/wm_commands.blood`, `pkg/carapace/core/wm_queries.blood`):
  `Commands` handles asynchronous `list-windows` title reads inside `Blocker.CommandRun`. Workspace
  switches and window moves run synchronously via `VirtualWorkspaces` and `ParkTable`.
- **M34 Close-fade watch (`CloseWatch`)** (`pkg/carapace/core/close_watch.blood`,
  `pkg/carapace/core/root_close_watch.blood`): `CloseWatchState` (`Idle`,
  `Active { windows, poll_token }`) with per-window `WindowCloseState` (`Watching`, `Fading`,
  `Closing`). Armed only on close-capable inputs (`Event.CloseHint(.Window | .App)` for `Cmd+W`,
  `Cmd+Q`, `Ctrl+D`, `Return`, or `Event.LeftMouseUp` in a visible window's top-left `84 x 42` pt
  titlebar zone) with zero idle CPU when `Idle`. Polls `WindowServer.window_alpha`
  (`SLSGetWindowAlpha`) every 16 ms up to 400 ms in place via `step_tick_into`: hides the border
  immediately when alpha drops below `0.98 * baseline` (`Fading`), commits early untile, sibling
  retile, and focus repair when alpha drops monotonically to `<= 0.60 * baseline` or `<= 0.05`
  (`Closing`), recovers cleanly (`RestoreBorder` or `AbortClose`) if alpha returns `>= 0.95 *
  baseline`, reconciles on 800 ms `CloseTimedOut`, and resets on disable, sleep or lock, or Mission
  Control.
- **M35 Termination by signal** (`apps/carapace_daemon/daemon.blood`): `SIGTERM`, `SIGINT`, and
  `SIGHUP` map into `AppEvent.Signal` and `Event.TerminateRequested(.Signal(sig))` for clean journal
  restore.
- **Socket connection (`carapace.socket.Connection`)** (`pkg/carapace/socket/connection.blood`):
  explicit non-blocking per-connection state machine (`Reading`, `Dispatching`, `Writing`, `Closed`)
  multiplexed inside `server.blood`'s `kqueue` poll loop (`std.sys.Poll`). Enforces request size
  limits, UTF-8 decoding, receive and send timeouts, and subscriber handoff without letting a
  stalled client block `unix_accept` or subscriber maintenance. Checked by
  `Connection.check_invariants`.

---

## Summary table

| # | Machine | Blood owner |
|---|---|---|
| M0 | Root dispatch and Busy | `pkg/carapace/core/root.blood` |
| M1 | Lifecycle | `pkg/carapace/core/lifecycle.blood` |
| M2 | Onboarding | `pkg/carapace/core/lifecycle.blood` |
| M3 | Enablement | `pkg/carapace/core/lifecycle.blood` |
| M4 | Write gate | `pkg/carapace/core/frames_core.blood`, `pkg/carapace/frames/lib.blood` |
| M5 | Overview and dirty queue | `pkg/carapace/core/coordinator_state.blood` |
| M6 | Display model and focus override | `pkg/carapace/core/displays.blood` |
| M7 | Window table and move settle | `pkg/carapace/core/windows.blood` |
| M8 to M9 | Tracking (classify, tabs, sync adopt) | `pkg/carapace/core/coordinator_state.blood`, `pkg/carapace/core/wm_coordinator.blood` |
| M11 | Drag and placeholders | `pkg/carapace/core/coordinator_state.blood` |
| M12 to M14 | Focus claim, sync debounce, and refocus | `pkg/carapace/core/focus.blood` |
| M16 to M17 | Activation follower and direct switch gate | `pkg/carapace/core/follow.blood` |
| M18 | Trackpad swipe recognizer and transition compositor | `pkg/carapace/core/swipe.blood`, `pkg/carapace/core/swipe_transition.blood`, `pkg/carapace/core/wm_swipe.blood` |
| M20, M20b | Frame passes, animator, and driver phase | `pkg/carapace/core/frames_core.blood`, `pkg/carapace/frames/scheduler.blood` |
| M21 to M22 | Borders | `pkg/carapace/core/borders.blood` |
| M23 | Hotkeys and app switcher | `pkg/carapace/core/hotkeys.blood` |
| M24, M24b | Hooks, triggers, and config reload | `pkg/carapace/core/hooks.blood`, `pkg/carapace/core/theme.blood`, `pkg/carapace/core/root_config.blood` |
| M25 | Virtual workspaces | `pkg/carapace/core/virtual_ws.blood` |
| M26 | Window parking (`ParkTable`) | `pkg/carapace/core/parking.blood`, `pkg/carapace/core/parking_geometry.blood` |
| M27 | Off-screen modal rescue (`ModalRescue`) | `pkg/carapace/core/modal_rescue.blood` |
| M28 | Sleep and wake suspension and logout guard (`SleepWake`, `LogoutGuard`) | `pkg/carapace/core/power.blood` |
| M29 | Status item, menu, and gated timers (`Ui`, `UiTimers`) | `pkg/carapace/core/ui.blood` |
| M30 to M31 | Journal and restore | `pkg/carapace/core/recovery.blood`, `pkg/carapace/core/recovery_codec.blood` |
| M32 | Shell facilities and `AppMachine` | `apps/carapace_daemon/app_machine.blood`, `apps/carapace_daemon/daemon.blood` |
| M33 | Command runs | `pkg/carapace/core/wm_commands.blood`, `pkg/carapace/core/wm_queries.blood` |
| M34 | Close-fade watch (`CloseWatch`) | `pkg/carapace/core/close_watch.blood`, `pkg/carapace/core/root_close_watch.blood` |
| M35 | Signals | `apps/carapace_daemon/daemon.blood` to M1 |
| - | Non-blocking socket connection (`Connection`) | `pkg/carapace/socket/connection.blood` |
