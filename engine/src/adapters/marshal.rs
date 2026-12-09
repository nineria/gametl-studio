//! Ruby Marshal 4.8 (RPG Maker XP / VX / VX Ace data files), read and written (gametl/adapters/rgss/marshal.py).
//! Every object lives once in `Doc::nodes`; a value that appears again is a `V::Ref` to it, and is written back as a
//! link the way Ruby (and the Python engine) does: an object gets its number when it starts. Floats keep their text,
//! classes with their own dump format keep their bytes, so a file loads and dumps back byte for byte.

pub type Sym = Vec<u8>;
pub type Ivars = Vec<(Sym, V)>;

#[derive(Debug, Clone, PartialEq)]
pub enum V {
    Nil,
    True,
    False,
    Int(i64),
    Sym(Sym),
    /// an object in `Doc::nodes`
    Ref(usize),
}

#[derive(Debug, Clone)]
pub enum Node {
    Str {
        data: Vec<u8>,
        ivars: Option<Ivars>,
    },
    Float(Vec<u8>),
    Big {
        sign: u8,
        raw: Vec<u8>,
    },
    Array {
        items: Vec<V>,
        ivars: Option<Ivars>,
    },
    Hash {
        pairs: Vec<(V, V)>,
        default: Option<V>,
        ivars: Option<Ivars>,
    },
    Object {
        cls: Sym,
        ivars: Ivars,
    },
    User {
        cls: Sym,
        data: Vec<u8>,
        ivars: Option<Ivars>,
    },
    UserMarshal {
        cls: Sym,
        value: V,
    },
    Struct {
        cls: Sym,
        members: Ivars,
    },
    Regexp {
        source: Vec<u8>,
        options: u8,
        ivars: Option<Ivars>,
    },
    /// 'e' and 'C' are no objects of their own: never linked
    Extended {
        module: Sym,
        value: V,
    },
    UserClass {
        cls: Sym,
        value: V,
    },
    ClassRef {
        kind: u8,
        name: Vec<u8>,
    },
}

impl Node {
    fn linkable(&self) -> bool {
        !matches!(self, Node::Extended { .. } | Node::UserClass { .. })
    }
}

pub struct Doc {
    pub nodes: Vec<Node>,
    pub root: V,
}

pub type Result<T> = std::result::Result<T, String>;

// ---------------------------------------------------------------------- reading
struct Reader<'a> {
    d: &'a [u8],
    p: usize,
    syms: Vec<Sym>,
    objs: Vec<usize>,
    nodes: Vec<Node>,
}

