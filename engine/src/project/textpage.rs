//! The Text page's methods (gametl/api.py m_lines … m_history) and Rename.
use crate::api::{flag, list, text};
use crate::project::overview;
use crate::project::{Project, Result};
use crate::store::Library;
use crate::{pystr, translation::replace};
use serde_json::{Map, Value, json};

pub const METHODS: &[&str] = &[
    "rename",
    "lines",
    "line",
    "save_line",
    "decide",
    "approve",
    "fix_punctuation",
    "find_changes",
    "replace",
    "history",
    "undo",
];

/// The Text page's changes to many lines at once: each can be undone (`undo`) until something else changes.
const UNDOABLE: &[&str] = &["decide", "approve", "fix_punctuation", "replace"];

pub fn call(method: &str, lib: &Library, p: &Map<String, Value>) -> Result<Value> {
    if method == "find_changes" && text(p, "find")?.is_empty() {
        return Ok(json!({"count": 0, "preview": []}));
    }
    let game = text(p, "game")?;
    let pr = Project::open(lib, game)?;
    if method == "undo" {
        return undo(&pr);
    }
    let undoable = UNDOABLE.contains(&method);
    if undoable {
        keep_undo(&pr)?;
    }
    let out = answer(method, lib, &pr, game, p)?;
    if undoable {
        // what the lines look like right after the change: Undo only while nothing else changed them
        pr.set_meta("undo", &json!({"what": method, "after": fingerprint(&pr)?}))?;
    }
    Ok(out)
}

fn answer(method: &str, lib: &Library, pr: &Project, game: &str, p: &Map<String, Value>) -> Result<Value> {
    match method {
        "rename" => rename(lib, pr, game, text(p, "title")?),
        "lines" => Ok(json!({"source_language": pr.source_language()?, "target_language": pr.target_language(lib)?,
                             "rows": overview::text_rows(pr)?})),
        "line" => line(pr, text(p, "uid")?),
        "save_line" => save_line(lib, pr, text(p, "uid")?, text(p, "text")?),
        "decide" => {
            let uids = list(p, "uids")?;
            match p.get("group").and_then(Value::as_str).filter(|g| !g.is_empty()) {
                Some(group) => pr.set_group(group, flag(p, "translate")?)?,
                None if flag(p, "translate")? => pr.set_unit_override(&uids, Some(true), Some("visible"))?,
                None => pr.keep_original(&uids, "kept original (reviewed)")?,
            }
            Ok(json!({"ok": true}))
        }
        "approve" => {
            let uids = list(p, "uids")?;
            pr.approve(&uids)?;
            Ok(json!({"approved": uids.len()}))
        }
        "fix_punctuation" => Ok(json!({"fixed": pr.fix_punctuation()?})),
        "find_changes" => {
            let found = changes(pr, p)?;
            let preview: Vec<Value> = found.iter().take(20).map(|c| json!([c.old, c.new])).collect();
            Ok(json!({"count": found.len(), "preview": preview}))
        }
        "replace" => {
            let found = changes(pr, p)?;
            let (find, rep) = (text(p, "find")?, p.get("replace").and_then(Value::as_str).unwrap_or(""));
            let problems = pr.replace_translations(lib, &found, &format!("replaced “{find}” with “{rep}”"))?;
            Ok(json!({"changed": found.len(), "problems": problems}))
        }
        "history" => Ok(Value::Array(pr.history(text(p, "uid")?)?.into_iter().map(Value::Object).collect())),
        _ => Err(format!("unknown method {method:?}")),
    }
}

/// A copy of everything a change to many lines can touch: translations, which lines are translated, the overrides.
fn keep_undo(pr: &Project) -> Result<()> {
    pr.db
        .tx(|c| {
            c.execute_batch(
                "DROP TABLE IF EXISTS undo_translations; DROP TABLE IF EXISTS undo_units;
                 CREATE TABLE undo_translations AS SELECT * FROM translations;
                 CREATE TABLE undo_units AS SELECT uid, selected, classification FROM units;",
            )
        })
        .map_err(crate::store::e)?;
    let overrides = pr.meta("unit_overrides")?.unwrap_or(Value::Null);
    pr.set_meta("undo_overrides", &overrides)?;
    pr.set_meta("undo", &Value::Null)
}

