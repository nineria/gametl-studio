//! Text in Godot scenes and resources: labels, buttons and tooltips placed in the editor.
//!
//! Binary (`.scn`, `.res`; `RSRC`, or `RSCC` = the same compressed in blocks): a header, a table of names, the
//! external and internal resources with each internal one's offset, then each resource's properties as tagged values.
//! A scene is one `PackedScene` whose `_bundled` dictionary holds every node's property values in one `variants`
//! array and, in `nodes`, which node property uses which value — so each string value is known to be, say, a
//! Label's `text`. A string is replaced where it stands and the offsets after it move; nothing else changes.
//! Every file is read to its end with each resource ending exactly where the next begins, or it isn't touched.
//!
//! Text (`.tscn`, `.tres`): `key = "value"` lines under `[node …]`/`[resource]`/`[sub_resource …]` headers; strings
//! may span lines, only `\` and `"` are escaped when written.
use std::collections::HashMap;

/// One string of a scene or resource.
#[derive(Clone, Debug, PartialEq)]
pub struct Text {
    /// where it is in the (uncompressed) file: binary: the length field; text: the opening quote
    pub at: usize,
    /// bytes it takes there (binary: length field + text + its zero; text: quotes included)
    pub len: usize,
    pub text: String,
    /// the property it is the value of (`text`, `tooltip_text`, `metadata/label`…), "" when unknown
    pub prop: String,
    /// the node or resource it belongs to (a node's name, a resource's type)
    pub owner: String,
}

/// Properties whose strings are shown to the player.
pub fn shown(prop: &str) -> bool {
    let last = prop.rsplit('/').next().unwrap_or(prop);
    matches!(
        last,
        "text"
            | "tooltip_text"
            | "placeholder_text"
            | "title"
            | "dialog_text"
            | "ok_button_text"
            | "cancel_button_text"
            | "suffix"
            | "prefix"
            | "bbcode_text"
            | "hint_tooltip"
            | "label"
            | "description"
            | "caption"
            | "display_name"
            | "message"
            | "item_text"
    ) || super::gddata::text_like(last)
}

pub struct Binary {
    raw: Vec<u8>,
    /// positions of the internal resources' offsets (u64) in the file, and the import metadata offset's
    offsets: Vec<usize>,
    import_at: usize,
    pub texts: Vec<Text>,
}

/// A value as far as GameTL needs it.
enum V {
    Str(usize),
    Ints(Vec<i32>),
    Strs(Vec<String>),
    List(Vec<V>),
    Map(Vec<(V, V)>),
    Other,
}

struct Reader<'a> {
    b: &'a [u8],
    at: usize,
    real: usize,
    names: Vec<String>,
    texts: Vec<Text>,
}

const BAD: &str = "the scene file is damaged or of a kind GameTL doesn't know";

