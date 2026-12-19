# Development

Gary WM is a personal tiling window manager for macOS 27 or later on Apple
Silicon. The code and its Tear models are the specification.
[`AGENTS.md`](../AGENTS.md#scope) states the scope. This page is the map for
contributors. The engineering contract (layering rules, explicit state machines,
determinism, the no-panic rule, what each test layer must check) is
[`AGENTS.md`](../AGENTS.md); read it before changing code. The rest of `docs/`
is the user manual.

## Setup

- [rustup](https://rustup.rs). The toolchain is pinned in `rust-toolchain.toml`
  and installs itself on first use.
- [`just`](https://github.com/casey/just) for the recipes below.
- On macOS, the Xcode command line tools (for `codesign`, `actool`).

## Crates

Layers run downward: a crate depends only on crates below it. See [`AGENTS.md`](../AGENTS.md#layout) for the full layering contract.

| Path | What it is | Platform |
|---|---|---|
| `crates/gary-wm-cli` | The zero-AppKit `gary-wm` CLI binary and launcher | macOS |
| `crates/gary-wm` | The `gary-wm-daemon` binary: safe AppKit shell (`#![forbid(unsafe_code)]`), real platform, CLI | macOS |
| `crates/gary-wm-core` | The window manager against `Platform` ports, with a simulated macOS | any |
| `crates/gary-wm-macos` | Safe wrappers over all macOS APIs (Accessibility, AppKit, SkyLight/CGS SPI, taps, run loops, kqueue) | macOS |
| `crates/gary-wm-commands` | The command vocabulary: parse, format, queries, reference, config check | any |
| `crates/gary-wm-config` | Config types, TOML loading, watcher | any |
| `crates/gary-wm-socket` | The CLI socket: protocol, server, client | unix |
| `crates/gary-wm-frames` | Frame-write scheduling | any |
| `crates/gary-wm-layout` | The pure layout engine | any |
| `crates/gary-wm-types` | Identifiers, geometry and the shared layout vocabulary | any |

The crates marked "any" have no platform dependency and build and test on Linux;
CI holds them to that.

## Everyday commands

| Command | What it runs |
|---|---|
| `just build` | `cargo build --workspace` |
| `just check` | `scripts/check`: formatting, file sizes, clippy with `-D warnings`, every test, doc tests. `just check -p <crate>` for one crate. |
| `just test` | `cargo test --workspace --all-features`, then the bundling regressions in `scripts/tests` |
| `just tear` | Runs the Tear property and state-machine suite in `tools/tear-models/` (pass `--runs N` or `--time <duration>` to scale) |
| `just docs` | Serves this manual at http://localhost:4000 with Jekyll |

## The three testing layers

Each layer answers a different question; use the lightest one that reaches the
risk. [`AGENTS.md`](../AGENTS.md#testing) says what each must check.

1. **Unit and integration tests** pin behaviour in each crate's `tests/` suite
   (or a `#[cfg(test)]` module when private access is needed). Run them with
   `cargo test` (or `just test`).
2. **Tear models** (`tools/tear-models/`, run via `just tear`)
   check properties and state-machine invariants across generated schedules and
   inputs. Pass `--runs N` or `--time <duration>` to scale a run.
3. **`check_invariants`**: every stateful type names the first rule it breaks.
   Tear models and `debug_assert!`s all call it, so it runs under every other
   layer.

## Live-system safety

A real window manager (`GaryWM.app`) may be running on the machine you work on. The default test suite is
hermetic: no Accessibility, no WindowServer, no network, every path in a temporary
directory. Never launch the app on a desk Mac (`just run`, `just kill`, the
bundle), and never touch the real socket, config or log. Tests that need the live
system are `#[ignore]`d and gated on `GARY_WM_LIVE=1`.

Live checks happen only in a disposable [Tart](https://tart.run) VM running
macOS 27, never on the machine you work on. The scripts make and drive a
generic VM, `macos-27-dev` by default (`GARY_WM_VM` overrides; cloning from a
shared local `macos-27.3-ci` base when present), and touch no other VM: every
command that runs, stops or deletes a VM checks for a marker under `tmp/vm/owned/`
that only these scripts write. They find tart through `TART`, then `PATH`, then a
`tart.app` in the usual places. They use a key pair of the project's own,
`tmp/vm/id_ed25519`, and their own known-hosts file, and run ssh with
`-F /dev/null`, so nothing in `~/.ssh` is read or written. `tmp/vm/` is
ignored by git. Every script prints its tart, ssh and scp commands instead of
running them with `GARY_WM_VM_DRY_RUN=1`, and every script that runs in the guest
refuses to run outside a virtual machine.

| Command | What it does |
|---|---|
| `just vm-setup` | Clones the shared local `macos-27.3-ci` base (or Cirrus Labs macOS 27 base image; `GARY_WM_VM_IMAGE` overrides) into `macos-27-dev` and boots it headless. Installs the project key through tart's guest agent, or once by the image's password. Refuses a guest that is not macOS 27 or lacks python3 and swiftc. Grants the permissions gary-wm and the checks need (TCC), turns off `mru-spaces` and the swoosh, and keeps the guest awake. Builds the helper tools (`keys`, `click`, `drag`, `windows`) from `scripts/vm/tools/`. Then shuts it down and clones it to `macos-27-dev-clean`. |
| `just vm-reset` | Deletes `macos-27-dev` and clones `macos-27-dev-clean` again (copy-on-write: seconds). |
| `just vm-stop` | Stops `macos-27-dev`. |
| `just vm-install` | Builds a debug bundle (`scripts/bundle.sh --debug`; `GARY_WM_APP` for a ready one), copies it to `~/Applications/GaryWM.app` in the guest and opens it there. Waits for `STATUS:READY` and fetches `gary-wm.log` back to `tmp/vm/logs/`. |
| `just vm-check [steps]` | Runs the live VM checklist (`scripts/vm/check.py`) inside the guest. Each step ends PASS, FAIL, or MANUAL with its evidence. The JSON report and the log come back to `tmp/vm/reports/`. `GARY_WM_VM_RESET=1` starts from the clean snapshot. |

The checks need the VM's GUI session: the Cirrus Labs images log `admin` in
automatically. Key presses, clicks and drags are posted inside the guest only.
Swipes, logout and re-login are left to a person, and `vm-check` marks those
steps MANUAL with what to look at. To watch or do them, run the VM with a window:
`tart run macos-27-dev`.

## Bundling

`just bundle` builds `build/GaryWM.app`: the `gary-wm` binary for
`aarch64-apple-darwin`, `Resources/Info.plist` and the icon compiled from
`Resources/GaryWM.icon`, signed as one bundle. `just bundle --debug` builds a
debug bundle. `IDENTITY` names the signing identity. There are no releases:
Gary WM is built from source.

## Documentation

Update `README.md` and the manual in the same change whenever a command, config
key, path, hook variable, output format or recovery behaviour changes. Tests in
`crates/gary-wm-commands` and `crates/gary-wm-config` validate `schemas/gary-wm.json`
and `configuration.md` against the code, so keep command and config examples
exact. This page and `border-development.md` are for contributors and are left
out of the published manual.
