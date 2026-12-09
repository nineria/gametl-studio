//! In-game tools and save backups for the English copy (gametl/gametools.py; never the original game). `set_tools` puts
//! the F8 panel directly into the copy, so switching it needs no new English copy and it never ends up in a shared patch.
//! The English copy's saves are copied into the project before each Play (unchanged saves not twice).
use crate::adapters::{kirikiri, rgss, rmgame, wolftools};
use crate::project::Result;
use crate::project::inplace;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

const TOOLS_PLUGIN: &str = "GameTL_Tools";
const TOOLS_JS: &str = include_str!("../../resources/GameTL_Tools.js");

/// A file's new content for Export as .zip; None: the file is left out.
pub type Without = HashMap<String, Option<Vec<u8>>>;

/// gametools.fill_defaults: the settings an enabled plugin declares but plugins.js lacks, with the plugin's own @default,
/// which is what the RPG Maker editor does when the list is opened. A game whose plugin file is newer than its plugins.js
/// otherwise crashes at start.
fn fill_defaults(root: &Path, plugin: Value) -> Value {
    let name = plugin.get("name").map_or(String::new(), crate::pystr::str_value);
    let f = root.join("js").join("plugins").join(format!("{name}.js"));
    if !plugin.get("status").is_some_and(crate::library::truthy) || !f.is_file() {
        return plugin;
    }
    let Some(src) = rmgame::read_text_lossy(&f) else { return plugin };
    let declared = rmgame::parse_header(&src).params;
    let mut params: Map<String, Value> =
        plugin.get("parameters").and_then(Value::as_object).cloned().unwrap_or_default();
    let mut added = false;
    for (k, d) in &declared {
        if !params.contains_key(k) {
            params.insert(k.clone(), json!(d.default.clone().unwrap_or_default()));
            added = true;
        }
    }
    if !added {
        return plugin;
    }
    let mut out = plugin;
    out["parameters"] = Value::Object(params);
    out
}

fn system_lines(text: &str) -> String {
    if cfg!(windows) { text.replace('\n', "\r\n") } else { text.to_string() }
}

/// gametools.set_tools: installs (on) or removes (off) the in-game tools in the English copy. True when something changed.
pub fn set_tools(copy: &Path, on: bool) -> Result<bool> {
    if is_kirikiri(copy) {
        return kirikiri::set_tools(copy, on);
    }
    if rgss::is_vxace(copy) {
        return rgss::set_tools(copy, on);
    }
    if wolftools::is_wolf(copy) {
        return wolftools::set_tools(copy, on);
    }
    let Some(root) = content_root(copy) else { return Ok(false) };
    let listing = root.join("js").join("plugins.js");
    let raw = rmgame::read_text(&listing)?;
    let text = raw.strip_prefix('\u{feff}').unwrap_or(&raw).to_string();
    let plugins = rmgame::load_plugins(&listing)?;
    let others: Vec<Value> = plugins
        .iter()
        .filter(|p| p.get("name").and_then(Value::as_str) != Some(TOOLS_PLUGIN))
        .map(|p| fill_defaults(&root, p.clone()))
        .collect();
    let script = root.join("js").join("plugins").join(format!("{TOOLS_PLUGIN}.js"));
    let mut wanted = others;
    if on {
        if let Some(d) = script.parent() {
            std::fs::create_dir_all(d).map_err(e)?;
        }
        let same = std::fs::read(&script)
            .ok()
            .and_then(|b| String::from_utf8(b).ok())
            .is_some_and(|s| rmgame::universal_newlines(&s) == TOOLS_JS);
        if !same {
            inplace::replace_bytes(&script, system_lines(TOOLS_JS).as_bytes())?;
        }
        wanted.push(json!({"name": TOOLS_PLUGIN, "status": true,
                           "description": "GameTL Studio in-game tools (F8)", "parameters": {}}));
    } else if script.is_file() {
        std::fs::remove_file(&script).map_err(e)?;
    }
    if wanted == plugins {
        return Ok(false);
    }
    // the game's own folder: its original plugins.js stays
    inplace::replace_bytes(&listing, rmgame::dump_plugins(&text, &wanted)?.as_bytes())?;
    Ok(true)
}

/// gametools.without_tools: the English copy as it would be with the tools off, without changing it. Export as .zip uses
/// it so a shared game never carries the F8 panel.
pub fn without_tools(copy: &Path) -> Result<Without> {
    if is_kirikiri(copy) {
        return kirikiri::without_tools(copy);
    }
    if rgss::is_vxace(copy) {
        return rgss::without_tools(copy);
    }
    if wolftools::is_wolf(copy) {
        return wolftools::without_tools(copy);
    }
    let Some(root) = content_root(copy) else { return Ok(HashMap::new()) };
    let listing = root.join("js").join("plugins.js");
    let script = root.join("js").join("plugins").join(format!("{TOOLS_PLUGIN}.js"));
    let plugins = rmgame::load_plugins(&listing)?;
    let rel = |p: &Path| p.strip_prefix(copy).unwrap_or(p).to_string_lossy().replace('\\', "/");
    let mut out = HashMap::new();
    if script.is_file() {
        out.insert(rel(&script), None);
    }
    let is_tools = |p: &Value| p.get("name").and_then(Value::as_str) == Some(TOOLS_PLUGIN);
    if plugins.iter().any(is_tools) {
        let raw = rmgame::read_text(&listing)?;
        let text = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
        let others: Vec<Value> = plugins.iter().filter(|p| !is_tools(p)).cloned().collect();
        out.insert(rel(&listing), Some(rmgame::dump_plugins(text, &others)?.into_bytes()));
    }
    Ok(out)
}

