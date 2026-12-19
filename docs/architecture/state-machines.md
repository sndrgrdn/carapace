# State machines of the window manager

Every phased behaviour in `gary-wm-core` is an explicit state machine: an enum or struct of enums
with an exhaustive transition function, returning `Vec<Effect>` and checked by `check_invariants`.

## Shared conventions

- **The step.** Each machine exposes `step(&mut self, cx: &mut Cx<'_>, event: E) -> Vec<Effect>` (or
  one method per input where a machine accepts several). `Cx` (`crates/gary-wm-core/src/cx.rs`)
  carries `now: Instant`, `wall: WallTime`, `os: &dyn Observe`, `config: &Config`, and
  `tokens: &mut Tokens`. A machine that inspects another takes an explicit shared borrow (`&FrameWrites`,
  `&WindowTable`). Effects are returned as values, never performed inside transitions.
- **Time.** Each `step` receives `Input { now: Instant, wall: WallTime, event: Event }` (`events.md`).
  `Instant` is monotonic nanoseconds since boot excluding sleep; `WallTime` is microseconds since
  1970 (journal timestamps and app launch dates). The root keeps `self.now = self.now.max(input.now)`.
- **Timers.** A waiting state stores the `Token` of its armed timer from `cx.tokens`. On
  `Event::Timer(id)`, a machine acts only when `id.token` equals its stored token; stale fires are
  ignored without cancel flags. `Arm { after: Duration::ZERO }` schedules a turn after already-queued
  inputs.
- **Requests.** Answered requests carry a `RequestId` from `cx.tokens`. The root records the `Owner`
  by `Request::answer_id` and routes `Completion` back by `Completion::id`; unknown or mismatched
  completions are ignored.
- **Per-key machines** use `BTreeMap<Key, State>` where an absent key is the idle state and key
  removal returns to idle. Iteration order is deterministic by key order.
- **Blocking operations** enter `Phase::Busy` (owning a `Blocker::{Reload, Restore, CommandRun}`)
  until their completion or timeout finishes.
- **Totality.** Transitions handle every state/event pair explicitly with no wildcard over internal
  enums; unexpected pairs leave state unchanged.
- **Invariants.** Every stateful machine exposes `check_invariants(&self) -> Result<(), InvariantViolation>`,
  composed by `Wm::check_invariants` and asserted in `debug_assert!` at the end of `Wm::step`.

---

## M0 Root dispatch and Busy

**Code.** `crates/gary-wm-core/src/root/mod.rs` (`Wm::step`, `settle`, `Phase`, `Blocker`, `BusyOwner`, `ReplyTo`).

**States.** `Phase::Idle` and `Phase::Busy { blocker: Blocker, queued: VecDeque<Input>, replies: Vec<Outgoing> }`.
`Phase::Busy` directly owns its active blocker state (`Blocker::Reload { request, reply_to }`,
`Blocker::Restore { reply_to }`, or `Blocker::CommandRun { reply_to, titles }`), making multiple
concurrent blockers or stray reply waitlists unrepresentable. While Busy, only inputs matching
`Wm::answers(&event)` run immediately; `DisplayFrame` ticks are dropped, and other inputs queue in
arrival order. When the blocking operation finishes, queued replies flush and queued inputs replay
in order at the completion time.

| From | Input | To | Effects |
|---|---|---|---|
| any | `Command { id, .. }`, lifecycle `Gone` | same | `Reply { id, Reply::Closed }` |
| any | other input, lifecycle `Gone` | same | none |
| `Idle` | input; nothing blocks after | `Idle` | step effects, gate sync, replies |
| `Idle` | input; blocker `b` entered | `Busy { b, [], held }` | step effects, gate sync; replies held |
| `Busy { b }` | `Completed` / `Timer` accepted by `b` | `Busy { b }` or `Idle` | on `Idle`: flush held replies, then replay queued inputs |
| `Busy { b }` | `DisplayFrame` | `Busy { b }` | dropped |
| `Busy { b }` | other input | `Busy { b, queued + input }` | queued FIFO |
| `Idle` | lifecycle `Quitting` after settle | `Idle` | remaining commands answered `gary-wm is quitting`; `Restored` -> `Exit` |

```rust
pub enum Blocker {
    Reload { request: RequestId, reply_to: ReplyTo },
    Restore { reply_to: Option<ReplyTo> },
    CommandRun { reply_to: ReplyTo, titles: TitleQuery },
}
pub enum Phase {
    Idle,
    Busy { blocker: Blocker, queued: VecDeque<Input>, replies: Vec<Outgoing> },
}
pub enum BusyOwner { Reload, Restore, CommandRun }
pub enum ReplyTo { Command(CommandId), Binding(String), Hook(String), Menu(String), Rule }
```

