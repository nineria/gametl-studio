//! Unreal localization files and text in cooked packages (gametl/adapters/unreal/locres.py, cityhash.py): `.locres`
//! read and written (version 3, CityHash64 of the keys, byte for byte), FText records and Blueprint text constants
//! found in a package's bytes.
use super::uepak::{Cursor, Error, fstring_bytes, utf16};
use indexmap::IndexMap;
use regex::bytes::Regex;
use std::sync::LazyLock;

const LOCRES_MAGIC: [u8; 16] =
    [0x0e, 0x14, 0x74, 0x75, 0x67, 0x4a, 0x03, 0xfc, 0x4a, 0x15, 0x90, 0x9d, 0xc3, 0x37, 0x7f, 0x1b];
static KEY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?-u)\x21\x00\x00\x00([0-9A-F]{32})\x00").unwrap());

// ---------------------------------------------------------------------- CityHash64 v1.1
const K0: u64 = 0xC3A5C85C97CB3127;
const K1: u64 = 0xB492B66FBE98F273;
const K2: u64 = 0x9AE16A3B2F90404F;
const KMUL: u64 = 0x9DDFEA08EB382D69;

fn f64_at(s: &[u8], i: usize) -> u64 {
    u64::from_le_bytes(s[i..i + 8].try_into().unwrap())
}

fn f32_at(s: &[u8], i: usize) -> u64 {
    u32::from_le_bytes(s[i..i + 4].try_into().unwrap()) as u64
}

fn smix(v: u64) -> u64 {
    v ^ (v >> 47)
}

fn h16(u: u64, v: u64, mul: u64) -> u64 {
    let mut a = (u ^ v).wrapping_mul(mul);
    a ^= a >> 47;
    let mut b = (v ^ a).wrapping_mul(mul);
    b ^= b >> 47;
    b.wrapping_mul(mul)
}

fn len0to16(s: &[u8], n: usize) -> u64 {
    let mul = K2.wrapping_add(n as u64 * 2);
    if n >= 8 {
        let a = f64_at(s, 0).wrapping_add(K2);
        let b = f64_at(s, n - 8);
        let c = b.rotate_right(37).wrapping_mul(mul).wrapping_add(a);
        let d = a.rotate_right(25).wrapping_add(b).wrapping_mul(mul);
        return h16(c, d, mul);
    }
    if n >= 4 {
        return h16((n as u64).wrapping_add(f32_at(s, 0) << 3), f32_at(s, n - 4), mul);
    }
    if n > 0 {
        let y = s[0] as u64 + ((s[n >> 1] as u64) << 8);
        let z = n as u64 + ((s[n - 1] as u64) << 2);
        return smix(y.wrapping_mul(K2) ^ z.wrapping_mul(K0)).wrapping_mul(K2);
    }
    K2
}

fn len17to32(s: &[u8], n: usize) -> u64 {
    let mul = K2.wrapping_add(n as u64 * 2);
    let a = f64_at(s, 0).wrapping_mul(K1);
    let b = f64_at(s, 8);
    let c = f64_at(s, n - 8).wrapping_mul(mul);
    let d = f64_at(s, n - 16).wrapping_mul(K2);
    h16(
        a.wrapping_add(b).rotate_right(43).wrapping_add(c.rotate_right(30)).wrapping_add(d),
        a.wrapping_add(b.wrapping_add(K2).rotate_right(18)).wrapping_add(c),
        mul,
    )
}

