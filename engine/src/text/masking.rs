//! Masking and the check of one AI answer (gametl/text.py mask, unmask, restore_edges, repair_codes,
//! validate_output). Every protected token of the source becomes a numbered placeholder (⟦0⟧, ⟦1⟧ …); the answer is
//! checked on those placeholders. Positions are counted in characters, as Python's strings do.
use crate::pystr::{self, is_space};
use crate::text::{self, GRAMMARS, KANA_EMOTICON, REFUSAL, URL, is_match, re};
use fancy_regex::Regex;
use std::sync::LazyLock;

pub const PRESERVE: &str = "preserve";
pub const SINGLE: &str = "single";

#[derive(Debug, Clone, Default)]
pub struct Masked {
    pub text: String,
    pub tokens: Vec<String>,
    /// outer quote character stripped before sending ('' when none)
    pub wrap: String,
    /// leading / trailing placeholders (+ their whitespace) kept back from the model, re-attached after
    pub head: String,
    pub tail: String,
}

impl Masked {
    pub fn full(&self) -> String {
        format!("{}{}{}", self.head, self.text, self.tail)
    }
}

fn ph(i: usize) -> String {
    format!("⟦{i}⟧")
}

static PH: LazyLock<Regex> = LazyLock::new(|| re(r"⟦(\d+)⟧"));
static EDGE_HEAD: LazyLock<Regex> = LazyLock::new(|| re(r"^(?:\s*⟦\d+⟧)+\s*"));
static EDGE_TAIL: LazyLock<Regex> = LazyLock::new(|| re(r"\s*(?:⟦\d+⟧\s*)+$"));
/// The start of a code that shows a word in the game: a character or party member's name, a variable's number, an
/// inserted value (`%1`, `%s`, `{0}`, `${…}`).
static SHOWS_TEXT: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^(?:\\[npv]\[|%\d|%[sd]|\{\d+\}|\$\{)"));

/// Whether a masked code shows a word in the game (outside any brackets: the `\v[15]` in a face code `\F[\v[15]]`
/// picks the face, it shows nothing). English places such a code like a word, with spaces around it.
pub fn shows_text(token: &str) -> bool {
    let mut depth = 0i32;
    for (i, c) in token.char_indices() {
        match c {
            '[' | '<' => depth += 1,
            ']' | '>' => depth = (depth - 1).max(0),
            _ => {}
        }
        if depth == 0 && SHOWS_TEXT.is_match(&token[i..]).unwrap_or(false) {
            return true;
        }
    }
    false
}
static COMMENTARY: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)^\s*(?:Translation|Translated text|Here is the translation|English)\s*:"));
static RPGM: LazyLock<Regex> = LazyLock::new(|| re(&text::rpgm_code()));
static CODE_NAME: LazyLock<Regex> = LazyLock::new(|| re(r"^\\([A-Za-z]*)"));
static LINE_SPLIT: LazyLock<Regex> = LazyLock::new(|| re(r"[ \t]*\n[ \t]*"));

/// Grammars whose line breaks are only layout: a dropped line-break placeholder or an added line break is repaired.
const REPAIR_BREAKS: &[&str] = &["unreal", "rpgmaker", "js", "generic", "wolf"];
/// Grammars whose RPG Maker style codes are understood well enough to put a dropped one back (see silent_code).
const SILENT_GRAMMARS: &[&str] = &["rpgmaker", "js", "generic", "wolf"];
/// Codes that show something where they stand or change how the next words look: only the model knows where these go.
const SHOWS: &[&str] = &[
    "N", "V", "P", "G", "I", "C", "FS", "FB", "FI", "FN", "PX", "PY", "OC", "OW", "II", "IW", "IA", "IS", "IT", "IC",
    "AC", "AN", "NC", "NI", "NW", "NA", "NS", "NT", "PC", "PN", "LN", "VN", "TEXT", "RB", "RUBY",
];

/// A compiled pattern, kept like Python's `re` keeps its compiled patterns: the same few are used for every line.
fn cached(pattern: &str) -> Regex {
    static CACHE: LazyLock<std::sync::Mutex<std::collections::HashMap<String, Regex>>> =
        LazyLock::new(Default::default);
    let mut c = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if c.len() > 512 {
        c.clear();
    }
    c.entry(pattern.to_string()).or_insert_with(|| re(pattern)).clone()
}

fn placeholders(s: &str) -> Vec<usize> {
    PH.captures_iter(s).flatten().filter_map(|c| c.get(1)?.as_str().parse().ok()).collect()
}

/// Replace protected tokens by numbered placeholders. Line breaks are tokens only for the "preserve" policy; a value
/// wholly in one pair of ASCII quotes is sent without them; codes right next to each other are one placeholder.
pub fn mask(source: &str, grammar: &str, policy: &str, protect_terms: &[String]) -> Masked {
    let mut wrap = String::new();
    let source_plain = text::plain_ruby(source);
    let source = source_plain.as_str();
    let mut body_src = source;
    let chars: Vec<char> = source.chars().collect();
    if chars.len() > 2 && chars[0] == chars[chars.len() - 1] && (chars[0] == '"' || chars[0] == '\'') {
        let q = chars[0];
        let inner = &source[q.len_utf8()..source.len() - q.len_utf8()];
        if !inner.contains(q) {
            wrap = q.to_string();
            body_src = inner;
        }
    }
    let pattern = GRAMMARS.get(grammar).unwrap_or(&GRAMMARS["generic"]);
    let mut parts: Vec<String> =
        [Some(URL.to_string()), pattern.clone(), Some(KANA_EMOTICON.to_string())].into_iter().flatten().collect();
    let mut terms: Vec<&String> =
        protect_terms.iter().filter(|t| !t.is_empty() && body_src.contains(t.as_str())).collect();
    terms.sort();
    terms.dedup();
    terms.sort_by_key(|t| std::cmp::Reverse(t.chars().count()));
    if !terms.is_empty() {
        parts.insert(0, terms.iter().map(|t| fancy_regex::escape(t).into_owned()).collect::<Vec<_>>().join("|"));
    }
    let code = parts.iter().map(|p| format!("(?:{p})")).collect::<Vec<_>>().join("|");
    let mut run = format!("(?:{code})+");
    if policy == PRESERVE {
        run.push_str(r"|\r?\n");
    }
    let combined = cached(&run);
    let mut tokens = Vec::new();
    let mut body = String::new();
    let mut last = 0;
    for m in combined.find_iter(body_src).flatten() {
        body.push_str(&body_src[last..m.start()]);
        body.push_str(&ph(tokens.len()));
        tokens.push(m.as_str().to_string());
        last = m.end();
    }
    body.push_str(&body_src[last..]);
    // codes at the very start/end (a speaker \N[3] on its own line, face \F[..], a trailing \| or line break) are not
    // sent at all; a code that shows a word right next to the text (`%1は…`, `\N[1]「…」`, `…\V[2]個`) is: English
    // has to place it and put a space beside it ("%1took 5 damage" read "Kaitotook 5 damage")
    let shows = |s: &str| -> Vec<(usize, usize)> {
        PH.captures_iter(s)
            .flatten()
            .filter(|c| c[1].parse::<usize>().ok().and_then(|i| tokens.get(i)).is_some_and(|t| shows_text(t)))
            .filter_map(|c| c.get(0).map(|m| (m.start(), m.end())))
            .collect()
    };
    let (mut head, mut tail) = (String::new(), String::new());
    if let Ok(Some(h)) = EDGE_HEAD.find(&body)
        && h.end() < body.len()
    {
        let mut end = h.end();
        let own_line = body[..end].trim_end_matches([' ', '\t']).ends_with('\n');
        if !own_line && let Some((at, _)) = shows(&body[..end]).first() {
            end = *at;
        }
        head = body[..end].to_string();
        body = body[end..].to_string();
    }
    if let Ok(Some(t)) = EDGE_TAIL.find(&body)
        && t.start() > 0
    {
        let mut start = t.start();
        let own_line = body[start..].trim_start_matches([' ', '\t']).starts_with('\n');
        if !own_line && let Some((_, end)) = shows(&body[start..]).last() {
            start += *end;
        }
        tail = body[start..].to_string();
        body.truncate(start);
    }
    Masked { text: body, tokens, wrap, head, tail }
}

pub fn unmask(text: &str, tokens: &[String]) -> String {
    let mut out = String::new();
    let mut last = 0;
    for c in PH.captures_iter(text).flatten() {
        let m = c.get(0).expect("match");
        out.push_str(&text[last..m.start()]);
        match c.get(1).and_then(|n| n.as_str().parse::<usize>().ok()).and_then(|i| tokens.get(i)) {
            Some(tok) => out.push_str(tok),
            None => out.push_str(m.as_str()),
        }
        last = m.end();
    }
    out.push_str(&text[last..]);
    out
}

/// Re-apply the source's leading/trailing whitespace (models turn ideographic spaces into ASCII).
fn restore_edges(source: &str, out: &str) -> String {
    let lead: String = source.chars().take_while(|c| is_space(*c)).collect();
    let trail: String = if pystr::strip(source).is_empty() {
        String::new()
    } else {
        let rev: Vec<char> = source.chars().rev().take_while(|c| is_space(*c)).collect();
        rev.into_iter().rev().collect()
    };
    format!("{lead}{}{trail}", pystr::strip(out))
}

/// A placeholder made only of codes that show nothing (see SHOWS): safe to put back where the source had it.
fn silent_code(token: &str, colours: bool) -> bool {
    let mut pos = 0;
    for m in RPGM.find_iter(token).flatten() {
        if m.start() != pos {
            return false;
        }
        let name = CODE_NAME
            .captures(m.as_str())
            .ok()
            .flatten()
            .and_then(|c| c.get(1).map(|g| g.as_str().to_uppercase()))
            .unwrap_or_default();
        if (!(colours && name == "C") && SHOWS.contains(&name.as_str()))
            || (name.is_empty() && ["\\{", "\\}", "\\$", "\\\\"].contains(&m.as_str()))
        {
            return false;
        }
        pos = m.end();
    }
    0 < pos && pos == token.len()
}

/// \n<Name> is a name box code, not a line break.
fn namebox_after(masked: &Masked, i: usize) -> bool {
    let full = masked.full();
    let p = ph(i);
    let rest = match full.find(&p) {
        Some(at) => &full[at + p.len()..],
        None => "",
    };
    if rest.starts_with('<') {
        return true;
    }
    match PH.captures(rest).ok().flatten() {
        Some(c) if c.get(0).is_some_and(|m| m.start() == 0) => c
            .get(1)
            .and_then(|n| n.as_str().parse::<usize>().ok())
            .and_then(|n| masked.tokens.get(n))
            .is_some_and(|t| t.starts_with('<')),
        _ => false,
    }
}

/// (placeholder number, start, end) in character positions.
fn marks(out: &[char]) -> Vec<(usize, usize, usize)> {
    let mut found = Vec::new();
    let mut i = 0;
    while i < out.len() {
        if out[i] == '⟦' {
            let mut j = i + 1;
            while j < out.len() && out[j].is_ascii_digit() {
                j += 1;
            }
            if j > i + 1 && j < out.len() && out[j] == '⟧' {
                let n: usize = out[i + 1..j].iter().collect::<String>().parse().unwrap_or(usize::MAX);
                found.push((n, i, j + 1));
                i = j + 1;
                continue;
            }
        }
        i += 1;
    }
    found
}

fn lstrip_len(s: &[char]) -> usize {
    s.iter().take_while(|c| is_space(**c)).count()
}

fn rstrip_len(s: &[char]) -> usize {
    s.iter().rev().take_while(|c| is_space(**c)).count()
}

/// Put dropped line breaks and silent codes back, and turn extra line breaks into spaces. Anything else wrong is
/// left for the normal checks.
/// `colours`: also put back a dropped \c[n] near its place. Only a last resort (see validate_output_lenient).
fn repair_codes_with(masked: &Masked, output: &str, grammar: &str, policy: &str, colours: bool) -> String {
    let n = masked.tokens.len();
    let fix_breaks = REPAIR_BREAKS.contains(&grammar) && policy == PRESERVE;
    let breaks: Vec<usize> = if fix_breaks {
        (0..n)
            .filter(|&i| {
                let t = masked.tokens[i].as_str();
                t == "\n" || t == "\r\n" || (t == "\\n" && !namebox_after(masked, i))
            })
            .collect()
    } else {
        Vec::new()
    };
    let found = placeholders(output);
    let mut missing: Vec<usize> = (0..n).filter(|i| !found.contains(i)).collect();
    let mut uniq = found.clone();
    uniq.sort();
    uniq.dedup();
    if uniq.len() != found.len() || found.iter().any(|&x| x >= n) {
        return output.to_string();
    }
    if missing.iter().any(|i| {
        !breaks.contains(i) && !(SILENT_GRAMMARS.contains(&grammar) && silent_code(&masked.tokens[*i], colours))
    }) {
        return output.to_string();
    }
    let literal = fix_breaks && pystr::strip(output).contains('\n');
    if missing.is_empty() && !literal {
        return output.to_string();
    }
    let all: Vec<char> = output.chars().collect();
    let (l, r) = (lstrip_len(&all), rstrip_len(&all));
    let lead: String = all[..l].iter().collect();
    let trail: String = if l == all.len() { String::new() } else { all[all.len() - r..].iter().collect() };
    let mut out: String = pystr::strip(output).to_string();
    if literal {
        let parts: Vec<String> = {
            let mut v = Vec::new();
            let mut last = 0;
            for m in LINE_SPLIT.find_iter(&out).flatten() {
                v.push(out[last..m.start()].to_string());
                last = m.end();
            }
            v.push(out[last..].to_string());
            v
        };
        let mut lost: Vec<usize> = missing.iter().copied().filter(|i| breaks.contains(i)).collect();
        let mut joined = parts[0].clone();
        for p in &parts[1..] {
            if !lost.is_empty() {
                let i = lost.remove(0);
                missing.retain(|&x| x != i);
                joined.push_str(&ph(i));
                joined.push_str(p);
            } else {
                joined.push(' ');
                joined.push_str(p);
            }
        }
        out = joined;
    }
    let full: Vec<char> = masked.full().chars().collect();
    let full_s: String = full.iter().collect();
    let mut o: Vec<char> = out.chars().collect();
    // the space nearest the source position; one after punctuation (end of a phrase) counts as a bit nearer
    let nearest = |o: &[char], spaces: &[usize], frac: f64| -> usize {
        let len = o.len() as f64;
        let key = |s: usize| {
            let bonus = if ",.!?…\"'”)⟧".contains(o[s - 1]) { 0.15 * len } else { 0.0 };
            (s as f64 - frac * len).abs() - bonus
        };
        let mut best = spaces[0];
        for &s in &spaces[1..] {
            if key(s) < key(best) {
                best = s;
            }
        }
        best
    };
    for &i in &missing.clone() {
        let p: Vec<char> = ph(i).chars().collect();
        let at_full = full_s.find(&ph(i)).map(|b| full_s[..b].chars().count()).unwrap_or(0);
        let frac = at_full as f64 / (full.len().max(1)) as f64;
        // keep the source's order: after the placeholders before it, before the ones after it
        let ms = marks(&o);
        let mut lo = ms.iter().filter(|(j, _, _)| *j < i).map(|(_, _, e)| *e).max().unwrap_or(0);
        let mut hi = ms.iter().filter(|(j, _, _)| *j > i).map(|(_, s, _)| *s).min().unwrap_or(o.len());
        if lo > hi {
            lo = 0;
            hi = o.len();
        }
        let inside_ph = |pos: usize| {
            // re.search(r"⟦\d*$", out[:pos])
            let mut k = pos;
            while k > 0 && o[k - 1].is_numeric() {
                k -= 1;
            }
            k > 0 && o[k - 1] == '⟦'
        };
        let spaces: Vec<usize> = (1..o.len()).filter(|&s| o[s] == ' ' && lo <= s && s <= hi && !inside_ph(s)).collect();
        if breaks.contains(&i) {
            if spaces.is_empty() {
                return output.to_string();
            }
            let at = nearest(&o, &spaces, frac);
            o.splice(at..at + 1, p);
        } else if !spaces.is_empty() {
            // a pause or sound: in front of the space, right after the word
            let at = nearest(&o, &spaces, frac);
            o.splice(at..at, p);
        } else {
            // no space to use: next to its neighbour code, or at the nearer end
            let at = if lo > 0 {
                lo
            } else if hi < o.len() {
                hi
            } else if frac >= 0.5 {
                o.len()
            } else {
                0
            };
            o.splice(at..at, p);
        }
    }
    let mut out: String = o.into_iter().collect();
    if !breaks.is_empty() {
        let ids = breaks.iter().map(|i| i.to_string()).collect::<Vec<_>>().join("|");
        let r = cached(&format!(r"[ \t]*(⟦(?:{ids})⟧)[ \t]*"));
        out = r.replace_all(&out, "$1").into_owned();
    }
    format!("{lead}{out}{trail}")
}

/// The result of checking one answer: the English to store, or why it was refused.
pub struct Verdict {
    pub ok: bool,
    pub text: String,
    pub reason: String,
}

fn no(reason: &str) -> Verdict {
    Verdict { ok: false, text: String::new(), reason: reason.into() }
}

fn py_list(v: &[usize]) -> String {
    format!("[{}]", v.iter().map(|x| x.to_string()).collect::<Vec<_>>().join(", "))
}

/// Validate one model output (still masked) against its source and return the unmasked text.
pub fn validate_output(
    source: &str,
    masked: &Masked,
    output: Option<&str>,
    policy: &str,
    grammar: &str,
    keep_terms: &[String],
) -> Verdict {
    validate_output_with(source, masked, output, policy, grammar, keep_terms, false)
}

/// Like validate_output, but a colour code the model keeps dropping is put back near where the source had it: a
/// wrongly coloured word is better than a line left Japanese. For a segment that already failed twice.
pub fn validate_output_lenient(
    source: &str,
    masked: &Masked,
    output: Option<&str>,
    policy: &str,
    grammar: &str,
    keep_terms: &[String],
) -> Verdict {
    validate_output_with(source, masked, output, policy, grammar, keep_terms, true)
}

fn validate_output_with(
    source: &str,
    masked: &Masked,
    output: Option<&str>,
    policy: &str,
    grammar: &str,
    keep_terms: &[String],
    colours: bool,
) -> Verdict {
    let Some(output) = output else { return no("not a string") };
    if pystr::strip(output).is_empty() {
        return no("blank");
    }
    let mut output = output.to_string();
    // a code the model copied literally (`%1 fled!`) stands for its placeholder
    for (i, tok) in masked.tokens.iter().enumerate() {
        let p = ph(i);
        if !pystr::strip(tok).is_empty() && !output.contains(&p) && output.contains(tok.as_str()) {
            output = output.replacen(tok.as_str(), &p, 1);
        }
    }
    if !masked.head.is_empty() || !masked.tail.is_empty() {
        let edge = placeholders(&format!("{}{}", masked.head, masked.tail));
        let have = placeholders(&output);
        if !edge.iter().any(|e| have.contains(e)) {
            // replies to older full-text requests (e.g. Batch) still carry them
            output = format!("{}{}{}", masked.head, pystr::strip(&output), masked.tail);
        }
    }
    let output = repair_codes_with(masked, &output, grammar, policy, colours);
    let found = placeholders(&output);
    let n = masked.tokens.len();
    let mut sorted = found.clone();
    sorted.sort();
    if sorted != (0..n).collect::<Vec<_>>() {
        let mut missing: Vec<usize> = (0..n).filter(|i| !found.contains(i)).collect();
        missing.sort();
        let mut extra: Vec<usize> =
            found.iter().copied().filter(|x| *x >= n || found.iter().filter(|y| *y == x).count() > 1).collect();
        extra.sort();
        extra.dedup();
        return no(&format!("placeholder mismatch missing={} extra={}", py_list(&missing), py_list(&extra)));
    }
    if is_match(&REFUSAL, &output) {
        return no("refusal");
    }
    if is_match(&COMMENTARY, &output) {
        return no("commentary prefix");
    }
    let q = masked.wrap.clone();
    let mut source = source.to_string();
    let mut output = output;
    if !q.is_empty() {
        let s: Vec<char> = source.chars().collect();
        source = s[1..s.len() - 1].iter().collect();
        output = pystr::strip(&output).to_string();
        let o: Vec<char> = output.chars().collect();
        if o.len() > 1 && o[0] == o[o.len() - 1] && "\"'“”".contains(o[0]) {
            output = o[1..o.len() - 1].iter().collect();
        }
    }
    let output = text::normalize_punctuation(&output); // placeholders ⟦n⟧ are untouched; codes come back after
    let mut t = text::space_after_name_codes(&restore_edges(&source, &unmask(&output, &masked.tokens)));
    if policy == SINGLE && t.trim_matches('\n').contains('\n') {
        return no("line break in single-line field");
    }
    if policy == PRESERVE && t.matches('\n').count() != source.matches('\n').count() {
        return no("line break count changed");
    }
    if t == source && text::has_japanese(&source) {
        return no("unchanged Japanese");
    }
    let mut keep = keep_terms.to_vec();
    keep.extend(text::quoted_terms(&source));
    if text::has_japanese_prose(&t, grammar, &keep) {
        return no("Japanese prose remains");
    }
    let (sl, tl) = (source.chars().count(), t.chars().count());
    if sl > 0 && tl > 12 * sl + 80 {
        return no("output far longer than source (commentary?)");
    }
    if !q.is_empty() {
        if t.contains(q.as_str()) {
            // typographic quotes cannot end the surrounding script/plugin argument
            let parts: Vec<&str> = t.split(q.as_str()).collect();
            let mut joined = String::new();
            for (i, p) in parts[..parts.len() - 1].iter().enumerate() {
                joined.push_str(p);
                joined.push_str(if q == "\"" { if i % 2 == 0 { "“" } else { "”" } } else { "’" });
            }
            joined.push_str(parts[parts.len() - 1]);
            t = joined;
        }
        return Verdict { ok: true, text: format!("{q}{t}{q}"), reason: String::new() };
    }
    for qc in ['"', '\''] {
        let sc: Vec<char> = source.chars().collect();
        if sc.len() > 1 && sc[0] == qc && sc[sc.len() - 1] == qc && !(t.starts_with(qc) && t.ends_with(qc)) {
            return no("outer quotes lost");
        }
    }
    Verdict { ok: true, text: t, reason: String::new() }
}
