//! Pictures for other tools (gametl/imagetransfer.py, agentpictures.py, api.py `_transfer`, `m_export_pictures`,
//! `m_import_pictures`, `m_agent_*`) and the game's cover (`m_set_cover`, `m_reset_cover`).
//!
//! Export writes plain PNGs with a manifest; Import takes back the ones that changed. An outside AI agent gets the whole
//! plain pictures plus GameTL's saved OCR hints, and what it finishes replaces the game picture like an import. A picture
//! only the Python engine reads moves the whole job there, before anything is written.
use crate::adapters::{CANT_READ, PictureReader};
use crate::pictures::picture::{self, Filter, Image, Mode};
use crate::pictures::picturepage::NO_PICTURES;
use crate::pictures::picturepage::{found_boxes, lock, reader_of, set_status};
use crate::pictures::redraw::remove_key;
use crate::project::Project;
use crate::pyjson;
use crate::store::{Library, path_str, sha256_hex, str_of};
use crate::tasks::Hub;
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

type Result<T> = std::result::Result<T, String>;

const MANIFEST: &str = "gametl-pictures.json";
const README: &str = "HOW TO USE.txt";
const AGENT_FOLDER: &str = "agent-pictures";
const AGENT_MANIFEST: &str = "pictures.json";
const AGENT_TASK: &str = "AGENT TASK.md";
/// crop file → sha256 of the translated file already taken in
const AGENT_STATE: &str = ".collected.json";
const NO_TEXT: &str = "no-text.txt";
const DONE: &str = "DONE.txt";
/// seconds a file must stay unchanged before it is read (the agent may be writing)
const SETTLE: f64 = 2.0;
const AGENT_META: &str = "agent_pictures";

use crate::store::e;

fn text<'a>(p: &'a Map<String, Value>, k: &str) -> Result<&'a str> {
    p.get(k).and_then(Value::as_str).ok_or_else(|| format!("missing argument: '{k}'"))
}

/// Path.write_text: a text file with this system's line ends.
fn write_text(path: &Path, content: &str) -> Result<()> {
    let text = if cfg!(windows) { content.replace('\n', "\r\n") } else { content.to_string() };
    std::fs::write(path, text).map_err(e)
}

fn log_line(hub: &Hub, gid: &str, line: &str) {
    hub.send_json(&json!({"event": "log", "game": gid, "text": line}));
}

/// Paths of the pictures still to check, in the order of Project.image_rows.
fn still_to_check(pr: &Project) -> Result<Vec<String>> {
    let rows =
        pr.db.rows("SELECT path FROM images WHERE status='unreviewed' ORDER BY priority, path", &[]).map_err(e)?;
    Ok(rows.iter().filter_map(|r| r.get("path").and_then(Value::as_str).map(String::from)).collect())
}

fn has_boxes(found: &Map<String, Value>, path: &str) -> bool {
    found.get(path).is_some_and(crate::library::truthy)
}

fn transfer_message(gid: &str, kind: &str, state: Value) -> Value {
    let mut m = json!({"event": "transfer", "game": gid, "kind": kind});
    if let (Some(all), Value::Object(more)) = (m.as_object_mut(), state) {
        all.extend(more);
    }
    m
}

/// api._transfer: runs `work` in the background; {"event": "transfer", "game", "kind", "state": running|done|failed,
/// "result" | "error"} reports it. One per game at a time. When a picture turns out to be one only the Python engine
/// reads, it gets the same request.
fn transfer<F>(hub: &Arc<Hub>, gid: &str, pdir: &Path, kind: &str, work: F) -> Result<Value>
where
    F: FnOnce(&Project, &Hub, &str) -> Result<Value> + Send + 'static,
{
    if hub.transfer_of(gid).is_some() {
        return Err("Wait for the picture export or import that is running to finish.".into());
    }
    hub.transfer_event(&transfer_message(gid, kind, json!({"state": "running"})));
    let (hub, gid, pdir, kind) = (hub.clone(), gid.to_string(), pdir.to_path_buf(), kind.to_string());
    std::thread::spawn(move || {
        let answer = Library::open()
            .map_err(e)
            .and_then(|lib| Project::open(&lib, &path_str(&pdir)))
            .and_then(|pr| work(&pr, &hub, &gid));
        let over = |state: Value| transfer_message(&gid, &kind, state);
        match answer {
            Ok(result) => hub.transfer_event(&over(json!({"state": "done", "result": result}))),
            Err(m) => hub.transfer_event(&over(json!({"state": "failed", "error": m}))),
        }
    });
    Ok(json!({"started": true}))
}

/// Project.load_image: a picture of the game.
fn load_image(reader: &PictureReader, path: &str) -> Result<Image> {
    picture::decode(&reader(path).ok_or(CANT_READ)?)
}

