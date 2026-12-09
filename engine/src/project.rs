//! A game's project (gametl/project.py + store.ProjectDB): its lines (units), translations and their history.
//! Only what the Text page needs so far; the Python engine may have the same project.db open.
pub mod gameplay;
pub mod inplace;
pub mod journey;
pub mod model;
pub mod overview;
pub mod patch;
pub mod private_edits;
pub mod scan;
pub mod textpage;
use crate::pyjson;
use crate::store::{Db, Library, now};
use crate::text;
use rusqlite::types::Value as Sql;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::json;
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};

pub type Result<T> = std::result::Result<T, String>;

use crate::store::e;

const PROJECT_MIGRATIONS: &[&str] = &["
        CREATE TABLE meta(key TEXT PRIMARY KEY, value TEXT);
        CREATE TABLE baseline_files(path TEXT PRIMARY KEY, sha256 TEXT, size INTEGER, role TEXT);
        CREATE TABLE source_files(path TEXT PRIMARY KEY, size INTEGER, mtime_ns INTEGER);
        CREATE TABLE units(
            uid TEXT PRIMARY KEY, scope TEXT, kind TEXT, file TEXT, locator TEXT, source TEXT,
            context TEXT, speaker TEXT, grammar TEXT, line_policy TEXT, max_width INTEGER, max_lines INTEGER,
            refs TEXT, classification TEXT, selected INTEGER, notes TEXT, ord INTEGER, segment TEXT);
        CREATE INDEX units_segment ON units(segment);
        CREATE INDEX units_scope ON units(scope);
        CREATE TABLE translations(
            uid TEXT PRIMARY KEY REFERENCES units(uid) ON DELETE CASCADE, text TEXT, status TEXT,
            origin TEXT, model TEXT, prompt_version TEXT, job_ref TEXT, updated_at REAL);
        CREATE TABLE history(
            id INTEGER PRIMARY KEY AUTOINCREMENT, uid TEXT, text TEXT, status TEXT, origin TEXT,
            model TEXT, at REAL, note TEXT);
        CREATE TABLE memory(
            key TEXT PRIMARY KEY, segment TEXT, source TEXT, text TEXT, model TEXT, prompt_version TEXT,
            origin TEXT, created_at REAL);
        CREATE INDEX memory_segment ON memory(segment);
        CREATE TABLE glossary(term TEXT PRIMARY KEY, translation TEXT, kind TEXT, note TEXT);
        CREATE TABLE batch_jobs(
            local_id INTEGER PRIMARY KEY AUTOINCREMENT, scope TEXT, purpose TEXT, state TEXT,
            remote_id TEXT UNIQUE, remote_status TEXT, requested_model TEXT, resolved_model TEXT,
            provider TEXT, prompt_version TEXT, manifest_hash TEXT, request_count INTEGER,
            created_at REAL, submitted_at REAL, updated_at REAL, finalized_at REAL, imported_at REAL,
            cost REAL, error TEXT, counts TEXT);
        CREATE TABLE batch_requests(
            custom_id TEXT PRIMARY KEY, local_job INTEGER REFERENCES batch_jobs(local_id),
            segments TEXT, body TEXT, state TEXT, error TEXT, updated_at REAL);
        CREATE INDEX batch_requests_job ON batch_requests(local_job);
        CREATE TABLE segment_status(segment TEXT PRIMARY KEY, batch_failed INTEGER DEFAULT 0,
            chat_attempts INTEGER DEFAULT 0, last_error TEXT, updated_at REAL);
        CREATE TABLE probes(
            id INTEGER PRIMARY KEY AUTOINCREMENT, at REAL, kind TEXT, requested_model TEXT,
            resolved_model TEXT, provider TEXT, ok INTEGER, detail TEXT, remote_id TEXT);
        CREATE TABLE runs(id INTEGER PRIMARY KEY AUTOINCREMENT, kind TEXT, started REAL, finished REAL, summary TEXT);
        CREATE TABLE issues(
            id INTEGER PRIMARY KEY AUTOINCREMENT, run_id INTEGER, severity TEXT, category TEXT,
            message TEXT, file TEXT, locator TEXT, uid TEXT, preview TEXT);
        CREATE INDEX issues_run ON issues(run_id);
        CREATE TABLE applied_files(path TEXT PRIMARY KEY, sha256 TEXT, role TEXT, run_id INTEGER);
        CREATE TABLE images(
            path TEXT PRIMARY KEY, reason TEXT, reachable INTEGER, priority INTEGER, status TEXT,
            spec TEXT, out_sha256 TEXT, updated_at REAL);
        CREATE TABLE gameplay_changes(
            id INTEGER PRIMARY KEY AUTOINCREMENT, file TEXT, locator TEXT, before TEXT, after TEXT,
            reason TEXT, enabled INTEGER DEFAULT 0, created_at REAL, author TEXT);
        CREATE TABLE activity(id INTEGER PRIMARY KEY AUTOINCREMENT, at REAL, kind TEXT, message TEXT)
        "];

/// Translation statuses (model.Status): your edits and approved lines are never translated again.
pub const MACHINE: &str = "machine";
pub const IMPORTED: &str = "imported";
pub const MANUAL: &str = "manual";
pub const REVIEWED: &str = "reviewed";
pub fn locked(status: &str) -> bool {
    status == MANUAL || status == REVIEWED
}
pub fn done(status: &str) -> bool {
    matches!(status, MACHINE | IMPORTED | MANUAL | REVIEWED)
}

/// One line of the game (model.TextUnit), the fields the Text page uses.
pub struct Unit {
    pub uid: String,
    pub kind: String,
    pub source: String,
    pub context: String,
    pub speaker: String,
    pub grammar: String,
    pub line_policy: String,
    pub refs: Value,
    pub classification: String,
    pub selected: bool,
    pub notes: String,
    pub scope: String,
}

impl Unit {
    fn from_row(r: &rusqlite::Row) -> rusqlite::Result<Unit> {
        let text = |k: &str| -> rusqlite::Result<String> { Ok(r.get::<_, Option<String>>(k)?.unwrap_or_default()) };
        let refs = text("refs")?;
        Ok(Unit {
            uid: text("uid")?,
            kind: text("kind")?,
            source: text("source")?,
            context: text("context")?,
            speaker: text("speaker")?,
            grammar: text("grammar")?,
            line_policy: text("line_policy")?,
            refs: if refs.is_empty() || refs == "[]" {
                Value::Array(vec![])
            } else {
                serde_json::from_str(&refs).unwrap_or(Value::Null)
            },
            classification: text("classification")?,
            selected: r.get::<_, Option<i64>>("selected")?.unwrap_or(0) != 0,
            notes: text("notes")?,
            scope: text("scope")?,
        })
    }

    /// The review group of a line ('plugin-command:D_TEXT', 'tag:ActiveMessage'), from its first ref.
    pub fn group(&self) -> Option<&str> {
        self.refs.get(0)?.as_object()?.get("group")?.as_str()
    }
}

/// A stored translation row (every column, passed on unchanged when a line is re-saved).
pub struct Translation {
    pub text: Option<String>,
    pub status: String,
    pub origin: Sql,
    pub model: Sql,
    pub prompt_version: Sql,
    pub job_ref: Sql,
}

pub struct Project {
    pub db: Db,
    pub id: String,
    pub adapter: String,
    /// the project folder
    pub dir: PathBuf,
}

impl Project {
    /// A project by library id or by its folder (Project.open).
    pub fn open(lib: &Library, game: &str) -> Result<Project> {
        let dir = if Path::new(game).join("project.db").is_file() {
            game.to_string()
        } else {
            match lib.project_dir(game).map_err(e)? {
                Some(d) => d,
                None => return Err(format!("no project for {} (import it first)", crate::pystr::repr(game))),
            }
        };
        let db_path = Path::new(&dir).join("project.db");
        if !db_path.is_file() {
            return Err(format!("not a GameTL project: {}", crate::store::path_str(Path::new(&dir))));
        }
        let mut p = Project {
            db: Db::open(&db_path, PROJECT_MIGRATIONS).map_err(e)?,
            id: String::new(),
            adapter: String::new(),
            dir: PathBuf::from(&dir),
        };
        p.id = p.meta("id")?.and_then(|v| v.as_str().map(String::from)).unwrap_or_default();
        p.adapter = p.meta("adapter")?.and_then(|v| v.as_str().map(String::from)).unwrap_or_default();
        Ok(p)
    }

    /// The database of a new project.
    pub fn create_db(dir: &Path) -> Result<Project> {
        Ok(Project {
            db: Db::open(&dir.join("project.db"), PROJECT_MIGRATIONS).map_err(e)?,
            id: String::new(),
            adapter: String::new(),
            dir: dir.to_path_buf(),
        })
    }

    /// The game folder the user added (meta source_root).
    pub fn game(&self) -> Result<PathBuf> {
        Ok(PathBuf::from(self.meta("source_root")?.and_then(|v| v.as_str().map(String::from)).unwrap_or_default()))
    }

    /// Project.source: where the original game is read: GameTL's untouched view of it, or the game's folder.
    pub fn source(&self) -> Result<PathBuf> {
        if self.in_place()? { Ok(self.dir.join("original")) } else { self.game() }
    }

    /// The English goes into the game's own folder (else into a separate "(English)" copy).
    pub fn in_place(&self) -> Result<bool> {
        Ok(self.meta("in_place")?.as_ref().is_some_and(crate::library::truthy))
    }

    /// The last finished run of a kind ("apply", "validate"): {id, started, finished, summary}.
    pub fn last_run(&self, kind: &str) -> Result<Option<Map<String, Value>>> {
        let mut rows = self
            .db
            .rows("SELECT * FROM runs WHERE kind=? AND finished IS NOT NULL ORDER BY id DESC LIMIT 1", &[&kind])
            .map_err(e)?;
        let Some(mut r) = rows.pop() else { return Ok(None) };
        let summary = r.get("summary").and_then(Value::as_str).filter(|s| !s.is_empty()).unwrap_or("{}").to_string();
        r.insert("summary".into(), serde_json::from_str(&summary).unwrap_or(Value::Object(Map::new())));
        Ok(Some(r))
    }

    /// One number from a query.
    pub fn count(&self, sql: &str, args: &[&dyn rusqlite::ToSql]) -> Result<i64> {
        let v = self.c().query_row(sql, args, |r| r.get::<_, Option<i64>>(0)).optional().map_err(e)?;
        Ok(v.flatten().unwrap_or(0))
    }

    fn c(&self) -> &Connection {
        &self.db.conn
    }

    pub fn meta(&self, key: &str) -> Result<Option<Value>> {
        let raw: Option<String> =
            self.c().query_row("SELECT value FROM meta WHERE key=?", [key], |r| r.get(0)).optional().map_err(e)?;
        Ok(raw.map(|s| serde_json::from_str(&s).unwrap_or(Value::Null)))
    }

    fn meta_object(&self, key: &str) -> Result<Map<String, Value>> {
        Ok(self.meta(key)?.and_then(|v| v.as_object().cloned()).unwrap_or_default())
    }

    pub fn set_meta(&self, key: &str, value: &Value) -> Result<()> {
        self.c()
            .execute(
                "INSERT INTO meta(key,value) VALUES(?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                params![key, pyjson::dumps(value, false)],
            )
            .map_err(e)?;
        Ok(())
    }

    pub fn log(&self, kind: &str, message: &str) -> Result<()> {
        self.c()
            .execute("INSERT INTO activity(at,kind,message) VALUES(?,?,?)", params![now(), kind, message])
            .map_err(e)?;
        Ok(())
    }

    /// The name shown in GameTL: the user's title, else the detected one, without key hints.
    pub fn title(&self) -> Result<String> {
        let own = self.meta("title")?.and_then(|v| v.as_str().map(String::from)).filter(|t| !t.is_empty());
        let detected = || -> Result<String> {
            Ok(self
                .meta("detect")?
                .and_then(|d| d.get("title").and_then(Value::as_str).map(String::from))
                .unwrap_or_default())
        };
        Ok(text::clean_title(&match own {
            Some(t) => t,
            None => detected()?,
        }))
    }

    pub fn units(&self) -> Result<Vec<Unit>> {
        let mut st = self.c().prepare("SELECT * FROM units ORDER BY ord").map_err(e)?;
        let rows = st.query_map([], Unit::from_row).map_err(e)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(e)
    }

    pub fn unit(&self, uid: &str) -> Result<Option<Unit>> {
        self.c().query_row("SELECT * FROM units WHERE uid=?", [uid], Unit::from_row).optional().map_err(e)
    }

    /// 'Japanese' or 'Chinese' as detected at inventory; an explicit setting wins (Project.source_language).
    pub fn source_language(&self) -> Result<String> {
        if let Some(s) = self.meta_object("queue")?.get("source_lang").and_then(Value::as_str).filter(|s| !s.is_empty())
        {
            return Ok(s.to_string());
        }
        if let Some(Value::String(lang)) = self.meta("source_language")? {
            return Ok(lang);
        }
        let units = self.units()?;
        if units.is_empty() {
            return Ok("Japanese".into());
        }
        let lang = text::detect_source_language(units.iter().filter(|u| u.selected).map(|u| u.source.as_str()));
        self.set_meta("source_language", &Value::from(lang))?;
        Ok(lang.into())
    }

    pub fn target_language(&self, lib: &Library) -> Result<String> {
        let mut target = Value::from("English");
        if let Some(Value::Object(d)) = lib.get_setting("queue_defaults").map_err(e)?
            && let Some(t) = d.get("target_lang")
        {
            target = t.clone();
        }
        if let Some(t) = self.meta_object("queue")?.get("target_lang") {
            target = t.clone();
        }
        Ok(target.as_str().filter(|s| !s.is_empty()).unwrap_or("English").to_string())
    }

    /// Glossary terms marked "protect": kept as they are in the English.
    pub fn keep_terms(&self) -> Result<Vec<String>> {
        let mut st = self.c().prepare("SELECT term, kind FROM glossary ORDER BY term").map_err(e)?;
        let rows =
            st.query_map([], |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, Option<String>>(1)?))).map_err(e)?;
        let mut out = Vec::new();
        for row in rows {
            if let (Some(term), Some(kind)) = row.map_err(e)?
                && kind == "protect"
            {
                out.push(term);
            }
        }
        Ok(out)
    }

    /// The game type's own checks of one line (EngineAdapter.check_unit).
    pub fn check_unit(&self, u: &Unit, t: &str) -> Vec<String> {
        let stray_bracket = || {
            let stray = text::remove_tyrano_tags(t);
            stray.contains('[') || stray.contains(']')
        };
        match self.adapter.as_str() {
            "rpgmaker-mvmz"
                if matches!(u.kind.as_str(), "choice" | "speaker-name" | "name-line") && t.contains('\n') =>
            {
                vec!["line break not allowed here".into()]
            }
            "tyrano" if u.kind == "message" && stray_bracket() => {
                vec!["a square bracket outside a command would start a TyranoScript command".into()]
            }
            "kirikiri" if u.kind == "message" && stray_bracket() => {
                vec!["a square bracket outside a command would start a KAG command".into()]
            }
            "wolf" if u.kind == "choice" && crate::pystr::strip(t).contains('\n') => {
                vec!["a choice can't contain a line break".into()]
            }
            "yuris" if u.line_policy == "single" && crate::pystr::strip(t).contains('\n') => {
                vec!["this text can't have a line break".into()]
            }
            "unity" if u.kind == "choice" && (t.contains(',') || t.contains('\n')) => {
                vec!["a choice can't contain a comma or a line break (a comma becomes '，')".into()]
            }
            _ => Vec::new(),
        }
    }

    /// Everything wrong with `t` as the English of `u`.
    pub fn problems(&self, u: &Unit, t: &str) -> Result<Vec<String>> {
        let mut p = text::check_final(&u.source, t, &u.grammar, &u.line_policy, &self.keep_terms()?);
        p.extend(self.check_unit(u, t));
        Ok(p)
    }

    /// The Text page's percent done, saved in the library with the time of the change (Project.touch).
    pub fn touch(&self, lib: &Library) {
        self.touch_status(lib, None);
    }

    /// Project.touch(status=…): also the library's status line of the game.
    pub fn touch_status(&self, lib: &Library, status: Option<&str>) {
        let percent = self.percent().ok();
        let _ = lib.touch(&self.id, percent, status);
    }

    fn percent(&self) -> Result<f64> {
        Ok(self.progress()?["percent"].as_f64().unwrap_or(0.0))
    }

    /// Project.progress(): lines in total, to translate, translated (yours among them), left, needing a decision,
    /// kept in the original; the percent done; and the same per scope.
    pub fn progress(&self) -> Result<Value> {
        let mut st = self
            .c()
            .prepare(
                "SELECT u.scope, u.selected, u.classification, t.status, COUNT(*) n FROM units u \
                 LEFT JOIN translations t ON t.uid=u.uid GROUP BY 1, 2, 3, 4",
            )
            .map_err(e)?;
        let rows = st
            .query_map([], |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?,
                    sql_truthy(r.get_ref(1)?),
                    r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(3)?.unwrap_or_default(),
                    r.get::<_, i64>(4)?,
                ))
            })
            .map_err(e)?;
        let mut by_scope: Vec<(Value, [i64; 3])> = Vec::new(); // scope → selected, translated, needs_review
        let (mut units, mut selected, mut translated, mut manual, mut untranslated, mut review, mut internal) =
            (0i64, 0i64, 0i64, 0i64, 0i64, 0i64, 0i64);
        for row in rows {
            let (scope, sel, class, status, n) = row.map_err(e)?;
            let key = scope.map(Value::from).unwrap_or(Value::Null);
            let i = match by_scope.iter().position(|(k, _)| *k == key) {
                Some(i) => i,
                None => {
                    by_scope.push((key, [0; 3]));
                    by_scope.len() - 1
                }
            };
            let s = &mut by_scope[i].1;
            units += n;
            if class == "internal" {
                internal += n;
                continue;
            }
            if sel {
                selected += n;
                s[0] += n;
                if done(&status) {
                    translated += n;
                    s[1] += n;
                    if locked(&status) {
                        manual += n;
                    }
                } else {
                    untranslated += n;
                }
            } else if class == "uncertain" && !done(&status) {
                review += n;
                s[2] += n;
            }
        }
        // Python's round(x, 1): the exact value rounded half to even, as Rust's formatting does
        let percent: f64 = if selected > 0 {
            format!("{:.1}", 100.0 * translated as f64 / selected as f64).parse().unwrap_or(0.0)
        } else {
            0.0
        };
        let scopes: Map<String, Value> = by_scope
            .into_iter()
            .map(|(k, s)| {
                // Python keys a dict by the scope; JSON makes None "null"
                let name = k.as_str().map(String::from).unwrap_or_else(|| "null".into());
                (name, json!({"selected": s[0], "translated": s[1], "needs_review": s[2]}))
            })
            .collect();
        Ok(json!({"units": units, "selected": selected, "translated": translated, "manual": manual,
                  "untranslated": untranslated, "needs_review": review, "internal": internal, "percent": percent,
                  "by_scope": scopes}))
    }

    /// Your own text for a line (Project.edit): never translated again. Returns the check's problems.
    pub fn edit(&self, lib: &Library, uid: &str, t: &str) -> Result<Vec<String>> {
        let u = self.unit(uid)?.ok_or_else(|| format!("unknown unit {uid}"))?;
        let problems = self.problems(&u, t)?;
        let note = if problems.is_empty() {
            "manual edit".to_string()
        } else {
            format!("manual edit; warnings: {}", problems.join("; "))
        };
        let blank = Translation {
            text: None,
            status: String::new(),
            origin: Sql::Text("manual".into()),
            model: Sql::Text(String::new()),
            prompt_version: Sql::Text(String::new()),
            job_ref: Sql::Text(String::new()),
        };
        self.db.tx(|c| set_translation(c, uid, Some(t), MANUAL, &blank, &note, true)).map_err(e)?;
        self.touch(lib);
        Ok(problems)
    }

    /// Drop translations (your own too) so the original text is used again.
    pub fn restore_original(&self, lib: &Library, uids: &[String]) -> Result<()> {
        self.db
            .tx(|c| {
                for uid in uids {
                    clear_translation(c, uid, "restored original")?;
                }
                Ok(())
            })
            .map_err(e)?;
        self.touch(lib);
        Ok(())
    }

    pub fn set_unit_override(
        &self,
        uids: &[String],
        selected: Option<bool>,
        classification: Option<&str>,
    ) -> Result<()> {
        let mut overrides = self.meta_object("unit_overrides")?;
        self.db
            .tx(|c| {
                for uid in uids {
                    let o = overrides.entry(uid.clone()).or_insert_with(|| Value::Object(Map::new()));
                    if !o.is_object() {
                        *o = Value::Object(Map::new());
                    }
                    let o = o.as_object_mut().unwrap();
                    if let Some(s) = selected {
                        o.insert("selected".into(), Value::Bool(s));
                        c.execute("UPDATE units SET selected=? WHERE uid=?", params![s as i64, uid])?;
                    }
                    if let Some(k) = classification {
                        o.insert("classification".into(), Value::from(k));
                        c.execute("UPDATE units SET classification=? WHERE uid=?", params![k, uid])?;
                    }
                }
                Ok(())
            })
            .map_err(e)?;
        self.set_meta("unit_overrides", &Value::Object(overrides))
    }

    /// Lines kept in the original language on purpose (names, internal-looking text…).
    pub fn keep_original(&self, uids: &[String], note: &str) -> Result<()> {
        self.set_unit_override(uids, Some(false), Some("internal"))?;
        for uid in uids {
            self.log("review", &format!("{uid}: {note}"))?;
        }
        Ok(())
    }

    pub fn group_uids(&self, group: &str) -> Result<Vec<String>> {
        Ok(self.units()?.into_iter().filter(|u| u.group() == Some(group)).map(|u| u.uid).collect())
    }

    pub fn set_group(&self, group: &str, include: bool) -> Result<()> {
        let uids = self.group_uids(group)?;
        if include {
            self.set_unit_override(&uids, Some(true), Some("visible"))
        } else {
            self.keep_original(&uids, &format!("group {group} kept original"))
        }
    }

    /// Machine translations marked as reviewed: they are never translated again.
    pub fn approve(&self, uids: &[String]) -> Result<()> {
        self.db
            .tx(|c| {
                for uid in uids {
                    if let Some(t) = translation(c, uid)?
                        && !locked(&t.status)
                    {
                        set_translation(c, uid, t.text.as_deref(), REVIEWED, &t, "approved", true)?;
                    }
                }
                Ok(())
            })
            .map_err(e)
    }

    /// Japanese punctuation in machine and imported translations → English punctuation. Returns how many changed.
    pub fn fix_punctuation(&self) -> Result<usize> {
        let n = self
            .db
            .tx(|c| {
                let mut st = c.prepare("SELECT uid FROM translations WHERE status IN (?,?)")?;
                let uids = st.query_map([MACHINE, IMPORTED], |r| r.get::<_, String>(0))?.collect::<Vec<_>>();
                let mut n = 0;
                for uid in uids {
                    let uid = uid?;
                    let Some(t) = translation(c, &uid)? else { continue };
                    let new =
                        text::space_after_name_codes(&text::normalize_punctuation(t.text.as_deref().unwrap_or("")));
                    if Some(new.as_str()) != t.text.as_deref() {
                        set_translation(c, &uid, Some(&new), &t.status, &t, "punctuation normalized", false)?;
                        n += 1;
                    }
                }
                Ok(n)
            })
            .map_err(e)?;
        self.log("review", &format!("normalized punctuation in {n} translations"))?;
        Ok(n)
    }

    /// Find-and-replace results written in one go; each line keeps its status and its history records the change.
    /// Returns how many lines now have a problem.
    pub fn replace_translations(
        &self,
        lib: &Library,
        changes: &[crate::translation::replace::Change],
        note: &str,
    ) -> Result<usize> {
        let keep = self.keep_terms()?;
        let mut problems = 0;
        self.db
            .tx(|c| {
                for ch in changes {
                    let t = translation(c, &ch.uid)?;
                    let u = c.query_row("SELECT * FROM units WHERE uid=?", [&ch.uid], Unit::from_row).optional()?;
                    let (Some(t), Some(u)) = (t, u) else { continue };
                    if t.text.as_deref() != Some(ch.old.as_str()) {
                        continue; // changed since the preview: left alone
                    }
                    let mut p = text::check_final(&u.source, &ch.new, &u.grammar, &u.line_policy, &keep);
                    p.extend(self.check_unit(&u, &ch.new));
                    if !p.is_empty() {
                        problems += 1;
                    }
                    set_translation(c, &ch.uid, Some(&ch.new), &t.status, &t, note, true)?;
                }
                Ok(())
            })
            .map_err(e)?;
        self.touch(lib);
        Ok(problems)
    }

    /// Every translation that has text, for Find and Replace.
    pub fn translated_rows(&self) -> Result<Vec<(String, String)>> {
        let mut st =
            self.c().prepare("SELECT uid, text FROM translations WHERE text IS NOT NULL AND text != ''").map_err(e)?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(e)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(e)
    }

    pub fn history(&self, uid: &str) -> Result<Vec<Map<String, Value>>> {
        self.db.rows("SELECT text, status, origin, note, at FROM history WHERE uid=? ORDER BY id", &[&uid]).map_err(e)
    }
}

