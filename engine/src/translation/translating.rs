//! The tasks of the Overview (gametl/api.py m_run, m_translate, m_cancel; overview.translate / resume / scan / check):
//! translating, resuming, Scan and Check.
use crate::api::text;
use crate::keystore;
use crate::library::thousands as n;
use crate::library::truthy;
use crate::project::scan::Game;
use crate::project::{Project, Result};
use crate::store::Library;
use crate::tasks::{Hub, TaskCtx};
use crate::translation::provider::Client;
use crate::translation::queue::{Queue, clear_machine, run_probe};
use crate::translation::translate::queue_settings;
use serde_json::{Map, Value, json};
use std::sync::Arc;

const AUTO_LANG: &str = "Auto-detect";

/// overview.translate: translate (a Batch translation first checks with one small job that Batch works, unless the
/// last check did), then write the English into the game's files and check it.
fn translate(ctx: &TaskCtx, game: &str, mode: &str, redo: bool) -> Result<Value> {
    let lib = Library::open().map_err(|e| e.to_string())?;
    let p = Project::open(&lib, game)?;
    let client = Client::new(keystore::get_api_key(), 120.0).map_err(|e| e.message)?;
    if ctx.cancelled() {
        return Ok(json!({"cancelled": true}));
    }
    if redo {
        let cleared = clear_machine(&p)?;
        ctx.log(&format!("Starting over: cleared {} translations", n(cleared)));
    }
    let last_ok = || -> Result<bool> {
        let last =
            p.db.rows("SELECT ok FROM probes WHERE kind='batch' ORDER BY at DESC, id DESC LIMIT 1", &[])
                .map_err(|e| e.to_string())?;
        Ok(last.first().is_some_and(|r| r.get("ok").and_then(Value::as_i64) == Some(1)))
    };
    let mut mode = mode;
    if mode == "batch" {
        if !last_ok()? {
            ctx.log("Testing Batch with one small request first…");
            run_probe(&lib, &p, &client, ctx, true, 300.0, 10.0)?;
        }
        // A model without a Batch endpoint (the probe failed) still translates, by normal requests.
        if ctx.cancelled() {
            return Ok(json!({"cancelled": true}));
        }
        if !last_ok()? {
            ctx.log("Batch isn't available for this model, so the texts are sent as normal requests instead.");
            mode = "chat";
        }
    }
    ctx.log("Step 1 of 3: translating");
    let mut res = Queue::new(&lib, &p, ctx, client)?.run(mode)?;
    if ctx.cancelled() {
        res["cancelled"] = json!(true);
        return Ok(res);
    }
    let remaining = res["remaining"].as_i64().unwrap_or(0);
    if remaining > 0 {
        ctx.log(&format!(
            "{} texts are still in Japanese: Translate again to retry them. The English is written into the game and \
             checked once every line is done.",
            n(remaining)
        ));
        return Ok(res);
    }
    ctx.log("Step 2 of 3: writing the English into the game's files");
    step(ctx, &lib, game, "apply")?;
    if ctx.cancelled() {
        res["cancelled"] = json!(true);
        return Ok(res);
    }
    ctx.log("Step 3 of 3: checking the English (leftover Japanese, codes, text too long for its window)");
    step(ctx, &lib, game, "validate")?;
    Ok(res)
}

/// One of the Overview's game-file steps ("scan", "apply", "validate", "check") in this task.
fn step(ctx: &TaskCtx, lib: &Library, game: &str, action: &str) -> Result<Value> {
    let p = Project::open(lib, game)?;
    let gt = crate::adapters::rust_type(&p.adapter).ok_or("unknown game type")?;
    let g = Game::new(&p, gt.as_ref())?;
    let log = |m: &str| ctx.log(m);
    match action {
        "scan" => g.inventory(lib, &log),
        "apply" => g.apply(lib, &log),
        "validate" => g.validate(lib, &log),
        _ => g.apply(lib, &log).and_then(|_| g.validate(lib, &log)),
    }
}

/// overview.build: makes or updates the English copy; its folder. The current text and pictures are always written and
/// checked first, so the copy never ships stale work.
fn build(ctx: &TaskCtx, lib: &Library, game: &str) -> Result<Value> {
    step(ctx, lib, game, "apply")?;
    step(ctx, lib, game, "validate")?;
    let p = Project::open(lib, game)?;
    let gt = crate::adapters::rust_type(&p.adapter).ok_or("no Rust code for this game type")?;
    let log = |m: &str| ctx.log(m);
    crate::project::patch::finish_build(lib, &p, gt.as_ref(), &log)
}

/// overview.onefolder: the English goes into the game's own folder and the separate "(English)" copy to the Bin. The copy's
/// saves come along (they are the newest: played in English); both sets are backed up first.
fn onefolder(ctx: &TaskCtx, lib: &Library, game: &str) -> Result<Value> {
    let p = Project::open(lib, game)?;
    let log = |m: &str| ctx.log(m);
    let (old, was) = (crate::project::patch::old_copy(&p)?, p.in_place()?);
    if !was && !crate::project::inplace::start(&p, &log)? {
        return Err("This game can't use one folder: it isn't on the same drive as GameTL's library.".into());
    }
    let target = match build(ctx, lib, game) {
        Ok(t) => t,
        Err(why) => {
            let there = crate::store::path_str(&p.game()?);
            let written = p.meta("playable_copy")?.is_some_and(|c| c.as_str() == Some(there.as_str()));
            if !was && !written {
                crate::project::inplace::stop(&p)?; // nothing was written into the game yet: back to the separate copy
            }
            return Err(why);
        }
    };
    if let Some(old) = old {
        crate::project::patch::retire_copy(&p, &old, &log)?;
    }
    Ok(target)
}

