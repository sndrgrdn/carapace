use std::collections::BTreeMap;
use std::path::Path;

use crate::{Color, ConfigError};

pub const DEFAULT_BAR_HEIGHT: i64 = 32;
pub const MAX_BAR_HEIGHT: u16 = 10_000;
pub const PALETTE_FILE: &str = "palette.toml";
pub const THEME_FILE: &str = "theme.json";
pub const INSETS_FILE: &str = "insets.json";

/// Reserved edge insets in points published by Gary for a single display.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ScreenInsets {
    pub top: i64,
    pub bottom: i64,
    pub left: i64,
    pub right: i64,
}

impl ScreenInsets {
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.top <= 0 && self.bottom <= 0 && self.left <= 0 && self.right <= 0
    }
}

/// Live per-display reserved edge insets loaded from `~/.config/gary/insets.json`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GaryInsets {
    pub pid: Option<u32>,
    pub displays: BTreeMap<String, ScreenInsets>,
}

impl GaryInsets {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.displays.is_empty()
    }

    /// Resolves reserved insets for a display by `cg-<id>`, then `uuid`, then wildcard `"*"`.
    #[must_use]
    pub fn for_display(&self, cg_id: u32, uuid: &str) -> ScreenInsets {
        if let Some(&v) = self.displays.get(&format!("cg-{cg_id}")) {
            return v;
        }
        if !uuid.is_empty()
            && let Some(&v) = self.displays.get(uuid)
        {
            return v;
        }
        self.displays.get("*").copied().unwrap_or_default()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GaryMode {
    #[default]
    Dark,
    Light,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct GaryPalette {
    pub mode: GaryMode,
    pub colors: BTreeMap<String, Color>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct GaryEnv {
    pub palette: GaryPalette,
    pub bar_height: i64,
    pub insets: GaryInsets,
}

impl Default for GaryEnv {
    fn default() -> Self {
        Self {
            palette: GaryPalette::default(),
            bar_height: DEFAULT_BAR_HEIGHT,
            insets: GaryInsets::default(),
        }
    }
}

impl GaryEnv {
    #[must_use]
    pub fn load_from_dir(dir: &Path) -> Self {
        let palette = std::fs::read_to_string(dir.join(PALETTE_FILE))
            .ok()
            .map(|s| GaryPalette::parse(&s))
            .unwrap_or_default();
        let bar_height = std::fs::read_to_string(dir.join(THEME_FILE))
            .ok()
            .and_then(|s| parse_bar_height(&s))
            .unwrap_or(DEFAULT_BAR_HEIGHT);
        let insets = std::fs::read_to_string(dir.join(INSETS_FILE))
            .ok()
            .and_then(|s| parse_insets(&s))
            .unwrap_or_default();
        Self {
            palette,
            bar_height,
            insets,
        }
    }
}

impl GaryPalette {
    #[must_use]
    pub fn parse(text: &str) -> Self {
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let mut explicit_mode = None;
        let mut colors = BTreeMap::new();
        for raw in text.lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((key, value)) = parse_entry(line) else {
                continue;
            };
            if key == "mode" {
                match value {
                    "light" => explicit_mode = Some(GaryMode::Light),
                    "dark" => explicit_mode = Some(GaryMode::Dark),
                    _ => {}
                }
                continue;
            }
            if let Some(color) = parse_hex(value) {
                colors.insert(key.to_owned(), color);
            }
        }
        let mode = explicit_mode.unwrap_or_else(|| {
            colors.get("background").map_or(GaryMode::Dark, |bg| {
                if is_light(*bg) {
                    GaryMode::Light
                } else {
                    GaryMode::Dark
                }
            })
        });
        Self { mode, colors }
    }

    #[must_use]
    pub fn color(&self, key: &str) -> Option<Color> {
        if let Some(&c) = self.colors.get(key) {
            return Some(c);
        }
        let alias = match key {
            "accent" => self.colors.get("color4"),
            "muted" => self
                .colors
                .get("color8")
                .or_else(|| self.colors.get("dark_foreground")),
            "dark_foreground" => self.colors.get("color8"),
            "background" | "lighter_background" | "black" => self.colors.get("color0"),
            "foreground" | "white" => self.colors.get("color7"),
            "bright_foreground" => self.colors.get("color15"),
            "red" => self.colors.get("color1"),
            "green" => self.colors.get("color2"),
            "yellow" => self.colors.get("color3"),
            "blue" => self.colors.get("color4"),
            "magenta" => self.colors.get("color5"),
            "cyan" => self.colors.get("color6"),
            _ => None,
        };
        if let Some(&c) = alias {
            return Some(c);
        }
        builtin_color(self.mode, key)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GaryColorRef<'a> {
    pub key: &'a str,
    pub alpha: Option<f64>,
}

pub fn parse_gary_color(text: &str) -> Result<Option<GaryColorRef<'_>>, ConfigError> {
    let Some(rest) = text.strip_prefix("gary:") else {
        return Ok(None);
    };
    let (key, opacity) = match rest.split_once('/') {
        Some((k, o)) => (k, Some(o)),
        None => (rest, None),
    };
    if key.is_empty() || !is_palette_key(key) {
        return Err(ConfigError::new(format!(
            "'{text}' is not a Gary palette colour, expected 'gary:<key>' or 'gary:<key>/<opacity>'"
        )));
    }
    let alpha = match opacity {
        None => None,
        Some(w) => {
            let u = w.strip_prefix('-').unwrap_or(w);
            let (hi, lo) = u.split_once('.').unwrap_or((u, "0"));
            let dig = |p: &str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit());
            if dig(hi)
                && dig(lo)
                && let Ok(a) = w.parse::<f64>()
                && (0.0..=1.0).contains(&a)
            {
                Some(a + 0.0)
            } else {
                return Err(ConfigError::new(format!(
                    "'{text}' is not a colour: the opacity must be a number from 0 to 1"
                )));
            }
        }
    };
    Ok(Some(GaryColorRef { key, alpha }))
}

#[must_use]
pub fn parse_gary_bar_expr(text: &str) -> Option<i64> {
    if text == "gary-bar" {
        return Some(0);
    }
    if let Some(rest) = text.strip_prefix("gary-bar+") {
        return (!rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
            .then(|| rest.parse::<i64>().ok())
            .flatten();
    }
    if let Some(rest) = text.strip_prefix("gary-bar-") {
        return (!rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
            .then(|| rest.parse::<i64>().ok().and_then(i64::checked_neg))
            .flatten();
    }
    None
}

#[must_use]
pub fn parse_bar_height(json: &str) -> Option<i64> {
    let value: serde_json::Value = serde_json::from_str(json).ok()?;
    let height = value.get("bar")?.get("height")?.as_f64()?;
    if !height.is_finite() || height < 0.0 || height > f64::from(MAX_BAR_HEIGHT) {
        return None;
    }
    #[expect(
        clippy::cast_possible_truncation,
        reason = "bounded to 0..=MAX_BAR_HEIGHT"
    )]
    Some(height.round() as i64)
}

fn parse_inset_edge(obj: &serde_json::Map<String, serde_json::Value>, key: &str) -> i64 {
    let Some(val) = obj.get(key).and_then(serde_json::Value::as_f64) else {
        return 0;
    };
    if !val.is_finite() || val <= 0.0 || val > f64::from(MAX_BAR_HEIGHT) {
        return 0;
    }
    #[expect(
        clippy::cast_possible_truncation,
        reason = "bounded to 0..=MAX_BAR_HEIGHT"
    )]
    {
        val.round() as i64
    }
}

