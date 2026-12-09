//! Checking an applied RPG Maker MV/MZ tree against its immutable baseline (adapters/rpgmaker/validate.py).
use super::jsscan::{self, has_escapes, rx};
use super::rmapply::{get_nested, get_ref};
use super::rmextract::{ASSET_KEY_KINDS, EDITOR_ONLY_FILES, is_db_file, is_map_file, plugin_text};
use super::rmgame::{self, GameInfo, file_name, load_plugins, py, read_json};
use super::{cores, side_by_side, sorted_files};
use crate::project::model::{Issue, TextUnit, preview};
use crate::pyjson;
use crate::pystr::{self, repr, repr_value, str_value};
use crate::text::{JP_PUNCT, check_final, has_japanese, has_japanese_prose, is_match};
use indexmap::IndexMap;
use regex::Regex;
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

static SRC_CODES: LazyLock<Regex> = LazyLock::new(|| rx(r"\\[A-Za-z]+\d*(?:\[[^\]]*\])?|%\d+"));

fn code(c: &Value) -> Option<i64> {
    c.get("code").and_then(Value::as_i64)
}

fn is_command_list(v: &[Value]) -> bool {
    !v.is_empty() && v.iter().all(|c| c.get("code").is_some())
}

/// Consecutive 401/405 commands collapsed: (start, count, code or None).
fn runs(lst: &[Value]) -> Vec<(usize, usize, Option<i64>)> {
    let (mut out, mut i) = (Vec::new(), 0);
    while i < lst.len() {
        match code(&lst[i]) {
            Some(c @ (401 | 405)) => {
                let mut j = i;
                while j < lst.len() && code(&lst[j]) == Some(c) {
                    j += 1;
                }
                out.push((i, j - i, Some(c)));
                i = j;
            }
            _ => {
                out.push((i, 1, None));
                i += 1;
            }
        }
    }
    out
}

/// One group of commands in the baseline and in the written file.
#[derive(Clone, Copy)]
pub struct Pair {
    pub bs: usize,
    pub bc: usize,
    pub ws: usize,
    pub wc: usize,
    pub code: Option<i64>,
}

/// Baseline and work command groups paired; None if shapes differ.
fn align(base: &[Value], work: &[Value]) -> Option<Vec<Pair>> {
    let (b, w) = (runs(base), runs(work));
    if b.len() != w.len() {
        return None;
    }
    let mut pairs = Vec::with_capacity(b.len());
    for ((bs, bc, bcode), (ws, wc, wcode)) in b.into_iter().zip(w) {
        if bcode != wcode
            || (bcode.is_none()
                && code(&base[bs]) != code(&work[ws])
                && !super::rmapply::is_quiz_edit(&base[bs], &work[ws]))
        {
            return None;
        }
        pairs.push(Pair { bs, bc, ws, wc, code: bcode });
    }
    Some(pairs)
}

/// A list's pairs, None when the shapes differ.
type Aligned = Arc<Option<Vec<Pair>>>;

/// Alignments of the command lists of one pair of files, each list once: re-aligning a whole list for every reference
/// in it made checking quadratic.
#[derive(Default)]
pub struct Memo {
    known: HashMap<(usize, usize), Option<Aligned>>,
}

impl Memo {
    /// None: not command lists. Some(None): lists whose shapes differ.
    fn aligned(&mut self, b: &[Value], w: &[Value]) -> Option<Aligned> {
        let key = (b.as_ptr() as usize + b.len(), w.as_ptr() as usize + w.len());
        self.known
            .entry(key)
            .or_insert_with(|| (is_command_list(b) && is_command_list(w)).then(|| Arc::new(align(b, w))))
            .clone()
    }
}

fn mapped_index(pairs: &[Pair], key: usize) -> Option<usize> {
    let i = pairs.partition_point(|p| p.bs <= key).checked_sub(1)?;
    let p = pairs[i];
    if !(p.bs <= key && key < p.bs + p.bc) {
        return None;
    }
    match p.code {
        None => Some(p.ws),
        Some(_) if p.bc == p.wc => Some(p.ws + (key - p.bs)),
        Some(_) => None,
    }
}

/// A baseline JSON path mapped into the work tree, following 401/405 re-flow inside command lists; None when the target
/// no longer exists (e.g. inside a re-flowed block).
pub fn translate_path(base: &Value, work: &Value, path: &[Value], memo: &mut Memo) -> Option<Vec<Value>> {
    let mut out = Vec::with_capacity(path.len());
    let (mut b, mut w) = (base, work);
    for (at, key) in path.iter().enumerate() {
        if key.as_str() == Some("@json") {
            // the rest of the path walks decoded values, whose alignments aren't remembered
            let (db, dw) = (pyjson::loads(b.as_str()?).ok()?, pyjson::loads(w.as_str()?).ok()?);
            out.push(key.clone());
            out.extend(translate_path(&db, &dw, &path[at + 1..], &mut Memo::default())?);
            return Some(out);
        }
        let idx = key.as_u64().map(|n| n as usize);
        if let (Some(k), Value::Array(ba), Value::Array(wa)) = (idx, b, w)
            && let Some(al) = memo.aligned(ba, wa)
        {
            let pairs = al.as_ref().as_ref()?;
            let m = mapped_index(pairs, k)?;
            b = ba.get(k)?;
            w = wa.get(m)?;
            out.push(json!(m));
            continue;
        }
        b = plain_step(b, key)?;
        w = plain_step(w, key)?;
        out.push(key.clone());
    }
    Some(out)
}

fn plain_step<'a>(node: &'a Value, key: &Value) -> Option<&'a Value> {
    get_ref(node, std::slice::from_ref(key))
}

