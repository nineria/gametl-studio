//! Translation-file interchange (gametl/interchange.py): MTool dictionary JSON, GameTL JSON catalog, CSV/TSV, XLIFF 1.2,
//! gettext PO. These formats let the app work with external extractors without depending on their runtime.
use crate::pyjson::{self, LoadError};
use crate::pystr::{self, is_space};
use crate::text::has_japanese;
use regex::Regex;
use serde_json::{Map, Value, json};
use std::collections::HashSet;
use std::path::Path;
use std::sync::LazyLock;

const XLIFF_NS: &str = "urn:oasis:names:tc:xliff:document:1.2";

#[derive(Clone, Default)]
pub struct Entry {
    pub source: String,
    pub translation: Option<String>,
    pub id: String,
    pub context: String,
    pub speaker: String,
    pub kind: String,
    pub scope: String,
    pub status: String,
}

/// Why a file gave no entries.
#[derive(Debug, PartialEq)]
pub enum ReadError {
    /// interchange.read raises an error (a file that isn't what it claims)
    Raises,
    /// Python's reader holds something this one can't: the Python engine does it
    Unsupported,
}

impl From<LoadError> for ReadError {
    fn from(e: LoadError) -> ReadError {
        match e {
            LoadError::Invalid => ReadError::Raises,
            LoadError::Unsupported => ReadError::Unsupported,
        }
    }
}

/// `raw.decode("utf-16")`: a byte-order mark says the order, else little-endian as Windows and x86 Macs have it.
fn utf16(raw: &[u8]) -> Option<String> {
    let (rest, big) = match raw {
        [0xff, 0xfe, r @ ..] => (r, false),
        [0xfe, 0xff, r @ ..] => (r, true),
        r => (r, false),
    };
    if rest.len() % 2 != 0 {
        return None;
    }
    let units: Vec<u16> = rest
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| if big { u16::from_be_bytes(*c) } else { u16::from_le_bytes(*c) })
        .collect();
    String::from_utf16(&units).ok()
}

fn read_text(path: &Path) -> Result<String, ReadError> {
    let raw = std::fs::read(path).map_err(|_| ReadError::Raises)?;
    if let Ok(s) = std::str::from_utf8(raw.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&raw)) {
        return Ok(s.to_string());
    }
    if let Some(s) = utf16(&raw) {
        return Ok(s);
    }
    super::kirikiri::cp932(&raw).ok_or(ReadError::Unsupported)
}

fn is_mtool_dictionary(obj: &Value) -> bool {
    obj.as_object().is_some_and(|m| !m.is_empty() && m.values().all(Value::is_string))
}

/// interchange.detect_format; Ok(None) when the file isn't one of the formats.
pub fn detect_format(path: &Path) -> Result<Option<&'static str>, ReadError> {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let suffix = super::rmgame::suffix(&name).to_lowercase();
    Ok(match suffix.as_str() {
        ".xlf" | ".xliff" => Some("xliff"),
        ".po" | ".pot" => Some("po"),
        ".csv" => Some("csv"),
        ".tsv" => Some("tsv"),
        ".json" => {
            let text = read_text(path)?;
            let obj = match pyjson::loads(&text) {
                Ok(o) => o,
                Err(LoadError::Invalid) => return Ok(None),
                Err(LoadError::Unsupported) => return Err(ReadError::Unsupported),
            };
            if obj.get("format").and_then(Value::as_str) == Some("gametl-catalog") && obj.is_object() {
                Some("gametl-json")
            } else if is_mtool_dictionary(&obj) {
                Some("mtool")
            } else if obj.as_array().is_some_and(|a| {
                !a.is_empty() && a.iter().take(50).all(|x| x.as_object().is_some_and(|m| m.contains_key("source")))
            }) {
                Some("gametl-json")
            } else {
                None
            }
        }
        _ => None,
    })
}

