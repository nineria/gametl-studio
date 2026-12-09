//! WOLF RPG Editor data files (gametl/adapters/wolf/fmt.py): every text of a map (`.mps`), `CommonEvent.dat` or a
//! database (`.project` + `.dat`), found by walking the file once; writing puts new strings into a copy of the
//! original bytes. WOLF 3.5 files are LZ4-packed after a short header and packed again (as a stored block) on writing.
//! A file the Python engine would read differently (a text that isn't valid Shift-JIS / UTF-8, cut-off LZ4 data)
//! gives `Error::Unreadable`; a layout error has the Python engine's words.
use super::cp932_fixed::cp932_char;
use crate::store::hex;
use serde_json::{Value, json};

pub const UTF8_MARK: u8 = 0x55;
const MAP_MAGIC: &[u8] = b"\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00WOLFM\x00";
const COMMON_MAGIC: &[u8] = b"\x57\x00\x00\x4f\x4c\x00\x46\x43\x00";
const DB_MAGIC: &[u8] = b"\x57\x00\x00\x4f\x4c\x00\x46\x4d\x00";
pub const CE_COMPRESSED: [u8; 2] = [0x93, 0xCC];
const DB_COMPRESSED: u8 = 0xC4;

#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    /// fmt.WolfFormatError (its message)
    Format(String),
    /// the Python engine reads this file differently (or fails in another way): it reads the game
    Unreadable,
}

type Result<T> = std::result::Result<T, Error>;

fn bad<T>(m: impl Into<String>) -> Result<T> {
    Err(Error::Format(m.into()))
}

/// What a database string is (type name, field name, entry name, string slot).
#[derive(Clone, Default)]
pub struct Extra {
    pub typ: String,
    pub field: String,
    pub data: String,
    pub slot: usize,
}

pub struct Text {
    pub offset: usize,
    pub size: usize,
    pub text: String,
    pub where_: Vec<Value>,
    pub code: u32,
    pub args: Vec<u32>,
    pub extra: Option<Extra>,
}

/// Where one common event sits in the (unpacked) file: what the in-game tools need to swap an empty slot.
pub struct CommonSpan {
    pub id: u32,
    /// The trigger (low 4 bits of its first byte: 0 call only, 2 parallel, 3 parallel always…) and its variable.
    pub trigger_at: usize,
    /// Indexes into `texts`.
    pub name: usize,
    pub description: usize,
    /// The command count and the commands.
    pub commands: (usize, usize),
}

pub struct Walker {
    pub data: Vec<u8>,
    pos: usize,
    pub utf8: bool,
    pub texts: Vec<Text>,
    packed_at: Option<usize>,
    v35: bool,
    pub commons: Vec<CommonSpan>,
    /// Hero transfers to a fixed place (130 with literal values): [map, x, y].
    pub transfers: Vec<[u32; 3]>,
}

fn with(base: &[Value], more: &[Value]) -> Vec<Value> {
    base.iter().chain(more).cloned().collect()
}

impl Walker {
    fn new(data: &[u8], utf8: bool) -> Walker {
        Walker {
            data: data.to_vec(),
            pos: 0,
            utf8,
            texts: Vec::new(),
            packed_at: None,
            v35: false,
            commons: Vec::new(),
            transfers: Vec::new(),
        }
    }

    fn unpack(&mut self, at: usize) -> Result<()> {
        let body = lz4_unpack(&self.data, at)?;
        self.data.truncate(at);
        self.data.extend(body);
        self.packed_at = Some(at);
        Ok(())
    }

    fn need(&self, n: u64) -> Result<()> {
        if self.pos as u64 + n > self.data.len() as u64 {
            return bad(format!("unexpected end of file at {:#x}", self.pos));
        }
        Ok(())
    }

    fn u8(&mut self) -> Result<u8> {
        self.need(1)?;
        self.pos += 1;
        Ok(self.data[self.pos - 1])
    }

    fn u32(&mut self) -> Result<u32> {
        self.need(4)?;
        self.pos += 4;
        Ok(u32::from_le_bytes(self.data[self.pos - 4..self.pos].try_into().unwrap()))
    }