/// The first scan of a new game.
pub fn scan_step(ctx: &TaskCtx, lib: &Library, game: &str) -> Result<Value> {
    step(ctx, lib, game, "scan")
}

/// overview.resume
fn resume(ctx: &TaskCtx, game: &str) -> Result<Value> {
    let lib = Library::open().map_err(|e| e.to_string())?;
    let p = Project::open(&lib, game)?;
    let client = Client::new(keystore::get_api_key(), 120.0).map_err(|e| e.message)?;
    Queue::new(&lib, &p, ctx, client)?.resume()
}

/// The translation mode: the one asked for, else the game's (queue settings), "auto" when none is saved.
fn mode_of(lib: &Library, p: &Project, mode: Option<&str>) -> Result<String> {
    Ok(match mode.filter(|m| !m.is_empty()) {
        Some(m) => m.to_string(),
        None => queue_settings(lib, p)?.get("mode").and_then(Value::as_str).unwrap_or("auto").to_string(),
    })
}

fn start(hub: &Arc<Hub>, game: &str, mode: String, redo: bool) -> Result<Value> {
    let owned = game.to_string();
    hub.start(Some(game), move |ctx| translate(ctx, &owned, &mode, redo))
}

/// m_run {game, action[, mode, redo]}.
pub fn run(lib: &Library, hub: &Arc<Hub>, p: &Map<String, Value>) -> Result<Value> {
    let action = p.get("action").and_then(Value::as_str).unwrap_or("").to_string();
    if matches!(action.as_str(), "scan" | "check" | "apply" | "validate") {
        let game = text(p, "game")?.to_string();
        return hub.start(Some(&game.clone()), move |ctx| {
            let lib = Library::open().map_err(|e| e.to_string())?;
            step(ctx, &lib, &game, &action)
        });
    }
    if matches!(action.as_str(), "build" | "onefolder") {
        let game = text(p, "game")?.to_string();
        return hub.start(Some(&game.clone()), move |ctx| {
            let lib = Library::open().map_err(|e| e.to_string())?;
            if action == "build" { build(ctx, &lib, &game) } else { onefolder(ctx, &lib, &game) }
        });
    }
    if !matches!(action.as_str(), "translate" | "resume") {
        return Err(format!("unknown action {action}"));
    }
    let action = Some(action.as_str());
    let game = text(p, "game")?.to_string();
    let pr = Project::open(lib, &game)?; // an unknown game fails now, not in the task
    if action == Some("resume") {
        return hub.start(Some(&game.clone()), move |ctx| resume(ctx, &game));
    }
    let mode = mode_of(lib, &pr, p.get("mode").and_then(Value::as_str))?;
    start(hub, &game, mode, p.get("redo").is_some_and(truthy))
}

/// m_translate: saves the Translate dialog's choices, then translates like the Overview's Translate.
pub fn translate_method(lib: &Library, hub: &Arc<Hub>, p: &Map<String, Value>) -> Result<Value> {
    let mode = text(p, "mode")?;
    let game = text(p, "game")?;
    let target = p.get("target").and_then(Value::as_str).filter(|t| !t.is_empty()).unwrap_or("English");
    let target = crate::pystr::strip(target).to_string();
    let low = target.to_lowercase();
    if ["japanese", "chinese", "mandarin", "cantonese"].iter().any(|w| low.contains(w)) {
        return Err("Translating into Japanese or Chinese is not supported yet: the checks look for leftover \
                    Japanese/Chinese text and would reject every line."
            .into());
    }
    if mode != "chat" && mode != "batch" {
        return Err(format!("unknown mode {}", crate::pystr::repr(mode)));
    }
    if keystore::get_api_key().is_none() {
        return Err("Connect to OpenRouter first: no API key is saved.".into());
    }
    let pr = Project::open(lib, game)?;
    // Project.set_languages, then set_queue_settings(mode, model)
    let mut queue = pr.meta("queue")?.and_then(|v| v.as_object().cloned()).unwrap_or_default();
    match p.get("source").and_then(Value::as_str).filter(|s| !s.is_empty() && *s != AUTO_LANG) {
        Some(s) => {
            queue.insert("source_lang".into(), Value::from(s));
        }
        None => {
            queue.shift_remove("source_lang");
        }
    }
    if !target.is_empty() {
        queue.insert("target_lang".into(), Value::from(target));
    }
    pr.set_meta("queue", &Value::Object(queue.clone()))?;
    queue.insert("mode".into(), Value::from(mode));
    if let Some(m) = p.get("model").filter(|m| !m.is_null()) {
        queue.insert("model".into(), m.clone());
    }
    pr.set_meta("queue", &Value::Object(queue))?;
    let mode = mode_of(lib, &pr, Some(mode))?;
    start(hub, game, mode, p.get("redo").is_some_and(truthy))
}

/// m_cancel {[game]}: stops that game's task, or every task.
pub fn cancel(hub: &Arc<Hub>, p: &Map<String, Value>) -> Value {
    json!({"cancelling": hub.cancel(p.get("game").and_then(Value::as_str))})
}