**Invariants.** `Blocker::Restore` holds iff `recovery.is_restoring()`; every `CommandId` across
the active blocker, `queued`, and `replies` is unique; every registered request was issued by
`self.tokens` and is still awaited by its owner.

---

## M1 Application lifecycle

**Code.** `crates/gary-wm-core/src/lifecycle.rs` (`Lifecycle`, `Started`).

**States.** `Launching`, `AwaitingTrust { poll: Token }`, `Starting`, `Running`, `Quitting(Started)`,
`Gone`. Starting enters immediately on `Launched` when Accessibility is trusted, or after `TrustPoll`
succeeds. `Starting` reconciles virtual workspaces synchronously, then transitions to `Running`,
logs `app: status item up, listening on <socket>` and `STATUS:READY`, starts status refresh and
hotkeys, and closes onboarding. `TerminateRequested` disables tiling (triggering journal restore if
started) and moves to `Gone` once restore completes.

```rust
pub enum Started { Never, Yes }
pub enum Lifecycle { Launching, AwaitingTrust { poll: Token }, Starting, Running, Quitting(Started), Gone }
```

**Invariants.** `Launching` implies onboarding closed, `Enablement::Enabled(Since::Launch)`, no reload,
and `Phase::Idle`; `Quitting` implies disabled; `Gone` implies idle, disabled, and onboarding closed.

---

## M2 Onboarding and permissions

**Code.** `crates/gary-wm-core/src/lifecycle.rs` (`Onboarding`).

**States.** `Closed`, `Accessibility`.

| From | Event | To | Effects |
|---|---|---|---|
| `Closed` | `Untrusted` | `Accessibility` | `OnboardingView::Accessibility` |
| `Accessibility` | `Trusted` | `Closed` | `OnboardingView::Closed` |
| `Accessibility` | `OpenAccessibilitySettings` | `Accessibility` | `Open(ACCESSIBILITY_SETTINGS)` |
| `Accessibility` | `WindowClosed` | `Closed` | none |
| any | `Terminate` | `Closed` | `OnboardingView::Closed` if open |

```rust
pub enum Onboarding {
    Closed,
    Accessibility,
}
```

**Invariants.** `Onboarding` never owns asynchronous requests and never enters `Phase::Busy`.

---

## M3 Enablement

**Code.** `crates/gary-wm-core/src/lifecycle.rs` (`Enablement`, `Since`).

```rust
pub enum Since { Launch, At(WallTime) }
pub enum Enablement { Enabled(Since), Disabled }
```

Turning on from `Disabled` sets `Enabled(Since::At(wall))`; turning off sets `Disabled`. On every
`set_enabled`, the root updates hotkeys, updates the frame write gate (`M4`), updates coordinator
tiling state, reconciles displays and virtual workspaces on rising edges after startup, and triggers
recovery restore (unparking any parked windows) when disabling after startup.

---

## M4 Write gate (frame permits)

**Code.** `crates/gary-wm-core/src/frames/mod.rs` (`Frames::gate`), `crates/gary-wm-core/src/root/mod.rs` (`Wm::desired_write_state`), `gary-wm-frames` (`FrameWrites`, `WriteState`).

Derived directly from single sources of truth (`enablement.is_enabled()`, `coordinator.overview_active()`, `sleep_wake.is_layout_suspended()`):
- `!enabled` -> `WriteState::Restoration`
- `overview || suspended` -> `WriteState::Overview`
- otherwise -> `WriteState::Layout`

Every state transition advances `FrameWrites` to a new `Permit`, emits `Effect::FrameGate(writes)`,
and cancels pending `gary-wm-frames` work via `Request::Frames(FrameRequest::Cancel)`. Frame passes
carry the active `Permit`, and the driver re-checks the gate before every AX write.

---

## M5 Overview (Mission Control / Show Desktop) and the dirty layout queue

**Code.** `crates/gary-wm-core/src/coordinator/mod.rs` (`OverviewState`, `FlushMode`, `OVERVIEW_LEVEL`, `SHOW_DESKTOP_LEVEL`, `OVERVIEW_EXIT_SETTLE`, `pending_flush`).

