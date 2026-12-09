//! The Pictures page's text finding (gametl/api.py): the picture list, Find Text Automatically on one picture and the
//! background finder that looks through a game's pictures, likely-text ones first. Everything runs on this computer;
//! nothing is uploaded. A picture only the Python engine reads (Unity textures, JPEG) is passed on to it.
use crate::adapters::{CANT_READ, PictureReader};
use crate::api::text;
use crate::pictures::imagecopy;
use crate::pictures::picture;
use crate::pictures::picturepage::{found_boxes, lock, reader_of, thumb_name};
use crate::pictures::textfind;
use crate::project::Project;
use crate::store::{Library, path_str};
use crate::tasks::Hub;
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Instant;

type Result<T> = std::result::Result<T, String>;

const FOUND: &str = "image_text_boxes_v2";
/// OCR lines are separate so the long-standing found-box shape stays compatible with the UI and redraw code.
const OCR: &str = "image_text_ocr_v1";

struct Detection {
    boxes: Vec<[i64; 4]>,
    ocr: Vec<Value>,
}

fn ocr_hints(found: &[textfind::Found]) -> Vec<Value> {
    let mut lines: Vec<&textfind::Found> = found.iter().collect();
    lines.sort_by_key(|f| (f.bbox[1], f.bbox[0], f.bbox[3], f.bbox[2]));
    lines
        .into_iter()
        .enumerate()
        .map(|(order, f)| json!({"text": f.text, "box": f.bbox, "confidence": f.confidence, "order": order}))
        .collect()
}

/// imageai.merge_boxes: overlapping or adjacent line boxes become one block (one AI request per block).
fn merge_boxes(boxes: &[[i64; 4]]) -> Vec<[i64; 4]> {
    const GAP: i64 = 8;
    let mut sorted = boxes.to_vec();
    sorted.sort_by_key(|b| (b[1], b[0]));
    let mut out: Vec<[i64; 4]> = Vec::new();
    for b in sorted {
        let near = |o: &[i64; 4]| b[0] <= o[2] + GAP && o[0] <= b[2] + GAP && b[1] <= o[3] + GAP && o[1] <= b[3] + GAP;
        match out.iter_mut().find(|o| near(o)) {
            Some(o) => *o = [o[0].min(b[0]), o[1].min(b[1]), o[2].max(b[2]), o[3].max(b[3])],
            None => out.push(b),
        }
    }
    out
}

/// Project.image_detect, the boxes.
fn detect(reader: &PictureReader, path: &str) -> Result<Detection> {
    let raw = reader(path).ok_or(CANT_READ)?;
    let im = picture::decode(&raw).map_err(|_| CANT_READ.to_string())?;
    let found = textfind::find_text(&im)?;
    let lines: Vec<[i64; 4]> = found.iter().map(|f| f.bbox).collect();
    // a sprite sheet's selected + normal copies of one word are merged by the finder: one box per copy
    let boxes = imagecopy::expand_repeats(&im, &merge_boxes(&lines))?;
    let ocr = ocr_hints(&found);
    Ok(Detection { boxes, ocr })
}

/// Project.image_detect: the text blocks of one picture with what was read in them. Nothing is uploaded.
pub fn detect_blocks(pr: &Project, path: &str) -> Result<Vec<Value>> {
    let Some((reader, _)) = reader_of(pr)? else { return Err(crate::pictures::picturepage::NO_PICTURES.into()) };
    let raw = reader(path).ok_or_else(|| format!("{path} isn't a picture of this game"))?;
    let im = picture::decode(&raw)?;
    let lines = textfind::find_text(&im)?;
    let boxes: Vec<[i64; 4]> = lines.iter().map(|f| f.bbox).collect();
    let blocks = imagecopy::expand_repeats(&im, &merge_boxes(&boxes))?;
    Ok(blocks
        .iter()
        .map(|b| {
            let inside = |l: &[i64; 4]| l[0] >= b[0] && l[1] >= b[1] && l[2] <= b[2] && l[3] <= b[3];
            let read: Vec<&str> = lines.iter().filter(|l| inside(&l.bbox)).map(|l| l.text.as_str()).collect();
            json!({"box": b, "text": read.join(" ")})
        })
        .collect())
}

