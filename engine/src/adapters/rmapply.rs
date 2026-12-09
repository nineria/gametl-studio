//! Writing translations into a staging tree, always starting from the immutable baseline (adapters/rpgmaker/apply.py).
use super::jsscan;
use super::jsscan::rx;
use super::rmextract::{NAMEBOX, NAMEBOX_FILE};
use super::rmgame::{
    self, GameInfo, dump_plugins, file_name, load_plugins, py, read_json, read_text, read_text_lossy, suffix,
};
use super::{ApplyResult, cores, side_by_side};
use crate::project::model::{Issue, TextUnit};
use crate::pyjson;
use crate::pystr::{self, is_space, str_value};
use crate::text::font::Font;
use crate::text::wrap::{Measurer, wrap, wrap_into_lines};
use crate::text::{self, is_japanese};
use indexmap::IndexMap;
use regex::Regex;
use serde_json::{Map, Value, json};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

const PRESENTATION_PLUGIN: &str = "GameTL_Presentation";
/// auto-fit never draws a line smaller than this share of its font size
pub const MIN_FIT: f64 = 0.55;
const PRESENTATION_JS: &str = include_str!("../../resources/GameTL_Presentation.js");
const SOURCE_WIDTH_LINES: usize = 200; // original message lines needed before their width is trusted as the box's width
const SOURCE_WIDTH_FLOOR: f64 = 0.6; // ... and never wrap narrower than this share of the window

// a lookup table in plugin code: Com_攻撃: "Com_kougeki" / "Com_攻撃": 'Com_kougeki'
static KEY_VALUE: LazyLock<Regex> = LazyLock::new(|| {
    rx(r#"(?:"([^"'\n]+)"|'([^"'\n]+)'|([^\s"'{}\[\](),:;=+]+))\s*:\s*(?:"([^"'\n]+)"|'([^"'\n]+)')"#)
});
static NAME_CONDITION: LazyLock<Regex> = LazyLock::new(|| {
    rx(r#""code"\s*:\s*111\s*,\s*"indent"\s*:\s*\d+\s*,\s*"parameters"\s*:\s*\[\s*4\s*,\s*\d+\s*,\s*1\s*,"#)
});
static COMMA_SPACE: LazyLock<Regex> = LazyLock::new(|| rx(r",\s+"));

fn step<'a>(node: &'a Value, key: &Value) -> Option<&'a Value> {
    match (node, key) {
        (Value::Array(a), Value::Number(n)) => a.get(n.as_u64()? as usize),
        (Value::Object(m), Value::String(k)) => m.get(k),
        _ => None,
    }
}

fn step_mut<'a>(node: &'a mut Value, key: &Value) -> Option<&'a mut Value> {
    match (node, key) {
        (Value::Array(a), Value::Number(n)) => a.get_mut(n.as_u64()? as usize),
        (Value::Object(m), Value::String(k)) => m.get_mut(k),
        _ => None,
    }
}

fn is_json_key(k: &Value) -> bool {
    k.as_str() == Some("@json")
}

/// apply.get_nested; None where Python raises an error.
pub fn get_nested(node: &Value, path: &[Value]) -> Option<Value> {
    let mut cur = Cow::Borrowed(node);
    for key in path {
        if is_json_key(key) {
            let decoded = pyjson::loads(cur.as_str()?).ok()?;
            cur = Cow::Owned(decoded);
        } else {
            cur = match cur {
                Cow::Borrowed(v) => Cow::Borrowed(step(v, key)?),
                Cow::Owned(v) => Cow::Owned(step(&v, key)?.clone()),
            };
        }
    }
    Some(cur.into_owned())
}

/// The value at a path without "@json" in it.
pub fn get_ref<'a>(node: &'a Value, path: &[Value]) -> Option<&'a Value> {
    path.iter().try_fold(node, |n, k| step(n, k))
}

fn get_mut<'a>(node: &'a mut Value, path: &[Value]) -> Option<&'a mut Value> {
    path.iter().try_fold(node, |n, k| step_mut(n, k))
}

/// apply.set_nested
fn set_nested(node: &mut Value, path: &[Value], value: Value) -> Result<(), String> {
    let Some((key, rest)) = path.split_first() else {
        *node = value;
        return Ok(());
    };
    if is_json_key(key) {
        let mut decoded = pyjson::loads(node.as_str().ok_or_else(py)?).map_err(|_| py())?;
        set_nested(&mut decoded, rest, value)?;
        *node = Value::String(pyjson::dumps_compact(&decoded));
        return Ok(());
    }
    set_nested(step_mut(node, key).ok_or_else(py)?, rest, value)
}

/// apply_json_edit: one reviewed gameplay change in a JSON data file or plugins.js; refused when the current value isn't
/// the one recorded. The file is replaced, never written into.
pub fn apply_json_edit(file: &Path, locator: &[Value], before: &Value, after: Value) -> Result<(), String> {
    let plugins = file.file_name().is_some_and(|n| n == "plugins.js");
    let mut obj =
        if plugins { Value::Array(super::rmgame::load_plugins(file)?) } else { super::rmgame::read_json(file)? };
    let cur = get_nested(&obj, locator);
    if cur.as_ref() != Some(before) {
        return Err(format!(
            "expected {} at {}, found {}",
            crate::pystr::repr_value(before),
            crate::pystr::repr_value(&Value::Array(locator.to_vec())),
            cur.as_ref().map_or("nothing".to_string(), crate::pystr::repr_value)
        ));
    }
    set_nested(&mut obj, locator, after)?;
    let new = if plugins {
        let text = super::rmgame::read_text(file)?;
        super::rmgame::dump_plugins(&text, obj.as_array().ok_or_else(py)?)?
    } else {
        pyjson::dumps_compact(&obj)
    };
    crate::project::inplace::replace_bytes(file, new.as_bytes())
}

