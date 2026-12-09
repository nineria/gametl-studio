//! YU-RIS games with the ERIS novel system (gametl/adapters/yuris/__init__.py, images.inventory_images): story text
//! (`WORD _ WORD` runs, the speaker's name key kept in front of its mark), choices, speaker names, dialogs and menus
//! in the compiled scripts. The English is one new `updateN.ypf` the engine mounts over its own archives; messages are
//! wrapped to ERIS's pixel widths, the message font becomes MS Gothic, and the Extra menu can show everything as seen.
use super::ybn::{self, Command, STRING, Script};
use super::ypf::{self, Storages};
use super::{ApplyResult, GameType, Opts};
use crate::project::model::{Issue, Report, TextUnit, preview, scope};
use crate::store::str_of;
use crate::text::wrap::{Measurer, wrap};
use crate::text::{check_final, has_japanese};
use fancy_regex::Regex as FRegex;
use indexmap::IndexMap;
use regex::Regex;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

const GRAMMAR: &str = "yuris";
const NEWLINE: [u8; 2] = [0xef, 0xf0];
const MARKS: &[&str] = &["「", "『", "（", "　"];
const FONT: f64 = 38.0;
const SPACING: f64 = 1.0;
const BOX_WIDTH: i64 = 1412;
const BOX_LINES: usize = 4;
static RUBY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"≪([^／≫\n]*)／[^≫\n]*≫").unwrap());
static QUOTED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?s)^[\s\x1c-\x1f]*["“”][\s\x1c-\x1f]*(.*?)[\s\x1c-\x1f]*["“”][\s\x1c-\x1f]*\z"#).unwrap()
});
static GALLERY_FLAG_SET: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^es\.\w+MODE\.(?:CG\.)?FLAG\.SET\n?\z").unwrap());
static NAME_SUFFIX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"name(\n?)\z").unwrap());
static SCRIPT_NO: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"yst(\d+)\.ybn\n?\z").unwrap());
static CODES: LazyLock<FRegex> =
    LazyLock::new(|| crate::text::re(crate::text::GRAMMARS[GRAMMAR].as_deref().expect("yuris codes")));
const FIXED_FONT: &str = "MS Gothic";
const JP_FONTS: &[&str] = &[
    "ＭＳ 明朝",
    "ＭＳ ゴシック",
    "ＭＳ Ｐ明朝",
    "ＭＳ Ｐゴシック",
    "ＭＳ ＵＩ Gothic",
    "MS Mincho",
    "MS Gothic",
    "游明朝",
    "游ゴシック",
    "メイリオ",
    "Meiryo",
    "Yu Mincho",
    "Yu Gothic",
];
const DEBUG: &[&str] = &["es._mes", "es.MakeLog2", "es.DBG.STR.LNO.DEF", "es.DBG.STR.GNO.DEF", "WINDOW"];
const MARK_TEXT: &str = "English made with GameTL Studio. Delete this archive to go back to Japanese.\r\n";

/// The window caption: the last field of `yscfg.ybn` (uint16 length + Shift-JIS).
fn cfg_title(cfg: &[u8]) -> String {
    for p in (16..=cfg.len().saturating_sub(3)).rev() {
        let n = u16::from_le_bytes([cfg[p], cfg[p + 1]]) as usize;
        if p + 2 + n == cfg.len() && n != 0 {
            return super::kirikiri::cp932(&cfg[p + 2..]).unwrap_or_default();
        }
    }
    String::new()
}

/// files.patch_name: game-relative path of GameTL's update archive: its existing one, else the next number after the
/// game's update archives, next to the script archive. None when update9.ypf is taken.
fn patch_name(root: &Path, st: &ypf::Storages) -> Option<String> {
    static UPDATE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^update([1-9])\.ypf$").unwrap());
    let rel_of = |p: &Path| p.strip_prefix(root).map_or(String::new(), |r| r.to_string_lossy().replace('\\', "/"));
    let mut updates = Vec::new();
    fn walk(d: &Path, found: &mut Vec<PathBuf>) {
        for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(&p, found);
            } else if p.file_name().is_some_and(|n| n.to_string_lossy().to_lowercase().starts_with("update")) {
                found.push(p);
            }
        }
    }
    walk(root, &mut updates);
    super::rmgame::sort_paths(&mut updates);
    for p in &updates {
        let name = super::rmgame::file_name(p);
        if UPDATE.is_match(&name) && ypf::Archive::open(p).is_ok_and(|a| a.entries.contains_key(ypf::MARK)) {
            return Some(rel_of(p));
        }
    }
    let number = |a: &ypf::Archive| -> Option<u32> {
        let name = super::rmgame::file_name(&a.path);
        UPDATE.captures(&name).and_then(|c| c[1].parse().ok())
    };
    let n = st.archives.iter().filter_map(number).max().unwrap_or(0) + 1;
    if n > 9 {
        return None;
    }
    let folder = match st.table.get("ysbin\\ysc.ybn") {
        Some((i, _)) => st.archives[*i].path.parent().map_or(String::new(), rel_of),
        None => "pac".to_string(),
    };
    Some(if folder.is_empty() { format!("update{n}.ypf") } else { format!("{folder}/update{n}.ypf") })
}

fn close_of(mark: &str) -> &'static str {
    match mark {
        "「" => "」",
        "『" => "』",
        "（" => "）",
        _ => "",
    }
}

/// Commands (or GOSUB labels) whose strings are shown: (scope, kind, sure).
fn shown(label: &str) -> Option<(&'static str, &'static str, bool)> {
    Some(match label {
        "ES.SEL.SET" => (scope::CHOICES, "choice", true),
        "es.CHAR.NAME" => (scope::DIALOGUE, "speaker", true),
        "es.DATE.WEEK.SET" => (scope::UI, "weekday", true),
        "es.DIALOG.YESNO.SET" | "es.DIALOG.SET" | "DIALOG" => (scope::UI, "dialog", true),
        "MENU" => (scope::UI, "window-menu", true),
        "es.LOG.WRITE" | "es.MakeLog" => (scope::UI, "backlog", false),
        "es.FONT.DRAW.SET" => (scope::UI, "sample-text", false),
        _ => return None,
    })
}