fn len33to64(s: &[u8], n: usize) -> u64 {
    let mul = K2.wrapping_add(n as u64 * 2);
    let a = f64_at(s, 0).wrapping_mul(K2);
    let b = f64_at(s, 8);
    let c = f64_at(s, n - 24);
    let d = f64_at(s, n - 32);
    let e = f64_at(s, 16).wrapping_mul(K2);
    let f = f64_at(s, 24).wrapping_mul(9);
    let g = f64_at(s, n - 8);
    let h = f64_at(s, n - 16).wrapping_mul(mul);
    let u = a.wrapping_add(g).rotate_right(43).wrapping_add(b.rotate_right(30).wrapping_add(c).wrapping_mul(9));
    let v = (a.wrapping_add(g) ^ d).wrapping_add(f).wrapping_add(1);
    let w = u.wrapping_add(v).wrapping_mul(mul).swap_bytes().wrapping_add(h);
    let x = e.wrapping_add(f).rotate_right(42).wrapping_add(c);
    let y = v.wrapping_add(w).wrapping_mul(mul).swap_bytes().wrapping_add(g).wrapping_mul(mul);
    let z = e.wrapping_add(f).wrapping_add(c);
    let a = x.wrapping_add(z).wrapping_mul(mul).wrapping_add(y).swap_bytes().wrapping_add(b);
    let b = smix(z.wrapping_add(a).wrapping_mul(mul).wrapping_add(d).wrapping_add(h)).wrapping_mul(mul);
    b.wrapping_add(x)
}

fn weak(s: &[u8], i: usize, a: u64, b: u64) -> (u64, u64) {
    let (w, x, y, z) = (f64_at(s, i), f64_at(s, i + 8), f64_at(s, i + 16), f64_at(s, i + 24));
    let a = a.wrapping_add(w);
    let b = b.wrapping_add(a).wrapping_add(z).rotate_right(21);
    let c = a;
    let a = a.wrapping_add(x).wrapping_add(y);
    let b = b.wrapping_add(a.rotate_right(44));
    (a.wrapping_add(z), b.wrapping_add(c))
}

pub fn cityhash64(s: &[u8]) -> u64 {
    let n = s.len();
    if n <= 16 {
        return len0to16(s, n);
    }
    if n <= 32 {
        return len17to32(s, n);
    }
    if n <= 64 {
        return len33to64(s, n);
    }
    let mut x = f64_at(s, n - 40);
    let mut y = f64_at(s, n - 16).wrapping_add(f64_at(s, n - 56));
    let mut z = h16(f64_at(s, n - 48).wrapping_add(n as u64), f64_at(s, n - 24), KMUL);
    let mut v = weak(s, n - 64, n as u64, z);
    let mut w = weak(s, n - 32, y.wrapping_add(K1), x);
    x = x.wrapping_mul(K1).wrapping_add(f64_at(s, 0));
    let mut left = (n - 1) & !63;
    let mut i = 0;
    loop {
        x = x.wrapping_add(y).wrapping_add(v.0).wrapping_add(f64_at(s, i + 8)).rotate_right(37).wrapping_mul(K1);
        y = y.wrapping_add(v.1).wrapping_add(f64_at(s, i + 48)).rotate_right(42).wrapping_mul(K1);
        x ^= w.1;
        y = y.wrapping_add(v.0).wrapping_add(f64_at(s, i + 40));
        z = z.wrapping_add(w.0).rotate_right(33).wrapping_mul(K1);
        v = weak(s, i, v.1.wrapping_mul(K1), x.wrapping_add(w.0));
        w = weak(s, i + 32, z.wrapping_add(w.1), y.wrapping_add(f64_at(s, i + 16)));
        std::mem::swap(&mut z, &mut x);
        i += 64;
        left -= 64;
        if left == 0 {
            break;
        }
    }
    h16(
        h16(v.0, w.0, KMUL).wrapping_add(smix(y).wrapping_mul(K1)).wrapping_add(z),
        h16(v.1, w.1, KMUL).wrapping_add(x),
        KMUL,
    )
}

fn utf16le(s: &str) -> Vec<u8> {
    s.encode_utf16().flat_map(|u| u.to_le_bytes()).collect()
}

fn key_hash(s: &str) -> u32 {
    let h = cityhash64(&utf16le(s));
    (h & 0xFFFF_FFFF).wrapping_add((h >> 32).wrapping_mul(23)) as u32
}

// ---------------------------------------------------------------------- .locres
#[derive(Clone)]
pub struct LocEntry {
    pub namespace: String,
    pub key: String,
    pub hash: u32,
    pub text: String,
}

/// FTextLocalizationResource::HashString: CRC-32 over UTF-32 code units.
pub fn text_hash(s: &str) -> u32 {
    let raw: Vec<u8> = s.chars().flat_map(|c| (c as u32).to_le_bytes()).collect();
    super::ypf::crc32(&raw)
}

