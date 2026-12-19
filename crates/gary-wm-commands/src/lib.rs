//! ```
//! use gary_wm_commands::{Command, CommandError};
//!
//! let command: Command = "move-window-to-workspace --follow 3".parse()?;
//! assert_eq!(command.to_string(), "move-window-to-workspace 3 --follow");
//!
//! let error = Command::parse("workspace zero").unwrap_err();
//! assert_eq!(error.to_string(), "can't parse 'workspace zero', expected 'workspace <number|prev|next>'");
//! # Ok::<(), CommandError>(())
//! ```

#![forbid(unsafe_code)]

macro_rules! display_fn {
    ($($t:ty => |$s:ident, $f:ident| $body:expr);+ $(;)?) => {$(
        impl std::fmt::Display for $t {
            fn fmt(&$s, $f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { $body }
        }
    )+};
}
macro_rules! error_type {
    ($($name:ident),+) => {$(
        #[derive(Clone, Debug, PartialEq, Eq, Hash)]
        pub struct $name { input: String, message: String }
        impl $name {
            pub fn input(&self) -> &str { &self.input }
            pub(crate) fn new(i: &str, m: impl Into<String>) -> Self {
                Self { input: i.into(), message: m.into() }
            }
        }
        display_fn! { $name => |self, f| f.write_str(&self.message) }
        impl std::error::Error for $name {}
    )+};
}
macro_rules! kw {
    ($($name:ident { $($v:ident = $w:literal),+ $(,)? })+) => {$(
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum $name { $($v,)+ }
        impl $name {
            pub const ALL: &'static [Self] = &[$(Self::$v,)+];
            pub const fn as_str(self) -> &'static str { match self { $(Self::$v => $w,)+ } }
            pub const fn name(self) -> &'static str { self.as_str() }
            pub fn from_word(w: &str) -> Option<Self> { match w { $($w => Some(Self::$v),)+ _ => None } }
        }
        display_fn! { $name => |self, f| f.write_str(self.as_str()) }
    )+};
    ($($name:ident { $($v:ident = $w:literal),+ $(,)? } => [$($def:ident),+])+) => {$(
        kw! { $name { $($v = $w),+ } }
        impl crate::parse::Variable for $name {
            const ALL: &'static [Self] = Self::ALL;
            fn name(self) -> &'static str { self.as_str() }
        }
        impl Default for crate::parse::Format<$name> {
            fn default() -> Self { Self::columns(&[$($name::$def),+]) }
        }
    )+};
    (ord $($name:ident { $a:ident = $aw:literal, $b:ident = $bw:literal })+) => {$(
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum $name { $a, $b, Number(Ordinal) }
        impl $name {
            pub(crate) fn from_word(w: &str) -> Option<Self> {
                match w { $aw => Some(Self::$a), $bw => Some(Self::$b), _ => w.parse::<i64>().ok().and_then(Ordinal::new).map(Self::Number) }
            }
        }
        display_fn! { $name => |self, f| match self { Self::$a => f.write_str($aw), Self::$b => f.write_str($bw), Self::Number(n) => n.fmt(f) } }
    )+};
    (copy $($name:ident { $($v:ident $(($t:ty))?),+ $(,)? })+) => {$(
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum $name { $($v $(($t))?,)+ }
    )+};
}

pub(crate) fn expected<S: AsRef<str>>(
    k: &str,
    got: &str,
    all: impl IntoIterator<Item = S>,
) -> String {
    let xs: Vec<_> = all.into_iter().map(|s| s.as_ref().to_owned()).collect();
    format!("unknown {k} '{got}', expected one of: {}", xs.join(", "))
}

pub mod cli_docs;
mod command;
mod parse;
mod text;

pub use cli_docs::{Doc, REFERENCE};
pub use command::*;
pub use parse::*;
pub use text::*;
