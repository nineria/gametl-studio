//! RPG Maker MV/MZ deployed JSON games, flat or www/ layouts (adapters/rpgmaker/__init__.py). Adding a game and edited
//! pictures are still the Python engine's.
use super::rmapply::{Applier, MIN_FIT, Metrics, auto_fit, font_path, font_size, message_widths};
use super::rmextract::{Extractor, csv_files, table_files};
use super::rmgame::{self, GameInfo, file_name, game_info, py, suffix};
use super::rmimages::{Named, inventory_images, plugin_image_text};
use super::rmvalidate::Validator;
use super::{ApplyResult, GameType, Opts, detected};
use crate::project::model::{Issue, Report, TextUnit, preview};
use crate::pyjson;
use crate::text::font::Font;
use crate::text::has_japanese;
use crate::text::wrap::{Measurer, fit, wrap_into_lines};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const TEXT_EXT: &[&str] = &[".txt", ".md", ".html", ".htm"];
const SKIP_SCAN_DIRS: &[&str] = &[
    "img",
    "audio",
    "movies",
    "effects",
    "fonts",
    "locales",
    "swiftshader",
    "save",
    "icon",
    "css",
    ".translation",
    ".translation_backup_ja",
    "_gametl_backup",
    "node_modules",
    "graft",
    ".git",
    ".claude",
    "__pycache__",
    "patch",
];
const BINARY_EXT: &[&str] = &[
    ".png",
    ".jpg",
    ".jpeg",
    ".gif",
    ".webp",
    ".bmp",
    ".ogg",
    ".m4a",
    ".mp3",
    ".wav",
    ".webm",
    ".mp4",
    ".rpgmvp",
    ".rpgmvo",
    ".rpgmvm",
    ".png_",
    ".ogg_",
    ".m4a_",
    ".exe",
    ".dll",
    ".pak",
    ".bin",
    ".dat",
    ".woff",
    ".woff2",
    ".ttf",
    ".otf",
    ".efkefc",
    ".efkmat",
    ".zip",
    ".7z",
    ".rar",
    ".rpgsave",
    ".rmmzsave",
    ".py",
    ".pyc",
    ".db",
    ".sqlite",
    ".nexe",
    ".node",
    ".ico",
    ".icns",
    ".js",
    ".css",
    ".map",
    ".vbs",
    ".bat",
    ".lnk",
];
/// drawn by the message window itself, which auto-fit doesn't touch (messages are word-wrapped when written instead)
const IN_MESSAGE_WINDOW: &[&str] = &["message", "scroll", "name-line"];

/// "www/" when the game's content is in www, as the detection found.
fn prefix_of(det: &Value) -> String {
    let root = det.get("content_root").and_then(Value::as_str).unwrap_or("");
    if root.is_empty() { String::new() } else { format!("{root}/") }
}

fn info_of(tree: &Path, det: &Value, source_files: &[String]) -> Result<GameInfo, String> {
    let pre = prefix_of(det);
    game_info(&tree.join(&pre), &pre, source_files)
}

/// Python's `f"{x:.0%}"`
fn pct(x: f64) -> String {
    format!("{:.0}%", x * 100.0)
}

fn max_of(v: &[f64]) -> f64 {
    v.iter().copied().fold(f64::NEG_INFINITY, f64::max)
}

/// layout_issues's limit: an int, or the float width a message is wrapped to.
fn shown_width(limit: f64, is_float: bool) -> String {
    if is_float { pyjson::float_repr(limit) } else { format!("{}", limit as i64) }
}