impl Reader<'_> {
    fn byte(&mut self) -> Result<u8> {
        let b = *self.d.get(self.p).ok_or("unexpected end of data")?;
        self.p += 1;
        Ok(b)
    }

    fn take(&mut self, n: usize) -> Result<Vec<u8>> {
        if self.p + n > self.d.len() {
            return Err("unexpected end of data".into());
        }
        self.p += n;
        Ok(self.d[self.p - n..self.p].to_vec())
    }

    fn long(&mut self) -> Result<i64> {
        let c = self.byte()? as i8 as i64;
        Ok(match c {
            0 => 0,
            5..=127 => c - 5,
            -128..=-5 => c + 5,
            1..=4 => {
                let b = self.take(c as usize)?;
                b.iter().rev().fold(0i64, |a, &x| (a << 8) | x as i64)
            }
            _ => {
                let n = (-c) as usize;
                let b = self.take(n)?;
                b.iter().rev().fold(0i64, |a, &x| (a << 8) | x as i64) - (1i64 << (8 * n))
            }
        })
    }

    fn len(&mut self) -> Result<usize> {
        let n = self.long()?;
        usize::try_from(n).map_err(|_| "negative length".to_string())
    }

    fn raw_string(&mut self) -> Result<Vec<u8>> {
        let n = self.len()?;
        self.take(n)
    }

    fn symbol(&mut self) -> Result<Sym> {
        match self.byte()? {
            b':' => {
                let s = self.raw_string()?;
                self.syms.push(s.clone());
                Ok(s)
            }
            b';' => {
                let i = self.len()?;
                self.syms.get(i).cloned().ok_or_else(|| "bad symbol link".into())
            }
            b'I' => {
                // a symbol with an encoding: Ruby keeps it with the name
                let s = self.symbol()?;
                for _ in 0..self.len()? {
                    self.symbol()?;
                    self.value()?;
                }
                Ok(s)
            }
            _ => Err(format!("symbol expected at {}", self.p - 1)),
        }
    }

    fn register(&mut self, n: Node) -> V {
        let i = self.nodes.len();
        self.nodes.push(n);
        self.objs.push(i);
        V::Ref(i)
    }

    fn ivars(&mut self) -> Result<Ivars> {
        let n = self.len()?;
        let mut out = Vec::with_capacity(n);
        for _ in 0..n {
            let k = self.symbol()?;
            out.push((k, self.value()?));
        }
        Ok(out)
    }

    fn value(&mut self) -> Result<V> {
        let t = self.byte()?;
        Ok(match t {
            b'0' => V::Nil,
            b'T' => V::True,
            b'F' => V::False,
            b'i' => V::Int(self.long()?),
            b':' | b';' => {
                self.p -= 1;
                V::Sym(self.symbol()?)
            }
            b'@' => {
                let i = self.len()?;
                V::Ref(*self.objs.get(i).ok_or("bad object link")?)
            }
            b'I' => {
                let obj = self.value()?;
                let iv = self.ivars()?;
                let V::Ref(i) = obj else { return Err("unexpected symbol ivars".into()) };
                match &mut self.nodes[i] {
                    Node::Str { ivars, .. } | Node::Regexp { ivars, .. } | Node::User { ivars, .. } => {
                        *ivars = Some(iv)
                    }
                    Node::Array { ivars, .. } | Node::Hash { ivars, .. } => *ivars = Some(iv),
                    Node::Object { ivars, .. } => *ivars = iv,
                    _ => return Err("instance variables on an object that can't have them".into()),
                }
                obj
            }
            b'"' => {
                let s = self.raw_string()?;
                self.register(Node::Str { data: s, ivars: None })
            }
            b'f' => {
                let s = self.raw_string()?;
                self.register(Node::Float(s))
            }
            b'l' => {
                let sign = self.byte()?;
                let n = self.len()?;
                let raw = self.take(2 * n)?;
                self.register(Node::Big { sign, raw })
            }
            b'[' => {
                let v = self.register(Node::Array { items: Vec::new(), ivars: None });
                let V::Ref(i) = v else { unreachable!() };
                let n = self.len()?;
                let mut items = Vec::with_capacity(n);
                for _ in 0..n {
                    items.push(self.value()?);
                }
                if let Node::Array { items: slot, .. } = &mut self.nodes[i] {
                    *slot = items;
                }
                v
            }
            b'{' | b'}' => {
                let v = self.register(Node::Hash { pairs: Vec::new(), default: None, ivars: None });
                let V::Ref(i) = v else { unreachable!() };
                let mut pairs = Vec::new();
                for _ in 0..self.len()? {
                    let k = self.value()?;
                    pairs.push((k, self.value()?));
                }
                let default = if t == b'}' { Some(self.value()?) } else { None };
                if let Node::Hash { pairs: p, default: d, .. } = &mut self.nodes[i] {
                    *p = pairs;
                    *d = default;
                }
                v
            }
            b'o' => {
                let cls = self.symbol()?;
                let v = self.register(Node::Object { cls, ivars: Vec::new() });
                let V::Ref(i) = v else { unreachable!() };
                let iv = self.ivars()?;
                if let Node::Object { ivars, .. } = &mut self.nodes[i] {
                    *ivars = iv;
                }
                v
            }
            b'u' => {
                let cls = self.symbol()?;
                let data = self.raw_string()?;
                self.register(Node::User { cls, data, ivars: None })
            }
            b'U' => {
                let cls = self.symbol()?;
                let v = self.register(Node::UserMarshal { cls, value: V::Nil });
                let V::Ref(i) = v else { unreachable!() };
                let inner = self.value()?;
                if let Node::UserMarshal { value, .. } = &mut self.nodes[i] {
                    *value = inner;
                }
                v
            }
            b'S' => {
                let cls = self.symbol()?;
                let v = self.register(Node::Struct { cls, members: Vec::new() });
                let V::Ref(i) = v else { unreachable!() };
                let m = self.ivars()?;
                if let Node::Struct { members, .. } = &mut self.nodes[i] {
                    *members = m;
                }
                v
            }
            b'/' => {
                let source = self.raw_string()?;
                let options = self.byte()?;
                self.register(Node::Regexp { source, options, ivars: None })
            }
            b'e' => {
                let module = self.symbol()?;
                let value = self.value()?;
                self.nodes.push(Node::Extended { module, value });
                V::Ref(self.nodes.len() - 1)
            }
            b'C' => {
                let cls = self.symbol()?;
                let value = self.value()?;
                self.nodes.push(Node::UserClass { cls, value });
                V::Ref(self.nodes.len() - 1)
            }
            b'c' | b'm' | b'M' => {
                let name = self.raw_string()?;
                self.register(Node::ClassRef { kind: t, name })
            }
            other => return Err(format!("unknown Marshal type {:?} at {}", other as char, self.p - 1)),
        })
    }
}

