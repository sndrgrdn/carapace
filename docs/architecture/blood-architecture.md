# Carapace engineering design document

- **Status:** Implemented and live (`main`)
- **Target platform:** macOS 27 and later on Apple Silicon (`apple-m1` baseline, M1 through M4+)
- **Toolchain:** Blood `0.0.22`, ARC C23 (`clang -std=c23 -Werror`), `pkg/verify`, `pkg/toml`, `pkg/regex`
- **Last updated:** 2026-12-25

## 1. Context and scope

Carapace (`Carapace.app`, `com.sndrgrdn.carapace`) is a standalone tiling window manager for macOS on Apple Silicon.

Programmatic switching of native macOS Spaces breaks on macOS 27.3 and later, and native Space switches lock every transition behind a slow system animation. Window managers that disable System Integrity Protection (SIP) to inject code into WindowServer break across macOS updates and weaken host security.

Carapace solves both constraints by keeping one native Desktop Space per display and managing numbered virtual workspaces directly. Outgoing workspace windows park off-screen after incoming windows show, so native macOS Space animations never run and SIP stays enabled.

This design document covers the Blood `0.0.22` workspace layout, capability boundaries, state machines, 240 Hz motion architecture, native C23 macOS bridge, alternatives considered, and verification plan.

## 2. Goals and non-goals

### Goals

- **Leave SIP enabled.** Use public macOS APIs (`AXUIElement`, `AppKit`, `QuartzCore`, `CGEventTap`, `ScreenCaptureKit`) plus dynamically resolved SkyLight and HIServices symbols loaded via `dlopen(RTLD_NOLOAD)`.
- **Keep core logic pure and provable.** Isolate all tiling, layout, frame scheduling, config parsing, command dispatch, and window-manager state machines in `caps: []` Blood packages with zero `unsafe` in `.blood`.
- **Sustain 240 Hz frame pacing with minimal footprint.** Keep idle `DisplayFrame` and unchanged config reload paths at zero heap allocations (`@budget(max_heap_allocs: 0)`), coalesce CoreAnimation commits per vsync, and keep idle physical memory around 12 MB.
- **Guarantee crash-safe window recovery.** Persist each window's original frame to a durable recovery journal (`F_FULLFSYNC`) before tiling or parking, and pair the daemon with a `--recover-parked` pipe watchdog.
- **Ship universal Apple Silicon binaries.** Default release builds to `BLOOD_CPU=apple-m1` so one binary runs across all M-series Macs (M1 through M4+), linking only `/System/Library/Frameworks/*` and `/usr/lib/*`.

### Non-goals

- **No SIP-disabled WindowServer injection.** Carapace will not require disabling SIP or loading scripting additions.
- **No companion desktop ecosystem.** Carapace does not manage desktop wallpapers, status bars, or external theme daemons. Users integrate external bars via `carapace subscribe` JSON streams or `[hooks]`.
- **No Intel x86-64 support.** Carapace targets Apple Silicon exclusively.
- **No multi-Space per display management.** Each display keeps a single native Desktop Space.

## 3. System overview and package DAG

Layers run strictly downward. Every pure package declares `caps: []` and no `ffi`. Zero `unsafe` appears in any `.blood` file.

