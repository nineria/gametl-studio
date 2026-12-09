//! Settings: translation options, the OpenRouter key, appearance.
use super::*;
use crate::forms::{Field, choices, options, string};
use crate::workflows::{key_line, money};
use std::path::Path;

impl Studio {
    pub(super) fn translation(&self, game: String, w: &Window, cx: &mut Context<Self>) {
        self.offer_translation(game, false, w, cx)
    }

    /// The Translate dialog. `quiet` (right after adding a game): nothing is said when there is nothing to translate.
    pub(super) fn offer_translation(
        &self,
        game: String,
        quiet: bool,
        w: &Window,
        cx: &mut Context<Self>,
    ) {
        let params = json!({"game": game});
        self.request_global(
            move |e| e.call::<Value>("translate_info", params),
            move |s, info, w, cx| {
                let info = match info {
                    Ok(info) => info,
                    Err(e) => return s.message(format!("{e:#}"), cx),
                };
                if quiet && (info["lines"] == 0 || info["key"] != true) {
                    // right after adding: only a dialog that can start straight away, never a key prompt
                } else if info["lines"] == 0 && info["done"] == 0 {
                    {
                        s.message("There are no lines queued for translation.", cx);
                    }
                } else if info["key"] == true {
                    s.translation_options(game, info, cx);
                } else {
                    s.key_form(
                        w,
                        cx,
                        None,
                        Box::new(move |s, _, cx| s.translation_options(game, info, cx)),
                    );
                }
            },
            w,
            cx,
        );
    }

    /// "Translate 305 lines · about $0.40" with one button; the model and the rest are behind Change Options.
    /// Nothing left to translate (only starting over): the options straight away.
    pub(super) fn translation_options(
        &mut self,
        game: String,
        info: Value,
        cx: &mut Context<Self>,
    ) {
        let remaining = info["lines"].as_u64().unwrap_or(0);
        if remaining == 0 {
            return self.translation_choices(game, info, cx);
        }
        let unsure = info["unsure"].as_u64().unwrap_or(0);
        let mut fields = vec![];
        if unsure > 0 {
            fields.push(Field::flag(
                "unsure",
                &format!(
                    "Also translate the {} lines GameTL isn't sure are shown in the game",
                    count(unsure)
                ),
                false,
            ));
        }
        fields.push(Field::flag(
            "build",
            "Make the English game when the translation is done",
            true,
        ));
        let description = format!(
            "{}\nOpenRouter bills your account for this.",
            price_line(&info).unwrap_or_default()
        );
        let choices = (game.clone(), info.clone());
        self.form(
            "Translate Game",
            description,
            fields,
            "Translate",
            move |s, p, w, cx| {
                if p["unsure"] == true {
                    // add them to the queue first, then show the new price
                    return s.decide_unsure(game, true, Some("translate"), w, cx);
                }
                let params = json!({"game": game, "model": info["model"], "mode": info["mode"],
                                    "source": info["source"], "target": info["target"], "redo": false});
                s.task_then("Translating".into(), "translate", params, p["build"] == true, w, cx)
            },
            cx,
        );
        if let Some(form) = &mut self.form {
            form.alt = Some((
                "Change Options",
                Box::new(move |s, _, _, cx| s.translation_choices(choices.0, choices.1, cx)),
            ));
        }
    }

