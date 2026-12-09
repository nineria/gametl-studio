//! Electron `app.asar` archives (gametl/adapters/tyrano/asar.py), reading: `uint32 4`, `uint32 header size`,
//! `uint32`, `uint32 JSON length`, the JSON file table, then the file data at `offset` (a decimal string, from the
//! data start). Only the file list is read here so far (which scenario files a game has).
use crate::store::sha256_hex;
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

pub struct Asar {
    path: std::path::PathBuf,
    /// where the file data starts
    base: u64,
    /// the JSON file table as the archive has it
    header: Value,
    /// path inside the archive → its entry, in the table's order
    files: Vec<(String, Map<String, Value>)>,
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

impl Asar {
    pub fn open(path: &Path) -> Result<Asar, String> {
        let mut f = std::fs::File::open(path).map_err(|e| e.to_string())?;
        let mut head = [0u8; 16];
        if f.read_exact(&mut head).is_err() || u32_at(&head, 0) != 4 {
            return Err("not an Electron app.asar archive".into());
        }
        let header_size = u32_at(&head, 4) as u64;
        let json_len = u32_at(&head, 12) as usize;
        let mut raw = vec![0u8; json_len];
        f.read_exact(&mut raw).map_err(|e| format!("the archive's file table can't be read: {e}"))?;
        let header: Value =
            serde_json::from_slice(&raw).map_err(|e| format!("the archive's file table can't be read: {e}"))?;
        let mut files = Vec::new();
        index(&header, "", &mut files);
        // names become paths to write to
        if let Some((n, _)) = files.iter().find(|(n, _)| crate::project::patch::unsafe_path(n)) {
            return Err(format!("the archive names a file outside the game folder: {n}"));
        }
        Ok(Asar { path: path.to_path_buf(), base: 8 + header_size, header, files })
    }

    /// A file's bytes; None when the archive has no such file.
    pub fn read(&self, name: &str) -> Option<Vec<u8>> {
        let (_, e) = self.files.iter().find(|(n, _)| n == name)?;
        if e.get("unpacked").is_some_and(crate::library::truthy) {
            let folder = format!("{}.unpacked", self.path.file_name()?.to_string_lossy());
            return std::fs::read(self.path.parent()?.join(folder).join(name)).ok();
        }
        let offset: u64 = e.get("offset")?.as_str()?.parse().ok()?;
        let size: usize = e.get("size")?.as_u64()? as usize;
        let mut f = std::fs::File::open(&self.path).ok()?;
        f.seek(SeekFrom::Start(self.base + offset)).ok()?;
        let mut out = Vec::with_capacity(size);
        f.take(size as u64).read_to_end(&mut out).ok()?;
        Some(out)
    }

    pub fn names(&self) -> Vec<String> {
        self.files.iter().map(|(n, _)| n.clone()).collect()
    }