| Layer | Blood package | Path | `caps` and `ffi` | Direct deps | Responsibility |
|---|---|---|---|---|---|
| 0 | `carapace.types` | `pkg/carapace/types` | `caps: []` | none | Identifiers (`WindowId`, `Pid`, `SpaceId`, `DisplayUuid`, `WorkspaceNumber`, `NodeId`), CoreGraphics-exact `Point`, `Size`, `Rect`, and `Insets`, `Direction`, `LayoutMode`, `SplitAxis`, `InvariantViolation`, SIMD-accelerated ASCII and Unicode NFC text helpers |
| 1 | `carapace.layout` | `pkg/carapace/layout` | `caps: []` | `carapace.types` | Pure layout engine: BSP, stack, accordion, and floating trees, workspaces, bitmask geometry fitting (`fit_small_in_place`), gap math, focus, swap, move, resize, balance, flatten, and join commands |
| 1 | `carapace.frames` | `pkg/carapace/frames` | `caps: []` | `carapace.types` | Pure frame-write scheduler core: `WriteState`, `Permit`, `FrameWrites`, `FrameJob`, `FrameResult`, inline `WritePlan`, adaptive `plan_frame_write` (with macOS 27 `SHRINK_UNDERSHOOT`), `Responsiveness` EWMA and hang backoff, `classify_ax_failure`, `std.simd.f64x4` spring animator, `LatestPasses` |
| 1 | `carapace.config` | `pkg/carapace/config` | `caps: []` | `carapace.types`, `toml` (`.Blood`), `regex` (`.Blood`) | `Config`, TOML loader via `pkg/toml`, `REMOVED_KEYS` deprecation warnings, `[display.<pattern>]`, `[[rules]]` matchers (`pkg/regex`), `[bindings]`, `[swipe]`, `[borders]`, built-in themes and color resolution |
| 2 | `carapace.commands` | `pkg/carapace/commands` | `caps: []` | `carapace.types`, `carapace.config` | Command vocabulary: zero-alloc fast-path parser, flat-arena formatter, query specs, config check, CLI reference and help text, JSON output models (`@derive(std.Json)`) |
| 2 | `carapace.socket` | `pkg/carapace/socket` | `ffi: Ffi { symbols: ["chmod"] }` | `carapace.types` | Unix domain socket protocol, non-blocking `Connection` state machine (`Reading`, `Dispatching`, `Writing`, `Closed`), single-buffer `Line`, `SubscribeState` 64 KiB stream and 1 MiB reply framing, `flock`, `0600` chmod, Darwin `getpeereid` (`std.os.unix_peer`), `kqueue` (`std.sys.Poll`) server and client |
| 3 | `carapace.core` | `pkg/carapace/core` | `caps: []` | `carapace.types`, `carapace.layout`, `carapace.frames`, `carapace.config`, `carapace.commands` | Pure window manager core: `Wm` root (`M0`), `bundle Observe` algebraic effects, all 35 explicit enum state machines (`M0` to `M35`), `Input`, `Event`, `Completion`, `Effect`, `TimerKind`, `Wm.check_invariants()`, deterministic simulated macOS (`sim.blood`) |
| 3 | `carapace.macos` | `pkg/carapace/macos` | `caps: [.Env]`, `test_caps: [.Fs]`, sole custom `Ffi` (`symbols: ["carapace_mac_*"]`, `native/carapace_*.m` ARC C23) | `carapace.types` | Sole macOS OS, FFI, AppKit, Accessibility, SkyLight, and ScreenCaptureKit boundary: `MacBridges` bundle, `linear struct` OS handles, `posix_spawn` with `CLOEXEC_DEFAULT`, dynamic `dlopen(RTLD_NOLOAD)` SkyLight SPI |
| 4 | `carapace_daemon` | `apps/carapace_daemon` | binary root (omit `caps:`, `ffi: Ffi { symbols: [] }`) | `carapace.{types,layout,frames,config,commands,core}`, `carapace.socket` (`allow_ffi: true`), `carapace.macos` (`caps: [.Env]`, `allow_ffi: true`) | AppKit daemon binary (`carapace-daemon`): `AppMachine` lifecycle, `layer` implementing `carapace.core.Observe` over `carapace.macos`, `FrameScheduler` worker pool, `EnhancedUiController`, `MultiWatchState` (`kqueue` `FsWatch`), `doctor`, `--recover-parked` watchdog, `ignore_sigpipe()`, signal handling |
| 4 | `carapace_cli` | `apps/carapace_cli` | binary root (omit `caps:`, `ffi: Ffi { symbols: [] }`) | `carapace.types`, `carapace.commands`, `carapace.socket` (`allow_ffi: true`) | Zero-AppKit fast CLI binary (`carapace`): arg dispatch, Unix socket client, `subscribe` streaming, daemon launcher (`posix_spawn`), `version`, `help` |

All library packages declare `test_deps: [Dep { name: "verify", source: .Blood }]` for `pkg/verify` proofs.

