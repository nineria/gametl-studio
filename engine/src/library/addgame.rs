//! Add Game (gametl/api.py m_check_game, m_add; project.py Project.create; inplace.py make_mirror): which game type a
//! folder is, the immutable untouched copy, the list of the game's files, the untouched view for English in the game's
//! own folder, and the first scan. The cover picture is drawn by the Python engine (its picture code).
use crate::adapters::{self, ADAPTERS, CANT_READ, GameType, rust_type};
use crate::library::thousands;
use crate::project::Project;
use crate::project::scan::sha256_file;
use crate::store::{Library, app_home, now, path_str, str_of};
use crate::tasks::Hub;
use regex::Regex;
use rusqlite::params;
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

type Result<T> = std::result::Result<T, String>;

const SKIP_DIRS: &[&str] =
    &["save", ".translation", ".translation_backup_ja", "__pycache__", ".git", "_gametl_backup", "graft", ".claude"];
const SKIP_FILES: &[&str] = &[".env", "debug.log"];
const MIRROR_SKIP_DIRS: &[&str] =
    &[".translation", ".translation_backup_ja", "__pycache__", ".git", "_gametl_backup", "graft", ".claude"];
const SAVE_DIRS: &[&str] = &["save", "saves", "savedata", "savegames", "saved"];
static SAVE_FILE: LazyLock<Regex> =
    LazyLock::new(|| adapters::jsscan::rx(r"(?i)(^save\d*\.(rvdata2?|rxdata)\n?\z)|\.(rpgsave|rmmzsave|sav)\n?\z"));

use crate::store::e;

/// adapters.detect: every game type's answer, best confidence first. A game type that can't read what it finds doesn't
/// take the game.
pub fn detect(path: &Path) -> Result<Vec<Value>> {
    let mut found = Vec::new();
    for a in ADAPTERS {
        let Some(gt) = rust_type(a.id) else { continue };
        match gt.detect(path) {
            Ok(Some(r)) => found.push(r),
            Ok(None) => {}
            Err(m) if m == CANT_READ => {}
            Err(m) => return Err(m),
        }
    }
    let conf = |r: &Value| r.get("confidence").and_then(Value::as_f64).unwrap_or(0.0);
    found.sort_by(|a, b| conf(b).total_cmp(&conf(a)));
    Ok(found)
}

/// Api._detect: the game type that takes this path, or why none does.
fn best(path: &str) -> Result<Value> {
    let found = detect(Path::new(path))?;
    let Some(top) = found.into_iter().next() else {
        return Err("This doesn’t look like a supported game.".into());
    };
    if top.get("confidence").and_then(Value::as_f64).unwrap_or(0.0) < 0.5 {
        let warnings: Vec<&str> =
            top.get("warnings").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
        return Err(format!("Not supported: {}. {}", str_of(&top, "engine"), warnings.join(" ")));
    }
    Ok(top)
}

/// m_check_game: {title, engine, originals: the folder was translated before and the original files were kept in
/// .translation_backup_ja}.
pub fn check_game(p: &Map<String, Value>) -> Result<Value> {
    let path = crate::api::text(p, "path")?;
    let det = best(path)?;
    let given = Path::new(path);
    let base =
        if given.is_dir() { given.to_path_buf() } else { given.parent().map_or(PathBuf::new(), Path::to_path_buf) };
    let markers = det.pointer("/details/prior_translation_markers").is_some_and(crate::library::truthy);
    let engine = format!("{} {}", str_of(&det, "engine"), str_of(&det, "version"));
    Ok(json!({"title": str_of(&det, "title"), "engine": crate::pystr::strip(&engine),
                   "originals": markers && base.join(".translation_backup_ja").is_dir()}))
}

