<p align="center">
  <img src="docs/assets/icon.png" alt="Carapace icon" width="128">
</p>

# Carapace

A bloody fast tiling window manager for macOS on Apple Silicon. Forged in [Blood](https://github.com/anomalyco/blood). Native macOS. System Integrity Protection stays on.

```sh
brew install --cask sndrgrdn/tap/carapace
```

![Carapace bisected nautilus emblem and wordmark](docs/assets/hero.png)

Carapace (`Carapace.app`, `com.sndrgrdn.carapace`) keeps one native Desktop Space per display and manages numbered virtual workspaces directly. Switching workspaces shows incoming windows first and parks outgoing windows off-screen, so native macOS Space animations never run.

Carapace runs on Apple Silicon (M1 and later) with macOS 27 or later.

## Why Carapace

![Carapace manifesto card: forged in Blood, native macOS, SIP stays on](docs/assets/card.png)

- **Instant virtual workspaces.** Native macOS Spaces break under programmatic switching on macOS 27.3 and later, and lock every switch behind a slow system animation. Carapace parks hidden workspace windows off-screen without creating or switching native Spaces.
- **Native ProMotion and high-refresh motion.** Window glides, GPU-composited borders, drag placeholders, and 3-finger or 4-finger trackpad workspace swipes run on `CADisplayLink` with coalesced CoreAnimation commits at the display's full refresh rate.
- **Written in Blood with zero unsafe.** Core layout, geometry, frame scheduling, config parsing, commands, and socket framing are pure Blood (`caps: []`) with SIMD spring integration (`std.simd.f64x4`), zero-allocation hot-path budgets (`@budget(max_heap_allocs: 0)`), and a thin ARC C23 macOS bridge (`pkg/carapace/macos/native/*.m`) linking only system frameworks.
- **Crash-safe window recovery.** Carapace writes each window's original frame to a recovery journal before tiling or parking it. Disabling tiling, quitting, logging out, or running `carapace recover` after a crash restores windows to their original frames.
- **Scriptable hooks and JSON streams.** Carapace streams workspace, focus, display, theme, and trigger events as JSON lines over `carapace subscribe` without polling, and runs shell hooks and named triggers from TOML config.
- **Proven in simulation.** Every subsystem runs as an explicit state machine tested against a simulated macOS environment and checked by `pkg/verify` property, state-machine, DPOR, and mutation-gate models.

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

`just install` builds a signed universal Apple Silicon (`apple-m1`) release bundle, copies `build/Carapace.app` into `~/Applications/Carapace.app`, and symlinks `~/.local/bin/carapace`.

## Quick start

1. Launch `Carapace.app` and grant **Accessibility** when macOS asks. On macOS 27.3 or later, also enable **System & App Protection Override** in **System Settings > Privacy & Security**.
2. To use animated trackpad swipe transitions, grant **Screen & System Audio Recording** to `Carapace.app`.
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

Documentation follows the [Diataxis](https://diataxis.fr/) structure.

### Tutorial

- [Getting started](docs/getting-started.md): Install Carapace, grant macOS permissions, arrange two windows, switch virtual workspaces, and edit `carapace.toml`.

### How-to guides

- [How-to guides](docs/how-to.md): Enable trackpad swipes, connect a status bar, reserve bar gaps, assign workspaces across displays, match macOS appearance, write window rules, and recover windows.

### Reference

- [Configuration](docs/configuration.md): Every TOML key, default value, and the [JSON Schema](docs/schemas/carapace.json).
- [Commands](docs/commands.md): CLI commands, flags, queries, hook variables, and the Unix socket protocol.
- [Events and triggers](docs/events.md): Hooks, `subscribe` JSON streams, backpressure limits, and `trigger`.
- [Themes](docs/themes.md): Border color formats, `[theme]` and `[themes]`, resolution order, and runtime overrides.

### Explanation

- [Concepts](docs/concepts.md): Virtual workspaces, container trees, display patterns, focus repair, and rules.
- [Layouts](docs/layouts.md): Dwindle placement, `tiles` and `accordion`, and workspace rotation.

### Design and engineering

- [Engineering design document](docs/architecture/blood-architecture.md): Context, goals, non-goals, Blood `0.0.22` package DAG, state machines, alternatives considered, and verification plan.
- [Development](docs/development.md): Local workflow, `pkg/verify` proofs, benchmarks, [Border development](docs/border-development.md), [Module map](docs/architecture/modules.md), and the Tart VM.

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
just build            # universal apple-m1 release build of build/carapace and build/carapace-daemon
just verify           # blood check, blood test, and blood lint pkg/carapace apps/
just otool-check      # release build + verify binaries link only system frameworks and libs
just asan-macos       # AddressSanitizer run of pkg/carapace/macos
just ubsan-macos      # UndefinedBehaviorSanitizer run of pkg/carapace/macos
just bundle           # build/Carapace.app, universal Apple Silicon release build, signed
just bundle --debug   # build/Carapace.app, dev build
scripts/check         # full check, lint, tests, bundle script tests, and diff check
scripts/release.sh <version> # build, sign (--timestamp), notarize, staple, publish, update tap
```

`scripts/bundle.sh` picks a `Developer ID Application` certificate from your keychain when present, or falls back to a local signing identity (override with `IDENTITY="..."`). `scripts/package-release.sh` and `scripts/release.sh` notarize builds with `NOTARYTOOL_PROFILE` (default `CarapaceNotary`) and update the Homebrew cask.

The default test suite is hermetic. It never touches Accessibility, the WindowServer, the network, or a running window manager. Contributors start with [`AGENTS.md`](AGENTS.md) and [Development](docs/development.md).

## License

MIT. See [`LICENSE`](LICENSE).
