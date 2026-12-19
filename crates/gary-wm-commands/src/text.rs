use std::borrow::Cow;

use gary_wm_types::swift::text;

pub(crate) fn pop_word(rest: &mut &str) -> Option<String> {
    let (mut word, mut open, mut q, mut end) = (String::new(), false, None, rest.len());
    for (idx, c) in rest.char_indices() {
        match q {
            Some(ch) if c == ch => q = None,
            Some(_) => word.push(c),
            None if matches!(c, '\'' | '"') => (open, q) = (true, Some(c)),
            None if text::scalar_is_whitespace(c) => {
                if open {
                    end = idx;
                    break;
                }
            }
            None => (open, ()) = (true, word.push(c)),
        }
    }
    *rest = rest.get(end..).unwrap_or_default();
    open.then_some(word)
}

/// ```
/// use gary_wm_commands::{words};
/// assert_eq!(words(r#"a "b 'c'" '' d"#), ["a", "b 'c'", "", "d"]);
/// ```
pub fn words(line: &str) -> Vec<String> {
    let (mut out, mut rest) = (Vec::new(), line);
    while let Some(word) = pop_word(&mut rest) {
        out.push(word);
    }
    out
}

/// ```
/// use gary_wm_commands::{line, words};
/// let args = ["list-windows", "--format", "%{window-id} | %{app-name}", "it's"];
/// assert_eq!(words(&line(&args)), args);
/// assert_eq!(line(&["workspace", "3"]), "workspace 3");
/// ```
pub fn line<S: AsRef<str>>(args: &[S]) -> String {
    let raw = args
        .first()
        .is_some_and(|a| a.as_ref() == "exec-and-forget");
    let mut out = String::new();
    for (i, a) in args.iter().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        let s = if raw {
            Cow::Borrowed(a.as_ref())
        } else {
            quote(a.as_ref())
        };
        out.push_str(&s);
    }
    out
}

pub(crate) fn quote(w: &str) -> Cow<'_, str> {
    let sp = |c| text::scalar_is_whitespace(c) || matches!(c, '\'' | '"');
    if !w.is_empty() && !w.chars().any(sp) {
        Cow::Borrowed(w)
    } else if !w.contains('\'') {
        Cow::Owned(format!("'{w}'"))
    } else if !w.contains('"') {
        Cow::Owned(format!("\"{w}\""))
    } else {
        Cow::Owned(format!("'{}'", w.replace('\'', "'\"'\"'")))
    }
}
