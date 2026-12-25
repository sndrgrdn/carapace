# Ports

How `carapace.core` reaches macOS. The core defines these algebraic services and value types in
`pkg/carapace/core/ports.blood` and `pkg/carapace/core/model.blood`. The daemon shell
(`apps/carapace_daemon`) implements them over `carapace.macos` (Accessibility, AppKit, event taps,
and dynamic SkyLight wrappers). The simulator (`pkg/carapace/core/sim.blood`) implements them over
a deterministic model.

## Three tiers

1. **Synchronous observation (`Observe` bundle).** `Observe` groups `Clock`, `WindowServer`,
   `Displays`, `Pointer`, `Apps`, `Settings`, and `AxQuery`. These cover cheap WindowServer and
   SkyLight reads, `NSWorkspace` and `CGEventSource` reads, and short-timeout AX queries (0.25 s).
   `Wm.step` declares `needs { Observe }`. Failures return typed error values, never panics.
2. **Requests (`Effect.Request(Request)`).** Slow, blocking, or mutating calls: AX reads and
   writes, focus and raise, frame passes (including off-screen parking and restore), subprocesses,
   files, border windows, and tiler scans. Each answered request carries a `RequestId`. The shell
   answers with one `Event.Completed(Completion)` carrying that id, or none if fire-and-forget.
3. **Timers and logs.** `Effect.Timer(TimerCommand)` triggers `Event.Timer(TimerId)`, and
   `Effect.Log(LogLine)` writes structured daemon log lines.

The core never calls tier 2 or tier 3 synchronously, so hung applications cannot block the core loop.

## Error model

```blood
/// Why a synchronous observation failed.
pub enum ObserveError {
	Unavailable,
	Gone,
}

/// The answer of a bounded AX query.
pub enum AxAnswer<T> {
	Known(T),
	Unknown,
}

/// Why an asynchronous AX request failed.
pub enum AxError {
	Timeout,
	AppGone,
	NoElement,
	InvalidElement,
	NotSettable,
	NotTrusted,
	Superseded,
	Failed(i32),
}
```

File and spawn operations define their own error enums in `pkg/carapace/core/ports.blood`:
`FileError` (`NotFound`, `Io(str)`) and `SpawnError` (`Failed(str)`). All implement `std.Show`.

## Value types (`model.blood`)

```blood
pub struct WindowInfo {
	pub id: carapace.types.WindowId,
	pub pid: carapace.types.Pid,
	pub level: i32,
	pub frame: carapace.types.Rect,
	pub space: Option<carapace.types.SpaceId>,
	pub ordered_in: bool,
	pub document: bool,
	pub visible: bool,
	pub minimized: bool,
	pub sticky: bool,
	pub parent: Option<carapace.types.WindowId>,
	pub corner_radius: f64,
}

pub struct ListedWindow {
	pub id: carapace.types.WindowId,
	pub pid: carapace.types.Pid,
	pub level: i32,
	pub frame: carapace.types.Rect,
	pub alpha: f64,
}

pub struct DisplayInfo {
	pub uuid: DisplayUuid,
	pub id: u32,
	pub frame: carapace.types.Rect,
	pub visible_area: carapace.types.Rect,
	pub main: bool,
	pub spaces: Vec<SpaceInfo>,
	pub current: Option<carapace.types.SpaceId>,
	pub name: str,
	pub backing_scale: f64,
}

pub struct SpaceInfo { pub id: carapace.types.SpaceId, pub kind: SpaceKind }
pub struct AppInfo {
	pub pid: carapace.types.Pid,
	pub bundle_id: Option<str>,
	pub name: Option<str>,
	pub hidden: bool,
	pub terminated: bool,
	pub launched: Option<WallTime>,
}
pub struct InputCounters { pub counts: [u32; 8], pub dragged: bool }
pub struct DockSettings { pub autohide: bool, pub auto_swoosh: bool, pub separate_spaces: bool }
pub struct DisplayUuid { priv raw: str }
```

`DisplayInfo.current` is `.None` when WindowServer reports `0` mid-reconfiguration. `SpaceKind`
has `User`, `Fullscreen`, and `System`.

## Tier 1 services (`bundle Observe`)

