//! Private edits: a few exact text replacements in one game file (a plugin's code, say) that the owner of the copy
//! asked for, kept in `<project>/private_edits.json` and applied again on every Apply, on top of the English.
//! `[{"file": "js/plugins/X.js", "find": "old text", "replace": "new text", "reason": "why"}]`.
//! Each `find` must appear exactly once; otherwise the edit is reported as an error and the file is left as it was.
//! The untouched copy is never changed, and a save file never is (`patch::forbidden`).
use crate::project::Project;
use crate::project::model::Issue;
use serde_json::Value;
use std::path::Path;

type Result<T> = std::result::Result<T, String>;

use crate::store::{e, str_of};

const FILE: &str = "private_edits.json";

/// The project's edits (none when the file is missing).
pub fn all(pr: &Project) -> Result<Vec<Value>> {
    let path = pr.dir.join(FILE);
    if !path.is_file() {
        return Ok(Vec::new());
    }
    let text = std::fs::read_to_string(&path).map_err(e)?;
    match serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}')).map_err(e)? {
        Value::Array(list) => Ok(list),
        _ => Err(format!("{FILE} must be a JSON list")),
    }
}

/// Project.apply's last part: every edit on top of the written files, each reported.
pub fn apply(
    pr: &Project,
    baseline: &Path,
    staging: &Path,
    changed: &mut Vec<(String, String)>,
    issues: &mut Vec<Issue>,
) -> Result<()> {
    for (n, g) in all(pr)?.iter().enumerate() {
        let (file, find, replace) = (str_of(g, "file"), str_of(g, "find"), str_of(g, "replace"));
        let done = (|| -> Result<()> {
            if find.is_empty() || crate::project::patch::forbidden(file) || file.split(['/', '\\']).any(|p| p == "..") {
                return Err("this file or text can't be changed".into());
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
            let text = std::fs::read(&target).map_err(e)?;
            let text = String::from_utf8(text).map_err(|_| "the file isn't UTF-8 text".to_string())?;
            match text.matches(find).count() {
                1 => {}
                0 => return Err("the text to replace was not found".into()),
                k => return Err(format!("the text to replace appears {k} times, it must be unique")),
            }
            // a new file renamed over the old one, never a write into it
            let tmp = target.with_extension("gametl-tmp");
            std::fs::write(&tmp, text.replacen(find, replace, 1)).map_err(e)?;
            std::fs::rename(&tmp, &target).map_err(e)
        })();
        let why = str_of(g, "reason");
        match done {
            Ok(()) => {
                if !changed.iter().any(|(rel, _)| rel == file) {
                    changed.push((file.to_string(), "private-edit".to_string()));
                }
                issues.push(
                    Issue::new("info", "private-edit", format!("private edit #{} applied: {why}", n + 1)).file(file),
                );
            }
            Err(msg) => {
                issues.push(
                    Issue::new("error", "private-edit", format!("private edit #{} not applied: {msg}", n + 1))
                        .file(file),
                );
            }
        }
    }
    Ok(())
}