// ---------------------------------------------------------------------- export
/// imagetransfer.export_name: img/pictures/タイトル.png_ → pictures/タイトル.png (one sub-folder per game folder, plain PNG).
fn export_name(rel: &str) -> String {
    let mut parts: Vec<&str> = rel.split('/').collect();
    if parts.len() > 2 && matches!(parts[0], "img" | "www") {
        parts.drain(..if parts[0] == "img" { 1 } else { 2 });
    }
    let last = parts.pop().unwrap_or("");
    let low = last.to_lowercase();
    let cut = [".png_", ".rpgmvp", ".png"].iter().find(|s| low.ends_with(**s)).map_or(0, |s| s.len());
    let stem: String = last.chars().take(last.chars().count() - cut).collect();
    parts.iter().map(|p| format!("{p}/")).collect::<String>() + &stem + ".png"
}

fn mode_name(im: &Image) -> &'static str {
    match (im.palette, im.mode) {
        (true, _) => "P",
        (_, Mode::L) => "L",
        (_, Mode::La) => "LA",
        (_, Mode::Rgb) => "RGB",
        (_, Mode::Rgba) => "RGBA",
    }
}

/// m_export_pictures: Export Pictures to Translate: plain PNGs (+ HOW TO USE.txt) into "<folder>/<game> - pictures to
/// translate" for another AI tool or image editor. None: the Python engine reads this game's pictures.
pub fn export_pictures(lib: &Library, hub: &Arc<Hub>, p: &Map<String, Value>) -> Result<Value> {
    let pr = Project::open(lib, text(p, "game")?)?;
    if reader_of(&pr)?.is_none() {
        return Err(NO_PICTURES.into());
    }
    let only_text = p.get("only_text").is_none_or(crate::library::truthy);
    let folder = text(p, "folder")?;
    let found = found_boxes(&pr)?;
    let todo = still_to_check(&pr)?;
    let paths: Vec<String> =
        if only_text { todo.iter().filter(|x| has_boxes(&found, x)).cloned().collect() } else { todo.clone() };
    if paths.is_empty() {
        return Err(format!(
            "No pictures to export: {}",
            if only_text && !todo.is_empty() {
                "no text was found in the pictures still to check yet. Export all pictures still to check, or wait \
                 for the text search."
            } else {
                "every picture has been handled already."
            }
        ));
    }
    let title = pr.title()?;
    let safe: String = title.chars().filter(|c| !"\\/:*?\"<>|".contains(*c)).collect();
    let safe = crate::pystr::strip(&safe);
    let safe = if safe.is_empty() { "game".to_string() } else { safe.to_string() };
    let dest = Path::new(folder).join(format!("{safe} - pictures to translate"));
    let (id, dir, target) = (pr.id.clone(), pr.dir.clone(), pr.target_language(lib)?);
    transfer(hub, &id, &dir, "export", move |pr, hub, gid| export_images(pr, hub, gid, &dest, &paths, &target))
}

/// imagetransfer.export_images: the pictures as PNGs + manifest. Returns {folder, count, failed}.
fn export_images(pr: &Project, hub: &Hub, gid: &str, dest: &Path, paths: &[String], target: &str) -> Result<Value> {
    let (reader, _) = reader_of(pr)?.ok_or(NO_PICTURES)?;
    let parent = dest.parent().ok_or("Export folder has no parent")?;
    let name = dest.file_name().and_then(|n| n.to_str()).ok_or("Invalid export folder name")?;
    let dest = crate::project::patch::new_folder(parent, name)?;
    let mut entries: Vec<Value> = Vec::new();
    let mut failed = Vec::new();
    for rel in paths {
        // the path may come from inside a game archive: never write outside the export folder
        if crate::project::patch::unsafe_path(&export_name(rel)) {
            log_line(hub, gid, &format!("Left out {rel}: its name points outside the export folder."));
            failed.push(rel.clone());
            continue;
        }
        let im = match load_image(&reader, rel) {
            Ok(im) => im,
            Err(m) if m == CANT_READ => {
                log_line(hub, gid, &format!("Left out {rel}: its format can't be read."));
                failed.push(rel.clone());
                continue;
            }
            Err(m) => return Err(m),
        };
        let name = export_name(rel);
        let out = dest.join(&name);
        if let Some(d) = out.parent() {
            std::fs::create_dir_all(d).map_err(e)?;
        }
        let png = picture::encode(&im)?;
        std::fs::write(&out, &png).map_err(e)?;
        // plain picture only: no found text boxes, the other tool does its own text finding
        entries.push(json!({"file": name, "path": rel, "size": [im.w, im.h], "mode": mode_name(&im),
                            "sha256": sha256_hex(&png)}));
    }
    let title = pr.title()?;
    let manifest = json!({"gametl": 1, "project": pr.id, "title": title, "source_language": pr.source_language()?,
                          "target_language": target, "pictures": entries});
    write_text(&dest.join(MANIFEST), &pyjson::dumps_indent(&manifest, 1, false))?;
    let howto = format!(
        "Pictures from {title} that still need translating.\n\n1. Translate the text in these PNG files with any AI \
         tool or image editor.\n2. Keep each file's NAME and FOLDER. Keep the size if you can (a bigger copy with the \
         same shape is resized\n   back automatically). Keep transparent areas transparent if the tool allows it.\n3. \
         In GameTL Studio: Pictures → ⋯ → Import Translated Pictures…, and choose this folder.\n\nOnly files you changed \
         are imported. Do not edit {MANIFEST}.\n"
    );
    write_text(&dest.join(README), &howto)?;
    log_line(hub, gid, &format!("Exported {} picture(s) to {}", entries.len(), path_str(&dest)));
    Ok(json!({"folder": path_str(&dest), "count": entries.len(), "failed": failed}))
}