const KEEP_BACKUPS: usize = 30;

use crate::store::e;

/// gametools.content_root: the folder holding js/ and save/ (MV keeps them under www/).
fn content_root(copy: &Path) -> Option<PathBuf> {
    [copy.join("www"), copy.join("package.nw"), copy.to_path_buf()]
        .into_iter()
        .find(|r| r.join("js").join("plugins.js").is_file())
}

fn is_kirikiri(copy: &Path) -> bool {
    copy.join("data.xp3").is_file() || copy.join("data").join("startup.tjs").is_file()
}

/// gametools.save_location: RPG Maker save/, Unreal <Project>/Saved/SaveGames, KiriKiri savedata/, WOLF Save/.
pub fn save_location(copy: &Path) -> PathBuf {
    if is_kirikiri(copy) {
        return copy.join("savedata");
    }
    if wolftools::is_wolf(copy) {
        return copy.join("Save");
    }
    let mut folders: Vec<PathBuf> = std::fs::read_dir(copy)
        .into_iter()
        .flatten()
        .flatten()
        .map(|en| en.path())
        .filter(|p| p.join("Content").join("Paks").is_dir())
        .collect();
    folders.sort();
    if let Some(project) = folders.first() {
        return project.join("Saved").join("SaveGames");
    }
    let inside = content_root(copy).unwrap_or_else(|| copy.to_path_buf()).join("save");
    // an NW.js game in package.nw/ can keep its saves next to the program instead
    let beside = copy.join("save");
    if !inside.is_dir() && beside.is_dir() { beside } else { inside }
}

pub fn save_dir(copy: &Path) -> Option<PathBuf> {
    Some(save_location(copy)).filter(|d| d.is_dir())
}

/// Files under a folder (relative "/"), in the order Python's `sorted(Path…)` gives on this system.
fn saved_files(folder: &Path) -> Vec<(String, PathBuf)> {
    crate::adapters::sorted_walk(folder, &|_| true)
}

fn digest(folder: &Path) -> Result<String> {
    let mut h = Sha256::new();
    for (rel, f) in saved_files(folder) {
        h.update(rel.as_bytes());
        h.update(std::fs::read(f).map_err(e)?);
    }
    Ok(crate::store::hex(&h.finalize()))
}

pub fn backups_dir(project_dir: &Path) -> PathBuf {
    project_dir.join("save_backups")
}

/// The backup folders, newest first.
fn backups(project_dir: &Path) -> Vec<PathBuf> {
    let mut all: Vec<PathBuf> = std::fs::read_dir(backups_dir(project_dir))
        .into_iter()
        .flatten()
        .flatten()
        .map(|en| en.path())
        .filter(|p| p.is_dir())
        .collect();
    all.sort();
    all.reverse();
    all
}

/// gametools.backup_saves: the copy's saves into the project. The new backup, or None (no saves / unchanged).
pub fn backup_saves(copy: &Path, project_dir: &Path) -> Result<Option<PathBuf>> {
    let Some(src) = save_dir(copy) else { return Ok(None) };
    if saved_files(&src).is_empty() {
        return Ok(None);
    }
    let sum = digest(&src)?;
    if let Some(last) = backups(project_dir).first()
        && std::fs::read_to_string(last.join(".digest")).is_ok_and(|d| d == sum)
    {
        return Ok(None); // nothing changed since the last backup
    }
    let when = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
    let folder = backups_dir(project_dir);
    let mut dest = folder.join(&when);
    let mut n = 1;
    while dest.exists() {
        dest = folder.join(format!("{when}-{n}")); // two backups within one second
        n += 1;
    }
    inplace::copy_tree(&src, &dest, &|_| false)?;
    std::fs::write(dest.join(".digest"), &sum).map_err(e)?;
    for old in backups(project_dir).iter().skip(KEEP_BACKUPS) {
        let _ = std::fs::remove_dir_all(old);
    }
    Ok(Some(dest))
}

/// A save backup: its name, when it was made, how many files.
pub struct Backup {
    pub name: String,
    pub time: String,
    pub files: usize,
}

/// gametools.list_backups: newest first.
pub fn list_backups(project_dir: &Path) -> Vec<Backup> {
    backups(project_dir)
        .into_iter()
        .map(|b| {
            let name = b.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let files = saved_files(&b).iter().filter(|(r, _)| r.rsplit('/').next() != Some(".digest")).count();
            let time = name
                .get(..15)
                .and_then(|t| chrono::NaiveDateTime::parse_from_str(t, "%Y%m%d-%H%M%S").ok())
                .map_or_else(|| name.clone(), |t| t.format("%Y-%m-%d %H:%M").to_string());
            Backup { name, time, files }
        })
        .collect()
}

/// gametools.restore_backup: a backup back into the English copy's save folder (the current saves are backed up first).
pub fn restore_backup(copy: &Path, project_dir: &Path, name: &str) -> Result<PathBuf> {
    let b = backups_dir(project_dir).join(name);
    if !b.is_dir() {
        return Err(format!("no save backup called {name}"));
    }
    backup_saves(copy, project_dir)?;
    let dst = save_location(copy);
    if dst.exists() {
        std::fs::remove_dir_all(&dst).map_err(e)?;
    }
    inplace::copy_tree(&b, &dst, &|n| n == ".digest")?;
    Ok(dst)
}
