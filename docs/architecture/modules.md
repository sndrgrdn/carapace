# Modules and crate architecture

## `crates/gary-wm-core`

| Path | Purpose | Machines | Depends on |
|---|---|---|---|
| `lib.rs` | Module list and re-exports | - | - |
| `time.rs` | `Instant`, `WallTime`, monotonic timestamp arithmetic | - | - |
| `timer.rs` | `Token`, `Tokens`, `TimerId`, `TimerKind`, `TimerCommand` | - | - |
| `invariant.rs` | `InvariantViolation` | - | - |
| `model.rs` | Port value types: windows, displays, apps, input counters, Dock settings | - | `gary-wm-types` |
| `ports.rs` | Tier-1 `Observe` traits and tier-2 `Request` / error enums | - | `model` |
| `event.rs`, `effect.rs` | `Input`, `Event`, `Completion`, `SkyEvent`, `Effect` | - | `ports` |
| `cx.rs` | Step context `Cx` (time, `&dyn Observe`, `&Config`, `&mut Tokens`) | - | `event`, `effect` |
| `observe_cache.rs` | Ephemeral per-step memoizing wrapper `CachedObserve` over `&dyn Observe` | - | `ports`, `model` |
| `sim/` | Deterministic simulated macOS (`mod.rs`, `io.rs`, `driver.rs`) behind feature `sim` | `SimLink` | core modules |
| `root/` | `Wm`, `Wm::step`, `settle`, dispatch, request routing (`mod.rs`), phase and blocker types (`types.rs`), config, command, and theme handlers (`config.rs`), close-fade orchestration (`close_watch.rs`), cross-machine checks (`invariants.rs`) | M0 (`Phase`, `Blocker`), M24b (`Reload`) | everything below (`wiring.md`) |
| `lifecycle.rs` | App lifecycle, onboarding flow, tiling enablement | M1-M3 | `cx`, `effect`, `event` |
| `displays.rs` | Display model, focus override, geometry fitting, `main_or_first_display` | M6 | `model`, `virtual_ws` |
| `virtual_ws/` | Virtual workspace assignment, switching, display reconcile, orphan preservation, borrowing window iterators (`mod.rs`, `invariants.rs`) | M25 | `model`, `gary-wm-config` |
| `parking.rs`, `parking/geometry.rs` | Off-screen corner and edge parking planner, back-to-front ordering, and cover rects (`parking/geometry.rs`); fight-back and restore state machine (`ParkTable` in `parking.rs`) | M26 | `model`, `timer` |
| `modal_rescue.rs` | Off-screen modal dialog rescue state machine (`ModalRescue`) | M27 | `model` |
| `close_watch.rs` | Close-fade early detection state machine (`CloseWatch`) | M34 | `timer`, `time` |
| `power.rs` | Sleep/wake/lock layout suspension, topology/AX-canary settling (`SleepWake`), and logout departure-burst guard (`LogoutGuard`) | M28 | `model`, `time` |
| `windows.rs` | Window table, move settle tracking | M7 | `model` |
| `coordinator/` | Workspaces, `FlushMode` dirty queue, tracking, native tab holds (`TabEligibility`), synchronous adoption, overview, classification, drag, parking glue (`mod.rs`, `drag.rs`, `tabs.rs`, `tracking.rs`, `parking_ops.rs`) | M5, M8, M9, M11 | `windows`, `displays`, `virtual_ws`, `parking`, `gary-wm-layout`, `gary-wm-config` |
| `focus.rs` | Focus tracker, monotonic `Instant` claim window, sync debounce, refocus repair | M12-M14 | `coordinator` |
| `follow/` | Activation follower (`FollowPhase`, `SwitchOrigin`, `LoopGuard`) and direct switch gate (`DirectSwitch`) (`mod.rs`, `state.rs`) | M16, M17 | `focus`, `virtual_ws` |
| `frames/` | Write gate, pass tracking, and animator glide loop (`mod.rs`), learned minimums persistence (`minimums.rs`), raise ordering (`raise.rs`) | M4, M20, M20b | `gary-wm-frames` |
| `recovery/` | Window journal, codec/salvage, disable/quit restore (`mod.rs`, `restore.rs`, `codec.rs`) | M30, M31 | `frames`, `parking` |
| `borders.rs` | Border manager and per-window border state | M21, M22 | `windows`, `virtual_ws`, `parking`, `gary-wm-config` |
| `theme.rs` | Dynamic theme selection, overrides, accent/palette resolution | - | `gary-wm-config` |
| `hotkeys.rs` | Global hotkey tap lifecycle, `Keymap` binding lookup, close hints, app switcher tracker | M23 | `gary-wm-config` |
| `swipe/` | Per-device multi-finger horizontal trackpad swipe recognizer and WM wiring (`mod.rs`, `wm.rs`) | M18 | `virtual_ws`, `gary-wm-config` |
| `swipe_transition.rs`, `swipe_transition/kinematics.rs` | 120fps GPU-curtain swipe transition state machine (`SwipeTransition` in `swipe_transition.rs`) and spring and rubber-band kinematics (`swipe_transition/kinematics.rs`) | M18 | `swipe`, `virtual_ws`, `timer` |
| `hooks.rs` | Hook debounces, workspace hook state, trigger execution/chain depth | M24 | `virtual_ws` |
| `notice.rs` | Subscribe notice snapshots and folding | - | `hooks` |
| `commands/` | Command dispatch, window/workspace queries, synchronous workspace switches and window moves (`mod.rs`, `queries.rs`, `workspaces.rs`) | M33 | `coordinator`, `virtual_ws`, `parking`, `gary-wm-commands` |
| `ui.rs` | Status title, menu model, menu keys, other-tilers scan | M29 | `root` |

