# Blood architecture for Gary WM

This blueprint maps `/Users/sander/Developer/gary-wm` (10 Rust crates and Tear models) onto an idiomatic Blood `0.0.21` workspace in `/Users/sander/Developer/gary-wm-blood`. It is designed as native Blood (capability-isolated `caps: []` pure packages, algebraic `service`/`bundle` effects, `linear struct` OS handles, ARC C23 `native/*.m`, and `pkg/verify` proofs), not Rust-in-Blood.

## 1. Workspace layout and package DAG

Layers run strictly downward. Every pure package declares `caps: []` and no `ffi`. Zero `unsafe` appears in any `.blood` file.

| Layer | Blood package | Path | `caps` & `ffi` | Direct deps | Responsibility |
|---|---|---|---|---|---|
| 0 | `gary_wm.types` | `pkg/gary_wm/types` | `caps: []` | none | Identifiers (`WindowId`, `Pid`, `SpaceId`, `DisplayUuid`, `WorkspaceNumber`, `NodeId`), CoreGraphics-exact `Point`/`Size`/`Rect`/`Insets`, `Direction`, `LayoutMode`, `SplitAxis`, `InvariantViolation`, Unicode/text helpers |
| 1 | `gary_wm.layout` | `pkg/gary_wm/layout` | `caps: []` | `gary_wm.types` | Pure layout engine: BSP/stack/accordion/floating trees, workspaces, geometry fitting, gap math, focus/swap/move/resize/balance/flatten/join commands to target frames |
| 1 | `gary_wm.frames` | `pkg/gary_wm/frames` | `caps: []` | `gary_wm.types` | Pure frame-write scheduler core: `WriteState`, `Permit`, `FrameWrites`, `FrameJob`, `FrameResult`, adaptive `plan_frame_write` (with macOS 27 `SHRINK_UNDERSHOOT`), `Responsiveness` EWMA/hang backoff, `classify_ax_failure`, spring animator math, `LatestPasses` |
| 1 | `gary_wm.config` | `pkg/gary_wm/config` | `caps: []` | `gary_wm.types`, `toml` (`.Blood`), `regex` (`.Blood`) | `Config`, TOML 1.1/1.0 loader via `pkg/toml`, `REMOVED_KEYS` deprecation warnings, `[display.<pattern>]`, `[[rules]]` matchers (`pkg/regex`), `[bindings]`, `[swipe]`, `[borders]`, Gary palette (`palette.toml`, `theme.json`, `insets.json`) |
| 2 | `gary_wm.commands` | `pkg/gary_wm/commands` | `caps: []` | `gary_wm.types`, `gary_wm.config` | Command vocabulary: parser, formatter, query specs, config check, CLI reference/help text, JSON output models (`@derive(std.Json)`) |
| 2 | `gary_wm.socket` | `pkg/gary_wm/socket` | `ffi: Ffi { symbols: ["chmod"] }` | `gary_wm.types` | Unix domain socket protocol, non-blocking `Connection` state machine (`Reading`/`Dispatching`/`Writing`/`Closed`), `SubscribeState` 64 KiB stream / 1 MiB reply framing, `flock`, `0600` chmod, Darwin `getpeereid` (`std.os.unix_peer`), `kqueue` (`std.sys.Poll`) server and client |
| 3 | `gary_wm.core` | `pkg/gary_wm/core` | `caps: []` | `gary_wm.types`, `gary_wm.layout`, `gary_wm.frames`, `gary_wm.config`, `gary_wm.commands` | Pure window manager core: `Wm` root (`M0`), `bundle Observe` algebraic effects, all 35 explicit enum state machines (`M0`–`M35`), `Input`/`Event`/`Completion`/`Effect`/`TimerKind`, `Wm.check_invariants()`, deterministic simulated macOS (`sim/`) |
| 3 | `gary_wm.macos` | `pkg/gary_wm/macos` | `caps: [.Env]`, `test_caps: [.Fs]`, sole custom `Ffi` (`symbols: ["gary_wm_mac_*"]`, `native/*.m` ARC C23) | `gary_wm.types` | Sole macOS OS/FFI/AppKit/AX/SkyLight/ScreenCaptureKit boundary: `MacBridges` bundle, `linear struct` OS handles, `posix_spawn` with `CLOEXEC_DEFAULT`, dynamic `dlopen(RTLD_NOLOAD)` SkyLight SPI |
| 4 | `gary_wm_daemon` | `apps/gary_wm_daemon` | binary root (omit `caps:`, `ffi: Ffi { symbols: [] }`) | `gary_wm.{types,layout,frames,config,commands,core}`, `gary_wm.socket` (`allow_ffi: true`), `gary_wm.macos` (`caps: [.Env]`, `allow_ffi: true`) | AppKit daemon binary (`gary-wm-daemon`): `AppMachine` lifecycle, `layer` implementing `gary_wm.core.Observe` over `gary_wm.macos`, `FrameScheduler` worker pool, `EnhancedUiController`, `MultiWatchState` (kqueue `FsWatch`), `doctor`, `--recover-parked` watchdog, `ignore_sigpipe()`, signal handling |
| 4 | `gary_wm_cli` | `apps/gary_wm_cli` | binary root (omit `caps:`, `ffi: Ffi { symbols: [] }`) | `gary_wm.types`, `gary_wm.commands`, `gary_wm.socket` (`allow_ffi: true`) | Zero-AppKit fast CLI binary (`gary-wm`): arg dispatch, Unix socket client, `subscribe` streaming, daemon launcher (`posix_spawn`), `version`, `help` |

