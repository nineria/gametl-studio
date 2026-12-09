//! Remove from Library (gametl/api.py m_remove_files, m_remove, m_delete_forever; project.py game_files, folder_size,
//! size_text, delete_folder). What belongs to a game is only listed when it is clearly what it claims to be, and never
//! when it holds the library, the user's home or a standard folder, or another library game. Files go to the Bin; a
//! permanent delete happens only for what the Bin refused, after the window asked, and only for what was just offered.
use crate::api::text;
use crate::project::{Project, Result};
use crate::store::{Library, app_home, path_str};
use crate::tasks::Hub;
use serde_json::{Map, Value, json};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::store::e;

/// What the Bin refused last, which `delete_forever` may delete.
struct Deletable {
    paths: HashSet<String>,
}

static DELETABLE: Mutex<Option<Deletable>> = Mutex::new(None);

/// A path in the form it is compared in: resolved, and on Windows in one case, as Python's Windows paths compare.
fn key(p: &Path) -> PathBuf {
    let text = path_str(&crate::library::resolve(p));
    let text = text.strip_prefix(r"\\?\").unwrap_or(&text);
    PathBuf::from(if cfg!(windows) { text.to_lowercase() } else { text.to_string() })
}

/// `p` is `k` or a folder above it.
fn around(p: &Path, k: &Path) -> bool {
    k.starts_with(p)
}

/// `p` is, holds, or lies inside one of `keep`.
fn touches(p: &Path, keep: &[PathBuf]) -> bool {
    keep.iter().any(|k| around(p, k) || p.starts_with(k))
}

fn deep_enough(p: &Path) -> bool {
    p.components().count() > 2
}

fn meta_of(db: &rusqlite::Connection, name: &str) -> Value {
    db.query_row("SELECT value FROM meta WHERE key=?", [name], |r| r.get::<_, String>(0))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(Value::Null)
}

/// project.game_files: everything on disk that belongs to a library game: the project folder, a patch built outside it, the
/// English copy and, last, the original game folder (asked about separately by the window).
fn game_files(game: &Map<String, Value>, others: &[&Map<String, Value>]) -> Result<Vec<(&'static str, PathBuf)>> {
    let field = |g: &Map<String, Value>, k: &str| g.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let src_shown = crate::library::resolve(Path::new(&field(game, "source_path")));
    let src = key(&src_shown);
    let home = key(&app_home());
    let user =
        std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map_or(PathBuf::new(), PathBuf::from);
    let mut standard = vec![home.clone(), key(&user)];
    if let Some(dir) = std::env::current_exe().ok().as_deref().and_then(Path::parent) {
        standard.push(key(dir)); // GameTL's own folder, and with it everything above it
    }
    for n in ["Desktop", "Documents", "Downloads", "Pictures", "Videos", "Music", "OneDrive"] {
        standard.push(key(&user.join(n)));
    }
    let games: Vec<PathBuf> = others
        .iter()
        .flat_map(|o| [field(o, "source_path"), field(o, "project_dir")])
        .filter(|p| !p.is_empty())
        .map(|p| key(Path::new(&p)))
        .collect();
    let mut keep = vec![src.clone()];
    keep.extend(games.iter().cloned());
    // one of our folders: never the game, inside it or above it
    let safe = |p: &Path| {
        let k = key(p);
        deep_enough(&k) && !around(&k, &home) && !touches(&k, &keep)
    };
    let mut out = Vec::new();
    let pdir_text = field(game, "project_dir");
    let pdir = PathBuf::from(&pdir_text);
    if !pdir_text.is_empty() && pdir.join("project.db").is_file() && safe(&pdir) {
        out.push(("project", pdir.clone()));
        let (copy, patch) = {
            let db = rusqlite::Connection::open(pdir.join("project.db")).map_err(e)?;
            (meta_of(&db, "playable_copy"), meta_of(&db, "last_patch"))
        };
        let pkey = key(&pdir);
        let inside = |x: &Path| key(x).starts_with(&pkey);
        let of = |k: &str| patch.get(k).and_then(Value::as_str).filter(|s| !s.is_empty());
        if let Some(d) = of("dir").map(PathBuf::from)
            && d.join("gametl_patch.json").is_file()
            && safe(&d)
            && !inside(&d)
        {
            out.push(("patch", d));
        }
        if let Some(z) = of("zip").map(PathBuf::from) {
            let name = z.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            // the suffix as Python's Path gives it, in its case
            if z.is_file() && name.contains("_EN_patch_") && name.ends_with(".zip") && safe(&z) && !inside(&z) {
                out.push(("patch", z));
            }
        }
        if let Some(c) = copy.as_str().filter(|s| !s.is_empty()).map(PathBuf::from) {
            // older copies can lack the marker: the one GameTL named "<original> (English)" next to the original counts
            let name = src_shown.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let named = src_shown.parent().map(|d| d.join(format!("{name} (English)")));
            let ours = c.join("GameTL_INSTALL.txt").is_file() || named.is_some_and(|n| key(&n) == key(&c));
            if ours && c.is_dir() && safe(&c) && !inside(&c) {
                out.push(("copy", c));
            }
        }
    }
    let shown = path_str(&src_shown);
    let shown = PathBuf::from(shown.strip_prefix(r"\\?\").unwrap_or(&shown));
    if shown.is_dir() && deep_enough(&src) && !standard.iter().any(|k| around(&src, k)) && !touches(&src, &games) {
        let found = crate::library::addgame::detect(&shown)?;
        if found.iter().any(|r| r.get("confidence").and_then(Value::as_f64).unwrap_or(0.0) >= 0.5) {
            out.push(("original", shown));
        }
    }
    Ok(out)
}

/// project.folder_size: links aren't followed.
fn folder_size(p: &Path) -> u64 {
    let Ok(m) = std::fs::metadata(p) else { return 0 };
    if m.is_file() {
        return m.len();
    }
    let mut total = 0;
    for en in std::fs::read_dir(p).into_iter().flatten().flatten() {
        let Ok(m) = std::fs::symlink_metadata(en.path()) else { continue };
        total += if m.is_dir() { folder_size(&en.path()) } else { m.len() };
    }
    total
}

/// project.size_text
fn size_text(bytes: u64) -> String {
    let mut n = bytes as f64;
    for unit in ["bytes", "KB", "MB"] {
        if n < 1024.0 {
            return if unit == "bytes" {
                format!("{n:.0} byte{}", if n == 1.0 { "" } else { "s" })
            } else {
                format!("{n:.1} {unit}")
            };
        }
        n /= 1024.0;
    }
    format!("{n:.1} GB")
}

/// project.delete_folder: permanently deletes one folder or file (read-only files too); true when it is gone. A file in
/// use (the game still running) stays and is reported by the caller.
fn delete_folder(p: &Path) -> bool {
    fn writable(p: &Path) {
        if let Ok(m) = std::fs::symlink_metadata(p)
            && m.permissions().readonly()
        {
            let mut perm = m.permissions();
            #[allow(clippy::permissions_set_readonly_false)]
            perm.set_readonly(false);
            let _ = std::fs::set_permissions(p, perm);
        }
    }
    fn clear(dir: &Path) {
        for en in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = en.path();
            writable(&path);
            match std::fs::symlink_metadata(&path) {
                Ok(m) if m.is_dir() => {
                    clear(&path);
                    let _ = std::fs::remove_dir(&path);
                }
                Ok(m) if m.file_type().is_symlink() && path.is_dir() => {
                    let _ = std::fs::remove_dir(&path);
                }
                _ => {
                    let _ = std::fs::remove_file(&path);
                }
            }
        }
    }
    writable(p);
    if p.is_file() {
        let _ = std::fs::remove_file(p);
    } else if std::fs::symlink_metadata(p).is_ok_and(|m| m.is_dir()) {
        clear(p);
        let _ = std::fs::remove_dir(p);
    }
    !p.exists()
}

/// The game's listed files.
fn files_of(lib: &Library, game: &str) -> Result<Vec<(&'static str, PathBuf)>> {
    let all = lib.games().map_err(e)?;
    let Some(g) = all.iter().find(|g| g.get("id").and_then(Value::as_str) == Some(game)) else {
        return Err("This game is no longer in the library.".into());
    };
    let others: Vec<&Map<String, Value>> =
        all.iter().filter(|o| o.get("id").and_then(Value::as_str) != Some(game)).collect();
    game_files(g, &others)
}

/// m_remove_files: what "Also delete this game's files" would move to the Bin: [{kind, path, name, size}], the original
/// last.
pub fn remove_files(lib: &Library, p: &Map<String, Value>) -> Result<Value> {
    let files = files_of(lib, text(p, "game")?)?;
    Ok(Value::Array(
        files
            .iter()
            .map(|(kind, f)| {
                let name = f.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                json!({"kind": kind, "path": path_str(f), "name": name, "size": size_text(folder_size(f))})
            })
            .collect(),
    ))
}

/// m_remove: Remove from Library. `delete` (paths from remove_files, no others) go to the Bin; `restore` first puts the
/// original files back into a game folder holding GameTL's English. → {left: paths still on disk}.
pub fn remove(lib: &Library, hub: &Arc<Hub>, p: &Map<String, Value>) -> Result<Value> {
    let game = text(p, "game")?;
    let files = files_of(lib, game)?;
    let allowed: HashSet<String> = files.iter().map(|(_, f)| path_str(f)).collect();
    let asked: Vec<String> = p
        .get("delete")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(String::from))
        .filter(|d| allowed.contains(d)) // only what remove_files offered, never another path
        .collect();
    let restore = p.get("restore").is_some_and(crate::library::truthy);
    let redrawing = hub
        .redraws_of(game)
        .as_object()
        .is_some_and(|all| all.values().any(|state| matches!(state.as_str(), Some("queued" | "running"))));
    if (!asked.is_empty() || restore) && (hub.busy() || redrawing) {
        return Err(
            "Something is still running. Wait for the task or the picture redraws to finish (or press Stop), then \
                    remove the game again."
                .into(),
        );
    }
    if restore {
        let pr = Project::open(lib, game)?;
        if crate::project::journey::english_inside(&pr)? {
            crate::project::inplace::restore(&pr, &|_| {})?;
        }
    }
    crate::pictures::picturescan::stop_looking(game); // nothing of this game stays open while its files go
    lib.remove(game).map_err(e)?;
    let (gone, left): (Vec<String>, Vec<String>) =
        asked.into_iter().partition(|d| crate::library::trash::move_to_trash(Path::new(d)));
    drop_empty_folders(&app_home().join("game-libs"), &gone);
    *crate::pictures::picturepage::lock(&DELETABLE) = Some(Deletable { paths: left.iter().cloned().collect() });
    Ok(json!({"left": left}))
}

/// m_delete_forever: permanently deletes what `remove` couldn't move to the Bin (too big for it). → {left: paths still
/// there}.
pub fn delete_forever(p: &Map<String, Value>) -> Result<Value> {
    let held = crate::pictures::picturepage::lock(&DELETABLE).take();
    let allowed = held.map_or(HashSet::new(), |d| d.paths);
    let (left, gone): (Vec<String>, Vec<String>) = p
        .get("paths")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(String::from))
        .partition(|d| !allowed.contains(d) || !delete_folder(Path::new(d)));
    drop_empty_folders(&app_home().join("game-libs"), &gone);
    Ok(json!({"left": left}))
}

