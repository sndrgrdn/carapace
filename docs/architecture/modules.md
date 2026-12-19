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
| `sim/` | Deterministic simulated macOS (`mod.rs`, `io.rs`) behind feature `sim` | `SimLink` | core modules |
| `root/` | `Wm`, `Wm::step`, `settle`, dispatch, request routing (`mod.rs`), config/commands/theme handlers (`config.rs`), close-fade orchestration (`close_watch.rs`), cross-machine checks (`invariants.rs`) | M0 (`Phase`, `Blocker`), M24b (`Reload`) | everything below (`wiring.md`) |
| `lifecycle.rs` | App lifecycle, onboarding flow, tiling enablement | M1-M3 | `cx`, `effect`, `event` |
| `displays.rs` | Display model, focus override, geometry fitting, `main_or_first_display` | M6 | `model`, `virtual_ws` |
| `virtual_ws/` | Virtual workspace assignment, switching, display reconcile, orphan preservation, borrowing window iterators (`mod.rs`, `invariants.rs`) | M25 | `model`, `gary-wm-config` |
| `parking.rs` | Off-screen corner/edge parking planner, back-to-front ordering, fight-back tracker (`ParkTable`), cover rects | M26 | `model` |
| `modal_rescue.rs` | Off-screen modal dialog rescue state machine (`ModalRescue`) | M27 | `model` |
| `close_watch.rs` | Close-fade early detection state machine (`CloseWatch`) | M34 | `timer`, `time` |
| `power.rs` | Sleep/wake/lock layout suspension, topology/AX-canary settling (`SleepWake`), and logout departure-burst guard (`LogoutGuard`) | M28 | `model`, `time` |
| `windows.rs` | Window table, move settle tracking | M7 | `model` |
| `coordinator/` | Workspaces, `FlushMode` dirty queue, tracking, native tab holds (`TabEligibility`), synchronous adoption, overview, classification, drag, parking glue (`mod.rs`, `drag.rs`, `tabs.rs`, `tracking.rs`, `parking_ops.rs`) | M5, M8, M9, M11 | `windows`, `displays`, `virtual_ws`, `parking`, `gary-wm-layout`, `gary-wm-config` |
| `focus.rs` | Focus tracker, monotonic `Instant` claim window, sync debounce, refocus repair | M12-M14 | `coordinator` |
| `follow/` | Activation follower (`FollowPhase`, `SwitchOrigin`, `LoopGuard`) and direct switch gate (`DirectSwitch`) (`mod.rs`, `state.rs`) | M16, M17 | `focus`, `virtual_ws` |
| `frames/` | Write gate, pass tracking, animator glide loop, learned minimums (`mod.rs`) | M4, M20, M20b | `gary-wm-frames` |
| `recovery/` | Window journal, codec/salvage, disable/quit restore (`mod.rs`, `restore.rs`, `codec.rs`) | M30, M31 | `frames`, `parking` |
| `borders.rs` | Border manager and per-window border state | M21, M22 | `windows`, `virtual_ws`, `parking`, `gary-wm-config` |
| `theme.rs` | Dynamic theme selection, overrides, accent/palette resolution | - | `gary-wm-config` |
| `hotkeys.rs` | Core hotkey mode state, `Keymap` prediction tracker, app switcher tracker | M23 | `gary-wm-config` |
| `swipe/` | Per-device multi-finger horizontal trackpad swipe recognizer, GPU transition machine, and WM wiring (`mod.rs`, `transition.rs`, `wm.rs`) | M18 | `virtual_ws`, `gary-wm-config` |
| `hooks.rs` | Hook debounces, workspace hook state, trigger execution/chain depth | M24 | `virtual_ws` |
| `notice.rs` | Subscribe notice snapshots and folding | - | `hooks` |
| `commands/` | Command dispatch, window/workspace queries, synchronous workspace switches and window moves (`mod.rs`, `queries.rs`, `workspaces.rs`) | M33 | `coordinator`, `virtual_ws`, `parking`, `gary-wm-commands` |
| `ui.rs` | Status title, menu model, menu keys, other-tilers scan | M29 | `root` |

## `crates/gary-wm` (daemon shell, `#![forbid(unsafe_code)]`)

| Path | Purpose |
|---|---|
| `main.rs`, `cli.rs` | Argument dispatch, `--recover-parked` watchdog runner, `doctor`, `skill`, `debug`, `help`, log setup |
| `app.rs` | Application lifecycle delegate callbacks, run loop driver, recovery watchdog spawn/shutdown, signals, single-instance check |
| `platform/mod.rs` | Background execution lanes (`Lanes`), uptime clock, process helpers |
| `platform/observe.rs` | `Observe` implementation over `gary-wm-macos` (including `displays_asleep` and bounded `ax_canary`) |
| `platform/sources.rs` | Run loop sources (`EventSink`, `PowerObserver`, `NotificationObserver`, `FsWatcher`, `Timer`, `DisplayLink`) |
| `platform/ui.rs` | Core-view translation to `gary-wm-macos::appkit::ui` status item, menu, onboarding, placeholders, login item |
| `platform/executors/` | Request executors (`mod.rs`, `ax_frames.rs` with adaptive `plan_frame_write`, `Responsiveness` backoff, `classify_ax_failure` handle retention, private focus SPI + circuit breaker, `enhanced_ui.rs` with burst-hoisted `EnhancedUiController`, `borders.rs` with corner sliver covers) |
| `taps.rs` | Hotkey tap thread with `Mutex<HotkeysState>` |
| `swipe_tap.rs` | Optional main-thread `ListenOnly` HID trackpad gesture tap (`CGEvent` type 29 -> `NSEvent::allTouches`) |
| `swipe_compositor.rs` | GPU swipe curtain and per-workspace / wallpaper `ScreenCaptureKit` cache over `gary-wm-macos` |
| `socket.rs` | Socket server bridge over `gary-wm-socket` |

## `crates/gary-wm-cli` (CLI binary)

`main.rs` is the zero-AppKit `gary-wm` CLI entry point that handles fast local socket commands and
launches `gary-wm-daemon` when starting the app or forwarding complex commands.

## Lower crates

`gary-wm-types` (identifiers, geometry, text helpers), `gary-wm-layout` (layout trees and workspaces),
`gary-wm-frames` (`FrameWrites`, `FrameJob`/`FrameResult`, `write_plan::{plan_frame_write, Responsiveness, classify_ax_failure}`, scheduler and driver), `gary-wm-config`
(`Config`, TOML reader, watcher, Gary palette/theme env), and `gary-wm-commands` (`Command`, parser,
config check, CLI docs) sit below `gary-wm-core`, with `gary-wm-macos` providing
all safe macOS/AppKit/SkyLight wrappers and `gary-wm-socket` powering the CLI/daemon socket.