/// interchange.read
pub fn read(path: &Path, fmt: &str) -> Result<Vec<Entry>, ReadError> {
    let text = read_text(path)?;
    match fmt {
        "mtool" => {
            let obj = pyjson::loads(&text)?;
            if !is_mtool_dictionary(&obj) {
                return Err(ReadError::Raises);
            }
            let m = obj.as_object().ok_or(ReadError::Raises)?;
            // identity pairs are MTool's "untranslated export" form
            Ok(m.iter()
                .map(|(k, v)| {
                    let t = v.as_str().unwrap_or("");
                    Entry {
                        source: k.clone(),
                        translation: if t == k { None } else { Some(t.to_string()) },
                        ..Default::default()
                    }
                })
                .collect())
        }
        "gametl-json" => {
            let obj = pyjson::loads(&text)?;
            let rows = if obj.is_object() { obj.get("units").ok_or(ReadError::Raises)? } else { &obj };
            let rows = rows.as_array().ok_or(ReadError::Unsupported)?;
            rows.iter().map(json_entry).collect()
        }
        "csv" => csv_entries(&text, ','),
        "tsv" => csv_entries(&text, '\t'),
        "xliff" => xliff_entries(&text),
        "po" => Ok(read_po(&text)),
        _ => Err(ReadError::Raises),
    }
}

fn json_entry(r: &Value) -> Result<Entry, ReadError> {
    let r = r.as_object().ok_or(ReadError::Unsupported)?;
    // values of other types mean what they mean in Python: not this reader's to guess
    let text = |k: &str| -> Result<String, ReadError> {
        match r.get(k) {
            None => Ok(String::new()),
            Some(Value::String(s)) => Ok(s.clone()),
            Some(_) => Err(ReadError::Unsupported),
        }
    };
    let source = match r.get("source") {
        Some(Value::String(s)) => s.clone(),
        Some(_) => return Err(ReadError::Unsupported),
        None => return Err(ReadError::Raises),
    };
    let translation = match r.get("translation") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => return Err(ReadError::Unsupported),
    };
    Ok(Entry {
        source,
        translation,
        id: text("id")?,
        context: text("context")?,
        speaker: text("speaker")?,
        kind: text("kind")?,
        scope: text("scope")?,
        status: text("status")?,
    })
}

/// csv.reader with its default dialect: records of fields. Err where it raises an error.
fn csv_rows(text: &str, delimiter: char) -> Result<Vec<Vec<String>>, ReadError> {
    #[derive(PartialEq, Clone, Copy)]
    enum S {
        StartRecord,
        StartField,
        InField,
        InQuoted,
        QuoteInQuoted,
        EatCrnl,
    }
    const LIMIT: usize = 131072;
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut field = String::new();
    let mut size = 0;
    let mut state = S::StartRecord;
    let mut lines = text.split_inclusive('\n').peekable();
    while let Some(line) = lines.next() {
        // the end of each line of input is a character of its own for the reader
        for c in line.chars().map(Some).chain([None]) {
            let newline = matches!(c, Some('\n' | '\r'));
            match state {
                S::StartRecord | S::StartField | S::InField => {
                    if state == S::StartRecord {
                        if c.is_none() {
                            continue;
                        }
                        state = S::StartField;
                        if newline {
                            state = S::EatCrnl;
                            continue;
                        }
                    }
                    if newline || c.is_none() {
                        row.push(std::mem::take(&mut field));
                        size = 0;
                        state = if c.is_none() { S::StartRecord } else { S::EatCrnl };
                    } else if c == Some(delimiter) {
                        row.push(std::mem::take(&mut field));
                        size = 0;
                        state = S::StartField;
                    } else if state == S::StartField && c == Some('"') {
                        state = S::InQuoted;
                    } else if let Some(ch) = c {
                        field.push(ch);
                        size += 1;
                        state = S::InField;
                    }
                }
                S::InQuoted => {
                    if c == Some('"') {
                        state = S::QuoteInQuoted;
                    } else if let Some(ch) = c {
                        field.push(ch);
                        size += 1;
                    }
                }
                S::QuoteInQuoted => {
                    if c == Some('"') {
                        field.push('"');
                        size += 1;
                        state = S::InQuoted;
                    } else if c == Some(delimiter) {
                        row.push(std::mem::take(&mut field));
                        size = 0;
                        state = S::StartField;
                    } else if newline || c.is_none() {
                        row.push(std::mem::take(&mut field));
                        size = 0;
                        state = if c.is_none() { S::StartRecord } else { S::EatCrnl };
                    } else if let Some(ch) = c {
                        field.push(ch);
                        size += 1;
                        state = S::InField;
                    }
                }
                S::EatCrnl => {
                    if c.is_none() {
                        state = S::StartRecord;
                    } else if !newline {
                        return Err(ReadError::Raises); // new-line character seen in unquoted field
                    }
                }
            }
            if size > LIMIT {
                return Err(ReadError::Raises);
            }
        }
        if state == S::StartRecord {
            rows.push(std::mem::take(&mut row));
        } else if lines.peek().is_none() {
            // the input ends inside a record: what was read so far is its last field
            if state == S::InQuoted || !field.is_empty() {
                row.push(std::mem::take(&mut field));
            }
            rows.push(std::mem::take(&mut row));
        }
    }
    Ok(rows)
}

