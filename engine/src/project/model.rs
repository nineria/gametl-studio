//! What the game types hand the rest of the engine (gametl/model.py): text units with stable ids, findings of the
//! check (issues), and the scan report.
use crate::pyjson;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

pub mod scope {
    pub const DIALOGUE: &str = "dialogue";
    pub const CHOICES: &str = "choices";
    pub const UI: &str = "ui";
    pub const DATABASE: &str = "database";
    pub const SYSTEM: &str = "system";
    pub const PLUGINS: &str = "plugins";
    pub const SCRIPTS: &str = "scripts";
    pub const METADATA: &str = "metadata";
    pub const DOCUMENTS: &str = "documents";
    pub const CATALOG: &str = "catalog";
}

/// One translatable piece of text (model.TextUnit). `uid` is a stable locator, never the source text.
#[derive(Debug, Clone)]
pub struct TextUnit {
    pub uid: String,
    pub scope: String,
    pub kind: String,
    pub file: String,
    pub locator: Value,
    pub source: String,
    pub context: String,
    pub speaker: String,
    pub grammar: String,
    pub line_policy: String,
    pub max_width: Option<i64>,
    pub max_lines: Option<i64>,
    pub refs: Value,
    pub classification: String,
    pub selected: bool,
    pub notes: String,
    pub order: i64,
}

impl TextUnit {
    pub fn new(uid: String, scope: &str, kind: &str, file: &str, locator: Value, source: String) -> TextUnit {
        TextUnit {
            uid,
            scope: scope.into(),
            kind: kind.into(),
            file: file.into(),
            locator,
            source,
            context: String::new(),
            speaker: String::new(),
            grammar: "generic".into(),
            line_policy: "preserve".into(),
            max_width: None,
            max_lines: None,
            refs: Value::Array(vec![]),
            classification: "visible".into(),
            selected: true,
            notes: String::new(),
            order: 0,
        }
    }

    pub fn context_class(&self) -> String {
        format!("{}|{}|{}|{}", self.kind, self.speaker, self.line_policy, self.grammar)
    }

    /// Dedup key for requests: identical text in the same kind of context shares one request item.
    pub fn segment_key(&self) -> String {
        segment_key(&self.source, &self.context_class())
    }

    /// The `units` row (model.TextUnit.to_row + its segment).
    pub fn row(&self) -> Vec<(&'static str, rusqlite::types::Value)> {
        use rusqlite::types::Value as S;
        let t = |s: &str| S::Text(s.to_string());
        let opt = |v: Option<i64>| v.map_or(S::Null, S::Integer);
        vec![
            ("uid", t(&self.uid)),
            ("scope", t(&self.scope)),
            ("kind", t(&self.kind)),
            ("file", t(&self.file)),
            ("locator", t(&pyjson::dumps(&self.locator, false))),
            ("source", t(&self.source)),
            ("context", t(&self.context)),
            ("speaker", t(&self.speaker)),
            ("grammar", t(&self.grammar)),
            ("line_policy", t(&self.line_policy)),
            ("max_width", opt(self.max_width)),
            ("max_lines", opt(self.max_lines)),
            ("refs", t(&pyjson::dumps(&self.refs, false))),
            ("classification", t(&self.classification)),
            ("selected", S::Integer(self.selected as i64)),
            ("notes", t(&self.notes)),
            ("ord", S::Integer(self.order)),
            ("segment", t(&self.segment_key())),
        ]
    }

