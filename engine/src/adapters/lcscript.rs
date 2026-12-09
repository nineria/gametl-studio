//! Plain-text story scripts (gametl/adapters/unity/lcscript.py): the story of some older Unity games as plain-text
//! TextAssets. English message lines get spaces padded at line ends so the game's count-based line breaks fall between
//! words; spaces inside command arguments are written as `\r`, which the game's font draws as a space.
use crate::project::model::scope;
use crate::pystr::strip;
use crate::text::has_japanese;
use indexmap::IndexMap;
use regex::Regex;
use std::collections::HashMap;
use std::sync::LazyLock;

pub const GRAMMAR: &str = "lcscript";
const SPACE: &str = "\r";
const KINSOKU: &str = "。、？」】』";
const DEFAULT_WIDTH: i64 = 38;
static COMMENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\s\x1c-\x1f]*#.*$").unwrap());
static CODE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"%\w+%|\$\d+|\^\d").unwrap());
static FRAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^@frame[\s\x1c-\x1f]+message[\s\x1c-\x1f]+([^\s\x1c-\x1f]+)").unwrap());
static PARTS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([ 　]*)(.*?)(~*[ 　]*)$").unwrap());
static LABEL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\*+(\w+)").unwrap());
static TOKEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^ ]+").unwrap());
static VAR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"%(\w+)%").unwrap());
static SPACES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r" {2,}").unwrap());

pub fn looks_like_script(text: &str) -> bool {
    let is_space = crate::pystr::is_space;
    text.split('\n').any(|x| x.starts_with('*'))
        && text.split('\n').any(|x| x.trim_start_matches(is_space).starts_with('@'))
        && has_japanese(text)
}

fn char_size(c: char) -> i64 {
    if (c as u32) < 255 { 1 } else { 2 }
}

fn size(s: &[char]) -> i64 {
    let (mut n, mut i) = (0, 0);
    while i < s.len() {
        if s[i] == '^' {
            i += 2;
            continue;
        }
        if s[i] != '~' {
            n += char_size(s[i]);
        }
        i += 1;
    }
    n
}

fn indent_of(s: &[char]) -> i64 {
    // Python: s[:1] in "「（", which an empty string also is
    if s.first().is_none_or(|c| *c == '「' || *c == '（') { 2 } else { 0 }
}

/// Indexes before which the game starts a new line (TextUtil.ParseMessage).
fn breaks(s: &[char], width: i64, start: i64) -> Vec<usize> {
    let indent = indent_of(s);
    let (mut out, mut count, mut i) = (Vec::new(), start, 0);
    while i < s.len() {
        let c = s[i];
        if c == '^' {
            i += 2;
            continue;
        }
        if c == '~' {
            i += 1;
            continue;
        }
        if count >= width && !KINSOKU.contains(c) {
            out.push(i);
            count = indent;
        }
        count += char_size(c);
        i += 1;
    }
    out
}

/// `s` with spaces added at line ends so that the game breaks it between words; unchanged if it fits or can't be padded.
fn pad(s: &str, width: i64, start: i64) -> String {
    let chars: Vec<char> = s.chars().collect();
    if width <= 2 || start + size(&chars) <= width {
        return s.to_string();
    }
    let indent = indent_of(&chars);
    let mut words = s.split(' ').map(|w| w.chars().collect::<Vec<char>>());
    let first = words.next().unwrap_or_default();
    let mut count = start + size(&first);
    let mut out = first;
    let mut want = Vec::new();
    for w in words {
        let cw = size(&w);
        if count + 1 + cw < width {
            out.push(' ');
            out.extend(&w);
            count += 1 + cw;
        } else {
            out.extend(std::iter::repeat_n(' ', (width - count).max(1) as usize));
            want.push(out.len());
            out.extend(&w);
            count = indent + cw;
        }
    }
    if breaks(&out, width, start) == want { out.into_iter().collect() } else { s.to_string() }
}

fn swap(s: &str, keep_bar: bool) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\u{201c}' | '\u{201d}' | '\u{201e}' => out.push('"'),
            '\u{2018}' | '\u{201a}' => out.push('\''),
            '\u{2014}' => out.push('\u{2015}'),
            '\u{2013}' | '\u{2212}' => out.push('-'),
            '\u{a0}' | '\u{2009}' | '\t' | '\n' | '\r' => out.push(' '),
            '\u{3030}' | '\u{301c}' => out.push('\u{ff5e}'),
            '\u{200b}' => {}
            '#' => out.push('\u{ff03}'),
            '%' => out.push('\u{ff05}'),
            '|' if !keep_bar => out.push('\u{ff5c}'),
            _ => out.push(c),
        }
    }
    out
}

