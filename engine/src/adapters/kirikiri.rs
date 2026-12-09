//! KiriKiri 2 / Z games with KAG scenarios (gametl/adapters/kirikiri/__init__.py), in XP3 archives or a loose
//! `data` folder. The game finds a scenario by its file name across data.xp3 (or data/), the other archives beside it
//! and patch.xp3, patch2.xp3… (a later one wins); the English scenarios go into the next free patchN.xp3. Lines are
//! read and written with `ks` (the same syntax as TyranoScript); KAG tags are often macros with Japanese names whose
//! name/text/hint/caption/title values are text unless they name a game file.
use super::ks::{self, Piece};
use super::xp3::{self, Archive};
use super::{ApplyResult, CANT_READ, GameType, Opts, rel_stem};
use crate::project::model::{Issue, Report, TextUnit, preview, scope};
use crate::text::{check_final, has_japanese, has_japanese_prose};
use indexmap::IndexMap;
use regex::Regex;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::LazyLock;

const GRAMMAR: &str = "tyrano";
/// inside our patch archive: a later scan never takes our English as the original
const MARK: &str = "GameTL_English.txt";
static PATCH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^patch(\d*)\.xp3$").unwrap());
static TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[\[@]\s*([^\s\[\]=]+)").unwrap());
const TEXT_ATTRS: &[&str] = &["name", "text", "hint", "caption", "title"];
/// name= is the macro's id; ruby text= is a reading
const NOT_TEXT: &[&str] = &["macro", "erasemacro", "ruby"];
static TJS_STRING: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#""(?:[^"\\\n]|\\.)*"|'(?:[^'\\\n]|\\.)*'"#).unwrap());
static TJS_COMMENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)//[^\n]*|/\*.*?\*/").unwrap());
static ISCRIPT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?si)\[iscript\](.*?)\[endscript\]").unwrap());

/// What a KiriKiri text file holds.
pub enum Decoded {
    Text(String),
    /// scrambled (FE FE): not read
    Scrambled,
    /// bytes that aren't text in any of these encodings (a lone surrogate, bytes that aren't Shift-JIS)
    Unsure,
}

/// UTF-16LE or UTF-8 with a byte-order mark, UTF-8 without one, else Shift-JIS (Windows' cp932).
pub fn decode(raw: &[u8]) -> Decoded {
    if let Some(rest) = raw.strip_prefix(b"\xff\xfe") {
        let units: Vec<u16> = rest.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
        if rest.len() % 2 != 0 {
            return Decoded::Unsure;
        }
        return String::from_utf16(&units).map_or(Decoded::Unsure, Decoded::Text);
    }
    if let Some(rest) = raw.strip_prefix(b"\xef\xbb\xbf") {
        return std::str::from_utf8(rest).map_or(Decoded::Unsure, |s| Decoded::Text(s.into()));
    }
    if raw.starts_with(b"\xfe\xfe") {
        return Decoded::Scrambled;
    }
    if let Ok(s) = std::str::from_utf8(raw) {
        return Decoded::Text(s.into());
    }
    cp932(raw).map_or(Decoded::Unsure, Decoded::Text)
}

/// Shift-JIS as Python's cp932 decodes it (None when a byte isn't valid there).
pub fn cp932(raw: &[u8]) -> Option<String> {
    // Windows' cp932 reads the single bytes A0 and FD-FF as private-use characters; the WHATWG Shift_JIS decoder
    // refuses them, so they are taken out of the runs the decoder reads (never splitting a two-byte character)
    let run = |bytes: &[u8]| -> Option<String> {
        let (text, had_errors) = encoding_rs::SHIFT_JIS.decode_without_bom_handling(bytes);
        if had_errors { None } else { Some(text.into_owned()) }
    };
    let mut out = String::new();
    let (mut start, mut i) = (0, 0);
    while i < raw.len() {
        let b = raw[i];
        if matches!(b, 0x81..=0x9f | 0xe0..=0xfc) {
            i += 2; // a lead byte: its trail byte is part of the same character
            continue;
        }
        let single = match b {
            0xa0 => Some('\u{f8f0}'),
            0xfd => Some('\u{f8f1}'),
            0xfe => Some('\u{f8f2}'),
            0xff => Some('\u{f8f3}'),
            _ => None,
        };
        if let Some(c) = single {
            out.push_str(&run(&raw[start..i])?);
            out.push(c);
            start = i + 1;
        }
        i += 1;
    }
    out.push_str(&run(&raw[start.min(raw.len())..])?);
    Some(out)
}

