# Blood architecture for Carapace

Carapace is a standalone macOS tiling window manager written in Blood `0.0.22`. It uses capability-isolated `caps: []` pure packages, algebraic `service` and `bundle` effects, `linear struct` OS handles, ARC C23 native bridges (`native/*.m`), and `pkg/verify` executable proofs.

## 1. Workspace layout and package DAG

Layers run strictly downward. Every pure package declares `caps: []` and no `ffi`. Zero `unsafe` appears in any `.blood` file.

| Layer | Blood package | Path | `caps` and `ffi` | Direct deps | Responsibility |
|---|---|---|---|---|---|
| 0 | `carapace.types` | `pkg/carapace/types` | `caps: []` | none | Identifiers (`WindowId`, `Pid`, `SpaceId`, `DisplayUuid`, `WorkspaceNumber`, `NodeId`), CoreGraphics-exact `Point`, `Size`, `Rect`, and `Insets`, `Direction`, `LayoutMode`, `SplitAxis`, `InvariantViolation`, Unicode NFC text helpers |
| 1 | `carapace.layout` | `pkg/carapace/layout` | `caps: []` | `carapace.types` | Pure layout engine: BSP, stack, accordion, and floating trees, workspaces, geometry fitting, gap math, focus, swap, move, resize, balance, flatten, and join commands to target frames |
| 1 | `carapace.frames` | `pkg/carapace/frames` | `caps: []` | `carapace.types` | Pure frame-write scheduler core: `WriteState`, `Permit`, `FrameWrites`, `FrameJob`, `FrameResult`, adaptive `plan_frame_write` (with macOS 27 `SHRINK_UNDERSHOOT`), `Responsiveness` EWMA and hang backoff, `classify_ax_failure`, spring animator math, `LatestPasses` |
| 1 | `carapace.config` | `pkg/carapace/config` | `caps: []` | `carapace.types`, `toml` (`.Blood`), `regex` (`.Blood`) | `Config`, TOML loader via `pkg/toml`, `REMOVED_KEYS` deprecation warnings, `[display.<pattern>]`, `[[rules]]` matchers (`pkg/regex`), `[bindings]`, `[swipe]`, `[borders]`, built-in themes and color resolution |
| 2 | `carapace.commands` | `pkg/carapace/commands` | `caps: []` | `carapace.types`, `carapace.config` | Command vocabulary: parser, formatter, query specs, config check, CLI reference and help text, JSON output models (`@derive(std.Json)`) |
| 2 | `carapace.socket` | `pkg/carapace/socket` | `ffi: Ffi { symbols: ["chmod"] }` | `carapace.types` | Unix domain socket protocol, non-blocking `Connection` state machine (`Reading`, `Dispatching`, `Writing`, `Closed`), `SubscribeState` 64 KiB stream and 1 MiB reply framing, `flock`, `0600` chmod, Darwin `getpeereid` (`std.os.unix_peer`), `kqueue` (`std.sys.Poll`) server and client |
| 3 | `carapace.core` | `pkg/carapace/core` | `caps: []` | `carapace.types`, `carapace.layout`, `carapace.frames`, `carapace.config`, `carapace.commands` | Pure window manager core: `Wm` root (`M0`), `bundle Observe` algebraic effects, all 35 explicit enum state machines (`M0` to `M35`), `Input`, `Event`, `Completion`, `Effect`, `TimerKind`, `Wm.check_invariants()`, deterministic simulated macOS (`sim.blood`) |
| 3 | `carapace.macos` | `pkg/carapace/macos` | `caps: [.Env]`, `test_caps: [.Fs]`, sole custom `Ffi` (`symbols: ["carapace_mac_*"]`, `native/carapace_*.m` ARC C23) | `carapace.types` | Sole macOS OS, FFI, AppKit, Accessibility, SkyLight, and ScreenCaptureKit boundary: `MacBridges` bundle, `linear struct` OS handles, `posix_spawn` with `CLOEXEC_DEFAULT`, dynamic `dlopen(RTLD_NOLOAD)` SkyLight SPI |
| 4 | `carapace_daemon` | `apps/carapace_daemon` | binary root (omit `caps:`, `ffi: Ffi { symbols: [] }`) | `carapace.{types,layout,frames,config,commands,core}`, `carapace.socket` (`allow_ffi: true`), `carapace.macos` (`caps: [.Env]`, `allow_ffi: true`) | AppKit daemon binary (`carapace-daemon`): `AppMachine` lifecycle, `layer` implementing `carapace.core.Observe` over `carapace.macos`, `FrameScheduler` worker pool, `EnhancedUiController`, `MultiWatchState` (kqueue `FsWatch`), `doctor`, `--recover-parked` watchdog, `ignore_sigpipe()`, signal handling |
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