/// Changes whenever a translation is written or a line is chosen or left out.
fn fingerprint(pr: &Project) -> Result<String> {
    pr.db
        .conn
        .query_row(
            "SELECT (SELECT COUNT(*) FROM translations) || ':' || (SELECT TOTAL(updated_at) FROM translations) || ':'              || (SELECT TOTAL(selected) FROM units) || ':' || (SELECT COUNT(*) FROM units WHERE classification='internal')",
            [],
            |r| r.get(0),
        )
        .map_err(crate::store::e)
}

/// Puts the lines back as they were before the last change to many lines.
fn undo(pr: &Project) -> Result<Value> {
    let Some(last) = pr.meta("undo")?.filter(Value::is_object) else {
        return Err("There is nothing to undo.".into());
    };
    if last["after"].as_str() != Some(fingerprint(pr)?.as_str()) {
        return Err("The lines changed again since then, so this can't be undone any more.".into());
    }
    pr.db
        .tx(|c| {
            c.execute_batch(
                "DELETE FROM translations; INSERT INTO translations SELECT * FROM undo_translations;
                 UPDATE units SET selected=u.selected, classification=u.classification
                     FROM undo_units u WHERE u.uid=units.uid;
                 DROP TABLE undo_translations; DROP TABLE undo_units;",
            )
        })
        .map_err(crate::store::e)?;
    pr.set_meta("unit_overrides", &pr.meta("undo_overrides")?.unwrap_or(Value::Null))?;
    pr.set_meta("undo", &Value::Null)?;
    pr.log("review", &format!("undid {}", last["what"].as_str().unwrap_or("a change")))?;
    Ok(json!({"undone": last["what"]}))
}

/// The name shown in GameTL (the game itself is not changed).
fn rename(lib: &Library, pr: &Project, game: &str, title: &str) -> Result<Value> {
    let title = crate::library::squash(title);
    if title.is_empty() {
        return Err("Type a name for the game.".into());
    }
    pr.set_meta("title", &Value::from(title))?;
    let shown = pr.title()?;
    lib.rename(game, &shown).map_err(|e| e.to_string())?;
    Ok(Value::from(shown))
}

/// One line's details for the editor: what it is, who says it, the group of lines like it, and what the last check
/// found on it in plain words.
fn line(pr: &Project, uid: &str) -> Result<Value> {
    let u = pr.unit(uid)?.ok_or_else(|| format!("unknown line {uid}"))?;
    let group = u.group().map(String::from);
    let size = match group.as_deref().filter(|g| !g.is_empty()) {
        Some(g) => pr.group_uids(g)?.len(),
        None => 0,
    };
    Ok(json!({"kind": u.kind, "speaker": u.speaker, "context": u.context, "notes": u.notes, "group": group,
              "group_size": size, "issues": overview::line_issues(pr, uid)?}))
}

/// Your own text for a line (kept when translating again); empty text clears the translation.
fn save_line(lib: &Library, pr: &Project, uid: &str, t: &str) -> Result<Value> {
    if pystr::strip(t).is_empty() {
        pr.restore_original(lib, &[uid.to_string()])?;
        return Ok(json!({"state": "todo", "problems": [], "issues": []}));
    }
    // in plain words, with how to fix each (the check's own words stay in the line's history)
    let issues: Vec<Value> = pr.edit(lib, uid, t)?.iter().map(|x| overview::explain_issue("error", "", x)).collect();
    let titles: Vec<Value> = issues.iter().map(|i| i["title"].clone()).collect();
    Ok(json!({"state": "mine", "problems": titles, "issues": issues}))
}

fn changes(pr: &Project, p: &Map<String, Value>) -> Result<Vec<replace::Change>> {
    let mut rows = pr.translated_rows()?;
    if let Some(Value::Array(only)) = p.get("uids") {
        let only: std::collections::HashSet<&str> = only.iter().filter_map(Value::as_str).collect();
        rows.retain(|(uid, _)| only.contains(uid.as_str()));
    }
    let opt = |k: &str| p.get(k).is_some_and(crate::library::truthy);
    replace::find_changes(
        &rows,
        text(p, "find")?,
        p.get("replace").and_then(Value::as_str).unwrap_or(""),
        opt("regex"),
        opt("case"),
        opt("word"),
    )
}