fn picture_name(pic: &str) -> Option<&'static str> {
    Some(match pic {
        "haha" => "Mother",
        "titi" | "chichi" => "Father",
        "mama" => "Mom",
        "papa" => "Dad",
        "hatena" => "???",
        _ => return None,
    })
}

/// ERIS's widths: a one-byte character is half the font size, a two-byte one the font size, each plus the spacing.
fn eris_width(s: &str) -> f64 {
    thread_local! {
        static CELL: std::cell::RefCell<HashMap<char, f64>> = std::cell::RefCell::new(HashMap::new());
    }
    CELL.with_borrow_mut(|cell| {
        s.chars()
            .map(|c| {
                *cell.entry(c).or_insert_with(|| {
                    (if super::wolffmt::encode(&c.to_string(), false).len() > 2 { FONT } else { 19.0 }) + SPACING
                })
            })
            .sum()
    })
}

fn measurer() -> Measurer<'static> {
    Measurer { codes: Some(&CODES), text_width: &eris_width, code_width: &|_| FONT + SPACING }
}

/// English as Shift-JIS bytes; a backslash would start a YU-RIS escape, so it becomes the full-width one.
fn storable(text: &str) -> Vec<u8> {
    let mut b = super::wolffmt::encode(&text.replace('\\', "＼"), false);
    b.pop();
    b
}

/// The two bytes a `_` command prints when its expression is `$c[a] + $c[b]`.
fn control(raw: &[u8]) -> Option<[u8; 2]> {
    let t = ybn::tokens(raw).ok()?;
    if t.iter().map(|(op, _)| *op).ne(b"VW)VW)+".iter().copied()) {
        return None;
    }
    Some([t[1].1.first().copied().unwrap_or(0), t[4].1.first().copied().unwrap_or(0)])
}

fn empty() -> Vec<u8> {
    ybn::join_tokens(&[(STRING, b"\"\"".to_vec())])
}

fn lit(payload: &[u8]) -> Option<String> {
    ybn::literal(payload).ok().flatten()
}

/// Python's str.capitalize for a name picture.
fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c.as_str().to_lowercase().chars()).collect(),
        None => String::new(),
    }
}

// ---------------------------------------------------------------------- the scripts in the untouched copy
struct Scripts {
    cmds: Vec<Command>,
    sources: HashMap<u32, String>,
    scripts: IndexMap<String, Script>,
}

fn script_files(base: &Path) -> Vec<(String, PathBuf)> {
    let dir = base.join("ysbin");
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| {
            let l = if cfg!(windows) { n.to_lowercase() } else { n.clone() };
            l.starts_with("yst0") && l.ends_with(".ybn")
        })
        .collect();
    if cfg!(windows) {
        names.sort_by_key(|n| n.to_lowercase());
    } else {
        names.sort();
    }
    names.into_iter().map(|n| (format!("ysbin/{n}"), dir.join(&n))).collect()
}

impl Scripts {
    fn open(base: &Path) -> Result<Scripts, ybn::Error> {
        let read = |p: &Path| std::fs::read(p).map_err(|_| ybn::Error::Unreadable);
        let cmds = ybn::commands(&read(&base.join("ysbin/ysc.ybn"))?)?;
        let lst = base.join("ysbin/yst_list.ybn");
        let sources = if lst.is_file() { ybn::script_list(&read(&lst)?)? } else { HashMap::new() };
        let mut scripts = IndexMap::new();
        for (rel, path) in script_files(base) {
            let s = Script::parse(&read(&path)?, &cmds)?;
            scripts.insert(rel, s);
        }
        Ok(Scripts { cmds, sources, scripts })
    }

    fn name(&self, s: &Script, i: usize) -> &str {
        s.name(&self.cmds, i)
    }

    fn source_name(&self, rel: &str) -> String {
        let name = SCRIPT_NO
            .captures(rel)
            .and_then(|c| c[1].parse::<u32>().ok())
            .and_then(|n| self.sources.get(&n).cloned())
            .unwrap_or_default()
            .replace('\\', "/");
        let after = match name.split_once("novel/script/") {
            Some((_, b)) => b.to_string(),
            None => name,
        };
        if after.is_empty() {
            let file = rel.rsplit('/').next().unwrap_or(rel);
            match file.rfind('.') {
                Some(i) if i > 0 => file[..i].to_string(),
                _ => file.to_string(),
            }
        } else {
            after
        }
    }

    /// The command name, or the label a GOSUB calls.
    fn label(&self, s: &Script, i: usize) -> String {
        let nm = self.name(s, i);
        if nm == "GOSUB" && !s.instrs[i].args.is_empty() {
            let Ok(t) = ybn::tokens(s.value(i, 0)) else { return nm.into() };
            if let Some((op, p)) = t.first()
                && *op == STRING
            {
                return lit(p).filter(|x| !x.is_empty()).unwrap_or_else(|| nm.into());
            }
        }
        nm.into()
    }

    /// WORD lines joined by line breaks: (words, breaks, end).
    fn group(&self, s: &Script, first: usize) -> (Vec<usize>, Vec<usize>, usize) {
        let (mut words, mut breaks) = (vec![first], Vec::new());
        let mut i = first + 1;
        while i + 1 < s.instrs.len()
            && self.name(s, i) == "_"
            && !s.instrs[i].args.is_empty()
            && control(s.value(i, 0)) == Some(NEWLINE)
            && self.name(s, i + 1) == "WORD"
        {
            breaks.push(i);
            words.push(i + 1);
            i += 2;
        }
        (words, breaks, i)
    }