/// (path, folder, name) of the known resource references in a data file.
type AssetRef = (Vec<Value>, &'static str, Value);

fn with(base: &[Value], more: &[Value]) -> Vec<Value> {
    let mut p = base.to_vec();
    p.extend_from_slice(more);
    p
}

fn cmd_refs(lst: &[Value], base: &[Value], out: &mut Vec<AssetRef>) {
    let or_null = |v: Option<&Value>| v.cloned().unwrap_or(Value::Null);
    for (i, c) in lst.iter().enumerate() {
        let empty = Vec::new();
        let p = c.get("parameters").and_then(Value::as_array).unwrap_or(&empty);
        let here = |more: &[Value]| {
            let mut x = with(base, &[json!(i), json!("parameters")]);
            x.extend_from_slice(more);
            x
        };
        let folder = match code(c) {
            Some(241 | 132) => Some("audio/bgm"),
            Some(245) => Some("audio/bgs"),
            Some(249 | 133 | 139) => Some("audio/me"),
            Some(250) => Some("audio/se"),
            _ => None,
        };
        match (code(c), folder) {
            (_, Some(f)) if p.first().is_some_and(Value::is_object) => {
                out.push((here(&[json!(0), json!("name")]), f, or_null(p[0].get("name"))));
            }
            (Some(140), _) if p.len() > 1 && p[1].is_object() => {
                out.push((here(&[json!(1), json!("name")]), "audio/bgm", or_null(p[1].get("name"))));
            }
            (Some(101), _) if p.first().is_some_and(Value::is_string) => {
                out.push((here(&[json!(0)]), "img/faces", p[0].clone()));
            }
            (Some(231), _) if p.len() > 1 => out.push((here(&[json!(1)]), "img/pictures", p[1].clone())),
            (Some(283), _) if p.len() > 1 => {
                out.push((here(&[json!(0)]), "img/battlebacks1", p[0].clone()));
                out.push((here(&[json!(1)]), "img/battlebacks2", p[1].clone()));
            }
            (Some(284), _) if !p.is_empty() => out.push((here(&[json!(0)]), "img/parallaxes", p[0].clone())),
            (Some(322), _) if p.len() > 5 => {
                out.push((here(&[json!(1)]), "img/characters", p[1].clone()));
                out.push((here(&[json!(3)]), "img/faces", p[3].clone()));
                out.push((here(&[json!(5)]), "img/sv_actors", p[5].clone()));
            }
            (Some(323), _) if p.len() > 1 => out.push((here(&[json!(1)]), "img/characters", p[1].clone())),
            (Some(261), _) if !p.is_empty() => out.push((here(&[json!(0)]), "movies", p[0].clone())),
            (Some(205), _) if p.len() > 1 && p[1].is_object() => {
                for (ri, rc) in p[1].get("list").and_then(Value::as_array).into_iter().flatten().enumerate() {
                    let rp = rc.get("parameters").and_then(Value::as_array);
                    let first = rp.and_then(|r| r.first());
                    let at = here(&[json!(1), json!("list"), json!(ri), json!("parameters"), json!(0)]);
                    if code(rc) == Some(44) && first.is_some_and(Value::is_object) {
                        let mut named = at;
                        named.push(json!("name"));
                        out.push((named, "audio/se", or_null(first.and_then(|f| f.get("name")))));
                    } else if code(rc) == Some(41)
                        && let Some(f) = first
                    {
                        out.push((at, "img/characters", f.clone()));
                    }
                }
            }
            _ => {}
        }
    }
}

fn asset_refs(rel: &str, obj: &Value) -> Vec<AssetRef> {
    let name = rel.rsplit('/').next().unwrap_or(rel);
    let stem = rmgame::stem(name);
    let mut out: Vec<AssetRef> = Vec::new();
    let or_null = |v: Option<&Value>| v.cloned().unwrap_or(Value::Null);
    let list_of = |v: &Value| -> Vec<Value> { v.get("list").and_then(Value::as_array).cloned().unwrap_or_default() };
    if stem == "System" {
        for k in ["titleBgm", "battleBgm", "victoryMe", "defeatMe", "gameoverMe"] {
            if let Some(m) = obj.get(k).filter(|v| v.is_object()) {
                let folder = if k.ends_with("Me") { "audio/me" } else { "audio/bgm" };
                out.push((vec![json!(k), json!("name")], folder, or_null(m.get("name"))));
            }
        }
        for (i, s) in obj.get("sounds").and_then(Value::as_array).into_iter().flatten().enumerate() {
            if s.is_object() {
                out.push((vec![json!("sounds"), json!(i), json!("name")], "audio/se", or_null(s.get("name"))));
            }
        }
        out.push((vec![json!("title1Name")], "img/titles1", or_null(obj.get("title1Name"))));
        out.push((vec![json!("title2Name")], "img/titles2", or_null(obj.get("title2Name"))));
        for v in ["boat", "ship", "airship"] {
            if let Some(m) = obj.get(v).filter(|x| x.is_object()) {
                out.push((vec![json!(v), json!("characterName")], "img/characters", or_null(m.get("characterName"))));
                if let Some(b) = m.get("bgm").filter(|x| x.is_object()) {
                    out.push((vec![json!(v), json!("bgm"), json!("name")], "audio/bgm", or_null(b.get("name"))));
                }
            }
        }
    } else if stem == "Actors" {
        for (i, a) in obj.as_array().into_iter().flatten().enumerate() {
            if crate::library::truthy(a) {
                out.push((vec![json!(i), json!("characterName")], "img/characters", or_null(a.get("characterName"))));
                out.push((vec![json!(i), json!("faceName")], "img/faces", or_null(a.get("faceName"))));
                out.push((vec![json!(i), json!("battlerName")], "img/sv_actors", or_null(a.get("battlerName"))));
            }
        }
    } else if stem == "Enemies" {
        for (i, e) in obj.as_array().into_iter().flatten().enumerate() {
            if crate::library::truthy(e) {
                out.push((
                    vec![json!(i), json!("battlerName")],
                    "img/sv_enemies|img/enemies",
                    or_null(e.get("battlerName")),
                ));
            }
        }
    } else if is_map_file(stem) {
        for (k, folder) in [("bgm", "audio/bgm"), ("bgs", "audio/bgs")] {
            if let Some(m) = obj.get(k).filter(|v| v.is_object()) {
                out.push((vec![json!(k), json!("name")], folder, or_null(m.get("name"))));
            }
        }
        out.push((vec![json!("parallaxName")], "img/parallaxes", or_null(obj.get("parallaxName"))));
        for (ei, ev) in obj.get("events").and_then(Value::as_array).into_iter().flatten().enumerate() {
            for (pi, page) in ev.get("pages").and_then(Value::as_array).into_iter().flatten().enumerate() {
                let head = [json!("events"), json!(ei), json!("pages"), json!(pi)];
                let name = page.get("image").and_then(|x| x.get("characterName"));
                out.push((with(&head, &[json!("image"), json!("characterName")]), "img/characters", or_null(name)));
                cmd_refs(&list_of(page), &with(&head, &[json!("list")]), &mut out);
            }
        }
    } else if stem == "CommonEvents" {
        for (i, ev) in obj.as_array().into_iter().flatten().enumerate() {
            if crate::library::truthy(ev) {
                cmd_refs(&list_of(ev), &[json!(i), json!("list")], &mut out);
            }
        }
    } else if stem == "Troops" {
        for (i, tr) in obj.as_array().into_iter().flatten().enumerate() {
            for (pi, page) in tr.get("pages").and_then(Value::as_array).into_iter().flatten().enumerate() {
                cmd_refs(&list_of(page), &[json!(i), json!("pages"), json!(pi), json!("list")], &mut out);
            }
        }
    }
    out
}

fn asset_exists(info: &GameInfo, folder: &str, name: &Value, extra: &HashSet<String>) -> bool {
    let Some(n) = name.as_str().filter(|n| !n.is_empty()) else { return true };
    folder
        .split('|')
        .any(|f| info.assets.get(f).is_some_and(|names| names.contains(n)) || extra.contains(&format!("{f}/{n}")))
}

fn type_name(v: &Value) -> &'static str {
    match v {
        Value::Null => "NoneType",
        Value::Bool(_) => "bool",
        Value::Number(n) if n.is_f64() => "float",
        Value::Number(_) => "int",
        Value::String(_) => "str",
        Value::Array(_) => "list",
        Value::Object(_) => "dict",
    }
}

fn path_repr(path: &[Value]) -> String {
    repr_value(&Value::Array(path.to_vec()))
}

fn key_of(path: &[Value]) -> String {
    pyjson::dumps(&Value::Array(path.to_vec()), false)
}

fn numbers_equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x == y || x.as_f64() == y.as_f64(),
        _ => a == b,
    }
}

/// Parsed files, kept while they are used (the checks read the same big files again and again).
#[derive(Default)]
struct Cache {
    files: Mutex<IndexMap<PathBuf, Arc<Value>>>,
}

impl Cache {
    fn json(&self, path: &Path) -> Result<Arc<Value>, String> {
        if let Some(v) = self.files.lock().unwrap().get(path) {
            return Ok(v.clone());
        }
        let v = Arc::new(read_json(path)?);
        let mut files = self.files.lock().unwrap();
        if files.len() >= 128 {
            files.shift_remove_index(0);
        }
        files.insert(path.to_path_buf(), v.clone());
        Ok(v)
    }

    fn plugins(&self, path: &Path) -> Result<Arc<Value>, String> {
        let key = path.with_extension("plugins-list");
        if let Some(v) = self.files.lock().unwrap().get(&key) {
            return Ok(v.clone());
        }
        let v = Arc::new(Value::Array(load_plugins(path)?));
        self.files.lock().unwrap().insert(key, v.clone());
        Ok(v)
    }
}

static NO_GAMEPLAY: LazyLock<HashMap<String, Vec<Value>>> = LazyLock::new(HashMap::new);

/// recover_translations, for JSON files and plugins.js: what a patched file holds at one line's place.
fn recovered_json(base: &Value, work: &Value, u: &TextUnit, memo: &mut Memo) -> Option<String> {
    let loc = &u.locator;
    let as_text = |v: Option<Value>| v.and_then(|x| x.as_str().map(String::from));
    if let Some(path) = loc.as_array() {
        let wp = translate_path(base, work, path, memo)?;
        return as_text(get_nested(work, &wp));
    }
    if let (Some(list), None) = (loc.get("list").and_then(Value::as_array), loc.get("lit")) {
        let (bl, wl) = (get_nested(base, list)?, get_nested(work, list)?);
        let wl = wl.as_array()?;
        let start = loc.get("start")?.as_u64()? as usize;
        let mut val = None;
        for p in align(bl.as_array()?, wl)? {
            if p.code.is_some() && p.bs <= start && start < p.bs + p.bc {
                let mut lines = Vec::with_capacity(p.wc);
                for c in &wl[p.ws..p.ws + p.wc] {
                    lines.push(c.pointer("/parameters/0")?.as_str()?);
                }
                val = Some(if u.line_policy == "reflow" {
                    let from = (start - p.bs).min(lines.len());
                    lines[from..].iter().map(|l| pystr::strip(l)).collect::<Vec<_>>().join(" ")
                } else {
                    lines.join("\n")
                });
            }
        }
        return val;
    }
    let path = loc.get("path")?.as_array()?;
    let wp = translate_path(base, work, path, memo)?;
    let written = as_text(get_nested(work, &wp))?;
    if let Some(span) = loc.get("span") {
        // the n-th <Key:value> tag in the string: tags are counted, not character offsets
        let source = as_text(get_nested(base, path))?;
        let tags = |s: &str| -> Vec<(usize, String)> {
            super::rmextract::TAG_VALUE
                .captures_iter(s)
                .filter_map(|c| c.get(2).map(|m| (s[..m.start()].chars().count(), m.as_str().to_string())))
                .collect()
        };
        let (b, w) = (tags(&source), tags(&written));
        let first = span.get(0)?.as_u64()? as usize;
        let i = b.iter().position(|(at, _)| *at == first)?;
        return (b.len() == w.len()).then(|| w[i].1.clone());
    }
    let prefix = loc.get("prefix")?.as_str()?;
    written.strip_prefix(prefix).map(|rest| rest.replace('\u{a0}', " "))
}

