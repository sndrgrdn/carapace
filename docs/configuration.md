# Configuration

`~/.config/gary/wm.toml`, written on first run and reloaded on save.
Symlinks in the file or its parent directories are followed, including chains
of links. Moving a directory or retargeting a link reloads the config at that
path. A link to a missing file is left alone, with the read error shown in the
menu.

- Every key is optional; a missing key keeps the default below. Without
  `[mode.main]` there are no bindings, without `[[rules]]` no rules.
- Unknown keys are errors. A broken config does not load: the previous one
  stays and the error shows in the menu.
- A deprecated legacy key or table (listed in `gary_wm_config::REMOVED_KEYS`)
  is not an error: it is ignored, with a warning in `gary-wm doctor` and the menu,
  such as `line 1, follow-space-order: no longer supported; ignored`. A
  `[[rules]]` entry that uses a removed selector is skipped whole, with
  `no longer supported; this rule is skipped`, since without the selector it
  would run for windows it wasn't written for. The schema lists removed keys as
  deprecated, so editors don't mark them as unknown.
- An unsupported value for a key is an error:
  `default-layout = 'master'` gives `'master' is not one of 'tiles', 'dwindle',
  'accordion'`, a `[follow-app-activation]` table `expected true or false`, and a
  binding written as a table `expected a command string or a list of them`.
- `gary-wm doctor [--config <path>]` also checks commands, modes and key names.
- The [JSON Schema](schemas/gary-wm.json) gives completion in editors that read
  Taplo's `#:schema` line, such as Zed or VS Code with Even Better TOML.

## Top level

| Key | Default | |
|---|---|---|
| `start-at-login` | `true` | Register as a login item. |
| `status-item` | `false` | Show the native macOS menu bar icon and menu. Off by default because Gary renders workspaces and controls in its own bar. |
| `workspaces` | `5` | Virtual workspaces across all displays, numbered from `1` to `10000`. Gary WM shows the active workspace per display and parks hidden workspace windows off-screen without creating or switching native Spaces. |
| `default-layout` | `'tiles'` | `'tiles'` (the dwindle layout), `'dwindle'` or `'accordion'`. |
| `default-tiling` | `true` | Set `false` to leave workspaces untiled. |
| `follow-app-activation` | `true` | Cmd-Tab and Dock clicks switch directly to the virtual workspace holding that app's window. |
| `float-windows-without-fullscreen` | `true` | Float windows that can't go full screen, such as Finder's copy progress, About This Mac and Calculator. Terminals and editors that can hide their title bar still tile. A `layout tiling` rule tiles a window anyway. |
| `fullscreen-width` | `1.0` | The share of the width, inside the outer gaps, that a `fullscreen` window takes, centered. A window alone on a workspace takes it too unless `lone-window-width` is set. `0.1` to `1`. |
| `lone-window-width` | `fullscreen-width` | The centered width of a window alone on a workspace, independently of `fullscreen`. `0.1` to `1`. If unset, uses `fullscreen-width`. |

`follow-app-activation` works while Gary WM is running and enabled without changing any persistent
macOS Dock preferences.

## `[accordion]`

| Key | Default | |
|---|---|---|
| `padding` | `30` | Maximum points the neighbours peek out by, 0 or more; a negative value gives a warning but is still used as written. It shrinks to leave window content in narrow containers and respect recorded window minima. |
| `orientation` | `'auto'` | On switching to accordion, `'auto'` runs along the container's longer side; `'keep'` keeps its orientation. An orientation set with `layout` is always kept. |

## `[gaps]`

| Key | Default | |
|---|---|---|
| `inner` | `8` | Points between windows, 0 or more; a negative value gives a warning but is still used as written. Or `{ horizontal = 8, vertical = 6 }`. |
| `outer` | `8` | Points to the screen edge, 0 or more; a negative value gives a warning but is still used as written. Or `{ top = 44, bottom = 8, left = 8, right = 8 }`, or `outer.top = 44`. Applied on top of each display's usable area, which automatically takes the per-edge maximum of macOS's `visibleFrame` and Gary's live `~/.config/gary/insets.json` (watched for changes and ignored if its `pid` is no longer running). `outer.top` also accepts `'gary-bar'`, `'gary-bar+<n>'` or `'gary-bar-<n>'` to follow `bar.height` in `~/.config/gary/theme.json` (default `32`), reloading when `theme.json` changes. |