    fn skip(&mut self, n: u64) -> Result<&[u8]> {
        self.need(n)?;
        let n = n as usize;
        self.pos += n;
        Ok(&self.data[self.pos - n..self.pos])
    }

    fn expect(&mut self, raw: &[u8], what: &str) -> Result<()> {
        let got = self.skip(raw.len() as u64)?.to_vec();
        if got != raw {
            return bad(format!("{what}: expected {} at {:#x}, found {}", hex(raw), self.pos - raw.len(), hex(&got)));
        }
        Ok(())
    }

    fn string(&mut self, where_: Vec<Value>, code: u32, args: &[u32]) -> Result<String> {
        let start = self.pos;
        let n = self.u32()?;
        let utf8 = self.utf8;
        let raw = self.skip(n as u64)?;
        let text = decode(raw, utf8).ok_or(Error::Unreadable)?;
        self.texts.push(Text {
            offset: start,
            size: n as usize,
            text: text.clone(),
            where_,
            code,
            args: args.to_vec(),
            extra: None,
        });
        Ok(text)
    }

    fn done(&self) -> Result<()> {
        if self.pos != self.data.len() {
            return bad(format!("{} unread bytes at the end (at {:#x})", self.data.len() - self.pos, self.pos));
        }
        Ok(())
    }

    fn route(&mut self) -> Result<()> {
        self.u8()?;
        let argc = self.u8()?;
        self.skip(4 * argc as u64)?;
        self.expect(b"\x01\x00", "route command end")
    }

    fn command(&mut self, where_: &[Value]) -> Result<()> {
        let argc = self.u8()? as i64 - 1;
        if argc < 0 {
            return bad(format!("bad command at {:#x}", self.pos - 1));
        }
        let code = self.u32()?;
        let args = (0..argc).map(|_| self.u32()).collect::<Result<Vec<_>>>()?;
        // values from 1,000,000 up name variables; option bit 0 means pixel-precise coordinates
        if code == 130
            && args.len() >= 5
            && args[0] == u32::MAX
            && args[1..4].iter().all(|v| *v < 1_000_000)
            && args[4] & 1 == 0
        {
            self.transfers.push([args[3], args[1], args[2]]);
        }
        self.u8()?;
        for i in 0..self.u8()? {
            self.string(with(where_, &[json!("str"), json!(i)]), code, &args)?;
        }
        let end = self.u8()?;
        if end == 0x01 {
            self.skip(5)?;
            self.u8()?;
            for _ in 0..self.u32()? {
                self.route()?;
            }
        } else if end != 0x00 {
            return bad(format!("command end byte {end:#x} at {:#x}", self.pos - 1));
        }
        if self.v35 {
            let n = self.u8()?;
            self.skip(n as u64)?;
        }
        Ok(())
    }

