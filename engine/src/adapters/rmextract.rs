//! Text units from an RPG Maker MV/MZ baseline (adapters/rpgmaker/extract.py). Nothing here is game-specific: plugins,
//! custom data files and scripts are classified from their structure (plugin @type annotations, key names, call
//! context, asset index).
use super::jsscan::{self, Lit, has_escapes, rx};
use super::rmgame::{self, GameInfo, ParamDef, PluginHeader, file_name, key_class, key_words, py, read_json};
use super::{CANT_READ, cores, side_by_side, sorted_files};
use crate::project::model::{TextUnit, scope};
use crate::pyjson;
use crate::pystr::{self, is_space, repr, str_value};
use crate::text::{self, has_japanese, has_japanese_prose};
use indexmap::IndexMap;
use regex::Regex;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, OnceLock};

pub const ASSET_KEY_KINDS: &[&str] =
    &["plugin-param", "js-literal", "script-literal", "custom-data", "plugin-command", "tag-value"];
pub const EDITOR_ONLY_FILES: &[&str] = &["Animations", "Tilesets"];
/// pseudo file of the one-per-name units; the writer puts them into every box
pub const NAMEBOX_FILE: &str = "@namebox";
const VISIBLE: &str = "visible";
const UNCERTAIN: &str = "uncertain";
const INTERNAL: &str = "internal";
const SINGLE: &str = "single";
const REFLOW: &str = "reflow";
const PRESERVE: &str = "preserve";