All library packages declare `test_deps: [Dep { name: "verify", source: .Blood }]` for `pkg/verify` proofs.

```text
gary_wm.types
├── gary_wm.layout
├── gary_wm.frames
├── gary_wm.config ──▶ gary_wm.commands
├── gary_wm.socket
└── gary_wm.macos
        │
        ▼ (pure deps only: types, layout, frames, config, commands)
   gary_wm.core
        │
        ├──▶ apps/gary_wm_daemon (+ socket, macos)
        └──▶ apps/gary_wm_cli    (types, commands, socket only — zero AppKit)
```

## 2. Idiomatic Blood shifts (not Rust-in-Blood)

1. **Algebraic effect `bundle Observe` replaces `&dyn Observe`.**
   `gary_wm.core` defines granular pure services (`Clock`, `WindowServer`, `Displays`, `Pointer`, `Apps`, `Settings`, `AxQuery`) grouped into `pub bundle Observe`. `Wm.step(mut wm, input) -> Vec<Effect> needs { Observe }` requires zero vtables and swaps cleanly between `layer SimObserve` (in `sim/` and `pkg/verify`) and `layer MacObserve` (in `apps/gary_wm_daemon`).
2. **Typed `fails { ... }` and `Option<T>` replace `unwrap`/`expect`/`panic!`.**
   Every reachable failure path uses typed Blood error sets (`ObserveError`, `AxError`, `FileError`, `SpawnError`, `ConfigError`, `CommandError`, `SocketError`) or `Option<T>`. No panicking slice indexing or unchecked casts (`is_nan()` guarded before `.to_i32()`/`.to_u32()`).
3. **Deterministic ordering and HashDoS safety.**
   Use `std.OrderedMap<K, V>` (preserves order across `.remove()`) or sorted `Vec` wherever iteration order can be observed. Use `std.SecureMap<K, V>` (`with_key(std.crypto.SipKey)` inside pure code for determinism) for untrusted external keys (socket headers, config rule keys, arbitrary window/bundle strings).
4. **Zero-copy borrowing and 23-byte SSO discipline.**
   Use `get_view`, `keys_view`, `values_view`, `: view str` on slices, `std.bytes.Bytes` for framing/encoding, and `std.mem.take`/`replace` instead of silent clones. Keep hot status/menu labels `<= 23` bytes where practical. Never call `str.clear()` in pure tests (demotes `Pure` to `HostEffectful`).