    fn commands(&mut self, where_: &[Value]) -> Result<()> {
        for i in 0..self.u32()? {
            self.command(&with(where_, &[json!("cmd"), json!(i)]))?;
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------- LZ4 (WOLF 3.5)
fn lz4_unpack(data: &[u8], at: usize) -> Result<Vec<u8>> {
    if at + 8 > data.len() {
        return bad("packed data header cut off");
    }
    let size = u32::from_le_bytes(data[at..at + 4].try_into().unwrap()) as usize;
    let packed = u32::from_le_bytes(data[at + 4..at + 8].try_into().unwrap()) as usize;
    let src = &data[at + 8..];
    if packed != src.len() {
        return bad(format!("packed data: {packed} bytes announced, {} present", src.len()));
    }
    let byte = |i: usize| src.get(i).copied().ok_or(Error::Unreadable); // Python: IndexError
    let mut out: Vec<u8> = Vec::new();
    let mut i = 0;
    while i < src.len() {
        let token = src[i];
        i += 1;
        let mut n = (token >> 4) as usize;
        if n == 15 {
            loop {
                let b = byte(i)?;
                i += 1;
                n += b as usize;
                if b != 255 {
                    break;
                }
            }
        }
        out.extend_from_slice(&src[i.min(src.len())..(i + n).min(src.len())]);
        i += n;
        if i >= src.len() {
            break;
        }
        let offset = byte(i)? as usize | (byte(i + 1)? as usize) << 8;
        i += 2;
        let mut m = (token & 15) as usize;
        if m == 15 {
            loop {
                let b = byte(i)?;
                i += 1;
                m += b as usize;
                if b != 255 {
                    break;
                }
            }
        }
        m += 4;
        if !(0 < offset && offset <= out.len()) {
            return bad("bad LZ4 data");
        }
        let start = out.len() - offset;
        for k in 0..m {
            out.push(out[start + k]);
        }
    }
    if out.len() != size {
        return bad(format!("packed data: {size} bytes announced, {} unpacked", out.len()));
    }
    Ok(out)
}

fn lz4_pack(body: &[u8]) -> Vec<u8> {
    let n = body.len();
    let mut block = vec![(n.min(15) as u8) << 4];
    if n >= 15 {
        let rest = n - 15;
        block.extend(std::iter::repeat_n(255u8, rest / 255));
        block.push((rest % 255) as u8);
    }
    block.extend_from_slice(body);
    let mut out = (n as u32).to_le_bytes().to_vec();
    out.extend((block.len() as u32).to_le_bytes());
    out.extend(block);
    out
}

// ---------------------------------------------------------------------- text encodings
/// fmt.decode: undecodable bytes are kept (`text::kept`), so the text is written back byte for byte around them.
pub fn decode(raw: &[u8], utf8: bool) -> Option<String> {
    let body = raw.strip_suffix(b"\x00").unwrap_or(raw);
    if utf8 {
        return Some(crate::text::utf8_keeping(body));
    }
    if let Some(s) = super::kirikiri::cp932(body) {
        return Some(s);
    }
    // one character at a time: a byte that starts no character Shift-JIS has is kept as it is
    let mut out = String::with_capacity(body.len());
    let mut i = 0;
    while i < body.len() {
        let lead = matches!(body[i], 0x81..=0x9f | 0xe0..=0xfc);
        let piece = body.get(i..i + if lead { 2 } else { 1 }).and_then(super::kirikiri::cp932);
        match piece.filter(|s| s.chars().count() == 1) {
            Some(s) => {
                out.push_str(&s);
                i += if lead { 2 } else { 1 };
            }
            None => {
                out.push(crate::text::kept(body[i]));
                i += 1;
            }
        }
    }
    Some(out)
}

const SJIS_SWAP: &[(char, &str)] = &[
    ('\u{2014}', "\u{2015}"),
    ('\u{2013}', "-"),
    ('\u{a0}', " "),
    ('\u{2212}', "-"),
    ('\u{301c}', "\u{ff5e}"),
    ('\u{b7}', "\u{30fb}"),
];

fn cp932_all(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    for c in s.chars() {
        out.extend(cp932_char(c)?);
    }
    Some(out)
}

/// fmt.encode: the text as stored (zero byte included). In Shift-JIS (Windows' cp932, as Python writes it: the
/// WHATWG encoder and `cp932_fixed`), a character it can't hold becomes a close one (é → e, — → ―) or '?'.
pub fn encode(text: &str, utf8: bool) -> Vec<u8> {
    use unicode_normalization::UnicodeNormalization;
    use unicode_normalization::char::canonical_combining_class;
    let mut out = if utf8 {
        crate::text::bytes_keeping(text)
    } else {
        let mut out = Vec::new();
        for c in text.chars() {
            if let Some(b) = crate::text::kept_byte(c) {
                out.push(b); // a byte that wasn't Shift-JIS, back as it was
                continue;
            }
            // the fallbacks are worked out only for a character Shift-JIS can't hold
            let got = cp932_char(c)
                .or_else(|| SJIS_SWAP.iter().find(|(k, _)| *k == c).and_then(|(_, v)| cp932_all(v)))
                .or_else(|| {
                    let plain: String = c.to_string().nfkd().filter(|x| canonical_combining_class(*x) == 0).collect();
                    if plain.is_empty() { None } else { cp932_all(&plain) }
                })
                .unwrap_or_else(|| b"?".to_vec());
            out.extend(got);
        }
        out
    };
    out.push(0);
    out
}

/// The text as it reads back after being stored in a file of this encoding.
pub fn storable(text: &str, utf8: bool) -> Option<String> {
    decode(&encode(text, utf8), utf8)
}

// ---------------------------------------------------------------------- maps
pub fn walk_map(data: &[u8]) -> Result<Walker> {
    if !data.starts_with(MAP_MAGIC) {
        return bad("not a WOLF map file");
    }
    let mut w = Walker::new(data, data[16] == UTF8_MARK);
    w.pos = 20;
    let version = w.u32()?;
    w.u8()?;
    if version >= 0x65 {
        w.unpack(25)?;
    }
    w.string(vec![json!("map"), json!("name")], 0, &[])?;
    w.u32()?;
    let (width, height) = (w.u32()? as u64, w.u32()? as u64);
    let events = w.u32()?;
    let mut layers = 3u64;
    if version >= 0x67 {
        w.v35 = true;
        w.u32()?;
        layers = w.u32()? as u64;
    }
    if w.utf8 && w.data.get(w.pos..w.pos + 4) == Some(b"\xff\xff\xff\xff") {
        w.skip(4)?;
    } else {
        w.skip(width * height * layers * 4)?;
    }
    let mut found = 0u32;
    loop {
        let mark = w.u8()?;
        if mark == 0x66 {
            break;
        }
        if mark != 0x6F {
            return bad(format!("event marker {mark:#x} at {:#x}", w.pos - 1));
        }
        w.expect(b"\x39\x30\x00\x00", "event start")?;
        let eid = w.u32()?;
        w.string(vec![json!("event"), json!(eid), json!("name")], 0, &[])?;
        w.u32()?;
        w.u32()?;
        let pages = w.u32()?;
        w.expect(b"\x00\x00\x00\x00", "event header")?;
        let mut page = 0u32;
        let m = loop {
            let m = w.u8()?;
            if m != 0x79 {
                break m;
            }
            walk_page(&mut w, &[json!("event"), json!(eid), json!("page"), json!(page)])?;
            page += 1;
        };
        if m != 0x70 || page != pages {
            return bad(format!("event {eid}: {page} of {pages} pages, end marker {m:#x}"));
        }
        found += 1;
    }
    if found != events {
        return bad(format!("{found} of {events} events read"));
    }
    w.done()?;
    Ok(w)
}

fn walk_page(w: &mut Walker, where_: &[Value]) -> Result<()> {
    w.u32()?;
    w.string(with(where_, &[json!("graphic")]), 0, &[])?;
    w.skip(4 + 37 + 4)?;
    w.u8()?;
    w.u8()?;
    for _ in 0..w.u32()? {
        w.route()?;
    }
    w.commands(where_)?;
    let features = w.u32()?;
    w.skip(3)?;
    if features > 3 {
        w.u8()?;
    }
    w.expect(b"\x7a", "page end")
}

// ---------------------------------------------------------------------- common events
pub fn walk_common_events(data: &[u8]) -> Result<Walker> {
    if data.len() < 11 || data[0] != 0 || data[1..6] != COMMON_MAGIC[..5] || data[7..10] != COMMON_MAGIC[6..] {
        return bad("not an unencrypted WOLF CommonEvent.dat");
    }
    let mut w = Walker::new(data, data[6] == UTF8_MARK);
    w.pos = 10;
    let version = w.u8()?;
    if CE_COMPRESSED.contains(&version) {
        w.unpack(11)?;
        w.v35 = true;
    }
    for _ in 0..w.u32()? {
        common_event(&mut w)?;
    }
    if w.u8()? < 0x89 {
        return bad("common events end byte");
    }
    w.done()?;
    Ok(w)
}

fn common_event(w: &mut Walker) -> Result<()> {
    w.expect(b"\x8e", "common event start")?;
    let cid = w.u32()?;
    let at = |more: &[Value]| with(&[json!("common"), json!(cid)], more);
    let trigger_at = w.pos;
    w.u32()?;
    w.skip(7)?;
    w.string(at(&[json!("name")]), 0, &[])?;
    let name = w.texts.len() - 1;
    let start = w.pos;
    w.commands(&at(&[]))?;
    let commands = (start, w.pos);
    w.string(at(&[json!("note2")]), 0, &[])?;
    w.string(at(&[json!("description")]), 0, &[])?;
    w.commons.push(CommonSpan { id: cid, trigger_at, name, description: w.texts.len() - 1, commands });
    w.expect(b"\x8f", "common event data")?;
    for i in 0..w.u32()? {
        w.string(at(&[json!("argname"), json!(i)]), 0, &[])?;
    }
    let n = w.u32()?;
    w.skip(n as u64)?;
    for i in 0..w.u32()? {
        for j in 0..w.u32()? {
            w.string(at(&[json!("argchoice"), json!(i), json!(j)]), 0, &[])?;
        }
    }
    for _ in 0..w.u32()? {
        let n = w.u32()?;
        w.skip(4 * n as u64)?;
    }
    w.skip(0x1D)?;
    for i in 0..100 {
        w.string(at(&[json!("varname"), json!(i)]), 0, &[])?;
    }
    w.expect(b"\x91", "common event end")?;
    w.string(at(&[json!("note")]), 0, &[])?;
    let m = w.u8()?;
    if m == 0x92 {
        w.string(at(&[json!("returnname")]), 0, &[])?;
        w.u32()?;
        w.expect(b"\x92", "common event return value")?;
    } else if m != 0x91 {
        return bad(format!("common event {cid}: end byte {m:#x}"));
    }
    Ok(())
}

// ---------------------------------------------------------------------- databases (.project + .dat)
pub struct DbType {
    pub name: String,
    pub fields: Vec<String>,
    pub data_names: Vec<String>,
}

pub fn walk_project(data: &[u8], utf8: bool) -> Result<(Walker, Vec<DbType>)> {
    let mut w = Walker::new(data, utf8);
    let mut types = Vec::new();
    for t in 0..w.u32()? {
        let ty = |more: &[Value]| with(&[json!("type"), json!(t)], more);
        let name = w.string(ty(&[json!("name")]), 0, &[])?;
        let mut fields = Vec::new();
        for i in 0..w.u32()? {
            fields.push(w.string(ty(&[json!("field"), json!(i)]), 0, &[])?);
        }
        let mut names = Vec::new();
        for i in 0..w.u32()? {
            names.push(w.string(ty(&[json!("data"), json!(i), json!("name")]), 0, &[])?);
        }
        w.string(ty(&[json!("description")]), 0, &[])?;
        let n = w.u32()?;
        w.skip(n as u64)?;
        for i in 0..w.u32()? {
            w.string(ty(&[json!("fieldnote"), json!(i)]), 0, &[])?;
        }
        for i in 0..w.u32()? {
            for j in 0..w.u32()? {
                w.string(ty(&[json!("fieldchoice"), json!(i), json!(j)]), 0, &[])?;
            }
        }
        for _ in 0..w.u32()? {
            let n = w.u32()?;
            w.skip(4 * n as u64)?;
        }
        let n = w.u32()?;
        w.skip(4 * n as u64)?;
        types.push(DbType { name, fields, data_names: names });
    }
    w.done()?;
    Ok((w, types))
}

/// Whether a database .dat holds UTF-8 strings (else Shift-JIS).
pub fn db_utf8(dat: &[u8]) -> Result<bool> {
    if dat.len() < 11 || dat[0] != 0 || dat[1..6] != DB_MAGIC[..5] || dat[7..10] != DB_MAGIC[6..] {
        return bad("not an unencrypted WOLF database .dat");
    }
    Ok(dat[6] == UTF8_MARK)
}

pub fn walk_dat(data: &[u8], types: &[DbType]) -> Result<Walker> {
    let mut w = Walker::new(data, db_utf8(data)?);
    if data[10] == DB_COMPRESSED {
        w.unpack(11)?;
    }
    w.pos = 11;
    if w.u32()? as usize != types.len() {
        return bad("database .dat and .project have a different number of types");
    }
    for (t, typ) in types.iter().enumerate() {
        w.expect(b"\xfe\xff\xff\xff", "database type start")?;
        let kind = w.u32()?;
        let nfields = w.u32()?;
        if kind == 0x1D4C0 {
            w.string(vec![json!("type"), json!(t), json!("extra")], 0, &[])?;
        }
        let kinds = (0..nfields).map(|_| w.u32()).collect::<Result<Vec<_>>>()?;
        let ndata = w.u32()? as usize;
        // a field numbered 2000+n holds the n-th string of each entry, 1000+n the n-th number
        let mut by_slot: indexmap::IndexMap<u32, usize> = indexmap::IndexMap::new();
        for (i, k) in kinds.iter().enumerate() {
            if *k >= 2000 {
                by_slot.insert(k - 2000, i);
            }
        }
        let numbers = kinds.len() - by_slot.len();
        for d in 0..ndata.min(typ.data_names.len()) {
            w.skip(4 * numbers as u64)?;
            for slot in 0..by_slot.len() {
                let fi = by_slot.get(&(slot as u32)).map_or(-1, |i| *i as i64);
                w.string(vec![json!("type"), json!(t), json!("data"), json!(d), json!("field"), json!(fi)], 0, &[])?;
                let field =
                    if fi >= 0 { typ.fields.get(fi as usize).cloned().unwrap_or_default() } else { String::new() };
                w.texts.last_mut().unwrap().extra =
                    Some(Extra { typ: typ.name.clone(), field, data: typ.data_names[d].clone(), slot });
            }
        }
    }
    w.u8()?;
    w.done()?;
    Ok(w)
}

// ---------------------------------------------------------------------- writing
/// The file as stored, with the strings at the given offsets replaced; packed files are packed again.
pub fn write(w: &Walker, new: &std::collections::HashMap<usize, String>) -> Vec<u8> {
    let mut texts: Vec<&Text> = w.texts.iter().collect();
    texts.sort_by_key(|t| t.offset);
    let mut body = Vec::new();
    let mut last = 0;
    for t in texts {
        let Some(s) = new.get(&t.offset) else { continue };
        let raw = encode(s, w.utf8);
        body.extend_from_slice(&w.data[last..t.offset]);
        body.extend((raw.len() as u32).to_le_bytes());
        body.extend(raw);
        last = t.offset + 4 + t.size;
    }
    body.extend_from_slice(&w.data[last..]);
    pack(w, body)
}

/// Whether commands carry WOLF 3.5's extra field (one more length-prefixed block after each command).
pub fn has_extra(w: &Walker) -> bool {
    w.v35
}

/// The file as stored for an unpacked body (`w.data` with changes): packed again if the file was packed.
pub fn pack(w: &Walker, body: Vec<u8>) -> Vec<u8> {
    match w.packed_at {
        None => body,
        Some(at) => {
            let mut out = body[..at].to_vec();
            out.extend(lz4_pack(&body[at..]));
            out
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lz4_round_trip() {
        let body: Vec<u8> = (0..300u32).map(|i| (i % 7) as u8).collect();
        let packed = lz4_pack(&body);
        assert_eq!(lz4_unpack(&packed, 0).unwrap(), body);
        // a match that repeats the last bytes (overlapping copy)
        let src = [0x13, b'a', 1, 0];
        let mut data = 4u32.to_le_bytes().to_vec();
        data.extend((src.len() as u32).to_le_bytes());
        data.extend(src);
        assert_eq!(lz4_unpack(&data, 0), bad("packed data: 4 bytes announced, 8 unpacked"));
    }

    #[test]
    fn shift_jis_fallbacks() {
        assert_eq!(encode("é—a", false), b"e\x81\x5ca\x00");
        assert_eq!(encode("\u{a5}", false), b"?\x00");
        assert_eq!(decode(b"\x82\xa0\x00", false).as_deref(), Some("あ"));
    }

    #[test]
    fn bytes_that_are_not_shift_jis_come_back_unchanged() {
        // a lead byte with a bad trail byte, a lone lead byte at the end
        let raw = b"\x82\xa0\x85\x20ok\x82\x00";
        let text = decode(raw, false).unwrap();
        assert!(text.starts_with('あ') && text.contains("ok"));
        assert_eq!(encode(&text, false), raw);
        // the same in a UTF-8 game, and a translation keeping the odd byte
        let raw = b"caf\xe9 \xe3\x81\x82\x00";
        let text = decode(raw, true).unwrap();
        assert_eq!(encode(&text, true), raw);
        assert_eq!(encode(&text.replace('あ', "A"), true), b"caf\xe9 A\x00");
    }
}
