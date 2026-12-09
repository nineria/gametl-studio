//! WOLF RPG Editor 2.x / 3.x / 3.5 (gametl/adapters/wolf/__init__.py): messages, choices and text pictures in maps
//! and common events, database text, set-string values; strings the game looks things up by are left alone.
//! Packed or protected games are read through an unpacked copy (made by the Python engine); a game whose data can't
//! be read, or reads differently here, goes to the Python engine.
use super::wolffmt::{self, Error, Text, Walker};
use super::{ApplyResult, GameType, Opts, rel_stem, where_key};
use crate::project::model::{Issue, Report, TextUnit, preview, scope};
use crate::text::wrap::{Measurer, wrap};
use crate::text::{check_final, has_japanese};
use fancy_regex::Regex as FRegex;
use indexmap::IndexMap;
use regex::Regex;
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::LazyLock;

const GRAMMAR: &str = "wolf";
const FONT: f64 = 20.0;
const DB_FILES: &[&str] = &["DataBase", "CDataBase", "SysDatabase"];
const SOURCE_LINES: usize = 200;
// Python's \s also matches \x1c-\x1f; its $ also matches before a last line break
static BRACKET_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^【[^】\n]{1,16}】$").unwrap());
static SHORT_NAME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^[^\s\x1c-\x1f「『（(【\n。、！？!?…”“]{0,9}[^\s\x1c-\x1f「『（(【\n。、！？!?…”“はがをにのともでへや]$",
    )
    .unwrap()
});
static SPEECH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[\s\x1c-\x1f]*[「『（(]").unwrap());
static RUBY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\\r\[([^,\]\n]*),[^\]\n]*\]").unwrap());
static PATH_LIKE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)[\\/][^\\/]*\.[A-Za-z0-9]{2,4}\n?\z|^[^\s\x1c-\x1f]+\.(?:png|jpe?g|bmp|ogg|wav|mp3|mid|txt|csv|ttf)\n?\z",
    )
    .unwrap()
});
static FILE_FIELD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)ファイル|ﾌｧｲﾙ|画像|グラフィック|ｸﾞﾗﾌｨｯｸ|フォント|file|bgm|\bse\b|sound|音声|効果音").unwrap()
});
static SENTENCE_END: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[。！？!?…」』）][\s\x1c-\x1f]*\n?\z").unwrap());
static CODES: LazyLock<FRegex> =
    LazyLock::new(|| crate::text::re(crate::text::GRAMMARS[GRAMMAR].as_deref().expect("wolf codes")));

fn arg_kind(code: u32) -> Option<&'static str> {
    match code {
        122 => Some("set-string"),
        210 | 300 => Some("event-argument"),
        250 => Some("set-database"),
        _ => None,
    }
}

/// WOLF games mostly draw text with a fixed-cell Japanese font: half-width characters take half a cell.
fn cell_width(s: &str) -> f64 {
    s.chars().filter(|c| *c != '\r').map(|c| FONT * if crate::text::eaw::is_wide(c) { 1.0 } else { 0.5 }).sum()
}

fn measurer() -> Measurer<'static> {
    Measurer { codes: Some(&CODES), text_width: &cell_width, code_width: &crate::text::wrap::no_width }
}

fn strip_codes(s: &str) -> String {
    CODES.replace_all(s, "").into_owned()
}

fn is_speaker(first: &str, second: &str) -> bool {
    let plain = crate::pystr::strip(&strip_codes(first)).to_string();
    let second = strip_codes(second);
    !plain.is_empty() && (BRACKET_NAME.is_match(&plain) || (SHORT_NAME.is_match(&plain) && SPEECH.is_match(&second)))
}

/// A set-string value that is dialogue or narration for a message window (not a list of words).
fn is_dialogue(text: &str) -> bool {
    text.split('\n')
        .map(|x| crate::pystr::strip(&strip_codes(x)).to_string())
        .any(|x| SPEECH.is_match(&x) || (x.chars().count() >= 6 && SENTENCE_END.is_match(&x)))
}

fn is(v: Option<&Value>, s: &str) -> bool {
    v.and_then(Value::as_str) == Some(s)
}

fn last(w: &[Value], back: usize) -> Option<&Value> {
    w.len().checked_sub(back).map(|i| &w[i])
}

/// (type, slot 0) of database types whose first text field is tied to the entry names.
fn name_fields(w: &Walker) -> HashSet<i64> {
    let mut rows: IndexMap<i64, (usize, usize)> = IndexMap::new();
    for t in &w.texts {
        if let Some(e) = &t.extra
            && is(t.where_.first(), "type")
            && e.slot == 0
            && !t.text.is_empty()
        {
            let r = rows.entry(t.where_[1].as_i64().unwrap_or(-1)).or_default();
            r.0 += (t.text == e.data) as usize;
            r.1 += 1;
        }
    }
    rows.into_iter().filter(|(_, (same, total))| *same as f64 >= 0.9 * *total as f64).map(|(t, _)| t).collect()
}

