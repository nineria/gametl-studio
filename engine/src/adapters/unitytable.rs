//! Comma-separated table TextAssets of a Unity game (found in "Teaching Maid": `Ubano - ActionData`, `UbanoADV - MainStoy`…).
//! The game splits every line on `,`, so the English may not hold an ASCII comma (it becomes `，`). Only the columns that
//! the player sees are units; names the game looks things up by (events, outfits, expressions, music) stay Japanese.
use crate::project::model::scope;
use crate::text::has_japanese;
use indexmap::IndexMap;
use regex::Regex;
use std::sync::LazyLock;

pub type Key = (i64, Option<i64>);

#[derive(Clone, Copy, PartialEq)]
enum Table {
    /// `UbanoADV - *`: story lines, one per row (text in column 13, `Kind` in column 2)
    Adv,
    Action,
    Bad,
    Skill,
    Comment,
    Magic,
    Chara,
}

static PARAM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s[A-Za-z_]+:").unwrap());

fn table_of(name: &str) -> Option<Table> {
    let n = name.trim();
    if n.starts_with("UbanoADV") {
        return Some(Table::Adv);
    }
    match n.strip_prefix("Ubano - ")? {
        "ActionData" => Some(Table::Action),
        "BadStatas" => Some(Table::Bad),
        "SkillSyoriData" => Some(Table::Skill),
        "Comment" => Some(Table::Comment),
        "Magic" => Some(Table::Magic),
        "CharaData" => Some(Table::Chara),
        _ => None,
    }
}

/// Is this TextAsset (by its name) one of the game's tables?
pub fn is_table(name: &str, text: &str) -> bool {
    table_of(name).is_some() && has_japanese(text) && text.split('\n').next().is_some_and(|h| h.contains(','))
}

pub struct Unit {
    pub line: i64,
    pub slot: String,
    pub source: String,
    pub old: String,
    pub kind: &'static str,
    pub scope: &'static str,
    pub context: String,
}

fn cells(line: &str) -> Vec<&str> {
    line.trim_end_matches('\r').split(',').collect()
}

/// (column, kind, scope, label) of the shown cells of a row.
fn shown(t: Table, c: &[&str]) -> Vec<(usize, &'static str, &'static str, &'static str)> {
    use scope::{CHOICES, DIALOGUE, UI};
    let col = |i: usize, kind, sc, label| (i, kind, sc, label);
    match t {
        Table::Adv => {
            let kind = c.get(2).copied().unwrap_or("");
            match kind {
                "1" | "3" | "4" | "5" | "6" => vec![col(13, "message", DIALOGUE, "story line")],
                "9" => vec![col(13, "label", CHOICES, "option")],
                _ => Vec::new(),
            }
        }
        Table::Action => vec![
            col(6, "label", CHOICES, "action name"),
            col(15, "message", DIALOGUE, "what happens"),
            col(16, "message", DIALOGUE, "heroine's line"),
        ],
        Table::Bad => vec![
            col(3, "label", UI, "status name"),
            col(12, "text", UI, "status description"),
            col(13, "text", UI, "how to unlock"),
            col(14, "text", UI, "unlock message"),
        ],
        Table::Skill => vec![
            col(6, "label", UI, "skill name"),
            col(13, "text", UI, "skill description"),
            col(14, "text", UI, "skill message"),
        ],
        Table::Comment => vec![col(8, "message", DIALOGUE, "heroine's comment")],
        Table::Chara => vec![col(2, "label", UI, "character name")],
        Table::Magic => match c.get(1).copied().unwrap_or("") {
            "1" => vec![col(2, "label", UI, "position name")],
            "2" | "3" => vec![col(9, "message", DIALOGUE, "heroine's comment")],
            "5" => vec![col(10, "text", UI, "stats comment")],
            "6" => vec![
                col(2, "label", UI, "item name"),
                col(9, "text", UI, "item description"),
                col(10, "text", UI, "item message"),
                col(11, "message", DIALOGUE, "heroine's line"),
            ],
            "7" => vec![col(9, "text", UI, "level-up condition")],
            _ => Vec::new(),
        },
    }
}

/// The part of an ADV cell the player reads: (text, before, after) around it. `@choice Text goto:.x` and
/// `@input var summary:Text value:{x}` keep their commands; other `@` commands are no text.
fn parts(cell: &str) -> Option<(&str, &str, &str)> {
    let rest = cell.strip_prefix("@choice ");
    if let Some(body) = rest {
        let start = cell.len() - body.len();
        let end = PARAM.find(body).map_or(body.len(), |m| m.start());
        return Some(unquote(cell, start, start + end));
    }
    if cell.starts_with("@input ") {
        let at = cell.find("summary:")? + "summary:".len();
        let end = PARAM.find(&cell[at..]).map_or(cell.len(), |m| at + m.start());
        return Some(unquote(cell, at, end));
    }
    None
}

fn unquote(cell: &str, start: usize, end: usize) -> (&str, &str, &str) {
    let t = &cell[start..end];
    if t.len() >= 2 && t.starts_with('"') && t.ends_with('"') {
        (&t[1..t.len() - 1], &cell[..start], &cell[end..])
    } else {
        (t, &cell[..start], &cell[end..])
    }
}