/// A translation as the game can show it: one line, only characters its font has, nothing it would read as a comment,
/// a label, a command or a variable.
pub fn game_text(text: &str, source: &str) -> String {
    let keep = source.contains('|');
    let mut text = text.to_string();
    let chars: Vec<char> = text.chars().collect();
    let opens = ["「", "『", "“", "\"", "（"];
    if chars.len() > 1
        && chars[0] == '"'
        && chars[chars.len() - 1] == '"'
        && !chars[1..chars.len() - 1].contains(&'"')
        && !opens.iter().any(|o| source.trim_start_matches(['　', ' ']).starts_with(o))
    {
        text = strip(&chars[1..chars.len() - 1].iter().collect::<String>()).to_string();
    }
    let text = text.replace('⟦', "【").replace('⟧', "】");
    let mut parts = String::new();
    let mut last = 0;
    for m in CODE.find_iter(&text) {
        parts.push_str(&swap(&text[last..m.start()], keep));
        parts.push_str(m.as_str());
        last = m.end();
    }
    parts.push_str(&swap(&text[last..], keep));
    let out = strip(&SPACES.replace_all(&parts, " ")).to_string();
    if let Some(rest) = out.strip_prefix('*') {
        return format!("＊{rest}");
    }
    if let Some(rest) = out.strip_prefix('@') {
        return format!("＠{rest}");
    }
    out
}

fn arg_text(text: &str, sep: &str) -> String {
    let mut t = text.to_string();
    for ch in sep.chars() {
        t = t.replace(ch, if ch == ',' { ";" } else { "：" });
    }
    t.replace(' ', SPACE)
}

fn split(line: &str) -> (&str, &str) {
    match COMMENT.find(line) {
        Some(m) => (&line[..m.start()], &line[m.start()..]),
        None => (line, ""),
    }
}

fn tokens(code: &str) -> Vec<(usize, usize)> {
    TOKEN.find_iter(code).map(|m| (m.start(), m.end())).collect()
}

fn message_parts(code: &str) -> (String, String, String) {
    let c = PARTS.captures(code).expect("the pattern matches every line");
    (c[1].to_string(), c[2].to_string(), c[3].to_string())
}

/// unpad: padding spaces, and spaces inside command arguments, back to plain single spaces.
fn unpad(s: &str) -> String {
    static RUNS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r" {2,}").unwrap());
    RUNS.replace_all(&s.replace(SPACE, " "), " ").into_owned()
}

/// read_piece: the text of one piece in a written line, as a plain translation.
pub fn read_piece(line: &str, slot: &str, part: Option<i64>) -> Option<String> {
    let (code, _) = split(line);
    let toks = tokens(code);
    let token = |i: usize| toks.get(i).map(|t| &code[t.0..t.1]);
    match slot {
        "message" => (!strip(code).is_empty()).then(|| unpad(&message_parts(code).1)),
        "seln" | "sel" => {
            let items: Vec<&str> = token(1)?.split(',').collect();
            let item = *items.get(usize::try_from(part?).ok()?)?;
            let s = if slot == "sel" { item.split(':').next().unwrap_or("") } else { item };
            Some(unpad(s).replace('：', ":"))
        }
        "ld" => Some(unpad(token(2)?)),
        _ => None,
    }
}

pub struct Unit {
    pub line: i64,
    pub part: Option<i64>,
    pub slot: &'static str,
    pub source: String,
    pub old: String,
    pub kind: &'static str,
    pub scope: &'static str,
    pub context: String,
}

/// Translation pieces of a script.
pub fn units(text: &str, place: &str) -> Vec<Unit> {
    let mut out = Vec::new();
    let mut label = String::new();
    for (n, line) in text.split('\n').enumerate() {
        let n = n as i64;
        let (code, _) = split(line);
        if strip(code).is_empty() {
            continue;
        }
        if code.starts_with('*') {
            if let Some(c) = LABEL.captures(code) {
                label = c[1].to_string();
            }
            continue;
        }
        let ctx =
            format!("script {place}{}", if label.is_empty() { String::new() } else { format!(", section {label}") });
        let toks = tokens(code);
        let head = code[toks[0].0..toks[0].1].to_lowercase();
        if !head.starts_with('@') {
            let (_, body, _) = message_parts(code);
            if has_japanese(&body) {
                out.push(Unit {
                    line: n,
                    part: None,
                    slot: "message",
                    source: body,
                    old: line.to_string(),
                    kind: "message",
                    scope: scope::DIALOGUE,
                    context: ctx,
                });
            }
            continue;
        }
        if (head == "@seln" || head == "@sel") && toks.len() > 1 {
            let arg = &code[toks[1].0..toks[1].1];
            let shown: Vec<&str> =
                arg.split(',').map(|i| if head == "@sel" { i.split(':').next().unwrap_or(i) } else { i }).collect();
            for (k, s) in shown.iter().enumerate() {
                if has_japanese(s) {
                    out.push(Unit {
                        line: n,
                        part: Some(k as i64),
                        slot: if head == "@sel" { "sel" } else { "seln" },
                        source: s.to_string(),
                        old: line.to_string(),
                        kind: "choice",
                        scope: scope::CHOICES,
                        context: format!("{ctx}; one choice of: {}", shown.join(" / ")),
                    });
                }
            }
        } else if head == "@ld" && toks.len() > 2 {
            let var = &code[toks[1].0..toks[1].1];
            let value = &code[toks[2].0..toks[2].1];
            if has_japanese(value) {
                out.push(Unit {
                    line: n,
                    part: None,
                    slot: "ld",
                    source: value.to_string(),
                    old: line.to_string(),
                    kind: "variable",
                    scope: scope::UI,
                    context: format!("{ctx}; text the game shows where a line says %{var}%"),
                });
            }
        }
    }
    out
}

