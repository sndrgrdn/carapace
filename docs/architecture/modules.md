# Modules and package architecture

## `pkg/carapace/core` (`caps: []`)

| Path | Purpose | Machines | Depends on |
|---|---|---|---|
| `time.blood` | `Instant`, `WallTime`, monotonic timestamp arithmetic | - | - |
| `timer.blood` | `Token`, `Tokens`, `TimerId`, `TimerKind`, `TimerCommand` | - | - |
| `model.blood` | Port value types: windows, displays, apps, input counters, Dock settings, `ParkingCorner` | - | `carapace.types` |
| `ports.blood` | Tier-1 `Observe` services (`Clock`, `WindowServer`, `Displays`, `Pointer`, `Apps`, `Settings`, `AxQuery`) and tier-2 `Request` and error enums | - | `model.blood` |
| `event.blood`, `effect.blood` | `Input`, `Event`, `Completion`, `SkyEvent`, `Effect` | - | `ports.blood` |
| `observe_cache.blood` | Ephemeral per-step memoizing cache over `Observe` | - | `ports.blood`, `model.blood` |
| `sim.blood` | Deterministic simulated macOS (`World`, `SimObserve`, `Driver`, `SimLink`) | `SimLink` | core modules |
| `root.blood`, `root_config.blood`, `root_close_watch.blood`, `root_invariants.blood` | `Wm`, `Wm.step`, `settle`, dispatch, request routing, `Phase` and `Blocker`, config and theme handlers, close-fade orchestration, cross-machine invariant checks | M0 (`Phase`, `Blocker`), M24b (`Reload`) | all core modules (`wiring.md`) |
| `wm_borders_ui_hooks.blood`, `wm_commands.blood`, `wm_coordinator.blood`, `wm_displays.blood`, `wm_focus_follow.blood`, `wm_frames_recovery.blood`, `wm_parking.blood`, `wm_queries.blood`, `wm_swipe.blood` | `Wm` subsystem dispatch, command execution, queries, parking, display reconciliation, focus and follow, frames and recovery, borders, UI, hooks, and swipe wiring | M0, M33 | core modules |
| `lifecycle.blood` | App lifecycle, onboarding flow, tiling enablement | M1 to M3 | `effect.blood`, `event.blood` |
| `displays.blood` | Display model, focus override, geometry fitting, `main_or_first_display` | M6 | `model.blood`, `virtual_ws.blood` |
| `virtual_ws.blood` | Virtual workspace assignment, switching, display reconcile, orphan preservation, borrowing window iterators | M25 | `model.blood`, `carapace.config` |
| `parking.blood`, `parking_geometry.blood` | Off-screen corner and edge parking planner, back-to-front ordering, and cover rects (`parking_geometry.blood`); fight-back and restore state machine (`ParkTable` in `parking.blood`) | M26 | `model.blood`, `timer.blood` |
| `modal_rescue.blood` | Off-screen modal dialog rescue state machine (`ModalRescue`) | M27 | `model.blood` |
| `close_watch.blood` | Close-fade early detection state machine (`CloseWatch`) | M34 | `timer.blood`, `time.blood` |
| `power.blood` | Sleep, wake, and lock layout suspension, topology and AX-canary settling (`SleepWake`), and logout departure-burst guard (`LogoutGuard`) | M28 | `model.blood`, `time.blood` |
| `windows.blood` | Window table, move settle tracking | M7 | `model.blood` |
| `coordinator_state.blood` | Workspaces, `FlushMode` dirty queue, tracking, native tab holds (`TabEligibility`), synchronous adoption, overview, classification, drag, parking glue | M5, M8, M9, M11 | `windows.blood`, `displays.blood`, `virtual_ws.blood`, `parking.blood`, `carapace.layout`, `carapace.config` |
| `focus.blood` | Focus tracker, monotonic `Instant` claim window, sync debounce, refocus repair | M12 to M14 | `coordinator_state.blood` |
| `follow.blood` | Activation follower (`FollowPhase`, `SwitchOrigin`, `LoopGuard`) and direct switch gate (`DirectSwitch`) | M16, M17 | `focus.blood`, `virtual_ws.blood` |
| `frames_core.blood` | Write gate, pass tracking, animator glide loop, learned minimums persistence, raise ordering | M4, M20, M20b | `carapace.frames` |
| `recovery.blood`, `recovery_codec.blood` | Window journal, codec and salvage, disable and quit restore | M30, M31 | `frames_core.blood`, `parking.blood` |
| `borders.blood` | Border manager and per-window border state | M21, M22 | `windows.blood`, `virtual_ws.blood`, `parking.blood`, `carapace.config` |
| `theme.blood` | Dynamic theme selection, overrides, accent and color resolution | - | `carapace.config` |
| `hotkeys.blood` | Global hotkey tap lifecycle, `Keymap` binding lookup, close hints, app switcher tracker | M23 | `carapace.config` |
| `swipe.blood` | Per-device multi-finger horizontal trackpad swipe recognizer | M18 | `virtual_ws.blood`, `carapace.config` |
| `swipe_transition.blood` | 120fps GPU-curtain swipe transition state machine (`SwipeTransition`), spring and rubber-band kinematics | M18 | `swipe.blood`, `virtual_ws.blood`, `timer.blood` |
| `hooks.blood` | Hook debounces, workspace hook state, trigger execution and chain depth | M24 | `virtual_ws.blood` |
| `notice.blood` | Subscribe notice snapshots and folding | - | `hooks.blood` |
| `ui.blood` | Status title, menu model, menu keys, other-tilers scan | M29 | `root.blood` |
| `core_tests.blood`, `core_verify_tests.blood`, `core_chaos_verify_tests.blood`, `core_swipe_verify_tests.blood`, `core_budget_tests.blood`, `core_bench.blood` | Unit tests, `pkg/verify` proofs, DPOR and chaos verification, `@budget(max_heap_allocs: 0)` gates, benchmarks | - | `sim.blood`, `verify` |

