//! RPG Maker MV/MZ game facts: content root, version, screen/font metrics, plugins, assets (adapters/rpgmaker/game.py),
//! and classifying a key by the words it is made of (keys.py).
use super::CANT_READ;
use crate::pyjson::{self, LoadError};
use crate::pystr;
use crate::text::has_japanese;
use indexmap::IndexMap;
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use super::jsscan::rx;

pub fn py() -> String {
    CANT_READ.to_string()
}

/// `Path.read_text(encoding="utf-8-sig")`: an error (a byte that isn't UTF-8) is the Python engine's to report.
pub fn read_text(path: &Path) -> Result<String, String> {
    let raw = std::fs::read(path).map_err(|_| py())?;
    let raw = raw.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&raw);
    let s = std::str::from_utf8(raw).map_err(|_| py())?;
    Ok(universal_newlines(s))
}

/// `Path.read_text(encoding="utf-8-sig", errors="replace")`
pub fn read_text_lossy(path: &Path) -> Option<String> {
    let raw = std::fs::read(path).ok()?;
    let raw = raw.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&raw);
    Some(universal_newlines(&String::from_utf8_lossy(raw)))
}

pub fn universal_newlines(s: &str) -> String {
    if s.contains('\r') { s.replace("\r\n", "\n").replace('\r', "\n") } else { s.to_string() }
}

/// game.content_root
pub fn content_root(game_dir: &Path) -> Option<PathBuf> {
    [game_dir.join("www"), game_dir.join("package.nw"), game_dir.to_path_buf()]
        .into_iter()
        .find(|c| c.join("data").join("System.json").is_file() && c.join("js").is_dir())
}

/// game.read_json
pub fn read_json(path: &Path) -> Result<Value, String> {
    let raw = std::fs::read(path).map_err(|_| py())?;
    let raw = raw.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&raw);
    let s = std::str::from_utf8(raw).map_err(|_| py())?;
    pyjson::loads(s).map_err(|_| py())
}

/// json.loads of a value inside a data file: Ok(None) when it isn't JSON.
pub fn json_in(s: &str) -> Result<Option<Value>, String> {
    match pyjson::loads(s) {
        Ok(v) => Ok(Some(v)),
        Err(LoadError::Invalid) => Ok(None),
        Err(LoadError::Unsupported) => Err(py()),
    }
}

pub fn load_plugins(path: &Path) -> Result<Vec<Value>, String> {
    let s = read_text(path)?;
    let (a, b) = (s.find('[').ok_or_else(py)?, s.rfind(']').ok_or_else(py)?);
    match pyjson::loads(s.get(a..=b).ok_or_else(py)?).map_err(|_| py())? {
        Value::Array(v) => Ok(v),
        _ => Err(py()),
    }
}

pub fn dump_plugins(original: &str, plugins: &[Value]) -> Result<String, String> {
    let (a, b) = (original.find('[').ok_or_else(py)?, original.rfind(']').ok_or_else(py)?);
    let body: Vec<String> = plugins.iter().map(pyjson::dumps_compact).collect();
    Ok(format!("{}[\n{}\n]{}", &original[..a], body.join(",\n"), &original[b + 1..]))
}

pub fn engine_version(root: &Path) -> (String, String) {
    static VERSION: LazyLock<Regex> = LazyLock::new(|| rx(r"v(\d+\.\d+\.\d+)"));
    for (name, engine) in [("rmmz_core.js", "RPG Maker MZ"), ("rpg_core.js", "RPG Maker MV")] {
        if let Some(text) = read_text_lossy(&root.join("js").join(name)) {
            let head: String = text.chars().take(600).collect();
            let v = VERSION.captures(&head).map_or("unknown".to_string(), |c| c[1].to_string());
            return (engine.into(), v);
        }
    }
    ("RPG Maker MV/MZ (core scripts missing)".into(), "unknown".into())
}

#[derive(Clone, Default)]
pub struct ParamDef {
    pub typ: String,
    pub options: Vec<String>,
    /// the first @default
    pub default: Option<String>,
}

#[derive(Default)]
pub struct PluginHeader {
    /// in the order the plugin declares them
    pub params: IndexMap<String, ParamDef>,
    pub structs: HashMap<String, IndexMap<String, ParamDef>>,
    pub commands: HashMap<String, IndexMap<String, ParamDef>>,
}

