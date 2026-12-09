//! The Pictures page, what needs neither AI nor the text finder (gametl/api.py): one picture for the viewer, list
//! thumbnails, No Text / Keep marks, Undo, Revert, drawing text yourself. A picture only the Python engine reads (Unity
//! textures, JPEG) is passed on to it.
use crate::adapters::{CANT_READ, PictureReader, cores, rust_type, side_by_side};
use crate::api::text;
use crate::pictures::imagecopy;
use crate::pictures::picture::{self, Filter, Image, Mode};
use crate::project::Project;
use crate::pyjson;
use crate::store::{Library, now, path_str};
use crate::tasks::Hub;
use rusqlite::params;
use serde_json::{Map, Value, json};
use sha1::{Digest, Sha1};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

type Result<T> = std::result::Result<T, String>;

pub const METHODS: &[&str] = &[
    "mark_picture",
    "mark_pictures",
    "mark_no_text_found",
    "undo_picture",
    "undo_pictures",
    "revert_picture",
    "revert_pictures",
    "add_text",
    "image_model",
    "export_info",
];

use crate::store::e;

fn paths_of(p: &Map<String, Value>) -> Vec<String> {
    p.get("paths")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(String::from))
        .collect()
}

pub fn set_status(pr: &Project, path: &str, status: &str, spec: Option<&Value>) -> Result<()> {
    let text = spec.filter(|s| crate::library::truthy(s)).map(|s| pyjson::dumps(s, false));
    pr.db
        .conn
        .execute(
            "INSERT INTO images(path,reason,reachable,priority,status,spec,updated_at) VALUES(?,?,?,?,?,?,?) \
             ON CONFLICT(path) DO UPDATE SET status=excluded.status, spec=COALESCE(excluded.spec, images.spec), \
             updated_at=excluded.updated_at",
            params![path, "added by user", 1, 5, status, text, now()],
        )
        .map_err(e)?;
    Ok(())
}

/// (path, status, spec) of the game's pictures, as Project.image_rows lists them.
fn rows(pr: &Project) -> Result<Vec<(String, String, Option<Value>)>> {
    let list = pr.db.rows("SELECT path, status, spec FROM images ORDER BY priority, path", &[]).map_err(e)?;
    Ok(list
        .into_iter()
        .map(|r| {
            let t = |k: &str| r.get(k).and_then(Value::as_str).map(String::from);
            let spec = t("spec").filter(|s| !s.is_empty()).and_then(|s| serde_json::from_str(&s).ok());
            (t("path").unwrap_or_default(), t("status").unwrap_or_default(), spec)
        })
        .collect())
}

/// overview.undo_last: (spec, status) after undoing a picture's most recent change, or None when there is nothing to
/// undo. An imported picture goes back to the original; a word and the copies made from it go together; a No Text /
/// Keep mark goes back to To Check.
fn undo_last(spec: Option<&Value>, status: &str) -> Option<(Value, String)> {
    let empty = || json!({"regions": []});
    let mut spec = spec.filter(|s| crate::library::truthy(s)).cloned().unwrap_or_else(empty);
    if spec.get("replacement").is_some_and(crate::library::truthy) {
        return Some((empty(), "unreviewed".into()));
    }
    let mut regions = spec.get("regions").and_then(Value::as_array).cloned().unwrap_or_default();
    if regions.is_empty() && spec.get("has_text").is_some_and(crate::library::truthy) {
        return Some((empty(), "unreviewed".into())); // a Has Text mark goes back to plain To Check
    }
    if let Some(last) = regions.pop() {
        if let Some(group) = last.get("group").filter(|g| crate::library::truthy(g)) {
            regions.retain(|r| r.get("group") != Some(group));
        }
        let left = !regions.is_empty();
        spec["regions"] = Value::Array(regions);
        return Some((spec, if left { "localized" } else { "unreviewed" }.into()));
    }
    matches!(status, "no-text" | "keep").then(|| (empty(), "unreviewed".into()))
}

