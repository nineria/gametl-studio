//! Godot games (Godot 3 and 4). Everything the game uses is in one pack (`gdpck`): `<game>.pck` beside the program,
//! or inside the program itself. Text is read from the pack's scripts (`gdscript`: compiled `.gdc` or source `.gd`)
//! its plain data files (`gddata`: `.tsv`, `.csv`, `.json`, `.txt`) and its scenes and resources (`gdres`: labels,
//! buttons and tooltips placed in the editor). The English goes into a new copy of the pack (or program) with those
//! files replaced; nothing else in it changes.
//!
//! Not read yet: Godot translation files (`.translation`), Dialogic timelines, encrypted packs and scripts, C# games'
//! code.
use super::gddata::{self, Table};
use super::gdpck::{self, Pack};
use super::gdres;
use super::gdscript::{self, Script};
use super::gdtex;
use super::{ApplyResult, GameType, Opts, detail, rel_of};
use crate::project::model::{Issue, Report, TextUnit, preview, scope};
use crate::text::{check_final, has_japanese, has_japanese_prose};
use indexmap::IndexMap;
use regex::Regex;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

const GRAMMAR: &str = gdscript::GRAMMAR;
/// what a file holds, by its extension
const SCRIPTS: &[&str] = &["gdc", "gd"];
const TABLES: &[&str] = &["tsv", "csv"];
const OTHER_DATA: &[&str] = &["json", "txt"];
/// scenes and resources: labels, buttons, tooltips
const RESOURCES: &[&str] = &["scn", "res", "tscn", "tres"];
/// folders and files that hold the developers' tests, backups and tools, not the game's text
static SKIP: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(^|/)(\.godot|\.import|addons|tests?|fixtures|archives?|backups?|bkup|old|docs?|アーカイブ|バックアップ|テスト)(/|$)|(^|/)([^/]*_)?(test|tests|debug|tmp|dev|validator|auto_play|auto_test)(_[^/]*)?\.\w+$")
        .unwrap()
});

// ---------------------------------------------------------------------- pictures
static PIC_TITLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)title|タイトル|logo|ロゴ").unwrap());
static PIC_UI: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(^|[^a-z])(ui|gui|hud|menu|button|btn|window|dialog|option|config|setting|status|label|text)([^a-z]|$)|ボタン|メニュー|設定|ステータス|選択").unwrap()
});
static IMPORT_HASH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"-[0-9a-f]{32}\.[cs]tex$").unwrap());

/// A picture's own file inside a pack entry: the picture of an imported texture, or the entry itself.
fn picture_of(name: &str, raw: Vec<u8>) -> Option<Vec<u8>> {
    if !gdtex::is_texture(name) {
        return Some(raw);
    }
    let t = gdtex::parse(&raw, raw.len())?;
    Some(gdtex::image(&raw, &t).to_vec())
}

/// The game's pictures: imported textures with a PNG or WebP file inside, and plain PNG/JPEG files kept in the pack.
fn inventory_images(p: &Pack) -> Vec<Value> {
    let mut out: Vec<(i64, String, &'static str)> = Vec::new();
    for e in &p.entries {
        let name = gdpck::plain(&e.name);
        let x = ext(name);
        let imported = gdtex::is_texture(name);
        if e.encrypted() || e.size > 64 << 20 || (!imported && SKIP.is_match(name)) {
            continue;
        }
        if !imported && !(["png", "jpg", "jpeg"].contains(&x.as_str()) && !name.starts_with(".godot/")) {
            continue;
        }
        let Ok(head) = p.read_head(name, 160) else { continue };
        let size = if imported {
            gdtex::parse(&head, e.size as usize).and_then(|t| gdtex::dimensions(&head[t.at..]))
        } else {
            gdtex::dimensions(&head)
        };
        // a texture the graphics card reads directly has no picture inside; small ones are icons and tiles
        if (imported && size.is_none()) || size.is_some_and(|(w, h)| w.min(h) < 24) {
            continue;
        }
        let shown = IMPORT_HASH.replace(name.rsplit('/').next().unwrap_or(name), "").into_owned();
        if matches!(stem(&shown), "icon" | "splash") || (imported && SKIP.is_match(&shown)) {
            continue;
        }
        let (reason, prio) = if PIC_TITLE.is_match(&shown) {
            ("title screen", 1)
        } else if PIC_UI.is_match(&shown) || size.is_some_and(|(w, h)| w.max(h) >= 512) {
            ("game screen picture", 2)
        } else {
            ("game picture", 4)
        };
        out.push((prio, name.to_string(), reason));
    }
    out.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
    out.into_iter()
        .map(|(prio, path, reason)| json!({"path": path, "reason": reason, "reachable": true, "priority": prio}))
        .collect()
}

pub struct Godot;

fn ext(name: &str) -> String {
    let base = name.rsplit('/').next().unwrap_or(name);
    base.rsplit_once('.').map_or(String::new(), |(_, e)| e.to_lowercase())
}

fn stem(name: &str) -> &str {
    let base = name.rsplit('/').next().unwrap_or(name);
    base.rsplit_once('.').map_or(base, |(s, _)| s)
}

use super::rmgame::file_name as name_of;

fn files_in(dir: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> =
        std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_file()).collect();
    out.sort();
    out
}

