//! TyranoScript / TyranoBuilder games (gametl/adapters/tyrano/__init__.py): scenario files (`data/scenario/**/*.ks`,
//! plugins' `init.ks`) in the game folder or in `resources/app.asar`, text kept per line (`ks`).
use super::asar::Asar;
use super::ks;
use super::{ApplyResult, FileReader, GameType, Opts, detected, first_exe, rel_stem, sorted_files};
use crate::project::model::{Issue, Report, TextUnit, preview, scope};
use crate::text::{check_final, has_japanese, has_japanese_prose};
use indexmap::IndexMap;
use regex::Regex;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::LazyLock;

const GRAMMAR: &str = "tyrano";
/// baseline/patch paths of files inside resources/app.asar
const ASAR_PREFIX: &str = "app.asar/";

pub struct Tyrano;

const OVERRIDE: &str = "resources/app/override";
const FUSE_SENTINEL: &[u8] = b"dL7pKGdnNz796PbbjQWNKmHXBZaB9tsX";
const FUSE_ASAR_INTEGRITY: usize = 4;

/// Whether this Electron program checks its app.asar (its fuse is on).
fn asar_integrity_on(exe: &Path) -> bool {
    let Ok(data) = std::fs::read(exe) else { return false };
    let Some(i) = data.windows(FUSE_SENTINEL.len()).position(|w| w == FUSE_SENTINEL) else { return false };
    let at = i + FUSE_SENTINEL.len();
    let count = data.get(at + 1).copied().unwrap_or(0) as usize;
    data.get(at + 2..).map_or(&[][..], |d| &d[..d.len().min(count)]).get(FUSE_ASAR_INTEGRITY) == Some(&0x31)
}

/// ("asar", "") | ("folder", the folder holding tyrano/ and data/scenario, relative to the game).
fn layout(root: &Path) -> Option<(&'static str, String)> {
    let holds = |d: &Path| d.join("tyrano").is_dir() && d.join("data").join("scenario").is_dir();
    if holds(&root.join("resources").join("app")) {
        return Some(("folder", "resources/app".into())); // Electron loads resources/app first
    }
    let a = root.join("resources").join("app.asar");
    if a.is_file() {
        let names = Asar::open(&a).map(|x| x.names()).unwrap_or_default();
        if names.iter().any(|n| n.starts_with("tyrano/")) && names.iter().any(|n| n.starts_with("data/scenario/")) {
            return Some(("asar", String::new()));
        }
    }
    for (d, rel) in
        [(root.to_path_buf(), "."), (root.join("resources").join("app"), "resources/app"), (root.join("www"), "www")]
    {
        if holds(&d) {
            return Some(("folder", rel.into()));
        }
    }
    None
}

/// Scenario files, and plugin set-up files; not the samples plugins ship for developers.
fn is_game_script(rel: &str) -> bool {
    let name = rel.rsplit('/').next().unwrap_or("").to_lowercase();
    rel.ends_with(".ks")
        && !name.starts_with("_sample")
        && !name.starts_with("sample")
        && (rel.starts_with("data/scenario/") || (rel.starts_with("data/others/plugin/") && name == "init.ks"))
}

/// The .ks files of the untouched copy, decoded (utf-8-sig); None when one isn't UTF-8 (Python reads those).
fn sources(baseline: &Path) -> Option<Vec<(String, String, bool)>> {
    let mut out = Vec::new();
    for rel in sorted_files(baseline, "ks") {
        let raw = std::fs::read(baseline.join(&rel)).ok()?;
        let bom = raw.starts_with(b"\xef\xbb\xbf");
        let text = String::from_utf8(if bom { raw[3..].to_vec() } else { raw }).ok()?;
        out.push((rel, text, bom));
    }
    Some(out)
}

fn ids_of(srcs: &[(String, String, bool)]) -> HashSet<String> {
    srcs.iter().flat_map(|(_, s, _)| ks::chara_ids(s)).collect()
}

