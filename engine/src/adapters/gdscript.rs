//! GDScript text: string literals in a game's scripts, either compiled (`.gdc`, Godot 3 and Godot 4.3+: a table of
//! names, a table of constant values and a token stream, Godot 4 packs it with Zstandard) or plain source (`.gd`).
//! A compiled script stores each distinct literal once, so a translation replaces one entry of its constant table and
//! everything else stays byte for byte. In source, the literal is replaced where it stands.
//!
//! Which strings are shown text: the tokens around each use decide. A string that is a dictionary key, a `match`
//! pattern, compared with `==`/`!=`/`in`, used as an index, a node path, a file path, or handed to a function that
//! looks something up by name (`get`, `has`, `get_node`, `load`…) is a name the game looks things up by; changing it
//! breaks the game, so such strings are kept apart.
use std::collections::HashMap;

pub const GRAMMAR: &str = "godot";

/// A token, the same for compiled and source scripts.
#[derive(Clone, Debug, PartialEq)]
pub enum Tok {
    Ident(String),
    /// a string literal: its index in the script's string list
    Str(usize),
    /// a StringName (&"…") or NodePath (^"…") literal, or any other constant
    Other,
    Sym(&'static str),
}

/// One string literal of a script.
#[derive(Clone, Debug)]
pub struct Literal {
    pub text: String,
    /// compiled: the index in the constant table; source: the byte range of the literal (quotes included)
    pub at: (usize, usize),
}

pub struct Script {
    pub literals: Vec<Literal>,
    /// None when the tokens couldn't be read (every string is then treated as possibly a name)
    pub tokens: Option<Vec<Tok>>,
    kind: Kind,
}

enum Kind {
    Compiled(Compiled),
    Source(String),
}

struct Compiled {
    version: u32,
    compressed: bool,
    /// everything before the constant table, the constants' raw bytes, everything after
    head: Vec<u8>,
    consts: Vec<Vec<u8>>,
    tail: Vec<u8>,
    godot3: bool,
}

/// Functions whose string arguments are names, not shown text.
const NAME_FUNCS: &[&str] = &[
    "get",
    "has",
    "has_key",
    "erase",
    "find",
    "rfind",
    "findn",
    "begins_with",
    "ends_with",
    "contains",
    "count",
    "get_node",
    "get_node_or_null",
    "has_node",
    "find_child",
    "find_children",
    "load",
    "preload",
    "exists",
    "open",
    "path_join",
    "emit_signal",
    "connect",
    "disconnect",
    "has_signal",
    "has_method",
    "call",
    "call_deferred",
    "callv",
    "set",
    "set_deferred",
    "get_meta",
    "set_meta",
    "has_meta",
    "remove_meta",
    "is_in_group",
    "add_to_group",
    "remove_from_group",
    "get_nodes_in_group",
    "play",
    "has_animation",
    "get_animation",
    "travel",
    "get_setting",
    "set_setting",
    "has_setting",
    "get_value",
    "set_value",
    "has_section_key",
    "get_section_keys",
    "is_action_pressed",
    "is_action_just_pressed",
    "is_action_just_released",
    "is_action",
    "get_singleton",
    "get_theme_color",
    "get_theme_font",
    "get_theme_constant",
    "add_theme_color_override",
    "add_theme_font_override",
    "add_theme_font_size_override",
    "add_theme_constant_override",
    "add_theme_stylebox_override",
    "set_shader_parameter",
    "get_shader_parameter",
    "index_of",
    "replace",
    "split",
    "trim_prefix",
    "trim_suffix",
];

/// Functions whose arguments the player never sees.
const DEBUG_FUNCS: &[&str] = &[
    "print",
    "prints",
    "printt",
    "printerr",
    "print_debug",
    "print_rich",
    "push_error",
    "push_warning",
    "assert",
    "printraw",
];

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// Godot 4's compiled token numbers (GDScriptTokenizer::Token::Type) that matter here.
fn sym4(t: u32) -> Option<&'static str> {
    Some(match t {
        8 => "==",
        9 => "!=",
        28 => "=",
        48 => "return",
        49 => "match",
        61 => "in",
        64 => "preload",
        73 => "[",
        74 => "]",
        75 => "{",
        76 => "}",
        77 => "(",
        78 => ")",
        79 => ",",
        81 => ".",
        84 => ":",
        85 => "$",
        88 => "\n",
        _ => return None,
    })
}

