//! JSON written exactly like Python's `json.dumps`: `", "` and `": "` between items, floats as Python's `repr`,
//! and with `ascii` every character outside space..`~` as `\uXXXX` (the default `ensure_ascii=True`). The databases
//! hold values both engines write, so the bytes stay the same whichever engine wrote them.
use serde_json::Value;
use std::fmt::Write;

pub fn dumps(v: &Value, ascii: bool) -> String {
    let mut out = String::new();
    write_value(&mut out, v, ascii);
    out
}

/// `json.dumps(v, ensure_ascii=False, separators=(",", ":"))`
pub fn dumps_compact(v: &Value) -> String {
    let mut out = String::new();
    write_compact(&mut out, v);
    out
}

fn write_compact(out: &mut String, v: &Value) {
    match v {
        Value::Array(a) => {
            out.push('[');
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_compact(out, x);
            }
            out.push(']');
        }
        Value::Object(m) => {
            out.push('{');
            for (i, (k, x)) in m.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_str(out, k, false);
                out.push(':');
                write_compact(out, x);
            }
            out.push('}');
        }
        other => write_value(out, other, false),
    }
}

/// Why `loads` gave no value.
#[derive(Debug, PartialEq)]
pub enum LoadError {
    /// not JSON (json.loads raises an error)
    Invalid,
    /// JSON whose value this engine can't hold as Python does: a lone surrogate, NaN, Infinity, an integer beyond 64 bits
    Unsupported,
}

/// `json.loads`: the same values, numbers and duplicate keys as Python's reader.
pub fn loads(text: &str) -> Result<Value, LoadError> {
    let mut r = Reader { b: text.as_bytes(), s: text, i: 0 };
    r.space();
    let v = r.value(0)?;
    r.space();
    if r.i != r.b.len() {
        return Err(LoadError::Invalid);
    }
    Ok(v)
}

struct Reader<'a> {
    b: &'a [u8],
    s: &'a str,
    i: usize,
}