pub fn loads(data: &[u8]) -> Result<Doc> {
    if !data.starts_with(b"\x04\x08") {
        return Err("not a Ruby Marshal 4.8 file".into());
    }
    let mut r = Reader { d: data, p: 2, syms: Vec::new(), objs: Vec::new(), nodes: Vec::new() };
    let root = r.value()?;
    if r.p != data.len() {
        return Err(format!("{} bytes left after the data", data.len() - r.p));
    }
    Ok(Doc { nodes: r.nodes, root })
}

// ---------------------------------------------------------------------- writing
struct Writer<'a> {
    out: Vec<u8>,
    syms: std::collections::HashMap<Sym, usize>,
    objs: std::collections::HashMap<usize, usize>,
    nodes: &'a [Node],
}

impl Writer<'_> {
    fn long(&mut self, n: i64) -> Result<()> {
        if n == 0 {
            self.out.push(0);
        } else if 0 < n && n < 123 {
            self.out.push((n + 5) as u8);
        } else if -124 < n && n < 0 {
            self.out.push(((n - 5) & 0xff) as u8);
        } else {
            // 1-4 bytes, the fewest that hold n (Ruby's w_long)
            let size = (1..5)
                .find(|&s| (0 <= n && n < 1i64 << (8 * s)) || (-(1i64 << (8 * s)) <= n && n < 0))
                .ok_or("a number too big for Marshal")?;
            self.out.push(if n >= 0 { size as u8 } else { (256 - size) as u8 });
            let m = n & ((1i64 << (8 * size)) - 1);
            self.out.extend(&m.to_le_bytes()[..size as usize]);
        }
        Ok(())
    }

    fn raw_string(&mut self, b: &[u8]) -> Result<()> {
        self.long(b.len() as i64)?;
        self.out.extend_from_slice(b);
        Ok(())
    }

    fn symbol(&mut self, s: &[u8]) -> Result<()> {
        if let Some(&i) = self.syms.get(s) {
            self.out.push(b';');
            self.long(i as i64)
        } else {
            self.syms.insert(s.to_vec(), self.syms.len());
            self.out.push(b':');
            self.raw_string(s)
        }
    }

    fn ivars_tail(&mut self, iv: &[(Sym, V)]) -> Result<()> {
        self.long(iv.len() as i64)?;
        for (k, v) in iv {
            self.symbol(k)?;
            self.value(v)?;
        }
        Ok(())
    }

    fn value(&mut self, v: &V) -> Result<()> {
        match v {
            V::Nil => self.out.push(b'0'),
            V::True => self.out.push(b'T'),
            V::False => self.out.push(b'F'),
            V::Sym(s) => self.symbol(s)?,
            V::Int(n) => {
                if -(1i64 << 30) <= *n && *n < (1i64 << 30) {
                    self.out.push(b'i');
                    self.long(*n)?;
                } else {
                    return Err("plain big integers are not written; keep RBignum".into());
                }
            }
            V::Ref(i) => {
                let node = &self.nodes[*i];
                if node.linkable() {
                    if let Some(&k) = self.objs.get(i) {
                        self.out.push(b'@');
                        return self.long(k as i64);
                    }
                    self.objs.insert(*i, self.objs.len());
                }
                self.node(node)?;
            }
        }
        Ok(())
    }

    fn node(&mut self, n: &Node) -> Result<()> {
        match n {
            Node::Str { data, ivars } => {
                if ivars.is_some() {
                    self.out.push(b'I');
                }
                self.out.push(b'"');
                self.raw_string(data)?;
                if let Some(iv) = ivars {
                    self.ivars_tail(iv)?;
                }
            }
            Node::Float(raw) => {
                self.out.push(b'f');
                self.raw_string(raw)?;
            }
            Node::Big { sign, raw } => {
                self.out.push(b'l');
                self.out.push(*sign);
                self.long((raw.len() / 2) as i64)?;
                self.out.extend_from_slice(raw);
            }
            Node::Array { items, ivars } => {
                let with = ivars.as_ref().is_some_and(|iv| !iv.is_empty());
                if with {
                    self.out.push(b'I');
                }
                self.out.push(b'[');
                self.long(items.len() as i64)?;
                for x in items {
                    self.value(x)?;
                }
                if with {
                    self.ivars_tail(ivars.as_ref().unwrap())?;
                }
            }
            Node::Hash { pairs, default, ivars } => {
                let with = ivars.as_ref().is_some_and(|iv| !iv.is_empty());
                if with {
                    self.out.push(b'I');
                }
                self.out.push(if default.is_some() { b'}' } else { b'{' });
                self.long(pairs.len() as i64)?;
                for (k, x) in pairs {
                    self.value(k)?;
                    self.value(x)?;
                }
                if let Some(d) = default {
                    self.value(d)?;
                }
                if with {
                    self.ivars_tail(ivars.as_ref().unwrap())?;
                }
            }
            Node::Object { cls, ivars } => {
                self.out.push(b'o');
                self.symbol(cls)?;
                self.ivars_tail(ivars)?;
            }
            Node::User { cls, data, ivars } => {
                if ivars.is_some() {
                    self.out.push(b'I');
                }
                self.out.push(b'u');
                self.symbol(cls)?;
                self.raw_string(data)?;
                if let Some(iv) = ivars {
                    self.ivars_tail(iv)?;
                }
            }
            Node::UserMarshal { cls, value } => {
                self.out.push(b'U');
                self.symbol(cls)?;
                self.value(value)?;
            }
            Node::Struct { cls, members } => {
                self.out.push(b'S');
                self.symbol(cls)?;
                self.ivars_tail(members)?;
            }
            Node::Regexp { source, options, ivars } => {
                if ivars.is_some() {
                    self.out.push(b'I');
                }
                self.out.push(b'/');
                self.raw_string(source)?;
                self.out.push(*options);
                if let Some(iv) = ivars {
                    self.ivars_tail(iv)?;
                }
            }
            Node::Extended { module, value } => {
                self.out.push(b'e');
                self.symbol(module)?;
                self.value(value)?;
            }
            Node::UserClass { cls, value } => {
                self.out.push(b'C');
                self.symbol(cls)?;
                self.value(value)?;
            }
            Node::ClassRef { kind, name } => {
                self.out.push(*kind);
                self.raw_string(name)?;
            }
        }
        Ok(())
    }
}

