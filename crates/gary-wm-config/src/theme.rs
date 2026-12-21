use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use gary_wm_types::swift::text;

use crate::config::non_negative_width;
use crate::gary::{GaryEnv, GaryPalette, is_palette_key, parse_gary_color, parse_opacity};
use crate::reader::Table;
use crate::{Color, ConfigError, NonNegativeWidth};

const ACCENT: &str = "accent";

/// Validated ASCII palette key for `'gary:<key>'` color references.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GaryKey {
    bytes: [u8; Self::MAX_LEN],
    len: u8,
}

impl GaryKey {
    pub const MAX_LEN: usize = 48;

    #[must_use]
    pub fn new(key: &str) -> Option<Self> {
        let raw = key.as_bytes();
        if raw.is_empty() || raw.len() > Self::MAX_LEN || !is_palette_key(key) {
            return None;
        }
        let mut bytes = [0u8; Self::MAX_LEN];
        bytes.get_mut(..raw.len())?.copy_from_slice(raw);
        let len = u8::try_from(raw.len()).ok()?;
        Some(Self { bytes, len })
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        self.bytes
            .get(..usize::from(self.len))
            .and_then(|s| std::str::from_utf8(s).ok())
            .unwrap_or("")
    }
}

impl fmt::Display for GaryKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl fmt::Debug for GaryKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("GaryKey").field(&self.as_str()).finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ColorSpec {
    Fixed(Color),
    Accent { alpha: f64 },
    Gary { key: GaryKey, alpha: Option<f64> },
}
impl ColorSpec {
    pub fn parse(text: &str) -> Result<Self, ConfigError> {
        if let Some(r) = parse_gary_color(text)? {
            let key = GaryKey::new(r.key).ok_or_else(|| {
                ConfigError::new(format!(
                    "'{text}' is not a Gary palette colour, expected 'gary:<key>' or 'gary:<key>/<opacity>'"
                ))
            })?;
            return Ok(Self::Gary {
                key,
                alpha: r.alpha,
            });
        }
        let bad = || {
            let m = format!(
                "'{text}' is not a colour, expected '#rrggbb', '#rrggbbaa', 'accent' or 'accent/<opacity>'"
            );
            ConfigError::new(m)
        };
        if text.starts_with('#') {
            return Color::from_hex(text).map(Self::Fixed).map_err(|_| bad());
        }
        if text == ACCENT {
            return Ok(Self::Accent { alpha: 1.0 });
        }
        let w = text.strip_prefix("accent/").ok_or_else(bad)?;
        if let Some(alpha) = parse_opacity(w) {
            return Ok(Self::Accent { alpha });
        }
        let m =
            format!("'{text}' is not a colour: the accent's opacity must be a number from 0 to 1");
        Err(ConfigError::new(m))
    }

    #[must_use]
    pub fn resolve_with(&self, accent: Color, palette: &GaryPalette) -> Option<Color> {
        match *self {
            Self::Fixed(c) => Some(c),
            Self::Accent { alpha } => Some(Color { alpha, ..accent }),
            Self::Gary { key, alpha } => palette.color(key.as_str()).map(|c| with_alpha(c, alpha)),
        }
    }

    #[must_use]
    pub fn resolve(&self, accent: Color) -> Color {
        match *self {
            Self::Fixed(c) => c,
            Self::Accent { alpha } => Color { alpha, ..accent },
            Self::Gary { key, alpha } => {
                let base = GaryPalette::default().color(key.as_str()).unwrap_or(accent);
                with_alpha(base, alpha)
            }
        }
    }
}

const fn with_alpha(color: Color, alpha: Option<f64>) -> Color {
    match alpha {
        Some(a) => Color { alpha: a, ..color },
        None => color,
    }
}
impl fmt::Display for ColorSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Fixed(c) => f.write_str(&hex(c)),
            Self::Accent { alpha: 1.0 } => f.write_str(ACCENT),
            Self::Accent { alpha } => write!(f, "{ACCENT}/{alpha}"),
            Self::Gary { key, alpha: None } => write!(f, "gary:{key}"),
            Self::Gary {
                key,
                alpha: Some(alpha),
            } => write!(f, "gary:{key}/{alpha}"),
        }
    }
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "clamped 0..=255"
)]
pub fn hex(c: Color) -> String {
    let b = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!(
        "#{:02x}{:02x}{:02x}{:02x}",
        b(c.red),
        b(c.green),
        b(c.blue),
        b(c.alpha)
    )
}

