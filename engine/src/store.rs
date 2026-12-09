//! SQLite persistence (gametl/store.py): the game library. Same file, tables and migrations as the Python engine,
//! which may have the same database open at the same time (WAL, 30 s busy wait).
use crate::pyjson;
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// An error as the text the window and the command line show: `.map_err(e)`.
pub fn e(err: impl ToString) -> String {
    err.to_string()
}

/// A JSON field as text: "" when it is missing or not a string.
pub fn str_of<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("")
}

/// Bytes as lowercase hex, two digits each.
pub fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(s, "{b:02x}");
    }
    s
}

/// SHA-256 of the data as lowercase hex.
pub fn sha256_hex(data: &[u8]) -> String {
    use sha2::Digest;
    hex(&sha2::Sha256::digest(data))
}

/// The library folder: GAMETL_HOME, else %LOCALAPPDATA%\GameTL (~/.local/share/GameTL without it).
pub fn app_home() -> PathBuf {
    let p = match std::env::var_os("GAMETL_HOME").filter(|v| !v.is_empty()) {
        Some(base) => PathBuf::from(base),
        None => {
            let base = std::env::var_os("LOCALAPPDATA")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| home_dir().join(".local").join("share"));
            base.join("GameTL")
        }
    };
    let _ = std::fs::create_dir_all(&p);
    p
}

fn home_dir() -> PathBuf {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// `str(Path(p))` in Python: on Windows `/` becomes `\`, doubled separators and `.` parts go, no trailing one.
pub fn path_str(p: &Path) -> String {
    let s = p.to_string_lossy();
    if !cfg!(windows) {
        let mut out: Vec<&str> = Vec::new();
        for (i, part) in s.split('/').enumerate() {
            if (part.is_empty() && i > 0) || part == "." {
                continue;
            }
            out.push(part);
        }
        let j = out.join("/");
        return if j.is_empty() { if s.starts_with('/') { "/".into() } else { ".".into() } } else { j };
    }
    let s = s.replace('/', "\\");
    let (prefix, rest) = if let Some(r) = s.strip_prefix("\\\\") {
        ("\\\\", r)
    } else if s.len() >= 2 && s.as_bytes()[1] == b':' {
        (&s[..2], &s[2..])
    } else {
        ("", s.as_str())
    };
    let rooted = rest.starts_with('\\');
    let parts: Vec<&str> = rest.split('\\').filter(|x| !x.is_empty() && *x != ".").collect();
    let mut out = String::from(prefix);
    if rooted && prefix != "\\\\" {
        out.push('\\');
    }
    out.push_str(&parts.join("\\"));
    if out.is_empty() { ".".into() } else { out }
}

pub struct Db {
    pub conn: Connection,
}

impl Db {
    pub fn open(path: &Path, migrations: &[&str]) -> rusqlite::Result<Db> {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let conn = Connection::open(path)?;
        conn.busy_timeout(Duration::from_secs(30))?;
        conn.query_row("PRAGMA journal_mode=WAL", [], |_| Ok(()))?;
        conn.execute_batch("PRAGMA synchronous=NORMAL; PRAGMA foreign_keys=ON")?;
        let db = Db { conn };
        db.migrate(migrations)?;
        Ok(db)
    }

    fn version(&self) -> rusqlite::Result<usize> {
        self.conn.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0)).map(|v| v as usize)
    }

    /// Forward migrations, read again inside the write lock: the Python engine may have just migrated it.
    fn migrate(&self, migrations: &[&str]) -> rusqlite::Result<()> {
        if self.version()? >= migrations.len() {
            return Ok(());
        }
        self.conn.execute_batch("BEGIN IMMEDIATE")?;
        let run = || -> rusqlite::Result<()> {
            let version = self.version()?;
            for (i, script) in migrations.iter().enumerate().skip(version) {
                for statement in script.split(";\n").map(str::trim).filter(|s| !s.is_empty()) {
                    self.conn.execute(statement, [])?;
                }
                self.conn.execute_batch(&format!("PRAGMA user_version={}", i + 1))?;
            }
            Ok(())
        };
        match run() {
            Ok(()) => self.conn.execute_batch("COMMIT"),
            Err(e) => {
                let _ = self.conn.execute_batch("ROLLBACK");
                Err(e)
            }
        }
    }

    /// One write transaction (BEGIN IMMEDIATE … COMMIT, ROLLBACK when `f` fails), like `_DB.tx` in Python.
    pub fn tx<T>(&self, f: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> rusqlite::Result<T> {
        self.conn.execute_batch("BEGIN IMMEDIATE")?;
        match f(&self.conn) {
            Ok(v) => {
                self.conn.execute_batch("COMMIT")?;
                Ok(v)
            }
            Err(e) => {
                let _ = self.conn.execute_batch("ROLLBACK");
                Err(e)
            }
        }
    }

    /// Every row of a query as JSON objects, columns in table order (Python `dict(row)`).
    pub fn rows(&self, sql: &str, args: &[&dyn rusqlite::ToSql]) -> rusqlite::Result<Vec<Map<String, Value>>> {
        let mut st = self.conn.prepare(sql)?;
        let names: Vec<String> = st.column_names().map(|s| s.to_string()).collect();
        let mut rows = st.query(args)?;
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            let mut m = Map::new();
            for (i, n) in names.iter().enumerate() {
                m.insert(n.clone(), value_of(r.get_ref(i)?));
            }
            out.push(m);
        }
        Ok(out)
    }
}