    fn word(&self, s: &Script, k: usize) -> String {
        super::kirikiri::cp932(s.value(k, 0)).unwrap_or_default()
    }

    /// Name keys → the name a reader would know, and the marks.
    fn speakers(&self) -> (IndexMap<String, String>, Vec<String>) {
        let (mut names, mut marks) = (IndexMap::new(), Vec::new());
        for s in self.scripts.values() {
            for i in 0..s.instrs.len() {
                let lab = self.label(s, i);
                if lab != "es.CHAR.NAME" && lab != "es.CHAR.NAME.MARK.SET" {
                    continue;
                }
                let mut vals: HashMap<String, String> = HashMap::new();
                for j in 0..s.instrs[i].args.len() {
                    let Ok(t) = ybn::tokens(s.value(i, j)) else { continue };
                    if t.len() == 1 && t[0].0 == STRING {
                        vals.insert(s.arg_name(&self.cmds, i, j), lit(&t[0].1).unwrap_or_default());
                    }
                }
                let pstr = vals.get("PSTR").cloned().unwrap_or_default();
                if lab == "es.CHAR.NAME.MARK.SET" && !pstr.is_empty() {
                    marks.push(pstr);
                } else if lab == "es.CHAR.NAME" && !pstr.is_empty() {
                    let shown = vals
                        .get("PSTR2")
                        .map(|x| x.trim_matches(|c| matches!(c, '【' | '】' | '　' | ' ')).to_string())
                        .unwrap_or_default();
                    let pic = crate::pystr::strip(&NAME_SUFFIX.replace(vals.get("PSTR3").map_or("", |x| x), "$1"))
                        .to_string();
                    let known = picture_name(&pic.to_lowercase()).map(String::from).unwrap_or_else(|| capitalize(&pic));
                    let name = if !shown.is_empty() {
                        shown
                    } else if !known.is_empty() {
                        known
                    } else {
                        pstr.clone()
                    };
                    names.insert(pstr, name);
                }
            }
        }
        if marks.is_empty() {
            marks = MARKS.iter().map(|m| m.to_string()).collect();
        }
        (names, marks)
    }
}

pub(super) fn split_speaker<'a>(
    text: &'a str,
    names: &IndexMap<String, String>,
    marks: &[String],
) -> (String, String, &'a str) {
    let mut keys: Vec<&String> = names.keys().collect();
    keys.sort_by_key(|k| std::cmp::Reverse(k.chars().count()));
    for key in keys {
        for mark in marks {
            if let Some(rest) = text.strip_prefix(&format!("{key}{mark}")) {
                return (key.clone(), mark.clone(), rest);
            }
        }
    }
    (String::new(), String::new(), text)
}

/// The lines ERIS will show (mark and closing bracket included), wrapped at word boundaries to the box.
fn layout(text: &str, mark: &str, close: &str) -> Vec<String> {
    let mut text = text.to_string();
    if !close_of(mark).is_empty()
        && let Some(c) = QUOTED.captures(&text)
        && text.chars().filter(|ch| matches!(ch, '"' | '“' | '”')).count() == 2
    {
        text = c[1].to_string();
    }
    // wrap joins the lines around line breaks; the mark and the closing bracket hold none
    let joined = crate::pystr::strip(&text);
    wrap(&format!("{mark}{joined}{close}"), &measurer(), (BOX_WIDTH as f64) - SPACING)
}

fn final_short(u: &TextUnit, text: &str) -> String {
    let t = text.split(crate::pystr::is_space).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ");
    let w: Vec<char> = u.locator.get("wrap").and_then(Value::as_str).unwrap_or("").chars().collect();
    if w.len() >= 2 { format!("{}{t}{}", w[0], w[1]) } else { t }
}

type Edits = IndexMap<String, IndexMap<(usize, usize), Vec<u8>>>;
/// (instruction, argument) → token number → new string
type Literals = IndexMap<(usize, usize), IndexMap<usize, Vec<u8>>>;

fn message_edits(u: &TextUnit, text: &str) -> IndexMap<(usize, usize), Vec<u8>> {
    let loc = &u.locator;
    let ints = |k: &str| -> Vec<usize> {
        loc.get(k)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_u64)
            .map(|x| x as usize)
            .collect()
    };
    let (words, breaks) = (ints("words"), ints("breaks"));
    let mut lines: Vec<Vec<u8>> =
        layout(text, str_of(loc, "mark"), str_of(loc, "close")).iter().map(|x| storable(x)).collect();
    if !str_of(loc, "key").is_empty() {
        let mut first = storable(str_of(loc, "key"));
        first.extend(&lines[0]);
        lines[0] = first;
    }
    let mut edits = IndexMap::new();
    let n = words.len();
    for (k, w) in words.iter().enumerate() {
        let v = if k < n - 1 {
            lines.get(k).cloned().unwrap_or_default()
        } else if k < lines.len() {
            lines[k..].join(&NEWLINE[..])
        } else {
            Vec::new()
        };
        edits.insert((*w, 0), v);
    }
    for (k, b) in breaks.iter().enumerate() {
        if k + 1 >= lines.len() {
            edits.insert((*b, 0), empty());
        }
    }
    edits
}

fn entry<'a>(out: &'a mut Edits, rel: &str) -> &'a mut IndexMap<(usize, usize), Vec<u8>> {
    out.entry(rel.to_string()).or_default()
}

