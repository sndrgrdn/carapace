use crate::Rect;

pub fn max(x: f64, y: f64) -> f64 {
    if y >= x { y } else { x }
}
pub fn min(x: f64, y: f64) -> f64 {
    if y < x { y } else { x }
}
pub fn describe(value: f64) -> String {
    if value.is_nan() {
        return "nan".to_owned();
    }
    let s = if value.is_sign_negative() { "-" } else { "" };
    if value.is_infinite() || value == 0.0 {
        return format!("{s}{}", if value.is_infinite() { "inf" } else { "0.0" });
    }
    let sci = format!("{:e}", value.abs());
    let (m, e) = sci.split_once('e').unwrap_or((&sci, "0"));
    let d: String = m.chars().filter(char::is_ascii_digit).collect();
    let d = d.trim_end_matches('0');
    let exp: i32 = e.parse().unwrap_or(0);
    if exp < -4 || value.abs() > 9_007_199_254_740_992.0 {
        let (a, b) = d.split_at(1);
        let es = if exp < 0 { '-' } else { '+' };
        let dot = if b.is_empty() { "" } else { "." };
        return format!("{s}{a}{dot}{b}e{es}{:02}", exp.unsigned_abs());
    }
    let pt = exp + 1;
    let u = pt.unsigned_abs() as usize;
    if pt <= 0 {
        format!("{s}0.{}{d}", "0".repeat(u))
    } else if d.len() <= u {
        format!("{s}{d}{}.0", "0".repeat(u - d.len()))
    } else {
        format!("{s}{}.{}", &d[..u], &d[u..])
    }
}
pub fn describe_rect(r: Rect) -> String {
    let (o, s) = (r.origin, r.size);
    let (x, y, w, h) = (
        describe(o.x),
        describe(o.y),
        describe(s.width),
        describe(s.height),
    );
    format!("({x}, {y}, {w}, {h})")
}

pub mod text {
    use std::borrow::Cow;
    use std::cmp::Ordering;
    use std::fmt;
    use std::hash::{Hash, Hasher};

    use unicode_normalization::UnicodeNormalization;
    use unicode_segmentation::UnicodeSegmentation;

    pub fn characters(text: &str) -> impl Iterator<Item = &str> + Clone {
        text.graphemes(true)
    }
    pub fn character_count(text: &str) -> usize {
        characters(text).count()
    }
    pub fn scalar_is_whitespace(c: char) -> bool {
        c.is_whitespace()
    }
    pub fn is_whitespace(character: &str) -> bool {
        character.chars().next().is_some_and(char::is_whitespace)
    }
    pub fn nfc(text: &str) -> Cow<'_, str> {
        if text.chars().all(|c| u32::from(c) < 0xC0) {
            return Cow::Borrowed(text);
        }
        let n: String = text.nfc().collect();
        if n == text {
            Cow::Borrowed(text)
        } else {
            Cow::Owned(n)
        }
    }
    pub fn equal(a: &str, b: &str) -> bool {
        a == b || nfc(a) == nfc(b)
    }
    pub fn less(a: &str, b: &str) -> bool {
        compare(a, b) == Ordering::Less
    }
    pub fn compare(a: &str, b: &str) -> Ordering {
        if a == b {
            Ordering::Equal
        } else if a.starts_with(b) || b.starts_with(a) {
            a.len().cmp(&b.len())
        } else {
            nfc(a).as_bytes().cmp(nfc(b).as_bytes())
        }
    }
    pub fn has_prefix(text: &str, prefix: &str) -> bool {
        let mut own = characters(text);
        characters(prefix).all(|e| own.next().is_some_and(|c| equal(c, e)))
    }
    pub fn lowercased(text: &str) -> String {
        text.to_lowercase()
    }
    pub fn split<'a>(text: &'a str, sep: &str, omit: bool) -> Vec<&'a str> {
        split_where(text, omit, |c| equal(c, sep))
    }
    pub fn split_whitespace(text: &str) -> Vec<&str> {
        split_where(text, true, is_whitespace)
    }
    fn split_where(text: &str, omit: bool, is_sep: impl Fn(&str) -> bool) -> Vec<&str> {
        let (mut out, mut start, mut i) = (Vec::new(), 0, 0);
        for c in characters(text) {
            if is_sep(c) {
                if !omit || i > start {
                    out.push(text.get(start..i).unwrap_or_default());
                }
                start = i + c.len();
            }
            i += c.len();
        }
        if !omit || text.len() > start {
            out.push(text.get(start..).unwrap_or_default());
        }
        out
    }
    pub fn drop_while(text: &str, pred: impl Fn(&str) -> bool) -> &str {
        let n: usize = characters(text).take_while(|c| pred(c)).map(str::len).sum();
        text.get(n..).unwrap_or_default()
    }
    pub fn drop_first(text: &str, count: usize) -> &str {
        let n: usize = characters(text).take(count).map(str::len).sum();
        text.get(n..).unwrap_or_default()
    }
    pub fn first_index(text: &str, target: &str) -> Option<usize> {
        let mut i = 0;
        for c in characters(text) {
            if equal(c, target) {
                return Some(i);
            }
            i += c.len();
        }
        None
    }

    #[derive(Clone)]
    pub struct Key(String, Option<Box<str>>);
    impl Key {
        pub fn new(spelling: impl Into<String>) -> Self {
            let s = spelling.into();
            let n = match nfc(&s) {
                Cow::Borrowed(_) => None,
                Cow::Owned(n) => Some(n.into_boxed_str()),
            };
            Self(s, n)
        }
        pub fn as_str(&self) -> &str {
            &self.0
        }
        pub fn normalized(&self) -> &str {
            self.1.as_deref().unwrap_or(&self.0)
        }
    }
    impl PartialEq for Key {
        fn eq(&self, o: &Self) -> bool {
            self.normalized() == o.normalized()
        }
    }
    impl Eq for Key {}
    impl PartialOrd for Key {
        fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
            Some(self.cmp(o))
        }
    }
    impl Ord for Key {
        fn cmp(&self, o: &Self) -> Ordering {
            self.normalized().cmp(o.normalized())
        }
    }
    impl Hash for Key {
        fn hash<H: Hasher>(&self, s: &mut H) {
            self.normalized().hash(s);
        }
    }
    impl fmt::Debug for Key {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            fmt::Debug::fmt(&self.0, f)
        }
    }
    impl From<&str> for Key {
        fn from(s: &str) -> Self {
            Self::new(s)
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    pub enum CharacterSet {
        Whitespaces,
        WhitespacesAndNewlines,
        Newlines,
    }
    impl CharacterSet {
        pub fn contains(self, c: char) -> bool {
            let ws = matches!(
                c,
                '\t' | ' ' | '\u{A0}' | '\u{1680}' | '\u{2000}'
                    ..='\u{200B}' | '\u{202F}' | '\u{205F}' | '\u{3000}'
            );
            let nl = matches!(
                c,
                '\n' | '\u{B}' | '\u{C}' | '\r' | '\u{85}' | '\u{2028}' | '\u{2029}'
            );
            match self {
                Self::Whitespaces => ws,
                Self::Newlines => nl,
                Self::WhitespacesAndNewlines => ws || nl,
            }
        }
    }
    pub fn trimming(text: &str, set: CharacterSet) -> &str {
        text.trim_matches(|c| set.contains(c))
    }
}
