//! YU-RIS compiled scripts (gametl/adapters/yuris/ybn.py): the command table (`ysc.ybn`), scripts (`yst*.ybn`, four
//! XOR-ed sections: instructions, arguments, resources, line numbers), the script list and the label list. A script
//! stays valid when its strings change length as long as the jump offsets are recomputed (`Script::write`).
//! Something the Python engine reads differently (text that isn't Shift-JIS, a cut-off table) gives `Error::Unreadable`.
use indexmap::IndexMap;
use std::collections::HashMap;

const KEYS: [[u8; 4]; 2] = [[0xd3, 0x6f, 0xac, 0x96], [0x4a, 0x02, 0xb4, 0x07]];
pub const JUMPS: &[&str] = &["IF", "ELSE", "LOOP"];
pub const STRING: u8 = b'M';

#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    /// ybn.YBNError (its message)
    Ybn(String),
    Unreadable,
}

type Result<T> = std::result::Result<T, Error>;

fn bad<T>(m: &str) -> Result<T> {
    Err(Error::Ybn(m.into()))
}

fn u16_at(b: &[u8], at: usize) -> Result<u16> {
    b.get(at..at + 2).map(|s| u16::from_le_bytes(s.try_into().unwrap())).ok_or(Error::Unreadable)
}

fn u32_at(b: &[u8], at: usize) -> Result<u32> {
    b.get(at..at + 4).map(|s| u32::from_le_bytes(s.try_into().unwrap())).ok_or(Error::Unreadable)
}

fn sjis(raw: &[u8]) -> Result<String> {
    super::kirikiri::cp932(raw).ok_or(Error::Unreadable)
}

pub fn xor(data: &[u8], key: &[u8; 4]) -> Vec<u8> {
    data.iter().enumerate().map(|(i, b)| b ^ key[i % 4]).collect()
}

pub struct Command {
    pub name: String,
    pub args: Vec<String>,
}

fn zero_from(data: &[u8], pos: usize) -> Result<usize> {
    data.get(pos..).and_then(|s| s.iter().position(|b| *b == 0)).map(|i| pos + i).ok_or(Error::Unreadable)
}

/// The command table (`ysc.ybn`).
pub fn commands(data: &[u8]) -> Result<Vec<Command>> {
    if data.get(..4) != Some(b"YSCM") {
        return bad("ysc.ybn is not a YU-RIS command table");
    }
    let n = u32_at(data, 8)?;
    let (mut pos, mut out) = (16, Vec::new());
    for _ in 0..n {
        let end = zero_from(data, pos)?;
        let name = sjis(&data[pos..end])?;
        let count = *data.get(end + 1).ok_or(Error::Unreadable)?;
        pos = end + 2;
        let mut args = Vec::new();
        for _ in 0..count {
            let end = zero_from(data, pos)?;
            args.push(sjis(&data[pos..end])?);
            pos = end + 3;
        }
        out.push(Command { name, args });
    }
    Ok(out)
}

// ---------------------------------------------------------------------- expressions
pub fn tokens(raw: &[u8]) -> Result<Vec<(u8, Vec<u8>)>> {
    let (mut out, mut i) = (Vec::new(), 0);
    while i < raw.len() {
        if i + 3 > raw.len() {
            return bad("an expression ends inside a token");
        }
        let n = u16_at(raw, i + 1)? as usize;
        out.push((raw[i], raw[i + 3..(i + 3 + n).min(raw.len())].to_vec()));
        i += 3 + n;
    }
    if i != raw.len() {
        return bad("an expression ends inside a token");
    }
    Ok(out)
}

