//! Language detection, control-code grammars and the check of a finished translation (gametl/text.py).
//! The patterns are Python's, written for fancy-regex (it has the look-arounds some grammars use).
pub mod eaw;
pub mod font;
pub mod masking;
#[cfg(test)]
mod masking_tests;
pub mod wrap;
use crate::pystr::{self, repr};
use fancy_regex::Regex;
use std::collections::HashMap;
use std::sync::LazyLock;

pub fn re(p: &str) -> Regex {
    Regex::new(p).unwrap_or_else(|e| panic!("bad pattern {p}: {e}"))
}

pub static JP_PUNCT: LazyLock<Regex> = LazyLock::new(|| re("[「」『』（）？！。、]"));
pub const KANA_EMOTICON: &str = r"\([^()\n]{0,12}[\x{ff66}-\x{ff9f}][^()\n]{0,12}\)";
pub const URL: &str = r#"https?://[^\s"'<>]+"#;
static KANA_EMOTICON_RE: LazyLock<Regex> = LazyLock::new(|| re(KANA_EMOTICON));
static URL_RE: LazyLock<Regex> = LazyLock::new(|| re(URL));

const BRACKET: &str = r"\[(?:[^\[\]\n]|\[[^\[\]\n]*\])*\]"; // one level of nesting: \F2[\V[14]]
const PRINTF: &str = r"%(?:\d+\$)?[-+ #0]*\d*(?:\.\d+)?[sdifxXeEgGcou%]|%\d+";
const BRACE: &str = r"\{[A-Za-z0-9_.:\-]{0,40}\}";
const TEMPLATE_EXPR: &str = r"\$\{[^{}\n]*\}";
const TAG: &str = r"<[^<>\n]{1,80}>";

pub fn rpgm_code() -> String {
    format!(r"\\(?:[A-Za-z]+\d*(?:{BRACKET})?|[{{}}.$|!><^\\])")
}

/// Grammar name → its control-code pattern (None: "plain", only URLs are protected). Unknown names use "generic".
pub static GRAMMARS: LazyLock<HashMap<&'static str, Option<String>>> = LazyLock::new(|| {
    let rm = rpgm_code();
    let mut g = HashMap::new();
    g.insert("rpgmaker", Some([rm.as_str(), PRINTF, TEMPLATE_EXPR, TAG].join("|")));
    g.insert("js", Some([TEMPLATE_EXPR, rm.as_str(), PRINTF, TAG].join("|")));
    g.insert("generic", Some([rm.as_str(), PRINTF, TEMPLATE_EXPR, BRACE, TAG].join("|")));
    g.insert("unreal", Some([BRACE, r"</>|</?[A-Za-z][\w.]*(?:\s[^<>\n]{0,80})?/?>", r"[─-╿]", PRINTF].join("|")));
    g.insert(
        "unity",
        Some([r"</?[A-Za-z][\w-]*(?:=[^<>\n]{0,80})?>|<#[0-9A-Fa-f]{3,8}>", BRACE, r"~+(?=\s*$)", PRINTF].join("|")),
    );
    // Plain-text story scripts (Unity, adapters/unity/lcscript.py): %variables% and $1 macro arguments the game fills
    // in, ^1 colour codes and | line breaks.
    g.insert("lcscript", Some(r"%\w+%|\$\d+|\^\d|\|".to_string()));
    g.insert("wolf", Some([rm.as_str(), r"\\-\[\d+\]", r"@\d+(?=\n|$)", r"<[CRL]>"].join("|")));
    g.insert("tyrano", Some(r#"\[(?:[^\[\]"'\n]|"[^"\n]*"|'[^'\n]*')*\]|\[[^\]\n]*\]"#.to_string()));
    g.insert("yuris", Some("[＃＠]".to_string()));
    // Godot: BBCode tags ([b], [color=#fff], [accent]), printf codes and {placeholders} the game fills in
    g.insert("godot", Some([r"\[/?[A-Za-z_]\w*(?:[= ][^\[\]\n]{0,80})?\]", PRINTF, r"\{[^{}\n]{0,40}\}"].join("|")));
    g.insert("plain", None);
    g
});

static GRAMMAR_RE: LazyLock<HashMap<&'static str, Option<Regex>>> =
    LazyLock::new(|| GRAMMARS.iter().map(|(k, v)| (*k, v.as_deref().map(re))).collect());