/// `Metrics::run` gives a measurer: the game's font and rm_measurer's width for each message code.
pub struct Metrics {
    pub font: Font,
    /// actor id → name, and "currency"
    pub names: HashMap<String, String>,
}

impl Metrics {
    fn code_width(&self, code: &str) -> f64 {
        let c = code.to_uppercase();
        let inner = |head: &str| -> Option<&str> { c.strip_prefix(head)?.strip_suffix(']') };
        let digits = |s: &str| !s.is_empty() && s.chars().all(|x| x.is_numeric());
        if inner("\\I[").is_some_and(digits) {
            return 36.0;
        }
        if inner("\\V[").is_some() {
            return self.font.text_width("0000");
        }
        for head in ["\\N[", "\\P["] {
            if let Some(n) = inner(head).filter(|n| digits(n)) {
                return self.font.text_width(self.names.get(n).map_or("Adventurer", String::as_str));
            }
        }
        if c == "\\G" {
            return self.font.text_width(self.names.get("currency").map_or("G", String::as_str));
        }
        if c == "\\\\" {
            return self.font.text_width("\\");
        }
        0.0
    }

    pub fn run<R>(&self, f: impl FnOnce(&Measurer) -> R) -> R {
        let tw = |s: &str| self.font.text_width(s);
        let cw = |c: &str| self.code_width(c);
        f(&Measurer { codes: text::grammar_re("rpgmaker"), text_width: &tw, code_width: &cw })
    }
}

/// Message window text width → the width English messages are wrapped to. Games often draw their own message box, so
/// the box can be much narrower than the window computed; the original lines show where it really ends: wrap no wider
/// than nearly all of them (the 99.9th percentile ignores the odd line that runs over).
pub fn message_widths(units: &[TextUnit], m: &Measurer) -> HashMap<i64, f64> {
    let mut lines: IndexMap<i64, Vec<f64>> = IndexMap::new();
    for u in units {
        if u.kind == "message"
            && u.classification != "internal"
            && let Some(w) = u.max_width.filter(|w| *w != 0)
        {
            lines.entry(w).or_default().extend(u.source.split('\n').map(|x| m.width(x)).filter(|x| *x > 0.0));
        }
    }
    let mut slack: IndexMap<i64, f64> = IndexMap::new();
    for (w, ws) in &lines {
        if ws.len() >= SOURCE_WIDTH_LINES {
            let mut sorted = ws.clone();
            sorted.sort_by(f64::total_cmp);
            slack.insert(*w, *w as f64 - sorted[(ws.len() as f64 * 0.999) as usize]);
        }
    }
    if slack.is_empty() {
        return HashMap::new();
    }
    // with or without a face both end at the box's right edge: a variant with too few lines shares the other's slack
    let mut common = None;
    for (w, s) in &slack {
        if common.is_none_or(|(n, _)| lines[w].len() > n) {
            common = Some((lines[w].len(), *s));
        }
    }
    let common = common.map_or(0.0, |c| c.1);
    lines
        .keys()
        .map(|w| {
            let f = *w as f64;
            (*w, f64::max(f - f64::max(0.0, slack.get(w).copied().unwrap_or(common)), f * SOURCE_WIDTH_FLOOR))
        })
        .collect()
}

/// A translated speaker name as it may stand inside \n<…>: one line, no angle brackets.
fn clean_box_name(text: &str) -> String {
    let words: Vec<&str> = text.split(is_space).filter(|w| !w.is_empty()).collect();
    let joined = words.join(" ").replace('<', "‹").replace('>', "›");
    pystr::strip(&joined).to_string()
}

/// A plugin literal that names an actor (refs {"follow": actor name uid}) is written as that actor's English name, so
/// the plugin's lookups by name keep working once the name is translated.
fn follow_translations(units: &[TextUnit], tr: &HashMap<String, String>) -> HashMap<String, String> {
    let mut out = tr.clone();
    for u in units {
        let target =
            u.refs.as_array().into_iter().flatten().find_map(|r| r.get("follow").filter(|f| crate::library::truthy(f)));
        if let Some(t) = target.and_then(Value::as_str)
            && let Some(en) = tr.get(t).map(|s| pystr::strip(s)).filter(|s| !s.is_empty())
            && !tr.contains_key(&u.uid)
        {
            out.insert(u.uid.clone(), en.to_string());
        }
    }
    out
}

fn write_file(path: &Path, data: &[u8]) -> Result<(), String> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).map_err(|_| py())?;
    }
    std::fs::write(path, data).map_err(|_| py())
}

/// What writing one file gives.
#[derive(Default)]
struct FileOut {
    role: Option<&'static str>,
    issues: Vec<Issue>,
    skipped: Vec<(String, String)>,
}

fn lit_start(u: &TextUnit) -> i64 {
    u.locator.pointer("/lit/0").and_then(Value::as_i64).unwrap_or(0)
}

fn span_start(u: &TextUnit) -> i64 {
    u.locator.pointer("/span/0").and_then(Value::as_i64).unwrap_or(0)
}

pub struct Applier<'a> {
    pub info: &'a GameInfo,
    pub base_tree: &'a Path,
    pub source_game: &'a Path,
    pub work_tree: &'a Path,
    pub engine: &'a Map<String, Value>,
    pub metrics: Metrics,
    pub tr: HashMap<String, String>,
    pub units: &'a [TextUnit],
    widths: HashMap<i64, f64>,
    name_boxes: HashMap<String, String>,
    actors: HashMap<i64, (String, String)>,
}

fn option_int(engine: &Map<String, Value>, key: &str) -> i64 {
    engine.get(key).and_then(Value::as_i64).unwrap_or(0)
}

/// Whether the typed-answer quizzes are passed (on by default; see skip_typed_answers).
pub fn quiz_bypass(engine: &Map<String, Value>) -> bool {
    engine.get("quiz_bypass").is_none_or(crate::library::truthy)
}