pub fn join_tokens(toks: &[(u8, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::new();
    for (op, p) in toks {
        out.push(*op);
        out.extend((p.len() as u16).to_le_bytes());
        out.extend(p);
    }
    out
}

/// The text of a quoted string literal token: None when it isn't one, Err when it isn't Shift-JIS.
pub fn literal(payload: &[u8]) -> Result<Option<String>> {
    if payload.len() >= 2 && matches!(payload[0], b'"' | b'\'') && payload[payload.len() - 1] == payload[0] {
        return sjis(&payload[1..payload.len() - 1]).map(Some);
    }
    Ok(None)
}

pub fn quote(text: &[u8], like: &[u8]) -> Vec<u8> {
    let q = like.first().copied().unwrap_or(b'"');
    let mut out = vec![q];
    out.extend_from_slice(text);
    out.push(q);
    out
}

// ---------------------------------------------------------------------- scripts
#[derive(Clone)]
pub struct Arg {
    pub id: u16,
    pub typ: u16,
    pub size: u32,
    pub offset: u32,
}

pub struct Instr {
    pub op: u8,
    pub extra: u16,
    pub args: Vec<Arg>,
}

pub struct Script {
    version: u32,
    pad: u32,
    key: [u8; 4],
    pub res: Vec<u8>,
    lines: Vec<u8>,
    pub instrs: Vec<Instr>,
}

/// collections.Counter(...).most_common(1)[0][0]: the most frequent byte, the first seen on a tie.
fn most_common(bytes: impl Iterator<Item = u8>) -> Option<u8> {
    let mut counts: IndexMap<u8, usize> = IndexMap::new();
    for b in bytes {
        *counts.entry(b).or_default() += 1;
    }
    let best = counts.values().copied().max()?;
    counts.into_iter().find(|(_, n)| *n == best).map(|(b, _)| b)
}

impl Script {
    pub fn parse(data: &[u8], cmds: &[Command]) -> Result<Script> {
        if data.get(..4) != Some(b"YSTB") || data.len() < 32 {
            return bad("not a YU-RIS script");
        }
        let h: Vec<u32> = (0..7).map(|k| u32_at(data, 4 + 4 * k)).collect::<Result<_>>()?;
        let (version, n, code, args, res, lines, pad) =
            (h[0], h[1] as u64, h[2] as u64, h[3] as u64, h[4] as u64, h[5] as u64, h[6]);
        if code != n * 4 || 32 + code + args + res + lines != data.len() as u64 || args % 12 != 0 {
            return bad("unknown YU-RIS script layout");
        }
        let (code, args, res) = (code as usize, args as usize, res as usize);
        let raw = [
            &data[32..32 + code],
            &data[32 + code..32 + code + args],
            &data[32 + code + args..32 + code + args + res],
            &data[32 + code + args + res..],
        ];
        let key = Self::key(&raw, n as usize)?;
        let (c, a) = (xor(raw[0], &key), xor(raw[1], &key));
        let mut instrs = Vec::new();
        let mut k = 0;
        for i in 0..n as usize {
            let (op, count, extra) = (c[i * 4], c[i * 4 + 1], u16_at(&c, i * 4 + 2)?);
            if op as usize >= cmds.len() {
                return bad("an instruction names a command that doesn't exist");
            }
            let mut list = Vec::new();
            for j in 0..count as usize {
                let at = (k + j) * 12;
                list.push(Arg {
                    id: u16_at(&a, at)?,
                    typ: u16_at(&a, at + 2)?,
                    size: u32_at(&a, at + 4)?,
                    offset: u32_at(&a, at + 8)?,
                });
            }
            instrs.push(Instr { op, extra, args: list });
            k += count as usize;
        }
        Ok(Script { version, pad, key, res: xor(raw[2], &key), lines: xor(raw[3], &key), instrs })
    }

    fn key(raw: &[&[u8]; 4], n: usize) -> Result<[u8; 4]> {
        let mut derived = [0u8; 4];
        let (lines, args) = (raw[3], raw[1]);
        for (p, k) in derived.iter_mut().enumerate().skip(1) {
            if !lines.is_empty() {
                *k = most_common(lines.iter().skip(p).step_by(4).copied()).ok_or(Error::Unreadable)?;
            }
        }
        if !args.is_empty() {
            derived[0] = most_common(args.iter().step_by(12).copied()).ok_or(Error::Unreadable)?;
        }
        for key in KEYS.iter().chain([&derived]) {
            let (c, a) = (xor(raw[0], key), xor(raw[1], key));
            let total: u64 = (0..n).map(|i| c[i * 4 + 1] as u64).sum();
            if total * 12 != a.len() as u64 {
                continue;
            }
            let fits = (0..a.len() / 12).all(|j| {
                let at = j * 12;
                let (off, size, typ) =
                    (u32_at(&a, at + 8).unwrap(), u32_at(&a, at + 4).unwrap(), u16_at(&a, at + 2).unwrap());
                off as u64 + size as u64 <= raw[2].len() as u64 || typ == 0
            });
            if fits {
                return Ok(*key);
            }
        }
        bad("the script's key couldn't be found")
    }

    pub fn name<'a>(&self, cmds: &'a [Command], i: usize) -> &'a str {
        &cmds[self.instrs[i].op as usize].name
    }

    pub fn arg_name(&self, cmds: &[Command], i: usize, j: usize) -> String {
        let a = &self.instrs[i].args[j];
        let names = &cmds[self.instrs[i].op as usize].args;
        names.get(a.id as usize).cloned().unwrap_or_else(|| a.id.to_string())
    }

    pub fn is_jump(&self, cmds: &[Command], i: usize, j: usize) -> bool {
        let nm = self.name(cmds, i);
        (JUMPS.contains(&nm) && self.instrs[i].args[j].typ == 0) || nm == "RETURNCODE"
    }

    pub fn value(&self, i: usize, j: usize) -> &[u8] {
        let a = &self.instrs[i].args[j];
        let start = (a.offset as usize).min(self.res.len());
        &self.res[start..(a.offset as usize + a.size as usize).min(self.res.len())]
    }

    /// The script with some argument resources replaced ((instruction, argument) → bytes).
    pub fn write(&self, cmds: &[Command], new: &HashMap<(usize, usize), Vec<u8>>) -> Result<Vec<u8>> {
        let mut res: Vec<u8> = Vec::new();
        let mut moved: HashMap<u32, u32> = HashMap::new();
        let mut cursor = 0u32;
        let mut placed: HashMap<(usize, usize), (u32, u32)> = HashMap::new();
        for (i, ins) in self.instrs.iter().enumerate() {
            moved.entry(cursor).or_insert(res.len() as u32);
            for (j, a) in ins.args.iter().enumerate() {
                if self.is_jump(cmds, i, j) {
                    continue;
                }
                if a.offset != cursor {
                    return bad("this script's resources aren't laid out in argument order");
                }
                cursor = a.offset + a.size;
                let data = new.get(&(i, j)).map_or_else(|| self.value(i, j).to_vec(), Clone::clone);
                placed.insert((i, j), (res.len() as u32, data.len() as u32));
                res.extend(data);
            }
        }
        moved.entry(cursor).or_insert(res.len() as u32);
        let (mut code, mut args) = (Vec::new(), Vec::new());
        for (i, ins) in self.instrs.iter().enumerate() {
            code.push(ins.op);
            code.push(ins.args.len() as u8);
            code.extend(ins.extra.to_le_bytes());
            for (j, a) in ins.args.iter().enumerate() {
                let (off, n) = if let Some(p) = placed.get(&(i, j)) {
                    *p
                } else if self.is_jump(cmds, i, j) && self.name(cmds, i) != "RETURNCODE" {
                    match moved.get(&a.offset) {
                        Some(m) => (*m, a.size),
                        None => return bad("a jump points into the middle of an instruction"),
                    }
                } else {
                    (a.offset, a.size)
                };
                args.extend(a.id.to_le_bytes());
                args.extend(a.typ.to_le_bytes());
                args.extend(n.to_le_bytes());
                args.extend(off.to_le_bytes());
            }
        }
        let mut out = b"YSTB".to_vec();
        for v in [
            self.version,
            self.instrs.len() as u32,
            code.len() as u32,
            args.len() as u32,
            res.len() as u32,
            self.lines.len() as u32,
            self.pad,
        ] {
            out.extend(v.to_le_bytes());
        }
        for s in [&code, &args, &res, &self.lines] {
            out.extend(xor(s, &self.key));
        }
        Ok(out)
    }

    pub fn line(&self, i: usize) -> u32 {
        u32_at(&self.lines, i * 4).unwrap_or(0)
    }
}