impl Reader<'_> {
    fn take(&mut self, n: usize) -> Result<&[u8], String> {
        let end = self.at.checked_add(n).filter(|&e| e <= self.b.len()).ok_or(BAD)?;
        let s = &self.b[self.at..end];
        self.at = end;
        Ok(s)
    }
    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn u64(&mut self) -> Result<u64, String> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn skip(&mut self, n: usize) -> Result<(), String> {
        self.take(n).map(|_| ())
    }
    /// a length (with its zero) and UTF-8 text
    fn ustr(&mut self) -> Result<String, String> {
        let n = self.u32()? as usize;
        let raw = self.take(n)?;
        Ok(String::from_utf8_lossy(raw).trim_end_matches('\0').to_string())
    }
    /// a name: an index into the names table, or (high bit) inline text
    fn name(&mut self) -> Result<String, String> {
        let i = self.u32()?;
        if i & 0x8000_0000 != 0 {
            let raw = self.take((i & 0x7fff_ffff) as usize)?;
            return Ok(String::from_utf8_lossy(raw).into_owned());
        }
        self.names.get(i as usize).cloned().ok_or_else(|| BAD.to_string())
    }
    fn count(&mut self, each: usize) -> Result<usize, String> {
        let n = self.u32()? as usize;
        if n.saturating_mul(each.max(1)) > self.b.len() { Err(BAD.into()) } else { Ok(n) }
    }

    /// One tagged value (ResourceFormatBinary's VARIANT_* numbers).
    fn value(&mut self, prop: &str, owner: &str, depth: usize) -> Result<V, String> {
        if depth > 64 {
            return Err(BAD.into());
        }
        let r = self.real;
        let kind = self.u32()?;
        let fixed = match kind {
            1 | 42 | 43 | 25 => Some(0),
            2 | 4 | 23 => Some(4),
            41 => Some(8),
            10 => Some(2 * r),
            11 | 13 | 14 | 50 => Some(4 * r),
            12 => Some(3 * r),
            15 | 18 => Some(6 * r),
            16 => Some(9 * r),
            17 => Some(12 * r),
            52 => Some(16 * r),
            20 | 46 | 51 => Some(16),
            45 => Some(8),
            47 => Some(12),
            _ => None,
        };
        if let Some(n) = fixed {
            self.skip(n)?;
            return Ok(V::Other);
        }
        Ok(match kind {
            3 => {
                self.u32()?;
                V::Other
            }
            40 => {
                self.u64()?;
                V::Other
            }
            5 => {
                let at = self.at;
                let text = self.ustr()?;
                self.texts.push(Text { at, len: self.at - at, text, prop: prop.into(), owner: owner.into() });
                V::Str(self.texts.len() - 1)
            }
            44 => {
                self.ustr()?;
                V::Other
            }
            22 => {
                let names = u16::from_le_bytes(self.take(2)?.try_into().unwrap()) as usize;
                let subs = (u16::from_le_bytes(self.take(2)?.try_into().unwrap()) & 0x7fff) as usize;
                for _ in 0..names + subs {
                    self.name()?;
                }
                V::Other
            }
            24 => {
                match self.u32()? {
                    0 => {}
                    1 => {
                        self.ustr()?;
                        self.ustr()?;
                    }
                    2 | 3 => {
                        self.u32()?;
                    }
                    _ => return Err(BAD.into()),
                }
                V::Other
            }
            26 => {
                let n = (self.u32()? & 0x7fff_ffff) as usize;
                let mut out = Vec::with_capacity(n.min(4096));
                for _ in 0..n {
                    let k = self.value("", owner, depth + 1)?;
                    let key = match &k {
                        V::Str(i) => self.texts[*i].text.clone(),
                        _ => String::new(),
                    };
                    let path = if prop.is_empty() { key } else { format!("{prop}/{key}") };
                    let v = self.value(&path, owner, depth + 1)?;
                    out.push((k, v));
                }
                V::Map(out)
            }
            30 => {
                let n = (self.u32()? & 0x7fff_ffff) as usize;
                let mut out = Vec::with_capacity(n.min(4096));
                for _ in 0..n {
                    out.push(self.value(prop, owner, depth + 1)?);
                }
                V::List(out)
            }
            31 => {
                let n = self.count(1)?;
                self.skip(n.div_ceil(4) * 4)?;
                V::Other
            }
            32 => {
                let n = self.count(4)?;
                let raw = self.take(4 * n)?;
                V::Ints(raw.chunks(4).map(|c| i32::from_le_bytes(c.try_into().unwrap())).collect())
            }
            33 => {
                let n = self.count(4)?;
                self.skip(4 * n)?;
                V::Other
            }
            48 | 49 => {
                let n = self.count(8)?;
                self.skip(8 * n)?;
                V::Other
            }
            34 => {
                let n = self.count(4)?;
                let mut out = Vec::with_capacity(n);
                for _ in 0..n {
                    let at = self.at;
                    let text = self.ustr()?;
                    self.texts.push(Text {
                        at,
                        len: self.at - at,
                        text: text.clone(),
                        prop: prop.into(),
                        owner: owner.into(),
                    });
                    out.push(text);
                }
                V::Strs(out)
            }
            35 => {
                let n = self.count(3 * r)?;
                self.skip(3 * r * n)?;
                V::Other
            }
            36 => {
                let n = self.count(16)?;
                self.skip(16 * n)?;
                V::Other
            }
            37 => {
                let n = self.count(2 * r)?;
                self.skip(2 * r * n)?;
                V::Other
            }
            53 => {
                let n = self.count(4 * r)?;
                self.skip(4 * r * n)?;
                V::Other
            }
            _ => return Err(format!("a scene value of kind {kind} that GameTL doesn't know")),
        })
    }
}

