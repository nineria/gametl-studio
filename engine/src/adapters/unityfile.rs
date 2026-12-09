//! Unity's files, as UnityPy reads and writes them (gametl/adapters/unity/assets.py uses it): UnityFS bundles, serialized
//! files with their type trees, and the class layouts Unity leaves out of built games (`resources/unity_types.tpk`, the
//! same file UnityPy ships, from AssetRipper's Tpk, MIT). Written files are byte for byte what UnityPy writes.
//! Anything else (UnityWeb, encrypted bundles, very old files) is `Unsupported`: the Python engine reads such a game.
use indexmap::IndexMap;
use regex::Regex;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

/// This file can't be read here: the Python engine reads the game.
#[derive(Debug, Clone, PartialEq)]
pub struct Unsupported(pub String);

type Result<T> = std::result::Result<T, Unsupported>;

fn no<T>(why: impl Into<String>) -> Result<T> {
    Err(Unsupported(why.into()))
}

// ---------------------------------------------------------------------- bytes
struct R<'a> {
    d: &'a [u8],
    p: usize,
    big: bool,
}

impl<'a> R<'a> {
    fn new(d: &'a [u8], big: bool) -> R<'a> {
        R { d, p: 0, big }
    }

    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let s = self.d.get(self.p..self.p.checked_add(n)?)?;
        self.p += n;
        Some(s)
    }

    fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }

    fn u16(&mut self) -> Option<u16> {
        let b: [u8; 2] = self.take(2)?.try_into().ok()?;
        Some(if self.big { u16::from_be_bytes(b) } else { u16::from_le_bytes(b) })
    }

    fn u32(&mut self) -> Option<u32> {
        let b: [u8; 4] = self.take(4)?.try_into().ok()?;
        Some(if self.big { u32::from_be_bytes(b) } else { u32::from_le_bytes(b) })
    }

    fn u64(&mut self) -> Option<u64> {
        let b: [u8; 8] = self.take(8)?.try_into().ok()?;
        Some(if self.big { u64::from_be_bytes(b) } else { u64::from_le_bytes(b) })
    }

    fn i32(&mut self) -> Option<i32> {
        self.u32().map(|v| v as i32)
    }

    fn i64(&mut self) -> Option<i64> {
        self.u64().map(|v| v as i64)
    }

    fn align(&mut self, n: usize) {
        self.p = self.p.div_ceil(n) * n;
    }

    /// read_string_to_null: the text up to a zero byte (a text that isn't UTF-8 is the Python engine's).
    fn cstr(&mut self) -> Option<String> {
        let rest = self.d.get(self.p..)?;
        let n = rest.iter().position(|b| *b == 0)?;
        let s = String::from_utf8(rest[..n].to_vec()).ok()?;
        self.p += n + 1;
        Some(s)
    }
}

/// EndianBinaryWriter
#[derive(Default)]
struct W {
    b: Vec<u8>,
    big: bool,
}

impl W {
    fn new(big: bool) -> W {
        W { b: Vec::new(), big }
    }

    fn u16(&mut self, v: u16) {
        self.b.extend(if self.big { v.to_be_bytes() } else { v.to_le_bytes() });
    }

    fn u32(&mut self, v: u32) {
        self.b.extend(if self.big { v.to_be_bytes() } else { v.to_le_bytes() });
    }

    fn u64(&mut self, v: u64) {
        self.b.extend(if self.big { v.to_be_bytes() } else { v.to_le_bytes() });
    }

    fn i32(&mut self, v: i32) {
        self.u32(v as u32);
    }

    fn i64(&mut self, v: i64) {
        self.u64(v as u64);
    }

    fn cstr(&mut self, s: &str) {
        self.b.extend(s.as_bytes());
        self.b.push(0);
    }

    fn align(&mut self, n: usize) {
        self.b.resize(self.b.len().div_ceil(n) * n, 0);
    }
}

fn lz4_decompress(data: &[u8], size: usize) -> Result<Vec<u8>> {
    let mut out = vec![0u8; size];
    let n = unsafe {
        lz4_sys::LZ4_decompress_safe(data.as_ptr().cast(), out.as_mut_ptr().cast(), data.len() as i32, size as i32)
    };
    if n < 0 {
        return no("damaged LZ4 data");
    }
    out.truncate(n as usize);
    Ok(out)
}

/// lz4.block.compress(data, mode="high_compression", compression=9, store_size=False)
fn lz4_compress(data: &[u8]) -> Vec<u8> {
    let bound = unsafe { lz4_sys::LZ4_compressBound(data.len() as i32) };
    let mut out = vec![0u8; bound.max(0) as usize];
    let n =
        unsafe { lz4_sys::LZ4_compress_HC(data.as_ptr().cast(), out.as_mut_ptr().cast(), data.len() as i32, bound, 9) };
    out.truncate(n.max(0) as usize);
    out
}

/// Every chunk is packed on its own, so they can be packed side by side; the bytes are the same.
fn lz4_chunks(data: &[u8], size: usize) -> Vec<Vec<u8>> {
    let chunks: Vec<&[u8]> = data.chunks(size).collect();
    super::side_by_side(&chunks, super::cores(), |c| lz4_compress(c))
}

/// Raw LZMA1 with its five header bytes (props, dictionary size), as Unity keeps it.
fn lzma_decompress(data: &[u8], size: usize) -> Result<Vec<u8>> {
    let opts = lzma_rs::decompress::Options {
        unpacked_size: lzma_rs::decompress::UnpackedSize::UseProvided(Some(size as u64)),
        memlimit: None,
        allow_incomplete: false,
    };
    let mut out = Vec::with_capacity(size);
    let mut input = data;
    lzma_rs::lzma_decompress_with_options(&mut input, &mut out, &opts).map_err(|e| Unsupported(format!("{e:?}")))?;
    Ok(out)
}

fn decompress(data: &[u8], flags: u32, size: usize) -> Result<Vec<u8>> {
    match flags & 0x3F {
        0 => Ok(data.to_vec()),
        1 => lzma_decompress(data, size),
        2 | 3 => lz4_decompress(data, size),
        other => no(format!("compression {other}")),
    }
}

// ---------------------------------------------------------------------- Unity versions
static VERSION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)^(\d+)\.(\d+)\.(\d+)(.+?)?(\d+)?(.*)$").unwrap());

/// UnityVersion: (major, minor, build, type, type number).
#[derive(Clone, Copy, PartialEq, Debug)]
struct Version([u64; 5]);

impl Version {
    fn parse(s: &str) -> Option<Version> {
        let c = VERSION.captures(s)?;
        let n = |i: usize| c.get(i).and_then(|m| m.as_str().parse::<u64>().ok());
        let typ = match c.get(4).map(|m| m.as_str().to_lowercase()) {
            None => 3,
            Some(t) => match t.as_str() {
                "a" => 0,
                "b" => 1,
                "c" => 2,
                "f" => 3,
                "p" => 4,
                "x" => 5,
                _ => 255,
            },
        };
        Some(Version([n(1)?, n(2)?, n(3)?, typ, n(5).unwrap_or(0)]))
    }

    fn encoded(&self) -> u64 {
        let v = self.0;
        (v[0] << 48) | (v[1] << 32) | (v[2] << 16) | (v[3] << 8) | v[4]
    }

    fn before(&self, t: &[u64]) -> bool {
        self.0[..t.len()] < *t
    }

    fn from(&self, t: &[u64]) -> bool {
        self.0[..t.len()] >= *t
    }
}

// ---------------------------------------------------------------------- class layouts (.tpk)
struct TpkNode {
    typ: u16,
    name: u16,
    byte_size: i32,
    version: i16,
    meta: u32,
    subs: Vec<u16>,
}

struct Tpk {
    classes: HashMap<i32, Vec<(u64, Option<u16>, bool)>>,
    common: HashMap<u32, String>,
    common_offset: HashMap<String, u32>,
    nodes: Vec<TpkNode>,
    strings: Vec<String>,
}

const TPK: &[u8] = include_bytes!("../../resources/unity_types.tpk");

fn tpk() -> Result<&'static Tpk> {
    static CELL: OnceLock<std::result::Result<Tpk, String>> = OnceLock::new();
    CELL.get_or_init(|| parse_tpk().ok_or_else(|| "the class layouts can't be read".to_string()))
        .as_ref()
        .map_err(|e| Unsupported(e.clone()))
}