/// Runs of protected tokens, as `mask(…, LinePolicy.REFLOW)` finds them: URLs, the grammar's codes, kana emoticons.
static RUNS: LazyLock<HashMap<&'static str, Regex>> = LazyLock::new(|| {
    GRAMMARS
        .iter()
        .map(|(k, v)| {
            let parts: Vec<&str> = [Some(URL), v.as_deref(), Some(KANA_EMOTICON)].into_iter().flatten().collect();
            let code = parts.iter().map(|p| format!("(?:{p})")).collect::<Vec<_>>().join("|");
            (*k, re(&format!("(?:{code})+")))
        })
        .collect()
});

pub static REFUSAL: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r"(?i)\b(?:I(?:'m| am) sorry,? but I (?:can(?:no|')t|won't)|I cannot (?:assist|help|translate|comply|provide)|",
        r"I can't (?:assist|help|translate) with|As an AI(?: language model)?|I(?: will|'ll) not translate|",
        r"cannot comply with (?:this|that) request)\b"
    ))
});
static QUOTED: LazyLock<Regex> =
    LazyLock::new(|| re(r#"“([^”\n]{1,8})”|「([^」\n]{1,8})」|『([^』\n]{1,8})』|"([^"\n]{1,8})""#));
static KANA: LazyLock<Regex> = LazyLock::new(|| re("[ぁ-ゖァ-ヺ]"));
static HAN: LazyLock<Regex> = LazyLock::new(|| re("[㐀-䶿一-鿿豈-﫿]"));

pub fn is_match(r: &Regex, s: &str) -> bool {
    r.is_match(s).unwrap_or(false)
}

fn count(r: &Regex, s: &str) -> usize {
    r.find_iter(s).filter(|m| m.is_ok()).count()
}

fn sub(r: &Regex, s: &str, with: &str) -> String {
    r.replace_all(s, fancy_regex::NoExpand(with)).into_owned()
}

/// Language characters only (kana, kanji, half-width kana); punctuation such as ・ ー 〜 「」 is not counted.
pub fn is_japanese(c: char) -> bool {
    matches!(c, '\u{3041}'..='\u{3096}' | '\u{30a1}'..='\u{30fa}' | '\u{3005}' | '\u{3400}'..='\u{4dbf}'
        | '\u{4e00}'..='\u{9fff}' | '\u{f900}'..='\u{faff}' | '\u{ff66}'..='\u{ff9f}')
}

/// A byte that isn't valid text, kept inside a string as a character of the last private-use plane, so the string is
/// written back byte for byte (what Python's "surrogateescape" did).
pub fn kept(b: u8) -> char {
    char::from_u32(0x10_ff00 + u32::from(b)).unwrap_or('\u{fffd}')
}

/// The byte a `kept` character stands for.
pub fn kept_byte(c: char) -> Option<u8> {
    let v = c as u32;
    (0x10_ff00..=0x10_ffff).contains(&v).then(|| (v - 0x10_ff00) as u8)
}

/// UTF-8 text, its invalid bytes kept.
pub fn utf8_keeping(raw: &[u8]) -> String {
    let mut out = String::with_capacity(raw.len());
    for chunk in raw.utf8_chunks() {
        out.push_str(chunk.valid());
        out.extend(chunk.invalid().iter().map(|b| kept(*b)));
    }
    out
}

/// The bytes `utf8_keeping` read the text from.
pub fn bytes_keeping(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len());
    for c in s.chars() {
        match kept_byte(c) {
            Some(b) => out.push(b),
            None => out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes()),
        }
    }
    out
}

pub fn has_japanese(text: &str) -> bool {
    text.chars().any(is_japanese)
}

/// A grammar's control-code pattern (None: "plain").
pub fn grammar_re(name: &str) -> Option<&'static Regex> {
    GRAMMAR_RE.get(name).unwrap_or(&GRAMMAR_RE["generic"]).as_ref()
}

/// 'Chinese' when the CJK text has (almost) no kana, else 'Japanese'.
pub fn detect_source_language<'a>(texts: impl IntoIterator<Item = &'a str>) -> &'static str {
    let (mut kana, mut han) = (0usize, 0usize);
    for t in texts {
        kana += count(&KANA, t);
        han += count(&HAN, t);
    }
    if han >= 200 && (kana as f64) < 0.03 * han as f64 { "Chinese" } else { "Japanese" }
}