5. **Linear OS handles (`pub linear struct`) in `pkg/gary_wm/macos`.**
   Native handles (`EventTapSession`, `SwipeTapSession`, `SkyObserverSession`, `DisplayLinkSession`, `PowerObserverSession`, `BorderOverlayHandle`, `SwipeCompositorSession`) are `linear struct` types with explicit `.close(move self)` teardown. Native handles never enter `gary_wm.core`, persisted state, or cross-thread messages.
6. **Zero `unsafe` in `.blood`; sole ARC C23 native boundary.**
   Do not depend on external `pkg/objc` or `pkg/ui/inbox/darwin` (Blood `0.0.21` rejects external deps requiring `std.Unsafe`). All Objective-C, AppKit, Accessibility, `CGEventTap`, `ScreenCaptureKit`, `QuartzCore`, and SkyLight SPI code lives in `pkg/gary_wm/macos/native/*.m`, compiled with `-std=c23 -Wall -Wextra -Wshadow -fobjc-arc -Werror`. Never pass the address of a Blood `mut` local to retained or async C/ObjC callbacks; allocate callback contexts in C/ObjC.
7. **Dynamic SkyLight resolution (`dlopen(RTLD_NOLOAD)`).**
   `native/gary_wm_spi.m` resolves SkyLight/HIServices private symbols via `dlopen("/System/Library/PrivateFrameworks/SkyLight.framework/Versions/A/SkyLight", RTLD_LAZY | RTLD_NOLOAD)` + `dlsym`. Release binaries link only public `/System/Library/Frameworks/*` and `/usr/lib/*`, verified by `just otool-check`.
8. **Blood stdlib & builtin packages over reimplementation.**
   - JSON: `std.json` (`@derive(std.Json)`, `Cursor`, `encode`/`decode`)
   - TOML: `pkg/toml` (`source: .Blood`, `caps: []`)
   - Regex: `pkg/regex` (`source: .Blood`, `caps: []`)
   - File watching: kqueue `FsWatch` in `pkg/gary_wm/macos` driving pure `gary_wm.config.Watcher` / `MultiWatchState` (matching the Rust oracle with zero extra external FFI deps)
   - Unix sockets & poll: `std.os` (`unix_listen`, `unix_accept`, `unix_connect`, `unix_peer`, `flock`, `set_nonblocking`) + `std.sys.Poll` (`kqueue`) + tiny `chmod` extern in `gary_wm.socket` (retrying `EINVAL` on Darwin `unix_accept`)
   - Atomic journal writes: `std.sys.Fs.write_durable` / `std.sys.AtomicFile.commit_durable` (`F_FULLFSYNC`)
   - Signals & subprocesses: `std.sys.Process.ignore_sigpipe()`, `std.sys.Signals`, `std.sys.Command` (`posix_spawn`; never `fork()` without `exec()` on macOS)

## 3. Native C23 subsystem inventory (`pkg/gary_wm/macos/native/*.m`)

All `.m` files compile with `-std=c23 -Wall -Wextra -Wshadow -fobjc-arc -Werror` and export only `gary_wm_mac_*` C ABI functions (all slice params declared as `(const T* ptr, uint64_t len)`).

