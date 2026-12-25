# Getting started

Install Carapace, verify macOS permissions, arrange two windows, switch virtual workspaces, and edit `~/.config/carapace/carapace.toml`.

## Prerequisites

- An Apple Silicon Mac running macOS 27 or later.
- One native Desktop Space per display in Mission Control.

## 1. Install Carapace

Install with Homebrew:

```sh
brew install --cask sndrgrdn/tap/carapace
```

To build from source instead, run `just install` from the repository root.

Check that the CLI is on your `PATH`:

```sh
carapace --version
```

The command prints the installed Carapace version and build number.

## 2. Launch and grant permissions

Open `Carapace.app`:

```sh
open -a "Carapace"
```

When macOS prompts for permissions:

1. Open **System Settings > Privacy & Security > Accessibility** and enable **Carapace**.
2. On macOS 27.3 or later, open **System Settings > Privacy & Security > System & App Protection Override** and allow **Carapace**.
3. If you want sliding trackpad swipe transitions, open **System Settings > Privacy & Security > Screen & System Audio Recording** and enable **Carapace**.

Carapace creates `~/.config/carapace/carapace.toml` on first launch and tiles existing windows on workspace 1.

## 3. Check your setup

Run the diagnostic check:

```sh
carapace doctor
```

Check for these lines at the end of the output:

```text
  ok: each display has a single native Desktop Space
  ok: all 6 SkyLight/HIServices SPI symbols resolved
  ok: app is running, focused display: Built-in Retina Display
0 errors, 0 warnings
```

If `carapace doctor` warns about macOS native 3-finger horizontal swipes, disable or move that gesture in **System Settings > Trackpad > More Gestures** before enabling `[swipe]`.

## 4. Tile and arrange two windows

Open two normal application windows on workspace 1, such as a terminal and a browser.

1. The two windows split the screen into two equal columns, with a rounded border around the focused window.
2. Move focus between them with the default bindings (`alt-h` and `alt-l`) or the CLI:

```sh
carapace focus right
carapace focus left
```

3. Rotate the workspace layout by 90 degrees so the two windows stack top to bottom:

```sh
carapace rotate
```

4. Rotate back to side-by-side columns:

```sh
carapace rotate ccw
```

5. Switch the container to an accordion stack:

```sh
carapace layout accordion
```

The focused window expands while the other window peeks out at the side.

6. Return to side-by-side tiles:

```sh
carapace layout tiles
```

## 5. Switch virtual workspaces

Move the focused window to workspace 2 and follow it:

```sh
carapace move-window-to-workspace 2 --follow
```

Workspace 2 appears with that window filling the display. Workspace 1's windows park off-screen without a macOS Space animation.

Switch back to workspace 1:

```sh
carapace workspace 1
```

List all workspaces and check which ones hold windows:

```sh
carapace list-workspaces --all --format '%{workspace} | focused=%{workspace-is-focused} | visible=%{workspace-is-visible}'
```

## 6. Edit your configuration

Carapace watches `~/.config/carapace/carapace.toml` and reloads changes on save.

Open `~/.config/carapace/carapace.toml`, adjust `[borders]`, and set `enabled = true` under `[swipe]`:

```toml
[gaps]
inner = 8
outer = 8

[borders]
enabled = true
width = 2
order = 'above'

[swipe]
enabled = true
fingers = 3
natural = true
```

Save the file. Borders and gaps update without restarting `Carapace.app`.

Validate the file at any time:

```sh
carapace doctor
```

## Next steps

- Read [How-to guides](how-to.md) for status bar streams, multi-display workspaces, and crash recovery.
- Read [Concepts](concepts.md) and [Layouts](layouts.md) for virtual workspaces, container trees, and focus repair.
- Read [Configuration](configuration.md) and [Commands](commands.md) for the full reference.
