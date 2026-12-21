use std::borrow::Cow;
use std::collections::BTreeMap;
use std::path::Path;

use gary_wm_types::swift::text;

use crate::{Color, ConfigError};

const MAX_JSON_DEPTH: usize = 128;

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
        if self.displays.is_empty() {
            return ScreenInsets::default();
        }
        let mut buf = [0u8; 16];
        let key = format_cg_key(cg_id, &mut buf);
        if let Some(&v) = self.displays.get(key) {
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

fn format_cg_key(cg_id: u32, buf: &mut [u8; 16]) -> &str {
    let mut i = buf.len();
    let mut n = cg_id;
    loop {
        i = i.saturating_sub(1);
        if let Some(slot) = buf.get_mut(i) {
            *slot = b'0' + u8::try_from(n % 10).unwrap_or(0);
        }
        n /= 10;
        if n == 0 {
            break;
        }
    }
    for &b in b"-gc" {
        i = i.saturating_sub(1);
        if let Some(slot) = buf.get_mut(i) {
            *slot = b;
        }
    }
    buf.get(i..)
        .and_then(|s| std::str::from_utf8(s).ok())
        .unwrap_or("")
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
            let line = text::trimming(raw, text::CharacterSet::WhitespacesAndNewlines);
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
        Some(w) => match parse_opacity(w) {
            Some(a) => Some(a),
            None => {
                return Err(ConfigError::new(format!(
                    "'{text}' is not a colour: the opacity must be a number from 0 to 1"
                )));
            }
        },
    };
    Ok(Some(GaryColorRef { key, alpha }))
}

pub(crate) fn parse_opacity(w: &str) -> Option<f64> {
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
        None
    }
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

enum PidSlot {
    Missing,
    Null,
    Valid(u32),
    Invalid,
}

struct JsonParser<'a> {
    src: &'a str,
    pos: usize,
    depth: usize,
}

impl<'a> JsonParser<'a> {
    const fn new(src: &'a str) -> Self {
        Self {
            src,
            pos: 0,
            depth: 0,
        }
    }

    fn peek(&self) -> Option<u8> {
        self.src.as_bytes().get(self.pos).copied()
    }

    fn next_byte(&mut self) -> Option<u8> {
        let b = self.peek()?;
        self.pos += 1;
        Some(b)
    }