```rust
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

Dirty workspaces are tracked in one `pending_flush: BTreeMap<WorkspaceNumber, FlushMode>` (where
`Snap` monotonically overrides `Animate`). Detection checks `WindowTable` for an ordered-in
`WindowManager` or `Dock` window at level 19 (Mission Control) or level 18 (Show Desktop) matching a
display's dimensions. Opening transitions `Closed -> Open` (cancelling active drags, switching the
write gate to `Overview`, clearing covers, and hiding borders). When the overlay disappears,
`Open -> Settling(tok)` holds layout paused and covers cleared for `OVERVIEW_EXIT_SETTLE` (350 ms via
`TimerKind::OverviewSettle`); re-opening during `Settling` cancels the timer and returns to `Open`.
Firing `OverviewSettle(tok)` transitions to `Closed`, upgrading pending flushes to `FlushMode::Snap`,
re-asserting parking/unparking, and restoring borders and covers.

---

## M6 Display model and focus override

**Code.** `crates/gary-wm-core/src/displays.rs` (`DisplayModel`, `FocusedBy`, `FocusLookup`).

```rust
pub enum FocusedBy { Window, Display(DisplayUuid) }
```

`DisplayModel` maintains connected displays, read-only native Space snapshots (used to detect
`SpaceKind::Fullscreen` per display), and focus override. `FocusedBy::Display(uuid)` clears
automatically if that display disconnects.

---

## M7 Window table and move settling

**Code.** `crates/gary-wm-core/src/windows.rs` (`WindowTable`, `Window`, `WindowEvent`).

Tracks all live non-own windows, emits `Effect::WatchWindows` whenever the window set changes, and
re-reads moved/resized windows after a 100 ms `MoveSettle(id)` timer. `WindowDestroy` triggers a
`window()` check so Space departures are distinguished from actual window closes. Under
`RetirePolicy::PauseInaccessible` (active during `M28` sleep/wake suspension and 30 s post-wake /
wall-gap grace), rescans and transient `Ok(None)` refreshes do not retire windows whose owning app is
still alive, while explicit `WindowClose` and terminated apps still retire cleanly.

**Invariants.** No table entry belongs to `os.own_pid()`; `MoveSettle` tokens belong to live table
entries; `last_watch` matches the keys of the table at the end of `Wm::step`.

---

## M8 / M9 Tracking (classification, placement, tabs, synchronous adoption)

**Code.** `crates/gary-wm-core/src/coordinator/tracking.rs` (`Tracked`, `Classifier`), `crates/gary-wm-core/src/coordinator/tabs.rs` (`Departing`, `TabEligibility`, `Tile`).

```rust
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
    Held { host: WindowId, release: Token, settle_cycles: u8 },
    Tiled { workspace: WorkspaceNumber, departing: Option<Departing>, tabs: TabEligibility },
}
pub enum Tracked {
    Classifying { request: RequestId, deadline: Option<Instant>, floating: Option<bool>, adopt: Option<DisplayUuid>, tabs: TabEligibility },
    Settling { deadline: Instant, floating: Option<bool>, retry: Option<Token>, adopt: Option<DisplayUuid>, tabs: TabEligibility },
    Floating { tabs: TabEligibility },
    Tiling(Tile),
}
```

New normal windows issue an asynchronous `AxOp::Classify` request. Unsettled non-resizable normal
windows retry every 200 ms (`ClassifyRetry`) up to `SETTLE_LIMIT` (1 s). Sticky and PiP windows
(`is_window_sticky`, `com.apple.pipagent`, or Firefox/Zen with `is_minimize_disabled`) are kept
floating and excluded from parking across workspace switches. Before user rules are evaluated, windows
arriving over an existing tiled frame of the same pid (within 2.0 pt) are detected as native tab
candidates and held in `Tile::Held` for `TAB_HANDOFF_SETTLE` (1 s via `TabRelease`), preventing
`[[rules]]` (`move-window-to-workspace` / `layout floating`) from hijacking native tab switches; if
the hold expires without host departure, the window is re-classified with `TabEligibility::Standalone`
so rules still apply and it can never subsequently hijack another host's tile (`Tile::Held` omits
`TabEligibility`, making held + standalone unrepresentable). Replacement candidates are cross-checked
against `os.window_list(ListScope::All)`. Ghostty (`com.mitchellh.ghostty`) uses
`GHOSTTY_SETTLE_CYCLES` (3) settle cycles on `Tile::Held` and `Departing`, and Arc
(`company.thebrowser.Browser`) is included in `TITLE_BAR_OPTIONAL`. Disabling tiling aborts active
`Settling` states and cancels their timers.

---

## M10 / M15 (folded or removed slots)

M10 (async border facts retry) is unified into `Classifier` updates in M8/M9 (`coordinator/tracking.rs`).
M15 (`focus-follows-mouse`) is not part of Gary WM; numbering below stays stable.

---

## M18 Trackpad workspace swipe recognizer and transition compositor

**Code.** `crates/gary-wm-core/src/swipe/mod.rs` (`SwipeRecognizer`, `SwipeState`, `SwipeEvent`),
`crates/gary-wm-core/src/swipe_transition.rs` (`SwipeTransition`, `TransitionState`, `TransitionEvent`),
`crates/gary-wm/src/swipe_tap.rs` (`SwipeTap`), `crates/gary-wm/src/swipe_compositor.rs` (`SwipeCompositor`).

1. **`SwipeRecognizer`**: per-device (`BTreeMap<SwipeDeviceId, SwipeState>`) explicit state machine
   fed by a main-thread `ListenOnly` HID `CGEventTap` on `EventKind::Gesture` (type 29) decoded via
   `NSEvent::allTouches`:
   - **Idle** (device absent): no active gesture.
   - **Tracking**: anchors each active non-resting touch by `SwipeTouchId`; filters stationary
     bottom-edge palms, rejects `> config.fingers` non-palm contacts, enforces per-frame teleport
     bounds and vertical scroll suppression, and requires coherent horizontal travel.
   - **Engaged** (interactive animated mode): streams continuous `Move` deltas and EMA velocity
     until fingers lift (`Release`) or disqualify (`Cancel`).
   - **Triggered** (instant fallback mode): emits one `SwipeDir::{Prev, Next}` and latches until
     lift, cancel, or `TimerKind::SwipeTimeout` (250 ms).
   - **Suppressed**: latches until lift when disqualified or blocked during drags, Mission Control,
     sleep, or disabled tiling.
2. **`SwipeTransition`**: explicit 120fps GPU-curtain state machine (`Idle`, `Capturing`, `Dragging`,
   `Settling`, `Cancelling`) driving a `CALayer` overlay (`NSWindowSharingNone`) with logarithmic
   boundary rubber-banding, critically damped spring physics, mid-flight re-grab during `Cancelling`,
   hidden AX pre-commit during `Settling`, and hard timeout caps (`CAPTURE_TIMEOUT`,
   `PRE_COMMIT_DEADLINE`, `MAX_SETTLE_DURATION`) so the overlay can never remain stuck on screen.

Both reset cleanly on `PowerEvent` (sleep/wake/lock), `ScreenParametersChanged`, `Event::SwipeTapDisabled`,
external workspace switches, disable, and quit.

---

## M11 Drag and drop placeholders

**Code.** `crates/gary-wm-core/src/coordinator/drag.rs` (`Drag`, `DragState`).

```rust
pub(crate) enum DragState {
    #[default]
    Idle,
    Active {
        window: WindowId,
        start: Rect,
        placeholders: PlaceholderView,
        polls: BTreeSet<Token>,
    },
}
```

When tiling is enabled and overview is closed, moving or resizing a tiled window while the left mouse
button is held enters `DragState::Active`, arms a 50 ms `DragPoll` timer, and updates
`Effect::Placeholders` (`PlaceholderView::Shown` / `Hidden`). On pointer release, moved window
edges resize the tile and center moves over another tile swap windows. Removal, float, unmap,
overview open, or disable cancels the drag, cancels its `DragPoll` timers, and hides placeholders.

---

## M12-M14 Focus claim, sync debounce, and refocus repair

**Code.** `crates/gary-wm-core/src/focus.rs` (`FocusTracker`, `Repair`, `Check`).

- **M12 Focus claim:** `focus(id)` records a 500 ms monotonic `Instant` claim deadline so transient OS
  focus lag does not clobber a pending focus switch and wall-clock steps (NTP/DST) never affect claims.
- **M13 Sync debounce:** front-app/reorder events arm a 20 ms `FocusSync` debounce timer before syncing
  focused window state.
- **M14 Refocus repair:** when a focused tiled window closes or departs, `Repair` captures input
  counters (`InputCounters`) and arms a 150 ms `RefocusCheck` (or waits for `TabRelease`); if no user
  keyboard/mouse activity occurred, focus moves to the workspace successor or desktop.

---

## M16 Activation follower and M17 Direct switch gate

**Code.** `crates/gary-wm-core/src/follow/` (`mod.rs`, `state.rs`: `Follower`, `FollowPhase`, `SwitchOrigin`, `LoopGuard`, `TrackedFront`, `GraceFollow`, `PendingFollow`, `DirectSwitch`).

```rust
pub(crate) enum FollowPhase {
    Idle,
    Grace(GraceFollow),
    Polling(PendingFollow),
}
pub(crate) enum SwitchOrigin {
    None,
    ArrivalPending { at: Instant, display: Option<DisplayUuid> },
    Settled { at: Instant, display: Option<DisplayUuid> },
}
pub(crate) enum LoopGuard {
    Watching { recent: Vec<(Instant, String)> },
    Paused { until: Instant },
}
```

`Follower` monitors app activations when `follow-app-activation` is enabled. Activations are ignored
immediately when Finder's desktop wallpaper is focused (`os.is_desktop_focused`), when another process
holds SkyLight keyboard focus (`os.key_focus_pid`, such as Spotlight or Raycast), when a non-direct
activation arrives within `POST_PARK_STALE_FOCUS` (750 ms) after parking that process's window, or
when macOS auto-activates a hidden/parked sibling of the same PID within `SIBLING_HANDOFF` (1,500 ms)
of a window close. Post-destroy auto-activation of another app is guarded for `GONE_WINDOW` (2 s).
`SwitchOrigin` tracks arrival suppression (`ArrivalPending -> Settled`) and bounce suppression
(`SAME_DISPLAY_BOUNCE` = 200 ms, `CROSS_DISPLAY_BOUNCE` = 1,000 ms). `FollowPhase` transitions
explicitly between `Idle`, `Grace` (250 ms via `FollowGrace`), and `Polling` (every 250 ms via
`FollowPoll` up to `PENDING_FOLLOW_WINDOW` = 1,750 ms), cancelling the prior timer immediately on
superseding activations, own workspace switches, or overview/sleep clear. `LoopGuard` transitions
`Watching -> Paused` for 5 s after four follows within 3 s and returns to `Watching` once the pause
expires. When the target window sits on a hidden virtual workspace, `Follower` calls `show_workspace`
synchronously and focuses the window immediately.

`DirectSwitch` (`M17`) records `AppSwitcherCommitted` and synchronous Dock-hit `LeftMouseUp`
timestamps directly without a zero-delay timer bounce, expiring after 350 ms and ignoring Dock clicks
for Finder.

---

## M19 (retired)

M19 (native Dock-swipe Space switcher) was removed with the cutover to virtual workspaces (`M25`, `M26`).

---

## M20 Frame passes, M20b Animator, and driver phases

**Code.** `crates/gary-wm-core/src/frames/mod.rs` (`Frames`, `DisplayLinkState`, `MinimumsLoad`, `Running`, `InFlight`) and `crates/gary-wm-frames/src/driver/mod.rs` (`DriverPhase`).

```rust
pub(crate) enum DisplayLinkState { Idle, Started }
pub(crate) enum MinimumsLoad { Unstarted, Loading(RequestId), Loaded }
// In gary-wm-frames::driver:
pub(crate) enum DriverPhase { Running, Poisoned, Shutdown { poisoned: bool } }
```

When animations are enabled (`!reduce_motion`, duration > 0, not snapped), `Frames` requests the
display link (`DisplayLinkState::Started`), steps springs immediately using `AnimationClock` and
`screen_refresh_interval()`, glides on each `Event::DisplayFrame` until settled (with a 2 s
`AnimatorWatchdog`), and writes final passes gated by `FrameWrites`. `MinimumsLoad` tracks async
loading of persisted per-app minimum sizes. Outside the core, `DriverPhase` ensures a panicking I/O
or callback worker poisons further writes without hanging callers, and `shutdown` exits settle waits
cleanly.

---

## M21-M22 Borders

**Code.** `crates/gary-wm-core/src/borders.rs` (`Borders`, `BorderWindow`, `Pending`, `Active`).

```rust
pub enum BorderWindow {
    Uncreated,
    Creating { request: RequestId, scale: f64 },
    Failed { scale: f64 },
    Hidden { border: CreatedBorder, scale: f64, drawn: Option<Look> },
    Shown { border: CreatedBorder, scale: f64, drawn: Look },
}
```

Accumulates pending border changes (`refocus`, `all`, `ids`, `moved`) and flushes once directly at
the end of `Wm::settle` after `flush()` and `sync_covers()` (with a 20 ms `BorderRefocus` debounce on
focus/reorder/workspace changes), creating a GPU border panel window asynchronously and updating or hiding it
when windows are parked on hidden virtual workspaces, resize, restyle via themes, or enter Overview.

---

## M23 Hotkeys (`Keymap`) and app switcher

**Code.** `crates/gary-wm-core/src/hotkeys.rs` (`Hotkeys`, `Keymap`, `TapMode`, `Enabled`, `AppSwitcher`).

```rust
pub enum TapMode {
    Settled(String),
    Predicted { mode: String, outstanding: NonZeroU32 },
}
pub enum AppSwitcher { Inactive, Active }
```

Matches hotkey presses on the tap thread against loaded mode bindings, predicts mode transitions for
burst typing, tracks `Cmd-Tab` state to emit `AppSwitcherCommitted`, and reconciles against the core
reported mode after each dispatched batch.

---

## M24 Hooks, triggers, and M24b Config reload

**Code.** `crates/gary-wm-core/src/hooks.rs` (`Hooks`), `crates/gary-wm-core/src/theme.rs` (`Theme`), `crates/gary-wm-core/src/root/mod.rs` (`Blocker::Reload`).

- **M24 Hooks & triggers:** `HookFocus` and `HookDisplayFocus` 50 ms debounces, `WorkspaceHooks`
  tracking per-display `GARY_WM_WORKSPACE`/`GARY_WM_PREV_WORKSPACE`, `theme-changed` notifications, and
  trigger execution bounded at `TRIGGER_CHAIN_LIMIT` (8) depth and `TRIGGER_STEP_LIMIT` (64) per
  step, emitting `Effect::Notice` for socket subscribers alongside `Spawn` hook commands.
- **M24b Config reload:** Reads config at launch (`Launched`), via filesystem watcher (`ConfigChanged`
  including `palette.toml`, `theme.json`, and `insets.json`), or via `reload-config` (`BusyOwner::Reload`). Errors
  preserve the active config and report diagnostics in status/menu/CLI replies.

---

## M25 Virtual workspaces and M26 Window parking

- **M25 `VirtualWorkspaces`** (`crates/gary-wm-core/src/virtual_ws/`): Owns display-to-workspace
  assignments (`1..=workspaces`), active workspace per display, window-to-workspace membership,
  `last_focused_workspace` for `workspace-back-and-forth`, disconnected display orphan history
  (preserved across transient 0-display KVM/clamshell glitches), per-display primary native
  `SpaceKind::User` `home_space` tracking, and explicit `DisplaySuspension::{None, Fullscreen,
  NonPrimarySpace}` suspension (suspending virtual workspaces on both native fullscreen and secondary
  native Desktop Spaces). Switching (`switch`), stepping (`step_on_display`), moving windows
  (`move_window`), and display topology reconciliation (`reconcile_displays`) are synchronous, pure
  transitions returning deltas (`show`, `park`, `newly_visible`, `newly_hidden`).
- **M26 `ParkTable` and planner** (`crates/gary-wm-core/src/parking.rs`): Plans off-screen parking
  coordinates per window (`plan_park`) using `max(server, known)` window dimensions, picking the
  minimal-bleed corner or bottom-edge fallback across all connected displays and breaking equal-bleed
  ties away from fixed Dock edges (`inset > 4.0 pt`). `is_parked_at` accepts upward AppKit Y-clamping
  on both side corners and `BottomEdge` (within `COVER_HEIGHT`). Computes corner sliver cover strips
  (`active_cover_rects` -> `Effect::Covers`), orders parking passes back-to-front
  (`order_back_to_front`), and tracks each window through `Visible -> Settling -> Parked -> Restoring
  -> Visible` (plus `RestoreStalled` and `Exempt`). `Restoring` retries up to `RESTORE_MAX_RETRIES`
  (3) times at `RESTORE_RETRY_INTERVAL` (1 s via `TimerKind::ParkRestoreRetry`, suspended while
  `layout_paused()`) before emitting `ParkAction::Abandoned` and entering `RestoreStalled { target }`,
  stopping 1 s retries while letting periodic `TilerScan` (`ParkEvent::RetryStalled`), workspace
  switches, or `retile` rescue the window once an unresponsive app recovers. Parking cancels in-flight
  spring animations for parked windows and ignores stale `FramePass` completions via `LatestPasses`.
  During `Parked`, external moves back on-screen trigger re-parking (`WritePark`); after 3 fight-back
  strikes outside the repeat-exemption window, `ParkTable` emits `RehomeToVisible` (which also
  restores floating windows on-screen).
- **M27 `ModalRescue`** (`crates/gary-wm-core/src/modal_rescue.rs`): Tracks recently restored or
  rescued windows (`RECENT_RESTORE_WINDOW` = 5 s) and scans `ListScope::All` on window create, update,
  and unhide events while tiling is enabled and overview is closed. Any window on layer `0`, `3`, or
  `8` with `alpha > 0.0` owned by a PID with parked windows (and not itself parked or recently
  restored) whose center is outside all displays and whose overlap with every display is `<= 2.0` pt
  is verified via `os.is_rescuable_modal(pid, wid)` before centering onto the active display's visible
  area via `AxOp::SetPosition`.
- **M28 `SleepWake` and `LogoutGuard`** (`crates/gary-wm-core/src/power.rs`):
  - `SleepWake` tracks `Awake { grace_until }`, `Suspended { reasons }` (non-empty `BTreeSet<SuspensionReason>`
    covering `SystemSleep`, `DisplaysAsleep`, `SessionInactive`, `ScreenLocked`), and
    `SettlingWake { last_match, ax_canary_passed }`. Entering `Suspended` emits `SuspendLayout`
    (revoking the layout write permit, stopping animations/drags, and clearing corner covers).
    Clearing the final reason enters `SettlingWake` and polls `TimerKind::WakeSettle` every 250 ms
    (`WAKE_TOPOLOGY_SETTLE_POLL`) until `WAKE_TOPOLOGY_REQUIRED_MATCHES` (2) consecutive identical
    non-empty awake `TopologySignature`s AND `os.ax_canary() == true` are observed, then emits
    `ResumeAndReassertParked` (releasing the gate, reconciling windows/displays, re-parking any
    hidden windows that drifted during sleep, flushing visible layouts, and restoring covers) while
    arming a 30 s `INACCESSIBLE_GRACE` window. Unobserved wall-clock jumps exceeding 30 s while
    `Awake` also extend `grace_until` via `note_time_gap`.
  - `LogoutGuard` tracks distinct terminated PIDs within `LOGOUT_BURST_WINDOW` (30 s); once
    `LOGOUT_BURST_APPS` (3) distinct apps terminate in the window, it enters
    `LogoutState::BurstDetected { since }`, cancelling pending journal saves and freezing destructive
    recovery journal updates until either an explicit user command (`reset()`) or 30 s expiry
    (`expire()`) restores `LogoutState::Normal` and resumes journal saving.

---

## M29 Status item, menu, and tiler scan

**Code.** `crates/gary-wm-core/src/ui.rs` (`Ui`).

Computes `StatusView` (title, `status_item` visibility, disabled appearance, error `!` marker) on
0.5 s `StatusRefresh` ticks and state changes, builds `MenuModel` on `MenuOpened`, and drives the
5 s `TilerScan` tick (competing-tiler process scan, `TableInput::ReconcileDrift` self-healing for
dropped SkyLight notifications, live-frame `probe_stalled_restores`, and `probe_skipped_frames`).

---

## M30-M31 Recovery journal and restore

**Code.** `crates/gary-wm-core/src/recovery/` (`mod.rs`, `restore.rs`, `codec.rs`; `Recovery`, `Mode`, `Phase::{Unstarted, Loading, LoadingForRestore, Started}`, `Run`, `Restore`).

Records each managed window's original on-screen frame, current virtual workspace (`workspace`),
per-display `activeWorkspaces`, and `bootSessionUUID` to `journal.json` (0.5 s `JournalSave` debounce,
plus an immediate un-debounced pre-park write-ahead `FileOp::Write` emitted before
`park_workspace_windows` moves any window off-screen; tracks journal write errors cleanly without
panicking; skips parked/settling frames so parked coordinates never overwrite pre-tiling frames, and
tolerates legacy `spaceID` fields). On startup, journals from a different `bootSessionUUID` are
ignored, corrupt files are salvaged entry-by-entry (`salvage_journal`) while quarantining raw bytes to
`journal.corrupt.json`, matching-boot journals restore saved `activeWorkspaces` and per-window
workspace assignments across restarts/upgrades, and any live normal window stranded off-screen or at
parked coordinates on a visible workspace is auto-rescued. On disable (`enable off`), quit, or
`recover`, `Recovery` unparks any parked windows in `ParkTable` and restores every journaled window's
original frame directly inside `BusyOwner::Restore` under the `Restoration` write-gate permit (`M4`)
with differentiated answer timeouts (`PAUSE_ANSWER_TIMEOUT` = 10 s, `QUIT_ANSWER_TIMEOUT` = 15 s),
confirming arrival via both `FrameResult` and `os.window_list(ListScope::All)` within
`RESTORE_CONFIRM_TOLERANCE` (64 pt). A `SIGKILL`-safe child watchdog
(`gary-wm-daemon --recover-parked <journal_path>`) rescues parked windows in parallel per PID if the
daemon exits without signalling clean shutdown.

---

## M32-M35 Shell runtime, command runs, and signal termination

- **M32 Shell facilities** (`crates/gary-wm`): `DockPidCache`, `EventSubscription`, and `Lanes` stay
  in `platform/`.
- **M33 Command runs** (`crates/gary-wm-core/src/commands/`): `Commands` handles asynchronous
  `list-windows` title reads inside `BusyOwner::CommandRun`. Workspace switches and window moves run
  synchronously via `VirtualWorkspaces` and `ParkTable`.
- **M34 Close-fade watch (`CloseWatch`)** (`crates/gary-wm-core/src/close_watch.rs`,
  `crates/gary-wm-core/src/root/close_watch.rs`): `CloseWatchState::{Idle, Active { windows,
  poll_token }}` with per-window `WindowCloseState::{Watching, Fading, Closing}`. Armed only on
  close-capable inputs (`Event::CloseHint(Window | App)` for `Cmd+W`, `Cmd+Q`, `Ctrl+D`, `Return`,
  or `Event::LeftMouseUp` in a visible window's top-left `84 x 42` pt titlebar zone) with zero idle
  CPU when `Idle`. Polls `WindowServer::window_alpha` (`SLSGetWindowAlpha`) every 16 ms up to
  400 ms: hides the border immediately when alpha drops below `0.98 * baseline` (`Fading`), commits
  early untile, sibling retile, and focus repair when alpha drops monotonically to `<= 0.60 *
  baseline` or `<= 0.05` (`Closing`), recovers cleanly (`RestoreBorder` / `AbortClose`) if alpha
  returns `>= 0.95 * baseline`, reconciles on 800 ms `CloseTimedOut`, and resets on disable,
  sleep/lock, or Mission Control.
- **M35 Termination by signal** (`crates/gary-wm`): `SIGTERM`/`SIGINT` maps into
  `Event::TerminateRequested(TerminateCause::Signal)` for clean journal restore.

---

## Summary table

| # | Machine | Rust owner |
|---|---|---|
| M0 | Root dispatch and Busy | `root/mod.rs` |
| M1 | Lifecycle | `lifecycle.rs` |
| M2 | Onboarding | `lifecycle.rs` |
| M3 | Enablement | `lifecycle.rs` |
| M4 | Write gate | `frames/mod.rs`, `gary-wm-frames` |
| M5 | Overview and dirty queue | `coordinator/mod.rs` |
| M6 | Display model / focus override | `displays.rs` |
| M7 | Window table / move settle | `windows.rs` |
| M8-M9 | Tracking (classify / tabs / sync adopt) | `coordinator/tracking.rs`, `coordinator/tabs.rs` |
| M11 | Drag / placeholders | `coordinator/drag.rs` |
| M12-M14 | Focus claim / sync debounce / refocus | `focus.rs` |
| M16-M17 | Activation follower / direct switch gate | `follow/` |
| M20, M20b | Frame passes / animator / driver phase | `frames/mod.rs`, `gary-wm-frames` |
| M21-M22 | Borders | `borders.rs` |
| M23 | Hotkeys / app switcher | `hotkeys.rs` |
| M24, M24b | Hooks / triggers / config reload | `hooks.rs`, `theme.rs`, `root/` |
| M25 | Virtual workspaces | `virtual_ws/` |
| M26 | Window parking (`ParkTable`) | `parking.rs` |
| M27 | Off-screen modal rescue (`ModalRescue`) | `modal_rescue.rs` |
| M28 | Sleep/wake suspension & logout guard (`SleepWake`, `LogoutGuard`) | `power.rs` |
| M29 | Status item / menu / tilers | `ui.rs` |
| M30-M31 | Journal / restore | `recovery/` |
| M32 | Dock pid, event subscription, platform lanes | `crates/gary-wm/src/platform/` |
| M33 | Command runs | `commands/` |
| M34 | Close-fade watch (`CloseWatch`) | `close_watch.rs`, `root/close_watch.rs` |
| M35 | Signals | `crates/gary-wm` -> M1 |
