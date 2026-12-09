//! RPG Maker XP / VX / VX Ace encrypted archives (gametl/adapters/rgss/archive.py): `Game.rgssad` / `.rgss2a`
//! (version 1) and `Game.rgss3a` (3). Names and data are XORed with a key that moves on as `key * 7 + 3`; version 1
//! starts from 0xDEADCAFE and also scrambles the entry table, version 3 starts from `seed * 9 + 3`. Only the file
//! list and files are read here; an English copy gets the archive's files as plain files and no archive.
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

const MAGIC: &[u8] = b"RGSSAD\x00";
const NAMES: &[&str] = &["Game.rgss3a", "Game.rgss2a", "Game.rgssad"];

fn next(k: u32) -> u32 {
    k.wrapping_mul(7).wrapping_add(3)
}

/// The game's archive, if it has one.
pub fn find(game: &Path) -> Option<PathBuf> {
    NAMES.iter().map(|n| game.join(n)).find(|p| p.is_file())
}

fn u32_of(b: &[u8]) -> u32 {
    u32::from_le_bytes(b.try_into().unwrap())
}

/// archive._name: UTF-8, else Shift-JIS, else UTF-8 with replacements; backslashes as slashes.
fn name_of(raw: &[u8]) -> String {
    let s = match std::str::from_utf8(raw) {
        Ok(s) => s.to_string(),
        Err(_) => super::kirikiri::cp932(raw).unwrap_or_else(|| String::from_utf8_lossy(raw).into_owned()),
    };
    s.replace('\\', "/")
}

/// archive.xor_stream: 32-bit words XORed with a key that moves on after every word.
fn xor_stream(data: &mut [u8], key: u32) {
    let mut k = key;
    let (words, tail) = data.as_chunks_mut::<4>();
    for w in words {
        *w = (u32::from_le_bytes(*w) ^ k).to_le_bytes();
        k = next(k);
    }
    for (j, b) in tail.iter_mut().enumerate() {
        *b ^= (k >> (8 * j)) as u8;
    }
}

/// An archive's files, by name in any case.
pub struct Archive {
    path: PathBuf,
    by_name: std::collections::HashMap<String, (u64, u32, u32)>,
}

impl Archive {
    pub fn open(path: &Path) -> Result<Archive, String> {
        let mut by_name = std::collections::HashMap::new();
        for (name, offset, size, key) in entries(path)? {
            by_name.insert(name.to_lowercase(), (offset, size, key));
        }
        Ok(Archive { path: path.to_path_buf(), by_name })
    }

    pub fn read(&self, name: &str) -> Option<Vec<u8>> {
        let (offset, size, key) = *self.by_name.get(&name.replace('\\', "/").to_lowercase())?;
        let mut f = std::fs::File::open(&self.path).ok()?;
        f.seek(SeekFrom::Start(offset)).ok()?;
        let mut data = Vec::with_capacity(size as usize);
        f.take(size as u64).read_to_end(&mut data).ok()?;
        xor_stream(&mut data, key);
        Some(data)
    }
}

/// The names in the archive ("Data/Map001.rvdata2", forward slashes), in its order.
pub fn names(path: &Path) -> Result<Vec<String>, String> {
    Ok(entries(path)?.into_iter().map(|e| e.0).collect())
}

/// (name, offset, size, key of its data) of each file, in the archive's order. Names are used as paths to write to, so
/// an archive with one that leaves the game folder is refused.
fn entries(path: &Path) -> Result<Vec<(String, u64, u32, u32)>, String> {
    let all = listed(path)?;
    match all.iter().find(|e| crate::project::patch::unsafe_path(&e.0)) {
        Some(e) => Err(format!("the archive names a file outside the game folder: {}", e.0)),
        None => Ok(all),
    }
}

fn listed(path: &Path) -> Result<Vec<(String, u64, u32, u32)>, String> {
    let mut f = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut head = [0u8; 8];
    f.read_exact(&mut head).map_err(|_| "not an RPG Maker archive (RGSSAD v1/v3)".to_string())?;
    if &head[..7] != MAGIC || !(head[7] == 1 || head[7] == 3) {
        return Err("not an RPG Maker archive (RGSSAD v1/v3)".into());
    }
    let mut out = Vec::new();
    let mut buf4 = [0u8; 4];
    if head[7] == 1 {
        let mut key: u32 = 0xDEAD_CAFE;
        loop {
            if f.read_exact(&mut buf4).is_err() {
                return Ok(out);
            }
            let n = (u32_of(&buf4) ^ key) as usize;
            key = next(key);
            let mut name = vec![0u8; n];
            f.read_exact(&mut name).map_err(|e| e.to_string())?;
            for b in name.iter_mut() {
                *b ^= (key & 0xff) as u8;
                key = next(key);
            }
            f.read_exact(&mut buf4).map_err(|e| e.to_string())?;
            let size = u32_of(&buf4) ^ key;
            key = next(key);
            let at = f.stream_position().map_err(|e| e.to_string())?;
            out.push((name_of(&name), at, size, key));
            f.seek(SeekFrom::Current(size as i64)).map_err(|e| e.to_string())?;
        }
    }
    f.read_exact(&mut buf4).map_err(|e| e.to_string())?;
    let key = u32_of(&buf4).wrapping_mul(9).wrapping_add(3);
    loop {
        let mut e = [0u8; 16];
        f.read_exact(&mut e).map_err(|e| e.to_string())?;
        let w: Vec<u32> = e.chunks(4).map(|c| u32_of(c) ^ key).collect();
        if w[0] == 0 {
            return Ok(out);
        }
        let mut name = vec![0u8; w[3] as usize];
        f.read_exact(&mut name).map_err(|e| e.to_string())?;
        for (i, b) in name.iter_mut().enumerate() {
            *b ^= ((key >> (8 * (i % 4))) & 0xff) as u8;
        }
        out.push((name_of(&name), w[0] as u64, w[1], w[2]));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A version 1 archive holding one empty file.
    fn archive(name: &str) -> Vec<u8> {
        let mut out = MAGIC.to_vec();
        out.resize(7, 0);
        out.push(1);
        let mut key: u32 = 0xDEAD_CAFE;
        out.extend((name.len() as u32 ^ key).to_le_bytes());
        key = next(key);
        for b in name.bytes() {
            out.push(b ^ (key & 0xff) as u8);
            key = next(key);
        }
        out.extend(key.to_le_bytes()); // size 0
        out
    }

    #[test]
    fn a_name_leaving_the_game_folder_is_refused() {
        let f = std::env::temp_dir().join(format!("gametl-rgssad-{}", std::process::id()));
        for (name, ok) in [(r"Data\Map001.rxdata", true), (r"..\..\x.bat", false), ("C:/x.bat", false), ("/x", false)] {
            std::fs::write(&f, archive(name)).unwrap();
            assert_eq!(names(&f).is_ok(), ok, "{name}");
        }
        let _ = std::fs::remove_file(f);
    }
}
