<p align="center">
  <img src="docs/assets/icon.png" alt="Gary WM" width="128">
</p>

<h1 align="center">Gary WM</h1>

<p align="center">
  <strong>A 120 Hz tiling window manager for macOS 27+ with virtual workspaces and System Integrity Protection on.</strong>
</p>

<p align="center">
  <em>oh wow. you moved a rectangle.</em>
</p>

<p align="center">
  <img src="docs/assets/hero.png" alt="Gary WM tiling three windows under the Gary top bar with continuous rounded focus borders and an accordion stack" width="100%">
</p>

Gary WM (`GaryWM.app`, `com.sndrgrdn.gary-wm`) is a native Rust tiling window manager for Apple Silicon Macs running macOS 27 or later. It replaces macOS native Spaces with instant virtual workspaces, runs at 120 Hz on ProMotion displays, draws GPU-composited borders, and leaves System Integrity Protection on.

## Why Gary WM

Native macOS Spaces break under programmatic switching on macOS 27.3+ and lock every workspace switch behind a slow system animation. Gary WM keeps one native Desktop Space per display and manages numbered virtual workspaces directly.

- **Instant virtual workspaces.** Switching workspaces shows incoming windows first and parks outgoing windows off-screen. Native Space swoosh animations never run.
- **120 Hz ProMotion motion.** Window glides, GPU-composited borders, drag placeholders, and continuous 3-finger or 4-finger trackpad swipe transitions run on `CADisplayLink` at the display's full refresh rate.
- **Zero-overhead footprint.** Measured on Apple Silicon at 120 Hz across real Electron and Chromium workloads, `gary-wm-daemon` holds a 12.4 MB physical memory footprint, stays over 92% idle on the main thread during live workspace bursts, and processes CLI commands with 9.3 ms median round-trip time.
- **Crash-safe recovery.** Gary WM journals each window's original frame before tiling or parking it. Disabling tiling, quitting, logging out, or running `gary-wm recover` after a crash restores every window to its original position.
- **Built for the Gary ecosystem and scripting.** Gary WM reads live per-display bar insets from `~/.config/gary/insets.json`, reloads palette colours from `~/.config/gary/palette.toml`, and streams full workspace state over a single `gary-wm subscribe workspaces` socket with zero polling.
- **Deterministic core.** Every window manager subsystem is an explicit state machine tested in a simulated macOS environment and checked by 18 Tear property and state-machine models.

## Install

Gary WM requires macOS 27 or later on Apple Silicon (`arm64`).

### Homebrew

```sh
brew install --cask sndrgrdn/tap/gary-wm
```

### Build from source

Install [rustup](https://rustup.rs) (the toolchain is pinned in `rust-toolchain.toml`), the Xcode Command Line Tools, and [`just`](https://github.com/casey/just).

```sh
just install
```

`just install` compiles an Apple Silicon release bundle, signs `build/GaryWM.app`, installs it into `~/Applications/GaryWM.app`, and symlinks the `gary-wm` CLI into `~/.local/bin/gary-wm`.

## Quick start

1. Launch `GaryWM.app` and grant **Accessibility** when macOS asks. On macOS 27.3 or later, also enable **System & App Protection Override** in **System Settings > Privacy & Security**.
2. To enable 120 fps sliding trackpad swipe transitions, grant **Screen & System Audio Recording** to `GaryWM.app`.
3. Verify your setup:

```sh
gary-wm doctor
```

4. Try three commands from a terminal:

```sh
gary-wm workspace 2
gary-wm layout accordion
gary-wm subscribe workspaces
```

Follow the [Getting started tutorial](docs/getting-started.md) for a full walkthrough of tiling, workspaces, trackpad swipes, and configuration.

## Documentation

Documentation follows the [Diataxis](https://diataxis.fr) framework.

| Need | Type | Document |
|---|---|---|
| Learn Gary WM step by step | Tutorial | [Getting started](docs/getting-started.md) |
| Accomplish a specific setup task | How-to guide | [How-to guides](docs/how-to.md) |
| Look up every TOML key and default | Reference | [Configuration](docs/configuration.md) and [JSON Schema](docs/schemas/gary-wm.json) |
| Look up CLI commands, flags, and queries | Reference | [Commands](docs/commands.md) |
| Look up hooks, `subscribe`, and `trigger` | Reference | [Events and triggers](docs/events.md) |
| Look up border themes and colour formats | Reference | [Themes](docs/themes.md) |
| Understand virtual workspaces, trees, and focus | Explanation | [Concepts](docs/concepts.md) and [Layouts](docs/layouts.md) |
| Contribute, run Tear models, or inspect internals | Contributor | [Development](docs/development.md), [Borders](docs/border-development.md), and [Architecture](docs/architecture/modules.md) |

## Identity and paths

| Item | Value |
|---|---|
| App bundle | `GaryWM.app` (`com.sndrgrdn.gary-wm`) |
| CLI binary | `gary-wm` (`com.sndrgrdn.gary-wm.cli`) |
| Daemon binary | `gary-wm-daemon` |
| Configuration | `~/.config/gary/wm.toml` ([schema](docs/schemas/gary-wm.json)) |
| Live Gary bar insets | `~/.config/gary/insets.json` |
| Live Gary palette | `~/.config/gary/palette.toml` |
| Socket | `$TMPDIR/gary-wm.sock` |
| Log | `~/Library/Logs/gary-wm.log` |
| Recovery journal | `~/Library/Application Support/gary-wm/` |
| Environment variables | `GARY_WM_*` |

## Build, test, and release

```sh
just build                   # cargo build --workspace
just check                   # formatting, file sizes, clippy -D warnings, tests, doc tests
just test                    # unit, integration, doc, and bundling regression tests
just tear                    # Tear property and state-machine suite (e.g. just tear --runs 500)
just bundle                  # build/GaryWM.app, Apple Silicon release build, signed
just bundle --debug          # build/GaryWM.app, native debug build
just package-release 0.1.0   # sign (--timestamp), notarize, staple, verify Gatekeeper -> dist/
```

`scripts/bundle.sh` selects a `Developer ID Application` certificate from your keychain when present, or falls back to a local signing identity (override with `IDENTITY="..."`). `scripts/package-release.sh` and `scripts/release.sh` notarize builds with `NOTARYTOOL_PROFILE` (default `GaryNotary`) and publish the Homebrew cask.

The default test suite is hermetic. It never touches Accessibility, the WindowServer, the network, or a running window manager. Contributors start with [`AGENTS.md`](AGENTS.md) and [Development](docs/development.md).

## Coding agents

Run `gary-wm skill` to print a compact command and workflow guide matching your installed version. Copy [`skills/gary-wm`](skills/gary-wm) into your agent's skills directory so the agent loads the live guide on demand.

## License

MIT. See [`LICENSE`](LICENSE).
