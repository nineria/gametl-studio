//! Packaged Unreal Engine games (gametl/adapters/unreal/__init__.py, game.py): every FText read from the cooked
//! packages (kept in `unreal_texts.json`, as the archives are large), the English written as `.locres` files in one
//! extra archive `GameTL_English_P.pak`; speaker names kept as plain strings in data tables go into edited copies of
//! those tables in `GameTL_English_P.utoc/.ucas`. Oodle-compressed archives are left to the Python engine.
use super::uepak::{self, Cursor, IoStore, PakReader};
use super::uetext::{self, LocEntry, read_locres, scan_ftexts, text_hash, write_locres};
use super::uezen;
use super::{ApplyResult, GameType, Opts, detail, rel_of, sorted_files};
use crate::project::model::{Issue, Report, TextUnit, preview, scope};
use crate::text::{check_final, has_japanese};
use indexmap::IndexMap;
use regex::Regex;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

const GRAMMAR: &str = "unreal";
const CACHE: &str = "unreal_texts.json";
const CACHE_VERSION: i64 = 3;
const PATCH_PAK: &str = "GameTL_English_P.pak";
const PATCH_STEM: &str = "GameTL_English_P";
const PACKAGE_EXT: &[&str] = &[".uasset", ".umap", ".uexp"];
const MAX_PACKAGE: u64 = 8_000_000;
const LOCMETA_MAGIC: [u8; 16] =
    [0x4f, 0xee, 0x4c, 0xa1, 0x68, 0x48, 0x55, 0x83, 0x6c, 0x4c, 0x46, 0xbd, 0x70, 0xda, 0x50, 0x7c];
static STRING_TABLE_NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(^|/)(st_|str_)[^/]*\n?\z|stringtable").unwrap());
static PLAIN_PACKAGE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(^|/)DT_[^/]*\.uasset\n?\z").unwrap());
static TABLE_START: LazyLock<regex::bytes::Regex> =
    LazyLock::new(|| regex::bytes::Regex::new(r"(?-u)[\x02-\x80]\x00\x00\x00[\x20-\x7e]+\x00").unwrap());

fn classify(package: &str, kind: &str) -> (&'static str, &'static str) {
    let file = package.rsplit('/').next().unwrap_or(package);
    let stem = file.rsplit_once('.').map_or(file, |(a, _)| a);
    let low = package.to_lowercase();
    let has = |w: &str| low.contains(w);
    let dt = stem.starts_with("DT_");
    if kind == "string-table" {
        return (scope::UI, "string-table");
    }
    if kind == "plain" {
        return (scope::DIALOGUE, "name");
    }
    if stem.starts_with("IMC_") || stem.starts_with("IA_") {
        return ("system", "input");
    }
    if dt && (has("talk") || has("event") || has("scene") || has("quest") || has("/h_")) {
        return (scope::DIALOGUE, "dialogue");
    }
    if has("talk") || has("dialog") {
        return (scope::DIALOGUE, "dialogue");
    }
    if ["WBP_", "WB_", "W_", "UI_"].iter().any(|p| stem.starts_with(p)) || has("/ui/") {
        return (scope::UI, "ui");
    }
    if has("item") || has("weapon") || has("skill") {
        return ("database", "item");
    }
    if dt {
        return ("database", "data");
    }
    (scope::UI, "text")
}

/// The game's archives under <Project>/Content/Paks, GameTL's own left out: (paks, tables of contents).
fn archives(game: &Path, project: &str) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let dir = game.join(project).join("Content/Paks");
    let name = |r: &str| r.rsplit('/').next().unwrap_or(r).to_string();
    let paks = sorted_files(&dir, "pak").into_iter().filter(|r| name(r) != PATCH_PAK).map(|r| dir.join(r)).collect();
    let tocs = sorted_files(&dir, "utoc")
        .into_iter()
        .filter(|r| {
            let n = name(r);
            format!("{}.pak", n.rsplit_once('.').map_or(n.as_str(), |(a, _)| a)) != PATCH_PAK
        })
        .map(|r| dir.join(r))
        .collect();
    (paks, tocs)
}

struct LocTarget {
    name: String,
    folder: String,
    native: String,
}

/// Read-only view over the game's archives (patch paks first, like the engine).
struct GameFiles {
    project: String,
    paks: Vec<PakReader>,
    tocs: Vec<IoStore>,
    encrypted: Vec<String>,
}

impl GameFiles {
    fn open(game: &Path, project: &str) -> Result<GameFiles, uepak::Error> {
        let (mut paks, tocs) = archives(game, project);
        let key = |p: &PathBuf| {
            let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let stem = name.rsplit_once('.').map_or(name.as_str(), |(a, _)| a).to_lowercase();
            (stem.ends_with("_p"), name)
        };
        paks.sort_by_key(|p| std::cmp::Reverse(key(p)));
        let mut out =
            GameFiles { project: project.to_string(), paks: Vec::new(), tocs: Vec::new(), encrypted: Vec::new() };
        let name = |p: &Path| p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        for p in paks {
            match PakReader::open(&p) {
                Ok(r) => out.paks.push(r),
                Err(uepak::Error::Pak(m)) => out.encrypted.push(format!("{}: {m}", name(&p))),
                Err(e) => return Err(e),
            }
        }
        for t in tocs {
            match IoStore::open(&t) {
                Ok(r) => out.tocs.push(r),
                Err(uepak::Error::Pak(m)) => out.encrypted.push(format!("{}: {m}", name(&t))),
                Err(e) => return Err(e),
            }
        }
        Ok(out)
    }