impl Reader<'_> {
    fn space(&mut self) {
        while matches!(self.b.get(self.i), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.i += 1;
        }
    }

    fn word(&mut self, w: &str, v: Value) -> Result<Value, LoadError> {
        if self.s[self.i..].starts_with(w) {
            self.i += w.len();
            Ok(v)
        } else {
            Err(LoadError::Invalid)
        }
    }

    fn value(&mut self, depth: usize) -> Result<Value, LoadError> {
        if depth > 900 {
            return Err(LoadError::Unsupported);
        }
        match self.b.get(self.i) {
            Some(b'"') => self.string().map(Value::String),
            Some(b'{') => self.object(depth),
            Some(b'[') => self.array(depth),
            Some(b't') => self.word("true", Value::Bool(true)),
            Some(b'f') => self.word("false", Value::Bool(false)),
            Some(b'n') => self.word("null", Value::Null),
            Some(b'N') if self.s[self.i..].starts_with("NaN") => Err(LoadError::Unsupported),
            Some(b'I') if self.s[self.i..].starts_with("Infinity") => Err(LoadError::Unsupported),
            Some(b'-') if self.s[self.i..].starts_with("-Infinity") => Err(LoadError::Unsupported),
            Some(b'-' | b'0'..=b'9') => self.number(),
            _ => Err(LoadError::Invalid),
        }
    }

    fn digits(&mut self) -> usize {
        let at = self.i;
        while matches!(self.b.get(self.i), Some(b'0'..=b'9')) {
            self.i += 1;
        }
        self.i - at
    }

    fn number(&mut self) -> Result<Value, LoadError> {
        let start = self.i;
        if self.b[self.i] == b'-' {
            self.i += 1;
        }
        if self.b.get(self.i) == Some(&b'0') {
            self.i += 1;
        } else if self.digits() == 0 {
            return Err(LoadError::Invalid);
        }
        let mut float = false;
        if self.b.get(self.i) == Some(&b'.') {
            let at = self.i;
            self.i += 1;
            if self.digits() == 0 {
                self.i = at; // "1." reads as 1, then whatever follows fails
            } else {
                float = true;
            }
        }
        if matches!(self.b.get(self.i), Some(b'e' | b'E')) {
            let at = self.i;
            self.i += 1;
            if matches!(self.b.get(self.i), Some(b'+' | b'-')) {
                self.i += 1;
            }
            if self.digits() == 0 {
                self.i = at;
            } else {
                float = true;
            }
        }
        let t = &self.s[start..self.i];
        if float {
            let f: f64 = t.parse().map_err(|_| LoadError::Invalid)?;
            return serde_json::Number::from_f64(f).map(Value::Number).ok_or(LoadError::Unsupported);
        }
        if t == "-0" {
            return Ok(Value::from(0));
        }
        if let Ok(n) = t.parse::<i64>() {
            return Ok(Value::from(n));
        }
        t.parse::<u64>().map(Value::from).map_err(|_| LoadError::Unsupported)
    }

    fn hex4(&self, at: usize) -> Result<u32, LoadError> {
        let h = self.b.get(at..at + 4).ok_or(LoadError::Invalid)?;
        if !h.iter().all(u8::is_ascii_hexdigit) {
            return Err(LoadError::Invalid);
        }
        u32::from_str_radix(std::str::from_utf8(h).map_err(|_| LoadError::Invalid)?, 16).map_err(|_| LoadError::Invalid)
    }

    fn string(&mut self) -> Result<String, LoadError> {
        self.i += 1;
        let mut out = String::new();
        loop {
            let at = self.i;
            while !matches!(self.b.get(self.i), None | Some(b'"' | b'\\' | 0..=0x1f)) {
                self.i += 1;
            }
            out.push_str(&self.s[at..self.i]);
            match self.b.get(self.i) {
                Some(b'"') => {
                    self.i += 1;
                    return Ok(out);
                }
                Some(b'\\') => {}
                _ => return Err(LoadError::Invalid),
            }
            let c = *self.b.get(self.i + 1).ok_or(LoadError::Invalid)?;
            self.i += 2;
            match c {
                b'"' => out.push('"'),
                b'\\' => out.push('\\'),
                b'/' => out.push('/'),
                b'b' => out.push('\u{8}'),
                b'f' => out.push('\u{c}'),
                b'n' => out.push('\n'),
                b'r' => out.push('\r'),
                b't' => out.push('\t'),
                b'u' => {
                    let u = self.hex4(self.i)?;
                    self.i += 4;
                    if (0xdc00..0xe000).contains(&u) {
                        return Err(LoadError::Unsupported);
                    }
                    if (0xd800..0xdc00).contains(&u) {
                        let low = (self.b.get(self.i..self.i + 2) == Some(b"\\u")).then(|| self.hex4(self.i + 2));
                        let Some(Ok(low)) = low.filter(|l| matches!(l, Ok(0xdc00..0xe000))) else {
                            return Err(LoadError::Unsupported);
                        };
                        self.i += 6;
                        let cp = 0x10000 + ((u - 0xd800) << 10) + (low - 0xdc00);
                        out.push(char::from_u32(cp).ok_or(LoadError::Unsupported)?);
                    } else {
                        out.push(char::from_u32(u).ok_or(LoadError::Unsupported)?);
                    }
                }
                _ => return Err(LoadError::Invalid),
            }
        }
    }

    fn array(&mut self, depth: usize) -> Result<Value, LoadError> {
        self.i += 1;
        let mut out = Vec::new();
        self.space();
        if self.b.get(self.i) == Some(&b']') {
            self.i += 1;
            return Ok(Value::Array(out));
        }
        loop {
            out.push(self.value(depth + 1)?);
            self.space();
            match self.b.get(self.i) {
                Some(b',') => {
                    self.i += 1;
                    self.space();
                }
                Some(b']') => {
                    self.i += 1;
                    return Ok(Value::Array(out));
                }
                _ => return Err(LoadError::Invalid),
            }
        }
    }

    fn object(&mut self, depth: usize) -> Result<Value, LoadError> {
        self.i += 1;
        let mut out = serde_json::Map::new();
        self.space();
        if self.b.get(self.i) == Some(&b'}') {
            self.i += 1;
            return Ok(Value::Object(out));
        }
        loop {
            if self.b.get(self.i) != Some(&b'"') {
                return Err(LoadError::Invalid);
            }
            let k = self.string()?;
            self.space();
            if self.b.get(self.i) != Some(&b':') {
                return Err(LoadError::Invalid);
            }
            self.i += 1;
            self.space();
            let v = self.value(depth + 1)?;
            out.insert(k, v);
            self.space();
            match self.b.get(self.i) {
                Some(b',') => {
                    self.i += 1;
                    self.space();
                }
                Some(b'}') => {
                    self.i += 1;
                    return Ok(Value::Object(out));
                }
                _ => return Err(LoadError::Invalid),
            }
        }
    }
}