/// Python's `sorted(dir.glob("*.ext"))` names (on Windows the extension in any case, sorted lower-cased).
fn glob(dir: &Path, ext: &str) -> Vec<String> {
    let mut out: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| if cfg!(windows) { n.to_lowercase().ends_with(ext) } else { n.ends_with(ext) })
        .collect();
    if cfg!(windows) {
        out.sort_by_key(|n| n.to_lowercase());
    } else {
        out.sort();
    }
    out
}

/// Game-root-relative WOLF files with text → role.
fn data_files(root: &Path) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for n in glob(&root.join("Data/MapData"), ".mps") {
        out.push((format!("Data/MapData/{n}"), "map".to_string()));
    }
    if root.join("Data/BasicData/CommonEvent.dat").is_file() {
        out.push(("Data/BasicData/CommonEvent.dat".into(), "common-events".into()));
    }
    for name in DB_FILES {
        for ext in [".project", ".dat"] {
            let rel = format!("Data/BasicData/{name}{ext}");
            if root.join(&rel).is_file() {
                out.push((rel, "database".into()));
            }
        }
    }
    out
}

fn read(p: &Path) -> Result<Vec<u8>, Error> {
    std::fs::read(p).map_err(|_| Error::Unreadable) // an OSError's words are Python's own
}

/// One text file under `base`; a database .dat needs its .project (from `projects` if given).
fn walk(base: &Path, rel: &str, projects: Option<&Path>) -> Result<Walker, Error> {
    let data = read(&base.join(rel))?;
    if rel.ends_with(".mps") {
        return wolffmt::walk_map(&data);
    }
    if rel.ends_with("CommonEvent.dat") {
        return wolffmt::walk_common_events(&data);
    }
    let project = read(&projects.unwrap_or(base).join(format!("{}.project", &rel[..rel.len() - 4])))?;
    let (_, types) = wolffmt::walk_project(&project, wolffmt::db_utf8(&data)?)?;
    wolffmt::walk_dat(&data, &types)
}

fn message(e: &Error) -> String {
    match e {
        Error::Format(m) => m.clone(),
        Error::Unreadable => "GameTL can't read this file (an unusual or damaged WOLF data file)".into(),
    }
}

fn texts_files(base: &Path) -> Vec<String> {
    data_files(base).into_iter().map(|(r, _)| r).filter(|r| !r.ends_with(".project")).collect()
}

fn walks(base: &Path) -> IndexMap<String, Walker> {
    texts_files(base).into_iter().filter_map(|rel| walk(base, &rel, None).ok().map(|w| (rel, w))).collect()
}

/// Strings the game compares or looks up by name: they must keep their exact text.
fn keys(walks: &IndexMap<String, Walker>, base: &Path) -> HashSet<String> {
    let mut keys = HashSet::new();
    for w in walks.values() {
        for t in &w.texts {
            if matches!(t.code, 112 | 212 | 213)
                || is(t.where_.last(), "name")
                || (t.code == 300 && last(&t.where_, 1) == Some(&json!(0)))
            {
                keys.insert(t.text.clone());
            }
        }
    }
    for (rel, _) in data_files(base) {
        let Some(stem) = rel.strip_suffix(".project") else { continue };
        let Ok(dat) = std::fs::read(base.join(format!("{stem}.dat"))) else { continue };
        let Ok(utf8) = wolffmt::db_utf8(&dat) else { continue };
        let Ok(project) = std::fs::read(base.join(&rel)) else { continue };
        let Ok((pw, _)) = wolffmt::walk_project(&project, utf8) else { continue };
        for t in &pw.texts {
            if is(t.where_.last(), "name") || is(t.where_.get(2), "field") {
                keys.insert(t.text.clone());
            }
        }
    }
    keys
}

fn context(place: &str, t: &Text) -> String {
    let w = &t.where_;
    let at = |i: usize| w.get(i).map(crate::pystr::str_value).unwrap_or_default();
    if is(w.first(), "event") {
        return format!("map {place}, event {}", at(1));
    }
    if is(w.first(), "common") {
        return format!("common event {}", at(1));
    }
    if is(w.first(), "type") {
        let e = t.extra.clone().unwrap_or_default();
        return format!("database {place}: {} / {} / {}", e.typ, e.data, e.field);
    }
    place.to_string()
}

fn box_width(widths: &[f64]) -> i64 {
    let mut ws: Vec<f64> = widths.iter().copied().filter(|w| *w > 0.0).collect();
    if ws.len() < SOURCE_LINES {
        return (FONT * 27.0) as i64;
    }
    ws.sort_by(f64::total_cmp);
    ws[(ws.len() as f64 * 0.995) as usize].max(FONT * 16.0) as i64
}

/// The English as it is written: a choice on one line, messages and long database texts wrapped.
fn final_text(u: &TextUnit, t: &str) -> String {
    if u.kind == "choice" {
        return crate::pystr::strip(&t.split('\n').collect::<Vec<_>>().join(" ")).to_string();
    }
    if u.line_policy == "reflow" {
        let w = u.max_width.filter(|w| *w != 0).unwrap_or_else(|| box_width(&[])) as f64;
        return wrap(t, &measurer(), w).join("\n");
    }
    t.to_string()
}

