//! Deployed Unity games (gametl/adapters/unity/__init__.py, assets.py, rules.py, images.inventory_images): text in script
//! components, command scripts, labels and text scripts, written into edited copies of the game's asset files;
//! Addressables bundles get their new CRC in the catalog; images.py: pictures (textures in `unitytexture.rs`, PNG/JPEG in
//! TextAssets), edited ones written into those copies. Source projects and files of a kind this code doesn't read are the
//! Python engine's (`CANT_READ`).
use super::unityfile::{Loaded, Obj, SerializedFile, Tree, V, bundle_crc};
use super::{ApplyResult, CANT_READ, GameType, Opts, lcscript, rel_of, side_by_side, unitytable, unitytexture};
use crate::pictures::picture::{self, Image};
use crate::project::model::{Issue, Report, TextUnit, preview, scope};
use crate::pystr::{is_space, strip};
use crate::text::{check_final, has_japanese};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use indexmap::IndexMap;
use regex::Regex;
use regex::bytes::Regex as BRegex;
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

const GRAMMAR: &str = "unity";
const CACHE: &str = "unity_texts.json";
const CACHE_VERSION: i64 = 4;
const LABEL_CLASSES: &[&str] = &["TextMeshPro", "TextMeshProUGUI", "Text", "TMP_Text", "TextMesh"];
const LABEL_FIELDS: &[&str] = &["m_text", "m_Text", "text"];
const CLASS_TEXT_ASSET: i32 = 49;
const CLASS_TEXTURE: i32 = 28;
const CLASS_MONO_BEHAVIOUR: i32 = 114;
const CLASS_RESOURCE_MANAGER: i32 = 147;
static RAW_JP: LazyLock<BRegex> = LazyLock::new(|| BRegex::new(r"(?-u)[\xe3-\xe9][\x80-\xbf]{2}").unwrap());
static B64_RUN: LazyLock<BRegex> = LazyLock::new(|| BRegex::new(r"(?-u)[A-Za-z0-9+/]{2,}={0,2}").unwrap());
static B64_STR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:[A-Za-z0-9+/]{4})+(?:[A-Za-z0-9+/]{2}==|[A-Za-z0-9+/]{3}=)?\z").unwrap());
static CONTROL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\x00-\x08\x0b\x0c\x0e-\x1f\x7f]").unwrap());
static JP_CHAR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[\x{3000}-\x{30ff}\x{4e00}-\x{9fff}\x{ff00}-\x{ffef}]").unwrap());
static SLOT_TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)^(.+)\(([A-Za-z]{1,3})\)\n?\z").unwrap());
static SKIP_FILES: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(globalgamemanagers(\.assets)?|unity default resources|unity_builtin_extra)\n?\z").unwrap()
});
static LEVEL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^level\d+\z").unwrap());
static IDENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[{]?[\w\-.]*[A-Za-z_][\w\-.]*[}]?\n?\z").unwrap());
static PLACEHOLDER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"あいうえお|^あ+\n?\z").unwrap());
static TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<[^>]*>").unwrap());
static TILDES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"~+[\s\x1c-\x1f]*\z").unwrap());
static PIC_SKIP: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)font|^fade|^(?:black|white)(?:_\w)?\n?\z|cursor|lightmap|^unity|^sactx|shadow|noise|gradient")
        .unwrap()
});
static PIC_TITLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)title|logo").unwrap());
static PIC_UI: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)ui|menu|button|btn|window|frame|status|label|text|icon|bg0|tab|dialog|config|option|save|load")
        .unwrap()
});

fn unreadable<T>(e: super::unityfile::Unsupported) -> Result<T, String> {
    crate::sessionlog::write("INFO", &format!("Unity: can't read: {}", e.0));
    Err(CANT_READ.to_string())
}

/// A file of the game; one GameTL can't read (UnityWeb, encrypted) is left out: the rest of the game still works.
fn open_or_skip(path: &Path) -> Option<Loaded> {
    match Loaded::open(path) {
        Ok(l) => Some(l),
        Err(e) => {
            crate::sessionlog::write("INFO", &format!("Unity: left out {}: {}", path.display(), e.0));
            None
        }
    }
}

fn data_dir(root: &Path) -> Option<PathBuf> {
    let mut d: Vec<PathBuf> = std::fs::read_dir(root)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_dir()
                && p.file_name().is_some_and(|n| {
                    let n = n.to_string_lossy();
                    if cfg!(windows) { n.to_lowercase().ends_with("_data") } else { n.ends_with("_Data") }
                })
        })
        .collect();
    sort_paths(&mut d);
    d.into_iter().next()
}

use super::rmgame::sort_paths;

fn rglob(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() {
            rglob(&p, out);
        } else {
            out.push(p);
        }
    }
}

use super::rmgame::file_name as name_of;

fn size_of(p: &Path) -> u64 {
    std::fs::metadata(p).map(|m| m.len()).unwrap_or(0)
}

/// Serialized files and AssetBundles that can hold text, smallest first.
fn asset_files(root: &Path) -> Vec<PathBuf> {
    let Some(d) = data_dir(root) else { return Vec::new() };
    let mut out = Vec::new();
    for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
        let p = e.path();
        let n = name_of(&p);
        if p.is_file()
            && !SKIP_FILES.is_match(&n)
            && (LEVEL.is_match(&n) || n.ends_with(".assets") || n.ends_with(".unity3d"))
        {
            out.push(p);
        }
    }
    let sa = d.join("StreamingAssets");
    if sa.is_dir() {
        let mut all = Vec::new();
        rglob(&sa, &mut all);
        let is_bundle =
            |n: &str| if cfg!(windows) { n.to_lowercase().ends_with(".bundle") } else { n.ends_with(".bundle") };
        out.extend(all.into_iter().filter(|p| is_bundle(&name_of(p))));
    }
    out.sort_by_key(|p| (size_of(p), name_of(p)));
    out
}

fn is_bundle_file(p: &Path) -> bool {
    name_of(p).ends_with(".bundle")
}

// ---------------------------------------------------------------------- found strings
#[derive(Clone)]
struct Found {
    file: String,
    cab: String,
    path_id: i64,
    path: Vec<Value>,
    value: String,
    cls: String,
    name: String,
    tree: String,
    index: i64,
    extra: Map<String, Value>,
}

impl Found {
    fn to_json(&self) -> Value {
        json!({"file": self.file, "cab": self.cab, "path_id": self.path_id, "path": self.path, "value": self.value,
               "cls": self.cls, "name": self.name, "tree": self.tree, "index": self.index, "extra": self.extra})
    }

    fn from_json(v: &Value) -> Option<Found> {
        let s = |k: &str| v.get(k).and_then(Value::as_str).map(String::from);
        Some(Found {
            file: s("file")?,
            cab: s("cab")?,
            path_id: v.get("path_id")?.as_i64()?,
            path: v.get("path")?.as_array()?.clone(),
            value: s("value")?,
            cls: s("cls").unwrap_or_default(),
            name: s("name").unwrap_or_default(),
            tree: s("tree").unwrap_or_default(),
            index: v.get("index").and_then(Value::as_i64).unwrap_or(0),
            extra: v.get("extra").and_then(Value::as_object).cloned().unwrap_or_default(),
        })
    }

    fn is(&self, k: &str, v: &str) -> bool {
        self.extra.get(k).and_then(Value::as_str) == Some(v)
    }

    fn raw_path(&self) -> bool {
        self.path.first().and_then(Value::as_str) == Some("@raw")
    }
}

fn dot(path: &[Value]) -> String {
    path.iter().map(crate::pystr::str_value).collect::<Vec<_>>().join(".")
}

fn le_i32(d: &[u8], at: usize) -> Option<i32> {
    d.get(at..at + 4).map(|b| i32::from_le_bytes(b.try_into().unwrap()))
}

/// Length-prefixed UTF-8 strings with Japanese at 4-aligned offsets, from `start`.
fn raw_strings(raw: &[u8], start: usize) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    let mut i = start;
    while i + 4 < raw.len() {
        let n = le_i32(raw, i).unwrap_or(0);
        if 0 < n && n <= 20000 && i + 4 + n as usize <= raw.len() {
            let chunk = &raw[i + 4..i + 4 + n as usize];
            if RAW_JP.is_match(chunk)
                && let Ok(s) = std::str::from_utf8(chunk)
                && has_japanese(s)
                && !s.contains('\0')
            {
                out.push((i, s.to_string()));
            }
        }
        i += 4;
    }
    out
}

fn b64_encode(text: &str) -> String {
    B64.encode(text.as_bytes())
}

fn b64_decode(s: &str) -> Option<String> {
    if !B64_STR.is_match(s) {
        return None;
    }
    let text = String::from_utf8(B64.decode(s).ok()?).ok()?;
    if CONTROL.is_match(&text) || b64_encode(&text) != s { None } else { Some(text) }
}

/// The Japanese text a Base64 string holds.
fn b64_text(s: &str) -> Option<String> {
    if s.chars().count() < 4 {
        return None;
    }
    b64_decode(s).filter(|t| has_japanese(t))
}

/// Length-prefixed Base64 strings holding Japanese at 4-aligned offsets: (offset, text).
fn raw_b64_strings(raw: &[u8], first_only: bool) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    for m in B64_RUN.find_iter(raw) {
        if m.start() < 4 || (m.start() - 4) % 4 != 0 {
            continue;
        }
        let i = m.start() - 4;
        let n = le_i32(raw, i).unwrap_or(0);
        if n >= 4 && n as usize <= m.len() {
            let s = std::str::from_utf8(&m.as_bytes()[..n as usize]).unwrap_or("");
            if let Some(text) = b64_text(s) {
                out.push((i, text));
                if first_only {
                    break;
                }
            }
        }
    }
    out
}

/// Language slots: a tagged Base64 copy of an earlier text isn't a unit (see assets.pair_language_slots).
fn pair_language_slots(found: Vec<Found>, names: Option<&mut HashSet<String>>) -> Vec<Found> {
    let mut last: HashMap<String, usize> = HashMap::new();
    let mut out: Vec<Found> = Vec::new();
    let mut slotted = false;
    for f in found {
        let b64 = f.is("enc", "b64");
        let caps = if b64 { SLOT_TAG.captures(&f.value) } else { None };
        let base = caps.as_ref().and_then(|c| last.get(&c[1]).copied());
        if let (Some(b), Some(c)) = (base, &caps) {
            slotted = true;
            let e = &mut out[b].extra;
            let n = e.get("slots").and_then(Value::as_i64).unwrap_or(0) + 1;
            e.insert("slots".into(), n.into());
            if ["e", "en", "eng"].contains(&c[2].to_lowercase().as_str()) {
                let row = json!([f.path, b64_encode(&f.value)]);
                e.entry("also").or_insert_with(|| json!([])).as_array_mut().unwrap().push(row);
            }
            continue;
        }
        if b64 {
            last.insert(f.value.clone(), out.len());
        }
        out.push(f);
    }
    if slotted {
        if let Some(names) = names {
            names.extend(out.iter().filter(|f| !f.is("enc", "b64")).map(|f| f.value.clone()));
        }
        return out.into_iter().filter(|f| f.extra.get("slots").is_some_and(crate::library::truthy)).collect();
    }
    out.into_iter()
        .filter(|f| !f.is("enc", "b64") || 2 * JP_CHAR.find_iter(&f.value).count() >= f.value.chars().count())
        .collect()
}

