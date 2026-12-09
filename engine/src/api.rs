//! `gametl-engine api`: every method the window calls (moved from gametl/api.py). `handle` answers a request.
use crate::library::{self as games, truthy};
use crate::store::{Library, app_home, path_str};
use crate::{pyjson, sessionlog};
use base64::Engine as _;
use serde_json::{Map, Value, json};
use std::path::Path;
use std::sync::Arc;

const NOTE_KINDS: &[&str] = &["CLICK", "PAGE", "DIALOG", "GAME", "INFO", "ERROR", "CRASH"];

type Result<T> = std::result::Result<T, String>;

pub struct Server {
    lib: Option<Library>,
    /// the engines' messages and the running task
    hub: Arc<crate::tasks::Hub>,
}

impl Server {
    pub fn new(hub: Arc<crate::tasks::Hub>) -> Server {
        Server { lib: None, hub }
    }

    fn lib(&mut self) -> Result<&Library> {
        if self.lib.is_none() {
            self.lib = Some(Library::open().map_err(|e| e.to_string())?);
        }
        Ok(self.lib.as_ref().unwrap())
    }

    /// The answer line to a request.
    pub fn handle(&mut self, req: &Value) -> String {
        let method = req.get("method").and_then(Value::as_str).unwrap_or("?");
        let empty = Map::new();
        let params = req.get("params").and_then(Value::as_object).unwrap_or(&empty);
        let id = req.get("id").cloned().unwrap_or(Value::Null);
        let hub = self.hub.clone();
        let answer = match method {
            "overview" => self.overview(params),
            "run" => self.lib().and_then(|lib| crate::translation::translating::run(lib, &hub, params)),
            "picture" => self.lib().and_then(|lib| crate::pictures::picturepage::view(lib, &hub, params)),
            "thumbs" => self.lib().and_then(|lib| crate::pictures::picturepage::thumbs(lib, &hub, params)),
            "find_text" => self.lib().and_then(|lib| crate::pictures::picturescan::find_text(lib, params)),
            "pictures" => self.lib().and_then(|lib| crate::pictures::picturescan::pictures(lib, &hub, params)),
            "picture_scan" => self.lib().and_then(|lib| crate::pictures::picturescan::picture_scan(lib, &hub, params)),
            "redraw" => self.lib().and_then(|lib| crate::pictures::redraw::redraw(lib, &hub, params)),
            "redraw_many" => self.lib().and_then(|lib| crate::pictures::redraw::redraw_many(lib, &hub, params)),
            "export_pictures" => {
                self.lib().and_then(|lib| crate::pictures::picturetransfer::export_pictures(lib, &hub, params))
            }
            "import_pictures" => {
                self.lib().and_then(|lib| crate::pictures::picturetransfer::import_pictures(lib, &hub, params))
            }
            "agent_start" => {
                self.lib().and_then(|lib| crate::pictures::picturetransfer::agent_start(lib, &hub, params))
            }
            "agent_stop" => self.lib().and_then(|lib| crate::pictures::picturetransfer::agent_stop(lib, &hub, params)),
            "agent_reload" => {
                self.lib().and_then(|lib| crate::pictures::picturetransfer::agent_reload(lib, &hub, params))
            }
            "set_cover" => self.lib().and_then(|lib| crate::pictures::picturetransfer::set_cover(lib, params)),
            "reset_cover" => self.lib().and_then(|lib| crate::pictures::picturetransfer::reset_cover(lib, params)),
            "import_translations" => self.lib().and_then(|lib| crate::translation::exchange::import(lib, &hub, params)),
            "unpack_info" => self.lib().and_then(|lib| crate::library::addgame::unpack_info(lib, params)),
            "unpack" => self.lib().and_then(|lib| crate::library::addgame::unpack(lib, &hub, params)),
            "remove_files" => self.lib().and_then(|lib| crate::library::removal::remove_files(lib, params)),
            "remove" => self.lib().and_then(|lib| crate::library::removal::remove(lib, &hub, params)),
            "delete_forever" => crate::library::removal::delete_forever(params),
            m if crate::play::playpage::METHODS.contains(&m) => {
                self.lib().and_then(|lib| crate::play::playpage::call(m, lib, &hub, params))
            }
            "check_game" => crate::library::addgame::check_game(params),
            "add" => crate::library::addgame::add(&hub, params),
            "move_to_game_libs" => crate::library::addgame::move_to_game_libs(&hub),
            "translate" => {
                self.lib().and_then(|lib| crate::translation::translating::translate_method(lib, &hub, params))
            }
            "cancel" => Ok(crate::translation::translating::cancel(&hub, params)),
            _ => self.call(method, params),
        };
        let msg = match answer {
            Ok(result) => json!({"id": id, "result": result}),
            Err(e) => {
                sessionlog::write("ERROR", &format!("{method}: {e}"));
                json!({"id": id, "error": e})
            }
        };
        crate::secrets::redact(&pyjson::dumps(&msg, true))
    }