/// The byte length of one encoded constant (Godot's `encode_variant`), None for a kind a script never holds.
fn variant_len(b: &[u8], at: usize, godot3: bool) -> Option<usize> {
    let head = u32_at(b, at)?;
    let (kind, wide) = (head & 0xffff, head & (1 << 16) != 0);
    let string = |at: usize| -> Option<usize> { Some(4 + (u32_at(b, at)? as usize).div_ceil(4) * 4) };
    let real = if wide { 8 } else { 4 };
    let body = if godot3 {
        match kind {
            0 => 0,
            1 => 4,
            2 | 3 => real,
            4 => string(at + 4)?,
            5 => 2 * real,
            6 | 9 | 10 => 4 * real,
            7 => 3 * real,
            8 | 11 => 6 * real,
            12 => 9 * real,
            13 => 12 * real,
            14 => 16,
            15 => node_path(b, at + 4)?,
            _ => return None,
        }
    } else {
        match kind {
            0 => 0,
            1 => 4,
            2 | 3 => real,
            4 | 21 => string(at + 4)?,
            5 => 2 * real,
            6 => 8,
            7 | 12 | 14 | 15 => 4 * real,
            8 | 13 => 16,
            9 => 3 * real,
            10 => 12,
            11 | 16 => 6 * real,
            17 => 9 * real,
            18 => 12 * real,
            19 => 16 * real,
            20 => 16,
            22 => node_path(b, at + 4)?,
            _ => return None,
        }
    };
    let end = at.checked_add(4 + body)?;
    (end <= b.len()).then_some(4 + body)
}

fn node_path(b: &[u8], at: usize) -> Option<usize> {
    let first = u32_at(b, at)?;
    let string = |at: usize| -> Option<usize> { Some(4 + (u32_at(b, at)? as usize).div_ceil(4) * 4) };
    if first & 0x8000_0000 == 0 {
        return string(at); // the old form: one string
    }
    let names = (first & 0x7fff_ffff) as usize + u32_at(b, at + 4)? as usize;
    let mut n = 12;
    for _ in 0..names {
        n += string(at + n)?;
    }
    Some(n)
}

/// A string constant as Godot encodes it.
fn encode_string(s: &str) -> Vec<u8> {
    let mut out = 4u32.to_le_bytes().to_vec();
    out.extend_from_slice(&(s.len() as u32).to_le_bytes());
    out.extend_from_slice(s.as_bytes());
    out.resize(8 + s.len().div_ceil(4) * 4, 0);
    out
}

fn zstd_decode(b: &[u8], size: usize) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let mut d = ruzstd::decoding::StreamingDecoder::new(b).map_err(|e| e.to_string())?;
    let mut out = Vec::with_capacity(size);
    d.read_to_end(&mut out).map_err(|e| e.to_string())?;
    if out.len() != size { Err("the compiled script is damaged".into()) } else { Ok(out) }
}

impl Script {
    pub fn is_compiled(b: &[u8]) -> bool {
        b.starts_with(b"GDSC")
    }

