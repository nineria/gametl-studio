//! The command line (gametl/cli.py, report.py): every window action for long jobs and automation, as
//! `gametl-engine <command>`. Tasks run here on this thread through the same code the window uses, their log printed as
//! lines. `api` is what the window talks to (main.rs).
use crate::adapters::{self, GameType, rust_type};
use crate::keystore;
use crate::project::patch;
use crate::project::scan::Game;
use crate::project::{Project, Result};
use crate::pyjson;
use crate::pystr::{repr, repr_value, str_value};
use crate::secrets::redact;
use crate::store::{Library, now, path_str, str_of};
use crate::tasks::{Hub, TaskCtx};
use crate::translation::exchange;
use crate::translation::queue::{self, Queue};
use crate::translation::translate::queue_settings;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;

const ADAPTERS_JSON: &str = include_str!("../resources/adapters.json");
/// ADAPTERS_JSON parsed once.
static ADAPTERS: std::sync::LazyLock<std::result::Result<Value, String>> =
    std::sync::LazyLock::new(|| serde_json::from_str(ADAPTERS_JSON).map_err(e));

use crate::store::e;

fn out(v: &Value) {
    match v {
        Value::Object(_) | Value::Array(_) => println!("{}", redact(&pyjson::dumps_indent(v, 1, false))),
        other => println!("{}", redact(&str_value(other))),
    }
}

/// What an option takes, as cli.py's parser says.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Flag,
    One,
    Int,
    /// a whole number, not below zero
    Count,
    Number,
    Two,
    Three,
    /// four whole numbers
    Four,
    /// one or more, up to the next option
    Many,
    Of(&'static [&'static str]),
}
use Kind::*;

