# How-to guides

Each procedure below assumes Carapace is installed and running.

## Enable sliding trackpad workspace swipes

Before you enable `[swipe]`, disable or reassign macOS's native horizontal swipe for the same finger count so macOS does not intercept the gesture.

1. Open **System Settings > Trackpad > More Gestures**.
2. Change **Swipe between full-screen applications** so it does not use the finger count you want for Carapace. For example, switch macOS to four fingers if Carapace uses three.
3. To use the sliding GPU overlay instead of instant switching, open **System Settings > Privacy & Security > Screen & System Audio Recording** and enable **Carapace**.
4. Set `enabled = true` under `[swipe]` in `~/.config/carapace/carapace.toml`:

```toml
[swipe]
enabled = true
fingers = 3
natural = true
animate = true
```

5. Restart `Carapace.app` if you just granted Screen Recording, then check for conflicts:

```sh
carapace doctor
```

## Connect a status bar with zero polling

Run `carapace subscribe workspaces` to open one persistent JSON stream. Carapace writes the full workspace list, occupancy, and display assignment on connect, then writes a new line only when state changes.

```sh
carapace subscribe workspaces
```

Each line is one JSON object:

```json
{"_event":"workspaces","_initial":"true","workspaces":[{"focused":true,"id":"1","monitor":"1","occupied":true,"visible":true},{"focused":false,"id":"2","monitor":"1","occupied":false,"visible":false}]}
```

If your bar runs shell hooks instead of reading a socket stream, bind `[hooks]` in `~/.config/carapace/carapace.toml`:

```toml
[hooks]
startup = ['exec-and-forget brew services restart sketchybar']
workspace-changed = ['exec-and-forget sketchybar --trigger workspace_change WORKSPACE=$CARAPACE_WORKSPACE']
```

See [Events and triggers](events.md) for every event field and stream limit.

## Reserve screen space for a status bar

Carapace applies `[gaps] outer` on top of each display's macOS `visibleFrame`. To leave room for a third-party bar on one display, add a display-specific outer top gap in `~/.config/carapace/carapace.toml`:

```toml
[display.main]
gaps.outer.top = 44
```

To reserve the same top margin on every display, set `outer.top` under `[gaps]` instead:

```toml
[gaps]
inner = 8
outer = { top = 44, bottom = 8, left = 8, right = 8 }
```

## Assign workspaces across multiple displays

Pin numbered workspaces to specific displays with `[workspace-to-display]` in `~/.config/carapace/carapace.toml`.

1. List connected display names:

```sh
carapace list-displays
```

2. Map workspace numbers to `main`, `secondary`, or a substring of a display name:

```toml
workspaces = 5

[workspace-to-display]
1 = 'main'
2 = 'main'
3 = 'main'
4 = 'main'
5 = ['Studio Display', 'secondary']
```

3. Verify the active assignments:

```sh
carapace doctor
```

When a display disconnects, its workspaces move to the main display with their windows intact. When the display reconnects, those workspaces return to it.

## Match borders to macOS appearance

To follow macOS Light and Dark appearance, define `[theme]` and `[themes.<name>]` in `~/.config/carapace/carapace.toml`:

```toml
[theme]
light = 'day'
dark = 'night'

[themes.day]
active-color = 'accent'
inactive-color = '#00000030'

[themes.night]
active-color = 'accent/0.8'
inactive-color = '#ffffff20'
```

To override the focused border color temporarily from a script, use `theme set` and `theme unset`:

```sh
carapace theme set active-color '#ff5555'
carapace theme unset active-color
```

See [Themes](themes.md) for resolution order and `theme --json`.

## Float specific apps or route them to a workspace

Add `[[rules]]` entries to `~/.config/carapace/carapace.toml`. Match apps by bundle ID, which you can inspect with `carapace list-windows --all --format '%{app-bundle-id} | %{app-name}'`.

```toml
[[rules]]
app-id = 'com.apple.systempreferences'
run = 'layout floating'

[[rules]]
app-id = 'com.apple.Music'
run = ['layout floating', 'move-window-to-workspace 5']
```

Rules run once when a window first opens. Reloading the configuration does not reclassify existing windows.

## Recover windows after a crash

Carapace writes each window's original frame to its recovery journal before tiling or parking it.

1. Reopen `Carapace.app`.
2. Restore the journaled windows:

```sh
carapace recover
```

3. Re-enable tiling once windows are back in place:

```sh
carapace enable on
```