impl PluginHeader {
    /// Where a parameter's definition lives: the plugin's parameters, a struct, or a command's arguments.
    fn def(&mut self, place: &Place) -> &mut IndexMap<String, ParamDef> {
        match place {
            Place::Params => &mut self.params,
            Place::Struct(s) => self.structs.entry(s.clone()).or_default(),
            Place::Command(c) => self.commands.entry(c.clone()).or_default(),
        }
    }
}

#[derive(Clone)]
enum Place {
    Params,
    Struct(String),
    Command(String),
}

/// game.parse_header: @param/@type/@option/@arg annotations (all languages merged).
pub fn parse_header(src: &str) -> PluginHeader {
    static BLOCK: LazyLock<Regex> = LazyLock::new(|| rx(r"(?s)/\*(:|~struct~(\w+):)([a-z]{0,3})\s(.*?)\*/"));
    static TAG: LazyLock<Regex> = LazyLock::new(|| rx(r"^@(\w+)\s*(.*)"));
    let mut h = PluginHeader::default();
    for m in BLOCK.captures_iter(src) {
        let target = match m.get(2) {
            Some(s) => {
                h.structs.entry(s.as_str().to_string()).or_default();
                Place::Struct(s.as_str().to_string())
            }
            None => Place::Params,
        };
        let mut current: Option<(Place, String)> = None;
        let mut command: Option<String> = None;
        for raw in pystr::splitlines(&m[4]) {
            let line = pystr::strip(pystr::strip(raw).trim_start_matches('*'));
            let Some(mm) = TAG.captures(line) else { continue };
            let (tag, val) = (&mm[1], pystr::strip(&mm[2]));
            if tag == "command" {
                h.commands.entry(val.to_string()).or_default();
                command = Some(val.to_string());
                current = None;
            } else if tag == "param" || tag == "arg" {
                let place = match (&command, tag) {
                    (Some(c), "arg") if !c.is_empty() => Place::Command(c.clone()),
                    _ => target.clone(),
                };
                if tag == "param" {
                    command = None;
                }
                h.def(&place).entry(val.to_string()).or_insert_with(|| ParamDef {
                    typ: "string".into(),
                    options: Vec::new(),
                    default: None,
                });
                current = Some((place, val.to_string()));
            } else if let Some((place, name)) = &current
                && let Some(d) = h.def(place).get_mut(name)
            {
                match tag {
                    "type" => d.typ = val.to_string(),
                    "option" => d.options.push(val.to_string()),
                    "value" if !d.options.is_empty() => d.options.push(val.to_string()),
                    "default" if d.default.is_none() => d.default = Some(val.to_string()),
                    _ => {}
                }
            }
        }
    }
    h
}

pub struct GameInfo {
    /// "www/" or ""
    pub prefix: String,
    pub engine: String,
    pub version: String,
    pub is_mz: bool,
    pub system: Value,
    pub screen_w: i64,
    pub screen_h: i64,
    pub box_w: i64,
    pub font_size: i64,
    pub font_file: String,
    pub padding: i64,
    pub face_width: i64,
    pub plugins: Vec<Value>,
    pub headers: HashMap<String, PluginHeader>,
    /// folder (img/pictures, audio/bgm, ...) → names without extension, folders in the order first seen
    pub assets: indexmap::IndexMap<String, BTreeSet<String>>,
    pub all_assets: HashSet<String>,
}

impl GameInfo {
    pub fn message_width(&self) -> i64 {
        let inner = self.box_w - self.padding * 2;
        inner - if self.is_mz { 4 } else { 0 }
    }

    pub fn message_width_face(&self) -> i64 {
        let inner = self.box_w - self.padding * 2;
        inner - (self.face_width + if self.is_mz { 20 } else { 24 })
    }

    pub fn help_width(&self) -> i64 {
        self.box_w - self.padding * 2 - 8
    }

    /// Names of the plugins switched on.
    pub fn enabled(&self) -> HashSet<String> {
        enabled_of(&self.plugins)
    }
}

pub fn enabled_of(plugins: &[Value]) -> HashSet<String> {
    plugins
        .iter()
        .filter(|p| p.get("status").is_some_and(crate::library::truthy))
        .filter_map(|p| p.get("name").and_then(Value::as_str).map(String::from))
        .collect()
}