fn value_of(v: ValueRef) -> Value {
    match v {
        ValueRef::Null => Value::Null,
        ValueRef::Integer(i) => Value::from(i),
        ValueRef::Real(f) => serde_json::Number::from_f64(f).map(Value::Number).unwrap_or(Value::Null),
        ValueRef::Text(t) => Value::String(String::from_utf8_lossy(t).into_owned()),
        ValueRef::Blob(b) => Value::String(String::from_utf8_lossy(b).into_owned()),
    }
}

/// store.now(): seconds, rounded to milliseconds.
pub fn now() -> f64 {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    (t.as_secs_f64() * 1000.0).round() / 1000.0
}

const LIBRARY_MIGRATIONS: &[&str] = &[
    "
        CREATE TABLE games(
            id TEXT PRIMARY KEY, title TEXT, source_path TEXT UNIQUE, project_dir TEXT,
            engine TEXT, version TEXT, adapter TEXT, source_lang TEXT, target_lang TEXT,
            added_at REAL, last_activity REAL, progress REAL DEFAULT 0, status TEXT DEFAULT '',
            cover TEXT DEFAULT '', note TEXT DEFAULT '');
        CREATE TABLE settings(key TEXT PRIMARY KEY, value TEXT)
        ",
    "ALTER TABLE games ADD COLUMN tags TEXT DEFAULT ''",
];

/// The game library (library.db in the library folder): games and settings.
pub struct Library {
    pub db: Db,
}

impl Library {
    pub fn open() -> rusqlite::Result<Library> {
        let lib = Library { db: Db::open(&app_home().join("library.db"), LIBRARY_MIGRATIONS)? };
        lib.upgrade_defaults()?;
        Ok(lib)
    }

    /// project._upgrade_defaults: once, a saved DeepSeek V4.1 Flash (the old Settings box always saved it) is dropped.
    fn upgrade_defaults(&self) -> rusqlite::Result<()> {
        if self.get_setting("defaults_version")?.and_then(|v| v.as_f64()).unwrap_or(1.0) >= 2.0 {
            return Ok(());
        }
        if let Some(Value::Object(mut d)) = self.get_setting("queue_defaults")?
            && d.get("model").and_then(Value::as_str) == Some("deepseek/deepseek-v4.1-flash")
        {
            d.shift_remove("model");
            self.set_setting("queue_defaults", &Value::Object(d))?;
        }
        self.set_setting("defaults_version", &Value::from(2))
    }

    pub fn get_setting(&self, key: &str) -> rusqlite::Result<Option<Value>> {
        let raw: Option<String> =
            self.db.conn.query_row("SELECT value FROM settings WHERE key=?", [key], |r| r.get(0)).optional()?;
        Ok(raw.map(|s| serde_json::from_str(&s).unwrap_or(Value::Null)))
    }

    pub fn set_setting(&self, key: &str, value: &Value) -> rusqlite::Result<()> {
        self.db.conn.execute(
            "INSERT INTO settings(key,value) VALUES(?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            params![key, pyjson::dumps(value, true)],
        )?;
        Ok(())
    }

    pub fn games(&self) -> rusqlite::Result<Vec<Map<String, Value>>> {
        self.db.rows("SELECT * FROM games ORDER BY last_activity DESC", &[])
    }

    /// The project folder of a library game.
    pub fn project_dir(&self, game_id: &str) -> rusqlite::Result<Option<String>> {
        self.db
            .conn
            .query_row("SELECT project_dir FROM games WHERE id=?", [game_id], |r| r.get::<_, Option<String>>(0))
            .optional()
            .map(Option::flatten)
    }

    pub fn touch(&self, game_id: &str, progress: Option<f64>, status: Option<&str>) -> rusqlite::Result<()> {
        let mut sets = vec!["last_activity=?"];
        let mut args: Vec<rusqlite::types::Value> = vec![now().into()];
        if let Some(p) = progress {
            sets.push("progress=?");
            args.push(p.into());
        }
        if let Some(s) = status {
            sets.push("status=?");
            args.push(s.to_string().into());
        }
        args.push(game_id.to_string().into());
        let sql = format!("UPDATE games SET {} WHERE id=?", sets.join(","));
        self.db.conn.execute(&sql, rusqlite::params_from_iter(args))?;
        Ok(())
    }

    pub fn remove(&self, game_id: &str) -> rusqlite::Result<()> {
        self.db.conn.execute("DELETE FROM games WHERE id=?", [game_id])?;
        Ok(())
    }

    pub fn rename(&self, game_id: &str, title: &str) -> rusqlite::Result<()> {
        self.db.conn.execute("UPDATE games SET title=? WHERE id=?", params![title, game_id])?;
        Ok(())
    }

    pub fn set_tags(&self, game_id: &str, tags: &[String]) -> rusqlite::Result<()> {
        let v = Value::from(tags.to_vec());
        self.db.conn.execute("UPDATE games SET tags=? WHERE id=?", params![pyjson::dumps(&v, false), game_id])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn windows_paths_like_python() {
        for (p, s) in [
            ("C:/Users/x/GameTL/", "C:\\Users\\x\\GameTL"),
            ("C:\\a\\\\b\\.\\c", "C:\\a\\b\\c"),
            (".", "."),
            ("./cover.png", "cover.png"),
            ("\\\\server\\share\\x", "\\\\server\\share\\x"),
            ("C:\\", "C:\\"),
        ] {
            assert_eq!(path_str(Path::new(p)), s);
        }
    }
}
