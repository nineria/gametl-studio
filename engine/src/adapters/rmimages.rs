//! The pictures of an RPG Maker MV/MZ game likely to hold text (adapters/rpgmaker/images.py inventory_images): chosen
//! by reachability and role, as no text finder runs during a scan. Editing pictures is still the Python engine's.
use super::jsscan::{self, rx};
use super::rmgame::{self, GameInfo, file_name, read_text_lossy};
use crate::pyjson;
use crate::pystr::str_value;
use regex::Regex;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;

static TEXTY_NAME: LazyLock<Regex> = LazyLock::new(|| {
    rx(concat!(
        r"(?i)(?:text|txt|title|logo|menu|button|btn|status|hud|label|message|msg|help|name|",
        r"word|font|caption|tutorial|option|config|guide|notice|popup|stamp|文字|テキスト|タイトル|",
        r"ロゴ|メニュー|ボタン|ステータス|説明|案内|名前|看板|告知|吹き出し|コマンド)"
    ))
});
static STOCK_SYSTEM: LazyLock<Regex> = LazyLock::new(|| {
    rx(concat!(
        r"(?i)^(?:IconSet|Window\d*|\w*Skin\w*|\w*Cursor\w*|Balloon|Damage|States|Weapons\d?|Shadow\d|ButtonSet|Loading|",
        r"TileA\d|TileB|TileC|TileD|TileE|CountdownNumber|Snow|Rain|Storm)\z"
    ))
});
// images that ship with RPG Maker MV/MZ: title backgrounds (titles1) and frames (titles2): decoration, no text
static STOCK_TITLES: LazyLock<Regex> = LazyLock::new(|| {
    rx(concat!(
        r"(?i)^(?:Beach|Bigtree|Book|Canyon|Castle\d?|CrossedSwords|Crystal|DemonCastle|Devil|Dragon|FlyingIsland|Fountain|",
        r"Gates?|Hexagram|Island|Jungle|Lighthouse|Mansion|Monument|Mountain|Night|Oasis|Plain|Ruins|Sky|Snow|Sword|",
        r"Tower|Town\d|Universe|Volcano|Wasteland|WorldMap|",
        r"Floral|Medieval|Gold|Heroes|Leaves|Metal|Mist|Sea|Seal|Seams|Wire|Dragons|Fire|Frame|Gothic|Lamp|Magical|",
        r"Mythical|Splash|Tree|Whirlpool)\z"
    ))
});
const STANDARD_IMG: &[&str] = &[
    "animations",
    "battlebacks1",
    "battlebacks2",
    "characters",
    "enemies",
    "faces",
    "parallaxes",
    "pictures",
    "sv_actors",
    "sv_enemies",
    "system",
    "tilesets",
    "titles1",
    "titles2",
];
static NUMBERED: LazyLock<Regex> = LazyLock::new(|| rx(r"^(.*?[A-Za-z_\-\s])\d+\n?\z"));
static CSS_URL: LazyLock<Regex> = LazyLock::new(|| rx(r#"(?i)url\(\s*['"]?([^'")?#]+\.png)['"]?\s*\)"#));

/// plugin_image_text and its lines, which `referenced` matches whole.
pub struct Named {
    text: String,
}

impl Named {
    pub fn new(text: String) -> Named {
        Named { text }
    }

    fn lines(&self) -> HashSet<&str> {
        self.text.split('\n').collect()
    }

    /// Named in plugin text: literally, or as a prefix the code numbers itself ("Command_" + i → Command_0).
    fn referenced(&self, name: &str, lines: &HashSet<&str>) -> bool {
        if self.text.contains(name) {
            return true;
        }
        if let Some((folder, base)) = name.rsplit_once('/')
            && !folder.is_empty()
            && base.chars().count() > 1
            && lines.contains(base)
            && (lines.contains(folder) || lines.contains(format!("{folder}/").as_str()))
        {
            return true; // const MENU_IMAGE_PATH = 'UI/menu/'; … MENU_IMAGE_PATH + 'item_n'
        }
        let Some(m) = NUMBERED.captures(name) else { return false };
        let prefix = &m[1];
        if crate::pystr::strip(prefix).chars().count() < 3 {
            return false;
        }
        lines.contains(prefix) || self.text.contains(&format!("\"{prefix}\""))
    }
}

/// Concatenated plugin parameters and enabled plugin literals, to look up referenced image names.
pub fn plugin_image_text(info: &GameInfo, base_tree: &Path) -> String {
    let params: Vec<Value> = info
        .plugins
        .iter()
        .filter(|p| p.get("status").is_some_and(crate::library::truthy))
        .map(|p| p.get("parameters").cloned().unwrap_or(Value::Null))
        .collect();
    let mut chunks = vec![pyjson::dumps(&Value::Array(params), false)];
    let enabled = info.enabled();
    let folder = base_tree.join(&info.prefix).join("js").join("plugins");
    for f in rmgame::glob(&folder, "js") {
        if enabled.contains(rmgame::stem(&file_name(&f)))
            && let Some(src) = read_text_lossy(&f)
        {
            let chars: Vec<char> = src.chars().collect();
            chunks.extend(jsscan::scan(&chars).into_iter().map(|l| l.raw));
        }
    }
    chunks.join("\n")
}

struct Finder<'a> {
    tree: &'a Path,
    prefix: &'a str,
    listings: HashMap<PathBuf, Vec<String>>,
    cands: indexmap::IndexMap<String, (String, i64)>,
}

impl Finder<'_> {
    /// images.find_file: the name on disk, or a case-insensitive disk lists one file twice.
    fn find(&mut self, folder: &str, name: &str) -> Option<String> {
        for ext in [".png", ".rpgmvp", ".png_"] {
            let rel = format!("{}{folder}/{name}{ext}", self.prefix);
            let p = self.tree.join(&rel);
            if !p.is_file() {
                continue;
            }
            let dir = p.parent()?.to_path_buf();
            let names = self.listings.entry(dir).or_insert_with_key(|d| {
                std::fs::read_dir(d)
                    .map(|rd| rd.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect())
                    .unwrap_or_default()
            });
            let (head, last) = rel.rsplit_once('/').unwrap_or(("", &rel));
            if names.iter().any(|n| n == last) {
                return Some(rel.clone());
            }
            let low = last.to_lowercase();
            let on_disk = names.iter().find(|n| n.to_lowercase() == low).map_or(last, String::as_str);
            return Some(if head.is_empty() { on_disk.to_string() } else { format!("{head}/{on_disk}") });
        }
        None
    }

    fn add(&mut self, folder: &str, name: &str, reason: String, priority: i64) {
        if name.is_empty() {
            return;
        }
        let Some(rel) = self.find(folder, name) else { return };
        match self.cands.get_mut(&rel) {
            Some(c) if priority < c.1 => *c = (reason, priority),
            Some(_) => {}
            None => {
                self.cands.insert(rel, (reason, priority));
            }
        }
    }
}

