//! Translation files for other tools (gametl/transfer.py, api.py m_export_formats, m_export_translations,
//! m_import_translations) and the playtest notes (m_playtest).
use crate::adapters::interchange::{self, Entry, Meta};
use crate::api::text;
use crate::project::{IMPORTED, Project, Result, Translation, done, set_translation};
use crate::pystr::strip;
use crate::store::{Library, now, path_str};
use crate::tasks::Hub;
use rusqlite::types::Value as Sql;
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::path::Path;

pub const METHODS: &[&str] = &["export_formats", "export_translations", "playtest"];

use crate::store::e;

pub fn call(method: &str, lib: &Library, p: &Map<String, Value>) -> Result<Value> {
    match method {
        "export_formats" => Ok(json!({
            "formats": [
                {"key": "mtool", "text": "MTool (ManualTransFile.json)", "ext": "json"},
                {"key": "csv", "text": "Spreadsheet (CSV)", "ext": "csv"},
                {"key": "tsv", "text": "Spreadsheet (TSV)", "ext": "tsv"},
                {"key": "xliff", "text": "XLIFF", "ext": "xlf"},
                {"key": "po", "text": "gettext (PO)", "ext": "po"},
                {"key": "gametl-json", "text": "GameTL JSON", "ext": "json"},
            ],
            "lines": [
                {"key": "all", "text": "All lines"},
                {"key": "translated", "text": "Translated lines"},
                {"key": "untranslated", "text": "Lines still to translate"},
            ],
        })),
        "export_translations" => export(lib, p),
        "playtest" => {
            let pr = Project::open(lib, text(p, "game")?)?;
            let complete = p.get("complete").ok_or("missing argument: 'complete'")?;
            let notes = p.get("notes").and_then(Value::as_str).unwrap_or("");
            let saved = json!({"complete": crate::library::truthy(complete), "notes": notes, "at": now()});
            pr.set_meta("playtest", &saved)?;
            Ok(json!({"ok": true}))
        }
        other => Err(format!("unknown method {other:?}")),
    }
}

/// m_export_translations → {count}.
fn export(lib: &Library, p: &Map<String, Value>) -> Result<Value> {
    let pr = Project::open(lib, text(p, "game")?)?;
    let which = p.get("which").and_then(Value::as_str).unwrap_or("all");
    Ok(json!({"count": export_lines(&pr, text(p, "path")?, text(p, "format")?, which, &[], false)?}))
}

/// transfer.export: which is all | untranslated | translated → how many entries.
pub fn export_lines(
    pr: &Project,
    path: &str,
    fmt: &str,
    which: &str,
    scopes: &[String],
    include_uncertain: bool,
) -> Result<usize> {
    let rows = pr.db.rows("SELECT uid, text, status FROM translations", &[]).map_err(e)?;
    let mut tr: HashMap<String, (Option<String>, String)> = HashMap::with_capacity(rows.len());
    for r in rows {
        let of = |k: &str| r.get(k).and_then(Value::as_str).map(String::from);
        if let Some(uid) = of("uid") {
            tr.insert(uid, (of("text"), of("status").unwrap_or_default()));
        }
    }
    let mut entries = Vec::new();
    for u in pr.units()? {
        if u.classification == "internal" || (!u.selected && !include_uncertain) {
            continue;
        }
        if !scopes.is_empty() && !scopes.contains(&u.scope) {
            continue;
        }
        let t = tr.get(&u.uid);
        let finished = t.filter(|t| done(&t.1) && t.0.is_some());
        if (which == "untranslated" && finished.is_some()) || (which == "translated" && finished.is_none()) {
            continue;
        }
        entries.push(Entry {
            source: u.source,
            translation: finished.and_then(|t| t.0.clone()),
            id: u.uid,
            context: u.context,
            speaker: u.speaker,
            kind: u.kind,
            scope: u.scope,
            status: t.map_or("untranslated".to_string(), |t| t.1.clone()),
        });
    }
    let det = pr.meta("detect")?.unwrap_or(Value::Null);
    let meta = Meta {
        title: pr.title()?,
        engine: det.get("engine").and_then(Value::as_str).unwrap_or("").to_string(),
        source_lang: "ja".to_string(),
        target_lang: "en".to_string(),
    };
    let n = interchange::write_meta(Path::new(path), &entries, fmt, Some(&meta))?;
    pr.log("export", &format!("exported {n} entries as {fmt} ({which}) to {}", path_str(Path::new(path))))?;
    Ok(n)
}

#[derive(Default)]
struct Stats {
    applied: i64,
    invalid: i64,
    unmatched: i64,
    locked_kept: i64,
    internal_skipped: i64,
    per_line_matches: i64,
}

/// m_import_translations: takes in a file another tool made → what was taken in (counts).
pub fn import(lib: &Library, hub: &Hub, p: &Map<String, Value>) -> Result<Value> {
    if hub.busy() {
        return Err("Something is still running. Wait for it to finish, then import.".into());
    }
    let pr = Project::open(lib, text(p, "game")?)?;
    let mut all = import_file(&pr, text(p, "path")?, None, false, false)?;
    if let Some(o) = all.as_object_mut() {
        o.remove("invalid_rows");
    }
    Ok(all)
}

