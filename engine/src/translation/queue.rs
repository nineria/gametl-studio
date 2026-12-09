//! The translation queue (gametl/queue.py TranslationQueue and run_probe): lines to translate, translation memory,
//! normal (chat) requests, Batch jobs (every request saved before the POST; saved jobs checked before anything new;
//! a lost POST reconciled, never sent twice), and the probe that tells whether Batch works for a model.
use crate::library::{thousands as n, truthy};
use crate::project::{MACHINE, Project, Translation, locked, set_translation};
use crate::pystr::repr;
use crate::store::{Library, now};
use crate::tasks::TaskCtx;
use crate::text::masking::{mask, validate_output, validate_output_lenient};
use crate::translation::prompt::{self, Earlier, Item, PROMPT_VERSION};
use crate::translation::provider::{Client, ProviderError};
use crate::translation::translate::queue_settings;
use rusqlite::params;
use rusqlite::types::Value as Sql;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::mpsc::channel;
use std::time::Instant;

/// Batch job states whose rows are still out (queue.ACTIVE_STATES) or that a run checks first (REFRESH_STATES).
pub const ACTIVE_STATES: &str =
    "'prepared', 'submitting', 'submitted', 'in_progress', 'validating', 'finalizing', 'completed', 'unknown'";

use crate::store::e;

/// All lines with the same text and context: translated once.
#[derive(Clone)]
pub struct Segment {
    pub key: String,
    pub source: String,
    pub kind: String,
    pub speaker: String,
    pub context: String,
    pub grammar: String,
    pub policy: String,
    pub uids: Vec<String>,
    /// where the first of its lines sits: the game file and its place in the story (`ord`)
    pub file: String,
    pub ord: i64,
}

fn segment_of(r: &rusqlite::Row) -> rusqlite::Result<Segment> {
    let t = |k: &str| -> rusqlite::Result<String> { Ok(r.get::<_, Option<String>>(k)?.unwrap_or_default()) };
    Ok(Segment {
        file: t("file")?,
        ord: r.get::<_, Option<i64>>("ord")?.unwrap_or(0),
        key: t("segment")?,
        source: t("source")?,
        kind: t("kind")?,
        speaker: t("speaker")?,
        context: t("context")?,
        grammar: t("grammar")?,
        policy: t("line_policy")?,
        uids: Vec::new(),
    })
}

/// Lines still to translate; `redo` adds the AI's earlier translations (what "start over" sends).
pub fn untranslated_segments(p: &Project, redo: bool) -> Result<Vec<Segment>, String> {
    let done = if redo { " OR t.status IN ('machine', 'imported')" } else { "" };
    let sql = format!(
        "SELECT u.* FROM units u LEFT JOIN translations t ON t.uid=u.uid \
         WHERE u.selected=1 AND u.classification!='internal' AND (t.uid IS NULL OR t.status='rejected'{done}) \
         ORDER BY u.ord"
    );
    let mut st = p.db.conn.prepare(&sql).map_err(e)?;
    let rows = st.query_map([], |r| Ok((segment_of(r)?, r.get::<_, String>("uid")?))).map_err(e)?;
    let mut out: Vec<Segment> = Vec::new();
    let mut at: HashMap<String, usize> = HashMap::new();
    for row in rows {
        let (seg, uid) = row.map_err(e)?;
        let i = *at.entry(seg.key.clone()).or_insert_with(|| {
            out.push(seg);
            out.len() - 1
        });
        out[i].uids.push(uid);
    }
    Ok(out)
}

/// How much of the story before a request is shown with it (lines, and a limit in characters).
const EARLIER_LINES: i64 = 8;
const EARLIER_CHARS: usize = 1400;
/// Lines per lane: chunks of one lane go one after another so each sees the English before it.
const LANE_SPAN: i64 = 600;

/// The lane a chunk belongs to: its game file and a stretch of the story.
fn lane_of(chunk: &[Segment]) -> (String, i64) {
    chunk.first().map_or((String::new(), 0), |s| (s.file.clone(), s.ord / LANE_SPAN))
}

