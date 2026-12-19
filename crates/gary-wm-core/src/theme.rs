use crate::chk;
use crate::effect::Reply;
use crate::invariant::InvariantViolation;
pub use gary_wm_commands::ThemeCommand;
use gary_wm_config::gary::GaryPalette;
use gary_wm_config::theme::{ColorSpec, ThemeKey, ThemeName, ThemeSelection, ThemeSetting, ThemeTable, Themes, hex};
use gary_wm_config::{BorderWidth, Borders, Color, NonNegativeWidth};
use gary_wm_types::swift::text;
use std::fmt;
use std::sync::Arc;

pub const NOTHING_TO_DO: &str = "nothing to do";

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AppearanceSample {
    pub dark: bool,
    pub accent: Color,
    pub increase_contrast: bool,
}
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ThemeConfig {
    pub borders: Borders,
    pub base: ThemeTable,
    pub themes: Themes,
    pub selection: ThemeSelection,
    pub gary_palette: GaryPalette,
}
#[derive(Debug, Clone, PartialEq)]
pub enum ThemeEvent {
    Launched(AppearanceSample),
    Config(Arc<ThemeConfig>),
    Appearance(AppearanceSample),
    Command(ThemeCommand),
    Shutdown,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    Appearance,
    Accent,
    Contrast,
    Command,
    Config,
}
impl Reason {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Appearance => "appearance",
            Self::Accent => "accent",
            Self::Contrast => "contrast",
            Self::Command => "command",
            Self::Config => "config",
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    Override,
    Pinned(ThemeName),
    Appearance(ThemeName),
    Borders,
}
impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Override => f.write_str("override"),
            Self::Pinned(n) | Self::Appearance(n) => write!(f, "theme:{n}"),
            Self::Borders => f.write_str("borders"),
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sources([Source; 4]);

