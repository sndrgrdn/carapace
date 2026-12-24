<img src="docs/assets/icon.png" alt="Carapace" width="128">

# Carapace

A tiling window manager for macOS 27 on Apple Silicon. Virtual workspaces, 120 Hz motion, and System Integrity Protection left on.

```sh
brew install --cask sndrgrdn/tap/carapace
```

![Carapace tiling three windows with continuous rounded focus borders and an accordion stack](docs/assets/hero.png)

Carapace (`Carapace.app`, `com.sndrgrdn.carapace`) keeps one native Desktop Space per display and manages numbered virtual workspaces directly. Switching workspaces shows incoming windows first and parks outgoing windows off-screen, so native macOS Space animations never run.

Carapace needs macOS 27 or later on Apple Silicon.

## Why Carapace

- **Instant virtual workspaces.** Native macOS Spaces break under programmatic switching on macOS 27.3 and later, and lock every switch behind a slow system animation. Carapace parks hidden workspace windows off-screen without creating or switching native Spaces.
- **120 Hz ProMotion motion.** Window glides, GPU-composited borders, drag placeholders, and 3-finger or 4-finger trackpad workspace swipes run on `CADisplayLink` at the display's full refresh rate.
- **Small runtime footprint.** Measured on Apple Silicon at 120 Hz across Electron and Chromium workloads, `carapace-daemon` uses 12.4 MB of physical memory, stays over 92% idle on the main thread during workspace bursts, and handles CLI commands in 9.3 ms median round-trip time.
- **Crash-safe window recovery.** Carapace writes each window's original frame to a recovery journal before tiling or parking it. Disabling tiling, quitting, logging out, or running `carapace recover` after a crash restores windows to their original frames.
- **Scriptable hooks and streams.** Carapace streams workspace, focus, display, theme, and trigger events as JSON lines over `carapace subscribe` without polling, and runs shell hooks and named triggers from TOML config.
- **Tested in simulation.** Every subsystem runs as an explicit state machine tested against a simulated macOS environment and checked by `pkg/verify` property, state-machine, and DPOR models.

## Install

### Homebrew

```sh
brew install --cask sndrgrdn/tap/carapace
```

### Build from source

Install [Blood](https://github.com/anomalyco/blood) (`0.0.22`), the Xcode Command Line Tools, and [`just`](https://github.com/casey/just).

```sh
just install
```

`just install` builds a signed Apple Silicon release bundle, copies `build/Carapace.app` into `~/Applications/Carapace.app`, and symlinks `~/.local/bin/carapace`.

## Quick start

1. Launch `Carapace.app` and grant **Accessibility** when macOS asks. On macOS 27.3 or later, also enable **System & App Protection Override** in **System Settings > Privacy & Security**.
2. To use 120 fps sliding trackpad swipe transitions, grant **Screen & System Audio Recording** to `Carapace.app`.
3. Check your setup:

```sh
carapace doctor
```

4. Try three commands from a terminal:

```sh
carapace workspace 2
carapace rotate
carapace subscribe workspaces
```

See [Getting started](docs/getting-started.md) for a step-by-step walkthrough of tiling, workspaces, trackpad swipes, and configuration.

## Documentation

| Guide | Covers |
|---|---|
| [Getting started](docs/getting-started.md) | Installing Carapace, granting permissions, tiling, workspaces, and editing `carapace.toml`. |
| [How-to guides](docs/how-to.md) | Trackpad swipes, status bar streams, display assignments, themes, rules, and recovery. |
| [Configuration](docs/configuration.md) | Every TOML key, default value, and the [JSON Schema](docs/schemas/carapace.json). |
| [Commands](docs/commands.md) | CLI commands, flags, queries, hook variables, and the raw socket protocol. |
| [Events and triggers](docs/events.md) | Hooks, `subscribe` JSON streams, backpressure limits, and `trigger`. |
| [Themes](docs/themes.md) | Border color formats, `[theme]` and `[themes]`, resolution order, and runtime overrides. |
| [Concepts](docs/concepts.md) | Virtual workspaces, container trees, display patterns, focus repair, and rules. |
| [Layouts](docs/layouts.md) | Dwindle placement, `tiles` and `accordion`, and workspace rotation. |
| [Development](docs/development.md) | Package layout, `pkg/verify` models, [Border development](docs/border-development.md), [Architecture](docs/architecture/modules.md), and the Tart VM. |

## Identity and paths

| Item | Value |
|---|---|
| App bundle | `Carapace.app` (`com.sndrgrdn.carapace`) |
| CLI binary | `carapace` (`com.sndrgrdn.carapace.cli`) |
| Daemon binary | `carapace-daemon` |
| Configuration | `~/.config/carapace/carapace.toml` ([schema](docs/schemas/carapace.json)) |
| Socket | `$TMPDIR/carapace.sock` |
| Log | `~/Library/Logs/carapace.log` |
| Recovery journal | `~/Library/Application Support/carapace/` |
| Environment variables | `CARAPACE_*` |

## Build, test, and release

```sh
just build            # release --lto=thin build of build/carapace and build/carapace-daemon
just verify           # blood check, blood test, and blood lint pkg/carapace apps/
just otool-check      # release build + verify binaries link only system frameworks/libs
just asan-macos       # AddressSanitizer run of pkg/carapace/macos
just ubsan-macos      # UndefinedBehaviorSanitizer run of pkg/carapace/macos
just bundle           # build/Carapace.app, Apple Silicon release build, signed
just bundle --debug   # build/Carapace.app, dev build
scripts/check         # full check, lint, tests, bundle script tests, and diff check
scripts/release.sh <version> # build, sign (--timestamp), notarize, staple, publish, update tap
```

`scripts/bundle.sh` picks a `Developer ID Application` certificate from your keychain when present, or falls back to a local signing identity (override with `IDENTITY="..."`). `scripts/package-release.sh` and `scripts/release.sh` notarize builds with `NOTARYTOOL_PROFILE` (default `CarapaceNotary`) and update the Homebrew cask.

The default test suite is hermetic. It never touches Accessibility, the WindowServer, the network, or a running window manager. Contributors start with [`AGENTS.md`](AGENTS.md) and [Development](docs/development.md).

## License

MIT. See [`LICENSE`](LICENSE).
