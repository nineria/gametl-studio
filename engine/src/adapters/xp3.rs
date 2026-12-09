//! KiriKiri XP3 archives (gametl/adapters/kirikiri/xp3.py): magic, then the offset of the file index (newer archives
//! point at a small "cushion" at 0x17 holding the real offset). The index (zlib or stored) is a list of `File` chunks
//! with `info` (flags, size, UTF-16 name), `segm` (stored or zlib pieces) and `adlr` (Adler-32). Compression is the
//! C zlib Python uses, so a written archive is byte for byte the Python engine's.
use flate2::Compression;
use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use indexmap::IndexMap;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

const MAGIC: &[u8] = b"XP3\r\n \n\x1a\x8b\x67\x01";
const CUSHION: u64 = 0x17;
const ENCRYPTED: u32 = 0x8000_0000;

pub struct Entry {
    pub size: u64,
    pub flags: u32,
    /// (flags, offset, size, packed size)
    pub segments: Vec<(u32, u64, u64, u64)>,
}

pub struct Archive {
    path: PathBuf,
    /// "scenario/first.ks" (forward slashes) → entry, in the index's order
    pub entries: IndexMap<String, Entry>,
}

pub fn is_xp3(path: &Path) -> bool {
    let mut head = [0u8; 11];
    std::fs::File::open(path).and_then(|mut f| f.read_exact(&mut head)).is_ok() && head == MAGIC
}

fn u16_at(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}
fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}
fn u64_at(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().unwrap())
}

/// The chunks (tag, start, end) between `pos` and `end`.
fn chunks(data: &[u8], mut pos: usize, end: usize) -> Vec<(&[u8], usize, usize)> {
    let mut out = Vec::new();
    while pos + 12 <= end {
        let size = u64_at(data, pos + 4) as usize;
        let stop = (pos + 12 + size).min(data.len());
        out.push((&data[pos..pos + 4], pos + 12, stop));
        pos += 12 + size;
    }
    out
}

fn inflate(raw: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    ZlibDecoder::new(raw).read_to_end(&mut out).map_err(|e| format!("Error -3 while decompressing data: {e}"))?;
    Ok(out)
}

impl Archive {
    pub fn open(path: &Path) -> Result<Archive, String> {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let mut f = std::fs::File::open(path).map_err(|e| e.to_string())?;
        let mut head = vec![0u8; 64];
        let n = f.read(&mut head).map_err(|e| e.to_string())?;
        head.truncate(n);
        if !head.starts_with(MAGIC) {
            return Err(format!("{name} is not an XP3 archive"));
        }
        let mut off = u64_at(&head, MAGIC.len());
        if off == CUSHION {
            off = u64_at(&head, CUSHION as usize + 9);
        }
        f.seek(SeekFrom::Start(off)).map_err(|e| e.to_string())?;
        let mut kind = [0u8; 1];
        f.read_exact(&mut kind).map_err(|e| e.to_string())?;
        let index = match kind[0] {
            1 => {
                let mut sizes = [0u8; 16];
                f.read_exact(&mut sizes).map_err(|e| e.to_string())?;
                let mut packed = vec![0u8; u64_at(&sizes, 0) as usize];
                f.read_exact(&mut packed).map_err(|e| e.to_string())?;
                inflate(&packed)?
            }
            0 => {
                let mut size = [0u8; 8];
                f.read_exact(&mut size).map_err(|e| e.to_string())?;
                let mut raw = vec![0u8; u64_at(&size, 0) as usize];
                let got = f.read(&mut raw).map_err(|e| e.to_string())?;
                raw.truncate(got);
                raw
            }
            _ => return Err(format!("{name}: unknown index type")),
        };
        let mut entries = IndexMap::new();
        for (tag, a, b) in chunks(&index, 0, index.len()) {
            if tag != b"File" {
                continue;
            }
            let (mut fname, mut size, mut flags, mut segs) = (None, 0u64, 0u32, Vec::new());
            for (t, x, y) in chunks(&index, a, b) {
                if t == b"info" {
                    flags = u32_at(&index, x);
                    size = u64_at(&index, x + 4);
                    let n = u16_at(&index, x + 20) as usize;
                    let units: Vec<u16> = index[x + 22..x + 22 + n * 2]
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|c| u16::from_le_bytes(*c))
                        .collect();
                    fname = Some(String::from_utf16_lossy(&units));
                } else if t == b"segm" {
                    segs = (x..y)
                        .step_by(28)
                        .filter(|i| i + 28 <= y)
                        .map(|i| {
                            (u32_at(&index, i), u64_at(&index, i + 4), u64_at(&index, i + 12), u64_at(&index, i + 20))
                        })
                        .collect();
                }
            }
            if let Some(n) = fname {
                entries.insert(n.replace('\\', "/"), Entry { size, flags, segments: segs });
            }
        }
        if entries.is_empty() {
            return Err(format!("{name}: no readable file list (hashed or encrypted names)"));
        }
        Ok(Archive { path: path.to_path_buf(), entries })
    }

    pub fn names(&self) -> Vec<String> {
        self.entries.keys().cloned().collect()
    }

    pub fn read(&self, name: &str) -> Result<Vec<u8>, String> {
        let e = self.entries.get(name).ok_or_else(|| format!("'{name}'"))?;
        if e.flags & ENCRYPTED != 0 {
            return Err(format!("{name} is encrypted"));
        }
        let mut f = std::fs::File::open(&self.path).map_err(|e| e.to_string())?;
        let mut out = Vec::with_capacity(e.size as usize);
        for &(flags, off, _, packed) in &e.segments {
            f.seek(SeekFrom::Start(off)).map_err(|e| e.to_string())?;
            let mut raw = vec![0u8; packed as usize];
            let got = f.read(&mut raw).map_err(|e| e.to_string())?;
            raw.truncate(got);
            if flags & 7 == 1 {
                out.extend(inflate(&raw)?);
            } else {
                out.extend(raw);
            }
        }
        Ok(out)
    }
}

