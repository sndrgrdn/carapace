# Getting started

In this tutorial, you install Gary WM, verify macOS permissions, tile two windows, switch virtual workspaces, and customize your configuration file.

## Prerequisites

- An Apple Silicon Mac running macOS 27 or later.
- One native Desktop Space per display in Mission Control.

## 1. Install Gary WM

Install with Homebrew:

```sh
brew install --cask sndrgrdn/tap/gary-wm
```

If you build from source instead, run `just install` from the repository root.

Verify that the CLI is on your `PATH`:

```sh
gary-wm --version
```

The command prints the installed Gary WM version and build number.

## 2. Launch and grant permissions

Open `GaryWM.app`:

```sh
open -a "Gary WM"
```

When macOS prompts for permissions:

1. Open **System Settings > Privacy & Security > Accessibility** and enable **Gary WM**.
2. On macOS 27.3 or later, open **System Settings > Privacy & Security > System & App Protection Override** and allow **Gary WM**.
3. If you want 120 fps sliding trackpad swipe transitions, open **System Settings > Privacy & Security > Screen & System Audio Recording** and enable **Gary WM**.

Gary WM creates `~/.config/gary/wm.toml` on first launch and tiles existing windows on workspace 1.

## 3. Check your setup

Run the diagnostic check:

```sh
gary-wm doctor
```

Look for these lines at the end of the output:

```text
  ok: each display has a single native Desktop Space
  ok: all 6 SkyLight/HIServices SPI symbols resolved
  ok: app is running, focused display: Built-in Retina Display
0 errors, 0 warnings
```

If `gary-wm doctor` reports a warning about macOS native 3-finger horizontal swipes, disable or move that gesture in **System Settings > Trackpad > More Gestures** before enabling `[swipe]`.

## 4. Tile and arrange two windows

Open two normal application windows on workspace 1, such as a terminal and a browser.

1. Notice that the two windows split the screen into two equal columns, with a rounded focus border around the active window.
2. Move focus between them with the default bindings (`alt-h` and `alt-l`) or the CLI:

```sh
gary-wm focus right
gary-wm focus left
```

3. Switch the container to an accordion stack:

```sh
gary-wm layout accordion
```

The focused window expands while the other window peeks out at the side.

4. Return to side-by-side tiles:

```sh
gary-wm layout tiles
```

## 5. Switch virtual workspaces

Move the focused window to workspace 2 and follow it:

```sh
gary-wm move-window-to-workspace 2 --follow
```

Workspace 2 appears with that window filling the display. Workspace 1's windows are parked off-screen without triggering a macOS Space animation.

Switch back to workspace 1:

```sh
gary-wm workspace 1
```

List all workspaces and see which ones hold windows:

```sh
gary-wm list-workspaces --all --format '%{workspace} | focused=%{workspace-is-focused} | visible=%{workspace-is-visible}'
```

## 6. Edit your configuration

Gary WM watches `~/.config/gary/wm.toml` and reloads changes on save.

Open `~/.config/gary/wm.toml` and enable 3-finger trackpad swipes and custom gaps:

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

Save the file. Your borders and gaps update without restarting `GaryWM.app`.

Validate the file at any time:

```sh
gary-wm doctor
```

## Next steps

- Read [How-to guides](how-to.md) for status bar integration, multi-display workspaces, and crash recovery.
- Read [Concepts](concepts.md) and [Layouts](layouts.md) to understand trees, virtual workspaces, and focus repair.
- Read [Configuration](configuration.md) and [Commands](commands.md) for the complete reference.
