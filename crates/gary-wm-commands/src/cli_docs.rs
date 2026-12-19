use std::path::Path;
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Doc {
    pub syntax: &'static str,
    pub description: &'static str,
}
impl Doc {
    pub fn name(&self) -> &'static str {
        self.syntax.split(' ').next().unwrap_or(self.syntax)
    }
}
pub type CliOnlyCommand = Doc;
#[rustfmt::skip]
macro_rules! v {
    (m) => { "%{monitor-id}, %{monitor-name}, %{monitor-is-main}, %{right-padding}, %{newline}, %{tab}" };
    (ws) => { concat!("%{workspace}, %{workspace-is-focused}, %{workspace-is-visible}, %{workspace-layout}, ", v!(m)) };
    (w) => { concat!("%{window-id}, %{window-title}, %{window-layout}, %{window-parent-container-layout}, %{window-is-floating}, %{window-is-fullscreen}, %{app-name}, %{app-bundle-id}, %{app-pid}, ", v!(ws)) };
}
#[rustfmt::skip]
pub const REFERENCE: &[Doc] = &[
    Doc { syntax: "workspace <number|prev|next>", description: "Show a virtual workspace, numbered from 1 across displays, and focus its display. prev and next step through the focused display's workspaces." },
    Doc { syntax: "workspace-back-and-forth", description: "Switch to the workspace that was focused before the current one." },
    Doc { syntax: "move-window-to-workspace <number|prev|next> [--follow] [--window-id <id>]", description: "Move the focused window, or a managed window from list-windows --all with --window-id. With an explicit ID, prev/next step from that window's workspace; otherwise from the focused display's. Without --follow, keep focus here, even when bringing a window here. With --follow, show and focus the destination window, even if already there." },
    Doc { syntax: "move-window-to-display <next|prev> [--follow] [--window-id <id>]", description: "Move the focused window, or the managed window selected by --window-id, to the next or previous display's current workspace. Without --follow, keep focus here. With --follow, focus it there." },
    Doc { syntax: "focus <left|down|up|right> [--boundaries workspace|all-monitors-outer-frame] [--boundaries-action stop|fail|wrap-around-the-workspace|wrap-around-all-monitors]", description: "Focus the neighbouring window in a direction in the layout tree. At the workspace edge, --boundaries all-monitors-outer-frame goes on to the display in that direction and focuses the window at its near edge. At the last edge, --boundaries-action stops (the default), fails, wraps to the far side of the workspace, or, with all-monitors-outer-frame, to the display at the far side. --wrap-around is short for --boundaries-action wrap-around-the-workspace. Never switches workspace." },
    Doc { syntax: "focus-monitor <left|down|up|right|next|prev|N>", description: "Focus the display in a direction, the next or previous one, or display N as list-monitors numbers it: its most recently focused window, or the display itself when its workspace is empty, so workspace commands act on it." },
    Doc { syntax: "move <left|down|up|right>", description: "Move the focused window in a direction within the layout tree." },
    Doc { syntax: "join-with <left|down|up|right>", description: "Put the focused window and its neighbour in a new container." },
    Doc { syntax: "resize <smart|width|height> <+N|-N>", description: "Grow or shrink the focused window by N points: smart along its container, width or height along that axis." },
    Doc { syntax: "layout <tiles|accordion|horizontal|vertical|auto|h_tiles|v_tiles|h_accordion|v_accordion|floating|tiling>... [--window-id <id>]", description: "Set the layout of the focused window's container, or float or tile the window. --window-id selects a managed window from list-windows --all instead, without focusing it. tiles and accordion set the mode, horizontal, vertical and auto (follow the container's longer side) the orientation, h_accordion and the like both. With several, apply the one after the last that describes the window now, so 'layout floating tiling' and 'layout tiles accordion' toggle. An auto container counts as the orientation it follows now." },
    Doc { syntax: "fullscreen", description: "Toggle the focused window filling the workspace. The tree is kept." },
    Doc { syntax: "flatten-workspace-tree", description: "Put every window on the workspace back into its layout, in order, undoing tree edits." },
    Doc { syntax: "balance-sizes", description: "Give every window on the focused workspace an equal share of its container." },
    Doc { syntax: "retile", description: "Re-read every window and re-apply the layout of every workspace on screen." },
    Doc { syntax: "clear-minimum-sizes", description: "Forget the minimum window sizes gary-wm has learned for every app, and re-apply every layout." },
    Doc { syntax: "mode <name>", description: "Switch to a binding mode from the config, such as 'main' or 'service'." },
    Doc { syntax: "reload-config", description: "Reload ~/.config/gary/wm.toml. On an error the previous config stays." },
    Doc { syntax: "enable <on|off|toggle>", description: "Turn gary-wm on or off. Off stops tiling, unparks hidden windows, and restores every window to its original frame." },
    Doc { syntax: "theme <name|auto|--json|set <key> <value>|unset <key|--all>>", description: "Pin a theme from [themes], or follow the appearance again with auto. set overrides one key (active-color, inactive-color, width, active-width) until the app quits, with a value as the config writes it; unset drops an override, --all every one. --json prints the theme in effect, the appearance, the overrides and where each value comes from." },
    Doc { syntax: "list-workspaces [--all|--focused|--monitor <focused|all|n>...] [--visible [no]] [--empty [no]] [--format <format>]", description: concat!("Print workspace numbers, one per line, of the focused display by default. --all covers every display. --focused prints the focused workspace. Format variables: ", v!(ws), ".") },
    Doc { syntax: "list-windows [--all|--focused|--monitor <focused|all|n>...] [--workspace <focused|visible|n>...] [--app-bundle-id <id>] [--format <format>]", description: concat!("Print windows as 'id | app | title', of the focused display by default. --focused prints the focused window. Format variables: ", v!(w), ".") },
    Doc { syntax: "list-monitors [--focused [no]] [--format <format>]", description: concat!("Print displays as 'number | name'. Format variables: ", v!(m), ".") },
    Doc { syntax: "list-displays [--focused [no]] [--format <format>]", description: "The same as list-monitors." },
    Doc { syntax: "list-modes [--current]", description: "Print the binding modes in the config, one per line, main first. --current prints the mode gary-wm is in." },
    Doc { syntax: "list-themes [--json]", description: "Print the theme names in the config, one per line, or with --json as a JSON array." },
    Doc { syntax: "debug-state", description: "Print the tiling state as JSON: displays, each workspace's tree and expected frames, placements and windows. For tests and bug reports." },
    Doc { syntax: "exec-and-forget <shell command>", description: "Run the rest of the line with /bin/sh -c without waiting. Its output goes to gary-wm's log." },
    Doc { syntax: "subscribe [--all] [--no-send-initial] [<event>...]", description: "Over the socket only: keep the connection and write one JSON line per event, first one line per subscribed event with the present state unless --no-send-initial. Events: startup, workspace-changing, workspace-changed, focus-changed, focused-display-changed, mode-changed, display-changed, theme-changed, trigger, workspaces. No events, or --all, means all of them." },
    Doc { syntax: "trigger <name> [KEY=VALUE...]", description: "Run the commands [triggers] binds to name, with GARY_WM_TRIGGER and one GARY_WM_TRIGGER_<KEY> per pair for exec-and-forget, and tell subscribers. A name with no commands bound still tells them." },
];
#[rustfmt::skip]
pub const CLI_ONLY_COMMANDS: [CliOnlyCommand; 6] = [
    Doc { syntax: "app", description: "Run the app in the foreground, logging to the terminal." },
    Doc { syntax: "recover", description: "Ask the running app to restore windows a crashed session left tiled." },
    Doc { syntax: "debug events|windows", description: "Print the live window event stream, or the current windows, for bug reports." },
    Doc { syntax: "doctor [--config <path>]", description: "Check the config and the macOS settings gary-wm depends on. Exit 1 on errors." },
    Doc { syntax: "skill", description: "Print the guide for coding agents that the gary-wm skill points to." },
    Doc { syntax: "version, -v, --version", description: "Print the version and build number." },
];
pub const USAGE: &str = "usage: gary-wm <command> (see gary-wm help) | app\n";
fn both(f: fn(&Doc) -> String, sep: &str) -> (String, String) {
    let g = |ds: &[Doc]| ds.iter().map(f).collect::<Vec<_>>().join(sep);
    (g(REFERENCE), g(&CLI_ONLY_COMMANDS))
}
#[must_use]
pub fn help_text(socket: &Path) -> String {
    let (r, c) = both(|d| format!("  {}\n      {}\n", d.syntax, d.description), "");
    let s = socket.display();
    format!(
        "usage: gary-wm <command>, sent to the running app over {s}\n\n{r}\ncommand line only:\n{c}"
    )
}
#[must_use]
pub fn skill_guide() -> String {
    let (r, c) = both(|d| list_item(d.syntax, d.description), "\n");
    let h = include_str!("skill_guide.md");
    format!("{h}{r}\n\n### Command line only\n\n{c}")
}
#[must_use]
pub fn list_item(syntax: &str, description: &str) -> String {
    format!("- `{syntax}`: {description}")
}
