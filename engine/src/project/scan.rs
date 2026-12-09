//! Scanning a game, writing the English into a working copy and checking it (gametl/project.py inventory, apply,
//! validate, verify_baseline, top_up_baseline), for the game types whose code runs in Rust (adapters::rust_type).
use crate::adapters::{ApplyResult, GameType, Opts};
use crate::project::model::{Issue, TextUnit};
use crate::project::{Project, clear_translation};
use crate::pyjson;
use crate::settings::SCAN_VERSION;
use crate::store::{Library, now};
use rusqlite::params;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

type Result<T> = std::result::Result<T, String>;

use crate::store::e;

pub fn sha256_file(p: &Path) -> Result<String> {
    use std::io::Read;
    let mut f = std::fs::File::open(p).map_err(e)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf).map_err(e)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(crate::store::hex(&h.finalize()))
}

/// Python's `str()` of a project path.
use crate::store::path_str as ps;

pub struct Game<'a> {
    pub p: &'a Project,
    pub gt: &'a dyn GameType,
    pub det: Value,
    pub baseline: PathBuf,
    pub work: PathBuf,
    /// where the original game is read: GameTL's untouched view of it (English in the game's own folder) or the
    /// game folder
    pub source: PathBuf,
}

impl<'a> Game<'a> {
    pub fn new(p: &'a Project, gt: &'a dyn GameType) -> Result<Game<'a>> {
        let source = if p.in_place()? { p.dir.join("original") } else { p.game()? };
        Ok(Game {
            p,
            gt,
            det: p.meta("detect")?.unwrap_or(Value::Null),
            baseline: p.dir.join("baseline"),
            work: p.dir.join("work"),
            source,
        })
    }

    fn rows(&self, sql: &str, args: &[&dyn rusqlite::ToSql]) -> Result<Vec<Map<String, Value>>> {
        self.p.db.rows(sql, args).map_err(e)
    }

    /// Files of the untouched copy that are missing or changed.
    pub fn verify_baseline(&self) -> Result<Vec<String>> {
        let mut bad = Vec::new();
        for r in self.rows("SELECT path, sha256 FROM baseline_files", &[])? {
            let rel = r.get("path").and_then(Value::as_str).unwrap_or("");
            let f = self.baseline.join(rel);
            if !f.is_file() {
                bad.push(format!("missing: {rel}"));
            } else if Some(sha256_file(&f)?.as_str()) != r.get("sha256").and_then(Value::as_str) {
                bad.push(format!("modified: {rel}"));
            }
        }
        Ok(bad)
    }

    /// Game files of a kind a newer GameTL reads join the untouched copy on Scan Again. Files already in it never
    /// change; files GameTL put into the game are never taken as originals.
    fn top_up_baseline(&self) -> Result<usize> {
        if !self.source.is_dir() {
            return Ok(0);
        }
        let Ok(files) = self.gt.baseline_files(&self.source, &self.det) else { return Ok(0) };
        let have: Vec<String> = self
            .rows("SELECT path FROM baseline_files", &[])?
            .into_iter()
            .filter_map(|r| r.get("path").and_then(Value::as_str).map(String::from))
            .collect();
        let mut new: Vec<(String, String)> = files
            .into_iter()
            .filter(|(rel, _)| !have.contains(rel) && !rel.contains("GameTL") && self.source.join(rel).is_file())
            .collect();
        new.sort();
        new.dedup_by(|a, b| a.0 == b.0);
        for (rel, role) in &new {
            let d = self.baseline.join(rel);
            if let Some(dir) = d.parent() {
                std::fs::create_dir_all(dir).map_err(e)?;
            }
            std::fs::copy(self.source.join(rel), &d).map_err(e)?;
            let mut perm = std::fs::metadata(&d).map_err(e)?.permissions();
            perm.set_readonly(true);
            std::fs::set_permissions(&d, perm).map_err(e)?;
            let size = std::fs::metadata(&d).map_err(e)?.len() as i64;
            self.p
                .db
                .conn
                .execute(
                    "INSERT INTO baseline_files(path,sha256,size,role) VALUES(?,?,?,?)",
                    params![rel, sha256_file(&d)?, size, role],
                )
                .map_err(e)?;
        }
        Ok(new.len())
    }

    /// Project.adapter_options: the Game Options' values and the protected glossary terms.
    pub fn options(&self) -> Result<Opts> {
        let mut engine = serde_json::Map::new();
        if let Ok(a) = crate::adapters::get(&self.p.adapter) {
            for (k, default, _) in a.options {
                engine.insert(k.to_string(), default.json());
            }
        }
        if let Some(Value::Object(saved)) = self.p.meta("engine_options")? {
            engine.extend(saved);
        }
        let column = |sql: &str| -> Result<Vec<String>> {
            Ok(self
                .rows(sql, &[])?
                .into_iter()
                .filter_map(|r| r.into_iter().next().and_then(|(_, v)| v.as_str().map(String::from)))
                .collect())
        };
        let mut image_specs = Vec::new();
        if self.gt.writes_pictures() {
            for r in self.rows("SELECT path, spec FROM images WHERE status='localized' AND spec IS NOT NULL", &[])? {
                let path = r.get("path").and_then(Value::as_str).unwrap_or("").to_string();
                let mut spec: Value = serde_json::from_str(r.get("spec").and_then(Value::as_str).unwrap_or("{}"))
                    .map_err(|_| crate::adapters::CANT_READ.to_string())?;
                let dir = &self.p.dir;
                for reg in spec.get_mut("regions").and_then(Value::as_array_mut).into_iter().flatten() {
                    let shown = matches!(reg.get("mode").and_then(Value::as_str), Some("ai" | "copy"));
                    if let Some(rel) = reg.get("result").and_then(Value::as_str).filter(|s| shown && !s.is_empty()) {
                        let full = ps(&dir.join(rel));
                        reg["result_path"] = Value::from(full);
                    }
                }
                if let Some(rel) = spec.get("replacement").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    let full = ps(&dir.join(rel));
                    spec["replacement"] = Value::from(full);
                }
                image_specs.push((path, spec));
            }
        }
        Ok(Opts {
            image_specs,
            keep_terms: self.p.keep_terms()?,
            det: self.det.clone(),
            source: Some(self.source.clone()),
            engine,
            source_files: if self.p.adapter == "rpgmaker-mvmz" {
                column("SELECT path FROM source_files")?
            } else {
                Vec::new()
            },
            ..Default::default()
        })
    }

    pub fn units(&self) -> Result<Vec<TextUnit>> {
        let mut st = self.p.db.conn.prepare("SELECT * FROM units ORDER BY ord").map_err(e)?;
        let rows = st.query_map([], TextUnit::from_row).map_err(e)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(e)
    }

    /// ProjectDB.replace_units: refresh the units, keeping translations whose source text is unchanged.
    fn replace_units(&self, units: &[TextUnit]) -> Result<()> {
        self.p
            .db
            .tx(|c| {
                let old: HashMap<String, String> = {
                    let mut st = c.prepare("SELECT uid, source FROM units")?;
                    st.query_map([], |r| Ok((r.get(0)?, r.get::<_, Option<String>>(1)?.unwrap_or_default())))?
                        .collect::<rusqlite::Result<_>>()?
                };
                let new_ids: std::collections::HashSet<&str> = units.iter().map(|u| u.uid.as_str()).collect();
                for uid in old.keys().filter(|k| !new_ids.contains(k.as_str())) {
                    c.execute("DELETE FROM units WHERE uid=?", [uid])?;
                }
                for u in units {
                    if old.get(&u.uid).is_some_and(|s| *s != u.source) {
                        c.execute("DELETE FROM translations WHERE uid=?", [&u.uid])?;
                    }
                }
                if let Some(first) = units.first() {
                    let cols: Vec<&str> = first.row().iter().map(|(k, _)| *k).collect();
                    let sql = format!(
                        "INSERT INTO units({}) VALUES({}) ON CONFLICT(uid) DO UPDATE SET {}",
                        cols.join(","),
                        vec!["?"; cols.len()].join(","),
                        cols.iter()
                            .filter(|k| **k != "uid")
                            .map(|k| format!("{k}=excluded.{k}"))
                            .collect::<Vec<_>>()
                            .join(",")
                    );
                    let mut st = c.prepare(&sql)?;
                    for u in units {
                        st.execute(rusqlite::params_from_iter(u.row().into_iter().map(|(_, v)| v)))?;
                    }
                }
                Ok(())
            })
            .map_err(e)
    }

    /// Project.inventory: what the game holds, into the project. → the scan report.
    pub fn inventory(&self, lib: &Library, log: &dyn Fn(&str)) -> Result<Value> {
        let bad = self.verify_baseline()?;
        if !bad.is_empty() {
            return Err(format!("baseline integrity check failed: {}", bad[..bad.len().min(5)].join("; ")));
        }
        let added = self.top_up_baseline()?;
        if added > 0 {
            log(&format!("Added {added} game file(s) this version reads to the untouched copy"));
        }
        let opts = self.options()?;
        let rep = self.gt.inventory(&self.baseline, &self.det, &opts)?;
        let mut units = self.gt.extract(&self.baseline, &self.det, &opts)?;
        // keep a user's earlier classification decisions (selected/kept) across re-inventory
        let overrides = self.p.meta("unit_overrides")?.and_then(|v| v.as_object().cloned()).unwrap_or_default();
        for u in &mut units {
            if let Some(o) = overrides.get(&u.uid) {
                if let Some(s) = o.get("selected") {
                    u.selected = crate::library::truthy(s);
                }
                if let Some(c) = o.get("classification").and_then(Value::as_str) {
                    u.classification = c.into();
                }
            }
        }
        self.replace_units(&units)?;
        // a unit re-classified as internal must not keep a machine translation
        let stale = self
            .p
            .db
            .tx(|c| {
                let uids: Vec<String> = {
                    let mut st = c.prepare(
                        "SELECT t.uid FROM translations t JOIN units u ON u.uid=t.uid WHERE u.classification=? \
                         AND t.status IN (?,?)",
                    )?;
                    st.query_map(["internal", "machine", "imported"], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?
                };
                for uid in &uids {
                    clear_translation(c, uid, "unit is now classified internal; machine translation dropped")?;
                }
                Ok(uids.len())
            })
            .map_err(e)?;
        if stale > 0 {
            log(&format!("Dropped {stale} machine translations of units now classified as internal identifiers"));
        }
        let repd = rep.to_json();
        let lang = crate::text::detect_source_language(units.iter().filter(|u| u.selected).map(|u| u.source.as_str()));
        let was = self.p.meta("source_language")?.filter(crate::library::truthy);
        if was.as_ref().and_then(Value::as_str).unwrap_or("Japanese") != lang {
            log(&format!("Source language: {lang}"));
        }
        self.p.set_meta("source_language", &Value::from(lang))?;
        self.p.set_meta("inventory", &repd)?;
        self.p.set_meta("inventory_at", &Value::from(now()))?;
        self.p.set_meta("scan_version", &Value::from(SCAN_VERSION))?;
        self.update_images(&rep.images)?;
        self.p.log("inventory", &format!("{} units", units.len()))?;
        log(&format!(
            "Inventory: {} text units, {} selected for translation, {} need review, {} image candidates, {} \
             unsupported, {} unrecognized",
            units.len(),
            units.iter().filter(|u| u.selected).count(),
            units.iter().filter(|u| u.classification == "uncertain").count(),
            rep.images.len(),
            rep.unsupported.len(),
            rep.unrecognized.len()
        ));
        self.p.touch(lib);
        Ok(repd)
    }

    /// The picture candidates of a scan: new ones added, ones no longer found dropped unless reviewed.
    fn update_images(&self, images: &[Value]) -> Result<()> {
        let path_of = |v: &Value| v.get("path").and_then(Value::as_str).unwrap_or("").to_string();
        let current: Vec<String> = images.iter().map(path_of).collect();
        self.p
            .db
            .tx(|c| {
                let real: HashMap<String, String> = current.iter().map(|p| (p.to_lowercase(), p.clone())).collect();
                let mut have: HashMap<String, (bool, f64)> = {
                    let mut st = c.prepare("SELECT path, status, updated_at FROM images")?;
                    st.query_map([], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            (r.get::<_, Option<String>>(1)?.as_deref() != Some("unreviewed"), r.get::<_, Option<f64>>(2)?.unwrap_or(0.0)),
                        ))
                    })?
                    .collect::<rusqlite::Result<_>>()?
                };
                let gone: Vec<String> = have.keys().filter(|p| !current.contains(p)).cloned().collect();
                for path in gone {
                    // an older scan listed one file under the game's spelling too
                    let Some(disk) = real.get(&path.to_lowercase()).cloned() else { continue };
                    if let (Some(d), Some(p)) = (have.get(&disk), have.get(&path))
                        && (d.0, d.1) >= (p.0, p.1)
                    {
                        c.execute("DELETE FROM images WHERE path=?", [&path])?;
                        continue;
                    }
                    c.execute("DELETE FROM images WHERE path=?", [&disk])?;
                    c.execute("UPDATE images SET path=? WHERE path=?", [&disk, &path])?;
                    if let Some(v) = have.get(&path).copied() {
                        have.insert(disk, v);
                    }
                }
                let unreviewed: Vec<String> = {
                    let mut st = c.prepare("SELECT path FROM images WHERE status='unreviewed'")?;
                    st.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?
                };
                for p in unreviewed.iter().filter(|p| !current.contains(p)) {
                    c.execute("DELETE FROM images WHERE path=?", [p])?;
                }
                for im in images {
                    c.execute(
                        "INSERT INTO images(path,reason,reachable,priority,status,spec,updated_at) VALUES(?,?,?,?,?,?,?) \
                         ON CONFLICT(path) DO UPDATE SET reason=excluded.reason, reachable=excluded.reachable, \
                         priority=excluded.priority",
                        params![path_of(im), im.get("reason").and_then(Value::as_str),
                                im.get("reachable").is_some_and(crate::library::truthy) as i64,
                                im.get("priority").and_then(Value::as_i64), "unreviewed", Option::<String>::None, now()],
                    )?;
                }
                Ok(())
            })
            .map_err(e)
    }

    /// Project.translations: the English of every line not kept in the original (rejected ones aside).
    fn translations(&self, include_internal: bool) -> Result<HashMap<String, String>> {
        let mut st = self
            .p
            .db
            .conn
            .prepare(
                "SELECT t.uid, t.text, u.classification FROM translations t JOIN units u ON u.uid=t.uid \
                 WHERE t.status != 'rejected'",
            )
            .map_err(e)?;
        let rows = st
            .query_map([], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, Option<String>>(2)?))
            })
            .map_err(e)?;
        let mut out = HashMap::new();
        for row in rows {
            let (uid, text, class) = row.map_err(e)?;
            if let Some(t) = text
                && (include_internal || class.as_deref() != Some("internal"))
            {
                out.insert(uid, t);
            }
        }
        Ok(out)
    }

    fn start_run(&self, kind: &str) -> Result<i64> {
        self.p.db.conn.execute("INSERT INTO runs(kind,started) VALUES(?,?)", params![kind, now()]).map_err(e)?;
        Ok(self.p.db.conn.last_insert_rowid())
    }

    fn finish_run(&self, run: i64, summary: &Value, issues: &[Issue]) -> Result<()> {
        self.p
            .db
            .tx(|c| {
                // one statement for every issue: a check can find thousands
                let mut insert = c.prepare(
                    "INSERT INTO issues(run_id,severity,category,message,file,locator,uid,preview) VALUES(?,?,?,?,?,?,?,?)",
                )?;
                for i in issues {
                    let loc = if i.locator.is_null() { None } else { Some(pyjson::dumps(&i.locator, false)) };
                    insert.execute(params![run, i.severity, i.category, i.message, i.file, loc, i.uid, i.preview])?;
                }
                drop(insert);
                c.execute(
                    "UPDATE runs SET finished=?, summary=? WHERE id=?",
                    params![now(), pyjson::dumps(summary, false), run],
                )?;
                Ok(())
            })
            .map_err(e)
    }

    /// Project.apply: every changed file rebuilt from the untouched copy into work.staging, which then replaces work.
    pub fn apply(&self, lib: &Library, log: &dyn Fn(&str)) -> Result<Value> {
        let bad = self.verify_baseline()?;
        if !bad.is_empty() {
            return Err(format!("baseline integrity check failed: {}", bad[..bad.len().min(5)].join("; ")));
        }
        let run = self.start_run("apply")?;
        let staging = self.p.dir.join("work.staging");
        if staging.exists() {
            remove_tree(&staging)?;
        }
        std::fs::create_dir_all(&staging).map_err(e)?;
        let units = self.units()?;
        let tr = self.translations(false)?;
        let opts = self.options()?;
        let ApplyResult { mut changed, mut issues, skipped } =
            self.gt.apply(&self.baseline, &staging, &units, &tr, &opts)?;
        // opt-in gameplay changes, applied on top and recorded separately
        crate::project::gameplay::apply_enabled(self.p, &self.baseline, &staging, &mut changed, &mut issues)?;
        crate::project::private_edits::apply(self.p, &self.baseline, &staging, &mut changed, &mut issues)?;
        for (uid, why) in skipped {
            issues.push(Issue::new("error", "apply", format!("not applied: {why}")).uid(&uid));
        }
        // atomic swap: work -> work.old, staging -> work (an antivirus may still hold the files just written)
        let old = self.p.dir.join("work.old");
        if old.exists() {
            remove_tree(&old)?;
        }
        if self.work.exists() {
            crate::project::inplace::rename(&self.work, &old).map_err(e)?;
        }
        crate::project::inplace::rename(&staging, &self.work).map_err(e)?;
        if old.exists() {
            remove_tree(&old)?;
        }
        self.p
            .db
            .tx(|c| {
                c.execute("DELETE FROM applied_files", [])?;
                for (rel, role) in &changed {
                    let f = self.work.join(rel);
                    if f.is_file() {
                        let sha = sha256_file(&f).unwrap_or_default();
                        c.execute(
                            "INSERT INTO applied_files(path,sha256,role,run_id) VALUES(?,?,?,?) \
                             ON CONFLICT(path) DO UPDATE SET sha256=excluded.sha256, role=excluded.role, run_id=excluded.run_id",
                            params![rel, sha, role, run],
                        )?;
                    }
                }
                Ok(())
            })
            .map_err(e)?;
        let mut roles = Map::new();
        for (_, role) in &changed {
            let n = roles.get(role).and_then(Value::as_i64).unwrap_or(0) + 1;
            roles.insert(role.clone(), Value::from(n));
        }
        let summary = json!({"files": changed.len(), "translations": tr.len(),
                             "errors": issues.iter().filter(|i| i.severity == "error").count(), "roles": roles});
        self.finish_run(run, &summary, &issues)?;
        self.p.log("apply", &pyjson::dumps(&summary, true))?;
        log(&format!(
            "Applied {} translations to {} files (working copy: {})",
            tr.len(),
            changed.len(),
            ps(&self.work)
        ));
        self.p.touch(lib);
        Ok(summary)
    }

    /// Project.validate: the written English checked against the untouched copy. → the check's summary.
    pub fn validate(&self, lib: &Library, log: &dyn Fn(&str)) -> Result<Value> {
        let run = self.start_run("validate")?;
        let applied: Vec<(String, String)> = self
            .rows("SELECT path, role FROM applied_files", &[])?
            .into_iter()
            .map(|r| {
                (
                    r.get("path").and_then(Value::as_str).unwrap_or("").to_string(),
                    r.get("role").and_then(Value::as_str).unwrap_or("").to_string(),
                )
            })
            .collect();
        let mut issues = Vec::new();
        for r in self.rows("SELECT path, sha256 FROM applied_files", &[])? {
            let rel = r.get("path").and_then(Value::as_str).unwrap_or("");
            let f = self.work.join(rel);
            if !f.is_file() || Some(sha256_file(&f)?.as_str()) != r.get("sha256").and_then(Value::as_str) {
                issues.push(
                    Issue::new("error", "integrity", "working-copy file changed after apply (re-run Apply)").file(rel),
                );
            }
        }
        for b in self.verify_baseline()? {
            issues.push(Issue::new("error", "integrity", b));
        }
        let mut opts = self.options()?;
        for r in self.rows("SELECT uid, status FROM translations", &[])? {
            let s = |k: &str| r.get(k).and_then(Value::as_str).unwrap_or("").to_string();
            opts.statuses.insert(s("uid"), s("status"));
        }
        let (gameplay_paths, gameplay_notes) = crate::project::gameplay::for_check(self.p)?;
        opts.gameplay_paths = gameplay_paths;
        issues.extend(gameplay_notes);
        let units = self.units()?;
        let tr_all = self.translations(true)?;
        issues.extend(self.gt.validate(&self.baseline, &self.work, &units, &tr_all, &applied, &mut opts)?);
        // outstanding picture candidates and pictures whose AI lettering may be wrong
        for r in self.rows("SELECT path, spec FROM images WHERE status='localized' AND spec IS NOT NULL", &[])? {
            let path = r.get("path").and_then(Value::as_str).unwrap_or("");
            let spec: Value =
                serde_json::from_str(r.get("spec").and_then(Value::as_str).unwrap_or("{}")).unwrap_or(json!({}));
            for reg in spec.get("regions").and_then(Value::as_array).into_iter().flatten() {
                let chk = reg.get("text_check").cloned().unwrap_or(json!({}));
                if reg.get("mode").and_then(Value::as_str) == Some("ai")
                    && chk.get("checked").is_some_and(crate::library::truthy)
                    && !chk.get("ok").is_some_and(crate::library::truthy)
                {
                    let problem = crate::pystr::str_value(chk.get("problem").unwrap_or(&Value::Null));
                    let bx = crate::pystr::repr_value(reg.get("box").unwrap_or(&Value::Null));
                    let read = chk.get("read").and_then(Value::as_str).unwrap_or("").to_string();
                    issues.push(
                        Issue::new("warning", "image-text", format!("AI-drawn text in {bx} may be wrong: {problem}"))
                            .file(path)
                            .preview(read),
                    );
                }
            }
        }
        for r in
            self.rows("SELECT * FROM images WHERE status='unreviewed' AND priority <= 3 ORDER BY priority, path", &[])?
        {
            let reason = r.get("reason").and_then(Value::as_str).unwrap_or("");
            issues.push(
                Issue::new("warning", "image-text", format!("image may contain Japanese text (unreviewed): {reason}"))
                    .file(r.get("path").and_then(Value::as_str).unwrap_or("")),
            );
        }
        let last_apply = self.p.last_run("apply")?;
        if let Some(a) = &last_apply {
            let id = a.get("id").and_then(Value::as_i64).unwrap_or(0);
            for i in self.rows("SELECT * FROM issues WHERE run_id=? ORDER BY id", &[&id])? {
                if i.get("severity").and_then(Value::as_str) == Some("error") {
                    let s = |k: &str| i.get(k).and_then(Value::as_str).unwrap_or("").to_string();
                    issues.push(Issue {
                        severity: "error".into(),
                        category: s("category"),
                        message: format!("during apply: {}", s("message")),
                        file: s("file"),
                        locator: Value::Null,
                        uid: s("uid"),
                        preview: s("preview"),
                    });
                }
            }
        }
        let since = last_apply.as_ref().and_then(|a| a.get("finished")).and_then(Value::as_f64).unwrap_or(0.0);
        let pending = self.p.count("SELECT COUNT(*) FROM translations WHERE updated_at > ?", &[&since])?;
        if pending > 0 {
            issues.push(Issue::new("warning", "apply", format!("{pending} translations changed since the last Apply")));
        }
        let audit = if opts.audit_counts.is_null() { json!({}) } else { opts.audit_counts.clone() };
        let count = |sev: &str| issues.iter().filter(|i| i.severity == sev).count();
        let (errors, warnings) = (count("error"), count("warning"));
        let prog = self.p.progress()?;
        let a = |k: &str| audit.get(k).and_then(Value::as_i64).unwrap_or(0);
        let static_complete = errors == 0
            && prog["untranslated"] == 0
            && prog["needs_review"] == 0
            && a("unclassified") == 0
            && a("untranslated") == 0
            && !issues.iter().any(|i| i.category == "image-text")
            && pending == 0
            && !applied.is_empty();
        let mut by_category = Map::new();
        for i in &issues {
            let k = format!("{}:{}", i.severity, i.category);
            let n = by_category.get(&k).and_then(Value::as_i64).unwrap_or(0) + 1;
            by_category.insert(k, Value::from(n));
        }
        let summary = json!({"errors": errors, "warnings": warnings, "infos": count("info"), "audit": audit,
                             "static_complete": static_complete,
                             "apply_run": last_apply.as_ref().and_then(|a| a.get("id")).cloned().unwrap_or(Value::Null),
                             "by_category": by_category});
        self.finish_run(run, &summary, &issues)?;
        let reports = self.p.dir.join("reports");
        std::fs::create_dir_all(&reports).map_err(e)?;
        let rows: Vec<Value> = opts.audit_rows.iter().take(5000).cloned().collect();
        let report = json!({"counts": summary["audit"], "rows": rows});
        // Path.write_text: the system's line endings (\r\n on Windows)
        let text = pyjson::dumps_indent(&report, 1, false);
        let text = if cfg!(windows) { text.replace('\n', "\r\n") } else { text };
        std::fs::write(reports.join("japanese_audit.json"), text).map_err(e)?;
        log(&format!(
            "Validation: {errors} errors, {warnings} warnings; static-complete: {}",
            if static_complete { "yes" } else { "no" }
        ));
        let status = if static_complete {
            "static-complete"
        } else if errors > 0 {
            "errors"
        } else {
            "in progress"
        };
        self.p.touch_status(lib, Some(status));
        Ok(summary)
    }
}

/// shutil.rmtree with read-only files made writable first (_force_remove).
fn remove_tree(p: &Path) -> Result<()> {
    fn writable(p: &Path) {
        if let Ok(rd) = std::fs::read_dir(p) {
            for e in rd.flatten() {
                let path = e.path();
                if path.is_dir() {
                    writable(&path);
                } else if let Ok(m) = std::fs::metadata(&path) {
                    let mut perm = m.permissions();
                    #[allow(clippy::permissions_set_readonly_false)]
                    perm.set_readonly(false);
                    let _ = std::fs::set_permissions(&path, perm);
                }
            }
        }
    }
    if std::fs::remove_dir_all(p).is_err() {
        writable(p);
        std::fs::remove_dir_all(p).map_err(e)?;
    }
    Ok(())
}