/// zlib.compress(data, 9)
pub fn deflate(data: &[u8]) -> Vec<u8> {
    let mut z = ZlibEncoder::new(Vec::new(), Compression::new(9));
    z.write_all(data).expect("in memory");
    z.finish().expect("in memory")
}

pub fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for chunk in data.chunks(5552) {
        for &x in chunk {
            a += x as u32;
            b += a;
        }
        a %= 65521;
        b %= 65521;
    }
    (b << 16) | a
}

/// A new archive (each file one zlib segment) with the header layout KiriKiri 2.28+ writes (xp3.build).
pub fn build(files: &IndexMap<String, Vec<u8>>) -> Vec<u8> {
    let (mut body, mut index) = (Vec::new(), Vec::new());
    let start = (MAGIC.len() + 8 + 4 + 1 + 8 + 8) as u64;
    for (name, data) in files {
        let packed = deflate(data);
        let off = start + body.len() as u64;
        body.extend_from_slice(&packed);
        let n: Vec<u8> = name.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let mut info = Vec::new();
        info.extend(0u32.to_le_bytes());
        info.extend((data.len() as u64).to_le_bytes());
        info.extend((packed.len() as u64).to_le_bytes());
        info.extend(((n.len() / 2) as u16).to_le_bytes());
        info.extend(&n);
        let mut segm = Vec::new();
        segm.extend(1u32.to_le_bytes());
        segm.extend(off.to_le_bytes());
        segm.extend((data.len() as u64).to_le_bytes());
        segm.extend((packed.len() as u64).to_le_bytes());
        let adlr = adler32(data).to_le_bytes().to_vec();
        let mut inner = Vec::new();
        for (t, d) in [(b"info", info), (b"segm", segm), (b"adlr", adlr)] {
            inner.extend_from_slice(t);
            inner.extend((d.len() as u64).to_le_bytes());
            inner.extend(d);
        }
        index.extend_from_slice(b"File");
        index.extend((inner.len() as u64).to_le_bytes());
        index.extend(inner);
    }
    let zindex = deflate(&index);
    let mut out = MAGIC.to_vec();
    out.extend(CUSHION.to_le_bytes());
    out.extend(1u32.to_le_bytes());
    out.push(0x80);
    out.extend(0u64.to_le_bytes());
    out.extend((start + body.len() as u64).to_le_bytes());
    out.extend(body);
    out.push(1);
    out.extend((zindex.len() as u64).to_le_bytes());
    out.extend((index.len() as u64).to_le_bytes());
    out.extend(zindex);
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn write_then_read() {
        let mut files = indexmap::IndexMap::new();
        files.insert("first.ks".to_string(), "テスト[p]\r\n".repeat(50).into_bytes());
        files.insert("GameTL_English.txt".to_string(), b"made with GameTL".to_vec());
        let dir = std::env::temp_dir().join(format!("gametl-xp3-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("patch2.xp3");
        std::fs::write(&p, super::build(&files)).unwrap();
        let a = super::Archive::open(&p).unwrap();
        assert_eq!(a.names(), ["first.ks", "GameTL_English.txt"]);
        assert_eq!(a.read("first.ks").unwrap(), files["first.ks"]);
        assert_eq!(super::adler32(b"Wikipedia"), 0x11E6_0398);
        let _ = std::fs::remove_dir_all(dir);
    }
}