| File | Responsibility |
|---|---|
| `gary_wm_spi.m` | `dlopen(RTLD_NOLOAD)` SkyLight/HIServices SPI symbol resolver (`SpiProbeReport`), window list/info/alpha/sticky/corner-radius/desktop-role queries, private focus SPI (`_SLPSSetFrontProcessWithOptions`, `SLPSPostEventRecordTo`), SkyLight event subscription with wake pipe, corner sliver cover windows |
| `gary_wm_ax.m` | `AXUIElement` wrappers, `AXIsProcessTrusted`, per-call messaging timeouts, `AXEnhancedUserInterface` burst-hoisting helpers, `Classify`/`ReadTitle`/`SetPosition`/`SetSize`/`Raise`/`Main`/`Focused`, `is_desktop_focused`, `ax_canary`, `is_minimize_disabled`, `is_rescuable_modal` |
| `gary_wm_appkit.m` | `NSApplication` delegate bridge, `NSScreen` display enumeration and `backingScaleFactor`, `NSWorkspace` app/Space/power/sleep/wake/lock observers, `NSDistributedNotificationCenter` screen lock observer, `NSStatusItem` & `NSMenu`, onboarding & drag placeholder `NSPanel`s, `NSAppearance`/accent/Reduce Motion queries, `SMAppService` login item, `NSWorkspace.open` |
| `gary_wm_taps.m` | Global hotkey `CGEventTap` (background `CFRunLoop` + wake pipe), `ListenOnly` HID trackpad gesture `CGEventTap` (`CGEvent` type 29 -> `NSEvent.allTouches`), `CGEventSource` pointer/button/input counters, `CADisplayLink` frame ticker |
| `gary_wm_overlays.m` | GPU `CALayer` `BorderPanel` (`OverlayPanel`), 120fps `CALayer` `SwipeOverlay` (`NSWindowSharingNone`), `ScreenCaptureKit` async workspace & wallpaper capture + permission probe |
| `gary_wm_sys.m` | `posix_spawn` with `CLOEXEC_DEFAULT` (`16394i16`), `kern.bootsessionuuid` sysctl, monotonic uptime clock, `is_process_alive`, competing tiler process scan, wake-pipe helpers |

## 4. Exhaustive enum state machines (`M0`–`M35`)

Every phased machine in `gary_wm.core`, `gary_wm.socket`, and `apps/gary_wm_daemon` is modeled as an `enum` (or struct of `enum`s) carrying only the data valid in that state, with a total exhaustive `step` (no wildcard `_` over internal enums) and `check_invariants(self) -> Result<(), InvariantViolation>`:

- **Root & lifecycle (`M0`–`M4`):** `Phase` (`Idle`, `Busy { blocker, queued, replies }`), `Blocker` (`Reload`, `Restore`, `CommandRun`), `Lifecycle`, `Onboarding`, `Enablement`, `FrameWrites` (`Layout`, `Overview`, `Restoration`).
- **Spaces, windows, tracking, drag (`M5`–`M11`):** `OverviewState` (`Closed`, `Open`, `Settling(Token)`), `FlushMode` (`Animate`, `Snap`), `DisplayModel` / `FocusedBy`, `WindowTable`, `Tracked` / `Tile` (`Untiled`, `Held`, `Tiled`) / `TabEligibility`, `DragState`.
- **Focus, follow, swipe (`M12`–`M18`):** `ClaimState`, `SyncState`, `RefocusState`, `FollowPhase`, `SwitchOrigin`, `LoopGuard`, `DirectSwitch`, `SwipeRecognizer` (`SwipeTimer`), `SwipeTransition` (`Idle`, `Capturing`, `Dragging`, `Settling`, `Cancelling`).
- **Frames, borders, hotkeys, hooks (`M20`–`M24b`):** `DisplayLinkState`, `MinimumsLoad`, `DriverPhase`, `BorderWindow`, `AppSwitcher`, `Hooks`, `Reload`.
- **Virtual workspaces, parking, modals, power (`M25`–`M28`):** `VirtualWorkspaces` (`DisplaySuspension`), `ParkTable` (`Visible`, `Settling`, `Parked`, `Restoring`, `RestoreStalled`, `Exempt`), `ModalRescue`, `SleepWake` (`Awake`, `Suspended`, `SettlingWake`), `LogoutGuard`.
- **UI, recovery, shell, close-fade, socket (`M29`–`M35`):** `UiTimers`, `Recovery` (`Phase`, journal codec/salvage, restore), `AppMachine`, `Commands`, `CloseWatch` (`Idle`, `Active` + `Watching`/`Fading`/`Closing`), signals, and `gary_wm.socket.Connection` (`Reading`, `Dispatching`, `Writing`, `Closed`).