    /// model.TextUnit.from_row
    pub fn from_row(r: &rusqlite::Row) -> rusqlite::Result<TextUnit> {
        let text = |k: &str| -> rusqlite::Result<String> { Ok(r.get::<_, Option<String>>(k)?.unwrap_or_default()) };
        let json_of = |s: String| serde_json::from_str(&s).unwrap_or(Value::Null);
        let refs = text("refs")?;
        Ok(TextUnit {
            uid: text("uid")?,
            scope: text("scope")?,
            kind: text("kind")?,
            file: text("file")?,
            locator: json_of(text("locator")?),
            source: text("source")?,
            context: text("context")?,
            speaker: text("speaker")?,
            grammar: text("grammar")?,
            line_policy: text("line_policy")?,
            max_width: r.get("max_width")?,
            max_lines: r.get("max_lines")?,
            refs: if refs.is_empty() || refs == "[]" { Value::Array(vec![]) } else { json_of(refs) },
            classification: text("classification")?,
            selected: r.get::<_, Option<i64>>("selected")?.unwrap_or(0) != 0,
            notes: text("notes")?,
            order: r.get::<_, Option<i64>>("ord")?.unwrap_or(0),
        })
    }
}

pub fn segment_key(source: &str, context_class: &str) -> String {
    let h = Sha256::digest(format!("{context_class}\u{0}{source}").as_bytes());
    crate::store::hex(&h[..16])
}

/// A finding of a check or a write (model.Issue).
#[derive(Debug, Clone)]
pub struct Issue {
    pub severity: String,
    pub category: String,
    pub message: String,
    pub file: String,
    pub locator: Value,
    pub uid: String,
    pub preview: String,
}

impl Issue {
    pub fn new(severity: &str, category: &str, message: impl Into<String>) -> Issue {
        Issue {
            severity: severity.into(),
            category: category.into(),
            message: message.into(),
            file: String::new(),
            locator: Value::Null,
            uid: String::new(),
            preview: String::new(),
        }
    }

    pub fn file(mut self, f: &str) -> Issue {
        self.file = f.into();
        self
    }

    pub fn locator(mut self, l: Value) -> Issue {
        self.locator = l;
        self
    }

    pub fn uid(mut self, u: &str) -> Issue {
        self.uid = u.into();
        self
    }

    pub fn preview(mut self, p: String) -> Issue {
        self.preview = p;
        self
    }
}

/// model.InventoryReport, kept as JSON in its field order (it is saved as the project's "inventory").
pub struct Report {
    pub counts: Map<String, Value>,
    pub characters: Map<String, Value>,
    pub uncertain: Map<String, Value>,
    pub unsupported: Vec<Value>,
    pub unrecognized: Vec<Value>,
    pub images: Vec<Value>,
    pub samples: Map<String, Value>,
    pub notes: Vec<Value>,
}

impl Report {
    pub fn new() -> Report {
        Report {
            counts: Map::new(),
            characters: Map::new(),
            uncertain: Map::new(),
            unsupported: Vec::new(),
            unrecognized: Vec::new(),
            images: Vec::new(),
            samples: Map::new(),
            notes: Vec::new(),
        }
    }

    /// Counts, characters and up to 5 samples per kind, as the game types do for each unit.
    pub fn count(&mut self, u: &TextUnit) {
        let scope = self.counts.entry(u.scope.clone()).or_insert_with(|| json!({}));
        let k = scope.as_object_mut().unwrap().entry(u.kind.clone()).or_insert(Value::from(0));
        *k = Value::from(k.as_i64().unwrap_or(0) + 1);
        let ch = self.characters.entry(u.scope.clone()).or_insert(Value::from(0));
        *ch = Value::from(ch.as_i64().unwrap_or(0) + u.source.chars().count() as i64);
        let s = self.samples.entry(u.kind.clone()).or_insert_with(|| json!([]));
        if let Some(a) = s.as_array_mut()
            && a.len() < 5
        {
            a.push(Value::from(preview(&u.source, 80)));
        }
    }

    pub fn to_json(&self) -> Value {
        json!({"counts": self.counts, "characters": self.characters, "uncertain": self.uncertain,
               "unsupported": self.unsupported, "unrecognized": self.unrecognized, "images": self.images,
               "samples": self.samples, "notes": self.notes})
    }
}

/// model.preview: one line (⏎ for line breaks), at most `n` characters.
pub fn preview(text: &str, n: usize) -> String {
    let t = text.replace('\n', "⏎");
    if t.chars().count() <= n { t } else { t.chars().take(n - 1).collect::<String>() + "…" }
}