static REMEMBERING: Mutex<()> = Mutex::new(());

fn remember(pr: &Project, path: &str, detection: &Detection) -> Result<()> {
    let _one_at_a_time = lock(&REMEMBERING);
    // Merge just this picture in SQLite instead of decoding and copying the whole game's results twice.
    pr.db
        .tx(|conn| {
            for (key, value) in [(FOUND, json!({(path): detection.boxes})), (OCR, json!({(path): detection.ocr}))] {
                conn.execute(
                    "INSERT INTO meta(key,value) VALUES(?,?) ON CONFLICT(key) DO UPDATE \
                 SET value=json_patch(meta.value,excluded.value)",
                    rusqlite::params![key, value.to_string()],
                )?;
            }
            Ok(())
        })
        .map_err(|e| e.to_string())
}

/// Does this engine find the text of this game? Otherwise the Python engine does, all of it.
fn here(pr: &Project) -> Result<bool> {
    Ok(textfind::available() && reader_of(pr)?.is_some())
}

#[derive(Default)]
struct Scan {
    wanted: Option<(String, PathBuf)>,
    running: bool,
    /// games whose background finder the user stopped (until started again)
    off: HashSet<String>,
    /// game id → {state: running|done|stopped, done, total, left, why, user}
    states: HashMap<String, Value>,
}

static SCAN: LazyLock<Mutex<Scan>> = LazyLock::new(|| Mutex::new(Scan::default()));

/// Remember and announce the background finder's progress: {"event": "scan", "game", state…}.
fn scan_state(hub: &Hub, gid: &str, state: Value) {
    lock(&SCAN).states.insert(gid.to_string(), state.clone());
    let mut msg = Map::new();
    msg.insert("event".into(), json!("scan"));
    msg.insert("game".into(), json!(gid));
    if let Value::Object(fields) = state {
        msg.extend(fields);
    }
    hub.send_json(&Value::Object(msg));
}

fn with(state: &Value, fields: Value) -> Value {
    let mut out = state.as_object().cloned().unwrap_or_default();
    if let Value::Object(f) = fields {
        for (k, v) in f {
            out.insert(k, v);
        }
    }
    Value::Object(out)
}

/// gametl/eta.py: time left from the pace since the first update, "" until the pace is known.
struct Eta(Option<(Instant, usize)>);

impl Eta {
    fn text(&mut self, done: usize, total: usize) -> String {
        let now = Instant::now();
        let Some((start, first)) = self.0.filter(|s| done >= s.1) else {
            self.0 = Some((now, done));
            return String::new();
        };
        let (spent, n) = ((now - start).as_secs_f64(), done - first);
        if n < 1 || spent < 3.0 || done >= total {
            return String::new();
        }
        let seconds = (total - done) as f64 * spent / n as f64;
        if seconds < 60.0 {
            return "less than a minute left".into();
        }
        let m = (seconds / 60.0).round_ties_even() as i64;
        if m < 60 { format!("about {m} min left") } else { format!("about {} h {} min left", m / 60, m % 60) }
    }
}

