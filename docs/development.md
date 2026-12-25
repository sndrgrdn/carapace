# Development

Read [`AGENTS.md`](../AGENTS.md) and [`docs/architecture/blood-architecture.md`](architecture/blood-architecture.md) before changing code. They define the engineering contract: package layering, capability isolation (`caps: []`), explicit state machines, determinism, `pkg/verify` proofs, and live-system safety.

## Prerequisites

- [Blood](https://github.com/anomalyco/blood) (`0.0.22`).
- [`just`](https://github.com/casey/just) for build, test, and install recipes.
- On macOS, the Xcode Command Line Tools (`codesign`, `actool`, `swiftc`).

## Package layout

Dependencies run downward only. Pure packages declare `caps: []` with no `ffi`, and zero `unsafe` appears in any `.blood` file.

| Path | Package | Responsibility |
|---|---|---|
| `apps/carapace_cli` | `carapace_cli` | Zero-AppKit `carapace` CLI binary and daemon launcher |
| `apps/carapace_daemon` | `carapace_daemon` | `carapace-daemon` binary: AppKit lifecycle, worker pools, platform executors, `doctor`, `--recover-parked` |
| `pkg/carapace/core` | `carapace.core` | Pure window manager core (`caps: []`): `Wm` (`M0` to `M34`), `bundle Observe`, deterministic `sim.blood` |
| `pkg/carapace/macos` | `carapace.macos` | Sole macOS OS and FFI boundary (`native/carapace_*.m` ARC C23), `linear struct` handles, dynamic SkyLight SPI |
| `pkg/carapace/commands` | `carapace.commands` | Command vocabulary: parser, formatter, queries, CLI docs, config checks |
| `pkg/carapace/config` | `carapace.config` | Config types, TOML loader (`pkg/toml`), rules, bindings, themes, file watcher state |
| `pkg/carapace/socket` | `carapace.socket` | Unix socket protocol, non-blocking `Connection` state machine, kqueue server and client |
| `pkg/carapace/frames` | `carapace.frames` | Pure frame-write scheduling, adaptive write planning, hang backoff, spring animation |
| `pkg/carapace/layout` | `carapace.layout` | Pure layout engine: trees, workspaces, water-filling solver, commands to frames |
| `pkg/carapace/types` | `carapace.types` | Identifiers, CoreGraphics geometry, and canonical Unicode NFC text helpers |

## Everyday commands

| Command | What it runs |
|---|---|
| `just check` | `blood check` across the workspace |
| `just test` | `blood test` across all packages (unit, integration, `pkg/verify` proofs, `@budget` gates) |
| `just lint` | `blood lint pkg/carapace apps/` (with `{"lexicon": true}`) |
| `just verify` | `just check`, `just test`, and `just lint` |
| `blood bench` | Runs package benchmarks (`core_bench.blood`, `borders_bench.blood`, `socket_bench.blood`) |
| `just build` | Release build of `build/carapace` (`--lto=full --opt=s`) and `build/carapace-daemon` (`--lto=thin`) |
| `just build-dev` | Dev build of `build/carapace` and `build/carapace-daemon` |
| `just otool-check` | Release build and check that binaries link only `/System/Library/*` and `/usr/lib/*` |
| `just asan-macos` | AddressSanitizer tests on `pkg/carapace/macos` |
| `just ubsan-macos` | UndefinedBehaviorSanitizer tests on `pkg/carapace/macos` |
| `just scrub-test` | Full uncached test run under `BLOOD_RT_SCRUB=1` |
| `scripts/check` | `blood check`, `blood lint`, `blood test`, `scripts/tests/test_bundle.py`, and `git diff --check` |
| `just bundle` | Signed Apple Silicon release bundle at `build/Carapace.app` (pass `--debug` for a dev bundle) |
| `just install` | Builds `build/Carapace.app`, installs it into `~/Applications/Carapace.app`, and symlinks `~/.local/bin/carapace` |
| `scripts/package-release.sh <ver>` | Signs with `--timestamp`, notarizes with `notarytool`, staples, verifies Gatekeeper, and writes `dist/Carapace-<ver>.zip` and `dist/carapace.rb` |
| `scripts/release.sh <ver>` | Cuts a notarized GitHub release and updates the Homebrew tap cask |

## Testing layers

Use the lightest test layer that reaches the risk:

1. **Unit and integration tests.** Pin behavior in each package's `*_tests.blood` suite (`blood test path/to/file_tests.blood`).
2. **`pkg/verify` models.** Prove state-machine invariants, liveness, refinement, and concurrency (`Spec.explore`, `Spec.refine_out`, `Spec.liveness_of`, `verify.explore_dpor`, `ReachTracker`, and mandatory fail-first `verify.breaks` mutation gates).
3. **`@budget` and sanitizers.** Gate zero-allocation hot paths with `@budget(max_heap_allocs: 0)` and test `pkg/carapace/macos` under `--asan` and `--ubsan`.

## Live-system safety and Tart VM

The default test suite is hermetic: no Accessibility, no WindowServer, no network, and temporary directories for all paths.

Live verification runs inside a disposable [Tart](https://tart.run) VM (`macos-27-dev` by default; override with `CARAPACE_VM`). Every VM script checks an ownership marker under `tmp/vm/owned/` and uses a project-scoped SSH key (`tmp/vm/id_ed25519`) with `-F /dev/null` so nothing in `~/.ssh` is touched. Set `CARAPACE_VM_DRY_RUN=1` to print commands without running them.

| Command | What it does |
|---|---|
| `scripts/vm-setup.sh` | Clones the base macOS 27 image into `macos-27-dev`, configures SSH and TCC permissions, disables `mru-spaces` and native swoosh, builds guest helpers from `scripts/vm/tools/`, and snapshots `macos-27-dev-clean`. |
| `scripts/vm-reset.sh` | Resets `macos-27-dev` from `macos-27-dev-clean` via copy-on-write clone. |
| `scripts/vm-stop.sh` | Stops `macos-27-dev`. |
| `scripts/vm-install.sh` | Builds a debug bundle, copies it into the guest, launches it, waits for `STATUS:READY`, and fetches `carapace.log` to `tmp/vm/logs/`. |
| `scripts/vm-check.sh [steps]` | Runs `scripts/vm/check.py` inside the guest and writes the JSON report and log to `tmp/vm/reports/`. |

## Documentation checks

Update `README.md` and `docs/` in the same change whenever a command, config key, path, hook variable, or output format changes.