## `[workspace-to-display]`

Which display a workspace lives on, by number from 1 to `workspaces`. A
display pattern is `main`, `secondary` (the other one, when there are two), or
part of the name from `gary-wm list-displays`. A list tries each in turn.
Unlisted workspaces, and listed ones whose display isn't connected, live on
the main display. Keys are plain workspace numbers; `01` or `+1` is still read
as workspace 1, with a warning; when two keys name one workspace, the last
wins and the other is ignored, with a warning.

```toml
[workspace-to-display]
5 = 'secondary'         # on the side display while it's connected, else a normal workspace
4 = ['dell', 'lg']
```

`gary-wm doctor` prints where each workspace lives now, one line per display:
`display 1 (Main): workspaces 1, 2, 3`, `display 2 (Side): workspace 4`, or
`display 2: no workspaces`.

When a display disconnects, its virtual workspaces move to the main display with their windows and
layout intact and are recorded as orphaned for that display UUID. When the display reconnects, those
orphaned workspaces return to their original display automatically. Changing `[workspace-to-display]`
reassigns workspaces immediately without touching native macOS Spaces.

## `[display.<pattern>]`

Per-display `gaps`, with the patterns above. Name patterns beat
`main`/`secondary`; longer names beat shorter. `fullscreen-width` and
`lone-window-width` are top-level keys only; in a display table they are
ignored with a warning.

```toml
[display.main]          # the display with the bar
gaps.outer.top = 44
```

## `[borders]`

