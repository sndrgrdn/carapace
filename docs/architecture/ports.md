# Ports

How `gary-wm-core` reaches macOS. The core defines these traits and value types in
`crates/gary-wm-core/src/ports.rs` and `model.rs`; the safe shell (`crates/gary-wm`, `#![forbid(unsafe_code)]`) implements them over
`gary-wm-macos` (AX, AppKit, taps, and private SkyLight/CGS wrappers in `spi/`); the simulator
(`crates/gary-wm-core/src/sim/`) implements them over a deterministic model.

## Three tiers

1. **Synchronous observation** (`Observe` = `Clock + WindowServer + Displays + Pointer + Apps + Settings +
   AxQuery`). Cheap WindowServer/SkyLight reads, `NSWorkspace`/`CGEventSource` reads, or short-timeout AX
   queries (0.25 s). `Wm::step` receives `&dyn Observe`. Failures are returned as values, never panics.
2. **Requests** (`Effect::Request(Request)`). Slow, blocking, or mutating calls: AX reads/writes, focus and
   raise, frame passes (including off-screen parking and restore), processes, files, border windows, and
   tiler scans. Each answered request carries an id; the platform answers with one
   `Event::Completed(Completion)` carrying that id, or none if fire-and-forget.
3. **Timers and logs**: `Effect::Timer(TimerCommand)` triggers `Event::Timer(TimerId)`; `Effect::Log(LogLine)`.

The core never calls tier 2 or 3 synchronously, so hung applications cannot block the core loop.

## Error model

```rust
/// Why a synchronous observation failed.
pub enum ObserveError {
    /// The WindowServer connection or SkyLight symbol is unavailable.
    Unavailable,
    /// The object no longer exists (window destroyed, display gone).
    Gone,
}

/// The answer of a bounded AX query.
pub enum AxAnswer<T> {
    /// The app answered.
    Known(T),
    /// No answer within the bound, the app is not responding, or AX is not trusted. Never proof of absence.
    Unknown,
}

/// Why an asynchronous AX request failed.
pub enum AxError {
    /// kAXErrorCannotComplete or the per-call timeout (1 s on writes/reads, 0.25 s on quick queries).
    Timeout,
    /// The process exited before or during the call.
    AppGone,
    /// No AX element matches the window.
    NoElement,
    /// kAXErrorInvalidUIElement after one retry.
    InvalidElement,
    /// The attribute is not settable (AXUIElementIsAttributeSettable false).
    NotSettable,
    /// Accessibility not trusted.
    NotTrusted,
    /// A newer focus request replaced this one before or while it ran; remaining work was skipped.
    Superseded,
    /// Any other AXError code.
    Failed(i32),
}
```
File and spawn operations have their own error enums in `ports.rs`:
`FileError::{NotFound, Io(String)}` and `SpawnError::Failed(String)`.
All implement `std::fmt::Display` and `std::error::Error`.

## Value types (`model.rs`)

```rust
pub struct WindowInfo {
    pub id: WindowId, pub pid: Pid, pub level: i32, pub frame: Rect, pub space: Option<SpaceId>,
    pub ordered_in: bool, pub document: bool, pub visible: bool, pub minimized: bool,
    pub sticky: bool, pub parent: Option<WindowId>, pub corner_radius: f64,
}
pub struct ListedWindow { pub id: WindowId, pub pid: Pid, pub level: i32, pub frame: Rect, pub alpha: f64 }
pub struct DisplayInfo {
    pub uuid: DisplayUuid, pub id: u32, pub frame: Rect, pub visible_area: Rect, pub main: bool,
    pub spaces: Vec<SpaceInfo>, pub current: Option<SpaceId>, pub name: String, pub backing_scale: f64,
}   // `current` is None when WindowServer reports 0 (mid-reconfiguration)
pub struct SpaceInfo { pub id: SpaceId, pub kind: SpaceKind }   // SpaceKind::{User, Fullscreen, System}
pub struct AppInfo {
    pub pid: Pid, pub bundle_id: Option<String>, pub name: Option<String>, pub hidden: bool,
    pub terminated: bool, pub launched: Option<WallTime>,
}
pub struct InputCounters { pub counts: [u32; 8], pub dragged: bool }
pub struct DockSettings { pub autohide: bool, pub auto_swoosh: bool, pub separate_spaces: bool }
pub struct DisplayUuid(Arc<str>);
```