fn strip_protected(text: &str, grammar_name: &str, keep_terms: &[String]) -> String {
    let mut s = sub(&URL_RE, text, " ");
    let g = GRAMMAR_RE.get(grammar_name).unwrap_or(&GRAMMAR_RE["generic"]);
    if let Some(g) = g {
        s = sub(g, &s, " ");
    }
    s = sub(&KANA_EMOTICON_RE, &s, " ");
    for term in keep_terms.iter().filter(|t| !t.is_empty()) {
        s = s.replace(term.as_str(), " ");
    }
    s
}

/// The text without its TyranoScript / KAG tags ([r] [l] [emb exp="f.name"]: tyrano/ks.TAG).
pub fn remove_tyrano_tags(text: &str) -> String {
    match &GRAMMAR_RE["tyrano"] {
        Some(r) => sub(r, text, ""),
        None => text.to_string(),
    }
}

/// Short Japanese words the source puts in quotes (“嬋娟”という漢字は読める？): kept as they are in the English.
pub fn quoted_terms(source: &str) -> Vec<String> {
    if !has_japanese(&sub(&QUOTED, source, "")) {
        return Vec::new();
    }
    let mut out = Vec::new();
    for c in QUOTED.captures_iter(source).flatten() {
        for i in 1..c.len() {
            if let Some(m) = c.get(i).filter(|m| has_japanese(m.as_str())) {
                out.push(m.as_str().to_string());
            }
        }
    }
    out
}

pub fn has_japanese_prose(text: &str, grammar_name: &str, keep_terms: &[String]) -> bool {
    has_japanese(text) && has_japanese(&strip_protected(text, grammar_name, keep_terms))
}

static RUBY_CODE: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)\\(?:RB|RUBY)\[([^,\]\n]*),[^\]\n]*\]"));

/// `\RB[base,reading]` puts a small reading over the base text. English has no use for the reading and the code holds
/// Japanese the AI would have to copy, so it counts as just its base text: not sent as a code, not required back.
pub fn plain_ruby(text: &str) -> String {
    if !text.contains('\\') {
        return text.to_string();
    }
    RUBY_CODE.replace_all(text, "$1").into_owned()
}

/// The protected tokens of a source text (mask(): a value wholly in one pair of quotes is masked inside them).
fn tokens(text: &str, grammar_name: &str) -> Vec<String> {
    let text = plain_ruby(text);
    let text = text.as_str();
    let mut t = text;
    let chars: Vec<char> = text.chars().collect();
    if chars.len() > 2 && chars[0] == chars[chars.len() - 1] && (chars[0] == '"' || chars[0] == '\'') {
        let inner = &text[chars[0].len_utf8()..text.len() - chars[0].len_utf8()];
        if !inner.contains(chars[0]) {
            t = inner;
        }
    }
    let runs = RUNS.get(grammar_name).unwrap_or(&RUNS["generic"]);
    runs.find_iter(t).flatten().map(|m| m.as_str().to_string()).collect()
}