/// recover_translations: the translations a patched tree holds.
pub fn recover(baseline: &Path, patched: &Path, units: &[TextUnit]) -> HashMap<String, String> {
    let mut by_file: IndexMap<&str, Vec<&TextUnit>> = IndexMap::new();
    for u in units.iter().filter(|u| patched.join(&u.file).is_file()) {
        by_file.entry(&u.file).or_default().push(u);
    }
    let mut out = HashMap::new();
    for (rel, us) in by_file {
        let low = rel.to_lowercase();
        let plugins = low.ends_with("js/plugins.js");
        if plugins || low.ends_with(".json") {
            let load = |p: PathBuf| {
                if plugins { load_plugins(&p).map(Value::Array) } else { read_json(&p) }
            };
            let (Ok(base), Ok(work)) = (load(baseline.join(rel)), load(patched.join(rel))) else { continue };
            let mut memo = Memo::default();
            for u in us {
                if let Some(v) = recovered_json(&base, &work, u, &mut memo)
                    && v != u.source
                    && !has_japanese_prose(&v, &u.grammar, &[])
                {
                    let v = if u.line_policy == "reflow" { v.replace('\n', " ") } else { v };
                    out.insert(u.uid.clone(), v);
                }
            }
        } else if low.ends_with(".js") {
            let (Ok(b), Ok(w)) = (jsscan::read_source(&baseline.join(rel)), jsscan::read_source(&patched.join(rel)))
            else {
                continue;
            };
            let (b, w) = (jsscan::scan(&b), jsscan::scan(&w));
            if b.len() != w.len() {
                continue;
            }
            for u in us {
                let Some(start) = u.locator.pointer("/lit/0").and_then(Value::as_u64) else { continue };
                let Some(i) = b.iter().position(|l| l.start as u64 == start) else { continue };
                if let Some(v) = jsscan::decode(&w[i].raw_chars)
                    && !v.is_empty()
                    && v != u.source
                    && !has_japanese_prose(&v, &u.grammar, &[])
                {
                    out.insert(u.uid.clone(), v);
                }
            }
        }
    }
    out
}

pub struct Validator<'a> {
    pub gameplay_paths: &'a HashMap<String, Vec<Value>>,
    pub info: &'a GameInfo,
    pub base_tree: &'a Path,
    pub work_tree: &'a Path,
    pub units: &'a [TextUnit],
    pub tr: &'a HashMap<String, String>,
    pub statuses: &'a HashMap<String, String>,
    pub applied: HashSet<&'a str>,
    pub applied_order: Vec<&'a str>,
    pub keep_terms: &'a [String],
    pub issues: Vec<Issue>,
    pub audit_counts: Map<String, Value>,
    pub audit_rows: Vec<Value>,
    by_file: HashMap<&'a str, Vec<&'a TextUnit>>,
    cache: Cache,
    actor_names: Option<HashMap<i64, (String, String)>>,
    script_cover: HashMap<String, HashMap<String, Vec<&'a TextUnit>>>,
    wv_rel: String,
    wv_memo: Memo,
    /// the trees wv_memo's alignments were made from, kept alive with it
    wv_trees: Option<(Arc<Value>, Arc<Value>)>,
    fatal: bool,
}

