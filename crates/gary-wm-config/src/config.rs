use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use gary_wm_types::swift::text;

use crate::gary::{GaryEnv, GaryInsets, GaryPalette};
use crate::plan::{DisplayOverride, Gaps, GapsPatch};
use crate::reader::{self, Table};
use crate::theme::{ThemeSelection, ThemeTable, Themes, border_color};
use crate::triggers::Triggers;
use crate::types::{DEFAULT_TOML, config_number};
use crate::{
    AnimationDuration, BorderWidth, Color, ConfigError, ConfigFix, ConfigWarning, KeyCombo,
    MonitorPattern, NonEmpty, NonNegativeWidth, WindowWidth, WorkspaceNumber,
};

macro_rules! choice_enum {
    ($name:ident { $($v:ident = $s:literal),+ $(,)? }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum $name { $($v,)+ }
        impl $name {
            pub const ALL: &'static [Self] = &[$(Self::$v,)+];
            pub const fn name(self) -> &'static str { match self { $(Self::$v => $s,)+ } }
        }
        impl crate::reader::Choice for $name {
            const ALL: &'static [Self] = &[$(Self::$v,)+];
            fn name(self) -> &'static str { $name::name(self) }
        }
        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str(self.name()) }
        }
    };
}
choice_enum!(AccordionOrientation { Auto = "auto", Keep = "keep" });
choice_enum!(BorderOrder { Below = "below", Above = "above" });
choice_enum!(LayoutKind { Tiles = "tiles", Dwindle = "dwindle", Accordion = "accordion" });

const IGNORED_MSG: &str = "no longer supported; ignored";
const SKIPPED_RULE_MSG: &str = "no longer supported; this rule is skipped";

struct RemovedKey {
    table: &'static str,
    key: &'static str,
    message: &'static str,
}

macro_rules! removed_keys {
    (
        root: [$($rk:literal),+ $(,)?],
        tables: [$(($table:literal, $key:literal, $msg:ident)),+ $(,)?]
    ) => {
        /// Deprecated legacy configuration keys accepted with a warning.
        pub const REMOVED_KEYS: &[&str] = &[
            $($rk,)+
            $(concat!($table, ".", $key),)+
        ];
        const REMOVED_TABLE: &[RemovedKey] = &[
            $(RemovedKey { table: "", key: $rk, message: IGNORED_MSG },)+
            $(RemovedKey { table: $table, key: $key, message: $msg },)+
        ];
    };
}

removed_keys!(
    root: [
        "follow-space-order",
        "workspace",
        "scrolling",
        "master",
        "focus-follows-mouse",
        "modifiers",
    ],
    tables: [
        ("display.*", "fullscreen-width", IGNORED_MSG),
        ("display.*", "lone-window-width", IGNORED_MSG),
        ("borders", "rules", IGNORED_MSG),
        ("drag", "split-trigger", IGNORED_MSG),
        ("drag", "split-delay-ms", IGNORED_MSG),
        ("rules", "app-id-regex", SKIPPED_RULE_MSG),
        ("rules", "app-name", SKIPPED_RULE_MSG),
        ("rules", "title", SKIPPED_RULE_MSG),
        ("rules", "window-identifier", SKIPPED_RULE_MSG),
        ("rules", "exclude-window-identifier", SKIPPED_RULE_MSG),
        ("rules", "kind", SKIPPED_RULE_MSG),
    ]
);

pub(crate) fn removed_msg(table: &str, key: &str) -> Option<&'static str> {
    REMOVED_TABLE
        .iter()
        .find(|entry| entry.table == table && text::equal(entry.key, key))
        .map(|entry| entry.message)
}

