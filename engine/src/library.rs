//! Game library helpers (gametl/library.py): tags, sorting, games whose folder is gone.
pub mod addgame;
pub mod removal;
pub mod trash;
use serde_json::{Map, Value};
use std::path::Path;

/// Sort orders of the game list: key and the name shown.
pub const SORTS: &[(&str, &str)] = &[("recent", "Recently Played"), ("name", "Name"), ("added", "Date Added")];

/// Python's `str.split()` whitespace (it also counts the separators \x1c-\x1f).
fn py_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// `" ".join(text.split())`: runs of whitespace become one space, none at the ends.
pub fn squash(text: &str) -> String {
    text.split(py_space).filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" ")
}

/// Python truthiness of a JSON value.
pub fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

pub fn tags_of(game: &Map<String, Value>) -> Vec<String> {
    let raw = match game.get("tags") {
        Some(Value::String(s)) if !s.is_empty() => s.as_str(),
        _ => "[]",
    };
    match serde_json::from_str::<Value>(raw) {
        Ok(Value::Array(a)) => a
            .into_iter()
            .filter_map(|t| match t {
                Value::String(s) if !s.trim_matches(py_space).is_empty() => Some(s),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// 'RPG, Finished,  rpg' → ['RPG', 'Finished'] (comma separated, case-insensitive duplicates dropped).
pub fn parse_tags(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for t in text.split(',') {
        let t = squash(t);
        if !t.is_empty() && seen.insert(t.to_lowercase()) {
            out.push(t);
        }
    }
    out
}

pub fn all_tags(games: &[Map<String, Value>]) -> Vec<String> {
    let mut seen: Vec<(String, String)> = Vec::new();
    for g in games {
        for t in tags_of(g) {
            let low = t.to_lowercase();
            if !seen.iter().any(|(l, _)| *l == low) {
                seen.push((low, t));
            }
        }
    }
    let mut tags: Vec<String> = seen.into_iter().map(|(_, t)| t).collect();
    tags.sort_by_key(|t| t.to_lowercase());
    tags
}

fn num(g: &Map<String, Value>, key: &str) -> f64 {
    g.get(key).and_then(Value::as_f64).unwrap_or(0.0)
}

/// Stable like Python's `sorted`, so games that tie keep the database order.
pub fn sort_games(mut games: Vec<Map<String, Value>>, how: &str) -> Vec<Map<String, Value>> {
    match how {
        "name" => games.sort_by_key(|g| g.get("title").and_then(Value::as_str).unwrap_or("").to_lowercase()),
        "added" => games.sort_by(|a, b| num(b, "added_at").total_cmp(&num(a, "added_at"))),
        _ => games.sort_by(|a, b| num(b, "last_activity").total_cmp(&num(a, "last_activity"))),
    }
    games
}

/// `f"{n:,}"`: 12,345.
pub fn thousands(n: i64) -> String {
    let digits = n.unsigned_abs().to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    if n < 0 { format!("-{out}") } else { out }
}

/// Python's `Path.resolve()`: the real path when it exists, else the absolute one with `.` and `..` worked out.
pub fn resolve(p: &Path) -> std::path::PathBuf {
    if let Ok(real) = std::fs::canonicalize(p) {
        return real;
    }
    let abs = std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf());
    let mut out = std::path::PathBuf::new();
    for c in abs.components() {
        match c {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}

fn is_under(path: &Path, parent: &Path) -> bool {
    resolve(path).starts_with(resolve(parent))
}

/// tempfile.gettempdir(): TMPDIR, TEMP or TMP, else the system's.
fn temp_dir() -> std::path::PathBuf {
    for k in ["TMPDIR", "TEMP", "TMP"] {
        if let Some(v) = std::env::var_os(k).filter(|v| !v.is_empty()) {
            return v.into();
        }
    }
    std::env::temp_dir()
}

const READ_ONLY_SAMPLE: usize = 4000; // files looked at for the read-only check (big games stay fast)
static TEMP_UNPACK: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r"(?i)^(rar\$|7zo|temp\d+_|bnz\.)").unwrap());

fn damaged(name: &std::ffi::OsStr) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        name.encode_wide().any(|u| u == 0xFFFD)
    }
    #[cfg(not(windows))]
    {
        name.to_string_lossy().contains('\u{FFFD}')
    }
}

fn read_only(path: &Path) -> bool {
    match std::fs::metadata(path) {
        #[cfg(unix)]
        Ok(m) => {
            use std::os::unix::fs::PermissionsExt;
            m.permissions().mode() & 0o200 == 0
        }
        #[cfg(not(unix))]
        Ok(m) => m.permissions().readonly(),
        Err(_) => false,
    }
}

struct Walk {
    damaged: Vec<String>,
    read_only: i64,
    looked: usize,
}

/// os.walk(top-down) over a folder: damaged names (the first 3) and read-only files among the first files.
/// Returns false once enough files were looked at.
fn walk(dir: &Path, w: &mut Walk) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else { return true };
    let (mut dirs, mut files) = (Vec::new(), Vec::new());
    for entry in entries.flatten() {
        let is_dir = entry.path().is_dir();
        let link = entry.file_type().is_ok_and(|t| t.is_symlink());
        if is_dir { dirs.push((entry.file_name(), link)) } else { files.push(entry.file_name()) }
    }
    for name in dirs.iter().map(|(n, _)| n).chain(files.iter()) {
        if damaged(name) && w.damaged.len() < 3 {
            w.damaged.push(name.to_string_lossy().into_owned());
        }
    }
    for name in &files {
        w.looked += 1;
        if w.looked > READ_ONLY_SAMPLE {
            return false;
        }
        if read_only(&dir.join(name)) {
            w.read_only += 1;
        }
    }
    for (name, link) in &dirs {
        if !link && !walk(&dir.join(name), w) {
            return false;
        }
    }
    true
}