```blood
pub service Clock {
	fn now() -> Instant
	fn wall() -> WallTime
}

pub service WindowServer {
	fn window_ids() -> Vec<carapace.types.WindowId> fails { ObserveError }
	fn window(id: carapace.types.WindowId) -> Option<WindowInfo> fails { ObserveError }
	fn windows_batch(ids: [carapace.types.WindowId]) -> std.OrderedMap<carapace.types.WindowId, WindowInfo> fails { ObserveError }
	fn window_frame(id: carapace.types.WindowId) -> Option<carapace.types.Rect> fails { ObserveError }
	fn window_alpha(id: carapace.types.WindowId) -> Option<f64>
	fn window_list(scope: ListScope) -> Vec<ListedWindow> fails { ObserveError }
	fn space_window_ids(space: carapace.types.SpaceId, include_minimized: bool) -> Vec<carapace.types.WindowId> fails { ObserveError }
	fn focused_window() -> Option<carapace.types.WindowId>
	fn desktop_role_windows(display_uuid: view str) -> Vec<carapace.types.WindowId>
}

pub service Displays {
	fn displays() -> Vec<DisplayInfo> fails { ObserveError }
	fn point_hits_dock(at: carapace.types.Point) -> bool
	fn screen_sizes() -> Vec<carapace.types.Size>
	fn screen_refresh_interval() -> Option<std.time.Duration>
	fn displays_asleep() -> bool
}

pub service Pointer {
	fn cursor() -> carapace.types.Point
	fn left_button_down() -> bool
	fn input_counters() -> InputCounters
}

pub service Apps {
	fn frontmost() -> Option<carapace.types.Pid>
	fn key_focus_pid() -> Option<carapace.types.Pid>
	fn app(pid: carapace.types.Pid) -> Option<AppInfo>
	fn dock_pid() -> Option<carapace.types.Pid>
	fn running_apps(bundle_id: view str) -> Vec<carapace.types.Pid>
	fn own_pid() -> carapace.types.Pid
	fn is_process_alive(pid: carapace.types.Pid) -> bool
}

pub service Settings {
	fn dock() -> DockSettings
	fn reduce_motion() -> bool
	fn boot_session_uuid() -> Option<str>
	fn is_screen_locked() -> bool
	fn screen_capture_authorized() -> bool
}

pub service AxQuery {
	fn trusted() -> bool
	fn keyboard_window(pid: carapace.types.Pid) -> AxAnswer<Option<carapace.types.WindowId>>
	fn main_window(pid: carapace.types.Pid) -> AxAnswer<Option<carapace.types.WindowId>>
	fn is_desktop_focused(pid: carapace.types.Pid) -> bool
	fn ax_canary() -> bool
	fn is_minimize_disabled(pid: carapace.types.Pid, w: carapace.types.WindowId) -> bool
	fn is_rescuable_modal(pid: carapace.types.Pid, w: carapace.types.WindowId) -> bool
}

pub bundle Observe = { Clock, WindowServer, Displays, Pointer, Apps, Settings, AxQuery }
```

## Tier 2 requests

```blood
pub enum Request {
	Ax(AxRequest),
	Focus(FocusRequest),
	Frames(FrameRequest),
	Border(BorderRequest),
	Spawn(SpawnRequest),
	File(FileRequest),
	Scan(ScanRequest),
	LoadConfig(RequestId),
}

pub fn Request.answer_id(r: Request) -> Option<RequestId>
```

| Request | Answer | Mechanism |
|---|---|---|
| `Ax { op: .Classify }` | `Completion.Ax(.Ok(.Snapshot(AxSnapshot)))` | Multi-attribute AX read (subrole, resizable, fullscreen and close buttons) |
| `Ax { op: .ReadTitle }` | `Completion.Ax(.Ok(.Title(Option<str>)))` | `AXTitle` read for one window |
| `Ax { op: .SetPosition(Point) }` | `Completion.Ax(.Ok(.Done))` | `AXUIElementSetAttributeValue(position)` |
| `Focus(.Window { id, pid, window, same_app })` | `Focused { error }` (`Superseded` if replaced) | Version-gated `_SLPSSetFrontProcessWithOptions` and hardened `SLPSPostEventRecordTo` (3-failure `FocusCircuitBreaker`), `AXMain`, `AXFocused`, `AXRaise`, falling back to `NSRunningApplication.activate()`; `same_app` signals same-PID handoff |
| `Focus(.Activate(pid))` | none | `NSRunningApplication.activate()` |
| `Focus(.Raise(RaisePlan))` | none | `AXRaise` in layout order, gated by `FrameWrites` and `raise_at_turn` |
| `Frames(.Apply(pass))` | `FramePass { id, results, minimums }` and `FrameProgress` per process | `FrameScheduler` worker pool in `apps/carapace_daemon/ax_frames.blood` |
| `Frames(.Step { permit, jobs })` | none | Single animation step write |
| `Frames(.Forget(pid))`, `ForgetWindow(id)`, `ForgetMinimums`, `Cancel` | none | Drop cached handles, learned minimums, or pending writes |
| `LoadConfig(id)` | `ConfigLoaded { result }` | Write default config if missing and run `carapace.config` loader |
| `Border(.Create { id, window, scale })` | `BorderCreated { border }` | Create a GPU `CALayer` `BorderPanel` (`OverlayPanel`) |
| `Border(.Draw { border, target, frame, corner_radius, color, width, order })` | none | Update border style, frame, and Z-order relative to `target` |
| `Border(.Restyle { border, frame, corner_radius, color, width })` | none | Update style and frame of an already-shown border without Z-order sync |
| `Border(.Place { border, target, frame, width, order })` | none | Reposition and reorder border panel relative to `target` |
| `Border(.Follow { border, frame, width })` | none | Follow target window origin via async SkyLight move transaction |
| `Border(.Hide(b))`, `Border(.Destroy(b))` | none | Order out or close border panel |
| `Spawn { command, env }` | `Spawned { result }` | `posix_spawn` with `CLOEXEC_DEFAULT` (`16394i16`) |
| `File(.Read / .Write / .Remove)` | `File { result }` | File worker (`std.sys.Fs` and atomic `F_FULLFSYNC` writes) |
| `Scan(.OtherTilers)` | `OtherTilers { names }` | Process scan for competing tiling window managers |