pub(crate) fn non_negative_width(
    t: &mut Table<'_>,
    k: &str,
) -> Result<Option<NonNegativeWidth>, ConfigError> {
    t.double(k)?
        .map(|w| NonNegativeWidth::checked(w).map_err(|m| t.err(k, m)))
        .transpose()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvariantViolation(pub String);
impl fmt::Display for InvariantViolation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for InvariantViolation {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowRule {
    pub app_id: Option<String>,
    pub run: NonEmpty<String>,
}
impl WindowRule {
    fn read(t: &mut Table<'_>) -> Result<Option<Self>, ConfigError> {
        let app_id = t.string("app-id")?;
        let run = t
            .commands("run", false)?
            .and_then(NonEmpty::new)
            .ok_or_else(|| t.err("run", "missing, every rule needs 'run'"))?;
        Ok((!t.done()?).then_some(Self { app_id, run }))
    }
    #[must_use]
    pub fn matches(&self, app_id: Option<&str>) -> bool {
        self.app_id
            .as_deref()
            .is_none_or(|w| app_id.is_some_and(|id| text::equal(w, id)))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Mode {
    pub bindings: BTreeMap<KeyCombo, NonEmpty<String>>,
}
impl Mode {
    fn read(t: &mut Table<'_>) -> Result<Self, ConfigError> {
        let mut bindings = BTreeMap::new();
        for key in t.keys() {
            let combo = KeyCombo::parse(&key).map_err(|e| t.err(&key, e.message))?;
            if bindings.contains_key(&combo) {
                return Err(t.err(&key, format!("'{combo}' is bound twice")));
            }
            if let Some(cmds) = t.commands(&key, false)?.and_then(NonEmpty::new) {
                bindings.insert(combo, cmds);
            }
        }
        t.done()?;
        Ok(Self { bindings })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Focus {
    Focused,
    Unfocused,
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BorderStyle {
    pub width: f64,
    pub active_width: f64,
}
impl BorderStyle {
    pub fn width(&self, focus: Focus) -> f64 {
        if focus == Focus::Focused {
            self.active_width
        } else {
            self.width
        }
    }
}

macro_rules! def_struct {
    ($(#[$m:meta])* $name:ident { $($f:ident : $t:ty = $v:expr),+ $(,)? }) => {
        $(#[$m])*
        pub struct $name { $(pub $f: $t,)+ }
        impl Default for $name { fn default() -> Self { Self { $($f: $v,)+ } } }
    };
}
def_struct!(
    #[derive(Debug, Clone, PartialEq)]
    Borders {
        enabled: bool = true,
        width: BorderWidth = BorderWidth::DEFAULT,
        active_width: Option<NonNegativeWidth> = None,
        active_color: Color = Color::rgb(225.0 / 255.0, 227.0 / 255.0, 228.0 / 255.0),
        inactive_color: Color = Color::rgb(73.0 / 255.0, 77.0 / 255.0, 100.0 / 255.0),
        order: BorderOrder = BorderOrder::Below,
        exclude_apps: Vec<String> = Vec::new(),
    }
);
impl Borders {
    fn read(t: &mut Table<'_>, specs: &mut ThemeTable, env: &GaryEnv) -> Result<Self, ConfigError> {
        let mut b = Self::default();
        b.enabled = t.bool("enabled")?.unwrap_or(b.enabled);
        let raw = t.double("width")?.unwrap_or(BorderWidth::DEFAULT.get());
        if raw.is_finite() && raw > crate::MAX_BORDER_WIDTH {
            return Err(t.err("width", crate::WIDTH_LIMIT_ERROR));
        }
        if let Some(w) = BorderWidth::new(raw) {
            if raw < 0.0 {
                let s = config_number(raw);
                let m = format!("should be 0 or more; still read as {s}");
                t.warn("width", m, Some(ConfigFix::new(s, "0")));
            }
            b.width = w;
        } else {
            let s = if raw.is_sign_negative() { "-" } else { "" };
            let tok = if raw.is_nan() { "nan" } else { "inf" };
            let def = config_number(BorderWidth::DEFAULT.get());
            let m = format!("must be a finite number, 0 or more; using the default, {def}");
            let fix = Some(ConfigFix::new(format!("{s}{tok}"), def));
            t.warn("width", m, fix);
        }
        b.active_width = non_negative_width(t, "active-width")?;
        let (ac, a_spec) = border_color(t, "active-color", env)?;
        let (ic, i_spec) = border_color(t, "inactive-color", env)?;
        (specs.active_color, specs.inactive_color) = (a_spec, i_spec);
        b.active_color = ac.unwrap_or(b.active_color);
        b.inactive_color = ic.unwrap_or(b.inactive_color);
        b.order = t.choice("order")?.unwrap_or(b.order);
        b.exclude_apps = t.strings("exclude-apps", false)?.unwrap_or(b.exclude_apps);
        t.done()?;
        Ok(b)
    }
    pub fn style(&self, app_id: Option<&str>) -> Option<BorderStyle> {
        let skip = app_id.is_some_and(|id| self.exclude_apps.iter().any(|a| text::equal(a, id)));
        if !self.enabled || skip {
            return None;
        }
        let (width, active_width) = (
            self.width.get(),
            self.active_width
                .map_or(self.width.get(), NonNegativeWidth::get),
        );
        Some(BorderStyle {
            width,
            active_width,
        })
    }
}

pub const MAX_WORKSPACES: u64 = 10_000;
const DEFAULT_WS: WorkspaceNumber = match WorkspaceNumber::new(5) {
    Some(n) => n,
    None => WorkspaceNumber::ONE,
};
def_struct!(
    #[derive(Debug, Clone, PartialEq)]
    Accordion {
        padding: i64 = 30,
        orientation: AccordionOrientation = AccordionOrientation::Auto
    }
);
def_struct!(
    #[derive(Debug, Clone, PartialEq, Eq)]
    Animations {
        enabled: bool = true,
        duration: AnimationDuration = AnimationDuration::DEFAULT
    }
);
def_struct!(
    #[derive(Debug, Clone, PartialEq, Eq)]
    Drag {
        placeholders: bool = true
    }
);
def_struct!(
    #[derive(Debug, Clone, PartialEq)]
    Swipe {
        enabled: bool = false,
        fingers: u8 = 3,
        natural: bool = true,
        threshold: f64 = 0.08,
        wrap_around: bool = false,
        skip_empty: bool = false,
        animate: bool = true,
    }
);
impl Swipe {
    fn read(t: &mut Table<'_>) -> Result<Self, ConfigError> {
        let mut s = Self::default();
        s.enabled = t.bool("enabled")?.unwrap_or(s.enabled);
        if let Some(f) = t.int("fingers")? {
            s.fingers = u8::try_from(f)
                .ok()
                .filter(|&n| (3..=4).contains(&n))
                .ok_or_else(|| t.err("fingers", "must be 3 or 4"))?;
        }
        s.natural = t.bool("natural")?.unwrap_or(s.natural);
        if let Some(th) = t.double("threshold")? {
            if !th.is_finite() || !(0.02..=0.50).contains(&th) {
                return Err(t.err("threshold", "must be a number from 0.02 to 0.5"));
            }
            s.threshold = th;
        }
        s.wrap_around = t.bool("wrap-around")?.unwrap_or(s.wrap_around);
        s.skip_empty = t.bool("skip-empty")?.unwrap_or(s.skip_empty);
        s.animate = t.bool("animate")?.unwrap_or(s.animate);
        t.done()?;
        Ok(s)
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Hooks {
    pub startup: Vec<String>,
    pub workspace_changing: Vec<String>,
    pub workspace_changed: Vec<String>,
    pub focus_changed: Vec<String>,
    pub focused_display_changed: Vec<String>,
    pub mode_changed: Vec<String>,
    pub display_changed: Vec<String>,
    pub theme_changed: Vec<String>,
}

def_struct!(
    #[derive(Debug, Clone, PartialEq)]
    Config {
        start_at_login: bool = true,
        status_item: bool = false,
        workspaces: WorkspaceNumber = DEFAULT_WS,
        workspace_displays: BTreeMap<WorkspaceNumber, NonEmpty<MonitorPattern>> = BTreeMap::new(),
        default_layout: LayoutKind = LayoutKind::Tiles,
        default_tiling: bool = true,
        follow_app_activation: bool = true,
        float_windows_without_fullscreen: bool = true,
        fullscreen_width: WindowWidth = WindowWidth::FULL,
        lone_window_width: Option<WindowWidth> = None,
        accordion: Accordion = Accordion::default(),
        gaps: Gaps = Gaps::default(),
        gary_insets: GaryInsets = GaryInsets::default(),
        gary_palette: GaryPalette = GaryPalette::default(),
        displays: Vec<DisplayOverride> = Vec::new(),
        borders: Borders = Borders::default(),
        border_specs: ThemeTable = ThemeTable::default(),
        themes: Themes = Themes::default(),
        theme: ThemeSelection = ThemeSelection::default(),
        animations: Animations = Animations::default(),
        drag: Drag = Drag::default(),
        swipe: Swipe = Swipe::default(),
        hooks: Hooks = Hooks::default(),
        triggers: Triggers = Triggers::default(),
        rules: Vec<WindowRule> = Vec::new(),
        modes: BTreeMap<String, Mode> = BTreeMap::new(),
        warnings: Vec<ConfigWarning> = Vec::new(),
    }
);

static SHIPPED: LazyLock<Config> = LazyLock::new(|| {
    #[expect(clippy::expect_used, reason = "shipped config is pinned by test")]
    Config::parse(DEFAULT_TOML).expect("the shipped config parses")
});

pub fn default_config_path(home: &Path) -> PathBuf {
    home.join(".config").join("gary").join("wm.toml")
}

fn win_width(t: &mut Table<'_>, k: &str) -> Result<Option<WindowWidth>, ConfigError> {
    t.double(k)?
        .map(|w| WindowWidth::new(w).ok_or_else(|| t.err(k, "must be 0.1 to 1")))
        .transpose()
}

impl Config {
    pub fn shipped() -> &'static Config {
        &SHIPPED
    }
    pub fn lone_window_share(&self) -> WindowWidth {
        self.lone_window_width.unwrap_or(self.fullscreen_width)
    }
    pub fn load(path: &Path) -> Result<Config, ConfigError> {
        let s = std::fs::read_to_string(path)
            .map_err(|e| ConfigError::new(format!("can't read {}: {e}", path.display())))?;
        let env = path
            .parent()
            .map(GaryEnv::load_from_dir)
            .unwrap_or_default();
        Self::parse_with_gary(s.strip_prefix('\u{feff}').unwrap_or(&s), &env)
    }
    #[must_use]
    pub fn requires_retrack(&self, prev: &Config) -> bool {
        self.workspaces != prev.workspaces
            || self.workspace_displays != prev.workspace_displays
            || self.default_layout != prev.default_layout
            || self.default_tiling != prev.default_tiling
            || self.float_windows_without_fullscreen != prev.float_windows_without_fullscreen
            || self.fullscreen_width != prev.fullscreen_width
            || self.lone_window_width != prev.lone_window_width
            || self.accordion != prev.accordion
            || self.rules != prev.rules
    }
    #[must_use]
    pub fn requires_refit(&self, prev: &Config) -> bool {
        self.gaps != prev.gaps
            || self.gary_insets != prev.gary_insets
            || self.displays != prev.displays
    }
    #[must_use]
    pub fn requires_window_update(&self, prev: &Config) -> bool {
        self.requires_retrack(prev) || self.requires_refit(prev)
    }
    pub fn parse(toml: &str) -> Result<Config, ConfigError> {
        Self::parse_with_gary(toml, &GaryEnv::default())
    }
    pub fn parse_with_gary(toml: &str, env: &GaryEnv) -> Result<Config, ConfigError> {
        let root = reader::parse_root(toml)?;
        let sink = RefCell::new(Vec::new());
        let mut t = Table::root(toml, root.get_ref(), &sink);
        let mut c = Self::read(&mut t, env)?;
        c.warnings = sink.into_inner();
        Ok(c)
    }
    fn read(t: &mut Table<'_>, env: &GaryEnv) -> Result<Config, ConfigError> {
        macro_rules! opt {
            ($k:literal, $m:ident, $d:expr) => {
                if let Some(v) = t.$m($k)? {
                    $d = v;
                }
            };
        }
        macro_rules! sec {
            ($k:literal, $s:ident => $body:expr) => {
                if let Some(mut $s) = t.sub($k, false)? {
                    $body;
                    $s.done()?;
                }
            };
        }
        macro_rules! sub {
            ($k:literal, $s:ident => $body:expr) => {
                if let Some(mut $s) = t.sub($k, false)? {
                    $body;
                }
            };
        }
        let mut c = Config {
            gary_insets: env.insets.clone(),
            gary_palette: env.palette.clone(),
            ..Config::default()
        };
        opt!("start-at-login", bool, c.start_at_login);
        opt!("status-item", bool, c.status_item);
        if let Some(w) = t.int("workspaces")? {
            let n = u64::try_from(w).ok().and_then(WorkspaceNumber::new);
            c.workspaces = n.ok_or_else(|| t.err("workspaces", "must be at least 1"))?;
            if c.workspaces.get() > MAX_WORKSPACES {
                return Err(t.err("workspaces", format!("must be at most {MAX_WORKSPACES}")));
            }
        }
        c.read_ws_displays(t)?;
        opt!("default-layout", choice, c.default_layout);
        opt!("default-tiling", bool, c.default_tiling);
        opt!("follow-app-activation", bool, c.follow_app_activation);
        opt!(
            "float-windows-without-fullscreen",
            bool,
            c.float_windows_without_fullscreen
        );
        c.fullscreen_width = win_width(t, "fullscreen-width")?.unwrap_or(c.fullscreen_width);
        c.lone_window_width = win_width(t, "lone-window-width")?;
        sec!("accordion", s => {
            c.accordion.padding = s.int("padding")?.unwrap_or(c.accordion.padding);
            if c.accordion.padding < 0 {
                let p = c.accordion.padding;
                let m = format!("should be 0 or more; still read as {p}");
                s.warn("padding", m, Some(ConfigFix::new(p.to_string(), "0")));
            }
            c.accordion.orientation = s.choice("orientation")?.unwrap_or(c.accordion.orientation);
        });
        sub!("gaps", s => c.gaps = c.gaps.applying(&GapsPatch::read(&mut s, env)?));
        sub!("display", d => for pat in d.keys() {
            if let Some(mut s) = d.sub(&pat, true)? { c.displays.push(DisplayOverride::read(&pat, &mut s, env)?); }
        });
        sub!("borders", s => c.borders = Borders::read(&mut s, &mut c.border_specs, env)?);
        sub!("themes", s => c.themes = Themes::read(&mut s, env)?);
        sub!("theme", s => c.theme = ThemeSelection::read(&mut s, &c.themes)?);
        sec!("animations", s => {
            c.animations.enabled = s.bool("enabled")?.unwrap_or(c.animations.enabled);
            if let Some(ms) = s.int("duration-ms")? {
                let dur = u16::try_from(ms).ok().and_then(AnimationDuration::from_ms);
                c.animations.duration = dur.ok_or_else(|| s.err("duration-ms", "must be 0 to 1000"))?;
            }
        });
        sec!("drag", s => c.drag.placeholders = s.bool("placeholders")?.unwrap_or(true));
        sub!("swipe", s => c.swipe = Swipe::read(&mut s)?);
        sec!("hooks", s => {
            macro_rules! hk { ($($f:ident = $k:literal),+) => { $(c.hooks.$f = s.commands($k, true)?.unwrap_or_default();)+ }; }
            hk!(
                startup = "startup", workspace_changing = "workspace-changing",
                workspace_changed = "workspace-changed", focus_changed = "focus-changed",
                focused_display_changed = "focused-display-changed", mode_changed = "mode-changed",
                display_changed = "display-changed", theme_changed = "theme-changed"
            );
        });
        sub!("triggers", s => c.triggers = Triggers::read(&mut s)?);
        for mut r in t.tables("rules")?.unwrap_or_default() {
            c.rules.extend(WindowRule::read(&mut r)?);
        }
        sub!("mode", mt => {
            let mut seen = BTreeMap::new();
            for name in mt.keys() {
                if let Some(mut s) = mt.sub(&name, true)? {
                    let mode = Mode::read(&mut s)?;
                    let k = seen.entry(text::nfc(&name).into_owned()).or_insert(name).clone();
                    c.modes.insert(k, mode);
                }
            }
        });
        t.done()?;
        Ok(c)
    }
    fn read_ws_displays(&mut self, t: &mut Table<'_>) -> Result<(), ConfigError> {
        let Some(mut a) = t.sub("workspace-to-display", false)? else {
            return Ok(());
        };
        let mut items = Vec::new();
        for key in a.keys() {
            let n = key
                .parse::<u64>()
                .ok()
                .and_then(WorkspaceNumber::new)
                .filter(|&n| n <= self.workspaces);
            let Some(n) = n else {
                let m = format!(
                    "'{key}' is not a workspace number from 1 to {}",
                    self.workspaces
                );
                return Err(a.err(&key, m));
            };
            items.push((n, key));
        }
        for (n, key) in &items {
            let pats = a.strings(key, true)?.unwrap_or_default();
            if pats.is_empty() || pats.iter().any(String::is_empty) {
                return Err(a.err(key, "a display pattern can't be empty"));
            }
            let win = items.iter().rfind(|(m, _)| m == n).map_or("", |(_, k)| k);
            if win != key {
                a.warn(
                    key,
                    format!("ignored: workspace {n} is set again by '{win}'"),
                    None,
                );
                continue;
            }
            let plain = n.to_string();
            if plain != *key {
                let only = items.iter().filter(|(m, _)| m == n).count() == 1;
                let fix = only.then(|| ConfigFix::new(key, &plain));
                a.warn(
                    key,
                    format!("'{key}' is workspace {n}; write it as '{plain}'"),
                    fix,
                );
            }
            let ps = pats.iter().map(|s| MonitorPattern::new(s)).collect();
            if let Some(ps) = NonEmpty::new(ps) {
                self.workspace_displays.insert(*n, ps);
            }
        }
        a.done()?;
        Ok(())
    }
}

pub fn write_default_if_missing(path: &Path) {
    if std::fs::symlink_metadata(path).is_ok() {
        return;
    }
    if let Some(p) = path.parent() {
        drop(std::fs::create_dir_all(p));
    }
    let name = path
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    let staged = path.with_file_name(format!(".{name}.gary-wm-default"));
    if std::fs::write(&staged, format!("{DEFAULT_TOML}\n"))
        .and_then(|()| std::fs::rename(&staged, path))
        .is_err()
    {
        drop(std::fs::remove_file(&staged));
    }
}