/// script → {(instruction, argument): new resource bytes}, and skipped units.
fn edits(sc: &Scripts, units: &[TextUnit], tr: &HashMap<String, String>) -> (Edits, Vec<(String, String)>) {
    let mut out: Edits = IndexMap::new();
    let mut strings: IndexMap<String, Literals> = IndexMap::new();
    let mut skipped = Vec::new();
    for u in units {
        let Some(t) = tr.get(&u.uid) else { continue };
        if u.classification == "internal" || !u.locator.is_object() {
            continue;
        }
        let Some(s) = sc.scripts.get(&u.file) else {
            skipped.push((u.uid.clone(), "the script is missing".into()));
            continue;
        };
        let at = |k: &str| u.locator.get(k).and_then(Value::as_u64).unwrap_or(u64::MAX) as usize;
        if u.kind == "message" {
            let words = u.locator.get("words").and_then(Value::as_array).cloned().unwrap_or_default();
            if words.iter().any(|k| {
                let k = k.as_u64().unwrap_or(u64::MAX) as usize;
                k >= s.instrs.len() || sc.name(s, k) != "WORD"
            }) {
                skipped.push((u.uid.clone(), "the text is no longer where it was".into()));
                continue;
            }
            entry(&mut out, &u.file).extend(message_edits(u, t));
        } else {
            let (i, j) = (at("i"), at("j"));
            if i >= s.instrs.len() || j >= s.instrs[i].args.len() {
                skipped.push((u.uid.clone(), "the text is no longer where it was".into()));
                continue;
            }
            strings
                .entry(u.file.clone())
                .or_default()
                .entry((i, j))
                .or_default()
                .insert(at("t"), storable(&final_short(u, t)));
        }
    }
    for (rel, args) in strings {
        let s = &sc.scripts[&rel];
        for ((i, j), new) in args {
            let Ok(mut toks) = ybn::tokens(s.value(i, j)) else { continue };
            for (t, raw) in new {
                let Some((op, payload)) = toks.get(t).cloned() else { continue };
                let q = payload.first().copied();
                let raw = match q {
                    Some(b'"') => replace_byte(&raw, b'"', &[0x81, 0x68]),
                    Some(b'\'') => replace_byte(&raw, b'\'', &[0x81, 0x66]),
                    _ => raw,
                };
                toks[t] = (op, ybn::quote(&raw, &payload));
            }
            entry(&mut out, &rel).insert((i, j), ybn::join_tokens(&toks));
        }
    }
    if !out.is_empty() {
        for (rel, e) in font_edits(sc) {
            let o = entry(&mut out, &rel);
            for (k, v) in e {
                o.entry(k).or_insert(v);
            }
        }
    }
    (out, skipped)
}

fn replace_byte(raw: &[u8], b: u8, with: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    for x in raw {
        if *x == b {
            out.extend_from_slice(with);
        } else {
            out.push(*x);
        }
    }
    out
}

fn all_edits(
    sc: &Scripts,
    units: &[TextUnit],
    tr: &HashMap<String, String>,
    st: Option<&Storages>,
    opts: &Opts,
) -> (Edits, Vec<(String, String)>) {
    let (mut out, skipped) = edits(sc, units, tr);
    if opts.engine.get("unlock_gallery").is_some_and(crate::library::truthy) {
        for (rel, e) in gallery_edits(sc, st) {
            let o = entry(&mut out, &rel);
            for (k, v) in e {
                o.entry(k).or_insert(v);
            }
        }
    }
    (out, skipped)
}

/// Every CG, replay, movie and song shown as seen: each read of a seen list gets `> -1` appended.
fn gallery_edits(sc: &Scripts, st: Option<&Storages>) -> Edits {
    let Some(table) = st.and_then(|st| st.read("ysbin/ysl.ybn").ok()).and_then(|b| ybn::labels(&b).ok()) else {
        return IndexMap::new();
    };
    let mut seen: HashSet<Vec<u8>> = HashSet::new();
    for (name, (n, ip)) in &table {
        let rel = format!("ysbin/yst{n:05}.ybn");
        let Some(s) = sc.scripts.get(&rel).filter(|_| GALLERY_FLAG_SET.is_match(name)) else { continue };
        for i in *ip as usize..(*ip as usize + 50).min(s.instrs.len()) {
            if sc.name(s, i) == "RETURN" {
                break;
            }
            if sc.name(s, i) == "LET" && s.instrs[i].args.len() == 2 {
                let (Ok(target), Ok(value)) = (ybn::tokens(s.value(i, 0)), ybn::tokens(s.value(i, 1))) else {
                    continue;
                };
                if target.first().is_some_and(|t| t.0 == b'V')
                    && value.len() == 1
                    && b"BWIL".contains(&value[0].0)
                    && signed(&value[0].1) == 1
                {
                    seen.insert(target[0].1.clone());
                }
            }
        }
    }
    if seen.is_empty() {
        return IndexMap::new();
    }
    let mut out: Edits = IndexMap::new();
    for (rel, s) in &sc.scripts {
        for (i, ins) in s.instrs.iter().enumerate() {
            for j in 0..ins.args.len() {
                if s.is_jump(&sc.cmds, i, j) || (j == 0 && matches!(sc.name(s, i), "LET" | "S_INT" | "G_INT" | "INT")) {
                    continue;
                }
                let Ok(toks) = ybn::tokens(s.value(i, j)) else { continue };
                if !toks.iter().any(|(op, p)| *op == b'V' && seen.contains(p)) {
                    continue;
                }
                let (mut new, mut open) = (Vec::new(), Vec::new());
                for (op, p) in toks {
                    let is_seen = op == b'V' && seen.contains(&p);
                    new.push((op, p));
                    if op == b'V' || op == b'v' {
                        open.push(is_seen);
                    } else if op == b')' && open.pop() == Some(true) {
                        new.extend([(b'B', vec![1u8]), (b'R', vec![]), (b'>', vec![])]);
                    }
                }
                entry(&mut out, rel).insert((i, j), ybn::join_tokens(&new));
            }
        }
    }
    out
}

fn signed(b: &[u8]) -> i128 {
    if b.is_empty() {
        return 0;
    }
    let mut v: i128 = 0;
    for (k, x) in b.iter().enumerate().take(15) {
        v |= (*x as i128) << (8 * k);
    }
    if b.len() <= 15 && b[b.len() - 1] & 0x80 != 0 {
        v -= 1i128 << (8 * b.len());
    }
    v
}

