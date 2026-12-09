//! Build, verify and install patches (gametl/patch.py), and making the English copy (overview.build, onefolder,
//! take_saves). A patch holds only the files recorded by the last Apply, each verified by SHA-256 against the working copy
//! and, for replaced files, against the original.
use crate::adapters::GameType;
use crate::play::gametools;
use crate::project::inplace::{self, TMP, copy_replacing, replace_bytes, with_suffix_added};
use crate::project::scan::sha256_file;
use crate::project::{Project, Result};
use crate::pyjson;
use crate::settings::WRITER_VERSION;
use crate::store::{Library, now, path_str, str_of};
use regex::Regex;
use serde_json::{Map, Value, json};
use std::collections::{BTreeSet, HashMap};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use zip::write::SimpleFileOptions;

const MANIFEST: &str = "gametl_patch.json";
const INSTALL: &str = "INSTALL.txt";
/// big game archives are already compressed: stored as they are
const STORE_FROM: u64 = 16_000_000;

static FORBIDDEN: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        r"(^|/)\.env$",
        r"(^|/)save/",
        r"\.rpgsave$",
        r"\.rmmzsave$",
        r"(^|/)\.translation",
        r"debug\.log$",
        r"(^|/)__pycache__/",
        r"\.py[co]?$",
        r"(^|/)project\.db",
        r"\.gametl-tmp$",
        r"(^|/)baseline/",
        r"\.key$",
        r"(^|/)_gametl_backup/",
        r"(^|/)(work|work\.staging|work\.old)/",
        r"credentials",
        r"\.log$",
    ]
    .iter()
    .map(|p| Regex::new(&format!("(?i){p}")).unwrap())
    .collect()
});

use crate::store::e;

pub fn forbidden(rel: &str) -> bool {
    FORBIDDEN.iter().any(|p| p.is_match(rel))
}

fn stamp() -> String {
    chrono::Local::now().format("%Y%m%d-%H%M%S").to_string()
}

/// A new folder with this name, or with a number after it: two builds can start within one second.
pub(crate) fn new_folder(parent: &Path, name: &str) -> Result<PathBuf> {
    std::fs::create_dir_all(parent).map_err(e)?;
    let mut n = 1;
    loop {
        let dir = parent.join(if n == 1 { name.to_string() } else { format!("{name}-{n}") });
        match std::fs::create_dir(&dir) {
            Ok(()) => return Ok(dir),
            Err(why) if why.kind() == std::io::ErrorKind::AlreadyExists && n < 1000 => n += 1,
            Err(why) => return Err(why.to_string()),
        }
    }
}

/// Path.write_text: a text file with this system's line ends.
fn write_text(path: &Path, content: &str) -> Result<()> {
    let text = if cfg!(windows) { content.replace('\n', "\r\n") } else { content.to_string() };
    std::fs::write(path, text).map_err(e)
}

/// `re.sub(r"[^\w\-]+", "_", title)[:40].strip("_") or "game"`
fn patch_name(title: &str) -> String {
    let mut out = String::new();
    let mut gap = false;
    for c in title.chars() {
        if c.is_alphanumeric() || c == '_' || c == '-' {
            out.push(c);
            gap = false;
        } else if !gap {
            out.push('_');
            gap = true;
        }
    }
    let cut: String = out.chars().take(40).collect();
    let name = cut.trim_matches('_');
    if name.is_empty() { "game".to_string() } else { name.to_string() }
}