fn text_of(raw: &[u8]) -> Option<String> {
    match decode(raw) {
        Decoded::Text(t) => Some(t),
        _ => None,
    }
}

/// Always UTF-16LE with a byte-order mark: every KiriKiri reads it, and it holds any English character.
pub fn encode(text: &str) -> Vec<u8> {
    let mut out = b"\xff\xfe".to_vec();
    out.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
    out
}

use super::rmgame::file_name as name_of;

/// The archives in the game folder, as `sorted(root.glob("*.xp3"))` lists them.
fn xp3_files(root: &Path) -> Vec<std::path::PathBuf> {
    let mut found: Vec<_> = std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && name_of(p).to_lowercase().ends_with(".xp3")
                && (cfg!(windows) || name_of(p).ends_with(".xp3"))
        })
        .collect();
    if cfg!(windows) {
        found.sort_by_key(|p| name_of(p).to_lowercase());
    } else {
        found.sort();
    }
    found
}

/// GameTL's own patch archive when one is installed, else the first free patch name.
fn next_patch(root: &Path) -> String {
    for p in super::rmgame::glob(root, "xp3") {
        let n = name_of(&p).to_lowercase();
        if n.starts_with("patch") && xp3::is_xp3(&p) && Archive::open(&p).is_ok_and(|a| a.entries.contains_key(MARK)) {
            return name_of(&p);
        }
    }
    let mut i = 1;
    while root.join(patch_name(i)).is_file() {
        i += 1;
    }
    patch_name(i)
}

fn patch_name(i: usize) -> String {
    if i > 1 { format!("patch{i}.xp3") } else { "patch.xp3".into() }
}

/// Mounted archives, lowest priority first: data.xp3, other archives, then patch.xp3, patch2.xp3… while they are
/// numbered without a gap. GameTL's own patch is left out.
fn archives(root: &Path) -> Vec<(String, Archive)> {
    let others: Vec<_> = xp3_files(root)
        .into_iter()
        .filter(|p| !PATCH.is_match(&name_of(p)) && name_of(p).to_lowercase() != "data.xp3")
        .collect();
    let mut found = Vec::new();
    if root.join("data.xp3").is_file() {
        found.push(root.join("data.xp3"));
    }
    found.extend(others);
    let mut i = 1;
    while root.join(patch_name(i)).is_file() {
        found.push(root.join(patch_name(i)));
        i += 1;
    }
    found
        .into_iter()
        .filter(|p| xp3::is_xp3(p))
        .filter_map(|p| Archive::open(&p).ok().map(|a| (name_of(&p), a)))
        .filter(|(_, a)| !a.entries.contains_key(MARK))
        .collect()
}

/// File name (lower case) → game-root-relative path of the copy the game uses (`patch.xp3/first.ks`).
fn storages(root: &Path) -> IndexMap<String, String> {
    let mut found = IndexMap::new();
    let data = root.join("data");
    if data.is_dir() && !root.join("data.xp3").is_file() {
        for rel in all_files(&data) {
            let base = rel.rsplit('/').next().unwrap_or(&rel).to_lowercase();
            found.insert(base, format!("data/{rel}"));
        }
    }
    for (name, a) in archives(root) {
        let top_only = name.to_lowercase() != "data.xp3";
        for n in a.names() {
            if top_only && n.contains('/') {
                continue;
            }
            found.insert(n.rsplit('/').next().unwrap_or(&n).to_lowercase(), format!("{name}/{n}"));
        }
    }
    found
}