pub fn units(name: &str, text: &str) -> Vec<Unit> {
    let Some(t) = table_of(name) else { return Vec::new() };
    let mut out = Vec::new();
    let mut width = 0;
    for (n, line) in text.split('\n').enumerate() {
        let c = cells(line);
        if n == 0 {
            width = c.len();
            continue;
        }
        if c.len() != width {
            continue;
        }
        for (i, kind, sc, label) in shown(t, &c) {
            let Some(cell) = c.get(i) else { continue };
            let (source, slot) = match (t == Table::Adv && cell.starts_with('@'), parts(cell)) {
                (true, Some((s, _, _))) => (s, format!("c{i}@")),
                (true, None) => continue,
                _ if kind == "label" && t == Table::Adv => continue,
                _ => (*cell, format!("c{i}")),
            };
            if !has_japanese(source) {
                continue;
            }
            out.push(Unit {
                line: n as i64,
                slot,
                source: source.to_string(),
                old: line.to_string(),
                kind,
                scope: sc,
                context: format!("{name}, row {n}: {label}"),
            });
        }
    }
    out
}

/// What the game can show: one line, no ASCII comma (the line is split on it).
pub fn game_text(text: &str) -> String {
    crate::text::wrap::join_lines(text).replace(',', "，").replace('\r', "")
}

fn put(cell: &str, slot: &str, english: &str) -> String {
    if slot.ends_with('@')
        && let Some((_, before, after)) = parts(cell)
    {
        let quoted = if english.contains(' ') || english.contains('"') {
            format!("\"{}\"", english.replace('"', "'"))
        } else {
            english.to_string()
        };
        return format!("{before}{quoted}{after}");
    }
    english.to_string()
}

fn column(slot: &str) -> Option<usize> {
    slot.trim_start_matches('c').trim_end_matches('@').parse().ok()
}

/// The table with the translated cells written in; returns it and the pieces whose line changed since the scan.
pub fn rebuild(text: &str, english: &IndexMap<Key, (String, String)>) -> (String, Vec<Key>) {
    let mut lines: Vec<String> = text.split('\n').map(String::from).collect();
    let mut stale = Vec::new();
    for ((n, part), (slot, en)) in english {
        let Some(line) = lines.get(*n as usize).cloned() else {
            stale.push((*n, *part));
            continue;
        };
        let tail = if line.ends_with('\r') { "\r" } else { "" };
        let mut c: Vec<String> = cells(&line).into_iter().map(String::from).collect();
        let Some(i) = column(slot).filter(|i| *i < c.len()) else {
            stale.push((*n, *part));
            continue;
        };
        c[i] = put(&c[i], slot, en);
        lines[*n as usize] = format!("{}{tail}", c.join(","));
    }
    (lines.join("\n"), stale)
}

/// The plain translation in a written line's cell.
pub fn read_piece(line: &str, slot: &str) -> Option<String> {
    let c = cells(line);
    let cell = *c.get(column(slot)?)?;
    if slot.ends_with('@') {
        return parts(cell).map(|p| p.0.to_string());
    }
    Some(cell.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const ADV: &str = "no,name,kind,t,a,b,c,d,e,f,g,h,i,text\r\n\
        0,Op,1,0,0,,,,,,1,Dia-Dia,0,ありがとうございます\r\n\
        1,Op,9,0,0,,,,,,1,Dia-Dia,0,@choice ゲームの進め方 goto:.Next11\r\n\
        2,Op,9,0,0,,,,,,1,Dia-Dia,0,@input G_M summary:あなたの名前は？ value:{G_M}\r\n\
        3,Op,9,0,0,,,,,,1,Dia-Dia,0,@wait 1.0\r\n\
        4,Op,10,0,0,,,,,,1,Dia-Dia,0,ゆったりBGM\r\n\
        5,Op,1,0,0,,,,,,1,Dia-Dia,0,[i]\r\n";

    #[test]
    fn story_lines_and_choices_are_units_and_music_is_not() {
        let u = units("UbanoADV - MainStoy", ADV);
        let got: Vec<_> = u.iter().map(|x| (x.line, x.slot.as_str(), x.source.as_str())).collect();
        assert_eq!(
            got,
            vec![(1, "c13", "ありがとうございます"), (2, "c13@", "ゲームの進め方"), (3, "c13@", "あなたの名前は？")]
        );
    }

    #[test]
    fn english_is_written_into_its_cell_only() {
        let mut en: IndexMap<Key, (String, String)> = IndexMap::new();
        en.insert((1, None), ("c13".into(), game_text("Thank you, Master")));
        en.insert((2, None), ("c13@".into(), "How to play".into()));
        en.insert((3, None), ("c13@".into(), "Your name?".into()));
        let (new, stale) = rebuild(ADV, &en);
        assert!(stale.is_empty());
        let lines: Vec<&str> = new.split('\n').collect();
        assert_eq!(lines[1], "0,Op,1,0,0,,,,,,1,Dia-Dia,0,Thank you， Master\r");
        assert_eq!(lines[2], "1,Op,9,0,0,,,,,,1,Dia-Dia,0,@choice \"How to play\" goto:.Next11\r");
        assert_eq!(lines[3], "2,Op,9,0,0,,,,,,1,Dia-Dia,0,@input G_M summary:\"Your name?\" value:{G_M}\r");
        assert_eq!(read_piece(lines[2], "c13@").as_deref(), Some("How to play"));
        assert_eq!(read_piece(lines[1], "c13").as_deref(), Some("Thank you， Master"));
    }

    #[test]
    fn shown_columns_of_the_other_tables() {
        let t = "no,sex,pos,k,s,in,pick,a,b,c,d,e,f,g,h,ok,say,v\r\n\
                 0,7,Ada_Tekoki,0,2,Tekoki_M_0,手コキスタート,Hand,0,N,0,,0,0,表情1,アンナが手をかける,さぁ、どうぞ,吐息\r\n";
        let u = units("Ubano - ActionData", t);
        assert_eq!(u.iter().map(|x| x.slot.as_str()).collect::<Vec<_>>(), vec!["c6", "c15", "c16"]);
    }
}