fn parse_tpk() -> Option<Tpk> {
    let mut h = R::new(TPK, false);
    if h.u32()? != 0x2A4B5054 {
        return None;
    }
    let (version, compression) = (h.u8()?, h.u8()?);
    h.take(2);
    h.take(4);
    let (csize, usize_) = (h.u32()? as usize, h.u32()? as usize);
    if compression != 2 {
        return None;
    }
    let blob = lzma_decompress(h.take(csize)?, usize_).ok()?;
    let mut r = R::new(&blob, false);
    r.take(8);
    let n = r.i32()? as usize;
    r.take(8 * n);
    let mut classes = HashMap::new();
    for _ in 0..r.i32()? {
        let id = r.i32()?;
        let mut list = Vec::new();
        for _ in 0..r.i32()? {
            let ver = r.u64()?;
            if r.u8()? == 0 {
                list.push((ver, None, false));
                continue;
            }
            r.take(4); // name, base
            let flags = r.u8()?;
            if flags & 64 != 0 {
                r.take(2);
            }
            let release = if flags & 128 != 0 { Some(r.u16()?) } else { None };
            list.push((ver, release, true));
        }
        classes.insert(id, list);
    }
    let mut versions: Vec<(u64, Vec<(u16, u16)>)> = Vec::new();
    if version == 2 {
        for _ in 0..r.i32()? {
            let ver = r.u64()?;
            let count = r.i32()? as usize;
            let mut e = Vec::with_capacity(count);
            for _ in 0..count {
                e.push((r.u16()?, r.u16()?));
            }
            versions.push((ver, e));
        }
    } else {
        return None;
    }
    let mut nodes = Vec::new();
    for _ in 0..r.i32()? {
        let (typ, name, byte_size, ver, _flags, meta) =
            (r.u16()?, r.u16()?, r.i32()?, r.u16()? as i16, r.u8()?, r.u32()?);
        let count = r.u16()? as usize;
        let mut subs = Vec::with_capacity(count);
        for _ in 0..count {
            subs.push(r.u16()?);
        }
        nodes.push(TpkNode { typ, name, byte_size, version: ver, meta, subs });
    }
    let mut strings = Vec::new();
    for _ in 0..r.i32()? {
        let (mut len, mut shift) = (0usize, 0);
        loop {
            let b = r.u8()?;
            len |= ((b & 0x7F) as usize) << shift;
            shift += 7;
            if b & 0x80 == 0 {
                break;
            }
        }
        strings.push(String::from_utf8(r.take(len)?.to_vec()).ok()?);
    }
    // BuildMap(None): the latest version's list
    let latest = versions.iter().map(|v| v.0).max()?;
    let mut entries = None;
    for (ver, e) in &versions {
        if latest >= *ver {
            entries = Some(e);
        } else {
            break;
        }
    }
    let mut common = HashMap::new();
    let mut common_offset = HashMap::new();
    for (offset, index) in entries? {
        let s = strings.get(*index as usize)?.clone();
        common.insert(*offset as u32, s.clone());
        common_offset.insert(s, *offset as u32);
    }
    Some(Tpk { classes, common, common_offset, nodes, strings })
}

fn class_tree(class_id: i32, version: Version) -> std::result::Result<Arc<Tree>, String> {
    type Cache = Mutex<HashMap<(i32, u64), Arc<Tree>>>;
    static CACHE: LazyLock<Cache> = LazyLock::new(|| Mutex::new(HashMap::new()));
    let key = (class_id, version.encoded());
    if let Some(t) = CACHE.lock().unwrap().get(&key) {
        return Ok(t.clone());
    }
    let tpk = tpk().map_err(|e| e.0)?;
    let list = tpk.classes.get(&class_id).ok_or_else(|| class_id.to_string())?;
    let mut found = None;
    for (ver, release, has) in list {
        if key.1 >= *ver {
            found = if *has { Some(*release) } else { None };
        } else {
            break;
        }
    }
    let root = found.flatten().ok_or("Could not find class info")?;
    let mut flat = Vec::new();
    let mut stack = vec![(root, 0)];
    while let Some((id, level)) = stack.pop() {
        let n = &tpk.nodes[id as usize];
        flat.push(NodeData {
            level,
            typ: tpk.strings[n.typ as usize].clone(),
            name: tpk.strings[n.name as usize].clone(),
            byte_size: n.byte_size,
            version: n.version,
            type_flags: 0,
            index: flat.len() as i32,
            meta: n.meta as i32,
            ref_hash: 0,
            children: Vec::new(),
        });
        for s in n.subs.iter().rev() {
            stack.push((*s, level + 1));
        }
    }
    let tree = Arc::new(Tree::from_flat(flat));
    CACHE.lock().unwrap().insert(key, tree.clone());
    Ok(tree)
}

// ---------------------------------------------------------------------- type trees
pub struct NodeData {
    level: i32,
    typ: String,
    name: String,
    byte_size: i32,
    version: i16,
    type_flags: u8,
    index: i32,
    meta: i32,
    ref_hash: u64,
    children: Vec<usize>,
}

/// A TypeTreeNode: all nodes in one list, the root first.
pub struct Tree {
    nodes: Vec<NodeData>,
    root: usize,
}

impl Tree {
    /// TypeTreeNode.parse_blob's way of hanging nodes under their parents by level.
    fn from_flat(mut nodes: Vec<NodeData>) -> Tree {
        const FAKE: usize = usize::MAX;
        let mut stack = vec![FAKE];
        let (mut parent, mut prev, mut roots) = (FAKE, FAKE, Vec::new());
        let level = |nodes: &Vec<NodeData>, i: usize| if i == FAKE { -1 } else { nodes[i].level };
        for i in 0..nodes.len() {
            let l = nodes[i].level;
            if l > level(&nodes, prev) {
                stack.push(parent);
                parent = prev;
            } else if l < level(&nodes, prev) {
                while l <= level(&nodes, parent) {
                    parent = stack.pop().unwrap_or(FAKE);
                }
            }
            if parent == FAKE {
                roots.push(i);
            } else {
                nodes[parent].children.push(i);
            }
            prev = i;
        }
        Tree { nodes, root: roots.first().copied().unwrap_or(0) }
    }

    fn parse_blob(r: &mut R, version: u32) -> Option<Tree> {
        if version >= 23 && (r.take(4)? != b"mhtt" || r.i32()? as u32 != version) {
            return None;
        }
        let (count, sbuf) = (r.i32()? as usize, r.i32()? as usize);
        let size = if version >= 19 { 32 } else { 24 };
        let table = r.take(size * count)?;
        let strings = r.take(sbuf)?;
        let common = &tpk().ok()?.common;
        let text = |v: u32| -> Option<String> {
            if v & 0x8000_0000 == 0 {
                let mut s = R::new(strings, false);
                s.p = v as usize;
                return s.cstr();
            }
            let o = v & 0x7FFF_FFFF;
            Some(common.get(&o).cloned().unwrap_or_else(|| o.to_string()))
        };
        let mut t = R::new(table, r.big);
        let mut nodes = Vec::with_capacity(count);
        for _ in 0..count {
            let ver = t.u16()? as i16;
            let (level, flags) = (t.u8()? as i32, t.u8()?);
            let (ts, ns) = (t.u32()?, t.u32()?);
            let (byte_size, index, meta) = (t.i32()?, t.i32()?, t.i32()?);
            let ref_hash = if version >= 19 { t.u64()? } else { 0 };
            nodes.push(NodeData {
                level,
                typ: text(ts)?,
                name: text(ns)?,
                byte_size,
                version: ver,
                type_flags: flags,
                index,
                meta,
                ref_hash,
                children: Vec::new(),
            });
        }
        if nodes.is_empty() {
            return None;
        }
        Some(Tree::from_flat(nodes))
    }

