use std::fmt;

use crate::ConfigError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Modifiers(u8);
impl Modifiers {
    pub const NONE: Self = Self(0);
    pub const ALT: Self = Self(1 << 0);
    pub const CTRL: Self = Self(1 << 1);
    pub const CMD: Self = Self(1 << 2);
    pub const SHIFT: Self = Self(1 << 3);
    pub const HYPER: Self = Self(0b1111);
    pub const MEH: Self = Self(0b1011);
    pub const NAMES: [(&'static str, Self); 4] = [
        ("alt", Self::ALT),
        ("ctrl", Self::CTRL),
        ("cmd", Self::CMD),
        ("shift", Self::SHIFT),
    ];
    pub const ALIASES: [(&'static str, Self); 2] = [("hyper", Self::HYPER), ("meh", Self::MEH)];
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }
    pub const fn from_bits_truncate(bits: u8) -> Self {
        Self(bits & 0b1111)
    }
    pub const fn bits(self) -> u8 {
        self.0
    }
}
impl std::ops::BitOr for Modifiers {
    type Output = Self;
    fn bitor(self, other: Self) -> Self {
        self.union(other)
    }
}

macro_rules! keys {
    ($($v:ident = $n:literal => $c:literal,)*) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum Key { $($v,)* }
        impl Key {
            pub const ALL: [Key; 100] = [$(Key::$v,)*];
            pub const fn name(self) -> &'static str { match self { $(Key::$v => $n,)* } }
            pub const fn code(self) -> u16 { match self { $(Key::$v => $c,)* } }
            pub fn from_name(name: &str) -> Option<Key> { match name { $($n => Some(Key::$v),)* _ => None } }
        }
    };
}
keys! {
    A = "a" => 0x00, B = "b" => 0x0B, C = "c" => 0x08, D = "d" => 0x02,
    E = "e" => 0x0E, F = "f" => 0x03, G = "g" => 0x05, H = "h" => 0x04,
    I = "i" => 0x22, J = "j" => 0x26, K = "k" => 0x28, L = "l" => 0x25,
    M = "m" => 0x2E, N = "n" => 0x2D, O = "o" => 0x1F, P = "p" => 0x23,
    Q = "q" => 0x0C, R = "r" => 0x0F, S = "s" => 0x01, T = "t" => 0x11,
    U = "u" => 0x20, V = "v" => 0x09, W = "w" => 0x0D, X = "x" => 0x07,
    Y = "y" => 0x10, Z = "z" => 0x06,
    Digit0 = "0" => 0x1D, Digit1 = "1" => 0x12, Digit2 = "2" => 0x13, Digit3 = "3" => 0x14,
    Digit4 = "4" => 0x15, Digit5 = "5" => 0x17, Digit6 = "6" => 0x16, Digit7 = "7" => 0x1A,
    Digit8 = "8" => 0x1C, Digit9 = "9" => 0x19,
    Section = "section" => 0x0A, Minus = "minus" => 0x1B, Equal = "equal" => 0x18,
    LeftBracket = "left-bracket" => 0x21, RightBracket = "right-bracket" => 0x1E,
    Backslash = "backslash" => 0x2A, Semicolon = "semicolon" => 0x29, Quote = "quote" => 0x27,
    Comma = "comma" => 0x2B, Period = "period" => 0x2F, Slash = "slash" => 0x2C,
    Backtick = "backtick" => 0x32,
    Keypad0 = "keypad-0" => 0x52, Keypad1 = "keypad-1" => 0x53, Keypad2 = "keypad-2" => 0x54,
    Keypad3 = "keypad-3" => 0x55, Keypad4 = "keypad-4" => 0x56, Keypad5 = "keypad-5" => 0x57,
    Keypad6 = "keypad-6" => 0x58, Keypad7 = "keypad-7" => 0x59, Keypad8 = "keypad-8" => 0x5B,
    Keypad9 = "keypad-9" => 0x5C, KeypadClear = "keypad-clear" => 0x47,
    KeypadDecimal = "keypad-decimal" => 0x41, KeypadDivide = "keypad-divide" => 0x4B,
    KeypadEnter = "keypad-enter" => 0x4C, KeypadEqual = "keypad-equal" => 0x51,
    KeypadMinus = "keypad-minus" => 0x4E, KeypadMultiply = "keypad-multiply" => 0x43,
    KeypadPlus = "keypad-plus" => 0x45,
    PageUp = "page-up" => 0x74, PageDown = "page-down" => 0x79, Home = "home" => 0x73,
    End = "end" => 0x77, ForwardDelete = "forward-delete" => 0x75, Space = "space" => 0x31,
    Enter = "enter" => 0x24, Esc = "esc" => 0x35, Backspace = "backspace" => 0x33,
    Tab = "tab" => 0x30, Left = "left" => 0x7B, Down = "down" => 0x7D, Up = "up" => 0x7E,
    Right = "right" => 0x7C,
    F1 = "f1" => 0x7A, F2 = "f2" => 0x78, F3 = "f3" => 0x63, F4 = "f4" => 0x76,
    F5 = "f5" => 0x60, F6 = "f6" => 0x61, F7 = "f7" => 0x62, F8 = "f8" => 0x64,
    F9 = "f9" => 0x65, F10 = "f10" => 0x6D, F11 = "f11" => 0x67, F12 = "f12" => 0x6F,
    F13 = "f13" => 0x69, F14 = "f14" => 0x6B, F15 = "f15" => 0x71, F16 = "f16" => 0x6A,
    F17 = "f17" => 0x40, F18 = "f18" => 0x4F, F19 = "f19" => 0x50, F20 = "f20" => 0x5A,
}
impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct KeyCombo {
    pub modifiers: Modifiers,
    pub key: Key,
}
impl KeyCombo {
    pub const fn new(modifiers: Modifiers, key: Key) -> Self {
        Self { modifiers, key }
    }
    pub fn parse(combo: &str) -> Result<Self, ConfigError> {
        let parts = gary_wm_types::swift::text::split(combo, "-", false);
        let (mut modifiers, mut first) = (Modifiers::NONE, 0);
        while parts.len() - first > 1 {
            let all = Modifiers::NAMES.iter().chain(&Modifiers::ALIASES);
            let Some(&(_, m)) = parts
                .get(first)
                .and_then(|n| all.clone().find(|(k, _)| k == n))
            else {
                break;
            };
            modifiers = modifiers.union(m);
            first += 1;
        }
        let key = parts.get(first..).unwrap_or_default().join("-");
        let err = || {
            let m = format!(
                "unknown key '{key}' in '{combo}', expected modifiers (alt, ctrl, cmd, shift, hyper, meh) and a key name"
            );
            ConfigError::new(m)
        };
        Key::from_name(&key)
            .map(|key| Self { modifiers, key })
            .ok_or_else(err)
    }
}
impl fmt::Display for KeyCombo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (name, m) in Modifiers::NAMES {
            if self.modifiers.contains(m) {
                write!(f, "{name}-")?;
            }
        }
        f.write_str(self.key.name())
    }
}
impl std::str::FromStr for KeyCombo {
    type Err = ConfigError;
    fn from_str(combo: &str) -> Result<Self, ConfigError> {
        Self::parse(combo)
    }
}