fn loc_fstring(b: &mut Cursor) -> Result<String, Error> {
    let n = b.i32()? as i64;
    if n == 0 {
        return Ok(String::new());
    }
    if n < 0 {
        let raw = b.take((-n * 2) as usize);
        let raw = &raw[..raw.len().saturating_sub(2)];
        let units: Vec<u16> = raw.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
        return Ok(String::from_utf16_lossy(&units));
    }
    let raw = b.take(n as usize);
    Ok(raw[..raw.len().saturating_sub(1)].iter().map(|x| *x as char).collect())
}

pub fn read_locres(data: &[u8]) -> Result<Vec<LocEntry>, String> {
    read_locres_inner(data).map_err(|_| "the language file can't be read".to_string())
}

fn read_locres_inner(data: &[u8]) -> Result<Vec<LocEntry>, Error> {
    let mut b = Cursor::new(data);
    let mut version = 0;
    if data.get(..16) == Some(&LOCRES_MAGIC) {
        b.take(16);
        version = b.u8()?;
    }
    let mut strings = Vec::new();
    if version >= 1 {
        let array_offset = b.i64()?;
        let here = b.p;
        b.p = usize::try_from(array_offset).map_err(|_| Error::Unreadable)?;
        for _ in 0..b.i32()? {
            strings.push(loc_fstring(&mut b)?);
            if version >= 3 {
                b.take(4);
            }
        }
        b.p = here;
    }
    if version >= 2 {
        b.take(4);
    }
    let mut out = Vec::new();
    for _ in 0..b.u32()? {
        if version >= 2 {
            b.take(4);
        }
        let ns = loc_fstring(&mut b)?;
        for _ in 0..b.u32()? {
            if version >= 2 {
                b.take(4);
            }
            let key = loc_fstring(&mut b)?;
            let hash = b.u32()?;
            let text = if version >= 1 {
                let i = b.i32()? as i64;
                let i = if i < 0 { i + strings.len() as i64 } else { i };
                usize::try_from(i).ok().and_then(|i| strings.get(i)).cloned().ok_or(Error::Unreadable)?
            } else {
                loc_fstring(&mut b)?
            };
            out.push(LocEntry { namespace: ns.clone(), key, hash, text });
        }
    }
    Ok(out)
}

fn key_bytes(s: &str) -> Vec<u8> {
    if s.is_empty() {
        let mut out = 0u32.to_le_bytes().to_vec();
        out.extend(1i32.to_le_bytes());
        out.push(0);
        return out;
    }
    let mut out = key_hash(s).to_le_bytes().to_vec();
    out.extend(fstring_bytes(s));
    out
}

/// Version 3 ("Optimized_CityHash64_UTF16") locres, as the cooker writes since UE4.20.
pub fn write_locres(entries: &[LocEntry]) -> Vec<u8> {
    let mut by_ns: IndexMap<&str, Vec<&LocEntry>> = IndexMap::new();
    for e in entries {
        by_ns.entry(&e.namespace).or_default().push(e);
    }
    let mut strings: IndexMap<&str, i32> = IndexMap::new();
    let mut body = (entries.len() as u32).to_le_bytes().to_vec();
    body.extend((by_ns.len() as u32).to_le_bytes());
    for (ns, items) in &by_ns {
        body.extend(key_bytes(ns));
        body.extend((items.len() as u32).to_le_bytes());
        for e in items {
            *strings.entry(&e.text).or_default() += 1;
            body.extend(key_bytes(&e.key));
            body.extend(e.hash.to_le_bytes());
            body.extend((strings.get_index_of(e.text.as_str()).unwrap() as i32).to_le_bytes());
        }
    }
    let mut out = LOCRES_MAGIC.to_vec();
    out.push(3);
    out.extend(((16 + 1 + 8 + body.len()) as i64).to_le_bytes());
    out.extend(body);
    out.extend((strings.len() as i32).to_le_bytes());
    for (s, count) in &strings {
        out.extend(fstring_bytes(s));
        out.extend(count.to_le_bytes());
    }
    out
}