pub fn dumps(doc: &Doc) -> Result<Vec<u8>> {
    let mut w =
        Writer { out: b"\x04\x08".to_vec(), syms: Default::default(), objs: Default::default(), nodes: &doc.nodes };
    w.value(&doc.root)?;
    Ok(w.out)
}

// ---------------------------------------------------------------------- using it
impl Doc {
    pub fn node(&self, v: &V) -> Option<&Node> {
        match v {
            V::Ref(i) => self.nodes.get(*i),
            _ => None,
        }
    }

    /// An object's instance variable, by name with or without its "@" (RObject.get).
    pub fn get(&self, v: &V, name: &str) -> Option<V> {
        let want = if name.starts_with('@') { name.to_string() } else { format!("@{name}") };
        match self.node(v)? {
            Node::Object { ivars, .. } => ivars.iter().find(|(k, _)| k == want.as_bytes()).map(|(_, x)| x.clone()),
            _ => None,
        }
    }

    pub fn is_object(&self, v: &V) -> bool {
        matches!(self.node(v), Some(Node::Object { .. }))
    }

    pub fn items(&self, v: &V) -> Option<&[V]> {
        match self.node(v)? {
            Node::Array { items, .. } => Some(items),
            _ => None,
        }
    }

    /// The text of a string as RString.text() gives it: Err when the Python engine would read it its own way
    /// (an encoding other than UTF-8 / ASCII, bytes that aren't UTF-8).
    pub fn text(&self, v: &V) -> Option<std::result::Result<String, ()>> {
        let Node::Str { data, ivars } = self.node(v)? else { return None };
        let mut enc = "utf-8".to_string();
        for (k, x) in ivars.iter().flatten() {
            if k == b"E" {
                enc = if *x == V::True { "utf-8".into() } else { "ascii".into() };
            } else if k == b"encoding"
                && let Some(Node::Str { data: e, .. }) = self.node(x)
            {
                enc = String::from_utf8_lossy(e).into_owned();
            }
        }
        if ivars.as_ref().is_none_or(|iv| iv.is_empty()) {
            enc = "utf-8".into();
        }
        let utf8 = std::str::from_utf8(data).map(String::from).map_err(|_| ());
        Some(match enc.to_lowercase().replace('_', "-").as_str() {
            "utf-8" | "utf8" => utf8,
            "ascii" | "us-ascii" if data.is_ascii() => utf8,
            // another encoding (or ASCII that isn't): Python decodes it its own way unless every byte is ASCII
            _ if data.is_ascii() => utf8,
            _ => Err(()),
        })
    }