/// Parses `~/.config/gary/insets.json` into live per-display reserved edge insets.
#[must_use]
pub fn parse_insets(json: &str) -> Option<GaryInsets> {
    let value: serde_json::Value = serde_json::from_str(json).ok()?;
    let root = value.as_object()?;
    let pid = match root.get("pid") {
        None | Some(serde_json::Value::Null) => None,
        Some(v) => {
            let n = v.as_u64()?;
            let p = u32::try_from(n).ok().filter(|&p| p > 0)?;
            Some(p)
        }
    };
    let raw_displays = root.get("displays")?.as_object()?;
    let mut displays = BTreeMap::new();
    for (id, entry) in raw_displays {
        if id.is_empty() {
            continue;
        }
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let insets = ScreenInsets {
            top: parse_inset_edge(obj, "top"),
            bottom: parse_inset_edge(obj, "bottom"),
            left: parse_inset_edge(obj, "left"),
            right: parse_inset_edge(obj, "right"),
        };
        if !insets.is_empty() {
            displays.insert(id.clone(), insets);
        }
    }
    Some(GaryInsets { pid, displays })
}

fn parse_entry(line: &str) -> Option<(&str, &str)> {
    let (raw_key, raw_rest) = line.split_once('=')?;
    let key = raw_key.trim();
    if key.is_empty() || !is_palette_key(key) {
        return None;
    }
    let rest = raw_rest.trim();
    for quote in ['"', '\''] {
        if let Some(body) = rest.strip_prefix(quote) {
            let (value, tail) = body.split_once(quote)?;
            let after = tail.trim();
            if !after.is_empty() && !after.starts_with('#') {
                return None;
            }
            return Some((key, value));
        }
    }
    let (value, tail) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    let after = tail.trim();
    if value.is_empty() || (!after.is_empty() && !after.starts_with('#')) {
        return None;
    }
    Some((key, value))
}

