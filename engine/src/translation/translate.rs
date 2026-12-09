//! The Translate dialog's numbers and the OpenRouter key in Settings (gametl/api.py m_translate_info, m_set_key,
//! m_key_info, m_clear_key; queue.py untranslated_segments / chunk / estimate).
use crate::api::text;
use crate::keystore::{self, KEY_STORE};
use crate::library::truthy;
use crate::project::{Project, Result};
use crate::settings::{DEFAULT_MODEL, TARGET_LANGS, TEXT_MODELS};
use crate::store::Library;
use crate::translation::provider::{self, Client};
use crate::translation::queue::{Segment, untranslated_segments};
use serde_json::{Map, Value, json};
use std::sync::atomic::{AtomicBool, Ordering};

pub const METHODS: &[&str] = &["translate_info", "set_key", "key_info", "clear_key"];
const AUTO_LANG: &str = "Auto-detect";
const SOURCE_LANGS: &[&str] = &[AUTO_LANG, "Japanese", "Chinese (Simplified)", "Chinese (Traditional)"];

/// project.QUEUE_DEFAULTS: how translating runs unless the library or the game says otherwise.
pub fn queue_defaults() -> Map<String, Value> {
    let v = json!({
        "model": "deepseek/deepseek-v4-pro", "mode": "chat", "chunk_items": 40, "chunk_chars": 6000,
        "batch_max_requests": 250, "chat_workers": 4, "max_tokens": 8192, "temperature": 0.2,
        "target_lang": "English", "source_lang": "Japanese", "poll_interval": 30, "provider_order": [],
        "allow_fallbacks": true, "style": "", "image_model": "openai/gpt-5-image-mini",
    });
    v.as_object().cloned().unwrap_or_default()
}

use crate::store::e;

/// Project.queue_settings: the defaults, the library's choices, the game's own, and the source language.
pub fn queue_settings(lib: &Library, p: &Project) -> Result<Map<String, Value>> {
    let mut s = queue_defaults();
    if let Some(Value::Object(d)) = lib.get_setting("queue_defaults").map_err(e)? {
        s.extend(d);
    }
    if let Some(Value::Object(q)) = p.meta("queue")? {
        s.extend(q);
    }
    s.insert("source_lang".into(), Value::from(p.source_language()?));
    Ok(s)
}

fn int_of(v: Option<&Value>, default: i64) -> i64 {
    match v {
        Some(Value::Number(n)) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)).unwrap_or(default),
        Some(Value::String(s)) => s.trim().parse().unwrap_or(default),
        _ => default,
    }
}

/// queue.chunk: how many requests the segments make (at most `items` texts and about `chars` characters each).
fn requests(segs: &[Segment], items: i64, chars: i64) -> usize {
    let (mut out, mut cur, mut n) = (0, 0i64, 0i64);
    for s in segs {
        let len = s.source.chars().count() as i64;
        if cur > 0 && (cur >= items || n + len > chars) {
            out += 1;
            cur = 0;
            n = 0;
        }
        cur += 1;
        n += len;
    }
    out + usize::from(cur > 0)
}

/// queue.estimate: requests, tokens and cost of translating `segs` with `model`.
fn estimate(segs: &[Segment], model: &str, s: &Map<String, Value>, pricing: &Map<String, Value>) -> Value {
    let chars: i64 = segs.iter().map(|x| x.source.chars().count() as i64).sum();
    let ctx: i64 = segs.iter().map(|x| x.context.chars().count() as i64).sum();
    let chunks = requests(segs, int_of(s.get("chunk_items"), 40), int_of(s.get("chunk_chars"), 6000));
    let overhead = 1100 * chunks as i64; // the prompt, the earlier lines and the name sheet each request carries
    let in_tok = (chars as f64 * 1.3 + ctx as f64 * 0.5 + overhead as f64) as i64;
    let out_tok = (chars as f64 * 1.6) as i64;
    let price = |v: Option<&Value>| -> Option<f64> {
        match v {
            None => Some(0.0), // float(pr.get("prompt", 0)); float(None) fails: no cost
            Some(Value::Null) => None,
            Some(Value::Number(n)) => n.as_f64(),
            Some(Value::String(t)) => t.trim().parse().ok(),
            Some(Value::Bool(b)) => Some(*b as i64 as f64),
            _ => None,
        }
    };
    let cost = |key: &str| -> Option<f64> {
        let pr = pricing.get(key).filter(|p| truthy(p))?;
        let (pi, po) = (price(pr.get("prompt"))?, price(pr.get("completion"))?);
        // Python's round(x, 4)
        format!("{:.4}", in_tok as f64 * pi + out_tok as f64 * po).parse().ok()
    };
    json!({"units": segs.iter().map(|x| x.uids.len()).sum::<usize>(), "characters": chars, "requests": chunks,
           "cost_chat_usd": cost(model), "cost_batch_usd": cost(&format!("{model}:batch"))})
}