## 2. Core Blood design rules

1. **Algebraic effect `bundle Observe`.**
   `carapace.core` defines granular pure services (`Clock`, `WindowServer`, `Displays`, `Pointer`, `Apps`, `Settings`, `AxQuery`) grouped into `pub bundle Observe`. `Wm.step(mut wm, input) -> Vec<Effect> needs { Observe }` requires zero vtables and swaps cleanly between `SimObserve` (in `sim.blood` and `pkg/verify`) and `MacObserve` (in `apps/carapace_daemon`).
2. **Typed `fails { ... }` and `Option<T>`.**
   Every reachable failure path uses typed Blood error sets (`ObserveError`, `AxError`, `FileError`, `SpawnError`, `ConfigError`, `CommandError`, `SocketError`) or `Option<T>`. No panicking slice indexing or unchecked casts appear in core or daemon code (`is_nan()` is checked before `.to_i32()` and `.to_u32()`).
3. **Deterministic ordering and HashDoS safety.**
   Use `std.OrderedMap<K, V>` (preserves order across `.remove()`) or sorted `Vec` wherever iteration order can be observed. Use `std.SecureMap<K, V>` (`with_key(std.crypto.SipKey)` inside pure code for determinism) for untrusted external keys (socket headers, config rule keys, arbitrary window or bundle strings).
4. **Zero-copy borrowing and 23-byte SSO discipline.**
   Use `get_view`, `keys_view`, `values_view`, `: view str` on slices, `std.bytes.Bytes` for framing and encoding, and `std.mem.take` or `std.mem.replace` instead of silent clones. Keep hot status and menu labels at most 23 bytes where practical. Never call `str.clear()` in pure tests (it demotes `Pure` tests to `HostEffectful`).
5. **Linear OS handles (`pub linear struct`) in `pkg/carapace/macos`.**
   Native handles (`EventTapSession`, `SwipeTapSession`, `SkyObserverSession`, `DisplayLinkSession`, `PowerObserverSession`, `BorderPanel`, `SwipeCompositorSession`) are `linear struct` types with explicit `.close(move self)` teardown. Native handles never enter `carapace.core`, persisted state, or cross-thread messages.
6. **Zero `unsafe` in `.blood` and sole ARC C23 native boundary.**
   Do not depend on external `pkg/objc` or `pkg/ui/inbox/darwin` (Blood blocks external deps requiring `std.Unsafe`). All Objective-C, AppKit, Accessibility, `CGEventTap`, `ScreenCaptureKit`, `QuartzCore`, and SkyLight SPI code lives in `pkg/carapace/macos/native/carapace_*.m`, compiled with `-std=c23 -Wall -Wextra -Wshadow -fobjc-arc -Werror`. Never pass the address of a Blood `mut` local to retained or async C or Objective-C callbacks; allocate callback contexts in C or Objective-C.
7. **Dynamic SkyLight resolution (`dlopen(RTLD_NOLOAD)`).**
   `native/carapace_spi.m` resolves SkyLight and HIServices private symbols via `dlopen("/System/Library/PrivateFrameworks/SkyLight.framework/Versions/A/SkyLight", RTLD_LAZY | RTLD_NOLOAD)` and `dlsym`. Release binaries link only public `/System/Library/Frameworks/*` and `/usr/lib/*` (no `ImageIO`), verified by `just otool-check`.