fn frames(lines: &[String]) -> Vec<String> {
    let mut cur = "message".to_string();
    lines
        .iter()
        .map(|line| {
            if let Some(c) = FRAME.captures(strip(split(line).0)) {
                cur = c[1].to_string();
            }
            cur.clone()
        })
        .collect()
}

fn width_of(widths: &HashMap<String, i64>, frame: &str) -> i64 {
    widths.get(frame).or_else(|| widths.get("message")).copied().unwrap_or(DEFAULT_WIDTH)
}

/// Where a variable's text is first shown in this script: var → (count in front of it, window width).
fn shown_at(lines: &[String], widths: &HashMap<String, i64>) -> HashMap<String, (i64, i64)> {
    let mut out = HashMap::new();
    let fr = frames(lines);
    for (n, line) in lines.iter().enumerate() {
        let code = split(line).0;
        let first = code.trim_start_matches(crate::pystr::is_space).chars().next();
        if strip(code).is_empty() || matches!(first, Some('@' | '*')) {
            continue;
        }
        for c in VAR.captures_iter(code) {
            let m = c.get(0).unwrap();
            if !out.contains_key(&c[1]) && !CODE.is_match(&code[..m.start()]) {
                let before: Vec<char> = code[..m.start()].chars().collect();
                out.insert(c[1].to_string(), (size(&before), width_of(widths, &fr[n])));
            }
        }
    }
    out
}

pub type Key = (i64, Option<i64>);

/// The script with translated pieces written in. `english`: (line, part) → (slot, final English). Returns the new text
/// and the pieces whose line changed since the scan.
pub fn rebuild(
    text: &str,
    english: &IndexMap<Key, (String, String)>,
    widths: &HashMap<String, i64>,
) -> (String, Vec<Key>) {
    let mut lines: Vec<String> = text.split('\n').map(String::from).collect();
    let mut stale = Vec::new();
    let mut by_line: std::collections::BTreeMap<i64, IndexMap<Option<i64>, &(String, String)>> = Default::default();
    for ((n, part), v) in english {
        by_line.entry(*n).or_default().insert(*part, v);
    }
    let frame_at = frames(&lines);
    let shows = shown_at(&lines, widths);
    for (n, parts) in by_line {
        let i = n as usize;
        if i >= lines.len() {
            stale.extend(parts.keys().map(|p| (n, *p)));
            continue;
        }
        let line = lines[i].clone();
        let (code, comment) = split(&line);
        let slot = parts.values().next().map_or("", |v| v.0.as_str());
        if slot == "message" {
            let (pre, _, suf) = message_parts(code);
            let mut new = parts.get(&None).map_or(String::new(), |v| v.1.clone());
            if !CODE.is_match(&new) {
                let padded = pad(&format!("{pre}{new}"), width_of(widths, &frame_at[i]), 0);
                new = padded.chars().skip(pre.chars().count()).collect();
            }
            lines[i] = format!("{pre}{new}{suf}{comment}");
            continue;
        }
        let toks = tokens(code);
        if (slot == "seln" || slot == "sel") && toks.len() > 1 {
            let (a, b) = toks[1];
            let mut items: Vec<String> = code[a..b].split(',').map(String::from).collect();
            for (k, v) in &parts {
                let Some(k_) = k.filter(|k| (*k as usize) < items.len()) else {
                    stale.push((n, *k));
                    continue;
                };
                let k_ = k_ as usize;
                let mut fields: Vec<String> = items[k_].split(':').map(String::from).collect();
                fields[0] = arg_text(&v.1, if slot == "sel" { ",:" } else { "," });
                items[k_] = fields.join(":");
            }
            lines[i] = format!("{}{}{}{comment}", &code[..a], items.join(","), &code[b..]);
        } else if slot == "ld" && toks.len() > 2 {
            let (a, b) = toks[2];
            let var = &code[toks[1].0..toks[1].1];
            let mut en = parts.get(&None).map_or(String::new(), |v| v.1.clone());
            if !CODE.is_match(&en) {
                let (at, w) = shows.get(var).copied().unwrap_or((2, width_of(widths, "message")));
                en = pad(&en, w, at);
            }
            lines[i] = format!("{}{}{}{comment}", &code[..a], arg_text(&en, ""), &code[b..]);
        } else {
            stale.extend(parts.keys().map(|p| (n, *p)));
        }
    }
    (lines.join("\n"), stale)
}
