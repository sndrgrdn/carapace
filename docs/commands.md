# Commands

Key bindings, `gary-wm <command>` and the menu share one vocabulary. `gary-wm help`
prints it.

| Command | |
|---|---|
| `workspace <n\|prev\|next>` | Show a workspace and focus its display. `prev`/`next` step through the focused display's and don't wrap. |
| `workspace-back-and-forth` | Switch to the previous workspace. |
| `move-window-to-workspace <n\|prev\|next> [--follow] [--window-id <id>]` | Move the focused window or the window with the given ID. With `--follow`, switch to the destination. |
| `move-window-to-display <next\|prev> [--follow] [--window-id <id>]` | Move the focused or selected window to another display's workspace. |
| `focus <left\|down\|up\|right> [--boundaries <b>] [--boundaries-action <a>]` | Focus the nearest window. `--boundaries` is `workspace` (default) or `all-monitors-outer-frame`, which continues onto the next display. `--boundaries-action` is `stop` (default), `fail`, `wrap-around-the-workspace` (`--wrap-around`) or `wrap-around-all-monitors`, which needs `all-monitors-outer-frame`. |
| `focus-monitor <left\|down\|up\|right\|next\|prev\|n>` | Focus a display. |
| `move <left\|down\|up\|right>` | Move the focused window in the tree. |
| `join-with <left\|down\|up\|right>` | Put the focused window and its neighbour in a new container. |
| `resize <smart\|width\|height> <+n\|-n>` | Resize by n points. |
| `layout <tiles\|accordion\|horizontal\|vertical\|auto\|h_tiles\|v_tiles\|h_accordion\|v_accordion\|floating\|tiling>... [--window-id <id>]` | Set the layout of the focused or selected window's container, or float/tile the window. Given several, applies the one after the current one, so `layout floating tiling` and `layout tiles accordion` toggle. Tiles the window first if it floats, so it does nothing on an empty workspace without an ID. |
| `fullscreen` | Toggle filling the workspace (not macOS full screen). [`fullscreen-width`](configuration.md#top-level) narrows and centres it. |
| `flatten-workspace-tree` | Put every window back into the workspace's layout, in order, undoing tree edits. |
| `balance-sizes` | Give every window an equal share. |
| `retile` | Re-read windows and re-apply every layout. |
| `clear-minimum-sizes` | Forget the minimum window sizes learned for every app and re-apply every layout. |
| `mode <name>` | Switch binding mode. |
| `reload-config` | Reload the config. |
| `enable <on\|off\|toggle>` | Turn Gary WM on or off. Off unparks hidden windows, restores original frames, takes their borders away and turns key bindings off too, so turn it back on from the menu or with `gary-wm enable on`. While off, Gary WM leaves new windows, `[[rules]]` and workspaces alone; turning it on tiles what opened meanwhile, where it is. |
| `theme <name\|auto\|--json\|set <key> <value>\|unset <key\|--all>>` | Pin a theme from `[themes]`, or with `auto` follow the macOS appearance again. `theme set <key> <value>` overrides `active-color`, `inactive-color`, `width` or `active-width` until Gary WM quits, with a value written as in the config (`theme set active-color '#ff5555'`); `theme unset` drops one override, `--all` every one. No theme can be named `auto`, `set` or `unset`. `theme --json` prints the theme in effect, the appearance, the overrides and where each value comes from. |
| `list-workspaces`, `list-windows`, `list-monitors`, `list-displays`, `list-modes` | See [Scripting](#scripting). `list-displays` = `list-monitors`. |
| `list-themes [--json]` | The theme names in the config, one per line, or with `--json` as a JSON array. |
| `debug-state` | Tiling state as JSON, for bug reports. |
| `exec-and-forget <shell command>` | Run with `/bin/sh -c` without waiting. Output goes to the log. |
| `subscribe [--all] [--no-send-initial] [<event>...]` | Over the socket only (`gary-wm subscribe`): keep the connection open and write one JSON line per event, first a line with the present state for each subscribed event that has one, unless `--no-send-initial`. Events are the hook names, `theme-changed`, `trigger` and `workspaces`; none, or `--all`, means all of them. |
| `trigger <name> [KEY=VALUE...]` | Run the commands `[triggers]` binds to the name, with `GARY_WM_TRIGGER` and a `GARY_WM_TRIGGER_<KEY>` per pair for `exec-and-forget`, and tell subscribers. A name with nothing bound still tells them. |

Workspaces are virtual and numbered across displays; see
[`[workspace-to-display]`](configuration.md#workspace-to-display). A native full-screen
app's Space has no number and suspends switching on that display while active, and a display
without assigned workspaces has no active workspace number.

### Native full-screen and off-screen parking

Switching workspaces shows the destination workspace's windows first, then parks the outgoing
workspace's windows off-screen without changing native macOS Spaces. If an app repeatedly moves a
parked window back on-screen on its own, Gary WM re-parks it and after three attempts moves the
window onto the currently visible workspace instead of fighting the app.

### Targeting a window

`move-window-to-workspace`, `move-window-to-display` and `layout` accept
`--window-id <id>` before or after their other arguments.
Without it, they act on the focused window (or the new window in a rule).
Find IDs with `gary-wm list-windows --all`. Only managed windows on numbered
workspaces can be targeted: tiled and floating windows, not minimized, hidden,
native full-screen, system or border windows. A stale or ineligible ID is an error.
`layout` changes the selected window's container without switching workspaces or
focusing it.

With an explicit ID, `move-window-to-workspace prev` and `next` step from the
window's workspace, on its display, without wrapping. Without an ID, they step
from the focused display's current workspace, as `workspace` does.
Display moves always step from the window's display.

Moving without `--follow` keeps focus where you are. Bringing a window to the
current workspace does not focus it. Use `--follow` to show its destination and
focus it, including when it is already there:

```sh
Gary WM move-window-to-workspace 3 --window-id 12345 --follow
```

## Command line

The app binary is the CLI. `gary-wm <command>` sends a command to the running app
and exits 1 on errors or when it isn't running. A command with nothing to do
succeeds: `move left` on a window already at the left edge prints
`move left: nothing to do` and exits 0, as `workspace 1` does on workspace 1.
CLI-only commands:

| Command | |
|---|---|
| `app` | Run the app in the foreground, logging to the terminal. |
| `doctor [--config <path>]` | Check the config and macOS settings, and that no other tiling window manager is running. |
| `recover` | Ask the running app to restore windows a crashed session left tiled. |
| `debug events\|windows` | Print window events or windows, without the app. |
| `skill` | Print the guide for coding agents. See [Agents](#agents). |
| `version`, `-v`, `--version` | Print the version and build number. |

The log is `~/Library/Logs/gary-wm.log`; attach it to bug reports.

`debug-state` reports frames as `[x, y, width, height]`. An unavailable frame,
including a transient frame during a close or minimize, is `[]`.

Scripts can skip the CLI and talk to the socket: one command per connection,
answered with `ok` or `error` and the reply.

```sh
printf 'workspace 2\n' | nc -U "$TMPDIR/gary-wm.sock"
```

Requests are UTF-8, up to 1 MiB, and may contain newlines. After writing the
request, close the connection's writing half (`shutdown(SHUT_WR)`) and read the
reply until EOF. The CLI and macOS `nc` do this automatically. A newline alone
does not finish a request. The app rejects an incomplete request after two seconds
without incoming data, or an oversized or invalid UTF-8 request, without running it.

**Upgrading raw clients from 0.23:** sending a newline and waiting is no longer
enough; half-close the writing side to submit the command. The normal CLI and
macOS `nc` already do this.

The CLI also rejects replies over 1 MiB (including the status header), invalid
UTF-8 replies and transport failures rather than printing partial output. The
command may already have run when receiving its reply fails. Narrow large list
queries with filters or `--format`, or use a raw socket client for larger replies.

## Agents

`gary-wm skill` prints a guide for coding agents, including the commands of the
installed version. To give an agent a skill that reads it, copy
[`skills/gary-wm`](../skills/gary-wm) into
its skills folder, such as `~/.claude/skills/gary-wm` for Claude Code. The skill
only points the agent to `gary-wm skill`, so it stays current as Gary WM updates.

## Recovery

Gary WM journals each window's original on-screen frame before tiling or parking it. `enable
off`, quitting, `kill` and logging out unpark hidden windows and put them all back. A window that can't
be put back (display gone, app not answering) stays journaled and is tried again
by the next disable, quit or `gary-wm recover`, unless you move it first. After a
crash, the menu offers to restore them (or `gary-wm recover`); Gary WM stays off
until `gary-wm enable on`.

While Mission Control or App Exposé is detected, automatic layout writes,
animations and restacking pause. Visible workspaces apply their pending layout
when the overview closes; hidden workspaces wait until shown. Disabling or
quitting still restores the original windows during overview.

## Scripting

The queries follow [AeroSpace](https://nikitabobko.github.io/AeroSpace/commands)'s
names, flags and output, so most AeroSpace bar scripts work by swapping the
command name.

| Query | Flags | Default format |
|---|---|---|
| `list-workspaces` | `--all`, `--focused`, `--monitor <focused\|all\|n>...`, `--visible [no]`, `--empty [no]`, `--format` | `%{workspace}` |
| `list-windows` | `--all`, `--focused`, `--monitor <focused\|all\|n>...`, `--workspace <focused\|visible\|n>...`, `--app-bundle-id <id>` (or `--app-id`), `--format` | `%{window-id}%{right-padding} \| %{app-name}%{right-padding} \| %{window-title}` |
| `list-monitors` | `--focused [no]`, `--format` | `%{monitor-id}%{right-padding} \| %{monitor-name}` |
| `list-modes` | `--current` | Mode names, `main` first |

Without a display flag, `list-workspaces` and `list-windows` cover the focused
display; `list-monitors` lists every display. `list-windows` leaves out windows
an app has hidden rather than closed, such as a settings window closed with
Cmd-W that the app keeps around. Format variables:

- `%{right-padding}`, `%{newline}`, `%{tab}`
- Workspaces: `workspace`, `workspace-is-focused`, `workspace-is-visible`,
  `workspace-layout` (always `dwindle`, the one layout; empty on a full-screen Space), `monitor-id`, `monitor-name`, `monitor-is-main`
- Windows: `window-id`, `window-title`, `window-layout`,
  `window-parent-container-layout`, `window-is-floating`,
  `window-is-fullscreen`, `app-name`, `app-bundle-id`, `app-pid`, and the
  workspace variables

`%{window-identifier}` is gone in this version: Gary WM no longer reads a window's
Accessibility identifier.

`%{window-title}` is read through Accessibility. A window
whose app doesn't answer lists with an empty title.

`%{monitor-is-main}` tells a bar which workspaces are on the side display.

### SketchyBar

Drive a bar from the config's [hooks](configuration.md#hooks):

```toml
[hooks]
startup = ['exec-and-forget brew services restart sketchybar']
workspace-changing = ['exec-and-forget sketchybar --trigger workspace_changing GARY_WM_DISPLAY=$GARY_WM_DISPLAY GARY_WM_WORKSPACE=$GARY_WM_WORKSPACE']
workspace-changed = ['exec-and-forget sketchybar --trigger workspace_change WORKSPACE=$GARY_WM_WORKSPACE']
focus-changed = ['exec-and-forget sketchybar --trigger focus_changed']
mode-changed = ['exec-and-forget sketchybar --trigger mode_changed MODE=$GARY_WM_MODE']
```

The workspace hooks set `GARY_WM_WORKSPACE` (empty on a native full-screen Space),
`GARY_WM_PREV_WORKSPACE` and `GARY_WM_DISPLAY` (1-based). `workspace-changing`
fires immediately before `workspace-changed` on Gary WM workspace switches. `mode-changed` sets
`GARY_WM_MODE` and `GARY_WM_PREV_MODE`; `gary-wm list-modes --current` prints the
mode at any time. `exec-and-forget` has `gary-wm` and Homebrew on `PATH`.

See [hooks](configuration.md#hooks) for switch settlement.

### Docking

`display-changed` runs once the workspaces have moved after
a display connects or disconnects. It sets `GARY_WM_DISPLAYS` and
`GARY_WM_PREV_DISPLAYS`, the number of displays now and before;
`gary-wm list-monitors` names them.

```toml
[hooks]
display-changed = ['exec-and-forget [ "$GARY_WM_DISPLAYS" = 1 ] && ~/bin/laptop-mode.sh || ~/bin/desk-mode.sh']
```

### Events and triggers

A bar that keeps state can read every hook as one stream instead:
`gary-wm subscribe` prints a JSON line per event, starting with the present state.
Its shape follows AeroSpace's `subscribe`, but the event names and fields are
Gary WM's own; [From AeroSpace](events.md#from-aerospace) lists what maps.
`gary-wm trigger <name> [KEY=VALUE...]` runs the commands `[triggers]` binds to
the name and passes it to subscribers. See [Events and triggers](events.md).

`theme`, `theme set` and `list-themes` change and show the borders' look at
runtime; `theme --json` prints what is in effect and where each value comes
from. See [Themes](themes.md).
