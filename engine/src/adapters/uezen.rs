//! Plain strings in cooked UE5 packages and the small IoStore container that overrides packages
//! (gametl/adapters/unreal/zen.py): speaker names kept as plain FStrings in data tables are written into edited copies
//! of those packages, in `GameTL_English_P.utoc/.ucas` beside `GameTL_English_P.pak`.
use super::uepak::{fstring_bytes, utf16};
use super::uetext::cityhash64;
use indexmap::IndexMap;
use regex::Regex;
use std::collections::HashMap;
use std::path::Path;
use std::sync::LazyLock;

const EXPORT_ENTRY: i64 = 72;
const CHUNK_CONTAINER_HEADER: u8 = 6;
const TOC_MAGIC: &[u8] = b"-==--==--==--==-";
const TOC_VERSION: u8 = 6;
const BLOCK: usize = 65536;
const HEADER_VERSION: u32 = 3;
static JP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\x{3040}-\x{30ff}\x{4e00}-\x{9fff}]").unwrap());
static TEXTLIKE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^[\x{3000}-\x{30ff}\x{4e00}-\x{9fff}\x{ff00}-\x{ffef}\x{2010}-\x{2027}\x{2190}-\x{21ff}\x{2500}-\x{257f}\x{2600}-\x{27bf} -~\x{a0}-\x{ff}\r\n]+\z",
    )
    .unwrap()
});
static HEXKEY: LazyLock<regex::bytes::Regex> =
    LazyLock::new(|| regex::bytes::Regex::new(r"(?-u)\x21\x00\x00\x00[0-9A-F]{32}\x00\z").unwrap());
static MARKER: LazyLock<regex::bytes::Regex> =
    LazyLock::new(|| regex::bytes::Regex::new(r"(?-u)[\x80-\xfe]\xff\xff\xff").unwrap());

fn u32_at(d: &[u8], at: usize) -> Option<u32> {
    d.get(at..at + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()))
}

fn i32_at(d: &[u8], at: usize) -> Option<i32> {
    d.get(at..at + 4).map(|b| i32::from_le_bytes(b.try_into().unwrap()))
}

fn u64_at(d: &[u8], at: usize) -> Option<u64> {
    d.get(at..at + 8).map(|b| u64::from_le_bytes(b.try_into().unwrap()))
}

/// (header size, export map offset, export count) of a zen package.
fn summary(data: &[u8]) -> Option<(usize, i64, i64)> {
    let hs = u32_at(data, 4)? as usize;
    let (em, bundle) = (i32_at(data, 32)? as i64, i32_at(data, 36)? as i64);
    Some((hs, em, (bundle - em).div_euclid(EXPORT_ENTRY)))
}

/// (index, offset, size) of each export.
fn exports(data: &[u8], em: i64, n: i64) -> Option<Vec<(usize, u64, u64)>> {
    let mut out = Vec::new();
    for i in 0..n.max(0) {
        let at = usize::try_from(em + i * EXPORT_ENTRY).ok()?;
        out.push((i as usize, u64_at(data, at)?, u64_at(data, at + 8)?));
    }
    Some(out)
}

pub fn is_zen_package(data: &[u8]) -> bool {
    let Some((hs, em, n)) = summary(data) else { return false };
    if !(0 < hs && hs < data.len() && 0 < em && em < hs as i64 && n >= 0) {
        return false;
    }
    let Some(list) = exports(data, em, n) else { return false };
    hs as u128 + list.iter().map(|(_, _, s)| *s as u128).sum::<u128>() + 4 == data.len() as u128
}

/// (offset, text) of the UTF-16 FStrings in the export data that read as Japanese text (not FText sources).
pub fn plain_strings(data: &[u8]) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    if !is_zen_package(data) {
        return out;
    }
    let hs = summary(data).map_or(0, |s| s.0);
    for m in MARKER.find_iter(&data[hs..]) {
        let p = hs + m.start();
        let n = -(i32_at(data, p).unwrap_or(0) as i64);
        if !(2..=400).contains(&n) || p + 4 + 2 * n as usize > data.len() - 4 {
            continue;
        }
        let raw = &data[p + 4..p + 4 + 2 * n as usize];
        if raw[raw.len() - 2..] != [0, 0] {
            continue;
        }
        let Some(s) = utf16(&raw[..raw.len() - 2]) else { continue };
        if !JP.is_match(&s) || !TEXTLIKE.is_match(&s) || HEXKEY.is_match(&data[p.saturating_sub(37)..p]) {
            continue;
        }
        out.push((p, s));
    }
    out
}

