# How-to guides

Task-focused procedures for common Gary WM setups. Each section assumes Gary WM is installed and running.

## Enable 120 fps trackpad workspace swipes

Before enabling `[swipe]`, turn off or reassign macOS's native horizontal swipe for the same finger count so macOS does not intercept the gesture.

1. Open **System Settings > Trackpad > More Gestures**.
2. Change **Swipe between full-screen applications** so it does not use the finger count you want for Gary WM (for example, switch macOS to four fingers if Gary WM uses three).
3. To enable the sliding GPU overlay instead of instant switching, open **System Settings > Privacy & Security > Screen & System Audio Recording** and enable **Gary WM**.
4. Add `[swipe]` to `~/.config/gary/wm.toml`:

```toml
[swipe]
enabled = true
fingers = 3
natural = true
animate = true
```

5. Restart `GaryWM.app` if you just granted Screen Recording, then verify there is no conflict:

```sh
gary-wm doctor
```

## Connect a status bar with zero polling

Use `gary-wm subscribe workspaces` to open one persistent JSON stream. Gary WM emits the full workspace list, occupancy, display assignment, and binding mode immediately on connect, then emits a new line only when state changes.

```sh
gary-wm subscribe workspaces
```

Each line is one JSON object:

```json
{"_event":"workspaces","_initial":"true","mode":"main","workspaces":[{"focused":true,"id":"1","monitor":"1","occupied":true,"visible":true},{"focused":false,"id":"2","monitor":"1","occupied":false,"visible":false}]}
```

If your bar uses SketchyBar instead of a persistent socket reader, trigger it from `[hooks]` in `~/.config/gary/wm.toml`:

```toml
[hooks]
startup = ['exec-and-forget brew services restart sketchybar']
workspace-changed = ['exec-and-forget sketchybar --trigger workspace_change WORKSPACE=$GARY_WM_WORKSPACE']
mode-changed = ['exec-and-forget sketchybar --trigger mode_changed MODE=$GARY_WM_MODE']
```

See [Events and triggers](events.md) for every event field and stream limit.

## Reserve screen space for Gary or another bar

When Gary is running, Gary publishes live per-display bar and dock reserves to `~/.config/gary/insets.json`. Gary WM watches that file and applies `[gaps] outer` on top of the per-edge maximum of macOS's `visibleFrame` and `insets.json`.

Keep `[gaps]` uniform across displays when Gary manages your bar:

```toml
[gaps]
inner = 8
outer = 8
```

If you use a third-party bar that does not publish `insets.json`, add a display-specific outer top gap instead:

```toml
[display.main]
gaps.outer.top = 44
```

## Assign workspaces across multiple displays

Pin numbered workspaces to specific displays with `[workspace-to-display]` in `~/.config/gary/wm.toml`.

1. List connected display names:

```sh
gary-wm list-displays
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
gary-wm doctor
```

When a display disconnects, its workspaces move to the main display with their windows intact. When the display reconnects, those workspaces return to it automatically.

## Match borders to Gary palette or macOS appearance

To follow Gary's live theme palette (`~/.config/gary/palette.toml`), reference `gary:<key>` in `[borders]`:

```toml
[borders]
enabled = true
width = 2
order = 'above'
active-color = 'gary:accent'
inactive-color = 'gary:muted/0.67'
```

To follow macOS Light and Dark appearance without Gary, define `[theme]` and `[themes.<name>]`:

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

To override the focused border colour temporarily from a script (for example, while a build fails):

```sh
gary-wm theme set active-color '#ff5555'
gary-wm theme unset active-color
```

See [Themes](themes.md) for layering rules and `theme --json`.

## Float specific apps or route them to a workspace

Add `[[rules]]` entries to `~/.config/gary/wm.toml`. Match apps by their macOS bundle ID, which you can inspect with `gary-wm list-windows --all --format '%{app-bundle-id} | %{app-name}'`.

```toml
[[rules]]
app-id = 'com.apple.systempreferences'
run = 'layout floating'

[[rules]]
app-id = 'com.apple.Music'
run = ['layout floating', 'move-window-to-workspace 5']
```

Rules run once when a window first opens. Reloading the configuration does not reclassify existing windows.

## Give a coding agent access to Gary WM

Copy the repository's skill folder into your agent's skills directory (for example, `~/.claude/skills/gary-wm` or `~/.agents/skills/gary-wm`):

```sh
cp -R skills/gary-wm ~/.agents/skills/gary-wm
```

The skill directs the agent to run `gary-wm skill`, which prints the live command reference for the installed binary.

## Recover windows after a crash

Gary WM writes each window's original frame to its recovery journal before tiling or parking it.

1. Reopen `GaryWM.app`.
2. Run the recovery command (or choose restore from the menu if `status-item = true`):

```sh
gary-wm recover
```

3. Re-enable tiling once windows are back where you expect them:

```sh
gary-wm enable on
```