static SCRIPT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)\[iscript\](.*?)\[endscript\]").unwrap());
static JS_COMMENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)//[^\n]*|/\*.*?\*/").unwrap());

impl GameType for Tyrano {
    fn install_notes(&self, det: &Value, _applied: &[(String, String)]) -> Vec<String> {
        if det.pointer("/details/layout").and_then(Value::as_str) == Some("asar") {
            return vec![
                "The English scenario files are in the app.asar folder of this patch; they belong inside the game's \
                 resources/app.asar archive. GameTL's English copy already has a rebuilt archive."
                    .to_string(),
            ];
        }
        vec!["Copy the files into the game folder, keeping their folders.".to_string()]
    }

    /// Tyrano.prepare_copy: the English scenario files go into the copy's `app.asar`, which is rebuilt and renamed over the
    /// old one. A separate copy leaves the player's saves with the original.
    fn prepare_copy(
        &self,
        _source: &Path,
        copy: &Path,
        det: &Value,
        log: &dyn Fn(&str),
        in_place: bool,
    ) -> Result<(), String> {
        let staged = copy.join(ASAR_PREFIX.trim_end_matches('/'));
        if det.pointer("/details/layout").and_then(Value::as_str) == Some("asar") && staged.is_dir() {
            fn walk(dir: &Path, rel: &str, out: &mut Vec<(String, Vec<u8>)>) -> Result<(), String> {
                for en in std::fs::read_dir(dir).map_err(|e| e.to_string())?.flatten() {
                    let name = en.file_name().to_string_lossy().into_owned();
                    let r = if rel.is_empty() { name } else { format!("{rel}/{name}") };
                    if en.path().is_dir() {
                        walk(&en.path(), &r, out)?;
                    } else {
                        out.push((r, std::fs::read(en.path()).map_err(|e| e.to_string())?));
                    }
                }
                Ok(())
            }
            let mut files = Vec::new();
            walk(&staged, "", &mut files)?;
            let target = copy.join("resources").join("app.asar");
            log(&format!("Writing {} English scenario files into the English copy's app.asar…", files.len()));
            Asar::open(&target)?.write_copy(&target, &files.into_iter().collect())?;
            std::fs::remove_dir_all(&staged).map_err(|e| e.to_string())?;
        }
        if in_place {
            return Ok(());
        }
        for en in std::fs::read_dir(copy).map_err(|e| e.to_string())?.flatten() {
            let keep = en.path().extension().is_none_or(|x| !x.eq_ignore_ascii_case("sav"));
            if !keep {
                let _ = std::fs::remove_file(en.path());
            }
        }
        Ok(())
    }

    fn detect(&self, path: &Path) -> Result<Option<Value>, String> {
        let root = super::game_root(path);
        if !root.is_dir() {
            return Ok(None);
        }
        let name = super::rmgame::file_name(&root);
        let Some((kind, base)) = layout(&root) else {
            if root.join("package.nw").is_file() {
                return Ok(Some(detected(
                    "tyrano",
                    "TyranoScript",
                    "packed (package.nw)",
                    0.5,
                    "",
                    &name,
                    json!({"layout": "nw"}),
                    vec!["This TyranoScript game is packed into package.nw; unpack it first.".to_string()],
                )));
            }
            return Ok(None);
        };
        let exe = first_exe(&root);
        let mut warnings = Vec::new();
        if kind == "asar" && !exe.is_empty() && asar_integrity_on(&root.join(&exe)) {
            warnings.push(
                "This game checks its app.asar archive; an English copy with changed text may refuse to start."
                    .to_string(),
            );
        }
        let mut details = json!({"layout": kind, "base": base, "exe": exe});
        if kind == "asar" && root.join(OVERRIDE).is_dir() {
            details["override"] = json!(OVERRIDE);
        }
        let version = if kind == "asar" { "Electron (app.asar)" } else { "folder" };
        Ok(Some(detected("tyrano", "TyranoScript", version, 0.9, &base, &name, details, warnings)))
    }

