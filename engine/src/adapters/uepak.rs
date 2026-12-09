//! Unreal Engine archives (gametl/adapters/unreal/pak.py, iostore.py): `.pak` versions 3-11 and IoStore containers
//! (`.utoc` + `.ucas`) read, and the small uncompressed v11 pak GameTL's English goes into written. Encrypted archives
//! are refused. Oodle-compressed archives are left to the Python engine (`uses_oodle`). What the Python engine would
//! read differently or fail on in another way gives `Error::Unreadable`.
use indexmap::IndexMap;
use sha1::{Digest, Sha1};
use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

const MAGIC: u32 = 0x5A6F12E1;
const WRITE_VERSION: u32 = 11;
const NAME_LEN: usize = 32;
const TOC_MAGIC: &[u8] = b"-==--==--==--==-";
const FLAG_ENCRYPTED: u8 = 2;
const FLAG_INDEXED: u8 = 8;

#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    /// pak.PakError (its message)
    Pak(String),
    Unreadable,
}

type Result<T> = std::result::Result<T, Error>;

use super::rmgame::file_name;

/// Reads like io.BytesIO: a short `take` gives what is left; numbers that don't fit fail as struct.error does.
pub struct Cursor<'a> {
    pub d: &'a [u8],
    pub p: usize,
}

impl<'a> Cursor<'a> {
    pub fn new(d: &'a [u8]) -> Cursor<'a> {
        Cursor { d, p: 0 }
    }

    pub fn take(&mut self, n: usize) -> &'a [u8] {
        let start = self.p.min(self.d.len());
        let end = start.saturating_add(n).min(self.d.len());
        self.p = end;
        &self.d[start..end]
    }

    fn fixed<const N: usize>(&mut self) -> Result<[u8; N]> {
        self.take(N).try_into().map_err(|_| Error::Unreadable)
    }

    pub fn i32(&mut self) -> Result<i32> {
        Ok(i32::from_le_bytes(self.fixed()?))
    }

    pub fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.fixed()?))
    }

    pub fn i64(&mut self) -> Result<i64> {
        Ok(i64::from_le_bytes(self.fixed()?))
    }

    pub fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(self.fixed()?))
    }

    pub fn u8(&mut self) -> Result<u8> {
        self.take(1).first().copied().ok_or(Error::Unreadable)
    }

    /// pak._fstring
    fn fstring(&mut self) -> Result<String> {
        let n = self.i32()? as i64;
        if n == 0 {
            return Ok(String::new());
        }
        if n < 0 {
            let raw = self.take((-n * 2) as usize);
            return utf16(&raw[..raw.len().saturating_sub(2)]).ok_or(Error::Unreadable);
        }
        let raw = self.take(n as usize);
        Ok(String::from_utf8_lossy(&raw[..raw.len().saturating_sub(1)]).into_owned())
    }
}

/// Strict UTF-16-LE, as Python's decoder.
pub fn utf16(raw: &[u8]) -> Option<String> {
    if !raw.len().is_multiple_of(2) {
        return None;
    }
    let units: Vec<u16> = raw.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
    String::from_utf16(&units).ok()
}

/// An FString: ASCII as UTF-8 with NUL, anything else as UTF-16 (negative length).
pub fn fstring_bytes(s: &str) -> Vec<u8> {
    if s.is_empty() {
        return 0i32.to_le_bytes().to_vec();
    }
    if s.is_ascii() {
        let mut out = (s.len() as i32 + 1).to_le_bytes().to_vec();
        out.extend(s.as_bytes());
        out.push(0);
        return out;
    }
    let units: Vec<u16> = s.encode_utf16().collect();
    let mut out = (-(units.len() as i32 + 1)).to_le_bytes().to_vec();
    out.extend(units.iter().flat_map(|u| u.to_le_bytes()));
    out.extend([0, 0]);
    out
}

fn utf16le(s: &str) -> Vec<u8> {
    s.encode_utf16().flat_map(|u| u.to_le_bytes()).collect()
}

/// FNV-64 of the lower-cased UTF-16 path (pak v11's path hash index).
fn path_hash(path: &str, seed: u32) -> u64 {
    let mut h = 0xCBF29CE484222325u64.wrapping_add(seed as u64);
    for b in utf16le(&path.to_lowercase()) {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001B3);
    }
    h
}