// ---------------------------------------------------------------------- import
/// imagetransfer._restore_transparency: a tool that dropped the alpha channel filled the transparent areas with a flat
/// colour: it is keyed out again.
fn restore_transparency(original: &Image, edited: Image) -> (Image, bool) {
    if original.mode != Mode::Rgba || original.palette {
        return (edited, false);
    }
    let alpha = |im: &Image| im.data.as_chunks::<4>().0.iter().map(|p| p[3]).min().unwrap_or(255);
    if alpha(original) == 255 || (edited.mode == Mode::Rgba && alpha(&edited) < 255) {
        return (edited, false); // nothing was transparent, or the tool kept it
    }
    let rgb = picture::convert(&edited, Mode::Rgb);
    let mut counts: HashMap<[u8; 3], usize> = HashMap::new();
    let mut order: Vec<[u8; 3]> = Vec::new();
    let mut total = 0;
    for y in (0..original.h).step_by(2) {
        for x in (0..original.w).step_by(2) {
            if original.data[(y * original.w + x) * 4 + 3] == 0 {
                let c = &rgb.data[(y * rgb.w + x) * 3..][..3];
                let key = [c[0] / 8 * 8, c[1] / 8 * 8, c[2] / 8 * 8];
                let n = counts.entry(key).or_insert(0);
                if *n == 0 {
                    order.push(key);
                }
                *n += 1;
                total += 1;
            }
        }
    }
    if total == 0 {
        return (edited, false);
    }
    // max(): the first colour met among the most common ones
    let mut bg = order[0];
    for c in &order {
        if counts[c] > counts[&bg] {
            bg = *c;
        }
    }
    if (counts[&bg] as f64) < 0.6 * total as f64 {
        return (edited, false); // no flat background: left to the user
    }
    (remove_key(&rgb, bg), true)
}

/// The edited picture back at the original's size: None when its shape changed by more than `tolerance`.
fn same_size(edited: Image, w: usize, h: usize, tolerance: f64) -> Result<Option<(Image, bool)>> {
    if edited.w == w && edited.h == h {
        return Ok(Some((edited, false)));
    }
    if (edited.w as f64 / edited.h as f64 - w as f64 / h as f64).abs() > tolerance {
        return Ok(None);
    }
    if edited.palette {
        return Ok(Some((picture::resize_nearest(&edited, w, h), true))); // Pillow never blends palette pictures
    }
    Ok(Some((picture::resize(&edited, w, h, Filter::Lanczos, None), true)))
}

/// m_import_pictures: Import Translated Pictures from an exported folder (only the files that changed). Result {imported,
/// unchanged, missing, resized, transparency, problems}.
pub fn import_pictures(lib: &Library, hub: &Arc<Hub>, p: &Map<String, Value>) -> Result<Value> {
    let folder = text(p, "folder")?.to_string();
    if !Path::new(&folder).join(MANIFEST).is_file() {
        return Err(format!(
            "This folder has no {MANIFEST}. Choose the folder made by Export Pictures to Translate (the one with HOW TO \
             USE.txt)."
        ));
    }
    let pr = Project::open(lib, text(p, "game")?)?;
    if reader_of(&pr)?.is_none() {
        return Err(NO_PICTURES.into());
    }
    transfer(hub, &pr.id, &pr.dir, "import", move |pr, hub, gid| import_images(pr, hub, gid, Path::new(&folder)))
}