```text
carapace.types
├── carapace.layout
├── carapace.frames
├── carapace.config ──▶ carapace.commands
├── carapace.socket
└── carapace.macos
        │
        ▼ (pure deps only: types, layout, frames, config, commands)
   carapace.core
        │
        ├──▶ apps/carapace_daemon (+ socket, macos)
        └──▶ apps/carapace_cli    (types, commands, socket only, zero AppKit)
```

## 4. Detailed design

### 4.1 Algebraic effects and sans-I/O state machines (`M0` to `M35`)

`carapace.core` defines granular pure services (`Clock`, `WindowServer`, `Displays`, `Pointer`, `Apps`, `Settings`, `AxQuery`) grouped into `pub bundle Observe`. `Wm.step(mut wm, input) -> Vec<Effect> needs { Observe }` requires zero vtables and swaps cleanly between `SimObserve` (in `sim.blood` and `pkg/verify`) and `MacObserve` (in `apps/carapace_daemon`).

Every phased machine in `carapace.core`, `carapace.socket`, and `apps/carapace_daemon` is an `enum` (or struct of `enum`s) carrying only the data valid in that state, with a total exhaustive `step` (no `_` wildcard over internal enums) and `check_invariants(self) -> Result<(), InvariantViolation>`:

- **Root and lifecycle (`M0` to `M4`):** `Phase` (`Idle`, `Busy { blocker, queued, replies }`), `Blocker` (`Reload`, `Restore`, `CommandRun`), `Lifecycle`, `Onboarding`, `Enablement`, `FrameWrites` (`Layout`, `Overview`, `Restoration`).
- **Spaces, windows, tracking, and drag (`M5` to `M11`):** `OverviewState` (`Closed`, `Open`, `Settling(Token)`), `FlushMode` (`Animate`, `Snap`), `DisplayModel` and `FocusedBy`, `WindowTable`, `Tracked`, `Tile` (`Untiled`, `Held`, `Tiled`), `TabEligibility`, `DragState`.
- **Focus, follow, and swipe (`M12` to `M18`):** `ClaimState`, `SyncState`, `RefocusState`, `FollowPhase`, `SwitchOrigin`, `LoopGuard`, `DirectSwitch`, `SwipeRecognizer` (`SwipeTimer`), `SwipeTransition` (`Idle`, `Capturing`, `Dragging`, `Settling`, `Cancelling`).
- **Frames, borders, hotkeys, and hooks (`M20` to `M24b`):** `DisplayLinkState`, `MinimumsLoad`, `DriverPhase`, `BorderWindow`, `AppSwitcher`, `Hooks`, `Reload`.
- **Virtual workspaces, parking, modals, and power (`M25` to `M28`):** `VirtualWorkspaces` (`DisplaySuspension`), `ParkTable` (`Visible`, `Settling`, `Parked`, `Restoring`, `RestoreStalled`, `Exempt`), `ModalRescue`, `SleepWake` (`Awake`, `Suspended`, `SettlingWake`), `LogoutGuard`.
- **UI, recovery, shell, close-fade, and socket (`M29` to `M35`):** `UiTimers`, `Recovery` (`Phase`, journal codec and salvage, restore), `AppMachine`, `Commands`, `CloseWatch` (`Idle`, `Active` with `Watching`, `Fading`, `Closing`), signals, and `carapace.socket.Connection` (`Reading`, `Dispatching`, `Writing`, `Closed`).

### 4.2 Performance and 240 Hz motion design