fn to_json(v: &V) -> Value {
    match v {
        V::Int(i) => json!(i),
        V::UInt(u) => json!(u),
        V::F32(b) => json!(f32::from_bits(*b) as f64),
        V::F64(b) => json!(f64::from_bits(*b)),
        V::Bool(b) => json!(b),
        V::Str(s) => json!(String::from_utf8_lossy(s)),
        V::Bytes(_) | V::Pair(_) => Value::Null,
        V::List(l) => Value::Array(l.iter().map(to_json).collect()),
        V::Dict(d) => Value::Object(d.iter().map(|(k, x)| (k.clone(), to_json(x))).collect()),
    }
}

fn is_command_script(tree: &V) -> bool {
    match tree.get("command") {
        Some(V::List(c)) if !c.is_empty() => c.iter().take(5).all(|x| x.get("args").is_some()),
        _ => false,
    }
}

fn walk<'a>(v: &'a V, path: &mut Vec<Value>, out: &mut Vec<(Vec<Value>, &'a [u8])>) {
    match v {
        V::Str(s) => out.push((path.clone(), s)),
        V::Dict(d) => {
            for (k, x) in d {
                path.push(json!(k));
                walk(x, path, out);
                path.pop();
            }
        }
        V::List(l) => {
            for (i, x) in l.iter().enumerate() {
                path.push(json!(i));
                walk(x, path, out);
                path.pop();
            }
        }
        _ => {}
    }
}

fn from_tree(
    rel: &str,
    cab: &str,
    pid: i64,
    tree: &V,
    cls: &str,
    borrowed: bool,
    names: &mut HashSet<String>,
) -> Result<Vec<Found>, String> {
    let name = tree
        .get("m_Name")
        .map(|v| {
            String::from_utf8_lossy(match v {
                V::Str(s) => s,
                _ => &[],
            })
            .into_owned()
        })
        .unwrap_or_default();
    let command = is_command_script(tree);
    let kind = if command { "command" } else { "" };
    let mut label = String::new();
    let mut strings = Vec::new();
    walk(tree, &mut Vec::new(), &mut strings);
    let mut out = Vec::new();
    for (i, (path, raw)) in strings.iter().enumerate() {
        // bytes that aren't UTF-8 are kept as they are, so the text is written back unchanged around them
        let lossy = crate::text::utf8_keeping(raw);
        let mut extra = Map::new();
        if borrowed {
            extra.insert("borrowed".into(), json!(true));
        }
        if command && path.len() == 4 && path[0] == json!("command") && path[2] == json!("args") {
            let cmd = tree.get("command").and_then(|c| match c {
                V::List(l) => l.get(path[1].as_u64().unwrap_or(u64::MAX) as usize),
                _ => None,
            });
            let bc = cmd.and_then(|c| c.get("bcType"));
            if bc.and_then(V::int) == Some(0) && path[3] == json!(0) {
                label = lossy.clone();
            }
            extra.insert("bc".into(), bc.map_or(Value::Null, to_json));
            let args = match cmd.and_then(|c| c.get("args")) {
                Some(V::List(l)) => Value::Array(l.iter().map(to_json).collect()),
                _ => json!([]),
            };
            extra.insert("args".into(), args);
            extra.insert("label".into(), json!(label));
        }
        if path.first().and_then(Value::as_str).is_some_and(|p| ["m_Name", "m_Script", "m_GameObject"].contains(&p)) {
            continue;
        }
        let mut s = lossy;
        let jp = has_japanese(&s);
        if !jp {
            let Some(text) = b64_text(&s) else { continue };
            s = text;
            extra.insert("enc".into(), json!("b64"));
        }
        out.push(Found {
            file: rel.into(),
            cab: cab.into(),
            path_id: pid,
            path: path.clone(),
            value: s,
            cls: cls.into(),
            name: name.clone(),
            tree: kind.into(),
            index: i as i64,
            extra,
        });
    }
    Ok(pair_language_slots(out, Some(names)))
}

fn text_asset(f: &SerializedFile, o: &Obj) -> Result<Option<String>, String> {
    let t = f.read_tree(o, None, true)?;
    let script = match t.get("m_Script") {
        Some(V::Str(s) | V::Bytes(s)) => s,
        _ => return Err("a TextAsset without its text".into()),
    };
    Ok(String::from_utf8(script.clone()).ok())
}

fn tree_name(f: &SerializedFile, o: &Obj) -> Option<String> {
    let v = f.read_tree(o, None, true).ok()?;
    match v.get("m_Name")? {
        V::Str(s) => Some(String::from_utf8_lossy(s).into_owned()),
        _ => None,
    }
}

/// (asset file name, path id) → the path the game loads it by, from the ResourceManager.
fn resource_paths(root: &Path) -> Result<HashMap<(String, i64), String>, String> {
    let mut out = HashMap::new();
    let Some(ggm) = data_dir(root).map(|d| d.join("globalgamemanagers")).filter(|p| p.is_file()) else {
        return Ok(out);
    };
    let Some(l) = open_or_skip(&ggm) else { return Ok(out) };
    for f in l.files() {
        for o in f.objects.values().filter(|o| o.class_id == CLASS_RESOURCE_MANAGER) {
            let files: Vec<String> = f
                .externals
                .iter()
                .map(|e| {
                    e.path
                        .rsplit(if cfg!(windows) { &['/', '\\'][..] } else { &['/'][..] })
                        .next()
                        .unwrap_or("")
                        .to_string()
                })
                .collect();
            let Ok(tree) = f.read_tree(o, None, true) else { return Ok(HashMap::new()) };
            let Some(V::List(list)) = tree.get("m_Container") else { return Ok(HashMap::new()) };
            for item in list {
                let V::Pair(p) = item else { continue };
                let V::Str(name) = &p.0 else { continue };
                let (fid, pid) = (
                    p.1.get("m_FileID").and_then(V::int).unwrap_or(0),
                    p.1.get("m_PathID").and_then(V::int).unwrap_or(0),
                );
                let file =
                    if fid >= 1 { files.get(fid as usize - 1).cloned().unwrap_or_default() } else { String::new() };
                out.insert((file, pid), String::from_utf8_lossy(name).into_owned());
            }
        }
    }
    Ok(out)
}

/// Message window name → characters per line, from the scene's BuiMessageScroll components.
fn message_widths(root: &Path) -> HashMap<String, i64> {
    let mut out = HashMap::new();
    let Some(d) = data_dir(root) else { return out };
    let mut levels: Vec<PathBuf> = std::fs::read_dir(&d)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| name_of(p).starts_with("level"))
        .collect();
    sort_paths(&mut levels);
    for p in levels {
        let Ok(l) = Loaded::open(&p) else { continue };
        for f in l.files() {
            for o in f.objects.values().filter(|o| o.class_id == CLASS_MONO_BEHAVIOUR) {
                let (cls, name) = l.class_name(&f, o);
                if cls != "BuiMessageScroll" || name.is_empty() {
                    continue;
                }
                let raw = f.raw(o);
                if raw.len() >= 44 {
                    let width = le_i32(raw, raw.len() - 16).unwrap_or(0) as i64;
                    if (10..=400).contains(&width) {
                        out.entry(name).or_insert(width);
                    }
                }
            }
        }
    }
    out
}

/// Every string with Japanese in the game's MonoBehaviours, and its text scripts.
fn scan(root: &Path) -> Result<Vec<Found>, String> {
    struct Pending {
        rel: String,
        file: Arc<SerializedFile>,
        pid: i64,
        key: Option<String>,
        cls: String,
        name: String,
    }
    let mut found = Vec::new();
    let mut trees: HashMap<String, Arc<Tree>> = HashMap::new();
    let mut pending = Vec::new();
    let mut names = HashSet::new();
    let paths = resource_paths(root)?;
    for path in asset_files(root) {
        let rel = rel_of(root, &path);
        let Some(l) = open_or_skip(&path) else { continue };
        for f in l.files() {
            for o in f.objects.values() {
                if o.class_id == CLASS_TEXT_ASSET {
                    let raw = f.raw(o);
                    if RAW_JP.is_match(raw)
                        && let Some(name) = tree_name(&f, o)
                        && let Ok(Some(text)) = text_asset(&f, o)
                        && unitytable::is_table(&name, &text)
                    {
                        found.push(Found {
                            file: rel.clone(),
                            cab: f.name.clone(),
                            path_id: o.path_id,
                            path: vec![json!("@text")],
                            value: text,
                            cls: "TextAsset".into(),
                            name,
                            tree: "table".into(),
                            index: 0,
                            extra: Map::new(),
                        });
                        continue;
                    }
                    if !(RAW_JP.is_match(raw) && contains(raw, b"\n@") && contains(raw, b"\n*")) {
                        continue;
                    }
                    let Ok(Some(text)) = text_asset(&f, o) else { continue };
                    if lcscript::looks_like_script(&text) {
                        let name = paths
                            .get(&(name_of(&path), o.path_id))
                            .filter(|n| !n.is_empty())
                            .cloned()
                            .or_else(|| tree_name(&f, o))
                            .unwrap_or_default();
                        found.push(Found {
                            file: rel.clone(),
                            cab: f.name.clone(),
                            path_id: o.path_id,
                            path: vec![json!("@text")],
                            value: text,
                            cls: "TextAsset".into(),
                            name,
                            tree: "script".into(),
                            index: 0,
                            extra: Map::new(),
                        });
                    }
                    continue;
                }
                if o.class_id != CLASS_MONO_BEHAVIOUR {
                    continue;
                }
                let raw = f.raw(o);
                let key = f.script_key(o);
                let nodes = f.stype(o).and_then(|t| t.node.clone());
                if let (Some(n), Some(k)) = (&nodes, &key)
                    && !trees.contains_key(k)
                {
                    trees.insert(k.clone(), n.clone());
                }
                if !RAW_JP.is_match(raw) && raw_b64_strings(raw, true).is_empty() {
                    continue;
                }
                if nodes.is_none() {
                    let (cls, name) = l.class_name(&f, o);
                    pending.push(Pending { rel: rel.clone(), file: f.clone(), pid: o.path_id, key, cls, name });
                    continue;
                }
                let Ok(tree) = f.read_tree(o, None, true) else { continue };
                found.extend(from_tree(&rel, &f.name, o.path_id, &tree, "", false, &mut names)?);
            }
        }
    }
    let mut borrowed = Vec::new();
    for p in pending {
        if p.key.as_ref().is_some_and(|k| trees.contains_key(k)) {
            borrowed.push(p);
            continue;
        }
        let o = &p.file.objects[&p.pid];
        let raw = p.file.raw(o);
        if LABEL_CLASSES.contains(&p.cls.as_str()) {
            if let Some((off, s)) = raw_strings(raw, 32).into_iter().next() {
                found.push(Found {
                    file: p.rel.clone(),
                    cab: p.file.name.clone(),
                    path_id: p.pid,
                    path: vec![json!("@raw"), json!(off)],
                    value: s,
                    cls: p.cls.clone(),
                    name: p.name.clone(),
                    tree: String::new(),
                    index: 0,
                    extra: Map::new(),
                });
            }
        } else {
            let list = raw_b64_strings(raw, false)
                .into_iter()
                .enumerate()
                .map(|(i, (off, text))| {
                    let mut extra = Map::new();
                    extra.insert("enc".into(), json!("b64"));
                    Found {
                        file: p.rel.clone(),
                        cab: p.file.name.clone(),
                        path_id: p.pid,
                        path: vec![json!("@raw"), json!(off)],
                        value: text,
                        cls: p.cls.clone(),
                        name: p.name.clone(),
                        tree: String::new(),
                        index: i as i64,
                        extra,
                    }
                })
                .collect();
            found.extend(pair_language_slots(list, None));
        }
    }
    // stripped objects read with a type tree borrowed from a bundle, file by file in the order first met
    let mut order: Vec<String> = Vec::new();
    for p in &borrowed {
        if !order.contains(&p.rel) {
            order.push(p.rel.clone());
        }
    }
    for rel in order {
        for p in borrowed.iter().filter(|p| p.rel == rel) {
            let o = &p.file.objects[&p.pid];
            let nodes = p.key.as_ref().and_then(|k| trees.get(k));
            let Ok(tree) = p.file.read_tree(o, nodes, true) else { continue };
            found.extend(from_tree(&p.rel, &p.file.name, p.pid, &tree, &p.cls, true, &mut names)?);
        }
    }
    if names.is_empty() {
        return Ok(found);
    }
    let mut words = names.clone();
    for n in &names {
        words.extend(n.split(is_space).filter(|w| !w.is_empty()).map(String::from));
    }
    Ok(found
        .into_iter()
        .filter(|f| f.is("enc", "b64") || !f.tree.is_empty() || f.raw_path() || !words.contains(&f.value))
        .collect())
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

fn mtime_ns(m: &std::fs::Metadata) -> u64 {
    m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos() as u64)
}

