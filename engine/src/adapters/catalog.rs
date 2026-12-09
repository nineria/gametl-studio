//! A translation catalog file is the "game" (gametl/adapters/catalog.py): MTool dictionary, CSV, PO, XLIFF, GameTL JSON.
//! Translate an external extractor's export here, then load the result back into that tool. Output keeps the format.
use super::interchange::{self, Entry, ReadError, Seen};
use super::{ApplyResult, CANT_READ, GameType, Opts, detail, detected};
use crate::project::model::{Issue, Report, TextUnit, preview, scope};
use crate::text::{check_final, has_japanese};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::Path;

pub struct Catalog;

fn py(_: ReadError) -> String {
    CANT_READ.to_string()
}

fn entries(baseline: &Path, det: &Value) -> Result<Vec<Entry>, String> {
    interchange::read(&baseline.join(detail(det, "catalog_file")), detail(det, "format")).map_err(py)
}

fn units_of(baseline: &Path, det: &Value) -> Result<Vec<TextUnit>, String> {
    let name = detail(det, "catalog_file");
    let mut units = Vec::new();
    let mut seen = Seen::new();
    for (i, e) in entries(baseline, det)?.into_iter().enumerate() {
        if !has_japanese(&e.source) {
            continue;
        }
        let uid =
            if !e.id.is_empty() && !seen.contains(&e.id) { format!("{name}#{}", e.id) } else { format!("{name}#{i}") };
        seen.insert(e.id.clone());
        let kind = if e.kind.is_empty() { "catalog" } else { e.kind.as_str() };
        let mut u = TextUnit::new(uid, scope::CATALOG, kind, name, json!([i]), e.source.clone());
        u.context = e.context;
        u.speaker = e.speaker;
        u.order = i as i64;
        units.push(u);
    }
    Ok(units)
}

impl GameType for Catalog {
    fn install_notes(&self, _det: &Value, _applied: &[(String, String)]) -> Vec<String> {
        vec![
            "Load the translated catalog in the tool that produced it (for MTool: place ManualTransFile.json in the game \
             folder and use 'Load translation file')."
                .to_string(),
        ]
    }

    fn detect(&self, path: &Path) -> Result<Option<Value>, String> {
        if !path.is_file() {
            return Ok(None);
        }
        let Some(fmt) = interchange::detect_format(path).map_err(py)? else { return Ok(None) };
        let list = match interchange::read(path, fmt) {
            Ok(l) => l,
            Err(ReadError::Raises) => return Ok(None),
            Err(e) => return Err(py(e)),
        };
        let share = interchange::japanese_share(&list);
        if share == 0.0 {
            return Ok(None);
        }
        let label = if fmt == "mtool" { "MTool translation dictionary".to_string() } else { format!("{fmt} catalog") };
        let name = super::rmgame::file_name(path);
        let rounded: f64 = format!("{share:.3}").parse().unwrap_or(share);
        let details = json!({"catalog_file": name, "format": fmt, "entries": list.len(), "japanese_share": rounded});
        let stem = super::rmgame::stem(&name);
        Ok(Some(detected("catalog", &label, fmt, 0.6 + 0.3 * share, "", stem, details, Vec::new())))
    }

    fn baseline_files(&self, _game: &Path, det: &Value) -> Result<Vec<(String, String)>, String> {
        Ok(vec![(detail(det, "catalog_file").to_string(), "catalog".to_string())])
    }

    fn inventory(&self, baseline: &Path, det: &Value, _opts: &Opts) -> Result<Report, String> {
        let units = units_of(baseline, det)?;
        let mut rep = Report::new();
        rep.counts.insert(scope::CATALOG.into(), json!({"catalog": units.len()}));
        let chars: usize = units.iter().map(|u| u.source.chars().count()).sum();
        rep.characters.insert(scope::CATALOG.into(), json!(chars));
        let samples: Vec<String> = units.iter().take(5).map(|u| preview(&u.source, 80)).collect();
        rep.samples.insert("catalog".into(), json!(samples));
        let total = det.pointer("/details/entries").cloned().unwrap_or(Value::Null);
        rep.notes.push(json!(format!(
            "{} entries, {} with Japanese source",
            crate::pystr::str_value(&total),
            units.len()
        )));
        Ok(rep)
    }

    fn extract(&self, baseline: &Path, det: &Value, _opts: &Opts) -> Result<Vec<TextUnit>, String> {
        units_of(baseline, det)
    }

    fn apply(
        &self,
        baseline: &Path,
        work: &Path,
        units: &[TextUnit],
        tr: &HashMap<String, String>,
        opts: &Opts,
    ) -> Result<ApplyResult, String> {
        let name = detail(&opts.det, "catalog_file").to_string();
        let mut list = entries(baseline, &opts.det)?;
        let mut by_index: HashMap<u64, &TextUnit> = HashMap::new();
        for u in units {
            if let Some(i) = u.locator.get(0).and_then(Value::as_u64) {
                by_index.insert(i, u);
            }
        }
        for (i, e) in list.iter_mut().enumerate() {
            if let Some(t) = by_index.get(&(i as u64)).and_then(|u| tr.get(&u.uid)) {
                e.translation = Some(t.clone());
            }
        }
        interchange::write(&work.join(&name), &list, detail(&opts.det, "format"))?;
        Ok(ApplyResult { changed: vec![(name, "catalog".to_string())], ..Default::default() })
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
        let name = detail(&opts.det, "catalog_file");
        let mut issues = Vec::new();
        if !applied.iter().any(|(a, _)| *a == name) {
            return Ok(issues);
        }
        let out = interchange::read(&work.join(name), detail(&opts.det, "format")).map_err(py)?;
        let base = entries(baseline, &opts.det)?;
        if out.iter().map(|e| &e.source).ne(base.iter().map(|e| &e.source)) {
            issues.push(Issue::new("error", "structure", "catalog source keys changed").file(name));
        }
        for u in units {
            let Some(t) = tr.get(&u.uid) else { continue };
            for p in check_final(&u.source, t, &u.grammar, &u.line_policy, &opts.keep_terms) {
                let sev = if p.contains("control") || p.contains("line") { "error" } else { "warning" };
                issues.push(Issue::new(sev, "translation", p).file(name).uid(&u.uid).preview(preview(t, 80)));
            }
        }
        Ok(issues)
    }
}