/// overview.make_cover: a thumbnail of the title screen, when the game has one; Err when the Python engine has to make it.
pub fn make_cover(p: &crate::project::Project) -> Result<(), String> {
    let out = p.dir.join("cover.png");
    if out.is_file() {
        return Ok(());
    }
    let det = p.meta("detect")?.unwrap_or(Value::Null);
    let source = if p.in_place()? { p.dir.join("original") } else { p.game()? };
    let baseline = p.dir.join("baseline");
    let pre = prefix_of(&det);
    // what can't be read here ends without a cover in Python too, unless the picture is of a kind only it reads
    let Ok(system) = rmgame::read_json(&baseline.join(format!("{pre}data/System.json"))) else { return Ok(()) };
    let Some(name) = system.get("title1Name").and_then(Value::as_str).filter(|n| !n.is_empty()) else { return Ok(()) };
    let Some(rel) = ([".png", ".rpgmvp", ".png_"])
        .iter()
        .map(|ext| format!("{pre}img/titles1/{name}{ext}"))
        .find(|r| source.join(r).is_file())
    else {
        return Ok(());
    };
    let raw = std::fs::read(source.join(&rel)).map_err(|_| py())?;
    let (plain, _, _) = plain_picture(&rel, raw, keys_of(&baseline, &source, &pre))?;
    let im = crate::pictures::picture::convert(
        &crate::pictures::picture::decode(&plain)?,
        crate::pictures::picture::Mode::Rgb,
    );
    let small = crate::pictures::picture::thumbnail(&im, 480, 270, crate::pictures::picture::Filter::Lanczos);
    std::fs::write(&out, crate::pictures::picture::encode(&small)?).map_err(|_| py())
}

#[derive(Default)]
pub struct RpgMaker {
    /// a scan asks for the report and the units: the extraction of the report, kept for the units
    units: Mutex<Option<(PathBuf, Vec<TextUnit>)>>,
}

