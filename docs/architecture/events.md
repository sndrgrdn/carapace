# Events and effects

All input to the core is one `Input`; all output is a `Vec<Effect>`. Types live in
`crates/gary-wm-core/src/event.rs` and `effect.rs`.

```rust
pub struct Input { pub now: Instant, pub wall: WallTime, pub event: Event }
pub fn step(&mut self, input: Input, os: &dyn Observe) -> Vec<Effect>   // root::Wm
```

## Event (30 variants)

| # | Variant | Source | Thread |
|---|---|---|---|
| 1 | `Launched(Box<LaunchInfo>)` | `applicationDidFinishLaunching` (`config_path`, `socket_path`, `config`, `support_directory`, `journal_path`, `window_server_events`) | main |
| 2 | `TerminateRequested(TerminateCause)` | `applicationWillTerminate`, SIGTERM/SIGINT, menu Quit, `gary-wm quit` | main / signal -> main |
| 3 | `WindowServer(SkyEvent)` | SkyLight event subscription callback | SkyLight -> main |
| 4 | `AppActivated(Pid)` | `didActivateApplicationNotification` | main |
| 5 | `AppHidden(Pid)` | `didHideApplicationNotification` | main |
| 6 | `AppUnhidden(Pid)` | `didUnhideApplicationNotification` | main |
| 7 | `AppLaunched(Pid)` | `didLaunchApplicationNotification` | main |
| 8 | `AppTerminated(Pid)` | `didTerminateApplicationNotification` | main |
| 9 | `ActiveSpaceChanged` | `activeSpaceDidChangeNotification` | main |
| 10 | `ScreenParametersChanged` | `didChangeScreenParametersNotification` | main |
| 11 | `Power(PowerEvent)` | `PowerObserver` (`NSWorkspace` sleep/wake/screens/session + `NSDistributedNotificationCenter` screen lock/unlock) | main |
| 12 | `HotkeyMatched { commands: Vec<String>, mode_after: Option<String> }` | Hotkey tap matched binding; commands parsed at run time and followed by `BatchRan` | tap -> main |
| 13 | `CloseHint(CloseHintKind)` | Non-swallowed close-capable key (`Cmd+W`, `Cmd+Q`, `Ctrl+D`, `Return`) arms `CloseWatch` (`Window` or `App` scope) | tap -> main |
| 13 | `AppSwitcherCommitted` | Cmd-Tab committed in hotkey tap | tap -> main |
| 14 | `LeftMouseUp { at }` | Left mouse up in event tap | tap -> main |
| 15 | `TapDisabled` | `tapDisabledByTimeout` / `tapDisabledByUserInput` | tap -> main |
| 16 | `TapStarted { running }` | Hotkey tap startup result | main |
| 17 | `SwipeFrame { device, touches }` | Trackpad gesture frame (`CGEvent` type 29 -> `NSEvent::allTouches`) when `[swipe] enabled = true` | main |
| 18 | `SwipeTapDisabled` | Gesture tap disabled by timeout/user input (tap auto-re-enables, core resets recognizer) | main |
| 19 | `WorkspaceCaptured { id, ok }` | Async `ScreenCaptureKit` workspace snapshot finished for an animated swipe | capture -> main |
| 19 | `DisplayFrame { timestamp, duration }` | `CADisplayLink` frame tick | main |
| 20 | `Command { id, origin, line: String }` | Socket client, menu item, hook, or rule (`recover` handled specially for Socket/Menu) | socket -> main |
| 21 | `MenuOpened` | `menuNeedsUpdate`; answered in the same step by `Effect::Menu(MenuModel)` | main |
| 22 | `MenuChosen(MenuItemId)` | Menu item selected | main |
| 23 | `Onboarding(OnboardingAction)` | Onboarding controls (`OpenAccessibilitySettings`, `WindowClosed`) | main |
| 24 | `ConfigChanged(Box<ConfigLoad>)` | File watcher on config, `palette.toml`, `theme.json`, or `insets.json` reload | watcher -> main |
| 25 | `Appearance(AppearanceSample)` | System appearance, accent colour, or Increase Contrast change | main |
| 26 | `SocketFailed(String)` | Socket bind/listen error | main |
| 27 | `NotificationsDropped { dropped }` | `gary-wm-macos::spi` event queue overflow; core re-reads displays and window state | main |
| 28 | `Timer(TimerId)` | Run loop timer expiry | main |
| 29 | `Completed(Completion)` | Asynchronous request answer (`ports.md`) | worker -> main |

Commands cross the boundary as text from the socket, menu, hooks, rules, and bindings so the root
can format parse errors consistently. Shell-only CLI commands (`gary-wm debug events`,
`gary-wm doctor`) execute in the CLI process without entering `Wm::step`.

### SkyEvent

