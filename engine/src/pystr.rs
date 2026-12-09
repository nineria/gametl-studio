//! Python string behaviour the stored texts depend on: `repr()` (problem messages name codes as `'\\N[1]'`, and
//! the history keeps them), reading such a literal back (`ast.literal_eval`), `str.strip()` and `str.isspace()`.

/// Python's `str.isspace()` / the whitespace `str.split()` and `str.strip()` use (it adds \x1c-\x1f).
pub fn is_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// Python's `str.splitlines()`.
pub fn splitlines(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut it = s.char_indices().peekable();
    while let Some((i, c)) = it.next() {
        if matches!(
            c,
            '\n' | '\r' | '\u{b}' | '\u{c}' | '\u{1c}' | '\u{1d}' | '\u{1e}' | '\u{85}' | '\u{2028}' | '\u{2029}'
        ) {
            out.push(&s[start..i]);
            start = i + c.len_utf8();
            if c == '\r' && it.peek().is_some_and(|(_, n)| *n == '\n') {
                it.next();
                start += 1;
            }
        }
    }
    if start < s.len() {
        out.push(&s[start..]);
    }
    out
}

pub fn strip(s: &str) -> &str {
    s.trim_matches(is_space)
}

/// `text[0].upper() + text[1:]`.
pub fn upper_first(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

/// Characters `repr()` writes as an escape (`str.isprintable()` is false): controls, format characters, separators
/// other than the space, private use. Unassigned code points are not listed (not met in game codes).
fn unprintable(c: char) -> bool {
    let u = c as u32;
    matches!(u,
        0x00..=0x1f | 0x7f..=0xa0 | 0xad | 0x600..=0x605 | 0x61c | 0x6dd | 0x70f | 0x890..=0x891 | 0x8e2 | 0x1680
        | 0x180e | 0x2000..=0x200f | 0x2028..=0x202f | 0x205f..=0x2064 | 0x2066..=0x206f | 0x3000 | 0xe000..=0xf8ff
        | 0xfeff | 0xfff9..=0xfffb | 0x110bd | 0x110cd | 0x13430..=0x1343f | 0x1bca0..=0x1bca3 | 0x1d173..=0x1d17a
        | 0xe0001 | 0xe0020..=0xe007f | 0xf0000..=0xffffd | 0x100000..=0x10fffd)
}

/// Python's `repr(str)`.
pub fn repr(s: &str) -> String {
    let q = if s.contains('\'') && !s.contains('"') { '"' } else { '\'' };
    let mut out = String::from(q);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == q => {
                out.push('\\');
                out.push(c);
            }
            c if unprintable(c) => {
                let u = c as u32;
                out.push_str(&if u < 0x100 {
                    format!("\\x{u:02x}")
                } else if u < 0x10000 {
                    format!("\\u{u:04x}")
                } else {
                    format!("\\U{u:08x}")
                });
            }
            c => out.push(c),
        }
    }
    out.push(q);
    out
}

/// Python's `repr()` of a value read from JSON: `{'total': 1, 'done': None}`, `['a', 'b']`, `True`.
pub fn repr_value(v: &serde_json::Value) -> String {
    use serde_json::Value;
    match v {
        Value::Null => "None".into(),
        Value::Bool(b) => if *b { "True" } else { "False" }.into(),
        Value::Number(n) if n.is_f64() => crate::pyjson::float_repr(n.as_f64().unwrap_or(0.0)),
        Value::Number(n) => n.to_string(),
        Value::String(s) => repr(s),
        Value::Array(a) => format!("[{}]", a.iter().map(repr_value).collect::<Vec<_>>().join(", ")),
        Value::Object(m) => {
            format!(
                "{{{}}}",
                m.iter().map(|(k, x)| format!("{}: {}", repr(k), repr_value(x))).collect::<Vec<_>>().join(", ")
            )
        }
    }
}

/// Python's `str()` of a value read from JSON (a text as it is, anything else as `repr()`).
pub fn str_value(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::String(s) => s.clone(),
        other => repr_value(other),
    }
}

/// A string literal as `repr()` writes it, read back (`ast.literal_eval`); None when it isn't one.
pub fn literal(s: &str) -> Option<String> {
    let q = s.chars().next().filter(|c| *c == '\'' || *c == '"')?;
    let inner = s.strip_prefix(q)?.strip_suffix(q)?;
    let mut out = String::new();
    let mut it = inner.chars();
    while let Some(c) = it.next() {
        if c == q {
            return None; // an unescaped quote: not one literal
        }
        if c != '\\' {
            out.push(c);
            continue;
        }
        let e = it.next()?;
        let hex = |it: &mut std::str::Chars, n: usize| -> Option<char> {
            let h: String = it.take(n).collect();
            if h.len() != n {
                return None;
            }
            char::from_u32(u32::from_str_radix(&h, 16).ok()?)
        };
        match e {
            'n' => out.push('\n'),
            'r' => out.push('\r'),
            't' => out.push('\t'),
            '\\' | '\'' | '"' => out.push(e),
            'x' => out.push(hex(&mut it, 2)?),
            'u' => out.push(hex(&mut it, 4)?),
            'U' => out.push(hex(&mut it, 8)?),
            other => {
                out.push('\\');
                out.push(other);
            }
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repr_like_python() {
        // ~ stands for a backslash in the expected text
        let esc = |s: &str| s.replace('~', "\\");
        assert_eq!(repr(&esc("~N[1]")), esc("'~~N[1]'"));
        assert_eq!(repr("it's"), "\"it's\"");
        assert_eq!(repr("a'b\"c"), esc("'a~'b\"c'"));
        assert_eq!(repr("x\ny\u{3000}z\u{7}"), esc("'x~ny~u3000z~x07'"));
        assert_eq!(repr("「はい」"), "'「はい」'");
        for s in ["~N[1]", "it's", "a'b\"c", "x\ny\u{3000}z\u{7}", "<名前>"] {
            assert_eq!(literal(&repr(&esc(s))).as_deref(), Some(esc(s).as_str()));
        }
        assert_eq!(literal("'a'b'"), None);
    }
}
