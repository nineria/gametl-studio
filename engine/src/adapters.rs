//! The game types (gametl/adapters/*). Every type's name, tier, picture support and Game Options are listed here;
//! each implements `GameType` (`rust_type`): scanning, writing and checking it.
pub mod asar;
pub mod catalog;
mod cp932_fixed;
pub mod gddata;
pub mod gdpck;
pub mod gdres;
pub mod gdscript;
pub mod gdtex;
pub mod godot;
pub mod interchange;
pub mod jsscan;
pub mod kirikiri;
pub mod ks;
pub mod lcscript;
pub mod lqassets;
pub mod marshal;
pub mod rgss;
pub mod rgssad;
pub mod rmapply;
pub mod rmdataenc;
pub mod rmextract;
pub mod rmgame;
pub mod rmimages;
pub mod rmvalidate;
pub mod rpgmaker;
pub mod tyrano;
pub mod uepak;
pub mod uetext;
pub mod uezen;
pub mod unity;
pub mod unityfile;
pub mod unitytable;
pub mod unitytexture;
pub mod unreal;
pub mod wolf;
pub mod wolffmt;
pub mod wolftools;
pub mod wolfunpack;
pub mod xp3;
pub mod ybn;
pub mod ypf;
pub mod yuris;

use crate::project::model::{Issue, Report, TextUnit};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

/// `f` of every item, on up to `threads` threads; the answers come back in the items' order.
pub fn side_by_side<T: Sync, U: Send>(items: &[T], threads: usize, f: impl Fn(&T) -> U + Sync) -> Vec<U> {
    let next = AtomicUsize::new(0);
    let mut done: Vec<(usize, U)> = std::thread::scope(|s| {
        let workers: Vec<_> = (0..threads.clamp(1, items.len().max(1)))
            .map(|_| {
                s.spawn(|| {
                    let mut mine = Vec::new();
                    loop {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        let Some(item) = items.get(i) else { return mine };
                        mine.push((i, f(item)));
                    }
                })
            })
            .collect();
        workers.into_iter().flat_map(|w| w.join().unwrap()).collect()
    });
    done.sort_by_key(|(i, _)| *i);
    done.into_iter().map(|(_, u)| u).collect()
}

pub fn cores() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get())
}

/// A game type's answer when a file turns out to be of a kind this engine doesn't read: the Python engine does the step.
pub const CANT_READ: &str =
    "GameTL can't read this file: it is missing, damaged, or in a format GameTL doesn't support.";

/// What a game type gets besides its files (Project.adapter_options and what the check hands on).
#[derive(Default)]
pub struct Opts {
    /// glossary terms marked "protect"
    pub keep_terms: Vec<String>,
    /// the game's detection result (meta "detect")
    pub det: Value,
    /// where the original game is read (Project.source)
    pub source: Option<std::path::PathBuf>,
    /// the Game Options: each option's default, then the saved values (Project.engine_options)
    pub engine: serde_json::Map<String, Value>,
    /// Project.source_files, for game types that need them (the game's pictures and sounds)
    pub source_files: Vec<String>,
    /// the saved picture edits, (path, spec) with the result files' full paths (Project.image_specs), for game types
    /// that write them
    pub image_specs: Vec<(String, Value)>,
    /// uid → status of each translation, for the check
    pub statuses: HashMap<String, String>,
    /// counts of the remaining-Japanese audit, set by validate
    pub audit_counts: Value,
    pub audit_rows: Vec<Value>,
    /// file → the paths of its enabled gameplay changes: not translation errors, for the check
    pub gameplay_paths: HashMap<String, Vec<Value>>,
}

/// adapters.base.ApplyResult: changed files (path → role, in the order written), problems, lines not written.
#[derive(Default)]
pub struct ApplyResult {
    pub changed: Vec<(String, String)>,
    pub issues: Vec<Issue>,
    pub skipped: Vec<(String, String)>,
}