/// `RSCC`: Godot's block-compressed file (mode, block size, total size, each block's size, the blocks).
fn uncompress(b: &[u8]) -> Result<Vec<u8>, String> {
    let u = |at: usize| -> Result<u32, String> {
        Ok(u32::from_le_bytes(b.get(at..at + 4).ok_or(BAD)?.try_into().unwrap()))
    };
    let (mode, block, total) = (u(4)?, u(8)? as usize, u(12)? as usize);
    if block == 0 {
        return Err(BAD.into());
    }
    let blocks = total.div_ceil(block);
    let mut at = 16 + 4 * blocks;
    let mut out = Vec::with_capacity(total);
    for i in 0..blocks {
        let n = u(16 + 4 * i)? as usize;
        let data = b.get(at..at + n).ok_or(BAD)?;
        at += n;
        let want = block.min(total - out.len());
        match mode {
            1 => {
                use std::io::Read;
                let mut d = flate2::read::ZlibDecoder::new(data);
                let mut part = Vec::with_capacity(want);
                d.read_to_end(&mut part).map_err(|e| e.to_string())?;
                out.extend_from_slice(&part);
            }
            2 => {
                use std::io::Read;
                let mut d = ruzstd::decoding::StreamingDecoder::new(data).map_err(|e| e.to_string())?;
                let mut part = Vec::with_capacity(want);
                d.read_to_end(&mut part).map_err(|e| e.to_string())?;
                out.extend_from_slice(&part);
            }
            _ => return Err("a compressed scene file of a kind GameTL can't unpack yet".into()),
        }
    }
    if out.len() != total { Err(BAD.into()) } else { Ok(out) }
}

impl Binary {
    pub fn is_binary(b: &[u8]) -> bool {
        b.starts_with(b"RSRC") || b.starts_with(b"RSCC")
    }

    pub fn parse(file: &[u8]) -> Result<Binary, String> {
        // a compressed file is written back uncompressed: Godot reads both
        let raw = if file.starts_with(b"RSCC") { uncompress(file)? } else { file.to_vec() };
        if !raw.starts_with(b"RSRC") {
            return Err(BAD.into());
        }
        let mut r = Reader { b: &raw, at: 4, real: 4, names: Vec::new(), texts: Vec::new() };
        if r.u32()? != 0 {
            return Err("a big-endian scene file, which GameTL doesn't read".into());
        }
        if r.u32()? != 0 {
            r.real = 8;
        }
        let major = r.u32()?;
        r.u32()?;
        r.u32()?; // format version
        r.ustr()?; // the resource's type
        let import_at = r.at;
        r.u64()?;
        let flags;
        if major >= 4 {
            flags = r.u32()?;
            r.u64()?; // uid
            if flags & 8 != 0 {
                r.ustr()?; // script class
            }
            if flags & 4 != 0 {
                r.real = 8;
            }
            r.skip(11 * 4)?;
        } else {
            flags = r.u32()?;
            r.skip(13 * 4)?;
        }
        let n = r.count(4)?;
        for _ in 0..n {
            let s = r.ustr()?;
            r.names.push(s);
        }
        let ext = r.count(8)?;
        for _ in 0..ext {
            r.ustr()?;
            r.ustr()?;
            if major >= 4 && flags & 2 != 0 {
                r.u64()?;
            }
        }
        let ints = r.count(12)?;
        let mut table = Vec::with_capacity(ints);
        let mut offsets = Vec::with_capacity(ints);
        for _ in 0..ints {
            r.ustr()?;
            offsets.push(r.at);
            table.push(r.u64()? as usize);
        }
        for (i, &start) in table.iter().enumerate() {
            if start != r.at && i == 0 && start < r.at {
                return Err(BAD.into());
            }
            r.at = start;
            let kind = r.ustr()?;
            let props = r.count(8)?;
            let mut bundled = None;
            for _ in 0..props {
                let name = r.name()?;
                let v = r.value(&name, &kind, 0)?;
                if kind == "PackedScene" && name == "_bundled" {
                    bundled = Some(v);
                }
            }
            if let Some(&next) = table.get(i + 1)
                && next != r.at
            {
                return Err(BAD.into());
            }
            if let Some(v) = bundled {
                name_scene_values(&v, &mut r.texts);
            }
        }
        let texts = r.texts;
        Ok(Binary { raw, offsets, import_at, texts })
    }