/// Every file under a folder (relative, "/"), in order.
fn tree(folder: &Path) -> Result<Vec<(String, PathBuf)>> {
    fn walk(dir: &Path, rel: &str, out: &mut Vec<(String, PathBuf)>) -> Result<()> {
        for en in std::fs::read_dir(dir).map_err(e)? {
            let en = en.map_err(e)?;
            let name = en.file_name().to_string_lossy().into_owned();
            let r = if rel.is_empty() { name } else { format!("{rel}/{name}") };
            if en.path().is_dir() {
                walk(&en.path(), &r, out)?;
            } else {
                out.push((r, en.path()));
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(folder, "", &mut out)?;
    out.sort_by(|a, b| a.0.chars().cmp(b.0.chars()));
    Ok(out)
}

/// patch.build_patch: a verified patch folder + zip from the last Apply → what is saved as `last_patch`.
pub fn build_patch(lib: &Library, pr: &Project, gt: &dyn GameType, log: &dyn Fn(&str)) -> Result<Value> {
    build_patch_to(lib, pr, gt, None, true, log)
}

/// patch.reimport_patch: translations recovered from a previously exported patch (e.g. after losing a project database).
/// Locked edits are kept. → {recovered, stored}.
pub fn reimport_patch(pr: &Project, gt: &dyn GameType, zpath: &Path, log: &dyn Fn(&str)) -> Result<Value> {
    let (problems, m) = verify_patch(zpath)?;
    if !problems.is_empty() {
        let first: Vec<&str> = problems.iter().take(5).map(String::as_str).collect();
        return Err(format!("patch verification failed: {}", first.join("; ")));
    }
    let tmp = new_folder(&pr.dir, ".reimport")?;
    let recovered = (|| -> Result<HashMap<String, String>> {
        let mut z = open_zip(zpath)?;
        for en in m.get("files").and_then(Value::as_array).into_iter().flatten() {
            let rel = en.get("path").and_then(Value::as_str).unwrap_or("");
            if unsafe_path(rel) {
                return Err(format!("patch verification failed: odd path {rel}"));
            }
            let out = tmp.join(rel);
            if let Some(d) = out.parent() {
                std::fs::create_dir_all(d).map_err(e)?;
            }
            std::fs::write(&out, read_entry(&mut z, rel)?).map_err(e)?;
        }
        let det = pr.meta("detect")?.unwrap_or(Value::Null);
        let units = crate::project::scan::Game::new(pr, gt)?.units()?;
        gt.recover_translations(&pr.dir.join("baseline"), &tmp, &det, &units)
    })();
    let _ = std::fs::remove_dir_all(&tmp);
    let recovered = recovered?;
    let name = zpath.file_name().map_or(String::new(), |n| n.to_string_lossy().into_owned());
    let note = format!("re-imported from {name}");
    let from = crate::project::Translation {
        text: None,
        status: crate::project::IMPORTED.to_string(),
        origin: "patch".to_string().into(),
        model: "".to_string().into(),
        prompt_version: "".to_string().into(),
        job_ref: "".to_string().into(),
    };
    let stored = pr
        .db
        .tx(|c| {
            let mut n = 0;
            let mut sorted: Vec<_> = recovered.iter().collect();
            sorted.sort();
            for (uid, text) in sorted {
                if crate::project::set_translation(c, uid, Some(text), crate::project::IMPORTED, &from, &note, false)? {
                    n += 1;
                }
            }
            Ok(n)
        })
        .map_err(e)?;
    log(&format!("Re-imported {stored} translations from {name} ({} recovered, locked edits kept)", recovered.len()));
    Ok(json!({"recovered": recovered.len(), "stored": stored}))
}

/// build_patch into a chosen folder (the command line's `--out`). `with_gameplay`: enabled gameplay changes may go in;
/// without it they stop the build.
pub fn build_patch_to(
    lib: &Library,
    pr: &Project,
    gt: &dyn GameType,
    out_dir: Option<&Path>,
    with_gameplay: bool,
    log: &dyn Fn(&str),
) -> Result<Value> {
    let v = pr.last_run("validate")?;
    let a = pr.last_run("apply")?;
    let Some(a) = a else { return Err("nothing applied yet".into()) };
    let text_of = |m: &Map<String, Value>, k: &str| m.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let v = match v {
        Some(v) if text_of(&v, "started") >= text_of(&a, "finished") => v,
        _ => return Err("run Validate after the last Apply before building a patch".into()),
    };
    let summary = v.get("summary").cloned().unwrap_or(Value::Null);
    if let Some(n) = summary.get("errors").filter(|n| crate::library::truthy(n)) {
        return Err(format!("validation has {n} errors; fix them before exporting a patch"));
    }
    let gameplay = crate::project::gameplay::enabled(pr)?;
    if !gameplay.is_empty() && !with_gameplay {
        return Err("enabled gameplay changes exist; disable them and re-apply, or build with gameplay included".into());
    }
    let rows = pr.db.rows("SELECT path, sha256, role FROM applied_files", &[]).map_err(e)?;
    let mut applied: Vec<(String, String, String)> = Vec::with_capacity(rows.len());
    for r in &rows {
        let of = |k: &str| r.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        applied.push((of("path"), of("sha256"), of("role")));
    }
    applied.sort_by(|x, y| x.0.chars().cmp(y.0.chars()));
    let det = pr.meta("detect")?.unwrap_or(Value::Null);
    let roles: Vec<(String, String)> = applied.iter().map(|x| (x.0.clone(), x.2.clone())).collect();
    let mut notes = gt.install_notes(&det, &roles);
    if !gameplay.is_empty() {
        notes.push(format!(
            "NOTE: this patch also contains {} reviewed GAMEPLAY change(s), listed in {MANIFEST}. They are not \
             translation fixes.",
            gameplay.len()
        ));
    }
    let private = crate::project::private_edits::all(pr)?;
    if !private.is_empty() {
        notes.push(format!(
            "NOTE: this patch contains {} PRIVATE edit(s) to game files made for one person's own copy. Do not share it.",
            private.len()
        ));
    }
    let listed: Vec<Value> = gameplay
        .iter()
        .map(|g| {
            json!({"id": g["id"], "file": g["file"], "locator": g["locator"], "before": g["before"],
                   "after": g["after"], "reason": g["reason"]})
        })
        .collect();
    let rows = pr.db.rows("SELECT path, sha256 FROM baseline_files", &[]).map_err(e)?;
    let baseline: HashMap<String, Value> =
        rows.iter().filter_map(|r| Some((r.get("path")?.as_str()?.to_string(), r.get("sha256")?.clone()))).collect();
    let (work, source) = (pr.dir.join("work"), pr.source()?);
    let mut problems = Vec::new();
    let mut entries = Vec::new();
    for (rel, expect, role) in &applied {
        if forbidden(rel) {
            problems.push(format!("forbidden path in patch: {rel}"));
            continue;
        }
        let f = work.join(rel);
        if !f.is_file() {
            problems.push(format!("missing applied file {rel}"));
            continue;
        }
        let h = sha256_file(&f)?;
        if h != *expect {
            problems.push(format!("{rel} changed after apply"));
        }
        let orig = match baseline.get(rel) {
            Some(o) => o.clone(),
            None if source.join(rel).is_file() => json!(sha256_file(&source.join(rel))?),
            None => Value::Null,
        };
        if orig.as_str() == Some(h.as_str()) {
            problems.push(format!("{rel} is identical to the original (would ship an unchanged file)"));
        }
        let size = std::fs::metadata(&f).map_err(e)?.len();
        entries.push(json!({"path": rel, "sha256": h, "size": size, "role": role, "original_sha256": orig}));
    }
    if !problems.is_empty() {
        let first: Vec<&str> = problems.iter().take(8).map(String::as_str).collect();
        return Err(format!("patch build refused: {}", first.join("; ")));
    }
    let title = pr.title()?;
    let parent = out_dir.map_or_else(|| pr.dir.join("patches"), Path::to_path_buf);
    let pdir = new_folder(&parent, &format!("{}_EN_patch_{}", patch_name(&title), stamp()))?;
    for en in &entries {
        let rel = en["path"].as_str().unwrap_or("");
        let d = pdir.join(rel);
        if let Some(parent) = d.parent() {
            std::fs::create_dir_all(parent).map_err(e)?;
        }
        inplace::copy_keeping_time(&work.join(rel), &d)?;
        let mut perm = std::fs::metadata(&d).map_err(e)?.permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        perm.set_readonly(false);
        std::fs::set_permissions(&d, perm).map_err(e)?;
    }
    let prog = pr.progress()?;
    let tested =
        pr.meta("playtest")?.and_then(|t| t.get("complete").cloned()).is_some_and(|c| crate::library::truthy(&c));
    let run_id = v.get("id").cloned().unwrap_or(Value::Null);
    let complete = summary.get("static_complete").is_some_and(crate::library::truthy);
    let version = env!("CARGO_PKG_VERSION");
    let manifest = json!({
        "format": "gametl-patch", "version": 1, "app_version": version, "created": now(),
        "title": title, "engine": format!("{} {}", str_of(&det, "engine"), str_of(&det, "version")), "adapter": pr.adapter,
        "content_root": str_of(&det, "content_root"), "files": entries,
        "translation": {"units_translated": prog["translated"], "manual": prog["manual"], "percent": prog["percent"]},
        "validation": {"run": run_id, "errors": summary.get("errors"), "warnings": summary.get("warnings"),
                       "static_complete": summary.get("static_complete")},
        "playtest_complete": tested,
        "gameplay_changes": listed,
    });
    let numbered: Vec<String> = notes.iter().enumerate().map(|(i, n)| format!("{}. {n}", i + 1)).collect();
    let install_text = format!(
        "{title} — English patch (GameTL Studio {version})\n\n{}\n\nStatic validation: {}; player playtest: {}.\nYou can \
         also install with: gametl install-patch <this zip> <game folder> (keeps a backup).\n",
        numbered.join("\n"),
        if complete { "complete" } else { "not complete — see report" },
        if tested { "complete" } else { "not yet confirmed" },
    );
    write_text(&pdir.join(INSTALL), &install_text)?;
    write_text(&pdir.join(MANIFEST), &pyjson::dumps_indent(&manifest, 1, false))?;
    let zpath = with_suffix_added(&pdir, ".zip");
    let file = std::fs::File::create(&zpath).map_err(e)?;
    let mut z = zip::ZipWriter::new(file);
    for (rel, f) in tree(&pdir)? {
        let size = std::fs::metadata(&f).map_err(e)?.len();
        let method = if size > STORE_FROM { zip::CompressionMethod::Stored } else { zip::CompressionMethod::Deflated };
        let options = SimpleFileOptions::default()
            .compression_method(method)
            .compression_level((method == zip::CompressionMethod::Deflated).then_some(6))
            .large_file(size >= 0xffff_0000);
        z.start_file(rel, options).map_err(e)?;
        let mut from = std::fs::File::open(&f).map_err(e)?;
        std::io::copy(&mut from, &mut z).map_err(e)?;
    }
    z.finish().map_err(e)?.flush().map_err(e)?;
    let (bad, _) = verify_patch(&zpath)?;
    if !bad.is_empty() {
        let first: Vec<&str> = bad.iter().take(5).map(String::as_str).collect();
        return Err(format!("patch verification failed: {}", first.join("; ")));
    }
    let bytes: i64 = entries.iter().filter_map(|x| x["size"].as_i64()).sum();
    let info = json!({"zip": path_str(&zpath), "dir": path_str(&pdir), "files": entries.len(), "bytes": bytes,
                      "apply_run": a.get("id"), "validate_run": v.get("id"), "gameplay_changes": gameplay.len(), "built": now(),
                      "writer": WRITER_VERSION});
    pr.set_meta("last_patch", &info)?;
    pr.log("patch", &pyjson::dumps(&info, true))?;
    log(&format!("Patch built and verified: {} ({} files)", path_str(&zpath), entries.len()));
    pr.touch_status(lib, Some("patch ready"));
    Ok(info)
}

type Archive = zip::ZipArchive<std::fs::File>;

fn open_zip(zpath: &Path) -> Result<Archive> {
    let f = std::fs::File::open(zpath).map_err(e)?;
    zip::ZipArchive::new(f).map_err(e)
}

fn read_entry(z: &mut Archive, name: &str) -> Result<Vec<u8>> {
    let mut en = z.by_name(name).map_err(e)?;
    let mut out = Vec::with_capacity(en.size() as usize);
    en.read_to_end(&mut out).map_err(e)?;
    Ok(out)
}

/// A patch or archive path that could land outside the game folder: `..`, a drive letter (`C:/x`) or a leading slash.
pub fn unsafe_path(rel: &str) -> bool {
    rel.split(['/', '\\']).any(|p| p == ".." || p.contains(':')) || rel.starts_with(['/', '\\'])
}

/// patch.verify_patch: (problems, the manifest).
pub fn verify_patch(zpath: &Path) -> Result<(Vec<String>, Value)> {
    let mut z = open_zip(zpath)?;
    let names: Vec<String> = (0..z.len())
        .filter_map(|i| z.by_index_raw(i).ok().and_then(|f| f.name().ok().map(|n| n.to_string())))
        .filter(|n| !n.ends_with('/'))
        .collect();
    if !names.iter().any(|n| n == MANIFEST) {
        return Ok((vec![format!("{MANIFEST} missing")], Value::Null));
    }
    let m: Value = serde_json::from_slice(&read_entry(&mut z, MANIFEST)?).map_err(e)?;
    let list: Vec<Value> = m.get("files").and_then(Value::as_array).cloned().unwrap_or_default();
    let listed: BTreeSet<&str> = list.iter().filter_map(|x| x.get("path")?.as_str()).collect();
    let inside: BTreeSet<&str> = names.iter().map(String::as_str).collect();
    let mut problems = Vec::new();
    let show = |v: Vec<&str>| {
        let first: Vec<String> = v.iter().take(5).map(|x| crate::pystr::repr_value(&json!(x))).collect();
        format!("[{}]", first.join(", "))
    };
    let extra: Vec<&str> =
        inside.iter().copied().filter(|n| !listed.contains(n) && *n != MANIFEST && *n != INSTALL).collect();
    let missing: Vec<&str> = listed.iter().copied().filter(|n| !inside.contains(n)).collect();
    if !extra.is_empty() {
        problems.push(format!("unlisted files in zip: {}", show(extra)));
    }
    if !missing.is_empty() {
        problems.push(format!("listed files missing from zip: {}", show(missing)));
    }
    for en in &list {
        let path = en.get("path").and_then(Value::as_str).unwrap_or("");
        if forbidden(path) {
            problems.push(format!("forbidden path {path}"));
        }
        if inside.contains(path) {
            let h = crate::store::sha256_hex(&read_entry(&mut z, path)?);
            if en.get("sha256").and_then(Value::as_str) != Some(h.as_str()) {
                problems.push(format!("hash mismatch {path}"));
            }
        }
    }
    for n in &names {
        if forbidden(n) {
            problems.push(format!("forbidden file {n}"));
        }
        if unsafe_path(n) {
            problems.push(format!("unsafe path {n}"));
        }
    }
    Ok((problems, m))
}

/// patch.install_patch: into a game folder, each replaced file backed up first (`backups` off for GameTL's own English
/// copy: its files come from the original game anyway). A file is replaced by renaming a new one over it, never written
/// into. Refuses when a target isn't the original this patch was made for, unless forced.
pub fn install_patch(zpath: &Path, game: &Path, force: bool, log: &dyn Fn(&str), backups: bool) -> Result<Value> {
    let (problems, m) = verify_patch(zpath)?;
    if !problems.is_empty() {
        let first: Vec<&str> = problems.iter().take(5).map(String::as_str).collect();
        return Err(format!("patch verification failed: {}", first.join("; ")));
    }
    let list: Vec<Value> = m.get("files").and_then(Value::as_array).cloned().unwrap_or_default();
    let path_of = |en: &Value| en.get("path").and_then(Value::as_str).unwrap_or("").to_string();
    let mut mismatched = Vec::new();
    for en in &list {
        let target = game.join(path_of(en));
        let orig = en.get("original_sha256").and_then(Value::as_str).filter(|o| !o.is_empty());
        if let (true, Some(orig)) = (target.is_file(), orig) {
            let h = sha256_file(&target)?;
            if h != orig && Some(h.as_str()) != en.get("sha256").and_then(Value::as_str) {
                mismatched.push(path_of(en));
            }
        }
    }
    if let (false, Some(first)) = (force, mismatched.first()) {
        return Err(format!(
            "{} target files differ from the original this patch was made for (e.g. {first}); use force to install anyway",
            mismatched.len()
        ));
    }
    let backup = game.join("_gametl_backup").join(stamp());
    let (mut replaced, mut added) = (Vec::new(), Vec::new());
    let mut z = open_zip(zpath)?;
    for en in &list {
        let rel = path_of(en);
        let target = game.join(&rel);
        if target.is_file() {
            if backups {
                let b = backup.join(&rel);
                if let Some(d) = b.parent() {
                    std::fs::create_dir_all(d).map_err(e)?;
                }
                inplace::copy_keeping_time(&target, &b)?;
            }
            replaced.push(rel.clone());
        } else {
            added.push(rel.clone());
        }
        if let Some(d) = target.parent() {
            std::fs::create_dir_all(d).map_err(e)?;
        }
        let tmp = with_suffix_added(&target, TMP);
        std::fs::write(&tmp, read_entry(&mut z, &rel)?).map_err(e)?;
        inplace::rename(&tmp, &target).map_err(e)?;
    }
    if backups {
        std::fs::create_dir_all(&backup).map_err(e)?;
        let record = json!({"patch": path_str(zpath), "installed": now(), "replaced": replaced, "added": added});
        write_text(&backup.join("install_record.json"), &pyjson::dumps_indent(&record, 1, false))?;
    }
    replace_bytes(&game.join("GameTL_INSTALL.txt"), &read_entry(&mut z, INSTALL)?)?;
    let kept = if backups { format!(" (backup: {})", path_str(&backup)) } else { String::new() };
    log(&format!("Installed {} files into {}{kept}", list.len(), path_str(game)));
    let shown = if backups { path_str(&backup) } else { String::new() };
    Ok(json!({"backup": shown, "replaced": replaced.len(), "added": added.len()}))
}

/// patch.patch_paths: the files a patch replaces (empty when the patch is gone or unreadable).
pub fn patch_paths(zpath: &Path) -> BTreeSet<String> {
    match verify_patch(zpath) {
        Ok((problems, m)) if problems.is_empty() => m
            .get("files")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|x| x.get("path")?.as_str().map(String::from))
            .collect(),
        _ => BTreeSet::new(),
    }
}

/// patch.restore_dropped: files the previous patch replaced and the new one doesn't (a picture undone or reverted): the
/// original goes back into the English copy. The original game is only read.
fn restore_dropped(prev: Option<&str>, new: &Path, source: &Path, game: &Path, log: &dyn Fn(&str)) -> Result<()> {
    let Some(prev) = prev else { return Ok(()) };
    let mut dropped: Vec<String> = patch_paths(Path::new(prev)).difference(&patch_paths(new)).cloned().collect();
    dropped.sort_by(|a, b| a.chars().cmp(b.chars()));
    let mut restored = Vec::new();
    for rel in dropped.iter().filter(|r| !forbidden(r)) {
        let (src, dst) = (source.join(rel), game.join(rel));
        if src.is_file() {
            if let Some(d) = dst.parent() {
                std::fs::create_dir_all(d).map_err(e)?;
            }
            copy_replacing(&src, &dst)?;
            restored.push(rel);
        }
    }
    if let Some(first) = restored.first() {
        log(&format!("Put back the original of {} file(s) no longer translated (e.g. {first})", restored.len()));
    }
    Ok(())
}

/// patch.playable_copy: the untouched game copied to `dest` (without saves), the patch installed there.
pub fn playable_copy(pr: &Project, gt: &dyn GameType, dest: &Path, zpath: &Path, log: &dyn Fn(&str)) -> Result<()> {
    let filled = std::fs::read_dir(dest).is_ok_and(|mut d| d.next().is_some());
    if filled {
        return Err(format!("destination is not empty: {}", path_str(dest)));
    }
    if !zpath.is_file() {
        return Err("build a patch first".into());
    }
    let source = pr.source()?;
    let skip = |n: &str| {
        matches!(
            n,
            "save"
                | ".translation"
                | ".translation_backup_ja"
                | "_gametl_backup"
                | "graft"
                | ".claude"
                | "__pycache__"
                | ".env"
                | "debug.log"
        )
    };
    inplace::copy_tree(&source, dest, &skip)?;
    install_patch(zpath, dest, true, log, false)?;
    let det = pr.meta("detect")?.unwrap_or(Value::Null);
    gt.prepare_copy(&source, dest, &det, log, false)?;
    pr.set_meta("playable_copy", &json!(path_str(dest)))?;
    log(&format!("Playable translated copy ready: {}", path_str(dest)));
    Ok(())
}

fn same_place(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(x), Ok(y)) => x == y,
        _ => a == b,
    }
}