/// The game's pack: `<exe name>.pck`, any other .pck, a program with the pack inside, or a Mac app's Resources pack.
fn find_pack(root: &Path) -> Option<PathBuf> {
    let mut places = vec![root.to_path_buf()];
    if name_of(root).to_lowercase().ends_with(".app") {
        places.insert(0, root.join("Contents").join("Resources"));
    }
    for d in std::fs::read_dir(root).into_iter().flatten().flatten() {
        if name_of(&d.path()).to_lowercase().ends_with(".app") {
            places.push(d.path().join("Contents").join("Resources"));
        }
    }
    for dir in &places {
        let files = files_in(dir);
        let exes: Vec<String> =
            files.iter().filter(|p| ext(&name_of(p)) == "exe").map(|p| stem(&name_of(p)).to_lowercase()).collect();
        let packs: Vec<&PathBuf> =
            files.iter().filter(|p| ext(&name_of(p)) == "pck" && gdpck::find(p) == Some(0)).collect();
        if let Some(p) = packs.iter().find(|p| exes.contains(&stem(&name_of(p)).to_lowercase())).or(packs.first()) {
            return Some((*p).clone());
        }
        // a program with the pack appended (Windows .exe, Linux .x86_64…)
        let mut programs: Vec<&PathBuf> = files
            .iter()
            .filter(|p| {
                let e = ext(&name_of(p));
                e == "exe" || e.starts_with("x86") || e == "arm64" || e.is_empty()
            })
            .collect();
        // a fan-patched copy of the program is the one that gets played (playpage::default_exe starts it)
        programs.sort_by_key(|p| !name_of(p).to_lowercase().contains("patched"));
        for p in programs {
            if gdpck::find(p).is_some_and(|s| s > 0) {
                return Some(p.clone());
            }
        }
    }
    None
}

/// The pack's files GameTL reads text from: scripts and data files, outside test/backup folders.
fn wanted(name: &str) -> bool {
    let e = ext(name);
    if RESOURCES.contains(&e.as_str()) {
        // an exported game keeps its scenes, converted to binary, in .godot/exported/<hash>/export-<hash>-<name>.scn
        let rest = name.strip_prefix(".godot/exported/").unwrap_or(name);
        return !SKIP.is_match(rest) && !name.starts_with(".godot/imported/");
    }
    !SKIP.is_match(name)
        && (SCRIPTS.contains(&e.as_str()) || TABLES.contains(&e.as_str()) || OTHER_DATA.contains(&e.as_str()))
}

/// Does this file have Japanese text at all?
fn has_text(name: &str, raw: &[u8]) -> bool {
    match ext(name).as_str() {
        "gdc" => Script::compiled(raw).is_ok_and(|s| s.literals.iter().any(|l| has_japanese(&l.text))),
        e if RESOURCES.contains(&e) => resource_of(name, raw).is_some_and(|r| r.iter().any(|t| has_japanese(&t.text))),
        _ => std::str::from_utf8(raw).is_ok_and(has_japanese),
    }
}

/// A scene's or resource's strings (None when it can't be read).
fn resource_of(name: &str, raw: &[u8]) -> Option<Vec<gdres::Text>> {
    gdres::Scene::parse(name, raw).map(|s| s.texts().to_vec())
}

/// The readable name of an exported scene (`export-<hash>-title_screen.scn` → `title_screen`).
fn scene_name(inner: &str) -> String {
    static EXPORTED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^export-[0-9a-f]{32}-").unwrap());
    EXPORTED.replace(stem(inner), "").into_owned()
}

/// Properties whose strings are code or file names, never shown.
fn is_code_prop(prop: &str) -> bool {
    let last = prop.rsplit('/').next().unwrap_or(prop);
    matches!(
        last,
        "code" | "source_code" | "script" | "path" | "resource_path" | "resource_name" | "animation" | "autoplay"
    )
}

/// A file of the untouched copy: (path inside the pack, game-relative path, bytes).
struct Source {
    inner: String,
    rel: String,
    raw: Vec<u8>,
}

