//! Settings and Game Options (gametl/api.py m_settings, m_set_settings, m_options, m_set_options), and the
//! constants other parts of the engine share.
use crate::api::text;
use crate::library::{squash, truthy};
use crate::project::{Project, Result};
use crate::store::Library;
use crate::{adapters, pystr};
use serde_json::{Map, Value, json};

/// project.SCAN_VERSION: projects scanned by an older scanner get a "Scan Again" notice.
pub const SCAN_VERSION: i64 = 20;
/// patch.WRITER_VERSION and the news shown when an English copy was written by an older writer.
pub const WRITER_VERSION: i64 = 3;
pub const WRITER_NEWS: &str =
    "this version of GameTL writes a better English copy: long messages now stay inside the game's message box";
pub const DEFAULT_MODEL: &str = "deepseek/deepseek-v4-pro";
/// A text model GameTL offers, with what the 2026-11-26 test measured (docs/MODELS.md: a made-up RPG Maker game
/// through GameTL's own translate command): `stars` from reading the English (meaning, names, tone, codes in place),
/// `secs` for the 43-line sample with normal requests, `batch` whether OpenRouter accepted a Batch job for it.
pub struct TextModel {
    pub id: &'static str,
    pub name: &'static str,
    pub stars: u8,
    pub secs: f64,
    pub batch: bool,
}

const fn model(id: &'static str, name: &'static str, stars: u8, secs: f64, batch: bool) -> TextModel {
    TextModel { id, name, stars, secs, batch }
}

pub const TEXT_MODELS: &[TextModel] = &[
    model("deepseek/deepseek-v4-pro", "DeepSeek V4 Pro", 5, 9.8, false),
    model("openai/gpt-6.1-terra", "GPT-6.1 Terra", 5, 11.3, true),
    model("deepseek/deepseek-v4.1-flash", "DeepSeek V4.1 Flash", 4, 7.0, true),
    model("anthropic/claude-haiku-5.5", "Claude Haiku 5.5", 4, 9.3, true),
    model("openai/gpt-6-luna", "GPT-6 Luna", 4, 7.8, true),
    model("openai/gpt-5.4-mini", "GPT-5.4 Mini", 4, 7.6, false), // Batch only with your own OpenAI key
    model("moonshotai/kimi-k3.1-pro", "Kimi K3.1 Pro", 4, 12.6, true),
    model("tencent/hy4", "Tencent Hy4", 4, 9.3, false),
    model("tencent/hy4-flash", "Tencent Hy4 Flash", 4, 5.5, false),
    model("qwen/qwen3.8-flash", "Qwen3.8 Flash", 4, 10.6, false),
    model("qwen/qwen3.7-plus", "Qwen3.7 Plus", 4, 21.6, true),
    model("qwen/qwen4-max", "Qwen4 Max", 3, 10.9, false),
];

/// The ways the model list can be ranked, the first is the one shown first.
pub const RANKINGS: &[(&str, &str)] = &[
    ("value", "Best value"),
    ("quality", "Best quality"),
    ("cheapest", "Cheapest"),
    ("fastest", "Fastest"),
    ("batch", "Cheapest with Batch"),
];

/// "★★★★☆" for a model's stars.
pub fn stars(n: u8) -> String {
    (0..5).map(|i| if i < n { '★' } else { '☆' }).collect()
}

/// A model's (normal, Batch) cost in dollars, None when its price isn't known.
pub type Costs = (Option<f64>, Option<f64>);