/// A picture's plain PNG file by its path in the game.
pub type PictureReader = Box<dyn Fn(&str) -> Option<Vec<u8>> + Send + Sync>;

/// A file by its path in the untouched copy, when it can be had.
pub type FileReader<'a> = Box<dyn FnMut(&str) -> Option<Vec<u8>> + 'a>;

/// model.DetectResult, as `dataclasses.asdict` gives it.
#[allow(clippy::too_many_arguments)]
pub fn detected(
    adapter: &str,
    engine: &str,
    version: &str,
    confidence: f64,
    content_root: &str,
    title: &str,
    details: Value,
    warnings: Vec<String>,
) -> Value {
    json!({"adapter": adapter, "engine": engine, "version": version, "confidence": confidence,
           "content_root": content_root, "title": title, "details": details, "warnings": warnings})
}

/// adapters.base.game_root: `path` may be Game.exe or a folder/file.
pub fn game_root(path: &Path) -> std::path::PathBuf {
    let exe = path.is_file() && path.extension().is_some_and(|x| x.to_string_lossy().eq_ignore_ascii_case("exe"));
    if exe { path.parent().map_or(std::path::PathBuf::new(), Path::to_path_buf) } else { path.to_path_buf() }
}

/// The game's program: the first .exe that isn't an uninstaller.
pub fn first_exe(root: &Path) -> String {
    rmgame::glob(root, "exe")
        .iter()
        .map(|p| rmgame::file_name(p))
        .find(|n| !n.to_lowercase().contains("uninst"))
        .unwrap_or_default()
}

/// A game type whose code runs in Rust (adapters.base.EngineAdapter).
pub trait GameType: Send + Sync {
    /// Reads this game's pictures (None: only the Python engine can).
    fn picture_reader(&self, _baseline: &Path, _source: &Path, _det: &Value) -> Option<PictureReader> {
        None
    }
    /// What the patch's INSTALL.txt tells the player (adapters' `package`). `applied`: file → role.
    fn install_notes(&self, _det: &Value, _applied: &[(String, String)]) -> Vec<String> {
        Vec::new()
    }
    /// Setup of a fresh English copy after the patch is installed. `in_place`: the copy is the game's own folder, so the
    /// player's saves stay and every file is replaced, never written into.
    fn prepare_copy(
        &self,
        _source: &Path,
        _copy: &Path,
        _det: &Value,
        _log: &dyn Fn(&str),
        _in_place: bool,
    ) -> Result<(), String> {
        Ok(())
    }
    /// The command that starts the English copy; None to open its program normally.
    fn launch_command(&self, _copy: &Path, _det: &Value) -> Option<Vec<String>> {
        None
    }
    /// Writes edited pictures here (the other game types' are drawn by the Python engine).
    fn writes_pictures(&self) -> bool {
        false
    }
    /// A detection result when this game type recognises the path (a game folder, its exe or a catalog file). Err
    /// (CANT_READ) when the Python engine has to look.
    fn detect(&self, path: &Path) -> Result<Option<Value>, String>;
    /// Reads the untouched copy's files that aren't plain files in the game folder (e.g. inside an archive).
    fn baseline_reader<'a>(&self, _game: &'a Path, _det: &'a Value) -> FileReader<'a> {
        Box::new(|_| None)
    }
    /// Game-root-relative text-bearing files for the untouched copy → role.
    fn baseline_files(&self, game: &Path, det: &Value) -> Result<Vec<(String, String)>, String>;
    /// Translations read back from a patched tree (a lost project's text recovered from its exported patch): uid → text.
    fn recover_translations(
        &self,
        _baseline: &Path,
        _patched: &Path,
        _det: &Value,
        _units: &[TextUnit],
    ) -> Result<HashMap<String, String>, String> {
        Ok(HashMap::new())
    }
    fn inventory(&self, baseline: &Path, det: &Value, opts: &Opts) -> Result<Report, String>;
    fn extract(&self, baseline: &Path, det: &Value, opts: &Opts) -> Result<Vec<TextUnit>, String>;
    fn apply(
        &self,
        baseline: &Path,
        work: &Path,
        units: &[TextUnit],
        tr: &HashMap<String, String>,
        opts: &Opts,
    ) -> Result<ApplyResult, String>;
    fn validate(
        &self,
        baseline: &Path,
        work: &Path,
        units: &[TextUnit],
        tr: &HashMap<String, String>,
        applied: &[(String, String)],
        opts: &mut Opts,
    ) -> Result<Vec<Issue>, String>;
}