/// queue.estimate in full, as the command line shows it: the prices the probe saved.
pub fn estimate_full(segs: &[Segment], model: &str, s: &Map<String, Value>, pricing: &Map<String, Value>) -> Value {
    let chars: i64 = segs.iter().map(|x| x.source.chars().count() as i64).sum();
    let ctx: i64 = segs.iter().map(|x| x.context.chars().count() as i64).sum();
    let chunks = requests(segs, int_of(s.get("chunk_items"), 40), int_of(s.get("chunk_chars"), 6000));
    let in_tok = (chars as f64 * 1.3 + ctx as f64 * 0.5 + (700 * chunks as i64) as f64) as i64;
    let out_tok = (chars as f64 * 1.6) as i64;
    let short = estimate(segs, model, s, pricing);
    let (chat, batch) = (short["cost_chat_usd"].clone(), short["cost_batch_usd"].clone());
    let source = if pricing.is_empty() { "run Probe to fetch prices" } else { "OpenRouter model catalog (probe)" };
    let mut out = json!({"segments": segs.len(), "units": short["units"], "characters": chars, "requests": chunks,
                         "input_tokens_est": in_tok, "output_tokens_est": out_tok, "cost_chat_usd": chat,
                         "cost_batch_usd": batch, "pricing_source": source});
    if let (Some(c), Some(b)) = (chat.as_f64(), batch.as_f64())
        && b > c
    {
        out["note"] = json!(
            "Batch is currently MORE expensive than normal chat for this model and can take hours; choose mode 'chat' \
             for speed and cost, or keep 'auto' for the Batch-first workflow."
        );
    }
    out
}

/// The prices saved by the last fetch and when they were fetched (never downloads).
fn saved_prices(lib: &Library) -> Result<(Map<String, Value>, f64)> {
    let saved = lib.get_setting("model_prices").map_err(e)?.and_then(|v| v.as_object().cloned()).unwrap_or_default();
    let prices = saved.get("prices").and_then(Value::as_object).cloned().unwrap_or_default();
    Ok((prices, saved.get("at").and_then(Value::as_f64).unwrap_or(0.0)))
}

/// OpenRouter's prices of the offered text models, fetched at most once a day ({} when offline). Day-old prices are
/// answered at once and refreshed behind: the engine answers one request at a time, so waiting would stall the window.
fn prices(lib: &Library) -> Result<Map<String, Value>> {
    let (saved_prices, at) = saved_prices(lib)?;
    // a model added to the list since the last fetch has no price yet: fetch again
    let complete = TEXT_MODELS.iter().all(|m| saved_prices.contains_key(m.id));
    if saved_prices.is_empty() || !complete {
        return fetch_prices(lib, saved_prices);
    }
    static REFRESHING: AtomicBool = AtomicBool::new(false);
    if crate::store::now() - at >= 24.0 * 3600.0 && !REFRESHING.swap(true, Ordering::SeqCst) {
        let old = saved_prices.clone();
        std::thread::spawn(move || {
            if let Ok(lib) = Library::open() {
                let _ = fetch_prices(&lib, old);
            }
            REFRESHING.store(false, Ordering::SeqCst);
        });
    }
    Ok(saved_prices)
}