/// `yst_list.ybn`: script number → source file name.
pub fn script_list(data: &[u8]) -> Result<HashMap<u32, String>> {
    if data.get(..4) != Some(b"YSTL") {
        return bad("yst_list.ybn is not a YU-RIS script list");
    }
    let n = u32_at(data, 8)?;
    let (mut pos, mut out) = (12, HashMap::new());
    for _ in 0..n {
        let (idx, size) = (u32_at(data, pos)?, u32_at(data, pos + 4)? as usize);
        let raw = data.get(pos + 8..(pos + 8 + size).min(data.len())).unwrap_or(&[]);
        out.insert(idx, sjis(raw)?);
        pos += 8 + size + 16;
    }
    Ok(out)
}

/// `ysl.ybn`: label → (script number, instruction index).
pub fn labels(data: &[u8]) -> Result<IndexMap<String, (u16, u32)>> {
    if data.get(..4) != Some(b"YSLB") {
        return bad("ysl.ybn is not a YU-RIS label list");
    }
    let n = u32_at(data, 8)?;
    let (mut pos, mut out) = (12 + 256 * 4, IndexMap::new());
    for _ in 0..n {
        let size = *data.get(pos).ok_or(Error::Unreadable)? as usize;
        let name = sjis(data.get(pos + 1..(pos + 1 + size).min(data.len())).unwrap_or(&[]))?;
        let at = pos + 1 + size;
        let (ip, script) = (u32_at(data, at + 4)?, u16_at(data, at + 8)?);
        u16_at(data, at + 10)?;
        out.insert(name, (script, ip));
        pos += 1 + size + 12;
    }
    Ok(out)
}