/// pak.decompress. `size`: how big the block is once decompressed, which Oodle needs.
fn decompress(method: &str, data: &[u8], size: usize) -> std::result::Result<Vec<u8>, String> {
    let mut out = Vec::new();
    match method.to_lowercase().as_str() {
        "zlib" => flate2::read::ZlibDecoder::new(data).read_to_end(&mut out).map_err(|e| e.to_string())?,
        "gzip" => flate2::read::GzDecoder::new(data).read_to_end(&mut out).map_err(|e| e.to_string())?,
        "oodle" => {
            out.resize(size, 0);
            let made = oozextract::Extractor::new()
                .read_from_slice(data, &mut out)
                .map_err(|e| format!("this game's Oodle-compressed data can't be read: {e}"))?;
            out.truncate(made);
            made
        }
        _ => return Err(format!("unsupported compression method {}", crate::pystr::repr(method))),
    };
    Ok(out)
}

#[derive(Clone)]
pub struct PakEntry {
    offset: u64,
    pub usize_: u64,
    method: u32,
    blocks: Vec<(u64, u64)>,
    /// how big each block is once decompressed
    block_size: u64,
    pub encrypted: bool,
}

pub struct PakReader {
    pub path: PathBuf,
    version: u32,
    methods: Vec<String>,
    pub entries: IndexMap<String, PakEntry>,
}

impl PakReader {
    pub fn open(path: &Path) -> Result<PakReader> {
        let name = file_name(path);
        let mut f = std::fs::File::open(path).map_err(|_| Error::Unreadable)?;
        let total = f.metadata().map_err(|_| Error::Unreadable)?.len();
        f.seek(SeekFrom::Start(total.saturating_sub(512))).map_err(|_| Error::Unreadable)?;
        let mut tail = Vec::new();
        f.read_to_end(&mut tail).map_err(|_| Error::Unreadable)?;
        let magic = MAGIC.to_le_bytes();
        let i = tail.windows(4).rposition(|w| w == magic);
        let Some(i) = i.filter(|i| *i >= 17) else {
            return Err(Error::Pak(format!("{name}: not an Unreal pak file")));
        };
        let mut head = Cursor::new(tail.get(i + 4..i + 24).ok_or(Error::Unreadable)?);
        let (version, index_offset, index_size) = (head.u32()?, head.i64()?, head.i64()?);
        let encrypted_index = tail[i - 1] != 0;
        let mut methods = vec!["None".to_string()];
        if version >= 8 {
            let names = &tail[(i + 44).min(tail.len())..(i + 44 + 5 * NAME_LEN).min(tail.len())];
            for k in names.chunks(NAME_LEN) {
                if k.iter().any(|b| *b != 0) {
                    let end = k.iter().rposition(|b| *b != 0).map_or(0, |p| p + 1);
                    methods.push(k[..end].iter().map(|b| if b.is_ascii() { *b as char } else { '\u{fffd}' }).collect());
                }
            }
        } else {
            methods.extend(["Zlib", "Gzip", "Custom", "Oodle"].map(String::from));
        }
        if encrypted_index {
            return Err(Error::Pak(format!("{name}: the pak index is encrypted (AES); this game can't be read")));
        }
        let read_at = |f: &mut std::fs::File, off: i64, size: i64| -> Result<Vec<u8>> {
            let (off, size) = (
                u64::try_from(off).map_err(|_| Error::Unreadable)?,
                u64::try_from(size).map_err(|_| Error::Unreadable)?,
            );
            f.seek(SeekFrom::Start(off)).map_err(|_| Error::Unreadable)?;
            let mut out = Vec::new();
            f.take(size).read_to_end(&mut out).map_err(|_| Error::Unreadable)?;
            Ok(out)
        };
        let index = read_at(&mut f, index_offset, index_size)?;
        let mut r = PakReader { path: path.to_path_buf(), version, methods, entries: IndexMap::new() };
        let mut b = Cursor::new(&index);
        if version >= 10 {
            b.fstring()?;
            b.take(12);
            if b.i32()? != 0 {
                b.take(16 + 20);
            }
            if b.i32()? == 0 {
                return Err(Error::Pak(format!("{name}: pak has no directory index")));
            }
            let (fdi_off, fdi_size) = (b.i64()?, b.i64()?);
            b.take(20);
            let n = b.i32()?.max(0) as usize;
            let encoded = b.take(n);
            let mut plain = Vec::new();
            for _ in 0..b.i32()? {
                plain.push(r.read_entry(&mut b)?);
            }
            let fdi = read_at(&mut f, fdi_off, fdi_size)?;
            let mut d = Cursor::new(&fdi);
            for _ in 0..d.i32()? {
                let dirname = d.fstring()?;
                for _ in 0..d.i32()? {
                    let fname = d.fstring()?;
                    let loc = d.i32()?;
                    let full = if dirname == "/" { fname } else { format!("{dirname}{fname}") };
                    let e = if loc >= 0 {
                        decode_entry(encoded, loc as usize)?
                    } else {
                        plain.get((-(loc as i64) - 1) as usize).cloned().ok_or(Error::Unreadable)?
                    };
                    r.entries.insert(full, e);
                }
            }
        } else {
            b.fstring()?;
            for _ in 0..b.i32()? {
                let name = b.fstring()?;
                let e = r.read_entry(&mut b)?;
                r.entries.insert(name, e);
            }
        }
        Ok(r)
    }

