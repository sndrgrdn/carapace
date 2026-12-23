# Development

Read [`AGENTS.md`](../AGENTS.md) and [`docs/architecture/blood-architecture.md`](architecture/blood-architecture.md) before changing code. They hold the engineering contract: package layering, capability isolation (`caps: []`), explicit state machines, determinism, `pkg/verify` proofs, and live-system safety.

## Prerequisites

- [Blood](https://github.com/anomalyco/blood) (`0.0.21`).
- [`just`](https://github.com/casey/just) for build, test, and install recipes.
- On macOS, the Xcode Command Line Tools (`codesign`, `actool`, `swiftc`).

## Package layout

Dependencies run downward only. Pure packages declare `caps: []` with no `ffi`, and zero `unsafe` appears in any `.blood` file.

| Path | Package | Responsibility |
|---|---|---|
| `apps/gary_wm_cli` | `gary_wm_cli` | Zero-AppKit `gary-wm` CLI binary and daemon launcher |
| `apps/gary_wm_daemon` | `gary_wm_daemon` | `gary-wm-daemon` binary: AppKit lifecycle, worker pools, platform executors, `doctor`, `--recover-parked` |
| `pkg/gary_wm/core` | `gary_wm.core` | Pure window manager core (`caps: []`): `Wm` (`M0`–`M34`), `bundle Observe`, deterministic `sim/` |
| `pkg/gary_wm/macos` | `gary_wm.macos` | Sole macOS OS/FFI boundary (`native/*.m` ARC C23), `linear struct` handles, dynamic SkyLight SPI |
| `pkg/gary_wm/commands` | `gary_wm.commands` | Command vocabulary: parser, formatter, queries, CLI docs, config checks |
| `pkg/gary_wm/config` | `gary_wm.config` | Config types, TOML loader (`pkg/toml`), watcher, Gary `insets.json` and `palette.toml` readers |
| `pkg/gary_wm/socket` | `gary_wm.socket` | Unix socket protocol, non-blocking `Connection` state machine, kqueue server and client |
| `pkg/gary_wm/frames` | `gary_wm.frames` | Pure frame-write scheduling, adaptive write planning, hang backoff, spring animation |
| `pkg/gary_wm/layout` | `gary_wm.layout` | Pure layout engine: trees, workspaces, water-filling solver, commands to frames |
| `pkg/gary_wm/types` | `gary_wm.types` | Identifiers, CoreGraphics geometry, and canonical Unicode NFC text helpers |

## Everyday commands

| Command | What it runs |
|---|---|
| `just check` | `blood check` across the workspace |
| `just test` | `blood test` across all packages (unit, integration, `pkg/verify` proofs, `@budget` gates) |
| `just lint` | `blood lint pkg/gary_wm apps/` (with `{"lexicon": true}`) |
| `just verify` | `just check`, `just test`, and `just lint` |
| `just build` | Release `--lto=thin` build of `build/gary-wm` and `build/gary-wm-daemon` |
| `just otool-check` | Release build + verify binaries link only `/System/Library/*` and `/usr/lib/*` |
| `just asan-macos` / `just ubsan-macos` | AddressSanitizer / UndefinedBehaviorSanitizer tests on `pkg/gary_wm/macos` |
| `just scrub-test` | Full uncached test run under `BLOOD_RT_SCRUB=1` |
| `scripts/check` | `blood check`, `blood lint`, `blood test`, `scripts/tests/test_bundle.py`, and `git diff --check` |
| `just bundle` | Signed Apple Silicon release bundle at `build/GaryWM.app` (pass `--debug` for a dev bundle) |
| `just install` | Builds `build/GaryWM.app`, installs it into `~/Applications/GaryWM.app`, and symlinks `~/.local/bin/gary-wm` |
| `scripts/package-release.sh <ver>` | Signs with `--timestamp`, notarizes with `notarytool`, staples, verifies Gatekeeper, and writes `dist/GaryWM-<ver>.zip` and `dist/gary-wm.rb` |
| `scripts/release.sh <ver>` | Cuts a notarized GitHub release and updates the Homebrew tap cask |

## Testing layers

Use the lightest test layer that reaches the risk:

1. **Unit and integration tests.** Pin behavior in each package's `*_tests.blood` suite (`blood test path/to/file_tests.blood`).
2. **`pkg/verify` models.** Prove state-machine invariants, liveness, refinement, and concurrency (`Spec.explore`, `Spec.refine_out`, `Spec.liveness_of`, `verify.explore_dpor`, `ReachTracker`, and mandatory fail-first `verify.breaks` mutation gates).
3. **`@budget` and sanitizers.** Gate zero-allocation hot paths with `@budget(max_heap_allocs: 0)` and test `pkg/gary_wm/macos` under `--asan` and `--ubsan`.

## Live-system safety and Tart VM

The default test suite is hermetic: no Accessibility, no WindowServer, no network, and temporary directories for all paths.

Live verification runs inside a disposable [Tart](https://tart.run) VM (`macos-27-dev` by default, override with `GARY_WM_VM`). Every VM script checks an ownership marker under `tmp/vm/owned/` and uses a project-scoped SSH key (`tmp/vm/id_ed25519`) with `-F /dev/null` so nothing in `~/.ssh` is touched. Set `GARY_WM_VM_DRY_RUN=1` to print commands without running them.

| Command | What it does |
|---|---|
| `scripts/vm-setup.sh` | Clones the base macOS 27 image into `macos-27-dev`, configures SSH and TCC permissions, disables `mru-spaces` and native swoosh, builds guest helpers from `scripts/vm/tools/`, and snapshots `macos-27-dev-clean`. |
| `scripts/vm-reset.sh` | Resets `macos-27-dev` from `macos-27-dev-clean` via copy-on-write clone. |
| `scripts/vm-stop.sh` | Stops `macos-27-dev`. |
| `scripts/vm-install.sh` | Builds a debug bundle, copies it into the guest, launches it, waits for `STATUS:READY`, and fetches `gary-wm.log` to `tmp/vm/logs/`. |
| `scripts/vm-check.sh [steps]` | Runs `scripts/vm/check.py` inside the guest and writes the JSON report and log to `tmp/vm/reports/`. |

## Documentation checks

Update `README.md` and `docs/` in the same change whenever a command, config key, path, hook variable, or output format changes.