impl Sources {
    const BORDERS: Self = Self([Source::Borders, Source::Borders, Source::Borders, Source::Borders]);
    const fn idx(key: ThemeKey) -> usize {
        match key {
            ThemeKey::ActiveColor => 0,
            ThemeKey::InactiveColor => 1,
            ThemeKey::Width => 2,
            ThemeKey::ActiveWidth => 3,
        }
    }
    pub const fn get(&self, key: ThemeKey) -> &Source {
        &self.0[Self::idx(key)]
    }
}
#[derive(Debug, Clone, PartialEq)]
pub struct Resolved {
    pub active_color: Color,
    pub inactive_color: Color,
    pub width: BorderWidth,
    pub active_width: Option<NonNegativeWidth>,
    pub name: Option<ThemeName>,
    pub sources: Sources,
}
impl Resolved {
    pub const fn plain(b: &Borders) -> Self {
        Self {
            active_color: b.active_color,
            inactive_color: b.inactive_color,
            width: b.width,
            active_width: b.active_width,
            name: None,
            sources: Sources::BORDERS,
        }
    }
    pub fn onto(&self, b: &Borders) -> Borders {
        Borders {
            width: self.width,
            active_width: self.active_width,
            active_color: self.active_color,
            inactive_color: self.inactive_color,
            ..b.clone()
        }
    }
    pub fn focused_width(&self) -> f64 {
        self.active_width.map_or(self.width.get(), NonNegativeWidth::get)
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reported {
    pub theme: Option<ThemeName>,
    pub appearance: &'static str,
    pub accent: String,
    pub active_color: String,
    pub inactive_color: String,
    pub width: String,
    pub active_width: String,
}
impl Reported {
    pub fn new(r: &Resolved, a: &AppearanceSample) -> Self {
        Self {
            theme: r.name.clone(),
            appearance: if a.dark { "dark" } else { "light" },
            accent: hex(a.accent),
            active_color: hex(r.active_color),
            inactive_color: hex(r.inactive_color),
            width: r.width.get().to_string(),
            active_width: r.focused_width().to_string(),
        }
    }
}
fn resolve_color(
    key: ThemeKey,
    spec: ColorSpec,
    accent: Color,
    palette: &GaryPalette,
    warnings: &mut Vec<String>,
) -> Color {
    if let Some(color) = spec.resolve_with(accent, palette) {
        return color;
    }
    if let ColorSpec::Gary { key: gary_key, .. } = spec {
        warnings.push(format!("theme: Gary palette has no '{gary_key}' for {}; using system accent", key.name()));
    }
    accent
}

fn resolve_with_warnings(
    cfg: &ThemeConfig,
    a: &AppearanceSample,
    pinned: Option<&ThemeName>,
    overrides: &ThemeTable,
) -> (Resolved, Vec<String>) {
    let pick = |n: Option<&ThemeName>| n.and_then(|n| Some((n.clone(), *cfg.themes.get(n)?)));
    let (pinned, selected) = (pick(pinned), pick(cfg.selection.for_appearance(a.dark, a.increase_contrast)));
    let layers = [
        Some((Source::Override, *overrides)),
        pinned.as_ref().map(|(n, t)| (Source::Pinned(n.clone()), *t)),
        selected.as_ref().map(|(n, t)| (Source::Appearance(n.clone()), *t)),
        Some((Source::Borders, cfg.base)),
    ];
    let mut r = Resolved::plain(&cfg.borders);
    let mut warnings = Vec::new();
    r.name = pinned.or(selected).map(|(n, _)| n);
    for key in ThemeKey::ALL {
        let Some((src, set)) = layers.iter().flatten().find_map(|(s, t)| Some((s.clone(), t.get(key)?))) else {
            continue;
        };
        r.sources.0[Sources::idx(key)] = src;
        match set {
            ThemeSetting::ActiveColor(c) => {
                r.active_color = resolve_color(key, c, a.accent, &cfg.gary_palette, &mut warnings);
            }
            ThemeSetting::InactiveColor(c) => {
                r.inactive_color = resolve_color(key, c, a.accent, &cfg.gary_palette, &mut warnings);
            }
            ThemeSetting::Width(v) => r.width = BorderWidth::new(v.get()).unwrap_or(r.width),
            ThemeSetting::ActiveWidth(v) => r.active_width = Some(v),
        }
    }
    (r, warnings)
}

pub fn resolve(
    cfg: &ThemeConfig,
    a: &AppearanceSample,
    pinned: Option<&ThemeName>,
    overrides: &ThemeTable,
) -> Resolved {
    resolve_with_warnings(cfg, a, pinned, overrides).0
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThemeChange {
    pub prev: Reported,
    pub now: Reported,
    pub reason: Reason,
}
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ThemeOutput {
    pub change: Option<ThemeChange>,
    pub reply: Option<Reply>,
    pub warnings: Vec<String>,
}
#[derive(Debug, Clone, PartialEq)]
pub struct Theming {
    config: Arc<ThemeConfig>,
    appearance: AppearanceSample,
    overrides: ThemeTable,
    resolved: Resolved,
    pinned: Option<ThemeName>,
}
#[derive(Debug, Clone, PartialEq)]
pub enum Theme {
    Unstarted(Option<Arc<ThemeConfig>>, Option<AppearanceSample>),
    Running(Box<Theming>),
    ShutDown,
}
impl Default for Theme {
    fn default() -> Self {
        Self::new()
    }
}
impl Theme {
    pub const fn new() -> Self {
        Self::Unstarted(None, None)
    }
    fn theming(&self) -> Option<&Theming> {
        match self {
            Self::Running(t) => Some(t),
            Self::Unstarted(..) | Self::ShutDown => None,
        }
    }
    pub fn resolved(&self) -> Option<&Resolved> {
        self.theming().map(|t| &t.resolved)
    }
    pub fn reported(&self) -> Option<Reported> {
        self.theming().map(|t| Reported::new(&t.resolved, &t.appearance))
    }
    pub fn pinned(&self) -> Option<&ThemeName> {
        self.theming().and_then(|t| t.pinned.as_ref())
    }
    pub fn is_dark(&self) -> Option<bool> {
        self.theming().map(|t| t.appearance.dark)
    }
    pub fn step(&mut self, event: ThemeEvent) -> ThemeOutput {
        let mut out = ThemeOutput::default();
        match std::mem::replace(self, Self::ShutDown) {
            Self::ShutDown => {
                out.reply = matches!(event, ThemeEvent::Command(_)).then(|| Reply::Error("quitting".into()));
            }
            Self::Unstarted(mut cfg, mut app) => match event {
                ThemeEvent::Shutdown => {}
                ThemeEvent::Command(_) => {
                    *self = Self::Unstarted(cfg, app);
                    out.reply = Some(Reply::Error("theme: starting; try again in a moment".into()));
                }
                ThemeEvent::Config(c) => {
                    cfg = Some(c);
                    *self = start_or_wait(cfg, app, &mut out);
                }
                ThemeEvent::Launched(s) | ThemeEvent::Appearance(s) => {
                    app = Some(s);
                    *self = start_or_wait(cfg, app, &mut out);
                }
            },
            Self::Running(mut t) => {
                let reported = Reported::new(&t.resolved, &t.appearance);
                let mut warn_palette = false;
                let reason = match event {
                    ThemeEvent::Shutdown => return out,
                    ThemeEvent::Launched(s) | ThemeEvent::Appearance(s) => {
                        let r = if t.appearance.dark != s.dark {
                            Reason::Appearance
                        } else if t.appearance.increase_contrast != s.increase_contrast {
                            Reason::Contrast
                        } else {
                            Reason::Accent
                        };
                        t.appearance = s;
                        r
                    }
                    ThemeEvent::Config(c) => {
                        t.pinned = t.pinned.take().and_then(|name| {
                            let kept = known(&c.themes, &name);
                            if kept.is_none() {
                                out.warnings.push(format!(
                                    "theme: pinned theme '{name}' no longer exists; following the appearance"
                                ));
                            }
                            kept
                        });
                        t.config = c;
                        warn_palette = true;
                        Reason::Config
                    }
                    ThemeEvent::Command(cmd) => {
                        let is_query = matches!(cmd, ThemeCommand::Query);
                        warn_palette = !is_query;
                        out.reply = Some(match cmd {
                            ThemeCommand::Pin(n) => match known(&t.config.themes, &n) {
                                Some(k) => {
                                    t.pinned = Some(k);
                                    Reply::Ok(String::new())
                                }
                                None => Reply::Error(format!("unknown theme '{n}' ({})", t.config.themes.listing())),
                            },
                            ThemeCommand::Auto => {
                                Reply::Ok(if t.pinned.take().is_some() { String::new() } else { NOTHING_TO_DO.into() })
                            }
                            ThemeCommand::Set(s) => {
                                t.overrides.set(s);
                                Reply::Ok(String::new())
                            }
                            ThemeCommand::Unset(k) => {
                                Reply::Ok(if t.overrides.unset(k) { String::new() } else { NOTHING_TO_DO.into() })
                            }
                            ThemeCommand::UnsetAll => {
                                if t.overrides.is_empty() {
                                    Reply::Ok(NOTHING_TO_DO.into())
                                } else {
                                    t.overrides = ThemeTable::default();
                                    Reply::Ok(String::new())
                                }
                            }
                            ThemeCommand::Query => {
                                Reply::Ok(query_json(t.pinned.as_ref(), &t.appearance, &t.overrides, &t.resolved))
                            }
                        });
                        Reason::Command
                    }
                };
                let (resolved, palette_warnings) =
                    resolve_with_warnings(&t.config, &t.appearance, t.pinned.as_ref(), &t.overrides);
                if warn_palette {
                    out.warnings.extend(palette_warnings);
                }
                t.resolved = resolved;
                let now = Reported::new(&t.resolved, &t.appearance);
                out.change = (reported != now).then_some(ThemeChange { prev: reported, now, reason });
                *self = Self::Running(t);
            }
        }
        out
    }
    pub fn check_invariants(&self) -> Result<(), InvariantViolation> {
        let Some(t) = self.theming() else { return Ok(()) };
        chk!(
            t.resolved == resolve(&t.config, &t.appearance, t.pinned.as_ref(), &t.overrides)
                && t.pinned.as_ref().is_none_or(|n| t.config.themes.contains(n))
                && [t.overrides.width, t.overrides.active_width].into_iter().flatten().all(|w| w.get().is_finite()),
            "theme::Theme",
            "invariant"
        );
        Ok(())
    }
}
fn start_or_wait(cfg: Option<Arc<ThemeConfig>>, app: Option<AppearanceSample>, out: &mut ThemeOutput) -> Theme {
    match (cfg, app) {
        (Some(config), Some(appearance)) => {
            let plain = Reported::new(&Resolved::plain(&config.borders), &appearance);
            let (resolved, warnings) = resolve_with_warnings(&config, &appearance, None, &ThemeTable::default());
            out.warnings.extend(warnings);
            let now = Reported::new(&resolved, &appearance);
            out.change = (plain != now).then_some(ThemeChange { prev: plain, now, reason: Reason::Config });
            Theme::Running(Box::new(Theming {
                config,
                appearance,
                overrides: ThemeTable::default(),
                resolved,
                pinned: None,
            }))
        }
        (cfg, app) => Theme::Unstarted(cfg, app),
    }
}
fn known(themes: &Themes, name: &ThemeName) -> Option<ThemeName> {
    themes.names().find(|k| text::equal(k.as_str(), name.as_str())).cloned()
}
fn push_json_f64(out: &mut String, v: f64) {
    match crate::recovery::json_number(v) {
        Some(n) => out.push_str(&n.to_string()),
        None => out.push_str("null"),
    }
}
fn query_json(pinned: Option<&ThemeName>, a: &AppearanceSample, overrides: &ThemeTable, r: &Resolved) -> String {
    use crate::recovery::push_json_str;
    let mut o = String::from("{\"theme\":");
    match &r.name {
        Some(n) => push_json_str(&mut o, n.as_str()),
        None => o.push_str("null"),
    }
    for (k, v) in [
        (",\"selection\":", pinned.map_or(ThemeName::AUTO, ThemeName::as_str)),
        (",\"appearance\":", if a.dark { "dark" } else { "light" }),
    ] {
        o.push_str(k);
        push_json_str(&mut o, v);
    }
    o.push_str(&format!(",\"increase-contrast\":{},\"accent\":", a.increase_contrast));
    push_json_str(&mut o, &hex(a.accent));
    o.push_str(",\"resolved\":{\"active-color\":");
    push_json_str(&mut o, &hex(r.active_color));
    o.push_str(",\"inactive-color\":");
    push_json_str(&mut o, &hex(r.inactive_color));
    for (k, v) in [(",\"width\":", r.width.get()), (",\"active-width\":", r.focused_width())] {
        o.push_str(k);
        push_json_f64(&mut o, v);
    }
    o.push_str("},\"overrides\":{");
    for (i, s) in overrides.settings().enumerate() {
        if i > 0 {
            o.push(',');
        }
        push_json_str(&mut o, s.key().name());
        o.push(':');
        match s {
            ThemeSetting::ActiveColor(_) | ThemeSetting::InactiveColor(_) => push_json_str(&mut o, &s.to_string()),
            ThemeSetting::Width(w) | ThemeSetting::ActiveWidth(w) => push_json_f64(&mut o, w.get()),
        }
    }
    o.push_str("},\"sources\":{");
    for (i, k) in ThemeKey::ALL.into_iter().enumerate() {
        if i > 0 {
            o.push(',');
        }
        push_json_str(&mut o, k.name());
        o.push(':');
        push_json_str(&mut o, &r.sources.get(k).to_string());
    }
    o.push_str("}}");
    o
}
