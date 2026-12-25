# Events and effects

All input to the core is one `Input`; all output is a `Vec<Effect>`. Types live in
`pkg/carapace/core/event.blood` and `pkg/carapace/core/effect.blood`.

```blood
pub struct Input {
	pub now: Instant,
	pub wall: WallTime,
	pub event: Event,
}

pub fn Wm.step(mut wm: Wm, input: Input) -> Vec<Effect> needs { Observe }
```

## Event (30 variants)

| # | Variant | Source | Thread |
|---|---|---|---|
| 1 | `Launched(LaunchInfo)` | `applicationDidFinishLaunching` (`config_path`, `socket_path`, `config`, `support_directory`, `journal_path`, `window_server_events`, `appearance`) | main |
| 2 | `TerminateRequested(TerminateCause)` | `applicationWillTerminate`, SIGTERM or SIGINT, menu Quit, `carapace quit` | main or signal to main |
| 3 | `WindowServer(SkyEvent)` | SkyLight event subscription callback | SkyLight to main |
| 4 | `AppActivated(Pid)` | `didActivateApplicationNotification` | main |
| 5 | `AppHidden(Pid)` | `didHideApplicationNotification` | main |
| 6 | `AppUnhidden(Pid)` | `didUnhideApplicationNotification` | main |
| 7 | `AppLaunched(Pid)` | `didLaunchApplicationNotification` | main |
| 8 | `AppTerminated(Pid)` | `didTerminateApplicationNotification` | main |
| 9 | `ActiveSpaceChanged` | `activeSpaceDidChangeNotification` | main |
| 10 | `ScreenParametersChanged` | `didChangeScreenParametersNotification` | main |
| 11 | `Power(PowerEvent)` | `PowerObserver` (`NSWorkspace` sleep, wake, screens, and session plus `NSDistributedNotificationCenter` screen lock and unlock) | main |
| 12 | `HotkeyMatched { commands: Vec<str> }` | Hotkey tap matched a binding in `[bindings]`; commands parsed at run time | tap to main |
| 13 | `CloseHint(CloseHintKind)` | Non-swallowed close-capable key (`Cmd+W`, `Cmd+Q`, `Ctrl+D`, `Return`) arms `CloseWatch` (`Window` or `App` scope) | tap to main |
| 14 | `AppSwitcherCommitted` | Cmd-Tab committed in hotkey tap | tap to main |
| 15 | `LeftMouseUp { at }` | Left mouse up in event tap | tap to main |
| 16 | `TapStarted { running }` | Hotkey tap startup result | main |
| 17 | `SwipeFrame { device, touches }` | Trackpad gesture frame (`CGEvent` type 29 to `NSEvent.allTouches`) when `[swipe] enabled = true` | main |
| 18 | `SwipeTapDisabled` | Gesture tap disabled by timeout or user input (tap auto-re-enables, core resets recognizer) | main |
| 19 | `WorkspaceCaptured { id, ok }` | Async `ScreenCaptureKit` workspace snapshot finished for an animated swipe | capture to main |
| 20 | `DisplayFrame { timestamp, duration }` | `CADisplayLink` frame tick | main |
| 21 | `Command { id, origin, line: str }` | Socket client, menu item, hook, or rule (`recover` handled directly for Socket and Menu) | socket to main |
| 22 | `MenuOpened` | `menuNeedsUpdate`; answered in the same step by `Effect.Menu(MenuModel)` | main |
| 23 | `MenuChosen(MenuItemId)` | Menu item selected | main |
| 24 | `Onboarding(OnboardingAction)` | Onboarding controls (`OpenAccessibilitySettings`, `WindowClosed`) | main |
| 25 | `ConfigChanged(Result<Config, Error>)` | File watcher on `carapace.toml` reload | watcher to main |
| 26 | `Appearance(AppearanceSample)` | System appearance, accent color, or Increase Contrast change | main |
| 27 | `SocketFailed(str)` | Socket bind or listen error | main |
| 28 | `NotificationsDropped { dropped }` | `carapace.macos` SkyLight event queue overflow; core re-reads displays and window state | main |
| 29 | `Timer(TimerId)` | Run loop timer expiry | main |
| 30 | `Completed(Completion)` | Asynchronous request answer (`ports.md`) | worker to main |

Commands cross the boundary as text from the socket, menu, hooks, rules, and bindings so the root
can format parse errors consistently. Shell-only CLI commands (`carapace debug events`,
`carapace doctor`) execute in the CLI or daemon command handler without entering `Wm.step`.

### SkyEvent

```blood
pub struct SkyEvent {
	pub kind: SkyKind,
	pub window: Option<carapace.types.WindowId>,
	pub pid: Option<carapace.types.Pid>,
	pub space: Option<carapace.types.SpaceId>,
}
```

| `SkyKind` | Meaning | Watched | Payload |
|---|---|---|---|
| `WindowUpdate` | WindowServer re-announces a window, or internal table refresh | yes | window, owner |
| `WindowClose` | Window closed | yes | window, owner (optional) |
| `WindowMove` | Window moved (including drag frames) | yes | window only |
| `WindowResize` | Window resized | yes | window, owner |
| `WindowReorder` | Stacking order changed | yes | window, owner |
| `WindowLevel` | Window level changed | yes | window, owner |
| `WindowUnhide` | Window ordered in (shown, unminimized, app unhidden) | yes | window, owner |
| `WindowHide` | Window ordered out (hidden, minimized, app hidden) | yes | window, owner |
| `WindowTitle` | Window title changed | yes | window, owner |
| `WindowCreate` | Window appeared on a Space (created or moved onto Space) | no | window, owner, Space |
| `WindowDestroy` | Window left a Space (closed or moved to another Space; re-read `window()` to distinguish) | no | window, owner (optional), Space |
| `SpaceCreated` | Space created | no | Space |
| `SpaceDestroyed` | Space destroyed | no | Space |
| `SpaceChange` | A display's current Space changed (re-read `Displays`) | no | none |
| `FrontApp` | Frontmost application changed | no | owner |

