# Events and triggers

Gary WM reports state changes in two ways: [hooks](configuration.md#hooks), which run commands on each event, and `subscribe`, which streams JSON lines to a persistent reader. Triggers work in the opposite direction: an external tool names an event, and Gary WM runs any bound commands and forwards the trigger to subscribers.

For task-oriented setup examples (Gary, SketchyBar, or custom scripts), see [How-to guides](how-to.md#connect-a-status-bar-with-zero-polling).

## The `theme-changed` hook

The `theme-changed` hook runs when any reported theme value changes: the active theme name, macOS appearance, system accent color, either border color, or either border width. An appearance or accent change runs the hook even when no `[themes]` are configured. An edit to `[borders]` that leaves every resolved value unchanged runs nothing. Like the other hooks, `theme-changed` runs only after `startup`.

```toml
[hooks]
theme-changed = ['exec-and-forget ~/bin/recolor-bar.sh']
```

`exec-and-forget` receives these environment variables:

| Variable | Description |
|---|---|
| `GARY_WM_THEME` | Active theme name, or empty when `[borders]` applies directly. |
| `GARY_WM_PREV_THEME` | Previous theme name. |
| `GARY_WM_APPEARANCE` | `light` or `dark`. |
| `GARY_WM_ACCENT` | System accent color in `#rrggbbaa` format. |
| `GARY_WM_THEME_REASON` | Cause of the change: `appearance`, `accent`, `contrast`, `command`, or `config`. When one macOS update changes multiple attributes, priority order is `appearance`, `contrast`, `accent`. |
| `GARY_WM_THEME_ACTIVE_COLOR`, `GARY_WM_THEME_INACTIVE_COLOR` | Resolved border colors in `#rrggbbaa` format. |
| `GARY_WM_THEME_WIDTH`, `GARY_WM_THEME_ACTIVE_WIDTH` | Resolved border widths in points, such as `2` or `2.5`. `GARY_WM_THEME_ACTIVE_WIDTH` falls back to `width` when `active-width` is unset. |

Because every resolved value is in the environment, a status bar can update colors without calling `gary-wm theme --json`. Inspect `GARY_WM_THEME_REASON` to ignore updates triggered by `theme set` (`command`).

## Subscribe

```sh
gary-wm subscribe [--all] [--no-send-initial] [<event>...]
```

`gary-wm subscribe` writes one JSON object per line as events occur, until Gary WM quits or the reader closes the stream.

- With no event names, or with `--all`, Gary WM sends every event.
- Passing `--all` with event names returns the error `--all and event names cannot be used together`.
- Passing an unknown event name returns `unknown event '<name>', expected one of: ...`.

Available events are the eight hooks plus `trigger` and `workspaces`:

`startup`, `workspace-changing`, `workspace-changed`, `focus-changed`, `focused-display-changed`, `mode-changed`, `display-changed`, `theme-changed`, `trigger`, `workspaces`.

Example stream lines:

```json
{"_event":"mode-changed","mode":"main","prev-mode":"service"}
{"_event":"workspace-changed","display":"1","prev-workspace":"2","workspace":"3"}
{"_event":"workspaces","mode":"main","workspaces":[{"focused":true,"id":"1","monitor":"1","occupied":true,"visible":true},{"focused":false,"id":"2","monitor":"1","occupied":false,"visible":false}]}
```

### Line format

- `_event` appears first, followed by fields sorted by key.
- For hook events and `trigger`, field names match the hook variables without `GARY_WM_`, lowercased with hyphens instead of underscores (`GARY_WM_PREV_WORKSPACE=2` becomes `"prev-workspace":"2"`). Every value in hook and `trigger` lines is a string. Events with no variables, such as `focus-changed`, contain only `_event`.
- `workspaces` is a subscribe-only snapshot stream (not a `[hooks]` key) designed for status bars and launchers. Its fields are `mode` (string, current binding mode) and `workspaces` (JSON array ordered by workspace number across connected displays). Each workspace object contains `id` (string), `focused` (boolean), `visible` (boolean), `occupied` (boolean, true when at least one managed window belongs to that workspace), and `monitor` (string, 1-based monitor ID matching `list-monitors`). Gary WM deduplicates `workspaces` lines and emits a new line only when the snapshot changes.

Gary WM publishes every event to subscribers whether or not `[hooks]` binds commands to that event.

### Initial lines

Before streaming live events, Gary WM sends one initial snapshot for each subscribed stateful event, in the order listed on the command line (or in the canonical order above when subscribing to all events). Initial lines omit `prev-` fields and include `"_initial":"true"`.

| Event | Initial output |
|---|---|
| `workspace-changed` | One line per display with an active workspace, in `list-monitors` order (`workspace`, `display`). |
| `focus-changed` | One line: `{"_event":"focus-changed","_initial":"true"}`. |
| `focused-display-changed` | One line with `display`, when focus is on a connected display. |
| `mode-changed` | One line with `mode`. |
| `display-changed` | One line with `displays`. |
| `theme-changed` | One line with `theme`, `appearance`, `accent`, `theme-active-color`, `theme-inactive-color`, `theme-width`, and `theme-active-width`. |
| `workspaces` | One line with `mode` and the full `workspaces` array. |

`startup`, `workspace-changing`, and `trigger` have no initial state and emit no initial line. Pass `--no-send-initial` to skip initial lines.

### Backpressure and limits

Gary WM never blocks on a slow subscriber.

- **Per-subscriber queue:** 256 lines or 1 MiB. A subscriber that falls behind receives a final line `{"_event":"overflow","dropped":"<n>"}` (where `<n>` is the dropped line count as a string) and is disconnected. Reconnecting restores current state via initial lines.
- **Line size limit:** 65,536 bytes (64 KiB). A notice exceeding the limit is skipped and logged with `socket: a <event> notice reached no subscriber: ...`.
- **Maximum subscribers:** 64 concurrent connections. Additional connections receive `too many subscribers (64)`.
- **Disconnect detection:** Gary WM detects closed subscribers within one second.

### CLI behavior and exit codes

`gary-wm subscribe` prints only JSON lines (it omits the socket protocol's `ok` header).

- Exits `0` when Gary WM closes the stream or the downstream reader closes stdout.
- Exits `1` with an error on stderr when arguments are invalid, Gary WM is not running (`gary-wm: app is not running (<socket path>)`), Gary WM refuses the subscription, or the connection drops mid-stream.

Read events line by line in a shell script:

```sh
gary-wm subscribe --no-send-initial mode-changed trigger |
while IFS= read -r line; do
	printf 'got %s\n' "$line"
done
```

Fetch one current state snapshot and exit immediately:

```sh
gary-wm subscribe mode-changed | head -1
```

### Raw socket protocol

`subscribe` runs over the Unix socket (`$TMPDIR/gary-wm.sock`). Write the command, half-close the write side (`shutdown(SHUT_WR)`), and read lines until EOF. Raw socket clients receive an initial `ok` line before the JSON lines:

```sh
printf 'subscribe mode-changed\n' | nc -U "$TMPDIR/gary-wm.sock"
```

Calling `subscribe` from a key binding, hook, rule, menu item, or trigger returns `subscribe works only over the socket`.

### Differences from AeroSpace `subscribe`

Gary WM uses AeroSpace's one-JSON-object-per-line stream shape with `_event` and initial state lines, with these differences:

- Event names match Gary WM's hooks (`workspace-changed` instead of `focused-workspace-changed`, `focused-display-changed` instead of `focused-monitor-changed`, plus `workspace-changing`, `display-changed`, `theme-changed`, `trigger`, `startup`, and `workspaces`).
- Field names use kebab-case (`prev-workspace`, `display`) rather than camelCase (`prevWorkspace`, `monitorId`).
- Hook and trigger values are strings (`"display":"1"`). The `workspaces` event uses structured JSON booleans and an array.
- Initial lines include `"_initial":"true"`.

## Triggers

```sh
gary-wm trigger <name> [KEY=VALUE...]
```

A trigger invokes any commands bound under `[triggers]` in `~/.config/gary/wm.toml` and broadcasts a `trigger` event to all subscribers.

```toml
[triggers]
night-shift = ['theme night', 'exec-and-forget ~/bin/dim-lights.sh']
present = 'mode presenting'
```

### Naming and variable rules

- **Trigger name:** ASCII letters, digits, `-`, and `_`. Invalid names return `'<name>': a trigger name is ASCII letters, digits, '-' and '_'`.
- **Key:** starts with an ASCII letter or `_`, followed by ASCII letters, digits, and `_`. Keys differing only by letter case collide and return an error. Invalid pairs return `'<word>' is not KEY=VALUE: a trigger key is an ASCII letter or '_', then ASCII letters, digits and '_'`.
- **Value:** all characters after the first `=`, parsed with standard command quoting.
- **Unbound names:** a trigger with no `[triggers]` entry still broadcasts to subscribers and replies `ok` with `no commands bound`.

`exec-and-forget` receives `GARY_WM_TRIGGER` and one `GARY_WM_TRIGGER_<KEY>` variable per pair:

```sh
gary-wm trigger build STATUS=failed PROJECT=docs
# GARY_WM_TRIGGER=build GARY_WM_TRIGGER_STATUS=failed GARY_WM_TRIGGER_PROJECT=docs
```

Subscribers receive:

```json
{"_event":"trigger","trigger":"build","trigger-project":"docs","trigger-status":"failed"}
```

### Loop limits

- **Chain depth limit:** 8 nested triggers, tracked across async completions, timers, workspace switches, and focus claims. Deeper triggers are refused and logged: `hook trigger loop: trigger loop: more than 8 triggers deep; not run`.
- **Per-step limit:** 64 triggers per event step.
- **Notice size limit:** triggers whose JSON line exceeds 65,536 bytes are refused and logged.
- Spawning `exec-and-forget gary-wm trigger ...` starts a new process outside the in-process depth counter.