const PUNCT_MAP: &[(&str, &str)] = &[
    ("「", "\""),
    ("」", "\""),
    ("『", "'"),
    ("』", "'"),
    ("（", "("),
    ("）", ")"),
    ("！", "!"),
    ("？", "?"),
    ("：", ": "),
    ("；", "; "),
    ("，", ", "),
    ("、", ", "),
    ("。", ". "),
];
static PUNCT_SPACE: LazyLock<Regex> = LazyLock::new(|| re(r#"([.,:]) +(\n|$|["')])"#));
static SPACES: LazyLock<Regex> = LazyLock::new(|| re("[ ]{2,}"));

/// Japanese/Chinese punctuation → English equivalents in translated prose.
pub fn normalize_punctuation(text: &str) -> String {
    if !is_match(&JP_PUNCT, text) && !text.contains('：') && !text.contains('，') && !text.contains('；') {
        return text.to_string();
    }
    let mut t = text.to_string();
    for (a, b) in PUNCT_MAP {
        t = t.replace(a, b);
    }
    let t = PUNCT_SPACE.replace_all(&t, "$1$2").into_owned();
    sub(&SPACES, &t, " ")
}

static NAME_CODE_GLUED: LazyLock<Regex> = LazyLock::new(|| re(r"(\\(?:[NnPp]|SET|Set|set)\[\d+\])([A-Za-z])"));

/// A code that shows a word stuck to the next word: `%1took`, `%1obtained`, a speaker `\N[1]"So…` (translations made
/// before 2026-11-26 glued a code at the start of a line onto the English). Ordinals (`%1st`) are fine.
static GLUED_CODE: LazyLock<Regex> = LazyLock::new(|| re(r#"%\d+(?!(?:st|nd|rd|th)\b)[A-Za-z]|\\[NnPp]\[\d+\]["“]"#));
/// The start of the Check's message for it (a warning: the English still works, it reads wrong).
pub const GLUED: &str = "a name or number code runs into the next word";

/// A name code (`\P[1]`, `\N[2]`) is shown as a name, so a letter right behind it would run into it ("Miraswung"):
/// Japanese needs no space there, English does.
pub fn space_after_name_codes(text: &str) -> String {
    NAME_CODE_GLUED.replace_all(text, "$1 $2").into_owned()
}

/// Problems of a stored, imported or typed translation: each code of the source as often as there, line breaks as
/// the line's policy wants, no AI refusal, no Japanese sentences left.
pub fn check_final(source: &str, text: &str, grammar_name: &str, policy: &str, keep_terms: &[String]) -> Vec<String> {
    if pystr::strip(text).is_empty() {
        return vec!["blank translation".into()];
    }
    let mut problems = Vec::new();
    let mut seen = Vec::new();
    for tok in tokens(source, grammar_name) {
        if seen.contains(&tok) {
            continue;
        }
        let (want, got) = (source.matches(tok.as_str()).count(), text.matches(tok.as_str()).count());
        if want != got {
            problems.push(format!("control code {} count {want}→{got}", repr(&tok)));
        }
        seen.push(tok);
    }
    let (want, got) = (source.matches('\n').count(), text.matches('\n').count());
    // Unity text boxes wrap by width and Japanese is often hard-wrapped mid-sentence: fewer lines is fine there
    let fewer_ok = grammar_name == "unity" && got < want;
    if policy == "preserve" && want != got && !fewer_ok {
        problems.push("line break count changed".into());
    }
    if policy == "single" && text.trim_matches('\n').contains('\n') {
        problems.push("line break in single-line field".into());
    }
    if is_match(&REFUSAL, text) {
        problems.push("refusal text".into());
    }
    if let Ok(Some(m)) = GLUED_CODE.find(text) {
        problems.push(format!("{GLUED} ({}): translate it again or add a space", repr(m.as_str())));
    }
    let mut keep = keep_terms.to_vec();
    keep.extend(quoted_terms(source));
    if has_japanese_prose(text, grammar_name, &keep) {
        problems.push("Japanese prose remains".into());
    }
    problems
}

static TITLE_HINT: LazyLock<Regex> = LazyLock::new(|| re(r"\s*[（(][^（）()]*[:：][^（）()]*[）)]\s*$"));
static KEY_HINT: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?i)(?:キー|矢印|shift|ctrl|tab|enter|esc|space|\b[a-z]\b|マウス|クリック)[^:：]{0,12}[:：]")
});
static EDITION: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)^(?:製品版|体験版|完成版|最新版|full version|trial)\s*[:：]\s*"));
static TITLE_SPLIT: LazyLock<Regex> = LazyLock::new(|| re(r"　+|\s{2,}"));
static EDITION_BOX: LazyLock<Regex> = LazyLock::new(|| re(r"^【([^【】]+)】$"));