## Tier 1 traits

```rust
pub trait Clock {
    /// Monotonic time since boot, excluding sleep.
    fn now(&self) -> Instant;
    /// Seconds since 1970 (journal dates, app launch dates).
    fn wall(&self) -> WallTime;
}

pub trait WindowServer {
    fn window_ids(&self) -> Result<Vec<WindowId>, ObserveError>;
    fn window(&self, id: WindowId) -> Result<Option<WindowInfo>, ObserveError>;
    fn windows_batch(&self, ids: &[WindowId]) -> Result<BTreeMap<WindowId, WindowInfo>, ObserveError>;
    fn window_frame(&self, id: WindowId) -> Result<Option<Rect>, ObserveError>;
    /// Current SkyLight window alpha (`0.0..=1.0`) via `SLSGetWindowAlpha`, used by `CloseWatch`.
    fn window_alpha(&self, id: WindowId) -> Option<f64>;
    /// Windows front to back: `OnScreen` or `All` Spaces/ordered-out windows.
    fn window_list(&self, scope: ListScope) -> Result<Vec<ListedWindow>, ObserveError>;
    fn space_window_ids(&self, space: SpaceId, include_minimized: bool) -> Result<Vec<WindowId>, ObserveError>;
    fn focused_window(&self) -> Option<WindowId>;
    /// Finder desktop-role window IDs on `display_uuid` used for empty-workspace focus handoff.
    fn desktop_role_windows(&self, display_uuid: &str) -> Vec<WindowId>;
    /// Whether `w` is marked sticky across Spaces (`kCGSTagSticky` / all-Spaces).
    fn is_window_sticky(&self, w: WindowId) -> bool;
}

pub trait Displays {
    fn displays(&self) -> Result<Vec<DisplayInfo>, ObserveError>;
    fn point_hits_dock(&self, at: Point) -> bool;
    fn screen_sizes(&self) -> Vec<Size>;
    fn screen_refresh_interval(&self) -> Option<Duration>;
    /// Whether online displays exist and every online display reports asleep.
    fn displays_asleep(&self) -> bool;
}

pub trait Pointer {
    fn cursor(&self) -> Point;
    fn left_button_down(&self) -> bool;
    fn input_counters(&self) -> InputCounters;
}

pub trait Apps {
    fn frontmost(&self) -> Option<Pid>;
    /// Process holding SkyLight keyboard focus (including non-activating panels like Spotlight/Raycast).
    fn key_focus_pid(&self) -> Option<Pid>;
    fn app(&self, pid: Pid) -> Option<AppInfo>;
    fn dock_pid(&self) -> Option<Pid>;
    /// Running apps with this bundle id, in launch order.
    fn running_apps(&self, bundle_id: &str) -> Vec<Pid>;
    /// Gary WM's own pid; its windows are never managed.
    fn own_pid(&self) -> Pid;
    /// Whether `pid` is currently alive (used to guard live `insets.json` PIDs).
    fn is_process_alive(&self, pid: Pid) -> bool;
}

pub trait Settings {
    fn dock(&self) -> DockSettings;
    fn reduce_motion(&self) -> bool;
    /// Kernel boot session UUID (`kern.bootsessionuuid`), changing across reboots.
    fn boot_session_uuid(&self) -> Option<String>;
    /// Whether the login session screen is currently locked (checked on startup).
    fn is_screen_locked(&self) -> bool;
    /// Whether Screen Recording permission is granted for animated workspace swipes.
    fn screen_capture_authorized(&self) -> bool;
}

pub trait AxQuery {
    fn trusted(&self) -> bool;
    /// The app's focused window by AX (0.25 s timeout).
    fn keyboard_window(&self, pid: Pid) -> AxAnswer<Option<WindowId>>;
    /// The app's main window by AX (0.25 s timeout).
    fn main_window(&self, pid: Pid) -> AxAnswer<Option<WindowId>>;
    /// Whether `pid`'s focused AX element or window has subrole `AXDesktop`.
    fn is_desktop_focused(&self, pid: Pid) -> bool;
    /// Lightweight bounded (< 100 ms) AX readiness probe used during post-wake settling.
    fn ax_canary(&self) -> bool;
    /// Whether `w`'s minimize button is disabled (used to detect Firefox/Zen PiP windows).
    fn is_minimize_disabled(&self, pid: Pid, w: WindowId) -> bool;
    /// Live AX check confirming an off-screen modal candidate is a genuine rescuable modal.
    fn is_rescuable_modal(&self, pid: Pid, w: WindowId) -> bool;
}

pub trait Observe: Clock + WindowServer + Displays + Pointer + Apps + Settings + AxQuery {}
```