8. **Blood stdlib and builtin packages.**
   - JSON: `std.json` (`@derive(std.Json)`, `Cursor`, `encode`, `decode`).
   - TOML: `pkg/toml` (`source: .Blood`, `caps: []`).
   - Regex: `pkg/regex` (`source: .Blood`, `caps: []`).
   - File watching: kqueue `FsWatch` in `pkg/carapace/macos` driving pure `carapace.config.Watcher` and `MultiWatchState`.
   - Unix sockets and poll: `std.os` (`unix_listen`, `unix_accept`, `unix_connect`, `unix_peer`, `flock`, `set_nonblocking`), `std.sys.Poll` (`kqueue`), and a single `chmod` extern in `carapace.socket` (retrying `EINVAL` on Darwin `unix_accept`).
   - Atomic journal writes: `std.sys.Fs.write_durable` and `std.sys.AtomicFile.commit_durable` (`F_FULLFSYNC`).
   - Signals and subprocesses: `std.sys.Process.ignore_sigpipe()`, `std.sys.Signals`, and `std.sys.Command` (`posix_spawn`; never `fork()` without `exec()` on macOS).

## 3. Native C23 subsystem inventory (`pkg/carapace/macos/native/`)

All `.m` files compile with `-std=c23 -Wall -Wextra -Wshadow -fobjc-arc -Werror` and export only `carapace_mac_*` C ABI functions (with slice parameters declared as `(const T* ptr, uint64_t len)`).

| File | Responsibility |
|---|---|
| `carapace_native.h` | Shared C ABI declarations and callback context structs for all native modules |
| `carapace_spi.m` | `dlopen(RTLD_NOLOAD)` SkyLight and HIServices SPI symbol resolver (`SpiProbeReport`), window list, info, alpha, sticky, corner-radius, and desktop-role queries, private focus SPI (`_SLPSSetFrontProcessWithOptions`, `SLPSPostEventRecordTo`), SkyLight event subscription with wake pipe, corner sliver cover windows |
| `carapace_ax.m` | `AXUIElement` wrappers, `AXIsProcessTrusted`, per-call messaging timeouts, `AXEnhancedUserInterface` burst-hoisting helpers, `Classify`, `ReadTitle`, `SetPosition`, `SetSize`, `Raise`, `Main`, `Focused`, `is_desktop_focused`, `ax_canary`, `is_minimize_disabled`, `is_rescuable_modal` |
| `carapace_appkit.m` | `NSApplication` delegate bridge, `NSScreen` display enumeration and `backingScaleFactor`, `NSWorkspace` app, Space, power, sleep, wake, and lock observers, `NSDistributedNotificationCenter` screen lock observer, `NSStatusItem` and `NSMenu`, onboarding and drag placeholder `NSPanel`s, `NSAppearance`, accent, and Reduce Motion queries, `SMAppService` login item, `NSWorkspace.open` |
| `carapace_taps.m` | Global hotkey `CGEventTap` (background `CFRunLoop` and wake pipe), `ListenOnly` HID trackpad gesture `CGEventTap` (`CGEvent` type 29 to `NSEvent.allTouches`), `CGEventSource` pointer, button, and input counters, `CADisplayLink` frame ticker |
| `carapace_overlays.m` | GPU `CALayer` `BorderPanel` (`OverlayPanel`), 120fps `CALayer` `SwipeOverlay` (`NSWindowSharingNone`), `ScreenCaptureKit` async workspace capture and permission probe (no `ImageIO`) |
| `carapace_sys.m` | `posix_spawn` with `CLOEXEC_DEFAULT` (`16394i16`), `kern.bootsessionuuid` sysctl, monotonic uptime clock, `is_process_alive`, competing tiler process scan, wake-pipe helpers |

## 4. Exhaustive enum state machines (`M0` to `M35`)

Every phased machine in `carapace.core`, `carapace.socket`, and `apps/carapace_daemon` is modeled as an `enum` (or struct of `enum`s) carrying only the data valid in that state, with a total exhaustive `step` (no wildcard `_` over internal enums) and `check_invariants(self) -> Result<(), InvariantViolation>`:

- **Root and lifecycle (`M0` to `M4`):** `Phase` (`Idle`, `Busy { blocker, queued, replies }`), `Blocker` (`Reload`, `Restore`, `CommandRun`), `Lifecycle`, `Onboarding`, `Enablement`, `FrameWrites` (`Layout`, `Overview`, `Restoration`).
- **Spaces, windows, tracking, and drag (`M5` to `M11`):** `OverviewState` (`Closed`, `Open`, `Settling(Token)`), `FlushMode` (`Animate`, `Snap`), `DisplayModel` and `FocusedBy`, `WindowTable`, `Tracked`, `Tile` (`Untiled`, `Held`, `Tiled`), `TabEligibility`, `DragState`.
- **Focus, follow, and swipe (`M12` to `M18`):** `ClaimState`, `SyncState`, `RefocusState`, `FollowPhase`, `SwitchOrigin`, `LoopGuard`, `DirectSwitch`, `SwipeRecognizer` (`SwipeTimer`), `SwipeTransition` (`Idle`, `Capturing`, `Dragging`, `Settling`, `Cancelling`).
- **Frames, borders, hotkeys, and hooks (`M20` to `M24b`):** `DisplayLinkState`, `MinimumsLoad`, `DriverPhase`, `BorderWindow`, `AppSwitcher`, `Hooks`, `Reload`.
- **Virtual workspaces, parking, modals, and power (`M25` to `M28`):** `VirtualWorkspaces` (`DisplaySuspension`), `ParkTable` (`Visible`, `Settling`, `Parked`, `Restoring`, `RestoreStalled`, `Exempt`), `ModalRescue`, `SleepWake` (`Awake`, `Suspended`, `SettlingWake`), `LogoutGuard`.
- **UI, recovery, shell, close-fade, and socket (`M29` to `M35`):** `UiTimers`, `Recovery` (`Phase`, journal codec and salvage, restore), `AppMachine`, `Commands`, `CloseWatch` (`Idle`, `Active` with `Watching`, `Fading`, `Closing`), signals, and `carapace.socket.Connection` (`Reading`, `Dispatching`, `Writing`, `Closed`).

## 5. Verification plan (`pkg/verify`) and `@budget` targets

Executable proofs run directly inside each package's `*_tests.blood` files under `blood test`:

| Package | `pkg/verify` proofs | Fail-first mutation gate (`verify.breaks`) |
|---|---|---|
| `carapace.types` | Geometry, insets, and rounding algebraic properties, `ReachTracker` | Mutated clamp or overlap bounds caught |
| `carapace.layout` | `Spec.explore` over tree edits (insert, remove, split, swap, resize, flatten, balance) checking partition coverage, disjointness, min-size bounds, and `check_invariants` | Broken split ratio or orphan node caught |
| `carapace.frames` | `Spec.explore` over `FrameWrites` permit monotonicity, `plan_frame_write` shrink undershoot, `Responsiveness` hang backoff | Stale permit acceptance or missing undershoot caught |
| `carapace.socket` | `Spec.explore` and `Spec.liveness_of` over `Connection` (`Reading`, `Dispatching`, `Writing`, `Closed`) and `SubscribeState` framing bounds | Unbounded buffer or dropped reply caught |
| `carapace.core` | `Spec.explore`, `Spec.refine_out`, `Spec.liveness_of`, and `ReachTracker` across `Wm` (`M0` Busy and Reply totality, `M25` and `M26` show-before-hide and fight-back, `M28` SleepWake and LogoutGuard, `M30` and `M31` journal and restore, `M34` CloseWatch), plus `verify.explore_dpor` for tap-to-main and worker-to-main interleavings | Mutated invariant, leaked timer token, or dropped command reply caught |

### `@budget` and `@inline(always)` targets

- Mark tiny cross-unit geometry and math helpers in `carapace.types` and `carapace.layout` with `@inline(always)`.
- Never place `@budget` on exported cross-unit leaves (it blocks inlining); place `@budget(max_heap_allocs: 0)` on private test wrappers in `pkg/carapace/core/core_budget_tests.blood` gating:
  - `Wm.step` idle `DisplayFrame` short-circuit
  - `CloseWatch.step_tick_into` 16 ms alpha poll tick
  - `SwipeRecognizer` steady-state tracking frame
  - `plan_frame_write` no-op and single-axis plans
  - `VirtualWorkspaces.managed_windows` read-only traversal

## 6. Build and verification gates

Run these gates before landing changes:

- `blood check && blood test && blood lint pkg/carapace apps/` (or `just verify`)
- `just asan-macos` and `just ubsan-macos` when changing `pkg/carapace/macos` or `native/*.m`
- `just build && just otool-check` when changing binaries or native dependencies
- `blood bench` when changing hot paths in `carapace.core`, `carapace.macos`, or `carapace.socket`