    fn baseline_reader<'a>(&self, game: &'a Path, _det: &'a Value) -> FileReader<'a> {
        let mut archive = None;
        Box::new(move |rel| {
            let inner = rel.strip_prefix(ASAR_PREFIX)?;
            let a = archive.get_or_insert_with(|| Asar::open(&game.join("resources").join("app.asar")).ok());
            a.as_ref()?.read(inner)
        })
    }

    fn baseline_files(&self, game: &Path, det: &Value) -> Result<Vec<(String, String)>, String> {
        let d = det.get("details").cloned().unwrap_or(Value::Null);
        let names: Vec<String> = match d.get("layout").and_then(Value::as_str) {
            Some("asar") => {
                let a = Asar::open(&game.join("resources").join("app.asar"))?;
                let ov = d.get("override").and_then(Value::as_str).filter(|s| !s.is_empty());
                a.names()
                    .into_iter()
                    .filter(|n| is_game_script(n))
                    .map(|n| match ov {
                        Some(ov) if game.join(ov).join(&n).is_file() => format!("{ov}/{n}"),
                        _ => format!("{ASAR_PREFIX}{n}"),
                    })
                    .collect()
            }
            Some("folder") => {
                let pre = d.get("base").and_then(Value::as_str).unwrap_or("");
                let base = game.join(pre);
                sorted_files(&base.join("data"), "ks")
                    .into_iter()
                    .map(|r| format!("data/{r}"))
                    .filter(|r| is_game_script(r))
                    .map(|r| if pre.is_empty() { r } else { format!("{pre}/{r}") })
                    .collect()
            }
            _ => Vec::new(),
        };
        Ok(names.into_iter().map(|n| (n, "scenario".to_string())).collect())
    }

    fn extract(&self, baseline: &Path, _det: &Value, _opts: &Opts) -> Result<Vec<TextUnit>, String> {
        let srcs = sources(baseline).ok_or("a scenario file isn't UTF-8")?;
        let ids = ids_of(&srcs);
        let mut units = Vec::new();
        for (rel, src, _) in &srcs {
            let lines = ks::split_lines(src);
            for p in ks::pieces(src, &ids) {
                if !has_japanese_prose(&p.text, GRAMMAR, &[]) {
                    continue;
                }
                let kind = match p.kind {
                    "message" => "message".to_string(),
                    "speaker" => "speaker".to_string(),
                    "choice" => "choice".to_string(),
                    "label" => "save-title".to_string(),
                    _ => format!("{}-{}", if p.tag.is_empty() { "tag" } else { &p.tag }, p.attr),
                };
                let sc = match p.kind {
                    "message" | "speaker" => scope::DIALOGUE,
                    "choice" => scope::CHOICES,
                    _ => scope::UI,
                };
                let near: Vec<String> = (p.line.saturating_sub(2)..p.line)
                    .map(|k| ks::body(&lines[k]).1)
                    .filter(|b| !b.is_empty() && !b.starts_with([';', '[', '@']))
                    .map(|b| b.chars().take(60).collect())
                    .collect();
                let mut ctx = format!("{} line {}", rel_stem(rel), p.line + 1);
                if !near.is_empty() {
                    ctx.push_str(&format!(" — before: {}", near.join(" / ")));
                }
                let mut u = TextUnit::new(
                    format!("{rel}#{}:{}", p.line, p.start),
                    sc,
                    &kind,
                    rel,
                    json!({"line": p.line, "start": p.start}),
                    p.text.clone(),
                );
                u.context = ctx;
                u.grammar = GRAMMAR.into();
                u.line_policy = "single".into();
                u.order = units.len() as i64;
                units.push(u);
            }
        }
        Ok(units)
    }

