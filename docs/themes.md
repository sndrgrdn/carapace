# Themes

A theme is a named, partial look over [`[borders]`](configuration.md#borders):
the colours and widths of the focused and the other windows' borders. Each key
a theme leaves out comes from the layer below it, and `[borders]` is always at
the bottom. A theme changes how borders look, never which windows have them or
where windows are: switching themes moves, resizes and restacks nothing.

Themes need borders on. With `[borders] enabled = false` there is nothing to
colour, and every command below still answers but nothing shows.

With no `[theme]` and no `[themes]` in the config, the borders are exactly what
`[borders]` says, as before.

## Colours

Border colours, in `[borders]`, in a theme and in `theme set`, are written in
one of four forms:

| Form | |
|---|---|
| `'#rrggbb'` | An opaque colour. |
| `'#rrggbbaa'` | A colour with its opacity, `00` to `ff`. |
| `'accent'` | The system accent colour (System Settings › Appearance), opaque. |
| `'accent/0.6'` | The accent colour at that opacity, from `0` to `1`. |
| `'gary:<key>'` | A colour from `~/.config/gary/palette.toml` (in `[borders]` and `[themes.<name>]`), such as `'gary:accent'` or `'gary:muted'`, reloaded live when `palette.toml` changes. |
| `'gary:<key>/0.67'` | That Gary palette colour with an opacity from `0` to `1`. |

The accent is the colour macOS reports as the accent, in the current
appearance, and is followed as it changes. To follow the accent without any
theme, `[borders] active-color = 'accent'` is enough.

Anything else is an error, in the same four-form message in a theme, in `theme
set` and in `[borders]`: `'red' is not a colour, expected '#rrggbb',
'#rrggbbaa', 'accent' or 'accent/<opacity>'`. An accent form with a bad opacity
gives `'accent/1.5' is not a colour: the accent's opacity must be a number from
0 to 1` in either place.

## `[themes.<name>]`

One table per theme. Every key is optional.

| Key | |
|---|---|
| `active-color` | The focused window's border. A [colour](#colours). |
| `inactive-color` | Every other window's border. |
| `width` | Points, 0 to 100; anything else is `must be a finite number, 0 or more` or `must be 100 or less`. `-0` reads as `0`. |
| `active-width` | The focused window's width, the same way. |

A name is any text but empty, the three words the `theme` command takes in place
of a name (`auto`, `set`, `unset`), and one starting with `-`, which starts an
option of that command. Those give `'auto' is not a theme name: auto, set and
unset are words of the theme command` or `'-x' is not a theme name: a name
cannot start with '-', which starts an option of the theme command`. Names are
compared as Unicode text, so two spellings of one name are one theme. An unknown
key or a bad value is a config error, as in any other table.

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

Which theme to use in each macOS appearance.

| Key | |
|---|---|
| `light` | The theme while macOS is in Light appearance. |
| `dark` | The theme while macOS is in Dark appearance. |
| `high-contrast` | The theme while Increase Contrast is on (System Settings › Accessibility › Display); it wins over `light` and `dark`. |

Every key is optional. An appearance without a theme gets `[borders]` alone. A
name with no `[themes.<name>]` table is not an error: that slot is empty, and
the warning `there is no theme 'x' (themes: …); using [borders]` shows in the
menu and `gary-wm doctor`, so a typo never takes the borders away.

## Layering

Each key is resolved on its own. The first layer that sets it wins:

1. an override, from `theme set`;
2. the theme pinned with `theme <name>`;
3. the theme `[theme]` picks for the appearance: `high-contrast` while Increase
   Contrast is on and it is set, else `light` or `dark`;
4. `[borders]`, which holds the built-in defaults for the keys it leaves out.

For example, with this config, macOS in Dark appearance with a blue accent, and
`gary-wm theme set width 2` run once:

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

[themes.paper]
active-color = 'accent/0.9'
inactive-color = '#00000030'
active-width = 3
```

| Key | Value | From |
|---|---|---|
| `active-color` | the accent, opaque | `night`, picked by `dark` |
| `inactive-color` | `#494d6480` | `night` |
| `width` | `2` | the override |
| `active-width` | `2` | `[borders]`, which leaves it out, so it follows `width` |

Switching macOS to Light appearance swaps `night` for `paper`; the override stays
on top.

## What lasts

| | Pinned theme | Overrides | Appearance theme |
|---|---|---|---|
| Config reload | Kept while the name still exists; otherwise Gary WM follows the appearance again, with `theme: pinned theme '<name>' no longer exists; following the appearance` in the log and the reload's reply. | Kept. | Read again. |
| `enable off`, `enable on` | Kept. | Kept. | Read again. |
| Quit and start again | Gone. | Gone. | Read again. |

The config is the one place a look is written down. A tool that wants its choice
back after a restart sets it again from the [`startup` hook](configuration.md#hooks)
or from the first lines of a [subscription](events.md#subscribe).

## Commands

The theme commands work from the command line, the socket, bindings, hooks,
rules and [triggers](events.md#triggers), as every command does.

| Command | |
|---|---|
| `theme <name>` | Pin a theme: it wins over the appearance's until `theme auto`. An unknown name is an error that lists the themes: `unknown theme 'x' (themes: 'night', 'paper')`, or `(no [themes] are defined)`. |
| `theme auto` | Follow the appearance again. `nothing to do` when no theme is pinned. |
| `theme set <key> <value>` | Override one key, such as `theme set active-color '#ff5555'`. The keys and values are those of `[themes.<name>]`, with the same error messages; an unknown key is `unknown theme key 'x', expected one of: active-color, inactive-color, width, active-width`. |
| `theme unset <key>` | Drop one override. `nothing to do` when it was not set. |
| `theme unset --all` | Drop every override. `nothing to do` when there are none. |
| `theme --json` | The state as one line of JSON, below. |
| `list-themes [--json]` | The theme names, sorted, one per line, or as a JSON array (`["night","paper"]`). Nothing, or `[]`, without themes. |

A pin, `auto`, `set` or `unset` that succeeds answers with nothing. Right after
launch, before Gary WM has read both the config and the appearance, a theme
command answers `theme: starting; try again in a moment`; while Gary WM quits,
`quitting`.

### `theme --json`

```json
{"theme":"night","selection":"auto","appearance":"dark","increase-contrast":false,"accent":"#0a84ffff","resolved":{"active-color":"#0a84ffff","inactive-color":"#494d6480","width":2,"active-width":2},"overrides":{"width":2},"sources":{"active-color":"theme:night","inactive-color":"theme:night","width":"override","active-width":"borders"}}
```

This is the example above. Colours are always written `#rrggbbaa` and widths as
numbers.

| Field | |
|---|---|
| `theme` | The theme in effect: the pinned one, else the appearance's. `null` when `[borders]` alone applies. |
| `selection` | `auto`, or the pinned theme's name. |
| `appearance` | `light` or `dark`, as macOS reports it. |
| `increase-contrast` | Whether Increase Contrast is on. |
| `accent` | The system accent colour now. |
| `resolved` | The look the borders are drawn with: `active-color`, `inactive-color`, `width` and `active-width`. |
| `overrides` | The keys `theme set` has set, written as it takes them (`"accent/0.6"`, `2`). |
| `sources` | For each key, the layer it came from: `override`, `theme:<name>` or `borders`. |

`sources` answers "why is my border this colour".

## Recipes

### Follow the system appearance

Two themes, one per appearance. Nothing needs to run: Gary WM follows macOS as it
switches, including Auto appearance at sunset.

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

### Let a tool set the active colour

A script, a timer or a build watcher can colour the focused border without
touching the config, and hand it back when done:

```sh
Gary WM theme set active-color '#ff5555'    # tests are failing
Gary WM theme unset active-color            # back to the theme's own
```

An override wins over every theme, so it stays as the appearance changes. It
lasts until it is unset or Gary WM quits.
