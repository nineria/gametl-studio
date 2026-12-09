//! YU-RIS `.ypf` archives (gametl/adapters/yuris/ypf.py) and which copy of a file the game uses (yuris/files.py):
//! the engine mounts every archive under its folder, then update1..9.ypf on top. GameTL's English is a new update
//! archive (`build`, marked by `MARK` inside it); the game's archives are never changed.
use indexmap::IndexMap;
use regex::Regex;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

const MAGIC: &[u8] = b"YPF\x00";
const HEADER: usize = 32;
const MAX_VERSION: u32 = 478;
const PAIRS: &[(u8, u8)] = &[
    (0x09, 0x0B),
    (0x0C, 0x10),
    (0x0D, 0x13),
    (0x11, 0x19),
    (0x15, 0x1B),
    (0x1C, 0x1E),
    (0x20, 0x23),
    (0x26, 0x29),
    (0x2C, 0x2F),
    (0x2E, 0x32),
];
pub const MARK: &str = "gametl\\english.txt";
static UPDATE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^update([1-9])\.ypf$").unwrap());
const SKIP_DIRS: &[&str] = &["save", "savedata", "_gametl_backup", ".translation"];
const DEPTH: usize = 3;

fn length(b: u8) -> u8 {
    PAIRS
        .iter()
        .find_map(|(a, c)| {
            if *a == b {
                Some(*c)
            } else if *c == b {
                Some(*a)
            } else {
                None
            }
        })
        .unwrap_or(b)
}

pub fn crc32(data: &[u8]) -> u32 {
    static TABLE: LazyLock<[u32; 256]> = LazyLock::new(|| {
        let mut t = [0u32; 256];
        for (i, v) in t.iter_mut().enumerate() {
            let mut c = i as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            }
            *v = c;
        }
        t
    });
    !data.iter().fold(!0u32, |c, b| TABLE[((c ^ *b as u32) & 0xFF) as usize] ^ (c >> 8))
}

#[derive(Debug)]
pub enum Error {
    /// ypf.YPFError (the archive is skipped)
    Ypf(String),
    /// the Python engine reads this archive differently (a file name that isn't Shift-JIS)
    Unreadable,
}

pub struct Entry {
    pub compressed: bool,
    pub stored: usize,
    pub offset: u64,
}

pub struct Archive {
    pub path: PathBuf,
    pub entries: IndexMap<String, Entry>,
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

pub fn is_ypf(path: &Path) -> bool {
    use std::io::Read;
    let mut head = [0u8; 4];
    std::fs::File::open(path).and_then(|mut f| f.read_exact(&mut head)).is_ok() && head == MAGIC
}

impl Archive {
    pub fn open(path: &Path) -> Result<Archive, Error> {
        use std::io::Read;
        let fname = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let mut f = std::fs::File::open(path).map_err(|e| Error::Ypf(e.to_string()))?;
        let mut head = Vec::new();
        (&mut f).take(HEADER as u64).read_to_end(&mut head).map_err(|e| Error::Ypf(e.to_string()))?;
        if head.len() < HEADER || &head[..4] != MAGIC {
            return Err(Error::Ypf(format!("{fname} is not a YU-RIS archive")));
        }
        let (version, count, end) = (u32_at(&head, 4), u32_at(&head, 8), u32_at(&head, 12) as usize);
        if version > MAX_VERSION {
            return Err(Error::Ypf(format!("{fname}: YU-RIS archive version {version} isn't supported yet")));
        }
        let mut index = Vec::new();
        f.take(end.saturating_sub(HEADER) as u64).read_to_end(&mut index).map_err(|e| Error::Ypf(e.to_string()))?;
        let mut entries = IndexMap::new();
        let mut pos = 0;
        for _ in 0..count {
            if pos + 5 > index.len() {
                return Err(Error::Ypf(format!("{fname}: the file list ends early")));
            }
            let crc = u32_at(&index, pos);
            let n = length(!index[pos + 4]) as usize;
            let raw: Vec<u8> = index[pos + 5..(pos + 5 + n).min(index.len())].iter().map(|b| b ^ 0xFF).collect();
            if crc32(&raw) != crc {
                return Err(Error::Ypf(format!("{fname}: unreadable file name (another YU-RIS version?)")));
            }
            let at = pos + 5 + n;
            if at + 18 > index.len() {
                return Err(Error::Unreadable); // Python: struct.error
            }
            let name = super::kirikiri::cp932(&raw).ok_or(Error::Unreadable)?;
            let e = Entry {
                compressed: index[at + 1] != 0,
                stored: u32_at(&index, at + 6) as usize,
                offset: u32_at(&index, at + 10) as u64,
            };
            entries.insert(name, e);
            pos += 5 + n + 18;
        }
        if pos != index.len() {
            return Err(Error::Ypf(format!("{fname}: the file list doesn't end where the header says")));
        }
        Ok(Archive { path: path.to_path_buf(), entries })
    }