/// The found strings, from the cache while the asset files haven't changed.
fn found_strings(baseline: &Path, source: &Path) -> Result<Vec<Found>, String> {
    let mut sig = Vec::new();
    for f in asset_files(source) {
        let m = std::fs::metadata(&f).map_err(|e| e.to_string())?;
        sig.push(json!([rel_of(source, &f), m.len(), mtime_ns(&m)]));
    }
    let sig = Value::Array(sig);
    let cache = baseline.parent().unwrap_or(baseline).join(CACHE);
    if let Ok(raw) = std::fs::read_to_string(&cache)
        && let Ok(data) = serde_json::from_str::<Value>(&raw)
        && data.get("version").and_then(Value::as_i64) == Some(CACHE_VERSION)
        && data.get("sig") == Some(&sig)
        && let Some(list) = data.get("found").and_then(Value::as_array)
        && let Some(read) = list.iter().map(Found::from_json).collect::<Option<Vec<_>>>()
    {
        return Ok(read);
    }
    let found = scan(source)?;
    let rows: Vec<Value> = found.iter().map(Found::to_json).collect();
    let text = crate::pyjson::dumps(&json!({"version": CACHE_VERSION, "sig": sig, "found": rows}), false);
    let _ = std::fs::write(&cache, text);
    Ok(found)
}

// ---------------------------------------------------------------------- what is text (rules.py)
struct Piece {
    part: Option<i64>,
    source: String,
    scope: &'static str,
    kind: &'static str,
    visible: bool,
    single: bool,
    context: String,
}

fn is_identifier(s: &str) -> bool {
    IDENT.is_match(strip(s)) && !s.contains(' ') && !s.contains('　')
}

fn is_placeholder(s: &str) -> bool {
    PLACEHOLDER.is_match(&TAG.replace_all(s, ""))
}

fn piece(
    part: Option<i64>,
    source: &str,
    scope: &'static str,
    kind: &'static str,
    visible: bool,
    single: bool,
    context: String,
) -> Piece {
    Piece { part, source: source.to_string(), scope, kind, visible, single, context }
}

fn units_for(f: &Found) -> Vec<Piece> {
    let file = f.file.rsplit('/').next().unwrap_or(&f.file);
    let place = if f.name.is_empty() { file } else { f.name.as_str() };
    if f.tree == "command" {
        return command_units(f, place);
    }
    if is_placeholder(&f.value) {
        return Vec::new();
    }
    let single = !f.value.contains('\n');
    let fields = dot(&f.path);
    if f.is("enc", "b64") {
        let field = if f.raw_path() { String::new() } else { format!(", field {fields}") };
        if f.extra.get("slots").is_some_and(crate::library::truthy) {
            return vec![piece(None, &f.value, scope::UI, "text", true, single, format!("game text '{place}'{field}"))];
        }
        return vec![piece(None, &f.value, scope::UI, "data", false, false, format!("game data '{place}'{field}"))];
    }
    let last = f.path.last().and_then(Value::as_str).unwrap_or("");
    if f.raw_path() || (LABEL_FIELDS.contains(&last) && (f.cls.is_empty() || LABEL_CLASSES.contains(&f.cls.as_str()))) {
        let ctx =
            if f.name.is_empty() { "on-screen label".to_string() } else { format!("on-screen label '{}'", f.name) };
        return vec![piece(None, &f.value, scope::UI, "label", true, single, ctx)];
    }
    if is_identifier(&f.value) {
        return Vec::new();
    }
    let cls = if f.cls.is_empty() { "game data" } else { f.cls.as_str() };
    vec![piece(None, &f.value, scope::UI, "data", false, false, format!("{cls} '{place}', field {fields}"))]
}

fn command_units(f: &Found, place: &str) -> Vec<Piece> {
    let Some(args) = f.extra.get("args").and_then(Value::as_array).filter(|_| f.path.len() == 4) else {
        return Vec::new();
    };
    let j = f.path[3].as_i64().unwrap_or(-1);
    let head = args.first().and_then(Value::as_str).unwrap_or("");
    let label = f.extra.get("label").and_then(Value::as_str).unwrap_or("");
    let ctx = format!("script {place}{}", if label.is_empty() { String::new() } else { format!(", section {label}") });
    if !head.starts_with('@') && f.extra.get("bc") != Some(&json!(0)) && args.len() == 1 && j == 0 {
        if is_placeholder(&f.value) {
            return Vec::new();
        }
        return vec![piece(None, &f.value, scope::DIALOGUE, "message", true, false, ctx)];
    }
    if (head == "@sel" || head == "@sel2") && j == 1 {
        let all = f.value.split(',').collect::<Vec<_>>().join(" / ");
        return f
            .value
            .split(',')
            .enumerate()
            .filter(|(_, p)| has_japanese(p))
            .map(|(k, p)| {
                piece(Some(k as i64), p, scope::CHOICES, "choice", true, true, format!("{ctx}; one choice of: {all}"))
            })
            .collect();
    }
    if head == "@func" && args.len() > 1 && args[1].as_str() == Some("textmask") && j == 2 {
        return vec![piece(None, &f.value, scope::UI, "title", true, true, format!("{ctx}; an ending's title"))];
    }
    Vec::new()
}

fn clean_choice(text: &str) -> String {
    strip(&crate::text::wrap::join_lines(text).replace(',', "，")).to_string()
}

fn join_choices(source: &str, parts: &HashMap<i64, String>) -> String {
    source
        .split(',')
        .enumerate()
        .map(|(k, s)| parts.get(&(k as i64)).map_or_else(|| s.to_string(), |p| clean_choice(p)))
        .collect::<Vec<_>>()
        .join(",")
}

/// A '~' at the end of a script line makes the game wait for a click: new ones in a translation become '～'.
fn fix_tildes(source: &str, text: &str) -> String {
    if !text.contains('~') {
        return text.to_string();
    }
    let tail = TILDES.find(source).map_or("", |m| m.as_str());
    let body = if !tail.is_empty() && text.ends_with(tail) { &text[..text.len() - tail.len()] } else { text };
    let mut keep = source.matches('~').count() as i64 - tail.matches('~').count() as i64;
    let mut out = String::new();
    for ch in body.chars() {
        if ch == '~' {
            if keep > 0 {
                keep -= 1;
                out.push('~');
            } else {
                out.push('～');
            }
        } else {
            out.push(ch);
        }
    }
    out.push_str(&text[body.len()..]);
    out
}

fn final_text(u: &TextUnit, text: &str) -> String {
    if u.locator.get("table").is_some() {
        return unitytable::game_text(&fix_tildes(&u.source, text));
    }
    if u.locator.is_object() {
        return lcscript::game_text(&fix_tildes(&u.source, text), &u.source);
    }
    let t = if u.kind == "choice" { clean_choice(text) } else { text.to_string() };
    fix_tildes(&u.source, &t)
}

fn uid(f: &Found, part: Option<String>) -> String {
    let file = f.file.rsplit('/').next().unwrap_or(&f.file);
    let mut where_ = file.to_string();
    if f.cab != where_ {
        where_ = format!("{where_}:{}", f.cab);
    }
    let mut out = format!("{where_}#{}/{}", f.path_id, dot(&f.path));
    if let Some(p) = part {
        out.push('/');
        out.push_str(&p);
    }
    out
}

// ---------------------------------------------------------------------- pictures
fn jpeg_size(raw: &[u8]) -> Option<(i64, i64)> {
    let mut i = 2;
    while i + 4 <= raw.len() {
        if raw[i] != 0xFF {
            return None;
        }
        let m = raw[i + 1];
        if m == 0xFF {
            i += 1;
            continue;
        }
        let n = u16::from_be_bytes([raw[i + 2], raw[i + 3]]) as usize;
        if matches!(m, 0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF) {
            let h = u16::from_be_bytes([*raw.get(i + 5)?, *raw.get(i + 6)?]) as i64;
            let w = u16::from_be_bytes([*raw.get(i + 7)?, *raw.get(i + 8)?]) as i64;
            return Some((w, h));
        }
        if m == 0xDA {
            return None;
        }
        i += 2 + n;
    }
    None
}

fn picture_size(raw: &[u8]) -> Option<(i64, i64)> {
    let head = &raw[..raw.len().min(300)];
    let find = |needle: &[u8]| head.windows(needle.len()).position(|w| w == needle);
    if let Some(i) = find(b"\x89PNG\r\n\x1a\n")
        && head.get(i + 12..i + 16) == Some(b"IHDR")
    {
        let be = |at: usize| head.get(at..at + 4).map(|b| u32::from_be_bytes(b.try_into().unwrap()) as i64);
        return Some((be(i + 16)?, be(i + 20)?));
    }
    let i = find(b"\xff\xd8\xff")?;
    if i <= 260 { jpeg_size(&raw[i..]) } else { None }
}

/// A picture of the game (images.Pic).
struct Pic {
    file: String,
    cab: String,
    path_id: i64,
    /// a PNG/JPEG kept in a TextAsset; otherwise a texture
    bytes: bool,
    name: String,
    size: (i64, i64),
}

type Pictures = Arc<IndexMap<String, Pic>>;
type Signature = (PathBuf, Vec<(String, u64, Option<std::time::SystemTime>)>);

