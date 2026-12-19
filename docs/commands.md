# Commands

Key bindings, the `gary-wm` CLI, and the optional menu share one command vocabulary. Run `gary-wm help` to print the installed binary's summary.

## Window manager commands

| Command | Behavior |
|---|---|
| `workspace <n\|prev\|next>` | Show a virtual workspace and focus its display. `prev` and `next` step through the focused display's workspaces without wrapping. |
| `workspace-back-and-forth` | Switch to the last focused workspace across displays. |
| `move-window-to-workspace <n\|prev\|next> [--follow] [--window-id <id>]` | Move the focused window (or `<id>`) to another workspace. Pass `--follow` to switch to the destination and focus the window. |
| `move-window-to-display <next\|prev> [--follow] [--window-id <id>]` | Move the focused window (or `<id>`) to another display's active workspace. |
| `focus <left\|down\|up\|right> [--boundaries <b>] [--boundaries-action <a>]` | Focus the nearest window in a direction. `--boundaries` accepts `workspace` (default) or `all-monitors-outer-frame`. `--boundaries-action` accepts `stop` (default), `fail`, `wrap-around-the-workspace` (`--wrap-around`), or `wrap-around-all-monitors` (requires `all-monitors-outer-frame`). |
| `focus-monitor <left\|down\|up\|right\|next\|prev\|n>` | Focus a display. |
| `move <left\|down\|up\|right>` | Move the focused window in the workspace tree. |
| `join-with <left\|down\|up\|right>` | Combine the focused window and its neighbor into a new container. |
| `resize <smart\|width\|height> <+n\|-n>` | Resize the focused window by `n` points. |
| `layout <mode>... [--window-id <id>]` | Set the container layout or toggle tiling and floating. Accepts `tiles`, `accordion`, `horizontal`, `vertical`, `auto`, `h_tiles`, `v_tiles`, `h_accordion`, `v_accordion`, `floating`, and `tiling`. With multiple modes, cycles to the mode after the current one (for example, `layout floating tiling` or `layout tiles accordion`). |
| `fullscreen` | Toggle workspace fullscreen (fills the workspace inside outer gaps; not macOS native full screen). Narrowed and centered by [`fullscreen-width`](configuration.md#top-level). |
| `rotate [cw\|ccw]` | Rotate the focused workspace's tiling layout by 90 degrees clockwise (default, or `cw`) or counter-clockwise (`ccw`), preserving nested splits and ratios. |
| `flatten-workspace-tree` | Rebuild the workspace tree from the configured default layout, undoing manual container edits. |
| `balance-sizes` | Reset sibling proportions to equal shares. |
| `retile` | Re-read windows and reapply every layout. |
| `clear-minimum-sizes` | Clear learned minimum window sizes for all apps and reapply layouts. |
| `reload-config` | Reload `~/.config/gary/wm.toml`. |
| `enable <on\|off\|toggle>` | Enable or disable Gary WM. Disabling unparks hidden windows, restores original frames, hides borders, and turns off key bindings. Re-enable with `gary-wm enable on` or the menu. |
| `theme <name\|auto\|--json\|set <key> <value>\|unset <key\|--all>>` | Pin a theme, follow appearance (`auto`), inspect resolved state (`--json`), or manage runtime border overrides. See [Themes](themes.md). |
| `list-workspaces`, `list-windows`, `list-monitors`, `list-displays` | Query live state. `list-displays` is an alias for `list-monitors`. See [Queries](#queries). |
| `list-themes [--json]` | Print configured theme names one per line, or as a JSON array with `--json`. |
| `debug-state` | Print current tiling, display, animation, drag, and window state as JSON. Unavailable frames appear as `[]`. |
| `exec-and-forget <shell command>` | Run a command through `/bin/sh -c` without waiting. Stdout and stderr go to `~/Library/Logs/gary-wm.log`. |
| `subscribe [--all] [--no-send-initial] [<event>...]` | Stream JSON event lines over the socket. See [Events and triggers](events.md#subscribe). |
| `trigger <name> [KEY=VALUE...]` | Run commands bound in `[triggers]` and broadcast a `trigger` event to subscribers. See [Events and triggers](events.md#triggers). |

### Targeting a window with `--window-id`

`move-window-to-workspace`, `move-window-to-display`, and `layout` accept `--window-id <id>` before or after other arguments.

- Without `--window-id`, these commands act on the focused window (or the newly opened window inside a rule).
- Find IDs with `gary-wm list-windows --all`.
- Only managed tiled or floating windows on numbered workspaces can be targeted. Minimized, hidden, native full-screen, system, and border windows return an error.
- `layout --window-id <id>` updates the window's container without switching workspaces or changing focus.
- Moving without `--follow` keeps focus on your current workspace. Pass `--follow` to switch to the destination and focus the window:

```sh
gary-wm move-window-to-workspace 3 --window-id 12345 --follow
```

### Parking and native full-screen behavior

On workspace switch, Gary WM shows incoming windows before parking outgoing windows off-screen, without touching native macOS Spaces. If an application moves a parked window back on-screen on its own, Gary WM re-parks it up to three times and then moves it onto the visible workspace instead of fighting the app.

When a display enters a native macOS full-screen Space, Gary WM suspends tiling and workspace switching on that display until you exit full screen. While Mission Control or App Expose is open, automatic layout writes, animations, and restacking pause and resume once the overview closes.

## CLI-only commands

`gary-wm <command>` sends a command over `$TMPDIR/gary-wm.sock` and exits `1` on errors or when the app is not running. A no-op command (such as `move left` at the left edge) prints `nothing to do` and exits `0`.

| Command | Behavior |
|---|---|
| `app` | Run `gary-wm-daemon` in the foreground, logging to the terminal. |
| `doctor [--config <path>]` | Validate configuration, key names, permissions, display assignments, recovery journal, and gesture conflicts. |
| `recover` | Ask the running app to restore windows left tiled by a crashed session. |
| `debug events` | Print raw window events without running the full window manager. |
| `debug windows` | Print observed windows without running the full window manager. |
| `skill` | Print the live guide for coding agents matching the installed version. |
| `version`, `-v`, `--version` | Print version and build number. |

The daemon log is written to `~/Library/Logs/gary-wm.log`.

## Raw socket protocol

Scripts can connect directly to `$TMPDIR/gary-wm.sock`.

- Send one UTF-8 command up to 1 MiB.
- Half-close the write half (`shutdown(SHUT_WR)`) to submit the request; a newline alone does not end a request.
- Read the reply until EOF. The first line is `ok` or `error`, followed by any output.
- Incomplete requests time out after two seconds without executing.
- The `gary-wm` CLI rejects replies larger than 1 MiB. Narrow large queries with filters or `--format`, or read directly from the socket.

```sh
printf 'workspace 2\n' | nc -U "$TMPDIR/gary-wm.sock"
```

## Queries

Query commands follow AeroSpace's flag names and `--format` template syntax so existing bar scripts port cleanly.

| Query | Flags | Default format |
|---|---|---|
| `list-workspaces` | `--all`, `--focused`, `--monitor <focused\|all\|n>...`, `--visible [no]`, `--empty [no]`, `--format` | `%{workspace}` |
| `list-windows` | `--all`, `--focused`, `--monitor <focused\|all\|n>...`, `--workspace <focused\|visible\|n>...`, `--app-bundle-id <id>` (alias `--app-id`), `--format` | `%{window-id}%{right-padding} \| %{app-name}%{right-padding} \| %{window-title}` |
| `list-monitors` | `--focused [no]`, `--format` | `%{monitor-id}%{right-padding} \| %{monitor-name}` |

Without a display flag, `list-workspaces` and `list-windows` query the focused display. `list-monitors` lists every connected display. `list-windows` omits windows hidden by their application.

### Format variables

- **Layout helpers:** `%{right-padding}`, `%{newline}`, `%{tab}`.
- **Workspace variables:** `workspace`, `workspace-is-focused`, `workspace-is-visible`, `workspace-layout` (`dwindle`, or empty on a native full-screen Space), `monitor-id`, `monitor-name`, `monitor-is-main`.
- **Window variables:** `window-id`, `window-title` (read via Accessibility; empty if the app does not respond), `window-layout`, `window-parent-container-layout`, `window-is-floating`, `window-is-fullscreen`, `app-name`, `app-bundle-id`, `app-pid`, plus all workspace variables.

## Hook environment variables

Commands launched via `exec-and-forget` have `gary-wm` and Homebrew on `PATH`.

| Hook | Variables |
|---|---|
| `workspace-changing`, `workspace-changed` | `GARY_WM_WORKSPACE` (empty on native full-screen Space), `GARY_WM_PREV_WORKSPACE`, `GARY_WM_DISPLAY` (1-based) |
| `focused-display-changed` | `GARY_WM_DISPLAY`, `GARY_WM_PREV_DISPLAY` |
| `display-changed` | `GARY_WM_DISPLAYS`, `GARY_WM_PREV_DISPLAYS` |
| `theme-changed` | See [`theme-changed`](events.md#the-theme-changed-hook) |
| `[triggers]` | `GARY_WM_TRIGGER`, `GARY_WM_TRIGGER_<KEY>` |

## Recovery

Gary WM journals each window's original frame before tiling or parking it. Running `enable off`, quitting, killing the daemon, or logging out unparks hidden windows and restores original frames. Any window that cannot be restored immediately (for example, because its display is disconnected or its app is unresponsive) stays in the journal for the next disable, quit, or `gary-wm recover` unless you move it first. After a crash, Gary WM starts disabled so you can run `gary-wm recover` and then `gary-wm enable on`.

## Coding agents

Run `gary-wm skill` to print the agent guide for the installed version. Copy [`skills/gary-wm`](../skills/gary-wm) into your agent's skills directory so the agent invokes `gary-wm skill` automatically.