/// Text shown in MS Gothic: the default font variable, and every FONT NAME of one of these variables.
fn font_edits(sc: &Scripts) -> Edits {
    let mut lets = Vec::new();
    for (rel, s) in &sc.scripts {
        for (i, ins) in s.instrs.iter().enumerate() {
            if sc.name(s, i) == "LET" && ins.args.len() == 2 {
                lets.push((rel, i, s.value(i, 0).to_vec(), s.value(i, 1).to_vec()));
            }
        }
    }
    let fixed = ybn::join_tokens(&[(STRING, format!("\"{FIXED_FONT}\"").into_bytes())]);
    let mut out: Edits = IndexMap::new();
    let mut fonts: HashSet<Vec<u8>> = HashSet::new();
    for (rel, i, target, value) in &lets {
        let Ok(t) = ybn::tokens(value) else { continue };
        if t.len() == 1 && t[0].0 == STRING && lit(&t[0].1).is_some_and(|x| JP_FONTS.contains(&x.as_str())) {
            fonts.insert(target.clone());
            if *value != fixed {
                entry(&mut out, rel).insert((*i, 1), fixed.clone());
            }
        }
    }
    if fonts.is_empty() {
        return IndexMap::new();
    }
    let more: Vec<Vec<u8>> = lets.iter().filter(|l| fonts.contains(&l.3)).map(|l| l.2.clone()).collect();
    fonts.extend(more);
    for (rel, s) in &sc.scripts {
        for (i, ins) in s.instrs.iter().enumerate() {
            if sc.name(s, i) != "FONT" {
                continue;
            }
            for j in 0..ins.args.len() {
                if s.arg_name(&sc.cmds, i, j) == "NAME" && fonts.contains(s.value(i, j)) {
                    entry(&mut out, rel).insert((i, j), fixed.clone());
                }
            }
        }
    }
    out
}

// ---------------------------------------------------------------------- pictures (images.inventory_images)
const IMAGE_EXT: &[&str] = &[".png", ".jpg", ".jpeg", ".bmp"];
const FOLDERS: &[(&str, &str, i64)] = &[
    ("title", "title screen", 1),
    ("config", "settings screen", 2),
    ("confirm", "confirmation dialog", 2),
    ("menu", "game menu", 2),
    ("select", "choice buttons", 2),
    ("name", "speaker name plate", 2),
    ("saveload", "save / load screen", 3),
    ("backlog", "backlog screen", 3),
    ("extra", "extra / gallery screen", 3),
    ("main", "message window and buttons", 3),
    ("mapsel", "map selection", 3),
    ("date", "date display", 4),
    ("", "interface picture", 4),
];
static SKIP: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^cgsys/(?:debug|backlog/num|main\d?/(?:count|gaiji|texticon\w*|autoicon|skipicon))/").unwrap()
});
static PLAIN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|_)(?:black|white|mask|bar|gauge|slider|frame|cursor|arrow)(?:_|\.|\d|\n?\z)").unwrap()
});

fn inventory_images(st: &Storages) -> Vec<Value> {
    let mut names: Vec<String> = st
        .table
        .values()
        .map(|(_, n)| n.replace('\\', "/"))
        .filter(|n| IMAGE_EXT.iter().any(|e| n.to_lowercase().ends_with(e)))
        .collect();
    names.sort();
    let mut out: Vec<(i64, String, Value)> = Vec::new();
    for rel in names {
        let low = rel.to_lowercase();
        if !low.starts_with("cgsys/") || SKIP.is_match(&low) {
            continue;
        }
        let sub = &low["cgsys/".len()..];
        let (_, reason, mut prio) = *FOLDERS.iter().find(|(f, _, _)| sub.starts_with(f)).unwrap();
        if PLAIN.is_match(rel.rsplit('/').next().unwrap_or(&rel)) {
            prio = prio.max(5);
        }
        out.push((prio, rel.clone(), json!({"path": rel, "reason": reason, "reachable": true, "priority": prio})));
    }
    out.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
    out.into_iter().map(|(_, _, v)| v).collect()
}

// ---------------------------------------------------------------------- the game type
fn detail<'a>(det: &'a Value, k: &str) -> Option<&'a Value> {
    det.get("details").and_then(|d| d.get(k)).filter(|v| !v.is_null())
}

fn patch_of(det: &Value) -> Option<String> {
    detail(det, "patch").and_then(Value::as_str).filter(|s| !s.is_empty()).map(String::from)
}

fn scripts(baseline: &Path) -> Result<Scripts, String> {
    Scripts::open(baseline).map_err(|e| match e {
        ybn::Error::Ybn(m) => m,
        ybn::Error::Unreadable => "GameTL can't read these scripts (an unusual or damaged YU-RIS script file)".into(),
    })
}

pub struct Yuris;

impl GameType for Yuris {
    fn writes_pictures(&self) -> bool {
        true
    }

    fn picture_reader(&self, _baseline: &Path, source: &Path, _det: &Value) -> Option<super::PictureReader> {
        let st = ypf::Storages::of(source).ok();
        let source = source.to_path_buf();
        Some(Box::new(move |rel| {
            let f = source.join(rel);
            if f.is_file() { std::fs::read(f).ok() } else { st.as_ref()?.read(rel).ok() }
        }))
    }

    fn install_notes(&self, det: &Value, _applied: &[(String, String)]) -> Vec<String> {
        let patch = det
            .pointer("/details/patch")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("pac/update1.ypf");
        vec![format!(
            "Put {patch} into the game folder. The game loads it over its own archives; delete it to go back to Japanese."
        )]
    }