    pub fn read(&self, name: &str) -> Result<Vec<u8>, String> {
        use std::io::{Read, Seek, SeekFrom};
        let e = self.entries.get(name).ok_or_else(|| crate::pystr::repr(name))?;
        let mut f = std::fs::File::open(&self.path).map_err(|e| e.to_string())?;
        f.seek(SeekFrom::Start(e.offset)).map_err(|e| e.to_string())?;
        let mut raw = Vec::new();
        f.take(e.stored as u64).read_to_end(&mut raw).map_err(|e| e.to_string())?;
        if !e.compressed {
            return Ok(raw);
        }
        let mut out = Vec::new();
        flate2::read::ZlibDecoder::new(&raw[..]).read_to_end(&mut out).map_err(|e| e.to_string())?;
        Ok(out)
    }
}

fn kind(name: &str) -> u8 {
    let ext = name.rfind('.').map(|i| name[i..].to_lowercase()).unwrap_or_default();
    match ext.as_str() {
        ".bmp" => 1,
        ".png" => 2,
        ".jpg" => 3,
        ".gif" => 4,
        ".wav" => 5,
        ".ogg" => 6,
        ".psd" => 7,
        _ => 0,
    }
}

/// ypf.build: a new archive, entries in CRC order (as YU-RIS writes them), each zlib-compressed at level 9.
pub fn build(files: &IndexMap<String, Vec<u8>>, ver: u32) -> Vec<u8> {
    let mut rows: Vec<(u32, Vec<u8>, u8, &Vec<u8>)> = files
        .iter()
        .map(|(name, data)| {
            let raw = super::wolffmt::encode(&name.replace('/', "\\"), false);
            let raw = raw[..raw.len() - 1].to_vec();
            (crc32(&raw), raw, kind(name), data)
        })
        .collect();
    rows.sort();
    let start = HEADER + rows.iter().map(|r| 23 + r.1.len()).sum::<usize>();
    let (mut index, mut body) = (Vec::new(), Vec::new());
    for (crc, raw, k, data) in rows {
        let stored = super::xp3::deflate(data);
        index.extend(crc.to_le_bytes());
        index.push(!length(raw.len() as u8));
        index.extend(raw.iter().map(|b| b ^ 0xFF));
        index.push(k);
        index.push(1);
        index.extend((data.len() as u32).to_le_bytes());
        index.extend((stored.len() as u32).to_le_bytes());
        index.extend(((start + body.len()) as u32).to_le_bytes());
        index.extend(super::xp3::adler32(&stored).to_le_bytes());
        body.extend(stored);
    }
    let mut out = MAGIC.to_vec();
    out.extend(ver.to_le_bytes());
    out.extend((files.len() as u32).to_le_bytes());
    out.extend(((HEADER + index.len()) as u32).to_le_bytes());
    out.extend([0u8; 16]);
    out.extend(index);
    out.extend(body);
    out
}

// ---------------------------------------------------------------------- which copy the game uses (files.py)
use super::rmgame::sort_paths;

/// Every readable .ypf under the game folder in the order the engine mounts them (its own, then update1..9);
/// GameTL's own update archive left out. Err when the Python engine reads one differently.
pub fn archives(root: &Path) -> Result<Vec<Archive>, Error> {
    fn walk(d: &Path, depth: usize, found: &mut Vec<PathBuf>) {
        let Ok(rd) = std::fs::read_dir(d) else { return };
        let mut entries: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
        sort_paths(&mut entries);
        for p in entries {
            let name = p.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
            if p.is_dir() {
                if depth < DEPTH && !SKIP_DIRS.contains(&name.as_str()) {
                    walk(&p, depth + 1, found);
                }
            } else if name.ends_with(".ypf") && name.len() > 4 && is_ypf(&p) {
                found.push(p);
            }
        }
    }
    let mut found = Vec::new();
    walk(root, 0, &mut found);
    let mut out = Vec::new();
    for p in found {
        match Archive::open(&p) {
            Ok(a) if !a.entries.contains_key(MARK) => out.push(a),
            Ok(_) | Err(Error::Ypf(_)) => {}
            Err(Error::Unreadable) => return Err(Error::Unreadable),
        }
    }
    let number = |a: &Archive| -> Option<u32> {
        let name = a.path.file_name()?.to_string_lossy().into_owned();
        UPDATE.captures(&name).and_then(|c| c[1].parse().ok())
    };
    let (mut ups, base): (Vec<Archive>, Vec<Archive>) = out.into_iter().partition(|a| number(a).is_some());
    ups.sort_by_key(|a| number(a));
    Ok(base.into_iter().chain(ups).collect())
}

/// Engine file name (lower case, backslashes) → (archive index, name inside) of the copy the game uses.
pub struct Storages {
    pub archives: Vec<Archive>,
    pub table: IndexMap<String, (usize, String)>,
}

impl Storages {
    pub fn of(root: &Path) -> Result<Storages, Error> {
        let archives = archives(root)?;
        let mut table = IndexMap::new();
        for (i, a) in archives.iter().enumerate() {
            for n in a.entries.keys() {
                table.insert(n.to_lowercase(), (i, n.clone()));
            }
        }
        Ok(Storages { archives, table })
    }

    pub fn read(&self, rel: &str) -> Result<Vec<u8>, String> {
        let (i, name) = self.table.get(&key(rel)).ok_or_else(|| crate::pystr::repr(rel))?;
        self.archives[*i].read(name)
    }
}

/// A game-relative path ("ysbin/yst00001.ybn") as the engine's name key.
pub fn key(rel: &str) -> String {
    rel.replace('/', "\\").to_lowercase()
}

#[cfg(test)]
mod tests {
    #[test]
    fn crc32_matches_zlib() {
        assert_eq!(super::crc32(b"123456789"), 0xCBF4_3926);
    }
}