    fn read(&self, name: &str) -> Result<Option<Vec<u8>>, String> {
        for r in &self.paks {
            if r.entries.contains_key(name) {
                return r.read(name).map(Some);
            }
        }
        Ok(None)
    }

    fn names(&self) -> impl Iterator<Item = &String> {
        self.paks.iter().flat_map(|r| r.entries.keys())
    }

    fn loc_target(&self) -> Result<LocTarget, String> {
        let prefix = format!("{}/Content/Localization/", self.project);
        let mut metas: Vec<&String> =
            self.names().filter(|n| n.starts_with(&prefix) && n.ends_with(".locmeta")).collect();
        metas.sort();
        let meta = metas.iter().find(|m| m.ends_with("/Game/Game.locmeta")).or(metas.first());
        if let Some(meta) = meta {
            let data = self.read(meta)?.unwrap_or_default();
            let native = read_locmeta_native(&data)?;
            let folder = meta.rsplit_once('/').map_or("", |(a, _)| a).to_string();
            let name = folder.rsplit('/').next().unwrap_or("").to_string();
            return Ok(LocTarget { name, folder, native });
        }
        Ok(LocTarget {
            name: "Game".into(),
            folder: format!("{}/Content/Localization/Game", self.project),
            native: String::new(),
        })
    }

    /// The cultures of the old language files, when the game has no .locmeta.
    fn loc_cultures(&self) -> Vec<String> {
        let prefix = format!("{}/Content/Localization/", self.project);
        let mut out: Vec<String> = self
            .names()
            .filter(|n| n.starts_with(&prefix) && n.ends_with(".locres"))
            .filter_map(|n| n.rsplit('/').nth(1).map(String::from))
            .collect();
        out.sort();
        out.dedup();
        out
    }

    fn locres(&self, t: &LocTarget, culture: &str) -> Result<Vec<LocEntry>, String> {
        match self.read(&format!("{}/{culture}/{}.locres", t.folder, t.name))? {
            Some(d) if !d.is_empty() => read_locres(&d),
            _ => Ok(Vec::new()),
        }
    }

    /// (container, chunk index, path) of every data-table package in an IoStore container.
    fn plain_packages<'a>(&self, toc: &'a IoStore) -> Vec<(usize, &'a String)> {
        let mine = format!("{}/", self.project);
        let mut list: Vec<(&String, &usize)> = toc.files.iter().collect();
        list.sort();
        list.into_iter()
            .filter(|(n, i)| n.starts_with(&mine) && PLAIN_PACKAGE.is_match(n) && toc.chunk_size(**i) <= MAX_PACKAGE)
            .map(|(n, i)| (*i, n))
            .collect()
    }
}

fn read_locmeta_native(data: &[u8]) -> Result<String, String> {
    Ok(read_locmeta(data)?.0)
}

/// game.read_locmeta: (native culture, its cultures).
fn read_locmeta(data: &[u8]) -> Result<(String, Vec<String>), String> {
    let bad = || "not a .locmeta file".to_string();
    let mut b = Cursor::new(data);
    if b.take(16) != LOCMETA_MAGIC {
        return Err(bad());
    }
    let version = b.take(1).first().copied().unwrap_or(0);
    fn fs(b: &mut Cursor, bad: &dyn Fn() -> String) -> Result<String, String> {
        let n = b.i32().map_err(|_| bad())? as i64;
        if n < 0 {
            let raw = b.take((-n * 2) as usize);
            return uepak::utf16(&raw[..raw.len().saturating_sub(2)]).ok_or_else(bad);
        }
        if n == 0 {
            return Ok(String::new());
        }
        let raw = b.take(n as usize);
        String::from_utf8(raw[..raw.len().saturating_sub(1)].to_vec()).map_err(|_| bad())
    }
    let native = fs(&mut b, &bad)?;
    fs(&mut b, &bad)?;
    let mut cultures = Vec::new();
    if version >= 1 {
        let n = b.i32().map_err(|_| bad())?;
        for _ in 0..n {
            cultures.push(fs(&mut b, &bad)?);
        }
    }
    Ok((native, cultures))
}

/// game.find_game: (game root, project folder name) of a packaged game: <root>/<Project>/Content/Paks/*.pak, looking
/// from the path up to 4 folders up.
fn find_game(path: &Path) -> Option<(PathBuf, String)> {
    let start = if path.is_file() { path.parent()? } else { path };
    for root in start.ancestors().take(5) {
        let Ok(rd) = std::fs::read_dir(root) else { continue };
        let mut dirs: Vec<PathBuf> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|d| d.is_dir() && d.file_name().is_some_and(|n| n != "Engine"))
            .collect();
        super::rmgame::sort_paths(&mut dirs);
        for d in dirs {
            let paks = d.join("Content").join("Paks");
            if paks.is_dir() && !super::rmgame::glob(&paks, "pak").is_empty() {
                let name = d.file_name()?.to_string_lossy().into_owned();
                return Some((root.to_path_buf(), name));
            }
        }
    }
    None
}