fn csv_entries(text: &str, delimiter: char) -> Result<Vec<Entry>, ReadError> {
    let mut rows = csv_rows(text, delimiter)?.into_iter();
    let Some(names) = rows.next() else { return Ok(Vec::new()) };
    let mut out = Vec::new();
    for row in rows {
        if row.is_empty() {
            continue;
        }
        // csv.DictReader, then its names stripped and lower-cased: a later column of one name wins
        let mut d: Map<String, Value> = Map::new();
        for (i, name) in names.iter().enumerate() {
            let key = pystr::strip(name).to_lowercase();
            d.insert(key, row.get(i).map_or(Value::Null, |v| json!(v)));
        }
        if row.len() > names.len() {
            d.insert(String::new(), Value::Null); // a list of the extra fields: nothing reads this column
        }
        let filled = |k: &str| d.get(k).and_then(Value::as_str).filter(|s| !s.is_empty());
        let plain = |k: &str| -> Result<String, ReadError> {
            match d.get(k) {
                None => Ok(String::new()),
                Some(Value::String(s)) => Ok(s.clone()),
                Some(_) => Err(ReadError::Unsupported), // a short row: None in Python
            }
        };
        let source = ["source", "original", "japanese", "ja"].iter().find_map(|k| filled(k)).unwrap_or("");
        let target = ["translation", "target", "english", "en"].iter().find_map(|k| filled(k));
        let id = match filled("id") {
            Some(i) => i.to_string(),
            None => plain("key")?,
        };
        out.push(Entry {
            source: source.to_string(),
            translation: target.map(String::from),
            id,
            context: plain("context")?,
            speaker: plain("speaker")?,
            kind: plain("kind")?,
            scope: plain("scope")?,
            status: plain("status")?,
        });
    }
    Ok(out)
}

/// Element.text: the text before the first child element.
fn element_text(n: roxmltree::Node) -> String {
    let mut out = String::new();
    for c in n.children() {
        if c.is_element() {
            break;
        }
        if c.is_text() {
            out.push_str(c.text().unwrap_or(""));
        }
    }
    out
}

