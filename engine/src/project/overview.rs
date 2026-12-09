//! The Text page's view of a project (gametl/overview.py): each line's state, and what the last check found on a
//! line in plain words.
use crate::project::{Project, Result, done, locked};
use crate::pystr::{self, upper_first};
use regex::Regex;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::LazyLock;

fn last_validate_run(p: &Project) -> Result<Option<i64>> {
    use rusqlite::OptionalExtension;
    p.db.conn
        .query_row(
            "SELECT id FROM runs WHERE kind='validate' AND finished IS NOT NULL ORDER BY id DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())
}

/// Every line as [uid, state, original, translation, problem]: state done (AI), mine (your edit), todo, decide
/// (shown to the player?) or kept; problem "error" (blocks the English copy), "warning" or None.
pub fn text_rows(p: &Project) -> Result<Vec<Value>> {
    let e = |err: rusqlite::Error| err.to_string();
    let mut tr: HashMap<String, (Option<String>, String)> = HashMap::new();
    {
        let mut st = p.db.conn.prepare("SELECT uid, text, status FROM translations").map_err(e)?;
        let rows = st
            .query_map([], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, Option<String>>(2)?))
            })
            .map_err(e)?;
        for row in rows {
            let (uid, t, s) = row.map_err(e)?;
            tr.insert(uid, (t, s.unwrap_or_default()));
        }
    }
    let mut issues: HashMap<String, String> = HashMap::new();
    if let Some(run) = last_validate_run(p)? {
        // "is it shown to the player?" warnings are the Needs a Decision lines already
        let mut st =
            p.db.conn
                .prepare(
                    "SELECT uid, severity FROM issues WHERE run_id=? AND severity IN ('error', 'warning') \
                 AND uid!='' AND category!='japanese-audit'",
                )
                .map_err(e)?;
        let rows = st.query_map([run], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).map_err(e)?;
        for row in rows {
            let (uid, sev) = row.map_err(e)?;
            if issues.get(&uid).map(String::as_str) != Some("error") {
                issues.insert(uid, sev);
            }
        }
    }
    let mut out = Vec::new();
    // only these columns: reading whole units (and their JSON) made big games' Text page slow
    let mut st =
        p.db.conn.prepare("SELECT uid, source, classification, selected FROM units ORDER BY ord").map_err(e)?;
    let mut rows = st.query([]).map_err(e)?;
    while let Some(r) = rows.next().map_err(e)? {
        let text = |i| r.get::<_, Option<String>>(i).map(Option::unwrap_or_default).map_err(e);
        let (uid, source, classification) = (text(0)?, text(1)?, text(2)?);
        let selected = r.get::<_, Option<i64>>(3).map_err(e)?.unwrap_or(0) != 0;
        let t = tr.get(&uid);
        let state = match t {
            Some((_, s)) if locked(s) => "mine",
            Some((_, s)) if done(s) => "done",
            _ if classification == "internal" => "kept",
            _ if !selected => "decide",
            _ => "todo",
        };
        let issue = issues.get(&uid).cloned();
        out.push(json!([uid, state, source, t.and_then(|x| x.0.clone()), issue]));
    }
    Ok(out)
}

/// What a control code does in the game, in a few words (RPG Maker message codes; plugins add more).
const CODE_WORDS: &[(&str, &str)] = &[
    ("\\.", "a short pause"),
    ("\\|", "a 1-second pause"),
    ("\\!", "wait for a button press"),
    ("\\>", "show the rest at once"),
    ("\\<", "stop showing at once"),
    ("\\^", "don't wait after the text"),
    ("\\{", "bigger text"),
    ("\\}", "smaller text"),
    ("\\$", "show the money window"),
    ("\\G", "the money name"),
    ("\\C", "a text colour"),
    ("\\N", "a character's name"),
    ("\\P", "a party member's name"),
    ("\\V", "a number from the game"),
    ("\\I", "an icon"),
    ("\\FS", "a font size"),
    ("\\SE", "a sound effect"),
];

static CODE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\\[A-Za-z]+|\\[^A-Za-z0-9\s]|%\d+").unwrap());

fn code_words(code: &str) -> String {
    let word = |c: &str| CODE_WORDS.iter().find(|(k, _)| *k == c).map(|(_, w)| *w);
    let mut names: Vec<&str> = Vec::new();
    for m in CODE.find_iter(code) {
        let c = m.as_str();
        let w = word(c).or_else(|| word(&c.to_uppercase())).unwrap_or(if c.starts_with('%') {
            "a value filled in by the game"
        } else {
            "a game code"
        });
        if !names.contains(&w) {
            names.push(w);
        }
    }
    names.join(", ")
}

static COUNT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^control code (.+) count (\d+)→(\d+)$").unwrap());
static LOST: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^written text lost control codes (.+)$").unwrap());
static REFERS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^untranslated text refers to (.+), which is translated as (.+) elsewhere").unwrap());
static PX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\d+)px (?:vs|>) (\d+)px").unwrap());

