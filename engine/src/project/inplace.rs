//! English in the game's own folder (gametl/inplace.py). GameTL keeps an untouched view of the game in
//! `<project>/original`: hard links to the game's files. Every write into the game folder makes a new file and renames it
//! over the old one (`replace_bytes`), which leaves the hard link, the original file, in place. Never write INTO a file
//! of the game folder: the original would change too. Saves are never part of the view and never touched.
use crate::adapters::GameType;
use crate::project::patch;
use crate::project::{Project, Result};
use crate::pyjson;
use crate::store::path_str;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const TMP: &str = ".gametl-tmp";
const LEDGER: &str = "inplace_added.json";

fn e(err: impl ToString) -> String {
    err.to_string()
}

/// `name` + suffix, beside the file.
pub fn with_suffix_added(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(suffix);
    path.with_file_name(name)
}

/// `os.replace` that waits out a brief Windows lock: Defender or the search indexer opens files just written or
/// hard-linked for a moment, and renaming them then fails with "Access is denied".
pub fn rename(src: &Path, dst: &Path) -> std::io::Result<()> {
    let mut wait = 100;
    for i in 0..5 {
        match std::fs::rename(src, dst) {
            Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied && i < 4 => {
                std::thread::sleep(Duration::from_millis(wait));
                wait *= 2;
            }
            other => return other,
        }
    }
    Ok(())
}

/// Write `path` as a new file renamed over the old one: a hard-linked original next to it stays untouched.
pub fn replace_bytes(path: &Path, data: &[u8]) -> Result<()> {
    let tmp = with_suffix_added(path, TMP);
    std::fs::write(&tmp, data).map_err(e)?;
    rename(&tmp, path).map_err(e)
}

/// `shutil.copy2`, by way of a new file: what was at `dst` is replaced, never written into.
pub fn copy_replacing(src: &Path, dst: &Path) -> Result<()> {
    let tmp = with_suffix_added(dst, TMP);
    copy_keeping_time(src, &tmp)?;
    rename(&tmp, dst).map_err(e)
}

/// `shutil.copy2`: the file with its modified time. `dst` must be a new file (a game file is never written into).
pub fn copy_keeping_time(src: &Path, dst: &Path) -> Result<()> {
    let _ = std::fs::remove_file(dst);
    std::fs::copy(src, dst).map_err(e)?;
    if let Ok(when) = std::fs::metadata(src).and_then(|m| m.modified())
        && let Ok(f) = std::fs::OpenOptions::new().write(true).open(dst)
    {
        let _ = f.set_modified(when);
    }
    Ok(())
}

/// `shutil.copytree` into a folder, leaving out names `skip` says to. Links are followed, as Python does.
pub fn copy_tree(src: &Path, dst: &Path, skip: &dyn Fn(&str) -> bool) -> Result<()> {
    std::fs::create_dir_all(dst).map_err(e)?;
    for en in std::fs::read_dir(src).map_err(e)? {
        let en = en.map_err(e)?;
        let name = en.file_name().to_string_lossy().into_owned();
        if skip(&name) {
            continue;
        }
        let (from, to) = (en.path(), dst.join(&name));
        if from.is_dir() {
            copy_tree(&from, &to, skip)?;
        } else {
            copy_keeping_time(&from, &to)?;
        }
    }
    Ok(())
}

/// inplace.files: the game's files (relative, "/"), without saves and GameTL's leftovers.
pub fn files(folder: &Path) -> BTreeSet<String> {
    crate::library::addgame::mirror_files(folder).into_iter().collect()
}

pub fn mirror_dir(pr: &Project) -> PathBuf {
    pr.dir.join("original")
}

fn ledger(pr: &Project) -> BTreeSet<String> {
    std::fs::read_to_string(pr.dir.join(LEDGER))
        .ok()
        .and_then(|s| serde_json::from_str::<Vec<String>>(&s).ok())
        .map_or(BTreeSet::new(), |v| v.into_iter().collect())
}

fn save_ledger(pr: &Project, names: &BTreeSet<String>) -> Result<()> {
    let list = Value::Array(sorted_by_code_point(names).into_iter().map(Value::String).collect());
    replace_bytes(&pr.dir.join(LEDGER), pyjson::dumps_indent(&list, 0, false).as_bytes())
}

fn sorted_by_code_point(names: &BTreeSet<String>) -> Vec<String> {
    let mut v: Vec<String> = names.iter().cloned().collect();
    v.sort_by(|a, b| a.chars().cmp(b.chars()));
    v
}

/// The original of `rel` back into the game folder (as a hard link: no extra space).
fn relink(pr: &Project, game: &Path, rel: &str) -> Result<()> {
    let (src, dst) = (mirror_dir(pr).join(rel), game.join(rel));
    if let Some(d) = dst.parent() {
        std::fs::create_dir_all(d).map_err(e)?;
    }
    let tmp = with_suffix_added(&dst, TMP);
    let _ = std::fs::remove_file(&tmp);
    std::fs::hard_link(&src, &tmp).map_err(e)?;
    rename(&tmp, &dst).map_err(e)
}

/// inplace.install: writes the English patch into the game folder (first time or update) and sets it up to run. Whatever
/// appeared in the folder meanwhile is noted, so Put Japanese Back can remove it again, also when this fails half way.
pub fn install(pr: &Project, gt: &dyn GameType, zip: &Path, prev: Option<&str>, log: &dyn Fn(&str)) -> Result<()> {
    let game = pr.game()?;
    recording(pr, || write_into_game(pr, gt, &game, zip, prev, log))?;
    pr.set_meta("playable_copy", &json!(path_str(&game)))
}

