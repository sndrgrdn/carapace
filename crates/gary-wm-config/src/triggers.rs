use std::collections::BTreeMap;
use std::fmt;

use crate::ConfigError;
use crate::reader::Table;

macro_rules! str_newtype {
    ($name:ident, $rule:literal, |$s:ident| $ok:expr) => {
        #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(String);
        impl $name {
            pub const RULE: &'static str = $rule;
            pub fn new(v: impl Into<String>) -> Option<Self> {
                let $s = v.into();
                ($ok).then_some(Self($s))
            }
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }
        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

str_newtype!(
    TriggerName,
    "a trigger name is ASCII letters, digits, '-' and '_'",
    |s| !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
);
str_newtype!(
    TriggerKey,
    "a trigger key is an ASCII letter or '_', then ASCII letters, digits and '_'",
    |s| {
        let mut b = s.bytes();
        b.next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == b'_')
            && b.all(|c| c.is_ascii_alphanumeric() || c == b'_')
    }
);

impl TriggerKey {
    pub fn variable(&self) -> String {
        format!("GARY_WM_TRIGGER_{}", self.0.to_ascii_uppercase())
    }
    pub fn same_variable(&self, other: &Self) -> bool {
        self.0.eq_ignore_ascii_case(&other.0)
    }
}

pub fn duplicate_key<'a, I: IntoIterator<Item = &'a TriggerKey>>(
    keys: I,
) -> Option<&'a TriggerKey> {
    let mut seen: Vec<&TriggerKey> = Vec::new();
    keys.into_iter().find(|k| {
        let dup = seen.iter().any(|e| e.same_variable(k));
        seen.push(k);
        dup
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Triggers(BTreeMap<TriggerName, Vec<String>>);
impl Triggers {
    pub fn get(&self, name: &TriggerName) -> Option<&[String]> {
        self.0.get(name).map(Vec::as_slice)
    }
    pub fn iter(&self) -> impl Iterator<Item = (&TriggerName, &[String])> {
        self.0.iter().map(|(n, c)| (n, c.as_slice()))
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub(crate) fn read(t: &mut Table<'_>) -> Result<Self, ConfigError> {
        let mut out = BTreeMap::new();
        for key in t.keys() {
            let name =
                TriggerName::new(key.as_str()).ok_or_else(|| t.err(&key, TriggerName::RULE))?;
            out.insert(name, t.commands(&key, true)?.unwrap_or_default());
        }
        t.done()?;
        Ok(Self(out))
    }
}
impl FromIterator<(TriggerName, Vec<String>)> for Triggers {
    fn from_iter<I: IntoIterator<Item = (TriggerName, Vec<String>)>>(iter: I) -> Self {
        Self(iter.into_iter().collect())
    }
}