/// The Rust code of a game type, when it has moved.
pub fn rust_type(id: &str) -> Option<Box<dyn GameType>> {
    match id {
        "catalog" => Some(Box::new(catalog::Catalog)),
        "tyrano" => Some(Box::new(tyrano::Tyrano)),
        "kirikiri" => Some(Box::new(kirikiri::KiriKiri)),
        "rgss" => Some(Box::new(rgss::Rgss)),
        "rpgmaker-mvmz" => Some(Box::new(rpgmaker::RpgMaker::default())),
        "unity" => Some(Box::new(unity::Unity)),
        "unreal" => Some(Box::new(unreal::Unreal)),
        "wolf" => Some(Box::new(wolf::Wolf)),
        "yuris" => Some(Box::new(yuris::Yuris)),
        "godot" => Some(Box::new(godot::Godot)),
        _ => None,
    }
}

/// A text value of what detection found (`det["details"][k]`): "" when it is missing or not a string.
pub fn detail<'a>(det: &'a Value, k: &str) -> &'a str {
    det.get("details").and_then(|d| d.get(k)).and_then(Value::as_str).unwrap_or("")
}

/// `p` relative to `root` as a posix path (all of `p` when it is not under `root`).
pub fn rel_of(root: &Path, p: &Path) -> String {
    p.strip_prefix(root).unwrap_or(p).to_string_lossy().replace('\\', "/")
}

/// The file name of a posix path without its last extension (a name starting with its only dot keeps it).
pub fn rel_stem(rel: &str) -> &str {
    let name = rel.rsplit('/').next().unwrap_or(rel);
    match name.rfind('.') {
        Some(i) if i > 0 => &name[..i],
        _ => name,
    }
}

/// A where-path as one key: strings as they are, other values as JSON, joined with "/".
pub fn where_key(w: &[Value]) -> String {
    w.iter().map(|x| x.as_str().map_or_else(|| x.to_string(), String::from)).collect::<Vec<_>>().join("/")
}

/// Files with this extension under `dir` (any depth), as game-relative posix paths in the order Python's
/// `sorted(dir.rglob("*.ext"))` gives: on Windows the extension matches in any case and paths sort by their
/// lower-cased form with backslashes.
pub fn sorted_files(dir: &Path, ext: &str) -> Vec<String> {
    let dot = format!(".{ext}");
    let keep = |name: &str| if cfg!(windows) { name.to_lowercase().ends_with(&dot) } else { name.ends_with(&dot) };
    sorted_walk(dir, &keep).into_iter().map(|(r, _)| r).collect()
}

