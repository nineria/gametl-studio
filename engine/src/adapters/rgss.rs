//! RPG Maker XP / VX / VX Ace (gametl/adapters/rgss/__init__.py, images.inventory_images): text in maps, common
//! events, troops and the database, in Ruby Marshal data files (`.rxdata` / `.rvdata` / `.rvdata2`).
//! A "Show Text" command (101) and its line commands (401) are one unit; the English is wrapped to the message box and
//! runs over into extra lines and, past four lines, into another message with the same face.
use super::marshal::{self, Doc, Node, V};
use super::{ApplyResult, GameType, Opts, rel_stem, rgssad, where_key};
use crate::project::model::{Issue, Report, TextUnit, preview, scope};
use crate::text::wrap::{Measurer, wrap};
use crate::text::{check_final, has_japanese, has_japanese_prose};
use fancy_regex::Regex as FRegex;
use indexmap::IndexMap;
use regex::Regex;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::path::Path;
use std::sync::LazyLock;

const GRAMMAR: &str = "rpgmaker";
const FONT: f64 = 24.0;
const DATABASE: &[(&str, &[&str])] = &[
    ("Actors", &["name", "nickname", "description"]),
    ("Classes", &["name"]),
    ("Skills", &["name", "description", "message1", "message2"]),
    ("Items", &["name", "description"]),
    ("Weapons", &["name", "description"]),
    ("Armors", &["name", "description"]),
    ("Enemies", &["name"]),
    ("States", &["name", "message1", "message2", "message3", "message4"]),
];
const LISTS: &[&str] = &["CommonEvents", "Troops"];
const SYSTEM_TEXT: &[&str] = &[
    "@game_title",
    "@currency_unit",
    "@elements",
    "@skill_types",
    "@weapon_types",
    "@armor_types",
    "@terms",
    "@words",
];
const MAX_LINES: usize = 4;
const SOURCE_LINES: usize = 200;
const AUDIO: &[&str] = &["RPG::AudioFile", "RPG::BGM", "RPG::BGS", "RPG::ME", "RPG::SE"];
static BRACKET_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^【[^】\n]{1,16}】$").unwrap());
static SHORT_NAME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[^\s「『（(【\n。、！？!?…”“]{0,9}[^\s「『（(【\n。、！？!?…”“はがをにのともでへや]$").unwrap()
});
static SPEECH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*[「『（(]").unwrap());
static MAP_FILE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^Data/Map\d+\.(rxdata|rvdata2?)$").unwrap());
static CODES: LazyLock<FRegex> =
    LazyLock::new(|| crate::text::re(crate::text::GRAMMARS["rpgmaker"].as_deref().expect("rpgmaker codes")));

/// RPG Maker's default fonts are fixed-cell Japanese fonts: half-width characters take half a cell.
fn cell_width(s: &str) -> f64 {
    s.chars().map(|c| FONT * if crate::text::eaw::is_wide(c) { 1.0 } else { 0.5 }).sum()
}

fn measurer() -> Measurer<'static> {
    Measurer { codes: Some(&CODES), text_width: &cell_width, code_width: &crate::text::wrap::no_width }
}

fn is_text(t: &str) -> bool {
    has_japanese_prose(t, GRAMMAR, &[])
}

fn strip_codes(s: &str) -> String {
    CODES.replace_all(s, "").into_owned()
}

fn is_speaker(first: &str, second: &str) -> bool {
    let plain = crate::pystr::strip(&strip_codes(first)).to_string();
    let second = strip_codes(second);
    !plain.is_empty() && (BRACKET_NAME.is_match(&plain) || (SHORT_NAME.is_match(&plain) && SPEECH.is_match(&second)))
}

fn ext_of(det: &Value) -> String {
    det.pointer("/details/ext").and_then(Value::as_str).unwrap_or(".rvdata2").to_string()
}

fn version(det: &Value) -> i64 {
    det.pointer("/details/rgss").and_then(Value::as_i64).unwrap_or(3)
}

/// The data files of a game folder (or the untouched copy): database, lists, System, MapInfos, Scripts, then maps.
fn data_names(dir: &Path, det: &Value) -> Vec<String> {
    let ext = ext_of(det);
    let mut names: Vec<String> = DATABASE
        .iter()
        .map(|(n, _)| *n)
        .chain(LISTS.iter().copied())
        .collect::<Vec<_>>()
        .into_iter()
        .chain(["System", "MapInfos", "Scripts"])
        .map(|n| format!("Data/{n}{ext}"))
        .collect();
    let mut found: Vec<String> = Vec::new();
    let has_archive = det.pointer("/details/archive").and_then(Value::as_str).is_some_and(|a| !a.is_empty());
    if has_archive && let Some(a) = rgssad::find(dir) {
        found.extend(rgssad::names(&a).unwrap_or_default().into_iter().filter(|n| n.to_lowercase().ends_with(&ext)));
    }
    let loose = dir.join("Data");
    for e in std::fs::read_dir(&loose).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let matches =
            if cfg!(windows) { name.to_lowercase().ends_with(&ext.to_lowercase()) } else { name.ends_with(&ext) };
        if e.path().is_file() && matches {
            let rel = format!("Data/{name}");
            if !found.contains(&rel) {
                found.push(rel);
            }
        }
    }
    let mut maps: Vec<String> = found
        .iter()
        .filter(|n| MAP_FILE.is_match(n) && n.to_lowercase().ends_with(&ext.to_lowercase()))
        .cloned()
        .collect();
    maps.sort();
    maps.dedup();
    names.retain(|n| found.contains(n));
    names.extend(maps);
    names
}

fn load(base: &Path, rel: &str) -> Result<Doc, String> {
    marshal::loads(&std::fs::read(base.join(rel)).map_err(|e| e.to_string())?)
}

/// (path, command list) for every event command list in a data file.
fn lists(doc: &Doc, rel: &str) -> Vec<(Vec<Value>, V)> {
    let st = rel_stem(rel);
    let mut out = Vec::new();
    let key = |v: &V| match v {
        V::Int(i) => Value::from(*i),
        V::Sym(s) => Value::from(String::from_utf8_lossy(s).into_owned()),
        other => Value::from(format!("{other:?}")),
    };
    if st.starts_with("Map") {
        let Some(V::Ref(h)) = doc.get(&doc.root, "events") else { return out };
        let Node::Hash { pairs, .. } = &doc.nodes[h] else { return out };
        for (k, ev) in pairs {
            let pages = doc.get(ev, "pages").and_then(|p| doc.items(&p).map(<[V]>::to_vec)).unwrap_or_default();
            for (pi, page) in pages.iter().enumerate() {
                let lst = doc.get(page, "list").unwrap_or(V::Nil);
                out.push((vec![json!("events"), key(k), json!("pages"), json!(pi)], lst));
            }
        }
    } else if st == "CommonEvents" {
        for (i, ce) in doc.items(&doc.root).unwrap_or(&[]).iter().enumerate() {
            if doc.is_object(ce) {
                out.push((vec![json!(i)], doc.get(ce, "list").unwrap_or(V::Nil)));
            }
        }
    } else if st == "Troops" {
        for (i, tr) in doc.items(&doc.root).unwrap_or(&[]).iter().enumerate() {
            if doc.is_object(tr) {
                let pages = doc.get(tr, "pages").and_then(|p| doc.items(&p).map(<[V]>::to_vec)).unwrap_or_default();
                for (pi, page) in pages.iter().enumerate() {
                    out.push((vec![json!(i), json!("pages"), json!(pi)], doc.get(page, "list").unwrap_or(V::Nil)));
                }
            }
        }
    }
    out
}