fn sources(baseline: &Path, det: &Value) -> Vec<Source> {
    let pack = detail(det, "pack");
    let root = baseline.join(pack);
    let mut all = Vec::new();
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            if e.path().is_dir() {
                walk(&e.path(), out);
            } else {
                out.push(e.path());
            }
        }
    }
    walk(&root, &mut all);
    let mut out: Vec<Source> = all
        .into_iter()
        .map(|p| {
            let inner = rel_of(&root, &p);
            Source { rel: format!("{pack}/{inner}"), raw: std::fs::read(&p).unwrap_or_default(), inner }
        })
        .collect();
    out.sort_by(|a, b| a.inner.cmp(&b.inner));
    out
}

fn script_of(s: &Source) -> Option<Script> {
    if ext(&s.inner) == "gdc" {
        Script::compiled(&s.raw).ok()
    } else {
        std::str::from_utf8(&s.raw).ok().map(Script::source)
    }
}

/// The scope a text belongs to: story lines are longer and read as sentences.
fn scope_of(text: &str) -> &'static str {
    if text.contains(['。', '「', '」', '\n']) || text.chars().count() > 24 { scope::DIALOGUE } else { scope::UI }
}

/// Every string some script uses as a name (dictionary key, compared value, node or file name…) → why.
fn names_in(scripts: &[(&Source, Script)]) -> HashMap<String, String> {
    let mut names = HashMap::new();
    for (src, s) in scripts {
        for (lit, uses) in s.literals.iter().zip(gdscript::uses(s)) {
            if let Some(why) = uses.iter().find_map(|u| u.name.clone()) {
                names.entry(lit.text.clone()).or_insert_with(|| format!("{why} in {}", stem(&src.inner)));
            }
        }
    }
    names
}

fn unit(rel: &str, id: String, kind: &str, loc: Value, text: &str, context: String, order: usize) -> TextUnit {
    let mut u = TextUnit::new(format!("{rel}#{id}"), scope_of(text), kind, rel, loc, text.to_string());
    u.context = context;
    u.grammar = GRAMMAR.into();
    u.order = order as i64;
    u
}

fn undecided(u: &mut TextUnit, why: String) {
    u.classification = "uncertain".into();
    u.selected = false;
    u.notes = why;
}

const NAME_NOTE: &str = "The game also uses this text as a name it looks things up by";

impl GameType for Godot {
    fn writes_pictures(&self) -> bool {
        true
    }

    fn picture_reader(&self, _baseline: &Path, source: &Path, det: &Value) -> Option<super::PictureReader> {
        let pack = Pack::open(&source.join(detail(det, "pack"))).ok()?;
        Some(Box::new(move |rel| picture_of(rel, pack.read(rel).ok()?)))
    }

    fn install_notes(&self, det: &Value, _applied: &[(String, String)]) -> Vec<String> {
        vec![format!(
            "Replace {} in the game folder with the one in this patch. Keep the original to go back to Japanese.",
            detail(det, "pack")
        )]
    }

    fn detect(&self, path: &Path) -> Result<Option<Value>, String> {
        let root = super::game_root(path);
        if !root.is_dir() {
            return Ok(None);
        }
        let Some(pack) = find_pack(&root) else { return Ok(None) };
        let name = name_of(&root);
        let rel = rel_of(&root, &pack);
        let dotnet = std::fs::read_dir(&root)
            .into_iter()
            .flatten()
            .flatten()
            .any(|e| name_of(&e.path()).to_lowercase().starts_with("data_") && e.path().is_dir());
        let details = json!({"pack": rel, "embedded": gdpck::find(&pack).is_some_and(|s| s > 0),
                             "exe": super::first_exe(&root), "dotnet": dotnet});
        match Pack::open(&pack) {
            Ok(p) => {
                let mut warnings = Vec::new();
                if dotnet {
                    warnings.push("This game's code is C#: text written in it can't be changed.".into());
                }
                Ok(Some(super::detected("godot", "Godot", &p.version(), 0.9, "", &name, details, warnings)))
            }
            Err(e) => {
                let w = if e == "encrypted" {
                    "This Godot game's files are encrypted; GameTL can't read them.".to_string()
                } else {
                    format!("GameTL can't read this Godot game's pack: {e}")
                };
                Ok(Some(super::detected("godot", "Godot", "encrypted", 0.3, "", &name, details, vec![w])))
            }
        }
    }

    fn baseline_reader<'a>(&self, game: &'a Path, det: &'a Value) -> super::FileReader<'a> {
        let pack = detail(det, "pack");
        let mut open: Option<Option<Pack>> = None;
        Box::new(move |rel| {
            let inner = rel.strip_prefix(pack)?.strip_prefix('/')?;
            let p = open.get_or_insert_with(|| Pack::open(&game.join(pack)).ok());
            p.as_ref()?.read(inner).ok()
        })
    }

