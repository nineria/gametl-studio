//! Executable JavaScript string literals (not comments, not regexes) and their role (adapters/rpgmaker/jsscan.py).
//! Offsets are Python's: positions in a text of characters, kept as `Vec<char>`. Bytes that aren't UTF-8 stay in place
//! as one character each from a private range, as Python's surrogateescape keeps them, so the file can be written back.
use super::CANT_READ;
use crate::text::{has_japanese, re};
use regex::{Regex, RegexBuilder};
use std::collections::HashSet;
use std::path::Path;
use std::sync::LazyLock;

/// A byte that isn't UTF-8 becomes `ESCAPED + byte`.
const ESCAPED: u32 = 0x10FF00;

/// A character standing for a raw byte: Python's text would hold a lone surrogate here, which it can't store.
pub fn has_escapes(s: &str) -> bool {
    s.chars().any(|c| c as u32 >= ESCAPED)
}

pub fn rx(p: &str) -> Regex {
    RegexBuilder::new(p).size_limit(1 << 28).build().unwrap_or_else(|e| panic!("bad pattern {p}: {e}"))
}

pub struct Lit {
    /// index of the opening quote
    pub start: usize,
    /// index after the closing quote (one past the end of the text after a backslash at its very end)
    pub end: usize,
    pub quote: char,
    pub line: usize,
    /// the content between the quotes, still escaped
    pub raw: String,
    pub raw_chars: Vec<char>,
}

/// jsscan.read_source: decoded exactly (no newline translation) so literal offsets are stable.
pub fn read_source(path: &Path) -> Result<Vec<char>, String> {
    let raw = std::fs::read(path).map_err(|e| e.to_string())?;
    decode_source(&raw)
}

pub fn decode_source(raw: &[u8]) -> Result<Vec<char>, String> {
    let raw = raw.strip_prefix(b"\xef\xbb\xbf").unwrap_or(raw);
    let mut out = Vec::with_capacity(raw.len());
    for chunk in raw.utf8_chunks() {
        for c in chunk.valid().chars() {
            if c as u32 >= ESCAPED {
                return Err(CANT_READ.into());
            }
            out.push(c);
        }
        for b in chunk.invalid() {
            out.push(char::from_u32(ESCAPED + *b as u32).unwrap_or('\u{fffd}'));
        }
    }
    Ok(out)
}

/// `text.encode("utf-8", errors="surrogateescape")`
pub fn encode_source(text: &[char]) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    let mut buf = [0u8; 4];
    for c in text {
        if *c as u32 >= ESCAPED {
            out.push((*c as u32 - ESCAPED) as u8);
        } else {
            out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
        }
    }
    out
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

fn starts(src: &[char], i: usize, what: &[char]) -> bool {
    src.get(i..i + what.len()) == Some(what)
}