/// Problems with where a game is: (tone, plain-language text); tone is "bad", "warn" or "info".
pub fn folder_warnings(folder: &Path) -> Vec<(&'static str, String)> {
    if !folder.exists() {
        return vec![(
            "bad",
            "The game's folder can't be found any more — it was moved, deleted or is on a drive that isn't connected"
                .into(),
        )];
    }
    let mut out = Vec::new();
    let text = crate::store::path_str(folder);
    if text.starts_with("\\\\") || text.starts_with("//") {
        out.push((
            "warn",
            "The game is on a network folder — copy it to this PC; games often can't save or load files there".into(),
        ));
    }
    // opened from inside an archive: WinRAR "Rar$EX…", 7-Zip "7zO…", Explorer "Temp1_x.zip", Bandizip "BNZ.…"
    if is_under(folder, &temp_dir())
        && folder.components().any(|c| TEMP_UNPACK.is_match(&c.as_os_str().to_string_lossy()))
    {
        out.push((
            "bad",
            "The game is in a temporary folder (opened straight from a ZIP/RAR) — unzip it to a normal folder first, \
             or it may disappear"
                .into(),
        ));
    }
    let mut w = Walk { damaged: Vec::new(), read_only: 0, looked: 0 };
    walk(folder, &mut w);
    if let Some(first) = w.damaged.first() {
        out.push((
            "warn",
            format!(
                "Some file names are damaged (“{first}”) — the archive was unpacked with the wrong language setting; \
                 unpack it again with 7-Zip or Bandizip, or the game may miss files"
            ),
        ));
    }
    if w.read_only > 0 {
        out.push((
            "info",
            format!(
                "{} file(s) in the game folder are read-only — GameTL copies them, but the original game may not be \
                 able to save",
                thousands(w.read_only)
            ),
        ));
    }
    out
}

type Checked = std::collections::HashMap<String, (std::time::Instant, Vec<(&'static str, String)>)>;
static CHECKED: std::sync::Mutex<Option<Checked>> = std::sync::Mutex::new(None);

/// folder_warnings, looked at again at most every 2 minutes (the Overview is redrawn often).
pub fn folder_warnings_cached(folder: &Path) -> Vec<(&'static str, String)> {
    let key = crate::store::path_str(folder);
    let mut c = CHECKED.lock().unwrap_or_else(|e| e.into_inner());
    let map = c.get_or_insert_with(Default::default);
    if let Some((at, found)) = map.get(&key)
        && at.elapsed().as_secs_f64() < 120.0
    {
        return found.clone();
    }
    let found = folder_warnings(folder);
    map.insert(key, (std::time::Instant::now(), found.clone()));
    found
}

/// Games whose original folder (or file) is no longer there, e.g. deleted or on an unplugged drive.
pub fn missing_games(games: &[Map<String, Value>]) -> Vec<&Map<String, Value>> {
    games
        .iter()
        .filter(|g| match g.get("source_path").and_then(Value::as_str) {
            Some(p) if !p.is_empty() => !Path::new(p).exists(),
            _ => false,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn game(v: Value) -> Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn tags() {
        assert_eq!(parse_tags("RPG, Finished,  rpg"), ["RPG", "Finished"]);
        assert_eq!(parse_tags(" a   b ,,"), ["a b"]);
        assert_eq!(tags_of(&game(json!({"tags": "[\"RPG\", \" \", 3, \"x\"]"}))), ["RPG", "x"]);
        assert!(tags_of(&game(json!({"tags": "not json"}))).is_empty());
        let gs = [game(json!({"tags": "[\"rpg\", \"Zed\"]"})), game(json!({"tags": "[\"RPG\", \"apple\"]"}))];
        assert_eq!(all_tags(&gs), ["apple", "rpg", "Zed"]);
    }

    #[test]
    fn sorting_is_stable() {
        let gs = vec![
            game(json!({"id": "a", "title": "beta", "last_activity": 1.0, "added_at": 5.0})),
            game(json!({"id": "b", "title": "Alpha", "last_activity": 1.0, "added_at": null})),
            game(json!({"id": "c", "title": "alpha", "last_activity": 2.0, "added_at": 5.0})),
        ];
        let ids =
            |v: Vec<Map<String, Value>>| v.iter().map(|g| g["id"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        assert_eq!(ids(sort_games(gs.clone(), "recent")), ["c", "a", "b"]);
        assert_eq!(ids(sort_games(gs.clone(), "name")), ["b", "c", "a"]);
        assert_eq!(ids(sort_games(gs, "added")), ["a", "c", "b"]);
    }
}
