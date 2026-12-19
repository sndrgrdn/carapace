<img src="docs/assets/icon.png" alt="Gary WM" width="128">

# Gary WM

> oh wow. you moved a rectangle.

A tiling window manager for macOS that leaves System Integrity Protection on, built for the Gary ecosystem.

Gary WM is `GaryWM.app` (`com.sndrgrdn.gary-wm`). Its behaviour is specified by
the code and its Tear models.

It runs on macOS 27 or later, on Apple Silicon.

## Quick start

Open `GaryWM.app` and grant Accessibility when asked (plus **System & App Protection Override** on
macOS 27.3+, and **Screen Recording** if you want 120fps animated trackpad swipe transitions).
Windows tile as they open on virtual workspaces without creating or switching native macOS Spaces.

- `gary-wm workspace 3`: Switch immediately to virtual workspace 3.
- `gary-wm layout accordion`: Stack the focused container.
- `gary-wm doctor`: Check the config, Accessibility, display-to-workspace assignments, journal writability, and that no other tiler is running.
- `gary-wm skill`: Print a guide for coding agents. Copy [`skills/gary-wm`](skills/gary-wm) into your agent's skills folder to use it.

Window borders use a subtle 5% optical thickening at rounded corner midpoints,
tapering back to the configured width at the straight edges.

See [border development](docs/border-development.md) for the border geometry and its regression tests.

## Identity and paths

- App bundle: `GaryWM.app` (`com.sndrgrdn.gary-wm`)
- CLI binary: `gary-wm` (`com.sndrgrdn.gary-wm.cli`) and daemon `gary-wm-daemon`
- Config: `~/.config/gary/wm.toml` ([schema](docs/schemas/gary-wm.json))
- Socket: `$TMPDIR/gary-wm.sock`
- Log: `~/Library/Logs/gary-wm.log`
- Recovery journal and learned minimum sizes: `~/Library/Application Support/gary-wm/`
- Hook and trigger environment variables: `GARY_WM_*`

Learn more:

- [Concepts](docs/concepts.md) and [Layouts](docs/layouts.md)
- [Configuration](docs/configuration.md) and [Commands](docs/commands.md)
- [Themes](docs/themes.md) and [Events & triggers](docs/events.md)
- [Architecture](docs/architecture/modules.md) and [Development](docs/development.md)

## Build and install

Needs [rustup](https://rustup.rs) (the toolchain is pinned in
`rust-toolchain.toml`), the Xcode command line tools and
[`just`](https://github.com/casey/just).

```sh
just build                   # cargo build --workspace
just bundle                  # build/GaryWM.app, Apple Silicon release build, signed
just bundle --debug          # build/GaryWM.app, native debug build
just install                 # install ~/Applications/GaryWM.app and link ~/.local/bin/gary-wm
just package-release 0.1.0   # sign (--timestamp), notarize, staple, verify Gatekeeper -> dist/
```

`scripts/bundle.sh` matches Gary's signing policy: it picks your `Developer ID Application`
certificate when present in the keychain, falling back to `Sander Local Signing`
(override with `IDENTITY="..."`). `scripts/package-release.sh` and `scripts/release.sh`
mirror Gary's notarization and Homebrew tap release flow using `NOTARYTOOL_PROFILE`
(default `GaryNotary`).

## Check and test

```sh
just check                 # formatting, file sizes, clippy, every test
just test                  # the tests alone
just tear                  # the Tear property and state-machine suite (e.g. `just tear --runs 500`)
```

The default tests are hermetic: they never touch Accessibility, the WindowServer,
the network, or a running window manager. Running the app is for a disposable
machine or VM; see [development](docs/development.md). Contributors start with
[`AGENTS.md`](AGENTS.md).

## License

MIT. See [`LICENSE`](LICENSE).
