//! Text a Godot game keeps in plain data files inside its pack: tables (`.tsv`, `.csv`), `.json` and `.txt`.
//!
//! Tables: the first line that isn't a `#` comment names the columns. When columns are marked with a language
//! (`text_ja`, `テキスト(JP)`, `ja`), the Japanese column is the text: if the table has a matching English column
//! (`text_en`), only rows whose English is still empty are translated and the English goes there, so the game's own
//! English stays; otherwise the Japanese cell is replaced. Tables without language columns: columns named like text
//! (`name`, `description`, `テキスト`…) are text; Japanese in other columns may be a name the game looks things up by
//! and waits for a decision. A cell's `\n` is the game's line break.
use regex::Regex;
use serde_json::Value;
use std::sync::LazyLock;

static JA: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(^|[_\-\s(（.\[])(ja|jp|jpn|ja_jp|japanese|日本語)([)）\]]|$)").unwrap());
static EN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(^|[_\-\s(（.\[])(en|eng|en_us|english|英語)([)）\]]|$)").unwrap());
static TEXTISH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)(^|_)(name|names|text|texts|desc|description|title|message|msg|label|caption|hint|tooltip|flavor|flavour|detail|summary|body|line|dialog|dialogue|speech|choice|question|answer)($|_)|テキスト|名前|名称|説明|本文|台詞|セリフ|メッセージ|表示|タイトル|見出し|文章|内容|選択肢",
    )
    .unwrap()
});
static NOTEISH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(^|_)(note|notes|comment|comments|memo|remark)($|_)|備考|メモ|注釈|コメント").unwrap()
});

/// A column or property name that reads like shown text (`name`, `description`, `テキスト`…), not a note.
pub fn text_like(name: &str) -> bool {
    TEXTISH.is_match(name.trim()) && !NOTEISH.is_match(name.trim())
}

/// A text cell of a table.
#[derive(Clone, Debug, PartialEq)]
pub struct Cell {
    pub row: usize,
    pub col: usize,
    /// the column the English is written into (this one, or the table's English column)
    pub to: usize,
    pub text: String,
    pub header: String,
    /// shown text (else: may be a name, waits for a decision)
    pub sure: bool,
    /// the table has its own English column
    pub paired: bool,
    /// the table has columns marked with a language
    pub in_language_table: bool,
}

/// A table file: its lines split into cells, the line ending and byte-order mark kept.
pub struct Table {
    pub sep: char,
    bom: bool,
    crlf: bool,
    pub rows: Vec<Option<Vec<String>>>,
    final_newline: bool,
}

fn csv_split(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                cur.push('"');
                chars.next();
            }
            '"' => quoted = !quoted,
            ',' if !quoted => out.push(std::mem::take(&mut cur)),
            _ => cur.push(c),
        }
    }
    out.push(cur);
    out
}

fn csv_join(cells: &[String]) -> String {
    cells
        .iter()
        .map(|c| if c.contains([',', '"', '\n', '\r']) { format!("\"{}\"", c.replace('"', "\"\"")) } else { c.clone() })
        .collect::<Vec<_>>()
        .join(",")
}