static PICTURES: Mutex<Option<(Signature, Pictures)>> = Mutex::new(None);
/// One at a time: thumbnails ask side by side, and each of these reads whole asset files.
static LISTING: Mutex<()> = Mutex::new(());
static OPENING: Mutex<()> = Mutex::new(());

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// images.pictures: every picture of the game by its path, kept while the asset files don't change.
fn pictures(root: &Path) -> Result<Pictures, String> {
    let files = asset_files(root);
    let stamp = |f: &PathBuf| {
        let m = std::fs::metadata(f).ok();
        (name_of(f), m.as_ref().map_or(0, std::fs::Metadata::len), m.and_then(|m| m.modified().ok()))
    };
    let sig: Signature = (root.to_path_buf(), files.iter().map(stamp).collect());
    let _one_at_a_time = lock(&LISTING);
    if let Some((old, known)) = lock(&PICTURES).as_ref()
        && *old == sig
    {
        return Ok(known.clone());
    }
    let paths = resource_paths(root)?;
    let mut found = Vec::new();
    for path in &files {
        let rel = rel_of(root, path);
        let Some(l) = open_or_skip(path) else { continue };
        for f in l.files() {
            for o in f.objects.values() {
                if o.class_id == CLASS_TEXTURE {
                    let Ok(t) = f.read_tree(o, None, true) else { continue };
                    let n = |k: &str| t.get(k).and_then(V::int).unwrap_or(0);
                    let (w, h) = (n("m_Width"), n("m_Height"));
                    if w != 0 && h != 0 {
                        let name = match t.get("m_Name") {
                            Some(V::Str(s)) if !s.is_empty() => String::from_utf8_lossy(s).into_owned(),
                            _ => "texture".to_string(),
                        };
                        let cab = f.name.clone();
                        found.push(Pic {
                            file: rel.clone(),
                            cab,
                            path_id: o.path_id,
                            bytes: false,
                            name,
                            size: (w, h),
                        });
                    }
                } else if o.class_id == CLASS_TEXT_ASSET
                    && let Some(size) = picture_size(f.raw(o))
                {
                    let known = paths.get(&(name_of(path), o.path_id)).filter(|n| !n.is_empty()).cloned();
                    let Some(name) = known.or_else(|| tree_name(&f, o)) else { continue };
                    let cab = f.name.clone();
                    found.push(Pic { file: rel.clone(), cab, path_id: o.path_id, bytes: true, name, size });
                }
            }
        }
    }
    let mut seen: HashMap<(String, String), i64> = HashMap::new();
    for p in &found {
        *seen.entry((p.file.clone(), p.name.clone())).or_default() += 1;
    }
    let mut list: IndexMap<String, Pic> = IndexMap::new();
    for p in found {
        let suffix =
            if seen[&(p.file.clone(), p.name.clone())] > 1 { format!("~{}", p.path_id) } else { String::new() };
        list.insert(format!("{}/{}{suffix}.png", p.file, p.name), p);
    }
    let list = Arc::new(list);
    *lock(&PICTURES) = Some((sig, list.clone()));
    Ok(list)
}

/// The asset files read last: a game's pictures are mostly asked for one file at a time.
static OPENED: Mutex<Vec<(PathBuf, Arc<Loaded>)>> = Mutex::new(Vec::new());

fn opened(path: &Path) -> Result<Arc<Loaded>, String> {
    let _one_at_a_time = lock(&OPENING);
    if let Some((_, l)) = lock(&OPENED).iter().find(|(p, _)| p == path) {
        return Ok(l.clone());
    }
    let l = Arc::new(Loaded::open(path).or_else(unreadable)?);
    let mut all = lock(&OPENED);
    all.push((path.to_path_buf(), l.clone()));
    if all.len() > 3 {
        all.remove(0);
    }
    Ok(l)
}

/// images.object_image for a texture: its pixels, wherever they are kept.
fn texture_image(l: &Loaded, f: &SerializedFile, t: &V) -> Result<Image, String> {
    let n = |v: Option<&V>| v.and_then(V::int).unwrap_or(0);
    let inline = match t.get("image data") {
        Some(V::Bytes(b)) | Some(V::Str(b)) if !b.is_empty() => Some(b.clone()),
        _ => None,
    };
    let data = match inline {
        Some(b) => b,
        None => {
            let stream = t.get("m_StreamData").ok_or("No image data found")?;
            let path = stream.get("path").and_then(V::text).unwrap_or("");
            let (offset, size) = (n(stream.get("offset")) as u64, n(stream.get("size")) as usize);
            l.resource(path, offset, size).ok_or_else(|| format!("Resource file {path} not found"))?
        }
    };
    let (w, h) = (n(t.get("m_Width")) as usize, n(t.get("m_Height")) as usize);
    let blob = platform_blob(t);
    unitytexture::decode_for(&data, (w, h), n(t.get("m_TextureFormat")), f.unity_crunch(), f.platform(), &blob)
}

/// m_PlatformBlob: how a console keeps this texture.
fn platform_blob(t: &V) -> Vec<u8> {
    match t.get("m_PlatformBlob") {
        Some(V::Bytes(b)) | Some(V::Str(b)) => b.clone(),
        Some(V::List(items)) => items.iter().filter_map(|v| v.int().map(|x| x as u8)).collect(),
        _ => Vec::new(),
    }
}

/// The file bytes of a TextAsset picture.
fn script_bytes(t: &V) -> Option<&Vec<u8>> {
    match t.get("m_Script") {
        Some(V::Str(b)) | Some(V::Bytes(b)) => Some(b),
        _ => None,
    }
}

/// images.read_image: a picture, as `picture::decode` reads it.
fn read_picture(root: &Path, rel: &str) -> Result<Vec<u8>, String> {
    let pics = pictures(root)?;
    let p = pics.get(rel).ok_or_else(|| format!("no such picture: {rel}"))?;
    let l = opened(&root.join(&p.file))?;
    let f = l.files().into_iter().find(|f| f.name == p.cab && f.objects.contains_key(&p.path_id));
    let f = f.ok_or_else(|| format!("no such picture: {rel}"))?;
    let t = f.read_tree(&f.objects[&p.path_id], None, true)?;
    if p.bytes {
        return script_bytes(&t).cloned().ok_or_else(|| "this picture has no data".to_string());
    }
    Ok(picture::pack(&texture_image(&l, &f, &t)?))
}

/// One edited picture for its asset file.
struct PicEdit {
    cab: String,
    pid: i64,
    im: Image,
}

/// Unity._picture_edits: asset file → its edited pictures, with the problems found.
fn picture_edits(
    source: &Path,
    specs: &[(String, Value)],
    res: &mut ApplyResult,
) -> Result<HashMap<String, Vec<PicEdit>>, String> {
    let mut out: HashMap<String, Vec<PicEdit>> = HashMap::new();
    if specs.is_empty() {
        return Ok(out);
    }
    let pics = pictures(source)?;
    for (path, spec) in specs {
        let Some(p) = pics.get(path) else {
            res.issues.push(Issue::new("error", "image", "the game no longer has this picture").file(path));
            continue;
        };
        let made = read_picture(source, path).and_then(|raw| picture::edited(&picture::decode(&raw)?, spec));
        let (edited, problems) = match made {
            Err(e) => (None, vec![format!("image edit failed: {e}")]),
            Ok(done) => done,
        };
        let sev = if edited.is_none() { "error" } else { "warning" };
        res.issues.extend(problems.into_iter().map(|m| Issue::new(sev, "image", m).file(path)));
        if let Some(im) = edited {
            out.entry(p.file.clone()).or_default().push(PicEdit { cab: p.cab.clone(), pid: p.path_id, im });
        }
    }
    Ok(out)
}

fn set_int(t: &mut V, key: &str, value: i64) {
    if let V::Dict(d) = t
        && let Some(x) = d.get_mut(key)
    {
        *x = match x {
            V::UInt(_) => V::UInt(value as u64),
            V::Bool(_) => V::Bool(value != 0),
            _ => V::Int(value),
        };
    }
}

/// images.store: the object with the picture in it, as bytes (`Texture2D.set_image` with RGBA32, or the picture's file
/// in a TextAsset in the format it had).
fn stored_picture(f: &SerializedFile, o: &Obj, im: &Image) -> Result<Vec<u8>, String> {
    let mut t = f.read_tree(o, None, true)?;
    if o.class_id == CLASS_TEXTURE {
        let data = unitytexture::encode_rgba32_for(im, f.platform(), &platform_blob(&t))?;
        set_int(&mut t, "m_Width", im.w as i64);
        set_int(&mut t, "m_Height", im.h as i64);
        set_int(&mut t, "m_MipMap", 0);
        set_int(&mut t, "m_MipCount", 1);
        set_int(&mut t, "m_CompleteImageSize", data.len() as i64);
        set_int(&mut t, "m_TextureFormat", unitytexture::RGBA32);
        let V::Dict(d) = &mut t else { return Err("this picture has no fields".into()) };
        let kept = match d.get("image data") {
            Some(V::Str(_)) => V::Str(data),
            _ => V::Bytes(data),
        };
        d.insert("image data".into(), kept);
        if let Some(stream @ V::Dict(_)) = d.get_mut("m_StreamData") {
            set_int(stream, "offset", 0);
            set_int(stream, "size", 0);
            if let V::Dict(s) = stream {
                s.insert("path".into(), V::Str(Vec::new()));
            }
        }
    } else {
        let old = script_bytes(&t).ok_or("this picture has no data")?;
        let bytes = matches!(t.get("m_Script"), Some(V::Bytes(_)));
        let data = if picture::is_jpeg(old) { picture::encode_jpeg(im)? } else { picture::encode(im)? };
        set_path(&mut t, &[json!("m_Script")], if bytes { V::Bytes(data) } else { V::Str(data) })?;
    }
    f.write_tree(o, &t, None)
}

/// Unity._check_pictures: every edited picture can be read back from its written asset file, at the original size.
fn check_pictures(work: &Path, source: &Path, opts: &Opts, applied: &[(String, String)]) -> Result<Vec<Issue>, String> {
    let mut issues = Vec::new();
    if opts.image_specs.is_empty() {
        return Ok(issues);
    }
    let pics = pictures(source)?;
    let mut files: HashMap<String, Arc<Loaded>> = HashMap::new();
    for (path, _) in &opts.image_specs {
        let Some(p) = pics.get(path).filter(|p| applied.iter().any(|(a, _)| *a == p.file)) else { continue };
        let read = (|| -> Result<Image, String> {
            if !files.contains_key(&p.file) {
                let l = Loaded::open(&work.join(&p.file)).map_err(|e| e.0)?;
                files.insert(p.file.clone(), Arc::new(l));
            }
            let l = &files[&p.file];
            let f = l.files().into_iter().find(|f| f.name == p.cab && f.objects.contains_key(&p.path_id));
            let f = f.ok_or("the picture isn't in the file")?;
            let t = f.read_tree(&f.objects[&p.path_id], None, true)?;
            if p.bytes {
                picture::decode(script_bytes(&t).ok_or("this picture has no data")?)
            } else {
                texture_image(l, &f, &t)
            }
        })();
        match read {
            Ok(im) if (im.w as i64, im.h as i64) == p.size => {}
            Ok(im) => {
                let was = format!("({}, {})", p.size.0, p.size.1);
                let msg = format!("size {} differs from the original {was}", im.size_text());
                issues.push(Issue::new("error", "image", msg).file(path));
            }
            Err(e) => {
                let msg = format!("the written picture can't be read: {e}");
                issues.push(Issue::new("error", "image", msg).file(path));
            }
        }
    }
    Ok(issues)
}