    fn inventory(&self, baseline: &Path, det: &Value, opts: &Opts) -> Result<Report, String> {
        let mut rep = Report::new();
        let layout = det.pointer("/details/layout").and_then(Value::as_str);
        if !matches!(layout, Some("asar" | "folder")) {
            rep.unsupported.push(json!({"path": "package.nw", "reason": "packed TyranoScript game: unpack it first"}));
            return Ok(rep);
        }
        let units = self.extract(baseline, det, opts)?;
        for u in &units {
            rep.count(u);
        }
        let mut scripts = 0;
        for (_, src, _) in sources(baseline).unwrap_or_default() {
            for c in SCRIPT.captures_iter(&src) {
                if has_japanese(&JS_COMMENT.replace_all(&c[1], "")) {
                    scripts += 1; // comments aren't shown
                }
            }
        }
        if scripts > 0 {
            rep.unsupported.push(json!({"path": "data/scenario", "reason":
                format!("{scripts} JavaScript blocks ([iscript]) contain Japanese; script text is not translated yet")}));
        }
        let version = det.get("version").and_then(Value::as_str).unwrap_or("");
        rep.notes.push(Value::from(format!(
            "TyranoScript ({version}): {} texts. The English is written into copies of the scenario files; the game \
             folder is not changed.",
            units.len()
        )));
        Ok(rep)
    }

    fn apply(
        &self,
        baseline: &Path,
        work: &Path,
        units: &[TextUnit],
        tr: &HashMap<String, String>,
        _opts: &Opts,
    ) -> Result<ApplyResult, String> {
        let mut res = ApplyResult::default();
        // file → (line, start) → English, in the order the units come (Python's dicts)
        let mut by_file: IndexMap<String, IndexMap<(usize, usize), String>> = IndexMap::new();
        for u in units {
            let Some(t) = tr.get(&u.uid) else { continue };
            if u.classification == "internal" || !u.locator.is_object() {
                continue;
            }
            let key =
                (u.locator["line"].as_u64().unwrap_or(0) as usize, u.locator["start"].as_u64().unwrap_or(0) as usize);
            let flat = crate::pystr::strip(&t.split('\n').collect::<Vec<_>>().join(" ")).to_string();
            by_file.entry(u.file.clone()).or_default().insert(key, flat);
        }
        by_file.sort_keys();
        let srcs = sources(baseline).ok_or("a scenario file isn't UTF-8")?;
        let ids = ids_of(&srcs);
        for (rel, new) in by_file {
            let Some((_, src, bom)) = srcs.iter().find(|(r, _, _)| *r == rel) else {
                res.skipped.push((rel.clone(), "the scenario file is missing".into()));
                continue;
            };
            let ps = ks::pieces(src, &ids);
            let known: HashSet<(usize, usize)> = ps.iter().map(|p| (p.line, p.start)).collect();
            for key in new.keys() {
                if !known.contains(key) {
                    res.skipped
                        .push((format!("{rel}#{}:{}", key.0, key.1), "the text is no longer where it was".into()));
                }
            }
            let keep: HashMap<(usize, usize), String> =
                new.iter().filter(|(k, _)| known.contains(k)).map(|(k, v)| (*k, v.clone())).collect();
            let out = ks::rewrite(src, &ps, &keep);
            let dest = work.join(&rel);
            if let Some(d) = dest.parent() {
                std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
            }
            let mut bytes = if *bom { b"\xef\xbb\xbf".to_vec() } else { Vec::new() };
            bytes.extend_from_slice(out.as_bytes());
            std::fs::write(&dest, bytes).map_err(|e| e.to_string())?;
            res.changed.push((rel, "scenario".into()));
        }
        Ok(res)
    }