impl RpgMaker {
    /// Text-bearing files anywhere in the game that no collector parses (custom scenario files, CSV, help…).
    fn unrecognized(source: &Path, det: &Value) -> Vec<Value> {
        let pre = prefix_of(det);
        let cr = source.join(&pre);
        let covered = [cr.join("data"), cr.join("js"), cr.join("data_encrypted")];
        let mut out = Vec::new();
        fn walk(d: &Path, rel: &str, source: &Path, cr: &Path, covered: &[PathBuf], out: &mut Vec<Value>) -> bool {
            let Ok(rd) = std::fs::read_dir(d) else { return false };
            let (mut dirs, mut files) = (Vec::new(), Vec::new());
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if e.path().is_dir() { dirs.push(name) } else { files.push(name) }
            }
            for fname in files {
                let f = d.join(&fname);
                let low = suffix(&fname).to_lowercase();
                let r = if rel.is_empty() { fname.clone() } else { format!("{rel}/{fname}") };
                if matches!(low.as_str(), ".rvdata2" | ".rxdata" | ".rvdata" | ".wolf") {
                    out.push(json!({"path": r, "reason": format!("{low} files are not RPG Maker MV/MZ data")}));
                    continue;
                }
                let at_root = d == source || d == cr;
                if BINARY_EXT.contains(&low.as_str())
                    || (at_root && (TEXT_EXT.contains(&low.as_str()) || fname.to_lowercase() == "package.json"))
                {
                    continue; // binaries, or root documents that the document collector already covers
                }
                let Ok(meta) = std::fs::metadata(&f) else { continue };
                if meta.len() > 3_000_000 {
                    continue;
                }
                let Ok(raw) = std::fs::read(&f) else { continue };
                let raw = &raw[..raw.len().min(400_000)];
                if raw[..raw.len().min(4096)].contains(&0) {
                    continue;
                }
                if has_japanese(&String::from_utf8_lossy(raw)) || has_japanese(&encoding_rs::SHIFT_JIS.decode(raw).0) {
                    let ext = if low.is_empty() { "no extension" } else { low.as_str() };
                    out.push(json!({"path": r, "reason": format!(
                        "text file with Japanese ({ext}) not parsed by any collector — translate via catalog \
                         import/export if the game displays it")}));
                }
                if out.len() >= 500 {
                    return true;
                }
            }
            for name in dirs {
                let child = d.join(&name);
                if SKIP_SCAN_DIRS.contains(&name.to_lowercase().as_str()) || covered.contains(&child) {
                    continue;
                }
                let r = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
                if walk(&child, &r, source, cr, covered, out) {
                    return true;
                }
            }
            false
        }
        walk(source, "", source, &cr, &covered, &mut out);
        out
    }

    fn layout_issues(
        info: &GameInfo,
        source: &Path,
        units: &[TextUnit],
        tr: &HashMap<String, String>,
        opts: &Opts,
    ) -> Result<Vec<Issue>, String> {
        let font = Font::load(font_path(source, info).as_deref(), font_size(&opts.engine, info))?;
        let metrics = Metrics { font, names: HashMap::new() };
        let auto = auto_fit(&opts.engine);
        let over = opts.engine.get("message_width_override").and_then(Value::as_i64).unwrap_or(0) != 0;
        let out = metrics.run(|m| {
            let wrap_to = if over { HashMap::new() } else { message_widths(units, m) };
            let mut out = Vec::new();
            if !metrics.font.note.is_empty() {
                out.push(Issue::new("info", "layout", metrics.font.note.clone()));
            }
            for u in units {
                let Some(text) = tr.get(&u.uid) else { continue };
                if u.classification != "internal" {
                    Self::layout_of(info, u, text, m, &wrap_to, auto, &mut out);
                }
            }
            out
        });
        if metrics.font.failed() {
            return Err(py());
        }
        Ok(out)
    }

    fn layout_of(
        info: &GameInfo,
        u: &TextUnit,
        text: &str,
        m: &Measurer,
        wrap_to: &HashMap<i64, f64>,
        auto: bool,
        out: &mut Vec<Issue>,
    ) {
        let issue = |sev: &str, msg: String| {
            let mut i = Issue::new(sev, "layout", msg).file(&u.file).uid(&u.uid).preview(preview(text, 80));
            i.locator = u.locator.clone();
            i
        };
        let in_window = IN_MESSAGE_WINDOW.contains(&u.kind.as_str());
        let reflow = u.line_policy == "reflow";
        if let Some(mut own) = u.max_width.filter(|w| *w != 0) {
            let mut is_float = false;
            let mut limit = own as f64;
            if u.kind == "name-line" {
                own = own.max(info.message_width()); // written as the first message line: the whole message width
                limit = own as f64;
            } else if u.kind == "message"
                && let Some(w) = wrap_to.get(&own)
            {
                limit = *w; // the game's own box can be narrower than the window
                is_float = true;
            }
            let most = if u.kind != "message" { u.max_lines } else { None };
            let r = fit(text, m, limit, most, reflow);
            if r.overflow {
                let widest = max_of(&r.widths);
                let scale = limit / widest;
                let shown = shown_width(limit, is_float);
                if auto && !in_window && scale >= MIN_FIT {
                    out.push(issue(
                        "info",
                        format!("shrinks to fit in game ({} font size; {widest:.0}px in {shown}px)", pct(scale)),
                    ));
                } else {
                    out.push(issue("warning", format!("text wider than its window ({widest:.0}px > {shown}px)")));
                }
            } else if r.too_many_lines {
                let n = most.unwrap_or(0);
                let fewer =
                    if auto && !in_window && reflow { wrap_into_lines(text, m, limit, n, MIN_FIT) } else { None };
                if let Some(fewer) = fewer {
                    let widest = fewer.iter().map(|x| m.width(x)).fold(f64::NEG_INFINITY, f64::max);
                    out.push(issue(
                        "info",
                        format!(
                            "fits in {} lines, shrunk in game to {} font size",
                            fewer.len(),
                            pct(f64::min(1.0, limit / widest))
                        ),
                    ));
                } else {
                    out.push(issue("warning", format!("{} lines > {n} available", r.lines.len())));
                }
            }
        } else if matches!(u.scope.as_str(), "plugins" | "ui" | "database" | "scripts") && !reflow {
            let widest = |s: &str| s.split('\n').map(|x| m.width(x)).fold(0.0, f64::max);
            let (src_w, dst_w) = (widest(&u.source), widest(text));
            if src_w != 0.0 && dst_w > src_w * 1.35 && dst_w - src_w > 40.0 {
                // the real window is unknown (the Japanese text's width is only a hint, tiny for short labels): auto-fit
                // shrinks the line in game, so warn only when even its smallest size would not fit a generous estimate
                let share = pct(dst_w / src_w);
                if auto && dst_w * MIN_FIT <= f64::max(src_w * 1.35, 160.0) {
                    out.push(issue(
                        "info",
                        format!(
                            "custom window/panel: English is {share} of the Japanese width — shrinks to fit in game if needed"
                        ),
                    ));
                } else {
                    out.push(issue(
                        "warning",
                        format!(
                            "custom window/panel: English is {share} of the Japanese width ({dst_w:.0}px vs {src_w:.0}px) \
                             — check for clipping"
                        ),
                    ));
                }
            }
        }
    }
}

