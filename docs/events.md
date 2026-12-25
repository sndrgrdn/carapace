# Events and triggers

Carapace reports state changes through [hooks](configuration.md#hooks), which run commands on each event, and through `subscribe`, which streams JSON lines to a persistent reader. Triggers work in the opposite direction: an external tool calls `carapace trigger <name>`, and Carapace runs any bound commands and forwards the trigger to subscribers.

For status bar setup examples, see [How-to guides](how-to.md#connect-a-status-bar-with-zero-polling).

## The `theme-changed` hook

The `theme-changed` hook runs when any reported theme value changes: the active theme name, macOS appearance, system accent color, either border color, or either border width. An appearance or accent change runs the hook even when no `[themes]` are configured. An edit to `[borders]` that leaves every resolved value unchanged runs nothing. Like the other hooks, `theme-changed` runs only after `startup`.

```toml
[hooks]
theme-changed = ['exec-and-forget ~/bin/recolor-bar.sh']
```

`exec-and-forget` receives these environment variables:

| Variable | Description |
|---|---|
| `CARAPACE_THEME` | Active theme name, or empty when `[borders]` applies directly. |
| `CARAPACE_PREV_THEME` | Previous theme name. |
| `CARAPACE_APPEARANCE` | `light` or `dark`. |
| `CARAPACE_ACCENT` | System accent color in `#rrggbbaa` format. |
| `CARAPACE_THEME_REASON` | Cause of the change: `appearance`, `accent`, `contrast`, `command`, or `config`. When one macOS update changes multiple attributes, priority order is `appearance`, `contrast`, `accent`. |
| `CARAPACE_THEME_ACTIVE_COLOR`, `CARAPACE_THEME_INACTIVE_COLOR` | Resolved border colors in `#rrggbbaa` format. |
| `CARAPACE_THEME_WIDTH`, `CARAPACE_THEME_ACTIVE_WIDTH` | Resolved border widths in points, such as `2` or `2.5`. `CARAPACE_THEME_ACTIVE_WIDTH` falls back to `width` when `active-width` is unset. |

Because every resolved value is in the environment, a status bar can update colors without calling `carapace theme --json`. Check `CARAPACE_THEME_REASON` to ignore updates caused by `theme set` (`command`).

## Subscribe

```sh
carapace subscribe [--all] [--no-send-initial] [<event>...]
```

`carapace subscribe` writes one JSON object per line as events occur, until Carapace quits or the reader closes the stream.

- With no event names, or with `--all`, Carapace sends every event.
- Passing `--all` with event names returns `--all and event names cannot be used together`.
- Passing an unknown event name returns `unknown event '<name>', expected one of: ...`.

Available events are the seven hooks plus `trigger` and `workspaces`:

`startup`, `workspace-changing`, `workspace-changed`, `focus-changed`, `focused-display-changed`, `display-changed`, `theme-changed`, `trigger`, `workspaces`.

Example stream lines:

```json
{"_event":"workspace-changed","display":"1","prev-workspace":"2","workspace":"3"}
{"_event":"workspaces","workspaces":[{"focused":true,"id":"1","monitor":"1","occupied":true,"visible":true},{"focused":false,"id":"2","monitor":"1","occupied":false,"visible":false}]}
```

### Line format

- `_event` appears first, followed by fields sorted by key.
- For hook events and `trigger`, field names match the hook variables without `CARAPACE_`, lowercased with hyphens instead of underscores (`CARAPACE_PREV_WORKSPACE=2` becomes `"prev-workspace":"2"`). Every value in hook and `trigger` lines is a string. Events with no variables, such as `focus-changed`, contain only `_event`.
- `workspaces` is a subscribe-only snapshot stream (not a `[hooks]` key). Its `workspaces` field is a JSON array ordered by workspace number across connected displays. Each workspace object contains `id` (string), `focused` (boolean), `visible` (boolean), `occupied` (boolean, true when at least one managed window belongs to that workspace), and `monitor` (string, 1-based monitor ID matching `list-monitors`). Carapace deduplicates `workspaces` lines and writes a new line only when the snapshot changes.

Carapace publishes every event to subscribers whether or not `[hooks]` binds commands to that event.

### Initial lines

Before streaming live events, Carapace sends one initial snapshot for each subscribed stateful event, in the order listed on the command line (or in the canonical order above when subscribing to all events). Initial lines omit `prev-` fields and include `"_initial":"true"`.

| Event | Initial output |
|---|---|
| `workspace-changed` | One line per display with an active workspace, in `list-monitors` order (`workspace`, `display`). |
| `focus-changed` | One line: `{"_event":"focus-changed","_initial":"true"}`. |
| `focused-display-changed` | One line with `display`, when focus is on a connected display. |
| `display-changed` | One line with `displays`. |
| `theme-changed` | One line with `theme`, `appearance`, `accent`, `theme-active-color`, `theme-inactive-color`, `theme-width`, and `theme-active-width`. |
| `workspaces` | One line with the full `workspaces` array. |

`startup`, `workspace-changing`, and `trigger` have no initial state and emit no initial line. Pass `--no-send-initial` to skip initial lines.

### Backpressure and limits

Carapace never blocks on a slow subscriber.

- **Per-subscriber queue.** 256 lines or 1 MiB. A subscriber that falls behind receives a final line `{"_event":"overflow","dropped":"<n>"}` (where `<n>` is the dropped line count as a string) and is disconnected. Reconnecting restores current state via initial lines.
- **Line size limit.** 65,536 bytes (64 KiB). A notice exceeding the limit is skipped and logged with `socket: a <event> notice reached no subscriber: ...`.
- **Maximum subscribers.** 64 concurrent connections. Additional connections receive `too many subscribers (64)`.
- **Disconnect detection.** Carapace detects closed subscribers within one second.

### CLI behavior and exit codes

`carapace subscribe` prints only JSON lines and omits the socket protocol's `ok` header.

- Exits `0` when Carapace closes the stream or the downstream reader closes stdout.
- Exits `1` with an error on stderr when arguments are invalid, Carapace is not running (`carapace: app is not running (<socket path>)`), Carapace refuses the subscription, or the connection drops mid-stream.

Read events line by line in a shell script:

```sh
carapace subscribe --no-send-initial workspace-changed trigger |
while IFS= read -r line; do
	printf 'got %s\n' "$line"
done
```

Fetch one current state snapshot and exit:

```sh
carapace subscribe workspaces | head -1
```

### Raw socket protocol

`subscribe` runs over the Unix socket (`$TMPDIR/carapace.sock`). Write the command, half-close the write side (`shutdown(SHUT_WR)`), and read lines until EOF. Raw socket clients receive an initial `ok` line before the JSON lines:

```sh
printf 'subscribe workspaces\n' | nc -U "$TMPDIR/carapace.sock"
```

Calling `subscribe` from a key binding, hook, rule, menu item, or trigger returns `subscribe works only over the socket`.

### Differences from AeroSpace `subscribe`

Carapace uses AeroSpace's one-JSON-object-per-line stream shape with `_event` and initial state lines, with these differences:

- Event names match Carapace's hooks (`workspace-changed` instead of `focused-workspace-changed`, `focused-display-changed` instead of `focused-monitor-changed`, plus `workspace-changing`, `display-changed`, `theme-changed`, `trigger`, `startup`, and `workspaces`).
- Field names use kebab-case (`prev-workspace`, `display`) rather than camelCase (`prevWorkspace`, `monitorId`).
- Hook and trigger values are strings (`"display":"1"`). The `workspaces` event uses structured JSON booleans and an array.
- Initial lines include `"_initial":"true"`.

## Triggers

```sh
carapace trigger <name> [KEY=VALUE...]
```

A trigger runs any commands bound under `[triggers]` in `~/.config/carapace/carapace.toml` and broadcasts a `trigger` event to all subscribers.

```toml
[triggers]
night-shift = ['theme night', 'exec-and-forget ~/bin/dim-lights.sh']
present = 'theme paper'
```

### Naming and variable rules

- **Trigger name.** ASCII letters, digits, `-`, and `_`. Invalid names return `'<name>': a trigger name is ASCII letters, digits, '-' and '_'`.
- **Key.** Starts with an ASCII letter or `_`, followed by ASCII letters, digits, and `_`. Keys differing only by letter case collide and return an error. Invalid pairs return `'<word>' is not KEY=VALUE: a trigger key is an ASCII letter or '_', then ASCII letters, digits and '_'`.
- **Value.** All characters after the first `=`, parsed with standard command quoting.
- **Unbound names.** A trigger with no `[triggers]` entry still broadcasts to subscribers and replies `ok` with `no commands bound`.

`exec-and-forget` receives `CARAPACE_TRIGGER` and one `CARAPACE_TRIGGER_<KEY>` variable per pair:

```sh
carapace trigger build STATUS=failed PROJECT=docs
# CARAPACE_TRIGGER=build CARAPACE_TRIGGER_STATUS=failed CARAPACE_TRIGGER_PROJECT=docs
```

Subscribers receive:

```json
{"_event":"trigger","trigger":"build","trigger-project":"docs","trigger-status":"failed"}
```

### Loop limits

- **Chain depth limit.** 8 nested triggers, tracked across async completions, timers, workspace switches, and focus claims. Deeper triggers are refused and logged: `hook trigger loop: trigger loop: more than 8 triggers deep; not run`.
- **Per-step limit.** 64 triggers per event step.
- **Notice size limit.** Triggers whose JSON line exceeds 65,536 bytes are refused and logged.
- Spawning `exec-and-forget carapace trigger ...` starts a new process outside the in-process depth counter.