fn fetch_prices(lib: &Library, saved_prices: Map<String, Value>) -> Result<Map<String, Value>> {
    let Ok(every) = provider::catalog_prices(keystore::get_api_key().as_deref()) else { return Ok(saved_prices) };
    let wanted: Vec<String> = TEXT_MODELS.iter().flat_map(|m| [m.id.to_string(), format!("{}:batch", m.id)]).collect();
    let kept: Map<String, Value> = every.into_iter().filter(|(k, _)| wanted.contains(k)).collect();
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs_f64();
    lib.set_setting("model_prices", &json!({"at": t, "prices": kept})).map_err(e)?;
    Ok(kept)
}

/// Each ranking's order of the text models when no game is at hand (Settings): costs from OpenRouter's prices for
/// one typical line, as `estimate` counts tokens (1.3 in, 1.6 out per character). Only the saved prices: Settings
/// must open at once, offline too.
pub fn typical_rankings(lib: &Library) -> Result<Map<String, Value>> {
    let (pricing, _) = saved_prices(lib)?;
    let num = |v: Option<&Value>| match v {
        Some(Value::String(t)) => t.trim().parse::<f64>().ok(),
        Some(v) => v.as_f64(),
        None => None,
    };
    let cost = |key: &str| -> Option<f64> {
        let pr = pricing.get(key)?;
        Some(1.3 * num(pr.get("prompt"))? + 1.6 * num(pr.get("completion"))?)
    };
    Ok(crate::settings::rankings(&|id| (cost(id), cost(&format!("{id}:batch")))))
}

/// What the Translate dialog shows: lines left, languages, the models with what each would cost (normal and Batch),
/// the saved choices, lines already translated (for "start over") and whether an API key is set.
fn translate_info(lib: &Library, game: &str) -> Result<Value> {
    let pricing = prices(lib)?;
    let p = Project::open(lib, game)?;
    let s = queue_settings(lib, &p)?;
    let (segs, every) = (untranslated_segments(&p, false)?, untranslated_segments(&p, true)?);
    let current = crate::settings::usable_model(s.get("model").and_then(Value::as_str)).to_string();
    let mut ids: Vec<String> = TEXT_MODELS.iter().map(|m| m.id.to_string()).collect();
    if !ids.contains(&current) {
        ids.push(current.clone());
    }
    let mut models = Vec::new();
    let mut last = Value::Null;
    for mid in &ids {
        let again = estimate(&every, mid, &s, &pricing); // "start over": the AI's lines are sent again too
        let est = estimate(&segs, mid, &s, &pricing);
        let listed = TEXT_MODELS.iter().find(|m| m.id == mid);
        models.push(
            json!({"id": mid, "name": listed.map_or(mid.as_str(), |m| m.name), "default": mid == DEFAULT_MODEL,
                           "stars": listed.map(|m| m.stars), "batch_ok": listed.is_some_and(|m| m.batch),
                           "chat": est["cost_chat_usd"], "batch": est["cost_batch_usd"],
                           "redo_chat": again["cost_chat_usd"], "redo_batch": again["cost_batch_usd"]}),
        );
        last = est;
    }
    // rankings by what each model costs for this game's remaining lines
    let costs: std::collections::HashMap<String, (Option<f64>, Option<f64>)> = models
        .iter()
        .map(|m| (m["id"].as_str().unwrap_or("").to_string(), (m["chat"].as_f64(), m["batch"].as_f64())))
        .collect();
    let orders = crate::settings::rankings(&|id| costs.get(id).copied().unwrap_or((None, None)));
    for m in &mut models {
        let id = m["id"].clone();
        let badges: Vec<&str> = crate::settings::RANKINGS
            .iter()
            .filter(|(k, _)| orders.get(*k).and_then(|o| o.get(0)) == Some(&id))
            .map(|(_, name)| *name)
            .collect();
        m["badges"] = json!(badges);
    }
    let rankings: Vec<Value> = crate::settings::RANKINGS.iter().map(|(k, n)| json!({"id": k, "name": n})).collect();
    let done = p.count("SELECT COUNT(*) n FROM translations WHERE status IN ('machine', 'imported')", &[])?;
    let queue = p.meta("queue")?.and_then(|v| v.as_object().cloned()).unwrap_or_default();
    let source = queue.get("source_lang").filter(|v| truthy(v)).cloned().unwrap_or(Value::from(AUTO_LANG));
    let detected = p.meta("source_language")?.filter(truthy).unwrap_or(Value::from("Japanese"));
    let mode = if s.get("mode").and_then(Value::as_str) == Some("batch") { "batch" } else { "chat" };
    Ok(json!({"lines": last["units"], "characters": last["characters"], "requests": last["requests"],
              "models": models, "model": current, "mode": mode, "rankings": rankings, "orders": orders, "done": done, "source": source,
              "detected": detected, "sources": SOURCE_LANGS, "target": p.target_language(lib)?,
              "targets": TARGET_LANGS, "key": keystore::get_api_key().is_some(), "key_store": KEY_STORE,
              // lines GameTL isn't sure are shown in the game: not translated unless chosen
              "unsure": p.progress()?.get("needs_review").cloned().unwrap_or(Value::from(0))}))
}