/// m_add: makes the project, scans it, makes the cover. → done result {"game": new id}.
pub fn add(hub: &Arc<Hub>, p: &Map<String, Value>) -> Result<Value> {
    let path = crate::api::text(p, "path")?.to_string();
    best(&path)?;
    let use_originals = p.get("use_originals").is_some_and(crate::library::truthy);
    hub.start(None, move |ctx| {
        let lib = Library::open().map_err(e)?;
        let log = |m: &str| ctx.log(m);
        let src = into_game_libs(Path::new(&path), false, &log)?;
        let overlay = use_originals.then(|| {
            let base = if src.is_dir() { src.clone() } else { src.parent().map_or(PathBuf::new(), Path::to_path_buf) };
            base.join(".translation_backup_ja")
        });
        let work = translation_dir(&adapters::game_root(&src));
        let pr = create_in(&src, work.as_deref(), None, overlay.as_deref(), &lib, &log)?;
        let id = pr.id.clone();
        let has_units = pr.count("SELECT COUNT(*) FROM units", &[])? > 0;
        let (adapter, dir) = (pr.adapter.clone(), pr.dir.clone());
        drop(pr);
        if !has_units {
            crate::translation::translating::scan_step(ctx, &lib, &id)?;
        }
        if adapter == "rpgmaker-mvmz" && crate::pictures::picturetransfer::cover_files(&dir).is_empty() {
            let _ = crate::adapters::rpgmaker::make_cover(&Project::open(&lib, &id)?); // no title screen: no cover
        }
        Ok(json!({"game": id}))
    })
}

/// In each game-libs copy: the folder it was copied from (re-adding that folder reuses the copy).
const SOURCE_NOTE: &str = "GameTL_SOURCE.txt";

