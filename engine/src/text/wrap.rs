//! Measuring and word-wrapping English for a game's windows (gametl/layout.py Measurer.width / atoms, wrap).
//! Control codes take no room of their own; CJK text can break between characters.
use crate::pystr::{self, is_space};
use fancy_regex::Regex;

/// How wide a text is: the engine's control codes, and the width of a run of plain text.
pub struct Measurer<'a> {
    pub codes: Option<&'a Regex>,
    pub text_width: &'a (dyn Fn(&str) -> f64 + Sync),
    /// what one control code adds
    pub code_width: &'a (dyn Fn(&str) -> f64 + Sync),
}

/// Control codes that take no room.
pub fn no_width(_code: &str) -> f64 {
    0.0
}

enum Atom {
    Char(String),
    Space(String),
    Code(String),
    Newline,
}

impl Atom {
    fn text(&self) -> &str {
        match self {
            Atom::Char(s) | Atom::Space(s) | Atom::Code(s) => s,
            Atom::Newline => "\n",
        }
    }
}

fn is_cjk(c: char) -> bool {
    matches!(c, '\u{3000}'..='\u{9fff}' | '\u{ff00}'..='\u{ffef}')
}

impl Measurer<'_> {
    fn atoms(&self, text: &str) -> Vec<Atom> {
        let mut out = Vec::new();
        let plain = |s: &str, out: &mut Vec<Atom>| {
            for c in s.chars() {
                out.push(match c {
                    '\n' => Atom::Newline,
                    ' ' | '\t' | '\u{3000}' => Atom::Space(c.to_string()),
                    _ => Atom::Char(c.to_string()),
                });
            }
        };
        let mut pos = 0;
        if let Some(r) = self.codes {
            for m in r.find_iter(text).flatten() {
                plain(&text[pos..m.start()], &mut out);
                out.push(Atom::Code(m.as_str().to_string()));
                pos = m.end();
            }
        }
        plain(&text[pos..], &mut out);
        out
    }

    fn runs_width(&self, s: &str) -> f64 {
        if s.contains('\n') { s.split('\n').map(|r| (self.text_width)(r)).sum() } else { (self.text_width)(s) }
    }

    /// Text runs between control codes and newlines measured whole; codes add their own width.
    pub fn width(&self, text: &str) -> f64 {
        let (mut total, mut pos) = (0.0, 0);
        if let Some(r) = self.codes {
            for m in r.find_iter(text).flatten() {
                total += self.runs_width(&text[pos..m.start()]) + (self.code_width)(m.as_str());
                pos = m.end();
            }
        }
        total + self.runs_width(&text[pos..])
    }
}