fn is_palette_key(key: &str) -> bool {
    key.bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn parse_hex(raw: &str) -> Option<Color> {
    let hex = raw.strip_prefix('#')?;
    if let &[r, g, b] = hex.as_bytes() {
        let nibble = |c: u8| -> Option<f64> {
            let v = match c {
                b'0'..=b'9' => c - b'0',
                b'a'..=b'f' => c - b'a' + 10,
                b'A'..=b'F' => c - b'A' + 10,
                _ => return None,
            };
            Some(f64::from((v << 4) | v) / 255.0)
        };
        return Some(Color::rgb(nibble(r)?, nibble(g)?, nibble(b)?));
    }
    Color::from_hex(raw).ok()
}

fn is_light(c: Color) -> bool {
    0.299 * c.red + 0.587 * c.green + 0.114 * c.blue > 0.5
}

fn rgb(hex: u32) -> Color {
    Color::rgb(
        f64::from((hex >> 16) & 0xff) / 255.0,
        f64::from((hex >> 8) & 0xff) / 255.0,
        f64::from(hex & 0xff) / 255.0,
    )
}

fn builtin_color(mode: GaryMode, key: &str) -> Option<Color> {
    let hex = match (mode, key) {
        (GaryMode::Dark, "background") => 0x1a1b26,
        (GaryMode::Dark, "foreground") => 0xa9b1d6,
        (GaryMode::Dark, "accent") => 0x7aa2f7,
        (GaryMode::Dark, "muted" | "dark_foreground") => 0x565f89,
        (GaryMode::Dark, "bright_foreground") => 0xc0caf5,
        (GaryMode::Dark, "lighter_background") => 0x24283b,
        (GaryMode::Dark, "green") => 0x9ece6a,
        (GaryMode::Dark, "red") => 0xf7768e,
        (GaryMode::Light, "background") => 0xf4f4f6,
        (GaryMode::Light, "foreground") => 0x383a42,
        (GaryMode::Light, "accent") => 0x2e6fd9,
        (GaryMode::Light, "muted" | "dark_foreground") => 0x80838d,
        (GaryMode::Light, "bright_foreground") => 0x16171c,
        (GaryMode::Light, "lighter_background") => 0xffffff,
        (GaryMode::Light, "green") => 0x3d8b40,
        (GaryMode::Light, "red") => 0xd73a49,
        _ => return None,
    };
    Some(rgb(hex))
}