/// transfer.import_file
pub fn import_file(pr: &Project, shown: &str, format: Option<&str>, overwrite: bool, as_manual: bool) -> Result<Value> {
    let path = Path::new(shown);
    let unreadable = |fmt: &str| format!("{} isn't a {fmt} translation file GameTL can read.", path_str(path));
    let fmt = match format {
        Some(f) => f.to_string(),
        None => match interchange::detect_format(path) {
            Ok(Some(fmt)) => fmt.to_string(),
            Ok(None) => return Err(format!("unrecognised translation file format: {}", path_str(path))),
            Err(_) => return Err(unreadable("known")),
        },
    };
    let fmt = fmt.as_str();
    let entries = match interchange::read(path, fmt) {
        Ok(list) => list,
        Err(_) => return Err(unreadable(fmt)),
    };
    let units = pr.units()?;
    let by_uid: HashMap<&str, usize> = units.iter().enumerate().map(|(i, u)| (u.uid.as_str(), i)).collect();
    let mut by_source: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, u) in units.iter().enumerate() {
        by_source.entry(u.source.as_str()).or_default().push(i);
    }
    let mut lookup: HashMap<&str, &str> = HashMap::new();
    for en in &entries {
        if let Some(t) = &en.translation {
            lookup.insert(&en.source, t); // the last one wins, as in a Python dict
        }
    }
    let keep = pr.keep_terms()?;
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let note = format!("imported from {name}");
    let from = Translation {
        text: None,
        status: String::new(),
        origin: Sql::Text(format!("import:{fmt}")),
        model: Sql::Text(String::new()),
        prompt_version: Sql::Text(String::new()),
        job_ref: Sql::Text(String::new()),
    };
    let mut stats = Stats::default();
    let mut matched: HashSet<String> = HashSet::new();
    let rows = std::cell::RefCell::new(Vec::new());
    let status = if as_manual { crate::project::MANUAL } else { IMPORTED };
    pr.db
        .tx(|c| {
            let put = |i: usize, t: &str, stats: &mut Stats, matched: &mut HashSet<String>| -> rusqlite::Result<()> {
                let u = &units[i];
                if u.classification == "internal" {
                    stats.internal_skipped += 1;
                    return Ok(());
                }
                let mut problems = crate::text::check_final(&u.source, t, &u.grammar, &u.line_policy, &keep);
                problems.extend(pr.check_unit(u, t));
                if !problems.is_empty() {
                    stats.invalid += 1;
                    if rows.borrow().len() < 200 {
                        let head: String = t.chars().take(120).collect();
                        rows.borrow_mut().push(json!({"uid": u.uid, "problems": problems, "text": head}));
                    }
                    return Ok(());
                }
                if set_translation(c, &u.uid, Some(t), status, &from, &note, overwrite)? {
                    stats.applied += 1;
                } else {
                    stats.locked_kept += 1;
                }
                matched.insert(u.uid.clone());
                Ok(())
            };
            for en in &entries {
                let Some(t) = en.translation.as_deref().filter(|t| *t != en.source) else { continue };
                if !en.id.is_empty()
                    && let Some(i) = by_uid.get(en.id.as_str())
                {
                    put(*i, t, &mut stats, &mut matched)?;
                    continue;
                }
                let Some(targets) = by_source.get(en.source.as_str()) else {
                    stats.unmatched += 1;
                    continue;
                };
                for i in targets {
                    put(*i, t, &mut stats, &mut matched)?;
                }
            }
            // MTool dictionaries often key dialogue per line: whole messages are rebuilt from line translations
            for (i, u) in units.iter().enumerate() {
                if matched.contains(&u.uid) || u.line_policy != "reflow" || !u.source.contains('\n') {
                    continue;
                }
                let lines: Vec<&str> = u.source.split('\n').collect();
                if lines.iter().all(|ln| lookup.contains_key(ln) || strip(ln).is_empty()) {
                    let joined: Vec<String> = lines
                        .iter()
                        .filter(|ln| !strip(ln).is_empty())
                        .map(|ln| strip(lookup.get(ln).copied().unwrap_or(ln)).to_string())
                        .collect();
                    stats.per_line_matches += 1;
                    put(i, &joined.join(" "), &mut stats, &mut matched)?;
                }
            }
            Ok(())
        })
        .map_err(e)?;
    let Stats { applied, invalid, unmatched, locked_kept, internal_skipped, per_line_matches } = stats;
    let total = entries.len();
    pr.log(
        "import",
        &format!(
            "imported {}: {{'entries': {total}, 'applied': {applied}, 'invalid': {invalid}, 'unmatched': {unmatched}, \
             'locked_kept': {locked_kept}, 'internal_skipped': {internal_skipped}, 'per_line_matches': \
             {per_line_matches}}}",
            path_str(path)
        ),
    )?;
    Ok(json!({"entries": total, "applied": applied, "invalid": invalid, "unmatched": unmatched,
                   "locked_kept": locked_kept, "internal_skipped": internal_skipped,
                   "per_line_matches": per_line_matches, "invalid_rows": rows.into_inner()}))
}