/// Each ranking's order of the listed models (ids, best first), from what each costs here (`cost(id)`; an unknown
/// price ranks last on price).
/// Best value: the cheapest model within one star of the best. Best quality: most stars, then cheaper. Cheapest:
/// cheapest, then more stars. Fastest: quickest on the test. Cheapest with Batch: models that take Batch jobs first.
pub fn rankings(cost: &dyn Fn(&str) -> Costs) -> Map<String, Value> {
    let price = |m: &TextModel| cost(m.id).0.unwrap_or(f64::INFINITY);
    let batch = |m: &TextModel| if m.batch { cost(m.id).1.unwrap_or(f64::INFINITY) } else { f64::INFINITY };
    let best = TEXT_MODELS.iter().map(|m| m.stars).max().unwrap_or(0);
    let order = |key: &dyn Fn(&TextModel) -> (bool, f64, f64)| -> Value {
        let mut v: Vec<&TextModel> = TEXT_MODELS.iter().collect();
        v.sort_by(|a, b| key(a).partial_cmp(&key(b)).unwrap_or(std::cmp::Ordering::Equal));
        v.into_iter().map(|m| Value::from(m.id)).collect()
    };
    let mut out = Map::new();
    for (k, _) in RANKINGS {
        let o = match *k {
            "value" => order(&|m| (m.stars + 1 < best, price(m), -(m.stars as f64))),
            "quality" => order(&|m| (false, -(m.stars as f64), price(m))),
            "cheapest" => order(&|m| (false, price(m), -(m.stars as f64))),
            "fastest" => order(&|m| (false, m.secs, -(m.stars as f64))),
            _ => order(&|m| (!m.batch, batch(m), -(m.stars as f64))),
        };
        out.insert(k.to_string(), o);
    }
    out
}
/// Models that can't translate the way GameTL asks: OpenRouter refuses every request with "Reasoning is mandatory
/// for this endpoint and cannot be disabled" (GameTL sends reasoning off; checked with `probe` 2026-11-26). They are
/// never offered, and a saved one is replaced by the default model.
pub const CANT_TRANSLATE: &[&str] = &["google/gemini-3.8-flash", "anthropic/claude-sonnet-5.5"];

/// The model a translation uses: the saved one, unless it can't translate (then the default).
pub fn usable_model(saved: Option<&str>) -> &str {
    match saved {
        Some(m) if !m.is_empty() && !CANT_TRANSLATE.contains(&m) => m,
        _ => DEFAULT_MODEL,
    }
}
pub const DEFAULT_IMAGE_MODEL: &str = "openai/gpt-5-image-mini";
pub const IMAGE_MODELS: &[(&str, &str)] = &[
    ("openai/gpt-5-image-mini", "GPT-5 Image Mini — clean lettering, about 5¢ a box"),
    ("google/gemini-3.1-flash-image", "Nano Banana 2 — faster, about 7¢ a box"),
    ("google/gemini-3.1-flash-lite-image", "Nano Banana 2 Lite — cheapest, may change the font"),
    ("google/gemini-3-pro-image", "Nano Banana Pro"),
    ("openai/gpt-5.4-image-2", "GPT-5.4 Image 2 — slow, about 23¢ a box"),
];
pub const TARGET_LANGS: &[&str] = &[
    "English",
    "Thai",
    "Vietnamese",
    "Indonesian",
    "Malay",
    "Filipino",
    "Spanish",
    "Portuguese (Brazil)",
    "French",
    "German",
    "Italian",
    "Polish",
    "Russian",
    "Ukrainian",
    "Turkish",
    "Arabic",
    "Korean",
];
const APPEARANCES: &[(&str, &str)] = &[("system", "Automatic"), ("light", "Light"), ("dark", "Dark")];
/// inplace.SETTING: new games put the English into their own folder (default on).
pub const IN_PLACE_SETTING: &str = "english_in_place";

use crate::store::e;

/// Python's `str(value)` for what a window may send.
fn py_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => "None".into(),
        Value::Bool(b) => if *b { "True" } else { "False" }.into(),
        Value::Number(n) if n.is_f64() => crate::pyjson::float_repr(n.as_f64().unwrap_or(0.0)),
        other => crate::pyjson::dumps(other, false),
    }
}

fn py_repr(v: &Value) -> String {
    match v {
        Value::String(s) => pystr::repr(s),
        other => py_str(other),
    }
}

/// The Settings window's text models: "★★★★★ Claude Haiku 5.5", best quality first.
fn text_choices() -> Vec<(String, String)> {
    let mut v: Vec<&TextModel> = TEXT_MODELS.iter().collect();
    v.sort_by_key(|m| std::cmp::Reverse(m.stars));
    v.into_iter().map(|m| (m.id.to_string(), format!("{} {}", stars(m.stars), m.name))).collect()
}