/// The user's mark on a picture: No Text / Keep As Is end its review; Has Text keeps it in To Check but moves it to the
/// Has Text tab (the text finder missed the words), unless it already has an edit.
fn mark(pr: &Project, path: &str, status: &str) -> Result<()> {
    match status {
        "no-text" | "keep" => set_status(pr, path, status, None),
        "has-text" => {
            let spec = rows(pr)?.into_iter().find(|r| r.0 == path).and_then(|r| r.2);
            if has_edit(spec.as_ref()) {
                return Ok(());
            }
            set_status(pr, path, "unreviewed", Some(&json!({"regions": [], "has_text": true})))
        }
        _ => Err(format!("unknown picture status {}", crate::pystr::repr(status))),
    }
}

fn has_edit(spec: Option<&Value>) -> bool {
    let on = |k: &str| spec.and_then(|s| s.get(k)).is_some_and(crate::library::truthy);
    on("regions") || on("replacement")
}

pub fn found_boxes(pr: &Project) -> Result<Map<String, Value>> {
    Ok(pr.meta("image_text_boxes_v2")?.and_then(|v| v.as_object().cloned()).unwrap_or_default())
}

fn ocr_empty_candidates(rows: Vec<(String, String, Option<Value>)>, found: &Map<String, Value>) -> Vec<String> {
    rows.into_iter()
        .filter_map(|(path, status, spec)| {
            let manual = spec.as_ref().and_then(|s| s.get("has_text")).is_some_and(crate::library::truthy);
            let empty = found.get(&path).and_then(Value::as_array).is_some_and(Vec::is_empty);
            (status == "unreviewed" && empty && !manual && !has_edit(spec.as_ref())).then_some(path)
        })
        .collect()
}

/// The methods answered from the project alone.
pub fn call(method: &str, lib: &Library, p: &Map<String, Value>) -> Result<Value> {
    let pr = Project::open(lib, text(p, "game")?)?;
    let dry = p.get("dry").is_some_and(crate::library::truthy);
    match method {
        "mark_picture" => {
            let status = text(p, "status")?;
            mark(&pr, text(p, "path")?, status)?;
            Ok(json!({"status": status}))
        }
        "mark_pictures" => {
            let status = text(p, "status")?;
            let paths = paths_of(p);
            for path in &paths {
                mark(&pr, path, status)?;
            }
            Ok(json!({"marked": paths.len()}))
        }
        "mark_no_text_found" => {
            let found = found_boxes(&pr)?;
            let mut candidates = ocr_empty_candidates(rows(&pr)?, &found);
            if p.contains_key("paths") {
                let selected: std::collections::HashSet<_> = paths_of(p).into_iter().collect();
                candidates.retain(|path| selected.contains(path));
            }
            if dry {
                return Ok(json!({"paths": candidates}));
            }
            for path in &candidates {
                set_status(&pr, path, "no-text", None)?;
            }
            Ok(json!({"marked": candidates.len()}))
        }
        "undo_picture" => {
            let path = text(p, "path")?;
            let all = rows(&pr)?;
            let row = all.iter().find(|r| r.0 == path);
            let status = row.map_or("unreviewed", |r| r.1.as_str());
            match undo_last(row.and_then(|r| r.2.as_ref()), status) {
                None => Ok(json!({"undone": false})),
                Some((spec, status)) => {
                    set_status(&pr, path, &status, Some(&spec))?;
                    Ok(json!({"undone": true, "status": status}))
                }
            }
        }
        "undo_pictures" => {
            let all = rows(&pr)?;
            let mut n = 0;
            for path in paths_of(p) {
                let row = all.iter().find(|r| r.0 == path);
                let status = row.map_or("unreviewed", |r| r.1.as_str());
                if let Some((spec, status)) = undo_last(row.and_then(|r| r.2.as_ref()), status) {
                    n += 1;
                    if !dry {
                        set_status(&pr, &path, &status, Some(&spec))?;
                    }
                }
            }
            Ok(json!({"count": n}))
        }
        "revert_picture" => {
            set_status(&pr, text(p, "path")?, "unreviewed", Some(&json!({"regions": []})))?;
            Ok(json!({"status": "unreviewed"}))
        }
        "revert_pictures" => {
            let all = rows(&pr)?;
            let mut n = 0;
            for path in paths_of(p) {
                let Some(row) = all.iter().find(|r| r.0 == path) else { continue };
                if row.1 == "unreviewed" && !has_edit(row.2.as_ref()) {
                    continue;
                }
                n += 1;
                if !dry {
                    set_status(&pr, &path, "unreviewed", Some(&json!({"regions": []})))?;
                }
            }
            Ok(json!({"count": n}))
        }
        "add_text" => {
            let typed = text(p, "text")?;
            if crate::pystr::strip(typed).is_empty() {
                return Err("Type the English text first.".into());
            }
            let path = text(p, "path")?;
            let all = rows(&pr)?;
            let mut spec = all.iter().find(|r| r.0 == path).and_then(|r| r.2.clone()).unwrap_or(json!({"regions": []}));
            let number = |v: &Value| v.as_i64().or(v.as_f64().map(|f| f.trunc() as i64)).ok_or(CANT_READ.to_string());
            let mut bx = Vec::new();
            for v in p.get("box").and_then(Value::as_array).into_iter().flatten() {
                bx.push(number(v)?);
            }
            let size = p.get("size").map_or(Ok(24), &number)?.clamp(6, 200);
            let color = p.get("color").and_then(Value::as_str).unwrap_or("#ffffffff");
            let fill = p.get("fill").and_then(Value::as_str).unwrap_or("sample");
            let region = json!({"box": bx, "text": typed, "size": size, "color": color, "fill": fill, "stroke": 2,
                                "align": "center"});
            match spec.get_mut("regions").and_then(Value::as_array_mut) {
                Some(list) => list.push(region),
                None => spec["regions"] = json!([region]),
            }
            set_status(&pr, path, "localized", Some(&spec))?;
            Ok(json!({"status": "localized"}))
        }
        "image_model" => {
            let s = crate::translation::translate::queue_settings(lib, &pr)?;
            let m = s.get("image_model").filter(|m| crate::library::truthy(m)).cloned();
            Ok(m.unwrap_or(json!(crate::settings::DEFAULT_IMAGE_MODEL)))
        }
        "export_info" => {
            let found = found_boxes(&pr)?;
            let todo: Vec<String> = rows(&pr)?.into_iter().filter(|r| r.1 == "unreviewed").map(|r| r.0).collect();
            let with_text = todo.iter().filter(|x| found.get(*x).is_some_and(crate::library::truthy)).count();
            Ok(json!({"text": with_text, "todo": todo.len()}))
        }
        other => Err(format!("unknown method {}", crate::pystr::repr(other))),
    }
}

