use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::env;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;

#[derive(Deserialize)]
pub struct Game {
    pub id: String,
    pub title: Option<String>,
    pub cover: Option<PathBuf>,
    #[serde(default)]
    pub engine: String,
    pub tags: Vec<String>,
    #[serde(default)]
    pub source_path: String,
    #[serde(default)]
    pub project_dir: String,
}

impl Game {
    /// The name the window shows: the title, else the id.
    pub fn name(&self) -> &str {
        self.title.as_deref().unwrap_or(&self.id)
    }
}

#[derive(Deserialize)]
struct LibraryView {
    tags: Vec<String>,
    all: bool,
    /// Every tag in use.
    #[serde(default)]
    known: Vec<String>,
}

impl LibraryView {
    fn includes(&self, game: &Game) -> bool {
        let matches = |tag: &String| {
            if tag.is_empty() {
                game.tags.is_empty()
            } else {
                game.tags
                    .iter()
                    .any(|own| own.to_lowercase() == tag.to_lowercase())
            }
        };
        self.tags.is_empty()
            || if self.all {
                self.tags.iter().all(matches)
            } else {
                self.tags.iter().any(matches)
            }
    }
}

pub struct Library {
    pub home: String,
    pub games: Vec<Game>,
    pub total: usize,
    /// Every tag in use, and the ones the list is filtered by ("" = games without tags).
    pub known_tags: Vec<String>,
    pub chosen_tags: Vec<String>,
}

#[derive(Clone, Deserialize)]
pub struct Overview {
    #[serde(default)]
    pub engine: String,
    pub title: String,
    pub progress: Progress,
    pub next: Action,
    pub supported: bool,
    pub attention: Vec<Attention>,
    #[serde(default)]
    pub languages: Languages,
    #[serde(default)]
    pub ready: bool,
    #[serde(default)]
    pub errors: Option<u64>,
    #[serde(default)]
    pub jobs: Option<u64>,
    #[serde(default)]
    pub pictures: PictureCounts,
}

#[derive(Clone, Deserialize, Default)]
pub struct Languages {
    pub source: String,
    pub target: String,
}

#[derive(Clone, Deserialize)]
pub struct PictureCounts {
    #[serde(default)]
    pub to_check: u64,
    #[serde(default)]
    pub total: u64,
    /// Unchecked pictures that probably hold text (the rest are mostly art).
    #[serde(default)]
    pub likely: u64,
    /// false: this kind of game has no picture editing yet.
    #[serde(default = "yes")]
    pub supported: bool,
}

impl Default for PictureCounts {
    fn default() -> Self {
        Self {
            to_check: 0,
            total: 0,
            likely: 0,
            supported: true,
        }
    }
}

fn yes() -> bool {
    true
}

#[derive(Clone, Deserialize)]
pub struct Progress {
    pub units: u64,
    pub selected: u64,
    pub translated: u64,
    pub needs_review: u64,
}

#[derive(Clone, Deserialize)]
pub struct Action {
    pub key: String,
    pub label: String,
}

#[derive(Clone, Deserialize)]
pub struct Attention {
    pub text: String,
    pub key: String,
    pub label: String,
}

#[derive(Deserialize)]
pub struct Lines {
    pub rows: Vec<Line>,
    pub target_language: String,
}

// The engine sends [uid, state, source, translation, issue] in display order.
#[derive(Deserialize)]
#[serde(from = "(String, String, String, Option<String>, Option<String>)")]
pub struct Line {
    pub uid: String,
    pub source: String,
    pub state: String,
    pub issue: Option<String>,
    pub line_count_issue: Option<bool>,
    pub translation: String,
}

impl From<(String, String, String, Option<String>, Option<String>)> for Line {
    fn from(
        (uid, state, source, text, issue): (String, String, String, Option<String>, Option<String>),
    ) -> Self {
        Self {
            uid,
            state,
            issue,
            line_count_issue: None,
            source,
            translation: text.unwrap_or_default(),
        }
    }
}

#[derive(Deserialize)]
pub struct Saved {
    pub problems: Vec<String>,
    pub state: String,
    #[serde(default)]
    pub issues: Option<serde_json::Value>,
}