enum New {
    Whole(String),
    /// a message whose first line is its speaker: (name, body)
    Pair(Option<String>, Option<String>),
}

/// file → where-key → new string, or (name, body) for a message whose first line is its speaker.
fn new_texts(units: &[TextUnit], tr: &HashMap<String, String>) -> IndexMap<String, IndexMap<String, New>> {
    let mut parts: IndexMap<(String, String), IndexMap<Option<String>, String>> = IndexMap::new();
    let mut crlf: HashMap<(String, String), bool> = HashMap::new();
    for u in units {
        let Some(t) = tr.get(&u.uid) else { continue };
        if u.classification == "internal" || !u.locator.is_object() {
            continue;
        }
        let w = u.locator.get("where").and_then(Value::as_array).cloned().unwrap_or_default();
        let key = (u.file.clone(), where_key(&w));
        let part = u.locator.get("part").and_then(Value::as_str).map(String::from);
        parts.entry(key.clone()).or_default().insert(part, final_text(u, t));
        crlf.insert(key, u.locator.get("crlf").is_some_and(crate::library::truthy));
    }
    let mut out: IndexMap<String, IndexMap<String, New>> = IndexMap::new();
    for ((rel, wk), p) in parts {
        let text = match p.get(&None) {
            Some(t) if crlf[&(rel.clone(), wk.clone())] => New::Whole(t.replace("\r\n", "\n").replace('\n', "\r\n")),
            Some(t) => New::Whole(t.clone()),
            None => New::Pair(p.get(&Some("name".into())).cloned(), p.get(&Some("body".into())).cloned()),
        };
        out.entry(rel).or_default().insert(wk, text);
    }
    out
}

fn join(old: &str, name: &Option<String>, body: &Option<String>) -> String {
    let lines: Vec<&str> = old.split('\n').collect();
    let mut out = vec![name.clone().unwrap_or_else(|| lines[0].to_string())];
    match body {
        Some(b) => out.push(b.clone()),
        None => out.extend(lines[1..].iter().map(|s| s.to_string())),
    }
    out.join("\n")
}

fn by_where(w: &Walker) -> HashMap<String, &Text> {
    w.texts.iter().map(|t| (where_key(&t.where_), t)).collect()
}

/// file → where-key → the exact string to be found in the written file.
fn expected(base: &Path, new: &IndexMap<String, IndexMap<String, New>>) -> HashMap<String, IndexMap<String, String>> {
    let mut out = HashMap::new();
    for (rel, texts) in new {
        let Ok(w) = walk(base, rel, None) else { continue };
        let at = by_where(&w);
        let mut m = IndexMap::new();
        for (wk, text) in texts {
            let Some(t) = at.get(wk) else { continue };
            m.insert(
                wk.clone(),
                match text {
                    New::Whole(s) => s.clone(),
                    New::Pair(n, b) => join(&t.text, n, b),
                },
            );
        }
        out.insert(rel.clone(), m);
    }
    out
}

/// Whether GameTL reads this game's data (loose files, or an unpacked copy).
pub fn det_readable(det: &Value) -> bool {
    match det.pointer("/details/readable") {
        Some(v) => crate::library::truthy(v),
        None => det.pointer("/details/loose_basicdata").is_some_and(crate::library::truthy),
    }
}

// ---------------------------------------------------------------------- pictures
const PIC_EXT: &[&str] = &["png", "jpg", "jpeg", "bmp"];
/// folders of tiles, sprites and sounds: no lettering to translate
const PIC_SKIP_DIRS: &[&str] = &["mapchip", "charachip", "sound", "bgm", "se", "movie", "font", "fonts"];
static PIC_TITLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)title|タイトル|ﾀｲﾄﾙ|logo|ロゴ").unwrap());
static PIC_UI: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)menu|button|btn|window|status|system|sys|ui|ボタン|メニュー|ﾒﾆｭｰ|ステータス|選択|設定").unwrap()
});

/// A picture's size from the start of its file (PNG and BMP).
fn picture_size(path: &Path) -> Option<(u32, u32)> {
    use std::io::Read;
    let mut head = [0u8; 26];
    let n = std::fs::File::open(path).ok()?.read(&mut head).ok()?;
    let head = &head[..n];
    if head.starts_with(b"\x89PNG") && n >= 24 {
        let be = |at: usize| u32::from_be_bytes([head[at], head[at + 1], head[at + 2], head[at + 3]]);
        return Some((be(16), be(20)));
    }
    if head.starts_with(b"BM") && n >= 26 {
        let le = |at: usize| i32::from_le_bytes([head[at], head[at + 1], head[at + 2], head[at + 3]]);
        return Some((le(18).unsigned_abs(), le(22).unsigned_abs()));
    }
    None
}