/// secrets.check_api_key: (Some(true), label) accepted · (Some(false), reason) refused · (None, reason) not checked.
fn check_api_key(key: &str) -> (Option<bool>, String) {
    let c = match Client::new(Some(key.to_string()), 20.0) {
        Ok(c) => c,
        Err(err) => return (None, err.message),
    };
    match c.key_info() {
        Ok(info) => (
            Some(true),
            info.get("label").filter(|l| truthy(l)).map_or("key accepted".to_string(), |l| match l {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            }),
        ),
        Err(err) if matches!(err.status, Some(401 | 403)) => {
            let last = err.message.splitn(3, ": ").last().unwrap_or("").to_string();
            (Some(false), format!("OpenRouter did not accept this key ({last})."))
        }
        Err(err) => (None, err.message),
    }
}

/// Checks an OpenRouter API key with OpenRouter and keeps it in Credential Manager.
fn set_key(key: &str) -> Result<Value> {
    let key = keystore::clean_key(key);
    if key.is_empty() {
        return Err("Paste the key first.".into());
    }
    let (ok, why) = check_api_key(&key);
    if ok == Some(false) {
        return Err(format!("{why} Copy it again from openrouter.ai/keys — the whole key starts with sk-or-v1-."));
    }
    keystore::set_api_key(&key)?;
    let note = if ok == Some(true) {
        Value::Null
    } else {
        Value::from(format!("Saved, but it could not be checked right now. {why}"))
    };
    Ok(json!({"checked": ok == Some(true), "note": note}))
}

/// What Settings shows about the OpenRouter key: saved or not, where, and what OpenRouter says about it (its name,
/// what it used, its spending limit). The key itself is never sent to the window.
fn key_info() -> Result<Value> {
    let key = keystore::get_api_key();
    let mut out = json!({"key": key.is_some(), "store": KEY_STORE, "env": keystore::env_key().is_some(),
                         "account": null, "problem": null});
    if key.is_none() {
        return Ok(out);
    }
    match Client::new(key, 120.0).and_then(|c| c.key_info()) {
        Ok(d) => {
            let keys = ["label", "usage", "usage_monthly", "limit", "limit_remaining", "limit_reset", "is_free_tier"];
            let account: Map<String, Value> =
                keys.iter().map(|k| (k.to_string(), d.get(*k).cloned().unwrap_or(Value::Null))).collect();
            out["account"] = Value::Object(account);
        }
        Err(err) => {
            out["problem"] = Value::from(if matches!(err.status, Some(401 | 403)) {
                "OpenRouter did not accept the saved key. Change it.".to_string()
            } else {
                format!("Couldn't reach OpenRouter right now ({err}).")
            });
        }
    }
    Ok(out)
}

pub fn call(method: &str, lib: &Library, p: &Map<String, Value>) -> Result<Value> {
    match method {
        "translate_info" => translate_info(lib, text(p, "game")?),
        "set_key" => set_key(text(p, "key")?),
        "key_info" => key_info(),
        "clear_key" => {
            keystore::clear_api_key();
            Ok(json!({"key": keystore::get_api_key().is_some(), "env": keystore::env_key().is_some()}))
        }
        _ => Err(format!("unknown method {method:?}")),
    }
}