#[derive(Deserialize)]
pub struct Pictures {
    pub rows: Vec<PictureRow>,
    pub agent: bool,
    pub scan: Value,
}

type PictureFields = (
    String,
    String,
    Value,
    Value,
    Option<usize>,
    Option<PathBuf>,
    bool,
);

#[derive(Deserialize)]
#[serde(from = "PictureFields")]
pub struct PictureRow {
    pub path: String,
    pub status: String,
    pub boxes: Option<usize>,
    pub thumbnail: Option<PathBuf>,
    pub marked: bool,
}

impl From<PictureFields> for PictureRow {
    fn from((path, status, _, _, boxes, thumbnail, marked): PictureFields) -> Self {
        Self {
            path,
            status,
            boxes,
            thumbnail,
            marked,
        }
    }
}

#[derive(Deserialize)]
pub struct Picture {
    pub original: PathBuf,
    pub english: Option<PathBuf>,
    pub width: u32,
    pub height: u32,
    pub boxes: Vec<[i32; 4]>,
}

fn saved_home(file: PathBuf) -> Option<PathBuf> {
    let saved = fs::read_to_string(file).ok()?;
    let dir = PathBuf::from(saved.trim());
    dir.is_dir().then_some(dir)
}

fn preference_file() -> Option<PathBuf> {
    let preferences = if cfg!(windows) {
        PathBuf::from(env::var_os("APPDATA")?)
    } else {
        PathBuf::from(env::var_os("HOME")?).join("Library/Application Support")
    };
    Some(preferences.join("GameTL Studio/library_home"))
}

pub fn choose_library(path: Option<&Path>) -> Result<()> {
    let file = preference_file().context("Library preferences folder unavailable")?;
    if let Some(path) = path {
        ensure!(path.is_dir(), "Choose an existing directory");
        let parent = file.parent().unwrap();
        fs::create_dir_all(parent)?;
        let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
        writeln!(tmp, "{}", path.display())?;
        tmp.persist(file)?;
    } else if file.is_file() {
        fs::remove_file(file)?;
    }
    Ok(())
}

