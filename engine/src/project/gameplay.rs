//! Gameplay changes (project.py, opt-in and separate from translation): a reviewed change of one value in a game's JSON data,
//! recorded disabled and applied on top of the English only once enabled. They only ever touch files of the untouched
//! copy's list, so never a player's save.
use crate::adapters::rmapply::{apply_json_edit, get_nested};
use crate::adapters::rmgame::{load_plugins, read_json};
use crate::project::Project;
use crate::project::model::Issue;
use crate::pyjson;
use crate::pystr::repr_value;
use crate::store::{now, str_of};
use rusqlite::params;
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;

type Result<T> = std::result::Result<T, String>;
/// file → the places its enabled changes touch
type Paths = HashMap<String, Vec<Value>>;

use crate::store::e;

/// Project.gameplay_changes: every change, its values as JSON.
pub fn all(pr: &Project) -> Result<Vec<Value>> {
    let mut out = Vec::new();
    for mut r in pr.db.rows("SELECT * FROM gameplay_changes ORDER BY id", &[]).map_err(e)? {
        for k in ["locator", "before", "after"] {
            let parsed = r.get(k).and_then(Value::as_str).and_then(|s| serde_json::from_str(s).ok());
            r.insert(k.to_string(), parsed.unwrap_or(Value::Null));
        }
        out.push(Value::Object(r));
    }
    Ok(out)
}

pub fn enabled(pr: &Project) -> Result<Vec<Value>> {
    let mut list = all(pr)?;
    list.retain(|g| g.get("enabled").is_some_and(crate::library::truthy));
    Ok(list)
}

/// Project.add_gameplay_change: recorded disabled, until it is reviewed. → its number.
pub fn add(pr: &Project, file: &str, locator: &Value, after: &Value, reason: &str) -> Result<i64> {
    let known = pr.count("SELECT COUNT(*) FROM baseline_files WHERE path=?", &[&file as &dyn rusqlite::ToSql])? > 0;
    if !known {
        return Err(format!("{file} isn't one of this game's text files"));
    }
    let path = locator.as_array().ok_or("the place in the file must be a JSON list, like [1, \"price\"]")?;
    let f = pr.dir.join("baseline").join(file);
    let cant_read = |_| format!("{file} can't be read as a JSON data file");
    let obj = if file.ends_with("plugins.js") {
        Value::Array(load_plugins(&f).map_err(cant_read)?)
    } else {
        read_json(&f).map_err(cant_read)?
    };
    let before = get_nested(&obj, path).ok_or_else(|| format!("{file} has nothing at {}", repr_value(locator)))?;
    pr.db
        .conn
        .execute(
            "INSERT INTO gameplay_changes(file,locator,before,after,reason,enabled,created_at,author) \
             VALUES(?,?,?,?,?,?,?,?)",
            params![
                file,
                pyjson::dumps(locator, false),
                pyjson::dumps(&before, false),
                pyjson::dumps(after, false),
                reason,
                0,
                now(),
                "user"
            ],
        )
        .map_err(e)?;
    let id = pr.db.conn.last_insert_rowid();
    pr.log("gameplay", &format!("recorded gameplay change #{id} (disabled until reviewed): {reason}"))?;
    Ok(id)
}

/// Project.set_gameplay_enabled
pub fn set_enabled(pr: &Project, id: i64, on: bool) -> Result<()> {
    pr.db.conn.execute("UPDATE gameplay_changes SET enabled=? WHERE id=?", params![on as i64, id]).map_err(e)?;
    pr.log("gameplay", &format!("gameplay change #{id} {}", if on { "enabled" } else { "disabled" }))
}

fn number(g: &Value) -> i64 {
    g.get("id").and_then(Value::as_i64).unwrap_or(0)
}

/// Project.apply's last part: the enabled changes on top of the written files, each reported.
pub fn apply_enabled(
    pr: &Project,
    baseline: &Path,
    staging: &Path,
    changed: &mut Vec<(String, String)>,
    issues: &mut Vec<Issue>,
) -> Result<()> {
    for g in enabled(pr)? {
        let (id, file) = (number(&g), str_of(&g, "file"));
        let done = (|| -> Result<()> {
            if pr.adapter != "rpgmaker-mvmz" {
                return Err("only RPG Maker MV/MZ games have the JSON data files this changes".into());
            }
            if crate::project::patch::forbidden(file) || file.split(['/', '\\']).any(|p| p == "..") {
                return Err("this file can't be changed".into());
            }
            let target = staging.join(file);
            if !target.exists() {
                if let Some(d) = target.parent() {
                    std::fs::create_dir_all(d).map_err(e)?;
                }
                std::fs::copy(baseline.join(file), &target).map_err(e)?;
                let mut perm = std::fs::metadata(&target).map_err(e)?.permissions();
                #[allow(clippy::permissions_set_readonly_false)]
                perm.set_readonly(false);
                std::fs::set_permissions(&target, perm).map_err(e)?;
            }
            let path = g.get("locator").and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
            apply_json_edit(&target, path, &g["before"], g["after"].clone())
        })();
        match done {
            Ok(()) => {
                if !changed.iter().any(|(rel, _)| rel == file) {
                    changed.push((file.to_string(), "gameplay".to_string()));
                }
                let msg = format!("gameplay change #{id} applied (human-reviewed): {}", str_of(&g, "reason"));
                issues.push(Issue::new("info", "gameplay", msg).file(file).locator(g["locator"].clone()));
            }
            Err(why) => {
                let msg = format!("gameplay change #{id} not applied: {why}");
                issues.push(Issue::new("error", "gameplay", msg).file(file));
            }
        }
    }
    Ok(())
}

/// Project.validate's part: the paths the check must accept, and a note about each enabled change.
pub fn for_check(pr: &Project) -> Result<(Paths, Vec<Issue>)> {
    let (mut paths, mut issues) = (Paths::new(), Vec::new());
    for g in enabled(pr)? {
        let file = str_of(&g, "file");
        paths.entry(file.to_string()).or_default().push(g["locator"].clone());
        let msg = format!(
            "gameplay change #{} is enabled — not a translation fix; requires human review: {}",
            number(&g),
            str_of(&g, "reason")
        );
        let shown = format!("{} → {}", repr_value(&g["before"]), repr_value(&g["after"]));
        issues.push(Issue::new("info", "gameplay", msg).file(file).locator(g["locator"].clone()).preview(shown));
    }
    Ok((paths, issues))
}
