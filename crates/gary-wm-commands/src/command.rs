use std::hash::{Hash, Hasher};
use std::num::NonZeroI64;
use std::ops::Deref;

use gary_wm_config::theme::{ThemeKey, ThemeName, ThemeSetting};
use gary_wm_config::triggers::{TriggerKey, TriggerName};
use gary_wm_types::swift::text;
use gary_wm_types::{ContainerOrientation, Direction, LayoutMode, Orientation, WindowId};

use crate::expected;
use crate::parse::{Format, Variable};
use crate::text::quote;

kw! {
    DisplayTarget { Prev = "prev", Next = "next" }
    FocusBoundaries { Workspace = "workspace", AllMonitorsOuterFrame = "all-monitors-outer-frame" }
    BoundariesAction {
        Stop = "stop", Fail = "fail",
        WrapAroundTheWorkspace = "wrap-around-the-workspace",
        WrapAroundAllMonitors = "wrap-around-all-monitors",
    }
    WorkspaceEdgeAction { Stop = "stop", Fail = "fail", WrapAroundTheWorkspace = "wrap-around-the-workspace" }
    MonitorTarget { Left = "left", Right = "right", Up = "up", Down = "down", Next = "next", Prev = "prev" }
    ResizeDimension { Smart = "smart", Width = "width", Height = "height" }
    LayoutName {
        Tiles = "tiles", Accordion = "accordion", Horizontal = "horizontal", Vertical = "vertical",
        Auto = "auto", HTiles = "h_tiles", VTiles = "v_tiles", HAccordion = "h_accordion",
        VAccordion = "v_accordion", Floating = "floating", Tiling = "tiling",
    }
    Toggle { On = "on", Off = "off", Toggle = "toggle" }
    EventName {
        Startup = "startup", WorkspaceChanging = "workspace-changing", WorkspaceChanged = "workspace-changed",
        FocusChanged = "focus-changed", FocusedDisplayChanged = "focused-display-changed",
        ModeChanged = "mode-changed", DisplayChanged = "display-changed", ThemeChanged = "theme-changed",
        Trigger = "trigger", Workspaces = "workspaces",
    }
}
kw! {
    copy
    Follow { Stay, Follow }
    ModeList { All, Current }
    FocusEdge { Workspace(WorkspaceEdgeAction), AllMonitorsOuterFrame(BoundariesAction) }
    Visibility { Visible, Hidden }
    Occupancy { Empty, Occupied }
    DisplayFocus { Focused, Unfocused }
}
kw! {
    ord
    WorkspaceTarget { Prev = "prev", Next = "next" }
    MonitorSpec { Focused = "focused", All = "all" }
    WorkspaceSpec { Focused = "focused", Visible = "visible" }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Ordinal(NonZeroI64);
impl Ordinal {
    pub const ONE: Self = match NonZeroI64::new(1) {
        Some(v) => Self(v),
        None => Self(NonZeroI64::MAX),
    };
    pub const MAX: Self = Self(NonZeroI64::MAX);
    pub const fn new(n: i64) -> Option<Self> {
        match NonZeroI64::new(n) {
            Some(v) if n > 0 => Some(Self(v)),
            _ => None,
        }
    }
    pub const fn get(self) -> i64 {
        self.0.get()
    }
}
pub(crate) fn swift_uint32(w: &str) -> Option<u32> {
    match w.strip_prefix('-') {
        Some(d) if !d.is_empty() && d.bytes().all(|b| b == b'0') => Some(0),
        Some(_) => None,
        None => w.parse().ok(),
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Command {
    Workspace(WorkspaceTarget),
    WorkspaceBackAndForth,
    MoveWindowToWorkspace {
        target: WorkspaceTarget,
        follow: Follow,
        window: Option<WindowId>,
    },
    MoveWindowToDisplay {
        target: DisplayTarget,
        follow: Follow,
        window: Option<WindowId>,
    },
    Focus {
        direction: Direction,
        edge: FocusEdge,
    },
    FocusMonitor(MonitorTarget),
    FocusMonitorNumber(Ordinal),
    Move(Direction),
    JoinWith(Direction),
    Resize {
        dimension: ResizeDimension,
        by: i64,
    },
    Layout {
        names: NonEmpty<LayoutName>,
        window: Option<WindowId>,
    },
    Fullscreen,
    FlattenWorkspaceTree,
    BalanceSizes,
    Retile,
    ClearMinimumSizes,
    Mode(ModeName),
    ReloadConfig,
    Enable(Toggle),
    ListWindows(WindowQuery),
    ListWorkspaces(WorkspaceQuery),
    ListMonitors(MonitorQuery),
    ListModes(ModeList),
    DebugState,
    ExecAndForget(ShellCommand),
    Theme(ThemeCommand),
    ListThemes {
        json: bool,
    },
    Subscribe(Subscription),
    Trigger(Trigger),
}
impl Command {
    pub const fn window(&self) -> Option<WindowId> {
        match self {
            Self::MoveWindowToWorkspace { window, .. }
            | Self::MoveWindowToDisplay { window, .. }
            | Self::Layout { window, .. } => *window,
            _ => None,
        }
    }
}
impl From<WorkspaceEdgeAction> for BoundariesAction {
    fn from(a: WorkspaceEdgeAction) -> Self {
        match a {
            WorkspaceEdgeAction::Stop => Self::Stop,
            WorkspaceEdgeAction::Fail => Self::Fail,
            WorkspaceEdgeAction::WrapAroundTheWorkspace => Self::WrapAroundTheWorkspace,
        }
    }
}
impl FocusEdge {
    pub const DEFAULT: Self = Self::Workspace(WorkspaceEdgeAction::Stop);
    pub const fn new(b: FocusBoundaries, a: BoundariesAction) -> Option<Self> {
        use {BoundariesAction as B, FocusBoundaries as F, WorkspaceEdgeAction as W};
        let w = match (b, a) {
            (F::AllMonitorsOuterFrame, a) => return Some(Self::AllMonitorsOuterFrame(a)),
            (F::Workspace, B::Stop) => W::Stop,
            (F::Workspace, B::Fail) => W::Fail,
            (F::Workspace, B::WrapAroundTheWorkspace) => W::WrapAroundTheWorkspace,
            (F::Workspace, B::WrapAroundAllMonitors) => return None,
        };
        Some(Self::Workspace(w))
    }
    pub const fn boundaries(self) -> FocusBoundaries {
        match self {
            Self::Workspace(_) => FocusBoundaries::Workspace,
            Self::AllMonitorsOuterFrame(_) => FocusBoundaries::AllMonitorsOuterFrame,
        }
    }
    pub fn action(self) -> BoundariesAction {
        match self {
            Self::Workspace(a) => a.into(),
            Self::AllMonitorsOuterFrame(a) => a,
        }
    }
}
impl Default for FocusEdge {
    fn default() -> Self {
        Self::DEFAULT
    }
}
impl MonitorTarget {
    pub const fn direction(self) -> Option<Direction> {
        match self {
            Self::Left => Some(Direction::Left),
            Self::Right => Some(Direction::Right),
            Self::Up => Some(Direction::Up),
            Self::Down => Some(Direction::Down),
            Self::Next | Self::Prev => None,
        }
    }
}
impl LayoutName {
    pub const fn mode(self) -> Option<LayoutMode> {
        match self {
            Self::Tiles | Self::HTiles | Self::VTiles => Some(LayoutMode::Tiles),
            Self::Accordion | Self::HAccordion | Self::VAccordion => Some(LayoutMode::Accordion),
            _ => None,
        }
    }
    pub const fn orientation(self) -> Option<ContainerOrientation> {
        use ContainerOrientation as C;
        match self {
            Self::Horizontal | Self::HTiles | Self::HAccordion => Some(C::Horizontal),
            Self::Vertical | Self::VTiles | Self::VAccordion => Some(C::Vertical),
            Self::Auto => Some(C::Auto),
            _ => None,
        }
    }
    pub fn describing(m: LayoutMode, o: ContainerOrientation, auto: Orientation) -> Vec<Self> {
        use {ContainerOrientation as C, LayoutMode as L, Orientation as O};
        let h = o == C::Horizontal || (o == C::Auto && auto == O::Horizontal);
        let mut out = match (m, h) {
            (L::Tiles, true) => vec![Self::Tiles, Self::Horizontal, Self::HTiles],
            (L::Tiles, false) => vec![Self::Tiles, Self::Vertical, Self::VTiles],
            (L::Accordion, true) => vec![Self::Accordion, Self::Horizontal, Self::HAccordion],
            (L::Accordion, false) => vec![Self::Accordion, Self::Vertical, Self::VAccordion],
        };
        if o == C::Auto {
            out.push(Self::Auto);
        }
        out
    }
}
pub fn next_layout<T: PartialEq + Copy>(names: &NonEmpty<T>, current: &[T]) -> T {
    let i = names.iter().rposition(|n| current.contains(n));
    i.map_or(*names.first(), |i| {
        names
            .get((i + 1) % names.len())
            .copied()
            .unwrap_or(*names.first())
    })
}
pub fn direction_from_word(w: &str) -> Option<Direction> {
    MonitorTarget::from_word(w).and_then(MonitorTarget::direction)
}
pub const fn direction_word(d: Direction) -> &'static str {
    match d {
        Direction::Left => "left",
        Direction::Right => "right",
        Direction::Up => "up",
        Direction::Down => "down",
    }
}
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NonEmpty<T>(Vec<T>);
impl<T> NonEmpty<T> {
    pub fn one(first: T) -> Self {
        Self(vec![first])
    }
    pub fn new(first: T, rest: impl IntoIterator<Item = T>) -> Self {
        let mut v = vec![first];
        v.extend(rest);
        Self(v)
    }
    pub fn from_vec(items: Vec<T>) -> Option<Self> {
        (!items.is_empty()).then_some(Self(items))
    }
    pub fn first(&self) -> &T {
        #[expect(
            clippy::expect_used,
            reason = "NonEmpty always holds at least one element"
        )]
        self.0.first().expect("non-empty")
    }
}
impl<T> Deref for NonEmpty<T> {
    type Target = [T];
    fn deref(&self) -> &[T] {
        &self.0
    }
}
impl Default for NonEmpty<MonitorSpec> {
    fn default() -> Self {
        Self::one(MonitorSpec::Focused)
    }
}
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ModeName(text::Key);
impl ModeName {
    pub fn new(name: impl Into<String>) -> Self {
        Self(text::Key::new(name))
    }
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ShellCommand(String);
impl ShellCommand {
    pub fn new(input: impl Into<String>) -> Option<Self> {
        let s = input.into();
        let first = s.chars().next()?;
        (!text::scalar_is_whitespace(first)).then_some(Self(s))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
display_fn! {
    Ordinal => |self, f| self.0.fmt(f);
    ModeName => |self, f| f.write_str(self.as_str());
    ShellCommand => |self, f| f.write_str(&self.0);
}
#[derive(Debug, Clone)]
pub enum ThemeCommand {
    Pin(ThemeName),
    Auto,
    Set(ThemeSetting),
    Unset(ThemeKey),
    UnsetAll,
    Query,
}
pub(crate) const JSON: &str = "--json";
impl ThemeCommand {
    pub(crate) fn parse(args: &[String]) -> Result<Option<Self>, String> {
        let k = |w: &str| {
            let all = ThemeKey::ALL.iter().map(|k| k.name());
            ThemeKey::from_name(w).ok_or_else(|| expected("theme key", w, all))
        };
        let a: Vec<&str> = args.iter().map(String::as_str).collect();
        Ok(match a.as_slice() {
            [JSON] => Some(Self::Query),
            [ThemeName::AUTO] => Some(Self::Auto),
            ["set"] => return Err("theme set needs a key and a value".into()),
            ["unset"] => return Err("theme unset needs a key or --all".into()),
            [name] => ThemeName::new(*name).map(Self::Pin),
            ["unset", "--all"] => Some(Self::UnsetAll),
            ["unset", key] => Some(Self::Unset(k(key)?)),
            ["set", key] => return Err(format!("theme set {} needs a value", k(key)?.name())),
            ["set", key, val] => Some(Self::Set(k(key)?.parse(val).map_err(|e| e.to_string())?)),
            _ => None,
        })
    }
    fn key(&self) -> (std::mem::Discriminant<Self>, String) {
        (std::mem::discriminant(self), format!("{self}"))
    }
}
display_fn! {
    ThemeCommand => |self, f| match self {
        Self::Pin(n) => write!(f, "theme {}", quote(n.as_str())),
        Self::Auto => write!(f, "theme {}", ThemeName::AUTO),
        Self::Set(s) => write!(f, "theme set {} {}", s.key(), quote(&s.to_string())),
        Self::Unset(k) => write!(f, "theme unset {k}"),
        Self::UnsetAll => f.write_str("theme unset --all"),
        Self::Query => write!(f, "theme {JSON}"),
    };
}
impl PartialEq for ThemeCommand {
    fn eq(&self, o: &Self) -> bool {
        self.key() == o.key()
    }
}
impl Eq for ThemeCommand {}
impl Hash for ThemeCommand {
    fn hash<H: Hasher>(&self, s: &mut H) {
        self.key().hash(s);
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Subscribed {
    All,
    Named(NonEmpty<EventName>),
}
impl Subscribed {
    pub fn covers(&self, event: EventName) -> bool {
        match self {
            Self::All => true,
            Self::Named(ev) => ev.contains(&event),
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Subscription {
    pub events: Subscribed,
    pub send_initial: bool,
}
impl Subscription {
    pub(crate) fn parse(args: &[String]) -> Result<Self, String> {
        let (mut all, mut send_initial, mut evs) = (false, true, Vec::new());
        for w in args {
            match w.as_str() {
                "--all" => all = true,
                "--no-send-initial" => send_initial = false,
                _ if text::has_prefix(w, "--") => return Err(format!("unknown flag '{w}'")),
                _ => {
                    let all = EventName::ALL.iter().map(|e| e.as_str());
                    evs.push(EventName::from_word(w).ok_or_else(|| expected("event", w, all))?);
                }
            }
        }
        let events = match NonEmpty::from_vec(evs) {
            None => Subscribed::All,
            Some(_) if all => return Err("--all and event names cannot be used together".into()),
            Some(e) => Subscribed::Named(e),
        };
        Ok(Self {
            events,
            send_initial,
        })
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Trigger {
    pub name: TriggerName,
    pub pairs: Vec<(TriggerKey, String)>,
}
impl Trigger {
    pub(crate) fn parse(args: &[String]) -> Result<Option<Self>, String> {
        let Some((name, pairs)) = args.split_first() else {
            return Ok(None);
        };
        let err = || format!("'{name}': {}", TriggerName::RULE);
        let name = TriggerName::new(name.as_str()).ok_or_else(err)?;
        let mut read: Vec<(TriggerKey, String)> = Vec::with_capacity(pairs.len());
        for w in pairs {
            let bad = || format!("'{w}' is not KEY=VALUE: {}", TriggerKey::RULE);
            let (k, v) = w.split_once('=').ok_or_else(bad)?;
            let k = TriggerKey::new(k).ok_or_else(bad)?;
            if read.iter().any(|(s, _)| s.same_variable(&k)) {
                return Err(format!("'{k}' names the same variable as an earlier key"));
            }
            read.push((k, v.to_owned()));
        }
        Ok(Some(Self { name, pairs: read }))
    }
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum WorkspaceFilter {
    #[default]
    Any,
    Only(NonEmpty<WorkspaceSpec>),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum WindowSelection {
    #[default]
    Any,
    Focused,
}
kw! {
    WorkspaceVariable {
        Workspace = "workspace", WorkspaceIsFocused = "workspace-is-focused",
        WorkspaceIsVisible = "workspace-is-visible", WorkspaceLayout = "workspace-layout",
        MonitorId = "monitor-id", MonitorName = "monitor-name", MonitorIsMain = "monitor-is-main",
    } => [Workspace]
    WindowVariable {
        WindowId = "window-id", WindowTitle = "window-title", WindowLayout = "window-layout",
        WindowParentContainerLayout = "window-parent-container-layout",
        WindowIsFloating = "window-is-floating", WindowIsFullscreen = "window-is-fullscreen",
        AppName = "app-name", AppBundleId = "app-bundle-id", AppPid = "app-pid",
        Workspace = "workspace", WorkspaceIsFocused = "workspace-is-focused",
        WorkspaceIsVisible = "workspace-is-visible", WorkspaceLayout = "workspace-layout",
        MonitorId = "monitor-id", MonitorName = "monitor-name", MonitorIsMain = "monitor-is-main",
    } => [WindowId, AppName, WindowTitle]
    MonitorVariable { MonitorId = "monitor-id", MonitorName = "monitor-name", MonitorIsMain = "monitor-is-main" } => [MonitorId, MonitorName]
}
macro_rules! map_from {
    ($($src:ident => $dst:ident { $($v:ident),+ };)+) => {$(
        impl From<$src> for $dst {
            fn from(v: $src) -> Self { match v { $($src::$v => Self::$v,)+ } }
        }
    )+};
}
map_from! {
    WorkspaceVariable => WindowVariable { Workspace, WorkspaceIsFocused, WorkspaceIsVisible, WorkspaceLayout, MonitorId, MonitorName, MonitorIsMain };
    MonitorVariable => WorkspaceVariable { MonitorId, MonitorName, MonitorIsMain };
}
type R<T> = Result<T, String>;
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct WorkspaceQuery {
    pub monitors: NonEmpty<MonitorSpec>,
    pub visibility: Option<Visibility>,
    pub occupancy: Option<Occupancy>,
    pub format: Format<WorkspaceVariable>,
}
impl WorkspaceQuery {
    pub(crate) fn parse(args: &[String]) -> R<Self> {
        use {MonitorSpec::*, Occupancy::*, Visibility::*};
        let (mut q, mut f) = (Self::default(), Flags(args));
        while let Some(flag) = f.next() {
            match flag {
                "--all" => q.monitors = NonEmpty::one(All),
                "--focused" => (q.monitors, q.visibility) = (NonEmpty::default(), Some(Visible)),
                "--monitor" => q.monitors = f.monitors()?,
                "--visible" => q.visibility = Some(f.yn(Visible, Hidden)),
                "--empty" => q.occupancy = Some(f.yn(Empty, Occupied)),
                "--format" => q.format = f.format()?,
                other => return Err(format!("unknown flag '{other}'")),
            }
        }
        Ok(q)
    }
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct WindowQuery {
    pub monitors: NonEmpty<MonitorSpec>,
    pub workspaces: WorkspaceFilter,
    pub windows: WindowSelection,
    pub app_bundle_id: Option<String>,
    pub format: Format<WindowVariable>,
}
impl WindowQuery {
    pub(crate) fn parse(args: &[String]) -> R<Self> {
        let (mut q, mut ws, mut f) = (Self::default(), Vec::new(), Flags(args));
        while let Some(flag) = f.next() {
            match flag {
                "--all" => q.monitors = NonEmpty::one(MonitorSpec::All),
                "--focused" => q.windows = WindowSelection::Focused,
                "--monitor" => q.monitors = f.monitors()?,
                "--workspace" => {
                    let d = "--workspace takes focused, visible or a number";
                    ws.extend_from_slice(&f.list("--workspace", WorkspaceSpec::from_word, d)?);
                }
                "--app-bundle-id" | "--app-id" => q.app_bundle_id = Some(f.val(flag)?.to_owned()),
                "--format" => q.format = f.format()?,
                other => return Err(format!("unknown flag '{other}'")),
            }
        }
        q.workspaces = NonEmpty::from_vec(ws).map_or(WorkspaceFilter::Any, WorkspaceFilter::Only);
        Ok(q)
    }
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct MonitorQuery {
    pub focus: Option<DisplayFocus>,
    pub format: Format<MonitorVariable>,
}
impl MonitorQuery {
    pub(crate) fn parse(args: &[String]) -> R<Self> {
        let (mut q, mut f) = (Self::default(), Flags(args));
        while let Some(flag) = f.next() {
            match flag {
                "--focused" => q.focus = Some(f.yn(DisplayFocus::Focused, DisplayFocus::Unfocused)),
                "--format" => q.format = f.format()?,
                other => return Err(format!("unknown flag '{other}'")),
            }
        }
        Ok(q)
    }
}
struct Flags<'a>(&'a [String]);
impl<'a> Flags<'a> {
    fn next(&mut self) -> Option<&'a str> {
        let (first, rest) = self.0.split_first()?;
        self.0 = rest;
        Some(first)
    }
    fn val(&mut self, flag: &str) -> R<&'a str> {
        self.next().ok_or_else(|| format!("{flag} needs a value"))
    }
    fn list<T>(&mut self, flag: &str, p: fn(&str) -> Option<T>, d: &str) -> R<NonEmpty<T>> {
        let s = self.0;
        let n = s
            .iter()
            .position(|w| text::has_prefix(w, "--"))
            .unwrap_or(s.len());
        let (vals, rest) = s.split_at(n);
        self.0 = rest;
        let mut out = Vec::with_capacity(n);
        for w in vals {
            out.push(p(w).ok_or_else(|| format!("{d}, not '{w}'"))?);
        }
        NonEmpty::from_vec(out).ok_or_else(|| format!("{flag} needs a value"))
    }
    fn yn<T>(&mut self, yes: T, no: T) -> T {
        let Some((w, rest)) = self.0.split_first() else {
            return yes;
        };
        if w == "yes" || w == "no" {
            self.0 = rest;
        }
        if w == "no" { no } else { yes }
    }
    fn monitors(&mut self) -> R<NonEmpty<MonitorSpec>> {
        let d = "--monitor takes focused, all or a display number";
        self.list("--monitor", MonitorSpec::from_word, d)
    }
    fn format<V: Variable>(&mut self) -> R<Format<V>> {
        Format::parse(self.val("--format")?).map_err(|e| e.to_string())
    }
}