/// Every file under `dir`, in `sorted(dir.rglob("*"))` order.
fn all_files(dir: &Path) -> Vec<String> {
    super::sorted_walk(dir, &|_| true).into_iter().map(|(r, _)| r).collect()
}

fn suffix(rel: &str) -> String {
    let name = rel.rsplit('/').next().unwrap_or(rel);
    match name.rfind('.') {
        Some(i) if i > 0 => name[i..].to_lowercase(),
        _ => String::new(),
    }
}

/// The text attributes of a KAG tag.
fn attrs(n: usize, at: usize, tag: &str) -> Vec<Piece> {
    let Some(name) = TAG.captures(tag).map(|c| c[1].to_string()) else { return Vec::new() };
    if NOT_TEXT.contains(&name.as_str()) {
        return Vec::new();
    }
    let mut out = Vec::new();
    for c in ks::ATTR.captures_iter(tag) {
        if !TEXT_ATTRS.contains(&&c[1]) {
            continue;
        }
        let raw = c.get(2).unwrap();
        let quoted = raw.as_str().starts_with(['"', '\'']);
        let (s, e) = if quoted { (raw.start() + 1, raw.end() - 1) } else { (raw.start(), raw.end()) };
        if tag[s..].starts_with(['&', '%']) {
            continue; // an expression or a macro argument, not text
        }
        let (cs, ce) = (ks::chars_before(tag, s), ks::chars_before(tag, e));
        let mut p = ks::piece(n, at + cs, at + ce, &tag[s..e.max(s)], "attr");
        p.tag = name.clone();
        p.attr = c[1].to_string();
        p.quoted = quoted;
        out.push(p);
    }
    out
}

fn pieces(src: &str) -> Vec<Piece> {
    ks::pieces_with(src, &HashSet::new(), &attrs)
}

/// Japanese string literals in TJS code (comments left out).
fn tjs_japanese(code: &str) -> usize {
    let code = TJS_COMMENT.replace_all(code, "");
    TJS_STRING.find_iter(&code).filter(|m| has_japanese(m.as_str())).count()
}

/// The untouched copy's files with this suffix (any case), decoded.
fn sources(baseline: &Path, ext: &str) -> Vec<(String, Decoded)> {
    all_files(baseline)
        .into_iter()
        .filter(|r| suffix(r) == ext)
        .map(|r| {
            let raw = std::fs::read(baseline.join(&r)).unwrap_or_default();
            (r, decode(&raw))
        })
        .collect()
}

fn patch_of(det: &Value) -> String {
    det.pointer("/details/patch").and_then(Value::as_str).filter(|s| !s.is_empty()).unwrap_or("patch2.xp3").to_string()
}

pub struct KiriKiri;

const TOOLS_FILE: &str = "AfterInit2.tjs";
const TOOLS_MARKER: &str = "GameTL Studio in-game tools";
const TOOLS_TJS: &str = include_str!("../../resources/GameTL_Tools.tjs");
const QUICK_SLOT: i64 = 990;

/// KiriKiriAdapter._read: a storage's bytes, from its loose file or its archive.
fn read_storage(copy: &Path, rel: &str) -> Option<Vec<u8>> {
    let f = copy.join(rel);
    if f.is_file() {
        return std::fs::read(f).ok();
    }
    let (arc, inner) = rel.split_once('/')?;
    Archive::open(&copy.join(arc)).ok()?.read(inner).ok()
}

/// `decode(...) or ""`; what Python reads its own way is the Python engine's.
fn text_or_empty(raw: &[u8]) -> Result<String, String> {
    match decode(raw) {
        Decoded::Text(s) => Ok(s),
        Decoded::Scrambled => Ok(String::new()),
        Decoded::Unsure => Err(CANT_READ.to_string()),
    }
}

