# Changelog

## Unreleased

## 0.2.1

### Performance

- Batched `Connection.window_infos` and window corner-radius queries into a single `SLSWindowQueryWindows` Mach IPC (`80 -> 1` IPC on 40-window reconcile).
- Eliminated the 20 Hz idle sleep loop in `gary_bus_task` using `poll(2)`, removed 12 unused wake `pipe(2)` pairs (`-24` FDs and `-240+` wasted `write(2)` syscalls/sec), merged `raise_task` into `ax_task`, and lowered `io_task` QoS to `.Utility`.
- Optimized 240 Hz+ frame and swipe paths: skipped per-frame `ObserveCache` mutex/map churn on active `SwipeFrame` and `DisplayFrame` ticks, cached swipe availability until idle, added a zero-alloc single-device `SwipeTap.poll` fast path, cached primary screen height for border overlays, trimmed `wait_runloop_once` from 3x to 1x AppKit drain, and avoided cloning `CachedLayouts` in `ws_transact`.
- Removed unused `regex` and `gary_wm.layout` direct dependencies, dead `WindowServer.is_window_sticky` and `Desk<C>` code, and switched release builds to `--release --lto=thin --opt=s` (`gary-wm`: 263 KB -> 215 KB; `gary-wm-daemon`: 4.3 MB -> 3.8 MB).

## 0.2.0

### Changed

- Ported Gary WM end-to-end from Rust to Blood (`0.0.21`) across 10 workspace packages (`gary_wm.{types,layout,frames,config,commands,socket,core,macos}`, `gary_wm_daemon`, and `gary_wm_cli`) with full 1-to-1 feature parity.
- Isolated all pure domain packages (`caps: []`, zero `unsafe`, deterministic `OrderedMap`/`SecureMap`, algebraic `bundle Observe` effects) and moved all AppKit, Accessibility, `CGEventTap`, `ScreenCaptureKit`, `QuartzCore`, and dynamically resolved SkyLight SPI code into ARC C23 `pkg/gary_wm/macos/native/*.m` behind `linear struct` OS handles.
- Replaced external Tear models with native `pkg/verify` proofs (`Spec.explore`, `Spec.refine_out`, `Spec.liveness_of`, `verify.explore_dpor`, `ReachTracker`, and fail-first `verify.breaks` mutation gates) plus `@budget(max_heap_allocs: 0)` hot-path allocation gates and ASan/UBSan test coverage on `pkg/gary_wm/macos`.

### Fixed

- Armed the 10-second `QUIT_PATIENCE` shutdown deadline on signal-initiated daemon termination, pruned worker `ElementCache` handles across AX/focus/raise lanes, aborted in-flight `SwipeTransition` on mid-gesture interactive toggles, and fixed `FrameScheduler` forgotten-lane re-preparation, `ConfigWatcher` retry timer transitions, symlink `lstat` identity resolution, `EAGAIN` handling in `app_is_running`, and UTF-8 boundary truncation across the C/ObjC FFI boundary.

## 0.1.1

### Added

- Early window close-fade detection (`CloseWatch`) via `SLSGetWindowAlpha` so closing a tiled window hides its focus border immediately and retiles/refocuses sibling windows ahead of macOS's ~250-300 ms close animation.
- Live `gary:<key>` and `gary:<key>/<opacity>` palette color support in `gary-wm theme set`, resolving dynamically against `~/.config/gary/palette.toml`.
- Rapid back-and-forth trackpad swipe interruption during `Settling` so consecutive 3-finger or 4-finger swipes are never dropped while a spring slide finishes.

### Fixed

- Retained Objective-C delegates and targets (`MenuDelegate`, `TickTarget`, `AppearanceKvo`, `OnboardingHandler`, `AppDelegate`) across re-entrant callbacks in `gary-wm-macos`.
- Replaced blocking inline socket handling in `gary-wm-socket` with a non-blocking multiplexed `Connection` state machine so stalled clients never block `accept()` or subscribers, and fixed 64 KiB boundary and unterminated EOF framing.
- Upgraded `gary-wm-cli` subscribe/reply framing from 16 KiB to full 64 KiB stream lines and 1 MiB error replies with explicit stderr diagnostics.
- Fixed stale borders on hidden/parked windows after recovery restore, startup detection when Mission Control is already open, off-screen re-discovery rescue for previously parked floating windows, monotonic adoption timestamps across wall-clock jumps, co-held sibling tab settling, and `Keymap` prediction reset on reload.

### Performance

- Eliminated per-window `is_window_sticky` IPC storms, `WindowReorder` redundant window queries, and full window re-tracking on `insets.json`/gap reloads (`reconcile`: 48 -> 8 IPCs; `insets` reload: 23 -> 1 IPC; `window_reorder`: 60 -> 20 IPCs).
- Zero-allocation idle `DisplayFrame` fast path (12x faster), stack-backed `gary-wm-layout` solver (1.8x faster cold layout, 0-alloc `layout_arc_excluding`), streaming zero-DOM `insets.json` parser (3.7x faster), single-allocation socket `Line::new` (2.6x faster), coalesced insets-only config watcher reloads, and gated idle `StatusRefresh`/`TilerScan` wakeups.
- Wired `MacObserve` AX queries to the shared `ElementCache` and `SharedResponsiveness` backoff and moved SkyLight focus SPI calls outside the circuit-breaker mutex.

## 0.1.0

### Added

- Virtual workspaces with off-screen corner parking, pooled corner covers, and a crash-safe recovery journal.
- 120 Hz ProMotion animations and GPU-composited 3-finger or 4-finger trackpad swipe transitions (`[swipe] animate = true`) with ScreenCaptureKit snapshots and hidden pre-commit.
- Dwindle tiled and accordion layouts with GPU `CALayer` drag drop placeholders, per-app frame-write queues, hang backoff, and learned minimum sizes.
- GPU-composited continuous rounded focus borders (`BorderPanel`), `[themes.<name>]` appearance presets, live `~/.config/gary/palette.toml` colors, and system accent tracking.
- Live per-display bar inset coordination via `~/.config/gary/insets.json`.
- Zero-polling `gary-wm subscribe workspaces` snapshot stream, hook event streams, `[triggers]` automation, and `gary-wm doctor` diagnostics.
- Single macOS OS/FFI/AppKit/SkyLight boundary (`gary-wm-macos`) and deterministic explicit state machines (`gary-wm-core`) verified by 18 Tear property and state-machine models.
