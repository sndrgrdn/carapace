# Gary WM Contributor Guide

This file is the engineering contract for Gary WM (`gary-wm`), a tiling window manager for macOS
that leaves System Integrity Protection on. `README.md` and `docs/` describe user behaviour.

## Scope

Gary WM (`GaryWM.app`, `com.sndrgrdn.gary-wm`) is a tiling window manager built for the Gary
ecosystem. It runs on macOS 27 and later, on Apple Silicon only.

The code and its Tear models (`tools/tear-models/`) are the specification: each behaviour is stated
by the test or model beside it. Legacy config keys listed in `gary_wm_config::REMOVED_KEYS` still
load with one deprecation warning per key, and removed commands answer as unknown commands.

## Layout

Layers run downward. A crate depends only on crates below it.

| Crate | What it is | Platform |
|---|---|---|
| `crates/gary-wm-cli` | The zero-AppKit `gary-wm` CLI binary and launcher | macOS |
| `crates/gary-wm` | The `gary-wm-daemon` binary: safe AppKit shell and real platform (`#![forbid(unsafe_code)]`) | macOS |
| `crates/gary-wm-core` | The window manager: models, coordinator, and every state machine against `Platform` ports, plus a simulated macOS | any |
| `crates/gary-wm-macos` | All macOS OS/FFI/AppKit/SkyLight wrappers: Accessibility, AppKit, SkyLight/CGS SPI, event taps, run loops, kqueue | macOS |
| `crates/gary-wm-commands` | The command vocabulary: parse, format, queries, reference, config check | any |
| `crates/gary-wm-config` | Config types, TOML loading, watcher | any |
| `crates/gary-wm-socket` | The CLI socket: protocol, server, client | unix |
| `crates/gary-wm-frames` | Frame-write scheduling: per-app queues, permits, passes, recovery, animation. Pure scheduler core plus the `driver` module | any |
| `crates/gary-wm-layout` | The pure layout engine: trees, workspaces, commands, to frames | any |
| `crates/gary-wm-types` | Identifiers, CoreGraphics-exact geometry, and the layout vocabulary the engine and commands share | any |

- Everything below `gary-wm-macos` is `#![forbid(unsafe_code)]`, has no platform dependency, and builds and tests
  on Linux. `gary-wm-core` never names an AppKit, Accessibility or SkyLight type.
- Native handles (`AXUIElement`, `CFRunLoop` values, Objective-C objects) never enter a model, persisted
  state or a cross-thread message. They stay in `gary-wm-macos`.
- `docs/architecture/` documents the window manager's design: its modules, every state machine,
  events and effects, ports, the simulated macOS, and how the root wires everything together. Read it
  before changing `gary-wm-core`, and update it in the same change.

## Explicit state machines

No implicit state machines. Any behaviour with modes or phases is an explicit state machine: lifecycle,
enable/disable, Space switching, drags, focus and refocus, tab holds, adoption, classification
settling, frame writes and retries, animation, overview, recovery, hotkey modes, config reload, socket
requests, onboarding.

- **No encoded state.** Do not encode state in combinations of `bool`s, `Option`s, timestamps, counters,
  generation numbers, `pending`/`holding`/`dismissed` flags, work items or high-water marks.
- **Shape.**
  - One `enum State` whose variants carry only the data valid in that state, so an illegal state cannot be
    represented.
  - One transition function, `step(&mut self, event: Event) -> Effects` (or `fn step(self, event) -> (Self,
    Effects)`). It is total: every state handles every event, with an exhaustive `match` and no `_` arm
    over our own enums.
  - Effects (I/O, timers, focus moves, frame writes, hooks) are returned as data for the caller to run,
    never performed inside the transition.
  - Timers and asynchronous completions arrive as events. A cancelled timer is a state that ignores its
    event, not a flag checked on arrival.
- Document each machine at its definition: states, events, and the transition table or a short diagram.
- If you touch code that contains an implicit state machine, convert it in the same change.

## Determinism

Every source of nondeterminism is an explicit input.

- No wall clock, monotonic clock, environment, randomness, thread or sleep in a pure crate
  (`clippy.toml` disallows the calls). Time is a value in the event or comes from an injected `Clock`.
- Iteration order must never leak into behaviour or output. `HashMap` and `HashSet` iterate in an order
  that differs between runs: use `BTreeMap`/`BTreeSet`, or sort, wherever the order can be observed.
- The same inputs give the same outputs, bit for bit, on every run and machine.

## Rust

- Edition 2024, the pinned toolchain, default `rustfmt`. `just check` runs clippy with `-D warnings`
  under the workspace lints.
- **No panics outside tests.** No `unwrap`, `expect`, `panic!`, `unreachable!`, `todo!`, slice indexing
  or arithmetic that can fail on reachable input. A crash leaves the user's windows tiled with no window
  manager. Return `Option` or `Result`, or restructure so the case cannot arise (a non-empty type, an
  enum, a newtype). Where an invariant truly rules the failure out, use `expect` under
  `#[expect(clippy::expect_used, reason = "...")]` on the smallest scope.
