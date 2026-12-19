use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::num::NonZeroUsize;

use gary_wm_types::swift::text;
use toml::Spanned;
use toml::de::{DeTable, DeValue};

use crate::config::removed_msg;
use crate::{ConfigError, ConfigFix, ConfigWarning};

pub(crate) enum IntOrString {
    Int(i64),
    String(String),
}

pub(crate) trait Choice: Copy + 'static {
    const ALL: &'static [Self];
    fn name(self) -> &'static str;
}

pub(crate) struct Table<'d> {
    src: &'d str,
    pub(crate) path: String,
    schema: String,
    line: Option<NonZeroUsize>,
    table: &'d DeTable<'d>,
    sink: &'d RefCell<Vec<ConfigWarning>>,
    used: BTreeSet<String>,
}

fn line_at(src: &str, off: usize) -> Option<NonZeroUsize> {
    NonZeroUsize::new(src.get(..off)?.bytes().filter(|b| *b == b'\n').count() + 1)
}
fn sorted_keys<'d>(table: &'d DeTable<'d>) -> Vec<(&'d str, usize)> {
    let mut rows: Vec<_> = table
        .iter()
        .map(|(k, v)| {
            let g = match v.get_ref() {
                DeValue::Array(_) => 1u8,
                DeValue::Table(_) => 2,
                _ => 0,
            };
            (g, k.span().start, k.get_ref().as_ref())
        })
        .collect();
    rows.sort_by_key(|(g, at, _)| (*g, *at));
    rows.into_iter().map(|(_, at, k)| (k, at)).collect()
}

pub(crate) fn parse_root<'d>(src: &'d str) -> Result<Spanned<DeTable<'d>>, ConfigError> {
    DeTable::parse(src).map_err(|e| {
        let m = text::trimming(e.message(), text::CharacterSet::WhitespacesAndNewlines);
        let l = e.span().and_then(|s| line_at(src, s.start));
        let pre = l.map_or(String::new(), |l| format!("(Line {l}) "));
        ConfigError::new(format!("{pre}Syntax error: {m}."))
    })
}

fn join(base: &str, key: &str) -> String {
    if base.is_empty() {
        key.to_owned()
    } else {
        format!("{base}.{key}")
    }
}
fn str_list(v: &DeValue<'_>, single: bool) -> Option<Vec<String>> {
    match v {
        DeValue::String(s) if single => Some(vec![s.to_string()]),
        DeValue::Array(a) => a
            .iter()
            .map(|x| match x.get_ref() {
                DeValue::String(s) => Some(s.to_string()),
                _ => None,
            })
            .collect(),
        _ => None,
    }
}

type Entry<'d> = (&'d Spanned<Cow<'d, str>>, &'d Spanned<DeValue<'d>>);