macro_rules! theme_fields {
    ($($var:ident => ($field:ident, $name:literal, $ty:ty)),+ $(,)?) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum ThemeKey { $($var,)+ }
        impl ThemeKey {
            pub const ALL: [Self; 4] = [$(Self::$var,)+];
            pub const fn name(self) -> &'static str { match self { $(Self::$var => $name,)+ } }
            pub fn from_name(name: &str) -> Option<Self> { Self::ALL.into_iter().find(|k| k.name() == name) }
        }
        impl fmt::Display for ThemeKey {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str(self.name()) }
        }
        #[derive(Debug, Clone, Copy, PartialEq)]
        pub enum ThemeSetting { $($var($ty),)+ }
        impl ThemeSetting {
            pub const fn key(self) -> ThemeKey { match self { $(Self::$var(_) => ThemeKey::$var,)+ } }
        }
        #[derive(Debug, Clone, Copy, PartialEq, Default)]
        pub struct ThemeTable { $(pub $field: Option<$ty>,)+ }
        impl ThemeTable {
            pub fn get(&self, key: ThemeKey) -> Option<ThemeSetting> {
                match key { $(ThemeKey::$var => self.$field.map(ThemeSetting::$var),)+ }
            }
            pub const fn set(&mut self, s: ThemeSetting) {
                match s { $(ThemeSetting::$var(v) => self.$field = Some(v),)+ }
            }
            pub fn unset(&mut self, key: ThemeKey) -> bool {
                match key { $(ThemeKey::$var => self.$field.take().is_some(),)+ }
            }
            pub const fn is_empty(&self) -> bool { $(self.$field.is_none())&&+ }
            pub fn settings(&self) -> impl Iterator<Item = ThemeSetting> + '_ {
                ThemeKey::ALL.into_iter().filter_map(|k| self.get(k))
            }
        }
    };
}
theme_fields! {
    ActiveColor => (active_color, "active-color", ColorSpec),
    InactiveColor => (inactive_color, "inactive-color", ColorSpec),
    Width => (width, "width", NonNegativeWidth),
    ActiveWidth => (active_width, "active-width", NonNegativeWidth),
}