/// The Settings window's choices: appearance, defaults for new games, models, background text finding.
pub fn settings(lib: &Library) -> Result<Value> {
    let d = queue_defaults(lib)?;
    let pick = |k: &str, default: &str| -> String {
        d.get(k).filter(|v| truthy(v)).map(py_str).unwrap_or_else(|| default.to_string())
    };
    let listed = |models: &[(String, String)], current: &str| -> Value {
        let mut out: Vec<Value> = models.iter().map(|(m, n)| json!({"id": m, "name": n})).collect();
        if !models.iter().any(|(m, _)| m == current) {
            out.push(json!({"id": current, "name": current}));
        }
        Value::Array(out)
    };
    let model = usable_model(Some(&pick("model", DEFAULT_MODEL))).to_string();
    let image_model = pick("image_model", DEFAULT_IMAGE_MODEL);
    let flag = |k: &str| -> Result<bool> { Ok(lib.get_setting(k).map_err(e)?.as_ref().is_none_or(truthy)) };
    let appearances: Map<String, Value> = APPEARANCES.iter().map(|(k, n)| (k.to_string(), Value::from(*n))).collect();
    Ok(json!({"appearance": lib.get_setting("appearance").map_err(e)?.unwrap_or(Value::from("system")),
              "appearances": appearances,
              "target_lang": d.get("target_lang").cloned().unwrap_or(Value::from("English")), "targets": TARGET_LANGS,
              "model": model, "models": listed(&text_choices(), &model),
              "rankings": RANKINGS.iter().map(|(k, n)| json!({"id": k, "name": n})).collect::<Vec<_>>(),
              "orders": crate::translation::translate::typical_rankings(lib)?,
              "image_model": image_model, "image_models": listed(&IMAGE_MODELS.iter().map(|(m, n)| (m.to_string(), n.to_string())).collect::<Vec<_>>(), &image_model),
              "english_in_place": flag(IN_PLACE_SETTING)?, "auto_find_text": flag("auto_find_text")?,
              "ask_first": lib.get_setting("ask_first").map_err(e)?.is_none_or(|v| truthy(&v))}))
}

fn queue_defaults(lib: &Library) -> Result<Map<String, Value>> {
    Ok(lib.get_setting("queue_defaults").map_err(e)?.and_then(|v| v.as_object().cloned()).unwrap_or_default())
}

pub fn set_settings(lib: &Library, change: &Map<String, Value>) -> Result<Value> {
    if let Some(a) = change.get("appearance") {
        if !a.as_str().is_some_and(|s| APPEARANCES.iter().any(|(k, _)| *k == s)) {
            return Err(format!("unknown appearance {}", py_repr(a)));
        }
        lib.set_setting("appearance", a).map_err(e)?;
    }
    for k in [IN_PLACE_SETTING, "auto_find_text", "ask_first"] {
        if let Some(v) = change.get(k) {
            lib.set_setting(k, &Value::Bool(truthy(v))).map_err(e)?;
        }
    }
    let mut d = queue_defaults(lib)?;
    if let Some(t) = change.get("target_lang") {
        let target = squash(&py_str(t));
        let target = if target.is_empty() { "English".to_string() } else { target };
        let low = target.to_lowercase();
        if ["japanese", "chinese", "mandarin", "cantonese"].iter().any(|x| low.contains(x)) {
            return Err("Translating into Japanese or Chinese is not supported yet.".into());
        }
        d.insert("target_lang".into(), Value::from(target));
    }
    for k in ["model", "image_model"] {
        if let Some(v) = change.get(k).filter(|v| truthy(v)) {
            d.insert(k.into(), Value::from(pystr::strip(&py_str(v))));
        }
    }
    lib.set_setting("queue_defaults", &Value::Object(d)).map_err(e)?;
    settings(lib)
}

/// Python's `int(value)` for an option value (whole numbers, numbers with decimals cut, number texts).
fn py_int(v: &Value) -> Result<i64> {
    match v {
        Value::Bool(b) => Ok(*b as i64),
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f.trunc() as i64)).ok_or("not a number".into()),
        Value::String(s) => pystr::strip(s)
            .parse::<i64>()
            .map_err(|_| format!("invalid literal for int() with base 10: {}", pystr::repr(s))),
        Value::Null => Err("int() argument must be a string or a number, not 'NoneType'".into()),
        _ => Err("int() argument must be a string or a number".into()),
    }
}