macro_rules! get {
    ($(#[$a:meta])* $fn:ident -> $ty:ty, $exp:literal, $f:expr) => {
        $(#[$a])*
        pub(crate) fn $fn(&mut self, k: &str) -> Result<Option<$ty>, ConfigError> {
            self.scalar(k, $exp, $f)
        }
    };
}

impl<'d> Table<'d> {
    fn new(
        src: &'d str,
        path: String,
        schema: String,
        line: Option<NonZeroUsize>,
        table: &'d DeTable<'d>,
        sink: &'d RefCell<Vec<ConfigWarning>>,
    ) -> Self {
        Self {
            src,
            path,
            schema,
            line,
            table,
            sink,
            used: BTreeSet::new(),
        }
    }
    pub(crate) fn root(
        src: &'d str,
        table: &'d DeTable<'d>,
        sink: &'d RefCell<Vec<ConfigWarning>>,
    ) -> Self {
        Self::new(src, String::new(), String::new(), None, table, sink)
    }
    fn child(
        &self,
        p: String,
        schema: String,
        l: Option<NonZeroUsize>,
        t: &'d DeTable<'d>,
    ) -> Self {
        Self::new(self.src, p, schema, l, t, self.sink)
    }
    pub(crate) fn keys(&self) -> Vec<String> {
        sorted_keys(self.table)
            .into_iter()
            .map(|(k, _)| k.to_owned())
            .collect()
    }
    fn key_line(&self, key: &str) -> Option<NonZeroUsize> {
        self.find(key)
            .and_then(|(k, _)| line_at(self.src, k.span().start))
            .or(self.line)
    }
    pub(crate) fn err(&self, key: &str, msg: impl Into<String>) -> ConfigError {
        ConfigError::at(join(&self.path, key), msg).on_line(self.key_line(key))
    }
    pub(crate) fn warn(&self, key: &str, msg: impl Into<String>, fix: Option<ConfigFix>) {
        let (path, message, line) = (join(&self.path, key), msg.into(), self.key_line(key));
        self.sink.borrow_mut().push(ConfigWarning {
            path,
            message,
            line,
            fix,
        });
    }
    fn find(&self, key: &str) -> Option<Entry<'d>> {
        self.table
            .iter()
            .find(|(k, _)| text::equal(k.get_ref(), key))
    }
    fn take(&mut self, key: &str) -> Option<Entry<'d>> {
        let pair = self.find(key)?;
        self.used.insert(text::nfc(key).into_owned());
        Some(pair)
    }
    fn scalar<T>(
        &mut self,
        k: &str,
        exp: &str,
        f: fn(&DeValue<'d>) -> Option<T>,
    ) -> Result<Option<T>, ConfigError> {
        let Some((key, v)) = self.take(k) else {
            return Ok(None);
        };
        let nested = matches!(v.get_ref(), DeValue::Array(_) | DeValue::Table(_));
        let l = line_at(
            self.src,
            if nested {
                key.span().start
            } else {
                v.span().start
            },
        );
        let err = || ConfigError::at(join(&self.path, k), format!("expected {exp}")).on_line(l);
        f(v.get_ref()).map(Some).ok_or_else(err)
    }
    get!(bool -> bool, "true or false", |v| match v { DeValue::Boolean(b) => Some(*b), _ => None });
    get!(int -> i64, "an integer", |v| match v { DeValue::Integer(i) => i64::from_str_radix(i.as_str(), i.radix()).ok(), _ => None });
    get!(string -> String, "a string", |v| match v { DeValue::String(s) => Some(s.to_string()), _ => None });
    pub(crate) fn int_or_string(
        &mut self,
        k: &str,
        exp: &str,
    ) -> Result<Option<IntOrString>, ConfigError> {
        self.scalar(k, exp, |v| match v {
            DeValue::Integer(i) => i64::from_str_radix(i.as_str(), i.radix())
                .ok()
                .map(IntOrString::Int),
            DeValue::String(s) => Some(IntOrString::String(s.to_string())),
            _ => None,
        })
    }
    get!(
        #[expect(clippy::cast_precision_loss, reason = "Swift's Double(Int64) rounds too")]
        double -> f64, "a number", |v| match v {
        DeValue::Float(f) => f.as_str().parse().ok(),
        DeValue::Integer(i) => i64::from_str_radix(i.as_str(), i.radix()).ok().map(|n| n as f64),
        _ => None,
    });
    pub(crate) fn choice<T: Choice>(&mut self, k: &str) -> Result<Option<T>, ConfigError> {
        let Some(raw) = self.string(k)? else {
            return Ok(None);
        };
        if let Some(c) = T::ALL.iter().find(|c| text::equal(c.name(), &raw)) {
            return Ok(Some(*c));
        }
        let all: Vec<_> = T::ALL.iter().map(|c| format!("'{}'", c.name())).collect();
        Err(self.err(k, format!("'{raw}' is not one of {}", all.join(", "))))
    }
    pub(crate) fn strings(
        &mut self,
        k: &str,
        single: bool,
    ) -> Result<Option<Vec<String>>, ConfigError> {
        let Some((_, v)) = self.take(k) else {
            return Ok(None);
        };
        let m = if single {
            "expected a string or a list of strings"
        } else {
            "expected a list of strings"
        };
        str_list(v.get_ref(), single)
            .map(Some)
            .ok_or_else(|| self.err(k, m))
    }
    pub(crate) fn sub_if_table(&mut self, key: &str) -> Result<Option<Table<'d>>, ConfigError> {
        if self
            .find(key)
            .is_some_and(|(_, v)| matches!(v.get_ref(), DeValue::Table(_)))
        {
            return self.sub(key, false);
        }
        Ok(None)
    }
    pub(crate) fn sub(&mut self, key: &str, named: bool) -> Result<Option<Table<'d>>, ConfigError> {
        let Some((k, v)) = self.take(key) else {
            return Ok(None);
        };
        let (p, l) = (join(&self.path, key), line_at(self.src, k.span().start));
        let schema = join(&self.schema, if named { "*" } else { key });
        match v.get_ref() {
            DeValue::Table(t) => Ok(Some(self.child(p, schema, l, t))),
            _ => Err(ConfigError::at(p, "expected a table").on_line(l)),
        }
    }
    pub(crate) fn tables(&mut self, key: &str) -> Result<Option<Vec<Table<'d>>>, ConfigError> {
        let Some((_, v)) = self.take(key) else {
            return Ok(None);
        };
        let DeValue::Array(arr) = v.get_ref() else {
            return Err(self.err(key, "expected a list of tables"));
        };
        let (base, schema) = (join(&self.path, key), join(&self.schema, key));
        let mut out = Vec::with_capacity(arr.len());
        for (i, item) in arr.iter().enumerate() {
            let (p, l) = (format!("{base}[{i}]"), line_at(self.src, item.span().start));
            let DeValue::Table(t) = item.get_ref() else {
                return Err(ConfigError::at(p, "expected a table").on_line(l));
            };
            out.push(self.child(p, schema.clone(), l, t));
        }
        Ok(Some(out))
    }
    pub(crate) fn commands(
        &mut self,
        key: &str,
        allow_empty: bool,
    ) -> Result<Option<Vec<String>>, ConfigError> {
        let Some((_, v)) = self.take(key) else {
            return Ok(None);
        };
        let m = "expected a command string or a list of them";
        let cmds = str_list(v.get_ref(), true).ok_or_else(|| self.err(key, m))?;
        let blank = cmds
            .iter()
            .any(|c| text::trimming(c, text::CharacterSet::WhitespacesAndNewlines).is_empty());
        if (cmds.is_empty() && !allow_empty) || blank {
            return Err(self.err(key, "commands can't be empty"));
        }
        Ok(Some(cmds))
    }
    pub(crate) fn done(&self) -> Result<bool, ConfigError> {
        let mut warned = false;
        for (key, off) in sorted_keys(self.table) {
            if self.used.contains(text::nfc(key).as_ref()) {
                continue;
            }
            let (p, l) = (join(&self.path, key), line_at(self.src, off));
            match removed_msg(&self.schema, key) {
                Some(m) => {
                    warned = true;
                    self.sink
                        .borrow_mut()
                        .push(ConfigWarning::at(p, m).on_line(l));
                }
                None => return Err(ConfigError::at(p, "unknown key").on_line(l)),
            }
        }
        Ok(warned)
    }
}