    /// A compiled script (`.gdc`).
    pub fn compiled(b: &[u8]) -> Result<Script, String> {
        let bad = || "the compiled script is damaged".to_string();
        if !Self::is_compiled(b) {
            return Err("not a compiled GDScript".into());
        }
        let version = u32_at(b, 4).ok_or_else(bad)?;
        let godot3 = version < 100;
        let (body, compressed, start) = if godot3 {
            (b.to_vec(), false, 24)
        } else {
            let size = u32_at(b, 8).ok_or_else(bad)? as usize;
            if size == 0 { (b[12..].to_vec(), false, 16) } else { (zstd_decode(&b[12..], size)?, true, 16) }
        };
        let base = if godot3 { 8 } else { 0 };
        let ids = u32_at(&body, base).ok_or_else(bad)? as usize;
        let consts = u32_at(&body, base + 4).ok_or_else(bad)? as usize;
        let lines = u32_at(&body, base + 8).ok_or_else(bad)? as usize;
        let tokens = u32_at(&body, base + 12).ok_or_else(bad)? as usize;
        let mut at = start;
        let mut names = Vec::with_capacity(ids.min(1 << 16));
        for _ in 0..ids {
            let n = u32_at(&body, at).ok_or_else(bad)? as usize;
            at += 4;
            if godot3 {
                let raw: Vec<u8> = body.get(at..at + n).ok_or_else(bad)?.iter().map(|c| c ^ 0xb6).collect();
                names.push(String::from_utf8_lossy(&raw).trim_end_matches('\0').to_string());
                at += n;
            } else {
                let raw = body.get(at..at + 4 * n).ok_or_else(bad)?;
                let s: String = raw
                    .chunks(4)
                    .map(|c| {
                        let v = u32::from_le_bytes([c[0] ^ 0xb6, c[1] ^ 0xb6, c[2] ^ 0xb6, c[3] ^ 0xb6]);
                        char::from_u32(v).unwrap_or('\u{fffd}')
                    })
                    .collect();
                names.push(s);
                at += 4 * n;
            }
        }
        let head = body[..at].to_vec();
        let mut raw_consts = Vec::with_capacity(consts.min(1 << 16));
        let mut literals = Vec::new();
        let mut str_of_const = HashMap::new();
        for i in 0..consts {
            let n = variant_len(&body, at, godot3).ok_or("the compiled script holds a value GameTL can't read")?;
            let raw = body[at..at + n].to_vec();
            if u32_at(&raw, 0) == Some(4) {
                let len = u32_at(&raw, 4).unwrap_or(0) as usize;
                if let Ok(s) = std::str::from_utf8(&raw[8..8 + len]) {
                    str_of_const.insert(i, literals.len());
                    literals.push(Literal { text: s.to_string(), at: (i, i) });
                }
            }
            raw_consts.push(raw);
            at += n;
        }
        let tail = body[at..].to_vec();
        let toks = if godot3 { None } else { tokens4(&tail, lines, tokens, &names, &str_of_const) };
        Ok(Script {
            literals,
            tokens: toks,
            kind: Kind::Compiled(Compiled { version, compressed, head, consts: raw_consts, tail, godot3 }),
        })
    }

    /// A source script (`.gd`).
    pub fn source(text: &str) -> Script {
        let (literals, tokens) = lex(text);
        Script { literals, tokens: Some(tokens), kind: Kind::Source(text.to_string()) }
    }

    pub fn godot3(&self) -> bool {
        matches!(&self.kind, Kind::Compiled(c) if c.godot3)
    }

    /// The script with these literals (by index in `literals`) replaced.
    pub fn rewrite(&self, new: &HashMap<usize, String>) -> Result<Vec<u8>, String> {
        match &self.kind {
            Kind::Source(src) => {
                let mut out = String::with_capacity(src.len());
                let mut last = 0;
                let mut order: Vec<(&usize, &String)> = new.iter().collect();
                order.sort_by_key(|(i, _)| self.literals[**i].at.0);
                for (i, t) in order {
                    let (s, e) = self.literals[*i].at;
                    out.push_str(&src[last..s]);
                    out.push_str(&quote(t));
                    last = e;
                }
                out.push_str(&src[last..]);
                Ok(out.into_bytes())
            }
            Kind::Compiled(c) => {
                let mut consts = c.consts.clone();
                for (i, t) in new {
                    consts[self.literals[*i].at.0] = encode_string(t);
                }
                let mut body = c.head.clone();
                for k in &consts {
                    body.extend_from_slice(k);
                }
                body.extend_from_slice(&c.tail);
                if c.godot3 {
                    return Ok(body);
                }
                let mut out = b"GDSC".to_vec();
                out.extend_from_slice(&c.version.to_le_bytes());
                if c.compressed {
                    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
                    out.extend_from_slice(&ruzstd::encoding::compress_to_vec(
                        &body[..],
                        ruzstd::encoding::CompressionLevel::Fastest,
                    ));
                } else {
                    out.extend_from_slice(&0u32.to_le_bytes());
                    out.extend_from_slice(&body);
                }
                Ok(out)
            }
        }
    }
}

/// Godot 4's token stream: after the line and column tables, each token is one byte (+ a 4-byte line) or, with the
/// high bit set, 4 bytes (+ 4); the token's kind is its low 7 bits and the name/constant index the bits above 8.
fn tokens4(
    tail: &[u8],
    lines: usize,
    count: usize,
    names: &[String],
    str_of_const: &HashMap<usize, usize>,
) -> Option<Vec<Tok>> {
    let mut at = lines.checked_mul(16)?;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let first = *tail.get(at)?;
        let t = if first & 0x80 != 0 {
            let v = u32_at(tail, at)?;
            at += 8;
            v
        } else {
            at += 5;
            first as u32
        };
        let (kind, index) = (t & 0x7f, (t >> 8) as usize);
        out.push(match kind {
            1 | 2 => Tok::Ident(names.get(index)?.clone()),
            3 => str_of_const.get(&index).map_or(Tok::Other, |&s| Tok::Str(s)),
            k => sym4(k).map_or(Tok::Other, Tok::Sym),
        });
    }
    (at == tail.len()).then_some(out)
}