    fn read_entry(&self, b: &mut Cursor) -> Result<PakEntry> {
        let (offset, _size, usize_) = (b.i64()?, b.i64()?, b.i64()?);
        let method = if self.version >= 8 { b.u32()? } else { b.i32()? as u32 };
        if self.version <= 1 {
            b.take(8);
        }
        b.take(20);
        let (mut blocks, mut flags, mut block_size) = (Vec::new(), 0, 0);
        if self.version >= 3 {
            if method != 0 {
                for _ in 0..b.i32()? {
                    let (s, e) = (b.i64()?, b.i64()?);
                    let add = if self.version >= 5 { offset } else { 0 };
                    blocks.push(((s + add) as u64, (e + add) as u64));
                }
            }
            flags = b.u8()?;
            block_size = b.u32()? as u64;
        }
        Ok(PakEntry {
            offset: offset as u64,
            usize_: usize_ as u64,
            method,
            blocks,
            block_size,
            encrypted: flags & 1 != 0,
        })
    }

    /// The compression method names the game's files use.
    fn method_of(&self, e: &PakEntry) -> String {
        self.methods.get(e.method as usize).cloned().unwrap_or_else(|| e.method.to_string())
    }

    pub fn read(&self, name: &str) -> std::result::Result<Vec<u8>, String> {
        let e = self.entries.get(name).ok_or_else(|| crate::pystr::repr(name))?;
        if e.encrypted {
            return Err(format!("{name} is encrypted in {}", file_name(&self.path)));
        }
        let mut header = 8 + 8 + 8 + 4 + 20 + if e.method != 0 { 4 + 16 * e.blocks.len() as u64 } else { 0 };
        if self.version >= 3 {
            header += 5;
        }
        if self.version <= 1 {
            header += 8;
        }
        let mut f = std::fs::File::open(&self.path).map_err(|x| x.to_string())?;
        let mut piece = |start: u64, n: u64| -> std::result::Result<Vec<u8>, String> {
            f.seek(SeekFrom::Start(start)).map_err(|x| x.to_string())?;
            let mut raw = Vec::new();
            (&mut f).take(n).read_to_end(&mut raw).map_err(|x| x.to_string())?;
            Ok(raw)
        };
        if e.method == 0 {
            return piece(e.offset + header, e.usize_);
        }
        let method = self.method_of(e);
        let mut out = Vec::new();
        for (start, end) in &e.blocks {
            let block = if e.block_size == 0 { e.usize_ } else { e.block_size };
            let want = block.min(e.usize_.saturating_sub(out.len() as u64)) as usize;
            out.extend(decompress(&method, &piece(*start, end.saturating_sub(*start))?, want)?);
        }
        out.truncate(e.usize_ as usize);
        Ok(out)
    }
}

/// PakReader._decode: an entry of the encoded (v10+) index.
fn decode_entry(enc: &[u8], at: usize) -> Result<PakEntry> {
    let mut b = Cursor::new(enc);
    b.p = at;
    let flags = b.u32()?;
    let mut block_size = if flags & 0x3F == 0x3F { b.u32()? as u64 } else { ((flags & 0x3F) as u64) << 11 };
    let nblocks = (flags >> 6) & 0xFFFF;
    let encrypted = (flags >> 22) & 1 != 0;
    let method = (flags >> 23) & 0x3F;
    let mut num = |safe: u32| -> Result<u64> { if safe != 0 { Ok(b.u32()? as u64) } else { b.u64() } };
    let offset = num((flags >> 31) & 1)?;
    let usize_ = num((flags >> 30) & 1)?;
    let size = if method != 0 { num((flags >> 29) & 1)? } else { usize_ };
    let header = 8 + 8 + 8 + 4 + 20 + if method != 0 { 4 + 16 * nblocks as u64 } else { 0 } + 1 + 4;
    let mut blocks = Vec::new();
    if method != 0 {
        let mut start = offset + header;
        if nblocks == 1 {
            block_size = usize_;
        }
        if nblocks == 1 && !encrypted {
            blocks.push((start, start + size));
        } else {
            for _ in 0..nblocks {
                let n = b.u32()? as u64;
                blocks.push((start, start + n));
                start += if encrypted { n.div_ceil(16) * 16 } else { n };
            }
        }
    }
    Ok(PakEntry { offset, usize_, method, blocks, block_size, encrypted })
}