fn saved_copy(pr: &Project) -> Result<Option<PathBuf>> {
    Ok(pr.meta("playable_copy")?.and_then(|v| v.as_str().map(PathBuf::from)))
}

/// overview.separate_copy: the game's separate "(English)" copy when it has one.
fn separate_copy(pr: &Project) -> Result<Option<PathBuf>> {
    let game = pr.game()?;
    Ok(saved_copy(pr)?.filter(|c| c.is_dir() && !same_place(c, &game)))
}

fn named_copy(game: &Path) -> PathBuf {
    let name = game.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    game.parent().unwrap_or(game).join(format!("{name} (English)"))
}

/// What overview.build does after writing and checking: the patch, then the English into the game's folder or its copy.
pub fn finish_build(lib: &Library, pr: &Project, gt: &dyn GameType, log: &dyn Fn(&str)) -> Result<Value> {
    let prev = pr.meta("last_patch")?.and_then(|p| p.get("zip").and_then(Value::as_str).map(String::from));
    let info = build_patch(lib, pr, gt, log)?;
    let zip = PathBuf::from(info["zip"].as_str().unwrap_or(""));
    if pr.in_place()? {
        inplace::install(pr, gt, &zip, prev.as_deref(), log)?;
        return Ok(json!(path_str(&pr.game()?)));
    }
    let target = match saved_copy(pr)?.filter(|c| c.is_dir()) {
        Some(c) => c,
        None => named_copy(&pr.game()?),
    };
    if std::fs::read_dir(&target).is_ok_and(|mut d| d.next().is_some()) {
        install_patch(&zip, &target, true, log, false)?;
        // pictures undone or reverted since the last copy: their originals go back into the copy
        restore_dropped(prev.as_deref(), &zip, &pr.source()?, &target, log)?;
        pr.set_meta("playable_copy", &json!(path_str(&target)))?;
    } else {
        playable_copy(pr, gt, &target, &zip, log)?;
    }
    Ok(json!(path_str(&target)))
}