/// A string as a GDScript literal in double quotes.
pub fn quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}

const SYMS: &[&str] = &["==", "!=", "=", "[", "]", "{", "}", "(", ")", ",", ".", ":", "$"];

/// Source tokens and string literals (escapes resolved). Comments are skipped; `&"…"`/`^"…"` and raw strings with a
/// prefix count as names.
fn lex(src: &str) -> (Vec<Literal>, Vec<Tok>) {
    let b = src.as_bytes();
    let (mut lits, mut toks) = (Vec::new(), Vec::new());
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c == b'#' {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if c == b'\n' {
            toks.push(Tok::Sym("\n"));
            i += 1;
            continue;
        }
        if c.is_ascii_whitespace() || c == b'\\' {
            i += 1;
            continue;
        }
        let prefix = matches!(c, b'&' | b'^' | b'r') && matches!(b.get(i + 1), Some(b'"' | b'\''));
        if c == b'"' || c == b'\'' || prefix {
            let start = i;
            let (name, raw) = (prefix && c != b'r', prefix && c == b'r');
            if prefix {
                i += 1;
            }
            let q = b[i];
            let triple = b.get(i..i + 3) == Some(&[q, q, q][..]);
            i += if triple { 3 } else { 1 };
            let mut text = String::new();
            loop {
                if i >= b.len() {
                    break;
                }
                if triple && b.get(i..i + 3) == Some(&[q, q, q][..]) {
                    i += 3;
                    break;
                }
                if !triple && b[i] == q {
                    i += 1;
                    break;
                }
                if b[i] == b'\\' && !raw && i + 1 < b.len() {
                    let e = b[i + 1];
                    i += 2;
                    match e {
                        b'n' => text.push('\n'),
                        b't' => text.push('\t'),
                        b'r' => text.push('\r'),
                        b'a' => text.push('\u{7}'),
                        b'b' => text.push('\u{8}'),
                        b'f' => text.push('\u{c}'),
                        b'v' => text.push('\u{b}'),
                        b'\n' => {}
                        b'u' | b'U' => {
                            let n = if e == b'u' { 4 } else { 6 };
                            let hex = src.get(i..i + n).unwrap_or("");
                            if let Some(ch) = u32::from_str_radix(hex, 16).ok().and_then(char::from_u32) {
                                text.push(ch);
                                i += n;
                            }
                        }
                        _ => {
                            let ch = src[i - 1..].chars().next().unwrap_or('\\');
                            text.push(ch);
                            i += ch.len_utf8() - 1;
                        }
                    }
                    continue;
                }
                let ch = src[i..].chars().next().unwrap_or(' ');
                text.push(ch);
                i += ch.len_utf8();
            }
            if name || raw {
                toks.push(Tok::Other);
            } else {
                toks.push(Tok::Str(lits.len()));
                lits.push(Literal { text, at: (start, i) });
            }
            continue;
        }
        if c.is_ascii_alphabetic() || c == b'_' || c >= 0x80 {
            let s = i;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_' || b[i] >= 0x80) {
                i += 1;
            }
            let w = &src[s..i];
            toks.push(match w {
                "in" => Tok::Sym("in"),
                "match" => Tok::Sym("match"),
                "return" => Tok::Sym("return"),
                "preload" => Tok::Ident("preload".into()),
                _ => Tok::Ident(w.to_string()),
            });
            continue;
        }
        if let Some(s) = SYMS.iter().find(|s| b[i..].starts_with(s.as_bytes())) {
            toks.push(Tok::Sym(s));
            i += s.len();
            continue;
        }
        toks.push(Tok::Other);
        i += src[i..].chars().next().map_or(1, char::len_utf8);
    }
    (lits, toks)
}

/// How one literal is used.
#[derive(Clone, Debug, Default)]
pub struct Use {
    /// a name the game looks things up by (why)
    pub name: Option<String>,
    /// only a debug message
    pub debug: bool,
    /// what the code says about it: the dictionary key, function or variable it goes to
    pub hint: String,
}