/// Game Options: the engine's options for this game (switches and numbers) with their values.
pub fn options(lib: &Library, p: &Map<String, Value>) -> Result<Value> {
    let pr = Project::open(lib, text(p, "game")?)?;
    let a = adapters::get(&pr.adapter)?;
    let saved = pr.meta("engine_options")?.and_then(|v| v.as_object().cloned()).unwrap_or_default();
    let mut out = Vec::new();
    for (k, default, desc) in a.options {
        let v = saved.get(*k).cloned().unwrap_or(default.json());
        let (kind, value) = match default {
            adapters::Opt::Bool(_) => ("bool", Value::Bool(truthy(&v))),
            adapters::Opt::Int(_) => ("int", Value::from(if truthy(&v) { py_int(&v)? } else { 0 })),
        };
        out.push(json!({"key": k, "text": desc, "kind": kind, "value": value}));
    }
    Ok(json!({"engine": a.name, "options": out}))
}

pub fn set_options(lib: &Library, p: &Map<String, Value>) -> Result<Value> {
    let pr = Project::open(lib, text(p, "game")?)?;
    let a = adapters::get(&pr.adapter)?;
    let Some(Value::Object(values)) = p.get("values") else { return Err("values must be a dictionary".into()) };
    let mut cur = pr.meta("engine_options")?.and_then(|v| v.as_object().cloned()).unwrap_or_default();
    let mut new = Map::new();
    for (k, v) in values {
        if let Some((_, default, _)) = a.options.iter().find(|(key, _, _)| key == k) {
            new.insert(
                k.clone(),
                match default {
                    adapters::Opt::Bool(_) => Value::Bool(truthy(v)),
                    adapters::Opt::Int(_) => Value::from(py_int(v)?.clamp(0, 4000)),
                },
            );
        }
    }
    cur.extend(new);
    pr.set_meta("engine_options", &Value::Object(cur))?;
    Ok(Value::Bool(true))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rankings_follow_stars_cost_and_speed() {
        // dollars for the same game, in proportion to OpenRouter's prices (input + output per million tokens)
        let price = |id: &str| -> Costs {
            match id {
                "deepseek/deepseek-v4-pro" => (Some(2.27), None),
                "deepseek/deepseek-v4.1-flash" => (Some(0.25), Some(0.20)),
                "openai/gpt-6-luna" => (Some(0.60), Some(0.30)),
                "qwen/qwen3.8-flash" => (Some(0.62), None),
                "anthropic/claude-haiku-5.5" => (Some(0.60), Some(0.30)),
                "openai/gpt-6.1-terra" => (Some(6.0), Some(3.0)),
                "openai/gpt-5.4-mini" => (Some(5.25), Some(2.6)),
                "qwen/qwen4-max" => (Some(5.69), None),
                "moonshotai/kimi-k3.1-pro" => (Some(8.64), Some(5.95)),
                "tencent/hy4" => (Some(1.67), None),
                "qwen/qwen3.7-plus" => (Some(1.60), Some(1.15)),
                "tencent/hy4-flash" => (Some(0.18), None),
                _ => (None, None),
            }
        };
        let r = rankings(&price);
        let first = |k: &str| r[k][0].as_str().unwrap().to_string();
        assert_eq!(first("value"), "tencent/hy4-flash"); // cheapest within one star of the best
        assert_eq!(first("quality"), "deepseek/deepseek-v4-pro"); // five stars, cheaper than GPT-6.1 Terra
        assert_eq!(first("cheapest"), "tencent/hy4-flash");
        assert_eq!(first("fastest"), "tencent/hy4-flash");
        assert_eq!(first("batch"), "deepseek/deepseek-v4.1-flash");
        assert!(r.values().all(|o| o.as_array().unwrap().len() == TEXT_MODELS.len()));
        // an unknown price ranks last on price
        let none = rankings(&|_| (None, None));
        assert_eq!(none["quality"][0], "deepseek/deepseek-v4-pro");
        assert_eq!(stars(4), "★★★★☆");
    }

    #[test]
    fn a_model_that_cant_translate_is_never_offered_or_used() {
        assert!(TEXT_MODELS.iter().all(|m| !CANT_TRANSLATE.contains(&m.id)));
        assert_eq!(usable_model(Some("google/gemini-3.8-flash")), DEFAULT_MODEL);
        assert_eq!(usable_model(Some("qwen/qwen3.7-plus")), "qwen/qwen3.7-plus");
        assert_eq!(usable_model(Some("")), DEFAULT_MODEL);
        assert_eq!(usable_model(None), DEFAULT_MODEL);
    }
}
