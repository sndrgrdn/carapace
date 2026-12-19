use crate::displays::FocusLookup;
use crate::effect::{
    Effect, Level, LogLine, MenuEntry, MenuItem, MenuModel, Reply, Stamp, StatusView, arm_timer, cancel_timer,
};
use crate::event::MenuItemId;
use crate::ports::{Observe, Request, RequestId, ScanRequest};
use crate::root::{Owner, Wm};
use crate::timer::{TimerId, TimerKind, Token};
use gary_wm_commands::Command;
use gary_wm_config::{KeyCombo, WorkspaceNumber};
use gary_wm_types::swift::text;
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

const REFRESH_INTERVAL: Duration = Duration::from_millis(500);
const TILER_INTERVAL: Duration = Duration::from_secs(5);
const TILERS: [(&str, &str); 19] = [
    ("aerospace", "AeroSpace"),
    ("amethyst", "Amethyst"),
    ("yabai", "yabai"),
    ("kiwidesk", "KiwiDesk"),
    ("spaceman", "Spaceman"),
    ("rift", "Rift"),
    ("omniwm", "OmniWM"),
    ("paneru", "Paneru"),
    ("yashiki", "Yashiki"),
    ("defi", "Defi"),
    ("tatami", "Tatami"),
    ("trimwm", "TrimWM"),
    ("parket", "Parket"),
    ("mimi", "Mimi"),
    ("bobrwm", "BobrWM"),
    ("nehir", "Nehir"),
    ("komorebi", "Komorebi"),
    ("flashspace", "FlashSpace"),
    ("loop", "Loop"),
];
const SPECIAL_KEYS: &str = "left right up down page-up page-down home end forward-delete minus equal left-bracket right-bracket backslash semicolon quote comma period slash backtick section space enter esc tab backspace";
const MENU_SPEC: &str = "\
>Focus\nLeft|focus left\nDown|focus down\nUp|focus up\nRight|focus right\n\
>Move Window\nLeft|move left\nDown|move down\nUp|move up\nRight|move right\n\
>Join With\nLeft|join-with left\nDown|join-with down\nUp|join-with up\nRight|join-with right\n\
>Resize\nGrow|resize smart +50\nShrink|resize smart -50\nWider|resize width +50\nNarrower|resize width -50\nTaller|resize height +50\nShorter|resize height -50\n\
>Layout\nTiles|layout tiles\nAccordion|layout accordion\n-\nHorizontal|layout horizontal\nVertical|layout vertical\nFollow Longer Side|layout auto\n-\nToggle Floating|layout floating tiling\n\
!Fullscreen|fullscreen\n!Balance Sizes|balance-sizes\n!Flatten Workspace Tree|flatten-workspace-tree\n--\n\
>Display\nFocus Left|focus-monitor left\nFocus Down|focus-monitor down\nFocus Up|focus-monitor up\nFocus Right|focus-monitor right\nFocus Next|focus-monitor next\nFocus Previous|focus-monitor prev\n-\nMove Window to Next|move-window-to-display next\nMove Window to Previous|move-window-to-display prev\nMove Window to Next and Follow|move-window-to-display next --follow\nMove Window to Previous and Follow|move-window-to-display prev --follow";
fn has_menu_key(c: &KeyCombo) -> bool {
    let k = c.key.name();
    SPECIAL_KEYS.split(' ').any(|n| text::equal(n, k))
        || (1..=20u32).any(|n| text::equal(&format!("f{n}"), k))
        || text::character_count(k) == 1
}
pub fn tilers_named<S: AsRef<str>>(names: &[S]) -> Vec<String> {
    let mut out: Vec<String> = names
        .iter()
        .filter_map(|n| {
            let l = text::lowercased(n.as_ref());
            TILERS.iter().find(|(k, _)| text::equal(k, &l)).map(|(_, t)| (*t).to_owned())
        })
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    out.sort_by(|a, b| text::compare(a, b));
    out
}
/// Formats the user-facing warning listing other active tiling window managers.
pub fn other_tilers_warning(names: &[String]) -> String {
    let (v, p) = if names.len() == 1 { ("is", "it") } else { ("are", "them") };
    format!("{} {v} also tiling windows; quit {p} or Gary WM's layouts will be undone", names.join(" and "))
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuAction {
    Run(Vec<String>),
    Quit,
}
pub fn menu_reply(command: &str, reply: &Reply) -> Vec<Effect> {
    match reply {
        Reply::Error(t) => vec![Effect::Log(LogLine::plain(Level::Warning, format!("{command}: {t}"))), Effect::Beep],
        _ => Vec::new(),
    }
}
/// Explicit lifecycle and timer state for the menu-bar UI and periodic drift/tiler timers.
///
/// States:
/// - `Unstarted`: UI has not launched yet; no timers armed.
/// - `Started { refresh, scan }`: UI is running; each timer is `Some(token)` iff its
///   wakeup condition is currently active:
///   - `refresh`: armed iff `!sleep_wake.is_layout_suspended() && (config.status_item || !hotkeys.active())`.
///   - `scan`: armed iff `!sleep_wake.is_layout_suspended()`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum UiTimers {
    #[default]
    Unstarted,
    Started {
        refresh: Option<Token>,
        scan: Option<Token>,
    },
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Ui {
    pub(crate) timers: UiTimers,
    pub(crate) scan: Option<RequestId>,
    pub(crate) other_tilers: Vec<String>,
    pub(crate) shown: Option<StatusView>,
    pub(crate) actions: Option<BTreeMap<MenuItemId, MenuAction>>,
    pub(crate) last_item: u32,
}
impl Ui {
    pub const fn started(&self) -> bool {
        matches!(self.timers, UiTimers::Started { .. })
    }
    pub const fn refresh_token(&self) -> Option<Token> {
        match self.timers {
            UiTimers::Started { refresh, .. } => refresh,
            UiTimers::Unstarted => None,
        }
    }
    pub const fn scan_token(&self) -> Option<Token> {
        match self.timers {
            UiTimers::Started { scan, .. } => scan,
            UiTimers::Unstarted => None,
        }
    }
    pub fn choose(&self, id: MenuItemId) -> Result<MenuAction, LogLine> {
        self.actions.as_ref().and_then(|a| a.get(&id).cloned()).ok_or_else(|| LogLine {
            level: Level::Debug,
            message: format!("app: menu item {} is not in the menu last shown, ignored", id.0),
            stamp: Stamp::Plain,
        })
    }
}
impl Wm {
    fn ui_workspace(&self, os: &dyn Observe) -> Option<WorkspaceNumber> {
        let pending = self.focus.pending(self.now, &self.coordinator);
        let display = self.displays.focused_display(
            os,
            &self.virtual_ws,
            FocusLookup::Window(pending.or_else(|| self.focus.last_focused())),
        )?;
        self.active_workspace_on(&display.uuid)
    }
    pub(crate) fn wants_status_refresh(&self) -> bool {
        !self.sleep_wake.is_layout_suspended() && (self.config.status_item || !self.hotkeys.active())
    }
    pub(crate) fn wants_tiler_scan(&self) -> bool {
        !self.sleep_wake.is_layout_suspended()
    }
    fn wants_other_tilers_scan(&self) -> bool {
        !self.sleep_wake.is_layout_suspended() && (self.config.status_item || !self.ui.other_tilers.is_empty())
    }
    pub(crate) fn ui_sync_timers(&mut self, fx: &mut Vec<Effect>) {
        let want_refresh = self.wants_status_refresh();
        let want_scan = self.wants_tiler_scan();
        let UiTimers::Started { refresh, scan } = &mut self.ui.timers else {
            return;
        };
        match (*refresh, want_refresh) {
            (None, true) => {
                *refresh = Some(arm_timer(&mut self.tokens, fx, TimerKind::StatusRefresh, REFRESH_INTERVAL));
            }
            (Some(tok), false) => {
                cancel_timer(fx, TimerKind::StatusRefresh, tok);
                *refresh = None;
            }
            (Some(_), true) | (None, false) => {}
        }
        match (*scan, want_scan) {
            (None, true) => {
                *scan = Some(arm_timer(&mut self.tokens, fx, TimerKind::TilerScan, TILER_INTERVAL));
            }
            (Some(tok), false) => {
                cancel_timer(fx, TimerKind::TilerScan, tok);
                *scan = None;
            }
            (Some(_), true) | (None, false) => {}
        }
    }
    pub(crate) fn ui_start(&mut self, os: &dyn Observe, fx: &mut Vec<Effect>) {
        if self.ui.started() {
            return;
        }
        self.ui.timers = UiTimers::Started { refresh: None, scan: None };
        self.ui_sync_timers(fx);
        if self.wants_other_tilers_scan() {
            self.ui_start_scan(fx);
        }
        self.ui_redraw(os, fx);
    }
    pub(crate) fn ui_refresh(&mut self, os: &dyn Observe, fx: &mut Vec<Effect>) {
        if self.ui.started() {
            self.ui_sync_timers(fx);
            self.ui_redraw(os, fx);
        }
    }
    pub(crate) fn ui_status_item_enabled(&mut self, fx: &mut Vec<Effect>) {
        if self.ui.started() && self.wants_other_tilers_scan() {
            self.ui_start_scan(fx);
        }
    }
    pub(crate) fn ui_timer(&mut self, id: TimerId, os: &dyn Observe, fx: &mut Vec<Effect>) {
        let UiTimers::Started { refresh, scan } = &mut self.ui.timers else {
            return;
        };
        if id.kind == TimerKind::StatusRefresh && *refresh == Some(id.token) {
            *refresh = None;
            self.ui_sync_timers(fx);
            self.ui_redraw(os, fx);
        } else if id.kind == TimerKind::TilerScan && *scan == Some(id.token) {
            *scan = None;
            self.ui_sync_timers(fx);
            if self.wants_other_tilers_scan() {
                self.ui_start_scan(fx);
            }
        }
    }
    pub(crate) fn ui_scanned(&mut self, id: RequestId, names: Vec<String>, os: &dyn Observe, fx: &mut Vec<Effect>) {
        if self.ui.scan != Some(id) {
            return;
        }
        self.ui.scan = None;
        if names != self.ui.other_tilers {
            if !names.is_empty() {
                fx.push(Effect::Log(LogLine::plain(Level::Info, format!("app: {}", other_tilers_warning(&names)))));
            }
            self.ui.other_tilers = names;
            self.ui_refresh(os, fx);
        }
    }
    pub(crate) fn ui_menu_opened(&mut self, os: &dyn Observe, fx: &mut Vec<Effect>) {
        let mode = self.hotkeys.mode();
        let mut bindings: Vec<_> = self
            .config
            .modes
            .get(mode)
            .into_iter()
            .flat_map(|m| m.bindings.iter())
            .map(|(c, b)| {
                let cmds = b.as_slice().to_vec();
                let p = if let [one] = cmds.as_slice() { Command::parse(one).ok() } else { None };
                (*c, cmds, p)
            })
            .collect();
        bindings.sort_by(|a, b| text::compare(&a.0.to_string(), &b.0.to_string()));
        let (mut shown, mut actions, mut next) = (BTreeSet::new(), BTreeMap::new(), self.ui.last_item);
        let mk = |next: &mut u32,
                  actions: &mut BTreeMap<MenuItemId, MenuAction>,
                  title: String,
                  cmds: Vec<String>,
                  key: Option<KeyCombo>,
                  enabled: bool,
                  checked: bool| {
            *next = next.wrapping_add(1);
            let id = MenuItemId(*next);
            let tip =
                (!cmds.is_empty()).then(|| cmds.iter().map(|c| format!("gary-wm {c}")).collect::<Vec<_>>().join("\n"));
            actions.insert(id, if cmds.is_empty() { MenuAction::Quit } else { MenuAction::Run(cmds) });
            MenuEntry::Item(MenuItem { id, title, enabled, checked, tool_tip: tip, key: key.filter(has_menu_key) })
        };
        let mut item = |title: &str, cmd: &str, enabled: bool, checked: bool| {
            let key = Command::parse(cmd)
                .ok()
                .and_then(|p| bindings.iter().find(|(_, _, x)| x.as_ref() == Some(&p)).map(|(c, _, _)| *c));
            if let Some(k) = key {
                shown.insert(k);
            }
            mk(&mut next, &mut actions, title.into(), vec![cmd.into()], key, enabled, checked)
        };
        let sub = |t: &str, entries| MenuEntry::Submenu { title: t.into(), entries };
        let (cur, count) = (self.ui_workspace(os).map(WorkspaceNumber::get), self.config.workspaces.get());
        let mut m = vec![MenuEntry::Label(format!(
            "Workspace {} of {count}",
            cur.map_or_else(|| "?".into(), |n| n.to_string())
        ))];
        if mode != crate::hotkeys::MAIN {
            m.push(MenuEntry::Label(format!("Mode: {mode}")));
        }
        if let Some(e) = &self.config_error {
            m.push(MenuEntry::Label(format!("Config error: {e}")));
        }
        m.extend(self.config.warnings.iter().map(|w| MenuEntry::Label(format!("Config warning: {w}"))));
        if !self.ui.other_tilers.is_empty() {
            m.push(MenuEntry::Label(other_tilers_warning(&self.ui.other_tilers)));
        }
        if !self.hotkeys.active() {
            m.push(MenuEntry::Label(
                "Key bindings are off: Gary WM can't read the keyboard. Check Accessibility in System Settings.".into(),
            ));
        }
        m.push(MenuEntry::Separator);
        for (label, prefix, suffix, baf) in [
            ("Go to Workspace", "workspace ", "", true),
            ("Move Window to Workspace", "move-window-to-workspace ", "", false),
            ("Move Window and Follow", "move-window-to-workspace ", " --follow", false),
        ] {
            let mut e: Vec<_> = (1..=count.max(1))
                .map(|n| {
                    let here = Some(n) == cur;
                    let avail =
                        !here && WorkspaceNumber::new(n).is_some_and(|wn| self.virtual_ws.display_of(wn).is_some());
                    item(
                        &format!("Workspace {n}{}", if here { " (current)" } else { "" }),
                        &format!("{prefix}{n}{suffix}"),
                        avail,
                        false,
                    )
                })
                .collect();
            e.extend([
                MenuEntry::Separator,
                item("Previous", &format!("{prefix}prev{suffix}"), true, false),
                item("Next", &format!("{prefix}next{suffix}"), true, false),
            ]);
            if baf {
                e.push(item("Back and Forth", "workspace-back-and-forth", true, false));
            }
            m.push(sub(label, e));
        }
        m.push(MenuEntry::Separator);
        let mut cur_sub: Option<(&str, Vec<MenuEntry>)> = None;
        let flush_sub = |m: &mut Vec<MenuEntry>, cur: &mut Option<(&str, Vec<MenuEntry>)>| {
            if let Some((t, e)) = cur.take() {
                m.push(sub(t, e));
            }
        };
        for line in MENU_SPEC.lines() {
            if let Some(title) = line.strip_prefix('>') {
                flush_sub(&mut m, &mut cur_sub);
                cur_sub = Some((title, Vec::new()));
            } else if line == "--" {
                flush_sub(&mut m, &mut cur_sub);
                m.push(MenuEntry::Separator);
            } else if let Some((l, c)) = line.strip_prefix('!').and_then(|r| r.split_once('|')) {
                flush_sub(&mut m, &mut cur_sub);
                m.push(item(l, c, true, false));
            } else if let Some((_, e)) = &mut cur_sub {
                if line == "-" {
                    e.push(MenuEntry::Separator);
                } else if let Some((l, c)) = line.split_once('|') {
                    e.push(item(l, c, true, false));
                }
            }
        }
        flush_sub(&mut m, &mut cur_sub);
        let mut names: Vec<&String> = self.config.modes.keys().collect();
        names.sort_by(|x, y| text::compare(x, y));
        let (main, others): (Vec<_>, Vec<_>) = names.into_iter().partition(|n| n.as_str() == crate::hotkeys::MAIN);
        m.push(sub(
            "Mode",
            main.into_iter().chain(others).map(|n| item(n, &format!("mode {n}"), true, n == mode)).collect(),
        ));
        let mut tail = vec![
            MenuEntry::Separator,
            item("Re-tile", "retile", true, false),
            item("Clear Saved Minimum Sizes", "clear-minimum-sizes", true, false),
            item("Reload Config", "reload-config", true, false),
            item("Enabled", "enable toggle", true, self.enablement.is_enabled()),
        ];
        let rec = self.recovery.recoverable();
        if rec > 0 {
            tail.push(item(&format!("Restore {rec} windows from the previous session"), "recover", true, false));
        }
        let unshown: Vec<_> =
            bindings.iter().filter(|(c, _, _)| !shown.contains(c)).map(|(c, cmds, _)| (*c, cmds.clone())).collect();
        if !unshown.is_empty() {
            m.push(sub(
                "Other Key Bindings",
                unshown
                    .into_iter()
                    .map(|(c, cmds)| mk(&mut next, &mut actions, cmds.join("; "), cmds, Some(c), true, false))
                    .collect(),
            ));
        }
        m.extend(tail);
        m.extend([
            MenuEntry::Separator,
            mk(&mut next, &mut actions, "Quit Gary WM".into(), Vec::new(), None, true, false),
        ]);
        self.ui.last_item = actions.keys().next_back().map_or(self.ui.last_item, |id| id.0);
        self.ui.actions = Some(actions);
        fx.push(Effect::Menu(MenuModel { entries: m }));
    }
    fn ui_start_scan(&mut self, fx: &mut Vec<Effect>) {
        if self.ui.scan.is_none() {
            let id = RequestId(self.tokens.issue());
            self.ui.scan = Some(id);
            self.req(Owner::Ui, Request::Scan(ScanRequest::OtherTilers(id)), fx);
        }
    }
    fn ui_redraw(&mut self, os: &dyn Observe, fx: &mut Vec<Effect>) {
        let view = if self.config.status_item {
            let trouble = self.config_error.is_some()
                || !self.config.warnings.is_empty()
                || !self.ui.other_tilers.is_empty()
                || !self.hotkeys.active();
            let ws = self.ui_workspace(os).map_or_else(|| "?".into(), |n| n.get().to_string());
            StatusView::Shown {
                title: format!("{ws}{}", if trouble { "!" } else { "" }),
                appears_disabled: !self.enablement.is_enabled(),
            }
        } else {
            StatusView::Hidden
        };
        if self.ui.shown.as_ref() != Some(&view) {
            self.ui.shown = Some(view.clone());
            fx.push(Effect::Status(view));
        }
    }
}