/// tools_tjs.jumps: (file, *label, save title) of every story file of the copy: files with text lines (not menus,
/// galleries or macro libraries).
fn jumps(copy: &Path) -> Result<Vec<(String, String, String)>, String> {
    static MACRO: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?mi)^\s*[\[@]macro\s").unwrap());
    static LABEL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\*([^|\s;]+)(?:\|(.*))?").unwrap());
    let base = |r: &str| r.rsplit('/').next().unwrap_or(r).to_string();
    let mut rels: Vec<String> = storages(copy).into_values().collect();
    rels.sort_by_key(|r| base(r).to_lowercase());
    let mut out = Vec::new();
    for rel in rels.iter().filter(|r| r.to_lowercase().ends_with(".ks")) {
        let Some(raw) = read_storage(copy, rel) else { return Err(CANT_READ.to_string()) };
        let src = text_or_empty(&raw)?;
        if MACRO.is_match(&src) || !pieces(&src).iter().any(|p| p.kind == "message") {
            continue;
        }
        for line in crate::pystr::splitlines(&src) {
            if let Some(m) = LABEL.captures(crate::pystr::strip(line)) {
                let title = m.get(2).map_or("", |t| crate::pystr::strip(t.as_str()));
                out.push((base(rel), format!("*{}", &m[1]), title.to_string()));
            }
        }
    }
    Ok(out)
}

fn tools_script(list: &[(String, String, String)]) -> String {
    let q = |s: &str| format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""));
    let rows: Vec<String> = list.iter().map(|(f, l, t)| format!("[{}, {}, {}]", q(f), q(l), q(t))).collect();
    format!(
        "// AfterInit2.tjs - {TOOLS_MARKER} (F8). Turn them off on GameTL's Play page.\r\nvar gtlJumps = [\r\n\t{}\r\n];\r\n{}",
        rows.join(",\r\n\t"),
        TOOLS_TJS.replace("@QUICK@", &QUICK_SLOT.to_string())
    )
}

/// tools_tjs.set_tools: one loose file in the English copy, so no archive and no patch is changed. A game's own file of
/// that name is never replaced. True when something changed.
pub fn set_tools(copy: &Path, on: bool) -> Result<bool, String> {
    let f = copy.join(TOOLS_FILE);
    let existing = std::fs::read(&f).ok();
    let mine = existing.as_ref().map_or(Ok(false), |b| text_or_empty(b).map(|t| t.contains(TOOLS_MARKER)))?;
    if existing.is_some() && !mine {
        if on {
            return Err(format!("This game already has its own {TOOLS_FILE}, so GameTL's tools can't be added."));
        }
        return Ok(false);
    }
    if !on {
        if mine {
            std::fs::remove_file(&f).map_err(|e| e.to_string())?;
        }
        return Ok(mine);
    }
    if let Some(init) = storages(copy).get("initialize.tjs") {
        let raw = read_storage(copy, init).ok_or(CANT_READ)?;
        if !text_or_empty(&raw)?.contains(TOOLS_FILE) {
            return Err(
                "This game's start-up script doesn't load extra scripts, so GameTL's tools can't be added.".into()
            );
        }
    }
    let text = tools_script(&jumps(copy)?).replace('\n', "\r\n").replace("\r\r\n", "\r\n");
    let data = encode(&text);
    if mine && existing.as_deref() == Some(&data[..]) {
        return Ok(false);
    }
    crate::project::inplace::replace_bytes(&f, &data)?;
    Ok(true)
}

/// For Export as .zip: the tools file left out.
pub fn without_tools(copy: &Path) -> Result<crate::play::gametools::Without, String> {
    let mut out = std::collections::HashMap::new();
    if let Ok(raw) = std::fs::read(copy.join(TOOLS_FILE))
        && text_or_empty(&raw)?.contains(TOOLS_MARKER)
    {
        out.insert(TOOLS_FILE.to_string(), None);
    }
    Ok(out)
}

impl GameType for KiriKiri {
    fn install_notes(&self, det: &Value, _applied: &[(String, String)]) -> Vec<String> {
        let name =
            det.pointer("/details/patch").and_then(Value::as_str).filter(|s| !s.is_empty()).unwrap_or("patch2.xp3");
        vec![format!(
            "Put {name} in the game folder next to the game's program. The game loads it over its own archives; delete it \
             to go back to the original text."
        )]
    }