    fn eat(&mut self, expected: u8) -> bool {
        if self.peek() == Some(expected) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn eat_bytes(&mut self, literal: &[u8]) -> Option<()> {
        let end = self.pos.checked_add(literal.len())?;
        if self.src.as_bytes().get(self.pos..end)? == literal {
            self.pos = end;
            Some(())
        } else {
            None
        }
    }

    fn eat_digits(&mut self) -> bool {
        let start = self.pos;
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.pos += 1;
        }
        self.pos > start
    }

    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.pos += 1;
        }
    }

    fn parse_hex4(&mut self) -> Option<u16> {
        let mut v = 0u16;
        for _ in 0..4 {
            let b = self.next_byte()?;
            let d = match b {
                b'0'..=b'9' => u16::from(b - b'0'),
                b'a'..=b'f' => u16::from(b - b'a' + 10),
                b'A'..=b'F' => u16::from(b - b'A' + 10),
                _ => return None,
            };
            v = (v << 4) | d;
        }
        Some(v)
    }

    fn parse_escape(&mut self, out: &mut String) -> Option<()> {
        match self.next_byte()? {
            b'"' => out.push('"'),
            b'\\' => out.push('\\'),
            b'/' => out.push('/'),
            b'b' => out.push('\u{0008}'),
            b'f' => out.push('\u{000C}'),
            b'n' => out.push('\n'),
            b'r' => out.push('\r'),
            b't' => out.push('\t'),
            b'u' => {
                let code = self.parse_hex4()?;
                let ch = if (0xD800..=0xDBFF).contains(&code) {
                    self.eat_bytes(b"\\u")?;
                    let low = self.parse_hex4()?;
                    if !(0xDC00..=0xDFFF).contains(&low) {
                        return None;
                    }
                    let cp = 0x10000 + ((u32::from(code - 0xD800) << 10) | u32::from(low - 0xDC00));
                    char::from_u32(cp)?
                } else if (0xDC00..=0xDFFF).contains(&code) {
                    return None;
                } else {
                    char::from_u32(u32::from(code))?
                };
                out.push(ch);
            }
            _ => return None,
        }
        Some(())
    }

    fn parse_string(&mut self) -> Option<Cow<'a, str>> {
        if !self.eat(b'"') {
            return None;
        }
        let mut seg = self.pos;
        let mut out: Option<String> = None;
        while let Some(b) = self.peek() {
            if b == b'"' {
                let tail = self.src.get(seg..self.pos)?;
                self.pos += 1;
                return Some(match out {
                    Some(mut owned) => {
                        owned.push_str(tail);
                        Cow::Owned(owned)
                    }
                    None => Cow::Borrowed(tail),
                });
            }
            if b < 0x20 {
                return None;
            }
            if b == b'\\' {
                let buf = out.get_or_insert_with(String::new);
                buf.push_str(self.src.get(seg..self.pos)?);
                self.pos += 1;
                self.parse_escape(buf)?;
                seg = self.pos;
            } else {
                self.pos += 1;
            }
        }
        None
    }

    fn parse_number_slice(&mut self) -> Option<&'a str> {
        let start = self.pos;
        let _ = self.eat(b'-');
        match self.next_byte()? {
            b'0' => {}
            b'1'..=b'9' => {
                let _ = self.eat_digits();
            }
            _ => return None,
        }
        if self.eat(b'.') && !self.eat_digits() {
            return None;
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            if !self.eat_digits() {
                return None;
            }
        }
        self.src.get(start..self.pos)
    }

    fn for_each_field(
        &mut self,
        mut f: impl FnMut(&mut Self, Cow<'a, str>) -> Option<()>,
    ) -> Option<()> {
        self.skip_ws();
        if !self.eat(b'{') || self.depth >= MAX_JSON_DEPTH {
            return None;
        }
        self.depth += 1;
        self.skip_ws();
        if self.eat(b'}') {
            self.depth -= 1;
            return Some(());
        }
        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            self.skip_ws();
            if !self.eat(b':') {
                return None;
            }
            f(self, key)?;
            self.skip_ws();
            if self.eat(b',') {
                continue;
            }
            if self.eat(b'}') {
                self.depth -= 1;
                return Some(());
            }
            return None;
        }
    }

    fn skip_value(&mut self) -> Option<()> {
        self.skip_ws();
        match self.peek()? {
            b'"' => {
                let _ = self.parse_string()?;
                Some(())
            }
            b'{' => self.for_each_field(|p, _| p.skip_value()),
            b'[' => {
                if self.depth >= MAX_JSON_DEPTH {
                    return None;
                }
                self.pos += 1;
                self.depth += 1;
                self.skip_ws();
                if self.eat(b']') {
                    self.depth -= 1;
                    return Some(());
                }
                loop {
                    self.skip_value()?;
                    self.skip_ws();
                    if self.eat(b',') {
                        continue;
                    }
                    if self.eat(b']') {
                        self.depth -= 1;
                        return Some(());
                    }
                    return None;
                }
            }
            b't' => self.eat_bytes(b"true"),
            b'f' => self.eat_bytes(b"false"),
            b'n' => self.eat_bytes(b"null"),
            b'-' | b'0'..=b'9' => {
                let _ = self.parse_number_slice()?;
                Some(())
            }
            _ => None,
        }
    }

    fn parse_pid(&mut self) -> Option<PidSlot> {
        self.skip_ws();
        match self.peek()? {
            b'n' => {
                self.eat_bytes(b"null")?;
                Some(PidSlot::Null)
            }
            b'-' | b'0'..=b'9' => {
                let raw = self.parse_number_slice()?;
                Some(match raw.parse::<u32>().ok().filter(|&p| p > 0) {
                    Some(p) => PidSlot::Valid(p),
                    None => PidSlot::Invalid,
                })
            }
            _ => {
                self.skip_value()?;
                Some(PidSlot::Invalid)
            }
        }
    }

    fn parse_edge(&mut self) -> Option<i64> {
        self.skip_ws();
        if matches!(self.peek(), Some(b'-' | b'0'..=b'9')) {
            let raw = self.parse_number_slice()?;
            let Ok(val) = raw.parse::<f64>() else {
                return Some(0);
            };
            Some(clamp_inset_edge(val))
        } else {
            self.skip_value()?;
            Some(0)
        }
    }

    fn parse_screen_insets(&mut self) -> Option<Option<ScreenInsets>> {
        self.skip_ws();
        if self.peek() != Some(b'{') {
            self.skip_value()?;
            return Some(None);
        }
        let mut insets = ScreenInsets::default();
        self.for_each_field(|p, key| {
            match key.as_ref() {
                "top" => insets.top = p.parse_edge()?,
                "bottom" => insets.bottom = p.parse_edge()?,
                "left" => insets.left = p.parse_edge()?,
                "right" => insets.right = p.parse_edge()?,
                _ => p.skip_value()?,
            }
            Some(())
        })?;
        Some(Some(insets))
    }
}