    /// The file with these texts (by index in `texts`) replaced; offsets after them move.
    pub fn rewrite(&self, new: &HashMap<usize, String>) -> Vec<u8> {
        let mut edits: Vec<(usize, usize, Vec<u8>)> = new
            .iter()
            .map(|(i, t)| {
                let x = &self.texts[*i];
                let mut b = ((t.len() + 1) as u32).to_le_bytes().to_vec();
                b.extend_from_slice(t.as_bytes());
                b.push(0);
                (x.at, x.len, b)
            })
            .collect();
        edits.sort_by_key(|e| e.0);
        let shift =
            |pos: usize| -> i64 { edits.iter().filter(|e| e.0 < pos).map(|e| e.2.len() as i64 - e.1 as i64).sum() };
        let mut out = Vec::with_capacity(self.raw.len() + 1024);
        let mut last = 0;
        for (at, len, b) in &edits {
            out.extend_from_slice(&self.raw[last..*at]);
            out.extend_from_slice(b);
            last = at + len;
        }
        out.extend_from_slice(&self.raw[last..]);
        // the offset table sits before every resource, so its own place doesn't move
        for &p in self.offsets.iter().chain(std::iter::once(&self.import_at)) {
            let old = u64::from_le_bytes(self.raw[p..p + 8].try_into().unwrap());
            if old == 0 && p == self.import_at {
                continue;
            }
            let moved = (old as i64 + shift(old as usize)) as u64;
            out[p..p + 8].copy_from_slice(&moved.to_le_bytes());
        }
        out
    }
}

/// A scene's `_bundled` values: which node property each string of `variants` is (`nodes`: per node parent, owner,
/// type, name, instance, property count, (name, value) pairs, group count, groups).
fn name_scene_values(v: &V, texts: &mut [Text]) {
    let V::Map(items) = v else { return };
    let get = |key: &str| {
        items.iter().find_map(|(k, v)| match k {
            V::Str(i) if texts[*i].text == key => Some(v),
            _ => None,
        })
    };
    let (Some(V::Strs(names)), Some(V::List(values)), Some(V::Ints(nodes))) =
        (get("names"), get("variants"), get("nodes"))
    else {
        return;
    };
    let mut used: HashMap<usize, (String, String)> = HashMap::new();
    let mut k = 0;
    let at = |k: usize| nodes.get(k).copied().unwrap_or(-1);
    while k + 6 <= nodes.len() {
        let node = names.get(at(k + 3) as usize).cloned().unwrap_or_default();
        let props = at(k + 5).max(0) as usize;
        k += 6;
        for _ in 0..props {
            let (p, value) = (at(k), at(k + 1));
            k += 2;
            let prop = names.get((p & 0x00ff_ffff) as usize).cloned().unwrap_or_default();
            used.entry(value.max(0) as usize).or_insert((node.clone(), prop));
        }
        k += 1 + at(k).max(0) as usize;
    }
    for (vi, value) in values.iter().enumerate() {
        let (node, prop) = used.get(&vi).cloned().unwrap_or_default();
        let mut mark = |i: usize| {
            let t = &mut texts[i];
            t.prop = prop.clone();
            t.owner = node.clone();
        };
        match value {
            V::Str(i) => mark(*i),
            V::List(list) => {
                for x in list {
                    if let V::Str(i) = x {
                        mark(*i);
                    }
                }
            }
            _ => {}
        }
    }
    // everything else in _bundled (names, paths, keys) is not a node's text
    for t in texts.iter_mut() {
        if t.prop.starts_with("_bundled") {
            t.prop = String::new();
        }
    }
}

/// A scene or resource in either form.
pub enum Scene {
    Binary(Binary),
    Text(TextFile),
}

impl Scene {
    /// None when it can't be read (or isn't a scene).
    pub fn parse(name: &str, raw: &[u8]) -> Option<Scene> {
        if Binary::is_binary(raw) {
            return Binary::parse(raw).ok().map(Scene::Binary);
        }
        let text = name.ends_with(".tscn") || name.ends_with(".tres");
        if text { std::str::from_utf8(raw).ok().map(|s| Scene::Text(TextFile::parse(s))) } else { None }
    }