    fn overview(&mut self, p: &Map<String, Value>) -> Result<Value> {
        let busy = self.hub.busy();
        let game = text(p, "game")?.to_string();
        let lib = self.lib()?;
        let pr = crate::project::Project::open(lib, &game)?;
        crate::project::journey::overview(lib, &pr, busy)
    }

    fn call(&mut self, method: &str, p: &Map<String, Value>) -> Result<Value> {
        match method {
            "hello" => Ok(self.hello()),
            "games" => self.games(),
            "library_view" => self.library_view(),
            "set_library_view" => self.set_library_view(p),
            "set_tags" => self.set_tags(text(p, "game")?, text(p, "tags")?),
            "missing_games" => self.missing_games(),
            "remove_missing" => self.remove_missing(),
            "note" => Ok(note(text(p, "kind")?, p.get("text").ok_or("missing argument: 'text'")?)),
            "report" => report(
                text(p, "page")?,
                text(p, "note")?,
                p.get("png").and_then(Value::as_str).filter(|s| !s.is_empty()),
            ),
            "settings" => crate::settings::settings(self.lib()?),
            "set_settings" => crate::settings::set_settings(self.lib()?, p),
            "options" => crate::settings::options(self.lib()?, p),
            "set_options" => crate::settings::set_options(self.lib()?, p),
            // the project folder may be gone already: then there is nothing to put back
            "english_inside" => {
                let lib = self.lib()?;
                Ok(Value::Bool(match crate::project::Project::open(lib, text(p, "game")?) {
                    Ok(pr) => crate::project::journey::english_inside(&pr)?,
                    Err(_) => false,
                }))
            }
            "put_japanese_back" => {
                let pr = crate::project::Project::open(self.lib()?, text(p, "game")?)?;
                Ok(json!({"restored": crate::project::inplace::restore(&pr, &|_| {})?}))
            }
            m if crate::project::textpage::METHODS.contains(&m) => crate::project::textpage::call(m, self.lib()?, p),
            m if crate::translation::exchange::METHODS.contains(&m) => {
                crate::translation::exchange::call(m, self.lib()?, p)
            }
            m if crate::pictures::picturepage::METHODS.contains(&m) => {
                crate::pictures::picturepage::call(m, self.lib()?, p)
            }
            m if crate::translation::translate::METHODS.contains(&m) => {
                crate::translation::translate::call(m, self.lib()?, p)
            }
            _ => Err(format!("unknown method '{method}'")),
        }
    }

    fn hello(&self) -> Value {
        let home = app_home();
        json!({"version": env!("CARGO_PKG_VERSION"), "home": path_str(&home), "logs": path_str(&home.join("logs"))})
    }

    /// Every library game in the chosen order (library_view), with its cover, tags and whether it is missing.
    fn games(&mut self) -> Result<Value> {
        let sort = self.library_view()?["sort"].as_str().unwrap_or("recent").to_string();
        let rows = self.lib()?.games().map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for mut g in games::sort_games(rows, &sort) {
            let dir = g.get("project_dir").and_then(Value::as_str).filter(|s| !s.is_empty()).unwrap_or(".");
            let cover = crate::pictures::picturetransfer::cover_files(Path::new(dir)).pop();
            g.insert("cover".into(), cover.map_or(Value::Null, |c| Value::from(path_str(&c))));
            let src = g.get("source_path").and_then(Value::as_str).filter(|s| !s.is_empty()).unwrap_or(".");
            g.insert("missing".into(), Value::from(!Path::new(src).exists()));
            let tags = games::tags_of(&g);
            g.insert("tags".into(), Value::from(tags));
            out.push(Value::Object(g));
        }
        Ok(Value::Array(out))
    }

    /// How the game list is shown: sort order, chosen tags (an empty one = games without tags), all chosen tags or
    /// any; also every sort order and every tag in use.
    fn library_view(&mut self) -> Result<Value> {
        let lib = self.lib()?;
        let v = lib.get_setting("library_view").map_err(|e| e.to_string())?;
        let v = v.as_ref().and_then(Value::as_object).cloned().unwrap_or_default();
        let sort = v.get("sort").and_then(Value::as_str).filter(|s| games::SORTS.iter().any(|(k, _)| k == s));
        let tags: Vec<Value> = match v.get("tags") {
            Some(Value::Array(a)) => a.iter().filter(|t| t.is_string()).cloned().collect(),
            _ => Vec::new(),
        };
        let sorts: Map<String, Value> = games::SORTS.iter().map(|(k, n)| (k.to_string(), Value::from(*n))).collect();
        let known = games::all_tags(&lib.games().map_err(|e| e.to_string())?);
        Ok(json!({"sort": sort.unwrap_or("recent"), "tags": tags, "all": v.get("all").is_some_and(truthy),
                  "sorts": sorts, "known": known}))
    }