fn import_images(pr: &Project, hub: &Hub, gid: &str, src: &Path) -> Result<Value> {
    let (reader, _) = reader_of(pr)?.ok_or(NO_PICTURES)?;
    let raw = std::fs::read_to_string(src.join(MANIFEST)).map_err(e)?;
    let manifest: Value = serde_json::from_str(raw.trim_start_matches('\u{feff}')).map_err(e)?;
    let store = pr.dir.join("images").join("imported");
    std::fs::create_dir_all(&store).map_err(e)?;
    let (mut imported, mut missing, mut resized, mut transparency, mut problems) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let mut unchanged = 0;
    // read first: one only Python reads moves the job there before anything is stored
    let mut ready = Vec::new();
    for en in manifest.get("pictures").and_then(Value::as_array).into_iter().flatten() {
        let file = en.get("file").and_then(Value::as_str).ok_or("broken manifest: a picture has no file name")?;
        let path = en.get("path").and_then(Value::as_str).ok_or("broken manifest: a picture has no path")?;
        let f = src.join(file);
        if !f.is_file() {
            missing.push(file.to_string());
            continue;
        }
        let bytes = std::fs::read(&f).map_err(e)?;
        if en.get("sha256").and_then(Value::as_str) == Some(sha256_hex(&bytes).as_str()) {
            unchanged += 1;
            continue;
        }
        match picture::decode(&bytes) {
            Ok(edited) => ready.push((file.to_string(), path.to_string(), load_image(&reader, path)?, edited)),
            Err(reason) => problems.push(format!("{file}: {reason}")),
        }
    }
    for (file, path, original, edited) in ready {
        let (w, h) = (original.w, original.h);
        let (ew, eh) = (edited.w, edited.h);
        let Some((edited, was_resized)) = same_size(edited, w, h, 0.02)? else {
            problems.push(format!("{file}: shape changed ({ew}×{eh}, was {w}×{h}) — keep the same proportions"));
            continue;
        };
        if was_resized {
            resized.push(file.clone());
        }
        let (edited, keyed) = restore_transparency(&original, edited);
        if keyed {
            transparency.push(file.clone());
        }
        let keep = if !original.palette && matches!(original.mode, Mode::Rgb | Mode::Rgba | Mode::L) {
            original.mode
        } else {
            Mode::Rgba
        };
        let edited = picture::convert(&edited, keep);
        let digest = sha256_hex(&edited.data);
        let name = format!("{}.png", &digest[..24]);
        std::fs::write(store.join(&name), picture::encode(&edited)?).map_err(e)?;
        let spec = json!({"replacement": format!("images/imported/{name}"), "imported_from": file, "regions": []});
        set_status(pr, &path, "localized", Some(&spec))?;
        imported.push(file);
    }
    let mut line = format!("Imported {} picture(s); {unchanged} unchanged", imported.len());
    if !resized.is_empty() {
        line += &format!("; {} resized back", resized.len());
    }
    if !transparency.is_empty() {
        line += &format!("; transparency restored on {}", transparency.len());
    }
    if !problems.is_empty() {
        line += &format!("; {} problem(s)", problems.len());
    }
    log_line(hub, gid, &line);
    Ok(json!({"imported": imported, "unchanged": unchanged, "missing": missing, "resized": resized,
              "transparency": transparency, "problems": problems}))
}

// ---------------------------------------------------------------------- an outside AI agent
fn agent_folder(pr: &Project) -> PathBuf {
    pr.dir.join(AGENT_FOLDER)
}

fn agent_active(pr: &Project) -> Result<bool> {
    Ok(pr.meta(AGENT_META)?.is_some_and(|m| m.get("active").is_some_and(crate::library::truthy)))
}

fn now() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

/// Games this engine is watching.
static WATCHING: Mutex<Option<HashSet<String>>> = Mutex::new(None);

fn agent_task(src: &str, tgt: &str, n: usize, title: &str) -> String {
    format!(
        r#"# Translate the text in game pictures ({src} → {tgt})

`pictures/` holds {n} plain PNG files: the untouched pictures of the video game "{title}" (menus, buttons, titles,
signs, backgrounds with lettering). `pictures.json` has GameTL's local OCR hints for each file. Coordinates are pixels
in `[left, top, right, bottom]` order from the top-left of the whole image; right and bottom are exclusive.

For every file in `pictures/`:

1. Read its `pictures.json` entry. Use `ocr` (recognized source lines, confidence, and spatial order) to understand the
   wording and `text_regions` to help place the translations. These are hints, not ground truth: OCR can be empty,
   incomplete, duplicated, or wrong.
2. Still inspect the entire picture visually and find every piece of {src} text in it, however small or decorative.
   Translate text that OCR missed, and correct text that OCR misread. Do not run OCR again just to reproduce the hints.
3. Translate each piece into short, natural {tgt} that fits the same space (button labels stay short).
   Use the names in `pictures.json` → "glossary" whenever they appear. Keep numbers and symbols as they are.
4. Make an edited copy of the picture with the {tgt} text in place of the {src} text: the same lettering colours,
   outline, shadow, boldness and slant, aligned where the old text was. Rebuild the background under the old text so
   no trace is left. Everything that isn't text must stay exactly as it was, and transparent pixels must stay
   transparent.
5. Save it as `translated/<the same file name>`, exactly as wide and tall as the original. Write it under a
   temporary name first (for example `translated/0001.png.tmp`) and rename it when it is complete.

- A picture with no {src} text: don't save a picture for it; add its file name to `translated/{NO_TEXT}`
  (one name per line).
- Use any image tools you have (image editing or generation). Without one, Python with Pillow works: paint over
  the old text with the colours around it, then draw the {tgt} text with a bold font, matching colour and outline.
- Never change the files in `pictures/` or `{AGENT_MANIFEST}`.
- When every picture is done, create `translated/{DONE}`.

GameTL Studio watches `translated/` and puts each finished picture into the game by itself.
"#
    )
}

fn agent_manifest_entry(
    file: &str,
    path: &str,
    size: [usize; 2],
    regions: Option<&Value>,
    ocr: Option<&Value>,
) -> Value {
    let array = |v: Option<&Value>| v.and_then(Value::as_array).cloned().unwrap_or_default();
    json!({
        "file": file,
        "path": path,
        "size": size,
        "text_regions": array(regions),
        "ocr": array(ocr),
    })
}