    /// asar.write_copy: the archive written to `dest` with these files changed (same names). Made as a new file renamed
    /// over `dest`: a hard-linked original stays untouched.
    pub fn write_copy(&self, dest: &Path, replace: &HashMap<String, Vec<u8>>) -> Result<(), String> {
        let stored = |e: &Map<String, Value>| !e.get("unpacked").is_some_and(crate::library::truthy);
        let unknown: Vec<&String> =
            replace.keys().filter(|n| !self.files.iter().any(|(k, e)| k == *n && stored(e))).collect();
        if !unknown.is_empty() {
            return Err(format!("not in the archive (or stored outside it): {unknown:?}"));
        }
        let offset_of = |e: &Map<String, Value>| -> Result<u64, String> {
            e.get("offset")
                .and_then(Value::as_str)
                .and_then(|s| s.parse().ok())
                .ok_or_else(|| "bad archive entry".to_string())
        };
        let mut order: Vec<(u64, &str, &Map<String, Value>)> = Vec::new();
        for (name, e) in self.files.iter().filter(|(_, e)| stored(e)) {
            order.push((offset_of(e)?, name, e));
        }
        order.sort_by(|a, b| (a.0, a.1).cmp(&(b.0, b.1)));
        let mut header = self.header.clone();
        let mut at = 0u64;
        for (_, name, e) in &order {
            let size = match replace.get(*name) {
                Some(data) => data.len() as u64,
                None => e.get("size").and_then(Value::as_u64).ok_or("bad archive entry")?,
            };
            let entry = entry_mut(&mut header, name).ok_or("bad archive entry")?;
            entry["offset"] = Value::String(at.to_string());
            entry["size"] = Value::from(size);
            if let (Some(data), Some(old)) = (replace.get(*name), entry.get("integrity").cloned()) {
                let block = old.get("blockSize").and_then(Value::as_u64).unwrap_or(BLOCK) as usize;
                entry["integrity"] = integrity(data, block);
            }
            at += size;
        }
        let raw = crate::pyjson::dumps_compact(&header).into_bytes();
        let mut padded = raw.clone();
        padded.resize(raw.len() + (4 - raw.len() % 4) % 4, 0);
        let mut pickle = Vec::with_capacity(padded.len() + 8);
        pickle.extend_from_slice(&((padded.len() + 4) as u32).to_le_bytes());
        pickle.extend_from_slice(&(raw.len() as u32).to_le_bytes());
        pickle.extend_from_slice(&padded);
        let tmp = dest.with_extension("asar.part");
        let mut src = std::fs::File::open(&self.path).map_err(|e| e.to_string())?;
        let mut out = std::io::BufWriter::new(std::fs::File::create(&tmp).map_err(|e| e.to_string())?);
        let write = |out: &mut std::io::BufWriter<std::fs::File>, b: &[u8]| out.write_all(b).map_err(|e| e.to_string());
        write(&mut out, &4u32.to_le_bytes())?;
        write(&mut out, &(pickle.len() as u32).to_le_bytes())?;
        write(&mut out, &pickle)?;
        for (offset, name, e) in &order {
            if let Some(data) = replace.get(*name) {
                write(&mut out, data)?;
                continue;
            }
            src.seek(SeekFrom::Start(self.base + offset)).map_err(|e| e.to_string())?;
            let size = e.get("size").and_then(Value::as_u64).unwrap_or(0);
            let copied = std::io::copy(&mut (&mut src).take(size), &mut out).map_err(|e| e.to_string())?;
            if copied != size {
                return Err(format!("the archive ends inside {name}"));
            }
        }
        out.flush().map_err(|e| e.to_string())?;
        drop(out);
        drop(src);
        crate::project::inplace::rename(&tmp, dest).map_err(|e| e.to_string())
    }
}

const BLOCK: u64 = 4194304;

/// asar.integrity
fn integrity(data: &[u8], block: usize) -> Value {
    let blocks: Vec<String> =
        if data.is_empty() { vec![sha256_hex(b"")] } else { data.chunks(block.max(1)).map(sha256_hex).collect() };
    serde_json::json!({"algorithm": "SHA256", "hash": sha256_hex(data), "blockSize": block, "blocks": blocks})
}

fn entry_mut<'a>(header: &'a mut Value, name: &str) -> Option<&'a mut Value> {
    let mut node = header;
    for part in name.split('/') {
        node = node.get_mut("files")?.get_mut(part)?;
    }
    Some(node)
}

fn index(node: &Value, prefix: &str, out: &mut Vec<(String, Map<String, Value>)>) {
    let Some(files) = node.get("files").and_then(Value::as_object) else { return };
    for (name, e) in files {
        let path = format!("{prefix}{name}");
        if e.get("files").is_some() {
            index(e, &format!("{path}/"), out);
        } else if e.get("link").is_none()
            && let Some(m) = e.as_object()
        {
            out.push((path, m.clone()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_leaving_the_game_folder_is_refused() {
        let f = std::env::temp_dir().join(format!("gametl-asar-{}", std::process::id()));
        for (name, ok) in [("a.ks", true), ("..", false), ("C:x.ks", false)] {
            let json = serde_json::json!({"files": {name: {"size": 0, "offset": "0"}}}).to_string();
            let mut out = Vec::new();
            for n in [4, json.len() as u32 + 8, json.len() as u32 + 4, json.len() as u32] {
                out.extend(n.to_le_bytes());
            }
            out.extend(json.bytes());
            std::fs::write(&f, out).unwrap();
            assert_eq!(Asar::open(&f).is_ok(), ok, "{name}");
        }
        let _ = std::fs::remove_file(f);
    }
}
