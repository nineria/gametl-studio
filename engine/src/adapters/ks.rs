//! TyranoScript / KAG scenario files (`*.ks`, gametl/adapters/tyrano/ks.py): where the text is, and writing it back
//! line by line. A line is a comment (`;`), a label (`*name|save title`), a speaker (`#name` or `#name:face`), a
//! command (`@tag` or only `[tags]`), or text with inline tags. `[iscript]…[endscript]` and `[html]…[endhtml]` blocks
//! and `/* … */` comments are skipped. Positions are in characters, as Python counts them.
use regex::Regex;
use std::collections::HashSet;
use std::sync::LazyLock;

/// A tag: quoted values may hold "]"; some games leave a quote unbalanced, so a tag also ends at the next "]".
const TAG_QUOTED: &str = r#"\[(?:[^\[\]"'\n]|"[^"\n]*"|'[^'\n]*')*\]"#;
const TAG_PLAIN: &str = r"\[[^\]\n]*\]";
pub static TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!("{TAG_QUOTED}|{TAG_PLAIN}")).unwrap());
static TAG_Q: LazyLock<Regex> = LazyLock::new(|| Regex::new(TAG_QUOTED).unwrap());
static TAG_P: LazyLock<Regex> = LazyLock::new(|| Regex::new(TAG_PLAIN).unwrap());
pub static ATTR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"([A-Za-z_][\w-]*)\s*=\s*("[^"\n]*"|'[^'\n]*'|[^\s\]]+)"#).unwrap());
static TAG_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[\[@]\s*([A-Za-z_][\w-]*)").unwrap());

/// tag → attributes that are shown to the player
const TEXT_ATTRS: &[(&str, &[&str])] = &[
    ("glink", &["text"]),
    ("ptext", &["text"]),
    ("mtext", &["text"]),
    ("dialog", &["text", "label_ok", "label_cancel"]),
    ("chara_new", &["jname"]),
    ("title", &["name"]),
    ("button", &["hint"]),
    ("clickable", &["hint"]),
    ("glink_config", &[]),
    ("tb_ptext_show", &["text"]),
];
const BLOCKS: &[(&str, &str)] = &[("iscript", "endscript"), ("html", "endhtml")];

/// A text in a file: the line, the replaced span inside it (characters), and what it is.
#[derive(Debug, Clone)]
pub struct Piece {
    pub line: usize,
    pub start: usize,
    pub end: usize,
    pub text: String,
    /// message, speaker, choice (glink), label, attr
    pub kind: &'static str,
    pub tag: String,
    pub attr: String,
    pub quoted: bool,
}

/// Python's `str.splitlines(keepends=True)`: lines with their endings (\n, \r\n, \r, \v, \f, \x1c-\x1e, \x85,
///  ,  ), so joining them gives the text back.
pub fn split_lines(src: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut it = src.chars().peekable();
    while let Some(c) = it.next() {
        cur.push(c);
        let end = match c {
            '\r' => {
                if it.peek() == Some(&'\n') {
                    cur.push(it.next().unwrap());
                }
                true
            }
            '\n' | '\u{b}' | '\u{c}' | '\u{1c}' | '\u{1d}' | '\u{1e}' | '\u{85}' | '\u{2028}' | '\u{2029}' => true,
            _ => false,
        };
        if end {
            out.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// (where the content starts, content without indentation and line ending), in characters.
pub fn body(line: &str) -> (usize, String) {
    let stripped = line.trim_end_matches(['\r', '\n']);
    let content = stripped.trim_start_matches([' ', '\t', '\u{3000}']);
    (stripped.chars().count() - content.chars().count(), content.to_string())
}

pub fn chars_before(s: &str, byte: usize) -> usize {
    s[..byte].chars().count()
}

/// Only commands on the line (by either way of reading quotes).
pub fn tags_only(content: &str) -> bool {
    [&*TAG_Q, &*TAG_P].iter().any(|r| crate::pystr::strip(&r.replace_all(content, "")).is_empty())
}

fn tag_name(s: &str) -> Option<String> {
    TAG_NAME.captures(s).map(|c| c[1].to_string())
}

/// Character ids from [chara_new name=…]: `#id` lines name them and must stay as they are.
pub fn chara_ids(src: &str) -> HashSet<String> {
    let mut ids = HashSet::new();
    for m in TAG.find_iter(src) {
        if tag_name(m.as_str()).as_deref() == Some("chara_new") {
            for c in ATTR.captures_iter(m.as_str()) {
                if &c[1] == "name" {
                    ids.insert(c[2].trim_matches(['"', '\'']).to_string());
                }
            }
        }
    }
    ids
}

pub fn pieces(src: &str, ids: &HashSet<String>) -> Vec<Piece> {
    pieces_with(src, ids, &attrs)
}

/// The text attributes of one tag (line, where the tag starts, the tag) → its pieces.
pub type Attrs = dyn Fn(usize, usize, &str) -> Vec<Piece>;

/// ks.pieces(src, ids, attrs=…): the same reading with another engine's idea of which tag values are text.
pub fn pieces_with(src: &str, ids: &HashSet<String>, attrs: &Attrs) -> Vec<Piece> {
    let mut out = Vec::new();
    let mut block: Option<&str> = None;
    let mut comment = false;
    for (n, line) in split_lines(src).iter().enumerate() {
        let (lead, c) = body(line);
        if c.is_empty() {
            continue;
        }
        if comment {
            if c.starts_with("*/") {
                comment = false;
            }
            continue;
        }
        if c.starts_with("/*") {
            comment = !c.trim_end().ends_with("*/") || crate::pystr::strip(&c) == "/*";
            continue;
        }
        let name = tag_name(&c);
        if let Some(end) = block {
            if name.as_deref() == Some(end) {
                block = None;
            }
            continue;
        }
        if let Some((_, end)) = name.as_deref().and_then(|nm| BLOCKS.iter().find(|(b, _)| *b == nm)) {
            block = Some(end);
            continue;
        }
        if c.starts_with(';') {
            continue;
        }
        let clen = c.chars().count();
        if c.starts_with('*') {
            if let Some(bar) = c.find('|') {
                let at = lead + chars_before(&c, bar) + 1;
                out.push(piece(n, at, lead + clen, &c[bar + 1..], "label"));
            }
            continue;
        }
        if let Some(who) = c.strip_prefix('#') {
            let base = who.split(':').next().unwrap_or("");
            if !who.is_empty() && !who.starts_with('&') && !ids.contains(base) {
                out.push(piece(n, lead + 1, lead + 1 + base.chars().count(), base, "speaker"));
            }
            continue;
        }
        if c.starts_with('@') {
            out.extend(attrs(n, lead, &c));
            continue;
        }
        if tags_only(&c) {
            for m in TAG.find_iter(&c) {
                out.extend(attrs(n, lead + chars_before(&c, m.start()), m.as_str()));
            }
            continue;
        }
        out.push(piece(n, lead, lead + clen, &c, "message"));
    }
    out
}

pub fn piece(line: usize, start: usize, end: usize, text: &str, kind: &'static str) -> Piece {
    Piece { line, start, end, text: text.into(), kind, tag: String::new(), attr: String::new(), quoted: false }
}

fn attrs(n: usize, at: usize, tag: &str) -> Vec<Piece> {
    let Some(name) = tag_name(tag) else { return Vec::new() };
    let Some((_, wanted)) = TEXT_ATTRS.iter().find(|(t, _)| *t == name) else { return Vec::new() };
    let mut found = Vec::new();
    for c in ATTR.captures_iter(tag) {
        if !wanted.contains(&&c[1]) {
            continue;
        }
        let raw = c.get(2).unwrap();
        let quoted = raw.as_str().starts_with(['"', '\'']);
        if raw.as_str().trim_matches(['"', '\'']).starts_with('&') {
            continue; // an expression (&f.name), not text
        }
        let (s, e) = if quoted { (raw.start() + 1, raw.end() - 1) } else { (raw.start(), raw.end()) };
        let (cs, ce) = (chars_before(tag, s), chars_before(tag, e));
        let mut p = piece(n, at + cs, at + ce, &tag[s..e], if name == "glink" { "choice" } else { "attr" });
        p.tag = name.clone();
        p.attr = c[1].to_string();
        p.quoted = quoted;
        found.push(p);
    }
    found
}

/// English as a text line: a line can't start with a character Tyrano reads as a command.
fn safe_line(text: &str) -> String {
    if text.starts_with([';', '*', '#', '@']) { format!("\u{200b}{text}") } else { text.to_string() }
}

fn safe_attr(text: &str, quoted: bool) -> String {
    let t = text.replace('"', "”").replace('\n', " ");
    if quoted { t } else { format!("\"{t}\"") }
}

/// `src` with the pieces whose (line, start) is in `new` replaced; same number of lines.
pub fn rewrite(src: &str, ps: &[Piece], new: &std::collections::HashMap<(usize, usize), String>) -> String {
    let mut lines = split_lines(src);
    let mut by_line: std::collections::BTreeMap<usize, Vec<&Piece>> = Default::default();
    for p in ps {
        if new.contains_key(&(p.line, p.start)) {
            by_line.entry(p.line).or_default().push(p);
        }
    }
    for (n, mut items) in by_line {
        let mut line: Vec<char> = lines[n].chars().collect();
        items.sort_by_key(|p| std::cmp::Reverse(p.start));
        for p in items {
            let t = &new[&(p.line, p.start)];
            let text = match p.kind {
                "message" => safe_line(&t.replace('\n', "")),
                "attr" | "choice" => safe_attr(t, p.quoted),
                _ => t.replace('\n', " ").replace(']', "）").replace('[', "（"),
            };
            line.splice(p.start..p.end.min(line.len()), text.chars());
        }
        lines[n] = line.into_iter().collect();
    }
    lines.concat()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_and_pieces() {
        assert_eq!(split_lines("a\r\nb\rc\nd"), ["a\r\n", "b\r", "c\n", "d"]);
        let src = "*start|はじまり\n#とおりすがり\n　おはよう[l][r]\n[glink text=\"行く\" target=\"*a\"]\n;コメント\n";
        let ps = pieces(src, &HashSet::new());
        let got: Vec<(&str, &str, usize)> = ps.iter().map(|p| (p.kind, p.text.as_str(), p.start)).collect();
        assert_eq!(
            got,
            [
                ("label", "はじまり", 7),
                ("speaker", "とおりすがり", 1),
                ("message", "おはよう[l][r]", 1),
                ("choice", "行く", 13)
            ]
        );
        let new = ps.iter().map(|p| ((p.line, p.start), "Go".to_string())).collect();
        let out = rewrite(src, &ps, &new);
        assert_eq!(out, "*start|Go\n#Go\n　Go\n[glink text=\"Go\" target=\"*a\"]\n;コメント\n");
    }
}