/// A quiz that asks for a name to be typed and compares it with a Japanese answer (303 name input, then 111 [4, actor, 1,
/// "ほのお"]) can't be answered in English. The input window is dropped and the first answer check always passes, so
/// the quiz is passed whatever is typed. Nothing else in the event list changes.
fn skip_typed_answers(node: &mut Value) {
    match node {
        Value::Object(m) => m.values_mut().for_each(skip_typed_answers),
        Value::Array(list) => {
            let code = |c: &Value| c.get("code").and_then(Value::as_i64);
            let mut asking: Option<(usize, i64)> = None; // where the name was asked for, and whose
            let mut dropped = Vec::new();
            for (i, item) in list.iter_mut().enumerate() {
                if code(item) == Some(303) {
                    asking = item.pointer("/parameters/0").and_then(Value::as_i64).filter(|a| *a > 0).map(|a| (i, a));
                } else if let Some((at, actor)) = asking
                    && code(item) == Some(111)
                    && let Some(p) = item.get_mut("parameters").and_then(Value::as_array_mut)
                    && p.len() > 3
                    && p[0].as_i64() == Some(4)
                    && p[1].as_i64() == Some(actor)
                    && p[2].as_i64() == Some(1)
                    && p[3].as_str().is_some_and(is_japanese_text)
                {
                    *p = vec![json!(12), json!("true")];
                    dropped.push(at);
                }
            }
            for at in dropped {
                let indent = list[at].get("indent").cloned().unwrap_or(json!(0));
                list[at] = json!({"code": 108, "indent": indent, "parameters": [QUIZ_MARK]});
            }
            list.iter_mut().for_each(skip_typed_answers);
        }
        _ => {}
    }
}

/// The comment that stands where a quiz's name input was.
pub const QUIZ_MARK: &str = "GameTL: typed answer accepted without typing";

/// Whether `work` is what skip_typed_answers made of the baseline command `base` (the checker accepts exactly these).
pub fn is_quiz_edit(base: &Value, work: &Value) -> bool {
    let code = |c: &Value| c.get("code").and_then(Value::as_i64);
    match (code(base), code(work)) {
        (Some(303), Some(108)) => work.pointer("/parameters/0").and_then(Value::as_str) == Some(QUIZ_MARK),
        (Some(111), Some(111)) => {
            base.pointer("/parameters/0").and_then(Value::as_i64) == Some(4)
                && base.pointer("/parameters/3").and_then(Value::as_str).is_some_and(is_japanese_text)
                && work.get("parameters") == Some(&json!([12, "true"]))
        }
        _ => false,
    }
}

fn is_japanese_text(s: &str) -> bool {
    s.chars().any(is_japanese)
}

/// Whether a Game Option is on (auto_fit by default).
pub fn auto_fit(engine: &Map<String, Value>) -> bool {
    engine.get("auto_fit").is_none_or(crate::library::truthy)
}

/// The game's font file, when it has one: its name comes from the game's settings.
pub fn font_path(source_game: &Path, info: &GameInfo) -> Option<PathBuf> {
    let p = source_game.join(&info.prefix).join(&info.font_file);
    p.is_file().then_some(p)
}

pub fn font_size(engine: &Map<String, Value>, info: &GameInfo) -> i64 {
    match option_int(engine, "font_size") {
        0 => info.font_size,
        n => n,
    }
}