impl<'a> Validator<'a> {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        info: &'a GameInfo,
        base_tree: &'a Path,
        work_tree: &'a Path,
        units: &'a [TextUnit],
        tr: &'a HashMap<String, String>,
        statuses: &'a HashMap<String, String>,
        applied: &'a [(String, String)],
        keep_terms: &'a [String],
    ) -> Validator<'a> {
        let mut by_file: HashMap<&str, Vec<&TextUnit>> = HashMap::new();
        for u in units {
            by_file.entry(u.file.as_str()).or_default().push(u);
        }
        Validator {
            info,
            base_tree,
            work_tree,
            units,
            tr,
            statuses,
            applied: applied.iter().map(|(p, _)| p.as_str()).collect(),
            applied_order: applied.iter().map(|(p, _)| p.as_str()).collect(),
            gameplay_paths: &NO_GAMEPLAY,
            keep_terms,
            issues: Vec::new(),
            audit_counts: Map::new(),
            audit_rows: Vec::new(),
            by_file,
            cache: Cache::default(),
            actor_names: None,
            script_cover: HashMap::new(),
            wv_rel: String::new(),
            wv_memo: Memo::default(),
            wv_trees: None,
            fatal: false,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn add(&mut self, sev: &str, cat: &str, msg: String, file: &str, locator: Value, uid: &str, prev: String) {
        if has_escapes(&msg) || has_escapes(&prev) {
            self.fatal = true;
        }
        self.issues.push(Issue::new(sev, cat, msg).file(file).locator(locator).uid(uid).preview(prev));
    }

    fn effective(&self, rel: &str) -> PathBuf {
        let w = self.work_tree.join(rel);
        if w.is_file() { w } else { self.base_tree.join(rel) }
    }

    pub fn run(&mut self) -> Result<(), String> {
        let mut rels: Vec<&str> = self.applied_order.clone();
        rels.sort_by(|a, b| a.chars().cmp(b.chars()));
        for rel in rels {
            let low = rel.to_lowercase();
            if low.ends_with(".json") && format!("/{low}").contains("/data/") {
                self.check_data_file(rel)?;
            } else if low.ends_with("js/plugins.js") {
                self.check_plugins_js(rel)?;
            }
        }
        self.check_units_written()?;
        self.check_name_references();
        self.check_js_syntax()?;
        self.audit_japanese()?;
        self.check_asset_integrity()?;
        if self.fatal {
            return Err(py());
        }
        Ok(())
    }

    /// Human-reviewed gameplay changes are declared separately: their paths are not translation errors.
    fn allow_gameplay(&self, rel: &str, allowed: &mut HashSet<String>) {
        for loc in self.gameplay_paths.get(rel).into_iter().flatten() {
            allowed.insert(key_of(loc.as_array().map_or(&[][..], Vec::as_slice)));
        }
    }

    fn check_data_file(&mut self, rel: &str) -> Result<(), String> {
        let work = read_json(&self.work_tree.join(rel))?;
        let base = self.cache.json(&self.base_tree.join(rel))?;
        let mut allowed = HashSet::new();
        let mut block_lists = HashSet::new();
        for u in self.by_file.get(rel).into_iter().flatten() {
            let loc = &u.locator;
            let (list, lit) = (loc.get("list"), loc.get("lit"));
            if let (Some(l), None) = (list, lit) {
                block_lists.insert(pyjson::dumps(l, false));
            } else if let Some(l) = list.and_then(Value::as_array) {
                let start = loc.get("start").and_then(Value::as_u64).unwrap_or(0);
                let count = loc.get("count").and_then(Value::as_u64).unwrap_or(0);
                for k in start..start + count {
                    allowed.insert(key_of(&with(l, &[json!(k), json!("parameters"), json!(0)])));
                }
            } else if let Some(p) = loc.get("path") {
                allowed.insert(pyjson::dumps(p, false));
            } else {
                allowed.insert(pyjson::dumps(loc, false));
            }
        }
        self.allow_gameplay(rel, &mut allowed);
        let mut path = Vec::new();
        self.diff(rel, &base, &work, &mut path, &allowed, &block_lists);
        Ok(())
    }

    fn diff(
        &mut self,
        rel: &str,
        b: &Value,
        w: &Value,
        path: &mut Vec<Value>,
        allowed: &HashSet<String>,
        block_lists: &HashSet<String>,
    ) {
        let numeric = |v: &Value| v.is_number() || v.is_boolean();
        if type_name(b) != type_name(w) && !(numeric(b) && numeric(w)) {
            let msg = format!("type changed at {}: {} → {}", path_repr(path), type_name(b), type_name(w));
            self.add("error", "structure", msg, rel, Value::Array(path.clone()), "", String::new());
            return;
        }
        match (b, w) {
            (Value::Object(bm), Value::Object(wm)) => {
                let same = bm.len() == wm.len() && bm.keys().all(|k| wm.contains_key(k));
                if !same {
                    let mut diff: Vec<&String> = bm
                        .keys()
                        .filter(|k| !wm.contains_key(*k))
                        .chain(wm.keys().filter(|k| !bm.contains_key(*k)))
                        .collect();
                    diff.sort_by(|x, y| x.chars().cmp(y.chars()));
                    let shown: Vec<String> = diff.iter().take(6).map(|k| repr(k)).collect();
                    let msg = format!("keys changed at {}: [{}]", path_repr(path), shown.join(", "));
                    self.add("error", "structure", msg, rel, Value::Array(path.clone()), "", String::new());
                    return;
                }
                for (k, x) in bm {
                    path.push(json!(k));
                    self.diff(rel, x, &wm[k], path, allowed, block_lists);
                    path.pop();
                }
            }
            (Value::Array(ba), Value::Array(wa)) => {
                if is_command_list(ba) && is_command_list(wa) {
                    self.diff_commands(rel, ba, wa, path, allowed, block_lists);
                } else if ba.len() != wa.len() {
                    let msg = format!("array length changed at {}: {} → {}", path_repr(path), ba.len(), wa.len());
                    self.add("error", "structure", msg, rel, Value::Array(path.clone()), "", String::new());
                } else {
                    for (i, (x, y)) in ba.iter().zip(wa).enumerate() {
                        path.push(json!(i));
                        self.diff(rel, x, y, path, allowed, block_lists);
                        path.pop();
                    }
                }
            }
            (Value::String(bs), Value::String(ws)) => {
                if bs == ws || allowed.contains(&key_of(path)) {
                    // a unit owns this whole string (e.g. a script literal like '"経験なし"' that also parses as JSON):
                    // don't descend into it as JSON, where the change would look unapproved
                    return;
                }
                let open = |s: &str| s.is_empty() || s.starts_with(['[', '{', '"']);
                if open(bs)
                    && open(ws)
                    && let (Ok(bj), Ok(wj)) = (pyjson::loads(bs), pyjson::loads(ws))
                    && (bj.is_array() || bj.is_object() || (bj.is_string() && bs.starts_with('"')))
                {
                    path.push(json!("@json"));
                    self.diff(rel, &bj, &wj, path, allowed, block_lists);
                    path.pop();
                    return;
                }
                let loc = Value::Array(path.clone());
                if self.info.all_assets.contains(bs) {
                    let msg = format!("resource name changed at {}: {} → {}", path_repr(path), repr(bs), repr(ws));
                    self.add("error", "asset-reference", msg, rel, loc, "", preview(ws, 80));
                } else {
                    let msg = format!("unexpected change outside approved paths at {}", path_repr(path));
                    let prev = format!("{} → {}", preview(bs, 40), preview(ws, 40));
                    self.add("error", "structure", msg, rel, loc, "", prev);
                }
            }
            _ => {
                // an approved place (a reviewed gameplay change) may hold another number or flag
                if !numbers_equal(b, w) && !allowed.contains(&key_of(path)) {
                    let msg = format!("value changed at {}: {} → {}", path_repr(path), repr_value(b), repr_value(w));
                    self.add("error", "structure", msg, rel, Value::Array(path.clone()), "", String::new());
                }
            }
        }
    }

    fn diff_commands(
        &mut self,
        rel: &str,
        b: &[Value],
        w: &[Value],
        path: &mut Vec<Value>,
        allowed: &HashSet<String>,
        block_lists: &HashSet<String>,
    ) {
        let Some(pairs) = align(b, w) else {
            let msg = format!("event command sequence changed at {} (codes/order differ)", path_repr(path));
            self.add("error", "structure", msg, rel, Value::Array(path.clone()), "", String::new());
            return;
        };
        let reflow_ok = block_lists.contains(&key_of(path));
        for p in pairs {
            let here = |path: &[Value]| with(path, &[json!(p.bs)]);
            if p.code.is_none() {
                let (bcmd, wcmd) = (&b[p.bs], &w[p.ws]);
                if super::rmapply::is_quiz_edit(bcmd, wcmd) {
                    continue; // a typed-answer quiz made passable on purpose (option quiz_bypass)
                }
                if bcmd.get("indent") != wcmd.get("indent") {
                    let at = here(path);
                    let msg = format!("indent changed at {}", path_repr(&at));
                    self.add("error", "structure", msg, rel, Value::Array(at), "", String::new());
                }
                if code(bcmd) == Some(102) {
                    self.check_choice(rel, path, b, w, p.bs, p.ws);
                }
                if code(bcmd) == Some(402) {
                    let first = |c: &Value| c.pointer("/parameters/0").cloned();
                    if first(bcmd) != first(wcmd) {
                        let at = here(path);
                        let msg = format!("choice branch index changed at {}", path_repr(&at));
                        self.add("error", "choices", msg, rel, Value::Array(at), "", String::new());
                    }
                    continue; // the label is validated against its 102 in check_choice
                }
                let empty = Vec::new();
                let bp = bcmd.get("parameters").and_then(Value::as_array).unwrap_or(&empty);
                let mut patched = None;
                if code(bcmd) == Some(111) && bp.len() > 3 && bp[0].as_i64() == Some(4) && bp[2].as_i64() == Some(1) {
                    let wp = wcmd.get("parameters").and_then(Value::as_array).unwrap_or(&empty);
                    let expected = self.expected_name(&bp[1], &bp[3]);
                    if wp.len() > 3 && wp[3] != bp[3] {
                        if wp[3] != expected {
                            let at = here(path);
                            let msg = format!(
                                "actor-name condition changed to {}, expected {} (the actor's translated default name)",
                                repr_value(&wp[3]),
                                repr_value(&expected)
                            );
                            self.add("error", "name-condition", msg, rel, Value::Array(at), "", String::new());
                        }
                        let mut c = wcmd.clone();
                        if let Some(slot) = c.pointer_mut("/parameters/3") {
                            *slot = bp[3].clone();
                        }
                        patched = Some(c);
                    } else if expected != bp[3] {
                        let at = here(path);
                        let msg = format!(
                            "condition still compares actor {} with {}, but the actor is now called {}",
                            repr_value(&bp[1]),
                            repr_value(&bp[3]),
                            repr_value(&expected)
                        );
                        self.add("error", "name-condition", msg, rel, Value::Array(at), "", String::new());
                    }
                }
                path.push(json!(p.bs));
                self.diff(rel, bcmd, patched.as_ref().unwrap_or(wcmd), path, allowed, block_lists);
                path.pop();
            } else {
                if p.bc != p.wc && !reflow_ok {
                    let at = here(path);
                    let msg = format!("message line count changed without a text unit at {}", path_repr(&at));
                    self.add("error", "structure", msg, rel, Value::Array(at), "", String::new());
                }
                let first = b[p.bs].get("indent");
                let same = b[p.bs..p.bs + p.bc].iter().chain(&w[p.ws..p.ws + p.wc]).all(|c| c.get("indent") == first);
                if !same {
                    let at = here(path);
                    let msg = format!("message indent changed at {}", path_repr(&at));
                    self.add("error", "structure", msg, rel, Value::Array(at), "", String::new());
                }
                if p.bc == p.wc && !reflow_ok {
                    for k in 0..p.bc {
                        path.push(json!(p.bs + k));
                        self.diff(rel, &b[p.bs + k], &w[p.ws + k], path, allowed, block_lists);
                        path.pop();
                    }
                }
            }
        }
    }

    /// The translated default name when the condition compares with the actor's original name.
    fn expected_name(&mut self, actor: &Value, name: &Value) -> Value {
        if self.actor_names.is_none() {
            let mut out = HashMap::new();
            let rel = format!("{}data/Actors.json", self.info.prefix);
            if let Ok(a) = self.cache.json(&self.base_tree.join(&rel)) {
                for (i, row) in a.as_array().into_iter().flatten().enumerate() {
                    if let Some(n) = row.get("name").and_then(Value::as_str).filter(|n| !n.is_empty()) {
                        let en = self.tr.get(&format!("{rel}#{i}/name")).map_or(n, String::as_str);
                        out.insert(i as i64, (n.to_string(), en.to_string()));
                    }
                }
            }
            self.actor_names = Some(out);
        }
        let known = actor.as_i64().and_then(|i| self.actor_names.as_ref().and_then(|m| m.get(&i)));
        match known {
            Some((old, new)) if name.as_str() == Some(old) => Value::String(new.clone()),
            _ => name.clone(),
        }
    }

    fn check_choice(&mut self, rel: &str, path: &[Value], b: &[Value], w: &[Value], bs: usize, ws: usize) {
        let (Some(bp), Some(wp)) =
            (b[bs].get("parameters").and_then(Value::as_array), w[ws].get("parameters").and_then(Value::as_array))
        else {
            self.fatal = true;
            return;
        };
        let (Some(bc), Some(wc)) = (bp.first().and_then(Value::as_array), wp.first().and_then(Value::as_array)) else {
            self.fatal = true;
            return;
        };
        let here = with(path, &[json!(bs)]);
        if bc.len() != wc.len() {
            let msg = format!("choice count changed at {}", path_repr(&here));
            self.add("error", "choices", msg, rel, Value::Array(here), "", String::new());
            return;
        }
        if bp[1..] != wp[1..] {
            let msg = format!("choice cancel/default settings changed at {}", path_repr(&here));
            self.add("error", "choices", msg, rel, Value::Array(here), "", String::new());
        }
        let indent_of = |c: &Value| c.get("indent").and_then(Value::as_i64).unwrap_or(0);
        let indent = indent_of(&w[ws]);
        for (j, c) in w.iter().enumerate().skip(ws + 1) {
            if indent_of(c) == indent && code(c) == Some(404) {
                break;
            }
            if indent_of(c) == indent && code(c) == Some(402) {
                let at = with(path, &[json!(j)]);
                let idx = c.pointer("/parameters/0").cloned().unwrap_or(Value::Null);
                let label = c.pointer("/parameters/1");
                let n = idx.as_u64().map(|n| n as usize).filter(|n| *n < wc.len());
                let Some(n) = n else {
                    let msg = format!("choice branch index {} out of range at {}", str_value(&idx), path_repr(&at));
                    self.add("error", "choices", msg, rel, Value::Array(at), "", String::new());
                    continue;
                };
                // a label that already differed in the original game (an English release that kept its Japanese
                // labels) is the game's own; only a choice GameTL changed must carry its label along
                if let Some(l) = label
                    && *l != wc[n]
                    && wc[n] != bc[n]
                {
                    let msg = format!("choice branch label does not match choice {n} at {}", path_repr(&at));
                    let prev =
                        format!("{} ≠ {}", preview(&str_value(l), 30), preview(wc[n].as_str().unwrap_or(""), 30));
                    self.add("error", "choices", msg, rel, Value::Array(at), "", prev);
                }
            }
        }
    }

    fn check_plugins_js(&mut self, rel: &str) -> Result<(), String> {
        let base = self.cache.plugins(&self.base_tree.join(rel))?;
        let work = self.cache.plugins(&self.work_tree.join(rel))?;
        let empty = Vec::new();
        let work_core: Vec<&Value> = work
            .as_array()
            .unwrap_or(&empty)
            .iter()
            .filter(|p| p.get("name").and_then(Value::as_str) != Some("GameTL_Presentation"))
            .collect();
        let base_list = base.as_array().unwrap_or(&empty);
        let ids = |p: &&Value| (p.get("name").cloned(), p.get("status").cloned());
        if base_list.iter().map(|p| ids(&p)).ne(work_core.iter().map(ids)) {
            self.add(
                "error",
                "structure",
                "plugin list order/status changed".into(),
                rel,
                Value::Null,
                "",
                String::new(),
            );
            return Ok(());
        }
        let mut allowed = HashSet::new();
        for u in self.by_file.get(rel).into_iter().flatten() {
            allowed.insert(pyjson::dumps(u.locator.get("path").unwrap_or(&u.locator), false));
        }
        self.allow_gameplay(rel, &mut allowed);
        for (i, (bp, wp)) in base_list.iter().zip(work_core).enumerate() {
            let mut path = vec![json!(i)];
            // DataEncryption: the names the English files are read by are added on purpose (rmdataenc)
            let mut wp = wp.clone();
            super::rmdataenc::ignore_released(bp, &mut wp);
            self.diff(rel, bp, &wp, &mut path, &allowed, &HashSet::new());
        }
        Ok(())
    }

    fn written_value(&mut self, u: &TextUnit) -> Result<Option<Value>, String> {
        let rel = u.file.as_str();
        let loc = &u.locator;
        let low = rel.to_lowercase();
        if low.ends_with("js/plugins.js") {
            let Some(p) = loc.as_array() else { return Ok(None) };
            let plugins = self.cache.plugins(&self.effective(rel))?;
            return Ok(get_nested(&plugins, p));
        }
        if !(low.ends_with(".json") && format!("/{low}").contains("/data/")) {
            return Ok(None);
        }
        if self.wv_rel != rel || self.wv_trees.is_none() {
            // alignments and both trees are kept while reading one file
            self.wv_rel = rel.to_string();
            self.wv_memo = Memo::default();
            self.wv_trees = Some((self.cache.json(&self.effective(rel))?, self.cache.json(&self.base_tree.join(rel))?));
        }
        let (obj, base) = self.wv_trees.clone().ok_or_else(py)?;
        if loc.is_object() && loc.get("lit").is_none() && loc.get("list").is_some() {
            let list = loc.get("list").and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
            let (Some(base_list), Some(work_list)) = (get_ref(&base, list), get_ref(&obj, list)) else {
                return Ok(None);
            };
            let (Some(bl), Some(wl)) = (base_list.as_array(), work_list.as_array()) else { return Ok(None) };
            let pairs = match self.wv_memo.aligned(bl, wl) {
                Some(p) => p,
                None => Arc::new(align(bl, wl)),
            };
            let Some(pairs) = pairs.as_ref() else { return Ok(None) };
            let start = loc.get("start").and_then(Value::as_u64).unwrap_or(0) as usize;
            let Some(i) = pairs.partition_point(|p| p.bs <= start).checked_sub(1) else { return Ok(None) };
            let p = pairs[i];
            if p.code.is_none() || !(p.bs <= start && start < p.bs + p.bc) {
                return Ok(None);
            }
            let mut lines = Vec::with_capacity(p.wc);
            for c in &wl[p.ws..p.ws + p.wc] {
                let Some(t) = c.pointer("/parameters/0").and_then(Value::as_str) else { return Ok(None) };
                lines.push(t);
            }
            let offset = (start - p.bs).min(lines.len());
            return Ok(Some(Value::String(lines[offset..].join("\n"))));
        }
        let Some(path) = loc.as_array() else { return Ok(None) };
        let Some(wp) = translate_path(&base, &obj, path, &mut self.wv_memo) else { return Ok(None) };
        Ok(get_nested(&obj, &wp))
    }

    fn check_units_written(&mut self) -> Result<(), String> {
        let units = self.units;
        for u in units {
            let Some(text) = self.tr.get(&u.uid) else { continue };
            let loc = u.locator.clone();
            let change = || format!("{} → {}", preview(&u.source, 30), preview(text, 30));
            if u.classification == "internal" {
                let cat = if u.notes.contains("asset") { "asset-reference" } else { "internal-key" };
                let msg = format!("internal identifier translated ({})", u.notes);
                self.add("error", cat, msg, &u.file, loc.clone(), &u.uid, change());
            } else if ASSET_KEY_KINDS.contains(&u.kind.as_str())
                && self.info.all_assets.contains(pystr::strip(&u.source))
                && *text != u.source
            {
                // even if a reviewer re-classified it, a technical value naming an existing file must not change
                let msg = format!("resource name translated: {} names an existing asset file", repr(&u.source));
                self.add("error", "asset-reference", msg, &u.file, loc.clone(), &u.uid, change());
            }
            let manual = matches!(self.statuses.get(&u.uid).map(String::as_str), Some("manual" | "reviewed"));
            for p in check_final(&u.source, text, &u.grammar, &u.line_policy, self.keep_terms) {
                // a code stuck to a word reads wrong but works: a warning, it doesn't block the English
                let glued = p.starts_with(crate::text::GLUED);
                let sev = if (p == "Japanese prose remains" && manual) || glued { "warning" } else { "error" };
                let cat = if p.contains("control") { "control-codes" } else { "translation" };
                self.add(sev, cat, p, &u.file, loc.clone(), &u.uid, preview(text, 80));
            }
            let written = if self.applied.contains(u.file.as_str()) { self.written_value(u)? } else { None };
            match &written {
                Some(Value::String(w)) => {
                    // codes are found in the source and counted literally in the output: a pattern run over English
                    // would read "\nlorem" as one code and report "\n" as lost
                    let plain_source = crate::text::plain_ruby(&u.source);
                    let mut src_codes: IndexMap<&str, usize> = IndexMap::new();
                    for m in SRC_CODES.find_iter(&plain_source) {
                        *src_codes.entry(m.as_str()).or_insert(0) += 1;
                    }
                    let mut missing: Vec<&str> =
                        src_codes.iter().filter(|(k, v)| w.matches(**k).count() < **v).map(|(k, _)| *k).collect();
                    if !missing.is_empty() {
                        missing.sort_by(|a, b| a.chars().cmp(b.chars()));
                        let shown: Vec<String> = missing.iter().map(|k| repr(k)).collect();
                        let msg = format!("written text lost control codes [{}]", shown.join(", "));
                        self.add("error", "control-codes", msg, &u.file, loc.clone(), &u.uid, preview(w, 80));
                    }
                }
                Some(Value::Null) | None => {}
                Some(_) => {
                    let msg = "translated value is not a string in the output".to_string();
                    self.add("error", "structure", msg, &u.file, loc.clone(), &u.uid, String::new());
                }
            }
            if is_match(&JP_PUNCT, text) && matches!(u.scope.as_str(), "dialogue" | "choices" | "database" | "system") {
                let msg = "Japanese punctuation in English text".to_string();
                self.add("warning", "punctuation", msg, &u.file, loc, &u.uid, preview(text, 80));
            }
        }
        Ok(())
    }

    /// Warn when untranslated technical text refers to a database name that *was* translated. Plugins often look entries
    /// up by name; translating the item but not the reference silently breaks the lookup.
    fn check_name_references(&mut self) {
        let mut names: IndexMap<&str, &str> = IndexMap::new();
        for u in self.units {
            let src = pystr::strip(&u.source);
            if u.kind.ends_with(".name")
                && let Some(t) = self.tr.get(&u.uid)
                && src.chars().count() >= 2
            {
                names.entry(src).or_insert(t);
            }
        }
        if names.is_empty() {
            return;
        }
        let mut sorted: Vec<&str> = names.keys().copied().collect();
        sorted.sort_by_key(|n| std::cmp::Reverse(n.chars().count()));
        let alts: Vec<String> = sorted.iter().map(|n| regex::escape(n)).collect();
        let pat = rx(&alts.join("|"));
        let units = self.units;
        for u in units {
            if self.tr.contains_key(&u.uid) || !ASSET_KEY_KINDS.contains(&u.kind.as_str()) {
                continue;
            }
            if u.classification != "internal"
                && !u.notes.starts_with("MV plugin command")
                && !u.notes.starts_with("value of")
                && u.selected
            {
                continue;
            }
            for m in pat.find_iter(&u.source) {
                // whole-token matches only: the name must not be part of a longer Japanese word
                let before = u.source[..m.start()].chars().next_back();
                let after = u.source[m.end()..].chars().next();
                if before.is_some_and(crate::text::is_japanese) || after.is_some_and(crate::text::is_japanese) {
                    continue;
                }
                let msg = format!(
                    "untranslated text refers to {}, which is translated as {} elsewhere — a plugin lookup by name may break",
                    repr(m.as_str()),
                    repr(names[m.as_str()])
                );
                self.add("warning", "name-reference", msg, &u.file, u.locator.clone(), &u.uid, preview(&u.source, 80));
                break;
            }
        }
    }

    fn check_js_syntax(&mut self) -> Result<(), String> {
        let node = which_node();
        let js_files: Vec<&str> = self
            .applied_order
            .iter()
            .copied()
            .filter(|r| {
                let low = r.to_lowercase();
                low.ends_with(".js") && !low.ends_with("plugins.js")
            })
            .collect();
        let plugins_js: Vec<&str> =
            self.applied_order.iter().copied().filter(|r| r.to_lowercase().ends_with("js/plugins.js")).collect();
        let mut scripts: Vec<Value> = Vec::new();
        let mut file: Option<(&str, Arc<Value>, Arc<Value>, Memo)> = None;
        for u in self.units {
            if u.kind != "script-literal" || !self.tr.contains_key(&u.uid) || !self.applied.contains(u.file.as_str()) {
                continue;
            }
            let loc = &u.locator;
            let empty = Vec::new();
            let path = loc.get("path").and_then(Value::as_array).unwrap_or(&empty);
            if u.file.to_lowercase().ends_with("js/plugins.js") {
                let plugins = self.cache.plugins(&self.work_tree.join(&u.file))?;
                let code = get_nested(&plugins, path).ok_or_else(py)?;
                let c = format!("return {}", code.as_str().ok_or_else(py)?);
                scripts.push(json!({"uid": u.uid, "file": u.file, "code": c}));
                continue;
            }
            if file.as_ref().is_none_or(|f| f.0 != u.file) {
                let obj = self.cache.json(&self.work_tree.join(&u.file))?;
                let base = self.cache.json(&self.base_tree.join(&u.file))?;
                file = Some((u.file.as_str(), obj, base, Memo::default()));
            }
            let (_, obj, base, memo) = file.as_mut().ok_or_else(py)?;
            let (obj, base) = (&**obj, &**base);
            let c = if let Some(list) = loc.get("list").and_then(Value::as_array) {
                let start = loc.get("start").cloned().ok_or_else(py)?;
                let wp = translate_path(base, obj, &with(list, &[start]), memo).ok_or_else(py)?;
                let (last, head) = wp.split_last().ok_or_else(py)?;
                let lst = get_ref(obj, head).and_then(Value::as_array).ok_or_else(py)?;
                let s = last.as_u64().ok_or_else(py)? as usize;
                let count = loc.get("count").and_then(Value::as_u64).ok_or_else(py)? as usize;
                let mut lines = Vec::with_capacity(count);
                for k in s..s + count {
                    lines.push(str_value(lst.get(k).and_then(|c| c.pointer("/parameters/0")).ok_or_else(py)?));
                }
                lines.join("\n")
            } else {
                let wp = translate_path(base, obj, path, memo).ok_or_else(py)?;
                get_nested(obj, &wp).and_then(|v| v.as_str().map(String::from)).ok_or_else(py)?
            };
            scripts.push(json!({"uid": u.uid, "file": u.file, "code": c}));
        }
        let Some(node) = node else {
            if !js_files.is_empty() || !scripts.is_empty() || !plugins_js.is_empty() {
                let msg = "Node.js not found: JavaScript syntax was only checked by the literal scanner".to_string();
                self.add("warning", "js-syntax", msg, "", Value::Null, "", String::new());
            }
            for rel in js_files {
                let src = jsscan::read_source(&self.work_tree.join(rel))?;
                for lit in jsscan::scan(&src) {
                    if lit.end > src.len() || src[lit.end - 1] != lit.quote {
                        let msg = format!("unterminated string near line {}", lit.line);
                        self.add("error", "js-syntax", msg, rel, Value::Null, "", String::new());
                    }
                }
            }
            return Ok(());
        };
        let files: Vec<&str> = js_files.iter().chain(&plugins_js).copied().collect();
        let work = self.work_tree;
        let results = side_by_side(&files, cores(), |rel| node_check(&node, &work.join(rel)));
        for (rel, r) in files.iter().zip(results) {
            if let Some(err) = r? {
                let msg = format!("node --check failed: {err}");
                self.add("error", "js-syntax", msg, rel, Value::Null, "", String::new());
            }
        }
        if !scripts.is_empty() {
            for b in node_scripts(&node, &scripts)? {
                let msg = format!("event script syntax error: {}", b.get("error").map_or(String::new(), str_value));
                let file = b.get("file").map_or(String::new(), str_value);
                let uid = b.get("uid").map_or(String::new(), str_value);
                self.add("error", "js-syntax", msg, &file, Value::Null, &uid, String::new());
            }
        }
        Ok(())
    }

    fn count(&mut self, cls: &str, rel: &str, path: &[Value], text: &str, uid: &str) {
        let n = self.audit_counts.get(cls).and_then(Value::as_i64).unwrap_or(0) + 1;
        self.audit_counts.insert(cls.to_string(), json!(n));
        if self.audit_rows.len() < 20000 {
            if has_escapes(text) {
                self.fatal = true;
            }
            self.audit_rows
                .push(json!({"class": cls, "file": rel, "path": path, "uid": uid, "preview": preview(text, 60)}));
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn count_issue(&mut self, cls: &str, rel: &str, path: &[Value], text: &str, uid: &str, sev: &str, msg: String) {
        self.count(cls, rel, path, text, uid);
        let cat = if cls != "untranslated" { "japanese-audit" } else { "untranslated" };
        self.add(sev, cat, msg, rel, Value::Array(path.to_vec()), uid, preview(text, 80));
    }

    fn audit_japanese(&mut self) -> Result<(), String> {
        let mut unit_paths: HashMap<&str, HashMap<String, &TextUnit>> = HashMap::new();
        let mut blocks: HashMap<&str, HashMap<String, HashMap<u64, &TextUnit>>> = HashMap::new();
        let units = self.units;
        for u in units {
            let loc = &u.locator;
            let file = u.file.as_str();
            if loc.is_array() {
                unit_paths.entry(file).or_default().insert(pyjson::dumps(loc, false), u);
                continue;
            }
            let (list, lit, path) = (loc.get("list"), loc.get("lit"), loc.get("path"));
            if let (Some(l), None) = (list, lit) {
                let start = loc.get("start").and_then(Value::as_u64).unwrap_or(0);
                blocks.entry(file).or_default().entry(pyjson::dumps(l, false)).or_default().insert(start, u);
            } else if let (Some(_), Some(l)) = (lit, list.and_then(Value::as_array)) {
                let start = loc.get("start").and_then(Value::as_u64).unwrap_or(0);
                let count = loc.get("count").and_then(Value::as_u64).unwrap_or(0);
                for k in start..start + count {
                    let key = key_of(&with(l, &[json!(k), json!("parameters"), json!(0)]));
                    self.script_cover.entry(u.file.clone()).or_default().entry(key).or_default().push(u);
                }
            } else if (loc.get("span").is_some() && u.kind == "tag-value")
                || (lit.is_some() && u.kind == "script-literal")
            {
                let key = pyjson::dumps(path.unwrap_or(&Value::Null), false);
                self.script_cover.entry(u.file.clone()).or_default().entry(key).or_default().push(u);
            } else if let Some(p) = path {
                unit_paths.entry(file).or_default().insert(pyjson::dumps(p, false), u);
            }
        }
        let pre = self.info.prefix.clone();
        let data_dir = format!("{pre}data");
        let base_data = self.base_tree.join(&data_dir);
        let root = self.base_tree.join(&pre);
        let referenced = std::sync::OnceLock::new();
        let no_units = HashMap::new();
        let no_blocks = HashMap::new();
        for relname in sorted_files(&base_data, "json") {
            let name = relname.rsplit('/').next().unwrap_or(&relname).to_string();
            let stem = rmgame::stem(&name).to_string();
            let rel = format!("{data_dir}/{relname}");
            let standard = is_db_file(&stem)
                || EDITOR_ONLY_FILES.contains(&stem.as_str())
                || matches!(stem.as_str(), "System" | "MapInfos" | "CommonEvents" | "Troops")
                || is_map_file(&stem);
            if !standard && !referenced.get_or_init(|| plugin_text(self.info, &root)).contains(&stem) {
                self.count("unreferenced-file", &rel, &[], &name, ""); // never loaded by the game (e.g. editor backup)
                continue;
            }
            let obj = match self.cache.json(&self.effective(&rel)) {
                Ok(obj) => obj,
                // a map the game itself ships broken (the extraction skipped it too)
                Err(_) if is_map_file(&stem) && read_json(&base_data.join(&relname)).is_err() => continue,
                Err(e) => return Err(e),
            };
            let base_obj = if self.applied.contains(rel.as_str()) {
                Some(self.cache.json(&base_data.join(&relname))?)
            } else {
                None
            };
            let walk = Walk {
                rel: &rel,
                units: unit_paths.get(rel.as_str()).unwrap_or(&no_units),
                blocks: blocks.get(rel.as_str()).unwrap_or(&no_blocks),
                stem: &stem,
                applied: self.applied.contains(rel.as_str()),
            };
            let mut path = Vec::new();
            self.audit_walk(&walk, &obj, &mut path, base_obj.as_deref())?;
        }
        let rel = format!("{pre}js/plugins.js");
        if !self.base_tree.join(&rel).is_file() {
            return Ok(());
        }
        let plugins = self.cache.plugins(&self.effective(&rel))?;
        let empty = Vec::new();
        let walk = Walk {
            rel: &rel,
            units: unit_paths.get(rel.as_str()).unwrap_or(&no_units),
            blocks: &no_blocks,
            stem: "plugins",
            applied: self.applied.contains(rel.as_str()),
        };
        for (i, p) in plugins.as_array().unwrap_or(&empty).iter().enumerate() {
            if !p.get("status").is_some_and(crate::library::truthy) {
                if rmgame::json_has_japanese(p.get("parameters").unwrap_or(&Value::Null)) {
                    let name = p.get("name").map_or(String::new(), str_value);
                    self.count("disabled-plugin", &rel, &[json!(i)], &name, "");
                }
                continue;
            }
            for (k, v) in p.get("parameters").and_then(Value::as_object).into_iter().flatten() {
                let mut path = vec![json!(i), json!("parameters"), json!(k)];
                self.audit_walk(&walk, v, &mut path, None)?;
            }
        }
        // enabled plugin sources: every Japanese executable literal must be a classified unit
        let enabled = rmgame::enabled_of(plugins.as_array().unwrap_or(&empty));
        for f in rmgame::glob(&root.join("js").join("plugins"), "js") {
            let name = file_name(&f);
            if !enabled.contains(rmgame::stem(&name)) {
                continue;
            }
            let frel = format!("{pre}js/plugins/{name}");
            let translated_here = self.applied.contains(frel.as_str());
            let src = jsscan::read_source(&f)?;
            let here = unit_paths.get(frel.as_str()).unwrap_or(&no_units);
            for lit in jsscan::japanese_literals(&src) {
                let path = [json!("lit"), json!(lit.start)];
                let u = here.get(&key_of(&path)).copied();
                self.classify_unit(&frel, &path, u, &lit.raw, translated_here);
            }
        }
        Ok(())
    }

    fn classify_unit(&mut self, rel: &str, path: &[Value], u: Option<&TextUnit>, value: &str, applied_file: bool) {
        let Some(u) = u else {
            let msg = "Japanese text not covered by any collector".to_string();
            self.count_issue("unclassified", rel, path, value, "", "warning", msg);
            return;
        };
        if u.classification == "internal" {
            self.count("internal", rel, path, value, &u.uid);
        } else if self.tr.contains_key(&u.uid) {
            if applied_file {
                self.count("translated", rel, path, value, &u.uid);
            } else {
                let msg = "translated but not applied yet".to_string();
                self.count_issue("translated-not-applied", rel, path, value, &u.uid, "warning", msg);
            }
        } else if self.statuses.get(&u.uid).map(String::as_str) == Some("kept") {
            self.count("kept-original", rel, path, value, &u.uid);
        } else if !u.selected {
            let sev = if u.classification == "uncertain" && !matches!(u.kind.as_str(), "comment" | "note") {
                "warning"
            } else {
                "info"
            };
            let why = if u.notes.is_empty() { "role not determined" } else { u.notes.as_str() };
            self.count_issue("needs-review", rel, path, value, &u.uid, sev, format!("uncertain: {why}"));
        } else {
            let msg = "player-visible text not translated".to_string();
            self.count_issue("untranslated", rel, path, value, &u.uid, "warning", msg);
        }
    }

    fn audit_walk(
        &mut self,
        w: &Walk,
        node: &Value,
        path: &mut Vec<Value>,
        base_obj: Option<&Value>,
    ) -> Result<(), String> {
        match node {
            Value::Object(m) => {
                for (k, v) in m {
                    path.push(json!(k));
                    self.audit_walk(w, v, path, base_obj)?;
                    path.pop();
                }
            }
            Value::Array(a) => {
                if is_command_list(a) && w.stem != "plugins" {
                    return self.audit_commands(w, a, path, base_obj);
                }
                for (i, v) in a.iter().enumerate() {
                    path.push(json!(i));
                    self.audit_walk(w, v, path, base_obj)?;
                    path.pop();
                }
            }
            Value::String(s) if has_japanese(s) => {
                let key = key_of(path);
                if let Some(scripts) = self.script_cover.get(w.rel).and_then(|c| c.get(&key)).cloned() {
                    // covered when each of the line's literal units is translated or classified
                    let pending: Vec<&TextUnit> = scripts
                        .iter()
                        .copied()
                        .filter(|u| {
                            u.classification != "internal"
                                && !self.tr.contains_key(&u.uid)
                                && self.statuses.get(&u.uid).map(String::as_str) != Some("kept")
                        })
                        .collect();
                    if pending.is_empty() {
                        self.count(if w.applied { "translated" } else { "internal" }, w.rel, path, s, "");
                    } else {
                        let worst = pending.iter().find(|u| u.selected).unwrap_or(&pending[0]);
                        self.classify_unit(w.rel, path, Some(worst), s, w.applied);
                    }
                    return Ok(());
                }
                let u = w.units.get(&key).copied();
                if u.is_none()
                    && s.starts_with(['[', '{', '"'])
                    && let Some(dec) = rmgame::json_in(s)?
                    && (dec.is_array() || dec.is_object() || (dec.is_string() && s.starts_with('"')))
                {
                    path.push(json!("@json"));
                    self.audit_walk(w, &dec, path, None)?;
                    path.pop();
                    return Ok(());
                }
                if u.is_none() {
                    if !has_japanese_prose(s, "rpgmaker", &[]) {
                        self.count("codes-only", w.rel, path, s, "");
                        return Ok(());
                    }
                    let last = path.last().and_then(Value::as_str).unwrap_or("");
                    let editor = matches!(w.stem, "Animations" | "Tilesets" | "MapInfos")
                        || (matches!(w.stem, "CommonEvents" | "Troops") && last == "name")
                        || (w.stem.starts_with("Map") && path.len() == 3 && last == "name")
                        || (w.stem == "System"
                            && path
                                .first()
                                .and_then(Value::as_str)
                                .is_some_and(|f| f == "switches" || f == "variables"));
                    if editor {
                        self.count("editor-only", w.rel, path, s, "");
                        return Ok(());
                    }
                    if last == "note" {
                        self.count("note-metadata", w.rel, path, s, "");
                        return Ok(());
                    }
                    if path.len() >= 3
                        && path[path.len() - 1].as_i64() == Some(1)
                        && path[path.len() - 2].as_str() == Some("parameters")
                    {
                        self.count("choice-branch-label", w.rel, path, s, ""); // 402 labels mirror their choices
                        return Ok(());
                    }
                    if self.info.all_assets.contains(s) {
                        self.count("asset-name", w.rel, path, s, "");
                        return Ok(());
                    }
                    if matches!(last, "description" | "pluginName") && w.stem == "plugins" {
                        self.count("editor-only", w.rel, path, s, "");
                        return Ok(());
                    }
                }
                self.classify_unit(w.rel, path, u, s, w.applied);
            }
            _ => {}
        }
        Ok(())
    }

    fn audit_commands(
        &mut self,
        w: &Walk,
        node: &[Value],
        path: &[Value],
        base_obj: Option<&Value>,
    ) -> Result<(), String> {
        let list_key = key_of(path);
        let by_start = w.blocks.get(&list_key);
        let base_list = base_obj.and_then(|b| get_ref(b, path)).and_then(Value::as_array);
        let pairs: Vec<Pair> = match base_list {
            Some(bl) => align(bl, node).unwrap_or_default(),
            // the list itself when the file wasn't changed: its runs
            None => runs(node).into_iter().map(|(s, c, code)| Pair { bs: s, bc: c, ws: s, wc: c, code }).collect(),
        };
        for p in pairs {
            if p.code.is_some() {
                let lines: Vec<String> = node[p.ws..p.ws + p.wc]
                    .iter()
                    .filter(|c| c.get("parameters").is_some_and(crate::library::truthy))
                    .map(|c| c.pointer("/parameters/0").map_or(String::new(), str_value))
                    .collect();
                let mut text = lines.join("\n");
                if !has_japanese(&text) {
                    continue;
                }
                let block = |s: usize| by_start.and_then(|b| b.get(&(s as u64))).copied();
                let u = block(p.bs).or(block(p.bs + 1));
                let at = with(path, &[json!(p.bs)]);
                let name_u = w.units.get(&key_of(&with(&at, &[json!("parameters"), json!(0)]))).copied();
                if name_u.is_some() && block(p.bs).is_none() {
                    let (first, rest) = text.split_once('\n').unwrap_or((&text, ""));
                    self.classify_unit(w.rel, &at, name_u, first, w.applied);
                    text = rest.to_string();
                    if !has_japanese(&text) {
                        continue;
                    }
                }
                self.classify_unit(w.rel, &at, u, &text, w.applied);
                continue;
            }
            let cmd = &node[p.ws];
            let c = code(cmd);
            let empty = Vec::new();
            let params = cmd.get("parameters").and_then(Value::as_array).unwrap_or(&empty);
            let p0 = params.first().and_then(Value::as_str);
            let at = with(path, &[json!(p.bs)]);
            let p0_path = with(&at, &[json!("parameters"), json!(0)]);
            let p0_jp = p0.filter(|s| has_japanese(s));
            if c == Some(111)
                && params.len() > 3
                && params[0].as_i64() == Some(4)
                && params[2].as_i64() == Some(1)
                && has_japanese(&str_value(&params[3]))
            {
                let target = with(&at, &[json!("parameters"), json!(3)]);
                self.count("name-condition", w.rel, &target, &str_value(&params[3]), ""); // synced with actor name
                continue;
            }
            if matches!(c, Some(118 | 119))
                && let Some(t) = p0_jp
            {
                self.count("label", w.rel, &p0_path, t, ""); // jump-label names are internal keys
                continue;
            }
            if c == Some(356)
                && let Some(t) = p0_jp
                && !w.units.contains_key(&key_of(&p0_path))
            {
                self.count("plugin-keyword", w.rel, &p0_path, t, ""); // Japanese only in the command keyword
                continue;
            }
            if matches!(c, Some(355 | 655))
                && let Some(t) = p0_jp
                && !self.script_cover.get(w.rel).is_some_and(|m| m.contains_key(&key_of(&p0_path)))
                && !jsscan::scan(&t.chars().collect::<Vec<_>>()).iter().any(|l| has_japanese(&l.raw))
            {
                self.count("script-comment", w.rel, &p0_path, t, ""); // Japanese only in a JS comment
                continue;
            }
            if c == Some(657) {
                // MZ editor display of plugin-command arguments
                if params.iter().filter_map(Value::as_str).any(has_japanese) {
                    let shown = params.first().map_or(String::new(), str_value);
                    self.count("editor-only", w.rel, &at, &shown, "");
                }
                continue;
            }
            if c == Some(357) {
                // [plugin, command, editor label, args]: only args reach the game
                for (k, x) in params.iter().enumerate().take(3) {
                    if let Some(t) = x.as_str().filter(|t| has_japanese(t)) {
                        self.count("editor-only", w.rel, &with(&at, &[json!("parameters"), json!(k)]), t, "");
                    }
                }
                if params.len() > 3 {
                    let mut target = with(&at, &[json!("parameters"), json!(3)]);
                    self.audit_walk(w, &params[3], &mut target, None)?;
                }
                continue;
            }
            // recurse with the *baseline* index: unit locators are baseline paths
            let mut target = at;
            self.audit_walk(w, cmd, &mut target, None)?;
        }
        Ok(())
    }

    fn check_asset_integrity(&mut self) -> Result<(), String> {
        let mut extra = HashSet::new();
        for rel in &self.applied_order {
            let low = rel.to_lowercase();
            if low.ends_with(".png") || low.ends_with(".rpgmvp") || low.ends_with(".png_") {
                let r = rel.get(self.info.prefix.len()..).unwrap_or(rel);
                extra.insert(r.rsplit_once('.').map_or(r, |x| x.0).to_string());
            }
        }
        let data_dir = format!("{}data/", self.info.prefix);
        let mut rels: Vec<&str> =
            self.applied_order.iter().copied().filter(|r| r.starts_with(&data_dir) && r.ends_with(".json")).collect();
        rels.sort_by(|a, b| a.chars().cmp(b.chars()));
        for rel in rels {
            let base = self.cache.json(&self.base_tree.join(rel))?;
            let work = self.cache.json(&self.work_tree.join(rel))?;
            // compare each baseline reference with the value at the *mapped* work path (re-flowed messages shift indices)
            let mut memo = Memo::default();
            for (p, folder, name) in asset_refs(rel, &base) {
                let Some(wp) = translate_path(&base, &work, &p, &mut memo) else {
                    let msg = format!("{folder} reference {} no longer present", repr_value(&name));
                    self.add("error", "asset-reference", msg, rel, Value::Array(p), "", String::new());
                    continue;
                };
                let now_name = get_nested(&work, &wp).unwrap_or(Value::Null);
                if now_name != name {
                    let msg = format!("{folder} reference changed: {} → {}", repr_value(&name), repr_value(&now_name));
                    self.add("error", "asset-reference", msg, rel, Value::Array(p), "", String::new());
                } else if !asset_exists(self.info, folder, &name, &extra) {
                    let msg = format!("{folder} resource {} is missing in the original game too", repr_value(&name));
                    self.add("info", "asset-reference", msg, rel, Value::Array(p), "", String::new());
                }
            }
        }
        Ok(())
    }
}

/// What one file's audit needs to know.
struct Walk<'w, 'u> {
    rel: &'w str,
    units: &'w HashMap<String, &'u TextUnit>,
    blocks: &'w HashMap<String, HashMap<u64, &'u TextUnit>>,
    stem: &'w str,
    applied: bool,
}

/// shutil.which("node")
fn which_node() -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let exts: Vec<String> = if cfg!(windows) {
        std::env::var("PATHEXT").unwrap_or(".COM;.EXE;.BAT;.CMD".into()).split(';').map(str::to_lowercase).collect()
    } else {
        vec![String::new()]
    };
    for dir in std::env::split_paths(&path) {
        for ext in &exts {
            let p = dir.join(format!("node{ext}"));
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

fn hidden(cmd: &mut std::process::Command) -> &mut std::process::Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    cmd
}

/// `node --check file`: the last line of what it says when the file doesn't parse.
fn node_check(node: &Path, file: &Path) -> Result<Option<String>, String> {
    let r = hidden(std::process::Command::new(node).arg("--check").arg(file)).output().map_err(|_| py())?;
    if r.status.success() {
        return Ok(None);
    }
    let err = String::from_utf8_lossy(&r.stderr).into_owned();
    let lines = pystr::splitlines(pystr::strip(&err));
    Ok(Some(lines.last().map_or("error".to_string(), |l| l.to_string())))
}

/// Every event script checked in one Node run: the ones that don't parse.
fn node_scripts(node: &Path, scripts: &[Value]) -> Result<Vec<Value>, String> {
    const CHECK: &str = concat!(
        "const fs=require('fs');const vm=require('vm');const s=JSON.parse(fs.readFileSync(process.argv[2],'utf8'));",
        "const bad=[];for(const x of s){try{new vm.Script('(function(){\\n'+x.code+'\\n})');}catch(e){bad.push({uid:x.uid,",
        "file:x.file,error:String(e.message)})}}process.stdout.write(JSON.stringify(bad));"
    );
    let dir =
        std::env::temp_dir().join(format!("gametl-check-{}-{:?}", std::process::id(), std::thread::current().id()));
    std::fs::create_dir_all(&dir).map_err(|_| py())?;
    let (data, checker) = (dir.join("scripts.json"), dir.join("check.js"));
    let written = std::fs::write(&data, pyjson::dumps(&Value::Array(scripts.to_vec()), false))
        .and_then(|_| std::fs::write(&checker, CHECK));
    let run = written.and_then(|_| hidden(std::process::Command::new(node).arg(&checker).arg(&data)).output());
    let _ = std::fs::remove_dir_all(&dir);
    let r = run.map_err(|_| py())?;
    let stdout = String::from_utf8_lossy(&r.stdout);
    let text = if stdout.is_empty() { "[]" } else { stdout.as_ref() };
    match pyjson::loads(text) {
        Ok(Value::Array(a)) => Ok(a),
        _ => Ok(vec![json!({"uid": "", "file": "", "error": first_200(&String::from_utf8_lossy(&r.stderr))})]),
    }
}

fn first_200(s: &str) -> String {
    s.chars().take(200).collect()
}