| Key | Default | |
|---|---|---|
| `enabled` | `true` | |
| `width` | `4` | Points, 0 to 100; may be fractional. Past 100 is the error `must be 100 or less`. A negative value gives a warning but is still used as written; `inf` or `nan` is read as the default with a warning; `-0` reads as `0`. Used for inactive windows, and for active windows when `active-width` is omitted. `0` hides the border. |
| `active-width` | `width` | Focused window border width in points, 0 to 100; may be fractional. A negative or wider value is an error (`must be a finite number, 0 or more`, `must be 100 or less`). Omitted uses `width`. Set `width = 0` and `active-width = 4` to border only the focused window. |
| `active-color` | `'#e1e3e4'` | `'#rrggbb'`, `'#rrggbbaa'`, `'accent'` (the system accent color, updated live), `'accent/<opacity>'`, `'gary:<key>'`, or `'gary:<key>/<opacity>'` (from `~/.config/gary/palette.toml`, reloaded live). See [Colors](themes.md#colors). |
| `inactive-color` | `'#494d64'` | As `active-color`. |
| `order` | `'below'` | `'above'` draws a click-through ring over the window. |
| `exclude-apps` | `[]` | Bundle IDs that get no border. |

Reloading border settings updates existing windows without moving or resizing them and without replaying `[[rules]]` commands. This applies to border-only edits; changing layout or workspace settings in the same reload still applies those settings. Reloading an unchanged config reconciles displays and reapplies layout. Placement rules run once for new windows.

## `[animations]`

| Key | Default | |
|---|---|---|
| `enabled` | `true` | Windows glide to their tiles instead of jumping. Off while macOS's Reduce Motion is on. |
| `duration-ms` | `150` | Roughly how long a window takes to arrive, up to 1000. `0` jumps. |

Changes to a hidden workspace are placed without gliding when you next show it,
including when you follow a window with `move-window-to-workspace --follow`.

## `[drag]`

Drag a tiled window's edge to resize it; the other tiles make room. Drag the
window itself and drop it on another tile to swap the two; dropped anywhere
else, it goes back.
While Gary WM is off, dragging neither swaps nor resizes tiles and shows no drop
outlines.

| Key | Default | |
|---|---|---|
| `placeholders` | `true` | While you drag a tiled window, outline the tile it came from and the tile it will swap with. |

## `[hooks]`

Commands run on events. See [Hook environment variables](commands.md#hook-environment-variables) for the
environment `exec-and-forget` receives.

| Key | Runs |
|---|---|
| `startup` | Once, after Gary WM has read the windows and displays. |
| `workspace-changing` | Immediately before a Gary WM workspace switch updates visible windows. |
| `workspace-changed` | When a display's active virtual workspace changes. |
| `focus-changed` | When focus changes, debounced 50 ms. |
| `focused-display-changed` | When focus moves to another display: a window there takes focus, or `focus-monitor` or a workspace switch focuses an empty one. Debounced 50 ms. Sets `GARY_WM_DISPLAY` and `GARY_WM_PREV_DISPLAY`, numbered as `list-monitors` numbers them. |
| `mode-changed` | When the binding mode changes, including back to `main` when the config reloads. Sets `GARY_WM_MODE` and `GARY_WM_PREV_MODE`. |
| `display-changed` | When a display connects or disconnects and virtual workspaces finish reconciling across displays. Sets `GARY_WM_DISPLAYS` and `GARY_WM_PREV_DISPLAYS`, how many displays there are now and were before. |
| `theme-changed` | When border styling changes: the active theme, a resolved color or width, or its source layer. Sets `GARY_WM_THEME`, `GARY_WM_PREV_THEME`, `GARY_WM_APPEARANCE`, `GARY_WM_ACCENT`, `GARY_WM_THEME_REASON`, and the resolved `GARY_WM_THEME_ACTIVE_COLOR`, `GARY_WM_THEME_INACTIVE_COLOR`, `GARY_WM_THEME_WIDTH`, and `GARY_WM_THEME_ACTIVE_WIDTH`. See [the hook](events.md#the-theme-changed-hook). |

During a Gary WM switch, `workspace-changing` fires immediately before visible windows update,
followed by `workspace-changed`.

Every hook is also an event a script can read as a stream with
[`gary-wm subscribe`](events.md#subscribe), instead of starting a process per
event.

## `[theme]` and `[themes.<name>]`

Named looks over `[borders]`, chosen by the system appearance or by `theme
<name>`. `[themes.<name>]` takes `active-color`, `inactive-color`, `width` and
`active-width`, each optional; `[theme]` names the themes for `light`, `dark`
and `high-contrast`. Colours take the same forms as in `[borders]`.

```toml
[theme]
light = 'day'
dark = 'night'

[themes.day]
inactive-color = '#00000030'

[themes.night]
active-color = 'accent'
inactive-color = '#494d6480'
```

See [Themes](themes.md).

## `[swipe]`

Opt-in multi-finger horizontal trackpad swipe to switch virtual workspaces on the
focused display. Off by default; disable or move macOS's native horizontal swipe
for the same finger count in **System Settings > Trackpad > More Gestures** so
macOS does not intercept it (`gary-wm doctor` warns on conflict).

| Key | Default | |
|---|---|---|
| `enabled` | `false` | Listen for multi-finger horizontal trackpad swipes. |
| `fingers` | `3` | Finger count (`3` or `4`). |
| `natural` | `true` | Match macOS natural direction (swipe right moves to the previous workspace; swipe left moves to the next workspace). |
| `threshold` | `0.08` | Minimum horizontal travel as a fraction of trackpad width (`0.02` to `0.5`). |
| `wrap-around` | `false` | Wrap from the last workspace on a display back to the first, and vice versa. |
| `skip-empty` | `false` | Skip empty workspaces when swiping. |
| `animate` | `true` | Slide workspaces continuously with your fingers via a GPU overlay when Screen Recording is granted (falls back to instant switching when `false`, when Reduce Motion is on, or without Screen Recording permission). |

```toml
[swipe]
enabled = true
fingers = 3
natural = true
```

## `[triggers]`

Commands run by `gary-wm trigger <name>`. Each name maps to a command or a list,
like a hook.

```toml
[triggers]
present = ['mode presenting', 'theme night']
```

See [Triggers](events.md#triggers).

## `[[rules]]`

Every rule whose conditions all match a new window runs, in order. Dialogs,
sheets, panels and fixed-size windows always float. Windows that can't go full
screen float too while `float-windows-without-fullscreen` is on, unless a
`layout tiling` rule tiles them. A window an app keeps above all others, like a
browser's picture-in-picture, is left alone and never takes Gary WM's focus.

A rule that is exactly `layout floating` or `layout tiling` decides before the
window is placed, the last one winning. Every other rule command runs once the
window is placed, on that window.

New windows that have not yet exposed their Accessibility window or resize
capability get up to a second to settle before Gary WM decides. This lets Finder
folders opened from the Desktop tile normally. Rules run once, after that wait;
fixed-size windows still float. A `layout floating` or `layout tiling` command
during the wait is remembered and takes precedence over the rule's layout choice.

New windows open on the focused display, whichever display the app picked. A
rule that moves the window, such as `move-window-to-workspace`, decides where
it goes instead.

| Key | |
|---|---|
| `app-id` | Bundle ID. A rule without it runs for every new window. |
| `run` | Required. A command or a list. |

```toml
[[rules]]
app-id = 'com.apple.Music'
run = ['layout floating', 'move-window-to-workspace 5']
```

Rules run when a window is first classified; reloading the config does not
reclassify an existing window.

## `[mode.<name>]`

Key bindings. Gary WM starts in `main`; `mode <name>` switches. Each key maps to
a command or a list of commands. Bound keys are swallowed.

### Keys

Modifiers (`alt`, `ctrl`, `cmd`, `shift`) and one key, joined by `-`:
`alt-shift-h`, `ctrl-left`, `f5`. Names follow a US layout. `hyper` is all four
modifiers and `meh` all but `cmd`, so `hyper-1` is `alt-ctrl-cmd-shift-1`.

- `a` through `z`, `0` through `9`, `f1` through `f20`
- `minus` `equal` `left-bracket` `right-bracket` `backslash` `semicolon`
  `quote` `comma` `period` `slash` `backtick` `section`
- `space` `enter` `esc` `backspace` `tab` `forward-delete` `left` `down` `up`
  `right` `page-up` `page-down` `home` `end`
- `keypad-0` through `keypad-9`, `keypad-clear` `keypad-decimal` `keypad-divide`
  `keypad-enter` `keypad-equal` `keypad-minus` `keypad-multiply` `keypad-plus`

The default `alt-` bindings take over Option-letter characters.

## Default config

```toml
# ~/.config/gary/wm.toml. Saved changes take effect at once.
# A key you leave out keeps the value shown here.

start-at-login = true
status-item = false             # show the native macOS menu bar icon (off by default for Gary)
workspaces = 5                  # virtual workspaces across all displays
default-layout = 'tiles'        # tiles (dwindle) | dwindle | accordion
default-tiling = true           # false leaves workspaces untiled
follow-app-activation = true    # Cmd-Tab and Dock clicks switch directly to the app's workspace
float-windows-without-fullscreen = true   # progress windows, About, Calculator and the like float
fullscreen-width = 1.0          # share of the width a fullscreen window, or a window alone, takes, centred
# lone-window-width = 0.75      # lone windows only; omitted uses fullscreen-width

[accordion]
padding = 30                    # maximum points the neighbours peek out by
orientation = 'auto'            # auto: run along the container's longer side | keep

[gaps]
inner = 8                       # or { horizontal = 8, vertical = 8 }
outer = 8                       # or { top = 8, bottom = 8, left = 8, right = 8 }

# Display patterns: main, secondary, or part of a name as `gary-wm list-displays` prints it.
# A workspace lives on the first display its patterns match, else on the main display.
# [workspace-to-display]
# 5 = 'secondary'

# Gaps for one display.
# [display.main]
# gaps.outer.top = 44

[borders]
enabled = true
width = 4
# active-width = 4              # focused window only; omitted uses width
active-color = '#e1e3e4'        # '#rrggbb', '#rrggbbaa', 'accent' or 'accent/<opacity>'
inactive-color = '#494d64'
order = 'below'                 # below | above (a click-through ring over the window)
exclude-apps = []               # bundle IDs whose windows get no border

# Themes: named looks over [borders], picked per appearance; `gary-wm theme <name>` switches by hand.
# A key a theme leaves out keeps its [borders] value. Colours may also be 'accent' or 'accent/<opacity>'.
# [theme]
# light = 'paper'
# dark = 'night'
#
# [themes.paper]
# active-color = 'accent'
# inactive-color = '#c0c0c080'
#
# [themes.night]
# active-color = 'accent/0.8'
# inactive-color = '#494d6480'
# width = 3

[animations]
enabled = true                  # windows glide to their tiles; off while Reduce Motion is on
duration-ms = 150               # roughly how long a window takes to arrive

[drag]
placeholders = true             # outline where a dragged tile came from and the tile it will swap with

# gary-wm commands run on events. exec-and-forget gets $GARY_WM_WORKSPACE, $GARY_WM_PREV_WORKSPACE and $GARY_WM_DISPLAY
# in the workspace hooks, $GARY_WM_MODE, $GARY_WM_PREV_MODE in mode-changed, $GARY_WM_DISPLAY, $GARY_WM_PREV_DISPLAY in
# focused-display-changed, and $GARY_WM_DISPLAYS, $GARY_WM_PREV_DISPLAYS (how many displays) in display-changed.
# [hooks]
# startup = ['exec-and-forget brew services restart sketchybar']
# workspace-changed = ['exec-and-forget sketchybar --trigger workspace_change']
# focus-changed = []
# focused-display-changed = []
# mode-changed = []
# display-changed = []
# theme-changed = []            # $GARY_WM_THEME, $GARY_WM_PREV_THEME, $GARY_WM_APPEARANCE, $GARY_WM_THEME_REASON

# Commands `gary-wm trigger <name> [KEY=VALUE...]` runs; each pair reaches exec-and-forget as $GARY_WM_TRIGGER_<KEY>.
# [triggers]
# focus-time = ['theme night', 'mode main']

# Every rule whose app-id matches a new window's app runs, in order; a rule without one runs for every window.
[[rules]]
app-id = 'com.apple.systempreferences'
run = 'layout floating'

[mode.main]
ctrl-left = 'workspace prev'
ctrl-right = 'workspace next'
alt-1 = 'workspace 1'
alt-2 = 'workspace 2'
alt-3 = 'workspace 3'
alt-4 = 'workspace 4'
alt-5 = 'workspace 5'
alt-6 = 'workspace 6'
alt-7 = 'workspace 7'
alt-8 = 'workspace 8'
alt-9 = 'workspace 9'
alt-shift-1 = 'move-window-to-workspace 1'
alt-shift-2 = 'move-window-to-workspace 2'
alt-shift-3 = 'move-window-to-workspace 3'
alt-shift-4 = 'move-window-to-workspace 4'
alt-shift-5 = 'move-window-to-workspace 5'
alt-shift-6 = 'move-window-to-workspace 6'
alt-shift-7 = 'move-window-to-workspace 7'
alt-shift-8 = 'move-window-to-workspace 8'
alt-shift-9 = 'move-window-to-workspace 9'
alt-tab = 'workspace-back-and-forth'
alt-h = 'focus left'
alt-j = 'focus down'
alt-k = 'focus up'
alt-l = 'focus right'
alt-shift-h = 'move left'
alt-shift-j = 'move down'
alt-shift-k = 'move up'
alt-shift-l = 'move right'
alt-minus = 'resize smart -50'
alt-equal = 'resize smart +50'
alt-f = 'fullscreen'
alt-shift-f = 'layout floating tiling'
alt-comma = 'layout accordion'
alt-slash = 'layout tiles'
alt-shift-n = 'move-window-to-display next'
alt-shift-semicolon = 'mode service'

[mode.service]
esc = ['reload-config', 'mode main']
r = ['flatten-workspace-tree', 'mode main']
alt-shift-h = ['join-with left', 'mode main']
alt-shift-j = ['join-with down', 'mode main']
alt-shift-k = ['join-with up', 'mode main']
alt-shift-l = ['join-with right', 'mode main']
```