impl<'a> Applier<'a> {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        info: &'a GameInfo,
        base_tree: &'a Path,
        source_game: &'a Path,
        work_tree: &'a Path,
        engine: &'a Map<String, Value>,
        units: &'a [TextUnit],
        tr: &HashMap<String, String>,
    ) -> Result<Applier<'a>, String> {
        let tr = follow_translations(units, tr);
        let root = base_tree.join(&info.prefix);
        let actors_rel = format!("{}data/Actors.json", info.prefix);
        let mut names = HashMap::new();
        let mut actors = HashMap::new();
        let actors_json = root.join("data").join("Actors.json");
        if actors_json.is_file() {
            for (i, row) in read_json(&actors_json)?.as_array().into_iter().flatten().enumerate() {
                if !crate::library::truthy(row) {
                    continue;
                }
                let translated = tr.get(&format!("{actors_rel}#{i}/name"));
                let name = row.get("name").map_or(String::new(), str_value);
                names.insert(i.to_string(), translated.cloned().unwrap_or_else(|| name.clone()));
                if row.get("name").is_some_and(crate::library::truthy) {
                    actors.insert(i as i64, (name.clone(), translated.cloned().unwrap_or(name)));
                }
            }
        }
        let currency = tr
            .get(&format!("{}data/System.json#currencyUnit", info.prefix))
            .cloned()
            .unwrap_or_else(|| info.system.get("currencyUnit").map_or("G".to_string(), str_value));
        names.insert("currency".to_string(), currency);
        let font = Font::load(font_path(source_game, info).as_deref(), font_size(engine, info))?;
        let metrics = Metrics { font, names };
        let widths = if option_int(engine, "message_width_override") != 0 {
            HashMap::new()
        } else {
            metrics.run(|m| message_widths(units, m))
        };
        Ok(Applier {
            info,
            base_tree,
            source_game,
            work_tree,
            engine,
            metrics,
            tr,
            units,
            widths,
            name_boxes: HashMap::new(),
            actors,
        })
    }

    pub fn run(mut self) -> Result<ApplyResult, String> {
        let pre = self.info.prefix.clone();
        let mut by_file: BTreeMap<String, Vec<&TextUnit>> = BTreeMap::new();
        let units = self.units;
        for u in units {
            if self.tr.contains_key(&u.uid) {
                by_file.entry(u.file.clone()).or_default().push(u);
            }
        }
        // name box names are translated once and written into every \n<Name> code
        for u in by_file.remove(NAMEBOX_FILE).unwrap_or_default() {
            let name = u.locator.get("namebox").and_then(Value::as_str).ok_or_else(py)?;
            let en = clean_box_name(&self.tr[&u.uid]);
            if !en.is_empty() && en != name {
                self.name_boxes.insert(name.to_string(), en);
            }
        }
        let data = self.base_tree.join(&pre).join("data");
        if !self.name_boxes.is_empty() {
            let needles: Vec<String> = self.name_boxes.keys().map(|k| format!("<{k}>")).collect();
            for f in rmgame::glob(&data, "json") {
                let rel = format!("{pre}data/{}", file_name(&f));
                if !by_file.contains_key(&rel)
                    && read_text_lossy(&f).is_some_and(|t| needles.iter().any(|n| t.contains(n.as_str())))
                {
                    by_file.insert(rel, Vec::new());
                }
            }
        }
        // files with no translated text still need rewriting when they compare against a renamed actor
        if self.actors.values().any(|(old, new)| old != new) {
            for f in rmgame::glob(&data, "json") {
                let rel = format!("{pre}data/{}", file_name(&f));
                if !by_file.contains_key(&rel) && read_text_lossy(&f).is_some_and(|t| NAME_CONDITION.is_match(&t)) {
                    by_file.insert(rel, Vec::new());
                }
            }
        }
        let files: Vec<(String, Vec<&TextUnit>)> = by_file.into_iter().collect();
        let written = side_by_side(&files, cores(), |(rel, us)| self.apply_file(rel, us));
        let mut res = ApplyResult::default();
        for ((rel, _), out) in files.iter().zip(written) {
            let out = out?;
            if let Some(role) = out.role {
                res.changed.push((rel.clone(), role.to_string()));
            }
            res.issues.extend(out.issues);
            res.skipped.extend(out.skipped);
        }
        self.presentation(&mut res)?;
        if self.metrics.font.failed() {
            return Err(py());
        }
        Ok(res)
    }

    fn apply_file(&self, rel: &str, units: &[&TextUnit]) -> Result<FileOut, String> {
        let src = self.base_tree.join(rel);
        let low = rel.to_lowercase();
        let mut out = FileOut::default();
        let data: Vec<u8>;
        let role;
        if low.ends_with("js/plugins.js") {
            data = self.apply_plugins_js(&src, units, &mut out)?;
            role = "runtime";
        } else if low.ends_with(".json") && format!("/{low}").contains("/data/") {
            let Some(d) = self.apply_data_json(&src, units, &mut out)? else { return Ok(out) };
            data = d;
            role = "data";
        } else if low.ends_with(".js") {
            let raw = std::fs::read(&src).map_err(|_| py())?;
            let mut text = jsscan::decode_source(&raw)?;
            self.replace_literals(&mut text, units, &mut out)?;
            let mut bytes = if raw.starts_with(b"\xef\xbb\xbf") { b"\xef\xbb\xbf".to_vec() } else { Vec::new() };
            bytes.extend(jsscan::encode_source(&text));
            data = bytes;
            role = "js";
        } else if low.ends_with("package.json") {
            let mut obj = read_json(&src)?;
            for u in units {
                set_nested(&mut obj, u.locator.as_array().ok_or_else(py)?, Value::String(self.tr[&u.uid].clone()))?;
            }
            data = format!("{}\n", pyjson::dumps_indent(&obj, 2, false)).into_bytes();
            role = "metadata";
        } else if low.ends_with(".txt") || low.ends_with(".md") {
            data = self.apply_spans(&src, units, false, &mut out, |t| t.to_string())?;
            role = "document";
        } else if low.ends_with(".html") || low.ends_with(".htm") {
            let escape = |t: &str| t.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
            data = self.apply_spans(&src, units, true, &mut out, escape)?;
            role = "document";
        } else if low.ends_with(".csv") {
            // a message file: a quote inside a message is doubled, as the plugins' readers expect
            let cell = |t: &str| t.replace('\r', "").replace('"', "\"\"");
            data = self.apply_spans(&src, units, false, &mut out, cell)?;
            role = "data";
        } else if low.ends_with(".tsv") {
            // one cell stays one cell: a tab or a real line break would shift the plugin's columns and rows
            let cell = |t: &str| t.replace('\t', " ").replace('\r', "").replace('\n', "\\n");
            data = self.apply_spans(&src, units, false, &mut out, cell)?;
            role = "data";
        } else {
            out.issues.push(Issue::new("warning", "apply", format!("no writer for {rel}")).file(rel));
            return Ok(out);
        }
        write_file(&self.work_tree.join(rel), &data)?;
        out.role = Some(role);
        Ok(out)
    }

    fn reflow(&self, u: &TextUnit, text: &str) -> Vec<String> {
        if u.line_policy != "reflow" {
            return text.split('\n').map(String::from).collect();
        }
        let window = self.info.message_width();
        let own = u.max_width.filter(|w| *w != 0).unwrap_or(window);
        let over = option_int(self.engine, "message_width_override");
        let width = if over != 0 && u.kind == "message" {
            (over - (window - own)) as f64
        } else if u.kind == "message" {
            self.widths.get(&own).copied().unwrap_or(own as f64)
        } else {
            own as f64
        };
        self.metrics.run(|m| {
            let lines = wrap(text, m, width);
            if let Some(most) = u.max_lines.filter(|n| *n != 0)
                && lines.len() as i64 > most
                && !matches!(u.kind.as_str(), "message" | "scroll" | "name-line")
                && auto_fit(self.engine)
                // too many lines for the box (e.g. a 2-line help window): fewer, wider lines that auto-fit shrinks
                && let Some(fewer) = wrap_into_lines(text, m, width, most, MIN_FIT)
            {
                return fewer;
            }
            lines
        })
    }

    fn apply_data_json(&self, src: &Path, units: &[&TextUnit], out: &mut FileOut) -> Result<Option<Vec<u8>>, String> {
        let mut obj = read_json(src)?;
        let original = if units.is_empty() { Some(obj.clone()) } else { None };
        let mut blocks = Vec::new();
        let mut leaves = Vec::new();
        let mut scripts: IndexMap<String, Vec<&TextUnit>> = IndexMap::new();
        let mut spans: IndexMap<String, Vec<&TextUnit>> = IndexMap::new();
        for u in units {
            let loc = &u.locator;
            if loc.get("lit").is_some() {
                let key = match loc.get("list") {
                    Some(l) => format!("{}|{}", pyjson::dumps(l, false), loc.get("start").unwrap_or(&Value::Null)),
                    None => pyjson::dumps(loc.get("path").ok_or_else(py)?, false),
                };
                scripts.entry(key).or_default().push(u);
            } else if loc.get("list").is_some() {
                blocks.push(*u);
            } else if loc.get("span").is_some() {
                spans.entry(pyjson::dumps(loc.get("path").ok_or_else(py)?, false)).or_default().push(u);
            } else {
                leaves.push(*u);
            }
        }
        // tag values inside one string: replace right-to-left from the baseline value
        for us in spans.values_mut() {
            let path = us[0].locator.get("path").and_then(Value::as_array).ok_or_else(py)?;
            let current = get_nested(&obj, path).ok_or_else(py)?;
            let mut s: Vec<char> = current.as_str().ok_or_else(py)?.chars().collect();
            us.sort_by_key(|u| std::cmp::Reverse(span_start(u)));
            for u in us.iter() {
                let (a, b) = span_of(u)?;
                let same = s.get(a..b).is_some_and(|x| x.iter().copied().eq(u.source.chars()))
                    || (a <= s.len() && u.source.is_empty() && a >= b);
                if !same {
                    out.skipped.push((u.uid.clone(), "tag span mismatch".into()));
                    continue;
                }
                let t = &self.tr[&u.uid];
                let value = if u.source.contains('\n') { t.clone() } else { t.replace('\n', " ") };
                let value = value.replace('<', "‹").replace('>', "›");
                s.splice(a..b, value.chars());
            }
            set_nested(&mut obj, path, Value::String(s.into_iter().collect()))?;
        }
        let mut touched: Vec<Vec<Value>> = Vec::new();
        for u in &leaves {
            let mut value = self.tr[&u.uid].clone();
            if u.line_policy == "reflow" {
                value = self.reflow(u, &value).join("\n");
            }
            let path = match &u.locator {
                Value::Array(p) => p,
                other => {
                    if let Some(prefix) = other.get("prefix").and_then(Value::as_str) {
                        // MV plugin command: keep the keyword, rebuild the line
                        value = value.replace('\n', " ");
                        if u.source.contains(',') && !u.source.contains(", ") {
                            value = COMMA_SPACE.replace_all(&value, ",").into_owned(); // lists split on ","
                        }
                        if other.get("single_arg").is_some_and(crate::library::truthy) {
                            value = value.replace(' ', "\u{a0}"); // MV splits args on ASCII spaces; keep one argument
                        }
                        value = format!("{prefix}{value}");
                    }
                    other.get("path").and_then(Value::as_array).ok_or_else(py)?
                }
            };
            set_nested(&mut obj, path, Value::String(value))?;
            if u.kind == "choice" {
                let list = path[..path.len().saturating_sub(4)].to_vec();
                if !touched.contains(&list) {
                    touched.push(list);
                }
            }
        }
        // script literals: rewrite inside the script string(s) keeping line count
        for us in scripts.values() {
            let first = &us[0].locator;
            if let Some(list) = first.get("list").and_then(Value::as_array) {
                let start = first.get("start").and_then(Value::as_u64).ok_or_else(py)? as usize;
                let count = first.get("count").and_then(Value::as_u64).ok_or_else(py)? as usize;
                let lst = get_mut(&mut obj, list).and_then(Value::as_array_mut).ok_or_else(py)?;
                let mut lines = Vec::with_capacity(count);
                for k in start..start + count {
                    lines.push(str_value(lst.get(k).and_then(|c| c.pointer("/parameters/0")).ok_or_else(py)?));
                }
                let mut script: Vec<char> = lines.join("\n").chars().collect();
                self.replace_literals(&mut script, us, out)?;
                let new: String = script.into_iter().collect();
                let new_lines: Vec<&str> = new.split('\n').collect();
                if new_lines.len() != count {
                    out.skipped.push((us[0].uid.clone(), "script line count changed".into()));
                    continue;
                }
                for (k, line) in new_lines.into_iter().enumerate() {
                    *lst[start + k].pointer_mut("/parameters/0").ok_or_else(py)? = Value::String(line.to_string());
                }
            } else {
                let path = first.get("path").and_then(Value::as_array).ok_or_else(py)?;
                let current = get_nested(&obj, path).ok_or_else(py)?;
                let mut script: Vec<char> = current.as_str().ok_or_else(py)?.chars().collect();
                self.replace_literals(&mut script, us, out)?;
                set_nested(&mut obj, path, Value::String(script.into_iter().collect()))?;
            }
        }
        // message/scroll blocks, highest index first per list so earlier indices stay valid
        let start_of = |u: &TextUnit| u.locator.get("start").and_then(Value::as_u64).unwrap_or(0) as usize;
        blocks.sort_by_key(|u| {
            (
                std::cmp::Reverse(pyjson::dumps(u.locator.get("list").unwrap_or(&Value::Null), false)),
                std::cmp::Reverse(start_of(u)),
            )
        });
        for u in blocks {
            let loc = &u.locator;
            let list = loc.get("list").and_then(Value::as_array).ok_or_else(py)?;
            let lst = get_mut(&mut obj, list).and_then(Value::as_array_mut).ok_or_else(py)?;
            let (start, count) = (start_of(u), loc.get("count").and_then(Value::as_u64).ok_or_else(py)? as usize);
            let indent = lst.get(start).ok_or_else(py)?.get("indent").cloned().unwrap_or(json!(0));
            let mut lines = self.reflow(u, &self.tr[&u.uid]);
            if lines.is_empty() {
                lines.push(String::new());
            }
            let code = loc.get("code").cloned().unwrap_or(Value::Null);
            if start + count > lst.len() {
                return Err(py());
            }
            lst.splice(
                start..start + count,
                lines.into_iter().map(|l| json!({"code": code, "indent": indent, "parameters": [l]})),
            );
        }
        for list in &touched {
            sync_choice_branches(get_mut(&mut obj, list).and_then(Value::as_array_mut).ok_or_else(py)?);
        }
        self.sync_actor_name_conditions(&mut obj);
        if quiz_bypass(self.engine) {
            skip_typed_answers(&mut obj);
        }
        if !self.name_boxes.is_empty() {
            self.sync_name_boxes(&mut obj);
        }
        if original.as_ref() == Some(&obj) {
            return Ok(None); // scanned for actor-name conditions, nothing to change
        }
        Ok(Some(pyjson::dumps_compact(&obj).into_bytes()))
    }

    /// Every message line's \n<Name> shows the translated name (translated or not, every line).
    fn sync_name_boxes(&self, node: &mut Value) {
        match node {
            Value::Object(m) => m.values_mut().for_each(|v| self.sync_name_boxes(v)),
            Value::Array(a) => {
                for c in a {
                    if c.get("code").and_then(Value::as_i64) == Some(401)
                        && let Some(p) = c.pointer_mut("/parameters/0")
                        && let Some(s) = p.as_str().filter(|s| s.contains('<'))
                    {
                        let new = NAMEBOX.replace_all(s, |m: &regex::Captures| {
                            format!("{}{}{}", &m[1], self.name_boxes.get(&m[2]).map_or(&m[2], String::as_str), &m[3])
                        });
                        *p = Value::String(new.into_owned());
                    }
                    self.sync_name_boxes(c);
                }
            }
            _ => {}
        }
    }

    /// Conditional branch 'actor N name == X' (111 [4, N, 1, X]) must compare against the translated default name.
    fn sync_actor_name_conditions(&self, node: &mut Value) {
        match node {
            Value::Object(m) => m.values_mut().for_each(|v| self.sync_actor_name_conditions(v)),
            Value::Array(a) => {
                for c in a {
                    if c.get("code").and_then(Value::as_i64) == Some(111)
                        && let Some(p) = c.get_mut("parameters").and_then(Value::as_array_mut)
                        && p.len() > 3
                        && p[0].as_i64() == Some(4)
                        && p[2].as_i64() == Some(1)
                        && let Some((old, new)) = p[1].as_i64().and_then(|n| self.actors.get(&n))
                        && p[3].as_str() == Some(old.as_str())
                    {
                        p[3] = Value::String(new.clone());
                    }
                    self.sync_actor_name_conditions(c);
                }
            }
            _ => {}
        }
    }

    fn replace_literals(&self, src: &mut Vec<char>, units: &[&TextUnit], out: &mut FileOut) -> Result<(), String> {
        let mut sorted: Vec<&&TextUnit> = units.iter().collect();
        sorted.sort_by_key(|u| std::cmp::Reverse(lit_start(u)));
        for u in sorted {
            let lit = u.locator.get("lit").and_then(Value::as_array).ok_or_else(py)?;
            let (s, e) = (
                lit.first().and_then(Value::as_u64).ok_or_else(py)? as usize,
                lit.get(1).and_then(Value::as_u64).ok_or_else(py)? as usize,
            );
            let q = u.locator.get("quote").and_then(Value::as_str).and_then(|q| q.chars().next()).ok_or_else(py)?;
            let (first, last) = (src.get(s).ok_or_else(py)?, src.get(e.wrapping_sub(1)).ok_or_else(py)?);
            if *first != q || *last != q {
                out.skipped.push((u.uid.clone(), "literal position mismatch".into()));
                continue;
            }
            let mut new = vec![q];
            new.extend(jsscan::encode(&self.tr[&u.uid], q).chars());
            new.push(q);
            src.splice(s..e, new);
        }
        Ok(())
    }

    fn apply_plugins_js(&self, src: &Path, units: &[&TextUnit], out: &mut FileOut) -> Result<Vec<u8>, String> {
        let text = read_text(src)?;
        let mut plugins = Value::Array(load_plugins(src)?);
        let mut lits: IndexMap<String, Vec<&TextUnit>> = IndexMap::new();
        for u in units {
            match &u.locator {
                Value::Array(p) => set_nested(&mut plugins, p, Value::String(self.tr[&u.uid].clone()))?,
                loc if loc.get("lit").is_some() => {
                    // strings inside an evaluated setting
                    lits.entry(pyjson::dumps(loc.get("path").ok_or_else(py)?, false)).or_default().push(u);
                }
                _ => return Err(py()),
            }
        }
        for us in lits.values() {
            let path = us[0].locator.get("path").and_then(Value::as_array).ok_or_else(py)?;
            let current = get_nested(&plugins, path).ok_or_else(py)?;
            let mut chars: Vec<char> = current.as_str().ok_or_else(py)?.chars().collect();
            self.replace_literals(&mut chars, us, out)?;
            set_nested(&mut plugins, path, Value::String(chars.into_iter().collect()))?;
        }
        Ok(dump_plugins(&text, plugins.as_array().ok_or_else(py)?)?.into_bytes())
    }

    fn apply_spans(
        &self,
        src: &Path,
        units: &[&TextUnit],
        is_html: bool,
        out: &mut FileOut,
        value_of: impl Fn(&str) -> String,
    ) -> Result<Vec<u8>, String> {
        let loc0 = &units.first().ok_or_else(py)?.locator;
        let enc = loc0.get("encoding").and_then(Value::as_str).unwrap_or("utf-8");
        let bom = loc0.get("bom").is_some_and(crate::library::truthy);
        let raw = std::fs::read(src).map_err(|_| py())?;
        let decoded = match enc {
            "utf-8" => {
                std::str::from_utf8(raw.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&raw)).map_err(|_| py())?.to_string()
            }
            "cp932" => super::kirikiri::cp932(&raw).ok_or_else(py)?,
            _ => return Err(py()),
        };
        let decoded = if is_html { decoded } else { decoded.replace("\r\n", "\n") };
        let mut text: Vec<char> = decoded.chars().collect();
        let mut sorted: Vec<&&TextUnit> = units.iter().collect();
        sorted.sort_by_key(|u| std::cmp::Reverse(span_start(u)));
        for u in sorted {
            let (s, e) = span_of(u)?;
            if s > e || e > text.len() {
                return Err(py());
            }
            text.splice(s..e, value_of(&self.tr[&u.uid]).chars());
        }
        let mut text: String = text.into_iter().collect();
        if !is_html && loc0.get("newline").and_then(Value::as_str) == Some("\r\n") {
            text = text.replace('\n', "\r\n");
        }
        if enc == "cp932" {
            if let Some(bytes) = cp932_encode(&text) {
                return Ok(bytes);
            }
            let name = file_name(src);
            out.issues.push(
                Issue::new(
                    "warning",
                    "encoding",
                    format!("{name}: translation not representable in {enc}; wrote UTF-8 with BOM"),
                )
                .file(&name),
            );
            return Ok([b"\xef\xbb\xbf".as_slice(), text.as_bytes()].concat());
        }
        Ok(if bom { [b"\xef\xbb\xbf".as_slice(), text.as_bytes()].concat() } else { text.into_bytes() })
    }

    fn presentation(&self, res: &mut ApplyResult) -> Result<(), String> {
        let size = option_int(self.engine, "font_size");
        let runtime_wrap = self.engine.get("runtime_wrap").is_some_and(crate::library::truthy);
        let fit = auto_fit(self.engine);
        let names = self.picture_names()?;
        if size == 0 && !runtime_wrap && !fit && names.is_empty() {
            return Ok(());
        }
        let pre = &self.info.prefix;
        let rel_plugin = format!("{pre}js/plugins/{PRESENTATION_PLUGIN}.js");
        let rel_list = format!("{pre}js/plugins.js");
        let bool_text = |b: bool| if b { "true" } else { "false" };
        let names_json: Map<String, Value> = names.into_iter().map(|(k, v)| (k, Value::String(v))).collect();
        let js = PRESENTATION_JS
            .replace("%FONT_SIZE%", &size.to_string())
            .replace("%WRAP%", bool_text(runtime_wrap))
            .replace("%FIT%", bool_text(fit))
            .replace("%MIN_FIT%", "0.55")
            .replace("%PICTURE_NAMES%", &pyjson::dumps(&Value::Object(names_json), false));
        write_file(&self.work_tree.join(&rel_plugin), js.as_bytes())?;
        res.changed.push((rel_plugin, "generated".into()));
        let listing = self.work_tree.join(&rel_list);
        let source = if listing.is_file() { listing.clone() } else { self.base_tree.join(&rel_list) };
        let text = read_text(&source)?;
        let mut plugins = load_plugins(&source)?;
        plugins.retain(|p| p.get("name").and_then(Value::as_str) != Some(PRESENTATION_PLUGIN));
        plugins.push(json!({"name": PRESENTATION_PLUGIN, "status": true,
                            "description": "GameTL Studio: font size, English message wrapping, auto-fit, picture names",
                            "parameters": {}}));
        write_file(&listing, dump_plugins(&text, &plugins)?.as_bytes())?;
        if !res.changed.iter().any(|(r, _)| *r == rel_list) {
            res.changed.push((rel_list, "runtime".into()));
        }
        Ok(())
    }

    /// Pictures a plugin finds by an on-screen name ("Com_" + command name): the English copy asks for Com_Attack. Map
    /// that request to the file the Japanese name led to: a file named with it (Com_攻撃.png) or the file a lookup table
    /// in plugin code gives for it (Com_攻撃: "Com_kougeki"). Requests for files that exist are never redirected.
    fn picture_names(&self) -> Result<IndexMap<String, String>, String> {
        let is_run = |c: char| is_japanese(c) || c == 'ー';
        // short Japanese text → every English it was given
        let mut english: HashMap<String, BTreeSet<String>> = HashMap::new();
        for u in self.units {
            let Some(t) = self.tr.get(&u.uid).filter(|t| !t.is_empty()) else { continue };
            let src = pystr::strip(&u.source);
            let t = pystr::strip(t);
            if !src.is_empty() && src.chars().count() <= 20 && src.chars().all(is_run) && t != src {
                english.entry(src.to_string()).or_default().insert(t.to_string());
            }
        }
        let mut names = IndexMap::new();
        if english.is_empty() {
            return Ok(names);
        }
        let game = self.source_game.join(&self.info.prefix);
        // file name without extension → folders holding it, in the order Path.rglob walks the folders
        let mut pictures: IndexMap<String, Vec<String>> = IndexMap::new();
        let mut stack = vec![(game.join("img"), "img/".to_string())];
        while let Some((dir, rel)) = stack.pop() {
            let Ok(rd) = std::fs::read_dir(&dir) else { continue };
            for e in rd.flatten() {
                let path = e.path();
                let name = e.file_name().to_string_lossy().into_owned();
                let ext = suffix(&name).to_lowercase();
                if matches!(ext.as_str(), ".png" | ".rpgmvp" | ".png_") && path.is_file() {
                    let stem = name[..name.len() - ext.len()].to_string();
                    pictures.entry(stem).or_default().push(rel.clone());
                }
                if path.is_dir() {
                    stack.push((path, format!("{rel}{name}/")));
                }
            }
        }
        let have: HashSet<String> =
            pictures.iter().flat_map(|(stem, folders)| folders.iter().map(move |f| format!("{f}{stem}"))).collect();
        // every English spelling, when each Japanese run was translated
        let variants = |name: &str| -> Vec<String> {
            let mut out = vec![String::new()];
            let (mut pos, mut any) = (0, false);
            let idx: Vec<(usize, char)> = name.char_indices().collect();
            let mut k = 0;
            while k < idx.len() {
                if !is_run(idx[k].1) {
                    k += 1;
                    continue;
                }
                let a = idx[k].0;
                while k < idx.len() && is_run(idx[k].1) {
                    k += 1;
                }
                let b = idx.get(k).map_or(name.len(), |x| x.0);
                let Some(ens) = english.get(&name[a..b]) else { return Vec::new() };
                let gap = &name[pos..a];
                out = out.iter().flat_map(|o| ens.iter().map(move |e| format!("{o}{gap}{e}"))).take(8).collect();
                pos = b;
                any = true;
            }
            if any { out.into_iter().map(|o| format!("{o}{}", &name[pos..])).collect() } else { Vec::new() }
        };
        let mut add = |folder: &str, key: &str, target: &str| {
            for en in variants(key) {
                let k = format!("{folder}{en}");
                if !have.contains(&k) {
                    names.entry(k).or_insert_with(|| target.to_string());
                }
            }
        };
        for (stem, folders) in &pictures {
            for folder in folders {
                add(folder, stem, stem);
            }
        }
        let root = self.base_tree.join(&self.info.prefix);
        for js in rmgame::glob(&root.join("js").join("plugins"), "js") {
            let src: String = jsscan::read_source(&js).map_err(|_| py())?.into_iter().collect();
            if !src.chars().any(is_run) {
                continue;
            }
            for m in KEY_VALUE.captures_iter(&src) {
                let key = m.get(1).or(m.get(2)).or(m.get(3)).map_or("", |x| x.as_str());
                let raw = m.get(4).or(m.get(5)).map_or("", |x| x.as_str());
                let value = raw.rsplit('/').next().unwrap_or(raw);
                let value = if value.to_lowercase().ends_with(".png") { &value[..value.len() - 4] } else { value };
                if key.chars().any(is_run)
                    && let Some(folders) = pictures.get(value)
                {
                    for folder in folders {
                        add(folder, key, value);
                    }
                }
            }
        }
        Ok(names)
    }
}

