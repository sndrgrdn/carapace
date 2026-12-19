use std::fmt;
use std::num::{NonZeroU64, NonZeroUsize};
use std::ops::Deref;

use gary_wm_types::swift::text;

pub const DEFAULT_TOML: &str = include_str!("default_config.toml");
pub const MAX_BORDER_WIDTH: f64 = 100.0;
pub const WIDTH_ERROR: &str = "must be a finite number, 0 or more";
pub const WIDTH_LIMIT_ERROR: &str = "must be 100 or less";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigFix {
    pub replace: String,
    pub with: String,
}
impl ConfigFix {
    pub fn new(replace: impl Into<String>, with: impl Into<String>) -> Self {
        let (replace, with) = (replace.into(), with.into());
        Self { replace, with }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigError {
    pub path: String,
    pub message: String,
    pub line: Option<NonZeroUsize>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigWarning {
    pub path: String,
    pub message: String,
    pub line: Option<NonZeroUsize>,
    pub fix: Option<ConfigFix>,
}
macro_rules! diag_impl {
    ($ty:ident, |$w:ident| $fix:expr $(, $f:ident : $v:expr)*) => {
        impl $ty {
            pub fn at(path: impl Into<String>, msg: impl Into<String>) -> Self {
                Self { path: path.into(), message: msg.into(), line: None $(, $f: $v)* }
            }
            pub fn on_line(mut self, line: Option<NonZeroUsize>) -> Self { self.line = line; self }
        }
        impl fmt::Display for $ty {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                match (self.line, !self.path.is_empty()) {
                    (Some(n), true) => write!(f, "line {n}, {}: {}", self.path, self.message)?,
                    (Some(n), false) => write!(f, "line {n}: {}", self.message)?,
                    (None, true) => write!(f, "{}: {}", self.path, self.message)?,
                    (None, false) => f.write_str(&self.message)?,
                }
                let $w = self;
                if let Some(x) = $fix {
                    write!(f, " (suggestion: replace '{}' with '{}')", x.replace, x.with)?;
                }
                Ok(())
            }
        }
    };
}
diag_impl!(ConfigError, |_w| Option::<&ConfigFix>::None);
diag_impl!(ConfigWarning, |w| w.fix.as_ref(), fix: None);
impl ConfigError {
    pub fn new(msg: impl Into<String>) -> Self {
        Self::at("", msg)
    }
}
impl std::error::Error for ConfigError {}

pub fn config_lines(text: &str) -> Vec<&str> {
    let (mut out, mut start, mut i, b) = (Vec::new(), 0, 0, text.as_bytes());
    while let Some(&c) = b.get(i) {
        if c == b'\n' || c == b'\r' {
            out.push(&text[start..i]);
            i += 1 + usize::from(c == b'\r' && b.get(i + 1) == Some(&b'\n'));
            start = i;
        } else {
            i += 1;
        }
    }
    out.push(&text[start..]);
    out
}

pub(crate) fn contains_ignoring_case(name: &str, needle: &str) -> bool {
    let n = text::lowercased(&text::nfc(needle));
    !n.is_empty() && text::lowercased(&text::nfc(name)).contains(&n)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Color {
    pub red: f64,
    pub green: f64,
    pub blue: f64,
    pub alpha: f64,
}
impl Color {
    pub const fn rgb(red: f64, green: f64, blue: f64) -> Self {
        Self {
            red,
            green,
            blue,
            alpha: 1.0,
        }
    }
    pub fn from_hex(hex: &str) -> Result<Self, ConfigError> {
        let bad = || {
            let m = format!("'{hex}' is not a colour, expected '#rrggbb' or '#rrggbbaa'");
            ConfigError::new(m)
        };
        let d = hex.strip_prefix('#').ok_or_else(bad)?;
        if !d.bytes().all(|b| b.is_ascii_hexdigit()) || !matches!(d.len(), 6 | 8) {
            return Err(bad());
        }
        let mut v = u32::from_str_radix(d, 16).map_err(|_| bad())?;
        if d.len() == 6 {
            v = (v << 8) | 0xFF;
        }
        let c = |s: u32| f64::from((v >> s) & 0xFF) / 255.0;
        Ok(Self {
            red: c(24),
            green: c(16),
            blue: c(8),
            alpha: c(0),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NonEmpty<T>(Vec<T>);
impl<T> NonEmpty<T> {
    pub fn new(items: Vec<T>) -> Option<Self> {
        (!items.is_empty()).then_some(Self(items))
    }
    pub fn one(item: T) -> Self {
        Self(vec![item])
    }
    pub fn as_slice(&self) -> &[T] {
        &self.0
    }
    pub fn into_vec(self) -> Vec<T> {
        self.0
    }
}
impl<T> Deref for NonEmpty<T> {
    type Target = [T];
    fn deref(&self) -> &[T] {
        &self.0
    }
}

macro_rules! f64_wrap {
    ($($name:ident),+) => {$(
        #[derive(Debug, Clone, Copy, PartialEq, PartialOrd)]
        pub struct $name(f64);
        impl $name { pub const fn get(self) -> f64 { self.0 } }
        impl PartialEq<f64> for $name { fn eq(&self, o: &f64) -> bool { self.0 == *o } }
        impl fmt::Display for $name { fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { self.0.fmt(f) } }
    )+};
}
f64_wrap!(WindowWidth, NonNegativeWidth, BorderWidth);

impl WindowWidth {
    pub const MIN: f64 = 0.1;
    pub const MAX: f64 = 1.0;
    pub const FULL: Self = Self(1.0);
    pub fn new(v: f64) -> Option<Self> {
        (Self::MIN..=Self::MAX).contains(&v).then_some(Self(v))
    }
}
impl NonNegativeWidth {
    pub fn new(v: f64) -> Option<Self> {
        Self::checked(v).ok()
    }
    pub fn checked(v: f64) -> Result<Self, &'static str> {
        if !(v.is_finite() && v >= 0.0) {
            Err(WIDTH_ERROR)
        } else if v > MAX_BORDER_WIDTH {
            Err(WIDTH_LIMIT_ERROR)
        } else {
            Ok(Self(v + 0.0))
        }
    }
}
impl BorderWidth {
    pub const DEFAULT: Self = Self(4.0);
    pub fn new(v: f64) -> Option<Self> {
        (v.is_finite() && v <= MAX_BORDER_WIDTH).then_some(Self(v + 0.0))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AnimationDuration(u16);
impl AnimationDuration {
    pub const MAX_MS: u16 = 1000;
    pub const DEFAULT: Self = Self(150);
    pub const fn from_ms(ms: u16) -> Option<Self> {
        if ms <= Self::MAX_MS {
            Some(Self(ms))
        } else {
            None
        }
    }
    pub const fn ms(self) -> u16 {
        self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct WorkspaceNumber(NonZeroU64);
impl WorkspaceNumber {
    pub const ONE: Self = Self(NonZeroU64::MIN);
    pub const fn new(n: u64) -> Option<Self> {
        if n > i64::MAX as u64 {
            return None;
        }
        match NonZeroU64::new(n) {
            Some(v) => Some(Self(v)),
            None => None,
        }
    }
    pub const fn get(self) -> u64 {
        self.0.get()
    }
    pub fn through(self) -> impl DoubleEndedIterator<Item = WorkspaceNumber> {
        (1..=self.get()).filter_map(WorkspaceNumber::new)
    }
}
impl fmt::Display for WorkspaceNumber {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

pub(crate) fn config_number(v: f64) -> String {
    let lim = 9_223_372_036_854_775_808.0;
    if v.fract() == 0.0 && (-lim..lim).contains(&v) {
        #[expect(clippy::cast_possible_truncation, reason = "whole number in i64 range")]
        return (v as i64).to_string();
    }
    format!("{v}")
}