The shell reaches windows through an Accessibility element cache shared by `Ax`, `Focus.Window`,
`Focus.Raise`, and frame writes. Fresh lookups resolve via `AXWindows` on visible Spaces and retry
once on fast `kAXErrorInvalidUIElement`. Slow unanswered failures (`elapsed >= 350 ms`, classified
by `carapace.frames.classify_ax_failure`) retain the cached handle to avoid full window-tree
re-enumeration on sluggish apps. `Forget` and `ForgetWindow` drop stale entries and clear per-PID
`EnhancedUiState` and `Responsiveness` tracking.

## Frames

The core uses `carapace.frames` types. The daemon executor in `apps/carapace_daemon/ax_frames.blood`
and `enhanced_ui.blood` coordinates three protections:

- **Burst-hoisted `AXEnhancedUserInterface`.** `EnhancedUiController` queries `begin_burst`
  (bypassed whenever VoiceOver or Switch Control is active), caches `ConfirmedOff` for 500 ms and
  `AttributeUnsupported` until `Forget(pid)`, and extends active suppression without redundant AX
  IPC across burst batches. `after_batch` refreshes a 250 ms cooldown restored asynchronously on
  expiry and drained on shutdown.
- **Adaptive write plans and macOS 27 shrink undershoot.** `plan_frame_write` emits minimal
  `WriteOp` sequences (`Position` and `Size`, empty for no-ops) and subtracts 24 pt
  (`SHRINK_UNDERSHOOT`) before final sizing on shrinking axes to work around macOS 27 bottom-edge
  shrink clamping.
- **Per-PID responsiveness and hang backoff.** `Responsiveness` tracks clamped per-PID latency EWMA
  and enters a 5 s backoff (`HANG_BACKOFF`) after a `CannotComplete` call lasting at least 500 ms
  (`HANG_THRESHOLD`), skipping hung PIDs immediately so healthy apps are not stalled.

```blood
pub enum FrameRequest {
	Apply(FramePass),
	Step { permit: carapace.frames.Permit, jobs: Vec<carapace.frames.FrameJob> },
	Forget(carapace.types.Pid),
	ForgetWindow(carapace.types.WindowId),
	ForgetMinimums,
	Cancel,
}

pub struct FramePass {
	pub id: RequestId,
	pub permit: carapace.frames.Permit,
	pub jobs: Vec<carapace.frames.FrameJob>,
	pub progress: Progress,
	pub focus_first: Option<carapace.types.Pid>,
}

pub enum Progress {
	Silent,
	PerProcess,
}
```

Every job carries the `Permit` announced by the latest `Effect.FrameGate` (`events.md`). The driver
checks it immediately before each AX write so passes issued before Mission Control opens or tiling
is disabled perform no late writes. Results arrive as `carapace.frames.FrameResult` values.

## Timers

```blood
pub enum TimerCommand {
	Arm { id: TimerId, after: std.time.Duration },
	Cancel(TimerId),
}

pub struct TimerId {
	pub kind: TimerKind,
	pub token: Token,
}
```

The shell schedules one run-loop timer per armed id and sends `Event.Timer(id)` at expiry.
`after == Duration.ZERO` delivers after already-queued inputs. Tokens are monotonic and never
reused, so late fires after cancellation are ignored by token mismatch.

## Logging

`Effect.Log(LogLine { level, message, stamp })` writes to stdout (`Info` and `Debug`) or stderr
(`Warning`) redirected to `~/Library/Logs/carapace.log`, prefixing `Stamp.TimeOfDay` lines with
local `HH:MM:SS.mmm`.

## Shell-only facilities

Status item, menu rendering, onboarding window, placeholder panels, corner sliver covers, socket
server, signal handlers, hotkey event tap, and display link are shell facilities driven by effects
(`Effect.Status`, `Effect.Menu`, `Effect.Onboarding`, `Effect.Placeholders`, `Effect.Covers`,
`Effect.StartHotkeyTap`, `Effect.Hotkeys`, `Effect.DisplayLink`) and feeding input events. They are
not `Observe` services because the core never reads synchronously from them.