/// recover_translations, one line: what a patched file holds at this line's place. Messages aren't read back, as their
/// line count can change.
fn written_text(doc: &Doc, lists: &[(Vec<Value>, V)], u: &TextUnit) -> Option<String> {
    let w = u.locator.get("where")?.as_array()?;
    let index = |at: usize| w.get(at).and_then(Value::as_u64).map(|n| n as usize);
    let found = if let Some(cut) = w.iter().position(|k| k.as_str() == Some("list")) {
        let (_, list) = lists.iter().find(|(place, _)| place.as_slice() == &w[..cut])?;
        let cmd = doc.items(list)?.get(index(cut + 1)?)?.clone();
        let params = doc.get(&cmd, "parameters")?;
        let params = doc.items(&params)?;
        if u.kind == "choice" {
            doc.items(params.first()?)?.get(index(cut + 3)?)?.clone()
        } else {
            params.get(1)?.clone()
        }
    } else {
        let st = rel_stem(&u.file);
        if DATABASE.iter().any(|(n, _)| *n == st) {
            let entry = doc.items(&doc.root)?.get(index(0)?)?.clone();
            doc.get(&entry, w.get(1)?.as_str()?)?
        } else if st.starts_with("Map") {
            doc.get(&doc.root, "display_name")?
        } else {
            return None;
        }
    };
    text(doc, &Some(found))
}

fn text(doc: &Doc, v: &Option<V>) -> Option<String> {
    v.as_ref().and_then(|v| doc.text(v)).and_then(|r| r.ok())
}

/// The first parameter's text of a command ("" when it has none).
fn first_param(doc: &Doc, cmd: &V) -> String {
    let params = doc.get(cmd, "parameters");
    let first = params.as_ref().and_then(|p| doc.items(p)).and_then(|it| it.first().cloned());
    text(doc, &first).unwrap_or_default()
}

fn code_of(doc: &Doc, cmd: &V) -> Option<i64> {
    match doc.get(cmd, "code") {
        Some(V::Int(c)) => Some(c),
        _ => None,
    }
}

struct Units<'a> {
    units: Vec<TextUnit>,
    widths: [Vec<f64>; 2],
    m: Measurer<'a>,
}

impl Units<'_> {
    #[allow(clippy::too_many_arguments)]
    fn add(
        &mut self,
        rel: &str,
        w: &[Value],
        sc: &str,
        kind: &str,
        source: String,
        policy: &str,
        ctx: String,
        part: Option<&str>,
        extra: Option<Map<String, Value>>,
    ) {
        let mut uid = format!("{rel}#{}", where_key(w));
        if let Some(p) = part {
            uid.push_str(&format!("#{p}"));
        }
        let mut loc = Map::new();
        loc.insert("where".into(), Value::from(w.to_vec()));
        loc.insert("part".into(), part.map_or(Value::Null, Value::from));
        for (k, v) in extra.unwrap_or_default() {
            loc.insert(k, v);
        }
        let mut u = TextUnit::new(uid, sc, kind, rel, Value::Object(loc), source);
        u.context = ctx;
        u.grammar = GRAMMAR.into();
        u.line_policy = policy.into();
        u.order = self.units.len() as i64;
        self.units.push(u);
    }

    fn list_units(&mut self, doc: &Doc, rel: &str, st: &str, path: &[Value], lst: &V, v: i64) {
        let Some(cmds) = doc.items(lst) else { return };
        let place = format!(
            "{st} {}",
            path.iter().map(|x| x.as_str().map_or_else(|| x.to_string(), String::from)).collect::<Vec<_>>().join(" ")
        );
        let at = |i: usize| -> Vec<Value> {
            let mut w = path.to_vec();
            w.push(json!("list"));
            w.push(json!(i));
            w
        };
        let mut i = 0;
        while i < cmds.len() {
            let cmd = &cmds[i];
            let code = code_of(doc, cmd);
            let params: Vec<V> =
                doc.get(cmd, "parameters").and_then(|p| doc.items(&p).map(<[V]>::to_vec)).unwrap_or_default();
            if code == Some(101) {
                let mut lines_at = if v == 1 { vec![i] } else { Vec::new() }; // XP: the first line is in the 101 itself
                let mut j = i + 1;
                while j < cmds.len() && code_of(doc, &cmds[j]) == Some(401) {
                    lines_at.push(j);
                    j += 1;
                }
                let lines: Vec<String> = lines_at.iter().map(|&k| first_param(doc, &cmds[k])).collect();
                let face =
                    v > 1 && !params.is_empty() && text(doc, &Some(params[0].clone())).is_some_and(|t| !t.is_empty());
                let joined = lines.join("\n");
                for x in &lines {
                    self.widths[face as usize].push(self.m.width(x));
                }
                if is_text(&joined) {
                    let w = at(i);
                    let mut extra = Map::new();
                    extra.insert("lines".into(), json!(lines_at.len()));
                    extra.insert("face".into(), json!(face));
                    if lines.len() > 1
                        && has_japanese(&lines[0])
                        && is_speaker(crate::pystr::strip(&lines[0]), &lines[1])
                    {
                        self.add(
                            rel,
                            &w,
                            scope::DIALOGUE,
                            "speaker",
                            crate::pystr::strip(&lines[0]).to_string(),
                            "single",
                            format!("{place} (speaker name)"),
                            Some("name"),
                            Some(extra.clone()),
                        );
                        self.add(
                            rel,
                            &w,
                            scope::DIALOGUE,
                            "message",
                            lines[1..].join("\n"),
                            "reflow",
                            place.clone(),
                            Some("body"),
                            Some(extra),
                        );
                    } else {
                        self.add(
                            rel,
                            &w,
                            scope::DIALOGUE,
                            "message",
                            joined,
                            "reflow",
                            place.clone(),
                            None,
                            Some(extra),
                        );
                    }
                }
                i = j;
                continue;
            }
            if code == Some(102) && !params.is_empty() {
                if let Some(choices) = doc.items(&params[0]) {
                    for (ci, ch) in choices.iter().enumerate() {
                        if let Some(t) = text(doc, &Some(ch.clone())).filter(|t| !t.is_empty() && is_text(t)) {
                            let mut w = at(i);
                            w.push(json!("choice"));
                            w.push(json!(ci));
                            self.add(
                                rel,
                                &w,
                                scope::CHOICES,
                                "choice",
                                t,
                                "single",
                                format!("{place} (choice)"),
                                None,
                                None,
                            );
                        }
                    }
                }
            } else if code == Some(105) {
                let mut j = i + 1;
                let mut lines = Vec::new();
                while j < cmds.len() && code_of(doc, &cmds[j]) == Some(405) {
                    lines.push(first_param(doc, &cmds[j]));
                    j += 1;
                }
                if !lines.is_empty() && is_text(&lines.join("\n")) {
                    let mut extra = Map::new();
                    extra.insert("lines".into(), json!(lines.len()));
                    self.add(
                        rel,
                        &at(i),
                        scope::DIALOGUE,
                        "scroll",
                        lines.join("\n"),
                        "preserve",
                        format!("{place} (scrolling text)"),
                        None,
                        Some(extra),
                    );
                }
                i = j;
                continue;
            } else if matches!(code, Some(320) | Some(324))
                && params.len() > 1
                && let Some(t) = text(doc, &Some(params[1].clone())).filter(|t| !t.is_empty() && is_text(t))
            {
                let mut w = at(i);
                w.push(json!("param"));
                w.push(json!(1));
                let what = if code == Some(320) { " (name)" } else { " (nickname)" };
                self.add(rel, &w, scope::DIALOGUE, "actor-name", t, "single", format!("{place}{what}"), None, None);
            }
            i += 1;
        }
    }

    /// System: the game title, currency, element/skill/weapon/armor type names and the terms.
    fn system_units(&mut self, doc: &Doc, rel: &str) {
        fn visit(u: &mut Units, doc: &Doc, rel: &str, x: &V, path: &mut Vec<Value>, owner: &str) {
            match doc.node(x) {
                Some(Node::Str { .. }) => {
                    if let Some(Ok(t)) = doc.text(x) {
                        let names = path.iter().any(|p| p.as_str().is_some_and(|s| s.ends_with("_name")));
                        if is_text(&t) && !names && !AUDIO.contains(&owner) {
                            let ctx = format!("System {}", where_key(path));
                            u.add(rel, &path.clone(), "system", "system", t, "single", ctx, None, None);
                        }
                    }
                }
                Some(Node::Object { cls, ivars }) => {
                    let cls = String::from_utf8_lossy(cls).into_owned();
                    for (k, y) in ivars {
                        path.push(Value::from(String::from_utf8_lossy(k).into_owned()));
                        visit(u, doc, rel, y, path, &cls);
                        path.pop();
                    }
                }
                Some(Node::Array { items, .. }) => {
                    for (i, y) in items.iter().enumerate() {
                        path.push(json!(i));
                        visit(u, doc, rel, y, path, owner);
                        path.pop();
                    }
                }
                _ => {}
            }
        }
        let Some(Node::Object { cls, ivars }) = doc.node(&doc.root) else { return };
        let cls = String::from_utf8_lossy(cls).into_owned();
        for (k, y) in ivars {
            let name = String::from_utf8_lossy(k).into_owned();
            if SYSTEM_TEXT.contains(&name.as_str()) {
                visit(self, doc, rel, y, &mut vec![Value::from(name)], &cls);
            }
        }
    }
}