/// A game's title as a folder name: readable, without the characters Windows refuses.
fn folder_name(title: &str) -> String {
    let clean: String =
        title.chars().map(|c| if c.is_control() || r#"<>:"/\|?*"#.contains(c) { '_' } else { c }).take(60).collect();
    let clean = clean.trim().trim_end_matches('.').trim();
    if clean.is_empty() { "Game".into() } else { clean.into() }
}

/// `dir/name`, or `dir/name (2)`… when that is taken.
fn free_name(dir: &Path, name: &str) -> PathBuf {
    (1..)
        .map(|n| dir.join(if n == 1 { name.to_string() } else { format!("{name} ({n})") }))
        .find(|d| !d.exists())
        .unwrap()
}

/// Each game in game-libs: `<engine>/<title>/Game` (the game) beside `<engine>/<title>/Translation` (its project).
const GAME_DIR: &str = "Game";
const WORK_DIR: &str = "Translation";

/// A new `game-libs/<engine>/<title>/Game` (` (2)`… after the title when it is taken).
fn new_game_dir(engine: &str, title: &str) -> PathBuf {
    let libs = app_home().join("game-libs");
    free_name(&libs.join(folder_name(engine)), &folder_name(title)).join(GAME_DIR)
}

/// Where the project of a game folder goes: beside it when it is a `game-libs/<engine>/<title>/Game`.
fn translation_dir(game: &Path) -> Option<PathBuf> {
    let libs = real_path(&app_home().join("game-libs"));
    let title = game.parent()?;
    // resolved too: on a Mac the library may be reached through a link (/var is one)
    (game.file_name()? == GAME_DIR && real_path(title.parent()?.parent()?) == libs).then(|| title.join(WORK_DIR))
}

/// GameTL's own copy of every added game: `<library>/game-libs/<engine>/<title>/Game`, with
/// `GameTL_SOURCE.txt` naming where it came from. GameTL works on it, so the user may delete the folder they added from.
/// Returns the path to give `create` (the copy, or the program inside it). Re-adding the same folder reuses its copy; a
/// game already in game-libs and catalog files (one text file) aren't copied. `move_folder`: the folder itself moves there
/// when it is on the same drive (Move all games; adding a game always copies).
pub fn into_game_libs(given: &Path, move_folder: bool, log: &dyn Fn(&str)) -> Result<PathBuf> {
    let libs = app_home().join("game-libs");
    let src = real_path(given);
    let det = best(&path_str(&src))?;
    if src.starts_with(real_path(&libs)) || str_of(&det, "adapter") == "catalog" {
        return Ok(src);
    }
    let root = adapters::game_root(&src);
    let from = path_str(&root);
    let subdirs = |d: &Path| -> Vec<PathBuf> {
        std::fs::read_dir(d).into_iter().flatten().flatten().map(|en| en.path()).filter(|p| p.is_dir()).collect()
    };
    // copies sit in <engine>/<title>/Game (made earlier: <engine>/<title>, or right in game-libs)
    let (mut copies, mut level) = (Vec::new(), vec![libs.clone()]);
    for _ in 0..3 {
        level = level.iter().flat_map(|d| subdirs(d)).collect();
        copies.extend(level.iter().cloned());
    }
    let made = copies.into_iter().find(|c| {
        std::fs::read_to_string(c.join(SOURCE_NOTE)).is_ok_and(|s| s.trim().eq_ignore_ascii_case(from.trim()))
    });
    let dest = match &made {
        Some(c) => c.clone(),
        None => new_game_dir(str_of(&det, "engine"), &crate::text::clean_title(str_of(&det, "title"))),
    };
    let parent = dest.parent().unwrap_or(&libs);
    if made.is_some() {
        log(&format!("Using GameTL's copy of this game made earlier: {}", path_str(&dest)));
    } else if move_folder
        && std::fs::create_dir_all(parent).is_ok()
        && std::fs::rename(&root, &dest).is_ok()
        && std::fs::write(dest.join(SOURCE_NOTE), &from).is_ok()
    {
        log(&format!("Moved the game into GameTL's game library: {}", path_str(&dest)));
    } else {
        // another drive (or a file in use): a copy
        log(&format!("Copying the game into GameTL's game library: {}", path_str(&dest)));
        std::fs::create_dir_all(parent).map_err(e)?;
        let part = parent.join(format!("{}.partial", dest.file_name().unwrap_or_default().to_string_lossy()));
        let _ = std::fs::remove_dir_all(&part);
        let copied = crate::project::inplace::copy_tree(&root, &part, &|_| false)
            .and_then(|()| std::fs::write(part.join(SOURCE_NOTE), &from).map_err(e));
        if let Err(err) = copied {
            let _ = std::fs::remove_dir_all(&part);
            return Err(format!("Couldn’t copy the game into GameTL’s game library: {err}"));
        }
        rename_retry(&part, &dest).map_err(e)?;
        log("Copied. GameTL works on its own copy now, so you may delete the folder you added it from.");
    }
    Ok(src.strip_prefix(&root).map_or(dest.clone(), |rest| dest.join(rest)))
}

/// A copy in game-libs from before `<title>/Game` (right in game-libs, or `<engine>/<title>`) renamed into place.
fn lay_out(at: &Path, engine: &str) -> Result<PathBuf> {
    let libs = real_path(&app_home().join("game-libs"));
    let fail = |err: std::io::Error| format!("couldn’t move its folder ({})", os_text(&err));
    if at.parent().and_then(Path::parent) == Some(libs.as_path()) {
        // <engine>/<title> becomes <engine>/<title>/Game
        let tmp = crate::project::inplace::with_suffix_added(at, ".moving");
        rename_retry(at, &tmp).map_err(fail)?;
        std::fs::create_dir_all(at).map_err(e)?;
        rename_retry(&tmp, &at.join(GAME_DIR)).map_err(fail)?;
        return Ok(at.join(GAME_DIR));
    }
    let dest = new_game_dir(engine, &at.file_name().unwrap_or_default().to_string_lossy());
    std::fs::create_dir_all(dest.parent().unwrap_or(&libs)).map_err(e)?;
    rename_retry(at, &dest).map_err(fail)?;
    Ok(dest)
}

/// A path as it is written inside a JSON string.
fn json_text(p: &Path) -> String {
    let s = serde_json::to_string(&path_str(p)).unwrap_or_default();
    s.trim_matches('"').to_string()
}

/// A project folder renamed to `new`; the library and the project's own settings (patch paths…) follow.
fn move_project(lib: &Library, id: &str, old: &Path, new: &Path) -> Result<()> {
    rename_retry(old, new).map_err(|err| os_text(&err))?;
    let db = rusqlite::Connection::open(new.join("project.db")).map_err(e)?;
    db.execute(
        "UPDATE meta SET value=replace(value, ?1, ?2) WHERE instr(value, ?1) > 0",
        params![json_text(old), json_text(new)],
    )
    .map_err(e)?;
    lib.db.conn.execute("UPDATE games SET project_dir=? WHERE id=?", params![path_str(new), id]).map_err(e)?;
    Ok(())
}

/// m_move_to_game_libs: every library game gets the layout `game-libs/<engine>/<title>/Game` + `/Translation`: a game
/// elsewhere moves there (a copy when on another drive; the old folder may then be deleted), an earlier copy in game-libs
/// is renamed into place, and the project folder moves beside it. The project's untouched originals are hard links and
/// its paths inside the game relative: only where the folders are changes. Games whose folder is missing are skipped.
/// → {"moved", "skipped"}.
pub fn move_to_game_libs(hub: &Arc<Hub>) -> Result<Value> {
    hub.start(None, move |ctx| {
        let lib = Library::open().map_err(e)?;
        let log = |m: &str| ctx.log(m);
        let libs = real_path(&app_home().join("game-libs"));
        let (mut moved, mut skipped) = (0, 0);
        for g in lib.games().map_err(e)? {
            let field = |k: &str| g.get(k).and_then(Value::as_str).unwrap_or("").to_string();
            let (id, title, old) = (field("id"), field("title"), PathBuf::from(field("source_path")));
            let (at, old_work) = (real_path(&old), PathBuf::from(field("project_dir")));
            let laid_out = translation_dir(&at).is_some();
            if field("adapter") == "catalog" || (laid_out && translation_dir(&at) == Some(real_path(&old_work))) {
                continue;
            }
            let pr = match Project::open(&lib, &id) {
                Ok(pr) if old.is_dir() => pr,
                _ => {
                    log(&format!("Skipped {title}: its folder or project is missing"));
                    skipped += 1;
                    continue;
                }
            };
            let mut root = at.clone();
            if !laid_out {
                let input = pr.meta("source_input")?.and_then(|v| v.as_str().map(PathBuf::from)).filter(|p| p.exists());
                let input = input.as_deref().unwrap_or(&old);
                // a copy made earlier inside game-libs is renamed into place; any other folder moves or is copied there
                let placed = if at.starts_with(&libs) {
                    lay_out(&at, &field("engine")).map(|dest| {
                        log(&format!("Filed {title} under {}", path_str(&dest)));
                        real_path(input).strip_prefix(&at).map_or(dest.clone(), |rest| dest.join(rest))
                    })
                } else {
                    into_game_libs(input, true, &log)
                };
                let new_input = match placed {
                    Ok(p) => p,
                    Err(m) => {
                        log(&format!("Skipped {title}: {m}"));
                        skipped += 1;
                        continue;
                    }
                };
                root = adapters::game_root(&new_input);
                let (old_root, new_root) = (pr.game()?, path_str(&root));
                if pr.meta("playable_copy")?.as_ref().and_then(Value::as_str) == Some(path_str(&old_root).as_str()) {
                    pr.set_meta("playable_copy", &json!(new_root))?; // English in the game's own folder: now the copy
                }
                pr.set_meta("source_root", &json!(new_root))?;
                pr.set_meta("source_input", &json!(path_str(&new_input)))?;
                lib.db.conn.execute("UPDATE games SET source_path=? WHERE id=?", params![new_root, id]).map_err(e)?;
            }
            drop(pr); // the project folder can only move closed
            if let Some(work) = translation_dir(&root).filter(|w| *w != real_path(&old_work)) {
                match move_project(&lib, &id, &old_work, &work) {
                    Ok(()) => log(&format!("{title}: its translation work is now in {}", path_str(&work))),
                    Err(m) => log(&format!("{title}: its translation work stays in {} ({m})", path_str(&old_work))),
                }
            }
            moved += 1;
        }
        let _ = std::fs::remove_dir(app_home().join("projects")); // only when it is empty now
        log(&format!(
            "Moved {moved} game(s) into {}. Games copied from another drive can be deleted from their old folders now.",
            path_str(&libs)
        ));
        Ok(json!({"moved": moved, "skipped": skipped}))
    })
}

/// m_unpack_info: Unpack a Copy, before asking: where the copy goes, how big the game is, whether UberWolf still has to be
/// downloaded.
pub fn unpack_info(lib: &Library, p: &Map<String, Value>) -> Result<Value> {
    use crate::adapters::wolfunpack as unpack;
    let pr = Project::open(lib, crate::api::text(p, "game")?)?;
    let game = pr.game()?;
    let dest = unpack::default_destination(&game);
    Ok(json!({"dest": dest.file_name().map(|n| n.to_string_lossy().into_owned()), "size": unpack::folder_size(&game),
              "tool_ready": unpack::tool_ready(), "tool_size": unpack::TOOL_SIZE}))
}

/// m_unpack: an unpacked copy beside a packed WOLF game, which takes the game's place in the library (the packed entry had
/// nothing translated yet). The task's result names the new game.
pub fn unpack(lib: &Library, hub: &Arc<Hub>, p: &Map<String, Value>) -> Result<Value> {
    let game = crate::api::text(p, "game")?.to_string();
    let pr = Project::open(lib, &game)?;
    let (src, det) = (pr.game()?, pr.meta("detect")?.unwrap_or(Value::Null));
    let exe =
        det.pointer("/details/exe").and_then(Value::as_str).filter(|s| !s.is_empty()).unwrap_or("Game.exe").to_string();
    drop(pr);
    hub.start(None, move |ctx| {
        let lib = Library::open().map_err(e)?;
        let log = |m: &str| ctx.log(m);
        let mut out = crate::adapters::wolfunpack::unpack_copy(&src, &exe, &log)?;
        // made beside a game-libs `Game`: it becomes a game of its own there, `<title> (unpacked)/Game`
        if let Some(title) = out.parent().filter(|t| translation_dir(&t.join(GAME_DIR)).is_some()) {
            let name = format!("{} (unpacked)", title.file_name().unwrap_or_default().to_string_lossy());
            let dest = new_game_dir(str_of(&det, "engine"), &name);
            std::fs::create_dir_all(dest.parent().unwrap_or(title)).map_err(e)?;
            rename_retry(&out, &dest).map_err(e)?;
            out = dest;
        }
        let np = create_in(&out, translation_dir(&out).as_deref(), None, None, &lib, &log)?;
        let id = np.id.clone();
        let has_units = np.count("SELECT COUNT(*) FROM units", &[])? > 0;
        drop(np);
        if !has_units {
            crate::translation::translating::scan_step(ctx, &lib, &id)?;
        }
        lib.remove(&game).map_err(e)?;
        Ok(json!({"game": id}))
    })
}

/// `Path.resolve()`, without Windows' `\\?\` prefix.
fn real_path(p: &Path) -> PathBuf {
    let r = crate::library::resolve(p);
    let s = r.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    match s.strip_prefix(r"\\?\") {
        Some(rest) => PathBuf::from(rest),
        None => r,
    }
}

/// project.slug
fn slug(t: &str) -> String {
    static NOT_WORD: LazyLock<Regex> = LazyLock::new(|| adapters::jsscan::rx(r"[^\w\-]+"));
    let s = NOT_WORD.replace_all(t, "_");
    let cut: String = s.trim_matches('_').chars().take(40).collect();
    if cut.is_empty() { "game".into() } else { cut }
}

fn upsert_game(lib: &Library, cols: &[(&str, rusqlite::types::Value)]) -> Result<()> {
    let names: Vec<&str> = cols.iter().map(|(k, _)| *k).collect();
    let sets: Vec<String> = names.iter().filter(|k| **k != "id").map(|k| format!("{k}=excluded.{k}")).collect();
    let sql = format!(
        "INSERT INTO games({}) VALUES({}) ON CONFLICT(id) DO UPDATE SET {}",
        names.join(","),
        vec!["?"; names.len()].join(","),
        sets.join(",")
    );
    lib.db.conn.execute(&sql, rusqlite::params_from_iter(cols.iter().map(|(_, v)| v.clone()))).map_err(e)?;
    Ok(())
}

fn game_columns(
    id: &str,
    title: &str,
    source: &str,
    pdir: &Path,
    det: &Value,
) -> Vec<(&'static str, rusqlite::types::Value)> {
    use rusqlite::types::Value as S;
    let t = |s: &str| S::Text(s.to_string());
    vec![
        ("id", t(id)),
        ("title", t(title)),
        ("source_path", t(source)),
        ("project_dir", t(&path_str(pdir))),
        ("engine", t(str_of(det, "engine"))),
        ("version", t(str_of(det, "version"))),
        ("adapter", t(str_of(det, "adapter"))),
        ("source_lang", t("ja")),
        ("target_lang", t("en")),
        ("added_at", S::Real(now())),
        ("last_activity", S::Real(now())),
    ]
}

fn mtime_ns(m: &std::fs::Metadata) -> i64 {
    m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos() as i64)
}