fn span_of(u: &TextUnit) -> Result<(usize, usize), String> {
    let s = u.locator.get("span").and_then(Value::as_array).ok_or_else(py)?;
    Ok((
        s.first().and_then(Value::as_u64).ok_or_else(py)? as usize,
        s.get(1).and_then(Value::as_u64).ok_or_else(py)? as usize,
    ))
}

/// Keep 402 branch labels identical to their 102 choice text (branch index is params[0]).
fn sync_choice_branches(lst: &mut [Value]) {
    let indent_of = |c: &Value| c.get("indent").and_then(Value::as_i64).unwrap_or(0);
    let code_of = |c: &Value| c.get("code").and_then(Value::as_i64);
    for i in 0..lst.len() {
        if code_of(&lst[i]) != Some(102) {
            continue;
        }
        let Some(choices) = lst[i].pointer("/parameters/0").and_then(Value::as_array).cloned() else { continue };
        let indent = indent_of(&lst[i]);
        for c in lst.iter_mut().skip(i + 1) {
            if indent_of(c) == indent && code_of(c) == Some(404) {
                break;
            }
            if indent_of(c) == indent && code_of(c) == Some(402) {
                let idx = c.pointer("/parameters/0").and_then(Value::as_u64).map(|n| n as usize);
                if let Some(label) = idx.and_then(|n| choices.get(n))
                    && let Some(slot) = c.pointer_mut("/parameters/1")
                {
                    *slot = label.clone();
                }
            }
        }
    }
}