/// The open bracket around token `i` (its index), skipping closed pairs.
fn opener(toks: &[Tok], i: usize) -> Option<usize> {
    let mut depth = 0;
    for j in (0..i).rev() {
        match &toks[j] {
            Tok::Sym(")" | "]" | "}") => depth += 1,
            Tok::Sym("(" | "[" | "{") => {
                if depth == 0 {
                    return Some(j);
                }
                depth -= 1;
            }
            _ => {}
        }
    }
    None
}

/// A function that only writes to the developer's console or log: print(), push_error(), the game's own _log_info()…
fn is_debug(f: &str) -> bool {
    static LOG: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?i)^_*(log|debug|trace|warn|info|dprint)(_\w*)?$|_(log|debug)$").unwrap()
    });
    DEBUG_FUNCS.contains(&f) || LOG.is_match(f)
}

/// Is token `i` (directly) the first argument of the call opened at `open`?
fn first_argument(toks: &[Tok], open: usize, i: usize) -> bool {
    let mut depth = 0;
    for t in &toks[open + 1..i] {
        match t {
            Tok::Sym("(" | "[" | "{") => depth += 1,
            Tok::Sym(")" | "]" | "}") => depth -= 1,
            Tok::Sym(",") if depth == 0 => return false,
            _ => {}
        }
    }
    true
}

fn ident(t: Option<&Tok>) -> Option<&str> {
    match t {
        Some(Tok::Ident(s)) => Some(s),
        _ => None,
    }
}

/// How each use of each literal reads; literals never used in the tokens get none.
pub fn uses(script: &Script) -> Vec<Vec<Use>> {
    let mut out = vec![Vec::new(); script.literals.len()];
    let Some(toks) = &script.tokens else { return out };
    for (i, t) in toks.iter().enumerate() {
        let Tok::Str(k) = t else { continue };
        let (prev, next) = (i.checked_sub(1).map(|p| &toks[p]), toks.get(i + 1));
        let mut u = Use::default();
        let is = |t: Option<&Tok>, s: &'static str| t == Some(&Tok::Sym(s));
        if is(prev, "==") || is(prev, "!=") || is(next, "==") || is(next, "!=") {
            u.name = Some("compared with another value".into());
        } else if is(next, ":") {
            u.name = Some("a dictionary key or match pattern".into());
        } else if is(next, "in") {
            u.name = Some("looked up with `in`".into());
        } else if is(prev, "$") {
            u.name = Some("a node path".into());
        } else if is(prev, "[") && i >= 2 && matches!(toks[i - 2], Tok::Ident(_) | Tok::Sym(")" | "]") | Tok::Str(_)) {
            u.name = Some("an index into a dictionary".into());
        }
        if let Some(o) = opener(toks, i) {
            match &toks[o] {
                Tok::Sym("(") => {
                    if let Some(f) = ident(o.checked_sub(1).map(|p| &toks[p])) {
                        if is_debug(f) {
                            u.debug = true;
                        } else if NAME_FUNCS.contains(&f) && u.name.is_none() && first_argument(toks, o, i) {
                            // the name is the first argument; get(key, "default") shows the second
                            u.name = Some(format!("a name handed to {f}()"));
                        }
                        if u.hint.is_empty() {
                            u.hint = format!("{f}()");
                        }
                    }
                }
                Tok::Sym("[") if o >= 1 && toks[o - 1] == Tok::Sym("in") && u.name.is_none() => {
                    u.name = Some("one of a list it is compared with".into());
                }
                _ => {}
            }
        }
        if is(prev, ":") && i >= 2 {
            match &toks[i - 2] {
                Tok::Str(key) => u.hint = format!("\"{}\"", script.literals[*key].text),
                Tok::Ident(key) => u.hint = key.clone(),
                _ => {}
            }
        } else if is(prev, "=")
            && i >= 2
            && let Tok::Ident(v) = &toks[i - 2]
        {
            u.hint = format!("{v} =");
        }
        out[*k].push(u);
    }
    out
}