    fn detect(&self, path: &Path) -> Result<Option<Value>, String> {
        let root = super::game_root(path);
        if !root.is_dir() {
            return Ok(None);
        }
        let in_sub = std::fs::read_dir(&root)
            .into_iter()
            .flatten()
            .flatten()
            .any(|e| e.path().is_dir() && !super::rmgame::glob(&e.path(), "ypf").is_empty());
        if super::rmgame::glob(&root, "ypf").is_empty() && !in_sub {
            return Ok(None);
        }
        let py = || super::CANT_READ.to_string();
        let st = ypf::Storages::of(&root).map_err(|_| py())?;
        let Some((i, _)) = st.table.get("ysbin\\ysc.ybn") else { return Ok(None) };
        let arc = st.archives[*i].path.clone();
        let rel = arc.strip_prefix(&root).map_err(|_| py())?.to_string_lossy().replace('\\', "/");
        let head = std::fs::read(&arc).map_err(|_| py())?;
        let version = u32::from_le_bytes(head.get(4..8).ok_or_else(py)?.try_into().map_err(|_| py())?);
        let patch = patch_name(&root, &st);
        let details =
            json!({"exe": super::first_exe(&root), "archive": rel, "archive_version": version, "patch": patch});
        ybn::commands(&st.read("ysbin/ysc.ybn").map_err(|_| py())?).map_err(|_| py())?;
        let mut title = String::new();
        if st.table.contains_key("ysbin\\yscfg.ybn") {
            title = cfg_title(&st.read("ysbin/yscfg.ybn").map_err(|_| py())?);
        }
        let warnings = if patch.is_some() {
            Vec::new()
        } else {
            vec![
                "This game already uses update1.ypf … update9.ypf; GameTL has no archive number left for the English."
                    .to_string(),
            ]
        };
        let name = super::rmgame::file_name(&root);
        let shown = if title.is_empty() { name.as_str() } else { title.as_str() };
        Ok(Some(super::detected("yuris", "YU-RIS", &format!("archive {version}"), 0.9, "", shown, details, warnings)))
    }

    fn baseline_reader<'a>(&self, game: &'a Path, _det: &'a Value) -> super::FileReader<'a> {
        let st = ypf::Storages::of(game).ok();
        Box::new(move |rel| st.as_ref()?.read(rel).ok())
    }

    fn baseline_files(&self, game: &Path, _det: &Value) -> Result<Vec<(String, String)>, String> {
        let st = Storages::of(game).map_err(|_| "the game's archives can't be read".to_string())?;
        Ok(st
            .table
            .iter()
            .filter(|(k, _)| {
                k.ends_with(".ybn")
                    && (k.starts_with("ysbin\\yst0") || *k == "ysbin\\ysc.ybn" || *k == "ysbin\\yst_list.ybn")
            })
            .map(|(_, (_, n))| (n.replace('\\', "/"), "script".to_string()))
            .collect())
    }

    fn extract(&self, baseline: &Path, _det: &Value, _opts: &Opts) -> Result<Vec<TextUnit>, String> {
        let sc = scripts(baseline)?;
        let (names, marks) = sc.speakers();
        let mut units: Vec<TextUnit> = Vec::new();
        for (rel, s) in &sc.scripts {
            let place = sc.source_name(rel);
            let (mut i, mut speaker, mut before, mut start) = (0, String::new(), String::new(), true);
            while i < s.instrs.len() {
                let nm = sc.name(s, i);
                if nm == "RETURNCODE" {
                    speaker.clear();
                    start = true;
                }
                if nm == "WORD" {
                    let (words, breaks, end) = sc.group(s, i);
                    let lines0: Vec<String> = words.iter().map(|k| sc.word(s, *k)).collect();
                    let (key, mark, rest) = if start {
                        split_speaker(&lines0[0], &names, &marks)
                    } else {
                        (String::new(), String::new(), lines0[0].as_str())
                    };
                    start = false;
                    if !key.is_empty() {
                        speaker = names[&key].clone();
                    }
                    let mut lines: Vec<String> =
                        std::iter::once(rest.to_string()).chain(lines0[1..].iter().cloned()).collect();
                    let mut close = close_of(&mark);
                    let last = lines.last_mut().unwrap();
                    if !close.is_empty() && last.ends_with(close) {
                        last.truncate(last.len() - close.len());
                    } else {
                        close = "";
                    }
                    let text = RUBY.replace_all(&lines.join("\n"), "$1").into_owned();
                    if has_japanese(&text) {
                        let loc = json!({"words": words, "breaks": breaks, "key": key, "mark": mark, "close": close});
                        let mut u =
                            TextUnit::new(format!("{rel}#{i}"), scope::DIALOGUE, "message", rel, loc, text.clone());
                        u.speaker = speaker.clone();
                        u.context = format!("{place} line {}", s.line(i));
                        if !before.is_empty() {
                            u.context.push_str(&format!(" — before: {}", before.chars().take(60).collect::<String>()));
                        }
                        u.grammar = GRAMMAR.into();
                        u.line_policy = "reflow".into();
                        u.max_width = Some(BOX_WIDTH);
                        u.max_lines = Some(BOX_LINES as i64);
                        u.order = units.len() as i64;
                        units.push(u);
                        before = text.replace('\n', " ");
                    }
                    i = end;
                    continue;
                }
                let order = units.len();
                units.extend(strings(&sc, s, rel, i, &place, order));
                i += 1;
            }
        }
        Ok(units)
    }