/// Every string/template literal in executable code.
pub fn scan(src: &[char]) -> Vec<Lit> {
    const PRECEDERS: &str = "(,=:[!&|?{};+-*%<>~^";
    const KEYWORDS: &[&str] =
        &["return", "typeof", "case", "do", "else", "in", "of", "new", "delete", "void", "throw", "yield", "await"];
    let mut out = Vec::new();
    let n = src.len();
    let (mut i, mut line) = (0, 1);
    let mut last_sig: Option<char> = None; // last significant non-space character
    let mut last_word = String::new();
    while i < n {
        let c = src[i];
        if c == '\n' {
            line += 1;
            i += 1;
            continue;
        }
        if matches!(c, ' ' | '\t' | '\r' | '\u{feff}') {
            i += 1;
            continue;
        }
        if starts(src, i, &['/', '/']) {
            i = src[i..].iter().position(|x| *x == '\n').map_or(n, |p| i + p);
            continue;
        }
        if starts(src, i, &['/', '*']) {
            let j = (i + 2..n.saturating_sub(1)).find(|k| src[*k] == '*' && src[*k + 1] == '/').map_or(n, |k| k + 2);
            line += src[i..j].iter().filter(|x| **x == '\n').count();
            i = j;
            continue;
        }
        if matches!(c, '"' | '\'' | '`') {
            let (start, startline) = (i, line);
            i += 1;
            let mut depth = 0;
            while i < n {
                let ch = src[i];
                if ch == '\\' {
                    if src.get(i + 1) == Some(&'\n') {
                        line += 1;
                    }
                    i += 2;
                    continue;
                }
                if ch == '\n' {
                    line += 1;
                    if c != '`' {
                        break; // unterminated ordinary string: stop at end of line
                    }
                }
                if c == '`' {
                    if starts(src, i, &['$', '{']) {
                        depth += 1;
                        i += 2;
                        continue;
                    }
                    if ch == '}' && depth > 0 {
                        depth -= 1;
                        i += 1;
                        continue;
                    }
                }
                if ch == c && depth == 0 {
                    i += 1;
                    break;
                }
                i += 1;
            }
            let (a, b) = (start + 1, i.saturating_sub(1).min(n));
            let raw_chars: Vec<char> = if a < b { src[a..b].to_vec() } else { Vec::new() };
            out.push(Lit { start, end: i, quote: c, line: startline, raw: raw_chars.iter().collect(), raw_chars });
            last_sig = Some(')');
            last_word.clear();
            continue;
        }
        if c == '/' && last_sig.is_none_or(|s| PRECEDERS.contains(s))
            || c == '/' && KEYWORDS.contains(&last_word.as_str())
        {
            // regex literal: skip to closing slash (respecting classes and escapes)
            i += 1;
            let mut in_class = false;
            while i < n && src[i] != '\n' {
                let ch = src[i];
                if ch == '\\' {
                    i += 2;
                    continue;
                }
                if ch == '[' {
                    in_class = true;
                } else if ch == ']' {
                    in_class = false;
                } else if ch == '/' && !in_class {
                    i += 1;
                    break;
                }
                i += 1;
            }
            while i < n && src[i].is_alphabetic() {
                i += 1;
            }
            last_sig = Some(')');
            last_word.clear();
            continue;
        }
        if is_word(c) {
            let j = src[i..].iter().position(|x| !is_word(*x)).map_or(n, |p| i + p);
            last_word = src[i..j].iter().collect();
            last_sig = Some('a');
            i = j;
            continue;
        }
        last_sig = Some(c);
        last_word.clear();
        i += 1;
    }
    out
}

pub fn japanese_literals(src: &[char]) -> Vec<Lit> {
    let mut lits = scan(src);
    lits.retain(|l| has_japanese(&l.raw));
    lits
}

/// JS escapes decoded; None for escapes that don't round-trip. A character Python's text would hold as a lone surrogate
/// (or an escape Python stops at) comes out as a raw-byte character, so the value is seen as one this engine can't keep.
pub fn decode(raw: &[char]) -> Option<String> {
    let bad = char::from_u32(ESCAPED).unwrap_or('\u{fffd}');
    let hex = |s: Option<&[char]>| -> Option<u32> {
        let s = s?;
        if !s.iter().all(char::is_ascii_hexdigit) {
            return None;
        }
        u32::from_str_radix(&s.iter().collect::<String>(), 16).ok()
    };
    let mut out = String::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        let ch = raw[i];
        if ch != '\\' {
            out.push(ch);
            i += 1;
            continue;
        }
        let nx = *raw.get(i + 1)?;
        let simple = match nx {
            'n' => Some("\n"),
            'r' => Some("\r"),
            't' => Some("\t"),
            'b' => Some("\u{8}"),
            'f' => Some("\u{c}"),
            'v' => Some("\u{b}"),
            '0' if !raw.get(i + 2).is_some_and(|c| c.is_numeric()) => Some("\0"),
            '\\' => Some("\\"),
            '\'' => Some("'"),
            '"' => Some("\""),
            '`' => Some("`"),
            '\n' => Some(""),
            _ => None,
        };
        if let Some(s) = simple {
            out.push_str(s);
            i += 2;
        } else if let (true, Some(v)) = (nx == 'x', hex(raw.get(i + 2..i + 4))) {
            out.push(char::from_u32(v).unwrap_or(bad));
            i += 4;
        } else if nx == 'u' && raw.get(i + 2) == Some(&'{') {
            let j = raw[i..].iter().position(|c| *c == '}')? + i;
            let v = raw.get(i + 3..j).and_then(|s| hex(Some(s)));
            out.push(v.and_then(char::from_u32).unwrap_or(bad));
            i = j + 1;
        } else if let (true, Some(v)) = (nx == 'u', hex(raw.get(i + 2..i + 6))) {
            out.push(char::from_u32(v).unwrap_or(bad));
            i += 6;
        } else {
            // Non-standard escapes such as "\C" are kept literally by JS (the backslash is dropped).
            out.push(nx);
            i += 2;
        }
    }
    Some(out)
}