/// CSV records: a quoted field may hold line breaks.
fn csv_records(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quotes = 0usize;
    for line in text.split('\n') {
        if !cur.is_empty() || quotes % 2 == 1 {
            cur.push('\n');
        }
        cur.push_str(line);
        quotes += line.matches('"').count();
        if quotes.is_multiple_of(2) {
            out.push(std::mem::take(&mut cur));
            quotes = 0;
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

impl Table {
    pub fn parse(raw: &[u8], csv: bool) -> Option<Table> {
        let (bom, body) = match raw.strip_prefix(b"\xef\xbb\xbf") {
            Some(r) => (true, r),
            None => (false, raw),
        };
        let text = std::str::from_utf8(body).ok()?;
        let crlf = text.contains("\r\n");
        let text = text.replace("\r\n", "\n");
        let final_newline = text.ends_with('\n');
        let text = text.strip_suffix('\n').unwrap_or(&text);
        let lines: Vec<String> = if csv { csv_records(text) } else { text.split('\n').map(String::from).collect() };
        let rows = lines
            .into_iter()
            .map(|l| {
                if l.trim_start().starts_with('#') || l.is_empty() {
                    Some(vec![l])
                } else if csv {
                    Some(csv_split(&l))
                } else {
                    Some(l.split('\t').map(String::from).collect())
                }
            })
            .collect();
        Some(Table { sep: if csv { ',' } else { '\t' }, bom, crlf, rows, final_newline })
    }

    fn is_comment(cells: &[String]) -> bool {
        cells.len() == 1 && (cells[0].trim_start().starts_with('#') || cells[0].is_empty())
    }

    pub fn header(&self) -> Option<(usize, &Vec<String>)> {
        self.rows.iter().enumerate().find_map(|(i, r)| r.as_ref().filter(|c| !Self::is_comment(c)).map(|c| (i, c)))
    }

    /// Some column is marked with a language (`text_ja`, `en`…).
    pub fn languages(&self) -> bool {
        self.header().is_some_and(|(_, h)| h.iter().any(|c| JA.is_match(c.trim()) || EN.is_match(c.trim())))
    }

    /// The cells with Japanese text.
    pub fn cells(&self) -> Vec<Cell> {
        let Some((hrow, header)) = self.header() else { return Vec::new() };
        let ja: Vec<usize> = (0..header.len()).filter(|&i| JA.is_match(header[i].trim())).collect();
        let en_for = |i: usize| -> Option<usize> {
            let base = JA.replace(header[i].trim(), "$1@$3").to_lowercase();
            (0..header.len()).find(|&j| {
                EN.is_match(header[j].trim()) && EN.replace(header[j].trim(), "$1@$3").to_lowercase() == base
            })
        };
        let mut out = Vec::new();
        for (r, row) in self.rows.iter().enumerate().skip(hrow + 1) {
            let Some(cells) = row else { continue };
            if Self::is_comment(cells) {
                continue;
            }
            for (c, value) in cells.iter().enumerate() {
                let text = unescape(value);
                if !crate::text::has_japanese(&text) {
                    continue;
                }
                let head = header.get(c).cloned().unwrap_or_default();
                if !ja.is_empty() {
                    if !ja.contains(&c) {
                        continue; // a language table: the other columns are the game's own names and settings
                    }
                    let to = en_for(c);
                    if let Some(e) = to
                        && cells.get(e).is_some_and(|v| !v.trim().is_empty())
                    {
                        continue; // the game's own English
                    }
                    out.push(Cell {
                        row: r,
                        col: c,
                        to: to.unwrap_or(c),
                        text,
                        header: head,
                        sure: true,
                        paired: to.is_some(),
                        in_language_table: true,
                    });
                } else {
                    let sure = TEXTISH.is_match(head.trim()) && !NOTEISH.is_match(head.trim());
                    out.push(Cell {
                        row: r,
                        col: c,
                        to: c,
                        text,
                        header: head,
                        sure,
                        paired: false,
                        in_language_table: false,
                    });
                }
            }
        }
        out
    }

    /// The text of the same column in the rows before (for the translator's context).
    pub fn before(&self, cell: &Cell, n: usize) -> Vec<String> {
        let mut out = Vec::new();
        for r in (0..cell.row).rev() {
            if out.len() >= n {
                break;
            }
            if let Some(Some(cells)) = self.rows.get(r)
                && !Self::is_comment(cells)
                && let Some(v) = cells.get(cell.col)
                && crate::text::has_japanese(v)
            {
                out.push(unescape(v).chars().take(60).collect());
            }
        }
        out.reverse();
        out
    }

    pub fn set(&mut self, row: usize, col: usize, text: &str) -> bool {
        let Some(Some(cells)) = self.rows.get_mut(row) else { return false };
        if cells.len() <= col {
            cells.resize(col + 1, String::new());
        }
        cells[col] = escape(text);
        true
    }

    pub fn write(&self) -> Vec<u8> {
        let lines: Vec<String> = self
            .rows
            .iter()
            .map(|r| {
                let cells = r.as_deref().unwrap_or_default();
                if self.sep == ',' && !Self::is_comment(cells) {
                    csv_join(cells)
                } else {
                    cells.join(&self.sep.to_string())
                }
            })
            .collect();
        let nl = if self.crlf { "\r\n" } else { "\n" };
        let mut text = lines.join(nl);
        if self.final_newline {
            text.push_str(nl);
        }
        let mut out = if self.bom { b"\xef\xbb\xbf".to_vec() } else { Vec::new() };
        out.extend_from_slice(text.as_bytes());
        out
    }
}

/// A cell's text: `\n` is a line break.
pub fn unescape(v: &str) -> String {
    v.replace("\\n", "\n")
}

/// Back into a cell: line breaks as `\n`, never a column separator.
fn escape(t: &str) -> String {
    t.replace("\r\n", "\n").replace('\n', "\\n").replace('\t', " ")
}

/// A JSON file's Japanese string values (never its keys): (path of keys and indexes, text).
pub fn json_strings(v: &Value) -> Vec<(Vec<Value>, String)> {
    fn walk(v: &Value, path: &mut Vec<Value>, out: &mut Vec<(Vec<Value>, String)>) {
        match v {
            Value::String(s) if crate::text::has_japanese(s) => out.push((path.clone(), s.clone())),
            Value::Array(a) => {
                for (i, x) in a.iter().enumerate() {
                    path.push(Value::from(i));
                    walk(x, path, out);
                    path.pop();
                }
            }
            Value::Object(o) => {
                for (k, x) in o {
                    path.push(Value::from(k.clone()));
                    walk(x, path, out);
                    path.pop();
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(v, &mut Vec::new(), &mut out);
    out
}

/// The value at a path from `json_strings`.
pub fn json_at<'a>(v: &'a mut Value, path: &[Value]) -> Option<&'a mut Value> {
    let mut cur = v;
    for p in path {
        cur = match p {
            Value::Number(n) => cur.get_mut(n.as_u64()? as usize)?,
            Value::String(k) => cur.get_mut(k.as_str())?,
            _ => return None,
        };
    }
    Some(cur)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_language_table_fills_only_missing_english() {
        let src = "\u{feff}# comment\r\n種別\t引数1\tテキスト(JP)\tテキスト(EN)\r\nセリフ\t\tこんにちは\tHello\r\n選択肢\t持ち帰る\t持ち帰る\t\r\n";
        let mut t = Table::parse(src.as_bytes(), false).unwrap();
        let cells = t.cells();
        assert_eq!(cells.len(), 1);
        assert_eq!((cells[0].row, cells[0].col, cells[0].to, cells[0].paired), (3, 2, 3, true));
        assert!(t.set(3, 3, "Take it\nhome"));
        let out = String::from_utf8(t.write()).unwrap();
        assert_eq!(out, src.replace("持ち帰る\t\r\n", "持ち帰る\tTake it\\nhome\r\n"));
    }

    #[test]
    fn a_table_without_languages_trusts_text_columns_only() {
        let src = "id,name,area,note\n1,\"回復薬, 大\",町,メモです\n";
        let t = Table::parse(src.as_bytes(), true).unwrap();
        let c = t.cells();
        let got: Vec<(&str, bool)> = c.iter().map(|c| (c.text.as_str(), c.sure)).collect();
        assert_eq!(got, [("回復薬, 大", true), ("町", false), ("メモです", false)]);
        assert_eq!(String::from_utf8(t.write()).unwrap(), src);
    }

    #[test]
    fn json_values_are_found_and_set() {
        let mut v: Value = serde_json::from_str(r#"{"アイテム": {"name": "薬", "n": [1, "二つ目"]}}"#).unwrap();
        let s = json_strings(&v);
        assert_eq!(s.len(), 2);
        *json_at(&mut v, &s[1].0).unwrap() = Value::from("second");
        assert_eq!(v["アイテム"]["n"][1], "second");
    }
}