Watched kinds arrive only for windows in the latest `Effect.WatchWindows` set
(`SkyKind.watched(kind)`).

### Completion (9 variants)

All slow or off-main operations complete asynchronously with an event:

```blood
pub enum Completion {
	Ax { id: RequestId, result: Result<AxReply, AxError> },
	Focused { id: RequestId, error: Option<AxError> },
	FramePass {
		id: RequestId,
		results: Vec<carapace.frames.FrameResult>,
		minimums: Vec<(carapace.types.WindowId, Option<carapace.types.Size>)>,
	},
	FrameProgress { id: RequestId, results: Vec<carapace.frames.FrameResult> },
	ConfigLoaded { id: RequestId, result: Result<carapace.config.Config, carapace.config.Error> },
	BorderCreated { id: RequestId, border: Option<CreatedBorder> },
	Spawned { id: RequestId, result: Result<carapace.types.Pid, SpawnError> },
	File { id: RequestId, result: Result<FileReply, FileError> },
	OtherTilers { id: RequestId, names: Vec<str> },
}

pub fn Completion.id(c: Completion) -> RequestId
pub fn Completion.is_partial(c: Completion) -> bool
```

## Ordering and coalescing rules

1. **One queue.** The shell delivers every input on the main thread in arrival order. Cross-thread
   inputs (taps, socket, workers, watcher) are enqueued FIFO behind already-queued main inputs.
2. **No coalescing in the shell.** Coalescing lives inside core state machines (same-step border
   flush in `Wm.settle`, focus sync debounce, hook debounces), never by dropping inputs in the shell.
3. **No synchronous verdicts.** The hotkey tap judges presses on its own thread from
   `Effect.Hotkeys`; no event handler reads `step`'s effects before returning.
4. **Observer order.** The root (`root.blood`) routes each event across machines in a fixed
   order (`wiring.md`).
5. **Busy** (`state-machines.md` M0): while an exclusive operation runs, unrelated inputs queue in
   arrival order and replay when the operation ends (at the completion timestamp). `DisplayFrame` is
   dropped while busy because a stale frame tick is worthless later.
6. **Stale timers and completions** are ignored by token or id mismatch.
7. **Zero-delay timers** run after inputs already queued, before later ones.
8. **Replies.** Every `Event.Command` in every lifecycle state receives one `Effect.Reply` in
   arrival order. Commands queued when quitting receive `Error("carapace is quitting")` before
   `Effect.Exit`. Commands before `Launched` or after `Exit` receive `Reply.Closed`.
9. **After `Exit`**, only `Reply { id, reply: .Closed }` is emitted for incoming commands.

## Effect (25 variants)

```blood
pub enum Effect {
	Request(Request),                  // ports.md tier 2
	Timer(TimerCommand),               // Arm { id, after } or Cancel(id)
	Log(LogLine),                      // { level, message, stamp: .Plain | .TimeOfDay }
	StartHotkeyTap,                    // answered by TapStarted
	Hotkeys(KeymapCommand),            // Load, SetEnabled
	SwipeTap(bool),                    // enable or disable ListenOnly trackpad gesture tap
	SwipeOverlay(SwipeOverlayCommand), // show, update, or hide 120fps CALayer swipe curtain
	CaptureWorkspace { .. },           // async ScreenCaptureKit snapshot of a workspace viewport
	ClearSwipeSnapshots,               // release cached workspace swipe snapshots
	RequestScreenCaptureAccess,        // one-shot prompt when animated swipe lacks Screen Recording
	WatchWindows(Vec<carapace.types.WindowId>),
	Status(StatusView),
	Menu(MenuModel),                   // status menu built for MenuOpened
	Placeholders(PlaceholderView),
	Covers(Vec<CoverPlacement>),       // corner sliver covers for parked windows
	DisplayLink(LinkCommand),          // Start, Stop, or Drop
	Reply { id: CommandId, reply: Reply },
	FrameGate(carapace.frames.FrameWrites),
	FramePasses(carapace.frames.LatestPasses),
	Onboarding(OnboardingView),        // Closed or Accessibility
	Open(str),                         // NSWorkspace.open URL or file path
	LoginItem(bool),
	Beep,
	Exit,
	Notice(Notice),                    // event notice for subscribers
}
```

`MenuModel { entries: Vec<MenuEntry> }` builds the menu structure synchronously on `MenuOpened`. A
`MenuChosen(id)` whose id is not in the latest `MenuModel` is ignored. The shell starts its frame
driver with `FrameWrites.new()` (`Layout`).

## TimerKind (24 kinds)

`Later`, `TrustPoll`, `MoveSettle(WindowId)`, `ClassifyRetry(WindowId)`, `TabRelease(WindowId)`,
`DragPoll`, `FocusSync`, `RefocusCheck`, `FollowGrace`, `FollowPoll`, `AnimatorWatchdog`,
`BorderRefocus`, `HookFocus`, `HookDisplayFocus`, `JournalSave`, `RestorePoll`,
`StatusRefresh`, `TilerScan`, `WakeSettle`, `OverviewSettle`, `ParkRestoreRetry(WindowId)`,
`SwipeTimeout`, `SwipeTransitionTimeout`, `CloseWatch`.