/// `json.dumps(v, indent=n)`: one item per line, `,` between items, `": "` after keys.
pub fn dumps_indent(v: &Value, indent: usize, ascii: bool) -> String {
    let mut out = String::new();
    write_indented(&mut out, v, indent, 0, ascii);
    out
}

fn write_indented(out: &mut String, v: &Value, indent: usize, level: usize, ascii: bool) {
    let pad = |n: usize| format!("\n{}", " ".repeat(indent * n));
    match v {
        Value::Array(a) if !a.is_empty() => {
            out.push('[');
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&pad(level + 1));
                write_indented(out, x, indent, level + 1, ascii);
            }
            out.push_str(&pad(level));
            out.push(']');
        }
        Value::Object(m) if !m.is_empty() => {
            out.push('{');
            for (i, (k, x)) in m.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&pad(level + 1));
                write_str(out, k, ascii);
                out.push_str(": ");
                write_indented(out, x, indent, level + 1, ascii);
            }
            out.push_str(&pad(level));
            out.push('}');
        }
        other => write_value(out, other, ascii),
    }
}

/// `json.dumps(v, sort_keys=True)`: every object's keys in order (Python compares them as text, by code point).
pub fn dumps_sorted(v: &Value, ascii: bool) -> String {
    dumps(&sorted(v), ascii)
}

fn sorted(v: &Value) -> Value {
    match v {
        Value::Object(m) => {
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort_by(|a, b| a.chars().cmp(b.chars()));
            Value::Object(keys.into_iter().map(|k| (k.clone(), sorted(&m[k]))).collect())
        }
        Value::Array(a) => Value::Array(a.iter().map(sorted).collect()),
        other => other.clone(),
    }
}

fn write_value(out: &mut String, v: &Value, ascii: bool) {
    match v {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => {
            if n.is_f64() {
                out.push_str(&float_repr(n.as_f64().unwrap_or(0.0)));
            } else {
                out.push_str(&n.to_string());
            }
        }
        Value::String(s) => write_str(out, s, ascii),
        Value::Array(a) => {
            out.push('[');
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                write_value(out, x, ascii);
            }
            out.push(']');
        }
        Value::Object(m) => {
            out.push('{');
            for (i, (k, x)) in m.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                write_str(out, k, ascii);
                out.push_str(": ");
                write_value(out, x, ascii);
            }
            out.push('}');
        }
    }
}

