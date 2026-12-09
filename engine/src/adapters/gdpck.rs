//! Godot's PCK archive: the game's whole `res://` folder in one file, either a `<game>.pck` beside the program or
//! appended to the program itself (then the program ends with the pack's size and `GDPC`). Formats 1 (Godot 3),
//! 2 (Godot 4.0–4.3), 3 (Godot 4.4–4.6) and 4 (Godot 4.7, laid out as 3) are read and written; encrypted packs and encrypted files are not.
//!
//! Writing makes a new pack with every file of the old one (some replaced) in the same format: a new file beside the
//! old, never a change inside it. For a program with the pack inside, the program part is copied as it is and the
//! size of its `pck` section (Windows) is set to the new pack's.
use md5::{Digest, Md5};
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;

pub const MAGIC: &[u8; 4] = b"GDPC";
/// the directory is encrypted (formats 2 and 3)
const DIR_ENCRYPTED: u32 = 1;
/// file offsets count from `file_base`, which counts from the pack's start
const REL_FILEBASE: u32 = 2;
/// format 3: files kept as separate files beside the pack (not read)
const SPARSE_BUNDLE: u32 = 4;
/// a file's own flag: encrypted
const FILE_ENCRYPTED: u32 = 1;
/// format 3 files start at multiples of this (Godot's default alignment)
const ALIGN: u64 = 32;

#[derive(Clone, Debug)]
pub struct Entry {
    /// the path as the pack stores it (`res://data/a.tsv` before Godot 4.4, `data/a.tsv` after)
    pub name: String,
    /// where the bytes are in the pack file
    pub at: u64,
    pub size: u64,
    pub md5: [u8; 16],
    pub flags: u32,
}

impl Entry {
    pub fn encrypted(&self) -> bool {
        self.flags & FILE_ENCRYPTED != 0
    }
}

pub struct Pack {
    pub path: std::path::PathBuf,
    /// where the pack starts in the file (0 for a separate .pck)
    pub start: u64,
    pub format: u32,
    /// the Godot version that made it (major, minor, patch)
    pub godot: (u32, u32, u32),
    pub flags: u32,
    pub entries: Vec<Entry>,
    index: HashMap<String, usize>,
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

fn u64_at(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().unwrap())
}

/// The path without `res://`: the name GameTL shows and keeps.
pub fn plain(name: &str) -> &str {
    name.strip_prefix("res://").unwrap_or(name)
}

fn read_exact_at(f: &mut File, at: u64, n: usize) -> std::io::Result<Vec<u8>> {
    f.seek(SeekFrom::Start(at))?;
    let mut b = vec![0; n];
    f.read_exact(&mut b)?;
    Ok(b)
}

/// Where a pack starts in this file: 0 when the file is a pack, else the start of the pack appended to a program.
pub fn find(path: &Path) -> Option<u64> {
    let mut f = File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    if len < 16 {
        return None;
    }
    if read_exact_at(&mut f, 0, 4).ok()? == MAGIC {
        return Some(0);
    }
    let tail = read_exact_at(&mut f, len - 12, 12).ok()?;
    if &tail[8..] != MAGIC {
        return None;
    }
    let size = u64_at(&tail, 0);
    let start = (len - 12).checked_sub(size)?;
    // Godot also looks a few bytes further when the program's section and the pack start differently aligned
    for shift in 0..8u64 {
        if read_exact_at(&mut f, start + shift, 4).ok()? == MAGIC {
            return Some(start + shift);
        }
    }
    None
}