/// A string that names a file, never shown.
pub fn is_path(s: &str) -> bool {
    static FILE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?i)\.(png|jpe?g|webp|svg|ogg|mp3|wav|tscn|scn|tres|res|gd|gdc|json|tsv|csv|txt|ttf|otf|dtl|dch|ogv|webm|shader|gdshader)$")
            .unwrap()
    });
    s.starts_with("res://") || s.starts_with("user://") || (!s.contains(char::is_whitespace) && FILE.is_match(s))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A Godot 4 compiled script: identifiers, string constants and tokens (kind, index) as Godot writes them.
    pub fn make4(ids: &[&str], strings: &[&str], tokens: &[(u32, u32)], compress: bool) -> Vec<u8> {
        let mut body = Vec::new();
        for v in [ids.len(), strings.len(), 0, tokens.len()] {
            body.extend_from_slice(&(v as u32).to_le_bytes());
        }
        for id in ids {
            body.extend_from_slice(&(id.chars().count() as u32).to_le_bytes());
            for c in id.chars() {
                body.extend((c as u32).to_le_bytes().iter().map(|b| b ^ 0xb6));
            }
        }
        for s in strings {
            body.extend_from_slice(&encode_string(s));
        }
        for (k, i) in tokens {
            let t = k | (i << 8) | 0x80;
            body.extend_from_slice(&t.to_le_bytes());
            body.extend_from_slice(&1u32.to_le_bytes());
        }
        let mut out = b"GDSC".to_vec();
        out.extend_from_slice(&101u32.to_le_bytes());
        if compress {
            out.extend_from_slice(&(body.len() as u32).to_le_bytes());
            out.extend_from_slice(&ruzstd::encoding::compress_to_vec(
                &body[..],
                ruzstd::encoding::CompressionLevel::Fastest,
            ));
        } else {
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&body);
        }
        out
    }

    #[test]
    fn compiled_strings_are_read_rewritten_and_judged() {
        // var D = {"title": "冒険へ"}  /  if x == "ヴェナ": label("こんにちは")
        let toks = [
            (2, 0),
            (28, 0),
            (75, 0),
            (3, 0),
            (84, 0),
            (3, 1),
            (76, 0),
            (2, 1),
            (8, 0),
            (3, 2),
            (84, 0),
            (2, 2),
            (77, 0),
            (3, 3),
            (78, 0),
        ];
        for compress in [false, true] {
            let b = make4(&["D", "x", "label"], &["title", "冒険へ", "ヴェナ", "こんにちは"], &toks, compress);
            let s = Script::compiled(&b).unwrap();
            let texts: Vec<&str> = s.literals.iter().map(|l| l.text.as_str()).collect();
            assert_eq!(texts, ["title", "冒険へ", "ヴェナ", "こんにちは"]);
            let u = uses(&s);
            assert!(u[0][0].name.is_some()); // a key
            assert!(u[1][0].name.is_none());
            assert_eq!(u[1][0].hint, "\"title\"");
            assert!(u[2][0].name.as_deref().unwrap().contains("compared"));
            assert_eq!(u[3][0].hint, "label()");
            let mut new = HashMap::new();
            new.insert(1, "To adventure, longer".to_string());
            let out = s.rewrite(&new).unwrap();
            let again = Script::compiled(&out).unwrap();
            assert_eq!(again.literals[1].text, "To adventure, longer");
            assert_eq!(again.literals[3].text, "こんにちは");
            assert_eq!(again.tokens, s.tokens);
        }
    }

    #[test]
    fn source_literals_are_read_and_replaced_in_place() {
        let src = "# 日本語のコメント\nvar a = {\"名前\": \"ミナ\"}\nfunc f():\n\tif x == '終了':\n\t\tlabel(\"一行目\\n二行目\")\n\tvar n = &\"ノード\"\n\tvar g = d.get(\"鍵\", \"既定の文\")\n\tprint(\"デバッグ\")\n\t_log_info(\"ログ\")\n";
        let s = Script::source(src);
        let texts: Vec<&str> = s.literals.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(texts, ["名前", "ミナ", "終了", "一行目\n二行目", "鍵", "既定の文", "デバッグ", "ログ"]);
        let u = uses(&s);
        assert!(u[0][0].name.is_some() && u[1][0].name.is_none() && u[2][0].name.is_some());
        assert!(u[4][0].name.is_some() && u[5][0].name.is_none());
        assert!(u[6][0].debug && u[7][0].debug);
        let mut new = HashMap::new();
        new.insert(1, "Mina".to_string());
        new.insert(3, "Line \"one\"\nLine two".to_string());
        let out = String::from_utf8(s.rewrite(&new).unwrap()).unwrap();
        assert!(out.contains("{\"名前\": \"Mina\"}"));
        assert!(out.contains("label(\"Line \\\"one\\\"\\nLine two\")"));
        assert_eq!(Script::source(&out).literals[3].text, "Line \"one\"\nLine two");
    }
}