/// agentpictures.start: the plain pictures of `paths` and saved local OCR hints for the agent.
/// Returns {folder, crops, pictures, skipped}.
fn agent_prepare(pr: &Project, lib: &Library, hub: &Hub, gid: &str, paths: &[String]) -> Result<Value> {
    let (reader, _) = reader_of(pr)?.ok_or(NO_PICTURES)?;
    let mut pictures = HashMap::new();
    for rel in paths {
        match load_image(&reader, rel) {
            Ok(im) => {
                pictures.insert(rel.clone(), im);
            }
            Err(m) if m == CANT_READ => {} // listed as skipped below
            Err(m) => return Err(m),
        }
    }
    let d = agent_folder(pr);
    if d.exists() {
        std::fs::remove_dir_all(&d).map_err(e)?; // GameTL's own folder: a new hand-off starts clean
    }
    std::fs::create_dir_all(d.join("pictures")).map_err(e)?;
    std::fs::create_dir_all(d.join("translated")).map_err(e)?;
    let found = found_boxes(pr)?;
    let ocr = pr.meta("image_text_ocr_v1")?.and_then(|v| v.as_object().cloned()).unwrap_or_default();
    let (mut entries, mut skipped) = (Vec::new(), Vec::new());
    for rel in paths {
        let Some(im) = pictures.get(rel) else {
            skipped.push(rel.clone());
            continue;
        };
        let name = format!("{:04}.png", entries.len() + 1);
        std::fs::write(d.join("pictures").join(&name), picture::encode(im)?).map_err(e)?;
        entries.push(agent_manifest_entry(&name, rel, [im.w, im.h], found.get(rel), ocr.get(rel)));
    }
    let rows = pr.db.rows("SELECT * FROM glossary ORDER BY term", &[]).map_err(e)?;
    let mut glossary = Map::new();
    for g in rows {
        let (t, tr) = (g.get("term").and_then(Value::as_str), g.get("translation"));
        if let (Some(term), Some(tr)) = (t, tr.filter(|x| crate::library::truthy(x))) {
            glossary.insert(term.to_string(), tr.clone());
        }
    }
    let (title, src, tgt) = (pr.title()?, pr.source_language()?, pr.target_language(lib)?);
    let n = entries.len();
    let manifest = json!({
        "gametl": 1,
        "ocr_schema": {
            "version": 1,
            "box": "[left, top, right, bottom] pixels; origin top-left; right/bottom exclusive",
            "text_regions": "merged placement hints; may include a repeated copy not present in ocr",
            "ocr": "recognized source-text lines with box, confidence (0..1), and zero-based top-to-bottom/left-to-right spatial order"
        },
        "game": title,
        "source_language": src,
        "target_language": tgt,
        "glossary": glossary,
        "pictures": entries
    });
    write_text(&d.join(AGENT_MANIFEST), &pyjson::dumps_indent(&manifest, 1, false))?;
    write_text(&d.join(AGENT_TASK), &agent_task(&src, &tgt, n, &title))?;
    pr.set_meta(AGENT_META, &json!({"active": n > 0, "total": n, "started": now()}))?;
    let shown = paths.len() - skipped.len();
    let mut line = format!("Prepared {shown} picture(s) for an AI agent in {}", path_str(&d));
    if !skipped.is_empty() {
        line += &format!("; {} picture(s) in a format that can't be read skipped", skipped.len());
    }
    log_line(hub, gid, &line);
    Ok(json!({"folder": path_str(&d), "crops": n, "pictures": shown, "skipped": skipped}))
}

/// agentpictures.prompt: the short message the user pastes into the agent.
fn agent_prompt(pr: &Project, lib: &Library) -> Result<String> {
    Ok(format!(
        "Please translate the text in the pictures of the game \"{}\" ({} → {}). Everything you need is in this \
         folder:\n{}\nRead \"{AGENT_TASK}\" there and follow it.",
        pr.title()?,
        pr.source_language()?,
        pr.target_language(lib)?,
        path_str(&agent_folder(pr))
    ))
}

/// m_agent_start: Translate with an AI Agent: the text areas found in the pictures still to check go into the project's
/// agent-pictures folder. Result {crops, pictures, skipped, prompt, folder}; finished crops then come back by themselves
/// ("agent" events).
pub fn agent_start(lib: &Library, hub: &Arc<Hub>, p: &Map<String, Value>) -> Result<Value> {
    let pr = Project::open(lib, text(p, "game")?)?;
    if reader_of(&pr)?.is_none() {
        return Err(NO_PICTURES.into());
    }
    let todo = still_to_check(&pr)?;
    if todo.is_empty() {
        return Err("Every picture has been handled already.".into());
    }
    // like the "Has Text" tab: only pictures where the text finder found text (`only_text: false` sends them all)
    let only_text = p.get("only_text").is_none_or(crate::library::truthy);
    let paths: Vec<String> = if only_text {
        let found = found_boxes(&pr)?;
        todo.into_iter().filter(|x| has_boxes(&found, x)).collect()
    } else {
        todo
    };
    if paths.is_empty() {
        return Err("No text was found in the pictures still to check yet. Wait for the text search to finish.".into());
    }
    let hub_for_work = hub.clone();
    let gid = pr.id.clone();
    let done = transfer(hub, &gid, &pr.dir, "agent", move |pr, hub, gid| {
        let lib = Library::open().map_err(e)?;
        let mut res = agent_prepare(pr, &lib, hub, gid, &paths)?;
        if res.get("crops").and_then(Value::as_i64).unwrap_or(0) == 0 {
            return Err("None of these pictures can be read to send.".into());
        }
        watch_agent(&hub_for_work, gid, &pr.dir);
        res["prompt"] = json!(agent_prompt(pr, &lib)?);
        res["folder"] = json!(path_str(&agent_folder(pr)));
        Ok(res)
    })?;
    Ok(done)
}