/// game.engine_version: the "++UE5+Release-5.3" the game's program holds.
fn engine_version(game: &Path, project: &str) -> String {
    let win64 = game.join(project).join("Binaries").join("Win64");
    let exes = super::rmgame::glob(&win64, "exe");
    let shipping = exes.iter().find(|p| p.to_string_lossy().to_lowercase().ends_with("-shipping.exe"));
    let Some(exe) = shipping.or(exes.first()) else { return String::new() };
    let Ok(data) = std::fs::read(exe) else { return String::new() };
    for major in ["5", "4"] {
        let wide: Vec<u8> = format!("++UE{major}+Release-").encode_utf16().flat_map(u16::to_le_bytes).collect();
        for i in (0..data.len().saturating_sub(wide.len())).filter(|i| data[*i] == b'+') {
            if data[i..].starts_with(&wide) {
                let mut at = i + wide.len();
                let mut v = String::new();
                while let [c @ (b'0'..=b'9' | b'.'), 0, ..] = data[at..] {
                    v.push(c as char);
                    at += 2;
                }
                if !v.is_empty() {
                    return v;
                }
            }
        }
    }
    String::new()
}

fn ini_value(text: &str, key: &str) -> String {
    let r = regex::Regex::new(&format!(r"(?m)^\s*{}\s*=\s*(.+?)\s*$", regex::escape(key)));
    r.ok().and_then(|r| r.captures(text).map(|c| c[1].to_string())).unwrap_or_default()
}

fn write_locmeta(native: &str, target: &str, cultures: &[String]) -> Vec<u8> {
    let mut out = LOCMETA_MAGIC.to_vec();
    out.push(1);
    out.extend(uepak::fstring_bytes(native));
    out.extend(uepak::fstring_bytes(&format!("{native}/{target}.locres")));
    out.extend((cultures.len() as i32).to_le_bytes());
    for c in cultures {
        out.extend(uepak::fstring_bytes(c));
    }
    out
}

/// A cooked StringTable: FString namespace, int32 count, count × (FString key, FString source).
fn scan_string_table(data: &[u8]) -> Option<(String, Vec<(String, String)>)> {
    for m in TABLE_START.find_iter(data) {
        let Some((ns, mut pos)) = uetext::read_fstring_at(data, m.start()) else { continue };
        let Some(n) = data.get(pos..pos + 4).map(|b| i32::from_le_bytes(b.try_into().unwrap())) else { continue };
        if !(0 < n && n < 100_000) {
            continue;
        }
        pos += 4;
        let mut pairs = Vec::new();
        for _ in 0..n {
            let Some((k, p)) = uetext::read_fstring_at(data, pos) else { break };
            let Some((v, p)) = uetext::read_fstring_at(data, p) else { break };
            pairs.push((k, v));
            pos = p;
        }
        if pairs.len() == n as usize && pairs.iter().all(|(k, _)| !k.is_empty() && uetext::is_printable(k)) {
            return Some((ns, pairs));
        }
    }
    None
}

#[derive(Clone)]
struct FoundText {
    namespace: String,
    key: String,
    source: String,
    package: String,
    kind: String,
}

/// Every FText the cooked packages carry, plus string-table entries and plain strings in data tables.
fn collect_texts(files: &GameFiles) -> Result<Vec<FoundText>, String> {
    let mut found: IndexMap<(String, String), FoundText> = IndexMap::new();
    let mine = format!("{}/", files.project);
    let is_package = |n: &str| n.starts_with(&mine) && PACKAGE_EXT.iter().any(|e| n.ends_with(e));
    let mut visit = |name: &str, data: &[u8]| {
        let text = |ns: &str, key: &str, src: &str, kind: &str| FoundText {
            namespace: ns.into(),
            key: key.into(),
            source: src.into(),
            package: name.into(),
            kind: kind.into(),
        };
        for (ns, key, src) in scan_ftexts(data) {
            found.entry((ns.clone(), key.clone())).or_insert_with(|| text(&ns, &key, &src, "text"));
        }
        if PLAIN_PACKAGE.is_match(name) {
            for (_, s) in uezen::plain_strings(data) {
                found.entry(("\0plain".into(), s.clone())).or_insert_with(|| text("", &s, &s, "plain"));
            }
        }
        if STRING_TABLE_NAME.is_match(name)
            && let Some((ns, pairs)) = scan_string_table(data)
        {
            for (key, src) in pairs {
                found.entry((ns.clone(), key.clone())).or_insert_with(|| text(&ns, &key, &src, "string-table"));
            }
        }
    };
    for toc in &files.tocs {
        let mut list: Vec<(&String, &usize)> = toc.files.iter().collect();
        list.sort();
        for (name, idx) in list {
            if is_package(name) && toc.chunk_size(*idx) <= MAX_PACKAGE {
                visit(name, &toc.read(*idx)?);
            }
        }
    }
    for r in &files.paks {
        let mut list: Vec<&String> = r.entries.keys().collect();
        list.sort();
        for name in list {
            let e = &r.entries[name];
            if is_package(name) && e.usize_ <= MAX_PACKAGE && !e.encrypted {
                visit(name, &r.read(name)?);
            }
        }
    }
    if found.is_empty() {
        let target = files.loc_target()?;
        let culture = if target.native.is_empty() {
            files.loc_cultures().first().cloned().unwrap_or_else(|| "ja".into())
        } else {
            target.native.clone()
        };
        for e in files.locres(&target, &culture)? {
            found.entry((e.namespace.clone(), e.key.clone())).or_insert(FoundText {
                namespace: e.namespace,
                key: e.key,
                source: e.text,
                package: target.folder.clone(),
                kind: "locres".into(),
            });
        }
    }
    Ok(found.into_values().collect())
}