/// The `<engine>/<title>` folders in game-libs that a removed game's `Game` and `Translation` leave empty. Only empty
/// folders inside `libs` go.
fn drop_empty_folders(libs: &Path, gone: &[String]) {
    let libs = key(libs);
    for d in gone {
        let mut at = Path::new(d).parent();
        while let Some(dir) = at.filter(|dir| key(dir).starts_with(&libs) && key(dir) != libs) {
            if std::fs::remove_dir(dir).is_err() {
                break; // not empty: another game, or the other half of this one
            }
            at = dir.parent();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_read_as_python_writes_them() {
        assert_eq!(size_text(0), "0 bytes");
        assert_eq!(size_text(1), "1 byte");
        assert_eq!(size_text(1023), "1023 bytes");
        assert_eq!(size_text(1536), "1.5 KB");
        assert_eq!(size_text(5 * 1024 * 1024), "5.0 MB");
        assert_eq!(size_text(3 * 1024 * 1024 * 1024), "3.0 GB");
    }

    #[test]
    fn folders_above_or_inside_count_as_touching() {
        let (a, b) = (PathBuf::from("/x/y"), PathBuf::from("/x/y/z"));
        assert!(around(&a, &b) && around(&a, &a) && !around(&b, &a));
        assert!(touches(&b, std::slice::from_ref(&a)) && touches(&a, std::slice::from_ref(&b)));
        assert!(!touches(Path::new("/x/yy"), &[a]));
    }

    #[test]
    fn a_removed_game_leaves_no_empty_folders_in_game_libs() {
        let root = std::env::temp_dir().join(format!("gametl-empty-{}", std::process::id()));
        let libs = root.join("game-libs");
        for d in ["Unity/A", "Unity/B/Game"] {
            std::fs::create_dir_all(libs.join(d)).unwrap();
        }
        std::fs::create_dir_all(root.join("elsewhere/x")).unwrap();
        // Game and Translation of A already went to the Bin
        let gone = [libs.join("Unity/A/Game"), libs.join("Unity/A/Translation"), root.join("elsewhere/x/y")];
        drop_empty_folders(&libs, &gone.map(|p| path_str(&p)));
        assert!(!libs.join("Unity/A").exists(), "the empty title folder went");
        assert!(libs.join("Unity/B/Game").is_dir(), "another game stays, and so does its engine folder");
        assert!(root.join("elsewhere/x").is_dir(), "nothing outside game-libs is touched");
        std::fs::remove_dir(libs.join("Unity/B/Game")).unwrap();
        drop_empty_folders(&libs, &[path_str(&libs.join("Unity/B/Game"))]);
        assert!(!libs.join("Unity").exists() && libs.is_dir(), "an empty engine folder goes, game-libs stays");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_read_only_file_is_deleted_too() {
        let dir = std::env::temp_dir().join(format!("gametl-del-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        let f = dir.join("sub").join("ro.txt");
        std::fs::write(&f, "x").unwrap();
        let mut perm = std::fs::metadata(&f).unwrap().permissions();
        perm.set_readonly(true);
        std::fs::set_permissions(&f, perm).unwrap();
        assert!(delete_folder(&dir) && !dir.exists());
    }
}