- **SIMD math and byte scanning:** `FrameAnimation.step` hoists spring setup math once and integrates all four rect axes (`x`, `y`, `w`, `h`) in parallel with `std.simd.f64x4`. Text helpers use `std.bytes.find_non_ascii` and `std.simd.u8x16` for Latin-1 and ASCII fast paths.
- **Zero-clone event hot paths:** `Wm.step` short-circuits idle `DisplayFrame` and unchanged `ConfigChanged` events with zero heap allocations, skips `ObserveCache` (`std.sync.Mutex`) on 0/1-IPC events (`WindowMove`, `WindowResize`, `WindowReorder`, read-only `list-*` queries, non-observing completions), and processes the first event without allocating a `VecDeque`. `Wm.hooks_sync_workspaces` computes workspace occupancy in one O(N) pass into a `u64` bitmask using `WindowTable.get_view` and compares against the prior snapshot before allocating. `Coordinator.workspace_layout_frame` reads `Workspace.layout_view` with zero clones.
- **CoreAnimation vsync coalescing:** Native overlay mutations (`carapace_overlays.m`) use `[CATransaction begin]` / `setDisableActions:YES` / `[CATransaction commit]` without per-panel `[CATransaction flush]`, allowing CoreAnimation to batch all border, cover, placeholder, and swipe updates into one vsync commit.
- **Real-time input and wakeups:** The event-tap thread runs at `QOS_CLASS_USER_INTERACTIVE`. `carapace_mac_wake_main_runloop` coalesces wakeups lock-free via `atomic_exchange`, and `CADisplayLink` ticks on the main runloop skip redundant `CFRunLoopWakeUp` calls. Daemon signal and config polling are throttled to 50 ms during 240 Hz bursts, and idle `status-item = false` sessions run zero periodic UI timers.
- **Apple Silicon cache-line concurrency:** Contended cross-thread primitives (`shared_writes`, `shared_resp`, `shared_breaker`, `pass_trackers`, `focus_gen`, `cancel_gen`, `assistive_flag`) are wrapped in 128-byte `std.sync.CachePadded<T>` with `.Acquire` and `.Release` ordering. `TimerWheel` stores active timers in a descending-sorted `Vec` (O(1) next-deadline lookup and O(1) no-op drain), channels drain in batches via `Channel.drain`, and `BorderWorker` mutates panels in place.

### 4.3 Native ARC C23 bridge (`pkg/carapace/macos/native/`)

All `.m` files compile with `-std=c23 -Wall -Wextra -Wshadow -fobjc-arc -Werror` and export only `carapace_mac_*` C ABI functions (with slice parameters declared as `(const T* ptr, uint64_t len)`). Blood never passes a `mut` local's address to retained or async C or Objective-C callbacks; callback contexts are allocated in C or Objective-C.

| File | Responsibility |
|---|---|
| `carapace_native.h` | Shared C ABI declarations and callback context structs for all native modules |
| `carapace_spi.m` | `dlopen(RTLD_NOLOAD)` SkyLight and HIServices SPI symbol resolver (`SpiProbeReport`), window list, info, alpha, sticky, corner-radius, and desktop-role queries, private focus SPI (`_SLPSSetFrontProcessWithOptions`, `SLPSPostEventRecordTo`), SkyLight event subscription with wake pipe, corner sliver cover windows |
| `carapace_ax.m` | `AXUIElement` wrappers, `AXIsProcessTrusted`, per-call messaging timeouts, `AXEnhancedUserInterface` burst-hoisting helpers, `Classify`, `ReadTitle`, `SetPosition`, `SetSize`, `Raise`, `Main`, `Focused`, `is_desktop_focused`, `ax_canary`, `is_minimize_disabled`, `is_rescuable_modal` |
| `carapace_appkit.m` | `NSApplication` delegate bridge, `NSScreen` display enumeration and `backingScaleFactor`, `NSWorkspace` app, Space, power, sleep, wake, and lock observers, `NSDistributedNotificationCenter` screen lock observer, `NSStatusItem` and `NSMenu`, borderless Carapace onboarding splash and drag placeholder `NSPanel`s, `NSAppearance`, accent, and Reduce Motion queries, `SMAppService` login item, `NSWorkspace.open` |
| `carapace_taps.m` | Global hotkey `CGEventTap` (`QOS_CLASS_USER_INTERACTIVE` background `CFRunLoop` and wake pipe), `ListenOnly` HID trackpad gesture `CGEventTap` (`CGEvent` type 29 to `NSEvent.allTouches`), `CGEventSource` pointer, button, and input counters, `CADisplayLink` frame ticker |
| `carapace_overlays.m` | GPU `CALayer` `BorderPanel` (`NSWindowSharingNone`), `CALayer` `SwipeOverlay` (`NSWindowSharingNone`, `root.opaque = YES`, `1x1` hide shrink + `malloc_zone_pressure_relief`), `ScreenCaptureKit` async workspace capture with `@autoreleasepool` in GCD completion handlers (no `ImageIO`) |
| `carapace_sys.m` | `posix_spawn` with `CLOEXEC_DEFAULT` (`16394i16`), `kern.bootsessionuuid` sysctl, monotonic uptime clock, `is_process_alive`, competing tiler process scan, wake-pipe helpers |