fn inventory_images(root: &Path) -> Result<Vec<Value>, String> {
    let list = pictures(root)?;
    let mut out: Vec<(i64, String, &'static str)> = Vec::new();
    for (path, p) in list.iter() {
        let base = p.name.rsplit('/').next().unwrap_or(&p.name);
        let (w, h) = p.size;
        if w.min(h) < 24 || PIC_SKIP.is_match(base) {
            continue;
        }
        let in_bundle = p.file.ends_with(".bundle");
        let (reason, prio) = if PIC_TITLE.is_match(base) {
            ("title screen", 1)
        } else if p.bytes {
            ("event picture", 4)
        } else if PIC_UI.is_match(base) || (!in_bundle && w.max(h) >= 512) {
            ("game screen picture", 2)
        } else if in_bundle {
            ("picture in a bundle", 4)
        } else {
            ("game picture", 4)
        };
        out.push((prio, path.clone(), reason));
    }
    out.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
    Ok(out
        .into_iter()
        .map(|(p, path, r)| json!({"path": path, "reason": r, "reachable": true, "priority": p}))
        .collect())
}

// ---------------------------------------------------------------------- writing (assets.write_file)
#[derive(Clone)]
struct Edit {
    cab: String,
    pid: i64,
    path: Vec<Value>,
    old: String,
    new: String,
    borrowed: bool,
}

fn path_key(path: &[Value]) -> String {
    crate::pyjson::dumps(&Value::Array(path.to_vec()), false)
}

fn head_is(path: &[Value], s: &str) -> bool {
    path.first().and_then(Value::as_str) == Some(s)
}

fn replace_raw_string(raw: &[u8], offset: usize, old: &str, new: &str) -> Result<Vec<u8>, String> {
    let changed = || "the text at this place changed".to_string();
    let n = le_i32(raw, offset).ok_or_else(changed)?;
    let ob = old.as_bytes();
    if n as i64 != ob.len() as i64 || raw.get(offset + 4..offset + 4 + ob.len()) != Some(ob) {
        return Err(changed());
    }
    let end = (offset + 4 + ob.len()).div_ceil(4) * 4;
    let nb = new.as_bytes();
    let mut body = (nb.len() as i32).to_le_bytes().to_vec();
    body.extend(nb);
    body.resize((offset + body.len()).div_ceil(4) * 4 - offset, 0);
    let mut out = raw[..offset].to_vec();
    out.extend(body);
    out.extend_from_slice(raw.get(end..).unwrap_or(&[]));
    Ok(out)
}

fn get_path<'a>(tree: &'a V, path: &[Value]) -> Result<&'a V, String> {
    let mut v = tree;
    for p in path {
        v = match (v, p) {
            (V::Dict(d), Value::String(k)) => d.get(k).ok_or_else(|| crate::pystr::repr(k))?,
            (V::List(l), Value::Number(n)) => {
                l.get(n.as_u64().unwrap_or(u64::MAX) as usize).ok_or("list index out of range")?
            }
            _ => return Err("field not found".into()),
        };
    }
    Ok(v)
}

fn set_path(tree: &mut V, path: &[Value], value: V) -> Result<(), String> {
    let mut v = tree;
    for p in path {
        v = match (v, p) {
            (V::Dict(d), Value::String(k)) => d.get_mut(k).ok_or("field not found")?,
            (V::List(l), Value::Number(n)) => {
                l.get_mut(n.as_u64().unwrap_or(u64::MAX) as usize).ok_or("list index out of range")?
            }
            _ => return Err("field not found".into()),
        };
    }
    *v = value;
    Ok(())
}

/// Type trees for the stripped objects being edited, taken from the bundles that keep the same scripts.
fn borrowed_trees(files: &[PathBuf], mut want: HashSet<String>) -> Result<HashMap<String, Arc<Tree>>, String> {
    let mut out = HashMap::new();
    for path in files {
        if want.is_empty() {
            break;
        }
        let Some(l) = open_or_skip(path) else { continue };
        for f in l.files() {
            for o in f.objects.values().filter(|o| o.class_id == CLASS_MONO_BEHAVIOUR) {
                if let (Some(k), Some(n)) = (f.script_key(o), f.stype(o).and_then(|t| t.node.clone()))
                    && want.remove(&k)
                {
                    out.insert(k, n);
                }
            }
        }
    }
    Ok(out)
}

type Objects = HashMap<(String, i64), Arc<SerializedFile>>;

fn objects_of(l: &Loaded) -> Objects {
    let mut objs = HashMap::new();
    for f in l.files() {
        for pid in f.objects.keys() {
            objs.insert((f.name.clone(), *pid), f.clone());
        }
    }
    objs
}

/// What could not be written: text edits and their reasons, the reasons for pictures.
type Written = (Vec<(Edit, String)>, Vec<String>);

fn write_file(
    root: &Path,
    rel: &str,
    edits: &[Edit],
    pics: &[PicEdit],
    out: &Path,
    borrow: &[PathBuf],
) -> Result<Written, String> {
    let l = Loaded::open(&root.join(rel)).or_else(unreadable)?;
    let objs = objects_of(&l);
    let want: HashSet<String> = edits
        .iter()
        .filter(|e| e.borrowed)
        .filter_map(|e| {
            let f = objs.get(&(e.cab.clone(), e.pid))?;
            f.script_key(f.objects.get(&e.pid)?)
        })
        .collect();
    let trees = if want.is_empty() { HashMap::new() } else { borrowed_trees(borrow, want)? };
    let mut failed = Vec::new();
    let mut groups: IndexMap<(String, i64), Vec<&Edit>> = IndexMap::new();
    for e in edits {
        groups.entry((e.cab.clone(), e.pid)).or_default().push(e);
    }
    let mut new: HashMap<(String, i64), Vec<u8>> = HashMap::new();
    let mut pics_failed = Vec::new();
    for p in pics {
        let key = (p.cab.clone(), p.pid);
        let Some(f) = objs.get(&key) else {
            pics_failed.push("the game file no longer has this text".to_string());
            continue;
        };
        match stored_picture(f, &f.objects[&p.pid], &p.im) {
            Ok(b) => {
                new.insert(key, b);
            }
            Err(e) => pics_failed.push(format!("can't write the picture: {e}")),
        }
    }
    for (key, group) in groups {
        let Some(f) = objs.get(&key) else {
            failed.extend(group.iter().map(|e| ((*e).clone(), "the game file no longer has this text".to_string())));
            continue;
        };
        let o = &f.objects[&key.1];
        for e in group.iter().filter(|e| head_is(&e.path, "@text")) {
            let done = (|| -> Result<Vec<u8>, String> {
                if text_asset(f, o)?.as_deref() != Some(&e.old) {
                    return Err("the text at this place changed".into());
                }
                let mut t = f.read_tree(o, None, true)?;
                let bytes = matches!(t.get("m_Script"), Some(V::Bytes(_)));
                let v = if bytes { V::Bytes(e.new.clone().into_bytes()) } else { V::Str(e.new.clone().into_bytes()) };
                set_path(&mut t, &[json!("m_Script")], v)?;
                f.write_tree(o, &t, None)
            })();
            match done {
                Ok(b) => {
                    new.insert(key.clone(), b);
                }
                Err(why) => failed.push(((*e).clone(), why)),
            }
        }
        let mut raw_edits: Vec<&&Edit> = group.iter().filter(|e| head_is(&e.path, "@raw")).collect();
        let tree_edits: Vec<&&Edit> =
            group.iter().filter(|e| !head_is(&e.path, "@raw") && !head_is(&e.path, "@text")).collect();
        if !raw_edits.is_empty() {
            let mut raw = f.raw(o).to_vec();
            raw_edits.sort_by_key(|e| std::cmp::Reverse(e.path[1].as_i64().unwrap_or(0)));
            for e in raw_edits {
                match replace_raw_string(&raw, e.path[1].as_u64().unwrap_or(0) as usize, &e.old, &e.new) {
                    Ok(b) => raw = b,
                    Err(why) => failed.push(((**e).clone(), why)),
                }
            }
            new.insert(key.clone(), raw);
        }
        if !tree_edits.is_empty() {
            let stripped = f.stype(o).is_some_and(|t| t.node.is_none());
            let nodes = if stripped { f.script_key(o).and_then(|k| trees.get(&k)) } else { None };
            let mut tree = match f.read_tree(o, nodes, true) {
                Ok(t) => t,
                Err(why) => {
                    failed.extend(
                        tree_edits.iter().map(|e| ((***e).clone(), format!("can't read the game object: {why}"))),
                    );
                    continue;
                }
            };
            for e in tree_edits {
                let done = match get_path(&tree, &e.path) {
                    Ok(V::Str(s)) if *s == crate::text::bytes_keeping(&e.old) => {
                        set_path(&mut tree, &e.path, V::Str(crate::text::bytes_keeping(&e.new)))
                    }
                    Ok(_) => Err("the text at this place changed".to_string()),
                    Err(why) => Err(why),
                };
                if let Err(why) = done {
                    failed.push(((**e).clone(), why));
                }
            }
            let bytes = f.write_tree(o, &tree, nodes).map_err(|_| CANT_READ.to_string())?;
            new.insert(key.clone(), bytes);
        }
    }
    let data = l.save(&new).or_else(unreadable)?;
    if let Some(d) = out.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    std::fs::write(out, data).map_err(|e| e.to_string())?;
    Ok((failed, pics_failed))
}

/// Current values at the given places of a written file: (cab, path id, field path) → text.
fn read_back(
    path: &Path,
    wanted: &[Edit],
    borrow: &[PathBuf],
    original: &Path,
) -> Result<HashMap<(String, i64, String), String>, String> {
    let l = Loaded::open(path).or_else(unreadable)?;
    let objs = objects_of(&l);
    let mut trees = HashMap::new();
    let has_stripped =
        objs.iter().any(|(k, f)| f.objects.get(&k.1).is_some_and(|o| f.stype(o).is_some_and(|t| t.node.is_none())));
    if has_stripped {
        let want: HashSet<String> = wanted
            .iter()
            .filter(|e| !head_is(&e.path, "@raw") && !head_is(&e.path, "@text"))
            .filter_map(|e| {
                let f = objs.get(&(e.cab.clone(), e.pid))?;
                f.script_key(f.objects.get(&e.pid)?)
            })
            .collect();
        if !want.is_empty() {
            trees = borrowed_trees(borrow, want)?;
        }
    }
    let mut raw_at: IndexMap<(String, i64), Vec<usize>> = IndexMap::new();
    for e in wanted.iter().filter(|e| head_is(&e.path, "@raw")) {
        let list = raw_at.entry((e.cab.clone(), e.pid)).or_default();
        let off = e.path[1].as_u64().unwrap_or(0) as usize;
        if !list.contains(&off) {
            list.push(off);
        }
    }
    let mut moves: HashMap<(String, i64), HashMap<usize, usize>> = HashMap::new();
    if raw_at.values().any(|v| v.len() > 1) {
        let lo = Loaded::open(original).or_else(unreadable)?;
        let orig = objects_of(&lo);
        for (key, offs) in &raw_at {
            let (Some(a), Some(b)) = (orig.get(key), objs.get(key)) else { continue };
            if offs.len() > 1 {
                let mut sorted = offs.clone();
                sorted.sort_unstable();
                let (ro, rn) = (a.raw(&a.objects[&key.1]), b.raw(&b.objects[&key.1]));
                let mut map = HashMap::new();
                let mut shift = 0i64;
                let mut ok = true;
                for o in sorted {
                    let p = o as i64 + shift;
                    map.insert(o, p as usize);
                    let (Some(n0), Some(n1)) = (le_i32(ro, o), le_i32(rn, p as usize)) else {
                        ok = false;
                        break;
                    };
                    let pad = |n: i64| n + (-n).rem_euclid(4);
                    shift += pad(n1 as i64) - pad(n0 as i64);
                }
                if ok {
                    moves.insert(key.clone(), map);
                }
            }
        }
    }
    let mut out = HashMap::new();
    let mut cache: HashMap<(String, i64), Option<V>> = HashMap::new();
    for e in wanted {
        let key = (e.cab.clone(), e.pid);
        let Some(f) = objs.get(&key) else { continue };
        let o = &f.objects[&e.pid];
        let ok = (e.cab.clone(), e.pid, path_key(&e.path));
        if head_is(&e.path, "@text") {
            if let Ok(Some(t)) = text_asset(f, o) {
                out.insert(ok, t);
            }
            continue;
        }
        if head_is(&e.path, "@raw") {
            let at0 = e.path[1].as_u64().unwrap_or(0) as usize;
            let at = moves.get(&key).and_then(|m| m.get(&at0)).copied().unwrap_or(at0);
            let raw = f.raw(o);
            if let Some(n) = le_i32(raw, at).and_then(|n| usize::try_from(n).ok())
                && let Some(s) = raw.get(at + 4..at + 4 + n)
                && let Ok(t) = std::str::from_utf8(s)
            {
                out.insert(ok, t.to_string());
            }
            continue;
        }
        let tree = cache.entry(key).or_insert_with(|| {
            let stripped = f.stype(o).is_some_and(|t| t.node.is_none());
            let nodes = if stripped { f.script_key(o).and_then(|k| trees.get(&k)) } else { None };
            f.read_tree(o, nodes, true).ok()
        });
        if let Some(t) = tree
            && let Ok(V::Str(s)) = get_path(t, &e.path)
        {
            out.insert(ok, crate::text::utf8_keeping(s));
        }
    }
    Ok(out)
}