fn scan_game(hub: &Hub, gid: &str, pdir: &Path) -> Result<()> {
    let lib = Library::open().map_err(|e| e.to_string())?;
    let pr = Project::open(&lib, &path_str(pdir))?;
    let found = found_boxes(&pr)?;
    let rows = pr.db.rows("SELECT path, status, priority FROM images", &[]).map_err(|e| e.to_string())?;
    let mut todo: Vec<(i64, String)> = rows
        .iter()
        .filter(|r| r.get("status").and_then(Value::as_str) == Some("unreviewed"))
        .filter_map(|r| {
            let path = r.get("path").and_then(Value::as_str)?;
            let priority = r.get("priority").and_then(Value::as_i64).unwrap_or(0);
            (!found.contains_key(path)).then(|| (priority.min(4), path.to_string()))
        })
        .collect();
    todo.sort();
    let total = todo.len();
    let Some((reader, _)) = reader_of(&pr)? else { return Ok(()) };
    let mut eta = Eta(None);
    let wanted = |s: &Scan| s.wanted.as_ref().is_some_and(|(g, d)| g == gid && d == pdir);
    let mut state = json!({"state": "running", "done": 0, "total": total, "left": "", "why": ""});
    scan_state(hub, gid, state.clone());
    // several pictures at once (textfind keeps one set of models for each); this thread keeps the book
    let next = AtomicUsize::new(0);
    let cancelled = AtomicBool::new(false);
    let (tx, rx) = std::sync::mpsc::channel::<(String, Option<Detection>)>();
    let mut done = 0;
    std::thread::scope(|s| {
        for _ in 0..textfind::workers().min(total.max(1)) {
            let tx = tx.clone();
            let (next, cancelled, todo, reader) = (&next, &cancelled, &todo, &reader);
            s.spawn(move || {
                loop {
                    if !wanted(&lock(&SCAN)) {
                        cancelled.store(true, Ordering::Relaxed);
                        return;
                    }
                    let Some((_, path)) = todo.get(next.fetch_add(1, Ordering::Relaxed)) else { return };
                    // an unreadable picture is skipped
                    let detection = detect(reader, path).ok();
                    if tx.send((path.clone(), detection)).is_err() {
                        return;
                    }
                }
            });
        }
        drop(tx);
        for (path, detection) in rx {
            let boxes = detection.and_then(|d| remember(&pr, &path, &d).ok().map(|_| json!(d.boxes)));
            if let Some(boxes) = boxes {
                hub.send_json(&json!({"event": "found", "game": gid, "path": path, "boxes": boxes}));
            }
            done += 1;
            state = with(&state, json!({"done": done, "left": eta.text(done, total)}));
            if wanted(&lock(&SCAN)) {
                scan_state(hub, gid, state.clone());
            }
        }
    });
    if cancelled.load(Ordering::Relaxed) {
        if lock(&SCAN).off.contains(gid) {
            let last = json!({"state": "stopped", "left": "", "why": "You stopped it.", "user": true});
            scan_state(hub, gid, with(&state, last));
        }
        return Ok(());
    }
    {
        let mut s = lock(&SCAN);
        if wanted(&s) {
            s.wanted = None;
        }
    }
    scan_state(hub, gid, with(&state, json!({"state": "done", "left": ""})));
    Ok(())
}

fn start_scan(hub: &Arc<Hub>, gid: &str, pdir: &Path) {
    let mut s = lock(&SCAN);
    s.wanted = Some((gid.to_string(), pdir.to_path_buf()));
    if s.running {
        return;
    }
    s.running = true;
    let hub = hub.clone();
    std::thread::spawn(move || {
        loop {
            let next = {
                let mut s = lock(&SCAN);
                if s.wanted.is_none() {
                    s.running = false;
                }
                s.wanted.clone()
            };
            let Some((gid, pdir)) = next else { return };
            if scan_game(&hub, &gid, &pdir).is_err() {
                // the project can't be opened any more (removed from the library)
                let mut s = lock(&SCAN);
                if s.wanted.as_ref().is_some_and(|w| w.0 == gid && w.1 == pdir) {
                    s.wanted = None;
                }
            }
        }
    });
}

/// The game is leaving the library: the background finder stops looking at it, so none of its files stay open.
pub fn stop_looking(gid: &str) {
    let mut s = lock(&SCAN);
    if s.wanted.as_ref().is_some_and(|w| w.0 == gid) {
        s.wanted = None;
    }
}

/// m_find_text: the text boxes of one picture, remembered.
pub fn find_text(lib: &Library, p: &Map<String, Value>) -> Result<Value> {
    let pr = Project::open(lib, text(p, "game")?)?;
    let path = text(p, "path")?;
    let (reader, _) = reader_of(&pr)?.ok_or(crate::pictures::picturepage::NO_PICTURES)?;
    let detection = detect(&reader, path)?;
    remember(&pr, path, &detection)?;
    Ok(json!({"boxes": detection.boxes}))
}