    fn inventory(&self, baseline: &Path, det: &Value, opts: &Opts) -> Result<Report, String> {
        let mut rep = Report::new();
        let units = self.extract(baseline, det, opts)?;
        for u in &units {
            rep.count(u);
            if u.classification == "uncertain" {
                let n = rep.uncertain.entry(u.scope.clone()).or_insert(Value::from(0));
                *n = Value::from(n.as_i64().unwrap_or(0) + 1);
            }
        }
        let sc = scripts(baseline)?;
        let debug: usize = sc
            .scripts
            .values()
            .map(|s| (0..s.instrs.len()).filter(|i| DEBUG.contains(&sc.label(s, *i).as_str())).count())
            .sum();
        if debug > 0 {
            let archive = detail(det, "archive").map(crate::pystr::str_value).unwrap_or_default();
            rep.unsupported.push(json!({"path": archive, "reason": format!(
                "{debug} error and debug messages of the engine's scripts are left in Japanese (players don't see them)")}));
        }
        if let Some(src) = &opts.source {
            let st = Storages::of(src).map_err(|_| "the game's archives can't be read".to_string())?;
            rep.images = inventory_images(&st);
        }
        rep.notes.push(Value::from(format!(
            "YU-RIS: {} texts, {} pictures. The English goes into a new {}; the game's archives are not changed.",
            units.len(),
            rep.images.len(),
            patch_of(det).unwrap_or_else(|| "update archive".into())
        )));
        Ok(rep)
    }

    fn apply(
        &self,
        baseline: &Path,
        work: &Path,
        units: &[TextUnit],
        tr: &HashMap<String, String>,
        opts: &Opts,
    ) -> Result<ApplyResult, String> {
        let mut res = ApplyResult::default();
        let sc = scripts(baseline)?;
        let st =
            opts.source.as_deref().map(Storages::of).transpose().map_err(|_| "the game's archives can't be read")?;
        let (edits, skipped) = all_edits(&sc, units, tr, st.as_ref(), opts);
        res.skipped = skipped;
        let mut out: IndexMap<String, Vec<u8>> = IndexMap::new();
        for (rel, e) in &edits {
            let name = st
                .as_ref()
                .and_then(|st| st.table.get(&ypf::key(rel)).map(|(_, n)| n.clone()))
                .unwrap_or_else(|| rel.replace('/', "\\"));
            let e: HashMap<(usize, usize), Vec<u8>> = e.iter().map(|(k, v)| (*k, v.clone())).collect();
            let bytes = sc.scripts[rel].write(&sc.cmds, &e).map_err(|e| format!("{e:?}"))?;
            out.insert(name, bytes);
        }
        if !opts.image_specs.is_empty() {
            let st = st.as_ref().ok_or(super::CANT_READ)?;
            let source = opts.source.as_deref().ok_or("the game folder is missing")?;
            let done = super::side_by_side(&opts.image_specs, super::cores(), |(rel, spec)| {
                let f = source.join(rel);
                let raw = if f.is_file() { std::fs::read(f).ok() } else { st.read(rel).ok() };
                crate::pictures::picture::apply_spec(&raw.ok_or(super::CANT_READ)?, spec)
            });
            for ((rel, _), one) in opts.image_specs.iter().zip(done) {
                let (data, problems) = one?;
                for p in problems {
                    let bad = ["outside", "dimensions", "size"].iter().any(|w| p.contains(w));
                    res.issues.push(Issue::new(if bad { "error" } else { "warning" }, "image", p).file(rel));
                }
                if let Some(data) = data {
                    let (_, name) = st.table.get(&ypf::key(rel)).ok_or(super::CANT_READ)?;
                    out.insert(name.clone(), data);
                }
            }
        }
        if out.is_empty() {
            return Ok(res);
        }
        let Some(patch) = patch_of(&opts.det) else {
            res.issues.push(Issue::new(
                "error",
                "structure",
                "update1.ypf … update9.ypf are all taken; the English has no archive to go into",
            ));
            return Ok(res);
        };
        out.insert(ypf::MARK.into(), MARK_TEXT.as_bytes().to_vec());
        let files: IndexMap<String, Vec<u8>> = out.into_iter().map(|(n, d)| (n.replace('\\', "/"), d)).collect();
        let ver = detail(&opts.det, "archive_version").and_then(Value::as_u64).filter(|v| *v != 0).unwrap_or(466);
        let target = work.join(&patch);
        if let Some(d) = target.parent() {
            std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
        }
        std::fs::write(&target, ypf::build(&files, ver as u32)).map_err(|e| e.to_string())?;
        res.changed.push((patch, "data".into()));
        Ok(res)
    }

    fn validate(
        &self,
        baseline: &Path,
        work: &Path,
        units: &[TextUnit],
        tr: &HashMap<String, String>,
        applied: &[(String, String)],
        opts: &mut Opts,
    ) -> Result<Vec<Issue>, String> {
        let mut issues = Vec::new();
        let m = measurer();
        let (mut translated, mut untranslated) = (0i64, 0i64);
        for u in units {
            if u.classification == "internal" || !u.selected {
                continue;
            }
            let Some(t) = tr.get(&u.uid) else {
                untranslated += 1;
                continue;
            };
            translated += 1;
            let fin = if u.kind == "message" { t.clone() } else { final_short(u, t) };
            let mut problems = check_final(&u.source, &fin, &u.grammar, &u.line_policy, &opts.keep_terms);
            if u.line_policy == "single" && crate::pystr::strip(&fin).contains('\n') {
                problems.push("this text can't have a line break".into());
            }
            for p in problems {
                let sev = if p.contains("control") || p.contains("blank") { "error" } else { "warning" };
                issues.push(Issue::new(sev, "translation", p).file(&u.file).uid(&u.uid).preview(preview(&fin, 80)));
            }
            if u.kind == "message" && u.locator.is_object() {
                let lines = layout(t, str_of(&u.locator, "mark"), str_of(&u.locator, "close"));
                if lines.len() > BOX_LINES {
                    issues.push(
                        Issue::new(
                            "info",
                            "layout",
                            format!("{} lines where the message box shows {BOX_LINES}", lines.len()),
                        )
                        .file(&u.file)
                        .uid(&u.uid)
                        .preview(preview(t, 80)),
                    );
                }
                if lines.iter().any(|x| m.width(x) > BOX_WIDTH as f64) {
                    issues.push(
                        Issue::new("warning", "layout", "a word is wider than the message box")
                            .file(&u.file)
                            .uid(&u.uid)
                            .preview(preview(t, 80)),
                    );
                }
            }
        }
        if let Some(patch) = patch_of(&opts.det)
            && applied.iter().any(|(r, _)| *r == patch)
        {
            issues.extend(check_written(baseline, work, &patch, units, tr, opts)?);
        }
        if untranslated > 0 {
            issues.push(Issue::new("warning", "untranslated", format!("{untranslated} texts are not translated yet")));
        }
        opts.audit_counts = json!({"translated": translated, "untranslated": untranslated});
        Ok(issues)
    }
}