    fn detect(&self, path: &Path) -> Result<Option<Value>, String> {
        let root = super::game_root(path);
        if !root.is_dir() {
            return Ok(None);
        }
        let packed = xp3::is_xp3(&root.join("data.xp3"));
        if !packed && !root.join("data").join("startup.tjs").is_file() {
            return Ok(None);
        }
        let name = name_of(&root);
        let st = storages(&root);
        let first = st.get("first.ks").or_else(|| st.values().find(|r| r.ends_with(".ks")));
        let read = |rel: &str| -> Option<Vec<u8>> {
            let (arc, inner) = rel.split_once('/').unwrap_or((rel, ""));
            if arc.to_lowercase().ends_with(".xp3") {
                Archive::open(&root.join(arc)).ok()?.read(inner).ok()
            } else {
                std::fs::read(root.join(rel)).ok()
            }
        };
        let text = match first.and_then(|r| read(r)).map(|raw| decode(&raw)) {
            Some(Decoded::Text(t)) => Some(t),
            _ => None, // scrambled, or bytes that aren't text: reported as encrypted
        };
        let patch = next_patch(&root);
        let details = json!({"exe": super::first_exe(&root), "patch": patch});
        if text.is_none_or(|t| t.contains('\0')) {
            let w = "This KiriKiri game's archives are encrypted or scrambled; GameTL can't read its scenarios yet.";
            return Ok(Some(super::detected(
                "kirikiri",
                "KiriKiri",
                "encrypted",
                0.3,
                "",
                &name,
                details,
                vec![w.to_string()],
            )));
        }
        let mut warnings = Vec::new();
        let init = match st.get("initialize.tjs") {
            Some(r) => match decode(&read(r).ok_or(super::CANT_READ)?) {
                Decoded::Text(t) => Some(t),
                Decoded::Scrambled | Decoded::Unsure => None,
            },
            None => Some(String::new()),
        };
        if patch != "patch.xp3"
            && let Some(t) = init
            && !t.replace('\'', "\"").contains("\"patch\" +")
        {
            warnings.push(format!(
                "This game's start-up script may not load {patch}; check that the English copy shows English."
            ));
        }
        let version = if packed { "XP3 archives" } else { "data folder" };
        Ok(Some(super::detected("kirikiri", "KiriKiri", version, 0.9, "", &name, details, warnings)))
    }

    fn baseline_reader<'a>(&self, game: &'a Path, _det: &'a Value) -> super::FileReader<'a> {
        let mut open: HashMap<String, Option<Archive>> = HashMap::new();
        Box::new(move |rel| {
            let (arc, inner) = rel.split_once('/').unwrap_or((rel, ""));
            if !arc.to_lowercase().ends_with(".xp3") {
                return None;
            }
            let a = open.entry(arc.to_string()).or_insert_with(|| Archive::open(&game.join(arc)).ok());
            a.as_ref()?.read(inner).ok()
        })
    }

    fn baseline_files(&self, game: &Path, _det: &Value) -> Result<Vec<(String, String)>, String> {
        Ok(storages(game)
            .into_values()
            .filter_map(|rel| match suffix(&rel).as_str() {
                ".ks" => Some((rel, "scenario".to_string())),
                ".tjs" => Some((rel, "script".to_string())),
                _ => None,
            })
            .collect())
    }