/// The game's pictures: everything under `Data/` that is a picture file, title and menu pictures first.
fn inventory_images(root: &Path) -> Vec<Value> {
    fn walk(dir: &Path, rel: &str, out: &mut Vec<String>) {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let rel = format!("{rel}/{name}");
            let path = e.path();
            if path.is_dir() {
                if !PIC_SKIP_DIRS.contains(&name.to_lowercase().as_str()) {
                    walk(&path, &rel, out);
                }
            } else if name.rsplit_once('.').is_some_and(|(_, x)| PIC_EXT.contains(&x.to_lowercase().as_str())) {
                out.push(rel);
            }
        }
    }
    let mut found = Vec::new();
    walk(&root.join("Data"), "Data", &mut found);
    let mut out: Vec<(i64, String, &'static str)> = Vec::new();
    for rel in found {
        let size = picture_size(&root.join(&rel));
        if size.is_some_and(|(w, h)| w.min(h) < 24) {
            continue;
        }
        let name = rel.rsplit('/').next().unwrap_or(&rel);
        let (reason, prio) = if PIC_TITLE.is_match(name) {
            ("title screen", 1)
        } else if PIC_UI.is_match(name) || rel.starts_with("Data/BasicData/") {
            ("game screen picture", 2)
        } else if size.is_some_and(|(w, h)| w.max(h) >= 512) {
            ("large picture", 3)
        } else {
            ("game picture", 4)
        };
        out.push((prio, rel, reason));
    }
    out.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
    out.into_iter()
        .map(|(prio, path, reason)| json!({"path": path, "reason": reason, "reachable": true, "priority": prio}))
        .collect()
}

/// A picture of the game by its path under the game folder (never one outside it).
fn picture_file(root: &Path, rel: &str) -> Option<std::path::PathBuf> {
    let safe = !rel.starts_with('/') && rel.split(['/', '\\']).all(|c| c != ".." && !c.contains(':'));
    safe.then(|| root.join(rel))
}

pub struct Wolf;

impl GameType for Wolf {
    fn writes_pictures(&self) -> bool {
        true
    }

    fn picture_reader(&self, _baseline: &Path, source: &Path, _det: &Value) -> Option<super::PictureReader> {
        let source = source.to_path_buf();
        Some(Box::new(move |rel| std::fs::read(picture_file(&source, rel)?).ok()))
    }

    fn install_notes(&self, _det: &Value, _applied: &[(String, String)]) -> Vec<String> {
        vec![
            "Copy the Data folder into the game folder (its files replace the game's own data files).".to_string(),
            "Keep a copy of the original Data folder if you want to switch back to Japanese.".to_string(),
        ]
    }

    fn detect(&self, path: &Path) -> Result<Option<Value>, String> {
        let root = super::game_root(path);
        if !root.is_dir() {
            return Ok(None);
        }
        let data = root.join("Data");
        let names =
            |d: &Path| super::rmgame::glob(d, "wolf").iter().map(|p| super::rmgame::file_name(p)).collect::<Vec<_>>();
        let mut packed = names(&root);
        packed.extend(names(&data));
        packed.sort_by(|a, b| a.chars().cmp(b.chars()));
        let loose = data.join("BasicData").is_dir();
        if packed.is_empty() && !loose {
            return Ok(None);
        }
        let exe = std::fs::read_dir(&root)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .find(|n| matches!(n.to_lowercase().as_str(), "game.exe" | "gamepro.exe"))
            .unwrap_or_default();
        let (mut version, mut warnings, mut ok) = ("unknown".to_string(), Vec::new(), loose);
        if loose {
            let head: Vec<u8> = std::fs::read(data.join("BasicData").join("CommonEvent.dat"))
                .map_or(Vec::new(), |b| b.into_iter().take(11).collect());
            if head.len() == 11 && head[1] == 0x50 {
                (version, ok) = ("3.x Pro (encrypted)".to_string(), false);
                warnings.push(
                    "This game's data files are protected (WOLF Pro). GameTL can make an unpacked copy of the game to \
                     translate (Overview → Make a Readable Copy)."
                        .to_string(),
                );
            } else if head.len() == 11 && wolffmt::CE_COMPRESSED.contains(&head[10]) {
                version = "3.5".to_string();
            } else if head.len() == 11 {
                version =
                    if head[6] == wolffmt::UTF8_MARK { "3.x (UTF-8)" } else { "2.x / 3.x (Shift-JIS)" }.to_string();
            }
        } else {
            version = "packed".to_string();
            warnings.push(
                "This game's data is packed into Data.wolf (an encrypted archive). GameTL can make an unpacked copy of the \
                 game to translate (Overview → Make a Readable Copy)."
                    .to_string(),
            );
        }
        let shown: Vec<&String> = packed.iter().take(20).collect();
        let details = json!({"packed_archives": shown, "loose_basicdata": loose, "readable": ok, "exe": exe});
        let conf = if exe.is_empty() { 0.7 } else { 0.9 };
        let name = super::rmgame::file_name(&root);
        Ok(Some(super::detected("wolf", "WOLF RPG Editor", &version, conf, "Data", &name, details, warnings)))
    }