    /// RString.set_text: the text, as UTF-8.
    pub fn set_text(&mut self, v: &V, text: &str) -> bool {
        match v {
            V::Ref(i) => match self.nodes.get_mut(*i) {
                Some(Node::Str { data, .. }) => {
                    *data = text.as_bytes().to_vec();
                    true
                }
                _ => false,
            },
            _ => false,
        }
    }

    pub fn add(&mut self, n: Node) -> V {
        self.nodes.push(n);
        V::Ref(self.nodes.len() - 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_with_links() {
        // made by Python's marshal.dumps: ["a" (E), the same "a", {1=>:x}, 1.5, -300, 70000,
        // RPG::Actor @name="勇者", nil, Table user data]
        let hex = "04085b0e49220661063a06455440067b0669063a06786608312e3569fed4fe69037011016f3a0f5250473a3a4163746f72063a0a\
                   406e616d6549220be58b87e88085063b005430753a0a5461626c65070102";
        let data: Vec<u8> =
            (0..hex.len() / 2).map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap()).collect();
        let doc = loads(&data).unwrap();
        assert_eq!(dumps(&doc).unwrap(), data);
        let items = doc.items(&doc.root).unwrap().to_vec();
        assert_eq!(items[0], items[1]);
        assert_eq!(doc.text(&items[0]), Some(Ok("a".into())));
        assert_eq!(items[4], V::Int(-300));
        assert_eq!(items[5], V::Int(70000));
        assert_eq!(doc.get(&items[6], "name").and_then(|n| doc.text(&n)), Some(Ok("勇者".into())));
    }
}