/// name box codes inside message text (YEP_MessageCore & co.): \n<Name>, \nc<Name>, \nr<Name>, \nl<Name>
pub static NAMEBOX: LazyLock<Regex> = LazyLock::new(|| rx(r"(\\n[lrc]?<)([^<>\n]+)(>)"));
static IDENTIFIER_LIKE: LazyLock<Regex> = LazyLock::new(|| rx(r"^[\wぁ-ヿ一-鿿]+_[\wぁ-ヿ一-鿿_]+\n?\z"));
static FILE_EXT: LazyLock<Regex> = LazyLock::new(|| rx(r"(?i)\.(?:png|ogg|m4a|json|js|webm|mp4|ttf|otf|woff2?)\n?\z"));
static FOLDER: LazyLock<Regex> = LazyLock::new(|| rx(r"^[A-Za-z0-9_.\-]{2,}\n?\z"));
pub static TAG_VALUE: LazyLock<Regex> = LazyLock::new(|| rx(r"<([^\W\d][\w ]{0,40}?)\s*[:：]\s*([^<>]+?)\s*>"));
static NAME_LINE: LazyLock<Regex> = LazyLock::new(|| {
    rx(concat!(
        r"^\s*(?:\\[Cc]\[\d+\])?\s*[【\[［<（(]?\s*[^\s。、！？!?「」『』…,.：:]{1,12}?\s*[】\]］>）)]?\s*",
        r"(?:\\[Cc]\[\d+\])?\s*[:：]?\s*\n?\z"
    ))
});
static BRACKETED: LazyLock<Regex> = LazyLock::new(|| rx(r"^\s*(?:\\[Cc]\[\d+\])?\s*[【\[［].+[】\]］]"));
static MARKER: LazyLock<Regex> = LazyLock::new(|| rx(r"^(?:\s*(?:\[[^\]\s]{1,8}\]|[A-Za-z\-]{1,4}[:：]))*\s*"));
static JS_EXPR: LazyLock<Regex> = LazyLock::new(|| rx(r#"^\s*['"`]|['"`]\s*\+|\+\s*['"`]"#));
static EVENT_DISPLAY_TABLE: LazyLock<Regex> =
    LazyLock::new(|| rx(r"(?i)\b(?:const|let|var)\s+\w*(?:texts?|labels?|titles?|messages?|names?)\w*\s*=\s*\["));
static MAP_FILE: LazyLock<Regex> = LazyLock::new(|| rx(r"^Map\d+\z"));
static SWITCH_IDS: LazyLock<Regex> = LazyLock::new(|| rx(r#""\s*(\d+)\s*[:：]|id\\*"\s*:\s*\\*"?(\d+)"#));
static MV_COMMAND: LazyLock<Regex> = LazyLock::new(|| rx(r"^(\S+\s+(?:[A-Za-z_][\w.]*\s+)*)(.*\S)?\s*\n?\z"));
static SENTENCE: LazyLock<Regex> = LazyLock::new(|| rx(r"[。、！？「」『』：…]|\\[A-Za-z]+\[|[!?]"));
static STRUCT_TYPE: LazyLock<Regex> = LazyLock::new(|| rx(r"^struct<(\w+)>"));
static TABLE_NUMBER: LazyLock<Regex> = LazyLock::new(|| rx(r"_\d+\n?\z"));
static HTML_TEXT: LazyLock<Regex> = LazyLock::new(|| rx(r">([^<>]+)<"));

pub fn is_map_file(stem: &str) -> bool {
    MAP_FILE.is_match(stem)
}

/// A file name or folder path (never translated), as opposed to text that merely contains a slash or a message code.
fn looks_like_path(value: &str) -> bool {
    let s = pystr::strip(value);
    if FILE_EXT.is_match(s) {
        return true;
    }
    if let Some(g) = text::grammar_re("rpgmaker")
        && g.replace_all(s, fancy_regex::NoExpand(" ")).contains('\\')
    {
        return true;
    }
    if s.contains('/') && !s.chars().any(is_space) {
        let parts: Vec<&str> = s.split('/').collect();
        return parts[..parts.len() - 1].iter().all(|f| FOLDER.is_match(f));
    }
    false
}

/// Tab-separated tables in the folders plugins read their own data from.
pub fn table_files(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for folder in ["js", "data", "dataEx"] {
        let dir = root.join(folder);
        for rel in sorted_files(&dir, "tsv") {
            let f = dir.join(&rel);
            if std::fs::metadata(&f).is_ok_and(|m| m.is_file() && m.len() < 5_000_000) {
                out.push(f);
            }
        }
    }
    out
}

/// Message files a plugin reads (ExternMessage's `data/unique/*.csv`, UskCsvLoader's `data/<name>.csv`).
pub fn csv_files(root: &Path) -> Vec<PathBuf> {
    let dir = root.join("data");
    sorted_files(&dir, "csv")
        .into_iter()
        .map(|rel| dir.join(rel))
        .filter(|f| std::fs::metadata(f).is_ok_and(|m| m.is_file() && m.len() < 5_000_000))
        .collect()
}

/// `key,"value"` records of a message file, as the plugins' own readers see them: (key, start, end) of the value's
/// text between its quotes, in characters. A record whose value isn't quoted is not a message.
fn csv_records(c: &[char]) -> Vec<(String, usize, usize)> {
    let (n, mut i) = (c.len(), 0);
    let mut out = Vec::new();
    while i < n {
        if c[i] == '\n' {
            i += 1;
            continue;
        }
        let ks = i;
        while i < n && c[i] != ',' && c[i] != '\n' {
            i += 1;
        }
        let key: String = c[ks..i].iter().collect();
        if i >= n || c[i] == '\n' {
            continue;
        }
        i += 1;
        if i < n && c[i] == '"' {
            let vs = i + 1;
            let mut j = vs;
            let mut closed = false;
            while j < n {
                if c[j] == '"' {
                    if j + 1 < n && c[j + 1] == '"' {
                        j += 2;
                        continue;
                    }
                    closed = true;
                    break;
                }
                j += 1;
            }
            if !closed {
                break;
            }
            out.push((key.trim().to_string(), vs, j));
            i = j + 1;
        }
        while i < n && c[i] != '\n' {
            i += 1;
        }
    }
    out
}

/// The English half of a {"jp": …, "en": …} text (Mano_InputConfig & co. pick one by $dataSystem.locale).
fn lang_pair(obj: &serde_json::Map<String, Value>) -> Option<String> {
    let keys: HashMap<String, &String> = obj.keys().map(|k| (k.to_lowercase(), k)).collect();
    let find = |names: &[&str]| names.iter().find_map(|n| keys.get(*n).copied());
    find(JA_KEYS)?;
    obj.get(find(EN_KEYS)?)?.as_str().map(String::from)
}

const JA_KEYS: &[&str] = &["jp", "ja", "ja_jp", "jpn", "japanese"];
const EN_KEYS: &[&str] = &["en", "en_us", "eng", "english"];

/// file → (field, kind, policy, width attr, max_lines, context)
type Field = (&'static str, &'static str, &'static str, &'static str, i64, &'static str);

fn db_fields(stem: &str) -> Option<&'static [Field]> {
    Some(match stem {
        "Actors" => &[
            ("name", "actor.name", SINGLE, "name", 1, "actor name"),
            ("nickname", "actor.nickname", SINGLE, "name", 1, "actor nickname/title"),
            ("profile", "actor.profile", REFLOW, "help", 2, "actor profile (2-line status box)"),
        ],
        "Classes" => &[("name", "class.name", SINGLE, "name", 1, "class name")],
        "Skills" => &[
            ("name", "skill.name", SINGLE, "item", 1, "skill name in list"),
            ("description", "skill.description", REFLOW, "help", 2, "skill description (2-line help window)"),
            ("message1", "skill.message1", SINGLE, "box", 1, "battle log, shown after the user's name"),
            ("message2", "skill.message2", SINGLE, "box", 1, "battle log second line"),
        ],
        "Items" => &[
            ("name", "item.name", SINGLE, "item", 1, "item name in list"),
            ("description", "item.description", REFLOW, "help", 2, "item description (2-line help window)"),
        ],
        "Weapons" => &[
            ("name", "weapon.name", SINGLE, "item", 1, "weapon name"),
            ("description", "weapon.description", REFLOW, "help", 2, "weapon description (2-line help window)"),
        ],
        "Armors" => &[
            ("name", "armor.name", SINGLE, "item", 1, "armor name"),
            ("description", "armor.description", REFLOW, "help", 2, "armor description (2-line help window)"),
        ],
        "Enemies" => &[("name", "enemy.name", SINGLE, "name", 1, "enemy name")],
        "States" => &[
            ("name", "state.name", SINGLE, "name", 1, "state name"),
            ("message1", "state.message1", SINGLE, "box", 1, "battle log, shown after a battler's name"),
            ("message2", "state.message2", SINGLE, "box", 1, "battle log, shown after a battler's name"),
            ("message3", "state.message3", SINGLE, "box", 1, "battle log, shown after a battler's name"),
            ("message4", "state.message4", SINGLE, "box", 1, "battle log, shown after a battler's name"),
        ],
        _ => return None,
    })
}

pub fn is_db_file(stem: &str) -> bool {
    db_fields(stem).is_some()
}

pub fn ptr(path: &[Value]) -> String {
    path.iter().map(str_value).collect::<Vec<_>>().join("/")
}

fn with(base: &[Value], more: &[Value]) -> Vec<Value> {
    let mut p = Vec::with_capacity(base.len() + more.len());
    p.extend_from_slice(base);
    p.extend_from_slice(more);
    p
}

fn chars_slice(s: &[char], a: usize, b: usize) -> String {
    s.get(a..b.min(s.len())).map_or(String::new(), |x| x.iter().collect())
}

fn last_chars(s: &str, n: usize) -> String {
    let c: Vec<char> = s.chars().collect();
    c[c.len().saturating_sub(n)..].iter().collect()
}

fn first_chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// `Extractor.add`'s arguments.
struct Add<'s> {
    rel: &'s str,
    locator: Value,
    source: &'s str,
    scope: &'static str,
    kind: &'s str,
    suffix: String,
    policy: &'static str,
    grammar: &'static str,
    context: String,
    speaker: String,
    width: Option<i64>,
    lines: Option<i64>,
    cls: &'static str,
    notes: String,
    refs: Value,
}

impl<'s> Add<'s> {
    fn new(rel: &'s str, locator: Value, source: &'s str, scope: &'static str, kind: &'s str) -> Add<'s> {
        Add {
            rel,
            locator,
            source,
            scope,
            kind,
            suffix: String::new(),
            policy: PRESERVE,
            grammar: "rpgmaker",
            context: String::new(),
            speaker: String::new(),
            width: None,
            lines: None,
            cls: VISIBLE,
            notes: String::new(),
            refs: json!([]),
        }
    }
}

/// `str.isalpha`-free part of `json.dumps([p.get("parameters") …], ensure_ascii=False)` and the enabled plugins' code:
/// the text Extractor.data_file_referenced looks a name up in.
pub fn plugin_text(info: &GameInfo, root: &Path) -> String {
    let params: Vec<Value> = info
        .plugins
        .iter()
        .filter(|p| p.get("status").is_some_and(crate::library::truthy))
        .map(|p| p.get("parameters").cloned().unwrap_or(Value::Null))
        .collect();
    let mut parts = vec![pyjson::dumps(&Value::Array(params), false)];
    let enabled = info.enabled();
    for f in rmgame::glob(&root.join("js").join("plugins"), "js") {
        if enabled.contains(rmgame::stem(&file_name(&f)))
            && let Ok(raw) = std::fs::read(&f)
        {
            parts.push(String::from_utf8_lossy(&raw).into_owned());
        }
    }
    if let Ok(raw) = std::fs::read(root.join("js").join("main.js")) {
        parts.push(String::from_utf8_lossy(&raw).into_owned());
    }
    parts.join("\n")
}

pub struct Extractor<'a> {
    info: &'a GameInfo,
    /// content root inside baseline
    root: PathBuf,
    prefix: String,
    include_comments: bool,
    pub units: Vec<TextUnit>,
    counter: i64,
    name_boxes: HashSet<String>,
    pub unsupported: Vec<Value>,
    pub unrecognized: Vec<Value>,
    pub picture_refs: IndexMap<String, i64>,
    /// event scripts / plugin commands: custom picture plugins name files there
    pub script_text: Vec<String>,
    pub name_lines: HashSet<String>,
    plugin_text: OnceLock<String>,
    lookups: OnceLock<HashSet<String>>,
    file_lookups: HashSet<String>,
    /// Label names of event commands (code 118): a plugin command that jumps to one finds it by its exact text.
    event_labels: HashSet<String>,
    /// System.json element names (Japanese) and their index: plugin commands name elements by their text.
    element_names: HashMap<String, usize>,
    /// Comment markers whose following 408 lines are rendered as choice help by MPP_ChoiceEX.
    choice_help_markers: HashSet<String>,
    /// something only the Python engine can do was met
    fatal: bool,
}

impl<'a> Extractor<'a> {
    pub fn new(info: &'a GameInfo, root: &Path, include_comments: bool) -> Extractor<'a> {
        Extractor {
            info,
            root: root.to_path_buf(),
            prefix: info.prefix.clone(),
            include_comments,
            units: Vec::new(),
            counter: 0,
            name_boxes: HashSet::new(),
            unsupported: Vec::new(),
            unrecognized: Vec::new(),
            picture_refs: IndexMap::new(),
            script_text: Vec::new(),
            name_lines: HashSet::new(),
            plugin_text: OnceLock::new(),
            lookups: OnceLock::new(),
            file_lookups: HashSet::new(),
            event_labels: HashSet::new(),
            element_names: HashMap::new(),
            choice_help_markers: choice_help_markers(info),
            fatal: false,
        }
    }

    fn rel(&self, parts: &str) -> String {
        format!("{}{parts}", self.prefix)
    }

    fn add(&mut self, a: Add) {
        if !has_japanese(a.source) {
            return;
        }
        let (mut cls, mut notes) = (a.cls, a.notes);
        // Only free-form technical values can be resource keys; a menu term that happens to share a picture's name
        // (e.g. "ステータス") must still be translated.
        if cls != INTERNAL && ASSET_KEY_KINDS.contains(&a.kind) && self.is_asset_name(a.source) {
            cls = INTERNAL;
            notes = if notes.is_empty() {
                "matches an existing asset file name".to_string()
            } else {
                format!("{notes}; matches an existing asset file name")
            };
        }
        if cls == VISIBLE && !has_japanese_prose(a.source, a.grammar, &[]) {
            cls = UNCERTAIN;
            if notes.is_empty() {
                notes = "only codes/emoticons contain Japanese".into();
            }
        }
        if has_escapes(a.source) || has_escapes(&a.context) || has_escapes(&notes) {
            self.fatal = true;
        }
        let at = match &a.locator {
            Value::Array(p) => ptr(p),
            other => other.get("path").and_then(Value::as_array).map_or(String::new(), |p| ptr(p)),
        };
        self.counter += 1;
        let mut u = TextUnit::new(
            format!("{}#{at}{}", a.rel, a.suffix),
            a.scope,
            a.kind,
            a.rel,
            a.locator,
            a.source.to_string(),
        );
        u.context = a.context;
        u.speaker = a.speaker;
        u.grammar = a.grammar.into();
        u.line_policy = a.policy.into();
        u.max_width = a.width;
        u.max_lines = a.lines;
        u.refs = a.refs;
        u.classification = cls.into();
        u.selected = cls == VISIBLE;
        u.notes = notes;
        u.order = self.counter;
        self.units.push(u);
    }

    /// One unit per speaker name written in a name box code; the writer puts its translation in every box.
    fn name_box(&mut self, name: &str) {
        if !has_japanese(name) || !self.name_boxes.insert(name.to_string()) {
            return;
        }
        self.counter += 1;
        let mut u = TextUnit::new(
            format!("{NAMEBOX_FILE}#{name}"),
            scope::DIALOGUE,
            "speaker-name",
            NAMEBOX_FILE,
            json!({"namebox": name}),
            name.to_string(),
        );
        u.context = "speaker name shown in the name box above messages (translated once)".into();
        u.grammar = "rpgmaker".into();
        u.line_policy = SINGLE.into();
        u.max_width = Some(240);
        u.max_lines = Some(1);
        u.order = self.counter;
        self.units.push(u);
    }

    fn is_asset_name(&self, s: &str) -> bool {
        let s = pystr::strip(s);
        !s.is_empty()
            && (self.info.all_assets.contains(s)
                || (s.contains('/') && s.rsplit('/').next().is_some_and(|l| self.info.all_assets.contains(l))))
    }

    fn width_for(&self, kind: &str) -> i64 {
        let i = self.info;
        let inner = i.box_w - i.padding * 2;
        match kind {
            "help" => i.help_width(),
            "box" => inner,
            "name" => {
                if i.is_mz {
                    180
                } else {
                    200
                }
            }
            "item" => inner.div_euclid(2) - 60,
            "command" => 240 - i.padding * 2 - 8,
            _ => inner,
        }
    }

    pub fn run(mut self) -> Result<Extractor<'a>, String> {
        let data = self.root.join("data");
        let files = sorted_files(&data, "json");
        let parsed = side_by_side(&files, cores(), |rel| read_json(&data.join(rel)));
        let mut objs = Vec::with_capacity(files.len());
        for (rel, obj) in files.iter().zip(parsed) {
            match obj {
                Ok(obj) => objs.push((rel.as_str(), obj)),
                // a map the game itself ships broken (stray commas): the game can't load it either
                Err(_) if rmgame::stem(rel).starts_with("Map") && rmgame::stem(rel) != "MapInfos" => {
                    let path = self.rel(&format!("data/{rel}"));
                    self.unsupported
                        .push(json!({"path": path, "reason": "damaged map file (not valid JSON); skipped"}));
                }
                Err(e) => return Err(e),
            }
        }
        self.detect_name_lines(&objs);
        for (_, obj) in &objs {
            collect_labels(obj, &mut self.event_labels);
        }
        for (name, obj) in &objs {
            if rmgame::stem(name.rsplit('/').next().unwrap_or(name)) == "System" {
                for (i, v) in obj.get("elements").and_then(Value::as_array).into_iter().flatten().enumerate() {
                    if let Some(t) = v.as_str().filter(|t| has_japanese(t)) {
                        self.element_names.entry(pystr::strip(t).to_string()).or_insert(i);
                    }
                }
            }
        }
        for (relname, obj) in &objs {
            let stem = rmgame::stem(relname.rsplit('/').next().unwrap_or(relname)).to_string();
            let rel = self.rel(&format!("data/{relname}"));
            if stem == "System" {
                self.system(&rel, obj)?;
            } else if is_db_file(&stem) {
                self.database(&rel, &stem, obj);
            } else if stem == "MapInfos" {
                for (i, row) in obj.as_array().into_iter().flatten().enumerate() {
                    if let Some(name) = row.get("name").and_then(Value::as_str) {
                        self.add(Add {
                            policy: SINGLE,
                            cls: UNCERTAIN,
                            notes: "editor map name; visible only if a plugin shows MapInfos names".into(),
                            ..Add::new(&rel, json!([i, "name"]), name, scope::METADATA, "map.editor-name")
                        });
                    }
                }
            } else if is_map_file(&stem) {
                self.map(&rel, obj);
            } else if stem == "CommonEvents" {
                for (i, ev) in obj.as_array().into_iter().flatten().enumerate() {
                    if crate::library::truthy(ev) {
                        let label = format!("common event {i} {}", str_or_blank(ev.get("name")));
                        self.event_list(&rel, list_of(ev), &[json!(i), json!("list")], &label);
                    }
                }
            } else if stem == "Troops" {
                for (i, tr) in obj.as_array().into_iter().flatten().enumerate() {
                    for (pi, page) in tr.get("pages").and_then(Value::as_array).into_iter().flatten().enumerate() {
                        let base = [json!(i), json!("pages"), json!(pi), json!("list")];
                        self.event_list(&rel, list_of(page), &base, &format!("troop {i} page {pi}"));
                    }
                }
            } else if EDITOR_ONLY_FILES.contains(&stem.as_str()) {
                continue;
            } else if !self.plugin_text().contains(&stem) {
                // the engine only loads its standard files; anything else must be loaded by a plugin
                self.unsupported
                    .push(json!({"path": rel, "reason": "data file not loaded by the engine or referenced by \
                    any enabled plugin (e.g. an editor backup copy); skipped"}));
            } else if obj
                .as_array()
                .is_some_and(|a| a.iter().any(|x| x.is_object() && x.get("list").is_some_and(Value::is_array)))
            {
                for (i, ev) in obj.as_array().into_iter().flatten().enumerate() {
                    if ev.is_object() && ev.get("list").is_some_and(Value::is_array) {
                        let label = format!("{stem} {i} {}", str_or_blank(ev.get("name")));
                        self.event_list(&rel, list_of(ev), &[json!(i), json!("list")], &label);
                    }
                }
            } else {
                self.file_lookups = script_lookup_names(obj);
                self.custom_json(&rel, obj, &mut Vec::new(), "", 0)?;
            }
        }
        self.plugins_js()?;
        self.plugin_sources()?;
        self.tables()?;
        self.csv_messages()?;
        self.documents()?;
        self.follow_names();
        if self.fatal {
            return Err(py());
        }
        if self.include_comments {
            for u in &mut self.units {
                if u.kind == "comment" {
                    u.classification = VISIBLE.into();
                    u.selected = true;
                }
            }
        }
        Ok(self)
    }

    /// Names a plugin checks against what is on screen are written as the English shown there: TRP_Skit's character
    /// names (matched with the message's speaker name, which keeps working for the Japanese inputName too) and command
    /// names in `cmd.name === '魔法'`.
    fn follow_names(&mut self) {
        let (mut speakers, mut actors, mut commands) = (HashMap::new(), HashMap::new(), HashMap::new());
        for u in &self.units {
            let to = match u.kind.as_str() {
                "speaker-name" => &mut speakers,
                "actor.name" => &mut actors,
                "system.skillTypes" => &mut commands,
                "plugin-param" if u.uid.ends_with("/Command Name") => &mut commands,
                _ => continue,
            };
            to.entry(u.source.clone()).or_insert_with(|| u.uid.clone());
        }
        for u in &mut self.units {
            let target = if u.uid.contains("/SkitActorSettings/") && u.uid.ends_with("/name") {
                speakers.get(&u.source).or_else(|| actors.get(&u.source))
            } else if u.kind == "js-literal"
                && u.classification == INTERNAL
                && [".name ===", ".name ==", ".name !==", ".name !="].iter().any(|c| u.context.ends_with(c))
            {
                commands.get(&u.source)
            } else {
                None
            };
            if let (Some(uid), Some(refs)) = (target, u.refs.as_array_mut()) {
                refs.push(json!({"follow": uid}));
            }
        }
    }

    fn plugin_text(&self) -> &str {
        self.plugin_text.get_or_init(|| plugin_text(self.info, &self.root))
    }

    fn detect_name_lines(&mut self, parsed: &[(&str, Value)]) {
        fn scan_list(lst: &[Value], firsts: &mut IndexMap<String, i64>) {
            let code = |v: &Value| v.get("code").and_then(Value::as_i64);
            let mut i = 0;
            while i < lst.len() {
                if code(&lst[i]) == Some(401) {
                    let mut j = i;
                    while j < lst.len() && code(&lst[j]) == Some(401) {
                        j += 1;
                    }
                    if j - i >= 2
                        && let Some(first) = lst[i].get("parameters").and_then(|p| p.get(0)).and_then(Value::as_str)
                        && !first.trim_start_matches(is_space).starts_with(['「', '『', '（', '('])
                    {
                        *firsts.entry(pystr::strip(first).to_string()).or_insert(0) += 1;
                    }
                    i = j;
                } else {
                    i += 1;
                }
            }
        }
        let mut firsts = IndexMap::new();
        for (relname, obj) in parsed {
            let stem = rmgame::stem(relname.rsplit('/').next().unwrap_or(relname));
            if is_map_file(stem) {
                for ev in obj.get("events").and_then(Value::as_array).into_iter().flatten() {
                    for page in ev.get("pages").and_then(Value::as_array).into_iter().flatten() {
                        scan_list(list_of(page), &mut firsts);
                    }
                }
            } else if stem == "CommonEvents" {
                for ev in obj.as_array().into_iter().flatten() {
                    scan_list(list_of(ev), &mut firsts);
                }
            }
        }
        for (line, n) in firsts {
            if has_japanese(&line) && NAME_LINE.is_match(&line) && (n >= 3 || BRACKETED.is_match(&line)) {
                self.name_lines.insert(line);
            }
        }
    }

    fn system(&mut self, rel: &str, s: &Value) -> Result<(), String> {
        if let Some(t) = s.get("gameTitle").and_then(Value::as_str) {
            self.add(Add {
                policy: SINGLE,
                context: "game title (title screen/window title)".into(),
                ..Add::new(rel, json!(["gameTitle"]), t, scope::SYSTEM, "system.gameTitle")
            });
        }
        if let Some(t) = s.get("currencyUnit").and_then(Value::as_str) {
            self.add(Add {
                policy: SINGLE,
                context: "currency unit shown after numbers".into(),
                width: Some(60),
                ..Add::new(rel, json!(["currencyUnit"]), t, scope::SYSTEM, "system.currency")
            });
        }
        let command = self.width_for("command");
        for key in ["elements", "skillTypes", "weaponTypes", "armorTypes", "equipTypes"] {
            for (i, v) in s.get(key).and_then(Value::as_array).into_iter().flatten().enumerate() {
                let Some(t) = v.as_str() else { continue };
                self.add(Add {
                    policy: SINGLE,
                    context: format!("{key} term"),
                    width: Some(command),
                    ..Add::new(rel, json!([key, i]), t, scope::SYSTEM, &format!("system.{key}"))
                });
            }
        }
        let empty = Value::Null;
        let terms = s.get("terms").unwrap_or(&empty);
        for group in ["basic", "commands", "params"] {
            for (i, v) in terms.get(group).and_then(Value::as_array).into_iter().flatten().enumerate() {
                let Some(t) = v.as_str() else { continue };
                self.add(Add {
                    policy: SINGLE,
                    context: format!("menu {group} term (short)"),
                    width: Some(if group == "commands" { command } else { 120 }),
                    ..Add::new(rel, json!(["terms", group, i]), t, scope::SYSTEM, &format!("terms.{group}"))
                });
            }
        }
        let boxw = self.width_for("box");
        for (k, v) in terms.get("messages").and_then(Value::as_object).into_iter().flatten() {
            let Some(t) = v.as_str() else { continue };
            self.add(Add {
                context: format!("system message '{k}' (%1/%2 are inserted values)"),
                width: Some(boxw),
                ..Add::new(rel, json!(["terms", "messages", k]), t, scope::SYSTEM, "terms.messages")
            });
        }
        // switch/variable names are editor-only, except switch names a plugin shows (objective / to-do lists)
        if let Some(names) = s.get("switches").and_then(Value::as_array) {
            self.switch_names(rel, names)?;
        }
        Ok(())
    }

    /// A plugin that reads $dataSystem.switches shows the names its own parameters list (a to-do list stores
    /// "636：M:Find them!" labels) or that start with its *Prefix parameter ("[T]M:…"). Switches are used by id, so a
    /// translated name changes nothing else; a leading marker ([T], M:, -I:) is kept as written.
    fn switch_names(&mut self, rel: &str, names: &[Value]) -> Result<(), String> {
        let folder = self.root.join("js").join("plugins");
        let (mut listed, mut prefixes, mut shown_by) = (String::new(), Vec::new(), String::new());
        for p in &self.info.plugins {
            let name = p.get("name").map_or("None".to_string(), str_value);
            if !p.get("status").is_some_and(crate::library::truthy) {
                continue;
            }
            let Ok(raw) = std::fs::read(folder.join(format!("{name}.js"))) else { continue };
            if !String::from_utf8_lossy(&raw).contains("$dataSystem.switches") {
                continue;
            }
            let params = p.get("parameters").filter(|v| crate::library::truthy(v)).cloned().unwrap_or(json!({}));
            listed.push_str(&pyjson::dumps(&params, false));
            for (k, v) in params.as_object().into_iter().flatten() {
                if k.to_lowercase().ends_with("prefix")
                    && let Some(t) = v.as_str().map(pystr::strip).filter(|t| !t.is_empty())
                {
                    prefixes.push(t.to_string());
                }
            }
            if shown_by.is_empty() {
                shown_by = name;
            }
        }
        // the plugin reads only the id of a "533：M:…" / {"id":"533"} entry; its label can be stale (東 vs 西)
        let ids: HashSet<usize> = SWITCH_IDS
            .captures_iter(&listed)
            .filter_map(|c| c.get(1).or(c.get(2)).and_then(|m| m.as_str().parse().ok()))
            .collect();
        for (i, v) in names.iter().enumerate() {
            let Some(name) = v.as_str().filter(|n| has_japanese(n)) else { continue };
            let t = pystr::strip(name);
            if !ids.contains(&i) && !listed.contains(t) && !prefixes.iter().any(|x| t.starts_with(x.as_str())) {
                continue;
            }
            let chars: Vec<char> = name.chars().collect();
            let a = MARKER.find(name).map_or(0, |m| name[..m.end()].chars().count());
            let b = name.trim_end_matches(is_space).chars().count();
            let part = chars_slice(&chars, a, b);
            if a < b && has_japanese(&part) {
                let notes = if a > 0 {
                    format!(
                        "switch name shown by plugin {shown_by}; the marker {} is kept",
                        repr(&chars_slice(&chars, 0, a))
                    )
                } else {
                    format!("switch name shown by plugin {shown_by}")
                };
                self.add(Add {
                    policy: SINGLE,
                    context: format!("objective / list line shown by plugin {shown_by} (switch {i})"),
                    notes,
                    ..Add::new(
                        rel,
                        json!({"path": ["switches", i], "span": [a, b]}),
                        &part,
                        scope::SYSTEM,
                        "switch-name",
                    )
                });
            }
        }
        Ok(())
    }

    fn database(&mut self, rel: &str, stem: &str, rows: &Value) {
        let spec = db_fields(stem).unwrap_or(&[]);
        for (i, row) in rows.as_array().into_iter().flatten().enumerate() {
            if !crate::library::truthy(row) {
                continue;
            }
            for (field, kind, policy, wkind, lines, ctx) in spec {
                let Some(v) = row.get(*field).and_then(Value::as_str) else { continue };
                let label = if *field != "name" { row.get("name").filter(|n| crate::library::truthy(n)) } else { None };
                let context = match label {
                    Some(l) => format!("{ctx}; entry: {}", str_value(l)),
                    None => ctx.to_string(),
                };
                self.add(Add {
                    policy,
                    context,
                    width: Some(self.width_for(wkind)),
                    lines: Some(*lines),
                    ..Add::new(rel, json!([i, field]), v, scope::DATABASE, kind)
                });
            }
            if let Some(note) = row.get("note").and_then(Value::as_str).filter(|n| has_japanese(n))
                && !self.tag_values(rel, &[json!(i), json!("note")], note, "note", &format!("{stem} {i} note"))
            {
                self.add(Add {
                    cls: UNCERTAIN,
                    notes: "note tags are plugin metadata; translate only text a plugin displays".into(),
                    ..Add::new(rel, json!([i, "note"]), note, scope::DATABASE, "note")
                });
            }
        }
    }

    fn map(&mut self, rel: &str, m: &Value) {
        if let Some(t) = m.get("displayName").and_then(Value::as_str) {
            self.add(Add {
                policy: SINGLE,
                context: "map name banner".into(),
                ..Add::new(rel, json!(["displayName"]), t, scope::SYSTEM, "map.displayName")
            });
        }
        for (ei, ev) in m.get("events").and_then(Value::as_array).into_iter().flatten().enumerate() {
            if !crate::library::truthy(ev) {
                continue;
            }
            for (pi, page) in ev.get("pages").and_then(Value::as_array).into_iter().flatten().enumerate() {
                let base = [json!("events"), json!(ei), json!("pages"), json!(pi), json!("list")];
                let label = format!("map event {ei} {} page {pi}", str_or_blank(ev.get("name")));
                self.event_list(rel, list_of(page), &base, &label);
            }
        }
    }

    fn event_list(&mut self, rel: &str, lst: &[Value], base: &[Value], label: &str) {
        let (mut i, n) = (0, lst.len());
        let mut face = String::new();
        let mut speaker = String::new();
        let mut prev_line = String::new();
        let mut choice_help = false;
        let code_at = |k: usize| lst[k].get("code").and_then(Value::as_i64);
        while i < n {
            let cmd = &lst[i];
            let code = code_at(i).unwrap_or(-1);
            let empty = Vec::new();
            let p = cmd.get("parameters").and_then(Value::as_array).unwrap_or(&empty);
            if code != 408 {
                choice_help = false;
            }
            let here = |more: &[Value]| {
                let mut x = with(base, &[json!(i)]);
                x.extend_from_slice(more);
                Value::Array(x)
            };
            if code == 101 {
                face = p.first().and_then(Value::as_str).unwrap_or("").to_string();
                speaker = p.get(4).and_then(Value::as_str).unwrap_or("").to_string();
                if !speaker.is_empty() {
                    let sp = speaker.clone();
                    self.add(Add {
                        policy: SINGLE,
                        context: "name box above the message".into(),
                        width: Some(240),
                        ..Add::new(rel, here(&[json!("parameters"), json!(4)]), &sp, scope::DIALOGUE, "speaker-name")
                    });
                }
                i += 1;
                continue;
            }
            if code == 401 || code == 405 {
                let mut j = i;
                while j < n && code_at(j) == Some(code) {
                    j += 1;
                }
                let first_param = |k: usize| {
                    lst[k].get("parameters").and_then(|x| x.get(0)).and_then(Value::as_str).unwrap_or("").to_string()
                };
                let mut lines: Vec<String> = (i..j).map(first_param).collect();
                let mut start = i;
                let mut name = String::new();
                if code == 401 && lines.len() >= 2 && self.name_lines.contains(pystr::strip(&lines[0])) {
                    name = lines[0].clone();
                    let width = self.info.message_width();
                    self.add(Add {
                        policy: SINGLE,
                        context: "speaker name written as the first message line".into(),
                        width: Some(width),
                        ..Add::new(rel, here(&[json!("parameters"), json!(0)]), &name, scope::DIALOGUE, "name-line")
                    });
                    lines.remove(0);
                    start = i + 1;
                }
                let text = lines.join("\n");
                let block = with(base, &[json!(start)]);
                let locator = json!({"path": block, "list": base, "start": start, "count": j - start, "code": code});
                if code == 401 {
                    let width =
                        if face.is_empty() { self.info.message_width() } else { self.info.message_width_face() };
                    let boxed: Vec<String> = NAMEBOX.captures_iter(&text).map(|m| m[2].to_string()).collect();
                    for nm in &boxed {
                        self.name_box(nm);
                    }
                    let name_t = pystr::strip(&name);
                    let who = if !speaker.is_empty() {
                        speaker.clone()
                    } else if !name_t.is_empty() {
                        name_t.to_string()
                    } else {
                        boxed.first().cloned().unwrap_or_default()
                    };
                    let only_name =
                        !boxed.is_empty() && !has_japanese_prose(&NAMEBOX.replace_all(&text, ""), "generic", &[]);
                    let prev = if prev_line.is_empty() {
                        String::new()
                    } else {
                        format!("previous: {}", first_chars(&prev_line, 80))
                    };
                    let tail = if label.is_empty() { String::new() } else { format!("; {label}") };
                    self.add(Add {
                        suffix: ":msg".into(),
                        policy: REFLOW,
                        context: format!("{prev}{tail}"),
                        speaker: who,
                        width: Some(width),
                        lines: Some(4),
                        refs: if face.is_empty() { json!([]) } else { json!([{"face": face}]) },
                        cls: if only_name { INTERNAL } else { VISIBLE },
                        notes: if only_name {
                            "only a name-box name: the name is translated once for every box".into()
                        } else {
                            String::new()
                        },
                        ..Add::new(rel, locator, &text, scope::DIALOGUE, "message")
                    });
                    prev_line = text;
                } else {
                    self.add(Add {
                        suffix: ":scroll".into(),
                        policy: REFLOW,
                        context: "scrolling text".into(),
                        width: Some(self.info.screen_w - 64),
                        ..Add::new(rel, locator, &text, scope::DIALOGUE, "scroll")
                    });
                }
                i = j;
                continue;
            }
            match code {
                102 => {
                    if let Some(choices) = p.first().and_then(Value::as_array) {
                        let shown: Vec<String> = choices.iter().map(str_value).collect();
                        let shown = first_chars(&shown.join(" / "), 160);
                        let after = if prev_line.is_empty() {
                            String::new()
                        } else {
                            format!("; after: {}", first_chars(&prev_line, 60))
                        };
                        for (k, v) in choices.iter().enumerate() {
                            let Some(t) = v.as_str() else { continue };
                            self.add(Add {
                                policy: SINGLE,
                                context: format!("choice {} of {}: {shown}{after}", k + 1, choices.len()),
                                width: Some(self.info.box_w - self.info.padding * 2 - 16),
                                ..Add::new(
                                    rel,
                                    here(&[json!("parameters"), json!(0), json!(k)]),
                                    t,
                                    scope::CHOICES,
                                    "choice",
                                )
                            });
                        }
                    }
                }
                108 | 408 => {
                    if code == 108 {
                        choice_help =
                            p.first().and_then(Value::as_str).is_some_and(|t| self.choice_help_markers.contains(t));
                    }
                    if let Some(t) = p.first().and_then(Value::as_str).filter(|t| has_japanese(t)) {
                        let path = with(base, &[json!(i), json!("parameters"), json!(0)]);
                        if code == 408 && choice_help {
                            self.add(Add {
                                context: format!("choice help text in {label}"),
                                width: Some(self.info.help_width()),
                                ..Add::new(rel, Value::Array(path), t, scope::UI, "choice-help")
                            });
                        } else if !self.tag_values(rel, &path, t, "comment", label) {
                            self.add(Add {
                                cls: UNCERTAIN,
                                notes: "event comment: editor-only unless a plugin reads it".into(),
                                ..Add::new(rel, Value::Array(path), t, scope::SCRIPTS, "comment")
                            });
                        }
                    }
                }
                320 | 324 | 325 => {
                    if let Some(t) = p.get(1).and_then(Value::as_str) {
                        let kind = match code {
                            320 => "actor.name",
                            324 => "actor.nickname",
                            _ => "actor.profile",
                        };
                        let profile = code == 325;
                        self.add(Add {
                            policy: if profile { REFLOW } else { SINGLE },
                            context: "actor change command".into(),
                            width: Some(self.width_for(if profile { "help" } else { "name" })),
                            lines: Some(if profile { 2 } else { 1 }),
                            ..Add::new(rel, here(&[json!("parameters"), json!(1)]), t, scope::DATABASE, kind)
                        });
                    }
                }
                355 => {
                    let mut j = i + 1;
                    while j < n && code_at(j) == Some(655) {
                        j += 1;
                    }
                    let lines: Vec<String> = (i..j)
                        .map(|k| {
                            lst[k]
                                .get("parameters")
                                .and_then(Value::as_array)
                                .filter(|a| !a.is_empty())
                                .map_or(String::new(), |a| str_value(&a[0]))
                        })
                        .collect();
                    let script = lines.join("\n");
                    let loc = json!({"list": base, "start": i, "count": j - i, "code": 355,
                                     "path": with(base, &[json!(i)])});
                    self.script_literals(rel, &script, &loc, "event script", label);
                    self.script_text.push(script);
                    i = j;
                    continue;
                }
                122 => {
                    if p.len() > 4
                        && p[3].as_i64() == Some(4)
                        && let Some(t) = p[4].as_str()
                    {
                        let path = here(&[json!("parameters"), json!(4)]);
                        self.script_literals(rel, t, &json!({"path": path}), "variable formula", label);
                    }
                }
                111 => {
                    if p.len() > 1
                        && p[0].as_i64() == Some(12)
                        && let Some(t) = p[1].as_str()
                    {
                        let path = here(&[json!("parameters"), json!(1)]);
                        self.script_literals(rel, t, &json!({"path": path}), "condition script", label);
                    }
                }
                205 => {
                    if let Some(route) = p.get(1).filter(|v| v.is_object()) {
                        for (ri, rc) in route.get("list").and_then(Value::as_array).into_iter().flatten().enumerate() {
                            if rc.get("code").and_then(Value::as_i64) == Some(45)
                                && let Some(t) = rc.get("parameters").and_then(|x| x.get(0)).and_then(Value::as_str)
                            {
                                let path = here(&[
                                    json!("parameters"),
                                    json!(1),
                                    json!("list"),
                                    json!(ri),
                                    json!("parameters"),
                                    json!(0),
                                ]);
                                self.script_literals(rel, t, &json!({"path": path}), "move-route script", label);
                            }
                        }
                    }
                }
                356 => {
                    if let Some(t) = p.first().and_then(Value::as_str) {
                        self.script_text.push(t.to_string());
                        self.mv_plugin_command(rel, here(&[json!("parameters"), json!(0)]), t, label);
                    }
                }
                357 => {
                    if p.len() > 3
                        && let Some(args) = p[3].as_object()
                    {
                        let plugin = p[0].as_str().unwrap_or("");
                        let command = p[1].as_str().unwrap_or("");
                        let info = self.info;
                        let header = info.headers.get(plugin);
                        let argdefs = header.and_then(|h| h.commands.get(command));
                        self.script_text.push(pyjson::dumps(&p[3], false));
                        for (k, v) in args {
                            // G_SnippetEvent's labelName: translated, the label (kept Japanese) is not found and the event does nothing
                            if v.as_str().is_some_and(|t| self.event_labels.contains(pystr::strip(t))) {
                                continue;
                            }
                            let path = with(base, &[json!(i), json!("parameters"), json!(3), json!(k)]);
                            let ctx = format!("plugin command {}.{} arg {k}", str_value(&p[0]), str_value(&p[1]));
                            // an element the plugin looks up by name (ARPG_Core's ElementName): written as the
                            // element's English name from System.json, or the check never matches
                            if let Some(t) = v.as_str()
                                && let Some(el) = self.element_names.get(pystr::strip(t))
                            {
                                let sys = self.rel("data/System.json");
                                self.add(Add {
                                    cls: INTERNAL,
                                    notes: "an element name the plugin looks up: written as the element's English name"
                                        .into(),
                                    context: ctx.clone(),
                                    refs: json!([
                                        {"group": format!("plugin-param:{}", str_value(&p[0]))},
                                        {"follow": format!("{sys}#elements/{el}")}
                                    ]),
                                    ..Add::new(rel, Value::Array(path.clone()), t, scope::PLUGINS, "plugin-param")
                                });
                                continue;
                            }
                            self.param_value(
                                rel,
                                &path,
                                v,
                                k,
                                argdefs.and_then(|a| a.get(k)),
                                &str_value(&p[0]),
                                header,
                                &ctx,
                                0,
                                None,
                            );
                        }
                    }
                }
                231 => {
                    if let Some(t) = p.get(1).and_then(Value::as_str).filter(|t| !t.is_empty()) {
                        *self.picture_refs.entry(t.to_string()).or_insert(0) += 1;
                    }
                }
                _ => {}
            }
            i += 1;
        }
    }

    /// Units for Japanese values inside plugin tags such as <ActiveMessage:ファンハイヴ邸1F> (key never translated).
    /// True when the string was fully covered by tag units (so no whole-string unit is needed).
    fn tag_values(&mut self, rel: &str, path: &[Value], text: &str, place: &str, label: &str) -> bool {
        let found: Vec<regex::Captures> =
            TAG_VALUE.captures_iter(text).filter(|c| has_japanese(c.get(2).map_or("", |m| m.as_str()))).collect();
        if found.is_empty() {
            return false;
        }
        let outside = TAG_VALUE.replace_all(text, "");
        for m in found {
            let (key, value) = (&m[1], m.get(2).unwrap());
            let (mut cls, mut why) = key_class(key);
            if cls == INTERNAL || self.is_asset_name(value.as_str()) {
                (cls, why) = (INTERNAL, format!("tag <{key}> value is technical"));
            } else if cls == UNCERTAIN && jsscan::PROSE.is_match(value.as_str()) {
                (cls, why) = (VISIBLE, format!("sentence-like text in tag <{key}>"));
            }
            let mut refs = vec![json!({"group": format!("tag:{key}")})];
            if let Some(el) = self.element_names.get(pystr::strip(value.as_str())) {
                // <damageElement: 的反応>: ARPG_Core finds the element by its name, so the tag follows System.json
                cls = INTERNAL;
                why = "an element name a plugin looks up: written as the element's English name".into();
                refs.push(json!({"follow": format!("{}#elements/{el}", self.rel("data/System.json"))}));
            }
            let s = text[..value.start()].chars().count();
            let e = s + value.as_str().chars().count();
            self.add(Add {
                suffix: format!(":tag@{s}"),
                policy: if value.as_str().contains('\n') { PRESERVE } else { SINGLE },
                cls,
                refs: Value::Array(refs),
                notes: format!("value of <{key}:…> in {place} ({why}); the tag name is kept"),
                context: format!("text inside plugin tag <{key}:…> in {label}"),
                ..Add::new(rel, json!({"path": path, "span": [s, e]}), value.as_str(), scope::PLUGINS, "tag-value")
            });
        }
        !has_japanese(&outside)
    }

    /// MV plugin command "Keyword arg1 arg2…": the keyword (and leading ASCII sub-commands) is never translated. Only
    /// the argument text is a unit. Sentence-like arguments are treated as displayed text; short tokens stay uncertain
    /// because they are often IDs (filter names, SE names).
    fn mv_plugin_command(&mut self, rel: &str, path: Value, line: &str, label: &str) {
        let Some(m) = MV_COMMAND.captures(line) else { return };
        let Some(args) = m.get(2).map(|x| x.as_str()) else { return };
        let prefix = &m[1];
        if !has_japanese(args) {
            return;
        }
        let keyword = prefix.split(is_space).find(|w| !w.is_empty()).unwrap_or("");
        let sentence = SENTENCE.is_match(args) || (args.chars().count() >= 12 && !args.contains(' '));
        let cls = if sentence && has_japanese_prose(args, "rpgmaker", &[]) { VISIBLE } else { UNCERTAIN };
        let single = !args.contains(' ');
        self.add(Add {
            policy: SINGLE,
            cls,
            refs: json!([{"group": format!("plugin-command:{keyword}")}]),
            notes: format!(
                "MV plugin command '{keyword}' arguments{}",
                if cls == VISIBLE { "" } else { "; may be identifiers" }
            ),
            context: format!("text passed to plugin command {keyword} in {label}"),
            ..Add::new(
                rel,
                json!({"path": path, "prefix": prefix, "single_arg": single}),
                args,
                scope::PLUGINS,
                "plugin-command",
            )
        });
    }

    fn script_literals(&mut self, rel: &str, script: &str, loc: &Value, what: &str, label: &str) {
        let chars: Vec<char> = script.chars().collect();
        let lookups = OnceLock::new();
        let display_table = what == "event script" && EVENT_DISPLAY_TABLE.is_match(script);
        for lit in jsscan::japanese_literals(&chars) {
            let Some(value) = jsscan::decode(&lit.raw_chars) else {
                let near = first_chars(&lit.raw, 30);
                self.unsupported.push(json!({"path": rel,
                    "reason": format!("{what}: undecodable string literal near {}", repr(&near))}));
                continue;
            };
            let (mut cls, mut why) = jsscan::classify(&chars, &lit, &value, &|| {
                lookups.get_or_init(|| jsscan::lookup_names(&chars)).clone()
            });
            let first_array_item = chars[..lit.start].iter().rev().find(|c| !c.is_whitespace()) == Some(&'[');
            let t = pystr::strip(script);
            let (head, tail) = (first_chars(t, 1), last_chars(t, 1));
            if cls == UNCERTAIN
                && what == "variable formula"
                && t == format!("{head}{}{tail}", lit.raw)
                && head == lit.quote.to_string()
            {
                (cls, why) = (VISIBLE, "string stored in a variable (typically shown with \\V[n])".to_string());
            } else if display_table
                && (cls == UNCERTAIN
                    || (cls == INTERNAL
                        && first_array_item
                        && why == "comparison, lookup key or API identifier"
                        && !lookups.get_or_init(|| jsscan::lookup_names(&chars)).contains(&value)))
            {
                // Display-named event arrays commonly build labels or status popups. The generic JS classifier also
                // calls the first string in every array internal; promote it when that value is not used as a lookup.
                (cls, why) = (VISIBLE, "label in a display-text table in an RPG Maker event script".to_string());
            } else if cls == UNCERTAIN && what == "plugin expression" {
                (cls, why) = (VISIBLE, "string in a setting the plugin evaluates and draws".to_string());
            }
            let mut locator = loc.clone();
            if let Some(o) = locator.as_object_mut() {
                o.insert("lit".into(), json!([lit.start, lit.end]));
                o.insert("quote".into(), json!(lit.quote.to_string()));
            }
            let first_word = what.split(' ').next().unwrap_or("");
            let near = chars_slice(&chars, lit.start.saturating_sub(50), lit.start);
            self.add(Add {
                suffix: format!(":{first_word}@{}", lit.start),
                grammar: "js",
                cls,
                // a script string is not a message window: its line breaks are not fixed places
                policy: REFLOW,
                notes: format!("{what}: {why}"),
                context: format!("{what} in {label}: …{}", last_chars(pystr::strip(&near), 50)),
                ..Add::new(rel, locator, &value, scope::SCRIPTS, "script-literal")
            });
        }
    }

    fn plugins_js(&mut self) -> Result<(), String> {
        if !self.root.join("js").join("plugins.js").is_file() {
            return Ok(());
        }
        let rel = self.rel("js/plugins.js");
        let info = self.info;
        for (i, pl) in info.plugins.iter().enumerate() {
            if !pl.get("status").is_some_and(crate::library::truthy) {
                continue;
            }
            let name = pl.get("name").map_or("None".to_string(), str_value);
            let header = info.headers.get(&name);
            for (k, v) in pl.get("parameters").and_then(Value::as_object).into_iter().flatten() {
                let path = [json!(i), json!("parameters"), json!(k)];
                let pdef = header.and_then(|h| h.params.get(k));
                let ctx = format!("plugin {name} parameter {k}");
                self.param_value(&rel, &path, v, k, pdef, &name, header, &ctx, 0, None);
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn param_value(
        &mut self,
        rel: &str,
        path: &[Value],
        value: &Value,
        key: &str,
        pdef: Option<&ParamDef>,
        plugin: &str,
        header: Option<&PluginHeader>,
        ctx: &str,
        depth: usize,
        force: Option<(&'static str, String)>,
    ) {
        if depth > 8 {
            return;
        }
        if let Some(s) = value.as_str() {
            if s.starts_with(['[', '{']) {
                match rmgame::json_in(s) {
                    Ok(Some(decoded)) if decoded.is_array() || decoded.is_object() => {
                        let st = pdef
                            .and_then(|d| STRUCT_TYPE.captures(&d.typ))
                            .and_then(|m| header.and_then(|h| h.structs.get(&m[1])));
                        let p = with(path, &[json!("@json")]);
                        self.param_container(rel, &p, &decoded, key, pdef, st, plugin, header, ctx, depth + 1);
                        return;
                    }
                    Err(_) => self.fatal = true,
                    _ => {}
                }
            }
            if s.chars().count() > 1 && s.starts_with('"') && s.ends_with('"') {
                // @type note / multiline values are stored JSON-encoded: "\"line1\\nline2\""
                match rmgame::json_in(s) {
                    Ok(Some(decoded)) if decoded.is_string() => {
                        let p = with(path, &[json!("@json")]);
                        self.param_value(rel, &p, &decoded, key, pdef, plugin, header, ctx, depth + 1, force);
                        return;
                    }
                    Err(_) => self.fatal = true,
                    _ => {}
                }
            }
        }
        if value.is_array() || value.is_object() {
            self.param_container(rel, path, value, key, pdef, None, plugin, header, ctx, depth + 1);
            return;
        }
        let Some(s) = value.as_str().filter(|s| has_japanese(s)) else { return };
        let script_setting = key_words(key).iter().any(|w| matches!(w.as_str(), "script" | "eval" | "code"));
        if JS_EXPR.is_match(s) && (script_setting || japanese_only_in_literals(s)) {
            // a setting the plugin evaluates ("'所持金：'", "'記録場所：' + info.location"): only the strings change
            let label = ctx.replace("@json/", "");
            self.script_literals(rel, s, &json!({"path": path}), "plugin expression", &label);
            return;
        }
        let (mut cls, mut why) = self.classify_param(key, s, pdef);
        // TRP_Skit's character/position/animation names (\SA[びっくり]), Keke's 対象キャラ-名前: translated, the portrait
        // or balloon the command means is not found
        if (plugin.starts_with("TRP_SkitMZ") && matches!(key, "name" | "inputName"))
            || (plugin.starts_with("Keke_") && key.ends_with("-名前"))
        {
            (cls, why) = (INTERNAL, "a name the plugin looks things up by".to_string());
        }
        if let Some(f) = force
            && cls != INTERNAL
        {
            (cls, why) = f;
        }
        self.add(Add {
            cls,
            notes: why,
            context: ctx.replace("@json/", ""),
            refs: json!([{"group": format!("plugin-param:{plugin}")}]),
            ..Add::new(rel, Value::Array(path.to_vec()), s, scope::PLUGINS, "plugin-param")
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn param_container(
        &mut self,
        rel: &str,
        path: &[Value],
        obj: &Value,
        key: &str,
        pdef: Option<&ParamDef>,
        st: Option<&indexmap::IndexMap<String, ParamDef>>,
        plugin: &str,
        header: Option<&PluginHeader>,
        ctx: &str,
        depth: usize,
    ) {
        if let Some(m) = obj.as_object() {
            let en = lang_pair(m);
            for (k, v) in m {
                let sub = st.and_then(|s| s.get(k));
                let p = with(path, &[json!(k)]);
                if let Some(en) = en.as_ref().filter(|_| JA_KEYS.contains(&k.to_lowercase().as_str())) {
                    // the plugin shows this half while the game's locale is Japanese, the other one in English games
                    let c = format!("{ctx}.{k} (the plugin's own English: {})", en.trim_matches('"'));
                    let force = Some((VISIBLE, "Japanese half of a Japanese/English pair".to_string()));
                    self.param_value(rel, &p, v, k, sub, plugin, header, &c, depth, force);
                    continue;
                }
                self.param_value(rel, &p, v, k, sub, plugin, header, &format!("{ctx}.{k}"), depth, None);
            }
        } else if let Some(a) = obj.as_array() {
            // list elements share the list's param definition (strip the [] suffix of the type)
            let elem = pdef.filter(|d| d.typ.ends_with("[]")).map(|d| ParamDef {
                typ: d.typ[..d.typ.len() - 2].to_string(),
                options: d.options.clone(),
                default: None,
            });
            for (idx, v) in a.iter().enumerate() {
                let p = with(path, &[json!(idx)]);
                self.param_value(rel, &p, v, key, elem.as_ref(), plugin, header, &format!("{ctx}[{idx}]"), depth, None);
            }
        }
    }

    fn classify_param(&self, key: &str, value: &str, pdef: Option<&ParamDef>) -> (&'static str, String) {
        if self.is_asset_name(value) || looks_like_path(value) {
            return (INTERNAL, "asset name or path".into());
        }
        let words = key_words(key);
        let has = |word: &str| words.iter().any(|w| w == word);
        let last = words.last().map(String::as_str).unwrap_or("");
        // These name the comments/commands a plugin recognizes, not the help or conditions it displays.
        if ((has("comment") || has("comments"))
            && (has("condition") || has("conditions"))
            && matches!(last, "comment" | "comments" | "condition" | "conditions"))
            || (has("help") && matches!(last, "command" | "commands"))
        {
            return (INTERNAL, format!("comment or help-command marker in parameter '{key}'"));
        }
        if let Some(d) = pdef {
            let raw = if d.typ.is_empty() { "string" } else { d.typ.as_str() };
            let t = raw.to_lowercase();
            const TECHNICAL: &[&str] = &[
                "file",
                "animation",
                "number",
                "boolean",
                "switch",
                "variable",
                "common_event",
                "actor",
                "class",
                "skill",
                "item",
                "weapon",
                "armor",
                "enemy",
                "troop",
                "state",
                "tileset",
                "location",
                "icon",
                "color",
            ];
            if TECHNICAL.contains(&t.as_str()) {
                return (INTERNAL, format!("@type {t}"));
            }
            if t == "select" || (d.options.iter().any(|o| o == value) && t != "combo") {
                return (INTERNAL, "enumerated option value".into());
            }
        }
        let (cls, why) = key_class(key);
        if cls == INTERNAL
            && let Some(last) = words.last()
            && rmgame::is_vis_word(last)
            && !rmgame::is_tech_word(last)
            && !IDENTIFIER_LIKE.is_match(pystr::strip(value))
        {
            // 'windowOpacityName' = the on-screen name of the opacity option; real file names were caught above
            const SURE_VIS: &[&str] =
                &["hint", "hints", "label", "labels", "text", "texts", "message", "messages", "caption", "help"];
            if SURE_VIS.contains(&last.as_str()) {
                return (VISIBLE, format!("key '{key}' ends in '{last}'"));
            }
            return (UNCERTAIN, format!("key '{key}' ends in a display word but mentions a technical one"));
        }
        if cls == UNCERTAIN && IDENTIFIER_LIKE.is_match(pystr::strip(value)) {
            return (INTERNAL, "identifier-like value (underscore-joined, no spaces or punctuation)".into());
        }
        if cls == UNCERTAIN && jsscan::PROSE.is_match(value) {
            return (VISIBLE, format!("sentence-like text in parameter '{key}'"));
        }
        if cls == UNCERTAIN
            && let Some(d) = pdef
            && matches!(d.typ.to_lowercase().as_str(), "multiline_string" | "note")
        {
            return (UNCERTAIN, format!("free text parameter '{key}' (@type {})", d.typ));
        }
        (cls, why)
    }

    fn plugin_sources(&mut self) -> Result<(), String> {
        let folder = self.root.join("js").join("plugins");
        if !folder.is_dir() {
            return Ok(());
        }
        let enabled = self.info.enabled();
        let mut actors: HashMap<String, usize> = HashMap::new();
        let actors_json = self.root.join("data").join("Actors.json");
        if actors_json.is_file() {
            for (i, row) in read_json(&actors_json)?.as_array().into_iter().flatten().enumerate() {
                if let Some(n) = row.get("name").and_then(Value::as_str).filter(|n| has_japanese(n)) {
                    actors.entry(n.to_string()).or_insert(i);
                }
            }
        }
        let actors_rel = self.rel("data/Actors.json");
        for f in rmgame::glob(&folder, "js") {
            let name = file_name(&f);
            let stem = rmgame::stem(&name).to_string();
            let rel = self.rel(&format!("js/plugins/{name}"));
            let src = jsscan::read_source(&f).map_err(|_| py())?;
            if !enabled.contains(&stem) {
                if src.iter().any(|c| text::is_japanese(*c)) {
                    self.unsupported
                        .push(json!({"path": rel, "reason": "disabled plugin (not loaded); not inventoried"}));
                }
                continue;
            }
            let lookups = OnceLock::new();
            for lit in jsscan::japanese_literals(&src) {
                let Some(value) = jsscan::decode(&lit.raw_chars) else {
                    self.unsupported
                        .push(json!({"path": rel, "reason": format!("undecodable literal at line {}", lit.line)}));
                    continue;
                };
                let (mut cls, mut why) = jsscan::classify(&src, &lit, &value, &|| {
                    lookups.get_or_init(|| jsscan::lookup_names(&src)).clone()
                });
                let mut refs = vec![json!({"group": format!("js:{stem}")})];
                if let Some(actor) = actors.get(&value)
                    && cls != VISIBLE
                    && lit.quote != '`'
                {
                    // BUTTON_IMAGES['ルナ'] / ['シェリー', 'ルナ'].includes(actor.name): once the actor is called Luna,
                    // the lookup only finds her under her English name
                    (cls, why) = (
                        INTERNAL,
                        "an actor's name the plugin looks up: written as the actor's English name".to_string(),
                    );
                    refs.push(json!({"follow": format!("{actors_rel}#{actor}/name")}));
                }
                let near = chars_slice(&src, lit.start.saturating_sub(60), lit.start);
                self.add(Add {
                    grammar: "js",
                    cls,
                    notes: format!("line {}: {why}", lit.line),
                    refs: Value::Array(refs),
                    context: format!("plugin {stem} line {}: …{}", lit.line, last_chars(pystr::strip(&near), 60)),
                    ..Add::new(
                        &rel,
                        json!({"lit": [lit.start, lit.end], "quote": lit.quote.to_string(), "line": lit.line,
                               "path": ["lit", lit.start]}),
                        &value,
                        scope::UI,
                        "js-literal",
                    )
                });
            }
        }
        Ok(())
    }

    /// Japanese names enabled plugins look things up by (object keys, comparisons), see jsscan.lookup_names.
    fn plugin_lookup_names(&self) -> &HashSet<String> {
        self.lookups.get_or_init(|| {
            let mut names = HashSet::new();
            let enabled = self.info.enabled();
            for f in rmgame::glob(&self.root.join("js").join("plugins"), "js") {
                if enabled.contains(rmgame::stem(&file_name(&f)))
                    && let Ok(src) = jsscan::read_source(&f)
                {
                    names.extend(jsscan::lookup_names(&src));
                }
            }
            names
        })
    }

    fn custom_json(
        &mut self,
        rel: &str,
        node: &Value,
        path: &mut Vec<Value>,
        key: &str,
        depth: usize,
    ) -> Result<(), String> {
        if depth > 12 {
            return Ok(());
        }
        match node {
            Value::Object(m) => {
                for (k, v) in m {
                    path.push(json!(k));
                    self.custom_json(rel, v, path, k, depth + 1)?;
                    path.pop();
                }
            }
            Value::Array(a) => {
                for (i, v) in a.iter().enumerate() {
                    path.push(json!(i));
                    self.custom_json(rel, v, path, key, depth + 1)?;
                    path.pop();
                }
            }
            Value::String(s) if has_japanese(s) => {
                if s.starts_with(['[', '{'])
                    && let Some(decoded) = rmgame::json_in(s)?
                    && (decoded.is_array() || decoded.is_object())
                {
                    path.push(json!("@json"));
                    self.custom_json(rel, &decoded, path, key, depth + 1)?;
                    path.pop();
                    return Ok(());
                }
                let (cls, why) = if self.is_asset_name(s) {
                    (INTERNAL, "asset name".to_string())
                } else if self.plugin_lookup_names().contains(s) || self.file_lookups.contains(s) {
                    // SceneCustomMenu's command 'アイテム' → NanairoCustomMenu's BUTTON_IMAGES['アイテム'] picks the
                    // button picture: translated, the menu finds no picture and shows empty buttons
                    (INTERNAL, "a name a plugin or script looks up (e.g. which picture to show)".to_string())
                } else {
                    key_class(key)
                };
                let last = rel.rsplit('/').next().unwrap_or(rel);
                self.add(Add {
                    cls,
                    notes: format!("non-standard data file: {why}"),
                    context: format!("{last} {}", ptr(path)),
                    ..Add::new(rel, Value::Array(path.clone()), s, scope::DATABASE, "custom-data")
                });
            }
            _ => {}
        }
        Ok(())
    }

    /// Tab-separated tables a plugin fetches itself (NanairoDungeonTalk's js/plugins/data/talk/idle_talks.tsv, a
    /// tavern's guests.tsv): the first row names the columns, which decide like any other key.
    fn tables(&mut self) -> Result<(), String> {
        for f in table_files(&self.root) {
            let name = file_name(&f);
            let st = TABLE_NUMBER.replace(rmgame::stem(&name), "").into_owned(); // result_talks_2.tsv: `result_talks_${n}.tsv`
            if !self.plugin_text().contains(&name) && !self.plugin_text().contains(&st) {
                continue;
            }
            let relative = f.strip_prefix(&self.root).map_err(|_| py())?.to_string_lossy().replace('\\', "/");
            let rel = format!("{}{relative}", self.prefix);
            let (text, enc, bom) = read_any(&f)?;
            if !has_japanese(&text) {
                continue;
            }
            let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
            let norm = text.replace("\r\n", "\n");
            let mut pos = 0;
            let mut header: Option<Vec<String>> = None;
            for (row, line) in norm.split('\n').enumerate() {
                let cells: Vec<&str> = line.split('\t').collect();
                let start = pos;
                pos += line.chars().count() + 1;
                let Some(head) = &header else {
                    header = Some(cells.iter().map(|c| pystr::strip(c).to_string()).collect());
                    continue;
                };
                let mut s = start;
                for (col, cell) in cells.iter().enumerate() {
                    let at = s;
                    let len = cell.chars().count();
                    s += len + 1;
                    if !has_japanese(cell) {
                        continue;
                    }
                    let key = head.get(col).map_or("", String::as_str);
                    let (mut cls, mut why) = key_class(key);
                    if self.is_asset_name(cell) {
                        (cls, why) = (INTERNAL, "asset name".to_string());
                    } else if cls == UNCERTAIN && jsscan::PROSE.is_match(cell) {
                        (cls, why) = (VISIBLE, "sentence-like text".to_string());
                    }
                    self.add(Add {
                        cls,
                        notes: format!("column '{key}' of a table a plugin reads ({why}); \\n is a line break"),
                        context: format!("{name} row {row} column '{key}'"),
                        refs: json!([{"group": format!("tsv:{name}:{key}")}]),
                        ..Add::new(
                            &rel,
                            json!({"path": ["tsv", row, col], "span": [at, at + len], "encoding": enc, "bom": bom,
                                   "newline": newline}),
                            cell,
                            scope::DATABASE,
                            "table-cell",
                        )
                    });
                }
            }
        }
        Ok(())
    }

    /// Message files (ExternMessage / UskCsvLoader): each record's value is a script of lines. A run of text lines
    /// is one message; `:name[…]` gives the speaker; `:script … :end` blocks and the other `:commands` are code.
    fn csv_messages(&mut self) -> Result<(), String> {
        let data = self.root.join("data");
        for f in csv_files(&self.root) {
            let under = f.strip_prefix(&data).map_err(|_| py())?.to_string_lossy().replace('\\', "/");
            if !self.plugin_text().contains(under.trim_end_matches(".csv")) {
                continue;
            }
            let relative = f.strip_prefix(&self.root).map_err(|_| py())?.to_string_lossy().replace('\\', "/");
            let rel = format!("{}{relative}", self.prefix);
            let (text, enc, bom) = read_any(&f)?;
            if !has_japanese(&text) {
                continue;
            }
            let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
            let chars: Vec<char> = text.replace("\r\n", "\n").chars().collect();
            let name = file_name(&f);
            for (key, vs, ve) in csv_records(&chars) {
                let value: String = chars[vs..ve].iter().collect();
                // the first record explains the commands; a key in Japanese is not a message id
                if key.is_empty() || has_japanese(&key) || value.contains("\"\"") || !has_japanese(&value) {
                    continue;
                }
                let (mut off, mut in_script, mut speaker, mut n) = (vs, false, String::new(), 0);
                let mut run: Option<(usize, usize, Vec<&str>)> = None;
                let mut found: Vec<(usize, usize, String, &str, String)> = Vec::new(); // start, end, text, kind, speaker
                for line in value.split('\n') {
                    let len = line.chars().count();
                    let (s, e) = (off, off + len);
                    off = e + 1;
                    let t = line.trim();
                    let is_text = !in_script && !t.is_empty() && !t.starts_with(':');
                    if is_text {
                        match &mut run {
                            Some((_, end, lines)) => {
                                *end = e;
                                lines.push(line);
                            }
                            None => run = Some((s, e, vec![line])),
                        }
                        continue;
                    }
                    if let Some((rs, re, lines)) = run.take() {
                        found.push((rs, re, lines.join("\n"), "message", speaker.clone()));
                    }
                    if in_script {
                        in_script = t != ":end";
                    } else if t.starts_with(":script") {
                        in_script = true;
                    } else if let Some(at) = line.find(":name[") {
                        let arg = &line[at + 6..];
                        let arg = arg.rfind(']').map_or(arg, |p| &arg[..p]);
                        let part = arg.split(',').next().unwrap_or("");
                        if has_japanese(part) {
                            let start = s + line[..at + 6].chars().count();
                            found.push((
                                start,
                                start + part.chars().count(),
                                part.to_string(),
                                "name-line",
                                String::new(),
                            ));
                        }
                        speaker = part.trim().to_string();
                    }
                }
                if let Some((rs, re, lines)) = run.take() {
                    found.push((rs, re, lines.join("\n"), "message", speaker.clone()));
                }
                for (s, e, source, kind, who) in found {
                    if !has_japanese(&source) {
                        continue;
                    }
                    self.add(Add {
                        speaker: who,
                        context: format!("{name} {key}"),
                        ..Add::new(
                            &rel,
                            json!({"path": ["csv", key, n], "span": [s, e], "encoding": enc, "bom": bom,
                                   "newline": newline}),
                            &source,
                            scope::DIALOGUE,
                            kind,
                        )
                    });
                    n += 1;
                }
            }
        }
        Ok(())
    }

    fn documents(&mut self) -> Result<(), String> {
        let game_root = if self.prefix.is_empty() {
            self.root.clone()
        } else {
            self.root.parent().map_or(self.root.clone(), Path::to_path_buf)
        };
        let mut seen = HashSet::new();
        for (base, pre) in [(game_root, String::new()), (self.root.clone(), self.prefix.clone())] {
            let Ok(rd) = std::fs::read_dir(&base) else { continue };
            let mut files: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
            rmgame::sort_paths(&mut files);
            for f in files {
                if !f.is_file() || !seen.insert(f.clone()) {
                    continue;
                }
                let name = file_name(&f);
                let rel = format!("{pre}{name}");
                let low = name.to_lowercase();
                if low == "package.json" {
                    let Ok(raw) = std::fs::read(&f) else { continue };
                    let raw = raw.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&raw);
                    let Ok(s) = std::str::from_utf8(raw) else { continue };
                    let Some(pkg) = rmgame::json_in(s)? else { continue };
                    if let Some(title) = pkg.get("window").and_then(|w| w.get("title")).and_then(Value::as_str) {
                        self.add(Add {
                            policy: SINGLE,
                            context: "NW.js window title".into(),
                            ..Add::new(&rel, json!(["window", "title"]), title, scope::METADATA, "launcher-title")
                        });
                    }
                } else if low.ends_with(".html") || low.ends_with(".htm") {
                    self.html(&rel, &f, &name)?;
                } else if low.ends_with(".txt") || low.ends_with(".md") {
                    self.text_document(&rel, &f, &name)?;
                }
            }
        }
        Ok(())
    }

    fn text_document(&mut self, rel: &str, f: &Path, name: &str) -> Result<(), String> {
        let (text, enc, bom) = read_any(f)?;
        if !has_japanese(&text) {
            return Ok(());
        }
        let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
        let norm = text.replace("\r\n", "\n");
        // re.finditer(r"(?:[^\n]*\S[^\n]*(?:\n|$))+", norm): runs of lines that aren't blank
        let (mut at, mut block_start, mut block): (usize, usize, Vec<&str>) = (0, 0, Vec::new());
        let flush = |start: usize, lines: &mut Vec<&str>, me: &mut Self| {
            if lines.is_empty() {
                return;
            }
            let para = lines.join("\n");
            lines.clear();
            if has_japanese(&para) {
                let end = start + para.chars().count();
                me.add(Add {
                    grammar: "plain",
                    context: format!("shipped document {name}"),
                    ..Add::new(
                        rel,
                        json!({"path": ["para", start], "span": [start, end], "encoding": enc, "bom": bom,
                               "newline": newline}),
                        &para,
                        scope::DOCUMENTS,
                        "document",
                    )
                });
            }
        };
        for line in norm.split('\n') {
            if line.chars().all(is_space) {
                flush(block_start, &mut block, self);
            } else {
                if block.is_empty() {
                    block_start = at;
                }
                block.push(line);
            }
            at += line.chars().count() + 1;
        }
        flush(block_start, &mut block, self);
        Ok(())
    }

    fn html(&mut self, rel: &str, f: &Path, name: &str) -> Result<(), String> {
        let (text, enc, bom) = read_any(f)?;
        let (mut byte, mut chr) = (0, 0);
        for m in HTML_TEXT.captures_iter(&text) {
            let seg = m.get(1).unwrap();
            chr += text[byte..seg.start()].chars().count();
            byte = seg.start();
            if has_japanese(seg.as_str()) && !pystr::strip(seg.as_str()).is_empty() {
                let lead = last_chars(&text[..seg.start()], 10).to_lowercase();
                let end = chr + seg.as_str().chars().count();
                self.add(Add {
                    grammar: "plain",
                    context: format!("HTML text in {name}"),
                    ..Add::new(
                        rel,
                        json!({"path": ["html", chr], "span": [chr, end], "encoding": enc, "bom": bom}),
                        seg.as_str(),
                        if lead.contains("<title") { scope::METADATA } else { scope::DOCUMENTS },
                        "html-text",
                    )
                });
            }
        }
        Ok(())
    }
}

fn str_or_blank(v: Option<&Value>) -> String {
    v.map_or(String::new(), str_value)
}

fn list_of(v: &Value) -> &[Value] {
    v.get("list").and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

/// MPP_ChoiceEX turns comment continuation lines after one of these configured markers into visible help text.
/// Read the game's setting so aliases chosen by the developer work too; keep the plugin defaults for older builds.
fn choice_help_markers(info: &GameInfo) -> HashSet<String> {
    let mut out = HashSet::new();
    for plugin in &info.plugins {
        if !plugin.get("status").is_some_and(crate::library::truthy)
            || plugin.get("name").and_then(Value::as_str) != Some("MPP_ChoiceEX")
        {
            continue;
        }
        out.extend(["ChoiceHelp", "<ChoiceHelp>", "選択肢ヘルプ", "<選択肢ヘルプ>"].map(String::from));
        for (key, value) in plugin.get("parameters").and_then(Value::as_object).into_iter().flatten() {
            let words = key_words(key);
            if !words.iter().any(|w| w == "choice")
                || !words.iter().any(|w| w == "help")
                || !words.iter().any(|w| matches!(w.as_str(), "command" | "commands"))
            {
                continue;
            }
            let decoded = value.as_str().and_then(|s| rmgame::json_in(s).ok().flatten());
            for marker in decoded.as_ref().and_then(Value::as_array).into_iter().flatten() {
                if let Some(marker) = marker.as_str().filter(|s| !s.is_empty()) {
                    out.insert(marker.to_string());
                }
            }
        }
    }
    out
}

fn japanese_only_in_literals(value: &str) -> bool {
    let chars: Vec<char> = value.chars().collect();
    let lits: Vec<Lit> = jsscan::japanese_literals(&chars);
    if lits.is_empty() {
        return false;
    }
    let mut rest = chars.clone();
    for lit in lits.iter().rev() {
        let e = lit.end.min(rest.len());
        rest.drain(lit.start..e);
    }
    !rest.iter().any(|c| text::is_japanese(*c))
}

/// Japanese literals in the scripts of a plugin-loaded data file (scmData's CursorEvent compares a command's text with
/// 'ステータス'): the text they are compared with must stay as it is.
fn collect_labels(v: &Value, out: &mut HashSet<String>) {
    match v {
        Value::Object(o) => {
            if o.get("code").and_then(Value::as_i64) == Some(118)
                && let Some(t) = o.get("parameters").and_then(|p| p.get(0)).and_then(Value::as_str)
            {
                out.insert(pystr::strip(t).to_string());
            }
            o.values().for_each(|x| collect_labels(x, out));
        }
        Value::Array(a) => a.iter().for_each(|x| collect_labels(x, out)),
        _ => {}
    }
}

fn script_lookup_names(obj: &Value) -> HashSet<String> {
    fn walk(node: &Value, key: &str, out: &mut HashSet<String>) {
        match node {
            Value::Object(m) => m.iter().for_each(|(k, v)| walk(v, k, out)),
            Value::Array(a) => a.iter().for_each(|v| walk(v, key, out)),
            Value::String(s) if !key.is_empty() && has_japanese(s) && key_class(key).0 == INTERNAL => {
                let chars: Vec<char> = s.chars().collect();
                for lit in jsscan::japanese_literals(&chars) {
                    if let Some(v) = jsscan::decode(&lit.raw_chars).filter(|v| !v.is_empty()) {
                        out.insert(v);
                    }
                }
            }
            _ => {}
        }
    }
    let mut out = HashSet::new();
    walk(obj, "", &mut out);
    out
}

/// Extractor.read_text: (text, encoding, has a byte-order mark). The encodings tried are UTF-8, cp932 and UTF-16.
pub fn read_any(f: &Path) -> Result<(String, String, bool), String> {
    let raw = std::fs::read(f).map_err(|_| CANT_READ.to_string())?;
    let bom = raw.starts_with(b"\xef\xbb\xbf");
    if let Ok(s) = std::str::from_utf8(raw.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&raw)) {
        return Ok((s.to_string(), "utf-8".into(), bom));
    }
    if let Some(s) = super::kirikiri::cp932(&raw) {
        return Ok((s, "cp932".into(), bom));
    }
    Err(py()) // UTF-16 or broken: Python's reader decides
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info() -> GameInfo {
        GameInfo {
            prefix: String::new(),
            engine: "RPG Maker MZ".into(),
            version: "1.0".into(),
            is_mz: true,
            system: json!({}),
            screen_w: 1280,
            screen_h: 720,
            box_w: 1280,
            font_size: 26,
            font_file: String::new(),
            padding: 12,
            face_width: 144,
            plugins: vec![json!({
                "name": "MPP_ChoiceEX",
                "status": true,
                "parameters": {"Choice Help Commands": "[\"MyHelp\"]"}
            })],
            headers: HashMap::new(),
            assets: IndexMap::new(),
            all_assets: HashSet::new(),
        }
    }

    #[test]
    fn skit_names_are_lookups_that_follow_the_speaker_name() {
        let info = info();
        let mut ex = Extractor::new(&info, Path::new(""), false);
        let add = |ex: &mut Extractor, plugin: &str, path: &[Value], key: &str| {
            ex.param_value("js/plugins.js", path, &json!("マシロ"), key, None, plugin, None, "test", 0, None);
        };
        let setting = |k: &str| [json!(0), json!("parameters"), json!("SkitActorSettings"), json!(0), json!(k)];
        add(&mut ex, "TRP_SkitMZ_Config", &setting("name"), "name");
        add(&mut ex, "TRP_SkitMZ_Config", &setting("inputName"), "inputName");
        add(&mut ex, "TRP_SkitMZ", &[json!("command"), json!("name")], "name");
        ex.add(Add::new("data/Map001.json", json!(["speaker"]), "マシロ", scope::DIALOGUE, "speaker-name"));
        ex.follow_names();
        assert!(ex.units[..3].iter().all(|u| u.classification == INTERNAL && !u.selected));
        let followed = |i: usize| ex.units[i].refs.to_string().contains("follow");
        assert!(followed(0) && !followed(1) && !followed(2));
        assert!(ex.units[0].refs.to_string().contains(&ex.units[3].uid));
    }

    #[test]
    fn plugin_comment_and_help_command_markers_are_not_display_text() {
        let info = info();
        let mut ex = Extractor::new(&info, Path::new(""), false);
        for (key, source) in [
            ("commentOfConditions", "出現条件"),
            ("ConditionComment", "条件の開始"),
            ("Choice Help Commands", "[\"選択肢ヘルプ\",\"<選択肢ヘルプ>\"]"),
        ] {
            ex.param_value(
                "js/plugins.js",
                &[json!(0), json!("parameters"), json!(key)],
                &json!(source),
                key,
                None,
                "TestPlugin",
                None,
                "test parameter",
                0,
                None,
            );
        }
        assert_eq!(ex.units.len(), 4);
        for u in &ex.units {
            assert_eq!(u.classification, INTERNAL, "{}", u.uid);
            assert!(!u.selected, "{}", u.uid);
        }
        for key in ["HelpText", "ConditionText", "ConditionCommentText", "ChoiceHelpCommandText", "CommandName"] {
            assert_eq!(ex.classify_param(key, "説明を表示します。", None).0, VISIBLE, "{key}");
        }
    }

    #[test]
    fn player_facing_comments_and_short_script_labels_are_selected() {
        let info = info();
        let mut ex = Extractor::new(&info, Path::new(""), false);
        let list = json!([
            {"code": 108, "indent": 0, "parameters": ["MyHelp"]},
            {"code": 408, "indent": 0, "parameters": ["一般的な性行為に十分なサイズ。"]},
            {"code": 355, "indent": 0, "parameters": ["const titles = ["]},
            {"code": 655, "indent": 0, "parameters": ["  [\"LV.1 臆病者\", \"LV.2 流されがち\", \"LV.3 挑戦者\"]"]},
            {"code": 655, "indent": 0, "parameters": ["];"]},
            {"code": 0, "indent": 0, "parameters": []}
        ]);
        ex.event_list("data/Map001.json", list.as_array().unwrap(), &[json!("list")], "test event");

        let help = ex.units.iter().find(|u| u.source.contains("一般的な性行為")).unwrap();
        assert_eq!(
            (help.kind.as_str(), help.scope.as_str(), help.classification.as_str()),
            ("choice-help", "ui", "visible")
        );
        assert!(help.selected);
        let title = ex.units.iter().find(|u| u.source == "LV.2 流されがち").unwrap();
        assert_eq!(title.classification, "visible", "{}", title.notes);
        assert!(title.selected);
        let first_title = ex.units.iter().find(|u| u.source == "LV.1 臆病者").unwrap();
        assert_eq!(first_title.classification, "visible", "{}", first_title.notes);
        assert!(first_title.selected);

        ex.script_literals(
            "data/Map001.json",
            "const states = [\"内部名\"];",
            &json!({"path": ["list", 99, "parameters", 0]}),
            "event script",
            "test event",
        );
        let technical = ex.units.iter().find(|u| u.source == "内部名").unwrap();
        assert!(!technical.selected);
    }

    #[test]
    fn draw_script_literals_are_scanned_even_with_japanese_comments() {
        let info = info();
        let mut ex = Extractor::new(&info, Path::new(""), false);
        let value = json!("this.drawTextEx(`\\\\FS[26]` + `強靭：`, 0, 0); // 任意のテキスト描画");
        ex.param_value(
            "js/plugins.js",
            &[json!(0), json!("parameters"), json!("ItemDrawScript")],
            &value,
            "ItemDrawScript",
            None,
            "MenuPlugin",
            None,
            "plugin MenuPlugin parameter ItemDrawScript",
            0,
            None,
        );

        assert_eq!(ex.units.len(), 1);
        assert_eq!(ex.units[0].source, "強靭：");
        assert_eq!(ex.units[0].classification, "visible");
        assert!(ex.units[0].selected);
    }
}

#[cfg(test)]
mod csv_tests {
    use super::csv_records;

    fn records(text: &str) -> Vec<(String, String)> {
        let c: Vec<char> = text.chars().collect();
        csv_records(&c).into_iter().map(|(k, s, e)| (k, c[s..e].iter().collect())).collect()
    }

    #[test]
    fn a_message_file_is_read_like_the_plugins_read_it() {
        let text = "head,\"a
b\"


id_1,\"line one
:name[X]
line two\"
id_2,\"has \"\"quote\"\" inside\",extra
bare,plain
id_3,\"last\"";
        let got = records(text);
        assert_eq!(got.len(), 4);
        assert_eq!(
            got[1],
            (
                "id_1".to_string(),
                "line one
:name[X]
line two"
                    .to_string()
            )
        );
        assert_eq!(got[2].1, "has \"\"quote\"\" inside");
        assert_eq!(got[3], ("id_3".to_string(), "last".to_string()));
    }

    #[test]
    fn an_unclosed_quote_ends_the_file() {
        assert!(records("a,\"never closed").is_empty());
    }
}
