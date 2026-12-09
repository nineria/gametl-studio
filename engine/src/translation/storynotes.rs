//! Story notes: before the first translation the model reads a spread of the game's lines once and writes down the
//! setting, who the characters are (English name, gender, way of speaking) and the recurring terms. Every later
//! request carries the part of the notes that concerns its own lines, so names, pronouns and tone hold across the
//! whole game. Kept in the project's meta (`story_notes`); never overwrites the user's glossary.
use crate::project::Project;
use crate::store::str_of;
use crate::translation::provider::Client;
use serde_json::{Map, Value, json};

pub const META: &str = "story_notes";
const MAX_LINES: usize = 240;
const MAX_CHARS: usize = 14000;
const SKIP: &str = "('speaker-name','name-line','plugin-param','js-literal','script-literal','terms.messages')";

/// `max` indexes spread evenly over `n` lines (all of them when there are few).
pub fn spread(n: usize, max: usize) -> Vec<usize> {
    if n <= max { (0..n).collect() } else { (0..max).map(|i| i * n / max).collect() }
}

fn cut(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// What the model reads: the busiest speakers and a spread of lines in story order.
fn sample(p: &Project) -> Result<Value, String> {
    let e = |x: rusqlite::Error| x.to_string();
    let mut st = p
        .db
        .conn
        .prepare(&format!(
            "SELECT source, speaker FROM units WHERE selected=1 AND classification!='internal' AND kind NOT IN {SKIP} \
             ORDER BY ord"
        ))
        .map_err(e)?;
    let all: Vec<(String, String)> = st
        .query_map([], |r| {
            Ok((r.get::<_, Option<String>>(0)?.unwrap_or_default(), r.get::<_, Option<String>>(1)?.unwrap_or_default()))
        })
        .map_err(e)?
        .collect::<rusqlite::Result<_>>()
        .map_err(e)?;
    let mut lines = Vec::new();
    let mut used = 0;
    for i in spread(all.len(), MAX_LINES) {
        let (text, speaker) = &all[i];
        let t = cut(text, 120);
        used += t.chars().count();
        if used > MAX_CHARS {
            break;
        }
        lines.push(if speaker.is_empty() { json!({"text": t}) } else { json!({"speaker": speaker, "text": t}) });
    }
    let mut counts: Vec<(String, usize)> = Vec::new();
    for (_, s) in all.iter().filter(|(_, s)| !s.is_empty()) {
        match counts.iter_mut().find(|(k, _)| k == s) {
            Some(c) => c.1 += 1,
            None => counts.push((s.clone(), 1)),
        }
    }
    counts.sort_by_key(|c| std::cmp::Reverse(c.1));
    let speakers: Vec<Value> = counts.iter().take(30).map(|(s, n)| json!({"name": s, "lines": n})).collect();
    Ok(json!({"speakers": speakers, "sample": lines}))
}

fn system(source: &str, target: &str, title: &str) -> String {
    format!(
        "You prepare notes for the translators of a {source} video game{} that will be translated into {target}. \
         From the sample of its lines, return ONLY a JSON object: \
         {{\"summary\": setting, tone and plot in at most 120 words, \
         \"characters\": [{{\"jp\": the name as written, \"en\": the English name, \"gender\": \"male\"|\"female\"|\"other\"|\"unknown\", \
         \"voice\": how they speak in a few words}}], \
         \"terms\": [{{\"jp\": a recurring name/place/item/skill, \"en\": its English}}]}}. \
         Use the speakers list for the characters. Never invent: write \"unknown\" when the sample doesn't show it.",
        if title.is_empty() { String::new() } else { format!(" ({title})") }
    )
}

/// The model's notes, kept to the shape the translator prompt reads (None when the answer isn't a JSON object).
pub fn parse_notes(content: &str) -> Option<Value> {
    let (a, b) = (content.find('{')?, content.rfind('}')?);
    if a >= b {
        return None;
    }
    let v: Value = serde_json::from_str(&content[a..=b]).ok()?;
    let o = v.as_object()?;
    let text =
        |m: &Map<String, Value>, k: &str, n: usize| cut(m.get(k).and_then(Value::as_str).unwrap_or("").trim(), n);
    let list = |k: &str, keys: &[(&str, usize)], max: usize| -> Vec<Value> {
        o.get(k)
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_object)
                    .filter(|m| !text(m, "jp", 80).is_empty() && !text(m, "en", 80).is_empty())
                    .take(max)
                    .map(|m| {
                        Value::Object(keys.iter().map(|(k, n)| (k.to_string(), Value::from(text(m, k, *n)))).collect())
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    let notes = json!({
        "summary": text(o, "summary", 900),
        "characters": list("characters", &[("jp", 80), ("en", 80), ("gender", 12), ("voice", 160)], 40),
        "terms": list("terms", &[("jp", 80), ("en", 80)], 80),
    });
    let empty = notes["summary"] == "" && notes["characters"] == json!([]) && notes["terms"] == json!([]);
    if empty { None } else { Some(notes) }
}

/// Reads the game once and saves the notes. Err when the answer can't be used (the caller carries on without notes).
pub fn make(
    p: &Project,
    client: &Client,
    model: &str,
    source: &str,
    target: &str,
    title: &str,
) -> Result<Value, String> {
    let body = crate::translation::prompt::chat_body(
        model,
        &system(source, target, title),
        &crate::pyjson::dumps(&sample(p)?, false),
        8000, // 40 characters and 80 terms need about 4,000 tokens; a cut-off answer is not valid JSON
        0.2,
        None,
    );
    let resp = client.chat(&body).map_err(|x| x.message)?;
    let (content, info) = crate::translation::prompt::content_of(&resp);
    let text = content.as_ref().and_then(Value::as_str).unwrap_or("");
    let notes = parse_notes(text).ok_or_else(|| {
        let fin = info.get("finish_reason").and_then(Value::as_str).unwrap_or("?");
        format!(
            "the model's notes were not readable; finish={fin}, answer starts: {}",
            cut(&text.replace('\n', " "), 160)
        )
    })?;
    p.set_meta(META, &notes)?;
    Ok(notes)
}

/// The part of the notes for these lines: a block for the prompt, and `JP = English` term lines for the glossary.
/// Only characters and terms that actually occur in `texts` are listed.
pub fn for_texts(notes: &Value, texts: &[&str]) -> (String, Vec<String>) {
    let joined = texts.join("\n");
    let mut block = String::new();
    let summary = str_of(notes, "summary");
    if !summary.is_empty() {
        block.push_str(&format!("Setting: {summary}\n"));
    }
    let chars: Vec<String> = notes["characters"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| joined.contains(str_of(c, "jp")))
        .take(12)
        .map(|c| {
            let how = [str_of(c, "gender"), str_of(c, "voice")]
                .iter()
                .filter(|x| !x.is_empty() && **x != "unknown")
                .copied()
                .collect::<Vec<_>>();
            if how.is_empty() {
                format!("- {} = {}", str_of(c, "jp"), str_of(c, "en"))
            } else {
                format!("- {} = {} ({})", str_of(c, "jp"), str_of(c, "en"), how.join("; "))
            }
        })
        .collect();
    if !chars.is_empty() {
        block.push_str(&format!("Characters here:\n{}\n", chars.join("\n")));
    }
    let terms = notes["terms"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|t| joined.contains(str_of(t, "jp")))
        .map(|t| format!("{} = {}", str_of(t, "jp"), str_of(t, "en")))
        .collect();
    if block.is_empty() {
        return (block, terms);
    }
    (format!("Story notes (background for tone, names and pronouns; never translate or mention them):\n{block}"), terms)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_spread_covers_the_whole_story() {
        assert_eq!(spread(3, 10), vec![0, 1, 2]);
        let s = spread(1000, 4);
        assert_eq!(s, vec![0, 250, 500, 750]);
    }

    #[test]
    fn notes_are_cleaned_and_only_what_occurs_is_used() {
        let raw = "```json\n{\"summary\":\"A school.\",\"characters\":[{\"jp\":\"太郎\",\"en\":\"Taro\",\"gender\":\"male\",\
                   \"voice\":\"blunt\",\"x\":1},{\"jp\":\"\",\"en\":\"?\"},{\"jp\":\"花子\",\"en\":\"Hanako\",\"gender\":\"unknown\"}],\
                   \"terms\":[{\"jp\":\"魔王\",\"en\":\"Demon King\"}]}\n```";
        let n = parse_notes(raw).expect("readable");
        assert_eq!(n["characters"].as_array().unwrap().len(), 2); // the nameless one is dropped
        assert!(n["characters"][0].get("x").is_none());
        let (block, terms) = for_texts(&n, &["太郎が魔王を倒す"]);
        assert!(block.contains("- 太郎 = Taro (male; blunt)"));
        assert!(!block.contains("花子")); // not in these lines
        assert!(block.contains("Setting: A school."));
        assert_eq!(terms, vec!["魔王 = Demon King".to_string()]);
        assert!(parse_notes("no json here").is_none());
        assert!(parse_notes("{\"summary\":\"\"}").is_none());
    }
}