    fn baseline_files(&self, game: &Path, _det: &Value) -> Result<Vec<(String, String)>, String> {
        Ok(data_files(game))
    }

    fn extract(&self, baseline: &Path, _det: &Value, _opts: &Opts) -> Result<Vec<TextUnit>, String> {
        let walks = walks(baseline);
        let keys = keys(&walks, baseline);
        let m = measurer();
        let mut units: Vec<TextUnit> = Vec::new();
        let mut widths = Vec::new();
        #[allow(clippy::too_many_arguments)]
        let add = |units: &mut Vec<TextUnit>,
                   rel: &str,
                   t: &Text,
                   sc: &str,
                   kind: &str,
                   source: String,
                   policy: &str,
                   visible: bool,
                   ctx: String,
                   part: Option<&str>,
                   crlf: bool| {
            let mut uid = format!("{rel}#{}", where_key(&t.where_));
            if let Some(p) = part {
                uid.push_str(&format!("#{p}"));
            }
            let mut loc = Map::new();
            loc.insert("where".into(), Value::from(t.where_.clone()));
            loc.insert("part".into(), part.map_or(Value::Null, Value::from));
            loc.insert("crlf".into(), Value::from(crlf));
            let mut u = TextUnit::new(uid, sc, kind, rel, Value::Object(loc), source);
            u.context = ctx;
            u.grammar = GRAMMAR.into();
            u.line_policy = policy.into();
            u.classification = if visible { "visible" } else { "uncertain" }.into();
            u.selected = visible;
            u.order = units.len() as i64;
            units.push(u);
        };
        for (rel, w) in &walks {
            let place = rel_stem(rel);
            let linked = name_fields(w);
            for t in &w.texts {
                let text = RUBY.replace_all(&t.text.replace("\r\n", "\n"), "$1").into_owned();
                let is_type = is(t.where_.first(), "type");
                if !has_japanese(&text)
                    || (is_type
                        && t.extra.as_ref().is_some_and(|e| e.slot == 0)
                        && linked.contains(&t.where_[1].as_i64().unwrap_or(-1)))
                {
                    continue;
                }
                let crlf = t.text.contains("\r\n");
                let ctx = context(place, t);
                let in_str = is(last(&t.where_, 2), "str");
                if t.code == 101 || (t.code == 122 && in_str && is_dialogue(&text) && !keys.contains(&t.text)) {
                    let lines: Vec<&str> = text.split('\n').collect();
                    widths.extend(lines.iter().map(|x| m.width(x)));
                    if lines.len() > 1 && has_japanese(lines[0]) && is_speaker(crate::pystr::strip(lines[0]), lines[1])
                    {
                        let name = crate::pystr::strip(lines[0]).to_string();
                        add(
                            &mut units,
                            rel,
                            t,
                            scope::DIALOGUE,
                            "speaker",
                            name,
                            "single",
                            true,
                            format!("{ctx} (speaker name)"),
                            Some("name"),
                            false,
                        );
                        add(
                            &mut units,
                            rel,
                            t,
                            scope::DIALOGUE,
                            "message",
                            lines[1..].join("\n"),
                            "reflow",
                            true,
                            ctx,
                            Some("body"),
                            false,
                        );
                    } else {
                        add(&mut units, rel, t, scope::DIALOGUE, "message", text, "reflow", true, ctx, None, false);
                    }
                } else if t.code == 102 {
                    add(&mut units, rel, t, scope::CHOICES, "choice", text, "single", true, ctx, None, false);
                } else if t.code == 150 && t.args.first().is_some_and(|a| (a >> 4) & 7 == 2) {
                    add(&mut units, rel, t, scope::UI, "picture-text", text, "preserve", true, ctx, None, crlf);
                } else if let Some(kind) = arg_kind(t.code).filter(|_| in_str) {
                    let idx0 = last(&t.where_, 1) == Some(&json!(0));
                    if (t.code == 300 && idx0) || (t.code == 250 && !idx0) {
                        continue;
                    }
                    if keys.contains(&t.text) || PATH_LIKE.is_match(&t.text) {
                        continue;
                    }
                    let sure = t.code == 122;
                    add(
                        &mut units,
                        rel,
                        t,
                        if sure { scope::UI } else { "system" },
                        kind,
                        text,
                        "preserve",
                        sure,
                        ctx,
                        None,
                        crlf,
                    );
                } else if is_type && t.where_.iter().any(|x| is(Some(x), "field")) {
                    let field = t.extra.as_ref().map_or("", |e| e.field.as_str());
                    if FILE_FIELD.is_match(field) || PATH_LIKE.is_match(&t.text) {
                        continue;
                    }
                    let policy = if text.contains('\n') { "reflow" } else { "single" };
                    add(&mut units, rel, t, "database", "database", text, policy, true, ctx, None, crlf);
                }
            }
        }
        let bw = box_width(&widths);
        for u in &mut units {
            if u.kind == "message" {
                u.max_width = Some(bw);
            } else if u.kind == "database" || u.kind == "picture-text" {
                let lines: Vec<&str> = u.source.split('\n').collect();
                let w = lines.iter().map(|x| m.width(x)).fold(f64::MIN, f64::max) as i64;
                u.max_width = (w != 0).then_some(w);
                u.max_lines = (u.kind == "database" && lines.len() > 1).then_some(lines.len() as i64);
            }
        }
        Ok(units)
    }