fn mtime_ns(m: &std::fs::Metadata) -> u128 {
    m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos())
}

/// The text of the game, from the cache when the archives haven't changed. Refuses a game updated after the project
/// was made.
fn texts(baseline: &Path, det: &Value, source: &Path) -> Result<Vec<FoundText>, String> {
    let project = detail(det, "project");
    let (paks, tocs) = archives(source, project);
    let mut changed = Vec::new();
    for f in paks.iter().chain(&tocs) {
        let rel = rel_of(source, f);
        let b = baseline.join(&rel);
        if b.is_file() && std::fs::metadata(&b).map(|m| m.len()).ok() != std::fs::metadata(f).map(|m| m.len()).ok() {
            changed.push(rel);
        }
    }
    if !changed.is_empty() {
        return Err(format!(
            "The game was updated after this project was made ({}). Add the game again to make a new project.",
            changed[..changed.len().min(3)].join(", ")
        ));
    }
    let ucas: Vec<PathBuf> = tocs.iter().map(|t| t.with_extension("ucas")).filter(|p| p.is_file()).collect();
    let mut sig = Vec::new();
    for f in paks.iter().chain(&tocs).chain(&ucas) {
        let m = std::fs::metadata(f).map_err(|e| e.to_string())?;
        let name = f.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        sig.push(json!([name, m.len(), mtime_ns(&m) as u64]));
    }
    let sig = Value::Array(sig);
    let cache = baseline.parent().unwrap_or(baseline).join(CACHE);
    if let Ok(raw) = std::fs::read_to_string(&cache)
        && let Ok(data) = serde_json::from_str::<Value>(&raw)
        && data.get("version").and_then(Value::as_i64) == Some(CACHE_VERSION)
        && data.get("sig") == Some(&sig)
        && let Some(list) = data.get("texts").and_then(Value::as_array)
    {
        let field = |t: &Value, k: &str| t.get(k).and_then(Value::as_str).map(String::from);
        let read: Option<Vec<FoundText>> = list
            .iter()
            .map(|t| {
                Some(FoundText {
                    namespace: field(t, "namespace")?,
                    key: field(t, "key")?,
                    source: field(t, "source")?,
                    package: field(t, "package")?,
                    kind: field(t, "kind").unwrap_or_else(|| "text".into()),
                })
            })
            .collect();
        if let Some(read) = read {
            return Ok(read);
        }
    }
    let files = GameFiles::open(source, project).map_err(|e| format!("the game's archives can't be read: {e:?}"))?;
    let found = collect_texts(&files)?;
    let rows: Vec<Value> = found
        .iter()
        .map(|t| {
            json!({"namespace": t.namespace, "key": t.key, "source": t.source, "package": t.package, "kind": t.kind})
        })
        .collect();
    let text = crate::pyjson::dumps(&json!({"version": CACHE_VERSION, "sig": sig, "texts": rows}), false);
    let _ = std::fs::write(&cache, text);
    Ok(found)
}

fn cultures(det: &Value) -> Vec<String> {
    let native = detail(det, "native_culture");
    let mut out = Vec::new();
    for c in [native, "en"] {
        if !c.is_empty() && !out.iter().any(|x| x == c) {
            out.push(c.to_string());
        }
    }
    out
}