/// Requests of up to `items` texts / `chars` characters that never reach across two game files or lanes, so a
/// scene is not cut in the middle by a file change.
pub fn chunk_by_scene(segs: &[Segment], items: i64, chars: i64) -> Vec<Vec<Segment>> {
    let (mut out, mut cur, mut len) = (Vec::new(), Vec::<Segment>::new(), 0i64);
    for s in segs {
        let l = s.source.chars().count() as i64;
        let moved = cur.last().is_some_and(|p| p.file != s.file || p.ord / LANE_SPAN != s.ord / LANE_SPAN);
        if !cur.is_empty() && (moved || cur.len() as i64 >= items || len + l > chars) {
            out.push(std::mem::take(&mut cur));
            len = 0;
        }
        cur.push(s.clone());
        len += l;
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Every key of `from` (an object) set on `into` (an object), as `into[k] = v` one by one.
fn merge_keys(into: &mut Value, from: &Value) {
    for (k, v) in from.as_object().into_iter().flatten() {
        into[k.as_str()] = v.clone();
    }
}

pub fn memory_key(model: &str, segment: &str) -> String {
    let h = Sha256::digest(format!("{model}\u{0}{PROMPT_VERSION}\u{0}{segment}").as_bytes());
    crate::store::hex(&h[..20])
}

/// "less than a minute", "about 12 min", "about 2 h 5 min".
fn say_time(seconds: f64) -> String {
    if seconds < 60.0 {
        return "less than a minute".into();
    }
    let m = (seconds / 60.0).round_ties_even() as i64;
    if m < 60 {
        return format!("about {m} min");
    }
    let (h, m) = (m / 60, m % 60);
    if m > 0 { format!("about {h} h {m} min") } else { format!("about {h} h") }
}

fn say_cost(usd: Option<f64>) -> String {
    match usd {
        None => String::new(),
        Some(c) if c < 0.01 => " · less than $0.01".into(),
        Some(c) => format!(" · ${c:.2}"),
    }
}

/// Seconds the rest should take at the speed so far; None until there is enough to go by.
fn time_left(elapsed: f64, done: i64, total: i64) -> Option<f64> {
    if done <= 0 || done >= total || elapsed < 5.0 { None } else { Some(elapsed / done as f64 * (total - done) as f64) }
}

fn int_of(v: Option<&Value>, default: i64) -> i64 {
    match v {
        Some(Value::Number(x)) => x.as_i64().or_else(|| x.as_f64().map(|f| f as i64)).unwrap_or(default),
        Some(Value::String(s)) => s.trim().parse().unwrap_or(default),
        Some(Value::Bool(b)) => *b as i64,
        _ => default,
    }
}

/// untranslated_segments with the command line's limits: only these scopes, at most so many lines.
pub fn segments_within(p: &Project, scopes: &[String], max_units: Option<usize>) -> Result<Vec<Segment>, String> {
    let mut sql = "SELECT u.* FROM units u LEFT JOIN translations t ON t.uid=u.uid \
                   WHERE u.selected=1 AND u.classification!='internal' AND (t.uid IS NULL OR t.status='rejected')"
        .to_string();
    if !scopes.is_empty() {
        let marks = vec!["?"; scopes.len()].join(",");
        sql.push_str(&format!(" AND u.scope IN ({marks})"));
    }
    sql.push_str(" ORDER BY u.ord");
    let mut st = p.db.conn.prepare(&sql).map_err(e)?;
    let rows = st
        .query_map(rusqlite::params_from_iter(scopes.iter()), |r| Ok((segment_of(r)?, r.get::<_, String>("uid")?)))
        .map_err(e)?;
    let mut out: Vec<Segment> = Vec::new();
    let mut at: HashMap<String, usize> = HashMap::new();
    for (k, row) in rows.enumerate() {
        if max_units.is_some_and(|m| m > 0 && k >= m) {
            break;
        }
        let (seg, uid) = row.map_err(e)?;
        let i = *at.entry(seg.key.clone()).or_insert_with(|| {
            out.push(seg);
            out.len() - 1
        });
        out[i].uids.push(uid);
    }
    Ok(out)
}

/// queue.release_job: user-confirmed: an 'unknown' job was never created remotely. Its rows become eligible again.
pub fn release_job(p: &Project, local_id: i64, reason: &str) -> Result<(), String> {
    let state = p.db.rows("SELECT state FROM batch_jobs WHERE local_id=?", &[&local_id]).map_err(e)?;
    let state = state.first().and_then(|r| r.get("state")).and_then(Value::as_str).unwrap_or("").to_string();
    if !matches!(state.as_str(), "unknown" | "prepared" | "submitting") {
        return Err("only unknown/prepared jobs can be released".into());
    }
    p.db.conn
        .execute(
            "UPDATE batch_jobs SET state='released', error=? WHERE local_id=?",
            rusqlite::params![reason, local_id],
        )
        .map_err(e)?;
    p.db.conn
        .execute("UPDATE batch_requests SET state='missing' WHERE local_job=? AND state='pending'", [local_id])
        .map_err(e)?;
    let rows = p
        .db
        .rows("SELECT segments FROM batch_requests WHERE local_job=? AND state IN ('missing','invalid')", &[&local_id])
        .map_err(e)?;
    let mut mark =
        p.db.conn
            .prepare(
                "INSERT INTO segment_status(segment,batch_failed,updated_at) VALUES(?,1,?) \
             ON CONFLICT(segment) DO UPDATE SET batch_failed=1, updated_at=excluded.updated_at",
            )
            .map_err(e)?;
    for r in rows {
        let keys: Vec<String> =
            r.get("segments").and_then(Value::as_str).and_then(|s| serde_json::from_str(s).ok()).unwrap_or_default();
        for k in keys {
            mark.execute(rusqlite::params![k, crate::store::now()]).map_err(e)?;
        }
    }
    Ok(())
}

pub struct Queue<'a> {
    p: &'a Project,
    ctx: &'a TaskCtx,
    client: Client,
    s: Map<String, Value>,
    model: String,
    title: String,
    stats: Map<String, Value>,
    /// the command line's limits: scopes, how many lines, wait for Batch jobs
    scopes: Vec<String>,
    max_units: Option<usize>,
    wait: bool,
    /// the story notes of this game (see storynotes.rs), once made
    notes: Option<Value>,
}

/// One chat request's outcome: the chunk, the content (None: no answer) with what came with it, an error text,
/// and how long it took.
struct Reply {
    chunk: Vec<Segment>,
    content: Option<Value>,
    info: Map<String, Value>,
    err: String,
    secs: f64,
    blocked: Option<ProviderError>,
}

impl<'a> Queue<'a> {
    pub fn new(lib: &Library, p: &'a Project, ctx: &'a TaskCtx, client: Client) -> Result<Queue<'a>, String> {
        let s = queue_settings(lib, p)?;
        let saved = s.get("model").and_then(Value::as_str);
        let model = crate::settings::usable_model(saved).to_string();
        if let Some(m) = saved.filter(|m| *m != model && !m.is_empty()) {
            ctx.log(&format!(
                "{m} can't translate through OpenRouter (it refuses requests without reasoning); using {model}"
            ));
        }
        let stats = json!({"batch_submitted": 0, "batch_imported_rows": 0, "batch_invalid_rows": 0, "chat_ok": 0,
                           "chat_failed": 0, "memory_hits": 0});
        Ok(Queue {
            p,
            ctx,
            client,
            s,
            model,
            title: p.title()?,
            stats: stats.as_object().cloned().unwrap_or_default(),
            scopes: Vec::new(),
            max_units: None,
            wait: true,
            notes: p.meta(crate::translation::storynotes::META)?.filter(|v| v.is_object()),
        })
    }

    /// The command line's `--scope`, `--max-units`, `--wait`, `--poll`.
    pub fn within(&mut self, scopes: Vec<String>, max_units: Option<usize>, wait: bool, poll: Option<f64>) {
        self.scopes = scopes;
        self.max_units = max_units;
        self.wait = wait;
        if let Some(seconds) = poll {
            self.s.insert("poll_interval".into(), json!(seconds));
        }
    }

    /// The command line's `resume`: {refresh, retry}.
    pub fn refresh_and_retry(&mut self) -> Result<Value, String> {
        let refresh = self.refresh_jobs()?;
        let mut retry = self.retry_failed()?;
        if let Some(o) = retry.as_object_mut() {
            o.remove("failed_keys");
        }
        Ok(json!({"refresh": refresh, "retry": retry}))
    }

    fn bump(&mut self, k: &str, by: i64) {
        let v = self.stats.get(k).and_then(Value::as_i64).unwrap_or(0) + by;
        self.stats.insert(k.into(), Value::from(v));
    }

    fn stat(&self, k: &str) -> i64 {
        self.stats.get(k).and_then(Value::as_i64).unwrap_or(0)
    }

    fn chunk(&self, segs: &[Segment], items: i64, chars: i64) -> Vec<Vec<Segment>> {
        chunk_by_scene(segs, items, chars)
    }

    /// The lines just before this chunk in the story (same game file, by `ord`), with their English when there is
    /// one: what a translator would have read first. Looked up from the chunk's place, so a retried half has it too.
    fn earlier_lines(&self, chunk: &[Segment]) -> Result<Vec<Earlier>, String> {
        let Some(first) = chunk.iter().min_by_key(|s| s.ord) else { return Ok(Vec::new()) };
        let mut st = self
            .p
            .db
            .conn
            .prepare(
                "SELECT u.source, u.speaker, t.text, t.status FROM units u LEFT JOIN translations t ON t.uid=u.uid \
                 WHERE u.file=? AND u.ord<? AND u.classification!='internal' AND u.kind NOT IN \
                 ('speaker-name','name-line','plugin-param','js-literal','script-literal','terms.messages') \
                 ORDER BY u.ord DESC LIMIT ?",
            )
            .map_err(e)?;
        let rows = st
            .query_map(params![first.file, first.ord, EARLIER_LINES], |r| {
                let t = |i: usize| r.get::<_, Option<String>>(i).map(Option::unwrap_or_default);
                Ok((t(0)?, t(1)?, t(2)?, t(3)?))
            })
            .map_err(e)?;
        let (mut out, mut used) = (Vec::new(), 0usize);
        for row in rows {
            let (jp, speaker, en, status) = row.map_err(e)?;
            let en = if status == "rejected" { String::new() } else { en };
            used += jp.chars().count() + en.chars().count();
            if used > EARLIER_CHARS && !out.is_empty() {
                break;
            }
            let cut = |s: String| s.chars().take(240).collect::<String>();
            out.push(Earlier { jp: cut(jp), en: cut(en), speaker });
        }
        out.reverse();
        Ok(out)
    }

    /// `JP = English` for the speakers of this chunk whose name is already translated, so names stay the same.
    fn name_lines(&self, chunk: &[Segment]) -> Result<Vec<String>, String> {
        let mut names: Vec<&str> = chunk.iter().map(|s| s.speaker.as_str()).filter(|s| !s.is_empty()).collect();
        names.sort();
        names.dedup();
        let mut out = Vec::new();
        for n in names {
            let hit: Option<String> = {
                use rusqlite::OptionalExtension;
                self.p
                    .db
                    .conn
                    .query_row(
                        "SELECT t.text FROM units u JOIN translations t ON t.uid=u.uid WHERE u.source=? \
                         AND u.kind IN ('speaker-name','name-line') AND t.text IS NOT NULL AND t.text!='' LIMIT 1",
                        [n],
                        |r| r.get(0),
                    )
                    .optional()
                    .map_err(e)?
            };
            if let Some(en) = hit {
                out.push(format!("{n} = {en}"));
            }
        }
        Ok(out)
    }

    /// project.glossary_lines_for: the glossary terms that occur in these texts.
    fn glossary_lines(&self, texts: &[&str]) -> Result<Vec<String>, String> {
        let joined = texts.join("\n");
        let mut st = self.p.db.conn.prepare("SELECT term, translation, kind FROM glossary ORDER BY term").map_err(e)?;
        let rows = st
            .query_map([], |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                ))
            })
            .map_err(e)?;
        let mut out = Vec::new();
        for row in rows {
            let (term, tr, kind) = row.map_err(e)?;
            if kind == "term" && joined.contains(term.as_str()) {
                out.push(format!("{term} = {}", tr.unwrap_or_else(|| "None".into())));
            }
        }
        Ok(out)
    }

    /// What each code the model sees that shows a word stands for: `\N[3]` is actor 3's name (looked up in the
    /// game's actor list, with its English when translated), `\V[n]` a number, `%1` an inserted value.
    fn code_notes(&self, m: &crate::text::masking::Masked) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for (i, tok) in m.tokens.iter().enumerate() {
            let p = format!("⟦{i}⟧");
            if !crate::text::masking::shows_text(tok) || !m.text.contains(&p) {
                continue;
            }
            let lower = tok.to_lowercase();
            let actor = |code: &str| -> Option<String> {
                let at = lower.find(code)? + code.len();
                let id: String = lower[at..].chars().take_while(char::is_ascii_digit).collect();
                use rusqlite::OptionalExtension;
                let row: Option<(String, Option<String>)> = self
                    .p
                    .db
                    .conn
                    .query_row(
                        "SELECT u.source, t.text FROM units u LEFT JOIN translations t ON t.uid=u.uid \
                         WHERE u.kind='actor.name' AND u.uid LIKE ? LIMIT 1",
                        [format!("%Actors.%#{id}/name")],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()
                    .ok()
                    .flatten();
                Some(match row {
                    Some((jp, Some(en))) if !en.is_empty() => format!("the name of {jp} ({en})"),
                    Some((jp, _)) => format!("the name of {jp}"),
                    None => format!("the name of character {id}"),
                })
            };
            let note = if let Some(n) = actor("\\n[") {
                n
            } else if lower.contains("\\p[") {
                "a party member's name".into()
            } else if lower.contains("\\v[") {
                "a number".into()
            } else {
                "an inserted value (a name, an item or a number)".into()
            };
            out.push((p, note));
        }
        out
    }

    fn build(&self, chunk: &[Segment], keep: &[String]) -> Result<Value, String> {
        let masked: Vec<_> = chunk.iter().map(|s| mask(&s.source, &s.grammar, &s.policy, keep)).collect();
        let items: Vec<Item> = chunk
            .iter()
            .zip(&masked)
            .map(|(s, m)| Item {
                text: &m.text,
                kind: &s.kind,
                speaker: &s.speaker,
                context: &s.context,
                codes: self.code_notes(m),
            })
            .collect();
        let st = |k: &str, d: &str| self.s.get(k).and_then(Value::as_str).unwrap_or(d).to_string();
        let source = self.s.get("source_lang").filter(|v| truthy(v)).and_then(Value::as_str).unwrap_or("Japanese");
        let earlier = self.earlier_lines(chunk)?;
        let mut glossary = self.name_lines(chunk)?;
        let mut texts: Vec<&str> = chunk.iter().map(|s| s.source.as_str()).collect();
        texts.extend(earlier.iter().map(|x| x.jp.as_str()));
        for l in self.glossary_lines(&texts)? {
            if !glossary.contains(&l) {
                glossary.push(l);
            }
        }
        // the story notes for these lines: setting, the characters met here, recurring terms (the user's glossary wins)
        let mut style = st("style", "");
        if let Some(notes) = &self.notes {
            texts.extend(chunk.iter().map(|s| s.speaker.as_str()));
            let (block, terms) = crate::translation::storynotes::for_texts(notes, &texts);
            for t in terms {
                let jp = t.split(" = ").next().unwrap_or("");
                if !glossary.iter().any(|g| g.split(" = ").next() == Some(jp)) {
                    glossary.push(t);
                }
            }
            if !block.is_empty() {
                style = if style.is_empty() { block } else { format!("{style}\n{block}") };
            }
        }
        let system = prompt::system_prompt(&st("target_lang", "English"), &self.title, &glossary, &style, source);
        let prefs = self.s.get("provider_order").filter(|v| truthy(v)).map(|order| {
            let fallbacks = self.s.get("allow_fallbacks").is_none_or(truthy);
            json!({"order": order, "allow_fallbacks": fallbacks})
        });
        let temperature = self.s.get("temperature").and_then(Value::as_f64).unwrap_or(0.2);
        Ok(prompt::chat_body(
            &self.model,
            &system,
            &prompt::user_payload_with(&earlier, &items),
            int_of(self.s.get("max_tokens"), 8192),
            temperature,
            prefs,
        ))
    }

    /// queue.segments_by_key: the segments of these keys, with the lines a result may still reach (selected for
    /// translation, not internal, not your own or approved).
    fn segments_by_key(&self, keys: &[String]) -> Result<HashMap<String, Segment>, String> {
        let mut out: HashMap<String, Segment> = HashMap::new();
        for part in keys.chunks(500) {
            let marks = vec!["?"; part.len()].join(",");
            let sql = format!(
                "SELECT * FROM units WHERE segment IN ({marks}) AND selected=1 AND classification!='internal' ORDER BY ord"
            );
            let mut st = self.p.db.conn.prepare(&sql).map_err(e)?;
            let rows = st
                .query_map(rusqlite::params_from_iter(part.iter()), |r| {
                    Ok((segment_of(r)?, r.get::<_, String>("uid")?))
                })
                .map_err(e)?;
            for row in rows {
                let (seg, uid) = row.map_err(e)?;
                let status: Option<Option<String>> = {
                    use rusqlite::OptionalExtension;
                    self.p
                        .db
                        .conn
                        .query_row("SELECT status FROM translations WHERE uid=?", [&uid], |r| r.get(0))
                        .optional()
                        .map_err(e)?
                };
                let s = out.entry(seg.key.clone()).or_insert(seg);
                if !status.flatten().is_some_and(|st| locked(&st)) {
                    s.uids.push(uid);
                }
            }
        }
        Ok(out)
    }

    /// Validate a model answer for the segment keys and keep the good ones. → (good, bad keys, reason)
    fn accept(
        &mut self,
        keys: &[String],
        content: Option<&Value>,
        info: &Map<String, Value>,
        origin: &str,
        job_ref: &str,
    ) -> Result<(usize, Vec<String>, String), String> {
        let segs = self.segments_by_key(keys)?;
        let Some(arr) = prompt::parse_array(content, keys.len()) else {
            let mut reason = if content.is_none() {
                "content is null (reasoning-only response?)".to_string()
            } else {
                "malformed JSON or wrong item count".to_string()
            };
            if let Some(pv) = info.get("provider").filter(|v| truthy(v)) {
                let fin = info.get("finish_reason").map_or("None".to_string(), py_str);
                reason.push_str(&format!(" [served by {}; finish={fin}]", py_str(pv)));
            }
            return Ok((0, keys.to_vec(), reason));
        };
        let keep = self.p.keep_terms()?;
        let (mut good, mut bad, mut reasons) = (Vec::new(), Vec::new(), Vec::new());
        for (key, out) in keys.iter().zip(arr.iter()) {
            let Some(s) = segs.get(key) else { continue }; // its lines disappeared (scanned again)
            let m = mask(&s.source, &s.grammar, &s.policy, &keep);
            let mut v = validate_output(&s.source, &m, out.as_deref(), &s.policy, &s.grammar, &keep);
            if !v.ok
                && v.reason.starts_with("placeholder mismatch")
                && self.p.count("SELECT chat_attempts FROM segment_status WHERE segment=?", &[key])? >= 2
            {
                v = validate_output_lenient(&s.source, &m, out.as_deref(), &s.policy, &s.grammar, &keep);
            }
            if v.ok {
                good.push((s.clone(), v.text));
            } else {
                bad.push(key.clone());
                reasons.push(v.reason);
            }
        }
        let resolved = ["model", "provider"]
            .iter()
            .filter_map(|k| info.get(*k).filter(|v| truthy(v)).map(py_str))
            .collect::<Vec<_>>()
            .join(" via ");
        let by = if resolved.is_empty() { self.model.clone() } else { resolved };
        let from = Translation {
            text: None,
            status: String::new(),
            origin: Sql::Text(origin.into()),
            model: Sql::Text(by.clone()),
            prompt_version: Sql::Text(PROMPT_VERSION.into()),
            job_ref: Sql::Text(job_ref.into()),
        };
        let model = self.model.clone();
        self.p
            .db
            .tx(|c| {
                let mut remember = c.prepare(
                    "INSERT OR REPLACE INTO memory(key,segment,source,text,model,prompt_version,origin,created_at) \
                     VALUES(?,?,?,?,?,?,?,?)",
                )?;
                for (s, text) in &good {
                    remember.execute(params![
                        memory_key(&model, &s.key),
                        s.key,
                        s.source,
                        text,
                        by,
                        PROMPT_VERSION,
                        origin,
                        now()
                    ])?;
                    for uid in &s.uids {
                        set_translation(c, uid, Some(text), MACHINE, &from, "", false)?;
                    }
                }
                Ok(())
            })
            .map_err(e)?;
        reasons.sort();
        reasons.dedup();
        Ok((good.len(), bad, reasons.join("; ").chars().take(300).collect()))
    }

    /// Reuse validated translations from the translation memory (same model + prompt contract).
    fn apply_memory(&mut self, segs: Vec<Segment>) -> Result<Vec<Segment>, String> {
        let model = self.model.clone();
        let mut left = Vec::new();
        let mut hits = 0;
        self.p
            .db
            .tx(|c| {
                for s in segs {
                    use rusqlite::OptionalExtension;
                    let m: Option<(Option<String>, Sql)> = c
                        .query_row("SELECT text, model FROM memory WHERE key=?", [memory_key(&model, &s.key)], |r| {
                            Ok((r.get(0)?, r.get(1)?))
                        })
                        .optional()?;
                    match m {
                        Some((text, m_model)) => {
                            let from = Translation {
                                text: None,
                                status: String::new(),
                                origin: Sql::Text("memory".into()),
                                model: m_model,
                                prompt_version: Sql::Text(PROMPT_VERSION.into()),
                                job_ref: Sql::Text(String::new()),
                            };
                            for uid in &s.uids {
                                set_translation(
                                    c,
                                    uid,
                                    text.as_deref(),
                                    MACHINE,
                                    &from,
                                    "reused from translation memory",
                                    false,
                                )?;
                            }
                            hits += 1;
                        }
                        None => left.push(s),
                    }
                }
                Ok(())
            })
            .map_err(e)?;
        self.bump("memory_hits", hits);
        Ok(left)
    }

    fn batch_failed_keys(&self) -> Result<Vec<String>, String> {
        let mut st = self.p.db.conn.prepare("SELECT segment FROM segment_status WHERE batch_failed=1").map_err(e)?;
        let rows = st.query_map([], |r| r.get::<_, String>(0)).map_err(e)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(e)
    }

    fn log(&self, m: &str) {
        self.ctx.log(m);
    }

    /// queue.chat_translate: the segments in requests of up to 25 texts, `chat_workers` at a time; a request with
    /// wrong answers is split and sent again, a single text gets 3 tries.
    fn chat_translate(&mut self, segs: Vec<Segment>, label: &str) -> Result<Value, String> {
        if segs.is_empty() {
            return Ok(json!({"ok": 0, "failed": 0}));
        }
        self.p
            .db
            .tx(|c| {
                // every run gets its own 3 attempts per segment
                let mut reset = c.prepare("UPDATE segment_status SET chat_attempts=0 WHERE segment=?")?;
                for s in &segs {
                    reset.execute([&s.key])?;
                }
                Ok(())
            })
            .map_err(e)?;
        let items = int_of(self.s.get("chunk_items"), 40).min(25);
        let chars = int_of(self.s.get("chunk_chars"), 6000).min(4000);
        let mut queue: std::collections::VecDeque<Vec<Segment>> = self.chunk(&segs, items, chars).into();
        let mut total = queue.len() as i64;
        let mut done = 0i64;
        let mut spent: Option<f64> = None;
        let mut failed_keys: Vec<String> = Vec::new();
        let workers = int_of(self.s.get("chat_workers"), 4).max(1) as usize;
        let mut blocked: Option<ProviderError> = None;
        let lines = |chunk: &[Segment]| chunk.iter().map(|s| s.uids.len().max(1) as i64).sum::<i64>();
        let lines_total = lines(&segs);
        let mut lines_done = 0i64;
        let started = Instant::now();
        let mut last_note = Instant::now();
        let mut next_share = 0.1f64;
        self.log(&format!(
            "Sending {} lines ({} different texts) to {} in {} requests, {workers} at a time",
            n(lines_total),
            n(segs.len() as i64),
            self.model,
            n(total)
        ));
        let keep = self.p.keep_terms()?;
        let (tx, rx) = channel::<Reply>();
        let mut in_flight = 0usize;
        let mut busy: Vec<(String, i64)> = Vec::new();
        loop {
            while !queue.is_empty() && in_flight < workers && !self.ctx.cancelled() && blocked.is_none() {
                // the next chunk of a lane with nothing out right now: it then sees the English before it
                let Some(at) = queue.iter().position(|c| !busy.contains(&lane_of(c))) else { break };
                let chunk = queue.remove(at).expect("in range");
                busy.push(lane_of(&chunk));
                let body = self.build(&chunk, &keep)?;
                let client = self.client.clone();
                let tx = tx.clone();
                let cancel = self.ctx.cancel_flag();
                let ctx_log = self.ctx.logger();
                in_flight += 1;
                std::thread::spawn(move || {
                    let _ = tx.send(call(&client, &body, chunk, &cancel, &ctx_log));
                });
            }
            if in_flight == 0 {
                break;
            }
            let Ok(r) = rx.recv() else { break };
            in_flight -= 1;
            let lane = lane_of(&r.chunk);
            if let Some(i) = busy.iter().position(|l| *l == lane) {
                busy.swap_remove(i);
            }
            if let Some(b) = r.blocked {
                blocked.get_or_insert(b);
                continue;
            }
            let keys: Vec<String> = r.chunk.iter().map(|s| s.key.clone()).collect();
            let c = r.info.get("usage").and_then(|u| u.get("cost")).and_then(Value::as_f64);
            if let Some(c) = c {
                spent = Some(spent.unwrap_or(0.0) + c); // what OpenRouter charged for this reply
            }
            if r.err == "cancelled" {
                continue;
            }
            let (ok, bad, reason) = if r.content.is_none() && !r.err.is_empty() {
                (0, keys.clone(), r.err.clone())
            } else {
                let job = format!("chat:{}", r.info.get("model").map_or(String::new(), py_str));
                self.accept(&keys, r.content.as_ref(), &r.info, "chat", &job)?
            };
            self.bump("chat_ok", ok as i64);
            done += 1;
            let good: Vec<Segment> = r.chunk.iter().filter(|s| !bad.contains(&s.key)).cloned().collect();
            lines_done += lines(&good);
            let paid = say_cost(c);
            if bad.is_empty() {
                self.log(&format!(
                    "Request {done}/{total}: {} lines translated in {:.1} s{paid}",
                    lines(&r.chunk),
                    r.secs
                ));
            } else if bad.len() > 1 {
                self.log(&format!(
                    "Request {done}/{total}: {} of {} texts translated; the other {} go again in smaller requests ({})",
                    r.chunk.len() - bad.len(),
                    r.chunk.len(),
                    bad.len(),
                    reason.chars().take(120).collect::<String>()
                ));
            }
            if !bad.is_empty() {
                self.p
                    .db
                    .tx(|c| {
                        let mut count = c.prepare(
                            "INSERT INTO segment_status(segment,chat_attempts,last_error,updated_at) VALUES(?,1,?,?) \
                             ON CONFLICT(segment) DO UPDATE SET chat_attempts=chat_attempts+1, \
                             last_error=excluded.last_error, updated_at=excluded.updated_at",
                        )?;
                        for k in &bad {
                            count.execute(params![k, reason, now()])?;
                        }
                        Ok(())
                    })
                    .map_err(e)?;
                let bad_segs: Vec<Segment> = r.chunk.iter().filter(|s| bad.contains(&s.key)).cloned().collect();
                if bad_segs.len() > 1 {
                    let mid = bad_segs.len() / 2; // split and retry smaller chunks
                    queue.push_front(bad_segs[mid..].to_vec());
                    queue.push_front(bad_segs[..mid].to_vec());
                    total += 2;
                } else {
                    let attempts = self
                        .p
                        .count("SELECT chat_attempts FROM segment_status WHERE segment=?", &[&bad_segs[0].key])?;
                    if attempts < 3 && !self.ctx.cancelled() {
                        queue.push_back(bad_segs.clone());
                        total += 1;
                        self.log(&format!(
                            "Request {done}/{total}: one text didn't pass the check (try {attempts} of 3), sending it \
                             again: {}",
                            reason.chars().take(120).collect::<String>()
                        ));
                    } else {
                        failed_keys.push(bad_segs[0].key.clone());
                        lines_done += lines(&bad_segs);
                        self.bump("chat_failed", 1);
                        let src: String = bad_segs[0].source.chars().take(60).collect();
                        self.log(&format!(
                            "Gave up on one text after 3 tries, it stays Japanese for now ({}): {reason}",
                            repr(&src)
                        ));
                    }
                }
            }
            let elapsed = started.elapsed().as_secs_f64();
            let left = time_left(elapsed, lines_done, lines_total);
            self.ctx.progress(label, done, total, spent, Some(lines_done), Some(lines_total), left);
            let share = lines_done as f64 / lines_total as f64;
            if lines_total > 0 && (share >= next_share || last_note.elapsed().as_secs_f64() >= 60.0) {
                while next_share <= share {
                    next_share += 0.1;
                }
                last_note = Instant::now();
                let mut m = format!(
                    "So far: {} of {} lines ({}%)",
                    n(lines_done),
                    n(lines_total),
                    100 * lines_done / lines_total
                );
                if let Some(l) = left {
                    m.push_str(&format!(" · {} left", say_time(l)));
                }
                if spent.is_some() {
                    m.push_str(&format!(" · {} spent", say_cost(spent).chars().skip(3).collect::<String>()));
                }
                self.log(&m);
            }
        }
        if let Some(b) = blocked {
            self.log(&format!("Stopped: OpenRouter refuses every request ({b})"));
            return Err(format!(
                "OpenRouter stopped the translation, nothing more was sent. {b} Lines already translated are kept."
            ));
        }
        let took = say_time(started.elapsed().as_secs_f64()).replace("about ", "");
        if self.ctx.cancelled() {
            self.log(&format!(
                "Stopped after {took}: {} of {} lines done{} spent. What was translated is kept.",
                n(lines_done),
                n(lines_total),
                say_cost(spent)
            ));
        } else {
            let gave_up: Vec<Segment> = segs.iter().filter(|s| failed_keys.contains(&s.key)).cloned().collect();
            let mut m = format!("Translated {} lines in {took}", n(lines_done - lines(&gave_up)));
            if !failed_keys.is_empty() {
                m.push_str(&format!(", {} texts could not be translated", failed_keys.len()));
            }
            if spent.is_some() {
                m.push_str(&format!("{} spent", say_cost(spent)));
            }
            self.log(&m);
        }
        Ok(json!({"ok": self.stat("chat_ok"), "failed": failed_keys.len(), "failed_keys": failed_keys}))
    }

    /// Chat-retry only segments whose Batch row was invalid/missing (and are still untranslated).
    fn retry_failed(&mut self) -> Result<Value, String> {
        let failed = self.batch_failed_keys()?;
        let active = self.active_segment_keys()?;
        let segs: Vec<Segment> = untranslated_segments(self.p, false)?
            .into_iter()
            .filter(|s| failed.contains(&s.key) && !active.contains(&s.key))
            .collect();
        if !segs.is_empty() {
            self.log(&format!(
                "Sending {} texts again one by one: Batch answered them with mistakes or not at all",
                n(segs.len() as i64)
            ));
        }
        self.chat_translate(segs, "retry")
    }
}