// ---------------------------------------------------------------------- FText records in cooked packages
fn i32_at(d: &[u8], at: usize) -> Option<i32> {
    d.get(at..at + 4).map(|b| i32::from_le_bytes(b.try_into().unwrap()))
}

/// A text key, not stray bytes: no control characters and no spaces but the plain one (close to Python's isprintable).
pub fn is_printable(s: &str) -> bool {
    s.chars().all(|c| !c.is_control() && (c == ' ' || !c.is_whitespace()))
}

/// locres._read_fstring_at: the text and where it ends.
pub fn read_fstring_at(data: &[u8], pos: usize) -> Option<(String, usize)> {
    let n = i32_at(data, pos)? as i64;
    let pos = pos + 4;
    if n == 0 {
        return Some((String::new(), pos));
    }
    if n > 0 {
        let n = n as usize;
        if n > 100_000 || pos + n > data.len() || data[pos + n - 1] != 0 {
            return None;
        }
        return Some((String::from_utf8_lossy(&data[pos..pos + n - 1]).into_owned(), pos + n));
    }
    let n = (-n) as usize;
    if n > 100_000 || pos + 2 * n > data.len() || data[pos + 2 * n - 2..pos + 2 * n] != [0, 0] {
        return None;
    }
    Some((utf16(&data[pos..pos + 2 * n - 2])?, pos + 2 * n))
}

fn namespace_before(data: &[u8], key_pos: usize) -> Option<String> {
    if key_pos >= 9 && data[key_pos - 4..key_pos] == [0, 0, 0, 0] && data[key_pos - 5] == 0 {
        return Some(String::new());
    }
    for length in 1..260usize {
        let start = key_pos as i64 - 4 - length as i64;
        if start < 5 {
            break;
        }
        let start = start as usize;
        if i32_at(data, start) == Some(length as i32) && data[key_pos - 1] == 0 && data[start - 1] == 0 {
            let raw = &data[start + 4..key_pos - 1];
            if raw.iter().all(|c| (32..127).contains(c)) {
                return Some(raw.iter().map(|b| *b as char).collect());
            }
        }
    }
    None
}

fn script_string(data: &[u8], pos: usize) -> Option<(String, usize)> {
    match *data.get(pos)? {
        0x1F => {
            let end = pos + 1 + data.get(pos + 1..)?.iter().position(|b| *b == 0)?;
            if end - pos > 100_000 {
                return None;
            }
            Some((data[pos + 1..end].iter().map(|b| *b as char).collect(), end + 1))
        }
        0x34 => {
            let mut i = pos + 1;
            while i + 1 < data.len() {
                if data[i] == 0 && data[i + 1] == 0 {
                    return Some((utf16(&data[pos + 1..i])?, i + 2));
                }
                i += 2;
                if i - pos > 200_000 {
                    return None;
                }
            }
            None
        }
        _ => None,
    }
}

/// (namespace, key, source) of every localizable text in a cooked package's bytes: FText properties (Base history),
/// then text constants inside Blueprint script code.
pub fn scan_ftexts(data: &[u8]) -> Vec<(String, String, String)> {
    let mut out = Vec::new();
    for c in KEY.captures_iter(data) {
        let m = c.get(0).unwrap();
        let Some(ns) = namespace_before(data, m.start()) else { continue };
        let Some((src, _)) = read_fstring_at(data, m.end()) else { continue };
        out.push((ns, c[1].iter().map(|b| *b as char).collect(), src));
    }
    // EX_TextConst (0x29) + LocalizedText (0x01), then source, key and namespace as string expressions
    let mut i = 0;
    while i + 2 < data.len() {
        if data[i] != 0x29 || data[i + 1] != 0x01 || !matches!(data[i + 2], 0x1F | 0x34) {
            i += 1;
            continue;
        }
        i += 2;
        let Some((src, p)) = script_string(data, i) else { continue };
        let Some((key, p)) = script_string(data, p) else { continue };
        let Some((ns, _)) = script_string(data, p) else { continue };
        if !key.is_empty() && is_printable(&key) && is_printable(&ns) {
            out.push((ns, key, src));
        }
    }
    out
}