    pub fn texts(&self) -> &[Text] {
        match self {
            Scene::Binary(b) => &b.texts,
            Scene::Text(t) => &t.texts,
        }
    }

    pub fn rewrite(&self, new: &HashMap<usize, String>) -> Vec<u8> {
        match self {
            Scene::Binary(b) => b.rewrite(new),
            Scene::Text(t) => t.rewrite(new),
        }
    }
}

/// Text resources and scenes (`.tscn`, `.tres`).
pub struct TextFile {
    src: String,
    pub texts: Vec<Text>,
}

impl TextFile {
    pub fn parse(src: &str) -> TextFile {
        let b = src.as_bytes();
        let mut texts = Vec::new();
        let (mut owner, mut i) = (String::new(), 0);
        while i < b.len() {
            let line_end = src[i..].find('\n').map_or(b.len(), |n| i + n);
            let line = &src[i..line_end];
            if line.starts_with('[') {
                owner = header_name(line);
                i = line_end + 1;
                continue;
            }
            let Some(eq) = line.find(" = \"") else {
                i = line_end + 1;
                continue;
            };
            let key = &line[..eq];
            if key.is_empty() || !key.chars().all(|c| c.is_ascii_alphanumeric() || "_/:".contains(c)) {
                i = line_end + 1;
                continue;
            }
            let start = i + eq + 3;
            let mut j = start + 1;
            let mut text = String::new();
            while j < b.len() && b[j] != b'"' {
                if b[j] == b'\\' && j + 1 < b.len() {
                    let e = b[j + 1];
                    j += 2;
                    match e {
                        b'n' => text.push('\n'),
                        b't' => text.push('\t'),
                        b'r' => text.push('\r'),
                        b'u' => {
                            if let Some(c) =
                                src.get(j..j + 4).and_then(|h| u32::from_str_radix(h, 16).ok()).and_then(char::from_u32)
                            {
                                text.push(c);
                                j += 4;
                            }
                        }
                        _ => {
                            let c = src[j - 1..].chars().next().unwrap_or('\\');
                            text.push(c);
                            j += c.len_utf8() - 1;
                        }
                    }
                    continue;
                }
                let c = src[j..].chars().next().unwrap_or(' ');
                text.push(c);
                j += c.len_utf8();
            }
            let end = (j + 1).min(b.len());
            texts.push(Text { at: start, len: end - start, text, prop: key.into(), owner: owner.clone() });
            i = src[end..].find('\n').map_or(b.len(), |n| end + n + 1);
        }
        TextFile { src: src.to_string(), texts }
    }

    pub fn rewrite(&self, new: &HashMap<usize, String>) -> Vec<u8> {
        let mut order: Vec<(&usize, &String)> = new.iter().collect();
        order.sort_by_key(|(i, _)| self.texts[**i].at);
        let mut out = String::with_capacity(self.src.len());
        let mut last = 0;
        for (i, t) in order {
            let x = &self.texts[*i];
            out.push_str(&self.src[last..x.at]);
            out.push('"');
            out.push_str(&t.replace('\\', "\\\\").replace('"', "\\\""));
            out.push('"');
            last = x.at + x.len;
        }
        out.push_str(&self.src[last..]);
        out.into_bytes()
    }
}