/// write_pak: an uncompressed, unencrypted v11 pak holding `files` (mount-relative path → bytes).
pub fn write_pak(path: &Path, files: &IndexMap<String, Vec<u8>>) -> std::result::Result<(), String> {
    const MOUNT: &str = "../../../";
    let seed = super::ypf::crc32(&utf16le(&file_name(path).to_lowercase()));
    let mut names: Vec<&String> = files.keys().collect();
    names.sort();
    let (mut data, mut encoded) = (Vec::new(), Vec::new());
    let mut locations: BTreeMap<&str, i32> = BTreeMap::new();
    for name in &names {
        let blob = &files[*name];
        let offset = data.len() as u64;
        data.extend([0u8; 8]);
        data.extend((blob.len() as i64).to_le_bytes());
        data.extend((blob.len() as i64).to_le_bytes());
        data.extend([0u8; 4]);
        data.extend(Sha1::digest(blob));
        data.push(0);
        data.extend([0u8; 4]);
        data.extend(blob);
        locations.insert(name.as_str(), encoded.len() as i32);
        let (safe_off, safe_size) = (offset < 1 << 32, (blob.len() as u64) < 1 << 32);
        let flags = ((safe_off as u32) << 31) | ((safe_size as u32) << 30) | ((safe_size as u32) << 29);
        encoded.extend(flags.to_le_bytes());
        if safe_off {
            encoded.extend((offset as u32).to_le_bytes());
        } else {
            encoded.extend(offset.to_le_bytes());
        }
        if safe_size {
            encoded.extend((blob.len() as u32).to_le_bytes());
        } else {
            encoded.extend((blob.len() as u64).to_le_bytes());
        }
    }
    // directory index: every directory (and its parents) → {file name: encoded location}
    let mut dirs: BTreeMap<String, BTreeMap<String, i32>> = BTreeMap::new();
    dirs.insert("/".into(), BTreeMap::new());
    for (name, loc) in &locations {
        let (parent, fname) = name.rsplit_once('/').unwrap_or(("", name));
        let mut parent = if parent.is_empty() { "/".to_string() } else { format!("{parent}/") };
        dirs.entry(parent.clone()).or_default().insert(fname.to_string(), *loc);
        while parent != "/" {
            let up = parent[..parent.len() - 1].rsplit_once('/').map_or("", |(a, _)| a);
            parent = if up.is_empty() { "/".to_string() } else { format!("{up}/") };
            dirs.entry(parent.clone()).or_default();
        }
    }
    let mut fdi = (dirs.len() as i32).to_le_bytes().to_vec();
    for (dname, entries) in &dirs {
        fdi.extend(fstring_bytes(dname));
        fdi.extend((entries.len() as i32).to_le_bytes());
        for (fname, loc) in entries {
            fdi.extend(fstring_bytes(fname));
            fdi.extend(loc.to_le_bytes());
        }
    }
    let mut phi = (locations.len() as i32).to_le_bytes().to_vec();
    for (name, loc) in &locations {
        phi.extend(path_hash(name, seed).to_le_bytes());
        phi.extend(loc.to_le_bytes());
    }
    phi.extend(&fdi);
    let index_start = data.len() as i64;
    let mount = fstring_bytes(MOUNT);
    let primary_len = (mount.len() + 12 + 4 + 36 + 4 + 36 + 4 + encoded.len() + 4) as i64;
    let phi_off = index_start + primary_len;
    let fdi_off = phi_off + phi.len() as i64;
    let mut index = mount;
    index.extend((files.len() as i32).to_le_bytes());
    index.extend((seed as u64).to_le_bytes());
    index.extend(1i32.to_le_bytes());
    index.extend(phi_off.to_le_bytes());
    index.extend((phi.len() as i64).to_le_bytes());
    index.extend(Sha1::digest(&phi));
    index.extend(1i32.to_le_bytes());
    index.extend(fdi_off.to_le_bytes());
    index.extend((fdi.len() as i64).to_le_bytes());
    index.extend(Sha1::digest(&fdi));
    index.extend((encoded.len() as i32).to_le_bytes());
    index.extend(&encoded);
    index.extend(0i32.to_le_bytes());
    let mut footer = vec![0u8; 17];
    footer.extend(MAGIC.to_le_bytes());
    footer.extend(WRITE_VERSION.to_le_bytes());
    footer.extend(index_start.to_le_bytes());
    footer.extend((index.len() as i64).to_le_bytes());
    footer.extend(Sha1::digest(&index));
    footer.extend(vec![0u8; 5 * NAME_LEN]);
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    let mut out = data;
    out.extend(index);
    out.extend(phi);
    out.extend(fdi);
    out.extend(footer);
    std::fs::write(path, out).map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------- IoStore
pub struct IoStore {
    block_size: u64,
    partition_size: u64,
    pub chunk_ids: Vec<Vec<u8>>,
    offlen: Vec<u8>,
    blocks: Vec<u8>,
    block_entry_size: usize,
    methods: Vec<String>,
    /// path → chunk index
    pub files: IndexMap<String, usize>,
    parts: Vec<PathBuf>,
}

fn big(b: &[u8]) -> u64 {
    b.iter().fold(0u64, |v, x| (v << 8) | *x as u64)
}

fn little(b: &[u8]) -> u64 {
    b.iter().rev().fold(0u64, |v, x| (v << 8) | *x as u64)
}

impl IoStore {
    pub fn open(utoc: &Path) -> Result<IoStore> {
        let name = file_name(utoc);
        let data = std::fs::read(utoc).map_err(|_| Error::Unreadable)?;
        if data.get(..16) != Some(TOC_MAGIC) {
            return Err(Error::Pak(format!("{name}: not an IoStore table of contents")));
        }
        let word = |at: usize| -> Result<usize> {
            data.get(at..at + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()) as usize).ok_or(Error::Unreadable)
        };
        let version = data[16];
        let (header_size, entries, nblocks, block_entry_size, nmethods, method_len, block_size, dir_size, partitions) =
            (word(20)?, word(24)?, word(28)?, word(32)?, word(36)?, word(40)?, word(44)?, word(48)?, word(52)?);
        let flags = *data.get(80).ok_or(Error::Unreadable)?;
        let seeds = word(84)?;
        let raw_part = data.get(88..96).map(little).ok_or(Error::Unreadable)?;
        let partition_size = if raw_part == 0 { 1 << 62 } else { raw_part };
        let no_hash = if version >= 5 { word(96)? } else { 0 };
        if flags & FLAG_ENCRYPTED != 0 {
            return Err(Error::Pak(format!("{name}: this container is encrypted (AES); its text can't be read")));
        }
        let slice = |a: usize, n: usize| -> &[u8] {
            let start = a.min(data.len());
            &data[start..start.saturating_add(n).min(data.len())]
        };
        let mut pos = header_size;
        let chunk_ids: Vec<Vec<u8>> = (0..entries).map(|i| slice(pos + 12 * i, 12).to_vec()).collect();
        pos += entries * 12;
        let offlen = slice(pos, entries * 10).to_vec();
        pos += entries * 10;
        pos += seeds * 4 + no_hash * 4;
        let blocks = slice(pos, nblocks * block_entry_size).to_vec();
        pos += nblocks * block_entry_size;
        let mut methods = vec!["None".to_string()];
        for k in 0..nmethods {
            let raw = slice(pos + k * method_len, method_len);
            let end = raw.iter().rposition(|b| *b != 0).map_or(0, |p| p + 1);
            methods.push(
                std::str::from_utf8(&raw[..end]).ok().filter(|s| s.is_ascii()).ok_or(Error::Unreadable)?.to_string(),
            );
        }
        pos += nmethods * method_len;
        if flags & 4 != 0 {
            let sig = word(pos)?;
            pos += 4 + sig * 2 + nblocks * 20;
        }
        let mut files = IndexMap::new();
        if flags & FLAG_INDEXED != 0 && dir_size != 0 {
            load_dir_index(slice(pos, dir_size), &mut files)?;
        }
        let path = utoc.to_string_lossy();
        let stem = path.strip_suffix(".utoc").or_else(|| path.rsplit_once('.').map(|(a, _)| a)).unwrap_or(&path);
        let mut parts = vec![PathBuf::from(format!("{stem}.ucas"))];
        parts.extend((1..partitions.max(1)).map(|i| PathBuf::from(format!("{stem}_s{i}.ucas"))));
        Ok(IoStore {
            block_size: block_size as u64,
            partition_size,
            chunk_ids,
            offlen,
            blocks,
            block_entry_size,
            methods,
            files,
            parts,
        })
    }

    /// The package store (container header chunk), when the container has one.
    pub fn container_header(&self) -> Option<std::result::Result<Vec<u8>, String>> {
        let idx = self.chunk_ids.iter().position(|c| c.get(11) == Some(&6))?;
        Some(self.read(idx))
    }

    fn offlen_of(&self, index: usize) -> &[u8] {
        let start = (index * 10).min(self.offlen.len());
        &self.offlen[start..(start + 10).min(self.offlen.len())]
    }

    pub fn chunk_size(&self, index: usize) -> u64 {
        big(self.offlen_of(index).get(5..).unwrap_or(&[]))
    }

    pub fn read(&self, index: usize) -> std::result::Result<Vec<u8>, String> {
        let o = self.offlen_of(index);
        let (offset, length) = (big(&o[..o.len().min(5)]), big(o.get(5..).unwrap_or(&[])));
        if self.block_size == 0 {
            return Err("integer modulo by zero".into());
        }
        let first = offset / self.block_size;
        let last = if length != 0 { (offset + length - 1) / self.block_size } else { first };
        let mut out = Vec::new();
        let mut handles: std::collections::HashMap<u64, std::fs::File> = std::collections::HashMap::new();
        for bi in first..=last {
            let at = bi as usize * self.block_entry_size;
            let e = self.blocks.get(at..at + self.block_entry_size).filter(|e| e.len() >= 12);
            let e = e.ok_or_else(|| "index out of range".to_string())?;
            let (boff, csize, usize_, method) =
                (little(&e[..5]), little(&e[5..8]), little(&e[8..11]) as usize, e[11] as usize);
            let part = boff / self.partition_size;
            if let std::collections::hash_map::Entry::Vacant(v) = handles.entry(part) {
                let p = self.parts.get(part as usize).ok_or_else(|| "list index out of range".to_string())?;
                v.insert(std::fs::File::open(p).map_err(|x| x.to_string())?);
            }
            let fh = handles.get_mut(&part).unwrap();
            fh.seek(SeekFrom::Start(boff % self.partition_size)).map_err(|x| x.to_string())?;
            let mut raw = Vec::new();
            fh.take(csize).read_to_end(&mut raw).map_err(|x| x.to_string())?;
            if method == 0 {
                raw.truncate(usize_);
                out.extend(raw);
            } else {
                let m = self.methods.get(method).ok_or_else(|| "list index out of range".to_string())?;
                out.extend(decompress(m, &raw, usize_)?);
            }
        }
        let start = (offset - first * self.block_size) as usize;
        let end = start.saturating_add(length as usize).min(out.len());
        Ok(out[start.min(out.len())..end].to_vec())
    }
}