/// m_pictures: every picture that may hold text: [path, status, priority, reason, text boxes found (None = not looked
/// for yet), thumbnail file or None], and the AI redraws queued or running for this game. Starts the background finder.
pub fn pictures(lib: &Library, hub: &Arc<Hub>, p: &Map<String, Value>) -> Result<Value> {
    let pr = Project::open(lib, text(p, "game")?)?;
    let supported = reader_of(&pr)?.is_some();
    let found = found_boxes(&pr)?;
    let list = pr
        .db
        .rows("SELECT path, status, priority, reason, spec FROM images ORDER BY priority, path", &[])
        .map_err(|e| e.to_string())?;
    let mut waiting = false;
    let mut rows = Vec::with_capacity(list.len());
    for r in &list {
        let path = r.get("path").and_then(Value::as_str).unwrap_or("");
        let thumb = pr.dir.join("thumbs").join(thumb_name(path));
        let count = found.get(path).map(|f| f.as_array().map_or(0, Vec::len));
        let status = r.get("status").cloned().unwrap_or(Value::Null);
        waiting |= count.is_none() && status == "unreviewed";
        let marked = r
            .get("spec")
            .and_then(Value::as_str)
            .and_then(|s| serde_json::from_str::<Value>(s).ok())
            .is_some_and(|s| s.get("has_text").is_some_and(crate::library::truthy));
        rows.push(json!([
            path,
            status,
            r.get("priority").cloned().unwrap_or(Value::Null),
            r.get("reason").cloned().unwrap_or(Value::Null),
            count,
            thumb.is_file().then(|| path_str(&thumb)),
            marked, // the user said it has text (the finder missed it)
        ]));
    }
    let auto = lib.get_setting("auto_find_text").map_err(|e| e.to_string())?.is_none_or(|v| crate::library::truthy(&v));
    let off = lock(&SCAN).off.contains(&pr.id);
    if supported && textfind::available() && !off && auto && waiting {
        start_scan(hub, &pr.id, &pr.dir);
    }
    let scan = lock(&SCAN).states.get(&pr.id).cloned();
    let agent = crate::pictures::picturetransfer::agent_state(&pr, hub)?;
    Ok(json!({
        "supported": supported,
        "rows": rows,
        "jobs": hub.redraws_of(&pr.id),
        "scan": scan,
        "agent": agent,
        "transfer": hub.transfer_of(&pr.id),
    }))
}