## 5. Verification plan (`pkg/verify`) and `@budget` targets

Blood's `pkg/verify` replaces Rust's Tear models (`tools/tear-models/`) directly inside `*_tests.blood`:

| Package | `pkg/verify` proofs | Fail-first mutation gate (`verify.breaks`) |
|---|---|---|
| `gary_wm.types` | Geometry/insets/rounding algebraic properties, `ReachTracker` | Mutated clamp/overlap bounds caught |
| `gary_wm.layout` | `Spec.explore` over tree edits (insert, remove, split, swap, resize, flatten, balance) checking partition coverage, disjointness, min-size bounds, and `check_invariants` | Broken split ratio or orphan node caught |
| `gary_wm.frames` | `Spec.explore` over `FrameWrites` permit monotonicity, `plan_frame_write` shrink undershoot, `Responsiveness` hang backoff | Stale permit acceptance or missing undershoot caught |
| `gary_wm.socket` | `Spec.explore` + `Spec.liveness_of` over `Connection` (`Reading`/`Dispatching`/`Writing`/`Closed`) and `SubscribeState` framing bounds | Unbounded buffer or dropped reply caught |
| `gary_wm.core` | `Spec.explore` + `Spec.refine_out` + `Spec.liveness_of` + `ReachTracker` across `Wm` (`M0` Busy/Reply totality, `M25`/`M26` show-before-hide & fight-back, `M28` SleepWake/LogoutGuard, `M30`/`M31` journal & restore, `M34` CloseWatch), plus `verify.explore_dpor` for tap-to-main / worker-to-main interleavings | Mutated invariant, leaked timer token, or dropped command reply caught |

### `@budget` and `@inline(always)` targets

- Mark tiny cross-unit geometry/math helpers in `gary_wm.types` and `gary_wm.layout` with `@inline(always)`.
- Never place `@budget` on exported cross-unit leaves (it blocks inlining); place `@budget(max_heap_allocs: 0)` on private test wrappers gating:
  - `Wm.step` idle `DisplayFrame` short-circuit
  - `CloseWatch.step_tick_into` 16 ms alpha poll tick
  - `SwipeRecognizer` steady-state tracking frame
  - `plan_frame_write` no-op and single-axis plans
  - `VirtualWorkspaces.managed_windows` read-only traversal

## 6. Parallel implementer ownership map

Each implementer owns exactly one package directory (zero file overlap). `docs/parity-matrix.md` (owned by `@feature-checker`) is the 1-to-1 behavior oracle.

| Wave | Worker | Owned path (exclusive) | Depends on |
|---|---|---|---|
| 1 | `impl-types` | `pkg/gary_wm/types/**` | scaffold |
| 2 | `impl-layout` | `pkg/gary_wm/layout/**` | Wave 1 (`types`) |
| 2 | `impl-frames` | `pkg/gary_wm/frames/**` | Wave 1 (`types`) |
| 2 | `impl-config` | `pkg/gary_wm/config/**` | Wave 1 (`types`) |
| 2 | `impl-socket` | `pkg/gary_wm/socket/**` | Wave 1 (`types`) |
| 2 | `impl-macos` | `pkg/gary_wm/macos/**` | Wave 1 (`types`) |
| 3 | `impl-commands` | `pkg/gary_wm/commands/**` | Wave 2 (`config`) |
| 3 | `impl-core` | `pkg/gary_wm/core/**` | Wave 2 (`layout`, `frames`, `config`) + `commands` |
| 4 | `impl-cli` | `apps/gary_wm_cli/**` | `commands`, `socket` |
| 4 | `impl-daemon` | `apps/gary_wm_daemon/**` | `core`, `socket`, `macos` |