/// The package with every plain FString found in `table` replaced; None when nothing changed.
pub fn replace_strings(data: &[u8], table: &HashMap<String, String>) -> Option<Vec<u8>> {
    let mut edits: Vec<(usize, String)> =
        plain_strings(data).into_iter().filter(|(_, s)| table.get(s).is_some_and(|t| t != s)).collect();
    if edits.is_empty() {
        return None;
    }
    let (hs, em, n) = summary(data)?;
    let mut list = exports(data, em, n)?;
    list.sort_by_key(|e| e.1);
    let mut delta: HashMap<usize, i64> = list.iter().map(|e| (e.0, 0)).collect();
    let mut out = Vec::new();
    let mut last = 0;
    edits.sort();
    for (p, s) in &edits {
        let old_len = 4 + 2 * (s.chars().count() + 1);
        let new = fstring_bytes(&table[s]);
        let owner = list.iter().find(|(_, off, size)| {
            (hs as u128 + *off as u128) <= *p as u128
                && ((*p + old_len) as u128) <= hs as u128 + *off as u128 + *size as u128
        });
        let Some((i, _, _)) = owner else { continue };
        out.extend_from_slice(&data[last..*p]);
        out.extend(&new);
        last = *p + old_len;
        *delta.get_mut(i).unwrap() += new.len() as i64 - old_len as i64;
    }
    out.extend_from_slice(&data[last..]);
    let mut shift = 0i64;
    for (i, off, size) in &list {
        let at = em as usize + i * EXPORT_ENTRY as usize;
        out[at..at + 8].copy_from_slice(&((*off as i64 + shift) as u64).to_le_bytes());
        out[at + 8..at + 16].copy_from_slice(&((*size as i64 + delta[i]) as u64).to_le_bytes());
        shift += delta[i];
    }
    Some(out)
}

// ---------------------------------------------------------------------- container header (package store)
/// imported package ids, shader map hashes
pub type StoreEntry = (Vec<u64>, Vec<Vec<u8>>);

/// package id → its store entry, from a container header chunk.
pub fn read_store_entries(header: &[u8]) -> Result<IndexMap<u64, StoreEntry>, String> {
    let short = || "the game's package list is cut short".to_string();
    let (sig, ver) = (u32_at(header, 0).ok_or_else(short)?, u32_at(header, 4).ok_or_else(short)?);
    if sig != 0x496F436E || ver != HEADER_VERSION {
        return Err(format!("unsupported IoStore container header (version {ver})"));
    }
    let n = usize::try_from(i32_at(header, 16).ok_or_else(short)?).map_err(|_| short())?;
    let mut pos = 20;
    let mut ids = Vec::new();
    for _ in 0..n {
        ids.push(u64_at(header, pos).ok_or_else(short)?);
        pos += 8;
    }
    let size = usize::try_from(i32_at(header, pos).ok_or_else(short)?).map_err(|_| short())?;
    let store = &header[(pos + 4).min(header.len())..(pos + 4 + size).min(header.len())];
    let mut out = IndexMap::new();
    for (i, pid) in ids.iter().enumerate() {
        let e = i * 16;
        let word = |k: usize| u32_at(store, e + k).map(|v| v as usize).ok_or_else(short);
        let (ni, oi, ns, os) = (word(0)?, word(4)?, word(8)?, word(12)?);
        let mut imports = Vec::new();
        for k in 0..ni {
            imports.push(u64_at(store, e + oi + 8 * k).ok_or_else(short)?);
        }
        let shaders = (0..ns)
            .map(|k| {
                let a = (e + 8 + os + 20 * k).min(store.len());
                store[a..(a + 20).min(store.len())].to_vec()
            })
            .collect();
        out.insert(*pid, (imports, shaders));
    }
    Ok(out)
}

fn container_header(container_id: u64, entries: &IndexMap<u64, StoreEntry>) -> Vec<u8> {
    let mut fixed = vec![0u8; 16 * entries.len()];
    let mut tail = Vec::new();
    let base = fixed.len();
    for (i, (imports, shaders)) in entries.values().enumerate() {
        let io = base + tail.len();
        for x in imports {
            tail.extend(x.to_le_bytes());
        }
        let so = base + tail.len();
        for s in shaders {
            tail.extend(s);
        }
        let row: [u32; 4] = [
            imports.len() as u32,
            if imports.is_empty() { 0 } else { (io - i * 16) as u32 },
            shaders.len() as u32,
            if shaders.is_empty() { 0 } else { (so - i * 16 - 8) as u32 },
        ];
        for (k, v) in row.iter().enumerate() {
            fixed[i * 16 + k * 4..i * 16 + k * 4 + 4].copy_from_slice(&v.to_le_bytes());
        }
    }
    let mut out = 0x496F436Eu32.to_le_bytes().to_vec();
    out.extend(HEADER_VERSION.to_le_bytes());
    out.extend(container_id.to_le_bytes());
    out.extend((entries.len() as i32).to_le_bytes());
    for x in entries.keys() {
        out.extend(x.to_le_bytes());
    }
    out.extend(((fixed.len() + tail.len()) as i32).to_le_bytes());
    out.extend(fixed);
    out.extend(tail);
    out.extend([0u8; 8]); // optional segment packages / store entries
    out.extend([0u8; 4]); // redirects name map (empty name batch)
    out.extend([0u8; 8]); // localized packages, package redirects
    out
}

