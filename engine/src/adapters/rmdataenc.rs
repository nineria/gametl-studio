//! The "DataEncryption" plugin some RPG Maker MZ games ship (js/plugins/DataEncryption.js): every database file (except the
//! names in its `exceptedNames` setting, normally `$dataSystem,$dataMap`) lives in `data_encrypted/` with its characters
//! shuffled. The shuffle is a Fisher-Yates pass driven by a seeded xorshift generator; the seed is the plugin's `seed`
//! setting, so the text can be put back in order without running the game.
//!
//! GameTL reads those files as if they were `data/<name>.json` (the untouched copy holds the unshuffled text). The
//! English goes into plain `data/<name>.json` files and the plugin is told, through `exceptedNames`, to read those
//! names from `data/` instead of `data_encrypted/`.

use super::ApplyResult;
use super::rmgame;
use serde_json::Value;
use std::path::Path;

const PLUGIN: &str = "DataEncryption";
const FOLDER: &str = "data_encrypted";

pub struct DataEnc {
    seed: i32,
    excepted: Vec<String>,
}

/// The plugin as the game's plugins.js enables it, when the game keeps data files in `data_encrypted/`.
pub fn find(content_root: &Path) -> Option<DataEnc> {
    if !content_root.join(FOLDER).is_dir() {
        return None;
    }
    let plugins = rmgame::load_plugins(&content_root.join("js").join("plugins.js")).ok()?;
    let p = plugins.iter().find(|p| p.get("name").and_then(Value::as_str) == Some(PLUGIN))?;
    if !p.get("status").is_some_and(crate::library::truthy) {
        return None;
    }
    let params = p.get("parameters")?;
    let seed: f64 = params.get("seed")?.as_str()?.trim().parse().ok()?;
    let excepted = params
        .get("exceptedNames")
        .and_then(Value::as_str)
        .map(|s| s.split(',').map(str::to_string).collect())
        .unwrap_or_default();
    Some(DataEnc { seed: seed as i64 as i32, excepted })
}

/// The variable the game loads a database file into (`Actors.json` → `$dataActors`).
fn variable(file: &str) -> String {
    format!("$data{}", rmgame::stem(file))
}

impl DataEnc {
    /// `.json` files in data_encrypted/ the plugin shuffled (the others, e.g. its CSV, are not database files).
    pub fn files(&self, content_root: &Path) -> Vec<String> {
        let mut out: Vec<String> = std::fs::read_dir(content_root.join(FOLDER))
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".json") && !self.excepted.contains(&variable(n)))
            .collect();
        out.sort();
        out
    }

    /// The numbers the plugin draws, one per character position: the same list for every file.
    fn draws(&self, n: usize) -> Vec<f64> {
        let (mut x, mut y, mut z, mut w) = (0x8b55cbe_i32, 0x38a49dcb_i32, 0x2af298fc_i32, self.seed);
        let mut out = Vec::with_capacity(n);
        for _ in 0..n {
            let t = x ^ x.wrapping_shl(11);
            x = y;
            y = z;
            z = w;
            w = (w ^ ((w as u32) >> 19) as i32) ^ (t ^ ((t as u32) >> 8) as i32);
            out.push(((w as i64).abs() % 100_000) as f64 / 100_000.0);
        }
        out
    }

    /// The text of a shuffled file, in order again (the plugin counts UTF-16 units, as JavaScript strings do).
    pub fn unshuffle(&self, raw: &[u8]) -> Vec<u8> {
        let mut units: Vec<u16> = String::from_utf8_lossy(raw).encode_utf16().collect();
        let n = units.len();
        for (i, d) in self.draws(n).into_iter().enumerate().rev() {
            units.swap(i, (d * n as f64).floor() as usize);
        }
        String::from_utf16_lossy(&units).into_bytes()
    }

    /// The untouched copy's `data/<name>.json` of a shuffled file: only when it comes out as JSON.
    pub fn plain(&self, content_root: &Path, file: &str) -> Option<Vec<u8>> {
        let raw = std::fs::read(content_root.join(FOLDER).join(file)).ok()?;
        let plain = self.unshuffle(&raw);
        serde_json::from_slice::<Value>(&plain).is_ok().then_some(plain)
    }

    /// Database files that can be read, as `<prefix>data/<name>.json` (a file the game also keeps plainly is not listed).
    pub fn readable(&self, content_root: &Path, prefix: &str) -> Vec<String> {
        self.files(content_root)
            .into_iter()
            .filter(|f| !content_root.join("data").join(f).is_file())
            .filter(|f| self.plain(content_root, f).is_some())
            .map(|f| format!("{prefix}data/{f}"))
            .collect()
    }
}