## Tier 2 requests

```rust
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
impl Request { pub const fn answer_id(&self) -> Option<RequestId> }
```

| Request | Answer | Mechanism |
|---|---|---|
| `Ax { op: Classify }` | `Completion::Ax(Ok(Snapshot(AxSnapshot)))` | Multi-attribute AX read (subrole, resizable, fullscreen/close buttons) |
| `Ax { op: ReadTitle }` | `Completion::Ax(Ok(Title(Option<String>)))` | `AXTitle` read for one window |
| `Ax { op: SetPosition(Point) }` | `Completion::Ax(Ok(Done))` | `AXUIElementSetAttributeValue(position)` |
| `Focus(Window{id, pid, window, same_app})` | `Focused{result}` (`Err(Superseded)` if replaced) | Version-gated `_SLPSSetFrontProcessWithOptions` + hardened `SLPSPostEventRecordTo` (3-failure `FocusCircuitBreaker`), `AXMain`, `AXFocused`, `AXRaise`, falling back to `NSRunningApplication.activate()`; `same_app` signals same-PID handoff |
| `Focus(Activate(pid))` | none | `NSRunningApplication.activate()` |
| `Focus(Raise(RaisePlan))` | none | `AXRaise` in layout order, gated by `FrameWrites` and `may_raise` |
| `Frames(Apply(pass))` | `FramePass{id, results, minimums}` (+ `FrameProgress` per process) | `FrameScheduler::submit` / `submit_with_progress` |
| `Frames(Step{permit, jobs})` | none | `FrameScheduler::step` |
| `Frames(Forget(pid))`, `ForgetWindow(id)`, `ForgetMinimums`, `Cancel` | none | `forget_pid`, `forget`, `forget_minimums`, `cancel` |
| `LoadConfig(id)` | `ConfigLoaded{result}` | Write default config if missing + `Config::load` |
| `Border(Create{id, window, scale})` | `BorderCreated{border}` | Create a GPU `CALayer` `BorderPanel` (`OverlayPanel`) |
| `Border(Draw{border, target, frame, corner_radius, color, width, order})` | none | Update border style, frame, and Z-order relative to `target` |
| `Border(Restyle{border, frame, corner_radius, color, width})` | none | Update style/frame of an already-shown border without Z-order sync |
| `Border(Place{border, target, frame, width, order})` | none | Reposition and reorder border panel relative to `target` |
| `Border(Follow{border, frame, width})` | none | Follow target window origin via async SkyLight move transaction |
| `Border(Hide(b))`, `Border(Destroy(b))` | none | Order out or close border panel |
| `Spawn{command, env}` | `Spawned{result}` | `posix_spawn` `/bin/sh -c` |
| `File(Read/Write/Remove{path})` | `File{result}` | File worker thread (`std::fs`) |
| `Scan(OtherTilers)` | `OtherTilers{names}` | Process scan for competing tiling window managers |