// ---------------------------------------------------------------------- writing a container
fn chunk_hash(seed: u64, cid: &[u8]) -> u64 {
    let mut h = if seed != 0 { seed } else { 0xCBF29CE484222325 };
    for b in cid {
        h = h.wrapping_mul(0x100000001B3) ^ *b as u64;
    }
    h
}

/// (seeds, order, overflow): the lookup table FIoStoreWriter builds and the chunk order it implies.
fn perfect_hash(ids: &[Vec<u8>]) -> (Vec<i32>, Vec<usize>, Vec<i32>) {
    let n = ids.len();
    let mut buckets: IndexMap<usize, Vec<usize>> = IndexMap::new();
    for (i, c) in ids.iter().enumerate() {
        buckets.entry((chunk_hash(0, c) % n as u64) as usize).or_default().push(i);
    }
    let mut seeds = vec![0i32; n];
    let mut slot_of = vec![usize::MAX; n];
    let mut used = vec![false; n];
    let mut overflow_members = Vec::new();
    let mut by_size: Vec<(&usize, &Vec<usize>)> = buckets.iter().collect();
    by_size.sort_by_key(|(_, m)| std::cmp::Reverse(m.len()));
    for (b, members) in by_size {
        if members.len() == 1 {
            continue;
        }
        let mut placed = false;
        for seed in 1..200_000u64 {
            let slots: Vec<usize> = members.iter().map(|m| (chunk_hash(seed, &ids[*m]) % n as u64) as usize).collect();
            let mut unique = slots.clone();
            unique.sort_unstable();
            unique.dedup();
            if unique.len() == slots.len() && !slots.iter().any(|x| used[*x]) {
                for (m, x) in members.iter().zip(&slots) {
                    slot_of[*m] = *x;
                    used[*x] = true;
                }
                seeds[*b] = seed as i32;
                placed = true;
                break;
            }
        }
        if !placed {
            overflow_members.extend(members.iter().copied());
        }
    }
    let mut free: Vec<usize> = (0..n).filter(|x| !used[*x]).collect();
    for (b, members) in &buckets {
        if members.len() == 1 {
            let x = free.pop().expect("a free slot for each chunk");
            slot_of[members[0]] = x;
            seeds[*b] = -(x as i32) - 1;
        }
    }
    let mut overflow = Vec::new();
    for m in overflow_members {
        let x = free.pop().expect("a free slot for each chunk");
        slot_of[m] = x;
        overflow.push(x as i32);
    }
    overflow.sort_unstable();
    let mut order = vec![0; n];
    for (i, x) in slot_of.iter().enumerate() {
        order[*x] = i;
    }
    (seeds, order, overflow)
}

fn directory_index(mount: &str, files: &[(String, usize)]) -> Vec<u8> {
    const NONE: u32 = 0xFFFF_FFFF;
    let mut strings: IndexMap<String, u32> = IndexMap::new();
    fn name(strings: &mut IndexMap<String, u32>, s: &str) -> u32 {
        let next = strings.len() as u32;
        *strings.entry(s.to_string()).or_insert(next)
    }
    let mut dirs: Vec<[u32; 4]> = vec![[NONE; 4]];
    let mut entries: Vec<[u32; 3]> = Vec::new();
    let mut children: HashMap<(usize, String), usize> = HashMap::new();
    let mut sorted: Vec<&(String, usize)> = files.iter().collect();
    sorted.sort();
    for (path, chunk) in sorted {
        let parts: Vec<&str> = path.split('/').collect();
        let mut d = 0;
        for part in &parts[..parts.len() - 1] {
            let key = (d, part.to_string());
            if !children.contains_key(&key) {
                let n = name(&mut strings, part);
                dirs.push([n, NONE, dirs[d][1], NONE]);
                dirs[d][1] = dirs.len() as u32 - 1;
                children.insert(key.clone(), dirs.len() - 1);
            }
            d = children[&key];
        }
        let n = name(&mut strings, parts[parts.len() - 1]);
        entries.push([n, dirs[d][3], *chunk as u32]);
        dirs[d][3] = entries.len() as u32 - 1;
    }
    let mut out = fstring_bytes(mount);
    out.extend((dirs.len() as i32).to_le_bytes());
    out.extend(dirs.iter().flatten().flat_map(|v| v.to_le_bytes()));
    out.extend((entries.len() as i32).to_le_bytes());
    out.extend(entries.iter().flatten().flat_map(|v| v.to_le_bytes()));
    out.extend((strings.len() as i32).to_le_bytes());
    for s in strings.keys() {
        out.extend(fstring_bytes(s));
    }
    out
}