### 4.4 Ownership, determinism, and stdlib choices

- **Linear OS handles:** Native handles (`EventTapSession`, `SwipeTapSession`, `SkyObserverSession`, `DisplayLinkSession`, `PowerObserverSession`, `BorderPanel`, `SwipeOverlaySession`) are `pub linear struct` types with explicit `.close(move self)` teardown. They never enter `carapace.core`, persisted state, or cross-thread messages.
- **Deterministic ordering and HashDoS safety:** Use `std.OrderedMap<K, V>` or sorted `Vec` wherever iteration order is observable. Use `std.Map<K, V>` for internal lookup-only caches (`ObserveCacheState`, `WindowTable.settling`, `SwipeCompositor.pending`, `pass_trackers`). Use `std.SecureMap<K, V>` (`with_key(std.crypto.SipKey)` in pure code) for untrusted external keys.
- **Stdlib and builtin packages:** `std.json` (`@derive(std.Json)` and `Cursor`), `pkg/toml`, `pkg/regex`, `std.os` Unix sockets + `std.sys.Poll` (`kqueue`), `std.sys.Fs.write_durable` / `AtomicFile.commit_durable` (`F_FULLFSYNC`), and `std.sys.Process.ignore_sigpipe()`.

## 5. Alternatives considered

| Decision | Chosen design | Alternative rejected | Why |
|---|---|---|---|
| Workspace switching | Single native Space per display + off-screen parking | Multiple native macOS Spaces | Native Spaces break programmatic switching on macOS 27.3+ and enforce slow system animations. |
| Window manipulation | Public Accessibility API + dynamic `dlopen(RTLD_NOLOAD)` SkyLight SPI | SIP-disabled WindowServer injection | Disabling SIP weakens host security and breaks across macOS point releases. |
| Core language | Blood `0.0.22` (`caps: []` pure core + `pkg/verify` + `@budget`) | Maintaining the earlier Rust workspace | Blood enforces capability boundaries, linear OS handles, zero-alloc `@budget` gates, and `pkg/verify` proofs directly in the toolchain while matching or beating the Rust baseline on hot paths with fewer lines of code. |
| Swipe overlay background | Opaque workspace snapshot curtain (slide) | Fixed desktop wallpaper compositing via `ImageIO` + `CaptureWallpaper` | Holding decoded 4K desktop wallpapers and full-screen backing stores inflated idle memory from 12 MB to 111 MB and added `ImageIO` and distributed notification complexity. |
| Binary topology | Separate `carapace` CLI (`--lto=full --opt=s`, zero AppKit) and `carapace-daemon` (`--lto=thin`, `-O3`) | Single combined AppKit binary | Keeping `carapace` free of AppKit keeps CLI invocations fast (`329 KB`) without loading AppKit per command. |
| Default release CPU target | `BLOOD_CPU=apple-m1` (overrideable to `native`) | `BLOOD_CPU=native` by default | `apple-m1` runs on all M1 through M4+ Macs with full NEON SIMD and LSE atomics; `native` on M4 can emit M4-only instructions that trap on M1 to M3. |

## 6. Cross-cutting concerns

### 6.1 Security, privacy, and trust boundaries