fn xliff_entries(text: &str) -> Result<Vec<Entry>, ReadError> {
    // what this parser refuses (document type declarations…) may still be fine for Python's
    let doc = roxmltree::Document::parse(text).map_err(|_| ReadError::Unsupported)?;
    let root = doc.root_element();
    let under = |ns: Option<&str>| -> Vec<roxmltree::Node> {
        root.descendants()
            .filter(|n| {
                *n != root && n.is_element() && n.tag_name().name() == "trans-unit" && n.tag_name().namespace() == ns
            })
            .collect()
    };
    let mut units = under(Some(XLIFF_NS));
    if units.is_empty() {
        units = under(None);
    }
    Ok(units
        .into_iter()
        .map(|tu| {
            let child = |name: &str| {
                let of = |ns: Option<&str>| {
                    tu.children()
                        .find(|c| c.is_element() && c.tag_name().name() == name && c.tag_name().namespace() == ns)
                };
                of(Some(XLIFF_NS)).or_else(|| of(None))
            };
            let (src, tgt, note) = (child("source"), child("target"), child("note"));
            Entry {
                source: src.map_or(String::new(), element_text),
                translation: tgt.map(element_text).filter(|t| !t.is_empty()),
                id: tu.attribute("id").unwrap_or("").to_string(),
                context: note.map_or(String::new(), element_text),
                status: tgt.and_then(|t| t.attribute("state")).unwrap_or("").to_string(),
                ..Default::default()
            }
        })
        .collect())
}

fn po_unquote(s: &str) -> String {
    let s = pystr::strip(s);
    if !(s.len() >= 2 && s.starts_with('"') && s.ends_with('"')) && s != "\"" {
        return String::new();
    }
    // s[1:-1] of a lone quote is empty
    let body = if s.len() >= 2 { &s[1..s.len() - 1] } else { "" };
    let mut out = String::with_capacity(body.len());
    let mut it = body.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\\'
            && let Some(n) = it.peek().copied()
            && matches!(n, '"' | '\\' | 'n' | 't' | 'r')
        {
            it.next();
            out.push(match n {
                'n' => '\n',
                't' => '\t',
                'r' => '\r',
                other => other,
            });
        } else {
            out.push(c);
        }
    }
    out
}