- Make illegal states unrepresentable: newtypes for identifiers and units, enums in place of booleans
  and strings, `NonZero*` and non-empty types where zero or empty is meaningless.
- Errors are enums that implement `std::error::Error` and `Display` by hand.
- Dependencies are few and deliberate: `serde_json`, `toml`, `libc`, `rustix` (safe syscalls for the socket
  transport), `unicode-normalization`, `unicode-segmentation`, the `objc2` family and `block2` (macOS
  crates only), and dev-dependency `fancy-regex` (`gary-wm-commands` JSON schema validation).
  Anything else needs a reason in your report. No async runtime.
- Text comparisons and extended grapheme cluster operations (canonical-equivalence equality, counting,
  splitting, trimming, and padding) use `gary_wm_types::swift::text`, not `==` on `str`,
  `char::is_whitespace`, `split_whitespace`, or direct Unicode crate calls. `gary_wm_types::swift` also
  holds the shared `min`, `max`, and float formatting helpers (`describe`, `describe_rect`).
- `unsafe` lives in `gary-wm-macos` and `gary-wm-cli` only, opted in per module with
  `#![allow(unsafe_code)]`. `crates/gary-wm` and everything below `gary-wm-macos` are `#![forbid(unsafe_code)]`. Every block has a `// SAFETY:` comment. Wrap raw handles in RAII types at once.
- Keep visibility narrow (`pub(crate)` first). Public items have doc comments. Use `#[must_use]` on
  values that must not be dropped.
- Code shape: keep Rust files under 800 non-test lines (1,500 hard cap, 1,000 for test files;
  `scripts/file-size.sh`), and split a module into a folder before it gets there.
- Personal paths, hostnames and credentials stay out of code, scripts and fixtures.

## Testing

Each layer answers a different question. Use the lightest one that reaches the risk.

1. **Unit and integration tests** pin behaviour in each crate's `tests/` suite (or a `#[cfg(test)]`
   module when private access is needed). Never weaken an assertion to make a change pass.
2. **Tear models** (`tools/tear-models/`, run via `just tear`) check properties and
   state-machine invariants across generated schedules and inputs.
   - Ground each property in a documented contract, a signature, an assertion in the code, or an
     existing test. Never write a restatement of the implementation.
   - Draw the whole documented domain, hostile inputs included. Do not narrow a generator, add a
     tolerance, or exclude a class of values to dodge a failure.
   - Test both directions: what valid input must produce, and what invalid input must not do.
   - Pin what the output means, not only that it is well formed.
   - Stateful models verify `check_invariants` after every step.
   - A failure is a finding (root-caused, fixed, or reported) or a bug in the model (noted with the
     fix). There is no third verdict. Never delete, weaken, or skip a failing property.
3. **`check_invariants`**. Every stateful type exposes `fn check_invariants(&self) -> Result<(),
   InvariantViolation>` naming the first rule broken. Tear models and
   `debug_assert!`s in the code all call the same checks.

Test support that a crate above needs (a fake filesystem, the simulated macOS, the classifiers tests
name) sits behind a `testing` or `sim` feature. None of it is in the default build.

## Live-system safety

A real window manager (`GaryWM.app`) may be running on the machine you work on. These
rules apply during development, debugging, and testing; the user can explicitly override them in a
request (for example, asking you to install, launch, quit, or switch window managers on their desk Mac).

- Unless the user explicitly asks, do not launch the app (`gary-wm app`, the bundle, `just run`), and
  do not run anything that moves, resizes, focuses, minimizes or closes windows, posts input events,
  warps the cursor, switches or creates Spaces, or changes a system setting. Do not kill, signal or
  reconfigure a running window manager unprompted.
- Unless the user explicitly asks, do not read or write the real `$TMPDIR/gary-wm.sock`,
  `~/.config/gary/wm.toml`, `~/Library/Logs/gary-wm.log` or
  the recovery journal. Tests always take every path as a parameter and use a temporary directory.
- The default test suite is hermetic: no Accessibility, no WindowServer, no network. A test that needs
  the live system is `#[ignore]`d and also gated on `GARY_WM_LIVE=1`.
- Automated live verification of the app happens on a disposable macOS VM (`just vm-*`), not on
  a desk Mac.

## Verification

`Justfile` is the single entry point for build, check, test, bundle, install, release, Tear, and VM commands.

- Run `just check` before reporting (`just check -p <crate>` when you own one crate).
- Run `just tear` for the Tear suite in `tools/tear-models/` (pass `--runs N` or `--time <duration>` for deeper runs).
- Report only what you ran and saw, with the command and its output. If something fails, say so.

## Documentation

- Update `README.md` and `docs/` in the same change whenever a command, config key, path, hook variable,
  output format or recovery behaviour changes, and verify every command and label against the source.