    fn baseline_files(&self, game: &Path, det: &Value) -> Result<Vec<(String, String)>, String> {
        let pack = detail(det, "pack");
        let p = Pack::open(&game.join(pack))?;
        let mut out = Vec::new();
        for e in p.entries.iter().filter(|e| !e.encrypted() && wanted(gdpck::plain(&e.name))) {
            let inner = gdpck::plain(&e.name);
            let raw = p.read(inner)?;
            if has_text(inner, &raw) {
                let role = match ext(inner).as_str() {
                    e if SCRIPTS.contains(&e) => "script",
                    e if RESOURCES.contains(&e) => "scene",
                    _ => "data",
                };
                out.push((format!("{pack}/{inner}"), role.to_string()));
            }
        }
        Ok(out)
    }

    fn extract(&self, baseline: &Path, det: &Value, opts: &Opts) -> Result<Vec<TextUnit>, String> {
        let srcs = sources(baseline, det);
        let scripts: Vec<(&Source, Script)> = srcs
            .iter()
            .filter(|s| SCRIPTS.contains(&ext(&s.inner).as_str()))
            .filter_map(|s| script_of(s).map(|sc| (s, sc)))
            .collect();
        let names = names_in(&scripts);
        let keep = &opts.keep_terms;
        let mut units = Vec::new();
        for (src, s) in &scripts {
            for (i, (lit, uses)) in s.literals.iter().zip(gdscript::uses(s)).enumerate() {
                if !has_japanese_prose(&lit.text, GRAMMAR, keep) || gdscript::is_path(&lit.text) {
                    continue;
                }
                if !uses.is_empty() && uses.iter().all(|u| u.debug) {
                    continue; // only ever printed to the developer's console
                }
                let hint = uses.iter().map(|u| u.hint.as_str()).find(|h| !h.is_empty()).unwrap_or("");
                let ctx = if hint.is_empty() {
                    stem(&src.inner).to_string()
                } else {
                    format!("{}: {hint}", stem(&src.inner))
                };
                let n = units.len();
                let mut u = unit(&src.rel, format!("s{i}"), "script-text", json!({"lit": i}), &lit.text, ctx, n);
                if let Some(why) = names.get(&lit.text) {
                    undecided(&mut u, format!("{NAME_NOTE} ({why}); translating it may break the game."));
                } else if s.tokens.is_none() {
                    undecided(&mut u, "GameTL can't tell how this script uses this text.".into());
                }
                units.push(u);
            }
        }
        // a game that keeps its text in tables with language columns looks up the rest of its tables' Japanese
        let localized = srcs.iter().any(|s| {
            TABLES.contains(&ext(&s.inner).as_str())
                && Table::parse(&s.raw, ext(&s.inner) == "csv").is_some_and(|t| t.languages())
        });
        for src in &srcs {
            let e = ext(&src.inner);
            if TABLES.contains(&e.as_str()) {
                let Some(t) = Table::parse(&src.raw, e == "csv") else { continue };
                for c in t.cells() {
                    if !has_japanese_prose(&c.text, GRAMMAR, keep) {
                        continue;
                    }
                    let mut ctx = format!("{} row {}, column {}", stem(&src.inner), c.row + 1, c.header);
                    let near = t.before(&c, 2);
                    if !near.is_empty() {
                        ctx.push_str(&format!(" — before: {}", near.join(" / ")));
                    }
                    let n = units.len();
                    let loc = json!({"row": c.row, "col": c.col, "to": c.to});
                    let mut u = unit(&src.rel, format!("r{}c{}", c.row, c.col), "table-cell", loc, &c.text, ctx, n);
                    if let Some(why) = names.get(&c.text) {
                        undecided(&mut u, format!("{NAME_NOTE} ({why}); translating it may break the game."));
                    } else if localized && !c.paired && !c.in_language_table {
                        undecided(&mut u, "This game keeps its shown text in tables with a column per language; this                             table has none, so its Japanese is probably names or the developers' notes."
                            .into());
                    } else if !c.sure {
                        undecided(
                            &mut u,
                            format!("The column \"{}\" may hold names the game looks things up by.", c.header),
                        );
                    }
                    units.push(u);
                }
            } else if RESOURCES.contains(&e.as_str()) {
                let Some(texts) = resource_of(&src.inner, &src.raw) else { continue };
                let scene = scene_name(&src.inner);
                for (i, t) in texts.iter().enumerate() {
                    if !has_japanese_prose(&t.text, GRAMMAR, keep)
                        || is_code_prop(&t.prop)
                        || gdscript::is_path(&t.text)
                    {
                        continue;
                    }
                    let what = match (t.owner.is_empty(), t.prop.is_empty()) {
                        (false, false) => format!("{}.{}", t.owner, t.prop),
                        (true, false) => t.prop.clone(),
                        _ => t.owner.clone(),
                    };
                    let ctx = if what.is_empty() { scene.clone() } else { format!("{scene}: {what}") };
                    let n = units.len();
                    let loc = json!({"t": i});
                    let mut u = unit(&src.rel, format!("t{i}"), "scene-text", loc, &t.text, ctx, n);
                    if let Some(why) = names.get(&t.text) {
                        undecided(&mut u, format!("{NAME_NOTE} ({why}); translating it may break the game."));
                    } else if !gdres::shown(&t.prop) {
                        let what = if t.prop.is_empty() {
                            "an unknown property".to_string()
                        } else {
                            format!("\"{}\"", t.prop)
                        };
                        undecided(&mut u, format!("Stored in {what}, which may not be shown to the player."));
                    }
                    units.push(u);
                }
            } else if e == "json" {
                let Ok(v) = serde_json::from_slice::<Value>(&src.raw) else { continue };
                for (k, (path, text)) in gddata::json_strings(&v).into_iter().enumerate() {
                    if !has_japanese_prose(&text, GRAMMAR, keep) {
                        continue;
                    }
                    let keys: Vec<String> =
                        path.iter().map(|p| p.as_str().map_or(p.to_string(), String::from)).collect();
                    let ctx = format!("{}: {}", stem(&src.inner), keys.join("."));
                    let n = units.len();
                    let mut u = unit(&src.rel, format!("j{k}"), "json-text", json!({"path": path}), &text, ctx, n);
                    if let Some(why) = names.get(&text) {
                        undecided(&mut u, format!("{NAME_NOTE} ({why}); translating it may break the game."));
                    }
                    units.push(u);
                }
            } else if e == "txt" {
                let Ok(text) = std::str::from_utf8(&src.raw) else { continue };
                for (k, line) in text.split('\n').enumerate() {
                    let line = line.trim_end_matches('\r');
                    if !has_japanese_prose(line, GRAMMAR, keep) {
                        continue;
                    }
                    let n = units.len();
                    let ctx = format!("{} line {}", stem(&src.inner), k + 1);
                    let mut u = unit(&src.rel, format!("L{k}"), "text-line", json!({"line": k}), line, ctx, n);
                    undecided(&mut u, "A text file in the game's pack: the game may or may not show it.".into());
                    units.push(u);
                }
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
        let srcs = sources(baseline, det);
        if srcs.iter().any(|s| {
            TABLES.contains(&ext(&s.inner).as_str())
                && Table::parse(&s.raw, ext(&s.inner) == "csv").is_some_and(|t| t.cells().iter().any(|c| c.paired))
        }) {
            rep.notes.push(Value::from(
                "This game has its own English for most of its text. GameTL translates only the lines that have no \
                 English yet; choose English in the game's language setting to see them.",
            ));
        }
        for s in srcs.iter().filter(|s| ext(&s.inner) == "gdc") {
            match Script::compiled(&s.raw) {
                Err(e) => rep.unsupported.push(json!({"path": s.rel, "reason": e})),
                Ok(sc) if sc.godot3() => rep.unsupported.push(json!({"path": s.rel,
                    "reason": "a Godot 3 compiled script: GameTL can't tell which of its texts are names, so they wait for a decision"})),
                Ok(_) => {}
            }
        }
        // what the pack holds that GameTL doesn't read yet
        let pack = detail(det, "pack");
        if let Some(src) = &opts.source
            && let Ok(p) = Pack::open(&src.join(pack))
        {
            let mut skipped = 0;
            let mut later: IndexMap<&str, usize> = IndexMap::new();
            for e in &p.entries {
                let name = gdpck::plain(&e.name);
                if e.encrypted() {
                    *later.entry("encrypted files").or_default() += 1;
                    continue;
                }
                let x = ext(name);
                let kind = match x.as_str() {
                    "translation" => "Godot translation files",
                    "dtl" => "Dialogic timelines",
                    "gde" => "encrypted scripts",
                    x if [SCRIPTS, TABLES, OTHER_DATA, RESOURCES].concat().contains(&x)
                        && !wanted(name)
                        && !name.starts_with(".godot/imported/") =>
                    {
                        skipped += 1;
                        continue;
                    }
                    _ => continue,
                };
                if e.size < 64 << 20 && p.read(name).is_ok_and(|b| has_japanese(&String::from_utf8_lossy(&b))) {
                    *later.entry(kind).or_default() += 1;
                }
            }
            rep.images = inventory_images(&p);
            for (kind, n) in later {
                rep.unsupported
                    .push(json!({"path": pack, "reason": format!("{n} {kind} with Japanese text: not read yet")}));
            }
            if skipped > 0 {
                rep.notes.push(Value::from(format!(
                    "{skipped} scripts and data files in test, backup or add-on folders were left out."
                )));
            }
        }
        let files = units.iter().map(|u| u.file.as_str()).collect::<std::collections::HashSet<_>>().len();
        rep.notes.push(Value::from(format!(
            "Godot {}: {} texts in {files} files, {} pictures. The English goes into a new copy of {pack} with those \
             files replaced.",
            det.get("version").and_then(Value::as_str).unwrap_or(""),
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
        let pack = detail(&opts.det, "pack");
        let mut by_file: IndexMap<&str, Vec<(&TextUnit, &String)>> = IndexMap::new();
        for u in units {
            if u.classification == "internal" {
                continue;
            }
            if let Some(t) = tr.get(&u.uid) {
                by_file.entry(u.file.as_str()).or_default().push((u, t));
            }
        }
        let mut replace: HashMap<String, Vec<u8>> = HashMap::new();
        for (rel, list) in by_file {
            let Some(inner) = rel.strip_prefix(pack).and_then(|r| r.strip_prefix('/')) else { continue };
            let Ok(raw) = std::fs::read(baseline.join(rel)) else {
                res.skipped.extend(list.iter().map(|(u, _)| (u.uid.clone(), "the file is missing".to_string())));
                continue;
            };
            let src = Source { inner: inner.to_string(), rel: rel.to_string(), raw };
            let e = ext(inner);
            let out = if SCRIPTS.contains(&e.as_str()) {
                let Some(s) = script_of(&src) else {
                    res.skipped
                        .extend(list.iter().map(|(u, _)| (u.uid.clone(), "the script can't be read".to_string())));
                    continue;
                };
                let mut new = HashMap::new();
                for (u, t) in &list {
                    match u.locator["lit"].as_u64().map(|i| i as usize).filter(|&i| i < s.literals.len()) {
                        Some(i) if s.literals[i].text == u.source => {
                            new.insert(i, (*t).clone());
                        }
                        _ => res.skipped.push((u.uid.clone(), "the text is no longer where it was".into())),
                    }
                }
                s.rewrite(&new)?
            } else if TABLES.contains(&e.as_str()) {
                let Some(mut t) = Table::parse(&src.raw, e == "csv") else { continue };
                for (u, text) in &list {
                    let at = |k: &str| u.locator[k].as_u64().unwrap_or(u64::MAX) as usize;
                    if !t.set(at("row"), at("to"), text) {
                        res.skipped.push((u.uid.clone(), "the row is no longer there".into()));
                    }
                }
                t.write()
            } else if RESOURCES.contains(&e.as_str()) {
                let Some(scene) = gdres::Scene::parse(&src.inner, &src.raw) else {
                    res.skipped
                        .extend(list.iter().map(|(u, _)| (u.uid.clone(), "the scene can't be read".to_string())));
                    continue;
                };
                let texts = scene.texts();
                let mut new = HashMap::new();
                for (u, t) in &list {
                    match u.locator["t"].as_u64().map(|i| i as usize).filter(|&i| i < texts.len()) {
                        Some(i) if texts[i].text == u.source => {
                            new.insert(i, (*t).clone());
                        }
                        _ => res.skipped.push((u.uid.clone(), "the text is no longer where it was".into())),
                    }
                }
                scene.rewrite(&new)
            } else if e == "json" {
                let Ok(mut v) = serde_json::from_slice::<Value>(&src.raw) else { continue };
                for (u, text) in &list {
                    let path = u.locator["path"].as_array().cloned().unwrap_or_default();
                    match gddata::json_at(&mut v, &path) {
                        Some(slot) if slot.as_str() == Some(u.source.as_str()) => *slot = Value::from(text.as_str()),
                        _ => res.skipped.push((u.uid.clone(), "the text is no longer where it was".into())),
                    }
                }
                let pretty = src.raw.contains(&b'\n');
                let s = if pretty { serde_json::to_string_pretty(&v) } else { serde_json::to_string(&v) };
                s.map_err(|e| e.to_string())?.into_bytes()
            } else {
                let text = String::from_utf8_lossy(&src.raw).into_owned();
                let mut lines: Vec<String> = text.split('\n').map(String::from).collect();
                for (u, t) in &list {
                    let k = u.locator["line"].as_u64().unwrap_or(u64::MAX) as usize;
                    match lines.get_mut(k) {
                        Some(l) => {
                            let cr = l.ends_with('\r');
                            *l = t.replace('\n', " ");
                            if cr {
                                l.push('\r');
                            }
                        }
                        None => res.skipped.push((u.uid.clone(), "the line is no longer there".into())),
                    }
                }
                lines.join("\n").into_bytes()
            };
            replace.insert(inner.to_string(), out);
        }
        if replace.is_empty() && opts.image_specs.is_empty() {
            return Ok(res);
        }
        let source = opts.source.as_deref().ok_or("the game folder is missing")?;
        let p = Pack::open(&source.join(pack))?;
        let done = super::side_by_side(&opts.image_specs, super::cores(), |(rel, spec)| {
            let raw = p.read(rel).map_err(|_| super::CANT_READ.to_string())?;
            let tex = if gdtex::is_texture(rel) {
                Some(gdtex::parse(&raw, raw.len()).ok_or_else(|| super::CANT_READ.to_string())?)
            } else {
                None
            };
            let file = tex.as_ref().map_or(raw.as_slice(), |t| gdtex::image(&raw, t));
            let (data, problems) = crate::pictures::picture::apply_spec(file, spec)?;
            let data = match (data, &tex) {
                (Some(d), Some(t)) => {
                    Some(gdtex::rewrite(&raw, t, &d).ok_or("this kind of Godot texture can't be written yet")?)
                }
                (d, _) => d,
            };
            Ok::<_, String>((data, problems))
        });
        for ((rel, _), one) in opts.image_specs.iter().zip(done) {
            let (data, problems) = one?;
            for pr in problems {
                let bad = ["outside", "dimensions", "size"].iter().any(|w| pr.contains(w));
                res.issues.push(Issue::new(if bad { "error" } else { "warning" }, "image", pr).file(rel));
            }
            if let Some(data) = data {
                replace.insert(rel.clone(), data);
            }
        }
        if replace.is_empty() {
            return Ok(res);
        }
        let dest = work.join(pack);
        if let Some(d) = dest.parent() {
            std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
        }
        p.rebuild(&dest, &replace)?;
        res.changed.push((pack.to_string(), "data".into()));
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
            for p in check_final(&u.source, t, &u.grammar, &u.line_policy, &opts.keep_terms) {
                let sev = if p.contains("control") || p.contains("blank") { "error" } else { "warning" };
                issues.push(Issue::new(sev, "translation", p).file(&u.file).uid(&u.uid).preview(preview(t, 80)));
            }
        }
        let pack = detail(&opts.det, "pack");
        if applied.iter().any(|(r, _)| *r == pack) {
            let written = match Pack::open(&work.join(pack)) {
                Ok(p) => p,
                Err(e) => {
                    issues.push(
                        Issue::new("error", "structure", format!("the written pack can't be read: {e}")).file(pack),
                    );
                    return Ok(issues);
                }
            };
            let mut files: Vec<&str> =
                units.iter().filter(|u| tr.contains_key(&u.uid)).map(|u| u.file.as_str()).collect();
            files.sort();
            files.dedup();
            for rel in files {
                let Some(inner) = rel.strip_prefix(pack).and_then(|r| r.strip_prefix('/')) else { continue };
                let (Ok(after), Ok(before)) = (written.read(inner), std::fs::read(baseline.join(rel))) else {
                    issues.push(
                        Issue::new("error", "structure", "a translated file is missing from the written pack")
                            .file(rel),
                    );
                    continue;
                };
                let e = ext(inner);
                let problem = if e == "gdc" {
                    match (Script::compiled(&before), Script::compiled(&after)) {
                        (Ok(a), Ok(b)) if a.literals.len() == b.literals.len() && a.tokens == b.tokens => None,
                        (_, Err(err)) => Some(format!("the written script can't be read: {err}")),
                        _ => Some("the written script's code changed".to_string()),
                    }
                } else if e == "gd" {
                    let (a, b) = (
                        Script::source(&String::from_utf8_lossy(&before)),
                        Script::source(&String::from_utf8_lossy(&after)),
                    );
                    (a.tokens != b.tokens).then(|| "the written script's code changed".to_string())
                } else if TABLES.contains(&e.as_str()) {
                    let csv = e == "csv";
                    match (Table::parse(&before, csv), Table::parse(&after, csv)) {
                        (Some(a), Some(b)) if a.rows.len() == b.rows.len() => None,
                        _ => Some("the written table has a different number of rows".to_string()),
                    }
                } else if RESOURCES.contains(&e.as_str()) {
                    match (resource_of(inner, &before), resource_of(inner, &after)) {
                        (Some(a), Some(b)) if a.len() == b.len() => None,
                        (_, None) => Some("the written scene can't be read".to_string()),
                        _ => Some("the written scene has a different number of texts".to_string()),
                    }
                } else if e == "json" {
                    serde_json::from_slice::<Value>(&after)
                        .err()
                        .map(|err| format!("the written JSON can't be read: {err}"))
                } else {
                    None
                };
                if let Some(p) = problem {
                    issues.push(Issue::new("error", "structure", p).file(rel));
                }
            }
        }
        if applied.iter().any(|(r, _)| *r == pack)
            && let (Some(source), Ok(written)) = (opts.source.as_deref(), Pack::open(&work.join(pack)))
            && let Ok(original) = Pack::open(&source.join(pack))
        {
            for (rel, _) in &opts.image_specs {
                let size = |p: &Pack| {
                    let raw = p.read(rel).ok()?;
                    crate::pictures::picture::decode(&picture_of(rel, raw)?).ok().map(|im| (im.w, im.h, im.size_text()))
                };
                match (size(&original), size(&written)) {
                    (Some(a), Some(b)) if (a.0, a.1) == (b.0, b.1) => {}
                    (Some(a), Some(b)) => issues.push(
                        Issue::new("error", "image", format!("size {} differs from the original {}", b.2, a.2))
                            .file(rel),
                    ),
                    (_, None) => {
                        issues.push(Issue::new("error", "image", "the written picture can't be read back").file(rel))
                    }
                    _ => {}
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

#[cfg(test)]
mod tests {
    use super::super::gdtex::tests::{make, png};
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("gametl-godot-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn messages(issues: &[Issue]) -> Vec<&str> {
        issues.iter().map(|i| i.message.as_str()).collect()
    }

    #[test]
    fn pictures_are_listed_read_and_written_back_into_the_pack() {
        let hash = "0123456789abcdef0123456789abcdef";
        let title = format!(".godot/imported/title.png-{hash}.ctex");
        let tiny = format!(".godot/imported/dot.png-{hash}.ctex");
        let card = format!(".godot/imported/bg.png-{hash}.ctex");
        let old = png(48, 40, 10);
        let (title_file, tiny_file) = (make(false, &old, false, 1), make(true, &png(8, 8, 1), false, 0));
        let mut card_file = make(false, &png(48, 48, 1), false, 0);
        card_file.truncate(60);
        card_file[40..].fill(7);
        let raw_png = png(30, 30, 5);
        let pack = super::super::gdpck::tests::make(
            3,
            &[
                (&title, &title_file),
                (&tiny, &tiny_file),
                (&card, &card_file),
                ("art/menu.png", &raw_png),
                ("data/a.txt", b"hello"),
            ],
        );
        let game = tmp("game");
        std::fs::write(game.join("game.pck"), pack).unwrap();
        let det = Godot.detect(&game).unwrap().unwrap();
        let opts = Opts { det: det.clone(), source: Some(game.clone()), ..Default::default() };

        // listed: the title first; the 8 px one and the card-compressed one are left out
        let rep = Godot.inventory(&tmp("base"), &det, &opts).unwrap();
        let listed: Vec<(&str, i64)> =
            rep.images.iter().map(|v| (v["path"].as_str().unwrap(), v["priority"].as_i64().unwrap())).collect();
        assert_eq!(listed, [(title.as_str(), 1), ("art/menu.png", 2)]);

        // read: the picture inside the texture, or the plain file
        let read = Godot.picture_reader(&game, &game, &det).unwrap();
        assert_eq!(read(&title).unwrap(), old);
        assert_eq!(read("art/menu.png").unwrap(), raw_png);
        assert!(read("nothing.png").is_none());

        // written: a same-size replacement lands in the new pack, in the old texture's frame
        let new = png(48, 40, 200);
        let rfile = game.join("new.png");
        std::fs::write(&rfile, &new).unwrap();
        let plain = game.join("menu.png");
        std::fs::write(&plain, png(30, 30, 99)).unwrap();
        let specs = vec![
            (title.clone(), json!({"replacement": rfile.to_string_lossy()})),
            ("art/menu.png".to_string(), json!({"replacement": plain.to_string_lossy()})),
        ];
        let mut opts = Opts { image_specs: specs, ..opts };
        let work = tmp("work");
        let res = Godot.apply(&tmp("base"), &work, &[], &HashMap::new(), &opts).unwrap();
        assert!(res.issues.is_empty(), "{:?}", messages(&res.issues));
        assert_eq!(res.changed, [("game.pck".to_string(), "data".to_string())]);
        let out = Pack::open(&work.join("game.pck")).unwrap();
        let raw = out.read(&title).unwrap();
        let t = gdtex::parse(&raw, raw.len()).unwrap();
        assert_eq!(gdtex::image(&raw, &t), new.as_slice());
        assert_eq!(out.read(&tiny).unwrap(), tiny_file);
        let shown = crate::pictures::picture::decode(&out.read("art/menu.png").unwrap()).unwrap();
        assert_eq!((shown.w, shown.h, shown.data[0]), (30, 30, 99));

        // the check reads the pictures back and finds nothing wrong
        let applied = [("game.pck".to_string(), "data".to_string())];
        let issues = Godot.validate(&tmp("base"), &work, &[], &HashMap::new(), &applied, &mut opts).unwrap();
        assert!(issues.iter().all(|i| i.category != "image"), "{:?}", messages(&issues));
    }
}