fn box_width(widths: &[f64], face: bool) -> i64 {
    let mut ws: Vec<f64> = widths.iter().copied().filter(|w| *w > 0.0).collect();
    ws.sort_by(f64::total_cmp);
    let default = if face { 408 } else { 520 }; // VX Ace message window text area
    if ws.len() < SOURCE_LINES {
        return default;
    }
    ws[(ws.len() as f64 * 0.995) as usize].max(FONT * 12.0) as i64
}

// ---------------------------------------------------------------------- pictures (images.inventory_images)
const IMAGE_EXT: &[&str] = &[".png", ".jpg", ".jpeg", ".bmp"];
static STOCK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:IconSet|Iconset|Icons?|Window\w*|Balloon|Shadow|BattleStart|States|Weapons\d?|Damage)$")
        .unwrap()
});
pub static TEXTY_NAME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)(?:text|txt|title|logo|menu|button|btn|status|hud|label|message|msg|help|name|",
        r"word|font|caption|tutorial|option|config|guide|notice|popup|stamp|文字|テキスト|タイトル|",
        r"ロゴ|メニュー|ボタン|ステータス|説明|案内|名前|看板|告知|吹き出し|コマンド)"
    ))
    .unwrap()
});

fn picture_files(root: &Path) -> Vec<String> {
    let mut out: IndexMap<String, String> = IndexMap::new();
    let img = |n: &str| IMAGE_EXT.iter().any(|e| n.to_lowercase().ends_with(e));
    if let Some(a) = rgssad::find(root) {
        for n in rgssad::names(&a).unwrap_or_default() {
            if n.to_lowercase().starts_with("graphics/") && img(&n) {
                out.insert(n.to_lowercase(), n);
            }
        }
    }
    fn walk(dir: &Path, rel: &str, out: &mut Vec<String>) {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let r = format!("{rel}/{name}");
            if e.path().is_dir() {
                walk(&e.path(), &r, out);
            } else {
                out.push(r);
            }
        }
    }
    let mut loose = Vec::new();
    walk(&root.join("Graphics"), "Graphics", &mut loose);
    for rel in loose {
        let suffix =
            rel.rsplit('/').next().and_then(|n| n.rfind('.').map(|i| n[i..].to_lowercase())).unwrap_or_default();
        if IMAGE_EXT.contains(&suffix.as_str()) {
            out.insert(rel.to_lowercase(), rel); // a loose file wins over the packed one
        }
    }
    let mut v: Vec<String> = out.into_values().collect();
    v.sort();
    v
}

/// Candidate pictures likely to hold text, most important first.
fn inventory_images(root: &Path) -> Vec<Value> {
    let folders: &[(&str, &str, i64, i64)] = &[
        ("graphics/titles1", "title screen background", 1, 1),
        ("graphics/titles2", "title screen frame/logo", 1, 1),
        ("graphics/titles", "title screen", 1, 1),
        ("graphics/system", "system UI image", 4, 2),
        ("graphics/pictures", "picture shown by events", 6, 3),
    ];
    let mut cands: Vec<(i64, String, Value)> = Vec::new();
    for rel in picture_files(root) {
        let (folder, file) = rel.rsplit_once('/').unwrap_or(("", rel.as_str()));
        let stem = file.rsplit_once('.').map_or(file, |(s, _)| s);
        let Some(&(_, reason, prio, texty_prio)) = folders.iter().find(|f| f.0 == folder.to_lowercase()) else {
            continue;
        };
        if STOCK.is_match(stem) {
            continue;
        }
        let (mut reason, mut prio) = (reason.to_string(), prio);
        if folder.to_lowercase() == "graphics/system" && ["title", "gameover"].contains(&stem.to_lowercase().as_str()) {
            reason = if stem.to_lowercase() == "title" { "title screen".into() } else { "game-over screen".into() };
            prio = 1;
        }
        let texty = TEXTY_NAME.is_match(stem);
        let priority = if texty { prio.min(texty_prio) } else { prio };
        let r = if texty { format!("{reason} (name suggests text)") } else { reason };
        cands.push((priority, rel.clone(), json!({"path": rel, "reason": r, "reachable": true, "priority": priority})));
    }
    cands.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
    cands.into_iter().map(|(_, _, v)| v).collect()
}

// ---------------------------------------------------------------------- the game type
pub struct Rgss;

/// A picture of the game: its file, else from the game's archive.
fn game_picture(source: &Path, archive: Option<&rgssad::Archive>, rel: &str) -> Option<Vec<u8>> {
    let f = source.join(rel);
    if f.is_file() { std::fs::read(f).ok() } else { archive?.read(rel) }
}