fn read_po(text: &str) -> Vec<Entry> {
    static FIELD: LazyLock<Regex> = LazyLock::new(|| super::jsscan::rx(r#"^(msgctxt|msgid|msgstr)\s+(".*")\n?\z"#));
    #[derive(Default)]
    struct Cur {
        msgctxt: Option<String>,
        msgid: Option<String>,
        msgstr: Option<String>,
    }
    fn flush(cur: &Cur, comments: &[String], out: &mut Vec<Entry>) {
        if let Some(id) = cur.msgid.as_ref().filter(|i| !i.is_empty()) {
            out.push(Entry {
                source: id.clone(),
                translation: cur.msgstr.clone().filter(|s| !s.is_empty()),
                id: cur.msgctxt.clone().unwrap_or_default(),
                context: comments.join("\n"),
                ..Default::default()
            });
        }
    }
    let (mut out, mut cur, mut field, mut comments) = (Vec::new(), Cur::default(), None, Vec::new());
    for line in pystr::splitlines(text) {
        if line.chars().all(is_space) {
            flush(&cur, &comments, &mut out);
            (cur, field, comments) = (Cur::default(), None, Vec::new());
            continue;
        }
        if let Some(rest) = line.strip_prefix("#.") {
            comments.push(pystr::strip(rest).to_string());
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        if let Some(m) = FIELD.captures(line) {
            if &m[1] == "msgctxt" && cur.msgid.is_some() {
                flush(&cur, &comments, &mut out);
                (cur, comments) = (Cur::default(), Vec::new());
            }
            let value = Some(po_unquote(&m[2]));
            match &m[1] {
                "msgctxt" => (cur.msgctxt, field) = (value, Some(0)),
                "msgid" => (cur.msgid, field) = (value, Some(1)),
                _ => (cur.msgstr, field) = (value, Some(2)),
            }
        } else if line.starts_with('"')
            && let Some(f) = field
        {
            let more = po_unquote(line);
            let slot = match f {
                0 => &mut cur.msgctxt,
                1 => &mut cur.msgid,
                _ => &mut cur.msgstr,
            };
            slot.get_or_insert_default().push_str(&more);
        }
    }
    flush(&cur, &comments, &mut out);
    out
}

fn csv_field(s: &str, delimiter: char) -> String {
    if s.contains(delimiter) || s.contains(['"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

fn xml_text(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn xml_attr(s: &str) -> String {
    xml_text(s).replace('"', "&quot;").replace('\r', "&#13;").replace('\n', "&#10;").replace('\t', "&#09;")
}

fn xml_element(out: &mut String, tag: &str, attrs: &str, text: &str) {
    if text.is_empty() {
        out.push_str(&format!("<{tag}{attrs} />"));
    } else {
        out.push_str(&format!("<{tag}{attrs}>{}</{tag}>", xml_text(text)));
    }
}

/// What transfer.export tells interchange.write about the game.
pub struct Meta {
    pub title: String,
    pub engine: String,
    pub source_lang: String,
    pub target_lang: String,
}

/// interchange.write (with no extra `meta`, as the catalog game type writes).
pub fn write(path: &Path, entries: &[Entry], fmt: &str) -> Result<(), String> {
    write_meta(path, entries, fmt, None).map(|_| ())
}

/// interchange.write: the file, and how many entries it holds.
pub fn write_meta(path: &Path, entries: &[Entry], fmt: &str, meta: Option<&Meta>) -> Result<usize, String> {
    let mut count = entries.len();
    let source_lang = meta.map_or("ja", |m| m.source_lang.as_str());
    let target_lang = meta.map_or("en", |m| m.target_lang.as_str());
    let title = meta.map_or("game", |m| m.title.as_str());
    let bytes: Vec<u8> = match fmt {
        "mtool" => {
            let mut obj = Map::new();
            for e in entries {
                if !obj.contains_key(&e.source) {
                    obj.insert(e.source.clone(), json!(e.translation.as_deref().unwrap_or(&e.source)));
                }
            }
            count = obj.len();
            pyjson::dumps_indent(&Value::Object(obj), 4, false).into_bytes()
        }
        "gametl-json" => {
            let rows: Vec<Value> = entries
                .iter()
                .map(|e| {
                    json!({"id": e.id, "scope": e.scope, "kind": e.kind, "speaker": e.speaker, "context": e.context,
                           "source": e.source, "translation": e.translation, "status": e.status})
                })
                .collect();
            let doc = match meta {
                Some(m) => json!({"format": "gametl-catalog", "version": 1, "title": m.title, "engine": m.engine,
                                  "source_lang": m.source_lang, "target_lang": m.target_lang, "units": rows}),
                None => json!({"format": "gametl-catalog", "version": 1, "units": rows}),
            };
            pyjson::dumps_indent(&doc, 1, false).into_bytes()
        }
        "csv" | "tsv" => {
            let d = if fmt == "tsv" { '\t' } else { ',' };
            let mut buf = String::from("\u{feff}");
            let row = |fields: [&str; 8], buf: &mut String| {
                let cells: Vec<String> = fields.iter().map(|f| csv_field(f, d)).collect();
                buf.push_str(&cells.join(&d.to_string()));
                buf.push('\n');
            };
            row(["id", "scope", "kind", "speaker", "context", "source", "translation", "status"], &mut buf);
            for e in entries {
                let t = e.translation.as_deref().unwrap_or("");
                row([&e.id, &e.scope, &e.kind, &e.speaker, &e.context, &e.source, t, &e.status], &mut buf);
            }
            buf.into_bytes()
        }
        "xliff" => {
            let mut x = String::from("<?xml version='1.0' encoding='utf-8'?>\n");
            x.push_str(&format!("<xliff xmlns=\"{XLIFF_NS}\" version=\"1.2\">"));
            x.push_str(&format!(
                "<file source-language=\"{}\" target-language=\"{}\" datatype=\"plaintext\" original=\"{}\">",
                xml_attr(source_lang),
                xml_attr(target_lang),
                xml_attr(title)
            ));
            if entries.is_empty() {
                x.push_str("<body />");
            } else {
                x.push_str("<body>");
                for (i, e) in entries.iter().enumerate() {
                    let id = if e.id.is_empty() { format!("u{i}") } else { e.id.clone() };
                    x.push_str(&format!("<trans-unit id=\"{}\" xml:space=\"preserve\">", xml_attr(&id)));
                    xml_element(&mut x, "source", "", &e.source);
                    if let Some(t) = &e.translation {
                        let state = if e.status.is_empty() { "translated" } else { e.status.as_str() };
                        xml_element(&mut x, "target", &format!(" state=\"{}\"", xml_attr(state)), t);
                    }
                    if !e.context.is_empty() || !e.speaker.is_empty() {
                        let who = if e.speaker.is_empty() { String::new() } else { format!("[{}] ", e.speaker) };
                        xml_element(&mut x, "note", "", &format!("{who}{}", e.context));
                    }
                    x.push_str("</trans-unit>");
                }
                x.push_str("</body>");
            }
            x.push_str("</file></xliff>");
            // ElementTree opens the file in text mode: the system's line endings
            if cfg!(windows) { x.replace('\n', "\r\n").into_bytes() } else { x.into_bytes() }
        }
        "po" => {
            let q = |s: &str| {
                format!(
                    "\"{}\"",
                    s.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n").replace('\t', "\\t")
                )
            };
            let mut lines = vec![
                "msgid \"\"".to_string(),
                "msgstr \"\"".to_string(),
                q("Content-Type: text/plain; charset=UTF-8\n"),
                q(&format!("Language: {target_lang}\n")),
                String::new(),
            ];
            for e in entries {
                if !e.context.is_empty() {
                    lines.push(format!("#. {}", e.context.replace('\n', " ")));
                }
                if !e.id.is_empty() {
                    lines.push(format!("msgctxt {}", q(&e.id)));
                }
                lines.push(format!("msgid {}", q(&e.source)));
                lines.push(format!("msgstr {}", q(e.translation.as_deref().unwrap_or(""))));
                lines.push(String::new());
            }
            lines.join("\n").into_bytes()
        }
        _ => return Err(format!("unknown format {fmt}")),
    };
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    std::fs::write(path, bytes).map_err(|e| e.to_string())?;
    Ok(count)
}

pub fn japanese_share(entries: &[Entry]) -> f64 {
    if entries.is_empty() {
        return 0.0;
    }
    entries.iter().filter(|e| has_japanese(&e.source)).count() as f64 / entries.len() as f64
}

/// The ids seen so far, for the catalog's unit ids.
pub type Seen = HashSet<String>;

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(s: &str) -> Vec<Vec<String>> {
        csv_rows(s, ',').unwrap()
    }

    #[test]
    fn csv_like_python() {
        assert_eq!(
            rows("a,b\r\n1,\"x,\"\"y\n\"\n\n2,3"),
            vec![vec!["a", "b"], vec!["1", "x,\"y\n"], vec![], vec!["2", "3"],]
        );
        assert_eq!(rows("a\"b,c\"d\"\n"), vec![vec!["a\"b", "c\"d\""]]);
        assert!(csv_rows("a\rb\n", ',').is_err());
    }

    #[test]
    fn po_entries() {
        let e = read_po("msgid \"\"\nmsgstr \"\"\n\n#. note\nmsgctxt \"k\"\nmsgid \"あ\\n\"\n\"い\"\nmsgstr \"A\"\n");
        assert_eq!(e.len(), 1);
        assert_eq!((e[0].source.as_str(), e[0].id.as_str(), e[0].context.as_str()), ("あ\nい", "k", "note"));
    }
}