/// `Path.resolve()` of a path that needn't exist: `..` and `.` taken out.
fn resolved(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// The word in the text, not as a part of a longer word (no pattern: the text can be megabytes long).
fn has_word(text: &str, word: &str) -> bool {
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    text.match_indices(word).any(|(i, _)| {
        !text[..i].chars().next_back().is_some_and(is_word)
            && !text[i + word.len()..].chars().next().is_some_and(is_word)
    })
}

fn suggests(name: &str, with_text: &str) -> String {
    if TEXTY_NAME.is_match(name) { with_text.to_string() } else { String::new() }
}

/// Candidate images likely to contain text, most important first.
pub fn inventory_images(
    info: &GameInfo,
    source_tree: &Path,
    named: &Named,
    picture_refs: &indexmap::IndexMap<String, i64>,
) -> Vec<Value> {
    let pre = info.prefix.as_str();
    let mut f = Finder { tree: source_tree, prefix: pre, listings: HashMap::new(), cands: Default::default() };
    let none = std::collections::BTreeSet::new();
    let assets = |folder: &str| info.assets.get(folder).unwrap_or(&none);
    let sysj = &info.system;
    let sys_name = |k: &str| sysj.get(k).filter(|v| crate::library::truthy(v)).map_or(String::new(), str_value);
    f.add("img/titles1", &sys_name("title1Name"), "title screen background".into(), 1);
    f.add("img/titles2", &sys_name("title2Name"), "title screen frame/logo".into(), 1);
    for name in assets("img/system") {
        if STOCK_SYSTEM.is_match(name) {
            continue; // engine-standard sheets (window skin, icons, balloons...) carry no text
        }
        let texty = TEXTY_NAME.is_match(name);
        let reason = format!("system UI image{}", suggests(name, " (name suggests text)"));
        f.add("img/system", name, reason, if texty { 2 } else { 4 });
    }
    f.add("img/system", "GameOver", "game-over screen".into(), 3);
    // every title-screen image: title plugins draw their own commands as pictures (MOG_TitlePictureCom loads
    // img/titles2/Command_0..n), and these folders are small
    for folder in ["img/titles1", "img/titles2"] {
        for name in assets(folder) {
            if !STOCK_TITLES.is_match(name) {
                f.add(folder, name, "title screen image".into(), 4);
            }
        }
    }
    // images named in plugin parameters / plugin source are usually UI (HUDs, menus, status panels)
    let lines = named.lines();
    for folder in ["img/pictures", "img/system", "img/parallaxes", "img/titles1", "img/titles2"] {
        for name in assets(folder) {
            if name.chars().count() < 2 || !named.referenced(name, &lines) {
                continue;
            }
            let titles = folder.starts_with("img/titles");
            if (folder == "img/system" && STOCK_SYSTEM.is_match(name)) || (titles && STOCK_TITLES.is_match(name)) {
                continue;
            }
            if titles {
                f.add(folder, name, "title menu picture loaded by a plugin".into(), 2); // its own art: commands, logos
                continue;
            }
            // plugin-referenced art is often sprites/standing pictures: only text-like names are warnings
            let texty = TEXTY_NAME.is_match(name);
            let reason = format!("referenced by plugin/script{}", suggests(name, " (name suggests UI text)"));
            f.add(folder, name, reason, if texty { 2 } else { 5 });
        }
    }
    // folders only a plugin loads (img/menus, img/variablehud, img/SoRBatCom…): HUD and menu art, often with words
    for (folder, names) in &info.assets {
        let parts: Vec<&str> = folder.split('/').collect();
        if parts.len() != 2 || parts[0] != "img" || STANDARD_IMG.contains(&parts[1]) {
            continue;
        }
        if !has_word(&named.text, parts[1]) {
            continue;
        }
        for name in names {
            let texty = TEXTY_NAME.is_match(name);
            let reason =
                format!("image in {}/, a folder a plugin loads{}", parts[1], suggests(name, " (name suggests text)"));
            f.add(folder, name, reason, if texty { 4 } else { 7 });
        }
    }
    for (name, n) in picture_refs {
        let texty = TEXTY_NAME.is_match(name);
        let reason = format!("shown by event picture command ×{n}{}", suggests(name, " (name suggests text)"));
        f.add("img/pictures", name, reason, if texty { 3 } else { 6 });
    }
    // pictures a stylesheet draws: an HTML form a plugin puts over the game (111_InputForm's name card css/Form.png with
    // its question, and the decide.png button)
    let content = source_tree.join(pre);
    for rel in super::sorted_files(&content.join("css"), "css") {
        let sheet = content.join("css").join(&rel);
        let Some(text) = read_text_lossy(&sheet) else { continue };
        for m in CSS_URL.captures_iter(&text) {
            let target = resolved(&sheet.parent().unwrap_or(&content).join(&m[1]));
            let Ok(inside) = target.strip_prefix(resolved(&content)) else { continue };
            let inside = inside.to_string_lossy().replace('\\', "/");
            let (folder, name) = inside.rsplit_once('/').unwrap_or(("", &inside));
            let bare = name.get(..name.len().saturating_sub(4)).unwrap_or("");
            let reason = format!("picture drawn by the stylesheet {} (an on-screen form)", file_name(&sheet));
            f.add(folder, bare, reason, 3);
        }
    }
    let mut out: Vec<(i64, String, String)> =
        f.cands.into_iter().map(|(path, (reason, priority))| (priority, path, reason)).collect();
    out.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.chars().cmp(b.1.chars())));
    out.into_iter()
        .map(
            |(priority, path, reason)| json!({"path": path, "reason": reason, "reachable": true, "priority": priority}),
        )
        .collect()
}