/// overview.thumb_name: its name plus a short hash of the full path (titles1/title1 ≠ titles2/title1).
pub fn thumb_name(path: &str) -> String {
    let last = path.rsplit('/').next().unwrap_or(path);
    let hash = crate::store::hex(&Sha1::digest(path.as_bytes())[..4]);
    format!("{}-{hash}.png", crate::adapters::rmgame::stem(last))
}

/// A way to read this game's pictures, when this engine can.
pub const NO_PICTURES: &str = "GameTL can't change the pictures of this kind of game.";

pub fn reader_of(pr: &Project) -> Result<Option<(PictureReader, PathBuf)>> {
    let Some(gt) = rust_type(&pr.adapter) else { return Ok(None) };
    let source = if pr.in_place()? { pr.dir.join("original") } else { pr.game()? };
    let det = pr.meta("detect")?.unwrap_or(Value::Null);
    Ok(gt.picture_reader(&pr.dir.join("baseline"), &source, &det).map(|r| (r, source)))
}

fn write_atomically(out: &Path, data: &[u8]) -> Result<()> {
    if let Some(d) = out.parent() {
        std::fs::create_dir_all(d).map_err(e)?;
    }
    let tmp = PathBuf::from(format!("{}.{:?}.tmp", out.display(), std::thread::current().id()));
    std::fs::write(&tmp, data).map_err(e)?;
    crate::project::inplace::rename(&tmp, out).map_err(e)
}