/// `text.encode("cp932")`; None when a character doesn't exist there.
fn cp932_encode(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len());
    for c in text.chars() {
        out.extend(super::cp932_fixed::cp932_char(c)?);
    }
    Some(out)
}

#[cfg(test)]
mod quiz_tests {
    use super::*;

    #[test]
    fn typed_japanese_answers_are_passed_and_other_checks_are_left() {
        let mut ev = json!({"list": [
            {"code": 401, "indent": 0, "parameters": ["Type the answer"]},
            {"code": 303, "indent": 0, "parameters": [8, 8]},
            {"code": 111, "indent": 0, "parameters": [4, 8, 1, "ほのお"]},
            {"code": 119, "indent": 1, "parameters": ["Jump"]},
            {"code": 0, "indent": 1, "parameters": []},
            {"code": 412, "indent": 0, "parameters": []},
            {"code": 111, "indent": 0, "parameters": [4, 1, 1, "Night"]},
            {"code": 0, "indent": 0, "parameters": []}
        ]});
        skip_typed_answers(&mut ev);
        let l = &ev["list"];
        assert_eq!(l[1]["code"], 108); // no input window
        assert_eq!(l[2]["parameters"], json!([12, "true"])); // the Japanese answer passes
        assert_eq!(l[6]["parameters"], json!([4, 1, 1, "Night"])); // another actor's check stays
        // a name input with no Japanese answer check is left alone
        let mut plain = json!({"list": [{"code": 303, "indent": 0, "parameters": [1, 8]}, {"code": 0, "indent": 0, "parameters": []}]});
        skip_typed_answers(&mut plain);
        assert_eq!(plain["list"][0]["code"], 303);
    }
}
