# Development

This page is the contributor guide for Gary WM. Read [`AGENTS.md`](../AGENTS.md) before changing code; it holds the engineering contract (crate layering, explicit state machines, determinism, the no-panic rule, and live-system safety).

## Prerequisites

- [rustup](https://rustup.rs) (the Rust toolchain is pinned in `rust-toolchain.toml` and installs automatically).
- [`just`](https://github.com/casey/just) for build, test, and VM recipes.
- On macOS, the Xcode Command Line Tools (`codesign`, `actool`, `swiftc`).

## Crate layout

Dependencies run downward only. Every crate below `gary-wm-macos` uses `#![forbid(unsafe_code)]`, has no macOS dependency, and builds and tests on Linux.

| Path | Responsibility | Platform |
|---|---|---|
| `crates/gary-wm-cli` | Zero-AppKit `gary-wm` CLI binary and daemon launcher | macOS |
| `crates/gary-wm` | `gary-wm-daemon` binary: safe AppKit shell (`#![forbid(unsafe_code)]`), platform wiring, CLI helpers | macOS |
| `crates/gary-wm-core` | Window manager models, coordinator, explicit state machines, and simulated macOS (`sim` feature) | Any |
| `crates/gary-wm-macos` | Safe wrappers over Accessibility, AppKit, SkyLight SPI, event taps, run loops, and kqueue | macOS |
| `crates/gary-wm-commands` | Command vocabulary: parser, formatter, queries, CLI docs, config checks | Any |
| `crates/gary-wm-config` | Config types, TOML loader, watcher, Gary `insets.json` and `palette.toml` readers | Any |
| `crates/gary-wm-socket` | Unix socket protocol, server, and client | Unix |
| `crates/gary-wm-frames` | Frame-write scheduling, adaptive write planning, and per-app queues | Any |
| `crates/gary-wm-layout` | Pure layout engine: trees, workspaces, commands to frames | Any |
| `crates/gary-wm-types` | Identifiers, CoreGraphics geometry, and canonical Unicode text helpers | Any |

## Everyday commands

| Command | What it runs |
|---|---|
| `just build` | `cargo build --workspace` |
| `just check` | `scripts/check`: `rustfmt`, file-size limits, `clippy -D warnings`, all tests, and doc tests. Pass `-p <crate>` for one crate. |
| `just test` | `cargo test --workspace --all-features` (or `cargo nextest`) plus bundling regressions in `scripts/tests/` |
| `just tear` | All 18 Tear property and state-machine models in `tools/tear-models/` (pass `--runs N` or `--time <duration>`) |
| `just bundle` | Signed Apple Silicon release bundle at `build/GaryWM.app` (pass `--debug` for a debug bundle) |
| `just install` | Builds `build/GaryWM.app`, installs it into `~/Applications/GaryWM.app`, and symlinks `~/.local/bin/gary-wm` |
| `just package-release <ver>` | Signs with `--timestamp`, notarizes with `notarytool`, staples, verifies Gatekeeper, and writes `dist/GaryWM-<ver>.zip` and `dist/gary-wm.rb` |
| `just release <ver>` | Cuts a notarized GitHub release and updates the Homebrew tap cask |

## Testing layers

Use the lightest test layer that reaches the risk:

1. **Unit and integration tests** pin behavior in each crate's `tests/` suite or `#[cfg(test)]` modules (`just test`).
2. **Tear models** (`tools/tear-models/`, run via `just tear`) verify properties and state-machine invariants across generated schedules and hostile inputs.
3. **`check_invariants`** is exposed by every stateful type and called by Tear models and `debug_assert!` checks.

## Live-system safety and Tart VM

The default test suite is hermetic: no Accessibility, no WindowServer, no network, and temporary directories for all paths. Tests that require a live system are `#[ignore]`d and gated on `GARY_WM_LIVE=1`.

Automated live verification runs inside a disposable [Tart](https://tart.run) VM (`macos-27-dev` by default; override with `GARY_WM_VM`). Every VM script checks an ownership marker under `tmp/vm/owned/` and uses a project-scoped SSH key (`tmp/vm/id_ed25519`) with `-F /dev/null` so nothing in `~/.ssh` is touched. Set `GARY_WM_VM_DRY_RUN=1` to print commands without running them.

| Command | What it does |
|---|---|
| `just vm-setup` | Clones the base macOS 27 image into `macos-27-dev`, configures SSH and TCC permissions, disables `mru-spaces` and native swoosh, builds guest helpers from `scripts/vm/tools/`, and snapshots `macos-27-dev-clean`. |
| `just vm-reset` | Resets `macos-27-dev` from `macos-27-dev-clean` via copy-on-write clone. |
| `just vm-stop` | Stops `macos-27-dev`. |
| `just vm-install` | Builds a debug bundle, copies it into the guest, launches it, waits for `STATUS:READY`, and fetches `gary-wm.log` to `tmp/vm/logs/`. |
| `just vm-check [steps]` | Runs `scripts/vm/check.py` inside the guest and writes the JSON report and log to `tmp/vm/reports/`. |

## Documentation checks

Update `README.md` and `docs/` in the same change whenever a command, config key, path, hook variable, or output format changes. Automated tests in `crates/gary-wm-config` and `crates/gary-wm-commands` validate `docs/configuration.md` (`## Default config`) and `docs/schemas/gary-wm.json` directly against the code.