/// configparser's reading of Game.ini: the value of [Game] Library, or None when the file has an error for it.
pub fn ini_option(text: &str, section: &str, option: &str) -> Option<String> {
    let mut in_game = false;
    let mut any_section = false;
    let mut value: Option<Vec<String>> = None;
    let mut current_is_library = false;
    let mut has_option = false;
    let mut indent_level = usize::MAX;
    let mut bad = false;
    for line in text.split_inclusive('\n').flat_map(crate::pystr::splitlines) {
        let plain = line.trim_start_matches(crate::pystr::is_space);
        let stripped = crate::pystr::strip(line);
        if plain.starts_with('#') || plain.starts_with(';') {
            continue;
        }
        if stripped.is_empty() {
            if current_is_library && has_option {
                value.get_or_insert_default().push(String::new());
            }
            indent_level = usize::MAX;
            continue;
        }
        let indent = line.chars().take_while(|c| crate::pystr::is_space(*c)).count();
        if any_section && has_option && indent > indent_level {
            if current_is_library {
                value.get_or_insert_default().push(stripped.to_string());
            }
            continue;
        }
        indent_level = indent;
        if stripped.len() > 2 && stripped.starts_with('[') && stripped.contains(']') {
            let header = &stripped[1..stripped.rfind(']').unwrap_or(1)];
            in_game = header == section;
            any_section = true;
            has_option = false;
            current_is_library = false;
            continue;
        }
        if !any_section {
            return None; // MissingSectionHeaderError
        }
        let Some(at) = stripped.find(['=', ':']) else {
            bad = true; // ParsingError, raised once the whole file is read
            continue;
        };
        let name = crate::pystr::strip(&stripped[..at]).to_lowercase();
        if name.is_empty() {
            bad = true;
            continue;
        }
        has_option = true;
        current_is_library = in_game && name == option;
        if current_is_library {
            value = Some(vec![crate::pystr::strip(&stripped[at + 1..]).to_string()]);
        }
    }
    if bad {
        return None;
    }
    Some(value.map_or(String::new(), |v| v.join("\n")))
}

const TOOLS_NAME: &str = "GameTL_Tools";
const TOOLS_MARKER: &str = "GameTL Studio in-game tools";
/// the editor's ids are random numbers; RGSS only shows the name
const TOOLS_SCRIPT_ID: i64 = 475440001;
const TOOLS_RB: &str = include_str!("../../resources/GameTL_Tools.rb");

/// tools_rb.scripts_path: the scripts file Game.ini names.
fn scripts_path(copy: &Path) -> std::path::PathBuf {
    let mut rel = String::new();
    if let Ok(raw) = std::fs::read(copy.join("Game.ini")) {
        let text = match std::str::from_utf8(&raw) {
            Ok(s) => s.to_string(),
            Err(_) => encoding_rs::SHIFT_JIS.decode_without_bom_handling(&raw).0.into_owned(),
        };
        rel = ini_option(text.trim_start_matches('\u{feff}'), "Game", "scripts").unwrap_or_default();
    }
    let rel = crate::pystr::strip(&rel).replace('\\', "/");
    copy.join(if rel.is_empty() { "Data/Scripts.rvdata2" } else { &rel })
}

pub fn is_vxace(copy: &Path) -> bool {
    copy.join("Game.ini").is_file() && rgss_version(copy) == Some(3)
}

fn inflate(data: &[u8]) -> Option<Vec<u8>> {
    use std::io::Read;
    let mut out = Vec::new();
    flate2::read::ZlibDecoder::new(data).read_to_end(&mut out).ok()?;
    Some(out)
}

/// tools_rb._mine
fn is_tools_entry(doc: &marshal::Doc, entry: &marshal::V) -> bool {
    let Some(items) = doc.items(entry).filter(|i| i.len() > 2) else { return false };
    if doc.text(&items[1]).and_then(Result::ok).as_deref() != Some(TOOLS_NAME) {
        return false;
    }
    let Some(marshal::Node::Str { data, .. }) = doc.node(&items[2]) else { return false };
    inflate(data).is_some_and(|code| code.windows(TOOLS_MARKER.len()).any(|w| w == TOOLS_MARKER.as_bytes()))
}

/// tools_rb._main_index: where the tools go: before the script that starts the game, else before the last one.
fn main_index(doc: &marshal::Doc, entries: &[marshal::V]) -> usize {
    for (i, en) in entries.iter().enumerate().rev() {
        let code = doc.items(en).and_then(|x| x.get(2)).and_then(|v| match doc.node(v) {
            Some(marshal::Node::Str { data, .. }) => inflate(data),
            _ => None,
        });
        if code.is_some_and(|c| String::from_utf8_lossy(&c).contains("rgss_main")) {
            return i;
        }
    }
    entries.len().saturating_sub(1)
}

/// tools_rb.scripts_with: the scripts file with the tools put in (on) or taken out (off).
fn scripts_with(data: &[u8], on: bool) -> Result<Vec<u8>, String> {
    use std::io::Write;
    let refused = || "This game's scripts file can't be read, so GameTL's tools can't be added.".to_string();
    let mut doc = marshal::loads(data).map_err(|_| refused())?;
    let root = doc.root.clone();
    let entries = doc.items(&root).ok_or_else(refused)?.to_vec();
    let mut others: Vec<marshal::V> = entries.iter().filter(|x| !is_tools_entry(&doc, x)).cloned().collect();
    if on {
        let ivars_of = |doc: &marshal::Doc, v: Option<&marshal::V>| match v.and_then(|v| doc.node(v)) {
            Some(marshal::Node::Str { ivars, .. }) => ivars.clone(),
            _ => None,
        };
        let like = (!others.is_empty()).then(|| others[main_index(&doc, &others)].clone());
        let parts = like.as_ref().and_then(|l| doc.items(l)).map(<[marshal::V]>::to_vec).unwrap_or_default();
        let name_ivars = ivars_of(&doc, parts.get(1))
            .filter(|i| !i.is_empty())
            .unwrap_or_else(|| vec![(b"E".to_vec(), marshal::V::True)]);
        let code_ivars = ivars_of(&doc, parts.get(2));
        let script = TOOLS_RB.replace("@MARKER@", TOOLS_MARKER);
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::new(6));
        z.write_all(script.as_bytes()).map_err(|e| e.to_string())?;
        let packed = z.finish().map_err(|e| e.to_string())?;
        let name = doc.add(marshal::Node::Str { data: TOOLS_NAME.as_bytes().to_vec(), ivars: Some(name_ivars) });
        let code = doc.add(marshal::Node::Str { data: packed, ivars: code_ivars });
        let entry =
            doc.add(marshal::Node::Array { items: vec![marshal::V::Int(TOOLS_SCRIPT_ID), name, code], ivars: None });
        let at = main_index(&doc, &others);
        others.insert(at, entry);
    }
    if others.len() == entries.len() && !on {
        return Ok(data.to_vec()); // nothing to take out: the file stays as it is
    }
    if let marshal::V::Ref(i) = root
        && let Some(marshal::Node::Array { items, .. }) = doc.nodes.get_mut(i)
    {
        *items = others;
    }
    marshal::dumps(&doc)
}