/// Display title without key-hint text ('(TAB: hide UI)', 'Shift+矢印キー:ダッシュ') and an edition label in 【…】.
pub fn clean_title(title: &str) -> String {
    let raw = pystr::strip(title);
    let t = sub(&TITLE_HINT, raw, "");
    let mut parts = Vec::new();
    let mut last = 0;
    for m in TITLE_SPLIT.find_iter(&t).flatten() {
        parts.push(&t[last..m.start()]);
        last = m.end();
    }
    parts.push(&t[last..]);
    let parts: Vec<&str> = parts.into_iter().filter(|s| !pystr::strip(s).is_empty()).collect();
    let kept: Vec<&str> = parts.iter().copied().filter(|s| !is_match(&KEY_HINT, s)).collect();
    let mut t = if kept.is_empty() { pystr::strip(&t).to_string() } else { pystr::strip(&kept.join(" ")).to_string() };
    if let Ok(Some(c)) = EDITION_BOX.captures(t.as_str())
        && let Some(inner) = c.get(1)
    {
        t = inner.as_str().to_string();
    }
    let t = pystr::strip(&sub(&EDITION, &t, "")).to_string();
    if t.is_empty() { raw.to_string() } else { t }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ~ stands for a backslash
    fn esc(s: &str) -> String {
        s.replace('~', "\\")
    }

    #[test]
    fn final_check() {
        let src = esc("~C[2]こんにちは~C[0]~.");
        assert!(check_final(&src, &esc("~C[2]Hello~C[0]~."), "rpgmaker", "preserve", &[]).is_empty());
        assert_eq!(
            check_final(&src, &esc("Hello~C[0]"), "rpgmaker", "preserve", &[]),
            [esc("control code '~~C[2]' count 1→0"), esc("control code '~~C[0]~~.' count 1→0")]
        );
        assert_eq!(check_final("a", "  ", "generic", "preserve", &[]), ["blank translation"]);
        assert_eq!(check_final("あ\nい", "A", "generic", "preserve", &[]), ["line break count changed"]);
        assert_eq!(check_final("あ", "A\nB", "generic", "single", &[]), ["line break in single-line field"]);
        assert!(check_final("あ\nい\nう", "A\nB", "unity", "preserve", &[]).is_empty());
        assert_eq!(check_final("あ\nい", "A\nB\nC", "unity", "preserve", &[]), ["line break count changed"]);
        assert_eq!(check_final("あ", "I'm sorry, but I can't do that", "generic", "reflow", &[]), ["refusal text"]);
        assert_eq!(check_final("あい", "まだ日本語", "generic", "reflow", &[]), ["Japanese prose remains"]);
        // a quoted word the source talks about stays Japanese
        assert!(check_final("“嬋娟”という漢字", "The kanji “嬋娟”", "generic", "reflow", &[]).is_empty());
        assert!(check_final("勇者", "勇者 arrives", "generic", "reflow", &["勇者".into()]).is_empty());
        // unity: "~" at the end of a script line is a code
        assert_eq!(check_final("はい~", "Yes", "unity", "reflow", &[]), ["control code '~' count 1→0"]);
        // ruby: \RB[base,reading] counts as its base text, English needs no copy of it
        let ruby = r"あ\RB[みへる,見える]？ \C[2]はい\C[0]";
        assert_eq!(plain_ruby(ruby), r"あみへる？ \C[2]はい\C[0]");
        assert!(check_final(ruby, r"Ah, see? \C[2]Yes\C[0]", "rpgmaker", "preserve", &[]).is_empty());
    }

    #[test]
    fn punctuation_and_titles() {
        assert_eq!(normalize_punctuation("「Hello」、world。"), "\"Hello\", world.");
        assert_eq!(normalize_punctuation("Plain."), "Plain.");
        assert_eq!(
            space_after_name_codes(r"\P[1]swung. \N[2]'s \SET[11]Select \P[3] ok \C[2]red"),
            r"\P[1] swung. \N[2]'s \SET[11] Select \P[3] ok \C[2]red"
        );
        let glued =
            |t: &str| check_final("%1は逃げた", t, "rpgmaker", "preserve", &[]).iter().any(|p| p.starts_with(GLUED));
        assert!(glued("%1fled!") && !glued("%1 fled!") && !glued("%1's turn ended") && !glued("%1st place"));
        let speaker = |t: &str| check_final(r"\N[1]「行くぞ」", t, "rpgmaker", "reflow", &[]);
        assert!(speaker(r#"\N[1]"Let's go!""#).iter().any(|p| p.starts_with(GLUED)));
        assert!(speaker(r#"\N[1]: "Let's go!""#).is_empty());
        assert_eq!(clean_title("【製品版：Hero Quest】"), "Hero Quest");
        assert_eq!(clean_title("Game (TAB: hide UI)"), "Game");
        assert_eq!(clean_title("勇者の冒険  Shift+矢印キー:ダッシュ"), "勇者の冒険");
        assert_eq!(detect_source_language(["你好世界".repeat(60).as_str()]), "Chinese");
    }
}