/// m_agent_stop: Stop Waiting for the AI Agent (whichever engine watches it reads this).
pub fn agent_stop(lib: &Library, hub: &Hub, p: &Map<String, Value>) -> Result<Value> {
    let pr = Project::open(lib, text(p, "game")?)?;
    let mut meta = match pr.meta(AGENT_META)? {
        Some(Value::Object(m)) => m,
        _ => Map::new(),
    };
    meta.insert("active".into(), json!(false));
    pr.set_meta(AGENT_META, &Value::Object(meta))?;
    hub.send_json(&json!({"event": "agent", "game": pr.id, "active": false}));
    Ok(json!({"active": false}))
}

/// m_agent_reload: Reload Latest from the AI Agent. Watching stops once everything is in; this starts it again, so
/// pictures the agent saved again are taken in.
pub fn agent_reload(lib: &Library, hub: &Arc<Hub>, p: &Map<String, Value>) -> Result<Value> {
    let pr = Project::open(lib, text(p, "game")?)?;
    if !agent_folder(&pr).join(AGENT_MANIFEST).is_file() {
        return Err("No AI agent folder for this game yet. Use \"Translate with external AI…\" first.".into());
    }
    let mut meta = match pr.meta(AGENT_META)? {
        Some(Value::Object(m)) => m,
        _ => Map::new(),
    };
    meta.insert("active".into(), json!(true));
    pr.set_meta(AGENT_META, &Value::Object(meta))?;
    watch_agent(hub, &pr.id, &pr.dir);
    hub.send_json(&json!({"event": "agent", "game": pr.id, "active": true}));
    Ok(json!({"active": true}))
}