/// One finding of the check in plain words: {severity, title, detail, fix}.
pub fn explain_issue(severity: &str, category: &str, message: &str) -> Value {
    let clear_again = "Or click Clear and then Translate on the Overview: only cleared lines are sent to the AI again \
                       (a fraction of a cent).";
    let (title, detail, fix): (String, String, String) = if let Some(m) = COUNT.captures(message) {
        let code = pystr::literal(&m[1]).unwrap_or_else(|| m[1].to_string());
        let (want, got) = (&m[2], &m[3]);
        (
            "The game codes don't match the original".into(),
            format!(
                "The original has {code} {want} time(s), the translation has it {got} time(s). It means {}; the game \
                 needs every code exactly as often as in the original, or the message can show garbage or break.",
                code_words(&code)
            ),
            format!(
                "Edit the English so {code} appears {want} time(s): copy it from the original text above into the \
                 matching place (extra copies: delete them). {clear_again}"
            ),
        )
    } else if let Some(m) = LOST.captures(message) {
        (
            "Game codes went missing".into(),
            format!("After the English was written into the game, these codes were missing: {}.", &m[1]),
            format!(
                "Copy the missing codes from the original text above into the English, then Check again. {clear_again}"
            ),
        )
    } else if message == "line break count changed" {
        (
            "Wrong number of lines".into(),
            "This text must keep the same number of lines as the original (the game shows each line in a fixed place)."
                .into(),
            "Press Enter in the English box so it has as many lines as the original, or join lines until it does."
                .into(),
        )
    } else if message == "line break in single-line field" {
        (
            "This text must stay on one line".into(),
            "The game shows it on a single line; a line break would cut it off or break the layout.".into(),
            "Remove the line breaks from the English (shorten it if it gets too long).".into(),
        )
    } else if message == "refusal text" {
        (
            "The AI refused to translate this line".into(),
            "The English is an apology or refusal from the AI, not a translation.".into(),
            format!("Type the English yourself. {clear_again}"),
        )
    } else if message == "Japanese prose remains" {
        (
            "Part of it is still Japanese".into(),
            "The English still contains Japanese sentences.".into(),
            format!("Translate the rest yourself. {clear_again}"),
        )
    } else if message == "blank translation" {
        (
            "The English is empty".into(),
            "An empty line would show nothing in the game.".into(),
            "Type the English, or click Clear to show the original text.".into(),
        )
    } else if category == "asset-reference" || category == "internal-key" {
        (
            "This is a name the game looks up, not text".into(),
            "It names a file or an internal setting; translating it makes the game look for something that doesn't \
             exist."
                .into(),
            "Click Clear (or Leave Untranslated) so the original stays.".into(),
        )
    } else if let Some(m) = REFERS.captures(message) {
        let (name, english) = match (pystr::literal(&m[1]), pystr::literal(&m[2])) {
            (Some(a), Some(b)) => (a, b),
            _ => (m[1].to_string(), m[2].to_string()),
        };
        (
            "A name here doesn't match its translation".into(),
            format!(
                "This technical text names “{name}”, which is called “{english}” in the English. If a plugin looks it \
                 up by name, it won't find it any more."
            ),
            format!(
                "If something stops working while playing, translate this line too and use “{english}” for the name. \
                 If the game works, you can leave it."
            ),
        )
    } else if category == "layout" {
        let size = match PX.captures(message) {
            Some(px) if message.contains(" vs ") => {
                format!("The English is {} pixels wide, the original {}.", &px[1], &px[2])
            }
            Some(px) => format!("The English is {} pixels wide, its window has room for {}.", &px[1], &px[2]),
            None => format!("{}.", upper_first(message)),
        };
        (
            "Maybe too wide for its window".into(),
            format!("{size} GameTL shrinks text that doesn't fit, but the end may still be cut off."),
            "Watch this text while playing. A shorter English wording fixes it for sure.".into(),
        )
    } else if category == "punctuation" {
        (
            "Japanese punctuation in the English".into(),
            "Marks like 「」。、 can show as boxes or look odd in English fonts.".into(),
            "Replace them with English punctuation, or use Tools → Fix Punctuation for every line at once.".into(),
        )
    } else if category == "untranslated" {
        (
            "Still in Japanese".into(),
            format!("{}.", upper_first(message)),
            "Type the English, or choose Leave Untranslated if the player never sees it.".into(),
        )
    } else {
        // anything else: the check's own words, with the general way out
        (upper_first(message), String::new(), format!("Change the English until the check passes. {clear_again}"))
    };
    json!({"severity": severity, "title": title, "detail": detail, "fix": fix})
}

/// What the last check found on one line, in plain words (errors first, each finding once).
pub fn line_issues(p: &Project, uid: &str) -> Result<Vec<Value>> {
    let Some(run) = last_validate_run(p)? else { return Ok(Vec::new()) };
    let e = |err: rusqlite::Error| err.to_string();
    let mut st =
        p.db.conn
            .prepare(
                "SELECT severity, category, message FROM issues WHERE run_id=? AND uid=? \
             AND severity IN ('error', 'warning') AND category!='japanese-audit' ORDER BY severity='error' DESC, id",
            )
            .map_err(e)?;
    let rows = st
        .query_map(rusqlite::params![run, uid], |r| {
            Ok((
                r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                r.get::<_, Option<String>>(2)?.unwrap_or_default(),
            ))
        })
        .map_err(e)?;
    let (mut seen, mut out) = (Vec::new(), Vec::new());
    for row in rows {
        let (sev, cat, msg) = row.map_err(e)?;
        if !seen.contains(&msg) {
            out.push(explain_issue(&sev, &cat, &msg));
            seen.push(msg);
        }
    }
    Ok(out)
}