/// One request with up to 3 tries (a retryable error waits a little first). An account OpenRouter refuses stops
/// every request.
fn call(
    client: &Client,
    body: &Value,
    chunk: Vec<Segment>,
    cancel: &std::sync::Arc<std::sync::atomic::AtomicBool>,
    log: &crate::tasks::Logger,
) -> Reply {
    use std::sync::atomic::Ordering;
    let t0 = Instant::now();
    let mut last = String::new();
    let cancelled =
        |chunk| Reply { chunk, content: None, info: Map::new(), err: "cancelled".into(), secs: 0.0, blocked: None };
    for attempt in 0..3u32 {
        if cancel.load(Ordering::SeqCst) {
            return cancelled(chunk);
        }
        match client.chat(body) {
            Ok(resp) => {
                let (content, info) = prompt::content_of(&resp);
                return Reply {
                    chunk,
                    content,
                    info,
                    err: String::new(),
                    secs: t0.elapsed().as_secs_f64(),
                    blocked: None,
                };
            }
            Err(exc) => {
                last = exc.message.clone();
                if exc.account_blocked() {
                    return Reply { blocked: Some(exc), ..cancelled(chunk) };
                }
                if !exc.retryable {
                    break;
                }
                if attempt < 2 {
                    log.log(&format!(
                        "A request failed ({}); trying it again",
                        last.chars().take(120).collect::<String>()
                    ));
                }
                let end = Instant::now() + std::time::Duration::from_secs_f64(prompt::backoff(attempt));
                while Instant::now() < end && !cancel.load(Ordering::SeqCst) {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
            }
        }
    }
    Reply { chunk, content: None, info: Map::new(), err: last, secs: t0.elapsed().as_secs_f64(), blocked: None }
}

/// Python's `str()` of a JSON value, for messages.
fn py_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => "None".into(),
        other => other.to_string(),
    }
}