type Positional = (&'static str, Option<&'static [&'static str]>);
const P: Positional = ("project", None);
const MODES: Kind = Of(&["auto", "batch", "chat"]);

type Options = Vec<(&'static str, Kind)>;

/// A command's positional arguments and options; None: no such command.
fn spec(cmd: &str) -> Option<(Vec<Positional>, Options)> {
    let (pos, opts): (Vec<Positional>, Options) = match cmd {
        "detect" => (vec![("path", None)], vec![]),
        "adapters" | "library" => (vec![], vec![]),
        "import" => (
            vec![("path", None)],
            vec![("project-dir", One), ("adapter", One), ("baseline-overlay", One), ("no-inventory", Flag)],
        ),
        "inventory" | "resume" | "apply" | "status" => (vec![P], vec![]),
        "probe" => (vec![P], vec![("model", One), ("no-batch", Flag), ("batch-timeout", Number), ("poll", Number)]),
        "settings" => (
            vec![P],
            vec![
                ("model", One),
                ("mode", MODES),
                ("chunk-items", Int),
                ("chunk-chars", Int),
                ("chat-workers", Int),
                ("target-lang", One),
                ("poll-interval", Number),
                ("style", One),
                ("provider-order", One),
                ("engine-option", One),
            ],
        ),
        "estimate" => (vec![P], vec![("scope", One), ("max-units", Count)]),
        "translate" => {
            (vec![P], vec![("scope", One), ("max-units", Count), ("mode", MODES), ("wait", Flag), ("poll", Number)])
        }
        "jobs" => (vec![P], vec![("release", Int), ("confirm", Flag), ("reason", One)]),
        "review" => (
            vec![P],
            vec![
                ("search", One),
                ("untranslated", Flag),
                ("uncertain", Flag),
                ("limit", Count),
                ("set", Two),
                ("restore", Many),
                ("keep", Many),
                ("select", Many),
                ("history", One),
                ("fix-punctuation", Flag),
                ("groups", Flag),
                ("include-group", Many),
                ("keep-group", Many),
            ],
        ),
        "validate" => (vec![P], vec![("verbose", Flag), ("limit", Count)]),
        "build-patch" => (vec![P], vec![("out", One), ("with-gameplay", Flag)]),
        "verify-patch" => (vec![("zip", None)], vec![]),
        "install-patch" => (vec![("zip", None), ("game", None)], vec![("force", Flag)]),
        "playable-copy" => (vec![P, ("dest", None)], vec![("zip", One)]),
        "export" => (
            vec![P, ("out", None)],
            vec![
                ("format", Of(&["mtool", "gametl-json", "csv", "tsv", "xliff", "po"])),
                ("which", Of(&["all", "untranslated", "translated"])),
                ("scope", One),
                ("include-uncertain", Flag),
            ],
        ),
        "import-translations" => {
            (vec![P, ("file", None)], vec![("format", One), ("overwrite-manual", Flag), ("as-manual", Flag)])
        }
        "glossary" => (vec![P], vec![("add", Two), ("kind", Of(&["term", "protect"])), ("note", One), ("remove", One)]),
        "cache" => (
            vec![P, ("scope", Some(&["memory", "machine", "failed-segments"]))],
            vec![("units-scope", One), ("confirm", Flag)],
        ),
        "reimport-patch" => (vec![P, ("zip", None)], vec![]),
        "gameplay" => (vec![P], vec![("add", Three), ("reason", One), ("enable", Int), ("disable", Int)]),
        "image-detect" => (vec![P, ("image", None)], vec![("lang", One)]),
        "image-ai" => (
            vec![P, ("image", None)],
            vec![("box", Four), ("text", One), ("model", One), ("margin", Int), ("attempt", Int), ("lang", One)],
        ),
        "images" => (vec![P], vec![("all", Flag)]),
        "image-mark" => {
            (vec![P, ("image", None), ("status", Some(&["unreviewed", "no-text", "keep", "localized"]))], vec![])
        }
        "report" => (vec![P], vec![("out", One)]),
        "playtest" => (vec![P], vec![("complete", Flag), ("notes", One)]),
        "key" => (vec![("action", Some(&["set", "clear", "status"]))], vec![]),
        _ => return None,
    };
    Some((pos, opts))
}

/// The arguments of one command, checked against its spec.
#[derive(Default)]
struct Args {
    pos: Vec<String>,
    opts: HashMap<String, Vec<String>>,
}

impl Args {
    /// Like argparse: an option may be shortened while it stays unambiguous, `--` ends the options.
    fn parse(raw: &[String], pos: &[Positional], opts: &[(&'static str, Kind)]) -> Result<Args> {
        let mut a = Args::default();
        let mut i = 0;
        let mut options_end = false;
        while i < raw.len() {
            let arg = &raw[i];
            i += 1;
            if options_end || !arg.starts_with("--") {
                a.pos.push(arg.clone());
                continue;
            }
            if arg == "--" {
                options_end = true;
                continue;
            }
            let (typed, inline) = match arg[2..].split_once('=') {
                Some((n, v)) => (n, Some(v.to_string())),
                None => (&arg[2..], None),
            };
            let found: Vec<_> = match opts.iter().find(|(n, _)| *n == typed) {
                Some(exact) => vec![exact],
                None => opts.iter().filter(|(n, _)| n.starts_with(typed)).collect(),
            };
            let &[&(name, kind)] = found.as_slice() else {
                return Err(if found.is_empty() {
                    format!("unrecognized argument: --{typed}")
                } else {
                    format!("ambiguous option: --{typed}")
                });
            };
            let mut values = Vec::new();
            let wanted = match kind {
                Flag => 0,
                Two => 2,
                Three => 3,
                Four => 4,
                Many => usize::MAX,
                _ => 1,
            };
            if let Some(v) = inline {
                if wanted != 1 {
                    return Err(format!("--{name} takes no value after ="));
                }
                values.push(v);
            }
            while values.len() < wanted && i < raw.len() && !raw[i].starts_with("--") {
                values.push(raw[i].clone());
                i += 1;
            }
            if (wanted == usize::MAX && values.is_empty()) || (wanted != usize::MAX && values.len() != wanted) {
                return Err(format!("--{name}: expected a value"));
            }
            for v in &values {
                let good = match kind {
                    Int | Four => v.parse::<i64>().is_ok(),
                    Count => v.parse::<usize>().is_ok(),
                    Number => v.parse::<f64>().is_ok(),
                    Of(list) => list.contains(&v.as_str()),
                    _ => true,
                };
                if !good {
                    return Err(format!("--{name}: invalid value {}", repr(v)));
                }
            }
            a.opts.entry(name.to_string()).or_default().extend(values);
        }
        if a.pos.len() > pos.len() {
            return Err(format!("unrecognized arguments: {}", a.pos[pos.len()..].join(" ")));
        }
        for (k, (name, choices)) in pos.iter().enumerate() {
            let Some(v) = a.pos.get(k) else {
                return Err(format!("missing argument: {name}"));
            };
            if choices.is_some_and(|c| !c.contains(&v.as_str())) {
                return Err(format!("{name}: invalid choice {}", repr(v)));
            }
        }
        Ok(a)
    }

    fn flag(&self, k: &str) -> bool {
        self.opts.contains_key(k)
    }

    fn one(&self, k: &str) -> Option<&str> {
        self.opts.get(k).and_then(|v| v.last()).map(String::as_str)
    }

    fn all(&self, k: &str) -> Vec<String> {
        self.opts.get(k).cloned().unwrap_or_default()
    }

    fn at(&self, i: usize) -> &str {
        &self.pos[i]
    }
}

/// Project.open: a project folder, a library id, or a game's path.
fn open(lib: &Library, reference: &str) -> Result<Project> {
    if let Ok(p) = Project::open(lib, reference) {
        return Ok(p);
    }
    let path = Path::new(reference);
    if path.exists() {
        let real = crate::library::resolve(path);
        let shown = path_str(&real);
        let shown = shown.strip_prefix(r"\\?\").unwrap_or(&shown).to_string();
        let root = adapters::game_root(Path::new(&shown));
        for cand in [shown.clone(), path_str(&root)] {
            let rows = lib.db.rows("SELECT id FROM games WHERE lower(source_path)=lower(?)", &[&cand]).map_err(e)?;
            if let Some(id) = rows.first().and_then(|r| r.get("id")).and_then(Value::as_str) {
                return Project::open(lib, id);
            }
        }
    }
    Err(format!("no project for {} (import it first)", repr(reference)))
}

fn game_type(pr: &Project) -> Result<Box<dyn GameType>> {
    rust_type(&pr.adapter).ok_or_else(|| format!("unknown game type {}", pr.adapter))
}

fn set_queue(pr: &Project, change: Map<String, Value>) -> Result<()> {
    let mut cur = match pr.meta("queue")? {
        Some(Value::Object(m)) => m,
        _ => Map::new(),
    };
    cur.extend(change);
    pr.set_meta("queue", &Value::Object(cur))
}

/// Project.engine_options
fn engine_options(pr: &Project) -> Result<Map<String, Value>> {
    let mut o = Map::new();
    if let Ok(a) = adapters::get(&pr.adapter) {
        for (k, default, _) in a.options {
            o.insert(k.to_string(), default.json());
        }
    }
    if let Some(Value::Object(saved)) = pr.meta("engine_options")? {
        o.extend(saved);
    }
    Ok(o)
}

fn key_source() -> String {
    if keystore::env_key().is_some() {
        return "environment variable OPENROUTER_API_KEY".to_string();
    }
    if keystore::get_api_key().is_some() {
        return keystore::KEY_STORE.to_string();
    }
    "not configured".to_string()
}

fn client() -> Result<crate::translation::provider::Client> {
    crate::translation::provider::Client::new(keystore::get_api_key(), 120.0).map_err(|err| err.message)
}

/// _print_inventory
fn print_inventory(rep: &Value) {
    println!("\nCoverage by scope (units):");
    let counts = rep.get("counts").and_then(Value::as_object).cloned().unwrap_or_default();
    let mut scopes: Vec<_> = counts.iter().collect();
    scopes.sort_by(|a, b| a.0.chars().cmp(b.0.chars()));
    for (scope, kinds) in scopes {
        let mut rows: Vec<(String, i64)> =
            kinds.as_object().into_iter().flatten().map(|(k, n)| (k.clone(), n.as_i64().unwrap_or(0))).collect();
        let total: i64 = rows.iter().map(|r| r.1).sum();
        rows.sort_by_key(|r| -r.1);
        let shown: Vec<String> = rows.iter().take(8).map(|(k, n)| format!("{k}={n}")).collect();
        println!("  {scope:10} {total:7}  {}", shown.join(", "));
    }
    if let Some(u) = rep.get("uncertain").filter(|u| crate::library::truthy(u)) {
        println!("Needs review (uncertain): {}", repr_value(u));
    }
    println!("Characters selected: {}", rep.get("characters").map_or("None".to_string(), repr_value));
    for key in ["unsupported", "unrecognized"] {
        let list = rep.get(key).and_then(Value::as_array).cloned().unwrap_or_default();
        if !list.is_empty() {
            println!("{}{} ({}):", key[..1].to_uppercase(), &key[1..], list.len());
            for i in list.iter().take(10) {
                println!("  - {}: {}", str_of(i, "path"), str_of(i, "reason"));
            }
        }
    }
    let images = rep.get("images").and_then(Value::as_array).cloned().unwrap_or_default();
    if !images.is_empty() {
        let top: Vec<&str> = images.iter().take(5).filter_map(|i| i.get("path")?.as_str()).collect();
        println!("Image candidates: {} (top: {})", images.len(), top.join(", "));
    }
    for n in rep.get("notes").and_then(Value::as_array).into_iter().flatten() {
        println!("note: {}", n.as_str().unwrap_or(""));
    }
}

fn print_line(m: &str) {
    println!("{}", redact(m));
}

fn inventory(lib: &Library, pr: &Project) -> Result<()> {
    let gt = game_type(pr)?;
    let rep = Game::new(pr, gt.as_ref())?.inventory(lib, &print_line)?;
    print_inventory(&rep);
    Ok(())
}

fn status(lib: &Library, pr: &Project) -> Result<Value> {
    let gt = adapters::get(&pr.adapter)?;
    let det = pr.meta("detect")?.unwrap_or(Value::Null);
    let v = pr.last_run("validate")?;
    let a = pr.last_run("apply")?;
    let patch_info = pr.meta("last_patch")?;
    let row = |sql: &str| -> Result<Value> {
        Ok(pr.db.rows(sql, &[]).map_err(e)?.into_iter().next().map_or(Value::Null, Value::Object))
    };
    let mut jobs = Map::new();
    for r in pr.db.rows("SELECT state, COUNT(*) n FROM batch_jobs GROUP BY state", &[]).map_err(e)? {
        jobs.insert(
            r.get("state").and_then(Value::as_str).unwrap_or("").to_string(),
            r.get("n").cloned().unwrap_or(json!(0)),
        );
    }
    let of = |m: &Map<String, Value>, k: &str| m.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let static_ok = match (&v, &a) {
        (Some(v), Some(a)) => {
            v.get("summary").and_then(|s| s.get("static_complete")).is_some_and(crate::library::truthy)
                && of(v, "started") >= of(a, "finished")
        }
        _ => false,
    };
    let applied = a.as_ref().and_then(|x| x.get("id")).cloned();
    let ready = static_ok
        && patch_info.as_ref().is_some_and(crate::library::truthy)
        && patch_info.as_ref().and_then(|x| x.get("apply_run")).cloned() == applied;
    let last_validate = v.as_ref().map_or(
        Value::Null,
        |v| json!({"id": v.get("id"), "finished": v.get("finished"), "summary": v.get("summary")}),
    );
    let settings = queue_settings(lib, pr)?;
    Ok(json!({
        "title": pr.title()?, "engine": format!("{} {}", str_of(&det, "engine"), str_of(&det, "version")), "adapter": gt.name,
        "tier": gt.tier, "source": path_str(&pr.source()?), "project": path_str(&pr.dir),
        "work": path_str(&pr.dir.join("work")), "progress": pr.progress()?, "model": settings.get("model"),
        "chat_probe": row("SELECT * FROM probes WHERE kind='chat' ORDER BY id DESC LIMIT 1")?,
        "batch_probe": row("SELECT * FROM probes WHERE kind='batch' ORDER BY at DESC, id DESC LIMIT 1")?,
        "jobs": jobs, "last_apply": a, "last_validate": last_validate, "static_complete": static_ok,
        "playtest": pr.meta("playtest")?.unwrap_or(json!({})), "patch": patch_info, "ready_offline": ready,
        "warnings": det.get("warnings").cloned().unwrap_or(json!([])),
    }))
}

fn rows_of(pr: &Project, sql: &str) -> Result<Vec<Value>> {
    Ok(pr.db.rows(sql, &[]).map_err(e)?.into_iter().map(Value::Object).collect())
}

/// html.escape
fn esc(v: &Value) -> String {
    let text = if v.is_null() { String::new() } else { str_value(v) };
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#x27;")
}

fn esc_text(s: &str) -> String {
    esc(&json!(s))
}

/// report.collect
fn collect_report(lib: &Library, pr: &Project) -> Result<Value> {
    let st = status(lib, pr)?;
    let v = pr.last_run("validate")?;
    let validation = match &v {
        Some(v) => {
            let id = v.get("id").and_then(Value::as_i64).unwrap_or(0);
            let issues = pr.db.rows("SELECT * FROM issues WHERE run_id=? ORDER BY id", &[&id]).map_err(e)?;
            let first: Vec<Value> = issues.into_iter().take(3000).map(Value::Object).collect();
            json!({"summary": v.get("summary"), "issues": first})
        }
        None => Value::Null,
    };
    let all = ADAPTERS.as_ref().map_err(Clone::clone)?;
    let caps = all
        .as_array()
        .into_iter()
        .flatten()
        .find(|a| a.get("id").and_then(Value::as_str) == Some(pr.adapter.as_str()))
        .and_then(|a| a.get("capabilities").cloned())
        .unwrap_or(json!([]));
    let changes = crate::project::gameplay::all(pr)?;
    Ok(json!({
        "generated": chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
        "status": st, "capabilities": caps, "inventory": pr.meta("inventory")?.unwrap_or(json!({})),
        "validation": validation,
        "jobs": rows_of(pr, "SELECT local_id, scope, state, remote_id, remote_status, requested_model, resolved_model, \
                             request_count, manifest_hash, cost, created_at, imported_at FROM batch_jobs")?,
        "probes": rows_of(pr, "SELECT id, at, kind, requested_model, resolved_model, provider, ok, remote_id FROM probes")?,
        "gameplay_changes": changes,
        "images": rows_of(pr, "SELECT * FROM images ORDER BY priority, path")?,
        "activity": rows_of(pr, "SELECT at, kind, message FROM activity ORDER BY id DESC LIMIT 100")?,
    }))
}

/// report.render_html
fn render_html(d: &Value) -> String {
    let st = &d["status"];
    let prog = &st["progress"];
    let summ = d.pointer("/validation/summary").cloned().unwrap_or(Value::Null);
    let num = |v: &Value| if v.is_null() { "None".to_string() } else { str_value(v) };
    let yes = |b: bool, y: &str, n: &str| if b { y.to_string() } else { n.to_string() };
    let truthy = crate::library::truthy;
    let mut rows = vec![format!(
        "<h1>{}</h1><p>{} — adapter: {} (tier {})</p>",
        esc(&st["title"]),
        esc(&st["engine"]),
        esc(&st["adapter"]),
        num(&st["tier"])
    )];
    let dash = |k: &str| summ.get(k).map_or("—".to_string(), str_value);
    let kv: Vec<(&str, String)> = vec![
        (
            "Translated",
            format!(
                "{} / {} selected units ({}%)",
                num(&prog["translated"]),
                num(&prog["selected"]),
                num(&prog["percent"])
            ),
        ),
        ("Manual / reviewed", num(&prog["manual"])),
        ("Untranslated", num(&prog["untranslated"])),
        ("Needs review (uncertain)", num(&prog["needs_review"])),
        ("Validation", format!("{} errors, {} warnings", dash("errors"), dash("warnings"))),
        ("Static-complete", yes(truthy(&st["static_complete"]), "YES", "no")),
        (
            "Player playtest-complete",
            yes(st.pointer("/playtest/complete").is_some_and(truthy), "YES", "not confirmed by the player"),
        ),
        (
            "Ready for offline play",
            yes(truthy(&st["ready_offline"]), "YES", "no (build a patch after a clean validation)"),
        ),
        ("Model", str_value(&st["model"])),
    ];
    let cells: String =
        kv.iter().map(|(k, v)| format!("<tr><th>{}</th><td>{}</td></tr>", esc_text(k), esc_text(v))).collect();
    rows.push(format!("<table class=kv>{cells}</table>"));
    let caps: String = d["capabilities"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|c| {
            let s = c["status"].as_str().unwrap_or("");
            format!(
                "<tr class='{}'><td>{}</td><td>{}</td><td>{}</td></tr>",
                esc_text(s),
                esc(&c["name"]),
                esc_text(&s.to_uppercase()),
                esc(&c["note"])
            )
        })
        .collect();
    rows.push(format!(
        "<h2>Capabilities</h2><table><tr><th>Capability</th><th>Status</th><th>Note</th></tr>{caps}</table>"
    ));
    let inv = &d["inventory"];
    let mut inventory_rows = String::new();
    for (scope, kinds) in inv.get("counts").and_then(Value::as_object).into_iter().flatten() {
        for (kind, n) in kinds.as_object().into_iter().flatten() {
            inventory_rows +=
                &format!("<tr><td>{}</td><td>{}</td><td>{}</td></tr>", esc_text(scope), esc_text(kind), num(n));
        }
    }
    rows.push(format!(
        "<h2>Inventory</h2><table><tr><th>Scope</th><th>Kind</th><th>Units</th></tr>{inventory_rows}</table>"
    ));
    for (key, title) in [("unsupported", "Unsupported resources"), ("unrecognized", "Unrecognized formats")] {
        let items = inv.get(key).and_then(Value::as_array).cloned().unwrap_or_default();
        if !items.is_empty() {
            let list: String = items
                .iter()
                .take(200)
                .map(|i| format!("<li><code>{}</code> — {}</li>", esc(&i["path"]), esc(&i["reason"])))
                .collect();
            rows.push(format!("<h3>{title} ({})</h3><ul>{list}</ul>", items.len()));
        }
    }
    if let Some(audit) = summ.get("audit").and_then(Value::as_object).filter(|a| !a.is_empty()) {
        let mut names: Vec<_> = audit.iter().collect();
        names.sort_by(|a, b| a.0.chars().cmp(b.0.chars()));
        let cells: String =
            names.iter().map(|(k, n)| format!("<tr><td>{}</td><td>{}</td></tr>", esc_text(k), num(n))).collect();
        rows.push(format!("<h2>Remaining-Japanese audit</h2><table>{cells}</table>"));
    }
    if let Some(changes) = d.get("gameplay_changes").and_then(Value::as_array).filter(|c| !c.is_empty()) {
        let shown = |v: &Value| esc_text(&crate::pystr::repr_value(v));
        let cells: String = changes
            .iter()
            .map(|g| {
                format!(
                    "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{} → {}</td><td>{}</td></tr>",
                    num(&g["id"]),
                    yes(crate::library::truthy(&g["enabled"]), "yes", "no"),
                    esc(&g["file"]),
                    shown(&g["locator"]),
                    shown(&g["before"]),
                    shown(&g["after"]),
                    esc(&g["reason"])
                )
            })
            .collect();
        rows.push(format!(
            "<h2>Gameplay changes — require human review (not translation)</h2><table><tr><th>#</th><th>Enabled</th>\
             <th>File</th><th>Path</th><th>Before → After</th><th>Reason</th></tr>{cells}</table>"
        ));
    }
    let issues = d.pointer("/validation/issues").and_then(Value::as_array).cloned().unwrap_or_default();
    if !issues.is_empty() {
        let cells: String = issues
            .iter()
            .take(1500)
            .map(|i| {
                format!(
                    "<tr class='{0}'><td>{0}</td><td>{1}</td><td>{2}</td><td><code>{3}</code></td><td>{4}</td></tr>",
                    esc(&i["severity"]),
                    esc(&i["category"]),
                    esc(&i["message"]),
                    esc(&i["file"]),
                    esc(&i["preview"])
                )
            })
            .collect();
        rows.push(format!(
            "<h2>Issues ({})</h2><table><tr><th>Severity</th><th>Category</th><th>Message</th><th>File</th><th>Preview</th></tr>{cells}</table>",
            issues.len()
        ));
    }
    let jobs = d["jobs"].as_array().cloned().unwrap_or_default();
    if !jobs.is_empty() {
        let cells: String = jobs
            .iter()
            .map(|j| {
                let model = if truthy(&j["resolved_model"]) { &j["resolved_model"] } else { &j["requested_model"] };
                format!(
                    "<tr><td>{}</td><td>{}</td><td>{}</td><td><code>{}</code></td><td>{}</td><td>{}</td><td>{}</td></tr>",
                    num(&j["local_id"]),
                    esc(&j["scope"]),
                    esc(&j["state"]),
                    esc(&j["remote_id"]),
                    esc(model),
                    num(&j["request_count"]),
                    esc(&j["cost"])
                )
            })
            .collect();
        rows.push(format!(
            "<h2>Batch jobs</h2><table><tr><th>#</th><th>Scope</th><th>State</th><th>Remote id</th><th>Model</th><th>Requests</th><th>Cost</th></tr>{cells}</table>"
        ));
    }
    let probes = d["probes"].as_array().cloned().unwrap_or_default();
    if !probes.is_empty() {
        let cells: String = probes
            .iter()
            .map(|p| {
                let ok = match p["ok"].as_i64() {
                    Some(1) => "yes",
                    Some(0) => "no",
                    _ => "pending",
                };
                format!(
                    "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{ok}</td></tr>",
                    esc(&p["kind"]),
                    esc(&p["requested_model"]),
                    esc(&p["resolved_model"]),
                    esc(&p["provider"])
                )
            })
            .collect();
        rows.push(format!(
            "<h2>Provider probes</h2><table><tr><th>Kind</th><th>Requested</th><th>Resolved</th><th>Provider</th><th>OK</th></tr>{cells}</table>"
        ));
    }
    let css = "body{font-family:Segoe UI,system-ui,sans-serif;margin:24px;background:#fbfbfa;color:#1d1d1f;max-width:1200px}\
               table{border-collapse:collapse;margin:8px 0 20px;width:100%;font-size:13px}td,th{border:1px solid #ddd;padding:4px 8px;text-align:left;vertical-align:top}\
               th{background:#f0f0ee}tr.error td{background:#fdecea}tr.warning td{background:#fff8e1}tr.planned td,tr.unsupported td{color:#8a6d00}\
               table.kv{width:auto}code{font-size:12px}h2{margin-top:28px}";
    format!(
        "<!doctype html><meta charset=utf-8><title>{} — GameTL report</title><style>{css}</style>{}<p style='color:#888'>Generated {} by GameTL Studio. No API keys or full source files are included.</p>",
        esc(&st["title"]),
        rows.join("\n"),
        esc(&d["generated"])
    )
}

fn write_text(path: &Path, content: &str) -> Result<()> {
    let text = if cfg!(windows) { content.replace('\n', "\r\n") } else { content.to_string() };
    std::fs::write(path, text).map_err(e)
}

/// report.write
fn report(lib: &Library, pr: &Project, out_dir: Option<&str>) -> Result<Value> {
    let data = collect_report(lib, pr)?;
    let dir = out_dir.map_or(pr.dir.join("reports"), PathBuf::from);
    std::fs::create_dir_all(&dir).map_err(e)?;
    write_text(&dir.join("report.json"), &redact(&pyjson::dumps_indent(&data, 1, false)))?;
    write_text(&dir.join("report.html"), &redact(&render_html(&data)))?;
    Ok(json!({"json": path_str(&dir.join("report.json")), "html": path_str(&dir.join("report.html"))}))
}

/// Project.clear_cache: explicit, scoped.
fn clear_cache(pr: &Project, scope: &str, confirm: bool, units_scope: Option<&str>) -> Result<Value> {
    if !confirm {
        return Err("clearing requires explicit confirmation".into());
    }
    let mut out = Map::new();
    let note = format!("cache cleared ({scope}{})", units_scope.map_or(String::new(), |u| format!("/{u}")));
    let known = pr
        .db
        .tx(|c| {
            match scope {
                "memory" => {
                    out.insert("memory".into(), json!(c.execute("DELETE FROM memory", [])?));
                }
                "machine" => {
                    let uids: Vec<String> = match units_scope {
                        Some(u) => c
                            .prepare("SELECT uid FROM translations WHERE status IN ('machine','imported') AND uid IN (SELECT uid FROM units WHERE scope=?)")?
                            .query_map([u], |r| r.get(0))?
                            .collect::<rusqlite::Result<_>>()?,
                        None => c
                            .prepare("SELECT uid FROM translations WHERE status IN ('machine','imported')")?
                            .query_map([], |r| r.get(0))?
                            .collect::<rusqlite::Result<_>>()?,
                    };
                    for uid in &uids {
                        crate::project::clear_translation(c, uid, &note)?;
                    }
                    if !uids.is_empty() {
                        out.insert("translations".into(), json!(uids.len()));
                    }
                    if units_scope.is_none() {
                        out.insert("memory".into(), json!(c.execute("DELETE FROM memory", [])?));
                    }
                }
                "failed-segments" => {
                    out.insert("segments".into(), json!(c.execute("DELETE FROM segment_status", [])?));
                }
                _ => return Ok(false),
            }
            Ok(true)
        })
        .map_err(e)?;
    if !known {
        return Err(format!("unknown cache scope {scope}"));
    }
    let shown: Vec<String> = out.iter().map(|(k, v)| format!("'{k}': {}", repr_value(v))).collect();
    pr.log("cache", &format!("cleared {scope}: {{{}}}", shown.join(", ")))?;
    Ok(Value::Object(out))
}

fn review(lib: &Library, pr: &Project, a: &Args) -> Result<()> {
    if let Some(pair) = a.opts.get("set").filter(|p| p.len() == 2) {
        let warnings = pr.edit(lib, &pair[0], &pair[1])?;
        out(&json!({"saved": pair[0], "warnings": warnings}));
        return Ok(());
    }
    if a.flag("restore") {
        let list = a.all("restore");
        pr.restore_original(lib, &list)?;
        out(&json!({"restored": list}));
        return Ok(());
    }
    if a.flag("keep") {
        let list = a.all("keep");
        pr.keep_original(&list, "kept original (reviewed)")?;
        out(&json!({"kept_original": list}));
        return Ok(());
    }
    if a.flag("select") {
        let list = a.all("select");
        pr.set_unit_override(&list, Some(true), Some("visible"))?;
        out(&json!({"selected": list}));
        return Ok(());
    }
    if a.flag("include-group") || a.flag("keep-group") {
        for g in a.all("include-group") {
            let n = pr.group_uids(&g)?.len();
            pr.set_group(&g, true)?;
            out(&json!({"included": g, "units": n}));
        }
        for g in a.all("keep-group") {
            let n = pr.group_uids(&g)?.len();
            pr.set_group(&g, false)?;
            out(&json!({"kept_original": g, "units": n}));
        }
        return Ok(());
    }
    let units = pr.units()?;
    if a.flag("groups") {
        let mut counts: indexmap::IndexMap<(String, String), i64> = indexmap::IndexMap::new();
        for u in &units {
            if let Some(g) = u.group() {
                *counts.entry((g.to_string(), u.classification.clone())).or_default() += 1;
            }
        }
        let mut rows: Vec<_> = counts.into_iter().collect();
        rows.sort_by_key(|r| -r.1);
        for ((g, cls), n) in rows {
            println!("{n:6}  {cls:10} {g}");
        }
        return Ok(());
    }
    if a.flag("fix-punctuation") {
        out(&json!({"normalized": pr.fix_punctuation()?}));
        return Ok(());
    }
    let mut tr: HashMap<String, (Value, String)> = HashMap::new();
    for r in pr.db.rows("SELECT uid, text, status FROM translations", &[]).map_err(e)? {
        let uid = r.get("uid").and_then(Value::as_str).unwrap_or("").to_string();
        tr.insert(
            uid,
            (
                r.get("text").cloned().unwrap_or(Value::Null),
                r.get("status").and_then(Value::as_str).unwrap_or("").to_string(),
            ),
        );
    }
    let limit: usize = a.one("limit").and_then(|l| l.parse().ok()).unwrap_or(30);
    let search = a.one("search");
    let mut n = 0;
    for u in &units {
        let t = tr.get(&u.uid);
        if let Some(s) = search {
            let in_text = t.is_some_and(|t| t.0.as_str().is_some_and(|x| x.contains(s)));
            if !u.source.contains(s) && !in_text && !u.uid.contains(s) {
                continue;
            }
        }
        if (a.flag("untranslated") && t.is_some()) || (a.flag("uncertain") && u.classification != "uncertain") {
            continue;
        }
        let speaker = if u.speaker.is_empty() { String::new() } else { format!("/{}", u.speaker) };
        let note = if u.selected { "" } else { " (not selected)" };
        let head: String = u.source.chars().take(200).collect();
        let en = t.map_or(repr(""), |t| repr_value(&t.0));
        let st = t.map_or("untranslated", |t| t.1.as_str());
        println!(
            "{}\n   [{}/{}{speaker}] {}{note}\n   JA: {}\n   EN: {en} ({st})",
            u.uid,
            u.scope,
            u.kind,
            u.classification,
            repr(&head)
        );
        n += 1;
        if n >= limit {
            break;
        }
    }
    if let Some(uid) = a.one("history") {
        let rows = pr.db.rows("SELECT * FROM history WHERE uid=? ORDER BY id", &[&uid]).map_err(e)?;
        out(&Value::Array(rows.into_iter().map(Value::Object).collect()));
    }
    Ok(())
}

fn settings(lib: &Library, pr: &Project, a: &Args) -> Result<Value> {
    let mut change = Map::new();
    for k in ["model", "mode", "target-lang", "style"] {
        if let Some(v) = a.one(k) {
            change.insert(k.replace('-', "_"), json!(v));
        }
    }
    for k in ["chunk-items", "chunk-chars", "chat-workers"] {
        if let Some(v) = a.one(k) {
            change.insert(
                k.replace('-', "_"),
                json!(v.parse::<i64>().map_err(|_| format!("--{k} takes a whole number"))?),
            );
        }
    }
    if let Some(v) = a.one("poll-interval") {
        change.insert("poll_interval".into(), json!(v.parse::<f64>().map_err(|_| "--poll-interval takes a number")?));
    }
    if let Some(v) = a.one("provider-order") {
        let list: Vec<&str> = v.split(',').filter(|x| !x.is_empty()).collect();
        change.insert("provider_order".into(), json!(list));
    }
    if !change.is_empty() {
        set_queue(pr, change)?;
    }
    let mut eo = Map::new();
    for item in a.all("engine-option") {
        let (k, v) = item.split_once('=').unwrap_or((&item, ""));
        let parsed = match v.chars().next() {
            Some(c) if "0123456789tf[{\"-".contains(c) => serde_json::from_str(v).map_err(e)?,
            _ => json!(v),
        };
        eo.insert(k.to_string(), parsed);
    }
    if !eo.is_empty() {
        let mut cur = match pr.meta("engine_options")? {
            Some(Value::Object(m)) => m,
            _ => Map::new(),
        };
        cur.extend(eo);
        pr.set_meta("engine_options", &Value::Object(cur))?;
    }
    Ok(json!({"queue": queue_settings(lib, pr)?, "engine_options": engine_options(pr)?, "key": key_source()}))
}

fn estimate(pr: &Project, lib: &Library, a: &Args) -> Result<Value> {
    let max = a.one("max-units").and_then(|m| m.parse().ok());
    let segs = queue::segments_within(pr, &a.all("scope"), max)?;
    let s = queue_settings(lib, pr)?;
    let model = s.get("model").and_then(Value::as_str).unwrap_or("").to_string();
    let pricing = pr.meta("pricing")?.and_then(|p| p.as_object().cloned()).unwrap_or_default();
    Ok(crate::translation::translate::estimate_full(&segs, &model, &s, &pricing))
}

/// The commands that run as a task: their log goes to the screen, Ctrl+C stops them.
fn task<T>(hub: &Arc<Hub>, work: impl FnOnce(&TaskCtx) -> Result<T>) -> Result<T> {
    let ctx = hub.task_here();
    let flag = ctx.cancel_flag();
    let _ = ctrlc::set_handler(move || {
        if flag.swap(true, Ordering::SeqCst) {
            std::process::exit(130);
        }
        eprintln!("\nCancelling: finishing in-flight requests and saving (Ctrl+C again to abort)…");
    });
    work(&ctx)
}

fn gt_of(pr: &Project) -> Result<Box<dyn GameType>> {
    game_type(pr)
}

/// The commands that need no library (and don't create one). None: the others.
fn without_library(cmd: &str, a: &Args) -> Result<Option<i32>> {
    match cmd {
        "detect" => {
            let found = crate::library::addgame::detect(Path::new(a.at(0)))?;
            if found.is_empty() { out(&json!("no engine recognised")) } else { out(&Value::Array(found)) }
        }
        "adapters" => {
            let all = ADAPTERS.as_ref().map_err(Clone::clone)?;
            for ad in all.as_array().into_iter().flatten() {
                println!(
                    "\n{}  [{}]  tier {} — {}",
                    str_of(ad, "name"),
                    str_of(ad, "id"),
                    ad["tier"],
                    str_of(ad, "supported_versions")
                );
                for c in ad["capabilities"].as_array().into_iter().flatten() {
                    let note = str_of(c, "note");
                    let tail = if note.is_empty() { String::new() } else { format!("  ({note})") };
                    println!("   {:12} {}{tail}", str_of(c, "status").to_uppercase(), str_of(c, "name"));
                }
            }
        }
        "verify-patch" => {
            let (problems, m) = patch::verify_patch(Path::new(a.at(0)))?;
            let files = m.get("files").and_then(Value::as_array).map_or(0, Vec::len);
            let changes = m.get("gameplay_changes").and_then(Value::as_array).map_or(0, Vec::len);
            out(&json!({"problems": problems, "files": files, "title": m.get("title"), "gameplay_changes": changes}));
            if !problems.is_empty() {
                return Ok(Some(2));
            }
        }
        "install-patch" => {
            let (zip, game) = (a.at(0), a.at(1));
            out(&patch::install_patch(Path::new(zip), Path::new(game), a.flag("force"), &print_line, true)?);
        }
        "key" => {
            match a.at(0) {
                "set" => {
                    let typed = rpassword::prompt_password("OpenRouter API key (input hidden): ").map_err(e)?;
                    keystore::set_api_key(&typed)?;
                }
                "clear" => keystore::clear_api_key(),
                _ => {}
            }
            println!("API key source: {}", key_source());
        }
        _ => return Ok(None),
    }
    Ok(Some(0))
}

fn run_command(cmd: &str, a: &Args, hub: &Arc<Hub>) -> Result<i32> {
    if let Some(code) = without_library(cmd, a)? {
        return Ok(code);
    }
    let lib = Library::open().map_err(e)?;
    let project = || -> Result<Project> { open(&lib, a.at(0)) };
    match cmd {
        "import" => {
            let overlay = a.one("baseline-overlay").map(PathBuf::from);
            let pr = crate::library::addgame::create_in(
                Path::new(a.at(0)),
                a.one("project-dir").map(Path::new),
                a.one("adapter"),
                overlay.as_deref(),
                &lib,
                &print_line,
            )?;
            let det = pr.meta("detect")?.unwrap_or(Value::Null);
            for w in det.get("warnings").and_then(Value::as_array).into_iter().flatten() {
                println!("warning: {}", w.as_str().unwrap_or(""));
            }
            println!("project: {}\nid: {}", path_str(&pr.dir), pr.id);
            if !a.flag("no-inventory") {
                inventory(&lib, &pr)?;
            }
        }
        "library" => {
            for g in lib.games().map_err(e)? {
                let t = |k: &str| g.get(k).and_then(Value::as_str).unwrap_or("").to_string();
                let progress = g.get("progress").and_then(Value::as_f64).unwrap_or(0.0);
                println!("{:40} {:22} {progress:5.1}%  {:16} {}", t("id"), t("engine"), t("status"), t("source_path"));
            }
        }
        "inventory" => inventory(&lib, &project()?)?,
        "probe" => {
            let pr = project()?;
            if let Some(m) = a.one("model") {
                let mut change = Map::new();
                change.insert("model".into(), json!(m));
                set_queue(&pr, change)?;
            }
            let timeout = a.one("batch-timeout").and_then(|x| x.parse().ok()).unwrap_or(600.0);
            let poll = a.one("poll").and_then(|x| x.parse().ok()).unwrap_or(10.0);
            let c = client()?;
            out(&task(hub, |ctx| queue::run_probe(&lib, &pr, &c, ctx, !a.flag("no-batch"), timeout, poll))?);
        }
        "settings" => out(&settings(&lib, &project()?, a)?),
        "estimate" => out(&estimate(&project()?, &lib, a)?),
        "translate" => {
            let pr = project()?;
            let s = queue_settings(&lib, &pr)?;
            let mode =
                a.one("mode").map(String::from).or_else(|| s.get("mode").and_then(Value::as_str).map(String::from));
            let mode = mode.unwrap_or_else(|| "auto".to_string());
            let max = a.one("max-units").and_then(|m| m.parse().ok());
            let poll = a.one("poll").and_then(|p| p.parse().ok());
            let c = client()?;
            let res = task(hub, |ctx| {
                let mut q = Queue::new(&lib, &pr, ctx, c)?;
                q.within(a.all("scope"), max, a.flag("wait"), poll);
                q.run(&mode)
            })?;
            out(&res);
        }
        "resume" => {
            let pr = project()?;
            let c = client()?;
            let res = task(hub, |ctx| {
                let mut q = Queue::new(&lib, &pr, ctx, c)?;
                q.refresh_and_retry()
            })?;
            out(&res);
        }
        "jobs" => {
            let pr = project()?;
            if let Some(id) = a.one("release") {
                if !a.flag("confirm") {
                    eprintln!("--release requires --confirm after checking the OpenRouter dashboard");
                    return Ok(1);
                }
                let id: i64 = id.parse().map_err(|_| "--release takes a job number")?;
                queue::release_job(&pr, id, a.one("reason").unwrap_or("released by user"))?;
            }
            out(&Value::Array(rows_of(&pr, "SELECT * FROM batch_jobs ORDER BY local_id")?));
        }
        "review" => review(&lib, &project()?, a)?,
        "apply" => {
            let pr = project()?;
            let gt = gt_of(&pr)?;
            out(&Game::new(&pr, gt.as_ref())?.apply(&lib, &print_line)?);
        }
        "validate" => {
            let pr = project()?;
            let gt = gt_of(&pr)?;
            let s = Game::new(&pr, gt.as_ref())?.validate(&lib, &print_line)?;
            let run = pr.last_run("validate")?.and_then(|r| r.get("id").and_then(Value::as_i64)).unwrap_or(0);
            let limit: usize = a.one("limit").and_then(|l| l.parse().ok()).unwrap_or(60);
            let (mut shown, verbose) = (0, a.flag("verbose"));
            for i in pr.db.rows("SELECT * FROM issues WHERE run_id=? ORDER BY id", &[&run]).map_err(e)? {
                let f = |k: &str| i.get(k).and_then(Value::as_str).unwrap_or("").to_string();
                if f("severity") == "error" || (verbose && f("severity") == "warning") {
                    println!(
                        "{:7} {:16} {} {}  {}",
                        f("severity").to_uppercase(),
                        f("category"),
                        f("file"),
                        f("message"),
                        f("preview")
                    );
                    shown += 1;
                    if shown >= limit {
                        println!("…");
                        break;
                    }
                }
            }
            out(&s);
            if s.get("errors").is_some_and(crate::library::truthy) {
                return Ok(2);
            }
        }
        "build-patch" => {
            let pr = project()?;
            let gt = gt_of(&pr)?;
            let to = a.one("out").map(Path::new);
            out(&patch::build_patch_to(&lib, &pr, gt.as_ref(), to, a.flag("with-gameplay"), &print_line)?);
        }
        "reimport-patch" => {
            let pr = project()?;
            let gt = gt_of(&pr)?;
            out(&patch::reimport_patch(&pr, gt.as_ref(), Path::new(a.at(1)), &print_line)?);
        }
        "gameplay" => {
            let pr = project()?;
            let added = a.all("add");
            if let [file, locator, after] = added.as_slice() {
                let locator = serde_json::from_str(locator).map_err(|_| "the place isn't valid JSON")?;
                let after = serde_json::from_str(after).map_err(|_| "the new value isn't valid JSON")?;
                let id = crate::project::gameplay::add(&pr, file, &locator, &after, a.one("reason").unwrap_or(""))?;
                println!("recorded gameplay change #{id} (disabled until you enable it after review)");
            }
            for (option, on) in [("enable", true), ("disable", false)] {
                if let Some(id) = a.one(option).and_then(|n| n.parse().ok()) {
                    crate::project::gameplay::set_enabled(&pr, id, on)?;
                }
            }
            out(&Value::Array(crate::project::gameplay::all(&pr)?));
        }
        "image-detect" => {
            out(&Value::Array(crate::pictures::picturescan::detect_blocks(&project()?, a.at(1))?));
        }
        "image-ai" => {
            let pr = project()?;
            let image = a.at(1);
            let boxes: Vec<[i64; 4]> = if a.flag("box") {
                let v: Vec<i64> = a.all("box").iter().filter_map(|n| n.parse().ok()).collect();
                v.as_chunks::<4>().0.to_vec()
            } else {
                let found = crate::pictures::picturescan::detect_blocks(&pr, image)?;
                found.iter().filter_map(|b| serde_json::from_value(b.get("box")?.clone()).ok()).collect()
            };
            if boxes.is_empty() {
                eprintln!("no text found; pass --box x0 y0 x1 y1");
                return Ok(1);
            }
            let text = a.one("text").map(|t| t.replace("\\n", "\n"));
            let number = |k: &str, default: i64| a.one(k).and_then(|n| n.parse().ok()).unwrap_or(default);
            let want = crate::pictures::redraw::CommandRedraw {
                path: image,
                boxes,
                english: text.as_deref(),
                model: a.one("model"),
                margin: number("margin", 12),
                attempt: number("attempt", 0),
            };
            let regions = crate::pictures::redraw::command_line(&lib, &pr, &client()?, &want, &print_line)?;
            out(&json!({"regions": regions,
                        "next": "run `gametl apply` then `gametl validate`; the preview is written on apply"}));
        }
        "playable-copy" => {
            let pr = project()?;
            let gt = gt_of(&pr)?;
            let zip = match a.one("zip") {
                Some(z) => PathBuf::from(z),
                None => pr
                    .meta("last_patch")?
                    .and_then(|x| x.get("zip").and_then(Value::as_str).map(PathBuf::from))
                    .unwrap_or_default(),
            };
            let dest = PathBuf::from(a.at(1));
            patch::playable_copy(&pr, gt.as_ref(), &dest, &zip, &print_line)?;
        }
        "export" => {
            let pr = project()?;
            let path = a.at(1);
            let scopes = a.all("scope");
            let n = exchange::export_lines(
                &pr,
                path,
                a.one("format").unwrap_or("mtool"),
                a.one("which").unwrap_or("all"),
                &scopes,
                a.flag("include-uncertain"),
            )?;
            println!("exported {n} entries to {path}");
        }
        "import-translations" => {
            let pr = project()?;
            let file = a.at(1);
            let res =
                exchange::import_file(&pr, file, a.one("format"), a.flag("overwrite-manual"), a.flag("as-manual"))?;
            out(&res);
        }
        "glossary" => {
            let pr = project()?;
            if let Some(pair) = a.opts.get("add").filter(|p| p.len() == 2) {
                pr.db
                    .conn
                    .execute(
                        "INSERT INTO glossary(term,translation,kind,note) VALUES(?,?,?,?) ON CONFLICT(term) DO UPDATE SET \
                         translation=excluded.translation, kind=excluded.kind, note=excluded.note",
                        rusqlite::params![pair[0], pair[1], a.one("kind").unwrap_or("term"), a.one("note").unwrap_or("")],
                    )
                    .map_err(e)?;
            }
            if let Some(term) = a.one("remove") {
                pr.db.conn.execute("DELETE FROM glossary WHERE term=?", [term]).map_err(e)?;
            }
            out(&Value::Array(rows_of(&pr, "SELECT * FROM glossary ORDER BY term")?));
        }
        "cache" => out(&clear_cache(&project()?, a.at(1), a.flag("confirm"), a.one("units-scope"))?),
        "images" => {
            let pr = project()?;
            for r in pr.db.rows("SELECT * FROM images ORDER BY priority, path", &[]).map_err(e)? {
                let t = |k: &str| r.get(k).and_then(Value::as_str).unwrap_or("").to_string();
                let priority = r.get("priority").and_then(Value::as_i64).unwrap_or(0);
                if a.flag("all") || priority <= 3 || t("status") != "unreviewed" {
                    println!("[{:10}] p{priority} {}  — {}", t("status"), t("path"), t("reason"));
                }
            }
        }
        "image-mark" => {
            let pr = project()?;
            let (image, st) = (a.at(1), a.at(2));
            crate::pictures::picturepage::set_status(&pr, image, st, None)?;
            out(&json!({"image": image, "status": st}));
        }
        "status" => out(&status(&lib, &project()?)?),
        "report" => out(&report(&lib, &project()?, a.one("out"))?),
        "playtest" => {
            let pr = project()?;
            let saved = json!({"complete": a.flag("complete"), "notes": a.one("notes").unwrap_or(""), "at": now()});
            pr.set_meta("playtest", &saved)?;
            out(&saved);
        }
        other => return Err(format!("unknown command {other}")),
    }
    Ok(0)
}

const HELP: &str = "usage: gametl-engine <command> [...]
commands: api, detect, adapters, import, library, inventory, probe, settings, estimate, translate, resume, jobs, review,
apply, validate, build-patch, verify-patch, install-patch, playable-copy, reimport-patch, export, import-translations,
glossary, cache, gameplay, images, image-detect, image-ai, image-mark, status, report, playtest, key";

/// `gametl-engine <command> …`: the exit code.
pub fn main(cmd: &str, rest: &[String]) -> i32 {
    if matches!(cmd, "-h" | "--help" | "help") {
        println!("{HELP}");
        return 0;
    }
    let Some((pos, opts)) = spec(cmd) else {
        eprintln!("error: unknown command {}\n{HELP}", repr(cmd));
        return 2;
    };
    let args = match Args::parse(rest, &pos, &opts) {
        Ok(args) => args,
        Err(msg) => {
            eprintln!("error: {msg}");
            return 2;
        }
    };
    crate::sessionlog::QUIET.store(true, Ordering::SeqCst);
    let hub = Hub::new();
    hub.plain.store(true, Ordering::SeqCst);
    match run_command(cmd, &args, &hub) {
        Ok(code) => code,
        Err(msg) => {
            eprintln!("error: {}", redact(&msg));
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(cmd: &str, raw: &[&str]) -> Result<Args> {
        let (pos, opts) = spec(cmd).unwrap();
        let raw: Vec<String> = raw.iter().map(|s| s.to_string()).collect();
        Args::parse(&raw, &pos, &opts)
    }

    #[test]
    fn arguments_are_read_like_argparse() {
        let raw = ["game", "--limit", "5", "--set", "a", "b", "--restore", "x", "y", "--unt", "--uncertain"];
        let a = parse("review", &raw).unwrap();
        assert_eq!(a.pos, ["game"]);
        assert_eq!(a.one("limit"), Some("5"));
        assert_eq!(a.all("set"), ["a", "b"]);
        assert_eq!(a.all("restore"), ["x", "y"]);
        assert!(a.flag("untranslated") && a.flag("uncertain"));
        assert_eq!(parse("translate", &["game", "--mode=chat"]).unwrap().one("mode"), Some("chat"));
        assert_eq!(parse("detect", &["--", "--odd name"]).unwrap().at(0), "--odd name");
    }

    #[test]
    fn wrong_arguments_are_refused() {
        for (cmd, raw) in [
            ("translate", vec!["game", "--mode", "nope"]),
            ("review", vec!["game", "--limit", "x"]),
            ("review", vec!["game", "--limit", "-1"]),
            ("review", vec!["game", "--no-such"]),
            ("review", vec!["game", "--un"]),
            ("review", vec!["game", "--set", "only-one"]),
            ("review", vec!["game", "--restore"]),
            ("review", vec!["game", "--groups=yes"]),
            ("status", vec![]),
            ("status", vec!["game", "extra"]),
            ("cache", vec!["game", "nope"]),
            ("image-mark", vec!["game", "picture", "ok"]),
            ("key", vec!["nope"]),
        ] {
            assert!(parse(cmd, &raw).is_err(), "{cmd} {raw:?}");
        }
    }

    #[test]
    fn html_is_escaped_like_python() {
        assert_eq!(esc_text("<a href='x'>&\"</a>"), "&lt;a href=&#x27;x&#x27;&gt;&amp;&quot;&lt;/a&gt;");
        assert_eq!(esc(&Value::Null), "");
    }
}