// The saved library folder (the old Flutter window used the same file).
fn launch_command(require_bundle: bool) -> Result<Command> {
    let executable = env::current_exe()?;
    let bin_dir = executable
        .parent()
        .context("Missing application directory")?;
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let name = format!("gametl-engine{}", env::consts::EXE_SUFFIX);
    let bundled = bin_dir.join("engine").join(&name);
    let is_bundled = bundled.is_file();
    ensure!(!require_bundle || is_bundled, "Packaged engine is missing");
    let engine = if is_bundled {
        bundled
    } else {
        repo.join("target/release").join(name)
    };
    ensure!(
        engine.is_file(),
        "Engine missing at {}. Build it with cargo build --release --manifest-path engine/Cargo.toml.",
        engine.display()
    );

    let home = env::var_os("GAMETL_HOME")
        .map(PathBuf::from)
        .or_else(|| saved_home(preference_file()?));
    // the packaged Windows app keeps its library (projects, game-libs, logs) in its own folder; a Mac app must not:
    // updating it would delete the library
    let home = home.or_else(|| (is_bundled && cfg!(windows)).then(|| bin_dir.to_path_buf()));

    let mut command = Command::new(engine);
    command
        .arg("api")
        .current_dir(if is_bundled { bin_dir } else { repo });
    if let Some(home) = home {
        command.env("GAMETL_HOME", home);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    Ok(command)
}

pub fn check_bundle() -> Result<()> {
    let scratch = tempfile::tempdir()?;
    let mut command = launch_command(true)?;
    command.env("GAMETL_HOME", scratch.path());
    let mut engine = Engine::spawn(command)?;
    let hello: Value = engine.call("hello", json!({}))?;
    ensure!(hello["version"].is_string(), "Invalid engine handshake");
    Ok(())
}

pub struct Engine {
    child: Child,
    replies: mpsc::Receiver<Result<Value>>,
    events: async_channel::Receiver<Value>,
    id: u64,
}

impl Engine {
    pub fn start() -> Result<Self> {
        Self::spawn(launch_command(false)?)
    }

    pub(super) fn spawn(mut command: Command) -> Result<Self> {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .context("Could not start the GameTL engine")?;
        let output = BufReader::new(child.stdout.take().unwrap());
        let (send, replies) = mpsc::channel();
        let (events_tx, events) = async_channel::unbounded();
        std::thread::spawn(move || {
            for line in output.lines() {
                let parsed = (|| -> Result<Value> { Ok(serde_json::from_str(&line?)?) })();
                match parsed {
                    Ok(message) if message.get("event").is_some() => {
                        let _ = events_tx.send_blocking(message);
                    }
                    reply => {
                        if send.send(reply).is_err() {
                            break;
                        }
                    }
                }
            }
        });
        Ok(Self {
            child,
            replies,
            events,
            id: 0,
        })
    }

    // The worker owns this connection and issues one request at a time.
    pub(super) fn call<T: DeserializeOwned>(&mut self, method: &str, params: Value) -> Result<T> {
        self.id += 1;
        let input = self.child.stdin.as_mut().unwrap();
        writeln!(
            input,
            "{}",
            json!({"id": self.id, "method": method, "params": params})
        )?;
        input.flush()?;
        let mut message = self
            .replies
            .recv()
            .with_context(|| format!("Engine disconnected during {method}"))??;
        ensure!(
            message["id"].as_u64() == Some(self.id),
            "Unexpected engine reply to {method}"
        );
        if let Some(reason) = message["error"].as_str() {
            bail!("{method}: {reason}");
        }
        serde_json::from_value(message["result"].take())
            .with_context(|| format!("Invalid {method} result"))
    }

    pub fn events(&self) -> async_channel::Receiver<Value> {
        self.events.clone()
    }

    pub fn library(&mut self) -> Result<Library> {
        #[derive(Deserialize)]
        struct Hello {
            home: String,
        }
        let hello: Hello = self.call("hello", json!({}))?;
        let mut games: Vec<Game> = self.call("games", json!({}))?;
        let view: LibraryView = self.call("library_view", json!({}))?;
        let total = games.len();
        games.retain(|g| view.includes(g));
        Ok(Library {
            home: hello.home,
            games,
            total,
            known_tags: view.known,
            chosen_tags: view.tags,
        })
    }

    pub fn overview(&mut self, game: &str) -> Result<Overview> {
        self.call("overview", json!({"game": game}))
    }

    pub fn lines(&mut self, game: &str) -> Result<Lines> {
        self.call("lines", json!({"game": game}))
    }

    pub fn save(&mut self, game: &str, uid: &str, text: &str) -> Result<Saved> {
        self.call("save_line", json!({"game": game, "uid": uid, "text": text}))
    }

    pub fn pictures(&mut self, game: &str) -> Result<Pictures> {
        self.call("pictures", json!({"game": game}))
    }

    pub fn picture(&mut self, game: &str, path: &str) -> Result<Picture> {
        let pic: Picture = self.call("picture", json!({"game":game, "path":path}))?;
        ensure!(pic.width > 0 && pic.height > 0, "Empty picture");
        Ok(pic)
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        drop(self.child.stdin.take());
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_overview_fixture() {
        let overview: Overview =
            serde_json::from_str(include_str!("../tests/fixtures/sample_overview.json")).unwrap();
        assert_eq!(overview.progress.units, 120);
        assert_eq!(overview.progress.selected, 105);
        assert_eq!(overview.progress.needs_review, 4);
    }

    #[test]
    fn saved_tag_filter_matches_flutter_including_untagged_games() {
        let mut game = Game {
            id: "a".into(),
            title: Some("A".into()),
            cover: None,
            engine: String::new(),
            tags: vec!["RPG".into()],
            source_path: String::new(),
            project_dir: String::new(),
        };
        let mut view = LibraryView {
            tags: vec!["rpg".into(), "Finished".into()],
            all: false,
            known: vec![],
        };
        assert!(view.includes(&game));
        view.all = true;
        assert!(!view.includes(&game));
        view.tags = vec![String::new()];
        assert!(!view.includes(&game));
        game.tags.clear();
        assert!(view.includes(&game));
        view.tags.clear();
        assert!(view.includes(&game));
    }
}