type ScriptKey = (String, String, i64);

fn scripts_of(baseline: &Path, source: &Path, units: &[TextUnit]) -> Result<HashMap<ScriptKey, String>, String> {
    if !units.iter().any(|u| u.locator.get("script").is_some()) {
        return Ok(HashMap::new());
    }
    Ok(found_strings(baseline, source)?
        .into_iter()
        .filter(|f| f.tree == "script" || f.tree == "table")
        .map(|f| ((f.file, f.cab, f.path_id), f.value))
        .collect())
}

type FileEdits = IndexMap<String, Vec<Edit>>;

fn script_edits(
    units: &[TextUnit],
    tr: &HashMap<String, String>,
    scripts: &HashMap<ScriptKey, String>,
    widths: &HashMap<String, i64>,
) -> (FileEdits, Vec<(String, String)>) {
    const CHANGED: &str = "the game's script changed since the scan";
    let mut english: IndexMap<ScriptKey, IndexMap<lcscript::Key, (String, String)>> = IndexMap::new();
    let mut uids: HashMap<(ScriptKey, lcscript::Key), String> = HashMap::new();
    let mut skipped = Vec::new();
    let mut tables: HashSet<ScriptKey> = HashSet::new();
    for u in units {
        let Some(t) = tr.get(&u.uid) else { continue };
        let Some(script) = u.locator.get("script").and_then(Value::as_array) else { continue };
        let key: ScriptKey =
            (u.file.clone(), script[0].as_str().unwrap_or("").to_string(), script[1].as_i64().unwrap_or(0));
        let line = u.locator["line"].as_i64().unwrap_or(0);
        let old = scripts.get(&key).and_then(|text| text.split('\n').nth(line as usize));
        if old != u.locator["old"].as_str() || old.is_none() {
            skipped.push((u.uid.clone(), CHANGED.to_string()));
            continue;
        }
        let part = u.locator["part"].as_i64();
        let slot = u.locator["slot"].as_str().unwrap_or("").to_string();
        if u.locator.get("table").is_some() {
            tables.insert(key.clone());
        }
        english.entry(key.clone()).or_default().insert((line, part), (slot, final_text(u, t)));
        uids.insert((key, (line, part)), u.uid.clone());
    }
    let mut out: IndexMap<String, Vec<Edit>> = IndexMap::new();
    for (key, parts) in english {
        let text = &scripts[&key];
        let (new, stale) = if tables.contains(&key) {
            unitytable::rebuild(text, &parts)
        } else {
            lcscript::rebuild(text, &parts, widths)
        };
        for p in stale {
            skipped.push((uids[&(key.clone(), p)].clone(), CHANGED.to_string()));
        }
        if new != *text {
            out.entry(key.0.clone()).or_default().push(Edit {
                cab: key.1.clone(),
                pid: key.2,
                path: vec![json!("@text")],
                old: text.clone(),
                new,
                borrowed: false,
            });
        }
    }
    (out, skipped)
}

/// Edits per game file; the parts of one choice list are joined into one edit.
fn edits_of(
    units: &[TextUnit],
    tr: &HashMap<String, String>,
    scripts: &HashMap<ScriptKey, String>,
    widths: &HashMap<String, i64>,
) -> IndexMap<String, Vec<Edit>> {
    struct Entry<'a> {
        loc: &'a Vec<Value>,
        stored: Option<&'a Value>,
        parts: HashMap<i64, String>,
        whole: Option<String>,
    }
    let mut by_place: IndexMap<(String, String, i64, String), Entry> = IndexMap::new();
    for u in units {
        let Some(t) = tr.get(&u.uid) else { continue };
        let Some(loc) = u.locator.as_array().filter(|_| u.classification != "internal") else { continue };
        let cab = loc[0].as_str().unwrap_or("").to_string();
        let key =
            (u.file.clone(), cab, loc[1].as_i64().unwrap_or(0), path_key(loc[2].as_array().map_or(&[], Vec::as_slice)));
        let e = by_place.entry(key).or_insert(Entry { loc, stored: loc.get(6), parts: HashMap::new(), whole: None });
        match loc[4].as_i64() {
            None => e.whole = Some(final_text(u, t)),
            Some(p) => {
                e.parts.insert(p, final_text(u, t));
            }
        }
    }
    let mut out: IndexMap<String, Vec<Edit>> = IndexMap::new();
    for ((file, cab, pid, _), e) in by_place {
        let old = e.loc[3].as_str().unwrap_or("");
        let new = e.whole.clone().unwrap_or_else(|| join_choices(old, &e.parts));
        if new == old {
            continue;
        }
        let path = e.loc[2].as_array().cloned().unwrap_or_default();
        let borrowed = crate::library::truthy(&e.loc[5]);
        let list = out.entry(file).or_default();
        if e.stored.and_then(|s| s.get("enc")).and_then(Value::as_str) == Some("b64") {
            let enc = b64_encode(&new);
            list.push(Edit { cab: cab.clone(), pid, path, old: b64_encode(old), new: enc.clone(), borrowed });
            for row in e.stored.and_then(|s| s.get("also")).and_then(Value::as_array).into_iter().flatten() {
                list.push(Edit {
                    cab: cab.clone(),
                    pid,
                    path: row[0].as_array().cloned().unwrap_or_default(),
                    old: row[1].as_str().unwrap_or("").to_string(),
                    new: enc.clone(),
                    borrowed,
                });
            }
        } else {
            list.push(Edit { cab, pid, path, old: old.to_string(), new, borrowed });
        }
    }
    if !scripts.is_empty() {
        for (file, list) in script_edits(units, tr, scripts, widths).0 {
            out.entry(file).or_default().extend(list);
        }
    }
    out
}

/// How many game files are rewritten or read back at once (each is held in memory, unpacked, meanwhile).
const FILES_AT_ONCE: usize = 4;

fn source_of<'a>(baseline: &'a Path, source: &'a Path, rel: &str) -> &'a Path {
    if baseline.join(rel).is_file() { baseline } else { source }
}

fn patch_catalog_crc(catalog: &mut [u8], old: u32, new: u32) -> &'static str {
    if old == 0 || old == new {
        return "";
    }
    let needle = old.to_le_bytes();
    let Some(first) = catalog.windows(4).position(|w| w == needle) else { return "absent" };
    if catalog[first + 1..].windows(4).any(|w| w == needle) {
        return "ambiguous";
    }
    catalog[first..first + 4].copy_from_slice(&new.to_le_bytes());
    ""
}

fn bundles_of(source: &Path) -> Vec<PathBuf> {
    asset_files(source).into_iter().filter(|p| is_bundle_file(p)).collect()
}

/// A Unity editor project (not a built game): only its Localization String Tables are read.
fn is_source(det: &Value) -> bool {
    det.pointer("/details/kind").and_then(Value::as_str) == Some("source")
}

/// _yaml_scalar: a String Table entry's value, quoted values running on over the next lines.
fn yaml_scalar(raw: &str, following: &[&str]) -> String {
    let raw = raw.trim();
    for quote in ['"', '\''] {
        if !raw.starts_with(quote) {
            continue;
        }
        let mut s = raw.to_string();
        let closed = |s: &str| s.chars().count() > 1 && s.ends_with(quote) && (quote == '\'' || !s.ends_with("\\\""));
        for next in following {
            if closed(&s) {
                break;
            }
            s.push(' ');
            s.push_str(next.trim());
        }
        if quote == '\'' {
            let inner = s.strip_prefix('\'').unwrap_or(&s);
            return inner.strip_suffix('\'').unwrap_or(inner).replace("''", "'");
        }
        return match serde_json::from_str::<Value>(&s) {
            Ok(Value::String(v)) => v,
            _ => s.trim_matches('"').to_string(),
        };
    }
    raw.to_string()
}

/// parse_string_table: (locale code, [(entry id, text)]) of a String Table asset.
fn parse_string_table(text: &str) -> (String, Vec<(String, String)>) {
    static LOCALE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"m_LocaleId:\s*\n\s*m_Code:\s*(\S+)").unwrap());
    static ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*-\s*m_Id:\s*(\d+)").unwrap());
    static VALUE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*m_Localized:\s*(.*)$").unwrap());
    let locale = LOCALE.captures(text).map_or(String::new(), |c| c[1].to_string());
    let lines: Vec<&str> = text.lines().collect();
    let mut out = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        if let Some(id) = ID.captures(line)
            && let Some(v) = lines.get(i + 1).and_then(|next| VALUE.captures(next))
        {
            let following = &lines[(i + 2).min(lines.len())..(i + 12).min(lines.len())];
            out.push((id[1].to_string(), yaml_scalar(&v[1], following)));
        }
    }
    (locale, out)
}

/// _source_units: every Japanese entry of the project's String Tables (read only).
fn string_table_units(baseline: &Path) -> Vec<TextUnit> {
    let mut all = Vec::new();
    rglob(baseline, &mut all);
    sort_paths(&mut all);
    let mut units = Vec::new();
    for f in all.iter().filter(|f| f.extension().is_some_and(|e| e == "asset")) {
        let rel = rel_of(baseline, f);
        let Ok(raw) = std::fs::read(f) else { continue };
        let (locale, entries) = parse_string_table(&String::from_utf8_lossy(&raw));
        let stem = f.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        for (key, value) in entries.into_iter().filter(|(_, v)| has_japanese(v)) {
            let mut t = TextUnit::new(
                format!("{rel}#{key}"),
                crate::project::model::scope::UI,
                "string-table",
                &rel,
                json!([key]),
                value,
            );
            t.context = format!("String Table {stem} ({locale}) entry {key}");
            t.grammar = "generic".into();
            t.line_policy = "preserve".into();
            t.classification = "visible".into();
            t.order = units.len() as i64 + 1;
            units.push(t);
        }
    }
    units
}

#[cfg(test)]
#[allow(clippy::items_after_test_module)]
mod source_tests {
    use super::*;

    #[test]
    fn string_tables_are_read() {
        let table = "  m_LocaleId:\n    m_Code: ja\n  m_TableData:\n  - m_Id: 101\n    m_Localized: \"\\u306f\\u3044\"\n  - m_Id: \
                     102\n    m_Localized: 'いい''え\n      です'\n  - m_Id: 103\n    m_Localized: plain\n";
        let (locale, entries) = parse_string_table(table);
        assert_eq!(locale, "ja");
        assert_eq!(
            entries,
            [
                ("101".to_string(), "はい".to_string()),
                ("102".to_string(), "いい'え です".to_string()),
                ("103".to_string(), "plain".to_string())
            ]
        );
    }