pub fn translation(c: &Connection, uid: &str) -> rusqlite::Result<Option<Translation>> {
    c.query_row(
        "SELECT text, status, origin, model, prompt_version, job_ref FROM translations WHERE uid=?",
        [uid],
        |r| {
            Ok(Translation {
                text: r.get(0)?,
                status: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                origin: r.get(2)?,
                model: r.get(3)?,
                prompt_version: r.get(4)?,
                job_ref: r.get(5)?,
            })
        },
    )
    .optional()
}

/// ProjectDB.set_translation: store a translation and add it to the history. A locked (your own / approved) line is
/// only replaced with `force`. `from` gives origin, model, prompt version and job.
pub fn set_translation(
    c: &Connection,
    uid: &str,
    t: Option<&str>,
    status: &str,
    from: &Translation,
    note: &str,
    force: bool,
) -> rusqlite::Result<bool> {
    let cur: Option<Option<String>> =
        c.query_row("SELECT status FROM translations WHERE uid=?", [uid], |r| r.get(0)).optional()?;
    if let Some(Some(s)) = cur
        && locked(&s)
        && !force
    {
        return Ok(false);
    }
    let at = now();
    c.execute(
        "INSERT INTO translations(uid,text,status,origin,model,prompt_version,job_ref,updated_at) \
         VALUES(?,?,?,?,?,?,?,?) ON CONFLICT(uid) DO UPDATE SET text=excluded.text, status=excluded.status, \
         origin=excluded.origin, model=excluded.model, prompt_version=excluded.prompt_version, \
         job_ref=excluded.job_ref, updated_at=excluded.updated_at",
        params![uid, t, status, from.origin, from.model, from.prompt_version, from.job_ref, at],
    )?;
    c.execute(
        "INSERT INTO history(uid,text,status,origin,model,at,note) VALUES(?,?,?,?,?,?,?)",
        params![uid, t, status, from.origin, from.model, at, note],
    )?;
    Ok(true)
}

pub fn clear_translation(c: &Connection, uid: &str, note: &str) -> rusqlite::Result<()> {
    c.execute("DELETE FROM translations WHERE uid=?", [uid])?;
    c.execute(
        "INSERT INTO history(uid,text,status,origin,model,at,note) VALUES(?,?,?,?,?,?,?)",
        params![uid, Option::<String>::None, "untranslated", "user", "", now(), note],
    )?;
    Ok(())
}

/// Python truthiness of a database value (`if row["selected"]`).
fn sql_truthy(v: rusqlite::types::ValueRef) -> bool {
    use rusqlite::types::ValueRef::*;
    match v {
        Null => false,
        Integer(i) => i != 0,
        Real(f) => f != 0.0,
        Text(t) | Blob(t) => !t.is_empty(),
    }
}