/// overview.take_saves: the English copy's saves into the game folder (a save of the same name is replaced). Both sets are
/// backed up into the project's save backups first.
fn take_saves(pr: &Project, copy: &Path, log: &dyn Fn(&str)) -> Result<()> {
    let Some(src) = gametools::save_dir(copy) else { return Ok(()) };
    let found = tree(&src)?;
    if found.is_empty() {
        return Ok(());
    }
    let game = pr.game()?;
    gametools::backup_saves(&game, &pr.dir)?;
    gametools::backup_saves(copy, &pr.dir)?;
    let dst = if pr.adapter == "unreal" {
        // the game's own saves are in AppData (started without -NotInstalled)
        let det = pr.meta("detect")?.unwrap_or(Value::Null);
        let project = crate::adapters::detail(&det, "project");
        PathBuf::from(std::env::var("LOCALAPPDATA").unwrap_or_default()).join(project).join("Saved").join("SaveGames")
    } else {
        gametools::save_location(&game)
    };
    for (rel, f) in &found {
        let d = dst.join(rel);
        if let Some(parent) = d.parent() {
            std::fs::create_dir_all(parent).map_err(e)?;
        }
        copy_replacing(f, &d)?;
    }
    log(&format!(
        "Moved {} save file(s) from the English copy into the game (both sets are in the save backups)",
        found.len()
    ));
    Ok(())
}