    fn recover_translations(
        &self,
        baseline: &Path,
        patched: &Path,
        _det: &Value,
        units: &[TextUnit],
    ) -> Result<HashMap<String, String>, String> {
        let read = |p: &Path| -> Vec<Vec<char>> {
            let raw = std::fs::read(p).unwrap_or_default();
            let raw = raw.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&raw);
            ks::split_lines(&String::from_utf8_lossy(raw)).iter().map(|l| l.chars().collect()).collect()
        };
        let mut by_file: IndexMap<&str, Vec<&TextUnit>> = IndexMap::new();
        for u in units.iter().filter(|u| patched.join(&u.file).is_file()) {
            by_file.entry(&u.file).or_default().push(u);
        }
        let mut out = HashMap::new();
        for (rel, us) in by_file {
            let (lines, base) = (read(&patched.join(rel)), read(&baseline.join(rel)));
            let without_end = |l: &[char]| -> Vec<char> {
                let n = l.iter().rposition(|c| !matches!(c, '\r' | '\n')).map_or(0, |i| i + 1);
                l[..n].to_vec()
            };
            for u in us {
                let n = u.locator["line"].as_u64().unwrap_or(u64::MAX) as usize;
                let s = u.locator["start"].as_u64().unwrap_or(0) as usize;
                let (Some(line), Some(orig)) = (lines.get(n), base.get(n)) else { continue };
                let end = (s + u.source.chars().count()).min(orig.len());
                let tail = without_end(&orig[end..]);
                let cur = without_end(line);
                let stop = if !tail.is_empty() && cur.ends_with(&tail) { cur.len() - tail.len() } else { cur.len() };
                let piece: String = cur.get(s..stop).unwrap_or(&[]).iter().collect();
                let t = piece.trim_start_matches('\u{200b}').trim_matches('"');
                if !t.is_empty() && t != u.source && !has_japanese(t) {
                    out.insert(u.uid.clone(), t.to_string());
                }
            }
        }
        Ok(out)
    }

    fn validate(
        &self,
        baseline: &Path,
        work: &Path,
        units: &[TextUnit],
        tr: &HashMap<String, String>,
        applied: &[(String, String)],
        opts: &mut Opts,
    ) -> Result<Vec<Issue>, String> {
        let mut issues = Vec::new();
        let (mut translated, mut untranslated) = (0i64, 0i64);
        for u in units {
            if u.classification == "internal" || !u.selected {
                continue;
            }
            let Some(t) = tr.get(&u.uid) else {
                untranslated += 1;
                continue;
            };
            translated += 1;
            let mut problems = check_final(&u.source, t, &u.grammar, &u.line_policy, &opts.keep_terms);
            let stray = ks::TAG.replace_all(t, "");
            if u.kind == "message" && (stray.contains('[') || stray.contains(']')) {
                problems.push("a square bracket outside a command would start a TyranoScript command".into());
            }
            for p in problems {
                let sev = if p.contains("control") || p.contains("blank") || p.contains("bracket") {
                    "error"
                } else {
                    "warning"
                };
                issues.push(Issue::new(sev, "translation", p).file(&u.file).uid(&u.uid).preview(preview(t, 80)));
            }
        }
        let read = |p: &Path| -> String {
            let raw = std::fs::read(p).unwrap_or_default();
            let raw = raw.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&raw);
            String::from_utf8_lossy(raw).into_owned()
        };
        for (rel, _) in applied {
            let before = ks::split_lines(&read(&baseline.join(rel)));
            let after = ks::split_lines(&read(&work.join(rel)));
            if before.len() != after.len() {
                issues.push(
                    Issue::new(
                        "error",
                        "structure",
                        "the written scenario has a different number of lines (saves point at line numbers)",
                    )
                    .file(rel),
                );
            }
            let tags = |s: &str| ks::TAG.find_iter(s).map(|m| m.as_str().to_string()).collect::<Vec<_>>();
            let changed = before
                .iter()
                .zip(&after)
                .filter(|(a, b)| {
                    let body = ks::body(a).1;
                    ks::tags_only(&body)
                        && !body.is_empty()
                        && tags(a) != tags(b)
                        && !["text=", "jname=", "name=", "hint=", "label_"].iter().any(|k| a.contains(k))
                })
                .count();
            if changed > 0 {
                issues.push(Issue::new("error", "structure", format!("{changed} command lines changed")).file(rel));
            }
        }
        if untranslated > 0 {
            issues.push(Issue::new("warning", "untranslated", format!("{untranslated} texts are not translated yet")));
        }
        opts.audit_counts = json!({"translated": translated, "untranslated": untranslated});
        Ok(issues)
    }
}