/// What opens this game's pictures: RPG Maker's own encryption, or an LQ_Assets loader's.
#[derive(Clone, Copy)]
struct Keys {
    system: Option<[u8; 16]>,
    lqa: Option<super::lqassets::Key>,
}

fn keys_of(baseline: &Path, source: &Path, prefix: &str) -> Keys {
    Keys { system: system_key(baseline, source, prefix), lqa: super::lqassets::key_of(&source.join(prefix)) }
}

/// The name an LQ_Assets loader locks a file under: its path from the content folder.
fn lqa_name(rel: &str) -> &str {
    rel.strip_prefix("www/").unwrap_or(rel)
}

/// images.load_system_key: System.json's key, else one derived from an encrypted picture of the game.
fn system_key(baseline: &Path, source: &Path, prefix: &str) -> Option<[u8; 16]> {
    let parse = |p: &Path| rmgame::read_json(p).ok().and_then(|s| key_of_system(&s));
    if let Some(k) = parse(&baseline.join(format!("{prefix}data/System.json"))) {
        return Some(k);
    }
    let cr = source.join(prefix);
    if let Some(k) = parse(&cr.join("data").join("System.json")) {
        return Some(k);
    }
    for d in ["img/system", "img/pictures", "img/titles1"] {
        for e in std::fs::read_dir(cr.join(d)).into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().to_lowercase();
            if (name.ends_with(".rpgmvp") || name.ends_with(".png_"))
                && let Some(k) = std::fs::read(e.path()).ok().and_then(|raw| recover_key(&raw))
            {
                return Some(k);
            }
        }
    }
    None
}

const RPGMV_SIGNATURE: &[u8] = b"RPGMV\0\0\0";
const PNG_HEAD: [u8; 16] = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 0x0d, 0x49, 0x48, 0x44, 0x52];