/// Files under `dir` (any depth) whose name `keep` accepts, as (posix path relative to `dir`, full path), in the
/// order Python's `sorted(dir.rglob(...))` gives: on Windows paths sort by their lower-cased form with backslashes.
pub fn sorted_walk(dir: &Path, keep: &dyn Fn(&str) -> bool) -> Vec<(String, PathBuf)> {
    fn walk(dir: &Path, rel: &str, keep: &dyn Fn(&str) -> bool, out: &mut Vec<(String, PathBuf)>) {
        for en in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let name = en.file_name().to_string_lossy().into_owned();
            let path = en.path();
            if path.is_dir() {
                let r = if rel.is_empty() { name } else { format!("{rel}/{name}") };
                walk(&path, &r, keep, out);
            } else if keep(&name) {
                let r = if rel.is_empty() { name } else { format!("{rel}/{name}") };
                out.push((r, path));
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, "", keep, &mut out);
    if cfg!(windows) {
        out.sort_by_key(|(r, _)| r.replace('/', "\\").to_lowercase());
    } else {
        out.sort_by(|a, b| a.0.cmp(&b.0));
    }
    out
}

pub struct Adapter {
    pub id: &'static str,
    pub name: &'static str,
    /// 1 = fully supported, 2 = supported, 3 = scan only
    pub tier: i64,
    /// image_support() is not None: the Pictures page works for it
    pub images: bool,
    /// (key, default, description); a bool default makes a switch, an int one a number
    pub options: &'static [(&'static str, Opt, &'static str)],
}

#[derive(Clone, Copy)]
pub enum Opt {
    Bool(bool),
    Int(i64),
}

impl Opt {
    pub fn json(self) -> Value {
        match self {
            Opt::Bool(b) => Value::Bool(b),
            Opt::Int(i) => Value::from(i),
        }
    }
}

pub const ADAPTERS: &[Adapter] = &[
    Adapter {
        id: "catalog",
        name: "Translation catalog (MTool JSON / CSV / PO / XLIFF)",
        tier: 2,
        images: false,
        options: &[],
    },
    Adapter { id: "tyrano", name: "TyranoScript / TyranoBuilder", tier: 2, images: false, options: &[] },
    Adapter { id: "kirikiri", name: "KiriKiri (KAG)", tier: 2, images: false, options: &[] },
    Adapter {
        id: "rpgmaker-mvmz",
        name: "RPG Maker MV/MZ",
        tier: 1,
        images: true,
        options: &[
            (
                "font_size",
                Opt::Int(0),
                "Override the in-game font size (0 = unchanged). Also used for wrap measurement.",
            ),
            (
                "runtime_wrap",
                Opt::Bool(false),
                "Install GameTL_Presentation.js to wrap message lines at runtime (for custom message windows).",
            ),
            (
                "auto_fit",
                Opt::Bool(true),
                "Shrink a line's font in game when it would be wider than its window (help, status, choices, plugin \
                 windows). Adds GameTL_Presentation.js to the English copy.",
            ),
            (
                "quiz_bypass",
                Opt::Bool(true),
                "Pass quizzes that ask for a Japanese answer to be typed (a name input compared with Japanese text): the                  input window is skipped and the answer counts as right.",
            ),
            (
                "message_width_override",
                Opt::Int(0),
                "Message window width in px when a plugin changes it (0 = detect).",
            ),
            (
                "include_comments",
                Opt::Bool(false),
                "Treat event comments (108/408) as translatable when a plugin displays them.",
            ),
        ],
    },
    Adapter { id: "rgss", name: "RPG Maker XP / VX / VX Ace", tier: 2, images: true, options: &[] },
    Adapter { id: "unity", name: "Unity", tier: 2, images: true, options: &[] },
    Adapter { id: "unreal", name: "Unreal Engine", tier: 2, images: false, options: &[] },
    Adapter { id: "wolf", name: "WOLF RPG Editor", tier: 2, images: true, options: &[] },
    Adapter {
        id: "yuris",
        name: "YU-RIS (ERIS)",
        tier: 2,
        images: true,
        options: &[(
            "unlock_gallery",
            Opt::Bool(false),
            "Show every CG, scene replay, movie and song in the Extra menu as already seen. Only the English's \
             scripts change; the saves keep what was really seen.",
        )],
    },
    Adapter { id: "godot", name: "Godot", tier: 2, images: true, options: &[] },
];

pub fn get(id: &str) -> Result<&'static Adapter, String> {
    ADAPTERS.iter().find(|a| a.id == id).ok_or_else(|| format!("unknown adapter {}", crate::pystr::repr(id)))
}