/// os.walk's order: a folder's files, then its folders one by one. (relative path, its metadata)
fn walk_files(dir: &Path, rel: &str, skip_dir: &dyn Fn(&str) -> bool, out: &mut Vec<(String, std::fs::Metadata)>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut dirs = Vec::new();
    for en in rd.flatten() {
        let name = en.file_name().to_string_lossy().into_owned();
        let path = en.path();
        let at = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
        if path.is_dir() {
            if !skip_dir(&name) {
                dirs.push((path, at));
            }
        } else if let Ok(m) = std::fs::metadata(&path) {
            out.push((at, m));
        }
    }
    for (path, at) in dirs {
        walk_files(&path, &at, skip_dir, out);
    }
}

/// inplace.files: the game's files (relative, "/"), without saves and GameTL's leftovers, sorted.
pub fn mirror_files(folder: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let skip = |d: &str| MIRROR_SKIP_DIRS.contains(&d) || SAVE_DIRS.contains(&d.to_lowercase().as_str());
    walk_files(folder, "", &skip, &mut found);
    let mut names: Vec<String> = found
        .into_iter()
        .map(|(r, _)| r)
        .filter(|r| {
            let (dirs, last) = r.rsplit_once('/').unwrap_or(("", r));
            !last.ends_with(crate::project::inplace::TMP)
                && !dirs.split('/').any(|d| SAVE_DIRS.contains(&d.to_lowercase().as_str()))
                && !SAVE_FILE.is_match(last)
        })
        .collect();
    names.sort_by(|a, b| a.chars().cmp(b.chars()));
    names
}