    /// The Translate dialog with every choice: model, speed, languages, starting over.
    pub(super) fn translation_choices(
        &mut self,
        game: String,
        info: Value,
        cx: &mut Context<Self>,
    ) {
        let remaining = info["lines"].as_u64().unwrap_or(0);
        let done = info["done"].as_u64().unwrap_or(0);
        let models: Vec<(Value, String)> = info["models"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|m| {
                // "★★★★★ Claude Haiku 5.5 — Best quality · Fast $0.12 · Batch $0.06"
                let stars = m["stars"]
                    .as_u64()
                    .map(|n| {
                        (0..5)
                            .map(|i| if i < n { '★' } else { '☆' })
                            .collect::<String>()
                            + " "
                    })
                    .unwrap_or_default();
                let mut label = format!(
                    "{stars}{}{}",
                    string(&m["name"]),
                    if m["default"] == true {
                        " (default)"
                    } else {
                        ""
                    }
                );
                let badges: Vec<&str> = m["badges"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect();
                if !badges.is_empty() {
                    label.push_str(&format!(" — {}", badges.join(", ")));
                }
                for (key, speed) in [("chat", "Fast"), ("batch", "Batch")] {
                    if let Some(usd) = m[key].as_f64() {
                        label.push_str(&format!(" · {speed} {}", money(usd)));
                    }
                }
                (m["id"].clone(), label)
            })
            .collect();
        let detected = string(&info["detected"]).to_owned();
        let sources: Vec<(Value, String)> = choices(&info["sources"])
            .into_iter()
            .map(|(v, name)| {
                if name == "Auto-detect" && !detected.is_empty() {
                    (v, format!("Auto-detect ({detected})"))
                } else {
                    (v, name)
                }
            })
            .collect();
        let mut fields = vec![
            Field::choice(
                "rank",
                "Rank models by",
                json!("value"),
                choices(&info["rankings"]),
            ),
            Field::choice("model", "Text model", info["model"].clone(), models)
                .ordered_by("rank", info["orders"].clone()),
            Field::choice(
                "mode",
                "Speed",
                info["mode"].clone(),
                options(&[
                    ("chat", "Fast: starts now"),
                    ("batch", "Batch: about half price, can take hours"),
                ]),
            ),
            Field::choice("source", "Source language", info["source"].clone(), sources),
            Field::choice(
                "target",
                "Target language",
                info["target"].clone(),
                choices(&info["targets"]),
            ),
        ];
        if done > 0 && remaining > 0 {
            fields.push(Field::flag(
                "redo",
                &format!("Start over, including {done} machine or imported translations"),
                false,
            ));
        }
        let summary = if remaining == 0 {
            format!(
                "All queued lines have translations. You can start over with {done} machine or imported translations."
            )
        } else {
            format!(
                "{remaining} remaining lines · {} characters",
                info["characters"]
            )
        };
        let review_label = if remaining == 0 {
            "Review Restart"
        } else {
            "Review Cost"
        };
        let price_info = info.clone();
        let live = move |p: &Value| {
            let redo = remaining == 0 || p["redo"] == true;
            let mode = string(&p["mode"]);
            let Some(model) = price_info["models"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|m| m["id"] == p["model"])
            else {
                return "Price unknown".into();
            };
            let cost = |speed: &str| {
                model[if redo {
                    format!("redo_{speed}")
                } else {
                    speed.to_owned()
                }]
                .as_f64()
            };
            if remaining == 0 && !redo {
                return "Nothing left to translate. Tick Start over to translate them all again."
                    .into();
            }
            let mut line = match cost(mode) {
                None => {
                    "Price unknown: OpenRouter's price list couldn't be read right now.".to_owned()
                }
                Some(usd) if usd < 0.01 => "Less than $0.01".to_owned(),
                Some(usd) => format!("About ${usd:.2}"),
            };
            line.push_str(&format!(
                "\nwith {} · {}{}",
                string(&model["name"]),
                if mode == "batch" { "Batch" } else { "Fast" },
                if redo {
                    format!(" · including the {done} lines done before")
                } else {
                    String::new()
                }
            ));
            if cost("batch").unwrap_or(0.0) > cost("chat").unwrap_or(f64::INFINITY) {
                line.push_str("\nBatch costs more than Fast with this model.");
            }
            line
        };
        self.form(
            "Translate Game",
            summary,
            fields,
            review_label,
            move |s, mut params, _, cx| {
                let redo = remaining == 0 || params["redo"] == true;
                let mode = string(&params["mode"]);
                let speed = if mode == "chat" { "Fast" } else { "Batch" };
                let cost_key = if redo { format!("redo_{mode}") } else { mode.to_owned() };
                let model = info["models"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|m| m["id"] == params["model"]);
                let estimate = match model.and_then(|m| m[&cost_key].as_f64()) {
                    Some(n) if n > 0.0 && n < 0.01 => "Estimated charge under $0.01".into(),
                    Some(n) => format!("Estimated charge ${n:.2}"),
                    None => "Price estimate unavailable".into(),
                };
                let mut summary = format!(
                    "{} · {speed}\n{} → {}\n{estimate}\nOpenRouter bills your account for this translation.",
                    model.map_or(string(&params["model"]), |m| string(&m["name"])),
                    string(&params["source"]), string(&params["target"]),
                );
                if redo {
                    summary.push_str(&format!(
                        "\nStarting over clears {done} machine or imported translations. Your edits and approved translations are kept."
                    ));
                }
                params["game"] = json!(game);
                params["redo"] = json!(redo);
                if let Some(o) = params.as_object_mut() {
                    o.remove("rank"); // only orders the list in the dialog
                }
                s.form(
                    if redo { "Start Translation Over?" } else { "Start Translation?" },
                    summary,
                    vec![],
                    if redo { "Start Over" } else { "Translate" },
                    move |s, _, w, cx| s.task("Translating", "translate", params, w, cx),
                    cx,
                );
            },
            cx,
        );
        if let Some(form) = &mut self.form {
            form.live = Some(Box::new(live));
        }
    }

    pub(super) fn key_form(
        &mut self,
        w: &mut Window,
        cx: &mut Context<Self>,
        problem: Option<String>,
        connected: StudioAction,
    ) {
        let field = Field::input("key", "API key", "", true, w, cx);
        self.form(
            "Connect to OpenRouter",
            problem.unwrap_or_else(|| {
                "GameTL saves the key in your operating system’s credential store.".into()
            }),
            vec![field],
            "Connect",
            move |s, p, w, cx| {
                let generation = s.generation;
                s.request_global(
                    move |e| e.call::<Value>("set_key", p),
                    move |s, result, w, cx| {
                        if s.generation != generation {
                            return;
                        }
                        match result {
                            Ok(r) => {
                                s.message(r["note"].as_str().unwrap_or("Key saved"), cx);
                                connected(s, w, cx);
                            }
                            Err(e) => s.key_form(w, cx, Some(e.to_string()), connected),
                        }
                    },
                    w,
                    cx,
                );
            },
            cx,
        )
    }

    pub(super) fn appearance(v: &Value, w: &mut Window, cx: &mut App) {
        use gpui_component::{Theme, ThemeMode};
        match string(v) {
            "dark" => Theme::change(ThemeMode::Dark, Some(w), cx),
            "light" => Theme::change(ThemeMode::Light, Some(w), cx),
            _ => Theme::sync_system_appearance(Some(w), cx),
        }
        crate::look::paint(cx);
        w.refresh();
    }

    pub(super) fn settings(&self, w: &Window, cx: &mut Context<Self>) {
        self.request(
            |e| {
                Ok((
                    e.call::<Value>("settings", json!({}))?,
                    e.call::<Value>("hello", json!({}))?,
                    // OpenRouter may be unreachable: Settings still opens.
                    e.call::<Value>("key_info", json!({})).ok(),
                ))
            },
            |s, r, _, cx| {
            let (v, hello, key) = match r {
                Ok(r) => r,
                Err(e) => return s.message(format!("{e:#}"), cx),
            };
            let logs = string(&hello["logs"]).to_owned();
            let mut about = vec![
                "Defaults for new translations and games. Press F1 for keyboard shortcuts.".to_owned(),
                format!("Library folder · {}", string(&hello["home"])),
            ];
            if let Some(key) = &key {
                about.push(format!("OpenRouter · {}", key_line(key)));
                if key["account"]["limit_remaining"].as_f64().is_some_and(|left| left <= 0.0) {
                    about.push(
                        "This key has used up its spending limit, so OpenRouter refuses new translations. Raise \
                         the limit at openrouter.ai/settings/keys (or wait for it to reset), or use another key."
                            .into(),
                    );
                }
            }
            let fields = vec![
                Field::heading("General"),
                Field::choice(
                    "appearance",
                    "Appearance",
                    v["appearance"].clone(),
                    choices(&v["appearances"]),
                ),
                Field::flag(
                    "ask_first",
                    "Ask before right-click picture changes",
                    v["ask_first"] != false,
                ),
                Field::heading("Translation"),
                Field::choice(
                    "target_lang",
                    "Translation language",
                    v["target_lang"].clone(),
                    choices(&v["targets"]),
                ),
                Field::choice(
                    "rank",
                    "Rank models by",
                    json!("value"),
                    choices(&v["rankings"]),
                ),
                Field::choice(
                    "model",
                    "Text model",
                    v["model"].clone(),
                    choices(&v["models"]),
                )
                .ordered_by("rank", v["orders"].clone()),
                Field::choice(
                    "image_model",
                    "Picture model",
                    v["image_model"].clone(),
                    choices(&v["image_models"]),
                ),
                Field::flag(
                    "english_in_place",
                    "Write English in the game folder",
                    v["english_in_place"] == true,
                ),
                Field::flag(
                    "auto_find_text",
                    "Find picture text automatically",
                    v["auto_find_text"] == true,
                ),
                Field::heading("OpenRouter"),
                Field::choice(
                    "account",
                    "Account",
                    json!("keep"),
                    options(&[
                        ("keep", "Keep current key"),
                        ("info", "View Account Usage…"),
                        ("change", "Change Key…"),
                        ("clear", "Remove Saved Key…"),
                        ("logs", "Show the Logs Folder"),
                        ("library", "Use Another Library Folder…"),
                    ]),
                ),
            ];
            s.form(
                "Settings",
                about.join("\n"),
                fields,
                "Save Settings",
                move |s, mut p, w, cx| {
                    let account = p.as_object_mut().unwrap().remove("account").unwrap();
                    p.as_object_mut().unwrap().remove("rank"); // only orders the list
                    if account == "logs" && !logs.is_empty() {
                        cx.open_with_system(Path::new(&logs));
                    }
                    if account == "library" {
                        return s.library_location(w, cx);
                    }
                    let appearance = p["appearance"].clone();
                    s.ask_first = p["ask_first"] != false;
                    s.rpc("set_settings", p, w, cx, move |s, _, w, cx| {
                        Self::appearance(&appearance, w, cx);
                        s.message("Settings saved", cx);
                        if account == "change" {
                            s.key_form(w, cx, None, Box::new(|_, _, _| {}))
                        } else if account == "info" {
                            s.rpc("key_info", json!({}), w, cx, |s, r, _, cx| {
                                let a = &r["account"];
                                let mut info = Vec::new();
                                info.push(if r["key"] == true {
                                    format!(
                                        "Key source · {}",
                                        if r["env"] == true {
                                            "Environment"
                                        } else {
                                            string(&r["store"])
                                        }
                                    )
                                } else {
                                    "No key saved".into()
                                });
                                for (k, label) in
                                    [("usage", "Usage"), ("limit_remaining", "Remaining credit")]
                                {
                                    if let Some(value) = a[k].as_f64() {
                                        info.push(format!("{label} · ${value:.2}"));
                                    }
                                }
                                if let Some(problem) = r["problem"].as_str() {
                                    info.push(problem.into());
                                }
                                s.info_form("OpenRouter account", info.join("\n"), "Done", cx)
                            })
                        } else if account == "clear" {
                            s.form(
                                "Remove Saved Key?",
                                "Translation and redraw require an OpenRouter key.",
                                vec![],
                                "Remove Key",
                                |s, _, w, cx| {
                                    s.rpc("clear_key", json!({}), w, cx, |s, _, _, cx| {
                                        s.message("Saved key removed", cx)
                                    })
                                },
                                cx,
                            )
                        }
                    });
                },
                cx,
            )
            },
            w,
            cx,
        );
    }
}

impl Studio {
    /// Every line GameTL isn't sure is shown in the game, translated or left as it is in one go. `then`
    /// "translate": the Translate dialog opens again with the new price.
    pub(super) fn decide_unsure(
        &mut self,
        game: String,
        translate: bool,
        then: Option<&'static str>,
        w: &Window,
        cx: &mut Context<Self>,
    ) {
        self.rpc(
            "lines",
            json!({"game": game}),
            w,
            cx,
            move |s, lines, w, cx| {
                let uids: Vec<&Value> = lines["rows"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|r| r[1] == "decide")
                    .map(|r| &r[0])
                    .collect();
                let n = uids.len() as u64;
                let params = json!({"game": game, "uids": uids, "translate": translate});
                s.rpc("decide", params, w, cx, move |s, _, w, cx| {
                    s.message(
                        if translate {
                            format!("{} more lines will be translated", count(n))
                        } else {
                            format!("{} lines left untranslated", count(n))
                        },
                        cx,
                    );
                    s.offer_undo(cx);
                    match then {
                        Some("translate") => s.translation(game, w, cx),
                        _ => s.refresh_view(w, cx),
                    }
                });
            },
        );
    }
}

/// "Translate 305 lines · about $0.40 with DeepSeek V4 Pro (Fast)", from `translate_info`.
pub(super) fn price_line(info: &Value) -> Option<String> {
    let lines = info["lines"].as_u64().filter(|n| *n > 0)?;
    let mode = string(&info["mode"]);
    let model = info["models"]
        .as_array()?
        .iter()
        .find(|m| m["id"] == info["model"])?;
    let cost = match model[mode].as_f64() {
        None => "price unknown".to_owned(),
        Some(usd) if usd < 0.01 => "under $0.01".to_owned(),
        Some(usd) => format!("about ${usd:.2}"),
    };
    Some(format!(
        "Translate {} {} · {cost} with {} ({})",
        count(lines),
        if lines == 1 { "line" } else { "lines" },
        string(&model["name"]),
        if mode == "batch" { "Batch" } else { "Fast" }
    ))
}