    fn extract(&self, baseline: &Path, _det: &Value, opts: &Opts) -> Result<Vec<TextUnit>, String> {
        let files: HashSet<String> = match &opts.source {
            Some(src) if src.is_dir() => storages(src).keys().map(|n| rel_stem(n).to_string()).collect(),
            _ => HashSet::new(),
        };
        let mut units = Vec::new();
        for (rel, d) in sources(baseline, ".ks") {
            let Decoded::Text(src) = d else { continue };
            let lines = ks::split_lines(&src);
            for p in pieces(&src) {
                if !has_japanese_prose(&p.text, GRAMMAR, &[]) {
                    continue;
                }
                if p.kind == "attr" && files.contains(&p.text.to_lowercase()) {
                    continue; // the value names a file: a key, not text
                }
                let kind = match p.kind {
                    "message" => "message".to_string(),
                    "speaker" => "speaker".to_string(),
                    "label" => "save-title".to_string(),
                    _ if p.attr == "name" && p.tag != "title" => "speaker".to_string(),
                    _ => format!("{}-{}", p.tag, p.attr),
                };
                let near: Vec<String> = (p.line.saturating_sub(2)..p.line)
                    .map(|k| ks::body(&lines[k]).1)
                    .filter(|b| !b.is_empty() && !b.starts_with([';', '[', '@']))
                    .map(|b| b.chars().take(60).collect())
                    .collect();
                let mut ctx = format!("{} line {}", rel_stem(&rel), p.line + 1);
                if !near.is_empty() {
                    ctx.push_str(&format!(" — before: {}", near.join(" / ")));
                }
                let sc = if kind == "message" || kind == "speaker" { scope::DIALOGUE } else { scope::UI };
                let mut u = TextUnit::new(
                    format!("{rel}#{}:{}", p.line, p.start),
                    sc,
                    &kind,
                    &rel,
                    json!({"line": p.line, "start": p.start}),
                    p.text.clone(),
                );
                u.context = ctx;
                u.grammar = GRAMMAR.into();
                u.line_policy = "single".into();
                u.order = units.len() as i64;
                units.push(u);
            }
        }
        Ok(units)
    }