fn rename_retry(a: &Path, b: &Path) -> std::io::Result<()> {
    let mut last = Ok(());
    for _ in 0..5 {
        last = std::fs::rename(a, b);
        match &last {
            Ok(()) => return Ok(()),
            Err(_) => std::thread::sleep(std::time::Duration::from_millis(100)),
        }
    }
    last
}

/// The system's words for a failed call, as Python's `exc.strerror` has them.
fn os_text(err: &std::io::Error) -> String {
    let s = err.to_string();
    let bare = s.split(" (os error").next().unwrap_or(&s);
    bare.trim_end_matches('.').to_string()
}

/// inplace.start for a new game: hard-link every file of the game into `<project>/original`. False (and the reason
/// logged) when this drive can't keep the untouched view; the game then keeps a separate English copy.
pub fn start_in_place(pr: &Project, game: &Path, log: &dyn Fn(&str)) -> Result<bool> {
    let mirror = pr.dir.join("original");
    let part = pr.dir.join("original.partial");
    let _ = std::fs::remove_dir_all(&part);
    let names = mirror_files(game);
    let linked = (|| -> std::io::Result<()> {
        if std::env::var_os("GAMETL_TEST_NO_HARD_LINKS").is_some() {
            return Err(std::io::Error::from_raw_os_error(17)); // for tests: a game on another drive
        }
        for rel in &names {
            let d = part.join(rel);
            if let Some(dir) = d.parent() {
                std::fs::create_dir_all(dir)?;
            }
            std::fs::hard_link(game.join(rel), &d)?;
        }
        Ok(())
    })();
    if let Err(err) = linked {
        let _ = std::fs::remove_dir_all(&part);
        log(&format!(
            "GameTL can only put the English into the game's own folder when the game is on the same drive as GameTL's \
             library ({}). The English goes into a separate “(English)” copy instead.",
            os_text(&err)
        ));
        return Ok(false);
    }
    if mirror.exists() {
        std::fs::remove_dir_all(&mirror).map_err(e)?;
    }
    if names.is_empty() {
        std::fs::create_dir_all(&part).map_err(e)?;
    }
    rename_retry(&part, &mirror).map_err(e)?;
    log(&format!(
        "Kept an untouched view of the game's {} files (no extra space: hard links)",
        thousands(names.len() as i64)
    ));
    pr.set_meta("in_place", &Value::Bool(true))?;
    Ok(true)
}

