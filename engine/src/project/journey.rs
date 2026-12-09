//! The Overview (gametl/overview.py journey + api.m_overview): where a game is in Scan → Translate → Check → Play,
//! what to do next, and what needs attention.
use crate::library::{folder_warnings_cached, resolve, thousands as n, truthy};
use crate::project::{Project, Result};
use crate::settings::{SCAN_VERSION, WRITER_NEWS, WRITER_VERSION};
use crate::store::{Library, path_str};
use crate::{adapters, pystr};
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};

const ACTIVE_JOBS: &str = "'submitted', 'in_progress', 'submitting', 'unknown', 'prepared'";

fn get_i(v: &Value, k: &str) -> i64 {
    v.get(k).and_then(Value::as_i64).unwrap_or(0)
}

fn num(v: Option<&Value>) -> f64 {
    v.and_then(Value::as_f64).unwrap_or(0.0)
}

/// The game's separate "(English)" copy when it has one (the older way: two folders per game).
fn separate_copy(p: &Project, game: &Path) -> Result<Option<PathBuf>> {
    let copy =
        p.meta("playable_copy")?.and_then(|v| v.as_str().map(PathBuf::from)).filter(|c| !c.as_os_str().is_empty());
    Ok(copy.filter(|c| c.is_dir() && resolve(c) != resolve(game)))
}

/// Lines still to translate whose text the AI was already asked for, without a usable answer.
fn failed_lines(p: &Project) -> Result<i64> {
    p.count(
        "SELECT COUNT(*) FROM units u LEFT JOIN translations t ON t.uid=u.uid \
         JOIN segment_status s ON s.segment=u.segment \
         WHERE u.selected IN (1, '1') AND u.classification!='internal' AND (t.uid IS NULL OR t.text IS NULL) \
         AND (s.chat_attempts > 0 OR s.batch_failed > 0)",
        &[],
    )
}

/// The game folder holds GameTL's English (so removing the game should ask about putting Japanese back).
pub fn english_inside(p: &Project) -> Result<bool> {
    let copy =
        p.meta("playable_copy")?.and_then(|v| v.as_str().map(PathBuf::from)).filter(|c| !c.as_os_str().is_empty());
    let game = p.game()?;
    Ok(p.in_place()? && copy.is_some_and(|c| resolve(&c) == resolve(&game)))
}

fn step(
    key: &str,
    title: &str,
    done: bool,
    percent: Option<f64>,
    summary: String,
    action: (&str, &str),
) -> Map<String, Value> {
    let mut s = Map::new();
    s.insert("key".into(), key.into());
    s.insert("title".into(), title.into());
    s.insert("done".into(), done.into());
    if let Some(pc) = percent {
        s.insert("percent".into(), pc.into());
    }
    s.insert("summary".into(), summary.into());
    s.insert("state".into(), (if done { "done" } else { "todo" }).into());
    s.insert("action".into(), json!({"label": action.0, "key": action.1}));
    s
}