impl Pack {
    pub fn open(path: &Path) -> Result<Pack, String> {
        let start = find(path).ok_or("not a Godot pack")?;
        let mut f = File::open(path).map_err(|e| e.to_string())?;
        let h = read_exact_at(&mut f, start, 4 + 4 * 4 + 4 + 8 + 8).map_err(|e| e.to_string())?;
        let format = u32_at(&h, 4);
        let godot = (u32_at(&h, 8), u32_at(&h, 12), u32_at(&h, 16));
        let (mut flags, mut file_base) = (0, 0);
        let dir_at = match format {
            1 => start + 20 + 16 * 4,
            2..=4 => {
                flags = u32_at(&h, 20);
                file_base = u64_at(&h, 24);
                if format >= 3 { start + u64_at(&h, 32) } else { start + 32 + 16 * 4 }
            }
            _ => return Err(format!("a Godot pack of format {format}, which GameTL doesn't know")),
        };
        if flags & DIR_ENCRYPTED != 0 {
            return Err("encrypted".into());
        }
        if flags & SPARSE_BUNDLE != 0 {
            return Err("a Godot pack kept as separate files, which GameTL doesn't read yet".into());
        }
        let base = if format == 1 {
            start
        } else if flags & REL_FILEBASE != 0 {
            start + file_base
        } else {
            file_base
        };
        let len = f.metadata().map_err(|e| e.to_string())?.len();
        f.seek(SeekFrom::Start(dir_at)).map_err(|e| e.to_string())?;
        let mut r = std::io::BufReader::new(f);
        let mut word = [0u8; 4];
        let get = |r: &mut std::io::BufReader<File>, n: usize| -> Result<Vec<u8>, String> {
            let mut b = vec![0; n];
            r.read_exact(&mut b).map_err(|_| "the pack's file list is cut short".to_string())?;
            Ok(b)
        };
        r.read_exact(&mut word).map_err(|e| e.to_string())?;
        let count = u32::from_le_bytes(word) as usize;
        let mut entries = Vec::with_capacity(count.min(1 << 20));
        for _ in 0..count {
            let n = u32_at(&get(&mut r, 4)?, 0) as usize;
            if n > 1 << 16 {
                return Err("the pack's file list is damaged".into());
            }
            let raw = get(&mut r, n)?;
            let name = String::from_utf8_lossy(&raw).trim_end_matches('\0').to_string();
            let rest = get(&mut r, 16 + 16 + if format >= 2 { 4 } else { 0 })?;
            let at = base + u64_at(&rest, 0);
            let size = u64_at(&rest, 8);
            if at.checked_add(size).is_none_or(|end| end > len) {
                return Err("the pack's file list points past its end".into());
            }
            let md5: [u8; 16] = rest[16..32].try_into().unwrap();
            let flags = if format >= 2 { u32_at(&rest, 32) } else { 0 };
            entries.push(Entry { name, at, size, md5, flags });
        }
        let index = entries.iter().enumerate().map(|(i, e)| (plain(&e.name).to_string(), i)).collect();
        Ok(Pack { path: path.to_path_buf(), start, format, godot, flags, entries, index })
    }

    pub fn version(&self) -> String {
        format!("{}.{}.{}", self.godot.0, self.godot.1, self.godot.2)
    }

    pub fn entry(&self, name: &str) -> Option<&Entry> {
        self.index.get(plain(name)).map(|&i| &self.entries[i])
    }

    /// A file's bytes by its path (with or without `res://`).
    pub fn read(&self, name: &str) -> Result<Vec<u8>, String> {
        let e = self.entry(name).ok_or_else(|| format!("{name} is not in the pack"))?;
        if e.encrypted() {
            return Err("encrypted".into());
        }
        let mut f = File::open(&self.path).map_err(|e| e.to_string())?;
        read_exact_at(&mut f, e.at, e.size as usize).map_err(|e| e.to_string())
    }

    /// The first `n` bytes of a file (all of it when it is shorter).
    pub fn read_head(&self, name: &str, n: usize) -> Result<Vec<u8>, String> {
        let e = self.entry(name).ok_or_else(|| format!("{name} is not in the pack"))?;
        if e.encrypted() {
            return Err("encrypted".into());
        }
        let mut f = File::open(&self.path).map_err(|e| e.to_string())?;
        read_exact_at(&mut f, e.at, n.min(e.size as usize)).map_err(|e| e.to_string())
    }