    fn inventory(&self, baseline: &Path, det: &Value, opts: &Opts) -> Result<Report, String> {
        let mut rep = Report::new();
        let units = self.extract(baseline, det, opts)?;
        for u in &units {
            rep.count(u);
        }
        for (rel, d) in sources(baseline, ".ks") {
            let Decoded::Text(src) = d else {
                rep.unsupported.push(json!({"path": rel, "reason": "scrambled KiriKiri text file; not read"}));
                continue;
            };
            let n: usize = ISCRIPT.captures_iter(&src).map(|c| tjs_japanese(&c[1])).sum();
            if n > 0 {
                rep.unsupported.push(json!({"path": rel, "reason":
                    format!("{n} Japanese strings in TJS blocks ([iscript]); script text is not translated yet")}));
            }
        }
        for (rel, d) in sources(baseline, ".tjs") {
            let src = match d {
                Decoded::Text(t) => t,
                _ => String::new(),
            };
            let n = tjs_japanese(&src);
            if n > 0 {
                rep.unsupported.push(json!({"path": rel, "reason":
                    format!("{n} Japanese strings in a TJS script; not translated yet")}));
            }
        }
        let version = det.get("version").and_then(Value::as_str).unwrap_or("");
        rep.notes.push(Value::from(format!(
            "KiriKiri ({version}): {} texts. The English goes into a new {}; the game's archives are not changed.",
            units.len(),
            det.pointer("/details/patch").and_then(Value::as_str).unwrap_or("patch2.xp3")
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
        let mut by_file: IndexMap<String, IndexMap<(usize, usize), String>> = IndexMap::new();
        for u in units {
            let Some(t) = tr.get(&u.uid) else { continue };
            if u.classification == "internal" || !u.locator.is_object() {
                continue;
            }
            let mut t = crate::pystr::strip(&t.split('\n').collect::<Vec<_>>().join(" ")).to_string();
            if u.kind == "message" {
                // a text line can't start with a KAG line command
                let mut c = t.chars();
                if let Some(first) = c.next() {
                    let lead = match first {
                        ';' => '；',
                        '*' => '＊',
                        '@' => '＠',
                        other => other,
                    };
                    t = std::iter::once(lead).chain(c).collect();
                }
            }
            let key =
                (u.locator["line"].as_u64().unwrap_or(0) as usize, u.locator["start"].as_u64().unwrap_or(0) as usize);
            by_file.entry(u.file.clone()).or_default().insert(key, t);
        }
        by_file.sort_keys();
        let mut files: IndexMap<String, Vec<u8>> = IndexMap::new();
        for (rel, new) in by_file {
            let f = baseline.join(&rel);
            let src = if f.is_file() { text_of(&std::fs::read(&f).unwrap_or_default()) } else { None };
            let Some(src) = src else {
                for k in new.keys() {
                    res.skipped.push((format!("{rel}#{}:{}", k.0, k.1), "the scenario file is missing".into()));
                }
                continue;
            };
            let ps = pieces(&src);
            let known: HashSet<(usize, usize)> = ps.iter().map(|p| (p.line, p.start)).collect();
            for k in new.keys().filter(|k| !known.contains(k)) {
                res.skipped.push((format!("{rel}#{}:{}", k.0, k.1), "the text is no longer where it was".into()));
            }
            let keep: HashMap<(usize, usize), String> = new.into_iter().filter(|(k, _)| known.contains(k)).collect();
            files.insert(rel.rsplit('/').next().unwrap_or(&rel).to_string(), encode(&ks::rewrite(&src, &ps, &keep)));
        }
        if !files.is_empty() {
            files.insert(
                MARK.into(),
                encode("English scenario files made with GameTL Studio. Delete this archive to go back.\r\n"),
            );
            let name = patch_of(&opts.det);
            std::fs::create_dir_all(work).map_err(|e| e.to_string())?;
            std::fs::write(work.join(&name), xp3::build(&files)).map_err(|e| e.to_string())?;
            res.changed.push((name, "data".into()));
        }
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
            let mut problems = check_final(&u.source, t, &u.grammar, &u.line_policy, &opts.keep_terms);
            let stray = ks::TAG.replace_all(t, "");
            if u.kind == "message" && (stray.contains('[') || stray.contains(']')) {
                problems.push("a square bracket outside a command would start a KAG command".into());
            }
            for p in problems {
                let sev = if p.contains("control") || p.contains("blank") || p.contains("bracket") {
                    "error"
                } else {
                    "warning"
                };
                issues.push(Issue::new(sev, "translation", p).file(&u.file).uid(&u.uid).preview(preview(t, 80)));
            }
        }
        let name = patch_of(&opts.det);
        if applied.iter().any(|(r, _)| *r == name) {
            let arc = match Archive::open(&work.join(&name)) {
                Ok(a) => a,
                Err(err) => {
                    issues.push(
                        Issue::new("error", "structure", format!("the written archive can't be read: {err}"))
                            .file(&name),
                    );
                    return Ok(issues);
                }
            };
            let mut files: Vec<&str> =
                units.iter().filter(|u| tr.contains_key(&u.uid)).map(|u| u.file.as_str()).collect();
            files.sort();
            files.dedup();
            for rel in files {
                let inner = rel.rsplit('/').next().unwrap_or(rel);
                if !arc.entries.contains_key(inner) {
                    issues.push(
                        Issue::new("error", "structure", "translated scenario missing from the patch archive")
                            .file(rel),
                    );
                    continue;
                }
                let before = ks::split_lines(
                    &text_of(&std::fs::read(baseline.join(rel)).unwrap_or_default()).unwrap_or_default(),
                );
                let after = ks::split_lines(&text_of(&arc.read(inner)?).unwrap_or_default());
                if before.len() != after.len() {
                    issues.push(
                        Issue::new("error", "structure", "the written scenario has a different number of lines")
                            .file(rel),
                    );
                }
                let changed = before
                    .iter()
                    .zip(&after)
                    .filter(|(a, b)| {
                        let body = ks::body(a).1;
                        !body.is_empty()
                            && ks::tags_only(&body)
                            && ks::TAG.find_iter(a).count() != ks::TAG.find_iter(b).count()
                    })
                    .count();
                if changed > 0 {
                    issues.push(Issue::new("error", "structure", format!("{changed} command lines changed")).file(rel));
                }
            }
        }
        if untranslated > 0 {
            issues.push(Issue::new("warning", "untranslated", format!("{untranslated} texts are not translated yet")));
        }
        opts.audit_counts = json!({"translated": translated, "untranslated": untranslated});
        Ok(issues)
    }
}