fn key_of_system(system: &Value) -> Option<[u8; 16]> {
    let k = system.get("encryptionKey")?.as_str()?;
    if k.len() != 32 || !k.is_ascii() {
        return None;
    }
    let mut out = [0u8; 16];
    for (i, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(&k[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

/// crypto.recover_key: the key from any encrypted PNG (its first bytes are always the same).
fn recover_key(raw: &[u8]) -> Option<[u8; 16]> {
    if !raw.starts_with(RPGMV_SIGNATURE) || raw.len() < 32 {
        return None;
    }
    let mut out = [0u8; 16];
    for i in 0..16 {
        out[i] = raw[16 + i] ^ PNG_HEAD[i];
    }
    Some(out)
}

fn is_encrypted(path: &str) -> bool {
    let low = suffix(path.rsplit('/').next().unwrap_or(path)).to_lowercase();
    matches!(low.as_str(), ".rpgmvp" | ".rpgmvo" | ".rpgmvm" | ".png_" | ".ogg_" | ".m4a_")
}

/// (the plain file, the key, the header of an encrypted file)
type Plain = (Vec<u8>, Option<[u8; 16]>, Vec<u8>);

/// images.read_image's bytes: the picture's plain file, and the header an encrypted one keeps.
fn plain_picture(rel: &str, raw: Vec<u8>, keys: Keys) -> Result<Plain, String> {
    if super::lqassets::is_locked(&raw) {
        let plain = keys.lqa.and_then(|k| super::lqassets::open(&k, lqa_name(rel), &raw)).ok_or_else(py)?;
        return Ok((plain, None, Vec::new()));
    }
    let key = keys.system;
    if !is_encrypted(rel) {
        return Ok((raw, None, Vec::new()));
    }
    let k = key.or_else(|| recover_key(&raw)).ok_or_else(py)?;
    if !raw.starts_with(RPGMV_SIGNATURE) {
        return Err(py());
    }
    let header = raw[..16.min(raw.len())].to_vec();
    let mut plain = raw[16.min(raw.len())..].to_vec();
    for (b, x) in plain.iter_mut().zip(k) {
        *b ^= x;
    }
    Ok((plain, Some(k), header))
}

/// The written picture or the problems of one edit.
fn edited_picture(source: &Path, rel: &str, spec: &Value, keys: Keys) -> Result<EditedPicture, String> {
    let src = source.join(rel);
    if !src.is_file() {
        return Ok(EditedPicture::Missing);
    }
    let raw = std::fs::read(&src).map_err(|_| py())?;
    let lqa = keys.lqa.filter(|_| super::lqassets::is_locked(&raw));
    let (plain, k, header) = plain_picture(rel, raw, keys)?;
    let (data, problems) = crate::pictures::picture::apply_spec(&plain, spec)?;
    let mut data = data.map(|mut d| {
        if let Some(k) = k {
            for (b, x) in d.iter_mut().zip(k) {
                *b ^= x;
            }
            let mut out = header.clone();
            out.extend(d);
            out
        } else {
            d
        }
    });
    if let (Some(k), Some(plain)) = (lqa, &data) {
        data = Some(super::lqassets::lock(&k, lqa_name(rel), plain).ok_or_else(py)?);
    }
    Ok(EditedPicture::Done(data, problems))
}

enum EditedPicture {
    Missing,
    Done(Option<Vec<u8>>, Vec<String>),
}

impl GameType for RpgMaker {
    fn writes_pictures(&self) -> bool {
        true
    }

    fn picture_reader(&self, baseline: &Path, source: &Path, det: &Value) -> Option<super::PictureReader> {
        let key = keys_of(baseline, source, &prefix_of(det));
        let source = source.to_path_buf();
        Some(Box::new(move |rel| {
            let raw = std::fs::read(source.join(rel)).ok()?;
            plain_picture(rel, raw, key).ok().map(|p| p.0)
        }))
    }

    fn install_notes(&self, _det: &Value, applied: &[(String, String)]) -> Vec<String> {
        let mut notes = vec![
            "Close the game and back up its folder.".to_string(),
            "Copy the contents of this patch next to Game.exe and merge folders, replacing files.".to_string(),
            "Existing saves may keep Japanese names that were stored inside the save.".to_string(),
        ];
        if applied.iter().any(|(rel, _)| rel.contains("GameTL_Presentation")) {
            notes.push(
                "This patch adds js/plugins/GameTL_Presentation.js (font size / wrapping) and enables it in plugins.js."
                    .to_string(),
            );
        }
        notes
    }

    fn detect(&self, path: &Path) -> Result<Option<Value>, String> {
        let root = super::game_root(path);
        if !root.is_dir() {
            return Ok(None);
        }
        const ID: &str = "rpgmaker-mvmz";
        let name = file_name(&root);
        let Some(cr) = rmgame::content_root(&root) else {
            let exe_like = root.join("nw.dll").exists() || root.join("Game.exe").exists();
            let rgss_pack = std::fs::read_dir(&root).into_iter().flatten().flatten().any(|e| {
                let n = e.file_name().to_string_lossy().to_lowercase();
                n.contains(".rgss") && n.rfind(".rgss").is_some()
            });
            if exe_like && root.join("package.json").exists() && !rgss_pack {
                let w = "NW.js game found but data/ and js/ are not visible (archive/packed build) — unsupported";
                return Ok(Some(detected(
                    ID,
                    "RPG Maker MV/MZ (packed?)",
                    "unknown",
                    0.3,
                    "",
                    &name,
                    json!({}),
                    vec![w.to_string()],
                )));
            }
            return Ok(None);
        };
        let (engine, version) = rmgame::engine_version(&cr);
        let www = cr != root;
        let system = rmgame::read_json(&cr.join("data").join("System.json"))?;
        let on = |k: &str| system.get(k).is_some_and(crate::library::truthy);
        let mut details = json!({
            "layout": if www { file_name(&cr) } else { "flat".to_string() },
            "encrypted_images": on("hasEncryptedImages"),
            "encrypted_audio": on("hasEncryptedAudio"),
            "has_key": on("encryptionKey"),
            "locale": system.get("locale").cloned().unwrap_or(json!("")),
        });
        let mut warnings = Vec::new();
        let markers: Vec<&str> = [".translation_backup_ja", ".translation", "ManualTransFile.json", "patch"]
            .into_iter()
            .filter(|m| root.join(m).exists())
            .collect();
        if !markers.is_empty() {
            details["prior_translation_markers"] = json!(markers);
            warnings.push(format!(
                "This folder contains traces of an earlier translation ({}). Import an untouched Japanese copy, or pass a \
                 baseline overlay folder.",
                markers.join(", ")
            ));
        }
        let commands = system
            .get("terms")
            .filter(|t| crate::library::truthy(t))
            .and_then(|t| t.get("commands"))
            .filter(|c| crate::library::truthy(c))
            .cloned()
            .unwrap_or(json!([]));
        let title = system.get("gameTitle").map_or(String::new(), crate::pystr::str_value);
        if !rmgame::json_has_japanese(&commands) && !has_japanese(&title) {
            warnings
                .push("System terms contain no Japanese: the game may already be translated or not Japanese.".into());
        }
        let shown =
            if system.get("gameTitle").is_some_and(crate::library::truthy) { title.as_str() } else { name.as_str() };
        let content = if www { file_name(&cr) } else { String::new() };
        Ok(Some(detected(ID, &engine, &version, 0.95, &content, &crate::text::clean_title(shown), details, warnings)))
    }

    fn baseline_reader<'a>(&self, game: &'a Path, det: &'a Value) -> super::FileReader<'a> {
        let pre = prefix_of(det);
        let cr = game.join(&pre);
        let enc = super::rmdataenc::find(&cr);
        Box::new(move |rel| {
            let file = rel.strip_prefix(&format!("{pre}data/"))?;
            enc.as_ref()?.plain(&cr, file)
        })
    }

    fn baseline_files(&self, game: &Path, det: &Value) -> Result<Vec<(String, String)>, String> {
        let pre = prefix_of(det);
        let cr = game.join(&pre);
        let mut out = Vec::new();
        for rel in super::sorted_files(&cr.join("data"), "json") {
            out.push((format!("{pre}data/{rel}"), "data".to_string()));
        }
        // the DataEncryption plugin's shuffled database files, read as plain data files
        if let Some(enc) = super::rmdataenc::find(&cr) {
            for rel in enc.readable(&cr, &pre) {
                out.push((rel, "data".to_string()));
            }
        }
        if cr.join("js").join("plugins.js").is_file() {
            out.push((format!("{pre}js/plugins.js"), "runtime".to_string()));
        }
        for f in rmgame::glob(&cr.join("js").join("plugins"), "js") {
            out.push((format!("{pre}js/plugins/{}", file_name(&f)), "js".to_string()));
        }
        for name in ["rmmz_core.js", "rpg_core.js"] {
            if cr.join("js").join(name).is_file() {
                out.push((format!("{pre}js/{name}"), "engine".to_string()));
            }
        }
        if cr.join("fonts").join("gamefont.css").is_file() {
            out.push((format!("{pre}fonts/gamefont.css"), "font".to_string()));
        }
        for f in table_files(&cr) {
            let rel = f.strip_prefix(&cr).map_err(|e| e.to_string())?.to_string_lossy().replace('\\', "/");
            out.push((format!("{pre}{rel}"), "document".to_string()));
        }
        for f in csv_files(&cr) {
            let rel = f.strip_prefix(&cr).map_err(|e| e.to_string())?.to_string_lossy().replace('\\', "/");
            out.push((format!("{pre}{rel}"), "document".to_string()));
        }
        for (base, p) in [(game.to_path_buf(), String::new()), (cr.clone(), pre.clone())] {
            let Ok(rd) = std::fs::read_dir(&base) else { continue };
            for e in rd.flatten() {
                let path = e.path();
                let name = file_name(&path);
                let low = suffix(&name).to_lowercase();
                if path.is_file()
                    && (TEXT_EXT.contains(&low.as_str()) || name.to_lowercase() == "package.json")
                    && std::fs::metadata(&path).is_ok_and(|m| m.len() < 5_000_000)
                {
                    out.push((format!("{p}{name}"), "document".to_string()));
                }
            }
        }
        Ok(out)
    }

    fn inventory(&self, baseline: &Path, det: &Value, opts: &Opts) -> Result<Report, String> {
        let source = opts.source.as_deref().ok_or("the game folder is missing")?;
        let info = info_of(baseline, det, &opts.source_files)?;
        let root = baseline.join(&info.prefix);
        let include = opts.engine.get("include_comments").is_some_and(crate::library::truthy);
        let ex = Extractor::new(&info, &root, include).run()?;
        let mut rep = Report::new();
        for u in &ex.units {
            let scope = rep.counts.entry(u.scope.clone()).or_insert_with(|| json!({}));
            if let Some(s) = scope.as_object_mut() {
                let n = s.get(&u.kind).and_then(Value::as_i64).unwrap_or(0) + 1;
                s.insert(u.kind.clone(), json!(n));
            }
            if u.selected {
                let n = rep.characters.get(&u.scope).and_then(Value::as_i64).unwrap_or(0);
                rep.characters.insert(u.scope.clone(), json!(n + u.source.chars().count() as i64));
            }
            if u.classification == "uncertain" {
                let n = rep.uncertain.get(&u.scope).and_then(Value::as_i64).unwrap_or(0);
                rep.uncertain.insert(u.scope.clone(), json!(n + 1));
            }
            let s = rep.samples.entry(u.kind.clone()).or_insert_with(|| json!([]));
            if let Some(a) = s.as_array_mut()
                && a.len() < 5
            {
                a.push(json!(preview(&u.source, 70)));
            }
        }
        rep.unsupported = ex.unsupported.clone();
        rep.unrecognized = ex.unrecognized.clone();
        rep.unrecognized.extend(Self::unrecognized(source, det));
        let named = format!("{}\n{}", plugin_image_text(&info, baseline), ex.script_text.join("\n"));
        rep.images = inventory_images(&info, source, &Named::new(named), &ex.picture_refs);
        rep.notes.push(json!(format!(
            "{} {}; screen {}×{}; font {} {}px",
            info.engine, info.version, info.screen_w, info.screen_h, info.font_file, info.font_size
        )));
        if !ex.name_lines.is_empty() {
            rep.notes.push(json!(format!(
                "{} recurring first-line speaker names detected (kept on their own line)",
                ex.name_lines.len()
            )));
        }
        *self.units.lock().unwrap() = Some((baseline.to_path_buf(), ex.units));
        Ok(rep)
    }

    fn extract(&self, baseline: &Path, det: &Value, opts: &Opts) -> Result<Vec<TextUnit>, String> {
        if let Some((tree, units)) = self.units.lock().unwrap().take()
            && tree == baseline
        {
            return Ok(units);
        }
        let info = info_of(baseline, det, &opts.source_files)?;
        let root = baseline.join(&info.prefix);
        let include = opts.engine.get("include_comments").is_some_and(crate::library::truthy);
        Ok(Extractor::new(&info, &root, include).run()?.units)
    }

    fn apply(
        &self,
        baseline: &Path,
        work: &Path,
        units: &[TextUnit],
        tr: &HashMap<String, String>,
        opts: &Opts,
    ) -> Result<ApplyResult, String> {
        let source = opts.source.as_deref().ok_or("the game folder is missing")?;
        let info = info_of(baseline, &opts.det, &opts.source_files)?;
        let mut res = Applier::new(&info, baseline, source, work, &opts.engine, units, tr)?.run()?;
        super::rmdataenc::release_written(source, baseline, work, &info.prefix, &mut res)?;
        if opts.image_specs.is_empty() {
            return Ok(res);
        }
        let key = keys_of(baseline, source, &info.prefix);
        let done = super::side_by_side(&opts.image_specs, super::cores(), |(rel, spec)| {
            let out = edited_picture(source, rel, spec, key)?;
            if let EditedPicture::Done(Some(data), _) = &out {
                let dest = work.join(rel);
                if let Some(d) = dest.parent() {
                    std::fs::create_dir_all(d).map_err(|_| py())?;
                }
                std::fs::write(&dest, data).map_err(|_| py())?;
            }
            Ok::<_, String>(out)
        });
        for ((rel, _), out) in opts.image_specs.iter().zip(done) {
            match out? {
                EditedPicture::Missing => {
                    res.issues.push(Issue::new("error", "image", "source image missing").file(rel))
                }
                EditedPicture::Done(data, problems) => {
                    for p in problems {
                        let bad = ["outside", "dimensions", "alpha", "verification"].iter().any(|w| p.contains(w));
                        res.issues.push(Issue::new(if bad { "error" } else { "warning" }, "image", p).file(rel));
                    }
                    if data.is_some() {
                        res.changed.push((rel.clone(), "image".to_string()));
                    }
                }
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
        Ok(super::rmvalidate::recover(baseline, patched, units))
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
        let source = opts.source.clone().ok_or("the game folder is missing")?;
        let info = info_of(baseline, &opts.det, &opts.source_files)?;
        let mut v = Validator::new(&info, baseline, work, units, tr, &opts.statuses, applied, &opts.keep_terms);
        v.gameplay_paths = &opts.gameplay_paths;
        v.run()?;
        let Validator { mut issues, audit_counts, audit_rows, .. } = v;
        issues.extend(Self::layout_issues(&info, &source, units, tr, opts)?);
        let pictures: Vec<&str> = applied.iter().filter(|(_, role)| role == "image").map(|(r, _)| r.as_str()).collect();
        let key = keys_of(baseline, &source, &info.prefix);
        let read = |tree: &Path, rel: &str| -> Result<crate::pictures::picture::Image, String> {
            let raw = std::fs::read(tree.join(rel)).map_err(|_| py())?;
            crate::pictures::picture::decode(&plain_picture(rel, raw, key)?.0)
        };
        let checked = super::side_by_side(&pictures, super::cores(), |rel| -> Result<Vec<String>, String> {
            let (old, new) = (read(&source, rel)?, read(work, rel)?);
            let mut out = Vec::new();
            if (old.w, old.h) != (new.w, new.h) {
                out.push(format!("size {} ≠ original {}", new.size_text(), old.size_text()));
            }
            if old.mode.has_alpha() != new.mode.has_alpha() {
                return Err(py()); // its message names Pillow's modes
            }
            Ok(out)
        });
        for (rel, found) in pictures.iter().zip(checked) {
            for p in found? {
                issues.push(Issue::new("error", "image", p).file(rel));
            }
        }
        opts.audit_counts = Value::Object(audit_counts);
        opts.audit_rows = audit_rows;
        Ok(issues)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_key_comes_back_from_any_encrypted_picture() {
        use super::{PNG_HEAD, RPGMV_SIGNATURE, recover_key};
        let key: [u8; 16] = *b"0123456789abcdef";
        let mut raw = RPGMV_SIGNATURE.to_vec();
        raw.extend([0u8; 8]);
        raw.extend(PNG_HEAD.iter().zip(key).map(|(p, k)| p ^ k));
        raw.extend(b"the rest of the picture");
        assert_eq!(recover_key(&raw), Some(key));
        assert_eq!(recover_key(b"not encrypted"), None);
        assert_eq!(recover_key(&raw[..20]), None); // cut short
    }

    #[test]
    fn rounding_like_python() {
        assert_eq!(super::pct(0.125), "12%");
        assert_eq!(super::pct(0.135), "14%");
        assert_eq!(format!("{:.0} {:.0} {:.0}", 612.5, 613.5, 0.5), "612 614 0");
    }
}