    /// The pack (and the program before it) written to `out` with these files replaced (keys without `res://`).
    pub fn rebuild(&self, out: &Path, replace: &HashMap<String, Vec<u8>>) -> Result<(), String> {
        let er = |e: std::io::Error| e.to_string();
        let mut src = File::open(&self.path).map_err(er)?;
        let file = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(true).open(out);
        let mut w = BufWriter::with_capacity(1 << 20, file.map_err(er)?);
        // the program part, unchanged
        copy_range(&mut src, &mut w, 0, self.start)?;
        let header_len: u64 = match self.format {
            1 => 20 + 16 * 4,
            2 => 32 + 16 * 4,
            _ => 40 + 16 * 4,
        };
        let entry_len = |e: &Entry| -> u64 {
            let n = e.name.len() as u64;
            4 + n.div_ceil(4) * 4 + 16 + 16 + if self.format >= 2 { 4 } else { 0 }
        };
        let dir_len: u64 = 4 + self.entries.iter().map(entry_len).sum::<u64>();
        let size_of = |e: &Entry| replace.get(plain(&e.name)).map_or(e.size, |b| b.len() as u64);
        // file offsets from the file base; format 3 puts the files first and the list after them
        let file_base = match self.format {
            3.. => header_len.div_ceil(ALIGN) * ALIGN,
            _ => header_len + dir_len,
        };
        let align = if self.format >= 3 { ALIGN } else { 1 };
        let mut offsets = Vec::with_capacity(self.entries.len());
        let mut at = 0u64;
        for e in &self.entries {
            offsets.push(at);
            at = (at + size_of(e)).div_ceil(align) * align;
        }
        let dir_at = file_base + at;
        // header
        let mut h = Vec::with_capacity(header_len as usize);
        h.extend_from_slice(MAGIC);
        for v in [self.format, self.godot.0, self.godot.1, self.godot.2] {
            h.extend_from_slice(&v.to_le_bytes());
        }
        if self.format >= 2 {
            // the same flags: an older Godot 4 counts the file base from the start of the file
            let stored = if self.flags & REL_FILEBASE != 0 { file_base } else { self.start + file_base };
            h.extend_from_slice(&self.flags.to_le_bytes());
            h.extend_from_slice(&stored.to_le_bytes());
        }
        if self.format >= 3 {
            h.extend_from_slice(&dir_at.to_le_bytes());
        }
        h.resize(header_len as usize, 0);
        // the file list
        let mut dir = Vec::with_capacity(dir_len as usize);
        dir.extend_from_slice(&(self.entries.len() as u32).to_le_bytes());
        for (e, off) in self.entries.iter().zip(&offsets) {
            let n = e.name.len().div_ceil(4) * 4;
            dir.extend_from_slice(&(n as u32).to_le_bytes());
            let mut name = e.name.as_bytes().to_vec();
            name.resize(n, 0);
            dir.extend_from_slice(&name);
            // a format 1 pack counts offsets from its start, like files after the list in format 2
            let stored = if self.format == 1 { file_base + off } else { *off };
            dir.extend_from_slice(&stored.to_le_bytes());
            dir.extend_from_slice(&size_of(e).to_le_bytes());
            let md5 = match replace.get(plain(&e.name)) {
                Some(b) => Md5::digest(b).into(),
                None => e.md5,
            };
            dir.extend_from_slice(&md5);
            if self.format >= 2 {
                dir.extend_from_slice(&e.flags.to_le_bytes());
            }
        }
        w.write_all(&h).map_err(er)?;
        let mut written = header_len;
        if self.format < 3 {
            w.write_all(&dir).map_err(er)?;
            written += dir.len() as u64;
        }
        let pad = |w: &mut BufWriter<File>, to: u64, written: &mut u64| -> Result<(), String> {
            if to > *written {
                w.write_all(&vec![0; (to - *written) as usize]).map_err(er)?;
                *written = to;
            }
            Ok(())
        };
        pad(&mut w, file_base, &mut written)?;
        for (e, off) in self.entries.iter().zip(&offsets) {
            pad(&mut w, file_base + off, &mut written)?;
            match replace.get(plain(&e.name)) {
                Some(b) => w.write_all(b).map_err(er)?,
                None => copy_range(&mut src, &mut w, e.at, e.size)?,
            }
            written += size_of(e);
        }
        if self.format >= 3 {
            pad(&mut w, dir_at, &mut written)?;
            w.write_all(&dir).map_err(er)?;
            written += dir.len() as u64;
        }
        if self.start > 0 {
            // a pack inside the program: its size and the magic word end the file
            w.write_all(&written.to_le_bytes()).map_err(er)?;
            w.write_all(MAGIC).map_err(er)?;
        }
        let mut f = w.into_inner().map_err(|e| e.to_string())?;
        if self.start > 0 {
            set_pe_section(&mut f, self.start, written + 12)?;
        }
        f.sync_all().map_err(er)?;
        Ok(())
    }
}