/// m_overview's answer. A cover picture still missing is made from the game's title screen first.
pub fn overview(lib: &Library, p: &Project, busy: bool) -> Result<Value> {
    let adapter = adapters::get(&p.adapter)?;
    if crate::pictures::picturetransfer::cover_files(&p.dir).is_empty() && p.adapter == "rpgmaker-mvmz" {
        let _ = crate::adapters::rpgmaker::make_cover(p); // a title screen that can't be read: no cover
    }
    let game = p.game()?;
    let in_place = p.in_place()?;
    let det = p.meta("detect")?.unwrap_or(Value::Null);
    let prog = p.progress()?;
    let (units, selected, translated_n, untranslated) =
        (get_i(&prog, "units"), get_i(&prog, "selected"), get_i(&prog, "translated"), get_i(&prog, "untranslated"));
    let target = p.target_language(lib)?;
    let source = p.source_language()?;

    let a = p.last_run("apply")?;
    let v = p.last_run("validate")?;
    let validated = match (&v, &a) {
        (Some(v), Some(a)) => num(v.get("started")) >= num(a.get("finished")),
        _ => false,
    };
    let summ = v.as_ref().and_then(|v| v.get("summary")).cloned().unwrap_or(Value::Null);
    let errors = if validated { Some(summ.get("errors").and_then(Value::as_i64).unwrap_or(0)) } else { None };
    let errs = errors.unwrap_or(0);
    let since = a.as_ref().and_then(|a| a.get("finished")).and_then(Value::as_f64).unwrap_or(0.0);
    let mut changed = p.count("SELECT COUNT(*) FROM translations WHERE updated_at > ?", &[&since])?;
    // pictures redrawn / undone after the last write are changes too (they only reach the copy on the next write)
    changed += p.count(
        "SELECT COUNT(*) FROM images WHERE updated_at > ? AND (status='localized' OR spec IS NOT NULL)",
        &[&since],
    )?;
    // a scan after the last write can change what is written (which lines are text, what follows what): it needs writing
    if a.is_some() && p.meta("inventory_at")?.and_then(|v| v.as_f64()).is_some_and(|t| t > since) {
        changed += 1;
    }
    let jobs = p.count(&format!("SELECT COUNT(*) FROM batch_jobs WHERE state IN ({ACTIVE_JOBS})"), &[])?;
    let pics = p.count("SELECT COUNT(*) FROM images", &[])?;
    let unreviewed = p.count("SELECT COUNT(*) FROM images WHERE status='unreviewed'", &[])?;
    let imgs = p.count("SELECT COUNT(*) FROM images WHERE status='unreviewed' AND priority <= 3", &[])?;
    let patch = p.meta("last_patch")?.and_then(|v| v.as_object().cloned()).unwrap_or_default();
    let writer = patch.get("writer").filter(|w| truthy(w)).and_then(Value::as_i64).unwrap_or(1);
    let writer_old = !patch.is_empty() && writer < WRITER_VERSION;
    let patch_current = !patch.is_empty()
        && a.as_ref().is_some_and(|a| patch.get("apply_run") == a.get("id"))
        && patch.get("zip").and_then(Value::as_str).is_some_and(|z| !z.is_empty() && Path::new(z).is_file())
        && !writer_old;
    let copy = p.meta("playable_copy")?.and_then(|v| v.as_str().map(String::from)).filter(|c| !c.is_empty());
    let copy_ok = copy.as_deref().is_some_and(|c| Path::new(c).is_dir());
    let layout =
        if validated { summ.pointer("/by_category/warning:layout").and_then(Value::as_i64).unwrap_or(0) } else { 0 };
    let supported = adapter.tier < 3;
    // the English goes into the game's own folder (inplace) or into a separate "(English)" copy
    let make = if in_place { "Put English into Game" } else { "Make English Copy" };
    let update = if in_place { "Update English" } else { "Update English Copy" };
    let game_name = game.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let where_ = if in_place {
        "Puts the English into the game's folder; GameTL keeps the Japanese files it replaces.".to_string()
    } else {
        format!("Creates a playable copy at “{game_name} (English)”. Your original stays untouched.")
    };

    // a scan that found nothing still counts (the game may already be in English: it can go straight to Play)
    let scanned = units > 0 || p.meta("inventory")?.is_some_and(|v| !v.is_null());
    let translated = scanned && untranslated == 0 && jobs == 0;
    // lines the AI already tried and could not translate (its answers failed the checks): retrying won't help
    let failed = if scanned && untranslated > 0 && jobs == 0 { failed_lines(p)? } else { 0 };
    let stuck = failed > 0 && failed >= untranslated;
    let checked = translated && validated && errs == 0 && changed == 0;
    // translating is optional (a game may already be in English, the copy may only be wanted for the in-game tools)
    let ready = validated && errs == 0 && changed == 0 && patch_current && copy_ok;
    // a built copy with none of its lines translated is not "in English" yet
    let in_english = translated_n > 0 || selected == 0;

    let mut steps = vec![
        step(
            "scan",
            "Scan",
            scanned,
            None,
            if !scanned {
                "Find every piece of text in the game".into()
            } else if units > 0 {
                format!("{} text lines found", n(units))
            } else {
                "No text left to translate".into()
            },
            if scanned { ("Scan Again", "scan") } else { ("Scan Game", "scan") },
        ),
        step(
            "translate",
            "Translate",
            translated,
            prog["percent"].as_f64(),
            if scanned {
                format!("{} of {} lines in {target}", n(translated_n), n(selected))
            } else {
                format!("{source} → {target}")
            } + &(if jobs > 0 { format!(" · {jobs} batch job(s) running") } else { String::new() }),
            if jobs > 0 {
                ("Check Batch Jobs", "resume")
            } else if stuck {
                ("Review Remaining Lines", "todo")
            } else if scanned && !translated {
                ("Translate", "translate")
            } else {
                ("Translate New Text", "translate")
            },
        ),
        step(
            "check",
            "Check",
            checked,
            None,
            if checked {
                "No problems found".into()
            } else if errs > 0 {
                format!("{errs} problem(s) to fix")
            } else if translated {
                "Write the translation and check it".into()
            } else {
                "Runs after translation".into()
            },
            if errs > 0 { ("Fix Problems", "problems") } else { ("Check Now", "check") },
        ),
        step(
            "play",
            "Play",
            ready && in_english,
            None,
            (if ready && !in_english {
                "Built, but nothing is translated yet"
            } else if ready {
                if in_place { "The game is in English" } else { "English copy is ready" }
            } else if in_place {
                "Puts the English into your game's folder"
            } else {
                "Builds an English copy next to your game"
            })
            .into(),
            if ready { ("Play", "play") } else { (if copy_ok { update } else { make }, "build") },
        ),
    ];
    if let Some(first) = steps.iter_mut().find(|s| s["done"] == Value::Bool(false)) {
        first.insert("state".into(), "active".into()); // the first unfinished step is the active one
    }

    let what = if in_place { "game" } else { "English copy" };
    let next: (String, &str, String) = if !supported {
        (
            "Not Supported Yet".into(),
            "",
            format!("{} can be scanned, but translation isn't implemented for it yet.", adapter.name),
        )
    } else if !scanned {
        ("Scan Game".into(), "scan", "Finds all dialogue, menus, items and plugin text. No internet needed.".into())
    } else if jobs > 0 {
        (
            "Check Batch Progress".into(),
            "resume",
            "Batch jobs are still running at OpenRouter. Nothing is lost if you close the app.".into(),
        )
    } else if stuck {
        (
            "Review Remaining Lines".into(),
            "todo",
            format!(
                "{} line(s) could not be translated automatically. Type the English yourself, or choose Leave \
                 Untranslated for lines that need no translation.",
                n(failed)
            ),
        )
    } else if units == 0 && !ready {
        ((if copy_ok { update } else { make }).into(), "build", format!("Nothing is left to translate. {where_}"))
    } else if ready && !translated && in_english {
        (
            "Play in English".into(),
            "play",
            format!("The {what} is ready. Translating the other {} line(s) is optional.", n(untranslated)),
        )
    } else if !translated {
        (
            if target == "English" { "Translate to English".into() } else { format!("Translate to {target}") },
            "translate",
            format!("{} lines still need translating.", n(untranslated)),
        )
    } else if errs > 0 && changed == 0 {
        ("Fix Problems".into(), "problems", format!("{errs} problem(s) would break the game if shipped."))
    } else if changed > 0 && copy_ok {
        (
            update.into(),
            "build",
            format!(
                "{} change(s) since the English {} (text or pictures). Writes them, checks everything and updates \
                 the {}",
                n(changed),
                if in_place { "was written" } else { "copy was made" },
                if in_place { "game." } else { "copy." }
            ),
        )
    } else if !checked {
        (
            "Check Translation".into(),
            "check",
            "Writes the English text into a working copy and checks it thoroughly.".into(),
        )
    } else if !ready && copy_ok && writer_old {
        (update.into(), "build", format!("{}.", pystr::upper_first(WRITER_NEWS)))
    } else if !ready {
        (make.into(), "build", where_.clone())
    } else {
        ("Play in English".into(), "play", "Everything is ready.".into())
    };

    let mut attention: Vec<(String, String, String, String)> = Vec::new();
    let mut add = |tone: &str, text: String, label: &str, key: &str| {
        attention.push((tone.into(), text, label.into(), key.into()));
    };
    let gone = !game.exists();
    for (tone, text) in folder_warnings_cached(&game) {
        // where the game is: temp folder, damaged names…
        if gone { add(tone, text, "Remove…", "remove") } else { add(tone, text, "Show Folder", "showgame") }
    }
    if !in_place && separate_copy(p, &game)?.is_some() && !gone {
        add(
            "info",
            "Save space: put the English into the game's own folder and move the separate English copy to the Bin \
             (its saves come along)"
                .into(),
            "Use One Folder",
            "onefolder",
        );
    }
    let readable = det.pointer("/details/readable").is_none_or(truthy);
    if p.adapter == "wolf" && !readable && !gone {
        add(
            "bad",
            "This WOLF game's data is packed or protected, so GameTL can't read it. GameTL can make an unpacked copy \
             to translate instead."
                .into(),
            "Make a Readable Copy…",
            "wolf_unpack",
        );
    }
    if failed > 0 {
        add("warn", format!("{} line(s) could not be translated automatically", n(failed)), "Review", "todo");
        if stuck {
            // answers vary: another round often gets them (only these lines are sent)
            let which = if failed == 1 { "this line" } else { "these lines" };
            add("info", format!("Ask the AI once more for {which}"), "Try Again", "translate");
        }
    }
    let scan_version = p.meta("scan_version")?.filter(truthy).and_then(|v| v.as_i64()).unwrap_or(1);
    if scanned && scan_version < SCAN_VERSION {
        add(
            "info",
            "GameTL can now find more text and pictures than when this game was scanned".into(),
            "Scan Again",
            "scan",
        );
    }
    if errs > 0 {
        add(
            "bad",
            format!("{errs} problem(s) must be fixed before an English copy can be made"),
            "Show Problems",
            "problems",
        );
    }
    let review = get_i(&prog, "needs_review");
    if review > 0 {
        add("warn", format!("{} line(s) might be shown in the game: GameTL isn't sure", n(review)), "Look", "review");
    }
    if imgs > 0 {
        add("warn", format!("{} picture(s) may have text to translate", n(imgs)), "Check Pictures", "images");
    }
    if changed > 0 && translated {
        add("warn", format!("{} edit(s) since the last check", n(changed)), "Check Now", "check");
    }
    if layout > 0 {
        add(
            "info",
            format!("{} line(s) may be too wide for their window — watch for cut-off text while playing", n(layout)),
            "Show",
            "layout",
        );
    }
    let tested = p.meta("playtest")?.and_then(|t| t.get("complete").cloned()).is_some_and(|c| truthy(&c));
    if ready && !tested {
        add("info", "Play the game, then mark it as tested on the Play page".into(), "Open Play", "playpage");
    }

    let engine = format!(
        "{} {}",
        det.get("engine").and_then(Value::as_str).unwrap_or(""),
        det.get("version").and_then(Value::as_str).unwrap_or("")
    );
    Ok(json!({
        "id": p.id, "title": p.title()?, "engine": pystr::strip(&engine), "supported": supported,
        "languages": {"source": source, "target": target},
        "progress": prog,
        "steps": steps,
        "next": {"label": next.0, "key": next.1, "tip": next.2},
        "attention": attention.into_iter().map(|(tone, text, label, key)| json!({"tone": tone, "text": text,
                                                                                 "label": label, "key": key}))
                              .collect::<Vec<_>>(),
        "ready": ready, "errors": errors, "jobs": jobs,
        "pictures": {"total": pics, "to_check": unreviewed, "likely": imgs, "supported": adapter.images},
        "folders": {"original": path_str(&game), "copy": if copy_ok { copy } else { None }, "project": path_str(&p.dir)},
        "cover": crate::pictures::picturetransfer::cover_files(&p.dir).pop().map(|c| path_str(&c)),
        "busy": busy,
    }))
}