    fn set_library_view(&mut self, change: &Map<String, Value>) -> Result<Value> {
        let v = self.library_view()?;
        let mut kept = Map::new();
        for k in ["sort", "tags", "all"] {
            kept.insert(k.into(), change.get(k).unwrap_or(&v[k]).clone());
        }
        self.lib()?.set_setting("library_view", &Value::Object(kept)).map_err(|e| e.to_string())?;
        self.library_view()
    }

    /// Tags typed with commas between them → the tags kept.
    fn set_tags(&mut self, game: &str, tags: &str) -> Result<Value> {
        let kept = games::parse_tags(tags);
        self.lib()?.set_tags(game, &kept).map_err(|e| e.to_string())?;
        Ok(Value::from(kept))
    }

    /// Remove the library entries of games whose folder is gone; their project data stays on disk.
    fn remove_missing(&mut self) -> Result<Value> {
        if self.hub.busy() {
            return Err("Something is still running. Wait for it to finish, then try again.".into());
        }
        let rows = self.lib()?.games().map_err(|e| e.to_string())?;
        let gone: Vec<String> = games::missing_games(&rows)
            .iter()
            .filter_map(|g| g.get("id").and_then(Value::as_str).map(String::from))
            .collect();
        for id in &gone {
            self.lib()?.remove(id).map_err(|e| e.to_string())?;
        }
        Ok(json!({"removed": gone.len()}))
    }

    fn missing_games(&mut self) -> Result<Value> {
        let rows = self.lib()?.games().map_err(|e| e.to_string())?;
        Ok(games::missing_games(&rows).iter().map(|g| json!({"id": g["id"], "title": g["title"]})).collect())
    }
}

pub fn text<'a>(p: &'a Map<String, Value>, key: &str) -> Result<&'a str> {
    match p.get(key) {
        Some(Value::String(s)) => Ok(s),
        Some(_) => Err(format!("{key} must be text")),
        None => Err(format!("missing argument: '{key}'")),
    }
}

/// A yes/no parameter (Python truthiness).
pub fn flag(p: &Map<String, Value>, key: &str) -> Result<bool> {
    p.get(key).map(truthy).ok_or_else(|| format!("missing argument: '{key}'"))
}

/// A list of texts parameter.
pub fn list(p: &Map<String, Value>, key: &str) -> Result<Vec<String>> {
    match p.get(key) {
        Some(Value::Array(a)) => {
            Ok(a.iter().map(|v| v.as_str().map(String::from).unwrap_or_else(|| v.to_string())).collect())
        }
        Some(_) => Err(format!("{key} must be a list")),
        None => Err(format!("missing argument: '{key}'")),
    }
}

/// A line from the window for the session log: a click, page, dialog, crash….
fn note(kind: &str, text: &Value) -> Value {
    let text = match text {
        Value::String(s) => s.clone(),
        other => pyjson::dumps(other, false),
    };
    let kind = if NOTE_KINDS.contains(&kind) { kind } else { "INFO" };
    sessionlog::write(kind, &text.chars().take(4000).collect::<String>());
    Value::Bool(true)
}

/// Report a Problem (F12): the note, and the window's screenshot (base64 PNG) next to the log.
fn report(page: &str, note: &str, png: Option<&str>) -> Result<Value> {
    let mut shot = None;
    if let Some(png) = png {
        let bytes = base64::engine::general_purpose::STANDARD.decode(png.trim()).map_err(|e| e.to_string())?;
        let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
        let mut p = sessionlog::log_dir().join(format!("shot-{stamp}.png"));
        for i in 1.. {
            if !p.exists() {
                break;
            }
            p = sessionlog::log_dir().join(format!("shot-{stamp}-{i}.png"));
        }
        std::fs::write(&p, bytes).map_err(|e| e.to_string())?;
        shot = Some(path_str(&p));
    }
    let shown = shot.clone().unwrap_or_else(|| "None".into());
    sessionlog::write("REPORT", &format!("page={page} screenshot={shown} | {}", note.trim()));
    Ok(json!({"shot": shot}))
}