/// project.clear_cache("machine"): the AI's and imported translations are dropped, and the translation memory.
/// → how many translations.
pub fn clear_machine(p: &Project) -> Result<i64, String> {
    let (n, mem) =
        p.db.tx(|c| {
            let uids: Vec<String> = {
                let mut st = c.prepare("SELECT uid FROM translations WHERE status IN (?,?)")?;
                st.query_map(["machine", "imported"], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?
            };
            for uid in &uids {
                crate::project::clear_translation(c, uid, "cache cleared (machine)")?;
            }
            let mem = c.execute("DELETE FROM memory", [])?;
            Ok((uids.len() as i64, mem as i64))
        })
        .map_err(e)?;
    let out = if n > 0 { format!("{{'translations': {n}, 'memory': {mem}}}") } else { format!("{{'memory': {mem}}}") };
    p.log("cache", &format!("cleared machine: {out}"))?;
    Ok(n)
}

/// Batch job states a run checks with OpenRouter first (queue.REFRESH_STATES).
const REFRESH_STATES: &str =
    "'submitted', 'in_progress', 'validating', 'finalizing', 'completed', 'submitting', 'unknown'";
/// provider.TERMINAL
const TERMINAL: &[&str] = &["completed", "failed", "expired", "cancelled", "canceled"];

fn pyjson_ascii(v: &Value) -> String {
    crate::pyjson::dumps(v, true)
}

fn rows(p: &Project, sql: &str, args: &[&dyn rusqlite::ToSql]) -> Result<Vec<Map<String, Value>>, String> {
    p.db.rows(sql, args).map_err(e)
}

impl Queue<'_> {
    fn jobs(&self, states: &str) -> Result<Vec<Map<String, Value>>, String> {
        rows(self.p, &format!("SELECT * FROM batch_jobs WHERE state IN ({states}) ORDER BY local_id"), &[])
    }

    fn job_tag(&self, local_id: i64) -> String {
        format!("{}#{local_id}", self.p.id)
    }

    /// Segment keys of requests still out in a Batch job.
    fn active_segment_keys(&self) -> Result<Vec<String>, String> {
        let found = rows(
            self.p,
            &format!(
                "SELECT r.segments FROM batch_requests r JOIN batch_jobs j ON j.local_id=r.local_job \
                 WHERE j.state IN ({ACTIVE_STATES}) AND r.state='pending'"
            ),
            &[],
        )?;
        let mut out = Vec::new();
        for r in found {
            if let Some(Value::String(s)) = r.get("segments")
                && let Ok(Value::Array(keys)) = serde_json::from_str::<Value>(s)
            {
                out.extend(keys.into_iter().filter_map(|k| k.as_str().map(String::from)));
            }
        }
        Ok(out)
    }

    fn batch_usable(&self) -> Result<bool, String> {
        let r = rows(
            self.p,
            "SELECT ok, requested_model FROM probes WHERE kind='batch' AND ok IS NOT NULL ORDER BY at DESC, id DESC LIMIT 1",
            &[],
        )?;
        Ok(r.first().is_some_and(|r| {
            r.get("ok").and_then(Value::as_i64) == Some(1)
                && r.get("requested_model").and_then(Value::as_str) == Some(&format!("{}:batch", self.model))
        }))
    }

    fn mark_batch_failed_for_job(&self, local_id: i64) -> Result<(), String> {
        self.p
            .db
            .tx(|c| {
                let segs: Vec<String> = {
                    let mut st = c.prepare(
                        "SELECT segments FROM batch_requests WHERE local_job=? AND state IN ('missing','invalid')",
                    )?;
                    st.query_map([local_id], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<_>>()?
                };
                let mut mark = c.prepare(
                    "INSERT INTO segment_status(segment,batch_failed,updated_at) VALUES(?,1,?) \
                     ON CONFLICT(segment) DO UPDATE SET batch_failed=1, updated_at=excluded.updated_at",
                )?;
                for s in segs {
                    let keys: Vec<String> = serde_json::from_str(&s).unwrap_or_default();
                    for k in keys {
                        mark.execute(params![k, now()])?;
                    }
                }
                Ok(())
            })
            .map_err(e)
    }

    fn exec(&self, sql: &str, args: &[&dyn rusqlite::ToSql]) -> Result<(), String> {
        self.p.db.conn.execute(sql, args).map(|_| ()).map_err(e)
    }

    /// Query every saved job that is not final before doing anything else.
    fn refresh_jobs(&mut self) -> Result<Value, String> {
        let (mut checked, mut imported, mut running, mut unknown) = (0, 0, 0, 0);
        for mut job in self.jobs(REFRESH_STATES)? {
            if self.ctx.cancelled() {
                break;
            }
            let local_id = job.get("local_id").and_then(Value::as_i64).unwrap_or(0);
            if job.get("remote_id").is_none_or(|v| !truthy(v)) {
                if self.reconcile_submitting(&job)? {
                    job = rows(self.p, "SELECT * FROM batch_jobs WHERE local_id=?", &[&local_id])?.remove(0);
                } else {
                    unknown += 1;
                    continue;
                }
            }
            checked += 1;
            let rid = job.get("remote_id").and_then(Value::as_str).unwrap_or("").to_string();
            let remote = match self.client.get_batch(&rid) {
                Ok(r) => r,
                Err(exc) => {
                    let hint = if exc.status == Some(404) {
                        " (a new job can be invisible for a short while; it stays recorded and is re-checked, never \
                         resubmitted)"
                    } else {
                        ""
                    };
                    self.log(&format!("job #{local_id} {rid}: status check failed: {exc}{hint}"));
                    continue;
                }
            };
            let status = remote.get("status").and_then(Value::as_str).unwrap_or("unknown").to_string();
            let cost = remote.get("usage").and_then(|u| u.get("cost")).cloned().unwrap_or(Value::Null);
            let counts = pyjson_ascii(remote.get("request_counts").unwrap_or(&Value::Null));
            let model = remote.get("model").cloned().unwrap_or(Value::Null);
            self.exec(
                "UPDATE batch_jobs SET remote_status=?, resolved_model=COALESCE(?, resolved_model), updated_at=?, \
                 counts=?, cost=COALESCE(?, cost) WHERE local_id=?",
                &[&status, &sql_of(&model), &now(), &counts, &sql_of(&cost), &local_id],
            )?;
            if status == "completed" {
                self.import_job(&job, &remote)?;
                imported += 1;
            } else if TERMINAL.contains(&status.as_str()) {
                let err: String = pyjson_ascii(remote.get("error").unwrap_or(&Value::Null)).chars().take(500).collect();
                self.exec(
                    "UPDATE batch_jobs SET state=?, finalized_at=?, error=? WHERE local_id=?",
                    &[&status, &now(), &err, &local_id],
                )?;
                self.exec(
                    "UPDATE batch_requests SET state='missing', updated_at=? WHERE local_job=? AND state='pending'",
                    &[&now(), &local_id],
                )?;
                self.mark_batch_failed_for_job(local_id)?;
                self.log(&format!("job #{local_id} {rid} ended as {status}; its rows will be retried by chat"));
            } else {
                self.exec("UPDATE batch_jobs SET state='in_progress' WHERE local_id=?", &[&local_id])?;
                running += 1;
                let counts = crate::pystr::repr_value(remote.get("request_counts").unwrap_or(&Value::Null));
                self.log(&format!("job #{local_id} {rid}: {status} {counts}"));
            }
        }
        Ok(json!({"checked": checked, "imported": imported, "still_running": running, "unknown": unknown}))
    }

    /// A crash between POST and saving its id leaves 'submitting'. Look for the remote job before any resubmission.
    fn reconcile_submitting(&self, job: &Map<String, Value>) -> Result<bool, String> {
        let local_id = job.get("local_id").and_then(Value::as_i64).unwrap_or(0);
        let remote_jobs = match self.client.list_batches(100) {
            Ok(r) => r,
            Err(exc) => {
                self.log(&format!(
                    "job #{local_id}: submission outcome unknown and batch listing failed ({exc}); its rows stay \
                     blocked until reconciled or released"
                ));
                self.exec("UPDATE batch_jobs SET state='unknown' WHERE local_id=?", &[&local_id])?;
                return Ok(false);
            }
        };
        let tag = self.job_tag(local_id);
        let mhash = job.get("manifest_hash").cloned().unwrap_or(Value::Null);
        for rj in remote_jobs {
            let meta = rj.get("metadata").filter(|m| truthy(m)).cloned().unwrap_or(json!({}));
            if meta.get("gametl_job").and_then(Value::as_str) == Some(tag.as_str())
                || meta.get("manifest_hash").is_some_and(|h| *h == mhash)
            {
                let rid = rj.get("id").and_then(Value::as_str).unwrap_or("").to_string();
                self.exec(
                    "UPDATE batch_jobs SET remote_id=?, state='submitted', submitted_at=? WHERE local_id=?",
                    &[&rid, &now(), &local_id],
                )?;
                self.log(&format!("job #{local_id}: found the earlier submission remotely ({rid}); not resubmitting"));
                return Ok(true);
            }
        }
        self.exec("UPDATE batch_jobs SET state='unknown' WHERE local_id=?", &[&local_id])?;
        self.log(&format!(
            "job #{local_id}: submission outcome unknown (not in the provider's batch list). Its rows stay blocked; \
             release it explicitly after checking the OpenRouter dashboard."
        ));
        Ok(false)
    }

    fn import_job(&mut self, job: &Map<String, Value>, remote: &Value) -> Result<(), String> {
        let local_id = job.get("local_id").and_then(Value::as_i64).unwrap_or(0);
        let rid = job.get("remote_id").and_then(Value::as_str).unwrap_or("").to_string();
        let results: Vec<Value> = match remote.get("results") {
            Some(Value::Array(a)) => a.clone(),
            Some(Value::Object(m)) => m.values().cloned().collect(),
            _ => Vec::new(),
        };
        let reqs = rows(self.p, "SELECT * FROM batch_requests WHERE local_job=?", &[&local_id])?;
        let mut by_id: HashMap<String, Map<String, Value>> = HashMap::new();
        let mut order: Vec<String> = Vec::new();
        for r in reqs {
            let cid = r.get("custom_id").and_then(Value::as_str).unwrap_or("").to_string();
            order.push(cid.clone());
            by_id.insert(cid, r);
        }
        let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
        let (mut ok_rows, mut bad_rows) = (0i64, 0i64);
        for row in &results {
            let Some(cid) = row.get("custom_id").and_then(Value::as_str) else { continue };
            let Some(req) = by_id.get(cid) else { continue };
            seen.insert(cid.to_string());
            if req.get("state").and_then(Value::as_str) != Some("pending") {
                continue; // already imported (idempotent re-import)
            }
            let keys: Vec<String> =
                serde_json::from_str(req.get("segments").and_then(Value::as_str).unwrap_or("[]")).unwrap_or_default();
            let (content, info) = prompt::content_of(row);
            let status_code = info.get("status_code").and_then(Value::as_i64).unwrap_or(0);
            let row_error = row.get("error").filter(|v| truthy(v));
            let (_, bad, reason) = if row_error.is_some() || status_code >= 400 {
                let err = crate::pystr::str_value(row.get("error").unwrap_or(&Value::Null));
                (0, keys.clone(), format!("row error: {}", err.chars().take(200).collect::<String>()))
            } else {
                self.accept(&keys, content.as_ref(), &info, "batch", &format!("batch:{rid}:{cid}"))?
            };
            let state = if bad.is_empty() { "valid" } else { "invalid" };
            let err: Option<&str> = if bad.is_empty() { None } else { Some(&reason) };
            self.exec(
                "UPDATE batch_requests SET state=?, error=?, updated_at=? WHERE custom_id=?",
                &[&state, &err, &now(), &cid],
            )?;
            if bad.is_empty() {
                ok_rows += 1;
            } else {
                bad_rows += 1;
                self.p
                    .db
                    .tx(|c| {
                        let mut mark = c.prepare(
                            "INSERT INTO segment_status(segment,batch_failed,last_error,updated_at) VALUES(?,1,?,?) \
                             ON CONFLICT(segment) DO UPDATE SET batch_failed=1, last_error=excluded.last_error, \
                             updated_at=excluded.updated_at",
                        )?;
                        for k in &bad {
                            mark.execute(params![k, reason, now()])?;
                        }
                        Ok(())
                    })
                    .map_err(e)?;
            }
        }
        let mut missing = 0;
        for cid in &order {
            if !seen.contains(cid) {
                missing += 1;
                if by_id[cid].get("state").and_then(Value::as_str) == Some("pending") {
                    self.exec(
                        "UPDATE batch_requests SET state='missing', updated_at=? WHERE custom_id=?",
                        &[&now(), cid],
                    )?;
                }
            }
        }
        self.mark_batch_failed_for_job(local_id)?;
        self.exec(
            "UPDATE batch_jobs SET state='imported', imported_at=?, finalized_at=? WHERE local_id=?",
            &[&now(), &now(), &local_id],
        )?;
        self.bump("batch_imported_rows", ok_rows);
        self.bump("batch_invalid_rows", bad_rows);
        self.log(&format!(
            "job #{local_id} {rid}: imported {ok_rows} valid rows, {bad_rows} invalid, {missing} missing"
        ));
        Ok(())
    }

    /// Every request (custom_id → segment keys and full body) is saved before the POST; a POST whose outcome is
    /// unknown leaves the job 'submitting' for the next run to reconcile, never to send again.
    fn submit_batches(&mut self, segs: &[Segment], scope_label: &str) -> Result<Vec<i64>, String> {
        if segs.is_empty() {
            return Ok(Vec::new());
        }
        let batch_model = format!("{}:batch", self.model);
        let chunks = self.chunk(segs, int_of(self.s.get("chunk_items"), 40), int_of(self.s.get("chunk_chars"), 6000));
        let max_req = int_of(self.s.get("batch_max_requests"), 250).max(1) as usize;
        let keep = self.p.keep_terms()?;
        let mut created = Vec::new();
        for group in chunks.chunks(max_req) {
            if self.ctx.cancelled() {
                break;
            }
            let model = std::mem::replace(&mut self.model, batch_model.clone());
            let bodies: Result<Vec<Value>, String> = group.iter().map(|ch| self.build(ch, &keep)).collect();
            self.model = model;
            let bodies = bodies?;
            let mut manifest: Vec<Value> =
                group.iter().map(|ch| Value::from(ch.iter().map(|s| s.key.clone()).collect::<Vec<_>>())).collect();
            manifest.push(Value::from(bodies.clone()));
            let mhash = crate::store::sha256_hex(crate::pyjson::dumps_sorted(&Value::from(manifest), false).as_bytes());
            let prior: Vec<Value> = rows(
                self.p,
                "SELECT remote_id FROM batch_jobs WHERE scope=? AND remote_id IS NOT NULL",
                &[&scope_label],
            )?
            .into_iter()
            .filter_map(|r| r.get("remote_id").cloned())
            .collect();
            let pid: String = self.p.id.chars().take(24).collect();
            let local_id = self
                .p
                .db
                .tx(|c| {
                    c.execute(
                        "INSERT INTO batch_jobs(scope,purpose,state,requested_model,prompt_version,manifest_hash,\
                         request_count,created_at,updated_at) VALUES(?,?,?,?,?,?,?,?,?)",
                        params![
                            scope_label,
                            "translate",
                            "prepared",
                            batch_model,
                            PROMPT_VERSION,
                            mhash,
                            group.len() as i64,
                            now(),
                            now()
                        ],
                    )?;
                    let local_id = c.last_insert_rowid();
                    let mut add = c.prepare(
                        "INSERT INTO batch_requests(custom_id,local_job,segments,body,state,updated_at) \
                         VALUES(?,?,?,?,?,?)",
                    )?;
                    for (n, (ch, body)) in group.iter().zip(&bodies).enumerate() {
                        let keys = Value::from(ch.iter().map(|s| s.key.clone()).collect::<Vec<_>>());
                        add.execute(params![
                            format!("{pid}-j{local_id}-r{n:04}"),
                            local_id,
                            pyjson_ascii(&keys),
                            crate::pyjson::dumps(body, false),
                            "pending",
                            now()
                        ])?;
                    }
                    Ok(local_id)
                })
                .map_err(e)?;
            let last5: Vec<Value> = prior.iter().rev().take(5).rev().cloned().collect();
            self.log(&format!(
                "POST /batches scope={scope_label} manifest={} requests={} segments={} prior_ids={}",
                &mhash[..16],
                group.len(),
                group.iter().map(Vec::len).sum::<usize>(),
                crate::pystr::repr_value(&Value::from(last5))
            ));
            self.exec("UPDATE batch_jobs SET state='submitting', updated_at=? WHERE local_id=?", &[&now(), &local_id])?;
            let reqs: Vec<Value> = rows(
                self.p,
                "SELECT custom_id, body FROM batch_requests WHERE local_job=? ORDER BY custom_id",
                &[&local_id],
            )?
            .into_iter()
            .map(|r| {
                let body: Value = serde_json::from_str(r.get("body").and_then(Value::as_str).unwrap_or("null"))
                    .unwrap_or(Value::Null);
                json!({"custom_id": r.get("custom_id").cloned().unwrap_or(Value::Null), "body": body})
            })
            .collect();
            let meta = json!({"gametl_job": self.job_tag(local_id), "manifest_hash": mhash});
            let resp = match self.client.create_batch(&batch_model, &reqs, Some(meta)) {
                Ok(r) => r,
                Err(exc) => {
                    if exc.definitive {
                        let msg: String = exc.message.chars().take(500).collect();
                        self.exec(
                            "UPDATE batch_jobs SET state='failed', error=? WHERE local_id=?",
                            &[&msg, &local_id],
                        )?;
                        self.exec("UPDATE batch_requests SET state='missing' WHERE local_job=?", &[&local_id])?;
                        self.mark_batch_failed_for_job(local_id)?;
                        self.log(&format!("batch submit rejected (no job created): {exc}"));
                        return Err(exc.message);
                    }
                    self.log(&format!(
                        "batch submit outcome unknown ({exc}); job #{local_id} stays 'submitting' and will be reconciled \
                         on resume"
                    ));
                    return Err(exc.message);
                }
            };
            let rid = resp.get("id").and_then(Value::as_str).unwrap_or("").to_string();
            self.exec(
                "UPDATE batch_jobs SET remote_id=?, state='submitted', remote_status=?, resolved_model=?, submitted_at=?, \
                 updated_at=? WHERE local_id=?",
                &[&rid, &sql_of(resp.get("status").unwrap_or(&Value::Null)), &sql_of(resp.get("model").unwrap_or(&Value::Null)),
                  &now(), &now(), &local_id],
            )?;
            self.bump("batch_submitted", 1);
            created.push(local_id);
            let shown = resp.get("model").filter(|m| truthy(m)).map_or(batch_model.clone(), py_str);
            self.log(&format!("submitted job #{local_id} → {rid} ({shown})"));
        }
        Ok(created)
    }

    fn wait_for_jobs(&mut self) -> Result<(), String> {
        let interval = self.s.get("poll_interval").and_then(Value::as_f64).filter(|v| *v > 0.0).unwrap_or(30.0);
        while !self.ctx.cancelled() {
            self.refresh_jobs()?;
            let running = self.jobs("'submitted', 'in_progress', 'validating', 'finalizing'")?;
            if running.is_empty() {
                return Ok(());
            }
            self.ctx.progress("batch", 0, running.len() as i64, None, None, None, None);
            self.ctx.sleep(interval);
        }
        Ok(())
    }

    /// queue.run(mode, wait=True): Batch jobs from earlier runs first, then the lines still to translate by Batch
    /// ("batch", or "auto" when the last Batch probe of this model worked) or by normal requests.
    pub fn run(&mut self, mode: &str) -> Result<Value, String> {
        self.log("Checking for Batch jobs from an earlier run before sending anything new…");
        let refreshed = self.refresh_jobs()?;
        let all = segments_within(self.p, &self.scopes, self.max_units)?;
        if self.notes.is_none() && all.len() >= 30 && !self.ctx.cancelled() {
            // one small request, once per game: the translator then knows who is who
            self.log("Reading the story first, so names, pronouns and tone stay the same throughout…");
            let source = self.s.get("source_lang").filter(|v| truthy(v)).and_then(Value::as_str).unwrap_or("Japanese");
            let target = self.s.get("target_lang").and_then(Value::as_str).unwrap_or("English");
            match crate::translation::storynotes::make(self.p, &self.client, &self.model, source, target, &self.title) {
                Ok(notes) => {
                    let who = notes["characters"].as_array().map_or(0, Vec::len);
                    self.log(&format!("Story notes ready: {who} characters. The translation will follow them."));
                    self.notes = Some(notes);
                }
                Err(why) => self.log(&format!("Couldn't write story notes ({why}); translating without them.")),
            }
        }
        let active = self.active_segment_keys()?;
        let (blocked, segs): (Vec<Segment>, Vec<Segment>) = all.into_iter().partition(|s| active.contains(&s.key));
        let hits = self.stat("memory_hits");
        let found = segs.len();
        let segs = self.apply_memory(segs)?;
        let mut m = format!("{} different texts need English", n((found + blocked.len()) as i64));
        if self.stat("memory_hits") > hits {
            m.push_str(&format!("; {} reused from earlier translations", n(self.stat("memory_hits") - hits)));
        }
        if !blocked.is_empty() {
            m.push_str(&format!("; {} are still waiting in a Batch job", n(blocked.len() as i64)));
        }
        m.push_str(&format!("; {} to send", n(segs.len() as i64)));
        self.log(&m);
        let failed_before = self.batch_failed_keys()?;
        let usable = self.batch_usable()?;
        let use_batch = mode == "batch" || (mode == "auto" && usable);
        if mode == "batch" && !usable {
            return Err(
                "Batch mode requested but the last Batch probe did not succeed for this model; run Probe first".into(),
            );
        }
        let mut submitted = Vec::new();
        let mut chat = json!({});
        if use_batch {
            let (retry, fresh): (Vec<Segment>, Vec<Segment>) =
                segs.into_iter().partition(|s| failed_before.contains(&s.key));
            if !fresh.is_empty() {
                let mut label = self.scopes.clone();
                label.sort();
                let label = if label.is_empty() { "all".to_string() } else { label.join(",") };
                submitted = self.submit_batches(&fresh, &label)?;
            }
            if !retry.is_empty() {
                chat = self.chat_translate(retry, "retry")?;
            }
        } else {
            let mut m = "Using normal requests (answers come back right away)".to_string();
            if mode != "chat" {
                m.push_str(&format!("; Batch isn't usable for {} yet", self.model));
            }
            self.log(&m);
            chat = self.chat_translate(segs, "chat")?;
        }
        if self.wait && !self.ctx.cancelled() {
            self.wait_for_jobs()?;
            chat = self.retry_failed()?;
        }
        if let Some(o) = chat.as_object_mut() {
            o.remove("failed_keys");
        }
        Ok(json!({"refreshed": refreshed, "blocked_in_active_jobs": blocked.len(), "submitted_jobs": submitted,
                  "chat": chat, "stats": self.stats,
                  "remaining": segments_within(self.p, &self.scopes, None)?.len()}))
    }

    /// overview.resume: Batch jobs checked, then texts Batch answered wrongly sent again by normal requests.
    pub fn resume(&mut self) -> Result<Value, String> {
        self.refresh_jobs()?;
        self.retry_failed()
    }
}

/// A JSON value as an SQLite parameter (None → NULL, numbers as numbers, texts as texts).
fn sql_of(v: &Value) -> Sql {
    match v {
        Value::Null => Sql::Null,
        Value::Bool(b) => Sql::Integer(*b as i64),
        Value::Number(x) => x.as_i64().map(Sql::Integer).unwrap_or_else(|| Sql::Real(x.as_f64().unwrap_or(0.0))),
        Value::String(s) => Sql::Text(s.clone()),
        other => Sql::Text(other.to_string()),
    }
}

/// queue.PROBE_SAMPLES: a menu word and a message with codes.
const PROBE_SAMPLES: &[&str] = &["セーブ", "\\C[4]ユーキ\\C[0]%1"];

/// Python's `type(content).__name__` for a message content.
fn type_name(v: Option<&Value>) -> &'static str {
    match v {
        None | Some(Value::Null) => "NoneType",
        Some(Value::String(_)) => "str",
        Some(Value::Bool(_)) => "bool",
        Some(Value::Number(x)) if x.is_f64() => "float",
        Some(Value::Number(_)) => "int",
        Some(Value::Array(_)) => "list",
        Some(Value::Object(_)) => "dict",
    }
}