    fn dump_blob(&self, w: &mut W, version: u32) -> Result<()> {
        let tpk = tpk()?;
        let mut node_w = W::new(w.big);
        let mut strings: Vec<u8> = Vec::new();
        let mut offsets: HashMap<&str, u32> = HashMap::new();
        let mut stack = vec![self.root];
        let mut count = 0;
        while let Some(i) = stack.pop() {
            let n = &self.nodes[i];
            let put = |s: &'_ str, strings: &mut Vec<u8>, offsets: &mut HashMap<&str, u32>| -> u32 {
                if let Some(o) = offsets.get(s) {
                    return *o;
                }
                match tpk.common_offset.get(s).filter(|o| **o != 0) {
                    Some(c) => *c | 0x8000_0000,
                    None => {
                        let at = strings.len() as u32;
                        strings.extend(s.as_bytes());
                        strings.push(0);
                        at
                    }
                }
            };
            let ts = put(&n.typ, &mut strings, &mut offsets);
            offsets.insert(&n.typ, ts);
            let ns = put(&n.name, &mut strings, &mut offsets);
            offsets.insert(&n.name, ns);
            node_w.u16(n.version as u16);
            node_w.b.push(n.level as u8);
            node_w.b.push(n.type_flags);
            node_w.u32(ts);
            node_w.u32(ns);
            node_w.i32(n.byte_size);
            node_w.i32(n.index);
            node_w.i32(n.meta);
            if version >= 19 {
                node_w.u64(n.ref_hash);
            }
            count += 1;
            stack.extend(n.children.iter().rev());
        }
        if version >= 23 {
            w.b.extend(b"mhtt");
            w.u32(version);
        }
        w.i32(count);
        w.i32(strings.len() as i32);
        w.b.extend(node_w.b);
        w.b.extend(strings);
        Ok(())
    }
}

const ALIGN: i32 = 0x4000;

/// A value read through a type tree.
#[derive(Clone, Debug, PartialEq)]
pub enum V {
    Int(i64),
    UInt(u64),
    F32(u32),
    F64(u64),
    Bool(bool),
    /// a string's bytes (usually UTF-8)
    Str(Vec<u8>),
    /// a byte array: not text
    Bytes(Vec<u8>),
    List(Vec<V>),
    /// a pair: not walked for text
    Pair(Box<(V, V)>),
    Dict(IndexMap<String, V>),
}

impl V {
    pub fn get(&self, k: &str) -> Option<&V> {
        match self {
            V::Dict(d) => d.get(k),
            _ => None,
        }
    }

    pub fn int(&self) -> Option<i64> {
        match self {
            V::Int(i) => Some(*i),
            V::UInt(u) => Some(*u as i64),
            V::Bool(b) => Some(*b as i64),
            _ => None,
        }
    }

    pub fn text(&self) -> Option<&str> {
        match self {
            V::Str(s) => std::str::from_utf8(s).ok(),
            _ => None,
        }
    }
}

struct TreeRead<'a> {
    t: &'a Tree,
    file: &'a SerializedFile,
}