- **SIP stays enabled.** Release binaries link only `/System/Library/Frameworks/*` and `/usr/lib/*`, enforced by `just otool-check`.
- **Least-privilege TCC grants.** Accessibility (plus System & App Protection Override on macOS 27.3+) is required for tiling. Screen Recording is optional and only used for animated swipe snapshots (without it, swipes switch workspaces immediately).
- **Local IPC isolation.** The Unix socket (`$TMPDIR/carapace.sock`) is `chmod 0600`, guarded with `flock`, and checks `getpeereid` (`std.os.unix_peer`) so only the owning user can send commands or subscribe.
- **Memory safety.** Zero `unsafe` appears in `.blood`. Native `.m` files compile with `-fobjc-arc -Wall -Wextra -Wshadow -Werror` and are tested under AddressSanitizer and UndefinedBehaviorSanitizer.

### 6.2 Reliability and crash recovery

Before Carapace tiles or parks a window, `Recovery` (`M30`/`M31`) records its original frame to `~/Library/Application Support/carapace/journal.json` using atomic durable writes (`F_FULLFSYNC`). On launch, `carapace-daemon` spawns a lightweight `--recover-parked` watchdog connected by a pipe; if the daemon crashes or receives `SIGKILL`, the watchdog unparks hidden windows immediately.

### 6.3 Testing, formal verification, and allocation budgets

Executable proofs run inside each package's `*_tests.blood` files under `blood test`:

| Package | `pkg/verify` proofs | Fail-first mutation gate (`verify.breaks`) |
|---|---|---|
| `carapace.types` | Geometry, insets, and rounding algebraic properties, `ReachTracker` | Mutated clamp or overlap bounds caught |
| `carapace.layout` | `Spec.explore` over tree edits (insert, remove, split, swap, resize, flatten, balance) checking partition coverage, disjointness, min-size bounds, and `check_invariants` | Broken split ratio or orphan node caught |
| `carapace.frames` | `Spec.explore` over `FrameWrites` permit monotonicity, `plan_frame_write` shrink undershoot, `Responsiveness` hang backoff | Stale permit acceptance or missing undershoot caught |
| `carapace.socket` | `Spec.explore` and `Spec.liveness_of` over `Connection` (`Reading`, `Dispatching`, `Writing`, `Closed`) and `SubscribeState` framing bounds | Unbounded buffer or dropped reply caught |
| `carapace.core` | `Spec.explore`, `Spec.refine_out`, `Spec.liveness_of`, and `ReachTracker` across `Wm` (`M0`, `M25`, `M26`, `M28`, `M30`, `M31`, `M34`), plus `verify.explore_dpor` for concurrent interleavings | Mutated invariant, leaked timer token, or dropped command reply caught |

Private `@budget(max_heap_allocs: 0)` test wrappers (never placed on exported cross-unit leaves, where `@budget` would inhibit inlining) gate:
- `Wm.step` idle `DisplayFrame` short-circuit
- `Wm.step` unchanged `ConfigChanged` short-circuit
- `CloseWatch.step_tick_into` 16 ms alpha poll tick
- `SwipeRecognizer` steady-state tracking frame
- `VirtualWorkspaces.for_each_window` read-only traversal
- `plan_frame_write` no-op and single-axis plans
- Hot `Rect` geometry and ASCII `text_equal` / `text_compare`

## 7. Build and release gates

Run these gates before landing changes:

- `blood check && blood test && blood lint pkg/carapace apps/` (or `just verify`)
- `just asan-macos` and `just ubsan-macos` when changing `pkg/carapace/macos` or `native/*.m`
- `just build && just otool-check` when changing binaries or native dependencies
- `blood bench` when changing hot paths in `carapace.core`, `carapace.macos`, or `carapace.socket`

## 8. Open questions and future work

- **Non-blocking `sky_notify_handler`:** Move synchronous `SLSGetWindowOwner` and `SLSConnectionGetPID` lookups off SkyLight's Mach delivery thread to lazy main-thread resolution.
- **Batched `SLSTransaction` overlay moves:** Combine multiple per-frame `SLSTransactionMoveWindowWithGroup` calls into one transaction with a dedicated register-only `move_overlay` FFI fast path.
- **Two-step PGO for `carapace-daemon`:** Evaluate Blood's `--pgo=generate` / `blood profile --profdata` / `--pgo=use` pipeline for release builds once real workload traces are recorded.