fn copy_range(src: &mut File, w: &mut impl Write, at: u64, n: u64) -> Result<(), String> {
    src.seek(SeekFrom::Start(at)).map_err(|e| e.to_string())?;
    let got = std::io::copy(&mut src.take(n), w).map_err(|e| e.to_string())?;
    if got != n { Err("the game file is shorter than its pack says".into()) } else { Ok(()) }
}

/// A Windows program made by Godot with the pack inside has a `pck` section that holds it; its stored size must
/// match the new pack so the program still loads.
fn set_pe_section(f: &mut File, start: u64, size: u64) -> Result<(), String> {
    let er = |e: std::io::Error| e.to_string();
    let head = read_exact_at(f, 0, 4096.min(start as usize)).map_err(er)?;
    if head.len() < 0x40 || &head[..2] != b"MZ" {
        return Ok(()); // not a Windows program (Linux puts the pack after the program the same way)
    }
    let pe = u32_at(&head, 0x3c) as usize;
    if pe + 24 > head.len() || &head[pe..pe + 4] != b"PE\0\0" {
        return Ok(());
    }
    let sections = u16::from_le_bytes([head[pe + 6], head[pe + 7]]) as usize;
    let opt = u16::from_le_bytes([head[pe + 20], head[pe + 21]]) as usize;
    let table = pe + 24 + opt;
    for i in 0..sections {
        let s = table + i * 40;
        if s + 40 > head.len() {
            break;
        }
        let raw_at = u32_at(&head, s + 20) as u64;
        if &head[s..s + 8] == b"pck\0\0\0\0\0" && raw_at == start {
            let size = u32::try_from(size).map_err(|_| "the new pack is too big for a Windows program (4 GB)")?;
            f.seek(SeekFrom::Start(s as u64 + 16)).map_err(er)?;
            f.write_all(&size.to_le_bytes()).map_err(er)?;
        }
    }
    Ok(())
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A pack of this format with these files, the way Godot writes one.
    pub fn make(format: u32, files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut h = MAGIC.to_vec();
        for v in [format, 4, 5, 1] {
            h.extend_from_slice(&v.to_le_bytes());
        }
        let header_len = match format {
            1 => 84,
            2 => 96,
            _ => 104,
        };
        let entry_len: usize =
            files.iter().map(|(n, _)| 4 + n.len().div_ceil(4) * 4 + 32 + if format >= 2 { 4 } else { 0 }).sum();
        let dir_len = 4 + entry_len;
        let file_base = if format == 3 { 128 } else { header_len + dir_len };
        let mut data = Vec::new();
        let mut offs = Vec::new();
        for (_, b) in files {
            offs.push(data.len());
            data.extend_from_slice(b);
        }
        let dir_at = file_base + data.len();
        if format >= 2 {
            h.extend_from_slice(&REL_FILEBASE.to_le_bytes());
            h.extend_from_slice(&(file_base as u64).to_le_bytes());
        }
        if format == 3 {
            h.extend_from_slice(&(dir_at as u64).to_le_bytes());
        }
        h.resize(header_len, 0);
        let mut dir = (files.len() as u32).to_le_bytes().to_vec();
        for ((n, b), o) in files.iter().zip(&offs) {
            let l = n.len().div_ceil(4) * 4;
            dir.extend_from_slice(&(l as u32).to_le_bytes());
            let mut nb = n.as_bytes().to_vec();
            nb.resize(l, 0);
            dir.extend_from_slice(&nb);
            let o = if format == 1 { file_base + o } else { *o };
            dir.extend_from_slice(&(o as u64).to_le_bytes());
            dir.extend_from_slice(&(b.len() as u64).to_le_bytes());
            dir.extend_from_slice(&[0; 16]);
            if format >= 2 {
                dir.extend_from_slice(&0u32.to_le_bytes());
            }
        }
        let mut out = h;
        if format != 3 {
            out.extend_from_slice(&dir);
        }
        out.resize(file_base, 0);
        out.extend_from_slice(&data);
        if format == 3 {
            out.extend_from_slice(&dir);
        }
        out
    }

    fn tmp(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("gametl-gdpck-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn reads_and_rewrites_every_format_alone_and_inside_a_program() {
        for format in [1, 2, 3] {
            for inside in [false, true] {
                let d = tmp(&format!("{format}{inside}"));
                let pack = make(format, &[("res://a.txt", b"hello"), ("res://dir/b.tsv", b"x\ty\n")]);
                let file = d.join(if inside { "game.exe" } else { "game.pck" });
                let mut bytes = Vec::new();
                if inside {
                    bytes.extend_from_slice(b"PROGRAM!");
                    bytes.extend_from_slice(&pack);
                    bytes.extend_from_slice(&(pack.len() as u64).to_le_bytes());
                    bytes.extend_from_slice(MAGIC);
                } else {
                    bytes = pack;
                }
                std::fs::write(&file, &bytes).unwrap();
                let p = Pack::open(&file).unwrap();
                assert_eq!(p.start, if inside { 8 } else { 0 });
                assert_eq!(p.read("a.txt").unwrap(), b"hello");
                assert_eq!(p.read("res://dir/b.tsv").unwrap(), b"x\ty\n");
                let out = d.join("new");
                let mut rep = HashMap::new();
                rep.insert("dir/b.tsv".to_string(), b"longer text here".to_vec());
                p.rebuild(&out, &rep).unwrap();
                let q = Pack::open(&out).unwrap();
                assert_eq!(q.format, format);
                assert_eq!(q.version(), "4.5.1");
                assert_eq!(q.read("a.txt").unwrap(), b"hello");
                assert_eq!(q.read("dir/b.tsv").unwrap(), b"longer text here");
                assert_eq!(q.entry("dir/b.tsv").unwrap().md5, <[u8; 16]>::from(Md5::digest(b"longer text here")));
                if inside {
                    assert_eq!(&std::fs::read(&out).unwrap()[..8], b"PROGRAM!");
                }
                let _ = std::fs::remove_dir_all(&d);
            }
        }
    }

    #[test]
    fn an_encrypted_pack_is_refused() {
        let d = tmp("enc");
        let mut pack = make(2, &[("res://a.txt", b"hello")]);
        pack[20] |= DIR_ENCRYPTED as u8;
        std::fs::write(d.join("g.pck"), &pack).unwrap();
        assert_eq!(Pack::open(&d.join("g.pck")).err().unwrap(), "encrypted");
        let _ = std::fs::remove_dir_all(&d);
    }
}