    fn inventory(&self, baseline: &Path, det: &Value, opts: &Opts) -> Result<Report, String> {
        let mut rep = Report::new();
        if !det_readable(det) {
            for name in det.pointer("/details/packed_archives").and_then(Value::as_array).into_iter().flatten() {
                rep.unsupported
                    .push(json!({"path": name, "reason": "packed WOLF archive: unpacking is not supported yet"}));
            }
            let warnings: Vec<&str> =
                det.get("warnings").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
            rep.notes.push(json!(format!("GameTL can't read this WOLF game's data yet ({})", warnings.join("; "))));
            return Ok(rep);
        }
        let units = self.extract(baseline, det, opts)?;
        for u in &units {
            let sc = rep.counts.entry(u.scope.clone()).or_insert_with(|| json!({}));
            let k = sc.as_object_mut().unwrap().entry(u.kind.clone()).or_insert(Value::from(0));
            *k = Value::from(k.as_i64().unwrap_or(0) + 1);
            if u.selected {
                let ch = rep.characters.entry(u.scope.clone()).or_insert(Value::from(0));
                *ch = Value::from(ch.as_i64().unwrap_or(0) + u.source.chars().count() as i64);
            }
            if u.classification == "uncertain" {
                let n = rep.uncertain.entry(u.scope.clone()).or_insert(Value::from(0));
                *n = Value::from(n.as_i64().unwrap_or(0) + 1);
            }
            let s = rep.samples.entry(u.kind.clone()).or_insert_with(|| json!([]));
            if let Some(a) = s.as_array_mut()
                && a.len() < 5
            {
                a.push(Value::from(preview(&u.source, 80)));
            }
        }
        for rel in texts_files(baseline) {
            if let Err(e) = walk(baseline, &rel, None) {
                rep.unsupported.push(json!({"path": rel, "reason": message(&e)}));
            }
        }
        rep.unsupported.push(json!({"path": "Data/BasicData/Game.dat",
                                    "reason": "the game's title (window title) is not translated yet"}));
        if let Some(src) = &opts.source {
            rep.images = inventory_images(src);
        }
        let version = det.get("version").map(crate::pystr::str_value).unwrap_or_default();
        rep.notes.push(Value::from(format!(
            "WOLF RPG Editor {version}: {} texts, {} pictures. The English is written into copies of the game's data \
             files; the game folder is not changed.",
            units.len(),
            rep.images.len()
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
        if !det_readable(&opts.det) {
            res.issues.push(Issue::new("error", "unsupported", "GameTL can't read this WOLF game's data yet"));
            return Ok(res);
        }
        let mut uid_of: HashMap<(String, String), String> = HashMap::new();
        for u in units {
            if let Some(w) = u.locator.get("where").and_then(Value::as_array) {
                uid_of.entry((u.file.clone(), where_key(w))).or_insert_with(|| u.uid.clone());
            }
        }
        let mut new = new_texts(units, tr);
        let want = expected(baseline, &new);
        new.sort_keys();
        for (rel, texts) in &new {
            let uid = |wk: &str| uid_of.get(&(rel.clone(), wk.to_string())).cloned().unwrap_or_else(|| rel.clone());
            let w = match walk(baseline, rel, None) {
                Ok(w) => w,
                Err(e) => {
                    for wk in texts.keys() {
                        res.skipped.push((uid(wk), format!("the game file can't be read: {}", message(&e))));
                    }
                    continue;
                }
            };
            let at = by_where(&w);
            let mut put = HashMap::new();
            for wk in texts.keys() {
                match at.get(wk) {
                    Some(t) => {
                        put.insert(t.offset, want[rel][wk].clone());
                    }
                    None => res.skipped.push((uid(wk), "the text is no longer in this file".into())),
                }
            }
            let dest = work.join(rel);
            if let Some(d) = dest.parent() {
                std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
            }
            std::fs::write(&dest, wolffmt::write(&w, &put)).map_err(|e| e.to_string())?;
            res.changed.push((rel.clone(), "data".into()));
        }
        if !opts.image_specs.is_empty() {
            let source = opts.source.as_deref().ok_or("the game folder is missing")?;
            let done = super::side_by_side(&opts.image_specs, super::cores(), |(rel, spec)| {
                let raw = picture_file(source, rel).and_then(|f| std::fs::read(f).ok());
                crate::pictures::picture::apply_spec(&raw.ok_or(super::CANT_READ)?, spec)
            });
            for ((rel, _), one) in opts.image_specs.iter().zip(done) {
                let (data, problems) = one?;
                for p in problems {
                    let bad = ["outside", "dimensions", "size"].iter().any(|w| p.contains(w));
                    res.issues.push(Issue::new(if bad { "error" } else { "warning" }, "image", p).file(rel));
                }
                if let Some(data) = data {
                    let dest = work.join(rel);
                    if let Some(d) = dest.parent() {
                        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
                    }
                    std::fs::write(&dest, data).map_err(|e| e.to_string())?;
                    res.changed.push((rel.clone(), "image".into()));
                }
            }
        }
        Ok(res)
    }

    fn recover_translations(
        &self,
        baseline: &Path,
        patched: &Path,
        _det: &Value,
        units: &[TextUnit],
    ) -> Result<HashMap<String, String>, String> {
        let mut by_file: IndexMap<&str, Vec<&TextUnit>> = IndexMap::new();
        for u in units.iter().filter(|u| u.locator.is_object() && patched.join(&u.file).is_file()) {
            by_file.entry(&u.file).or_default().push(u);
        }
        let mut out = HashMap::new();
        for (rel, us) in by_file {
            let Ok(got) = walk(patched, rel, Some(baseline)) else { continue };
            let now: HashMap<String, String> =
                got.texts.iter().map(|t| (where_key(&t.where_), t.text.replace("\r\n", "\n"))).collect();
            for u in us {
                let w = u.locator.get("where").and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
                let Some(v) = now.get(&where_key(w)) else { continue };
                let v = match u.locator.get("part").and_then(Value::as_str) {
                    Some("name") => v.split('\n').next().unwrap_or("").to_string(),
                    Some("body") => v.split('\n').skip(1).collect::<Vec<_>>().join("\n"),
                    _ => v.clone(),
                };
                if v != u.source && !has_japanese(&v) {
                    out.insert(u.uid.clone(), v);
                }
            }
        }
        Ok(out)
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
        if !det_readable(&opts.det) {
            return Ok(vec![Issue::new("error", "unsupported", "GameTL can't read this WOLF game's data yet")]);
        }
        let mut issues = Vec::new();
        for rel in texts_files(baseline) {
            if let Err(e) = walk(baseline, &rel, None) {
                issues.push(
                    Issue::new("error", "unsupported", format!("GameTL can't read this game file: {}", message(&e)))
                        .file(&rel),
                );
            }
        }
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
            let fin = final_text(u, t);
            let mut problems = check_final(&u.source, &fin, &u.grammar, &u.line_policy, &opts.keep_terms);
            if u.kind == "choice" && crate::pystr::strip(&fin).contains('\n') {
                problems.push("a choice can't contain a line break".into());
            }
            for p in problems {
                let sev = if p.contains("control") || p.contains("blank") { "error" } else { "warning" };
                issues.push(Issue::new(sev, "translation", p).file(&u.file).uid(&u.uid).preview(preview(&fin, 80)));
            }
            if let Some(mw) = u.max_width.filter(|w| *w != 0)
                && fin.split('\n').any(|x| m.width(x) > mw as f64 * 1.05)
            {
                issues.push(
                    Issue::new(
                        "info",
                        "layout",
                        "a line is wider than the game's own lines and may run past the window",
                    )
                    .file(&u.file)
                    .uid(&u.uid)
                    .preview(preview(&fin, 80)),
                );
            }
            let lines = fin.matches('\n').count() as i64 + 1;
            if let Some(ml) = u.max_lines.filter(|l| *l != 0)
                && lines > ml
            {
                issues.push(
                    Issue::new("info", "layout", format!("{lines} lines where the game has room for {ml}"))
                        .file(&u.file)
                        .uid(&u.uid)
                        .preview(preview(&fin, 80)),
                );
            }
        }
        let want = expected(baseline, &new_texts(units, tr));
        let empty = IndexMap::new();
        for (rel, _) in &opts.image_specs {
            if !applied.iter().any(|(r, _)| r == rel) {
                continue;
            }
            let read = |root: &Path| {
                let raw = std::fs::read(picture_file(root, rel)?).ok()?;
                crate::pictures::picture::decode(&raw).ok()
            };
            match (opts.source.as_deref().and_then(read), read(work)) {
                (Some(a), Some(b)) if (a.w, a.h) != (b.w, b.h) => issues.push(
                    Issue::new(
                        "error",
                        "image",
                        format!("size {} differs from the original {}", b.size_text(), a.size_text()),
                    )
                    .file(rel),
                ),
                (_, None) => {
                    issues.push(Issue::new("error", "image", "the written picture can't be read back").file(rel))
                }
                _ => {}
            }
        }
        for (rel, _) in applied.iter().filter(|(_, role)| role != "image") {
            let (got, before) = match (walk(work, rel, Some(baseline)), walk(baseline, rel, None)) {
                (Ok(g), Ok(b)) => (g, b),
                (Err(e), _) | (_, Err(e)) => {
                    issues.push(
                        Issue::new(
                            "error",
                            "structure",
                            format!("the written file can't be read back: {}", message(&e)),
                        )
                        .file(rel),
                    );
                    continue;
                }
            };
            if got.texts.iter().map(|t| &t.where_).ne(before.texts.iter().map(|t| &t.where_)) {
                issues.push(
                    Issue::new("error", "structure", "the written file's layout differs from the original").file(rel),
                );
                continue;
            }
            let now: HashMap<String, &str> =
                got.texts.iter().map(|t| (where_key(&t.where_), t.text.as_str())).collect();
            let want = want.get(rel).unwrap_or(&empty);
            let wrong = want
                .iter()
                .filter(|(wk, text)| now.get(*wk).copied() != wolffmt::storable(text, got.utf8).as_deref())
                .count();
            if wrong > 0 {
                issues.push(
                    Issue::new("error", "structure", format!("{wrong} texts didn't land in the written file"))
                        .file(rel),
                );
            }
            let lost = want.values().filter(|t| wolffmt::storable(t, got.utf8).as_deref() != Some(t.as_str())).count();
            if lost > 0 {
                issues.push(
                    Issue::new(
                        "warning",
                        "encoding",
                        format!(
                            "{lost} texts have characters this Shift-JIS game can't show; they were replaced with \
                             similar ones or '?'"
                        ),
                    )
                    .file(rel),
                );
            }
        }
        if untranslated > 0 {
            issues.push(Issue::new("warning", "untranslated", format!("{untranslated} texts are not translated yet")));
        }
        opts.audit_counts = json!({"translated": translated, "untranslated": untranslated});
        Ok(issues)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pictures::picture::{Image, Mode, encode};

    fn picture(w: usize, h: usize, v: u8) -> Vec<u8> {
        encode(&Image::new(w, h, Mode::Rgba, v)).unwrap()
    }

    fn put(root: &Path, rel: &str, data: &[u8]) {
        let f = root.join(rel);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, data).unwrap();
    }

    fn messages(issues: &[Issue]) -> Vec<&str> {
        issues.iter().map(|i| i.message.as_str()).collect()
    }

    #[test]
    fn pictures_are_listed_read_and_written_into_the_copy() {
        let root = std::env::temp_dir().join(format!("gametl-wolf-pics-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        put(&root, "Data/BasicData/Title.png", &picture(64, 48, 1));
        put(&root, "Data/BasicData/Other.png", &picture(64, 48, 2));
        put(&root, "Data/Pic/back.png", &picture(600, 40, 3));
        put(&root, "Data/Pic/dot.png", &picture(8, 8, 4));
        put(&root, "Data/MapChip/tiles.png", &picture(64, 64, 5));
        let listed: Vec<(String, i64)> = inventory_images(&root)
            .iter()
            .map(|v| (v["path"].as_str().unwrap().to_string(), v["priority"].as_i64().unwrap()))
            .collect();
        assert_eq!(
            listed,
            [
                ("Data/BasicData/Title.png".to_string(), 1),
                ("Data/BasicData/Other.png".to_string(), 2),
                ("Data/Pic/back.png".to_string(), 3)
            ]
        );

        let read = Wolf.picture_reader(&root, &root, &Value::Null).unwrap();
        assert_eq!(read("Data/Pic/back.png").unwrap(), picture(600, 40, 3));
        assert!(read("../outside.png").is_none() && read("Data/../../x.png").is_none() && read("C:/x.png").is_none());

        let replacement = root.join("new.png");
        std::fs::write(&replacement, picture(64, 48, 200)).unwrap();
        let spec = json!({"replacement": replacement.to_string_lossy()});
        let opts = Opts {
            det: json!({"details": {"readable": true}}),
            source: Some(root.clone()),
            image_specs: vec![("Data/BasicData/Title.png".into(), spec)],
            ..Default::default()
        };
        let work = root.join("work");
        let base = root.join("base");
        std::fs::create_dir_all(&base).unwrap();
        let res = Wolf.apply(&base, &work, &[], &HashMap::new(), &opts).unwrap();
        assert!(res.issues.is_empty(), "{:?}", messages(&res.issues));
        assert_eq!(res.changed, [("Data/BasicData/Title.png".to_string(), "image".to_string())]);
        let shown =
            crate::pictures::picture::decode(&std::fs::read(work.join("Data/BasicData/Title.png")).unwrap()).unwrap();
        assert_eq!((shown.w, shown.h, shown.data[0]), (64, 48, 200));
        // the game's own file is untouched
        assert_eq!(std::fs::read(root.join("Data/BasicData/Title.png")).unwrap(), picture(64, 48, 1));

        let mut opts = opts;
        let issues = Wolf.validate(&base, &work, &[], &HashMap::new(), &res.changed, &mut opts).unwrap();
        assert!(issues.iter().all(|i| i.category != "image"), "{:?}", messages(&issues));
        // a picture of another size is an error
        std::fs::write(work.join("Data/BasicData/Title.png"), picture(10, 10, 1)).unwrap();
        let issues = Wolf.validate(&base, &work, &[], &HashMap::new(), &res.changed, &mut opts).unwrap();
        assert!(issues.iter().any(|i| i.category == "image" && i.severity == "error"));
        let _ = std::fs::remove_dir_all(&root);
    }
}
