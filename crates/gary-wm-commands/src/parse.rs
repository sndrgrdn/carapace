use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Display, Formatter};
use std::str::FromStr;

use gary_wm_config::Config;
use gary_wm_types::WindowId;
use gary_wm_types::swift::text;

use crate::cli_docs::{Doc, REFERENCE};
use crate::command::{self, *};
use crate::expected;
use crate::text::{pop_word, quote, words};
error_type!(CommandError, FormatError);
kw! {
    Special { RightPadding = "right-padding", Newline = "newline", Tab = "tab" }
    FindingLevel { Error = "error", Warning = "warning" }
}
pub trait Variable: Copy + Ord + fmt::Debug + 'static {
    const ALL: &'static [Self];
    fn name(self) -> &'static str;
}
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Part<V> {
    Text(String),
    Variable(V),
    Special(Special),
}
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Format<V> {
    parts: Vec<Part<V>>,
}
impl<V: Variable> Format<V> {
    pub fn parse(src: &str) -> Result<Self, FormatError> {
        let (mut parts, mut plain, mut rest) = (Vec::new(), String::new(), src);
        while !rest.is_empty() {
            let Some(after_open) = rest.strip_prefix("%{") else {
                let mut chars = rest.chars();
                let Some(c) = chars.next() else { break };
                plain.push(c);
                rest = chars.as_str();
                continue;
            };
            let Some((name, tail)) = after_open.split_once('}') else {
                let m = format!("unclosed '%{{' in format '{src}'");
                return Err(FormatError::new(src, m));
            };
            let part = if let Some(&v) = V::ALL.iter().find(|v| v.name() == name) {
                Part::Variable(v)
            } else if let Some(s) = Special::from_word(name) {
                Part::Special(s)
            } else {
                let it = V::ALL.iter();
                let mut all: Vec<_> = it.map(|v| format!("%{{{}}}", v.name())).collect();
                all.extend(["%{newline}", "%{right-padding}", "%{tab}"].map(str::to_owned));
                let m = expected("format variable", &format!("%{{{name}}}"), all);
                return Err(FormatError::new(src, m));
            };
            if !plain.is_empty() {
                parts.push(Part::Text(std::mem::take(&mut plain)));
            }
            parts.push(part);
            rest = tail;
        }
        if !plain.is_empty() {
            parts.push(Part::Text(plain));
        }
        Ok(Self { parts })
    }
    pub(crate) fn columns(vars: &[V]) -> Self {
        let mut parts = Vec::new();
        for (i, &v) in vars.iter().enumerate() {
            if i > 0 {
                parts.push(Part::Special(Special::RightPadding));
                parts.push(Part::Text(" | ".into()));
            }
            parts.push(Part::Variable(v));
        }
        Self { parts }
    }
    pub fn uses(&self, variable: V) -> bool {
        self.parts.contains(&Part::Variable(variable))
    }
    pub fn render(&self, rows: &[BTreeMap<V, String>]) -> String {
        let (mut table, mut widths) = (Vec::with_capacity(rows.len()), Vec::new());
        for row in rows {
            let (mut cells, mut cur) = (Vec::new(), String::new());
            for part in &self.parts {
                match part {
                    Part::Special(Special::RightPadding) => cells.push(std::mem::take(&mut cur)),
                    Part::Text(t) => cur.push_str(t),
                    Part::Special(Special::Newline) => cur.push('\n'),
                    Part::Special(Special::Tab) => cur.push('\t'),
                    Part::Variable(v) => cur.push_str(row.get(v).map_or("", String::as_str)),
                }
            }
            cells.push(cur);
            widths.resize(widths.len().max(cells.len()), 0);
            for (w, c) in widths.iter_mut().zip(&cells) {
                *w = (*w).max(text::character_count(c));
            }
            table.push(cells);
        }
        let mut out = String::new();
        for (r, row) in table.iter().enumerate() {
            if r > 0 {
                out.push('\n');
            }
            for (i, c) in row.iter().enumerate() {
                out.push_str(c);
                if i + 1 < row.len() {
                    let pad = widths[i].saturating_sub(text::character_count(c));
                    out.extend(std::iter::repeat_n(' ', pad));
                }
            }
        }
        out
    }
}
impl<V: Variable> Display for Format<V> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        for part in &self.parts {
            match part {
                Part::Text(t) => f.write_str(t)?,
                Part::Variable(v) => write!(f, "%{{{}}}", v.name())?,
                Part::Special(s) => write!(f, "%{{{s}}}")?,
            }
        }
        Ok(())
    }
}
impl Command {
    /// ```
    /// use gary_wm_commands::{Command, WorkspaceTarget, Ordinal};
    /// let command = Command::parse("  workspace   2 \n").unwrap();
    /// assert_eq!(command, Command::Workspace(WorkspaceTarget::Number(Ordinal::new(2).unwrap())));
    /// assert_eq!(command.to_string(), "workspace 2");
    /// ```
    pub fn parse(string: &str) -> Result<Self, CommandError> {
        let err = |m: String| CommandError::new(string, m);
        let ws = words(string);
        let Some((name, args)) = ws.split_first() else {
            return Err(err("empty command".into()));
        };
        let Some(doc) = REFERENCE.iter().find(|d| d.name() == name) else {
            let all = REFERENCE.iter().map(Doc::name);
            return Err(err(expected("command", string, all)));
        };
        let syn = || err(format!("can't parse '{string}', expected '{}'", doc.syntax));
        if name == "exec-and-forget" {
            let mut rest = string;
            let _ = pop_word(&mut rest);
            let s = rest.trim_start_matches(text::scalar_is_whitespace);
            let cmd = ShellCommand::new(s).map(Self::ExecAndForget);
            return cmd.ok_or_else(syn);
        }
        match parse_args(name, args) {
            Ok(Some(cmd)) => Ok(cmd),
            Ok(None) => Err(syn()),
            Err(p) => Err(err(format!("can't parse '{string}': {p}"))),
        }
    }
}
impl FromStr for Command {
    type Err = CommandError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}