/// tools_rb.set_tools: one more script before `Main` in the copy's scripts file. True when something changed.
pub fn set_tools(copy: &Path, on: bool) -> Result<bool, String> {
    let f = scripts_path(copy);
    if !f.is_file() {
        if on {
            return Err("This game's scripts file wasn't found, so GameTL's tools can't be added.".into());
        }
        return Ok(false);
    }
    if on && rgssad::find(copy).is_some() {
        return Err(
            "This game still reads its scripts from its archive, so GameTL's tools can't be added. Update the English \
             copy first."
                .into(),
        );
    }
    let data = std::fs::read(&f).map_err(|e| e.to_string())?;
    let new = scripts_with(&data, on)?;
    if new == data {
        return Ok(false);
    }
    crate::project::inplace::replace_bytes(&f, &new)?; // the game's own folder: its original scripts file stays
    Ok(true)
}

/// For Export as .zip: the scripts file without the tools, when the copy has them.
pub fn without_tools(copy: &Path) -> Result<crate::play::gametools::Without, String> {
    let f = scripts_path(copy);
    let mut out = std::collections::HashMap::new();
    if let Ok(data) = std::fs::read(&f) {
        let new = scripts_with(&data, false)?;
        if new != data {
            out.insert(f.strip_prefix(copy).unwrap_or(&f).to_string_lossy().replace('\\', "/"), Some(new));
        }
    }
    Ok(out)
}

fn rgss_version(root: &Path) -> Option<i64> {
    static LIB: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"(?i)RGSS(\d)").unwrap());
    if let Ok(raw) = std::fs::read(root.join("Game.ini")) {
        let text = String::from_utf8_lossy(&raw);
        if let Some(lib) = ini_option(text.trim_start_matches('\u{feff}'), "Game", "library")
            && let Some(m) = LIB.captures(&lib)
        {
            return m[1].parse().ok();
        }
    }
    for (v, ext) in [(1, ".rxdata"), (2, ".rvdata"), (3, ".rvdata2")] {
        if root.join("Data").join(format!("System{ext}")).is_file() {
            return Some(v);
        }
    }
    let a = rgssad::find(root)?;
    match a.file_name()?.to_string_lossy().as_ref() {
        "Game.rgss3a" => Some(3),
        "Game.rgss2a" => Some(2),
        "Game.rgssad" => Some(1),
        _ => None,
    }
}

impl GameType for Rgss {
    fn writes_pictures(&self) -> bool {
        true
    }

    fn picture_reader(&self, _baseline: &Path, source: &Path, _det: &Value) -> Option<super::PictureReader> {
        let archive = rgssad::find(source).and_then(|a| rgssad::Archive::open(&a).ok());
        let source = source.to_path_buf();
        Some(Box::new(move |rel| game_picture(&source, archive.as_ref(), rel)))
    }