/// Writes `base`.utoc/.ucas holding `packages` (chunk id → package bytes) and their package store entries.
pub fn write_container(
    base: &Path,
    name: &str,
    packages: &IndexMap<Vec<u8>, Vec<u8>>,
    store: &IndexMap<u64, StoreEntry>,
    paths: &HashMap<Vec<u8>, String>,
) -> Result<(), String> {
    let lower: Vec<u8> = name.to_lowercase().encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
    let container_id = cityhash64(&lower);
    let mut chunks: Vec<(Vec<u8>, Vec<u8>)> = packages.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    let mut cid = container_id.to_le_bytes().to_vec();
    cid.extend([0, 0, 0, CHUNK_CONTAINER_HEADER]);
    chunks.push((cid, container_header(container_id, store)));
    let ids: Vec<Vec<u8>> = chunks.iter().map(|c| c.0.clone()).collect();
    let (seeds, order, overflow) = perfect_hash(&ids);
    let chunks: Vec<&(Vec<u8>, Vec<u8>)> = order.iter().map(|i| &chunks[*i]).collect();
    let (mut ucas, mut offlens, mut blocks): (Vec<u8>, Vec<u8>, Vec<u8>) = (Vec::new(), Vec::new(), Vec::new());
    for (_, data) in &chunks {
        let first_block = (blocks.len() / 12) as u64;
        offlens.extend(&(first_block * BLOCK as u64).to_be_bytes()[3..]);
        offlens.extend(&(data.len() as u64).to_be_bytes()[3..]);
        let pieces: Vec<&[u8]> = if data.is_empty() { vec![&data[..]] } else { data.chunks(BLOCK).collect() };
        for piece in pieces {
            let pos = ucas.len() as u64;
            ucas.extend_from_slice(piece);
            ucas.resize(ucas.len().next_multiple_of(16), 0);
            blocks.extend(&pos.to_le_bytes()[..5]);
            blocks.extend(&(piece.len() as u32).to_le_bytes()[..3]);
            blocks.extend(&(piece.len() as u32).to_le_bytes()[..3]);
            blocks.push(0);
        }
    }
    let listed: Vec<(String, usize)> =
        chunks.iter().enumerate().filter_map(|(i, c)| paths.get(&c.0).map(|p| (p.clone(), i))).collect();
    let dir_index = directory_index("../../../", &listed);
    let mut header = vec![0u8; 144];
    header[..16].copy_from_slice(TOC_MAGIC);
    header[16] = TOC_VERSION;
    let words: [u32; 9] =
        [144, chunks.len() as u32, (blocks.len() / 12) as u32, 12, 0, 32, BLOCK as u32, dir_index.len() as u32, 1];
    for (k, v) in words.iter().enumerate() {
        header[20 + k * 4..24 + k * 4].copy_from_slice(&v.to_le_bytes());
    }
    header[56..64].copy_from_slice(&container_id.to_le_bytes());
    header[80] = 8; // Indexed (has a directory index)
    header[84..88].copy_from_slice(&(seeds.len() as u32).to_le_bytes());
    header[88..96].copy_from_slice(&u64::MAX.to_le_bytes());
    header[96..100].copy_from_slice(&(overflow.len() as u32).to_le_bytes());
    let mut toc = header;
    for c in &chunks {
        toc.extend(&c.0);
    }
    toc.extend(offlens);
    toc.extend(seeds.iter().flat_map(|s| s.to_le_bytes()));
    toc.extend(overflow.iter().flat_map(|s| s.to_le_bytes()));
    toc.extend(blocks);
    toc.extend(dir_index);
    toc.extend(vec![0u8; 33 * chunks.len()]);
    let text = base.to_string_lossy();
    if let Some(d) = base.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    std::fs::write(format!("{text}.ucas"), ucas).map_err(|e| e.to_string())?;
    std::fs::write(format!("{text}.utoc"), toc).map_err(|e| e.to_string())
}