/// _preview: a PNG of the picture the window can show, in the project's previews folder (one file per view; the name
/// changes with the content, so the window never shows a stale copy).
fn preview(pr: &Project, path: &str, im: &Image, view: &str) -> Result<String> {
    let raw = picture::encode(im)?;
    let dir = pr.dir.join("previews");
    std::fs::create_dir_all(&dir).map_err(e)?;
    let name = thumb_name(path);
    let stem = format!("{}-{view}", &name[..name.len() - 4]);
    let hash = crate::store::hex(&Sha1::digest(&raw)[..4]);
    let out = dir.join(format!("{stem}-{hash}.png"));
    if !out.is_file() {
        let start = format!("{stem}-");
        for en in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let n = en.file_name().to_string_lossy().into_owned();
            if n.starts_with(&start) && n.ends_with(".png") {
                let _ = std::fs::remove_file(en.path());
            }
        }
        std::fs::write(&out, raw).map_err(e)?;
    }
    Ok(path_str(&out))
}

fn boxes_of(v: &Value) -> Result<Vec<[i64; 4]>> {
    let mut out = Vec::new();
    for b in v.as_array().into_iter().flatten() {
        let a = b.as_array().filter(|a| a.len() == 4).ok_or(CANT_READ)?;
        let n = |x: &Value| x.as_i64().or(x.as_f64().map(|f| f.trunc() as i64)).ok_or(CANT_READ);
        out.push([n(&a[0])?, n(&a[1])?, n(&a[2])?, n(&a[3])?]);
    }
    Ok(out)
}

fn answer(pr: &Project, hub: &Hub, path: &str) -> Result<Value> {
    let (reader, _) = reader_of(pr)?.ok_or(NO_PICTURES)?;
    let all = rows(pr)?;
    let Some((_, status, spec)) = all.iter().find(|r| r.0 == path) else {
        return Err(format!("unknown picture {path}"));
    };
    let edited = has_edit(spec.as_ref());
    let raw = reader(path).ok_or(CANT_READ)?;
    let im = picture::decode(&raw)?;
    let found = found_boxes(pr)?.get(path).cloned();
    let fresh = status == "unreviewed" && !edited;
    let boxes = match found.as_ref().filter(|f| fresh && crate::library::truthy(f)) {
        Some(f) => imagecopy::expand_repeats(&im, &boxes_of(f)?)?,
        None => Vec::new(),
    };
    let original = preview(pr, path, &im, "original")?;
    let english = if edited {
        let spec = spec.as_ref().ok_or(CANT_READ)?;
        let result = match spec.get("replacement").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            Some(rel) => picture::load(&pr.dir.join(rel))?,
            None => {
                // the results live in the project
                let mut s = spec.clone();
                for r in s.get_mut("regions").and_then(Value::as_array_mut).into_iter().flatten() {
                    if let Some(rel) = r.get("result").and_then(Value::as_str).filter(|x| !x.is_empty()) {
                        let full = path_str(&pr.dir.join(rel));
                        r["result_path"] = json!(full);
                    }
                }
                picture::render_edit(&im, &s)?.0
            }
        };
        Some(preview(pr, path, &result, "english")?)
    } else {
        None
    };
    let regions: Vec<Value> = spec
        .as_ref()
        .and_then(|s| s.get("regions"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|r| r.get("box").cloned().unwrap_or(Value::Null))
        .collect();
    let reason = pr.db.rows("SELECT reason FROM images WHERE path=?", &[&path]).map_err(e)?;
    let reason = reason.first().and_then(|r| r.get("reason").cloned()).unwrap_or(Value::Null);
    Ok(json!({"path": path, "status": status, "reason": reason, "width": im.w, "height": im.h,
                   "original": original, "english": english, "boxes": boxes, "regions": regions,
                   "looked": found.is_some(), "job": hub.redraw_state(&pr.id, path)}))
}

/// m_picture: one picture for the viewer: its original and English files, size, the text boxes found for it (when it is
/// still to check) and the boxes already redrawn.
pub fn view(lib: &Library, hub: &Hub, p: &Map<String, Value>) -> Result<Value> {
    let pr = Project::open(lib, text(p, "game")?)?;
    answer(&pr, hub, text(p, "path")?)
}