fn load_dir_index(raw: &[u8], files: &mut IndexMap<String, usize>) -> Result<()> {
    const NONE: u32 = 0xFFFF_FFFF;
    let mut b = Cursor::new(raw);
    let mount = b.fstring()?;
    let mut dirs = Vec::new();
    for _ in 0..b.i32()? {
        dirs.push((b.u32()?, b.u32()?, b.u32()?, b.u32()?));
    }
    let mut list = Vec::new();
    for _ in 0..b.i32()? {
        list.push((b.u32()?, b.u32()?, b.u32()?));
    }
    let mut names = Vec::new();
    for _ in 0..b.i32()? {
        names.push(b.fstring()?);
    }
    let mut stack = vec![(0usize, mount.replace("../../../", ""))];
    while let Some((d, path)) = stack.pop() {
        let (name, child, sibling, first_file) = *dirs.get(d).ok_or(Error::Unreadable)?;
        let here = if name == NONE {
            path.clone()
        } else {
            format!("{path}{}/", names.get(name as usize).ok_or(Error::Unreadable)?)
        };
        let mut f = first_file;
        while f != NONE {
            let (fname, next, toc_index) = *list.get(f as usize).ok_or(Error::Unreadable)?;
            files.insert(format!("{here}{}", names.get(fname as usize).ok_or(Error::Unreadable)?), toc_index as usize);
            f = next;
        }
        if child != NONE {
            stack.push((child as usize, here));
        }
        if sibling != NONE {
            stack.push((sibling as usize, path));
        }
    }
    Ok(())
}