/// The part of overview.onefolder after the English is written: the old copy's saves come along and it goes to the Bin.
pub fn retire_copy(pr: &Project, old: &Path, log: &dyn Fn(&str)) -> Result<()> {
    take_saves(pr, old, log)?;
    let game = pr.game()?;
    if old.join("GameTL_INSTALL.txt").is_file() || same_place(old, &named_copy(&game)) {
        if crate::library::trash::move_to_trash(old) {
            log(&format!("Moved the old English copy to the Bin: {}", path_str(old)));
        } else {
            log(&format!(
                "Couldn't move the old English copy to the Bin; delete it yourself when you like: {}",
                path_str(old)
            ));
        }
    }
    Ok(())
}

/// The separate copy before Use One Folder changes anything.
pub fn old_copy(pr: &Project) -> Result<Option<PathBuf>> {
    separate_copy(pr)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_builds_in_one_second_get_their_own_folders() {
        let parent = std::env::temp_dir().join(format!("gametl-new-folder-{}", std::process::id()));
        let first = new_folder(&parent, "game_EN_patch_T").unwrap();
        let second = new_folder(&parent, "game_EN_patch_T").unwrap();
        assert_eq!(first.file_name().unwrap(), "game_EN_patch_T");
        assert_eq!(second.file_name().unwrap(), "game_EN_patch_T-2");
        assert!(first.is_dir() && second.is_dir());
        let _ = std::fs::remove_dir_all(&parent);
    }

    #[test]
    fn saves_and_secrets_never_ship() {
        for rel in [
            "save/file1.rmmzsave",
            ".env",
            "a/.env",
            "www/save/x",
            "x.rpgsave",
            "debug.log",
            "my.key",
            "tmp.GAMETL-TMP",
        ] {
            assert!(forbidden(rel), "{rel}");
        }
        for rel in ["data/Map001.json", "img/pictures/savegame.png", "envelope.png"] {
            assert!(!forbidden(rel), "{rel}");
        }
    }

    #[test]
    fn a_patch_cannot_write_outside_the_game_folder() {
        for (i, bad) in ["C:/x.txt", "\\x.txt"].into_iter().enumerate() {
            let zpath = std::env::temp_dir().join(format!("gametl-unsafe-{}-{i}.zip", std::process::id()));
            let mut z = zip::ZipWriter::new(std::fs::File::create(&zpath).unwrap());
            let m = json!({"files": [{"path": bad, "sha256": crate::store::sha256_hex(b"x")}]});
            z.start_file(MANIFEST, SimpleFileOptions::default()).unwrap();
            z.write_all(m.to_string().as_bytes()).unwrap();
            z.start_file(bad, SimpleFileOptions::default()).unwrap();
            z.write_all(b"x").unwrap();
            z.finish().unwrap();
            let (problems, _) = verify_patch(&zpath).unwrap();
            let _ = std::fs::remove_file(&zpath);
            assert!(problems.contains(&format!("unsafe path {bad}")), "{bad}: {problems:?}");
        }
        assert!(!unsafe_path("www/data/Map001.json"));
    }

    #[test]
    fn patch_names_are_safe() {
        assert_eq!(patch_name("ヒーロー 試験!"), "ヒーロー_試験");
        assert_eq!(patch_name("!!!"), "game");
        assert_eq!(patch_name(&"a".repeat(50)).len(), 40);
    }
}