/// `[node name="Title" type="Label" …]` → "Title"; `[sub_resource type="X" …]` → "X".
fn header_name(line: &str) -> String {
    for key in ["name=\"", "type=\""] {
        if let Some(p) = line.find(key) {
            let rest = &line[p + key.len()..];
            return rest[..rest.find('"').unwrap_or(rest.len())].to_string();
        }
    }
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ustr(out: &mut Vec<u8>, s: &str) {
        out.extend_from_slice(&((s.len() + 1) as u32).to_le_bytes());
        out.extend_from_slice(s.as_bytes());
        out.push(0);
    }
    fn u32s(out: &mut Vec<u8>, v: &[u32]) {
        for x in v {
            out.extend_from_slice(&x.to_le_bytes());
        }
    }
    fn string(out: &mut Vec<u8>, s: &str) {
        u32s(out, &[5]);
        ustr(out, s);
    }

    /// A Godot 4 scene: a Label "Title" with text, a tooltip value, and a second resource after it.
    fn scene() -> Vec<u8> {
        let mut b = b"RSRC".to_vec();
        u32s(&mut b, &[0, 0, 4, 6, 6]);
        ustr(&mut b, "PackedScene");
        b.extend_from_slice(&0u64.to_le_bytes());
        u32s(&mut b, &[2]);
        b.extend_from_slice(&u64::MAX.to_le_bytes());
        u32s(&mut b, &[0; 11]);
        u32s(&mut b, &[2]);
        ustr(&mut b, "_bundled");
        ustr(&mut b, "resource_name");
        u32s(&mut b, &[0, 2]);
        ustr(&mut b, "local://1");
        let first = b.len();
        b.extend_from_slice(&0u64.to_le_bytes());
        ustr(&mut b, "local://2");
        let second = b.len();
        b.extend_from_slice(&0u64.to_le_bytes());
        let one = b.len() as u64;
        b[first..first + 8].copy_from_slice(&one.to_le_bytes());
        ustr(&mut b, "PackedScene");
        u32s(&mut b, &[1, 0, 26, 3]);
        string(&mut b, "names");
        u32s(&mut b, &[34, 5]);
        for s in ["Root", "Label", "Title", "text", "tooltip_text"] {
            ustr(&mut b, s);
        }
        string(&mut b, "variants");
        u32s(&mut b, &[30, 2]);
        string(&mut b, "こんにちは");
        string(&mut b, "説明です");
        string(&mut b, "nodes");
        let nodes: [i32; 11] = [-1, -1, 1, 2, -1, 2, 3, 0, 4, 1, 0];
        u32s(&mut b, &[32, nodes.len() as u32]);
        for n in nodes {
            b.extend_from_slice(&n.to_le_bytes());
        }
        let two = b.len() as u64;
        b[second..second + 8].copy_from_slice(&two.to_le_bytes());
        ustr(&mut b, "Resource");
        u32s(&mut b, &[1, 1]);
        string(&mut b, "あとの資源");
        b.extend_from_slice(b"RSRC");
        b
    }

    #[test]
    fn scene_texts_know_their_node_and_survive_a_rewrite() {
        let b = Binary::parse(&scene()).unwrap();
        let ja: Vec<(&str, &str, &str)> = b
            .texts
            .iter()
            .filter(|t| crate::text::has_japanese(&t.text))
            .map(|t| (t.text.as_str(), t.owner.as_str(), t.prop.as_str()))
            .collect();
        assert_eq!(
            ja,
            [
                ("こんにちは", "Title", "text"),
                ("説明です", "Title", "tooltip_text"),
                ("あとの資源", "Resource", "resource_name")
            ]
        );
        let i = b.texts.iter().position(|t| t.text == "こんにちは").unwrap();
        let mut new = HashMap::new();
        new.insert(i, "Hello there, a longer line".to_string());
        let out = b.rewrite(&new);
        let again = Binary::parse(&out).unwrap();
        assert_eq!(again.texts[i].text, "Hello there, a longer line");
        assert_eq!(again.texts.last().unwrap().text, "あとの資源"); // the second resource's offset moved with it
        assert!(out.ends_with(b"RSRC"));
    }

    #[test]
    fn a_text_scene_is_read_and_rewritten() {
        let src = "[gd_scene format=3]\n\n[node name=\"Title\" type=\"Label\"]\ntext = \"一行目\n\\\"二行目\\\"\"\nposition = Vector2(1, 2)\n";
        let f = TextFile::parse(src);
        assert_eq!(f.texts.len(), 1);
        assert_eq!((f.texts[0].text.as_str(), f.texts[0].owner.as_str()), ("一行目\n\"二行目\"", "Title"));
        let mut new = HashMap::new();
        new.insert(0, "Line one\n\"two\"".to_string());
        let out = String::from_utf8(f.rewrite(&new)).unwrap();
        assert_eq!(out, src.replace("一行目\n\\\"二行目\\\"", "Line one\n\\\"two\\\""));
    }

    #[test]
    fn a_cut_file_is_refused() {
        let b = scene();
        assert!(Binary::parse(&b[..b.len() - 30]).is_err());
    }
}