/// inplace.Recording: every file that appears in the game folder meanwhile (a GameTL write) is noted, so Put Japanese Back
/// can remove it again, also when `work` fails. Nothing to do for games with a separate copy.
pub fn recording<T>(pr: &Project, work: impl FnOnce() -> Result<T>) -> Result<T> {
    if !pr.in_place()? {
        return work();
    }
    let game = pr.game()?;
    let before = files(&game);
    let done = work();
    let mirror = files_in_mirror(pr);
    let added: BTreeSet<String> = files(&game).difference(&before).filter(|r| !mirror.contains(*r)).cloned().collect();
    if !added.is_empty() {
        save_ledger(pr, &ledger(pr).union(&added).cloned().collect())?;
    }
    done
}

fn files_in_mirror(pr: &Project) -> BTreeSet<String> {
    files(&mirror_dir(pr))
}

fn write_into_game(
    pr: &Project,
    gt: &dyn GameType,
    game: &Path,
    zip: &Path,
    prev: Option<&str>,
    log: &dyn Fn(&str),
) -> Result<()> {
    patch::install_patch(zip, game, true, log, false)?;
    let det = pr.meta("detect")?.unwrap_or(Value::Null);
    let source = pr.source()?;
    gt.prepare_copy(&source, game, &det, log, true)?;
    // pictures undone or reverted since the last write: their originals go back
    let mirror = files_in_mirror(pr);
    let now_in = patch::patch_paths(zip);
    let dropped: Vec<String> = match prev {
        Some(old) => {
            let mut d: Vec<String> = patch::patch_paths(Path::new(old)).difference(&now_in).cloned().collect();
            d.sort_by(|a, b| a.chars().cmp(b.chars()));
            d
        }
        None => Vec::new(),
    };
    let back: Vec<&String> = dropped.iter().filter(|r| mirror.contains(*r)).collect();
    for rel in &back {
        relink(pr, game, rel)?;
    }
    if let Some(first) = back.first() {
        log(&format!("Put back the original of {} file(s) no longer translated (e.g. {first})", back.len()));
    }
    let mut packed = gt.baseline_reader(&source, &det);
    for rel in &dropped {
        let f = game.join(rel);
        if mirror.contains(rel) || !f.is_file() {
            continue;
        }
        match packed(rel) {
            // the original is inside the game's archive (RPG Maker XP/VX)
            Some(data) => replace_bytes(&f, &data)?,
            // a file the patch added and no longer has
            None => std::fs::remove_file(&f).map_err(e)?,
        }
    }
    Ok(())
}

/// inplace.start: the game switches to "English in its own folder". False (and the reason logged) when this drive can't
/// keep the untouched view; the game then keeps a separate English copy.
pub fn start(pr: &Project, log: &dyn Fn(&str)) -> Result<bool> {
    if pr.in_place()? {
        return Ok(true);
    }
    crate::library::addgame::start_in_place(pr, &pr.game()?, log)
}

/// inplace.stop: back to a separate English copy (only while the game folder holds no English).
pub fn stop(pr: &Project) -> Result<()> {
    pr.set_meta("in_place", &json!(false))?;
    let _ = std::fs::remove_dir_all(mirror_dir(pr));
    let _ = std::fs::remove_file(pr.dir.join(LEDGER));
    Ok(())
}

/// inplace.restore, Put Japanese Back: the game folder gets its original files again (saves untouched). Files changed.
pub fn restore(pr: &Project, log: &dyn Fn(&str)) -> Result<usize> {
    let (mirror, game) = (mirror_dir(pr), pr.game()?);
    if !mirror.is_dir() {
        return Err("GameTL has no untouched view of this game to put back".into());
    }
    let keep = files(&mirror);
    let mut n = 0;
    for rel in sorted_by_code_point(&keep) {
        let g = game.join(&rel);
        let same = g.is_file() && same_file::is_same_file(&g, mirror.join(&rel)).unwrap_or(false);
        if !same {
            relink(pr, &game, &rel)?;
            n += 1;
        }
    }
    let added: BTreeSet<String> = ledger(pr).difference(&keep).cloned().collect();
    for rel in sorted_by_code_point(&added) {
        let g = game.join(&rel);
        if g.is_file() || std::fs::symlink_metadata(&g).is_ok_and(|m| m.file_type().is_symlink()) {
            std::fs::remove_file(&g).map_err(e)?;
            n += 1;
        }
    }
    // folders GameTL made that are now empty, the deepest first
    let mut folders: Vec<String> =
        added.iter().map(|r| r.rsplit_once('/').map_or(String::new(), |x| x.0.to_string())).collect();
    folders.sort_by_key(|f| std::cmp::Reverse(f.chars().count()));
    folders.dedup();
    for folder in folders {
        let mut rel = folder.as_str();
        while !rel.is_empty() {
            let d = game.join(rel);
            let empty = d.is_dir() && std::fs::read_dir(&d).is_ok_and(|mut x| x.next().is_none());
            if !empty {
                break;
            }
            std::fs::remove_dir(&d).map_err(e)?;
            rel = rel.rsplit_once('/').map_or("", |x| x.0);
        }
    }
    let leftover = "GameTL_INSTALL.txt";
    if !keep.contains(leftover) && game.join(leftover).is_file() {
        std::fs::remove_file(game.join(leftover)).map_err(e)?;
    }
    save_ledger(pr, &BTreeSet::new())?;
    pr.set_meta("playable_copy", &Value::Null)?;
    log(&format!("Put the original files back into {} ({n} file(s) changed; saves untouched)", path_str(&game)));
    Ok(n)
}
