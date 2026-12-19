# Concepts

Gary WM is built around seven concepts. Everything in [Commands](commands.md) and [Configuration](configuration.md) acts on them.

## Why virtual workspaces

Native macOS Spaces impose slow swoosh transitions and no longer allow reliable programmatic switching on macOS 27.3+ while System Integrity Protection is enabled. Gary WM keeps one native Desktop Space per display and manages numbered virtual workspaces inside the window manager. Switching workspaces shows the incoming workspace's windows first and parks outgoing windows off-screen, giving instant switching without disabling System Integrity Protection.

## Workspace

A workspace is a numbered virtual desktop managed by Gary WM. Setting `workspaces = 5` creates workspaces 1 through 5 across your displays. Running `workspace 3` switches to workspace 3 immediately. Each workspace owns an independent [layout](layouts.md). When a display enters a native macOS full-screen Space, Gary WM suspends tiling and switching on that display until you exit full screen.

![Two displays, five workspaces, two showing](assets/figures/workspaces.svg)

*Two displays, five workspaces, two active.*

Every workspace lives on one display: the main display by default, unless [`[workspace-to-display]`](configuration.md#workspace-to-display) assigns it elsewhere. When a secondary display disconnects, its workspaces move to the main display with their windows and layouts intact. When that display reconnects, those workspaces return to it automatically.

## Window

Every managed window is tiled, floating, or fullscreen.

![Tiled windows](assets/figures/tiled.svg)
![Floating window](assets/figures/floating.svg)
![Fullscreen window](assets/figures/fullscreen.svg)

*`layout floating tiling` toggles tiled and floating; `fullscreen` toggles workspace fullscreen.*

- **Tiled windows** share the workspace inside its container tree.
- **Floating windows** stay where you place them, above tiled windows. Dialogs, sheets, panels, and fixed-size windows float automatically.
- **Fullscreen windows** fill the workspace above tiled windows, constrained by `fullscreen-width` inside the outer gaps. Workspace fullscreen is separate from macOS native full screen.

Use [`[[rules]]`](configuration.md#rules) to override automatic classification for specific apps.

## Tree

A tiled workspace is a tree of containers whose leaves are windows. Each container arranges its children along one axis (`horizontal` or `vertical`) as either `tiles` or an `accordion`.

![Container tree](assets/figures/tree.svg)

```text
workspace (tiles, horizontal)
├── Ghostty
└── tiles (vertical)
    ├── Safari
    └── accordion (horizontal)
        ├── Mail
        └── Notes
```

*Three containers, four windows.*

Use `focus`, `move`, and `join-with` to navigate and restructure the tree. Use `layout` to change a container's mode or axis. Use `flatten-workspace-tree` to rebuild the tree from your default layout.

## Display

Displays are matched by pattern: `main`, `secondary`, or a substring of the display name printed by `gary-wm list-displays`. Patterns determine workspace ownership and per-display outer gaps.

```toml
[workspace-to-display]
5 = 'secondary'

[display.main]
gaps.outer.top = 44
```

## Focus

One window holds focus, highlighted by the active border. Commands such as `focus left` move focus to the nearest window in that direction; adding `--boundaries all-monitors-outer-frame` crosses display edges.

When the focused window closes or minimizes and macOS leaves no key window, Gary WM focuses the next tile on that workspace. On a window close, Gary WM also repairs a macOS redirect that sent focus to another window of the same app on a different display. Any subsequent key press, click, focus command, or workspace switch cancels pending repair. Dragging windows, merging native tabs, and hiding an app do not pull focus back.

Known macOS 27 limits:

- A minimize that macOS redirects to another display is left alone because a late minimize notification cannot distinguish that redirect from a user click.
- When a window closes through a separate discard sheet or alert, macOS may assign key focus to the alert rather than the document. Gary WM leaves focus where macOS placed it when departure ownership cannot be confirmed.

## Rule

When a new window opens, every matching [`[[rules]]`](configuration.md#rules) entry runs in order. `layout floating` and `layout tiling` decide placement before the window is tiled. Every other rule command runs once the window is placed.

```toml
[[rules]]
app-id = 'com.apple.Music'
run = ['layout floating', 'move-window-to-workspace 5']
```

## Mode

Key bindings are grouped into modes, with one mode active at a time. Gary WM starts in `main`. Running `mode service` switches active bindings to `[mode.service]` until a binding switches back to `main`.

```toml
[mode.main]
alt-shift-semicolon = 'mode service'

[mode.service]
esc = ['reload-config', 'mode main']
r = ['flatten-workspace-tree', 'mode main']
```