static TEMPLATE_EXPR: LazyLock<Regex> = LazyLock::new(|| rx(r"\$\{[^{}]*\}"));

pub fn encode(value: &str, quote: char) -> String {
    let esc = |s: &str| -> String {
        let mut t = s.replace('\\', "\\\\");
        if quote != '`' {
            t = t.replace(quote, &format!("\\{quote}")).replace('\n', "\\n").replace('\r', "\\r");
        } else {
            t = t.replace('`', "\\`");
        }
        t.replace('\u{2028}', "\\u2028").replace('\u{2029}', "\\u2029")
    };
    if quote != '`' {
        return esc(value);
    }
    let mut out = String::new();
    let mut last = 0;
    for m in TEMPLATE_EXPR.find_iter(value) {
        out.push_str(&esc(&value[last..m.start()]));
        out.push_str(m.as_str());
        last = m.end();
    }
    out.push_str(&esc(&value[last..]));
    out
}

static VISIBLE_CALL: LazyLock<Regex> = LazyLock::new(|| {
    rx(concat!(
        r"(?:drawText(?:Ex)?|drawTextEx2|addCommand|setText|setHelpText|showText|\$gameMessage\.add|",
        r"\.add(?:Text|Message|Log)?|setTitle|setMessage|drawLabel|drawItemName|showMessage|",
        r"makeText|pushMessage|addLog|popup|notify|showNotification|drawTitle|TextManager\.\w+\s*=|textWidth|",
        r"\b\w*(?:[Cc]hoices?|[Cc]ommands|[Oo]ptions|[Ll]abels|[Tt]exts|[Ll]ines|[Mm]essages)\.push)",
        r#"\s*\(\s*(?:[^()'"`]{0,40},\s*)?$"#
    ))
});
static VISIBLE_PROP: LazyLock<Regex> = LazyLock::new(|| {
    rx(concat!(
        r"(?i)(?:\b|\.)(?:text|name|label|title|message|help|helpText|description|desc|caption|",
        r"header|footer|button|command|confirm|yes|no|ok|cancel|notice|tooltip|format|",
        r"textContent|innerText|placeholder)\s*[:=]\s*$"
    ))
});
static VISIBLE_ATTR: LazyLock<Regex> =
    LazyLock::new(|| rx(r#"(?i)setAttribute\(\s*['"](?:value|placeholder|title|alt|aria-label)['"]\s*,\s*$"#));
static INTERNAL_BEFORE: LazyLock<Regex> = LazyLock::new(|| {
    rx(concat!(
        r"(?:===|!==|==|!=|\bcase\s+|\brequire\(\s*|\bimport\s+|\bmeta\s*\[\s*|\.meta\.|getMeta\(\s*|",
        r"\.(?:indexOf|includes|startsWith|endsWith|match|test|split|search|replace|replaceAll|lastIndexOf|",
        r"hasOwnProperty|getItem|setItem|removeItem|getElementById|querySelector|on|off|emit|",
        r"loadBitmap|loadPicture|loadSystem|loadFace|loadCharacter|loadTitle1|loadTitle2|loadParallax|",
        r"loadAnimation|loadEnemy|loadSvEnemy|loadSvActor|loadTileset|playBgm|playBgs|playSe|playMe|",
        r#"parameters|registerCommand|pluginCommand|plugin)\s*\(\s*(?:[^()'"`]{0,30},\s*)?|"#,
        r"console\.\w+\(\s*(?:[^()]{0,40},\s*)?|new\s+Error\(\s*|throw\s+|PluginManager\.\w+\(\s*(?:[^()]{0,40},\s*)?|",
        r"\[\s*)\s*$"
    ))
});
static INTERNAL_AFTER: LazyLock<fancy_regex::Regex> =
    LazyLock::new(|| re(r#"^\s*(?:===|!==|==|!=|\]\s*=|:(?!\s*['"`]))"#));
static PARAM_ALIAS: LazyLock<Regex> =
    LazyLock::new(|| rx(r#"\bget\w*(?:Param|Meta|Arg|Tag)\w*\s*\([^()]*\[\s*(?:['"][^'"]*['"]\s*,\s*)+$"#));
static PARAM_DEFAULT: LazyLock<Regex> = LazyLock::new(|| {
    rx(concat!(
        r#"(?i)param\w*\s*(?:\[\s*['"]([^'"]+)['"]\s*\]|\.(\w+))\s*\)?\s*(?:\|\||\?\?)\s*"#,
        r#"(?:\[\s*(?:['"][^'"]*['"]\s*,\s*)*)?$"#
    ))
});
// the back-reference of Python's patterns written out, one alternative per quote
static LANG_TEXT: LazyLock<Regex> =
    LazyLock::new(|| rx(r#"\b\w*(?:Lang|Language|Text|Message)\w*\(\s*(?:'[ -~]*?'|"[ -~]*?")\s*,\s*$"#));
static TERNARY_THEN: LazyLock<Regex> = LazyLock::new(|| rx(r"\?\s*$"));
static TERNARY_ELSE: LazyLock<Regex> =
    LazyLock::new(|| rx(r#"\?\s*(?:'[^'"`\n]*'|"[^'"`\n]*"|`[^'"`\n]*`|[\w.$]+(?:\([^()]*\))?)\s*:\s*$"#));
static VISIBLE_SUFFIX: LazyLock<Regex> =
    LazyLock::new(|| rx(r"[a-z](?:Text|Label|Title|Message|Help|Hint|Caption)s?\s*[:=]\s*$"));
static CODE_TABLE: LazyLock<Regex> = LazyLock::new(|| rx(r"[{,]\s*\d+\s*:\s*$"));
pub static PROSE: LazyLock<Regex> = LazyLock::new(|| rx(r"[。！？、「」…]|[ぁ-ヿ一-鿿][!?]"));
static RETURNING_FN: LazyLock<Regex> =
    LazyLock::new(|| rx(r"(?:\.|\b)(\w+)\s*(?:=\s*function\s*\([^()]*\)|\([^()]*\))\s*\{\s*return\s*\(?\s*$"));
static DISPLAY_FN_NAME: LazyLock<Regex> =
    LazyLock::new(|| rx(r"(?i)(?:text|title|name|label|message|help|caption|description|desc|format)$"));
static DEBUG_BEFORE: LazyLock<Regex> =
    LazyLock::new(|| rx(r"(?:console\.\w+|new\s+Error|throw\s+new\s+\w+)\(\s*(?:[^()]{0,40},\s*)?$"));
static PATHLIKE: LazyLock<Regex> = LazyLock::new(|| {
    rx(r"(?i)(?:^|/)[^/\s]+\.(?:png|jpg|jpeg|webp|ogg|m4a|mp3|wav|json|js|css|woff2?|ttf|otf|txt)\n?\z|[/\\].+[/\\]")
});
static UNDERSCORED: LazyLock<Regex> = LazyLock::new(|| rx(r"^[\wぁ-ヿ一-鿿]+_[\wぁ-ヿ一-鿿_]+\n?\z"));
static AFTER_COLON: LazyLock<Regex> = LazyLock::new(|| rx(r"^\s*:"));
static OBJECT_KEY_BEFORE: LazyLock<Regex> = LazyLock::new(|| rx(r"[{,]\s*$"));
static LOOKUP_BEFORE: LazyLock<Regex> = LazyLock::new(|| rx(r"(?:===|!==|==|!=|\bcase\s+)\s*$"));
static LOOKUP_AFTER: LazyLock<Regex> = LazyLock::new(|| rx(r"^\s*(?::\s*\{|===|!==|==|!=)"));

fn before(src: &[char], lit: &Lit, n: usize) -> String {
    src[lit.start.saturating_sub(n)..lit.start].iter().collect()
}

fn after(src: &[char], lit: &Lit, n: usize) -> String {
    let a = lit.end.min(src.len());
    src[a..(a + n).min(src.len())].iter().collect()
}

/// (classification, reason) for a Japanese literal in executable code. `lookups` is lookup_names of the same source.
pub fn classify(src: &[char], lit: &Lit, value: &str, lookups: &dyn Fn() -> HashSet<String>) -> (&'static str, String) {
    const INTERNAL: &str = "internal";
    const VISIBLE: &str = "visible";
    let bf = before(src, lit, 300).replace('\n', " ");
    let af = after(src, lit, 60);
    if PATHLIKE.is_match(value) {
        return (INTERNAL, "file path".into());
    }
    if UNDERSCORED.is_match(value) {
        return (INTERNAL, "identifier-like value (underscore-joined)".into());
    }
    if PARAM_ALIAS.is_match(&bf) {
        return (INTERNAL, "alias of a parameter/meta-tag name (lookup key)".into());
    }
    if let Some(m) = PARAM_DEFAULT.captures(&bf) {
        let name = m.get(1).or(m.get(2)).map_or("", |x| x.as_str());
        let (cls, why) = super::rmgame::key_class(name);
        if cls != "uncertain" {
            return (cls, format!("default for parameter '{name}' ({why})"));
        }
    }
    if DEBUG_BEFORE.is_match(&bf) {
        return (INTERNAL, "debug/console message".into());
    }
    if (TERNARY_THEN.is_match(&bf) && AFTER_COLON.is_match(&af)) || TERNARY_ELSE.is_match(&bf) {
        if lookups().contains(value) {
            return (INTERNAL, "condition result the code looks things up by".into());
        }
        return (VISIBLE, "text picked by a condition (a ? 'text' : 'text')".into());
    }
    if LANG_TEXT.is_match(&bf) {
        return (VISIBLE, "Japanese text next to its English".into());
    }
    if INTERNAL_BEFORE.is_match(&bf) || INTERNAL_AFTER.is_match(&af).unwrap_or(false) {
        return (INTERNAL, "comparison, lookup key or API identifier".into());
    }
    if OBJECT_KEY_BEFORE.is_match(&bf) && AFTER_COLON.is_match(&af) {
        return (INTERNAL, "object key".into());
    }
    if VISIBLE_CALL.is_match(&bf) || VISIBLE_ATTR.is_match(&bf) {
        return (VISIBLE, "display call argument".into());
    }
    if VISIBLE_PROP.is_match(&bf) || VISIBLE_SUFFIX.is_match(&bf) {
        return (VISIBLE, "display property".into());
    }
    if CODE_TABLE.is_match(&bf) {
        return (VISIBLE, "label in a code → text table".into());
    }
    if let Some(m) = RETURNING_FN.captures(&bf)
        && DISPLAY_FN_NAME.is_match(&m[1])
    {
        return (VISIBLE, format!("returned by display function {}()", &m[1]));
    }
    let long = value.chars().filter(|c| matches!(c, 'ぁ'..='ヿ' | '一'..='鿿')).count() >= 12;
    if PROSE.is_match(value) || long {
        return (VISIBLE, "sentence-like text (punctuation/length) with no lookup or comparison use".into());
    }
    ("uncertain", "role not determined".into())
}

/// Japanese names the code looks things up by (picture tables keyed by a menu command's text, comparisons). The text
/// they are matched against must stay as it is, or the lookup finds nothing.
pub fn lookup_names(src: &[char]) -> HashSet<String> {
    let mut out = HashSet::new();
    for lit in japanese_literals(src) {
        if lit.quote == '`' {
            continue;
        }
        if (LOOKUP_BEFORE.is_match(&before(src, &lit, 20)) || LOOKUP_AFTER.is_match(&after(src, &lit, 60)))
            && let Some(v) = decode(&lit.raw_chars).filter(|v| !v.is_empty())
        {
            out.insert(v);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lits(s: &str) -> Vec<(usize, usize, char, usize, String)> {
        let c: Vec<char> = s.chars().collect();
        scan(&c).into_iter().map(|l| (l.start, l.end, l.quote, l.line, l.raw)).collect()
    }

    #[test]
    fn strings_comments_and_regexes() {
        assert_eq!(lits("a = 'x'; // 'no'\n/* 'no' */ b = \"y\";")[1], (32, 35, '"', 2, "y".into()));
        assert_eq!(lits("s.replace(/'/g, 'z')")[0].4, "z");
        assert_eq!(lits("x / 'a' / 2")[0].4, "a");
    }

    #[test]
    fn raw_bytes_round_trip() {
        let raw = b"a\xe3\x81\x82\x93\xfa\xe3\x81 z";
        let c = decode_source(raw).unwrap();
        assert_eq!(c.len(), 8);
        assert_eq!(encode_source(&c), raw);
    }

    #[test]
    fn escapes() {
        let d = |s: &str| decode(&s.chars().collect::<Vec<_>>());
        assert_eq!(d(r"a\n\x41\u0042\u{43}\C").unwrap(), "a\nABCC");
        assert_eq!(encode("a'b\nc\\", '\''), r"a\'b\nc\\");
        assert_eq!(encode("`x${y}\\", '`'), r"\`x${y}\\");
    }
}