/// agentpictures.collect: takes in the crops the agent finished since the last call. Returns {new, problems, done, total,
/// finished, waiting}.
fn agent_collect(pr: &Project, reader: &PictureReader, hub: &Hub, gid: &str) -> Result<Value> {
    let d = agent_folder(pr);
    let empty = json!({"new": [], "problems": [], "done": 0, "total": 0, "finished": false, "waiting": 0});
    let Ok(raw) = std::fs::read_to_string(d.join(AGENT_MANIFEST)) else { return Ok(empty) };
    let manifest: Value = serde_json::from_str(&raw).map_err(e)?;
    let entries = manifest.get("pictures").and_then(Value::as_array).cloned().unwrap_or_default();
    let state_file = d.join(AGENT_STATE);
    let mut seen: Map<String, Value> = match std::fs::read_to_string(&state_file) {
        Ok(s) => serde_json::from_str(&s).map_err(e)?,
        Err(_) => Map::new(),
    };
    let tr = d.join("translated");
    let no_text: HashSet<String> = std::fs::read_to_string(tr.join(NO_TEXT))
        .map(|s| s.split_whitespace().map(String::from).collect())
        .unwrap_or_default();
    let store = pr.dir.join("images").join("agent");
    std::fs::create_dir_all(&store).map_err(e)?;
    let (mut new, mut problems) = (Vec::new(), Vec::new());
    let (mut done, mut waiting) = (0, 0);
    let moment = now();
    for en in &entries {
        let file = en.get("file").and_then(Value::as_str).unwrap_or("").to_string();
        let path = en.get("path").and_then(Value::as_str).unwrap_or("").to_string();
        let f = tr.join(&file);
        if !f.is_file() {
            done += i64::from(no_text.contains(&file));
            continue;
        }
        let changed = std::fs::metadata(&f).and_then(|m| m.modified()).map_err(e)?;
        let at = changed.duration_since(std::time::UNIX_EPOCH).map_or(0.0, |x| x.as_secs_f64());
        if moment - at < SETTLE {
            waiting += 1;
            continue; // still being written
        }
        let bytes = std::fs::read(&f).map_err(e)?;
        let sha = sha256_hex(&bytes);
        if seen.get(&file).and_then(Value::as_str) == Some(sha.as_str()) {
            done += 1;
            continue;
        }
        let read = (|| -> Result<(Image, Image)> {
            let edited = picture::decode(&bytes).map_err(|m| {
                if m == CANT_READ { "this kind of picture can't be read; save it as a PNG".to_string() } else { m }
            })?;
            let original = load_image(reader, &path)
                .map_err(|m| if m == CANT_READ { "the game's picture can't be read".to_string() } else { m })?;
            Ok((edited, original))
        })();
        let (edited, original) = match read {
            Ok(both) => both,
            Err(why) => {
                // half-written or broken: tried again when it changes
                problems.push(format!("{file}: {why}"));
                seen.insert(file, json!(sha));
                continue;
            }
        };
        let (w, h) = (original.w, original.h);
        let (ew, eh) = (edited.w, edited.h);
        let Some((fitted, _)) = same_size(edited, w, h, 0.05)? else {
            problems.push(format!("{file}: size changed to {ew}×{eh} (was {w}×{h})"));
            seen.insert(file, json!(sha));
            continue;
        };
        let (edited, _) = restore_transparency(&original, fitted);
        let keep = if !original.palette && matches!(original.mode, Mode::Rgb | Mode::Rgba | Mode::L) {
            original.mode
        } else {
            Mode::Rgba
        };
        let edited = picture::convert(&edited, keep);
        let digest = sha256_hex(&edited.data);
        let name = format!("{}.png", &digest[..24]);
        std::fs::write(store.join(&name), picture::encode(&edited)?).map_err(e)?;
        // the whole picture replaces the game's (like Import Translated Pictures)
        let spec = json!({"replacement": format!("images/agent/{name}"), "imported_from": file, "regions": []});
        set_status(pr, &path, "localized", Some(&spec))?;
        seen.insert(file.clone(), json!(sha));
        new.push(file);
        done += 1;
    }
    if !no_text.is_empty() {
        let mut by_pic: indexmap::IndexMap<String, Vec<String>> = indexmap::IndexMap::new();
        for en in &entries {
            by_pic.entry(str_of(en, "path").to_string()).or_default().push(str_of(en, "file").to_string());
        }
        let rows = pr.db.rows("SELECT path, status FROM images", &[]).map_err(e)?;
        let status: HashMap<String, String> = rows
            .iter()
            .filter_map(|r| Some((r.get("path")?.as_str()?.to_string(), r.get("status")?.as_str()?.to_string())))
            .collect();
        for (path, files) in by_pic {
            // every crop of a picture said "no text": nothing to do
            if files.iter().all(|x| no_text.contains(x)) && status.get(&path).map(String::as_str) == Some("unreviewed")
            {
                set_status(pr, &path, "no-text", None)?;
            }
        }
    }
    std::fs::write(&state_file, pyjson::dumps(&Value::Object(seen), true)).map_err(e)?;
    // DONE.txt often lands right after the last crops: a crop still settling is not "finished with nothing new"
    let total = entries.len() as i64;
    let finished = done >= total || (tr.join(DONE).is_file() && new.is_empty() && waiting == 0);
    if !new.is_empty() {
        let line = format!("AI agent: {} text area(s) put back into their pictures ({done}/{total} done)", new.len());
        log_line(hub, gid, &line);
    }
    for x in &problems {
        log_line(hub, gid, &format!("AI agent: not used — {x}"));
    }
    if finished {
        let mut meta = match pr.meta(AGENT_META)? {
            Some(Value::Object(m)) => m,
            _ => Map::new(),
        };
        meta.insert("active".into(), json!(false));
        pr.set_meta(AGENT_META, &Value::Object(meta))?;
    }
    Ok(
        json!({"new": new, "problems": problems, "done": done, "total": total, "finished": finished, "waiting": waiting}),
    )
}

/// api._watch_agent: every 4 s while the agent is active, takes in finished crops ({"event": "agent", "game", "active",
/// "done", "total", "finished", "new", "problems"}).
fn watch_agent(hub: &Arc<Hub>, gid: &str, pdir: &Path) {
    if !lock(&WATCHING).get_or_insert_default().insert(gid.to_string()) {
        return;
    }
    let (hub, gid, pdir) = (hub.clone(), gid.to_string(), pdir.to_path_buf());
    std::thread::spawn(move || {
        loop {
            let round = (|| -> Result<bool> {
                let lib = Library::open().map_err(e)?;
                let pr = Project::open(&lib, &path_str(&pdir))?;
                if !agent_active(&pr)? {
                    return Ok(true);
                }
                let (reader, _) = reader_of(&pr)?.ok_or("this game's pictures can't be read")?;
                let out = agent_collect(&pr, &reader, &hub, &gid)?;
                let finished = out.get("finished").is_some_and(crate::library::truthy);
                let mut msg = json!({"event": "agent", "game": gid, "active": !finished});
                if let (Some(all), Value::Object(more)) = (msg.as_object_mut(), out) {
                    all.extend(more);
                }
                hub.send_json(&msg);
                Ok(finished)
            })();
            match round {
                Ok(true) => break,
                Ok(false) => {}
                Err(why) => log_line(&hub, &gid, &format!("AI agent: {why}")), // keep watching; say what went wrong
            }
            std::thread::sleep(std::time::Duration::from_secs(4));
        }
        if let Some(all) = lock(&WATCHING).as_mut() {
            all.remove(&gid);
        }
    });
}