impl ThemeKey {
    pub fn parse(self, input: &str) -> Result<ThemeSetting, ConfigError> {
        let n = self.name();
        let w = || {
            let v = text::trimming(input, text::CharacterSet::WhitespacesAndNewlines)
                .parse::<f64>()
                .map_err(|_| ConfigError::at(n, crate::WIDTH_ERROR))?;
            NonNegativeWidth::checked(v).map_err(|m| ConfigError::at(n, m))
        };
        let c = || ColorSpec::parse(input).map_err(|e| ConfigError::at(n, e.message));
        Ok(match self {
            Self::ActiveColor => ThemeSetting::ActiveColor(c()?),
            Self::InactiveColor => ThemeSetting::InactiveColor(c()?),
            Self::Width => ThemeSetting::Width(w()?),
            Self::ActiveWidth => ThemeSetting::ActiveWidth(w()?),
        })
    }
}
impl fmt::Display for ThemeSetting {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ActiveColor(s) | Self::InactiveColor(s) => s.fmt(f),
            Self::Width(w) | Self::ActiveWidth(w) => {
                f.write_str(&crate::types::config_number(w.get()))
            }
        }
    }
}
impl ThemeTable {
    fn read(t: &mut Table<'_>, env: &GaryEnv) -> Result<Self, ConfigError> {
        let out = Self {
            active_color: color_spec(t, "active-color", env)?,
            inactive_color: color_spec(t, "inactive-color", env)?,
            width: non_negative_width(t, "width")?,
            active_width: non_negative_width(t, "active-width")?,
        };
        t.done()?;
        Ok(out)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ThemeName(String);
impl ThemeName {
    pub const AUTO: &'static str = "auto";
    pub const RESERVED: [&'static str; 3] = [Self::AUTO, "set", "unset"];
    pub const OPTION: char = '-';
    pub fn new(name: impl Into<String>) -> Option<Self> {
        let s = name.into();
        let bad =
            s.is_empty() || Self::RESERVED.contains(&s.as_str()) || s.starts_with(Self::OPTION);
        (!bad).then_some(Self(s))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
impl fmt::Display for ThemeName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

fn color_spec(
    t: &mut Table<'_>,
    key: &str,
    env: &GaryEnv,
) -> Result<Option<ColorSpec>, ConfigError> {
    Ok(match border_color(t, key, env)? {
        (Some(c), _) => Some(ColorSpec::Fixed(c)),
        (None, spec) => spec,
    })
}

pub(crate) fn border_color(
    t: &mut Table<'_>,
    key: &str,
    env: &GaryEnv,
) -> Result<(Option<Color>, Option<ColorSpec>), ConfigError> {
    let Some(s) = t.string(key)? else {
        return Ok((None, None));
    };
    let spec = ColorSpec::parse(&s).map_err(|e| t.err(key, e.message))?;
    Ok(match spec {
        ColorSpec::Fixed(c) => (Some(c), None),
        ColorSpec::Accent { .. } => (None, Some(spec)),
        ColorSpec::Gary {
            key: gary_key,
            alpha,
        } => match env.palette.color(gary_key.as_str()) {
            Some(c) => (Some(with_alpha(c, alpha)), Some(spec)),
            None => {
                t.warn(
                    key,
                    format!("Gary palette has no '{gary_key}'; using default"),
                    None,
                );
                (None, None)
            }
        },
    })
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Themes {
    themes: BTreeMap<ThemeName, ThemeTable>,
}
impl Themes {
    pub const fn new(themes: BTreeMap<ThemeName, ThemeTable>) -> Self {
        Self { themes }
    }
    pub fn get(&self, name: &ThemeName) -> Option<&ThemeTable> {
        self.themes.get(name)
    }
    pub fn contains(&self, name: &ThemeName) -> bool {
        self.themes.contains_key(name)
    }
    pub fn names(&self) -> impl Iterator<Item = &ThemeName> {
        self.themes.keys()
    }
    pub fn listing(&self) -> String {
        if self.themes.is_empty() {
            return "no [themes] are defined".to_owned();
        }
        let names: Vec<_> = self.names().map(|n| format!("'{n}'")).collect();
        format!("themes: {}", names.join(", "))
    }
    pub(crate) fn read(t: &mut Table<'_>, env: &GaryEnv) -> Result<Self, ConfigError> {
        let (mut seen, mut themes) = (BTreeSet::new(), BTreeMap::new());
        for w in t.keys() {
            let Some(name) = ThemeName::new(w.clone()) else {
                let msg = if w.is_empty() {
                    "a theme needs a name".to_owned()
                } else if w.starts_with(ThemeName::OPTION) {
                    format!("'{w}' is not a theme name: a name cannot start with '-'")
                } else {
                    format!("'{w}' is not a theme name: auto, set and unset are reserved")
                };
                return Err(t.err(&w, msg));
            };
            let canon = text::nfc(&w).into_owned();
            if !seen.contains(&canon)
                && let Some(mut s) = t.sub(&w, true)?
            {
                themes.insert(name, ThemeTable::read(&mut s, env)?);
                seen.insert(canon);
            }
        }
        t.done()?;
        Ok(Self::new(themes))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ThemeSelection {
    pub light: Option<ThemeName>,
    pub dark: Option<ThemeName>,
    pub high_contrast: Option<ThemeName>,
}
impl ThemeSelection {
    pub fn for_appearance(&self, dark: bool, increase_contrast: bool) -> Option<&ThemeName> {
        let base = if dark { &self.dark } else { &self.light };
        self.high_contrast
            .as_ref()
            .filter(|_| increase_contrast)
            .or(base.as_ref())
    }
    pub(crate) fn read(t: &mut Table<'_>, themes: &Themes) -> Result<Self, ConfigError> {
        let mut sel = Self::default();
        for (k, dst) in [
            ("light", &mut sel.light),
            ("dark", &mut sel.dark),
            ("high-contrast", &mut sel.high_contrast),
        ] {
            let Some(w) = t.string(k)? else { continue };
            match themes
                .names()
                .find(|n| text::equal(n.as_str(), &w))
                .cloned()
            {
                Some(name) => *dst = Some(name),
                None => {
                    let m = format!(
                        "there is no theme '{w}' ({}); using [borders]",
                        themes.listing()
                    );
                    t.warn(k, m, None);
                }
            }
        }
        t.done()?;
        Ok(sel)
    }
}