    #[test]
    fn an_editor_project_is_a_game_again() {
        let dir = std::env::temp_dir().join(format!("gametl-unity-source-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("ProjectSettings")).unwrap();
        std::fs::create_dir_all(dir.join("Assets/Loc")).unwrap();
        std::fs::write(dir.join("ProjectSettings/ProjectVersion.txt"), "m_EditorVersion: 2022.3.1f1\n").unwrap();
        let table = "  m_LocaleId:\n    m_Code: ja\n  m_TableData:\n  - m_Id: 7\n    m_Localized: はじめる\n";
        std::fs::write(dir.join("Assets/Loc/Menu_ja.asset"), table).unwrap();
        std::fs::write(dir.join("Assets/Other.asset"), "nothing here").unwrap();
        let det = Unity.detect(&dir).unwrap().unwrap();
        assert_eq!(det["confidence"], json!(0.9));
        assert_eq!(det["details"]["kind"], json!("source"));
        let files = Unity.baseline_files(&dir, &det).unwrap();
        assert_eq!(files, [("Assets/Loc/Menu_ja.asset".to_string(), "string-table".to_string())]);
        let units = string_table_units(&dir);
        assert_eq!(units.len(), 1);
        assert_eq!((units[0].uid.as_str(), units[0].source.as_str()), ("Assets/Loc/Menu_ja.asset#7", "はじめる"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

pub struct Unity;

impl GameType for Unity {
    fn writes_pictures(&self) -> bool {
        true
    }

    fn picture_reader(&self, _baseline: &Path, source: &Path, _det: &Value) -> Option<super::PictureReader> {
        let root = source.to_path_buf();
        Some(Box::new(move |rel| read_picture(&root, rel).ok()))
    }

    fn launch_command(&self, copy: &Path, det: &Value) -> Option<Vec<String>> {
        let name = det.pointer("/details/exe").and_then(Value::as_str).filter(|s| !s.is_empty())?;
        let exe = copy.join(name);
        exe.is_file().then(|| vec![crate::store::path_str(&exe)])
    }

    fn install_notes(&self, _det: &Value, _applied: &[(String, String)]) -> Vec<String> {
        vec![
            "Copy the files into the game folder, keeping their folders (they replace the game's own files)."
                .to_string(),
            "Keep a copy of the original files if you want to switch back to Japanese.".to_string(),
        ]
    }

    fn detect(&self, path: &Path) -> Result<Option<Value>, String> {
        static EDITOR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"m_EditorVersion:\s*(\S+)").unwrap());
        static VERSION: LazyLock<BRegex> = LazyLock::new(|| {
            BRegex::new(r"(?-u)(20\d\d\.\d+\.\d+[abfp]\d+|6000\.\d+\.\d+[abfp]\d+|[56]\.\d+\.\d+[abfp]\d+)").unwrap()
        });
        let root = super::game_root(path);
        if !root.is_dir() {
            return Ok(None);
        }
        let name = name_of(&root);
        let settings = root.join("ProjectSettings").join("ProjectVersion.txt");
        if root.join("Assets").is_dir() && settings.is_file() {
            let lossy = |p: &Path| std::fs::read(p).map(|b| String::from_utf8_lossy(&b).into_owned());
            let text = lossy(&settings).unwrap_or_default();
            let v = EDITOR.captures(&text).map_or("unknown".to_string(), |c| c[1].to_string());
            let manifest = root.join("Packages").join("manifest.json");
            let loc = lossy(&manifest).is_ok_and(|t| t.contains("com.unity.localization"));
            let warnings = if loc {
                Vec::new()
            } else {
                vec!["Localization package not found: only String Tables are supported".to_string()]
            };
            let details = json!({"kind": "source", "localization_package": loc});
            return Ok(Some(super::detected("unity", "Unity source project", &v, 0.9, "", &name, details, warnings)));
        }
        let Some(d) = data_dir(&root) else { return Ok(None) };
        let dir_name = name_of(&d);
        let exe = root.join(format!("{}.exe", &dir_name[..dir_name.len() - 5]));
        // Unity 2017.1 and older have no UnityPlayer.dll: the engine is the game's exe next to <name>_Data
        let old_player =
            exe.is_file() && ["globalgamemanagers", "mainData", "data.unity3d"].iter().any(|n| d.join(n).is_file());
        if !root.join("UnityPlayer.dll").exists() && !old_player {
            return Ok(None);
        }
        let mut version = "unknown".to_string();
        if let Ok(raw) = std::fs::read(d.join("globalgamemanagers"))
            && let Some(m) = VERSION.find(&raw[..raw.len().min(4096)])
        {
            version = String::from_utf8_lossy(m.as_bytes()).into_owned();
        }
        let backend = if root.join("GameAssembly.dll").exists() {
            "IL2CPP"
        } else if d.join("Managed").is_dir() {
            "Mono"
        } else {
            "unknown"
        };
        let aa = d.join("StreamingAssets").join("aa");
        let cat = ["catalog.bin", "catalog.json"].iter().map(|n| aa.join(n)).find(|f| f.is_file());
        let details = json!({"kind": "deployed", "backend": backend, "data_dir": dir_name,
                             "exe": if exe.is_file() { name_of(&exe) } else { String::new() },
                             "catalog": cat.as_ref().map_or(String::new(), |c| rel_of(&root, c))});
        let w = "Unity games differ a lot: text built into the game's code can't be changed (pictures are edited on the \
                 Pictures page).";
        Ok(Some(super::detected("unity", "Unity", &version, 0.85, &dir_name, &name, details, vec![w.to_string()])))
    }

    fn baseline_files(&self, game: &Path, det: &Value) -> Result<Vec<(String, String)>, String> {
        if is_source(det) {
            let mut all = Vec::new();
            rglob(&game.join("Assets"), &mut all);
            sort_paths(&mut all);
            let mut out = Vec::new();
            for f in all.iter().filter(|f| f.extension().is_some_and(|e| e == "asset")) {
                let Ok(raw) = std::fs::read(f) else { continue };
                let head: String = String::from_utf8_lossy(&raw).chars().take(20000).collect();
                if head.contains("m_TableData:") && head.contains("m_LocaleId:") {
                    out.push((rel_of(game, f), "string-table".to_string()));
                }
            }
            return Ok(out);
        }
        let mut out: Vec<(String, String)> = asset_files(game)
            .into_iter()
            .filter(|f| size_of(f) <= 64_000_000 && !is_bundle_file(f))
            .map(|f| (rel_of(game, &f), "assets".to_string()))
            .collect();
        if let Some(c) = det.pointer("/details/catalog").and_then(Value::as_str).filter(|c| !c.is_empty()) {
            out.push((c.to_string(), "catalog".to_string()));
        }
        Ok(out)
    }

    fn extract(&self, baseline: &Path, det: &Value, opts: &Opts) -> Result<Vec<TextUnit>, String> {
        if is_source(det) {
            return Ok(string_table_units(baseline));
        }
        let source = opts.source.as_deref().ok_or("the game folder is missing")?;
        let mut units: Vec<TextUnit> = Vec::new();
        for f in found_strings(baseline, source)? {
            if f.tree == "table" {
                for u in unitytable::units(&f.name, &f.value) {
                    let loc = json!({"script": [f.cab, f.path_id], "table": true, "line": u.line, "part": null,
                                     "slot": u.slot, "old": u.old});
                    let part = format!("L{}.{}", u.line, u.slot);
                    let mut t = TextUnit::new(uid(&f, Some(part)), u.scope, u.kind, &f.file, loc, u.source);
                    t.context = u.context;
                    t.grammar = GRAMMAR.into();
                    t.line_policy = "single".into();
                    t.order = units.len() as i64;
                    units.push(t);
                }
                continue;
            }
            if f.tree == "script" {
                for u in lcscript::units(&f.value, &f.name) {
                    let part = format!("L{}{}", u.line, u.part.map_or(String::new(), |p| format!(".{p}")));
                    let loc = json!({"script": [f.cab, f.path_id], "line": u.line, "part": u.part, "slot": u.slot, "old": u.old});
                    let mut t = TextUnit::new(uid(&f, Some(part)), u.scope, u.kind, &f.file, loc, u.source);
                    t.context = u.context;
                    t.grammar = lcscript::GRAMMAR.into();
                    t.line_policy = "single".into();
                    t.order = units.len() as i64;
                    units.push(t);
                }
                continue;
            }
            let stored = if f.is("enc", "b64") {
                Some(json!({"enc": "b64", "also": f.extra.get("also").cloned().unwrap_or_else(|| json!([]))}))
            } else {
                None
            };
            for p in units_for(&f) {
                let borrowed = f.extra.get("borrowed").is_some_and(crate::library::truthy);
                let mut loc =
                    vec![json!(f.cab), json!(f.path_id), json!(f.path), json!(f.value), json!(p.part), json!(borrowed)];
                if let Some(s) = &stored {
                    loc.push(s.clone());
                }
                let mut t = TextUnit::new(
                    uid(&f, p.part.map(|x| x.to_string())),
                    p.scope,
                    p.kind,
                    &f.file,
                    Value::Array(loc),
                    p.source,
                );
                t.context = p.context;
                t.grammar = GRAMMAR.into();
                t.line_policy = if p.single { "single" } else { "preserve" }.into();
                t.classification = if p.visible { "visible" } else { "uncertain" }.into();
                t.order = units.len() as i64;
                units.push(t);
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
        if is_source(det) {
            rep.notes.push(Value::from(
                "Translations are exported as XLIFF/CSV for Unity Localization's importer; .asset writing is planned.",
            ));
            return Ok(rep);
        }
        let source = opts.source.as_deref().ok_or("the game folder is missing")?;
        let data = source.join(det.pointer("/details/data_dir").and_then(Value::as_str).unwrap_or(""));
        let sa = data.join("StreamingAssets");
        if sa.is_dir() {
            let mut all = Vec::new();
            rglob(&sa, &mut all);
            sort_paths(&mut all);
            for f in all {
                let ext = f.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
                if ["json", "txt", "csv", "xml", "yaml", "tsv"].contains(&ext.as_str()) && size_of(&f) < 5_000_000 {
                    let Ok(bytes) = std::fs::read(&f) else { continue };
                    if has_japanese(&String::from_utf8_lossy(&bytes)) {
                        rep.unrecognized.push(json!({"path": rel_of(source, &f),
                            "reason": "externalized text with Japanese (game-specific format; use catalog import after review)"}));
                    }
                }
            }
        }
        let meta = data.join("il2cpp_data/Metadata/global-metadata.dat");
        let code = if meta.is_file() { meta } else { data.join("Managed/Assembly-CSharp.dll") };
        if code.is_file() {
            rep.unsupported.push(json!({"path": rel_of(source, &code),
                "reason": "the game's code: text written directly in the code can't be changed"}));
        }
        let files = units.iter().map(|u| u.file.as_str()).collect::<HashSet<_>>().len();
        let version = det.get("version").map(crate::pystr::str_value).unwrap_or_default();
        let backend = det.pointer("/details/backend").and_then(Value::as_str).unwrap_or("None");
        rep.notes.push(Value::from(format!(
            "Unity {version} ({backend}): {} texts in {files} game files. The English is written into edited copies of \
             those files; the game folder is not changed.",
            units.len()
        )));
        if units.is_empty() {
            rep.notes.push(Value::from(
                "No text was found in the game's asset files. It may be built into the game's code or pictures.",
            ));
        }
        rep.images = inventory_images(source)?;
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
        if is_source(&opts.det) {
            res.issues.push(Issue::new(
                "error",
                "unsupported",
                "Writing Unity files is not implemented. Export XLIFF/CSV and import it with Unity Localization.",
            ));
            return Ok(res);
        }
        let source = opts.source.as_deref().ok_or("the game folder is missing")?;
        let scripts = scripts_of(baseline, source, units)?;
        let widths = if scripts.is_empty() { HashMap::new() } else { message_widths(source) };
        let mut edits = edits_of(units, tr, &scripts, &widths);
        if !scripts.is_empty() {
            res.skipped.extend(script_edits(units, tr, &scripts, &widths).1);
        }
        let pics = picture_edits(source, &opts.image_specs, &mut res)?;
        for rel in pics.keys() {
            edits.entry(rel.clone()).or_default();
        }
        let bundles = bundles_of(source);
        let mut uid_of: HashMap<(String, String, i64, String), String> = HashMap::new();
        for u in units {
            if let Some(l) = u.locator.as_array() {
                uid_of.insert(
                    (
                        u.file.clone(),
                        l[0].as_str().unwrap_or("").into(),
                        l[1].as_i64().unwrap_or(0),
                        path_key(l[2].as_array().map_or(&[], Vec::as_slice)),
                    ),
                    u.uid.clone(),
                );
            }
        }
        edits.sort_keys();
        let files: Vec<_> = edits.iter().collect();
        let written = side_by_side(&files, FILES_AT_ONCE, |(rel, file_edits)| {
            let src = source_of(baseline, source, rel);
            if !src.join(rel).is_file() {
                return Ok(None);
            }
            let mine = pics.get(rel.as_str()).map_or(&[][..], Vec::as_slice);
            let failed = write_file(src, rel, file_edits, mine, &work.join(rel), &bundles)?;
            let crc = if rel.ends_with(".bundle") {
                Some((bundle_crc(&source.join(rel))?, bundle_crc(&work.join(rel))?))
            } else {
                None
            };
            Ok::<_, String>(Some((failed, crc)))
        });
        let mut crcs = Vec::new();
        for ((rel, file_edits), one) in files.into_iter().zip(written) {
            let who = |e: &Edit| {
                uid_of
                    .get(&(rel.clone(), e.cab.clone(), e.pid, path_key(&e.path)))
                    .cloned()
                    .unwrap_or_else(|| rel.clone())
            };
            let Some((failed, crc)) = one? else {
                for e in file_edits {
                    res.skipped.push((who(e), "the game file is missing".into()));
                }
                for _ in pics.get(rel.as_str()).into_iter().flatten() {
                    res.skipped.push((rel.clone(), "the game file is missing".into()));
                }
                continue;
            };
            let (failed, pics_failed) = failed;
            for (e, why) in failed {
                res.skipped.push((who(&e), why));
            }
            for why in pics_failed {
                res.skipped.push((rel.clone(), why));
            }
            res.changed.push((rel.clone(), "data".into()));
            if let Some((old, new)) = crc {
                crcs.push((rel.clone(), old, new));
            }
        }
        let cat_rel = opts.det.pointer("/details/catalog").and_then(Value::as_str).unwrap_or("");
        if !crcs.is_empty() && !cat_rel.is_empty() {
            if cat_rel.ends_with(".json") {
                res.issues.push(
                    Issue::new(
                        "error",
                        "structure",
                        "this game uses an older Addressables catalog (catalog.json) that GameTL can't update yet; the \
                         game may refuse the edited files",
                    )
                    .file(cat_rel),
                );
            } else {
                let mut cat =
                    std::fs::read(source_of(baseline, source, cat_rel).join(cat_rel)).map_err(|e| e.to_string())?;
                for (rel, old, new) in &crcs {
                    if patch_catalog_crc(&mut cat, *old, *new) == "ambiguous" {
                        res.issues.push(
                            Issue::new(
                                "error",
                                "structure",
                                "the file's check value appears more than once in the game's catalog; it can't be \
                                 updated safely",
                            )
                            .file(rel),
                        );
                    }
                }
                let dest = work.join(cat_rel);
                if let Some(d) = dest.parent() {
                    std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
                }
                std::fs::write(dest, cat).map_err(|e| e.to_string())?;
                res.changed.push((cat_rel.to_string(), "data".into()));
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
        let edit = |cab: &Value, pid: &Value, path: Vec<Value>| Edit {
            cab: cab.as_str().unwrap_or("").to_string(),
            pid: pid.as_i64().unwrap_or(0),
            path,
            old: String::new(),
            new: String::new(),
            borrowed: false,
        };
        let key_of = |e: &Edit| (e.cab.clone(), e.pid, path_key(&e.path));
        let mut scripts: IndexMap<&str, Vec<&TextUnit>> = IndexMap::new();
        let mut plain: IndexMap<&str, Vec<&TextUnit>> = IndexMap::new();
        for u in units.iter().filter(|u| patched.join(&u.file).is_file()) {
            if u.locator.get("script").is_some() {
                scripts.entry(&u.file).or_default().push(u);
            } else if u.locator.is_array() {
                plain.entry(&u.file).or_default().push(u);
            }
        }
        let mut out = HashMap::new();
        // text scripts: the same lines, rewritten in place
        for (rel, us) in scripts {
            let at = |u: &TextUnit| edit(&u.locator["script"][0], &u.locator["script"][1], vec![json!("@text")]);
            let wanted: Vec<Edit> = us.iter().map(|u| at(u)).collect();
            let Ok(got) = read_back(&patched.join(rel), &wanted, &[], &baseline.join(rel)) else { continue };
            for u in us {
                let Some(text) = got.get(&key_of(&at(u))) else { continue };
                let line = u.locator["line"].as_u64().unwrap_or(u64::MAX) as usize;
                let Some(now) = text.split('\n').nth(line) else { continue };
                if Some(now) == u.locator["old"].as_str() {
                    continue;
                }
                let slot = u.locator["slot"].as_str().unwrap_or("");
                let piece = if u.locator.get("table").is_some() {
                    unitytable::read_piece(now, slot)
                } else {
                    lcscript::read_piece(now, slot, u.locator["part"].as_i64())
                };
                if let Some(v) = piece
                    && !v.is_empty()
                    && v != u.source
                {
                    out.insert(u.uid.clone(), v);
                }
            }
        }
        for (rel, us) in plain {
            let at =
                |u: &TextUnit| edit(&u.locator[0], &u.locator[1], u.locator[2].as_array().cloned().unwrap_or_default());
            let mut wanted: Vec<Edit> = us.iter().map(|u| at(u)).collect();
            // English slots written along with Base64 texts move the raw places after them
            for u in &us {
                for row in u.locator[6].get("also").and_then(Value::as_array).into_iter().flatten() {
                    let path = row[0].as_array().cloned().unwrap_or_default();
                    if head_is(&path, "@raw") {
                        wanted.push(edit(&u.locator[0], &u.locator[1], path));
                    }
                }
            }
            let Ok(got) = read_back(&patched.join(rel), &wanted, &[], &baseline.join(rel)) else { continue };
            for u in us {
                let Some(v) = got.get(&key_of(&at(u))) else { continue };
                let v = if u.locator[6].get("enc").and_then(Value::as_str) == Some("b64") {
                    let Some(plain) = b64_decode(v) else { continue };
                    plain
                } else {
                    v.clone()
                };
                let old = u.locator[3].as_str().unwrap_or("");
                if v == old {
                    continue;
                }
                match u.locator[4].as_u64() {
                    None => {
                        out.insert(u.uid.clone(), v);
                    }
                    Some(part) => {
                        let items: Vec<&str> = v.split(',').collect();
                        if items.len() == old.split(',').count()
                            && let Some(one) = items.get(part as usize)
                        {
                            out.insert(u.uid.clone(), (*one).to_string());
                        }
                    }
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
        if is_source(&opts.det) {
            let msg = "Unity output validation happens in Unity after importing the exported XLIFF/CSV";
            return Ok(vec![Issue::new("info", "unsupported", msg)]);
        }
        let source = opts.source.clone().ok_or("the game folder is missing")?;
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
            let fin = final_text(u, t);
            let mut problems = check_final(&u.source, &fin, &u.grammar, &u.line_policy, &opts.keep_terms);
            if u.kind == "choice" && (fin.contains(',') || fin.contains('\n')) && !u.locator.is_object() {
                problems.push("a choice can't contain a comma or a line break (a comma becomes '，')".into());
            }
            for p in problems {
                let sev = if p.contains("control") || p.contains("blank") { "error" } else { "warning" };
                issues.push(Issue::new(sev, "translation", p).file(&u.file).uid(&u.uid).preview(preview(&fin, 80)));
            }
        }
        let scripts = scripts_of(baseline, &source, units)?;
        let widths = if scripts.is_empty() { HashMap::new() } else { message_widths(&source) };
        let edits = edits_of(units, tr, &scripts, &widths);
        let bundles = bundles_of(&source);
        let cat_rel = opts.det.pointer("/details/catalog").and_then(Value::as_str).unwrap_or("").to_string();
        let cat = if cat_rel.is_empty() { None } else { std::fs::read(work.join(&cat_rel)).ok() };
        let files: Vec<_> = edits.iter().filter(|(rel, _)| applied.iter().any(|(a, _)| a == *rel)).collect();
        let checked = side_by_side(&files, FILES_AT_ONCE, |(rel, file_edits)| {
            let mut issues = Vec::new();
            let original = source_of(baseline, &source, rel).join(rel);
            let got = match read_back(&work.join(rel), file_edits, &bundles, &original) {
                Ok(g) => g,
                Err(e) => {
                    issues.push(
                        Issue::new("error", "structure", format!("the edited game file can't be read back: {e}"))
                            .file(rel),
                    );
                    return Ok::<_, String>(issues);
                }
            };
            let wrong = file_edits
                .iter()
                .filter(|e| got.get(&(e.cab.clone(), e.pid, path_key(&e.path))) != Some(&e.new))
                .count();
            if wrong > 0 {
                issues.push(
                    Issue::new("error", "structure", format!("{wrong} texts didn't land in the edited file")).file(rel),
                );
            }
            if rel.ends_with(".bundle")
                && let Some(cat) = &cat
            {
                let crc = bundle_crc(&work.join(rel))?;
                let old = bundle_crc(&source.join(rel))?;
                let before = std::fs::read(source.join(&cat_rel)).map_err(|e| e.to_string())?;
                let has = |hay: &[u8], v: u32| contains(hay, &v.to_le_bytes());
                if old != 0 && has(&before, old) && !has(cat, crc) {
                    issues.push(
                        Issue::new(
                            "error",
                            "structure",
                            "the game's catalog doesn't have this file's new check value, so the game would refuse it",
                        )
                        .file(rel),
                    );
                }
            }
            Ok(issues)
        });
        for one in checked {
            issues.extend(one?);
        }
        issues.extend(check_pictures(work, &source, opts, applied)?);
        if untranslated > 0 {
            issues.push(Issue::new("warning", "untranslated", format!("{untranslated} texts are not translated yet")));
        }
        if !edits.is_empty() {
            let n: usize = edits.values().map(Vec::len).sum();
            issues.push(Issue::new("info", "structure", format!("{n} texts written into {} game files", edits.len())));
        }
        opts.audit_counts = json!({"translated": translated, "untranslated": untranslated});
        Ok(issues)
    }
}