/// overview.make_thumb: a list thumbnail (at most 192×108) of a picture.
fn make_thumb(reader: &PictureReader, path: &str, out: &Path) -> Result<()> {
    let raw = reader(path).ok_or(CANT_READ)?;
    let im = picture::convert(&picture::decode(&raw)?, Mode::Rgba);
    let small = picture::thumbnail(&im, 192, 108, Filter::Lanczos);
    write_atomically(out, &picture::encode(&small)?)
}

type Wanted = (String, PathBuf, Vec<String>);
static THUMBS_WANTED: Mutex<Option<Wanted>> = Mutex::new(None);
static THUMBS_RUNNING: Mutex<bool> = Mutex::new(false);

pub fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn thumbs_of(hub: &Hub, gid: &str, pdir: &Path, paths: &[String]) -> Result<()> {
    let lib = Library::open().map_err(e)?;
    let pr = Project::open(&lib, &path_str(pdir))?;
    let Some((reader, _)) = reader_of(&pr)? else { return Ok(()) };
    for batch in paths.chunks(cores().max(1)) {
        if lock(&THUMBS_WANTED).is_some() {
            break; // a newer request (another game or filter) goes first
        }
        let made = side_by_side(batch, cores(), |path| {
            let out = pdir.join("thumbs").join(thumb_name(path));
            if out.is_file() { Ok(out) } else { make_thumb(&reader, path, &out).map(|_| out) }
        });
        for (path, one) in batch.iter().zip(made) {
            if let Ok(out) = one {
                hub.send_json(&json!({"event": "thumb", "game": gid, "path": path, "file": path_str(&out)}));
            }
        }
    }
    Ok(())
}

/// m_thumbs: makes missing list thumbnails in the background, newest request first; each arrives as {"event": "thumb",
/// "game", "path", "file"}.
pub fn thumbs(lib: &Library, hub: &Arc<Hub>, p: &Map<String, Value>) -> Result<Value> {
    let pr = Project::open(lib, text(p, "game")?)?;
    if reader_of(&pr)?.is_none() {
        return Ok(json!({"ok": true}));
    }
    *lock(&THUMBS_WANTED) = Some((pr.id.clone(), pr.dir.clone(), paths_of(p)));
    let mut running = lock(&THUMBS_RUNNING);
    if !*running {
        *running = true;
        let hub = hub.clone();
        std::thread::spawn(move || {
            loop {
                let (gid, pdir, paths) = {
                    // "running" stays locked while looking: a request can't arrive between "nothing left" and stopping
                    let mut running = lock(&THUMBS_RUNNING);
                    let Some(next) = lock(&THUMBS_WANTED).take() else {
                        *running = false;
                        return;
                    };
                    next
                };
                let _ = thumbs_of(&hub, &gid, &pdir, &paths);
            }
        });
    }
    Ok(json!({"ok": true}))
}

#[cfg(test)]
mod has_text_tests {
    use super::*;

    #[test]
    fn ocr_empty_candidates_exclude_manual_marks_and_unscanned_pictures() {
        let rows = vec![
            ("empty".into(), "unreviewed".into(), None),
            ("manual".into(), "unreviewed".into(), Some(json!({"has_text": true}))),
            ("unknown".into(), "unreviewed".into(), None),
            ("reviewed".into(), "keep".into(), None),
            ("edited".into(), "unreviewed".into(), Some(json!({"replacement": "edit.png"}))),
        ];
        let found = json!({"empty": [], "manual": [], "reviewed": [], "edited": []});
        assert_eq!(ocr_empty_candidates(rows, found.as_object().unwrap()), vec!["empty"]);
    }

    #[test]
    fn a_has_text_mark_undoes_back_to_plain_to_check() {
        let marked = json!({"regions": [], "has_text": true});
        let (spec, status) = undo_last(Some(&marked), "unreviewed").expect("the mark is undone");
        assert_eq!(status, "unreviewed");
        assert!(spec.get("has_text").is_none());
        assert!(undo_last(Some(&spec), "unreviewed").is_none()); // nothing left to undo
        assert!(!has_edit(Some(&marked))); // a mark is not an edit: boxes can still be drawn
    }
}
