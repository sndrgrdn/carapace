# Themes

A theme is a named partial override over [`[borders]`](configuration.md#borders) that sets border colors and widths for focused and unfocused windows. Any key a theme omits falls back to the layer below it, with `[borders]` at the bottom. Switching themes changes border styling only and never moves, resizes, or restacks windows.

Themes require `[borders] enabled = true`. When borders are disabled, theme commands still succeed and update state without drawing borders.

## Colors

Border colors in `[borders]`, `[themes.<name>]`, and `theme set` accept six forms:

| Form | Meaning |
|---|---|
| `'#rrggbb'` | Opaque hex color. |
| `'#rrggbbaa'` | Hex color with alpha from `00` to `ff`. |
| `'accent'` | Current macOS system accent color (**System Settings > Appearance**), opaque, updated live. |
| `'accent/0.6'` | System accent color with opacity from `0` to `1`. |
| `'gary:<key>'` | Color key from `~/.config/gary/palette.toml` (such as `'gary:accent'` or `'gary:muted'`), resolved live when `palette.toml` changes. |
| `'gary:<key>/0.67'` | Gary palette color with opacity from `0` to `1`. |

In `theme set`, a `'gary:<key>'` override stays symbolic and re-resolves whenever `~/.config/gary/palette.toml` reloads. If `<key>` is missing from `palette.toml`, Gary WM logs a warning and falls back to the system accent color (or to the layer default in `[borders]` and `[themes.<name>]`).

Invalid color values return `'red' is not a colour, expected '#rrggbb', '#rrggbbaa', 'accent' or 'accent/<opacity>'`. Invalid Gary palette keys return `'gary:' is not a Gary palette colour, expected 'gary:<key>' or 'gary:<key>/<opacity>'`. Out-of-range opacity values return `'accent/1.5' is not a colour: the accent's opacity must be a number from 0 to 1` (or `'gary:accent/1.5' is not a colour: the opacity must be a number from 0 to 1`).

## `[themes.<name>]`

Define one table per theme. Every key is optional.

| Key | Description |
|---|---|
| `active-color` | Focused window border color. |
| `inactive-color` | Unfocused window border color. |
| `width` | Border width in points, from `0` to `100` (fractional values allowed). `-0` reads as `0`. |
| `active-width` | Focused window border width in points, from `0` to `100`. |

Theme names cannot be empty, cannot be `auto`, `set`, or `unset`, and cannot start with `-`. Names are compared with Unicode canonical equivalence.

```toml
[themes.night]
active-color = 'accent'
inactive-color = '#494d6480'

[themes.paper]
active-color = 'accent/0.9'
inactive-color = '#00000030'
active-width = 3
```

## `[theme]`

Select automatic themes by macOS appearance. Every key is optional.

| Key | Description |
|---|---|
| `light` | Theme used while macOS is in Light appearance. |
| `dark` | Theme used while macOS is in Dark appearance. |
| `high-contrast` | Theme used while **Increase Contrast** is enabled (**System Settings > Accessibility > Display**). Takes precedence over `light` and `dark`. |

Referencing an undefined theme name is a warning rather than an error: `there is no theme 'x' (themes: ...); using [borders]` appears in `gary-wm doctor`, and Gary WM falls back to `[borders]`.

## Resolution order

Gary WM resolves each key (`active-color`, `inactive-color`, `width`, `active-width`) independently from highest to lowest priority:

1. Runtime override from `gary-wm theme set`.
2. Pinned theme from `gary-wm theme <name>`.
3. Appearance theme from `[theme]` (`high-contrast` when Increase Contrast is enabled, otherwise `light` or `dark`).
4. `[borders]` and its built-in defaults.

For example, with Dark appearance active, a blue system accent, and `gary-wm theme set width 2`:

```toml
[borders]
width = 4
active-color = '#e1e3e4'
inactive-color = '#494d64'

[theme]
light = 'paper'
dark = 'night'

[themes.night]
active-color = 'accent'
inactive-color = '#494d6480'
```

| Key | Resolved value | Source |
|---|---|---|
| `active-color` | System accent (opaque) | `theme:night` |
| `inactive-color` | `#494d6480` | `theme:night` |
| `width` | `2` | `override` |
| `active-width` | `2` | `borders` (follows `width`) |

## Persistence across lifecycle events

| Event | Pinned theme | Runtime overrides | Appearance theme |
|---|---|---|---|
| `reload-config` | Kept if still defined; otherwise reverts to `auto` and logs a warning. | Kept. | Re-read from config. |
| `enable off` and `enable on` | Kept. | Kept. | Re-read from config. |
| Quit and relaunch | Cleared. | Cleared. | Re-read from config. |

To reapply runtime overrides after a restart, run `theme set` from the [`startup` hook](configuration.md#hooks).

## Commands

Theme commands work from the CLI, socket, key bindings, hooks, rules, and triggers.

| Command | Behavior |
|---|---|
| `theme <name>` | Pin a theme until `theme auto`. Returns an error listing defined themes if `<name>` does not exist. |
| `theme auto` | Return to appearance-based selection. Prints `nothing to do` when no theme is pinned. |
| `theme set <key> <value>` | Set a runtime override for `active-color`, `inactive-color`, `width`, or `active-width`. |
| `theme unset <key>` | Remove one runtime override. Prints `nothing to do` if unset. |
| `theme unset --all` | Remove all runtime overrides. Prints `nothing to do` if none are set. |
| `theme --json` | Print current resolved theme state as one JSON line. |
| `list-themes [--json]` | Print defined theme names sorted one per line, or as a JSON array with `--json`. |

Before startup finishes reading config and appearance, theme commands reply `theme: starting; try again in a moment`. During shutdown, they reply `quitting`.

### `theme --json` format

```json
{"theme":"night","selection":"auto","appearance":"dark","increase-contrast":false,"accent":"#0a84ffff","resolved":{"active-color":"#0a84ffff","inactive-color":"#494d6480","width":2,"active-width":2},"overrides":{"width":2},"sources":{"active-color":"theme:night","inactive-color":"theme:night","width":"override","active-width":"borders"}}
```

Colors are formatted as `#rrggbbaa`, and widths are numbers.

| Field | Description |
|---|---|
| `theme` | Active theme name, or `null` when `[borders]` applies directly. |
| `selection` | `auto` or the pinned theme name. |
| `appearance` | `light` or `dark`. |
| `increase-contrast` | Boolean indicating whether Increase Contrast is enabled. |
| `accent` | Current macOS system accent color. |
| `resolved` | Effective `active-color`, `inactive-color`, `width`, and `active-width` drawn on screen. |
| `overrides` | Active runtime overrides set with `theme set`. |
| `sources` | Layer providing each key: `override`, `theme:<name>`, or `borders`. |

### Quick override example

```sh
gary-wm theme set active-color '#ff5555'
gary-wm theme unset active-color
```