/// The written archive read back: every script parses, keeps its instructions and holds the English.
fn check_written(
    baseline: &Path,
    work: &Path,
    patch: &str,
    units: &[TextUnit],
    tr: &HashMap<String, String>,
    opts: &Opts,
) -> Result<Vec<Issue>, String> {
    let a = match ypf::Archive::open(&work.join(patch)) {
        Ok(a) => a,
        Err(e) => {
            let why = match e {
                ypf::Error::Ypf(m) => m,
                ypf::Error::Unreadable => "unreadable file names".into(),
            };
            return Ok(vec![
                Issue::new("error", "structure", format!("the written archive can't be read: {why}")).file(patch),
            ]);
        }
    };
    let inside: HashMap<String, String> = a.entries.keys().map(|n| (n.to_lowercase(), n.clone())).collect();
    let sc = scripts(baseline)?;
    let st = opts.source.as_deref().and_then(|s| Storages::of(s).ok());
    let (edits, _) = all_edits(&sc, units, tr, st.as_ref(), opts);
    let mut issues = Vec::new();
    for (rel, e) in &edits {
        let k = ypf::key(rel);
        let parsed = match inside.get(&k) {
            None => Err(crate::pystr::repr(&k)),
            Some(n) => a.read(n).and_then(|b| {
                Script::parse(&b, &sc.cmds).map_err(|e| match e {
                    ybn::Error::Ybn(m) => m,
                    ybn::Error::Unreadable => "unreadable".into(),
                })
            }),
        };
        let new = match parsed {
            Ok(s) => s,
            Err(why) => {
                issues.push(
                    Issue::new("error", "structure", format!("the written script can't be read: {why}")).file(rel),
                );
                continue;
            }
        };
        let old = &sc.scripts[rel];
        if new.instrs.iter().map(|x| (x.op, x.args.len())).ne(old.instrs.iter().map(|x| (x.op, x.args.len()))) {
            issues.push(Issue::new("error", "structure", "the written script's commands differ").file(rel));
            continue;
        }
        let wrong = e.iter().filter(|((i, j), v)| new.value(*i, *j) != v.as_slice()).count();
        if wrong > 0 {
            issues.push(
                Issue::new("error", "structure", format!("{wrong} texts didn't land in the written script")).file(rel),
            );
        }
    }
    for (rel, _) in &opts.image_specs {
        let Some(n) = inside.get(&ypf::key(rel)) else { continue };
        let source = opts.source.as_deref().ok_or("the game folder is missing")?;
        let f = source.join(rel);
        let old_raw = if f.is_file() { std::fs::read(f).ok() } else { st.as_ref().and_then(|s| s.read(rel).ok()) };
        let old = crate::pictures::picture::decode(&old_raw.ok_or(super::CANT_READ)?)?;
        let new = crate::pictures::picture::decode(&a.read(n).map_err(|_| super::CANT_READ.to_string())?)?;
        if (old.w, old.h) != (new.w, new.h) {
            let msg = format!("size {} differs from the original {}", new.size_text(), old.size_text());
            issues.push(Issue::new("error", "image", msg).file(rel));
        }
    }
    Ok(issues)
}

/// String literals with Japanese in the arguments of a command that shows them.
fn strings(sc: &Scripts, s: &Script, rel: &str, i: usize, place: &str, order: usize) -> Vec<TextUnit> {
    let lab = sc.label(s, i);
    let Some((sc_, kind, sure)) = shown(&lab) else { return Vec::new() };
    if ybn::JUMPS.contains(&sc.name(s, i)) {
        return Vec::new();
    }
    let mut out = Vec::new();
    for j in 0..s.instrs[i].args.len() {
        let an = s.arg_name(&sc.cmds, i, j);
        if s.is_jump(&sc.cmds, i, j)
            || (lab == "es.CHAR.NAME" && (an == "PSTR" || an == "PSTR3"))
            || (sc.name(s, i) == "GOSUB" && j == 0)
        {
            continue;
        }
        let Ok(toks) = ybn::tokens(s.value(i, j)) else { continue };
        for (t, (op, payload)) in toks.iter().enumerate() {
            let Some(mut text) = (if *op == STRING { lit(payload) } else { None }) else { continue };
            if text.is_empty() || !has_japanese(&text) {
                continue;
            }
            let mut wrap_ = "";
            if kind == "speaker" && text.starts_with('【') && text.ends_with('】') && text.chars().count() >= 2 {
                text = text['【'.len_utf8()..text.len() - '】'.len_utf8()].to_string();
                wrap_ = "【】";
            }
            let loc = json!({"i": i, "j": j, "t": t, "wrap": wrap_});
            let mut u = TextUnit::new(format!("{rel}#{i}:{j}:{t}"), sc_, kind, rel, loc, text);
            u.context = format!("{place} line {} ({lab} {an})", s.line(i));
            u.grammar = GRAMMAR.into();
            u.line_policy = "single".into();
            u.classification = if sure { "visible" } else { "uncertain" }.into();
            u.selected = sure;
            u.order = (order + out.len()) as i64;
            out.push(u);
        }
    }
    out
}