/// For m_pictures: is an agent at work on this game? If so, its finished crops are watched for.
pub fn agent_state(pr: &Project, hub: &Arc<Hub>) -> Result<bool> {
    let active = agent_active(pr)?;
    if active {
        watch_agent(hub, &pr.id, &pr.dir);
    }
    Ok(active)
}

// ---------------------------------------------------------------------- the cover
fn project_dir(lib: &Library, game: &str) -> Result<PathBuf> {
    let games = lib.games().map_err(e)?;
    let g = games.iter().find(|g| g.get("id").and_then(Value::as_str) == Some(game));
    let dir = g.and_then(|g| g.get("project_dir")).and_then(Value::as_str);
    dir.map(PathBuf::from).ok_or_else(|| "This game is no longer in the library.".to_string())
}

/// Every `cover.png` / `cover-<n>.png` in a project folder, oldest name first.
pub fn cover_files(dir: &Path) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(dir) else { return vec![] };
    let mut v: Vec<PathBuf> = rd
        .flatten()
        .map(|d| d.path())
        .filter(|f| {
            f.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n == "cover.png" || (n.starts_with("cover-") && n.ends_with(".png")))
        })
        .collect();
    v.sort();
    v
}

fn remove_covers(dir: &Path) {
    for f in cover_files(dir) {
        let _ = std::fs::remove_file(f);
    }
}

/// m_set_cover: a picture the user chose as the game's cover (a 480×270-at-most copy is kept in the project).
pub fn set_cover(lib: &Library, p: &Map<String, Value>) -> Result<Value> {
    let dir = project_dir(lib, text(p, "game")?)?;
    let im = picture::load(Path::new(text(p, "path")?))?;
    // A new name each time: the window caches pictures by path and would keep showing the old cover.
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
    let out = dir.join(format!("cover-{stamp}.png"));
    let small = picture::thumbnail(&picture::convert(&im, Mode::Rgb), 480, 270, Filter::Lanczos);
    std::fs::write(&out, picture::encode(&small)?).map_err(e)?;
    for f in cover_files(&dir) {
        if f != out {
            let _ = std::fs::remove_file(f);
        }
    }
    Ok(json!(path_str(&out)))
}

/// m_reset_cover: the title screen is the cover again.
pub fn reset_cover(lib: &Library, p: &Map<String, Value>) -> Result<Value> {
    let game = text(p, "game")?;
    let dir = project_dir(lib, game)?;
    let out = dir.join("cover.png");
    remove_covers(&dir);
    let pr = Project::open(lib, game)?;
    if pr.adapter == "rpgmaker-mvmz" && crate::adapters::rpgmaker::make_cover(&pr).is_err() {
        return Ok(Value::Null);
    }
    Ok(if out.is_file() { json!(path_str(&out)) } else { Value::Null })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn export_names_lose_the_game_folders() {
        assert_eq!(export_name("img/pictures/タイトル.png_"), "pictures/タイトル.png");
        assert_eq!(export_name("www/img/system/a.rpgmvp"), "system/a.png");
        assert_eq!(export_name("cgsys/title/a.jpg"), "cgsys/title/a.jpg.png");
        assert_eq!(export_name("a.PNG"), "a.png");
    }

    #[test]
    fn a_flat_background_is_keyed_out_again() {
        let mut original = Image::new(4, 4, Mode::Rgba, 255);
        for p in original.data.as_chunks_mut::<4>().0.iter_mut().take(12) {
            p[3] = 0;
        }
        let flat = Image::new(4, 4, Mode::Rgb, 200);
        let (out, keyed) = restore_transparency(&original, flat);
        assert!(keyed);
        assert_eq!(out.mode, Mode::Rgba);
        assert_eq!(out.data[3], 0);
        let opaque = Image::new(4, 4, Mode::Rgba, 255);
        assert!(!restore_transparency(&opaque, Image::new(4, 4, Mode::Rgb, 9)).1);
    }

    #[test]
    fn agent_manifest_entry_carries_ocr_and_placement_hints() {
        let regions = json!([[10, 20, 110, 60]]);
        let ocr = json!([{
            "text": "はじめる",
            "box": [12, 22, 108, 58],
            "confidence": 0.93,
            "order": 0
        }]);
        let entry = agent_manifest_entry("0001.png", "img/title.png", [320, 180], Some(&regions), Some(&ocr));
        assert_eq!(entry["size"], json!([320, 180]));
        assert_eq!(entry["text_regions"], regions);
        assert_eq!(entry["ocr"][0]["text"], "はじめる");
        assert_eq!(entry["ocr"][0]["confidence"], 0.93);

        let legacy = agent_manifest_entry("0002.png", "img/old.png", [1, 2], Some(&regions), None);
        assert_eq!(legacy["text_regions"], regions);
        assert_eq!(legacy["ocr"], json!([]));
    }

    #[test]
    fn agent_task_uses_ocr_but_requires_whole_image_review() {
        let task = agent_task("Japanese", "English", 2, "A Game");
        assert!(task.contains("Use `ocr`"));
        assert!(task.contains("inspect the entire picture visually"));
        assert!(task.contains("OCR missed"));
        assert!(task.contains("OCR misread"));
    }
}