fn strip_win(args: &[String], i: usize) -> Option<(Vec<String>, WindowId)> {
    let id = WindowId::new(swift_uint32(args.get(i + 1)?)?)?;
    let mut out = args.to_vec();
    out.drain(i..i + 2);
    (!out.iter().any(|w| w == "--window-id")).then_some((out, id))
}
fn mv_arg<T>(args: &[String], p: fn(&str) -> Option<T>) -> Option<(T, Follow)> {
    let r: Vec<_> = args.iter().filter(|w| *w != "--follow").collect();
    let f = if r.len() == args.len() {
        Follow::Stay
    } else {
        Follow::Follow
    };
    let [only] = r.as_slice() else { return None };
    p(only).map(|t| (t, f))
}
fn parse_args(name: &str, args: &[String]) -> Result<Option<Command>, String> {
    use Command::*;
    let owned;
    let win = name == "layout" || name.starts_with("move-window-to-");
    let (args, window) = if win && let Some(i) = args.iter().position(|w| w == "--window-id") {
        let Some((v, id)) = strip_win(args, i) else {
            return Ok(None);
        };
        owned = v;
        (owned.as_slice(), Some(id))
    } else {
        (args, None)
    };
    let none = args.is_empty();
    let one = match args {
        [single] => Some(single.as_str()),
        _ => None,
    };
    let bare = |cmd: Command| none.then_some(cmd);
    Ok(match name {
        "workspace" => one.and_then(WorkspaceTarget::from_word).map(Workspace),
        "workspace-back-and-forth" => bare(WorkspaceBackAndForth),
        "move-window-to-workspace" => {
            mv_arg(args, WorkspaceTarget::from_word).map(|(target, follow)| MoveWindowToWorkspace {
                target,
                follow,
                window,
            })
        }
        "move-window-to-display" => {
            mv_arg(args, DisplayTarget::from_word).map(|(target, follow)| MoveWindowToDisplay {
                target,
                follow,
                window,
            })
        }
        "focus" => focus(args)?,
        "focus-monitor" => match one.and_then(|w| w.parse::<i64>().ok()) {
            Some(n) => Ordinal::new(n).map(FocusMonitorNumber),
            None => one.and_then(MonitorTarget::from_word).map(FocusMonitor),
        },
        "move" => one.and_then(direction_from_word).map(Move),
        "join-with" => one.and_then(direction_from_word).map(JoinWith),
        "resize" => match args {
            [dim, d] if text::has_prefix(d, "+") || text::has_prefix(d, "-") => {
                let p = ResizeDimension::from_word(dim).zip(d.parse().ok());
                p.map(|(dimension, by)| Resize { dimension, by })
            }
            _ => None,
        },
        "layout" => {
            let ns: Option<Vec<_>> = args.iter().map(|w| LayoutName::from_word(w)).collect();
            let ns = ns.and_then(NonEmpty::from_vec);
            ns.map(|names| Layout { names, window })
        }
        "fullscreen" => bare(Fullscreen),
        "flatten-workspace-tree" => bare(FlattenWorkspaceTree),
        "balance-sizes" => bare(BalanceSizes),
        "retile" => bare(Retile),
        "clear-minimum-sizes" => bare(ClearMinimumSizes),
        "mode" => one.map(|n| Mode(ModeName::new(n))),
        "reload-config" => bare(ReloadConfig),
        "enable" => one.and_then(Toggle::from_word).map(Enable),
        "list-windows" => Some(ListWindows(WindowQuery::parse(args)?)),
        "list-workspaces" => Some(ListWorkspaces(WorkspaceQuery::parse(args)?)),
        "list-monitors" | "list-displays" => Some(ListMonitors(MonitorQuery::parse(args)?)),
        "list-modes" if none => Some(ListModes(ModeList::All)),
        "list-modes" if one == Some("--current") => Some(ListModes(ModeList::Current)),
        "debug-state" => bare(DebugState),
        "theme" => ThemeCommand::parse(args)?.map(Theme),
        "list-themes" if none => Some(ListThemes { json: false }),
        "list-themes" if one == Some(JSON) => Some(ListThemes { json: true }),
        "subscribe" => Some(Subscribe(Subscription::parse(args)?)),
        "trigger" => command::Trigger::parse(args)?.map(Trigger),
        _ => None,
    })
}
fn focus(args: &[String]) -> Result<Option<Command>, String> {
    let parsed = (|| {
        let mut it = args.iter().map(String::as_str);
        let (mut dir, mut b, mut a) = (None, FocusBoundaries::Workspace, BoundariesAction::Stop);
        while let Some(w) = it.next() {
            match w {
                "--boundaries" => b = FocusBoundaries::from_word(it.next()?)?,
                "--boundaries-action" => a = BoundariesAction::from_word(it.next()?)?,
                "--wrap-around" => a = BoundariesAction::WrapAroundTheWorkspace,
                w if dir.is_none() => dir = Some(direction_from_word(w)?),
                _ => return None,
            }
        }
        Some((dir?, b, a))
    })();
    let Some((direction, b, a)) = parsed else {
        return Ok(None);
    };
    let msg = "wrap-around-all-monitors needs --boundaries all-monitors-outer-frame";
    let edge = FocusEdge::new(b, a).ok_or_else(|| msg.to_owned())?;
    Ok(Some(Command::Focus { direction, edge }))
}
impl Display for Command {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        use Command::*;
        match self {
            Workspace(t) => write!(f, "workspace {t}"),
            WorkspaceBackAndForth => f.write_str("workspace-back-and-forth"),
            MoveWindowToWorkspace { target, follow, .. } => {
                write!(f, "move-window-to-workspace {target}")?;
                wflags(f, *follow, self.window())
            }
            MoveWindowToDisplay { target, follow, .. } => {
                write!(f, "move-window-to-display {target}")?;
                wflags(f, *follow, self.window())
            }
            Focus { direction, edge } => {
                write!(f, "focus {}", direction_word(*direction))?;
                if edge.boundaries() == FocusBoundaries::AllMonitorsOuterFrame {
                    f.write_str(" --boundaries all-monitors-outer-frame")?;
                }
                if edge.action() != BoundariesAction::Stop {
                    write!(f, " --boundaries-action {}", edge.action())?;
                }
                Ok(())
            }
            FocusMonitor(t) => write!(f, "focus-monitor {t}"),
            FocusMonitorNumber(n) => write!(f, "focus-monitor {n}"),
            Move(d) => write!(f, "move {}", direction_word(*d)),
            JoinWith(d) => write!(f, "join-with {}", direction_word(*d)),
            Resize { dimension, by } => write!(f, "resize {dimension} {by:+}"),
            Layout { names, window } => {
                f.write_str("layout")?;
                wlist(f, names)?;
                wflags(f, Follow::Stay, *window)
            }
            Fullscreen => f.write_str("fullscreen"),
            FlattenWorkspaceTree => f.write_str("flatten-workspace-tree"),
            BalanceSizes => f.write_str("balance-sizes"),
            Retile => f.write_str("retile"),
            ClearMinimumSizes => f.write_str("clear-minimum-sizes"),
            Mode(n) => write!(f, "mode {}", quote(n.as_str())),
            ReloadConfig => f.write_str("reload-config"),
            Enable(t) => write!(f, "enable {t}"),
            ListWindows(q) => {
                f.write_str("list-windows")?;
                wmons(f, &q.monitors)?;
                if let WorkspaceFilter::Only(specs) = &q.workspaces {
                    f.write_str(" --workspace")?;
                    wlist(f, specs)?;
                }
                if q.windows == WindowSelection::Focused {
                    f.write_str(" --focused")?;
                }
                if let Some(id) = &q.app_bundle_id {
                    write!(f, " --app-bundle-id {}", quote(id.as_str()))?;
                }
                wfmt(f, &q.format, &Format::default())
            }
            ListWorkspaces(q) => {
                f.write_str("list-workspaces")?;
                wmons(f, &q.monitors)?;
                wopt(f, "--visible", q.visibility, Visibility::Visible)?;
                wopt(f, "--empty", q.occupancy, Occupancy::Empty)?;
                wfmt(f, &q.format, &Format::default())
            }
            ListMonitors(q) => {
                f.write_str("list-monitors")?;
                wopt(f, "--focused", q.focus, DisplayFocus::Focused)?;
                wfmt(f, &q.format, &Format::default())
            }
            ListModes(ModeList::All) => f.write_str("list-modes"),
            ListModes(ModeList::Current) => f.write_str("list-modes --current"),
            DebugState => f.write_str("debug-state"),
            Theme(t) => t.fmt(f),
            ListThemes { json: false } => f.write_str("list-themes"),
            ListThemes { json: true } => f.write_str("list-themes --json"),
            Subscribe(s) => {
                f.write_str("subscribe")?;
                if !s.send_initial {
                    f.write_str(" --no-send-initial")?;
                }
                if let Subscribed::Named(ev) = &s.events {
                    wlist(f, ev)?;
                }
                Ok(())
            }
            Trigger(t) => {
                write!(f, "trigger {}", t.name)?;
                for (k, v) in &t.pairs {
                    write!(f, " {}", quote(&format!("{k}={v}")))?;
                }
                Ok(())
            }
            ExecAndForget(shell) => write!(f, "exec-and-forget {shell}"),
        }
    }
}
fn wlist<T: Display>(f: &mut Formatter<'_>, xs: &[T]) -> fmt::Result {
    xs.iter().try_for_each(|x| write!(f, " {x}"))
}
fn wopt<T: PartialEq>(f: &mut Formatter<'_>, flag: &str, v: Option<T>, yes: T) -> fmt::Result {
    if let Some(x) = v {
        write!(f, " {flag}{}", if x == yes { "" } else { " no" })?;
    }
    Ok(())
}
fn wflags(f: &mut Formatter<'_>, follow: Follow, window: Option<WindowId>) -> fmt::Result {
    if follow == Follow::Follow {
        f.write_str(" --follow")?;
    }
    if let Some(id) = window {
        write!(f, " --window-id {id}")?;
    }
    Ok(())
}
fn wmons(f: &mut Formatter<'_>, m: &NonEmpty<MonitorSpec>) -> fmt::Result {
    if m != &NonEmpty::default() {
        f.write_str(" --monitor")?;
        wlist(f, m)?;
    }
    Ok(())
}
fn wfmt<V: Variable>(f: &mut Formatter<'_>, a: &Format<V>, b: &Format<V>) -> fmt::Result {
    if a != b {
        write!(f, " --format {}", quote(&a.to_string()))?;
    }
    Ok(())
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigFinding {
    level: FindingLevel,
    message: String,
}
impl ConfigFinding {
    pub const fn level(&self) -> FindingLevel {
        self.level
    }
    pub fn message(&self) -> String {
        self.message.clone()
    }
}
display_fn! { ConfigFinding => |self, f| write!(f, "{}: {}", self.level, self.message) }
pub fn check_config(config: &Config) -> Vec<ConfigFinding> {
    let ks = config.modes.keys();
    let modes: BTreeSet<_> = ks.map(|n| text::Key::new(n.as_str())).collect();
    let mk = |level, message| ConfigFinding { level, message };
    let ws = config.warnings.iter();
    let mut out: Vec<_> = ws
        .map(|w| mk(FindingLevel::Warning, w.to_string()))
        .collect();
    if !modes.contains(&text::Key::from("main")) {
        let m = "no [mode.main]: no key bindings are active".into();
        out.push(mk(FindingLevel::Warning, m));
    }
    let mut check = |cmds: &[String], place: &str| {
        for t in cmds {
            let msg = match Command::parse(t) {
                Ok(Command::Mode(n)) if !modes.contains(&text::Key::from(n.as_str())) => {
                    format!("{place}: '{t}' names a mode that is not in the config")
                }
                Ok(_) => continue,
                Err(e) => format!("{place}: {e}"),
            };
            out.push(mk(FindingLevel::Error, msg));
        }
    };
    for (name, mode) in sorted(&config.modes, |(n, _)| n.as_str()) {
        let bs = mode.bindings.iter().map(|(c, b)| (c.to_string(), b));
        for (combo, b) in sorted(bs, |(t, _)| t.as_str()) {
            check(b.as_slice(), &format!("mode.{name}.{combo}"));
        }
    }
    for (i, r) in config.rules.iter().enumerate() {
        check(r.run.as_slice(), &format!("rules[{i}].run"));
    }
    let h = &config.hooks;
    #[rustfmt::skip]
    let hooks = [
        ("startup", &h.startup), ("workspace-changing", &h.workspace_changing), ("workspace-changed", &h.workspace_changed),
        ("focus-changed", &h.focus_changed), ("focused-display-changed", &h.focused_display_changed),
        ("mode-changed", &h.mode_changed), ("display-changed", &h.display_changed), ("theme-changed", &h.theme_changed),
    ];
    for (k, v) in hooks {
        check(v, &format!("hooks.{k}"));
    }
    for (name, cmds) in config.triggers.iter() {
        check(cmds, &format!("triggers.{name}"));
    }
    out
}
fn sorted<T>(items: impl IntoIterator<Item = T>, key: impl Fn(&T) -> &str) -> Vec<T> {
    // text::less is not a strict weak order; insertion sort avoids slice::sort_by panics.
    let mut out: Vec<T> = items.into_iter().collect();
    for end in 1..out.len() {
        let mut i = end;
        while i > 0
            && matches!((out.get(i), out.get(i - 1)), (Some(a), Some(b)) if text::less(key(a), key(b)))
        {
            out.swap(i - 1, i);
            i -= 1;
        }
    }
    out
}