## `crates/gary-wm` (daemon shell, `#![forbid(unsafe_code)]`)

| Path | Purpose |
|---|---|
| `main.rs`, `lib.rs` | Daemon entry point and crate root |
| `cli/` | Argument dispatch (`mod.rs`), `doctor` diagnostics (`doctor.rs`), `--recover-parked` crash-recovery watchdog (`recover.rs`), `skill`, `debug`, `help`, and log setup |
| `app.rs`, `app/machine.rs` | Application lifecycle state machine (`AppMachine`), delegate callbacks, run loop driver, recovery watchdog spawn and shutdown, signals, single-instance check |
| `platform/mod.rs` | Background execution lanes (`Lanes`), uptime clock, process helpers |
| `platform/observe.rs` | `Observe` implementation over `gary-wm-macos` (including `displays_asleep`, `window_alpha`, `is_process_alive`, `screen_capture_authorized`, bounded `ax_canary`, and shared `ElementCache`/`SharedResponsiveness` backoff) |
| `platform/sources.rs`, `platform/sources/config_watch.rs` | Run loop sources (`EventSink`, `PowerObserver`, `NotificationObserver`, coalesced `MultiWatchState` with insets-only fast reload, `Timer`, `DisplayLink`) |
| `platform/ui.rs` | Core-view translation to `gary-wm-macos::appkit::ui` status item, menu, onboarding, placeholders, login item |
| `platform/executors/` | Request executors (`mod.rs`, `ax_frames.rs` with adaptive `plan_frame_write`, `Responsiveness` backoff, and `classify_ax_failure` handle retention, `focus.rs` with private focus SPI and circuit breaker, `enhanced_ui.rs` with burst-hoisted `EnhancedUiController`, `borders.rs` with corner sliver covers) |
| `taps.rs` | Hotkey tap thread with explicit `TapLifecycle` state machine and `Mutex<Keymap>` |
| `swipe_tap.rs` | Optional main-thread `ListenOnly` HID trackpad gesture tap (`CGEvent` type 29 -> `NSEvent::allTouches`) |
| `swipe_compositor.rs` | GPU swipe curtain and per-workspace / wallpaper `ScreenCaptureKit` cache over `gary-wm-macos` |
| `socket.rs` | Socket server bridge over `gary-wm-socket` |

## `crates/gary-wm-cli` (CLI binary)

`main.rs` and `framing.rs` form the zero-AppKit `gary-wm` CLI entry point (`#![no_std]`/`#![no_main]` in release) with explicit `SubscribeState` 64 KiB stream / 1 MiB reply framing, launching `gary-wm-daemon` when starting the app or forwarding complex commands.

## Lower crates

`gary-wm-types` (identifiers, geometry, text helpers), `gary-wm-layout` (layout trees, workspaces, and `geometry/`),
`gary-wm-frames` (`FrameWrites`, `FrameJob`, `FrameResult`, `write_plan::{plan_frame_write, Responsiveness, classify_ax_failure}`, scheduler, and driver), `gary-wm-config`
(`Config`, TOML reader, watcher, Gary palette and theme env, `REMOVED_KEYS`), and `gary-wm-commands` (`Command`, parser,
config check, CLI docs) sit below `gary-wm-core`. `gary-wm-macos` provides
all safe macOS, AppKit, and SkyLight wrappers. `gary-wm-socket` (`lib.rs`, `connection.rs`, `io.rs`, `server.rs`) powers the CLI and daemon Unix socket, with `connection.rs` implementing the non-blocking per-connection state machine.