## `apps/carapace_daemon` (`carapace-daemon` binary)

| Path | Purpose |
|---|---|
| `main.blood`, `daemon.blood` | Daemon entry point, run loop driver, signal handling, single-instance check, watchdog spawn and shutdown |
| `app_machine.blood` | Application lifecycle state machine (`AppMachine`) and delegate callbacks |
| `cli.blood`, `doctor.blood`, `recover.blood` | Argument dispatch, `doctor` diagnostics, `--recover-parked` crash-recovery watchdog |
| `observe.blood` | `Observe` layer over `carapace.macos` (`displays_asleep`, `window_alpha`, `is_process_alive`, `screen_capture_authorized`, bounded `ax_canary`, shared element cache and `Responsiveness` backoff) |
| `config_watch.blood` | Coalesced `MultiWatchState` kqueue file watcher for `carapace.toml` reloads |
| `workers.blood` | Background execution lanes, uptime clock, process helpers |
| `ax_frames.blood`, `enhanced_ui.blood`, `focus_exec.blood`, `borders_ui.blood` | Request executors: adaptive `plan_frame_write`, `Responsiveness` backoff, `classify_ax_failure` handle retention, burst-hoisted `EnhancedUiController`, private focus SPI with circuit breaker, borders, corner sliver covers, status item, menu, onboarding, placeholders, login item |
| `taps_swipe.blood` | Hotkey tap thread (`TapLifecycle`), optional main-thread `ListenOnly` HID trackpad gesture tap, GPU swipe curtain and per-workspace `ScreenCaptureKit` snapshot cache |
| `socket_bridge.blood` | Socket server bridge over `carapace.socket` |
| `daemon_tests.blood`, `socket_live_tests.blood` | Daemon state machine, executor, and live socket tests |

## `apps/carapace_cli` (`carapace` CLI binary)

`main.blood`, `dispatch.blood`, `framing.blood`, and `io.blood` form the zero-AppKit `carapace` CLI entry point with explicit `SubscribeState` 64 KiB stream and 1 MiB reply framing, launching `carapace-daemon` via `posix_spawn` when starting the app or forwarding commands over the Unix domain socket.

## Lower library packages

- **`pkg/carapace/types` (`caps: []`):** `lib.blood`, `geometry.blood`, `text.blood`, `nfc_tables.blood` (identifiers, geometry, Unicode NFC text helpers).
- **`pkg/carapace/layout` (`caps: []`):** `lib.blood`, `tree.blood`, `state.blood`, `geometry.blood`, `commands.blood`, `op.blood`, `invariants.blood` (layout trees, workspaces, geometry solver).
- **`pkg/carapace/frames` (`caps: []`):** `lib.blood`, `plain.blood`, `write_plan.blood`, `scheduler.blood`, `animation.blood` (`FrameWrites`, `FrameJob`, `FrameResult`, `plan_frame_write`, `Responsiveness`, `classify_ax_failure`, spring animator).
- **`pkg/carapace/config` (`caps: []`):** `config.blood`, `types.blood`, `reader.blood`, `plan.blood`, `key_combo.blood`, `theme.blood`, `triggers.blood`, `watcher.blood` (`Config`, TOML loader via `pkg/toml`, built-in themes, `REMOVED_KEYS`, file watcher state).
- **`pkg/carapace/commands` (`caps: []`):** `lib.blood`, `command.blood`, `parse.blood`, `format.blood`, `text.blood`, `cli_docs.blood` (`Command`, parser, formatter, config check, CLI docs).
- **`pkg/carapace/socket` (`ffi: ["chmod"]`):** `lib.blood`, `connection.blood`, `io.blood`, `server.blood` (Unix socket protocol and non-blocking `Connection` state machine).
- **`pkg/carapace/macos` (`caps: [.Env]`, sole custom `Ffi`):** `lib.blood`, `spi.blood`, `ax.blood`, `appkit.blood`, `focus.blood`, `borders_covers.blood`, `taps_capture.blood`, `process_watch.blood`, `window_list.blood`, backed by ARC C23 native files in `native/carapace_{native.h,spi.m,taps.m,overlays.m,appkit.m,ax.m,sys.m}`.