fn write_plain(
    files: &GameFiles,
    work: &Path,
    project: &str,
    plain: &HashMap<String, String>,
    res: &mut ApplyResult,
) -> Result<Vec<(String, String)>, String> {
    let (mut packages, mut paths, mut store) = (IndexMap::new(), HashMap::new(), IndexMap::new());
    for toc in &files.tocs {
        let entries = match toc.container_header() {
            Some(h) => {
                let h = h?;
                if h.is_empty() { IndexMap::new() } else { uezen::read_store_entries(&h)? }
            }
            None => IndexMap::new(),
        };
        for (idx, name) in files.plain_packages(toc) {
            let Some(new) = uezen::replace_strings(&toc.read(idx)?, plain) else { continue };
            let cid = toc.chunk_ids[idx].clone();
            let pid = u64::from_le_bytes(cid[..8].try_into().map_err(|_| "a chunk id is cut short".to_string())?);
            let Some(entry) = entries.get(&pid) else {
                res.issues.push(
                    Issue::new("warning", "structure", "package not in the game's package list; skipped").file(name),
                );
                continue;
            };
            store.insert(pid, entry.clone());
            paths.insert(cid.clone(), name.clone());
            packages.insert(cid, new);
        }
    }
    if packages.is_empty() {
        return Ok(Vec::new());
    }
    let base = work.join(project).join("Content/Paks").join(PATCH_STEM);
    uezen::write_container(&base, PATCH_STEM, &packages, &store, &paths)?;
    let stem = format!("{project}/Content/Paks/{PATCH_STEM}");
    Ok(vec![(format!("{stem}.utoc"), "data".to_string()), (format!("{stem}.ucas"), "data".to_string())])
}

pub struct Unreal;

/// Unreal._launcher: the program that starts the game.
fn launcher(copy: &Path, project: &str) -> Option<std::path::PathBuf> {
    let named = copy.join(format!("{project}.exe"));
    if named.is_file() {
        return Some(named);
    }
    let mut found: Vec<std::path::PathBuf> = std::fs::read_dir(copy.join(project).join("Binaries").join("Win64"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|en| en.path())
        .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("exe")))
        .collect();
    found.sort();
    found.into_iter().next()
}

impl GameType for Unreal {
    fn launch_command(&self, copy: &Path, det: &Value) -> Option<Vec<String>> {
        let project = detail(det, "project");
        let exe = launcher(copy, project)?;
        Some(vec![crate::store::path_str(&exe), "-NotInstalled".to_string(), "-culture=en".to_string()])
    }

    fn install_notes(&self, det: &Value, _applied: &[(String, String)]) -> Vec<String> {
        let project = detail(det, "project");
        vec![
            format!(
                "Copy {PATCH_PAK} into the game's {project}/Content/Paks folder (next to the game's own .pak files)."
            ),
            "Start the game. If it still shows Japanese, choose English in the game's language option.".to_string(),
            format!("To remove the translation, delete {PATCH_PAK} again."),
        ]
    }

    /// Unreal.prepare_copy: a packaged game keeps its saves in %LOCALAPPDATA%, shared by every copy. The English copy is
    /// started with -NotInstalled and uses its own, starting from a copy of the player's progress. In the game's own
    /// folder the game keeps using its saves in AppData.
    fn prepare_copy(
        &self,
        _source: &Path,
        copy: &Path,
        det: &Value,
        log: &dyn Fn(&str),
        in_place: bool,
    ) -> Result<(), String> {
        let project = detail(det, "project").to_string();
        let dest = copy.join(&project).join("Saved");
        let app_data = std::env::var("LOCALAPPDATA").ok().filter(|s| !s.is_empty());
        if let (false, false, Some(base)) = (in_place, dest.exists(), app_data) {
            let user = Path::new(&base).join(&project).join("Saved");
            let mut copied = Vec::new();
            for sub in ["SaveGames", "Config"] {
                if user.join(sub).is_dir() {
                    crate::project::inplace::copy_tree(&user.join(sub), &dest.join(sub), &|n| {
                        n.contains("CrashReportClient")
                    })?;
                    copied.push(sub);
                }
            }
            if !copied.is_empty() {
                log(&format!(
                    "Copied the game's saves and settings into the English copy ({}); the original saves stay untouched",
                    copied.join(", ")
                ));
            }
        }
        // for starting the copy outside GameTL with its own saves
        let exe = launcher(copy, &project);
        if let Some(exe) = exe {
            let rel = exe.strip_prefix(copy).unwrap_or(&exe).to_string_lossy().replace('/', "\\");
            let args = if in_place { "-culture=en" } else { "-NotInstalled -culture=en" };
            let line = format!("@start \"\" \"%~dp0{rel}\" {args}\r\n");
            crate::project::inplace::replace_bytes(&copy.join("Play in English.cmd"), line.as_bytes())?;
        }
        Ok(())
    }