fn find_plugin_param(plugins: &[Value], patterns: &[&Regex]) -> Result<Option<i64>, String> {
    for p in plugins {
        if !p.get("status").is_some_and(crate::library::truthy) {
            continue;
        }
        let Some(params) = p.get("parameters").and_then(Value::as_object) else { continue };
        for (k, v) in params {
            if patterns.iter().any(|r| r.is_match(k)) {
                let text = pystr::str_value(v);
                let Ok(f) = pystr::strip(&text).parse::<f64>() else { continue };
                if f.is_nan() {
                    continue;
                }
                if f.is_infinite() {
                    return Err(py());
                }
                return Ok(Some(f.trunc() as i64));
            }
        }
    }
    Ok(None)
}

fn asset_index(files: &[String], prefix: &str) -> indexmap::IndexMap<String, BTreeSet<String>> {
    const EXTS: &[&str] = &[
        ".rpgmvp", ".rpgmvo", ".rpgmvm", ".png_", ".ogg_", ".m4a_", ".png", ".ogg", ".m4a", ".webm", ".mp4", ".efkefc",
        ".woff", ".ttf", ".otf", ".jpg",
    ];
    let mut idx: indexmap::IndexMap<String, BTreeSet<String>> = indexmap::IndexMap::new();
    for rel in files {
        let Some(r) = rel.strip_prefix(prefix) else { continue };
        let parts: Vec<&str> = r.split('/').collect();
        if parts.len() < 3 || !matches!(parts[0], "img" | "audio" | "movies" | "fonts" | "effects") {
            continue;
        }
        let low = r.to_lowercase();
        let Some(ext) = EXTS.iter().find(|e| low.ends_with(**e)) else { continue };
        let last = parts[parts.len() - 1];
        let name = last.get(..last.len().saturating_sub(ext.len())).unwrap_or("").to_string();
        idx.entry(parts[..parts.len() - 1].join("/")).or_default().insert(name.clone());
        // sub-folder references such as "CG/scene01" inside img/pictures
        for depth in 2..parts.len() - 1 {
            let sub = parts[depth..parts.len() - 1].join("/");
            idx.entry(parts[..depth].join("/")).or_default().insert(format!("{sub}/{name}"));
        }
    }
    idx
}

fn int_of(v: Option<&Value>, default: i64) -> Result<i64, String> {
    match v {
        None => Ok(default),
        Some(Value::Number(n)) => n.as_i64().or(n.as_f64().map(|f| f.trunc() as i64)).ok_or_else(py),
        Some(Value::String(s)) => pystr::strip(s).parse().map_err(|_| py()),
        Some(Value::Bool(b)) => Ok(*b as i64),
        Some(_) => Err(py()),
    }
}