/// Python's `re.sub(r"\s*\n\s*", " ", text)`.
pub fn join_lines(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        if is_space(chars[i]) {
            // a run of whitespace: one space when it holds a line break, else as it is
            let mut j = i;
            while j < chars.len() && is_space(chars[j]) {
                j += 1;
            }
            // \s*\n\s* takes the whole whitespace run around a line break
            let run: String = chars[i..j].iter().collect();
            if run.contains('\n') {
                out.push(' ');
            } else {
                out.push_str(&run);
            }
            i = j;
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

fn rstrip(s: &str) -> &str {
    s.trim_end_matches(is_space)
}

/// Greedy word wrap. Control codes are indivisible; CJK can break between characters.
pub fn wrap(text: &str, m: &Measurer, max_width: f64) -> Vec<String> {
    let para = join_lines(text);
    let mut lines = Vec::new();
    let mut words: Vec<(String, String)> = Vec::new();
    let mut cur = String::new();
    for a in m.atoms(&para) {
        match a {
            Atom::Space(s) => {
                words.push((std::mem::take(&mut cur), s));
            }
            Atom::Char(c) if c.chars().next().is_some_and(is_cjk) => {
                if !cur.is_empty() && !cur.chars().last().is_some_and(is_cjk) {
                    words.push((std::mem::take(&mut cur), String::new()));
                }
                words.push((format!("{cur}{c}"), String::new()));
                cur.clear();
            }
            other => cur.push_str(other.text()),
        }
    }
    if !cur.is_empty() {
        words.push((cur, String::new()));
    }
    let mut line = String::new();
    for (word, space) in words {
        if word.is_empty() && space.is_empty() {
            continue;
        }
        let candidate = format!("{line}{word}");
        if !pystr::strip(&line).is_empty() && m.width(rstrip(&candidate)) > max_width {
            lines.push(rstrip(&line).to_string());
            line = format!("{word}{space}");
            if m.width(&word) > max_width {
                // hard-break an over-long token
                let mut chunk = String::new();
                for a in m.atoms(&word) {
                    if !chunk.is_empty() && m.width(&format!("{chunk}{}", a.text())) > max_width {
                        lines.push(std::mem::take(&mut chunk));
                    }
                    chunk.push_str(a.text());
                }
                line = format!("{chunk}{space}");
            }
        } else {
            line = format!("{candidate}{space}");
        }
    }
    lines.push(rstrip(&line).to_string());
    lines
}

/// layout.FitResult
pub struct Fit {
    pub lines: Vec<String>,
    pub widths: Vec<f64>,
    pub overflow: bool,
    pub too_many_lines: bool,
}

pub fn fit(text: &str, m: &Measurer, max_width: f64, max_lines: Option<i64>, reflow: bool) -> Fit {
    let lines: Vec<String> =
        if reflow { wrap(text, m, max_width) } else { text.split('\n').map(String::from).collect() };
    let widths: Vec<f64> = lines.iter().map(|l| m.width(l)).collect();
    Fit {
        overflow: widths.iter().any(|w| *w > max_width + 0.5),
        too_many_lines: max_lines.is_some_and(|n| n != 0 && lines.len() as i64 > n),
        lines,
        widths,
    }
}

/// layout.wrap_into_lines: at most `max_lines` lines, letting lines grow up to `max_width / min_scale` wide (the game's
/// auto-fit then draws each over-wide line smaller). None when even that is not enough.
pub fn wrap_into_lines(
    text: &str,
    m: &Measurer,
    max_width: f64,
    max_lines: i64,
    min_scale: f64,
) -> Option<Vec<String>> {
    let lines = wrap(text, m, max_width);
    if lines.len() as i64 <= max_lines {
        return Some(lines);
    }
    let (mut lo, mut hi) = (max_width, max_width / min_scale);
    if wrap(text, m, hi).len() as i64 > max_lines {
        return None;
    }
    for _ in 0..14 {
        let mid = (lo + hi) / 2.0; // the narrowest width that still fits the line count
        if wrap(text, m, mid).len() as i64 <= max_lines {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    Some(wrap(text, m, hi))
}

#[cfg(test)]
mod tests {
    #[test]
    fn long_text_goes_into_fewer_wider_lines() {
        use super::{Measurer, no_width, wrap_into_lines};
        let width = |s: &str| s.chars().count() as f64;
        let m = Measurer { codes: None, text_width: &width, code_width: &no_width };
        let text = "aaaa bbbb cccc dddd eeee ffff";
        assert_eq!(wrap_into_lines("short", &m, 10.0, 2, 0.5).unwrap(), ["short"]); // fits as it is
        let lines = wrap_into_lines(text, &m, 10.0, 2, 0.5).unwrap();
        assert_eq!(lines.len(), 2); // three lines at this width: two wider ones instead
        assert!(lines.iter().all(|l| l.chars().count() <= 20)); // no wider than the smallest size allows
        assert!(wrap_into_lines(text, &m, 10.0, 1, 0.5).is_none()); // even the smallest size isn't enough
    }

    #[test]
    fn whitespace_around_line_breaks() {
        assert_eq!(super::join_lines("a \n b\n\nc  d"), "a b c  d");
    }
}