The shell reaches windows through an Accessibility element cache shared by `Ax`, `Focus(Window)`,
`Focus(Raise)`, and frame writes. Fresh lookups resolve via `AXWindows` on visible Spaces and retry
once on fast `kAXErrorInvalidUIElement`; slow unanswered failures (`elapsed >= 350 ms`, classified by
`gary_wm_frames::write_plan::classify_ax_failure`) retain the cached handle to avoid full window-tree
re-enumeration on sluggish apps. `Forget`/`ForgetWindow` drop stale entries (and clear per-PID
`EnhancedUiState` and `Responsiveness` tracking).

## Frames

The core uses `gary-wm-frames` types; the shell executor is `gary_wm_frames::driver::FrameScheduler`
backed by `AxWindowIo` and `EnhancedUiController`:

- **Burst-hoisted `AXEnhancedUserInterface`** (`gary_wm_macos::spi::EnhancedUiState` via
  `EnhancedUiController`): `before_batch` queries `begin_burst` (bypassed whenever VoiceOver or
  Switch Control is active), caches `ConfirmedOff` for 500 ms and `AttributeUnsupported` until
  `Forget(pid)`, and extends active suppression without redundant AX IPC across burst batches.
  `after_batch` refreshes a 250 ms cooldown restored asynchronously by a shared `Condvar` restore
  thread (which drains and restores all still-suppressed live PIDs on shutdown).
- **Adaptive write plans & macOS 27 shrink undershoot** (`plan_frame_write(..., true)`): emits
  minimal `WriteOp` sequences (`Position`/`Size`, empty for no-ops) and subtracts 24 pt
  (`SHRINK_UNDERSHOOT`) before final sizing on shrinking axes to work around macOS 27 bottom-edge
  shrink clamping.
- **Per-PID responsiveness & hang backoff** (`Responsiveness`): tracks clamped per-PID latency EWMA
  and enters a 5 s backoff (`HANG_BACKOFF`) after a `CannotComplete` call lasting `>= 500 ms`
  (`HANG_THRESHOLD`), skipping hung PIDs immediately so healthy apps are not stalled.

```rust
pub enum FrameRequest {
    Apply(FramePass),
    Step { permit: Permit, jobs: Vec<FrameJob> },
    Forget(Pid), ForgetWindow(WindowId), ForgetMinimums, Cancel,
}
pub struct FramePass {
    pub id: RequestId,
    pub permit: Permit,
    pub jobs: Vec<FrameJob>,
    pub progress: Progress,
    pub focus_first: Option<Pid>,
}
pub enum Progress { Silent, PerProcess }
```
Every job carries the `Permit` announced by the latest `Effect::FrameGate` (`events.md`). The driver
checks it immediately before each AX write so passes issued before Mission Control opens or tiling is
disabled perform no late writes. Results arrive as `gary_wm_frames::FrameResult` values.

## Timers

```rust
pub enum TimerCommand { Arm { id: TimerId, after: Duration }, Cancel(TimerId) }
pub struct TimerId { pub kind: TimerKind, pub token: Token }
```
The shell schedules one `CFRunLoopTimer` per armed id and sends `Event::Timer(id)` at expiry.
`after == Duration::ZERO` delivers after already-queued inputs. Tokens are monotonic and never
reused, so late fires after cancellation are ignored by token mismatch.

## Logging

`Effect::Log(LogLine { level, message, stamp })` writes to stdout (`Info`/`Debug`) or stderr
(`Warning`) redirected to `~/Library/Logs/gary-wm.log`, prefixing `Stamp::TimeOfDay` lines with
local `HH:MM:SS.mmm`.

## Shell-only facilities

Status item, menu rendering, onboarding window, placeholder panels, corner sliver covers, socket server,
signal handlers, hotkey event tap, and display link are shell facilities driven by effects (`Effect::Status`,
`Effect::Menu`, `Effect::Onboarding`, `Effect::Placeholders`, `Effect::Covers`, `Effect::StartHotkeyTap`,
`Effect::Hotkeys`, `Effect::DisplayLink`) and feeding input events. They are not traits because the
core never reads synchronously from them.