    fn install_notes(&self, det: &Value, _applied: &[(String, String)]) -> Vec<String> {
        let mut notes = vec![
            "Copy the Data (and Graphics) folders into the game folder (their files replace the game's own)."
                .to_string(),
        ];
        if let Some(a) = det.pointer("/details/archive").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            notes.push(format!(
                "This game keeps its data in {a}: the game only uses the English files after that archive is unpacked \
                 and removed. GameTL's English copy is already set up that way."
            ));
        }
        notes
    }

    /// Rgss.prepare_copy: the archive unpacked into the copy (the English files are kept) and removed. In the game's own
    /// folder GameTL's untouched view still has it. A separate copy leaves the player's saves with the original.
    fn prepare_copy(
        &self,
        _source: &Path,
        copy: &Path,
        _det: &Value,
        log: &dyn Fn(&str),
        in_place: bool,
    ) -> Result<(), String> {
        if let Some(a) = rgssad::find(copy) {
            let name = a.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            log(&format!("Unpacking {name} into the English copy (the English files are kept)…"));
            let archive = rgssad::Archive::open(&a)?;
            let mut n = 0;
            for rel in rgssad::names(&a)? {
                let out = copy.join(&rel);
                if out.exists() {
                    continue;
                }
                let data = archive.read(&rel).ok_or_else(|| format!("{rel} can't be read from the archive"))?;
                if let Some(d) = out.parent() {
                    std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
                }
                // whole or not at all: a half-written file would be skipped next time and the archive removed
                crate::project::inplace::replace_bytes(&out, &data)?;
                n += 1;
            }
            std::fs::remove_file(&a).map_err(|e| e.to_string())?;
            log(&format!("{n} files unpacked; the English copy runs without the archive"));
        }
        if in_place {
            return Ok(());
        }
        let saves = Regex::new(r"(?i)^Save\d+\.(rxdata|rvdata2?|rvdata)$").unwrap();
        for en in std::fs::read_dir(copy).map_err(|e| e.to_string())?.flatten() {
            let name = en.file_name().to_string_lossy().into_owned();
            if en.path().is_file() && saves.is_match(&name) {
                std::fs::remove_file(en.path()).map_err(|e| e.to_string())?;
            }
        }
        Ok(())
    }

    fn detect(&self, path: &Path) -> Result<Option<Value>, String> {
        static TITLE: std::sync::LazyLock<regex::Regex> =
            std::sync::LazyLock::new(|| regex::Regex::new(r"(?m)^Title=(.*)$").unwrap());
        let root = super::game_root(path);
        if !root.is_dir() {
            return Ok(None);
        }
        let Some(v) = rgss_version(&root) else { return Ok(None) };
        let packed = rgssad::find(&root);
        let mut title = root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if let Ok(raw) = std::fs::read(root.join("Game.ini")) {
            // the RPG Maker editors save Game.ini in Shift-JIS
            let text = match std::str::from_utf8(&raw) {
                Ok(s) => s.to_string(),
                Err(_) => super::kirikiri::cp932(&raw).ok_or(super::CANT_READ)?,
            };
            if let Some(m) = TITLE.captures(&text) {
                let t = crate::pystr::strip(&m[1]);
                if !t.is_empty() {
                    title = t.to_string();
                }
            }
        }
        let (engine, ext) = match v {
            1 => ("RPG Maker XP", ".rxdata"),
            2 => ("RPG Maker VX", ".rvdata"),
            _ => ("RPG Maker VX Ace", ".rvdata2"),
        };
        let mut warnings = Vec::new();
        if packed.is_none() && !root.join("Data").join(format!("System{ext}")).is_file() {
            warnings.push("The game's data files weren't found.".to_string());
        }
        let archive =
            packed.as_ref().and_then(|p| p.file_name()).map_or(String::new(), |n| n.to_string_lossy().into_owned());
        let exe = if root.join("Game.exe").is_file() { "Game.exe" } else { "" };
        let details = json!({"rgss": v, "ext": ext, "archive": archive, "exe": exe});
        Ok(Some(super::detected("rgss", engine, &format!("RGSS{v}"), 0.9, "Data", &title, details, warnings)))
    }

    fn baseline_reader<'a>(&self, game: &'a Path, _det: &'a Value) -> super::FileReader<'a> {
        let archive = rgssad::find(game).and_then(|a| rgssad::Archive::open(&a).ok());
        Box::new(move |rel| archive.as_ref()?.read(rel))
    }

    fn baseline_files(&self, game: &Path, det: &Value) -> Result<Vec<(String, String)>, String> {
        Ok(data_names(game, det).into_iter().map(|n| (n, "data".to_string())).collect())
    }

    fn extract(&self, baseline: &Path, det: &Value, _opts: &Opts) -> Result<Vec<TextUnit>, String> {
        let v = version(det);
        let mut u = Units { units: Vec::new(), widths: [Vec::new(), Vec::new()], m: measurer() };
        for rel in data_names(baseline, det) {
            let st = rel_stem(&rel).to_string();
            if !baseline.join(&rel).is_file() || st == "Scripts" || st == "MapInfos" {
                continue;
            }
            let Ok(doc) = load(baseline, &rel) else { continue };
            if let Some((_, fields)) = DATABASE.iter().find(|(n, _)| *n == st) {
                for (i, row) in doc.items(&doc.root).unwrap_or(&[]).iter().enumerate() {
                    if !doc.is_object(row) {
                        continue;
                    }
                    for f in *fields {
                        if let Some(t) = text(&doc, &doc.get(row, f)).filter(|t| !t.is_empty() && is_text(t)) {
                            let name = text(&doc, &doc.get(row, "name")).unwrap_or_default();
                            let policy = if *f == "description" { "reflow" } else { "single" };
                            u.add(
                                &rel,
                                &[json!(i), json!(f)],
                                "database",
                                &format!("{}-{f}", st.to_lowercase()),
                                t,
                                policy,
                                format!("{st} #{i} {name} — {f}"),
                                None,
                                None,
                            );
                        }
                    }
                }
                continue;
            }
            if st == "System" {
                u.system_units(&doc, &rel);
                continue;
            }
            if st.starts_with("Map")
                && let Some(t) = text(&doc, &doc.get(&doc.root, "display_name")).filter(|t| !t.is_empty() && is_text(t))
            {
                u.add(
                    &rel,
                    &[json!("display_name")],
                    scope::UI,
                    "map-name",
                    t,
                    "single",
                    format!("{st} name"),
                    None,
                    None,
                );
            }
            for (path, lst) in lists(&doc, &rel) {
                u.list_units(&doc, &rel, &st, &path, &lst, v);
            }
        }
        let boxes = [box_width(&u.widths[0], false), box_width(&u.widths[1], true)];
        let m = measurer();
        let mut units = u.units;
        for unit in &mut units {
            if unit.kind == "message" {
                let face = unit.locator.get("face").is_some_and(crate::library::truthy);
                unit.max_width = Some(boxes[face as usize]);
                unit.max_lines = Some(MAX_LINES as i64);
            } else if unit.kind.ends_with("-description") {
                let w = unit.source.split('\n').map(|x| m.width(x)).fold(f64::MIN, f64::max);
                unit.max_width = Some(w as i64);
                unit.max_lines = Some(2);
            }
        }
        Ok(units)
    }

    fn inventory(&self, baseline: &Path, det: &Value, opts: &Opts) -> Result<Report, String> {
        let mut rep = Report::new();
        let units = self.extract(baseline, det, opts)?;
        for un in &units {
            rep.count(un); // every unit of this game type is selected, so its characters all count
        }
        let scripts = format!("Data/Scripts{}", ext_of(det));
        if baseline.join(&scripts).is_file() && scripts_have_japanese(&baseline.join(&scripts)) {
            rep.unsupported.push(json!({"path": scripts, "reason":
                "the game's Ruby scripts contain Japanese text; translating script text is not supported yet"}));
        }
        if let Some(src) = &opts.source {
            rep.images = inventory_images(src);
        }
        let engine = det.get("engine").and_then(Value::as_str).unwrap_or("");
        let packed = det.pointer("/details/archive").and_then(Value::as_str).is_some_and(|a| !a.is_empty());
        rep.notes.push(Value::from(format!(
            "{engine}: {} texts. The English is written into copies of the game's data files{}; the game folder is not \
             changed.",
            units.len(),
            if packed { " and the English copy is made without the archive" } else { "" }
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
        let v = version(&opts.det);
        let mut uid_of: HashMap<(String, String), String> = HashMap::new();
        for u in units {
            if let Some(w) = u.locator.get("where").and_then(Value::as_array) {
                uid_of.entry((u.file.clone(), where_key(w))).or_insert_with(|| u.uid.clone());
            }
        }
        let mut plan = plan(units, tr);
        plan.sort_keys();
        for (rel, entries) in plan {
            let mut doc = match load(baseline, &rel) {
                Ok(d) => d,
                Err(err) => {
                    for wk in entries.keys() {
                        let uid = uid_of.get(&(rel.clone(), wk.clone())).cloned().unwrap_or_else(|| rel.clone());
                        res.skipped.push((uid, format!("the game file can't be read: {err}")));
                    }
                    continue;
                }
            };
            for wk in apply_file(&mut doc, &rel, &entries, v) {
                let uid = uid_of.get(&(rel.clone(), wk)).cloned().unwrap_or_else(|| rel.clone());
                res.skipped.push((uid, "the text is no longer where it was".into()));
            }
            let dest = work.join(&rel);
            if let Some(d) = dest.parent() {
                std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
            }
            std::fs::write(&dest, marshal::dumps(&doc)?).map_err(|e| e.to_string())?;
            res.changed.push((rel, "data".into()));
        }
        if opts.image_specs.is_empty() {
            return Ok(res);
        }
        let source = opts.source.as_deref().ok_or("the game folder is missing")?;
        let archive = rgssad::find(source).and_then(|a| rgssad::Archive::open(&a).ok());
        for (rel, spec) in &opts.image_specs {
            let raw = game_picture(source, archive.as_ref(), rel).ok_or(super::CANT_READ)?;
            let (data, problems) = crate::pictures::picture::apply_spec(&raw, spec)?;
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
        Ok(res)
    }

    fn recover_translations(
        &self,
        _baseline: &Path,
        patched: &Path,
        _det: &Value,
        units: &[TextUnit],
    ) -> Result<HashMap<String, String>, String> {
        let mut out = HashMap::new();
        type Lists = Vec<(Vec<Value>, V)>;
        let mut files: HashMap<&str, Option<(Doc, Lists)>> = HashMap::new();
        for u in units {
            let database = DATABASE.iter().any(|(n, _)| u.kind.starts_with(&n.to_lowercase()));
            if !database && !matches!(u.kind.as_str(), "choice" | "actor-name" | "system" | "map-name") {
                continue;
            }
            let file = files.entry(u.file.as_str()).or_insert_with(|| {
                let doc = load(patched, &u.file).ok()?;
                let found = lists(&doc, &u.file);
                Some((doc, found))
            });
            let Some((doc, found)) = file else { continue };
            if let Some(t) = written_text(doc, found, u)
                && !t.is_empty()
                && t != u.source
                && !has_japanese(&t)
            {
                out.insert(u.uid.clone(), t);
            }
        }
        Ok(out)
    }

    fn validate(
        &self,
        _baseline: &Path,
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
            let fin = final_text(u, t);
            for p in check_final(&u.source, &fin, &u.grammar, &u.line_policy, &opts.keep_terms) {
                let sev = if p.contains("control") || p.contains("blank") { "error" } else { "warning" };
                issues.push(Issue::new(sev, "translation", p).file(&u.file).uid(&u.uid).preview(preview(&fin, 80)));
            }
            if let Some(mw) = u.max_width.filter(|w| *w != 0)
                && fin.split('\n').any(|x| m.width(x) > mw as f64 * 1.05)
            {
                issues.push(
                    Issue::new("info", "layout", "a line is wider than the window")
                        .file(&u.file)
                        .uid(&u.uid)
                        .preview(preview(&fin, 80)),
                );
            }
            if u.kind.ends_with("-description") && fin.matches('\n').count() + 1 > 2 {
                issues.push(
                    Issue::new("info", "layout", "more than the 2 lines a description box shows")
                        .file(&u.file)
                        .uid(&u.uid)
                        .preview(preview(&fin, 80)),
                );
            }
        }
        for (rel, role) in applied {
            if role == "image" {
                let source = opts.source.as_deref().ok_or("the game folder is missing")?;
                let archive = rgssad::find(source).and_then(|a| rgssad::Archive::open(&a).ok());
                let raw = game_picture(source, archive.as_ref(), rel).ok_or(super::CANT_READ)?;
                let (old, new) =
                    (crate::pictures::picture::decode(&raw)?, crate::pictures::picture::load(&work.join(rel))?);
                if (old.w, old.h) != (new.w, new.h) {
                    let msg = format!("size {} differs from the original {}", new.size_text(), old.size_text());
                    issues.push(Issue::new("error", "image", msg).file(rel));
                }
                continue;
            }
            let back = std::fs::read(work.join(rel)).map_err(|e| e.to_string()).and_then(|b| marshal::loads(&b));
            if let Err(err) = back {
                issues.push(
                    Issue::new("error", "structure", format!("the written file can't be read back: {err}")).file(rel),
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

/// Whether the game's Ruby scripts hold Japanese outside comments.
fn scripts_have_japanese(path: &Path) -> bool {
    use std::io::Read;
    let Ok(doc) = std::fs::read(path).map_err(|e| e.to_string()).and_then(|b| marshal::loads(&b)) else { return false };
    for entry in doc.items(&doc.root).unwrap_or(&[]) {
        let Some(parts) = doc.items(entry) else { continue };
        let Some(Node::Str { data, .. }) = parts.get(2).and_then(|p| doc.node(p)) else { continue };
        let mut code = Vec::new();
        if flate2::read::ZlibDecoder::new(&data[..]).read_to_end(&mut code).is_err() {
            return false; // Python gives up on the whole check
        }
        let code = String::from_utf8_lossy(&code);
        for line in super::ks::split_lines(&code) {
            let line = line.trim_end_matches(['\r', '\n']);
            if has_japanese(line.split('#').next().unwrap_or("")) {
                return true;
            }
        }
    }
    false
}

/// The English as it is written: one line for single-line texts, wrapped to the box for messages and descriptions.
fn final_text(u: &TextUnit, t: &str) -> String {
    if u.kind == "choice" || u.line_policy == "single" {
        return crate::pystr::strip(&t.split('\n').collect::<Vec<_>>().join(" ")).to_string();
    }
    if u.kind == "message" || u.kind.ends_with("-description") {
        let w = u.max_width.filter(|w| *w != 0).unwrap_or(520) as f64;
        return wrap(t, &measurer(), w).join("\n");
    }
    t.to_string()
}

/// One place to write: what it is and the English of its parts (None, or "name" / "body" of a message).
struct Entry {
    where_: Vec<Value>,
    kind: String,
    loc: Value,
    parts: IndexMap<Option<String>, String>,
}

/// file → where-key → entry, in the order the units come.
fn plan(units: &[TextUnit], tr: &HashMap<String, String>) -> IndexMap<String, IndexMap<String, Entry>> {
    let mut out: IndexMap<String, IndexMap<String, Entry>> = IndexMap::new();
    for u in units {
        let Some(t) = tr.get(&u.uid) else { continue };
        if u.classification == "internal" || !u.locator.is_object() {
            continue;
        }
        let w: Vec<Value> = u.locator.get("where").and_then(Value::as_array).cloned().unwrap_or_default();
        let part = u.locator.get("part").and_then(Value::as_str).map(String::from);
        let e = out.entry(u.file.clone()).or_default().entry(where_key(&w)).or_insert_with(|| Entry {
            where_: w.clone(),
            kind: u.kind.clone(),
            loc: u.locator.clone(),
            parts: IndexMap::new(),
        });
        if (u.kind == "speaker" || u.kind == "message") && part.is_some() {
            e.kind = "message".into();
        }
        e.parts.insert(part, final_text(u, t));
    }
    out
}

/// Change the data in place. Returns the where-keys that couldn't be written.
fn apply_file(doc: &mut Doc, rel: &str, plan: &IndexMap<String, Entry>, v: i64) -> Vec<String> {
    let mut failed = Vec::new();
    let all_lists: Vec<(Vec<Value>, V)> = lists(doc, rel);
    let mut edits: IndexMap<Vec<String>, Vec<(Vec<Value>, &Entry)>> = IndexMap::new();
    for (wk, e) in plan {
        if let Some(cut) = e.where_.iter().position(|x| x == "list") {
            let key: Vec<String> = e.where_[..cut].iter().map(|x| x.to_string()).collect();
            edits.entry(key).or_default().push((e.where_[cut + 1..].to_vec(), e));
        } else if !set_plain(doc, rel, &e.where_, e.parts.get(&None)) {
            failed.push(wk.clone());
        }
    }
    for (key, mut es) in edits {
        let lst = all_lists
            .iter()
            .find(|(p, _)| p.iter().map(|x| x.to_string()).collect::<Vec<_>>() == key)
            .map(|(_, l)| l.clone());
        let Some(lst) = lst.filter(|l| doc.items(l).is_some()) else {
            failed.extend(es.iter().map(|(_, e)| where_key(&e.where_)));
            continue;
        };
        // from the end of the list, so inserted lines don't move the commands still to change (a stable sort, like
        // Python's sorted(…, reverse=True))
        es.sort_by(|a, b| b.0[0].as_i64().cmp(&a.0[0].as_i64()));
        for (rest, e) in es {
            if !set_command(doc, &lst, &rest, e, v) {
                failed.push(where_key(&e.where_));
            }
        }
    }
    failed
}

fn set_plain(doc: &mut Doc, rel: &str, w: &[Value], text: Option<&String>) -> bool {
    let Some(text) = text else { return false };
    let st = rel_stem(rel);
    let s = if DATABASE.iter().any(|(n, _)| *n == st) {
        let (Some(i), Some(f)) = (w.first().and_then(Value::as_u64), w.get(1).and_then(Value::as_str)) else {
            return false;
        };
        let Some(row) = doc.items(&doc.root).and_then(|it| it.get(i as usize).cloned()) else { return false };
        if !doc.is_object(&row) {
            return false;
        }
        doc.get(&row, f)
    } else if st.starts_with("Map") {
        doc.get(&doc.root, "display_name")
    } else {
        // System: walk the path
        let mut x = doc.root.clone();
        for p in w {
            let next = match p {
                Value::String(name) if doc.is_object(&x) => doc.get(&x, name),
                Value::Number(n) => n.as_u64().and_then(|i| doc.items(&x).and_then(|it| it.get(i as usize).cloned())),
                _ => None,
            };
            match next {
                Some(n) => x = n,
                None => return false,
            }
        }
        Some(x)
    };
    match s {
        Some(s) if matches!(doc.node(&s), Some(Node::Str { .. })) => doc.set_text(&s, text),
        _ => false,
    }
}

fn param(doc: &Doc, cmd: &V, i: usize) -> Option<V> {
    doc.get(cmd, "parameters").and_then(|p| doc.items(&p).and_then(|it| it.get(i).cloned()))
}

fn set_command(doc: &mut Doc, lst: &V, rest: &[Value], e: &Entry, v: i64) -> bool {
    let Some(i) = rest.first().and_then(Value::as_u64).map(|i| i as usize) else { return false };
    let Some(cmd) = doc.items(lst).and_then(|it| it.get(i).cloned()) else { return false };
    let one = || e.parts.get(&None).cloned();
    match e.kind.as_str() {
        "choice" => {
            let Some(ci) = rest.get(2).and_then(Value::as_u64) else { return false };
            let ch = param(doc, &cmd, 0).and_then(|c| doc.items(&c).and_then(|it| it.get(ci as usize).cloned()));
            match (ch, one()) {
                (Some(c), Some(t)) => doc.set_text(&c, &t),
                _ => false,
            }
        }
        "actor-name" => match (param(doc, &cmd, 1), one()) {
            (Some(p), Some(t)) => doc.set_text(&p, &t),
            _ => false,
        },
        "scroll" => {
            let Some(t) = one() else { return false };
            let n = e.loc.get("lines").and_then(Value::as_u64).unwrap_or(0) as usize;
            let new: Vec<String> = t.split('\n').map(String::from).collect();
            replace_lines(doc, lst, i + 1, n, &new, 405, &cmd, None)
        }
        "message" => {
            let n = e.loc.get("lines").and_then(Value::as_u64).unwrap_or(0) as usize;
            let first = if v == 1 { i } else { i + 1 };
            let items = doc.items(lst).map(<[V]>::to_vec).unwrap_or_default();
            let old: Vec<String> =
                (first..first + n).filter_map(|k| items.get(k)).map(|c| first_param(doc, c)).collect();
            let new: Vec<String> = match e.parts.get(&None) {
                Some(all) => all.split('\n').map(String::from).collect(),
                None => {
                    let name = e
                        .parts
                        .get(&Some("name".into()))
                        .cloned()
                        .unwrap_or_else(|| old.first().cloned().unwrap_or_default());
                    let body: Vec<String> = match e.parts.get(&Some("body".into())) {
                        Some(b) => b.split('\n').map(String::from).collect(),
                        None => old.iter().skip(1).cloned().collect(),
                    };
                    std::iter::once(name).chain(body).collect()
                }
            };
            if v == 1 {
                // XP: the first line in the 101, the rest in 401s
                if let Some(p) = param(doc, &cmd, 0) {
                    doc.set_text(&p, new.first().map_or("", String::as_str));
                }
                return replace_lines(doc, lst, i + 1, n.saturating_sub(1), &new[new.len().min(1)..], 401, &cmd, None);
            }
            replace_lines(doc, lst, i + 1, n, &new, 401, &cmd, Some(&cmd))
        }
        _ => false,
    }
}

/// Put `new` into the `n` line commands at `start` (adding or removing line commands as needed). With `face_header`
/// (VX / VX Ace), more than four lines continue in another message with the same face.
#[allow(clippy::too_many_arguments)]
fn replace_lines(
    doc: &mut Doc,
    lst: &V,
    start: usize,
    n: usize,
    new: &[String],
    code: i64,
    header: &V,
    face_header: Option<&V>,
) -> bool {
    let items = doc.items(lst).map(<[V]>::to_vec).unwrap_or_default();
    if start + n > items.len() || (start..start + n).any(|k| code_of(doc, &items[k]) != Some(code)) {
        return false;
    }
    let template = if n > 0 { Some(items[start].clone()) } else { None };
    let indent = doc.get(template.as_ref().unwrap_or(header), "indent").unwrap_or(V::Nil);
    let ivars_of = |doc: &Doc, v: &V| -> (Vec<u8>, marshal::Ivars) {
        match doc.node(v) {
            Some(Node::Object { cls, ivars }) => (cls.clone(), ivars.clone()),
            _ => (b"RPG::EventCommand".to_vec(), Vec::new()),
        }
    };
    let line_cmd = |doc: &mut Doc, t: &str| -> V {
        match &template {
            None => {
                let s = doc.add(Node::Str { data: t.as_bytes().to_vec(), ivars: Some(vec![(b"E".to_vec(), V::True)]) });
                let params = doc.add(Node::Array { items: vec![s], ivars: None });
                doc.add(Node::Object {
                    cls: b"RPG::EventCommand".to_vec(),
                    ivars: vec![
                        (b"@code".to_vec(), V::Int(code)),
                        (b"@indent".to_vec(), indent.clone()),
                        (b"@parameters".to_vec(), params),
                    ],
                })
            }
            Some(tpl) => {
                // a new line command like the game's own (same class, indent and string encoding)
                let (cls, ivars) = ivars_of(doc, tpl);
                let old = param(doc, tpl, 0);
                let s_ivars = match old.as_ref().and_then(|o| doc.node(o)) {
                    Some(Node::Str { ivars: Some(iv), .. }) if !iv.is_empty() => Some(iv.clone()),
                    _ => None,
                };
                let s = doc.add(Node::Str { data: t.as_bytes().to_vec(), ivars: s_ivars });
                let mut new_ivars = Vec::new();
                for (k, x) in ivars {
                    if k == b"@parameters" {
                        let arr = doc.add(Node::Array { items: vec![s.clone()], ivars: None });
                        new_ivars.push((k, arr));
                    } else {
                        new_ivars.push((k, x));
                    }
                }
                doc.add(Node::Object { cls, ivars: new_ivars })
            }
        }
    };
    let chunks: Vec<Vec<String>> = if face_header.is_some() {
        (0..new.len().max(1))
            .step_by(MAX_LINES)
            .map(|k| new[k.min(new.len())..(k + MAX_LINES).min(new.len())].to_vec())
            .collect()
    } else {
        vec![new.to_vec()]
    };
    let mut out = Vec::new();
    for (ci, chunk) in chunks.iter().enumerate() {
        if ci > 0 {
            let fh = face_header.expect("only with a face header");
            let (cls, ivars) = ivars_of(doc, fh);
            let mut copy = Vec::new();
            for (k, x) in ivars {
                if k == b"@parameters" {
                    let items = doc.items(&x).map(<[V]>::to_vec).unwrap_or_default();
                    let arr = doc.add(Node::Array { items, ivars: None });
                    copy.push((k, arr));
                } else {
                    copy.push((k, x));
                }
            }
            out.push(doc.add(Node::Object { cls, ivars: copy }));
        }
        for (k, t) in chunk.iter().enumerate() {
            if ci == 0 && k < n {
                let c = items[start + k].clone();
                if let Some(p) = param(doc, &c, 0) {
                    doc.set_text(&p, t);
                }
                out.push(c);
            } else {
                out.push(line_cmd(doc, t));
            }
        }
    }
    if let V::Ref(li) = lst
        && let Some(Node::Array { items, .. }) = doc.nodes.get_mut(*li)
    {
        items.splice(start..start + n, out);
        return true;
    }
    false
}