/// m_picture_scan: stops (`run` false) or starts again the background text finder of a game. Stopped, it stays off for
/// that game until started again (opening its Pictures doesn't restart it); what it found so far is kept.
pub fn picture_scan(lib: &Library, hub: &Arc<Hub>, p: &Map<String, Value>) -> Result<Value> {
    let pr = Project::open(lib, text(p, "game")?)?;
    if !here(&pr)? {
        return Ok(json!({"ok": true}));
    }
    if p.get("run").is_some_and(crate::library::truthy) {
        lock(&SCAN).off.remove(&pr.id);
        start_scan(hub, &pr.id, &pr.dir);
        return Ok(json!({"ok": true}));
    }
    let last = {
        let mut s = lock(&SCAN);
        s.off.insert(pr.id.clone());
        if s.wanted.as_ref().is_some_and(|w| w.0 == pr.id) {
            s.wanted = None;
        }
        s.states.get(&pr.id).cloned().unwrap_or_else(|| json!({"done": 0, "total": 0}))
    };
    if last.get("state").and_then(Value::as_str) != Some("done") {
        let stopped = json!({"state": "stopped", "left": "", "why": "You stopped it.", "user": true});
        scan_state(hub, &pr.id, with(&last, stopped));
    }
    Ok(json!({"ok": true}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "performance comparison on a synthetic large scan cache"]
    fn large_scan_cache_save_speed() {
        let dir = std::env::temp_dir().join(format!("gametl-scan-bench-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let pr = Project::create_db(&dir).unwrap();
        let detection = Detection {
            boxes: vec![[10, 20, 100, 60]; 5],
            ocr: vec![json!({"text":"はじめから", "box":[10,20,100,60],"confidence":0.99,"order":0}); 5],
        };
        let found: Map<_, _> = (0..5000).map(|i| (format!("pictures/{i}.png"), json!(detection.boxes))).collect();
        let ocr: Map<_, _> = (0..5000).map(|i| (format!("pictures/{i}.png"), json!(detection.ocr))).collect();
        pr.set_meta(FOUND, &Value::Object(found)).unwrap();
        pr.set_meta(OCR, &Value::Object(ocr)).unwrap();
        let start = Instant::now();
        for _ in 0..20 {
            let mut found = found_boxes(&pr).unwrap();
            found.insert("pictures/0.png".into(), json!(detection.boxes));
            pr.set_meta(FOUND, &Value::Object(found)).unwrap();
            let mut ocr = pr.meta(OCR).unwrap().unwrap().as_object().unwrap().clone();
            ocr.insert("pictures/0.png".into(), json!(detection.ocr));
            pr.set_meta(OCR, &Value::Object(ocr)).unwrap();
        }
        let before = start.elapsed();
        let start = Instant::now();
        for _ in 0..20 {
            remember(&pr, "pictures/0.png", &detection).unwrap();
        }
        eprintln!("20 saves in a 5,000-picture cache: before {before:?}, after {:?}", start.elapsed());
        assert_eq!(found_boxes(&pr).unwrap().len(), 5000);
        assert_eq!(pr.meta(OCR).unwrap().unwrap().as_object().unwrap().len(), 5000);
        drop(pr);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn saved_detections_keep_other_pictures_and_commit_boxes_with_ocr() {
        let dir = std::env::temp_dir().join(format!("gametl-scan-test-{}-{}", std::process::id(), crate::store::now()));
        std::fs::create_dir_all(&dir).unwrap();
        let pr = Project::create_db(&dir).unwrap();
        let path = "pictures/日本語.\"menu\".png";
        let first = Detection { boxes: vec![[1, 2, 30, 40]], ocr: vec![json!({"text":"設定"})] };
        let second = Detection { boxes: vec![], ocr: vec![] };
        remember(&pr, path, &first).unwrap();
        remember(&pr, "other.png", &second).unwrap();
        assert_eq!(found_boxes(&pr).unwrap()[path], json!(first.boxes));
        assert_eq!(pr.meta(OCR).unwrap().unwrap()[path], json!(first.ocr));
        assert_eq!(found_boxes(&pr).unwrap()["other.png"], json!([]));
        pr.db
            .conn
            .execute_batch(
                "CREATE TRIGGER reject_ocr BEFORE UPDATE ON meta WHEN NEW.key='image_text_ocr_v1' \
             BEGIN SELECT RAISE(ABORT, 'test write failure'); END",
            )
            .unwrap();
        assert!(remember(&pr, path, &second).is_err());
        assert_eq!(found_boxes(&pr).unwrap()[path], json!(first.boxes));
        pr.db.conn.execute_batch("DROP TRIGGER reject_ocr").unwrap();
        remember(&pr, path, &second).unwrap();
        assert_eq!(found_boxes(&pr).unwrap()[path], json!([]));
        assert_eq!(pr.meta(OCR).unwrap().unwrap()[path], json!([]));
        drop(pr);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn near_boxes_become_one_block() {
        let lines = [[10, 40, 50, 60], [0, 0, 40, 20], [45, 5, 90, 25], [300, 300, 340, 320]];
        assert_eq!(merge_boxes(&lines), [[0, 0, 90, 25], [10, 40, 50, 60], [300, 300, 340, 320]]);
    }

    #[test]
    fn ocr_hints_keep_text_box_confidence_and_order() {
        let found = vec![
            textfind::Found { text: "二".into(), bbox: [5, 6, 7, 8], confidence: 0.82 },
            textfind::Found { text: "一".into(), bbox: [1, 2, 3, 4], confidence: 0.91 },
        ];
        let hints = ocr_hints(&found);
        assert_eq!(hints[0], json!({"text": "一", "box": [1, 2, 3, 4], "confidence": 0.91, "order": 0}));
        assert_eq!(hints[1]["order"], 1);
    }

    #[test]
    fn time_left_waits_for_the_pace() {
        let mut eta = Eta(None);
        assert_eq!(eta.text(1, 10), "");
        assert_eq!(eta.text(2, 10), ""); // less than three seconds in
        eta.0 = Some((Instant::now() - std::time::Duration::from_secs(600), 0));
        assert_eq!(eta.text(5, 10), "about 10 min left");
        eta.0 = Some((Instant::now() - std::time::Duration::from_secs(30), 0));
        assert_eq!(eta.text(5, 10), "less than a minute left");
    }
}