fn write_str(out: &mut String, s: &str, ascii: bool) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c if ascii && !(' '..='~').contains(&c) => {
                let mut buf = [0u16; 2];
                for unit in c.encode_utf16(&mut buf) {
                    let _ = write!(out, "\\u{:04x}", unit);
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Python's `repr(float)`: the shortest digits that read back the same, positional from 1e-4 up to 1e16,
/// otherwise `1.5e+16` / `1e-05`.
pub fn float_repr(f: f64) -> String {
    if f.is_nan() {
        return "NaN".into();
    }
    if f.is_infinite() {
        return if f > 0.0 { "Infinity" } else { "-Infinity" }.into();
    }
    if f == 0.0 {
        return if f.is_sign_negative() { "-0.0" } else { "0.0" }.into();
    }
    let sci = format!("{:e}", f); // shortest round-trip digits: "-1.5e16", "1e-5"
    let (mant, exp) = sci.split_once('e').unwrap_or((&sci, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    let (sign, mant) = mant.strip_prefix('-').map_or(("", mant), |m| ("-", m));
    let digits: String = mant.chars().filter(|c| *c != '.').collect();
    if (-4..16).contains(&exp) {
        let point = exp + 1; // digits before the decimal point
        let s = if point <= 0 {
            format!("0.{}{}", "0".repeat((-point) as usize), digits)
        } else if point as usize >= digits.len() {
            format!("{}{}.0", digits, "0".repeat(point as usize - digits.len()))
        } else {
            format!("{}.{}", &digits[..point as usize], &digits[point as usize..])
        };
        format!("{sign}{s}")
    } else {
        format!("{sign}{mant}e{}{:02}", if exp < 0 { '-' } else { '+' }, exp.abs())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn floats_like_python() {
        for (f, s) in [
            (0.1, "0.1"),
            (1.0, "1.0"),
            (1730000000.123, "1730000000.123"),
            (1e16, "1e+16"),
            (1.5e16, "1.5e+16"),
            (1e-5, "1e-05"),
            (0.0001, "0.0001"),
            (123456789012345.6, "123456789012345.6"),
            (-2.5, "-2.5"),
            (100.0, "100.0"),
        ] {
            assert_eq!(float_repr(f), s);
        }
    }

    #[test]
    fn reads_like_python() {
        let v = loads(r#" {"a": [1, 1.0, -0, 1e3, 1.5E-2, true, null], "b": "x\nあ😀", "a2": {}, "c": []} "#).unwrap();
        assert_eq!(
            dumps_compact(&v),
            "{\"a\":[1,1.0,0,1000.0,0.015,true,null],\"b\":\"x\\n\u{3042}\u{1f600}\",\"a2\":{},\"c\":[]}"
        );
        let dup = loads(r#"{"a":1,"b":2,"a":3}"#).unwrap();
        assert_eq!(dumps_compact(&dup), r#"{"a":3,"b":2}"#);
        for bad in ["", "[1,]", "{\"a\":1,}", "01", "1.", "'a'", "\"a\nb\"", "[1] 2", "\"\\x\""] {
            assert_eq!(loads(bad), Err(LoadError::Invalid), "{bad}");
        }
        for odd in ["NaN", "[Infinity]", "-Infinity", "1e999", "99999999999999999999", "\"\\ud83d\"", "\"\\ude00x\""] {
            assert_eq!(loads(odd), Err(LoadError::Unsupported), "{odd}");
        }
    }

    #[test]
    fn separators_and_escapes() {
        let v = json!({"sort": "name", "tags": ["RPG", "完成"], "all": false, "n": 1});
        // ~ stands for a backslash in the expected text
        let esc = |s: &str| s.replace('~', "\\");
        assert_eq!(dumps(&v, true), esc(r#"{"sort": "name", "tags": ["RPG", "~u5b8c~u6210"], "all": false, "n": 1}"#));
        assert_eq!(dumps(&v, false), r#"{"sort": "name", "tags": ["RPG", "完成"], "all": false, "n": 1}"#);
        assert_eq!(dumps(&json!("a\"\\\n\u{1}\u{7f}😀"), true), esc(r#""a~"~~~n~u0001~u007f~ud83d~ude00""#));
    }
}