/// Project.create, with the command line's choices: where the project goes, and which game type must take the game.
pub fn create_in(
    source: &Path,
    project_dir: Option<&Path>,
    adapter_id: Option<&str>,
    overlay: Option<&Path>,
    lib: &Library,
    log: &dyn Fn(&str),
) -> Result<Project> {
    let src = real_path(source);
    let mut found = detect(&src)?;
    if let Some(id) = adapter_id {
        found.retain(|r| str_of(r, "adapter") == id);
    }
    let Some(det) = found.into_iter().next() else { return Err(format!("no adapter recognises {}", path_str(&src))) };
    let adapter = str_of(&det, "adapter").to_string();
    let catalog = adapter == "catalog";
    if det.get("confidence").and_then(Value::as_f64).unwrap_or(0.0) < 0.5 {
        let warnings: Vec<&str> =
            det.get("warnings").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
        return Err(format!("Not supported: {}. {}", str_of(&det, "engine"), warnings.join(" ")));
    }
    let root = if src.is_file() && catalog {
        src.parent().map_or(PathBuf::new(), Path::to_path_buf)
    } else {
        adapters::game_root(&src)
    };
    let source_text = path_str(if catalog { &src } else { &root });
    let existing: Option<String> = lib
        .db
        .rows("SELECT * FROM games WHERE lower(source_path)=lower(?)", &[&source_text])
        .map_err(e)?
        .first()
        .and_then(|r| r.get("project_dir").and_then(Value::as_str).map(String::from));
    if let Some(dir) = existing.filter(|d| Path::new(d).join("project.db").is_file()) {
        log(&format!("Existing project found for this game; resuming it (baseline untouched): {dir}"));
        return Project::open(lib, &dir);
    }
    let hash = {
        use sha2::{Digest, Sha256};
        let h = Sha256::digest(source_text.to_lowercase().as_bytes());
        crate::store::hex(&h[..5])
    };
    let title = str_of(&det, "title").to_string();
    let game_id = format!("{}-{hash}", slug(&title));
    let pdir = project_dir.map_or_else(|| app_home().join("projects").join(&game_id), Path::to_path_buf);
    if pdir.join("project.db").exists() {
        log(&format!("Resuming project at {}", path_str(&pdir)));
        let pr = Project::open(lib, &path_str(&pdir))?;
        let shown = pr.meta("title")?.and_then(|v| v.as_str().map(String::from)).filter(|t| !t.is_empty());
        let shown = crate::text::clean_title(shown.as_deref().unwrap_or(&title));
        upsert_game(lib, &game_columns(&pr.id, &shown, &source_text, &pdir, &det))?;
        return Ok(pr);
    }
    let gt: Box<dyn GameType> = rust_type(&adapter).ok_or_else(|| format!("unknown game type {adapter}"))?;
    let shown_adapter = adapters::get(&adapter)?.name;
    std::fs::create_dir_all(&pdir).map_err(e)?;
    let pr = Project::create_db(&pdir)?;
    log(&format!(
        "Detected {} {} ({shown_adapter}); creating immutable baseline…",
        str_of(&det, "engine"),
        str_of(&det, "version")
    ));
    let mut files = gt.baseline_files(&root, &det)?;
    files.sort_by(|a, b| a.0.chars().cmp(b.0.chars()));
    files.dedup_by(|a, b| a.0 == b.0);
    let base = pdir.join("baseline");
    let mut overlay_used = 0;
    let mut reader = gt.baseline_reader(&root, &det);
    let mut rows = Vec::with_capacity(files.len());
    for (rel, role) in &files {
        let mut from = root.join(rel);
        if let Some(o) = overlay.filter(|o| o.join(rel).is_file()) {
            from = o.join(rel);
            overlay_used += 1;
        }
        let to = base.join(rel);
        if let Some(d) = to.parent() {
            std::fs::create_dir_all(d).map_err(e)?;
        }
        let packed = if from.is_file() { None } else { reader(rel) };
        if let Some(bytes) = packed {
            std::fs::write(&to, bytes).map_err(e)?; // a file inside the game's archive
        } else {
            std::fs::copy(&from, &to).map_err(e)?;
        }
        let m = std::fs::metadata(&to).map_err(e)?;
        let mut perm = m.permissions();
        perm.set_readonly(true);
        std::fs::set_permissions(&to, perm).map_err(e)?;
        rows.push((rel.clone(), sha256_file(&to)?, m.len() as i64, role.clone()));
    }
    let mut game_files = Vec::new();
    if !catalog {
        walk_files(&root, "", &|d| SKIP_DIRS.contains(&d), &mut game_files);
        game_files.retain(|(r, _)| !SKIP_FILES.contains(&r.rsplit('/').next().unwrap_or(r)));
    }
    pr.db
        .tx(|c| {
            for (rel, sha, size, role) in &rows {
                c.execute(
                    "INSERT INTO baseline_files(path,sha256,size,role) VALUES(?,?,?,?)",
                    params![rel, sha, size, role],
                )?;
            }
            for (rel, m) in &game_files {
                c.execute(
                    "INSERT INTO source_files(path,size,mtime_ns) VALUES(?,?,?)",
                    params![rel, m.len() as i64, mtime_ns(m)],
                )?;
            }
            Ok(())
        })
        .map_err(e)?;
    let overlay_meta = match overlay {
        Some(o) => json!({"path": path_str(o), "files": overlay_used}),
        None => Value::Null,
    };
    pr.set_meta("id", &json!(game_id))?;
    pr.set_meta("detect", &det)?;
    pr.set_meta("adapter", &json!(adapter))?;
    pr.set_meta("source_root", &json!(path_str(&root)))?;
    pr.set_meta("source_input", &json!(path_str(&src)))?;
    pr.set_meta("title", &json!(title))?;
    pr.set_meta("created", &json!(now()))?;
    pr.set_meta("app_version", &json!(env!("CARGO_PKG_VERSION")))?;
    pr.set_meta("baseline_overlay", &overlay_meta)?;
    pr.set_meta("queue", &json!({}))?;
    pr.set_meta("engine_options", &json!({}))?;
    pr.set_meta("playtest", &json!({"complete": false, "notes": ""}))?;
    pr.log("import", &format!("imported {} baseline files from {}", files.len(), path_str(&root)))?;
    let mut cols = game_columns(&game_id, &title, &source_text, &pdir, &det);
    cols.push(("progress", rusqlite::types::Value::Integer(0)));
    cols.push(("status", rusqlite::types::Value::Text("imported".into())));
    upsert_game(lib, &cols)?;
    let from_overlay = match overlay {
        Some(o) if overlay_used > 0 => format!(" ({overlay_used} from overlay {})", path_str(o)),
        _ => String::new(),
    };
    log(&format!("Baseline: {} files{from_overlay}", files.len()));
    let pr = Project::open(lib, &path_str(&pdir))?;
    let in_place =
        lib.get_setting(crate::settings::IN_PLACE_SETTING).map_err(e)?.is_none_or(|v| crate::library::truthy(&v));
    if !catalog && in_place {
        start_in_place(&pr, &root, log)?; // the English will go into the game's own folder
    }
    Ok(pr)
}
