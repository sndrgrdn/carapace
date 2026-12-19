# Events and triggers

Gary WM tells the outside world what happens in two ways: [hooks](configuration.md#hooks),
which run commands on each event, and a subscription, which streams the same
events as lines of JSON to one long-lived reader. Triggers go the other way: an
outside tool names something that happened, and Gary WM runs the commands bound
to it and passes it on to every subscriber.

## The `theme-changed` hook

The eighth hook runs exactly when one of the values it reports changes: the theme
in effect, the appearance, the accent colour, the two border colours and the two
border widths. An appearance or accent change is reported even when no
`[themes]` are configured; an edit to `[borders]` that changes none of these
values, or a change only to the layer a value comes from, runs nothing. Like the
other hooks it runs only once Gary WM has started (after `startup`): a change
before that is not reported.

```toml
[hooks]
theme-changed = ['exec-and-forget ~/bin/recolour-bar.sh']
```

`exec-and-forget` gets:

| Variable | |
|---|---|
| `GARY_WM_THEME` | The theme in effect, empty when `[borders]` alone applies. |
| `GARY_WM_PREV_THEME` | The one before. |
| `GARY_WM_APPEARANCE` | `light` or `dark`. |
| `GARY_WM_ACCENT` | The system accent colour, `#rrggbbaa`. |
| `GARY_WM_THEME_REASON` | What changed it: `appearance`, `accent`, `contrast`, `command` or `config`. When one change from macOS does several things, the first of `appearance`, `contrast`, `accent`. |
| `GARY_WM_THEME_ACTIVE_COLOR`, `GARY_WM_THEME_INACTIVE_COLOR` | The resolved colours, `#rrggbbaa`. |
| `GARY_WM_THEME_WIDTH`, `GARY_WM_THEME_ACTIVE_WIDTH` | The resolved widths in points, written `2` or `2.5`. The active width is the focused window's: its own, or `width`. |

The look is in the variables, so a bar can recolour itself without asking
`gary-wm theme --json`. The reason lets it skip changes it made itself with
`theme set` (`command`).

## Subscribe

```sh
Gary WM subscribe [--all] [--no-send-initial] [<event>...]
```

prints one JSON object per line, as events happen, until Gary WM quits or you
stop it. Without event names, or with `--all`, it sends every event; `--all`
with names is the error `--all and event names cannot be used together`, and an
unknown name is `unknown event '<name>', expected one of: startup, …`.

The events are the hooks, plus `trigger` and `workspaces`:

`startup`, `workspace-changing`, `workspace-changed`, `focus-changed`,
`focused-display-changed`, `mode-changed`, `display-changed`, `theme-changed`,
`trigger`, `workspaces`.

Every line is one event:

```json
{"_event":"mode-changed","mode":"main","prev-mode":"service"}
{"_event":"workspace-changed","display":"1","prev-workspace":"2","workspace":"3"}
{"_event":"workspaces","mode":"main","workspaces":[{"focused":true,"id":"1","monitor":"1","occupied":true,"visible":true},{"focused":false,"id":"2","monitor":"1","occupied":false,"visible":false}]}
```

- `_event` comes first, then the fields, sorted by name.
- For hook events and `trigger`, the fields are the hook variables without
  `GARY_WM_`, in lower case with `-` for `_` (`GARY_WM_PREV_WORKSPACE=2` is
  `"prev-workspace":"2"`), and every value is a string. An event whose hook gets
  no variables, such as `focus-changed`, has only `_event`.
- `workspaces` is a subscribe-only snapshot stream (not a `[hooks]` key) built
  for status bars and launchers that want the full workspace list, occupancy,
  display assignment and binding mode in one parse with zero extra CLI calls.
  Its fields are `mode` (string, current binding mode) and `workspaces` (a JSON
  array ordered by workspace number across connected displays). Each element has
  `id` (string), `focused` (bool), `visible` (bool), `occupied` (bool, true when
  at least one managed window belongs to that workspace) and `monitor` (string,
  1-based monitor id matching `list-monitors`). Gary WM deduplicates
  `workspaces` lines and emits a new line only when the snapshot changes
  (workspace switch, window open/close/move/minimize/hide, display
  connect/disconnect/reassignment, focused display change, or mode change).

Each line is sent whether or not the hook has commands, and a hook run and its
line always agree.

### The first lines

A subscriber starts with the present state, so it never has to ask and never
misses what happened in between. Before any event, Gary WM sends the lines for
each subscribed event that describes a state, in the order the events are named
(every event, in the order above, without names). They have the values the hooks
last reported, no `prev-` fields, and `"_initial":"true"`:

| Event | First lines |
|---|---|
| `workspace-changed` | One per display with a workspace, in `list-monitors` order: `workspace`, `display`. |
| `focus-changed` | One, with no fields: `{"_event":"focus-changed","_initial":"true"}`. |
| `focused-display-changed` | One, `display`, when focus is on a connected display. |
| `mode-changed` | One, `mode`. |
| `display-changed` | One, `displays`. |
| `theme-changed` | One, the values reported now: `theme`, `appearance`, `accent`, `theme-active-color`, `theme-inactive-color`, `theme-width` and `theme-active-width`, without `prev-theme` and `theme-reason`. |
| `workspaces` | One, the current `mode` and full `workspaces` array (`id`, `focused`, `visible`, `occupied`, `monitor`) with `"_initial":"true"`. |

`startup`, `workspace-changing` and `trigger` describe no state and have no
first line. Before Gary WM has started there is nothing to describe and no first
line at all; `startup` follows. `--no-send-initial` leaves the first lines out.

### A subscriber that falls behind

Gary WM never waits for a subscriber. Each one has a queue of 256 lines or 1 MiB;
one that does not read fast enough to keep under it gets a last line,
`{"_event":"overflow","dropped":"<n>"}` with the number of lines it missed, a
string like every other value, and is disconnected. The count is every line
published to that subscriber and not written up to the overflow line, including
lines published before its stream started; only lines published while the
overflow line itself goes out are not counted. It can subscribe again and start
from the first lines. Commands from other clients are never held up by a
subscriber. A line is at most 65,536 bytes (64 KiB); a notice longer than that is
left out of the stream, with `socket: a <event> notice reached no subscriber: …`
in the log. Gary WM notices a subscriber that has gone within a second.

### From a script

`gary-wm subscribe` prints only the JSON lines, one per line, starting with the
first lines; the socket's `ok` line is not printed. It exits 0 when Gary WM
closes the stream (Gary WM quits or stops). It exits 1 with the error on standard
error when Gary WM refuses the subscription, when Gary WM isn't running
(`Gary WM: app is not running (<socket path>)`), when the arguments don't parse
(nothing is sent), or when the stream breaks (`Gary WM: <why>`, after the lines
that came before). A last line cut short by the end of the stream is not
printed.

Read it line by line:

```sh
Gary WM subscribe --no-send-initial mode-changed trigger |
while IFS= read -r line; do
  printf 'got %s\n' "$line"
done
```

When the reader stops reading, `gary-wm subscribe` ends quietly with exit 0 and
Gary WM sees the subscriber leave. So the present state is one line away:

```sh
Gary WM subscribe mode-changed | head -1
# {"_event":"mode-changed","_initial":"true","mode":"main"}
```

### Over the socket

`subscribe` is a command like any other on the [socket](commands.md#command-line):
send it, half-close, and read. The reply is an `ok` line, then the lines, until
Gary WM closes the connection:

```sh
printf 'subscribe mode-changed\n' | nc -U "$TMPDIR/gary-wm.sock"
```

Unlike `gary-wm subscribe`, `nc` shows the `ok` line too.

At most 64 subscribers may be open at once; one more gets the error `too many
subscribers (64)`. When Gary WM stops, every stream is closed and every subscriber
forgotten, so a later notice reaches nobody.

A subscription needs a connection to stream on: from a binding, hook, rule,
menu item or trigger, `subscribe` is the error
`subscribe works only over the socket`.

### Hook or subscription

Use a **hook** for one action per event: a notification, a script, a command
back to Gary WM. Each event starts a new process, so two events close together
can reach two scripts in either order.

Use a **subscription** for anything that keeps state, such as a bar: one
process, the events in the order Gary WM decided them, the present state at the
start, and no shell started per event. `focus-changed` comes often.

### A bar

A status bar can subscribe to `workspaces` alone to receive the full workspace
list, occupancy, monitor assignment and binding mode in one JSON parse per
change without spawning any extra `gary-wm list-*` commands:

```sh
gary-wm subscribe workspaces
# {"_event":"workspaces","_initial":"true","mode":"main","workspaces":[{"focused":true,"id":"1","monitor":"1","occupied":true,"visible":true},{"focused":false,"id":"2","monitor":"1","occupied":false,"visible":false}]}
```

Or combine individual hook events with [jq](https://jqlang.org):

```sh
#!/bin/sh
workspace='?' mode='main'
Gary WM subscribe workspace-changed mode-changed |
while IFS= read -r line; do
  case "$(printf '%s' "$line" | jq -r '._event')" in
    workspace-changed) workspace=$(printf '%s' "$line" | jq -r '.workspace') ;;
    mode-changed) mode=$(printf '%s' "$line" | jq -r '.mode') ;;
  esac
  printf '[%s] %s\n' "$workspace" "$mode"   # draw it here
done
```

The first lines set both values before anything changes.

### From AeroSpace

The command, its flags and the line shape are AeroSpace's `subscribe`: one
JSON object per line, the event in `_event`, the present state first unless
`--no-send-initial`. What differs:

- The event names are Gary WM's hooks: `workspace-changed` where AeroSpace says
  `focused-workspace-changed`, `focused-display-changed` for
  `focused-monitor-changed`. Gary WM has no `window-detected` or
  `binding-triggered`; it has `workspace-changing`, `display-changed`,
  `theme-changed`, `trigger` and `startup`.
- The field names are Gary WM's hook variables in kebab-case (`prev-workspace`,
  `display`), not AeroSpace's camelCase (`prevWorkspace`, `monitorId`).
- Every value is a string: `"display":"1"`, not `1`.
- Gary WM marks its first lines with `"_initial":"true"`.

A script written for AeroSpace's stream works once its event and field names are
mapped.

## Triggers

A trigger is a name an outside tool sends to Gary WM, with optional values:

```sh
Gary WM trigger <name> [KEY=VALUE...]
```

Gary WM runs the commands `[triggers]` binds to the name, as a hook runs its
commands, and sends the trigger to every subscriber of `trigger`.

```toml
[triggers]
night-shift = ['theme night', 'exec-and-forget ~/bin/dim-lights.sh']
present = 'mode presenting'
```

Each name maps to a command or a list of commands, like a hook. A name is ASCII
letters, digits, `-` and `_`. An empty list binds the name to nothing, the same
as leaving it out.

A key is an ASCII letter or `_`, then ASCII letters, digits and `_`; two keys
that differ only in case name the same variable and are an error. A value is everything after the first
`=`, quoted as the command line quotes. `exec-and-forget` gets `GARY_WM_TRIGGER`,
the name, and one `GARY_WM_TRIGGER_<KEY>` per pair, the key in upper case:

```sh
Gary WM trigger build STATUS=failed PROJECT=docs
# GARY_WM_TRIGGER=build GARY_WM_TRIGGER_STATUS=failed GARY_WM_TRIGGER_PROJECT=docs
```

Subscribers get the same as a line, following the rule above:

```json
{"_event":"trigger","trigger":"build","trigger-project":"docs","trigger-status":"failed"}
```

A name with no commands bound is not an error. Its line still goes out, and the
reply is `ok` with `no commands bound`, so tools can use Gary WM to talk to each
other without any config.

A trigger's commands may send `trigger` again, directly or through a hook they
set off. Gary WM follows such a chain 8 triggers deep, carrying the depth across
the pending work it starts (a request's answer, a timer, a workspace switch, a
focus claim, a Space shift macOS shows for a focused window); the next one is
refused and logged once, as a hook's failure is:

```text
hook trigger loop: trigger loop: more than 8 triggers deep; not run
```

At most 64 triggers run in one step, so one trigger that sends itself several
times cannot multiply. A trigger whose notice line would be longer than the
65,536-byte stream line limit is refused and logged.

None of this bounds a loop through `exec-and-forget Gary WM trigger`: each spawn is
a new process and a new command line, so the limit never sees it.

A bad name or pair is an error: `'<name>': a trigger name is ASCII letters,
digits, '-' and '_'`, or `'<word>' is not KEY=VALUE: a trigger key is an ASCII
letter or '_', then ASCII letters, digits and '_'`.

### A named action

Bind one name to several commands and send it from anywhere: a key, a script, a
calendar, another app's automation.

```toml
[triggers]
focus-time = ['theme focus', 'workspace 1', 'exec-and-forget ~/bin/do-not-disturb.sh on']

[themes.focus]
active-color = '#ff9500'
active-width = 6
```

```sh
Gary WM trigger focus-time
```

### Two tools through Gary WM

A timer announces its phases; a bar shows them. Neither knows the other, and
Gary WM needs no config for it:

```sh
# the timer
Gary WM trigger pomodoro PHASE=work MINUTES=25
```

```sh
# the bar
Gary WM subscribe --no-send-initial trigger |
while IFS= read -r line; do
  [ "$(printf '%s' "$line" | jq -r '.trigger')" = pomodoro ] || continue
  printf '%s %s min\n' "$(printf '%s' "$line" | jq -r '."trigger-phase"')" \
    "$(printf '%s' "$line" | jq -r '."trigger-minutes"')"
done
```
