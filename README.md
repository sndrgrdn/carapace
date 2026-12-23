<img src="docs/assets/icon.png" alt="Gary WM" width="128">

# Gary WM

A tiling window manager for macOS 27 on Apple Silicon. Virtual workspaces, 120 Hz motion, and System Integrity Protection left on.

```sh
brew install --cask sndrgrdn/tap/gary-wm
```

![Gary WM tiling three windows under the Gary top bar with continuous rounded focus borders and an accordion stack](docs/assets/hero.png)

Gary WM (`GaryWM.app`, `com.sndrgrdn.gary-wm`) keeps one native Desktop Space per display and manages numbered virtual workspaces directly. Switching workspaces shows incoming windows first and parks outgoing windows off-screen, so native macOS Space animations never run.

Gary WM needs macOS 27 or later on Apple Silicon.

## Why Gary WM

- **Instant virtual workspaces.** Native macOS Spaces break under programmatic switching on macOS 27.3 and later, and lock every switch behind a slow system animation. Gary WM parks hidden workspace windows off-screen without creating or switching native Spaces.
- **120 Hz ProMotion motion.** Window glides, GPU-composited borders, drag placeholders, and 3-finger or 4-finger trackpad workspace swipes run on `CADisplayLink` at the display's full refresh rate.
- **Small runtime footprint.** Measured on Apple Silicon at 120 Hz across Electron and Chromium workloads, `gary-wm-daemon` uses 12.4 MB of physical memory, stays over 92% idle on the main thread during workspace bursts, and handles CLI commands in 9.3 ms median round-trip time.
- **Crash-safe window recovery.** Gary WM writes each window's original frame to a recovery journal before tiling or parking it. Disabling tiling, quitting, logging out, or running `gary-wm recover` after a crash restores windows to their original frames.
- **Live Gary integration.** Gary WM reads per-display bar insets from `~/.config/gary/insets.json`, reloads palette colors from `~/.config/gary/palette.toml`, and streams workspace state over a single `gary-wm subscribe workspaces` socket without polling.
- **Tested in simulation.** Every subsystem runs as an explicit state machine tested against a simulated macOS environment and checked by 19 Tear property and state-machine models.

## Install

### Homebrew

```sh
brew install --cask sndrgrdn/tap/gary-wm
```

### Build from source

Install [Blood](https://github.com/anomalyco/blood) (`0.0.21`), the Xcode Command Line Tools, and [`just`](https://github.com/casey/just).

```sh
just install
```

`just install` builds a signed Apple Silicon release bundle, copies `build/GaryWM.app` into `~/Applications/GaryWM.app`, and symlinks `~/.local/bin/gary-wm`.

## Quick start

1. Launch `GaryWM.app` and grant **Accessibility** when macOS asks. On macOS 27.3 or later, also enable **System & App Protection Override** in **System Settings > Privacy & Security**.
2. To use 120 fps sliding trackpad swipe transitions, grant **Screen & System Audio Recording** to `GaryWM.app`.
3. Check your setup:

```sh
gary-wm doctor
```

4. Try three commands from a terminal:

```sh
gary-wm workspace 2
gary-wm rotate
gary-wm subscribe workspaces
```

See [Getting started](docs/getting-started.md) for a step-by-step walkthrough of tiling, workspaces, trackpad swipes, and configuration.

## Documentation

| Guide | Covers |
|---|---|
| [Getting started](docs/getting-started.md) | Installing Gary WM, granting permissions, tiling, workspaces, and editing `wm.toml`. |
| [How-to guides](docs/how-to.md) | Trackpad swipes, status bar streams, display assignments, Gary palette colors, rules, and recovery. |
| [Configuration](docs/configuration.md) | Every TOML key, default value, and the [JSON Schema](docs/schemas/gary-wm.json). |
| [Commands](docs/commands.md) | CLI commands, flags, queries, hook variables, and the raw socket protocol. |
| [Events and triggers](docs/events.md) | Hooks, `subscribe` JSON streams, backpressure limits, and `trigger`. |
| [Themes](docs/themes.md) | Border color formats, `[theme]` and `[themes]`, resolution order, and runtime overrides. |
| [Concepts](docs/concepts.md) | Virtual workspaces, container trees, display patterns, focus repair, and rules. |
| [Layouts](docs/layouts.md) | Dwindle placement, `tiles` and `accordion`, and workspace rotation. |
| [Development](docs/development.md) | Crate layout, Tear models, [Border development](docs/border-development.md), [Architecture](docs/architecture/modules.md), and the Tart VM. |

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
just build            # release --lto=thin build of build/gary-wm and build/gary-wm-daemon
just verify           # blood check, blood test, and blood lint pkg/gary_wm apps/
just otool-check      # release build + verify binaries link only system frameworks/libs
just asan-macos       # AddressSanitizer run of pkg/gary_wm/macos
just ubsan-macos      # UndefinedBehaviorSanitizer run of pkg/gary_wm/macos
just bundle           # build/GaryWM.app, Apple Silicon release build, signed
just bundle --debug   # build/GaryWM.app, dev build
scripts/check         # full check, lint, tests, bundle script tests, and diff check
scripts/release.sh <version> # build, sign (--timestamp), notarize, staple, publish, update tap
```

`scripts/bundle.sh` picks a `Developer ID Application` certificate from your keychain when present, or falls back to a local signing identity (override with `IDENTITY="..."`). `scripts/package-release.sh` and `scripts/release.sh` notarize builds with `NOTARYTOOL_PROFILE` (default `GaryNotary`) and update the Homebrew cask.

The default test suite is hermetic. It never touches Accessibility, the WindowServer, the network, or a running window manager. Contributors start with [`AGENTS.md`](AGENTS.md) and [Development](docs/development.md).

## License

MIT. See [`LICENSE`](LICENSE).