fn preview(v: Option<&Value>) -> String {
    v.and_then(Value::as_str).unwrap_or("").chars().take(200).collect()
}

/// queue.run_probe: the catalog (prices), one normal request and one real one-request Batch job, all recorded in
/// the project; an earlier probe job still running is checked again instead of a new one.
pub fn run_probe(
    lib: &Library,
    p: &Project,
    client: &Client,
    ctx: &TaskCtx,
    batch: bool,
    batch_timeout: f64,
    poll: f64,
) -> Result<Value, String> {
    let s = queue_settings(lib, p)?;
    let model = s.get("model").and_then(Value::as_str).unwrap_or(crate::settings::DEFAULT_MODEL).to_string();
    let mut out = Map::new();
    out.insert("model".into(), Value::from(model.as_str()));
    let bmodel = format!("{model}:batch");
    match client.models() {
        Ok(catalog) => {
            let find = |id: &str| catalog.iter().find(|m| m.get("id").and_then(Value::as_str) == Some(id));
            out.insert("catalog_has_model".into(), Value::Bool(find(&model).is_some()));
            out.insert("catalog_has_batch".into(), Value::Bool(find(&bmodel).is_some()));
            let mut pricing = Map::new();
            for k in [&model, &bmodel] {
                if let Some(m) = find(k) {
                    pricing.insert(k.clone(), m.get("pricing").cloned().unwrap_or(Value::Null));
                }
            }
            p.set_meta("pricing", &Value::Object(pricing.clone()))?;
            out.insert("pricing".into(), Value::Object(pricing));
        }
        Err(exc) => {
            out.insert("catalog_error".into(), Value::from(exc.message));
        }
    }
    let items: Vec<_> =
        PROBE_SAMPLES.iter().map(|t| mask(t, "rpgmaker", crate::text::masking::PRESERVE, &[])).collect();
    let system = prompt::system_prompt("English", "probe", &[], "", "Japanese");
    let user = prompt::user_payload(
        &items
            .iter()
            .zip(["terms.commands", "message"])
            .map(|(m, k)| Item { text: &m.text, kind: k, speaker: "", context: "", codes: Vec::new() })
            .collect::<Vec<_>>(),
    );
    let body = prompt::chat_body(&model, &system, &user, 300, 0.2, None);
    let check = |content: Option<&Value>| -> (Option<Vec<Option<String>>>, Vec<Value>) {
        let arr = prompt::parse_array(content, PROBE_SAMPLES.len());
        let verdicts = PROBE_SAMPLES
            .iter()
            .zip(&items)
            .enumerate()
            .map(|(i, (src, m))| match &arr {
                Some(a) => {
                    let v = validate_output(src, m, a[i].as_deref(), crate::text::masking::PRESERVE, "rpgmaker", &[]);
                    json!({"ok": v.ok, "text": v.text, "reason": v.reason})
                }
                None => Value::Null,
            })
            .collect();
        (arr, verdicts)
    };
    let db = |sql: &str, args: &[&dyn rusqlite::ToSql]| -> Result<i64, String> {
        p.db.conn.execute(sql, args).map_err(e)?;
        Ok(p.db.conn.last_insert_rowid())
    };
    match client.chat(&body) {
        Ok(resp) => {
            let (content, info) = prompt::content_of(&resp);
            let (arr, verdicts) = check(content.as_ref());
            let ok = arr.is_some() && verdicts.iter().all(|v| v.get("ok") == Some(&Value::Bool(true)));
            let detail = json!({"content_type": type_name(content.as_ref()), "content_preview": preview(content.as_ref()),
                                "info": info, "verdicts": verdicts});
            let mut chat = json!({"ok": ok, "resolved_model": info.get("model"), "provider": info.get("provider")});
            merge_keys(&mut chat, &detail);
            out.insert("chat".into(), chat);
            db(
                "INSERT INTO probes(at,kind,requested_model,resolved_model,provider,ok,detail) VALUES(?,?,?,?,?,?,?)",
                &[
                    &now(),
                    &"chat",
                    &model,
                    &sql_of(info.get("model").unwrap_or(&Value::Null)),
                    &sql_of(info.get("provider").unwrap_or(&Value::Null)),
                    &(ok as i64),
                    &crate::pyjson::dumps(&detail, false),
                ],
            )?;
            let s = |k: &str| crate::pystr::str_value(info.get(k).unwrap_or(&Value::Null));
            ctx.log(&format!(
                "chat probe: {} model={} provider={} reasoning_tokens={} content={}",
                if ok { "OK" } else { "FAILED" },
                s("model"),
                s("provider"),
                s("reasoning_tokens"),
                type_name(content.as_ref())
            ));
        }
        Err(exc) => {
            out.insert("chat".into(), json!({"ok": false, "error": exc.message}));
            db(
                "INSERT INTO probes(at,kind,requested_model,ok,detail) VALUES(?,?,?,?,?)",
                &[&now(), &"chat", &model, &0i64, &pyjson_ascii(&json!({"error": exc.message}))],
            )?;
            ctx.log(&format!("chat probe failed: {exc}"));
        }
    }
    if !batch {
        return Ok(Value::Object(out));
    }
    let pending = rows(
        p,
        "SELECT * FROM probes WHERE kind='batch' AND ok IS NULL AND remote_id IS NOT NULL AND requested_model=? \
         ORDER BY id DESC LIMIT 1",
        &[&bmodel],
    )?;
    let mut attempt = || -> Result<(), crate::translation::provider::ProviderError> {
        let (probe_id, bid) = match pending.first() {
            Some(r) => {
                let bid = r.get("remote_id").and_then(Value::as_str).unwrap_or("").to_string();
                ctx.log(&format!("batch probe: re-checking earlier probe job {bid} instead of submitting a new one"));
                (r.get("id").and_then(Value::as_i64).unwrap_or(0), bid)
            }
            None => {
                let mut bbody = body.clone();
                bbody["model"] = Value::from(bmodel.as_str());
                let resp = client.create_batch(
                    &bmodel,
                    &[json!({"custom_id": "gametl-probe-1", "body": bbody})],
                    Some(json!({"gametl_job": "probe"})),
                )?;
                let bid = resp.get("id").and_then(Value::as_str).unwrap_or("").to_string();
                let rmodel = resp.get("model").cloned().unwrap_or(Value::Null);
                let detail = pyjson_ascii(&json!({"submitted": resp.get("status")}));
                let id = db(
                    "INSERT INTO probes(at,kind,requested_model,resolved_model,ok,detail,remote_id) VALUES(?,?,?,?,?,?,?)",
                    &[&now(), &"batch", &bmodel, &sql_of(&rmodel), &Sql::Null, &detail, &bid],
                )
                .map_err(|m| crate::translation::provider::ProviderError { message: m, status: None, retryable: false, definitive: true })?;
                ctx.log(&format!("batch probe submitted: {bid} ({})", crate::pystr::str_value(&rmodel)));
                (id, bid)
            }
        };
        let deadline = Instant::now() + std::time::Duration::from_secs_f64(batch_timeout);
        loop {
            let b = match client.get_batch(&bid) {
                Ok(b) => b,
                Err(exc) => {
                    if !(exc.retryable || exc.status == Some(404)) {
                        return Err(exc);
                    }
                    // a just-created job can answer 404 for a while (eventual consistency)
                    if Instant::now() > deadline || ctx.cancelled() {
                        out.insert("batch".into(), json!({"ok": null, "status": "not visible yet", "remote_id": bid,
                            "note": "submitted; the provider has not shown it yet. The next probe re-checks this job."}));
                        let d = pyjson_ascii(&json!({"last_error": exc.message}));
                        let _ = p.db.conn.execute("UPDATE probes SET detail=? WHERE id=?", params![d, probe_id]);
                        let st = exc.status.map_or("None".to_string(), |s| s.to_string());
                        ctx.log(&format!(
                            "batch probe {bid}: not visible yet ({st}); will be re-checked, not resubmitted"
                        ));
                        return Ok(());
                    }
                    ctx.sleep(poll);
                    continue;
                }
            };
            let st = b.get("status").cloned().unwrap_or(Value::Null);
            let st_s = crate::pystr::str_value(&st);
            if st.as_str().is_some_and(|s| TERMINAL.contains(&s)) {
                let results =
                    b.get("results").filter(|r| truthy(r)).and_then(Value::as_array).cloned().unwrap_or_default();
                let (content, info) = results.first().map_or((None, Map::new()), prompt::content_of);
                let (arr, verdicts) = check(content.as_ref());
                let ok = st_s == "completed"
                    && arr.is_some()
                    && verdicts.iter().all(|v| v.get("ok") == Some(&Value::Bool(true)));
                let mut shape: Vec<String> =
                    results.first().and_then(Value::as_object).map(|o| o.keys().cloned().collect()).unwrap_or_default();
                shape.sort();
                let detail = json!({"status": st, "request_counts": b.get("request_counts"), "resolved_model": b.get("model"),
                                    "row_model": info.get("model"), "provider": info.get("provider"),
                                    "content_preview": preview(content.as_ref()), "result_shape": shape,
                                    "usage": b.get("usage")});
                let _ = p.db.conn.execute(
                    "UPDATE probes SET ok=?, resolved_model=?, provider=?, detail=?, at=? WHERE id=?",
                    params![
                        ok as i64,
                        sql_of(b.get("model").unwrap_or(&Value::Null)),
                        sql_of(info.get("provider").unwrap_or(&Value::Null)),
                        crate::pyjson::dumps(&detail, false),
                        now(),
                        probe_id
                    ],
                );
                let mut batch = json!({"ok": ok});
                merge_keys(&mut batch, &detail);
                out.insert("batch".into(), batch);
                ctx.log(&format!(
                    "batch probe: {} status={st_s} model={} provider={}",
                    if ok { "USABLE" } else { "NOT usable" },
                    crate::pystr::str_value(b.get("model").unwrap_or(&Value::Null)),
                    crate::pystr::str_value(info.get("provider").unwrap_or(&Value::Null))
                ));
                return Ok(());
            }
            if Instant::now() > deadline || ctx.cancelled() {
                out.insert(
                    "batch".into(),
                    json!({"ok": null, "status": st, "remote_id": bid,
                    "note": "still running; the next probe re-checks this job instead of submitting another"}),
                );
                ctx.log(&format!(
                    "batch probe still {st_s} after {batch_timeout:.0}s; will be re-checked later (not resubmitted)"
                ));
                return Ok(());
            }
            ctx.sleep(poll);
        }
    };
    if let Err(exc) = attempt() {
        out.insert("batch".into(), json!({"ok": false, "error": exc.message}));
        db(
            "INSERT INTO probes(at,kind,requested_model,ok,detail) VALUES(?,?,?,?,?)",
            &[&now(), &"batch", &bmodel, &0i64, &pyjson_ascii(&json!({"error": exc.message}))],
        )?;
        ctx.log(&format!("batch probe failed: {exc}"));
    }
    Ok(Value::Object(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seg(file: &str, ord: i64) -> Segment {
        Segment {
            key: format!("k{ord}"),
            source: "あ".into(),
            kind: "message".into(),
            speaker: String::new(),
            context: String::new(),
            grammar: String::new(),
            policy: String::new(),
            uids: vec![],
            file: file.into(),
            ord,
        }
    }

    #[test]
    fn chunks_never_cross_a_file_or_lane() {
        let segs = [seg("a", 1), seg("a", 2), seg("b", 3), seg("b", 4), seg("b", 700)];
        let sizes: Vec<usize> = chunk_by_scene(&segs, 25, 4000).iter().map(Vec::len).collect();
        assert_eq!(sizes, vec![2, 2, 1]);
        let many: Vec<Segment> = (0..30).map(|i| seg("a", i)).collect();
        assert_eq!(chunk_by_scene(&many, 25, 4000).len(), 2); // the size limit still applies
    }

    #[test]
    fn codes_that_show_a_word_are_explained_to_the_model() {
        let items = [Item {
            text: "⟦0⟧は ⟦1⟧ のダメージを受けた！",
            kind: "terms.messages",
            speaker: "",
            context: "",
            codes: vec![("⟦0⟧".into(), "the name of カイト (Kaito)".into()), ("⟦1⟧".into(), "a number".into())],
        }];
        let v: Value = serde_json::from_str(&prompt::user_payload(&items)).unwrap();
        assert_eq!(v["translate"][0]["codes"]["⟦0⟧"], "the name of カイト (Kaito)");
        let plain = [Item { text: "はい", kind: "", speaker: "", context: "", codes: Vec::new() }];
        let v: Value = serde_json::from_str(&prompt::user_payload(&plain)).unwrap();
        assert!(v["translate"][0].get("codes").is_none());
    }

    #[test]
    fn earlier_lines_ride_along_in_their_own_field() {
        let earlier = [Earlier { jp: "こんにちは".into(), en: "Hello.".into(), speaker: "A".into() }];
        let items = [Item { text: "はい", kind: "message", speaker: "B", context: "", codes: Vec::new() }];
        let v: Value = serde_json::from_str(&prompt::user_payload_with(&earlier, &items)).unwrap();
        assert_eq!(v["earlier"][0]["en"], "Hello.");
        assert_eq!(v["translate"][0]["text"], "はい");
        let none: Value = serde_json::from_str(&prompt::user_payload_with(&[], &items)).unwrap();
        assert!(none.get("earlier").is_none());
    }

    #[test]
    fn time_left_and_plain_words() {
        assert_eq!(time_left(2.0, 10, 100), None); // too early to tell
        assert_eq!(time_left(60.0, 0, 100), None);
        assert_eq!(time_left(60.0, 100, 100), None);
        assert_eq!(time_left(60.0, 25, 100), Some(180.0)); // 25 lines a minute, 75 to go
        assert_eq!(say_time(30.0), "less than a minute");
        assert_eq!(say_time(12.0 * 60.0), "about 12 min");
        assert_eq!(say_time(125.0 * 60.0), "about 2 h 5 min");
        assert_eq!(say_time(120.0 * 60.0), "about 2 h");
    }
}