/// game.game_info for the content root `root`.
pub fn game_info(root: &Path, prefix: &str, source_files: &[String]) -> Result<GameInfo, String> {
    static WIDTH: LazyLock<Regex> = LazyLock::new(|| rx(r"(?i)^screen\s*width$"));
    static HEIGHT: LazyLock<Regex> = LazyLock::new(|| rx(r"(?i)^screen\s*height$"));
    static BOX: LazyLock<Regex> = LazyLock::new(|| rx(r"(?i)^box\s*width$"));
    static FONT: LazyLock<Regex> = LazyLock::new(|| rx(r"(?i)^font\s*size$"));
    static WINDOW_FONT: LazyLock<Regex> = LazyLock::new(|| rx(r"(?i)^window\s*font\s*size$"));
    static CSS_URL: LazyLock<Regex> = LazyLock::new(|| rx(r#"url\(['"]?([^'")]+)"#));
    let (engine, version) = engine_version(root);
    let is_mz = engine.contains("MZ");
    let system = read_json(&root.join("data").join("System.json"))?;
    let listing = root.join("js").join("plugins.js");
    let plugins = if listing.is_file() { load_plugins(&listing)? } else { Vec::new() };
    let (sw, sh, box_w, fsize, font, padding);
    if is_mz {
        let empty = Value::Null;
        let adv = system.get("advanced").unwrap_or(&empty);
        sw = int_of(adv.get("screenWidth"), 816)?;
        sh = int_of(adv.get("screenHeight"), 624)?;
        box_w = int_of(adv.get("uiAreaWidth"), sw)? - 8;
        fsize = int_of(adv.get("fontSize"), 26)?;
        font = match adv.get("mainFontFilename").filter(|v| crate::library::truthy(v)) {
            Some(f) => format!("fonts/{}", pystr::str_value(f)),
            None => "fonts/mplus-1m-regular.woff".to_string(),
        };
        padding = 12;
    } else {
        let or0 = |v: Option<i64>, d: i64| v.filter(|x| *x != 0).unwrap_or(d);
        sw = or0(find_plugin_param(&plugins, &[&WIDTH])?, 816);
        sh = or0(find_plugin_param(&plugins, &[&HEIGHT])?, 624);
        box_w = or0(find_plugin_param(&plugins, &[&BOX])?, sw);
        fsize = or0(find_plugin_param(&plugins, &[&FONT, &WINDOW_FONT])?, 28);
        let mut f = "fonts/mplus-1m-regular.ttf".to_string();
        if let Ok(raw) = std::fs::read(root.join("fonts").join("gamefont.css"))
            && let Some(m) = CSS_URL.captures(&String::from_utf8_lossy(&raw))
        {
            f = format!("fonts/{}", m[1].rsplit('/').next().unwrap_or(""));
        }
        font = f;
        padding = 18;
    }
    let mut headers = HashMap::new();
    for p in &plugins {
        let Some(name) = p.get("name").and_then(Value::as_str) else { continue };
        if let Some(text) = read_text_lossy(&root.join("js").join("plugins").join(format!("{name}.js"))) {
            headers.insert(name.to_string(), parse_header(&text));
        }
    }
    let assets = asset_index(source_files, prefix);
    let all_assets = assets.values().flatten().cloned().collect();
    Ok(GameInfo {
        prefix: prefix.to_string(),
        engine,
        version,
        is_mz,
        system,
        screen_w: sw,
        screen_h: sh,
        box_w,
        font_size: fsize,
        font_file: font,
        padding,
        face_width: 144,
        plugins,
        headers,
        assets,
        all_assets,
    })
}

const VIS_WORDS: &[&str] = &[
    "text",
    "texts",
    "message",
    "messages",
    "msg",
    "label",
    "labels",
    "title",
    "caption",
    "help",
    "description",
    "desc",
    "name",
    "names",
    "term",
    "terms",
    "format",
    "unit",
    "success",
    "failure",
    "header",
    "footer",
    "notice",
    "button",
    "word",
    "words",
    "string",
    "log",
    "question",
    "answer",
    "choice",
    "choices",
    "hint",
    "hints",
    "tip",
    "tips",
    "popup",
    "display",
    "vocab",
    "explanation",
    "dialog",
    "dialogue",
    "prompt",
    "confirm",
    "yes",
    "no",
    "ok",
    "cancel",
    "tooltip",
    "line",
    "lines",
    "content",
    "contents",
    "comment",
    "category",
    "command",
    "menu",
    "window",
    "subtitle",
    "info",
    "detail",
    "details",
    "summary",
    "story",
    "quest",
    "condition_text",
    "reward",
    "unlock",
    "locked",
    "guide",
    "destination",
    "objective",
    "objectives",
    "goal",
    "mission",
    "placeholder",
    "profile",
    "information",
    "テキスト",
    "メッセージ",
    "名前",
    "説明",
    "タイトル",
    "表示",
    "文章",
    "コマンド名",
    "項目名",
];
const TECH_WORDS: &[&str] = &[
    "file",
    "filename",
    "files",
    "image",
    "images",
    "img",
    "picture",
    "pictures",
    "pic",
    "face",
    "faces",
    "character",
    "chara",
    "audio",
    "bgm",
    "bgs",
    "me",
    "se",
    "sound",
    "sounds",
    "path",
    "dir",
    "folder",
    "key",
    "keys",
    "token",
    "id",
    "ids",
    "switch",
    "switches",
    "variable",
    "variables",
    "script",
    "scripts",
    "eval",
    "code",
    "formula",
    "meta",
    "tag",
    "tags",
    "note",
    "font",
    "symbol",
    "color",
    "colour",
    "direction",
    "layer",
    "type",
    "position",
    "rate",
    "method",
    "class",
    "plugin",
    "icon",
    "index",
    "x",
    "y",
    "width",
    "height",
    "size",
    "opacity",
    "animation",
    "motion",
    "pattern",
    "regexp",
    "regex",
    "mode",
    "anchor",
    "align",
    "origin",
    "blend",
    "easing",
    "url",
    "link",
    "version",
    "skin",
    "background",
    "bg",
    "sprite",
    "battler",
    "tileset",
    "parallax",
    "movie",
    "se_name",
    "trigger",
    "js",
    "json",
    "ファイル",
    "画像",
    "ピクチャ",
    "スイッチ",
    "変数",
    "スクリプト",
    "音声",
    "フォント",
];
const JP_VIS_WORDS: &[&str] = &[
    "テキスト",
    "メッセージ",
    "名前",
    "説明",
    "タイトル",
    "表示名",
    "文章",
    "コマンド名",
    "項目名",
    "カテゴリ",
    "ヘルプ",
    "プロフィール",
    "好き",
    "嫌い",
    "趣味",
    "特技",
    "性格",
    "口癖",
    "台詞",
    "セリフ",
    "出身",
    "職業",
    "等級",
    "性感帯",
];
const SOFT: &[&str] = &["type", "mode", "index", "size", "position"];

pub fn is_vis_word(w: &str) -> bool {
    VIS_WORDS.contains(&w)
}

pub fn is_tech_word(w: &str) -> bool {
    TECH_WORDS.contains(&w)
}

pub fn key_words(key: &str) -> Vec<String> {
    static CAMEL: LazyLock<Regex> = LazyLock::new(|| rx(r"([a-z0-9])([A-Z])"));
    static ACRONYM: LazyLock<Regex> = LazyLock::new(|| rx(r"([A-Z])([A-Z][a-z])"));
    static SPLIT: LazyLock<Regex> = LazyLock::new(|| rx(r"[\s_\-.:/()\[\]]+"));
    let s = CAMEL.replace_all(key, "$1 $2");
    let s = ACRONYM.replace_all(&s, "$1 $2").to_lowercase(); // "SortKanaAText" -> "Sort Kana A Text"
    SPLIT.split(&s).filter(|w| !w.is_empty()).map(String::from).collect()
}

fn no_digits(w: &str) -> &str {
    w.trim_end_matches(|c: char| c.is_numeric())
}

/// keys.key_class: technical words win, then display words; anything else is uncertain.
pub fn key_class(key: &str) -> (&'static str, String) {
    let words = key_words(key);
    let Some(last_word) = words.last() else { return ("uncertain", "no key".into()) };
    let last = no_digits(last_word);
    // single letters ("x" in xParamNames) are prefixes unless they are the last word
    let tech_before = words[..words.len() - 1].iter().any(|w| {
        let w0 = no_digits(w);
        w.chars().count() > 1 && is_tech_word(w0) && !SOFT.contains(&w0)
    });
    if is_tech_word(last) || tech_before {
        return ("internal", format!("technical key '{key}'"));
    }
    if is_vis_word(last) || words.iter().any(|w| is_vis_word(w)) || JP_VIS_WORDS.iter().any(|j| key.contains(j)) {
        return ("visible", format!("display key '{key}'"));
    }
    ("uncertain", format!("key '{key}' role not determined"))
}

/// A path's last dot-part (Path.suffix).
pub fn suffix(name: &str) -> &str {
    let trimmed = name.trim_end_matches('.');
    if trimmed.len() != name.len() {
        return "";
    }
    match name.rfind('.') {
        Some(i) if i > 0 && i + 1 < name.len() => &name[i..],
        _ => "",
    }
}

/// A path's file name without its suffix (Path.stem).
pub fn stem(name: &str) -> &str {
    &name[..name.len() - suffix(name).len()]
}

/// Files directly in `dir` with this extension, any case on Windows (Path.glob("*.ext")), sorted as Python sorts paths.
pub fn glob(dir: &Path, ext: &str) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let dot = format!(".{ext}");
    let mut out: Vec<PathBuf> = rd
        .flatten()
        .filter(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            if cfg!(windows) { n.to_lowercase().ends_with(&dot) } else { n.ends_with(&dot) }
        })
        .map(|e| e.path())
        .collect();
    sort_paths(&mut out);
    out
}

pub fn sort_paths(paths: &mut [PathBuf]) {
    if cfg!(windows) {
        paths.sort_by_key(|p| p.to_string_lossy().replace('/', "\\").to_lowercase());
    } else {
        paths.sort();
    }
}

pub fn file_name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// The text of a value JSON keeps: is there Japanese in `json.dumps(v, ensure_ascii=False)`?
pub fn json_has_japanese(v: &Value) -> bool {
    has_japanese(&pyjson::dumps(v, false))
}