/// After an apply: the files of `res` that the game would still read shuffled and unchanged from data_encrypted/ are
/// named in the plugin's `exceptedNames`, so it reads the English `data/` files instead.
pub fn release_written(
    source: &Path,
    base: &Path,
    work: &Path,
    prefix: &str,
    res: &mut ApplyResult,
) -> Result<(), String> {
    let Some(enc) = find(&source.join(prefix)) else { return Ok(()) };
    let shuffled = enc.files(&source.join(prefix));
    let data = format!("{prefix}data/");
    let names: Vec<String> = res
        .changed
        .iter()
        .filter_map(|(rel, _)| rel.strip_prefix(&data))
        .filter(|f| shuffled.iter().any(|s| s == f))
        .map(variable)
        .collect();
    if names.is_empty() {
        return Ok(());
    }
    let rel_list = format!("{prefix}js/plugins.js");
    let listing = work.join(&rel_list);
    let from = if listing.is_file() { listing.clone() } else { base.join(&rel_list) };
    let text = rmgame::read_text(&from)?;
    let mut plugins = rmgame::load_plugins(&from)?;
    for p in plugins.iter_mut().filter(|p| p.get("name").and_then(Value::as_str) == Some(PLUGIN)) {
        let params = p.get_mut("parameters").and_then(Value::as_object_mut).ok_or("DataEncryption has no settings")?;
        let mut list: Vec<String> = params
            .get("exceptedNames")
            .and_then(Value::as_str)
            .map(|s| s.split(',').filter(|n| !n.is_empty()).map(str::to_string).collect())
            .unwrap_or_default();
        for n in &names {
            if !list.contains(n) {
                list.push(n.clone());
            }
        }
        params.insert("exceptedNames".into(), Value::String(list.join(",")));
    }
    if let Some(d) = listing.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    std::fs::write(&listing, rmgame::dump_plugins(&text, &plugins)?).map_err(|e| e.to_string())?;
    if !res.changed.iter().any(|(r, _)| *r == rel_list) {
        res.changed.push((rel_list, "runtime".into()));
    }
    Ok(())
}

/// For the structure check: a plugin entry of the English copy with the names `release_written` added to
/// `exceptedNames` taken out again (the entry otherwise stays as it was).
pub fn ignore_released(base: &Value, work: &mut Value) {
    if work.get("name").and_then(Value::as_str) != Some(PLUGIN) {
        return;
    }
    let names = |p: &Value| -> Vec<String> {
        p.pointer("/parameters/exceptedNames")
            .and_then(Value::as_str)
            .map(|s| s.split(',').map(str::to_string).collect())
            .unwrap_or_default()
    };
    let before = names(base);
    let now = names(work);
    if now.iter().all(|n| n.is_empty() || n.starts_with("$data"))
        && before.iter().all(|n| now.contains(n))
        && let Some(v) = base.pointer("/parameters/exceptedNames").cloned()
        && let Some(slot) = work.pointer_mut("/parameters/exceptedNames")
    {
        *slot = v;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn enc() -> DataEnc {
        DataEnc { seed: 521478963, excepted: vec!["$dataSystem".into(), "$dataMap".into()] }
    }

    #[test]
    fn draws_match_the_plugin() {
        // the first numbers the plugin itself produces with this seed
        assert_eq!(enc().draws(4), vec![0.78141, 0.18127, 0.02403, 0.85748]);
    }

    #[test]
    fn a_shuffled_file_comes_back() {
        let e = enc();
        let text = "[null,{\"id\":1,\"name\":\"勇者 hero\",\"note\":\"line\\nbreak\"}]";
        // the plugin's own shuffle: swap each position with the one a draw points at, front to back
        let mut units: Vec<u16> = text.encode_utf16().collect();
        let n = units.len();
        for (i, d) in e.draws(n).into_iter().enumerate() {
            units.swap(i, (d * n as f64).floor() as usize);
        }
        let shuffled = String::from_utf16_lossy(&units);
        assert_ne!(shuffled, text);
        assert_eq!(String::from_utf8(e.unshuffle(shuffled.as_bytes())).unwrap(), text);
    }

    #[test]
    fn variables_follow_the_file_names() {
        assert_eq!(variable("Actors.json"), "$dataActors");
        assert_eq!(variable("CommonEvents.json"), "$dataCommonEvents");
    }
}