    fn detect(&self, path: &Path) -> Result<Option<Value>, String> {
        let Some((root, project)) = find_game(path) else { return Ok(None) };
        let py = || super::CANT_READ.to_string();
        let files = GameFiles::open(&root, &project).map_err(|_| py())?;
        let version = engine_version(&root, &project);
        let (mut warnings, mut conf) = (Vec::new(), 0.9);
        if !files.encrypted.is_empty() && files.paks.is_empty() {
            warnings.push("The game's archives are encrypted, so its text can't be read.".to_string());
            conf = 0.3;
        } else if !files.encrypted.is_empty() {
            let shown: Vec<&str> = files.encrypted.iter().take(3).map(String::as_str).collect();
            warnings.push(format!("Some archives are encrypted and are skipped: {}", shown.join("; ")));
        }
        let mut title = project.clone();
        let (mut native, mut cultures, mut folder, mut loc_name, mut has_meta) =
            (String::new(), Vec::new(), String::new(), "Game".to_string(), false);
        if !files.paks.is_empty() {
            let ini = files.read(&format!("{project}/Config/DefaultGame.ini")).map_err(|_| py())?;
            let text = ini.filter(|d| !d.is_empty()).map_or(String::new(), |d| {
                String::from_utf8_lossy(d.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&d)).into_owned()
            });
            let t = ini_value(&text, "ProjectName");
            if !t.is_empty() {
                title = t;
            }
            let target = files.loc_target().map_err(|_| py())?;
            let prefix = format!("{project}/Content/Localization/");
            has_meta = files.names().any(|n| n.starts_with(&prefix) && n.ends_with(".locmeta"));
            if has_meta {
                let meta = format!("{}/{}.locmeta", target.folder, target.name);
                let mut metas: Vec<&String> =
                    files.names().filter(|n| n.starts_with(&prefix) && n.ends_with(".locmeta")).collect();
                metas.sort();
                let chosen = metas.iter().find(|m| m.ends_with("/Game/Game.locmeta")).or(metas.first());
                let at = chosen.map_or(meta, |m| m.to_string());
                let data = files.read(&at).map_err(|_| py())?.unwrap_or_default();
                let (n, c) = read_locmeta(&data).map_err(|_| py())?;
                cultures = if c.is_empty() { vec![n.clone()] } else { c };
                folder = at.rsplit_once('/').map_or("", |x| x.0).to_string();
                loc_name = folder.rsplit('/').next().unwrap_or("").to_string();
                native = n;
            } else {
                cultures = files.loc_cultures();
                folder = target.folder;
                loc_name = target.name;
            }
        }
        let file_name = |p: &Path| p.file_name().map_or(String::new(), |n| n.to_string_lossy().into_owned());
        let (_, tocs) = archives(&root, &project);
        let details = json!({"project": project,
                             "paks": files.paks.iter().map(|p| file_name(&p.path)).collect::<Vec<_>>(),
                             "iostore": tocs.iter().filter(|t| !files.encrypted.iter().any(|e| e.starts_with(&format!("{}: ", file_name(t))))).map(|t| file_name(t)).collect::<Vec<_>>(),
                             "native_culture": native, "cultures": cultures, "loc_target": folder,
                             "loc_name": loc_name, "has_locmeta": has_meta});
        let shown_version = if version.is_empty() { "unknown" } else { version.as_str() };
        let root_of = format!("{project}/Content/Paks");
        Ok(Some(super::detected("unreal", "Unreal Engine", shown_version, conf, &root_of, &title, details, warnings)))
    }

    fn baseline_files(&self, game: &Path, det: &Value) -> Result<Vec<(String, String)>, String> {
        let (paks, tocs) = archives(game, detail(det, "project"));
        let mut out: Vec<(String, String)> = tocs.iter().map(|t| (rel_of(game, t), "toc".to_string())).collect();
        for p in &paks {
            if std::fs::metadata(p).map_err(|e| e.to_string())?.len() <= 64_000_000 {
                out.push((rel_of(game, p), "archive".to_string()));
            }
        }
        Ok(out)
    }

    fn extract(&self, baseline: &Path, det: &Value, opts: &Opts) -> Result<Vec<TextUnit>, String> {
        let source = opts.source.as_deref().ok_or("the game folder is missing")?;
        let mut units: Vec<TextUnit> = Vec::new();
        for t in texts(baseline, det, source)? {
            if !has_japanese(&t.source) {
                continue;
            }
            let (sc, kind) = classify(&t.package, &t.kind);
            let source_text = t.source.replace("\r\n", "\n");
            let mut u = if t.kind == "plain" {
                let mut u = TextUnit::new(
                    format!("plain:{}", t.source),
                    sc,
                    kind,
                    &t.package,
                    json!([null, t.source]),
                    source_text,
                );
                u.context = "speaker name or other text stored as plain text in the game's data tables".into();
                u
            } else {
                let uid = if t.namespace.is_empty() { t.key.clone() } else { format!("{}/{}", t.namespace, t.key) };
                let file = t.package.rsplit('/').next().unwrap_or(&t.package);
                let stem = file.rsplit_once('.').map_or(file, |(a, _)| a);
                let loc = json!([t.namespace, t.key, text_hash(&t.source), t.source.contains("\r\n")]);
                let mut u = TextUnit::new(uid, sc, kind, &t.package, loc, source_text);
                u.context = format!("{stem}{}", if t.kind == "string-table" { " (string table)" } else { "" });
                u
            };
            u.grammar = GRAMMAR.into();
            u.line_policy = "preserve".into();
            u.order = units.len() as i64;
            units.push(u);
        }
        Ok(units)
    }

    fn inventory(&self, baseline: &Path, det: &Value, opts: &Opts) -> Result<Report, String> {
        let source = opts.source.as_deref().ok_or("the game folder is missing")?;
        let mut rep = Report::new();
        let units = self.extract(baseline, det, opts)?;
        for u in &units {
            rep.count(u);
        }
        let files = GameFiles::open(source, detail(det, "project")).map_err(|e| format!("{e:?}"))?;
        for e in &files.encrypted {
            rep.unsupported
                .push(json!({"path": e.split(':').next().unwrap_or(e), "reason": "encrypted archive: not readable"}));
        }
        let target = files.loc_target()?;
        let old = if target.native.is_empty() { Vec::new() } else { files.locres(&target, &target.native)? };
        if !old.is_empty() {
            let current: HashMap<(&str, &str), u64> = units
                .iter()
                .filter(|u| !u.locator[0].is_null())
                .map(|u| {
                    (
                        (u.locator[0].as_str().unwrap_or(""), u.locator[1].as_str().unwrap_or("")),
                        u.locator[2].as_u64().unwrap_or(0),
                    )
                })
                .collect();
            let key = |e: &'_ LocEntry| current.get(&(e.namespace.as_str(), e.key.as_str())).copied();
            let stale = old.iter().filter(|e| key(e).is_some_and(|h| h != e.hash as u64)).count();
            let gone = old.iter().filter(|e| key(e).is_none() && has_japanese(&e.text)).count();
            if stale > 0 || gone > 0 {
                rep.notes.push(Value::from(format!(
                    "The game's own language file is older than its content ({stale} texts changed, {gone} moved or \
                     removed). GameTL reads the current text from the game files instead."
                )));
            }
        }
        let count = units.iter().map(|u| u.file.as_str()).collect::<HashSet<_>>().len();
        rep.notes.push(Value::from(format!(
            "{} texts from {count} game files. The English is written as a language file in {PATCH_PAK}; the game's \
             own files are not changed.",
            units.len()
        )));
        rep.notes.push(Value::from(
            "Plain strings the game never marked as translatable and text inside pictures can't be changed.",
        ));
        Ok(rep)
    }

    fn apply(
        &self,
        _baseline: &Path,
        work: &Path,
        units: &[TextUnit],
        tr: &HashMap<String, String>,
        opts: &Opts,
    ) -> Result<ApplyResult, String> {
        let det = &opts.det;
        let project = detail(det, "project");
        let folder = Some(detail(det, "loc_target").to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("{project}/Content/Localization/Game"));
        let name = Some(detail(det, "loc_name")).filter(|s| !s.is_empty()).unwrap_or("Game");
        let native = detail(det, "native_culture");
        let mut res = ApplyResult::default();
        let (mut ours, mut plain) = (Vec::new(), HashMap::new());
        for u in units {
            let Some(t) = tr.get(&u.uid) else { continue };
            if u.classification == "internal" {
                continue;
            }
            if u.locator[0].is_null() {
                let src = u.locator[1].as_str().unwrap_or("").to_string();
                let v = if src.contains("\r\n") { t.replace("\r\n", "\n").replace('\n', "\r\n") } else { t.clone() };
                plain.insert(src, v);
                continue;
            }
            let mut text = t.replace("\r\n", "\n");
            if u.locator[3].as_bool() == Some(true) {
                text = text.replace('\n', "\r\n");
            }
            ours.push(LocEntry {
                namespace: u.locator[0].as_str().unwrap_or("").into(),
                key: u.locator[1].as_str().unwrap_or("").into(),
                hash: u.locator[2].as_u64().unwrap_or(0) as u32,
                text,
            });
        }
        if ours.is_empty() && plain.is_empty() {
            return Ok(res);
        }
        let source = opts.source.as_deref().ok_or("the game folder is missing")?;
        let files = GameFiles::open(source, project).map_err(|e| format!("{e:?}"))?;
        let mine: HashSet<(&str, &str)> = ours.iter().map(|e| (e.namespace.as_str(), e.key.as_str())).collect();
        let cults = cultures(det);
        let mut payload: IndexMap<String, Vec<u8>> = IndexMap::new();
        for culture in &cults {
            let keep = if *culture == native { Vec::new() } else { files.locres(&files.loc_target()?, culture)? };
            let mut entries: Vec<LocEntry> =
                keep.into_iter().filter(|e| !mine.contains(&(e.namespace.as_str(), e.key.as_str()))).collect();
            entries.extend(ours.iter().cloned());
            payload.insert(format!("{folder}/{culture}/{name}.locres"), write_locres(&entries));
        }
        let has_meta = det.pointer("/details/has_locmeta").is_some_and(crate::library::truthy);
        if !has_meta {
            let n = if native.is_empty() { "ja" } else { native };
            payload.insert(format!("{folder}/{name}.locmeta"), write_locmeta(n, name, &cults));
        }
        let rel = format!("{project}/Content/Paks/{PATCH_PAK}");
        uepak::write_pak(&work.join(&rel), &payload)?;
        res.changed.push((rel, "data".into()));
        if !plain.is_empty() {
            let more = write_plain(&files, work, project, &plain, &mut res)?;
            res.changed.extend(more);
        }
        Ok(res)
    }

    fn recover_translations(
        &self,
        _baseline: &Path,
        patched: &Path,
        det: &Value,
        units: &[TextUnit],
    ) -> Result<HashMap<String, String>, String> {
        let f = patched.join(detail(det, "project")).join("Content/Paks").join(PATCH_PAK);
        if !f.is_file() {
            return Ok(HashMap::new());
        }
        let pak = PakReader::open(&f).map_err(|e| format!("{e:?}"))?;
        let name = Some(detail(det, "loc_name")).filter(|s| !s.is_empty()).unwrap_or("Game");
        let tail = format!("/en/{name}.locres");
        let Some(file) = pak.entries.keys().find(|n| n.ends_with(&tail)) else { return Ok(HashMap::new()) };
        let entries = read_locres(&pak.read(file)?)?;
        let by_key: HashMap<(&str, &str), &LocEntry> =
            entries.iter().map(|e| ((e.namespace.as_str(), e.key.as_str()), e)).collect();
        let mut out = HashMap::new();
        for u in units {
            let key = (u.locator[0].as_str().unwrap_or(""), u.locator[1].as_str().unwrap_or(""));
            if let Some(e) = by_key.get(&key)
                && u.locator[2].as_u64() == Some(u64::from(e.hash))
            {
                out.insert(u.uid.clone(), e.text.replace("\r\n", "\n"));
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
        let project = detail(&opts.det, "project");
        let rel = format!("{project}/Content/Paks/{PATCH_PAK}");
        let has = |r: &str| applied.iter().any(|(a, _)| a == r);
        let mut issues = Vec::new();
        let mut written: IndexMap<String, HashMap<(String, String), u32>> = IndexMap::new();
        if has(&rel) {
            let read = || -> Result<(), String> {
                let pak = PakReader::open(&work.join(&rel)).map_err(|e| format!("{e:?}"))?;
                for name in pak.entries.keys().filter(|n| n.ends_with(".locres")) {
                    let rows = read_locres(&pak.read(name)?)?;
                    written.insert(name.clone(), rows.into_iter().map(|e| ((e.namespace, e.key), e.hash)).collect());
                }
                Ok(())
            };
            let mut read = read;
            if let Err(e) = read() {
                return Ok(vec![
                    Issue::new("error", "structure", format!("the English language archive can't be read back: {e}"))
                        .file(&rel),
                ]);
            }
        }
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
                let sev = if p.contains("control") || p.contains("line") || p.contains("blank") {
                    "error"
                } else {
                    "warning"
                };
                issues.push(Issue::new(sev, "translation", p).file(&u.file).uid(&u.uid).preview(preview(t, 80)));
            }
            if u.locator[0].is_null() {
                continue;
            }
            let k = (u.locator[0].as_str().unwrap_or("").to_string(), u.locator[1].as_str().unwrap_or("").to_string());
            let h = u.locator[2].as_u64().unwrap_or(0) as u32;
            for (name, entries) in &written {
                if entries.get(&k) != Some(&h) {
                    let culture = name.rsplit('/').nth(1).unwrap_or("");
                    issues.push(
                        Issue::new("error", "structure", format!("missing from {culture} language file"))
                            .file(&rel)
                            .uid(&u.uid),
                    );
                    break;
                }
            }
        }
        if untranslated > 0 {
            issues.push(Issue::new("warning", "untranslated", format!("{untranslated} texts are not translated yet")));
        }
        if !written.is_empty() {
            issues.push(Issue::new(
                "info",
                "structure",
                format!("{PATCH_PAK}: {} language files, {translated} English texts", written.len()),
            ));
        }
        let utoc = format!("{project}/Content/Paks/{PATCH_STEM}.utoc");
        if has(&utoc) {
            let done: HashSet<&str> = units
                .iter()
                .filter(|u| u.locator[0].is_null() && tr.contains_key(&u.uid))
                .filter_map(|u| u.locator[1].as_str())
                .collect();
            let check = || -> Result<Vec<Issue>, String> {
                let c = IoStore::open(&work.join(&utoc)).map_err(|e| format!("{e:?}"))?;
                let mut out = Vec::new();
                let mut left: HashSet<String> = HashSet::new();
                let mut bad = Vec::new();
                for (n, i) in &c.files {
                    let data = c.read(*i)?;
                    if !uezen::is_zen_package(&data) {
                        bad.push(n.clone());
                    }
                    left.extend(uezen::plain_strings(&data).into_iter().map(|(_, s)| s));
                }
                for n in bad {
                    out.push(Issue::new("error", "structure", "edited game data is damaged").file(&n));
                }
                let still = left.iter().filter(|s| done.contains(s.as_str())).count();
                if still > 0 {
                    out.push(Issue::new("error", "structure", format!("{still} names were not replaced")).file(&utoc));
                }
                out.push(Issue::new(
                    "info",
                    "structure",
                    format!("{} game data tables carry translated names", c.files.len()),
                ));
                Ok(out)
            };
            match check() {
                Ok(more) => issues.extend(more),
                Err(e) => issues.push(
                    Issue::new("error", "structure", format!("the edited game data can't be read back: {e}"))
                        .file(&utoc),
                ),
            }
        }
        opts.audit_counts = json!({"translated": translated, "untranslated": untranslated});
        Ok(issues)
    }
}
