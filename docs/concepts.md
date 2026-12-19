# Concepts

Seven nouns. The rest of the manual is verbs.

## Workspace

A numbered virtual workspace managed directly by Gary WM without creating or switching native macOS
Spaces. `workspaces = 5` gives you 1 to 5 across every display, and `workspace 3` switches
immediately by showing workspace 3's windows first and parking hidden workspace windows off-screen.
Each workspace has its own [layout](layouts.md). When a display shows a native macOS full-screen
Space, Gary WM suspends tiling and switching on that display until you leave full screen.

![Two displays, five workspaces, two showing.](assets/figures/workspaces.svg)

*Two displays, five workspaces, two showing.*

A workspace lives on one display: the main one, unless
[`[workspace-to-display]`](configuration.md#workspace-to-display) says
otherwise. When its display leaves, it moves to the main one, windows and all,
and moves back when the display returns.

## Window

Tiled, floating or fullscreen.

![Tiled window](assets/figures/tiled.svg)
![Floating window](assets/figures/floating.svg)
![Fullscreen window](assets/figures/fullscreen.svg)

*`layout floating tiling` toggles the first two, `fullscreen` the third.*

Tiled windows share the workspace. A floating window sits where you put it,
over the tiles. Fullscreen fills the workspace, above the tiles, or the share
of its width `fullscreen-width` gives it; it is not macOS full screen. Dialogs, sheets and panels float on their own. A
[rule](#rule) decides for anything else.

## Tree

A tiled workspace is a tree. Containers lay their children along one axis, as
tiles or as an accordion. The leaves are windows.

![Container tree](assets/figures/tree.svg)

```text
workspace · tiles ↔
├── Ghostty
└── tiles ↕
    ├── Safari
    └── accordion ↔
        ├── Mail
        └── Notes
```

*Three containers, four windows.*

`focus`, `move` and `join-with` walk and edit it. `layout` sets a container's
mode and axis. `flatten-workspace-tree` starts over from the config.

## Display

A display is matched by pattern: `main`, `secondary`, or part of its name as
`gary-wm list-displays` prints it. Patterns choose where a workspace lives and a
display's gaps.

```toml
[workspace-to-display]
5 = 'secondary'

[display.main]
gaps.outer.top = 44
```

## Focus

One window has focus, and its border says so. `focus left` and friends move it
to the nearest window that way; with `--boundaries all-monitors-outer-frame`,
across the display edge too. When the focused window closes or is minimized
and macOS leaves no key window, focus goes to its workspace's next tile. A close
also repairs a redirect of the same app's key window to another display. The next
tile is the same one shown by an accordion or focused after moving a window away.
This also applies when quitting the
focused app removes its window and leaves no key window. A later key, click,
focus command or workspace switch takes precedence; dragging and merging tabs does not
pull focus back. Another app's key window, or a key window on the original display,
is left alone. Empty workspaces and native full-screen Spaces have no tile to focus.

The input snapshot is taken when the departure is observed. A minimize that macOS
redirects to the app's window on another display is left alone: a late minimize
notification cannot distinguish that redirect from the user's click on that window.
Minimize repair only replaces no key window or the still-reported leaving window.
With a delayed notification, an earlier Escape or desktop click may not cancel that
repair. Pointer movement and scrolling alone do not cancel it. Hiding an app does not
trigger close/minimize repair.

Known limits on macOS 27: when departure ownership cannot be established, a same-app
cross-display close redirect and a close through a discard sheet or alert are left
alone. The separate alert can own the key window rather than its document. Focus
stays where macOS put it; Gary WM does not infer ownership from an unconfirmed focus
loss.

## Rule

When a window opens, every [`[[rules]]`](configuration.md#rules) entry that
matches it runs, in order. `layout floating` and `layout tiling` decide before
the window is placed. Any other command runs on it afterwards.

```toml
[[rules]]
app-id = 'com.apple.Music'
run = ['layout floating', 'move-window-to-workspace 5']
```

## Mode

Key bindings live in modes, one active at a time. Gary WM starts in `main`.
`mode service` switches to the bindings in `[mode.service]` until a binding
there switches back.

```toml
[mode.main]
alt-shift-semicolon = 'mode service'

[mode.service]
esc = ['reload-config', 'mode main']
r = ['flatten-workspace-tree', 'mode main']
```

The menu bar menu lists each command with its key in the current mode.
