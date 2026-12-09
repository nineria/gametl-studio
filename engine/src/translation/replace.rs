//! Find and Replace over translations (gametl/replace.py). Searches use Python's `re` syntax as far as fancy-regex
//! has it (look-arounds, back references); replacements use Python's `\1`, `\g<1>`, `\g<name>` and `\n` forms.
use fancy_regex::{Captures, Regex};

#[derive(Debug)]
pub struct Change {
    pub uid: String,
    pub old: String,
    pub new: String,
}

/// The search as a pattern. A broken expression gives a plain message.
fn pattern(find: &str, regex: bool, case: bool, whole_word: bool) -> Result<Regex, String> {
    if find.is_empty() {
        return Err("Type what to find.".into());
    }
    let mut src = if regex { find.to_string() } else { fancy_regex::escape(find).into_owned() };
    if whole_word {
        src = format!(r"(?<!\w)(?:{src})(?!\w)");
    }
    if !case {
        src = format!("(?i){src}");
    }
    Regex::new(&src).map_err(|e| format!("The regular expression doesn't work: {e}"))
}

enum Piece {
    Text(String),
    Group(usize),
}

/// A Python replacement template, its groups checked against the pattern.
fn template(rep: &str, re: &Regex) -> Result<Vec<Piece>, String> {
    fn bad<T>(m: String) -> Result<T, String> {
        Err(format!("The replacement doesn't work: {m}"))
    }
    let groups = re.captures_len();
    let group_of = |name: &str| -> Result<usize, String> {
        if let Ok(n) = name.parse::<usize>() {
            return if n < groups { Ok(n) } else { Err(format!("invalid group reference {n}")) };
        }
        re.capture_names()
            .position(|n| n == Some(name))
            .ok_or_else(|| format!("unknown group name {}", crate::pystr::repr(name)))
    };
    let mut out = Vec::new();
    let mut lit = String::new();
    let chars: Vec<char> = rep.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c != '\\' {
            lit.push(c);
            i += 1;
            continue;
        }
        let Some(&n) = chars.get(i + 1) else { return bad("bad escape (end of pattern)".into()) };
        i += 2;
        let mut group = None;
        match n {
            'g' => {
                if chars.get(i) != Some(&'<') {
                    return bad("missing <".into());
                }
                let end = chars[i..].iter().position(|c| *c == '>').map(|p| p + i);
                let Some(end) = end else { return bad("missing >, unterminated name".into()) };
                let name: String = chars[i + 1..end].iter().collect();
                group = Some(group_of(&name).or_else(bad)?);
                i = end + 1;
            }
            '1'..='9' => {
                let mut num = n.to_string();
                if let Some(d) = chars.get(i).filter(|d| d.is_ascii_digit()) {
                    num.push(*d);
                    i += 1;
                }
                group = Some(group_of(&num).or_else(bad)?);
            }
            '0' => lit.push('\0'),
            'n' => lit.push('\n'),
            't' => lit.push('\t'),
            'r' => lit.push('\r'),
            'f' => lit.push('\u{c}'),
            'v' => lit.push('\u{b}'),
            'a' => lit.push('\u{7}'),
            'b' => lit.push('\u{8}'),
            '\\' => lit.push('\\'),
            c if c.is_ascii_alphabetic() => return bad(format!("bad escape \\{c}")),
            c => {
                lit.push('\\');
                lit.push(c);
            }
        }
        if let Some(g) = group {
            if !lit.is_empty() {
                out.push(Piece::Text(std::mem::take(&mut lit)));
            }
            out.push(Piece::Group(g));
        }
    }
    if !lit.is_empty() {
        out.push(Piece::Text(lit));
    }
    Ok(out)
}

fn expand(pieces: &[Piece], caps: &Captures<'_, str>) -> String {
    let mut s = String::new();
    for p in pieces {
        match p {
            Piece::Text(t) => s.push_str(t),
            Piece::Group(g) => s.push_str(caps.get(*g).map_or("", |m| m.as_str())), // an unmatched group adds nothing
        }
    }
    s
}

/// `rows`: (uid, translation). Each translation the search changes, with its new text.
pub fn find_changes(
    rows: &[(String, String)],
    find: &str,
    replace: &str,
    regex: bool,
    case: bool,
    whole_word: bool,
) -> Result<Vec<Change>, String> {
    let re = pattern(find, regex, case, whole_word)?;
    if rows.iter().all(|(_, t)| t.is_empty()) {
        return Ok(Vec::new()); // Python reads the replacement only when there is a text to change
    }
    let pieces = if regex { template(replace, &re)? } else { vec![Piece::Text(replace.to_string())] };
    let mut out = Vec::new();
    for (uid, text) in rows {
        if text.is_empty() {
            continue;
        }
        let (mut new, mut last, mut n) = (String::new(), 0, 0);
        for caps in re.captures_iter(text.as_str()) {
            let caps = caps.map_err(|e| format!("The regular expression doesn't work: {e}"))?;
            let m = caps.get(0).expect("whole match");
            new.push_str(&text[last..m.start()]);
            new.push_str(&expand(&pieces, &caps));
            last = m.end();
            n += 1;
        }
        new.push_str(&text[last..]);
        if n > 0 && new != *text {
            out.push(Change { uid: uid.clone(), old: text.clone(), new });
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(text: &str, find: &str, rep: &str, regex: bool, case: bool, word: bool) -> Option<String> {
        let rows = vec![("a".to_string(), text.to_string())];
        find_changes(&rows, find, rep, regex, case, word).unwrap().pop().map(|c| c.new)
    }

    #[test]
    fn like_python_re_sub() {
        assert_eq!(
            run("Hero hero HERO", "hero", "Knight", false, false, false).as_deref(),
            Some("Knight Knight Knight")
        );
        assert_eq!(run("Hero hero", "hero", "Knight", false, true, false).as_deref(), Some("Hero Knight"));
        assert_eq!(run("cat category", "cat", "dog", false, true, true).as_deref(), Some("dog category"));
        assert_eq!(run("a.b", ".", "!", false, true, false).as_deref(), Some("a!b"));
        let bs = "\\";
        assert_eq!(run("x", "x", &format!("{bs}1"), false, true, false).as_deref(), Some(format!("{bs}1").as_str()));
        assert_eq!(
            run("John Smith", r"(\w+) (?P<last>\w+)", &format!("{bs}g<last>, {bs}1"), true, true, false).as_deref(),
            Some("Smith, John")
        );
        assert_eq!(run("ab", "(a)|(z)", &format!("[{bs}2]"), true, true, false).as_deref(), Some("[]b"));
        assert_eq!(run("same", "same", "same", false, true, false), None);
        let rows = vec![("a".to_string(), "x".to_string())];
        assert!(find_changes(&rows, "(", "", true, true, false).unwrap_err().starts_with("The regular expression"));
        assert!(find_changes(&rows, "(x)", &format!("{bs}2"), true, true, false).is_err());
        assert!(find_changes(&rows, "x", &format!("{bs}q"), true, true, false).is_err());
    }
}