/// Parses `~/.config/gary/insets.json` into live per-display reserved edge insets.
#[must_use]
pub fn parse_insets(json: &str) -> Option<GaryInsets> {
    let mut p = JsonParser::new(json);
    let mut pid = PidSlot::Missing;
    let mut displays: Option<BTreeMap<String, ScreenInsets>> = None;
    p.for_each_field(|p, key| {
        match key.as_ref() {
            "pid" => pid = p.parse_pid()?,
            "displays" => {
                p.skip_ws();
                if p.peek() == Some(b'{') {
                    let mut map = BTreeMap::new();
                    p.for_each_field(|p, id| {
                        match p.parse_screen_insets()? {
                            Some(insets) if !id.is_empty() && !insets.is_empty() => {
                                map.insert(id.into_owned(), insets);
                            }
                            _ => {
                                if !id.is_empty() {
                                    map.remove(id.as_ref());
                                }
                            }
                        }
                        Some(())
                    })?;
                    displays = Some(map);
                } else {
                    p.skip_value()?;
                    displays = None;
                }
            }
            _ => p.skip_value()?,
        }
        Some(())
    })?;
    p.skip_ws();
    if p.pos != p.src.len() {
        return None;
    }
    let pid = match pid {
        PidSlot::Missing | PidSlot::Null => None,
        PidSlot::Valid(n) => Some(n),
        PidSlot::Invalid => return None,
    };
    Some(GaryInsets {
        pid,
        displays: displays?,
    })
}

fn parse_entry(line: &str) -> Option<(&str, &str)> {
    let (raw_key, raw_rest) = line.split_once('=')?;
    let key = text::trimming(raw_key, text::CharacterSet::WhitespacesAndNewlines);
    if key.is_empty() || !is_palette_key(key) {
        return None;
    }
    let rest = text::trimming(raw_rest, text::CharacterSet::WhitespacesAndNewlines);
    for quote in ['"', '\''] {
        if let Some(body) = rest.strip_prefix(quote) {
            let (value, tail) = body.split_once(quote)?;
            let after = text::trimming(tail, text::CharacterSet::WhitespacesAndNewlines);
            if !after.is_empty() && !after.starts_with('#') {
                return None;
            }
            return Some((key, value));
        }
    }
    let (value, tail) = rest
        .split_once(text::scalar_is_whitespace)
        .unwrap_or((rest, ""));
    let after = text::trimming(tail, text::CharacterSet::WhitespacesAndNewlines);
    if value.is_empty() || (!after.is_empty() && !after.starts_with('#')) {
        return None;
    }
    Some((key, value))
}

pub(crate) fn is_palette_key(key: &str) -> bool {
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

pub(crate) fn clamp_inset_edge(raw: f64) -> i64 {
    if !raw.is_finite() || raw <= 0.0 || raw > f64::from(MAX_BAR_HEIGHT) {
        return 0;
    }
    #[expect(
        clippy::cast_possible_truncation,
        reason = "bounded to 0..=MAX_BAR_HEIGHT"
    )]
    {
        raw.round() as i64
    }
}

pub(crate) fn is_light(c: Color) -> bool {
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