```rust
pub struct SkyEvent { pub kind: SkyKind, pub window: Option<WindowId>, pub pid: Option<Pid>, pub space: Option<SpaceId> }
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

Watched kinds arrive only for windows in the latest `Effect::WatchWindows` set
(`SkyKind::watched()`).

### Completion (9 variants)

All slow or off-main operations complete asynchronously with an event:

```rust
pub enum Completion {
    Ax { id: RequestId, result: Result<AxReply, AxError> },
    Focused { id: RequestId, result: Result<(), AxError> },
    FramePass { id: RequestId, results: Vec<gary_wm_frames::FrameResult>,
                minimums: Vec<(WindowId, Option<Size>)> },
    FrameProgress { id: RequestId, results: Vec<gary_wm_frames::FrameResult> },
    ConfigLoaded { id: RequestId, result: Box<ConfigLoad> },
    BorderCreated { id: RequestId, border: Option<CreatedBorder> },
    Spawned { id: RequestId, result: Result<Pid, SpawnError> },
    File { id: RequestId, result: Result<FileReply, FileError> },
    OtherTilers { id: RequestId, names: Vec<String> },
}
impl Completion { pub const fn id(&self) -> RequestId; pub const fn is_partial(&self) -> bool }
```

## Ordering and coalescing rules

1. **One queue.** The shell delivers every input on the main thread in arrival order. Cross-thread
   inputs (taps, socket, workers, watcher) are enqueued FIFO behind already-queued main inputs.
2. **No coalescing in the shell.** Coalescing lives inside core state machines (same-step border
   flush in `Wm::settle`, focus sync debounce, hook debounces), never by dropping inputs in the shell.
3. **No synchronous verdicts.** The hotkey tap judges presses on its own thread from
   `Effect::Hotkeys`; no event handler reads `step`'s effects before returning.
4. **Observer order.** The root (`root/dispatch.rs`) routes each event across machines in a fixed
   order (`wiring.md`).
5. **Busy** (`state-machines.md` M0): while an exclusive operation runs, unrelated inputs queue in
   arrival order and replay when the operation ends (at the completion timestamp). `DisplayFrame` is
   dropped while busy, as a stale frame tick is worthless later.
6. **Stale timers and completions** are ignored by token/id mismatch.
7. **Zero-delay timers** run after inputs already queued, before later ones.
8. **Replies.** Every `Event::Command` in every lifecycle state receives one `Effect::Reply` in
   arrival order. Commands queued when quitting receive `Error("gary-wm is quitting")` before
   `Effect::Exit`. Commands before `Launched` or after `Exit` receive `Reply::Closed`.
9. **After `Exit`**, only `Reply { id, reply: Reply::Closed }` is emitted for incoming commands.

## Effect (21 variants)

```rust
pub enum Effect {
    Request(Request),             // ports.md tier 2
    Timer(TimerCommand),          // Arm { id, after } | Cancel(id)
    Log(LogLine),                 // { level, message, stamp: Stamp::{Plain, TimeOfDay} }
    StartHotkeyTap,               // answered by TapStarted
    Hotkeys(KeymapCommand),       // Load, SetMode, Enabled, BatchDispatched, ...
    SwipeTap(bool),               // enable/disable ListenOnly trackpad gesture tap
    SwipeOverlay(SwipeOverlayCommand), // show/update/hide 120fps CALayer swipe curtain
    CaptureWorkspace { .. },      // async ScreenCaptureKit snapshot of a workspace viewport
    CaptureWallpaper { .. },      // async ScreenCaptureKit desktop wallpaper snapshot
    RequestScreenCaptureAccess,   // one-shot prompt when animated swipe lacks Screen Recording
    WatchWindows(BTreeSet<WindowId>),
    Status(StatusView),
    Menu(MenuModel),              // status menu built for MenuOpened
    Placeholders(PlaceholderView),
    Covers(Vec<CoverPlacement>),  // corner sliver covers for parked windows
    DisplayLink(LinkCommand),     // Start / Stop / Drop
    Reply { id: CommandId, reply: Reply },
    FrameGate(gary_wm_frames::FrameWrites),
    FramePasses(LatestPasses),
    Onboarding(OnboardingView),   // Closed | Accessibility
    Open(String),                 // NSWorkspace.open URL or file path
    LoginItem(bool),
    Beep,
    Exit,
    Notice(notice::Notice),       // event notice for subscribers
}
```
`MenuModel { entries: Vec<MenuEntry> }` builds the menu structure synchronously on `MenuOpened`. A
`MenuChosen(id)` whose id is not in the latest `MenuModel` is ignored. The shell starts its frame
driver with `FrameWrites::new()` (Layout).

## TimerKind (24 kinds)

`Later`, `TrustPoll`, `MoveSettle(WindowId)`, `ClassifyRetry(WindowId)`, `TabRelease(WindowId)`,
`DragPoll`, `FocusSync`, `RefocusCheck`, `FollowGrace`, `FollowPoll`, `AnimatorWatchdog`,
`BorderRefocus`, `HookFocus`, `HookDisplayFocus`, `JournalSave`, `RestorePoll`,
`StatusRefresh`, `TilerScan`, `WakeSettle`, `OverviewSettle`, `ParkRestoreRetry(WindowId)`,
`SwipeTimeout`, `SwipeTransitionTimeout`, `CloseWatch`.