impl TreeRead<'_> {
    fn value(&self, i: usize, r: &mut R, registry: bool) -> std::result::Result<V, String> {
        let short = || "unexpected end of the object".to_string();
        let n = &self.t.nodes[i];
        let mut align = n.meta & ALIGN != 0;
        let value = match n.typ.as_str() {
            "SInt8" => V::Int(r.u8().ok_or_else(short)? as i8 as i64),
            "UInt8" | "char" => V::UInt(r.u8().ok_or_else(short)? as u64),
            "short" | "SInt16" => V::Int(r.u16().ok_or_else(short)? as i16 as i64),
            "unsigned short" | "UInt16" => V::UInt(r.u16().ok_or_else(short)? as u64),
            "int" | "SInt32" => V::Int(r.i32().ok_or_else(short)? as i64),
            "unsigned int" | "UInt32" | "Type*" => V::UInt(r.u32().ok_or_else(short)? as u64),
            "long long" | "SInt64" => V::Int(r.i64().ok_or_else(short)?),
            "unsigned long long" | "UInt64" | "FileSize" => V::UInt(r.u64().ok_or_else(short)?),
            "float" => V::F32(r.u32().ok_or_else(short)?),
            "double" => V::F64(r.u64().ok_or_else(short)?),
            "bool" => V::Bool(r.u8().ok_or_else(short)? != 0),
            "string" => {
                let len = r.i32().ok_or_else(short)?;
                if len > 0 && len as usize <= r.d.len() - r.p.min(r.d.len()) {
                    let s = r.take(len as usize).ok_or_else(short)?.to_vec();
                    r.align(4);
                    V::Str(s)
                } else {
                    V::Str(Vec::new())
                }
            }
            "TypelessData" => {
                let len = r.i32().ok_or_else(short)?;
                let len = usize::try_from(len).map_err(|_| "Negative length read from TypeTree".to_string())?;
                V::Bytes(r.take(len).ok_or_else(short)?.to_vec())
            }
            "pair" => {
                let a = self.value(n.children[0], r, registry)?;
                let b = self.value(n.children[1], r, registry)?;
                V::Pair(Box::new((a, b)))
            }
            "ReferencedObject" => {
                let mut d = IndexMap::new();
                for c in &n.children {
                    let child = &self.t.nodes[*c];
                    if child.typ == "ReferencedObjectData" {
                        let Some(tree) = self.ref_type(&V::Dict(d.clone()))? else { continue };
                        let sub = TreeRead { t: &tree, file: self.file };
                        d.insert(child.name.clone(), sub.value(tree.root, r, registry)?);
                    } else {
                        d.insert(child.name.clone(), self.value(*c, r, registry)?);
                    }
                }
                V::Dict(d)
            }
            _ if n.children.first().is_some_and(|c| self.t.nodes[*c].typ == "Array") => {
                let array = &self.t.nodes[n.children[0]];
                if array.meta & ALIGN != 0 {
                    align = true;
                }
                let len = r.i32().ok_or_else(short)?;
                let len = usize::try_from(len).map_err(|_| "Negative length read from TypeTree".to_string())?;
                let sub = *array.children.get(1).ok_or("an array without an element type")?;
                let st = &self.t.nodes[sub];
                if matches!(st.typ.as_str(), "UInt8" | "char" | "SInt8") && st.meta & ALIGN == 0 {
                    V::Bytes(r.take(len).ok_or_else(short)?.to_vec())
                } else {
                    let mut list = Vec::new();
                    for _ in 0..len {
                        list.push(self.value(sub, r, registry)?);
                    }
                    V::List(list)
                }
            }
            _ => {
                let mut reg = registry;
                let mut d = IndexMap::new();
                for c in &n.children {
                    let child = &self.t.nodes[*c];
                    if child.typ == "ManagedReferencesRegistry" {
                        if reg {
                            continue;
                        }
                        reg = true;
                    }
                    d.insert(child.name.clone(), self.value(*c, r, reg)?);
                }
                V::Dict(d)
            }
        };
        if align {
            r.align(4);
        }
        Ok(value)
    }

    /// get_ref_type_node: the tree of a referenced object's class.
    fn ref_type(&self, item: &V) -> std::result::Result<Option<Arc<Tree>>, String> {
        let typ = item.get("type").ok_or("a referenced object without a type")?;
        let field = |k: &str| typ.get(k).and_then(V::text).unwrap_or("").to_string();
        let (cls, ns, asm) = (field("class"), field("ns"), field("asm"));
        if cls.is_empty() {
            return Ok(None);
        }
        for t in &self.file.ref_types {
            if t.class_name.as_deref() == Some(&cls)
                && t.namespace.as_deref() == Some(&ns)
                && t.assembly.as_deref() == Some(&asm)
            {
                return Ok(t.node.clone());
            }
        }
        Err(format!("Referenced type not found: {cls} {ns} {asm}"))
    }

    fn write(&self, value: &V, i: usize, w: &mut W, registry: bool) -> std::result::Result<(), String> {
        let n = &self.t.nodes[i];
        let mut align = n.meta & ALIGN != 0;
        let bad = || format!("the value of {} doesn't fit its type", n.name);
        match (n.typ.as_str(), value) {
            ("SInt8" | "UInt8" | "char", V::Int(_) | V::UInt(_)) => w.b.push(value.int().ok_or_else(bad)? as u8),
            ("short" | "SInt16" | "unsigned short" | "UInt16", V::Int(_) | V::UInt(_)) => {
                w.u16(value.int().ok_or_else(bad)? as u16)
            }
            ("int" | "SInt32" | "unsigned int" | "UInt32" | "Type*", V::Int(_) | V::UInt(_)) => {
                w.u32(value.int().ok_or_else(bad)? as u32)
            }
            ("long long" | "SInt64" | "unsigned long long" | "UInt64" | "FileSize", V::Int(_) | V::UInt(_)) => {
                w.u64(value.int().ok_or_else(bad)? as u64)
            }
            ("float", V::F32(b)) => w.u32(*b),
            ("double", V::F64(b)) => w.u64(*b),
            ("bool", V::Bool(b)) => w.b.push(*b as u8),
            ("string", V::Str(s)) => {
                w.i32(s.len() as i32);
                w.b.extend(s);
                w.align(4);
            }
            ("TypelessData", V::Bytes(s)) => {
                w.i32(s.len() as i32);
                w.b.extend(s);
            }
            ("pair", V::Pair(p)) => {
                self.write(&p.0, n.children[0], w, registry)?;
                self.write(&p.1, n.children[1], w, registry)?;
            }
            ("ReferencedObject", V::Dict(d)) => {
                for c in &n.children {
                    let child = &self.t.nodes[*c];
                    let v = d.get(&child.name);
                    if child.typ == "ReferencedObjectData" {
                        let tree = self.ref_type(value)?.ok_or("a referenced object without a class")?;
                        let sub = TreeRead { t: &tree, file: self.file };
                        sub.write(v.ok_or_else(bad)?, tree.root, w, registry)?;
                    } else {
                        self.write(v.ok_or_else(bad)?, *c, w, registry)?;
                    }
                }
            }
            (_, V::Bytes(s)) if n.children.first().is_some_and(|c| self.t.nodes[*c].typ == "Array") => {
                if self.t.nodes[n.children[0]].meta & ALIGN != 0 {
                    align = true;
                }
                w.i32(s.len() as i32);
                w.b.extend(s);
            }
            (_, V::List(list)) if n.children.first().is_some_and(|c| self.t.nodes[*c].typ == "Array") => {
                let array = &self.t.nodes[n.children[0]];
                if array.meta & ALIGN != 0 {
                    align = true;
                }
                w.i32(list.len() as i32);
                for v in list {
                    self.write(v, array.children[1], w, registry)?;
                }
            }
            (_, V::Dict(d)) => {
                let mut reg = registry;
                for c in &n.children {
                    let child = &self.t.nodes[*c];
                    if child.typ == "ManagedReferencesRegistry" {
                        if reg {
                            continue;
                        }
                        reg = true;
                    }
                    self.write(d.get(&child.name).ok_or_else(|| crate::pystr::repr(&child.name))?, *c, w, reg)?;
                }
            }
            _ => return Err(bad()),
        }
        if align {
            w.align(4);
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------- serialized files
pub struct SType {
    pub class_id: i32,
    stripped: bool,
    script_type_index: i16,
    pub script_id: Option<Vec<u8>>,
    old_hash: Option<Vec<u8>>,
    /// the object layout, when the file kept it
    pub node: Option<Arc<Tree>>,
    class_name: Option<String>,
    namespace: Option<String>,
    assembly: Option<String>,
    dependencies: Vec<i32>,
    content_hash: Option<Vec<u8>>,
}

pub struct Obj {
    pub path_id: i64,
    pub byte_start: usize,
    pub byte_size: usize,
    type_id: i32,
    pub stype: Option<usize>,
    pub class_id: i32,
    is_destroyed: u16,
    is_stripped: u8,
}

pub struct External {
    pub path: String,
    temp: String,
    guid: Vec<u8>,
    typ: i32,
}

struct ScriptRef {
    file: i32,
    id: i64,
}

pub struct SerializedFile {
    pub name: String,
    bytes: Arc<Vec<u8>>,
    start: usize,
    len: usize,
    format: u32,
    big: bool,
    reserved: [u8; 3],
    unknown: i64,
    unity_version: String,
    version: Version,
    platform: i32,
    type_trees: bool,
    pub types: Vec<SType>,
    big_id: i32,
    pub objects: IndexMap<i64, Obj>,
    scripts: Vec<ScriptRef>,
    pub externals: Vec<External>,
    ref_types: Vec<SType>,
    user_info: String,
}

const CLASS_ASSET_BUNDLE: i32 = 142;

impl SerializedFile {
    /// Crunched textures of Unity 2017.3 and later use Unity's own crunch variant.
    pub fn unity_crunch(&self) -> bool {
        self.version.from(&[2017, 3])
    }

    /// BuildTarget: consoles keep texture bytes swapped or laid out in tiles (XBOX360, Switch).
    pub fn platform(&self) -> i32 {
        self.platform
    }

    fn parse(
        bytes: Arc<Vec<u8>>,
        start: usize,
        len: usize,
        name: &str,
        parent_engine: Option<&str>,
    ) -> Result<SerializedFile> {
        let view = bytes.get(start..start + len).ok_or_else(|| Unsupported("cut short".into()))?.to_vec();
        Self::read(&view, bytes.clone(), start, len, name, parent_engine)
            .ok_or_else(|| Unsupported(format!("{name} can't be read")))?
    }

    fn read(
        view: &[u8],
        bytes: Arc<Vec<u8>>,
        start: usize,
        len: usize,
        name: &str,
        engine: Option<&str>,
    ) -> Option<Result<SerializedFile>> {
        let mut r = R::new(view, true);
        let (_meta, _size, format, mut data_offset) = (r.u32()?, r.u32()?, r.u32()?, r.u32()? as u64);
        if format < 12 && format != 10 {
            return Some(no(format!("{name}: an old file format ({format})")));
        }
        let big = r.u8()? != 0;
        let reserved: [u8; 3] = r.take(3)?.try_into().ok()?;
        let mut unknown = 0;
        if format >= 22 {
            r.u32()?;
            r.i64()?;
            data_offset = r.i64()? as u64;
            unknown = r.i64()?;
        }
        r.big = big;
        let unity_version = r.cstr()?;
        let vs: &str = if unity_version.is_empty() || unity_version == "0.0.0" {
            match engine {
                Some(e) if !e.is_empty() && e != "0.0.0" => e,
                _ => return Some(no(format!("{name}: no Unity version"))),
            }
        } else {
            &unity_version
        };
        let version = match Version::parse(vs) {
            Some(v) => v,
            None => return Some(no(format!("{name}: odd Unity version {vs}"))),
        };
        let platform = r.i32()?;
        let type_trees = if format >= 13 { r.u8()? != 0 } else { true };
        let mut types = Vec::new();
        for _ in 0..r.i32()? {
            types.push(read_type(&mut r, format, type_trees, false)?);
        }
        let big_id = if format < 14 { r.i32()? } else { 0 };
        let mut objects = IndexMap::new();
        for _ in 0..r.i32()? {
            let path_id = if big_id != 0 {
                r.i64()?
            } else if format < 14 {
                r.i32()? as i64
            } else {
                r.align(4);
                r.i64()?
            };
            let byte_start = if format >= 22 { r.i64()? as u64 } else { r.u32()? as u64 } + data_offset;
            let byte_size = r.u32()? as usize;
            let type_id = r.i32()?;
            let (stype, class_id) = if format < 16 {
                let c = r.u16()? as i32;
                (types.iter().position(|t: &SType| t.class_id == type_id), c)
            } else {
                let t = usize::try_from(type_id).ok()?;
                (Some(t), types.get(t)?.class_id)
            };
            let is_destroyed = if format < 11 { r.u16()? } else { 0 };
            if (11..17).contains(&format) {
                let idx = r.u16()? as i16;
                if let Some(t) = stype {
                    types[t].script_type_index = idx;
                }
            }
            let is_stripped = if format == 15 || format == 16 { r.u8()? } else { 0 };
            objects.insert(
                path_id,
                Obj {
                    path_id,
                    byte_start: byte_start as usize,
                    byte_size,
                    type_id,
                    stype,
                    class_id,
                    is_destroyed,
                    is_stripped,
                },
            );
        }
        let mut scripts = Vec::new();
        for _ in 0..r.i32()? {
            let file = r.i32()?;
            let id = if format < 14 {
                r.i32()? as i64
            } else {
                r.align(4);
                r.i64()?
            };
            scripts.push(ScriptRef { file, id });
        }
        let mut externals = Vec::new();
        for _ in 0..r.i32()? {
            let temp = r.cstr()?;
            let guid = r.take(16)?.to_vec();
            let typ = r.i32()?;
            externals.push(External { path: r.cstr()?, temp, guid, typ });
        }
        let mut ref_types = Vec::new();
        if format >= 20 {
            for _ in 0..r.i32()? {
                ref_types.push(read_type(&mut r, format, type_trees, true)?);
            }
        }
        let user_info = r.cstr()?;
        let file = SerializedFile {
            name: name.rsplit(['/', '\\']).next().unwrap_or(name).to_string(),
            bytes,
            start,
            len,
            format,
            big,
            reserved,
            unknown,
            unity_version,
            version,
            platform,
            type_trees,
            types,
            big_id,
            objects,
            scripts,
            externals,
            ref_types,
            user_info,
        };
        // UnityPy reads the file's AssetBundle object when loading it: a failure there is a file it can't load
        if let Some(o) = file.objects.values().find(|o| o.class_id == CLASS_ASSET_BUNDLE)
            && let Err(e) = file.read_tree(o, None, true)
        {
            return Some(no(format!("{name}: its AssetBundle object: {e}")));
        }
        Some(Ok(file))
    }

    /// The bytes of an object (ObjectReader.get_raw_data).
    pub fn raw(&self, o: &Obj) -> &[u8] {
        let view = &self.bytes[self.start..self.start + self.len];
        &view[o.byte_start.min(view.len())..(o.byte_start + o.byte_size).min(view.len())]
    }

    pub fn stype(&self, o: &Obj) -> Option<&SType> {
        o.stype.and_then(|t| self.types.get(t))
    }

    /// _script_key: the script id as hex.
    pub fn script_key(&self, o: &Obj) -> Option<String> {
        let id = self.stype(o)?.script_id.as_ref()?;
        if id.is_empty() {
            return None;
        }
        Some(crate::store::hex(id))
    }

    /// read_typetree: through the given layout, the one the file kept, or Unity's for this class and version.
    pub fn read_tree(&self, o: &Obj, nodes: Option<&Arc<Tree>>, check: bool) -> std::result::Result<V, String> {
        let tree = self.tree_of(o, nodes)?;
        let raw = self.raw(o);
        if raw.len() != o.byte_size {
            return Err("unexpected end of the file".into());
        }
        let mut r = R::new(raw, self.big);
        let v = TreeRead { t: &tree, file: self }.value(tree.root, &mut r, false)?;
        if check && r.p != o.byte_size {
            return Err(format!("Expected to read {} bytes, but only read {} bytes", o.byte_size, r.p));
        }
        Ok(v)
    }

    fn tree_of(&self, o: &Obj, nodes: Option<&Arc<Tree>>) -> std::result::Result<Arc<Tree>, String> {
        if let Some(n) = nodes {
            return Ok(n.clone());
        }
        if let Some(n) = self.stype(o).and_then(|t| t.node.clone()) {
            return Ok(n);
        }
        class_tree(o.class_id, self.version)
    }

    /// save_typetree: the object's bytes for a changed tree.
    pub fn write_tree(&self, o: &Obj, value: &V, nodes: Option<&Arc<Tree>>) -> std::result::Result<Vec<u8>, String> {
        let tree = self.tree_of(o, nodes)?;
        let mut w = W::new(self.big);
        TreeRead { t: &tree, file: self }.write(value, tree.root, &mut w, false)?;
        Ok(w.b)
    }

    /// SerializedFile.save, with some objects' bytes replaced.
    pub fn save(&self, new: &HashMap<i64, Vec<u8>>) -> Result<Vec<u8>> {
        let (mut meta, mut data) = (W::new(self.big), W::new(self.big));
        meta.cstr(&self.unity_version);
        meta.i32(self.platform);
        if self.format >= 13 {
            meta.b.push(self.type_trees as u8);
        }
        meta.i32(self.types.len() as i32);
        for t in &self.types {
            self.write_type(t, &mut meta, false)?;
        }
        if self.format < 14 {
            meta.i32(self.big_id);
        }
        meta.i32(self.objects.len() as i32);
        let mut sorted: Vec<&Obj> = self.objects.values().collect();
        sorted.sort_by_key(|o| o.path_id);
        for o in sorted {
            if self.big_id != 0 {
                meta.i64(o.path_id);
            } else if self.format < 14 {
                meta.i32(o.path_id as i32);
            } else {
                meta.align(4);
                meta.i64(o.path_id);
            }
            let bytes: &[u8] = new.get(&o.path_id).map_or_else(|| self.raw(o), Vec::as_slice);
            if self.format >= 22 {
                meta.i64(data.b.len() as i64);
            } else {
                meta.u32(data.b.len() as u32);
            }
            meta.u32(bytes.len() as u32);
            data.b.extend_from_slice(bytes);
            meta.i32(o.type_id);
            if self.format < 16 {
                meta.u16(o.class_id as u16);
            }
            if self.format < 11 {
                meta.u16(o.is_destroyed);
            }
            if (11..17).contains(&self.format) {
                let Some(t) = self.stype(o) else { return no("an object without a type") };
                meta.u16(t.script_type_index as u16);
            }
            if self.format == 15 || self.format == 16 {
                meta.b.push(o.is_stripped);
            }
            data.align(8);
        }
        meta.i32(self.scripts.len() as i32);
        for s in &self.scripts {
            meta.i32(s.file);
            if self.format < 14 {
                meta.i32(s.id as i32);
            } else {
                meta.align(4);
                meta.i64(s.id);
            }
        }
        meta.i32(self.externals.len() as i32);
        for e in &self.externals {
            meta.cstr(&e.temp);
            meta.b.extend(&e.guid);
            meta.i32(e.typ);
            meta.cstr(&e.path);
        }
        if self.format >= 20 {
            meta.i32(self.ref_types.len() as i32);
            for t in &self.ref_types {
                self.write_type(t, &mut meta, true)?;
            }
        }
        meta.cstr(&self.user_info);
        let mut w = W::new(true);
        let header_size = 16 + if self.format < 22 { 4 } else { 4 + 28 };
        let data_offset = (header_size + meta.b.len()).div_ceil(16) * 16;
        let file_size = data_offset + data.b.len();
        if self.format < 22 {
            w.u32(meta.b.len() as u32);
            w.u32(file_size as u32);
            w.u32(self.format);
            w.u32(data_offset as u32);
            w.b.push(self.big as u8);
            w.b.extend(self.reserved);
        } else {
            w.u32(0);
            w.u32(0);
            w.u32(self.format);
            w.u32(0);
            w.b.push(self.big as u8);
            w.b.extend(self.reserved);
            w.u32(meta.b.len() as u32);
            w.i64(file_size as i64);
            w.i64(data_offset as i64);
            w.i64(self.unknown);
        }
        w.b.extend(&meta.b);
        w.align(16);
        w.b.extend(&data.b);
        Ok(w.b)
    }

    fn write_type(&self, t: &SType, w: &mut W, is_ref: bool) -> Result<()> {
        let f = self.format;
        w.i32(t.class_id);
        if f >= 16 {
            w.b.push(t.stripped as u8);
        }
        if f >= 17 {
            w.u16(t.script_type_index as u16);
        }
        if f >= 13 {
            if (is_ref && t.script_type_index >= 0) || (f < 16 && t.class_id < 0) || (f >= 16 && t.class_id == 114) {
                let Some(id) = &t.script_id else { return no("a script type without its id") };
                w.b.extend(id);
            }
            let Some(h) = &t.old_hash else { return no("a type without its hash") };
            w.b.extend(h);
        }
        if self.type_trees {
            let Some(node) = &t.node else { return no("a type without its layout") };
            if f >= 23 {
                let Some(h) = &t.content_hash else { return no("a type without its hash") };
                w.b.extend(h);
                let mut blob = W::new(w.big);
                node.dump_blob(&mut blob, f)?;
                w.i32(blob.b.len() as i32);
                w.b.extend(blob.b);
            } else {
                node.dump_blob(w, f)?;
            }
            if f >= 21 {
                if is_ref {
                    for s in [&t.class_name, &t.namespace, &t.assembly] {
                        let Some(s) = s else { return no("a reference type without its name") };
                        w.cstr(s);
                    }
                } else {
                    w.i32(t.dependencies.len() as i32);
                    for d in &t.dependencies {
                        w.i32(*d);
                    }
                }
            }
        }
        Ok(())
    }
}

fn read_type(r: &mut R, f: u32, type_trees: bool, is_ref: bool) -> Option<SType> {
    let class_id = r.i32()?;
    let stripped = if f >= 16 { r.u8()? != 0 } else { false };
    let script_type_index = if f >= 17 { r.u16()? as i16 } else { -1 };
    let (mut script_id, mut old_hash) = (None, None);
    if f >= 13 {
        if (is_ref && script_type_index >= 0) || (f < 16 && class_id < 0) || (f >= 16 && class_id == 114) {
            script_id = Some(r.take(16)?.to_vec());
        }
        old_hash = Some(r.take(16)?.to_vec());
    }
    let mut t = SType {
        class_id,
        stripped,
        script_type_index,
        script_id,
        old_hash,
        node: None,
        class_name: None,
        namespace: None,
        assembly: None,
        dependencies: Vec::new(),
        content_hash: None,
    };
    if type_trees {
        let mut size = 1;
        if f >= 23 {
            t.content_hash = Some(r.take(16)?.to_vec());
            size = r.i32()?;
        }
        if size != 0 {
            t.node = Some(Arc::new(Tree::parse_blob(r, f)?));
        }
        if f >= 21 {
            if is_ref {
                t.class_name = Some(r.cstr()?);
                t.namespace = Some(r.cstr()?);
                t.assembly = Some(r.cstr()?);
            } else {
                for _ in 0..r.i32()? {
                    t.dependencies.push(r.i32()?);
                }
            }
        }
    }
    Some(t)
}

// ---------------------------------------------------------------------- bundles and the file kinds
enum Kind {
    Resource,
    Assets,
    Bundle,
}

/// ImportHelper.check_file_type. WebGL data files and zip files are left out: they belong to web and phone builds, never
/// to a game for Windows or Mac.
fn file_kind(d: &[u8]) -> Result<Kind> {
    if d.len() < 20 {
        return Ok(Kind::Resource);
    }
    let sig_end = d[..20].iter().position(|b| *b == 0).unwrap_or(20);
    let sig = &d[..sig_end];
    if sig == b"UnityFS" || sig == b"UnityWeb" || sig == b"UnityRaw" || sig == [0xfa; 8] {
        return Ok(Kind::Bundle);
    }
    if sig.starts_with(b"UnityWebData") || sig.starts_with(b"TuanjieWebData") || sig == b"PK\x03\x04" {
        return no("a web or zip file");
    }
    if d.len() < 128 {
        return Ok(Kind::Resource);
    }
    if d[..2] == [0x1f, 0x8b] || &d[0x20..0x26] == b"brotli" {
        return no("a compressed web file");
    }
    let be = |at: usize| u32::from_be_bytes(d[at..at + 4].try_into().unwrap()) as u64;
    let (mut meta, mut size, version, mut data) = (be(0), be(4), be(8), be(12));
    if version >= 22 {
        meta = be(20);
        let long = |at: usize| u64::from_be_bytes(d[at..at + 8].try_into().unwrap());
        size = long(24);
        data = long(32);
    }
    let n = d.len() as u64;
    if version > 100 || size > n || meta > n || data > n || size < meta || size < data {
        return Ok(Kind::Resource);
    }
    Ok(Kind::Assets)
}

const NOT_ASSETS: &[&str] = &[".resS", ".resource", ".config", ".xml", ".dat"];

pub enum Content {
    Raw(usize, usize),
    Assets(Arc<SerializedFile>),
}

pub struct Entry {
    pub name: String,
    flags: u32,
    pub content: Content,
}

pub struct Bundle {
    signature: String,
    format: u32,
    player: String,
    engine: String,
    aligned: bool,
    /// the decompressed blocks
    blocks: Arc<Vec<u8>>,
    pub entries: Vec<Entry>,
}

impl Bundle {
    fn parse(d: &[u8]) -> Result<Bundle> {
        Self::read(d).ok_or_else(|| Unsupported("a bundle can't be read".into()))?
    }

    fn read(d: &[u8]) -> Option<Result<Bundle>> {
        let mut r = R::new(d, true);
        let signature = r.cstr()?;
        let format = r.u32()?;
        let player = r.cstr()?;
        let engine = r.cstr()?;
        // UnityWeb (LZMA) and UnityRaw: the bundles of Unity 3 to 5.2
        let web = signature == "UnityWeb" || signature == "UnityRaw";
        if web && format != 6 {
            return Self::read_web_raw(d, r, signature, format, player, engine);
        }
        if signature != "UnityFS" && !web {
            return Some(no(format!("a {signature} bundle")));
        }
        r.i64()?;
        let (csize, usize_, flags) = (r.u32()? as usize, r.u32()? as usize, r.u32()?);
        if web {
            r.u8()?; // UnityWeb version 6 has one more byte here
        }
        let Some(version) = Version::parse(&engine).filter(|v| v.0[0] != 0) else {
            return Some(no("a bundle without a Unity version"));
        };
        let old = version.before(&[2020])
            || (version.0[0] == 2020 && version.before(&[2020, 3, 34]))
            || (version.0[0] == 2021 && version.before(&[2021, 3, 2]))
            || (version.0[0] == 2022 && version.before(&[2022, 1, 1]));
        if flags & (if old { 0x200 } else { 0x1400 }) != 0 {
            return Some(no("an encrypted bundle"));
        }
        let aligned = format >= 7 || (version.0[0] == 2019 && version.from(&[2019, 4, 15]));
        if aligned {
            r.align(16);
        }
        let start = r.p;
        let info = if flags & 0x80 != 0 {
            let s = d.get(d.len().checked_sub(csize)?..)?;
            r.p = start;
            s
        } else {
            r.take(csize)?
        };
        let info = match decompress(info, flags, usize_) {
            Ok(i) => i,
            Err(e) => return Some(Err(e)),
        };
        let mut b = R::new(&info, true);
        b.take(16)?;
        let mut sizes = Vec::new();
        for _ in 0..b.i32()? {
            sizes.push((b.u32()? as usize, b.u32()? as usize, b.u16()? as u32));
        }
        let mut nodes = Vec::new();
        for _ in 0..b.i32()? {
            let (off, size, fl) = (b.i64()? as usize, b.i64()? as usize, b.u32()?);
            nodes.push((off, size, fl, b.cstr()?));
        }
        if !old && flags & 0x200 != 0 {
            r.align(16);
        }
        let mut blocks = Vec::new();
        for (u, c, fl) in &sizes {
            match decompress(r.take(*c)?, *fl, *u) {
                Ok(p) => blocks.extend(p),
                Err(e) => return Some(Err(e)),
            }
        }
        let blocks = Arc::new(blocks);
        let entries = match Self::entries(&blocks, nodes, &engine)? {
            Ok(e) => e,
            Err(e) => return Some(Err(e)),
        };
        Some(Ok(Bundle { signature, format, player, engine, aligned, blocks, entries }))
    }

    /// The files of a bundle's unpacked data: (offset, size, flags, name) each.
    fn entries(
        blocks: &Arc<Vec<u8>>,
        nodes: Vec<(usize, usize, u32, String)>,
        engine: &str,
    ) -> Option<Result<Vec<Entry>>> {
        let mut entries = Vec::new();
        for (off, size, fl, name) in nodes {
            let view = blocks.get(off..off.checked_add(size)?)?;
            let kind = match file_kind(view) {
                Ok(k) => k,
                Err(e) => return Some(Err(e)),
            };
            let content = match kind {
                Kind::Assets if !NOT_ASSETS.iter().any(|e| name.ends_with(e)) => {
                    match SerializedFile::parse(blocks.clone(), off, size, &name, Some(engine)) {
                        Ok(f) => Content::Assets(Arc::new(f)),
                        Err(e) => return Some(Err(e)),
                    }
                }
                Kind::Bundle => return Some(no("a bundle inside a bundle")),
                _ => Content::Raw(off, size),
            };
            entries.push(Entry { name, flags: fl, content });
        }
        Some(Ok(entries))
    }

    /// BundleFile.read_web_raw: one block, LZMA-packed in UnityWeb files, holding a list of files and the files.
    fn read_web_raw(
        d: &[u8],
        mut r: R<'_>,
        signature: String,
        format: u32,
        player: String,
        engine: String,
    ) -> Option<Result<Bundle>> {
        if format >= 4 {
            r.take(16)?; // hash
            r.u32()?; // crc
        }
        r.u32()?; // minimum streamed bytes
        let header = r.u32()? as usize;
        r.u32()?; // levels to download before streaming
        let levels = r.i32()?.max(1) as usize;
        r.take(8 * (levels - 1))?;
        let packed = r.u32()? as usize;
        let body = d.get(header..header.checked_add(packed)?)?;
        let data = if signature == "UnityWeb" {
            let mut out = Vec::new();
            if lzma_rs::lzma_decompress(&mut &body[..], &mut out).is_err() {
                return Some(no("damaged LZMA data"));
            }
            out
        } else {
            body.to_vec()
        };
        let mut b = R::new(&data, true);
        let mut nodes = Vec::new();
        for _ in 0..b.i32()? {
            let name = b.cstr()?;
            let (off, size) = (b.u32()? as usize, b.u32()? as usize);
            nodes.push((off, size, 0, name));
        }
        let blocks = Arc::new(data);
        let entries = match Self::entries(&blocks, nodes, &engine)? {
            Ok(e) => e,
            Err(e) => return Some(Err(e)),
        };
        Some(Ok(Bundle { signature, format, player, engine, aligned: false, blocks, entries }))
    }

    /// BundleFile.save_web_raw (versions up to 3, as UnityPy writes them): one level holding every file.
    fn save_web_raw(&self, mut w: W, files: &[(&str, &[u8])]) -> Result<Vec<u8>> {
        if self.format > 3 {
            return no(format!("an old {} bundle of version {}, which can't be written", self.signature, self.format));
        }
        let mut info = 4 + files.iter().map(|(n, _)| n.len() + 1 + 8).sum::<usize>();
        let pad = (4 - info % 4) % 4;
        info += pad;
        let mut dir = W::new(true);
        dir.i32(files.len() as i32);
        let mut at = info;
        for (name, data) in files {
            dir.cstr(name);
            dir.u32(at as u32);
            dir.u32(data.len() as u32);
            at += data.len();
        }
        dir.b.extend(std::iter::repeat_n(0, pad));
        let mut content = dir.b;
        for (_, data) in files {
            content.extend_from_slice(data);
        }
        let packed = if self.signature == "UnityWeb" {
            let mut out = Vec::new();
            let opts = lzma_rs::compress::Options {
                unpacked_size: lzma_rs::compress::UnpackedSize::WriteToHeader(Some(content.len() as u64)),
            };
            lzma_rs::lzma_compress_with_options(&mut &content[..], &mut out, &opts)
                .map_err(|e| Unsupported(format!("{e:?}")))?;
            out
        } else {
            content.clone()
        };
        let mut header = w.b.len() + 24 + if self.format >= 2 { 4 } else { 0 } + if self.format >= 3 { 4 } else { 0 };
        header = (header + 3) & !3;
        let total = (header + packed.len()) as u32;
        w.u32(total);
        w.u32(header as u32);
        w.u32(1);
        w.i32(1);
        w.u32(packed.len() as u32);
        w.u32(content.len() as u32);
        if self.format >= 2 {
            w.u32(total);
        }
        if self.format >= 3 {
            w.u32(info as u32);
        }
        w.align(4);
        w.b.extend(packed);
        Ok(w.b)
    }

    /// BundleFile.save(packer="lz4"), with some objects' bytes replaced: (cab, path id) → bytes.
    fn save(&self, new: &HashMap<(String, i64), Vec<u8>>) -> Result<Vec<u8>> {
        let mut w = W::new(true);
        w.cstr(&self.signature);
        w.u32(self.format);
        w.cstr(&self.player);
        w.cstr(&self.engine);
        let mut file_data = Vec::new();
        let mut files = Vec::new();
        for e in &self.entries {
            let at = file_data.len();
            match &e.content {
                Content::Raw(off, size) => file_data.extend_from_slice(&self.blocks[*off..*off + *size]),
                Content::Assets(f) => {
                    let mine: HashMap<i64, Vec<u8>> =
                        new.iter().filter(|((c, _), _)| *c == f.name).map(|((_, p), v)| (*p, v.clone())).collect();
                    file_data.extend(f.save(&mine)?);
                }
            }
            files.push((e.name.as_str(), e.flags, file_data.len() - at));
        }
        let web = self.signature == "UnityWeb" || self.signature == "UnityRaw";
        if web && self.format != 6 {
            let mut at = 0;
            let mut parts = Vec::with_capacity(files.len());
            for (name, _, len) in &files {
                parts.push((*name, &file_data[at..at + len]));
                at += len;
            }
            return self.save_web_raw(w, &parts);
        }
        const CHUNK: usize = 0x20000;
        const FLAG: u16 = 2;
        let mut packed = Vec::new();
        let mut blocks = Vec::new();
        for (c, z) in file_data.chunks(CHUNK).zip(lz4_chunks(&file_data, CHUNK)) {
            let stored = if c.len() == CHUNK { z.len() >= CHUNK } else { z.len() > c.len() };
            if stored {
                packed.extend_from_slice(c);
                blocks.push((c.len(), c.len(), 0));
            } else {
                blocks.push((c.len(), z.len(), FLAG));
                packed.extend(z);
            }
        }
        let mut b = W::new(true);
        b.b.extend([0u8; 16]);
        b.i32(blocks.len() as i32);
        for (u, c, fl) in &blocks {
            b.u32(*u as u32);
            b.u32(*c as u32);
            b.u16(*fl);
        }
        b.i32(files.len() as i32);
        let mut offset = 0i64;
        for (name, fl, len) in &files {
            b.i64(offset);
            b.i64(*len as i64);
            offset += *len as i64;
            b.u32(*fl);
            b.cstr(name);
        }
        let info = lz4_compress(&b.b);
        let at = w.b.len();
        w.i64(0);
        w.u32(info.len() as u32);
        w.u32(b.b.len() as u32);
        w.u32(194);
        if web {
            w.b.push(0); // UnityWeb version 6's extra byte
        }
        if self.aligned {
            w.align(16);
        }
        w.b.extend(packed);
        w.b.extend(info);
        let end = w.b.len() as i64;
        w.b[at..at + 8].copy_from_slice(&end.to_be_bytes());
        Ok(w.b)
    }
}

/// UnityPy.load of one file: a bundle, a serialized file, or a file of another kind (no objects).
pub enum Top {
    Bundle(Bundle),
    Assets(Arc<SerializedFile>),
    Other,
}

pub struct Loaded {
    /// where dependencies are looked for
    pub dir: PathBuf,
    pub top: Top,
    deps: Mutex<HashMap<String, Option<Arc<SerializedFile>>>>,
}

impl Loaded {
    pub fn open(path: &Path) -> Result<Loaded> {
        let data = std::fs::read(path).map_err(|e| Unsupported(e.to_string()))?;
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let top = match file_kind(&data)? {
            Kind::Bundle => Top::Bundle(Bundle::parse(&data)?),
            Kind::Assets if !NOT_ASSETS.iter().any(|e| name.ends_with(e)) => {
                let len = data.len();
                Top::Assets(Arc::new(SerializedFile::parse(Arc::new(data), 0, len, &name, None)?))
            }
            _ => Top::Other,
        };
        let dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
        Ok(Loaded { dir, top, deps: Mutex::new(HashMap::new()) })
    }

    /// Every serialized file, in the order UnityPy lists their objects.
    pub fn files(&self) -> Vec<Arc<SerializedFile>> {
        match &self.top {
            Top::Assets(f) => vec![f.clone()],
            Top::Bundle(b) => b
                .entries
                .iter()
                .filter_map(|e| match &e.content {
                    Content::Assets(f) => Some(f.clone()),
                    Content::Raw(..) => None,
                })
                .collect(),
            Top::Other => Vec::new(),
        }
    }

    /// env.file.save(): (cab, path id) → new bytes of the objects that changed.
    pub fn save(&self, new: &HashMap<(String, i64), Vec<u8>>) -> Result<Vec<u8>> {
        match &self.top {
            Top::Bundle(b) => b.save(new),
            Top::Assets(f) => {
                let mine: HashMap<i64, Vec<u8>> =
                    new.iter().filter(|((c, _), _)| *c == f.name).map(|((_, p), v)| (*p, v.clone())).collect();
                f.save(&mine)
            }
            Top::Other => no("not a Unity file"),
        }
    }

    /// helpers.ResourceReader.get_resource_data: pixels kept outside the serialized file (a `.resS` file or bundle entry).
    pub fn resource(&self, path: &str, offset: u64, size: usize) -> Option<Vec<u8>> {
        use std::io::{Read, Seek, SeekFrom};
        let base = path.rsplit(['/', '\\']).next().unwrap_or(path);
        let stem = base.rfind('.').filter(|i| *i > 0).map_or(base, |i| &base[..i]);
        let names =
            [base.to_string(), format!("{stem}.resource"), format!("{stem}.assets.resS"), format!("{stem}.resS")];
        if let Top::Bundle(b) = &self.top {
            for name in &names {
                for e in &b.entries {
                    if let (true, Content::Raw(start, len)) = (e.name.eq_ignore_ascii_case(name), &e.content) {
                        let part = b.blocks.get(*start..start + len)?;
                        return part.get(offset as usize..offset as usize + size).map(<[u8]>::to_vec);
                    }
                }
            }
        }
        for name in &names {
            if let Ok(mut f) = std::fs::File::open(self.dir.join(name)) {
                f.seek(SeekFrom::Start(offset)).ok()?;
                let mut out = vec![0; size];
                f.read_exact(&mut out).ok()?;
                return Some(out);
            }
        }
        None
    }

    /// PPtr.deref: the file a reference points into.
    fn file_of(&self, from: &Arc<SerializedFile>, file_id: i64) -> Option<Arc<SerializedFile>> {
        if file_id == 0 {
            return Some(from.clone());
        }
        let ext = from.externals.get(usize::try_from(file_id - 1).ok()?)?;
        let p = ext.path.strip_prefix("archive:/").unwrap_or(&ext.path);
        let p = p.strip_prefix("assets/").unwrap_or(p);
        let clean = p.rsplit('/').next().unwrap_or(p).to_lowercase();
        if let Top::Bundle(b) = &self.top {
            for e in &b.entries {
                if e.name.to_lowercase() == clean {
                    return match &e.content {
                        Content::Assets(f) => Some(f.clone()),
                        Content::Raw(..) => None,
                    };
                }
            }
        }
        let simple = clean.rsplit('\\').next().unwrap_or(&clean).to_string();
        for f in self.files() {
            if f.name.to_lowercase() == simple {
                return Some(f);
            }
        }
        let mut deps = self.deps.lock().unwrap();
        if let Some(found) = deps.get(&simple) {
            return found.clone();
        }
        let found = self.find_dependency(&clean);
        deps.insert(simple, found.clone());
        found
    }

    /// Environment.find_file: next to the file, then anywhere under its folder.
    fn find_dependency(&self, name: &str) -> Option<Arc<SerializedFile>> {
        let mut path = self.dir.join(name);
        if !path.is_file() {
            fn walk(d: &Path, out: &mut Vec<PathBuf>) {
                let mut items: Vec<PathBuf> =
                    std::fs::read_dir(d).into_iter().flatten().flatten().map(|e| e.path()).collect();
                items.sort();
                for p in items {
                    if p.is_dir() {
                        walk(&p, out);
                    } else {
                        out.push(p);
                    }
                }
            }
            let mut all = Vec::new();
            walk(&self.dir, &mut all);
            path = all.into_iter().find(|p| p.to_string_lossy().to_lowercase().ends_with(name))?;
        }
        match Loaded::open(&path).ok()?.top {
            Top::Assets(f) => Some(f),
            _ => None,
        }
    }

    /// (script class, GameObject name) of a MonoBehaviour without its fields (assets._class_name).
    pub fn class_name(&self, f: &Arc<SerializedFile>, o: &Obj) -> (String, String) {
        let Ok(mb) = f.read_tree(o, None, false) else { return (String::new(), String::new()) };
        let target = |key: &str| -> Option<(Arc<SerializedFile>, i64)> {
            let p = mb.get(key)?;
            let (file, id) = (p.get("m_FileID")?.int()?, p.get("m_PathID")?.int()?);
            if id == 0 {
                return None;
            }
            Some((self.file_of(f, file)?, id))
        };
        let read = |key: &str, field: &str| -> Option<String> {
            let (file, id) = target(key)?;
            let obj = file.objects.get(&id)?;
            let v = file.read_tree(obj, None, true).ok()?;
            match v.get(field)? {
                V::Str(s) => Some(String::from_utf8_lossy(s).into_owned()),
                _ => None,
            }
        };
        let cls = read("m_Script", "m_ClassName").unwrap_or_default();
        let name = read("m_GameObject", "m_Name").unwrap_or_else(|| match mb.get("m_Name") {
            Some(V::Str(s)) => String::from_utf8_lossy(s).into_owned(),
            _ => String::new(),
        });
        (cls, name)
    }
}

/// CRC-32 of a UnityFS bundle's uncompressed content (assets.bundle_crc).
pub fn bundle_crc(path: &Path) -> std::result::Result<u32, String> {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let not = || format!("{name} is not a UnityFS bundle");
    let b = std::fs::read(path).map_err(|e| e.to_string())?;
    let mut r = R::new(&b, true);
    if r.cstr().as_deref() != Some("UnityFS") {
        return Err(not());
    }
    let ver = r.u32().ok_or_else(not)?;
    r.cstr().ok_or_else(not)?;
    r.cstr().ok_or_else(not)?;
    r.u64().ok_or_else(not)?;
    let (csize, usize_, flags) =
        (r.u32().ok_or_else(not)? as usize, r.u32().ok_or_else(not)? as usize, r.u32().ok_or_else(not)?);
    if ver >= 7 {
        r.align(16);
    }
    let info = if flags & 0x80 != 0 {
        b.get(b.len().saturating_sub(csize)..).ok_or_else(not)?
    } else {
        r.take(csize).ok_or_else(not)?
    };
    let info = decompress(info, flags, usize_).map_err(|e| e.0)?;
    let mut q = R::new(&info, true);
    q.take(16);
    let n = q.u32().ok_or_else(not)?;
    let mut sizes = Vec::new();
    for _ in 0..n {
        sizes.push((
            q.u32().ok_or_else(not)? as usize,
            q.u32().ok_or_else(not)? as usize,
            q.u16().ok_or_else(not)? as u32,
        ));
    }
    if flags & 0x200 != 0 {
        r.align(16);
    }
    let mut crc = flate2::Crc::new();
    for (u, c, fl) in sizes {
        crc.update(&decompress(r.take(c).ok_or_else(not)?, fl, u).map_err(|e| e.0)?);
    }
    Ok(crc.sum())
}

#[cfg(test)]
mod web_tests {
    use super::*;

    fn bundle(signature: &str) -> Bundle {
        let data = b"hello Unity 3world".to_vec();
        let entries = vec![
            Entry { name: "notes.txt".into(), flags: 0, content: Content::Raw(0, 11) },
            Entry { name: "more/b.bin".into(), flags: 0, content: Content::Raw(11, 7) },
        ];
        Bundle {
            signature: signature.into(),
            format: 3,
            player: "3.x.x".into(),
            engine: "3.5.7f6".into(),
            aligned: false,
            blocks: Arc::new(data),
            entries,
        }
    }

    fn files_of(b: &Bundle) -> Vec<(String, Vec<u8>)> {
        b.entries
            .iter()
            .map(|e| match e.content {
                Content::Raw(at, n) => (e.name.clone(), b.blocks[at..at + n].to_vec()),
                Content::Assets(_) => (e.name.clone(), Vec::new()),
            })
            .collect()
    }

    #[test]
    fn old_web_bundles_read_and_write_back() {
        for signature in ["UnityRaw", "UnityWeb"] {
            let saved = bundle(signature).save(&HashMap::new()).unwrap();
            assert!(saved.starts_with(signature.as_bytes()));
            assert!(matches!(file_kind(&saved), Ok(Kind::Bundle)));
            let back = Bundle::parse(&saved).unwrap();
            assert_eq!(files_of(&back), files_of(&bundle(signature)), "{signature}");
            assert_eq!(back.save(&HashMap::new()).unwrap(), saved, "{signature}: the same file again");
        }
        // newer than UnityPy could write
        let mut b = bundle("UnityRaw");
        b.format = 5;
        assert!(b.save(&HashMap::new()).is_err());
    }
}
