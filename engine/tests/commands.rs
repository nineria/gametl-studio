//! The commands that came back after Python: a made-up game, the real program, and a stand-in for the image model.
use base64::Engine;
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

struct Place(PathBuf);

impl Drop for Place {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn place() -> Place {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("gametl-commands-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    Place(dir)
}

fn write(path: &Path, content: &[u8]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, content).unwrap();
}

fn png(w: u32, h: u32) -> Vec<u8> {
    let mut out = Vec::new();
    let mut e = png::Encoder::new(&mut out, w, h);
    e.set_color(png::ColorType::Rgb);
    let mut writer = e.write_header().unwrap();
    writer.write_image_data(&vec![90; (w * h * 3) as usize]).unwrap();
    writer.finish().unwrap();
    out
}

/// A tiny RPG Maker MV game: one item with a Japanese name.
fn make_game(root: &Path) -> PathBuf {
    let game = root.join("game");
    let data = game.join("data");
    write(&game.join("js/rpg_core.js"), b"// v1.6.2\n");
    write(&game.join("js/plugins.js"), b"var $plugins =\n[\n];\n");
    write(&game.join("index.html"), b"<html></html>");
    write(&game.join("Game.exe"), b"MZ");
    let system = json!({"gameTitle": "テスト", "terms": {"messages": {}, "commands": [], "basic": [], "params": []}});
    write(&data.join("System.json"), system.to_string().as_bytes());
    let items = json!([null, {"id": 1, "name": "回復薬です", "description": "", "price": 10, "note": ""}]);
    write(&data.join("Items.json"), items.to_string().as_bytes());
    write(&data.join("MapInfos.json"), b"[null]");
    write(&game.join("img/titles1/Title.png"), &png(100, 50));
    game
}

struct Run<'a> {
    home: &'a Path,
    base: Option<String>,
}

impl Run<'_> {
    fn go(&self, args: &[&str]) -> Output {
        let mut c = Command::new(env!("CARGO_BIN_EXE_gametl-engine"));
        c.args(args).env("GAMETL_HOME", self.home).env("OPENROUTER_API_KEY", "test-key-not-real");
        c.env("GAMETL_KEY_SERVICE", "gametl-studio-test-never-written-commands");
        if let Some(b) = &self.base {
            c.env("GAMETL_OPENROUTER_BASE", b);
        }
        c.output().unwrap()
    }

    fn ok(&self, args: &[&str]) -> String {
        let o = self.go(args);
        let (out, err) = (String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
        assert!(o.status.success(), "{args:?} failed: {out}\n{err}");
        out.into_owned()
    }

    fn refused(&self, args: &[&str]) -> String {
        let o = self.go(args);
        assert!(!o.status.success(), "{args:?} should have been refused");
        String::from_utf8_lossy(&o.stderr).into_owned()
    }
}

/// The JSON a command ends its output with (it starts a line; log lines before it may hold brackets too).
fn last_json(out: &str) -> Value {
    let starts = |c: char| {
        out.starts_with(c)
            || out.contains(&format!(
                "
{c}"
            ))
    };
    assert!(starts('{') || starts('['), "JSON in the output: {out}");
    let line = |c: char| {
        if out.starts_with(c) {
            Some(0)
        } else {
            out.rfind(&format!(
                "
{c}"
            ))
            .map(|i| i + 1)
        }
    };
    let at = line('{').into_iter().chain(line('[')).max().unwrap();
    serde_json::from_str(&out[at..]).unwrap_or_else(|e| panic!("{e}: {out}"))
}

fn uid_of(run: &Run, project: &str) -> String {
    let out = run.ok(&["review", project, "--search", "回復薬"]);
    out.lines().next().expect("the item's line").trim().to_string()
}

fn item_price(project: &Path) -> i64 {
    let raw = std::fs::read(project.join("work/data/Items.json")).unwrap();
    serde_json::from_slice::<Value>(&raw).unwrap()[1]["price"].as_i64().unwrap()
}

#[test]
fn import_chooses_the_folder_and_the_game_type() {
    let p = place();
    let game = make_game(&p.0);
    let run = Run { home: &p.0.join("home"), base: None };
    let game = game.to_str().unwrap();
    let err = run.refused(&["import", game, "--adapter", "wolf"]);
    assert!(err.contains("no adapter recognises"), "{err}");
    let dir = p.0.join("my project");
    run.ok(&["import", game, "--adapter", "rpgmaker-mvmz", "--project-dir", dir.to_str().unwrap(), "--no-inventory"]);
    assert!(dir.join("project.db").is_file());
    assert!(!p.0.join("home/projects").exists() || std::fs::read_dir(p.0.join("home/projects")).unwrap().count() == 0);
}

#[test]
fn rescan_restores_plugin_markers_and_keeps_visible_translations() {
    let p = place();
    let game = make_game(&p.0);
    let plugins = json!([
        {"name": "EventRules", "status": true, "parameters": {"commentOfConditions": "出現条件"}},
        {"name": "MPP_ChoiceEX", "status": true, "parameters": {
            "Choice Help Commands": "[\"選択肢ヘルプ\",\"<選択肢ヘルプ>\"]", "HelpText": "選んでください。"
        }}
    ]);
    write(&game.join("js/plugins.js"), format!("var $plugins = {plugins};\n").as_bytes());
    let map = json!({"displayName": "", "note": "", "events": [null, {"id": 1, "name": "Event", "pages": [{
        "list": [
            {"code": 111, "indent": 0, "parameters": [12, "//出現条件"]},
            {"code": 108, "indent": 1, "parameters": ["true"]},
            {"code": 412, "indent": 0, "parameters": []},
            {"code": 108, "indent": 0, "parameters": ["選択肢ヘルプ"]},
            {"code": 408, "indent": 0, "parameters": ["道具を使います。"]},
            {"code": 101, "indent": 0, "parameters": ["", 0, 0, 2]},
            {"code": 401, "indent": 0, "parameters": ["こんにちは。"]},
            {"code": 0, "indent": 0, "parameters": []}
        ]
    }]}]});
    write(&game.join("data/Map001.json"), map.to_string().as_bytes());
    let run = Run { home: &p.0.join("home"), base: None };
    let dir = p.0.join("project");
    let d = dir.to_str().unwrap();
    run.ok(&["import", game.to_str().unwrap(), "--project-dir", d]);
    for (source, english) in
        [("こんにちは。", "Hello."), ("道具を使います。", "Use an item."), ("選んでください。", "Please choose.")]
    {
        let found = run.ok(&["review", d, "--search", source]);
        let uid = found.lines().next().unwrap();
        run.ok(&["review", d, "--set", uid, english]);
    }
    let markers = [
        ("js/plugins.js#0/parameters/commentOfConditions", "Spawn Conditions", "machine"),
        ("js/plugins.js#1/parameters/Choice Help Commands/@json/0", "Choice Help", "imported"),
    ];
    // Simulate a project scanned and translated by the older scanner.
    let db = rusqlite::Connection::open(dir.join("project.db")).unwrap();
    for (uid, english, status) in markers {
        assert_eq!(db.execute("UPDATE units SET classification='visible', selected=1 WHERE uid=?", [uid]).unwrap(), 1);
        db.execute("INSERT INTO translations(uid,text,status,origin) VALUES(?,?,?,?)", [uid, english, status, status])
            .unwrap();
    }
    drop(db);
    let scanned = run.ok(&["inventory", d]);
    assert!(scanned.contains("Dropped 2 machine translations"), "{scanned}");
    let db = rusqlite::Connection::open(dir.join("project.db")).unwrap();
    for (uid, _, _) in markers {
        let state: (String, i64) = db
            .query_row("SELECT classification, selected FROM units WHERE uid=?", [uid], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap();
        assert_eq!(state, ("internal".into(), 0));
        let remaining: i64 =
            db.query_row("SELECT COUNT(*) FROM translations WHERE uid=?", [uid], |r| r.get(0)).unwrap();
        assert_eq!(remaining, 0);
        let history: i64 = db
            .query_row("SELECT COUNT(*) FROM history WHERE uid=? AND note LIKE '%classified internal%'", [uid], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(history, 1);
    }
    drop(db);
    run.ok(&["apply", d]);
    let applied = std::fs::read_to_string(dir.join("work/js/plugins.js")).unwrap();
    let applied: Value =
        serde_json::from_str(applied[applied.find('[').unwrap()..].trim().trim_end_matches(';')).unwrap();
    assert_eq!(applied[0]["parameters"]["commentOfConditions"], "出現条件");
    assert_eq!(applied[1]["parameters"]["Choice Help Commands"], "[\"選択肢ヘルプ\",\"<選択肢ヘルプ>\"]");
    assert_eq!(applied[1]["parameters"]["HelpText"], "Please choose.");
    let applied_map = std::fs::read_to_string(dir.join("work/data/Map001.json")).unwrap();
    assert!(applied_map.contains("//出現条件"));
    assert!(applied_map.contains("Use an item."));
    assert!(applied_map.contains("Hello."));
}

#[test]
fn a_lost_translation_comes_back_from_its_patch() {
    let p = place();
    let game = make_game(&p.0);
    let run = Run { home: &p.0.join("home"), base: None };
    let dir = p.0.join("project");
    let d = dir.to_str().unwrap();
    run.ok(&["import", game.to_str().unwrap(), "--project-dir", d]);
    let uid = uid_of(&run, d);
    run.ok(&["review", d, "--set", &uid, "Healing Potion"]);
    run.ok(&["apply", d]);
    run.ok(&["validate", d]);
    let built = last_json(&run.ok(&["build-patch", d]));
    let zip = built["zip"].as_str().unwrap();
    // lost; the patch brings it back as an imported line
    run.ok(&["review", d, "--restore", &uid]);
    assert!(run.ok(&["review", d, "--search", "回復薬"]).contains("untranslated"));
    let back = last_json(&run.ok(&["reimport-patch", d, zip]));
    assert_eq!(back, json!({"recovered": 1, "stored": 1}));
    let shown = run.ok(&["review", d, "--search", "回復薬"]);
    assert!(shown.contains("Healing Potion") && shown.contains("imported"), "{shown}");
    // your own edit is kept
    run.ok(&["review", d, "--set", &uid, "My Potion"]);
    let back = last_json(&run.ok(&["reimport-patch", d, zip]));
    assert_eq!(back, json!({"recovered": 1, "stored": 0}));
    assert!(run.ok(&["review", d, "--search", "回復薬"]).contains("My Potion"));
    // a file that isn't a patch stops it
    write(&p.0.join("not.zip"), b"nope");
    run.refused(&["reimport-patch", d, p.0.join("not.zip").to_str().unwrap()]);
    assert!(!std::fs::read_dir(&dir).unwrap().flatten().any(|e| e.file_name().to_string_lossy().contains("reimport")));
}

#[test]
fn gameplay_changes_are_opt_in_and_named_in_the_patch() {
    let p = place();
    let game = make_game(&p.0);
    write(&game.join("save/file1.rpgsave"), b"the player's save");
    let run = Run { home: &p.0.join("home"), base: None };
    let dir = p.0.join("project");
    let d = dir.to_str().unwrap();
    run.ok(&["import", game.to_str().unwrap(), "--project-dir", d]);
    // only the game's data, and only what exists
    let err = run.refused(&["gameplay", d, "--add", "save/file1.rpgsave", "[0]", "1"]);
    assert!(err.contains("isn't one of this game's text files"), "{err}");
    run.refused(&["gameplay", d, "--add", "../outside.json", "[0]", "1"]);
    let err = run.refused(&["gameplay", d, "--add", "data/Items.json", "[1, \"nothing\"]", "1"]);
    assert!(err.contains("has nothing at"), "{err}");

    let out = run.ok(&["gameplay", d, "--add", "data/Items.json", "[1, \"price\"]", "99", "--reason", "cheaper"]);
    assert!(out.contains("recorded gameplay change #1"), "{out}");
    let listed = last_json(&out[out.find('[').unwrap()..]);
    assert_eq!((&listed[0]["before"], &listed[0]["after"], &listed[0]["enabled"]), (&json!(10), &json!(99), &json!(0)));
    // recorded only: nothing changes yet
    let uid = uid_of(&run, d);
    run.ok(&["review", d, "--set", &uid, "Potion"]);
    run.ok(&["apply", d]);
    assert_eq!(item_price(&dir), 10);

    run.ok(&["gameplay", d, "--enable", "1"]);
    run.ok(&["apply", d]);
    assert_eq!(item_price(&dir), 99);
    let summary = last_json(&run.ok(&["validate", d]));
    assert_eq!(summary["errors"], json!(0), "{summary}");

    // the patch asks first, then names it
    let err = run.refused(&["build-patch", d]);
    assert!(err.contains("enabled gameplay changes exist"), "{err}");
    let built = last_json(&run.ok(&["build-patch", d, "--with-gameplay"]));
    assert_eq!(built["gameplay_changes"], json!(1));
    let checked = last_json(&run.ok(&["verify-patch", built["zip"].as_str().unwrap()]));
    assert_eq!(checked["gameplay_changes"], json!(1));
    let install = std::fs::read_to_string(Path::new(built["dir"].as_str().unwrap()).join("INSTALL.txt")).unwrap();
    assert!(install.contains("reviewed GAMEPLAY change"), "{install}");
    let report = last_json(&run.ok(&["report", d]));
    let html = std::fs::read_to_string(report["html"].as_str().unwrap()).unwrap();
    assert!(html.contains("Gameplay changes") && html.contains("cheaper"));

    // turned off again: the original value, and an ordinary build
    run.ok(&["gameplay", d, "--disable", "1"]);
    run.ok(&["apply", d]);
    assert_eq!(item_price(&dir), 10);
    assert_eq!(std::fs::read(game.join("save/file1.rpgsave")).unwrap(), b"the player's save");
}

/// A stand-in for the image model: what was sent to it, answered with the picture it got.
fn image_model() -> (String, std::sync::mpsc::Receiver<Vec<u8>>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for s in listener.incoming().flatten() {
            let mut s = s;
            let Some((_, body)) = read_request(&mut s) else { continue };
            let url = body["messages"][0]["content"]
                .as_array()
                .into_iter()
                .flatten()
                .find_map(|c| c["image_url"]["url"].as_str())
                .unwrap_or("")
                .to_string();
            let raw = base64::engine::general_purpose::STANDARD.decode(url.split_once(',').map_or("", |x| x.1));
            let _ = tx.send(raw.unwrap_or_default());
            let answer = json!({"id": "x", "model": "test", "usage": {"cost": 0.0},
                                "choices": [{"message": {"images": [{"image_url": {"url": url}}]}}]});
            reply(&mut s, 200, &answer);
        }
    });
    (base, rx)
}

/// One HTTP request from a stand-in server's connection: its first line ("POST /batches HTTP/1.1") and JSON body.
fn read_request(s: &mut std::net::TcpStream) -> Option<(String, Value)> {
    let mut seen = Vec::new();
    let mut buf = [0u8; 65536];
    let head_end = loop {
        let n = s.read(&mut buf).unwrap_or(0);
        if n == 0 {
            return None;
        }
        seen.extend_from_slice(&buf[..n]);
        if let Some(at) = seen.windows(4).position(|w| w == b"\r\n\r\n") {
            break at + 4;
        }
    };
    let head = String::from_utf8_lossy(&seen[..head_end]).into_owned();
    let size: usize = head
        .to_lowercase()
        .lines()
        .find_map(|l| l.strip_prefix("content-length:").map(|v| v.trim().parse().unwrap_or(0)))
        .unwrap_or(0);
    while seen.len() < head_end + size {
        let n = s.read(&mut buf).unwrap_or(0);
        if n == 0 {
            break;
        }
        seen.extend_from_slice(&buf[..n]);
    }
    let first = head.lines().next().unwrap_or("").to_string();
    Some((first, serde_json::from_slice(&seen[head_end..]).unwrap_or(Value::Null)))
}

fn reply(s: &mut std::net::TcpStream, status: u16, answer: &Value) {
    let answer = answer.to_string();
    let _ = write!(
        s,
        "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
        answer.len()
    );
}

fn size_of_png(raw: &[u8]) -> (u32, u32) {
    let d = png::Decoder::new(std::io::Cursor::new(raw)).read_info().unwrap();
    (d.info().width, d.info().height)
}

#[test]
fn image_ai_sends_only_the_crop() {
    let p = place();
    let game = make_game(&p.0);
    let (base, sent) = image_model();
    let run = Run { home: &p.0.join("home"), base: Some(base) };
    let dir = p.0.join("project");
    let d = dir.to_str().unwrap();
    run.ok(&["import", game.to_str().unwrap(), "--project-dir", d]);
    let picture = "img/titles1/Title.png";
    let out = run.ok(&[
        "image-ai",
        d,
        picture,
        "--box",
        "10",
        "10",
        "30",
        "20",
        "--margin",
        "5",
        "--text",
        "Start",
        "--model",
        "google/test-image",
    ]);
    let got = last_json(&out[out.find("{\n").unwrap()..]);
    assert_eq!(got["regions"][0]["box"], json!([10, 10, 30, 20]));
    // the whole picture is 100 × 50: only the box and what surrounds it left this computer (small boxes get more
    // context, to give the model enough to see)
    let crop = &got["regions"][0]["crop_box"];
    let crop: Vec<u32> = crop.as_array().unwrap().iter().map(|n| n.as_u64().unwrap() as u32).collect();
    assert!(crop[2] <= 50 && crop[3] <= 35, "{crop:?}");
    let upload = sent.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
    // it may be enlarged before sending: its shape is the crop's, not the whole picture's
    let (w, h) = size_of_png(&upload);
    let (cw, ch) = (crop[2] - crop[0], crop[3] - crop[1]);
    assert!((w as f64 / h as f64 - cw as f64 / ch as f64).abs() < 0.02, "{w}×{h} against {cw}×{ch}");
    assert!(run.ok(&["images", d, "--all"]).contains("[localized"));
    // a box that misses the picture costs nothing
    let err = run.refused(&["image-ai", d, picture, "--box", "500", "500", "600", "600", "--text", "x"]);
    assert!(err.contains("outside the picture"), "{err}");
    assert!(sent.try_recv().is_err());
    run.refused(&["image-ai", d, picture, "--box", "1", "2", "3"]);
}

#[test]
fn image_detect_runs_on_this_computer() {
    let p = place();
    let game = make_game(&p.0);
    // nowhere to upload to: finding text needs no network
    let run = Run { home: &p.0.join("home"), base: Some("http://127.0.0.1:9".into()) };
    let dir = p.0.join("project");
    let d = dir.to_str().unwrap();
    run.ok(&["import", game.to_str().unwrap(), "--project-dir", d]);
    let out = run.ok(&["image-detect", d, "img/titles1/Title.png"]);
    assert_eq!(last_json(&out), json!([])); // a plain picture holds no text
    run.refused(&["image-detect", d, "img/titles1/none.png"]);
}

/// Every file under `dir` (relative path, bytes).
fn snapshot(dir: &Path) -> std::collections::BTreeMap<String, Vec<u8>> {
    let mut out = std::collections::BTreeMap::new();
    let mut todo = vec![dir.to_path_buf()];
    while let Some(d) = todo.pop() {
        for en in std::fs::read_dir(&d).unwrap() {
            let path = en.unwrap().path();
            if path.is_dir() {
                todo.push(path);
            } else {
                let rel = path.strip_prefix(dir).unwrap().to_string_lossy().replace('\\', "/");
                out.insert(rel, std::fs::read(&path).unwrap());
            }
        }
    }
    out
}

/// The window's engine: sends one request and reads lines until `done` says the answer is there.
fn ask(
    api: &mut (std::process::ChildStdin, std::io::Lines<std::io::BufReader<std::process::ChildStdout>>),
    req: Value,
    done: impl Fn(&Value) -> bool,
) -> Value {
    writeln!(api.0, "{req}").unwrap();
    api.0.flush().unwrap();
    loop {
        let line = api.1.next().expect("the engine answers").unwrap();
        let Ok(msg) = serde_json::from_str::<Value>(&line) else { continue };
        if done(&msg) {
            return msg;
        }
    }
}

/// The games in game-libs: `<engine>/<title>` (holding `Game` and `Translation`).
fn copies_in(libs: &Path) -> Vec<PathBuf> {
    let dirs = |d: &Path| -> Vec<PathBuf> { std::fs::read_dir(d).unwrap().map(|e| e.unwrap().path()).collect() };
    dirs(libs).iter().flat_map(|engine| dirs(engine)).collect()
}

/// Adding a game (here by its program) copies it into `<library>/game-libs`: the folder it came from can be deleted after.
#[test]
fn an_added_game_is_copied_so_its_source_can_be_deleted() {
    use std::io::BufRead;
    let p = place();
    let game = make_game(&p.0);
    write(&game.join("save/file1.rpgsave"), b"player save");
    let home = p.0.join("home");
    let mut child = Command::new(env!("CARGO_BIN_EXE_gametl-engine"))
        .arg("api")
        .env("GAMETL_HOME", &home)
        .env("GAMETL_KEY_SERVICE", "gametl-studio-test-never-written-commands")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let stdout = std::io::BufReader::new(child.stdout.take().unwrap()).lines();
    let mut api = (child.stdin.take().unwrap(), stdout);
    let is_end = |m: &Value| matches!(m["event"].as_str(), Some("done" | "failed"));
    let exe = game.join("Game.exe");
    let end = ask(&mut api, json!({"id": 1, "method": "add", "params": {"path": exe}}), is_end);
    assert_eq!(end["event"], "done", "{end}");
    let reuse = ask(&mut api, json!({"id": 3, "method": "add", "params": {"path": game}}), is_end);
    assert_eq!(reuse["event"], "done", "{reuse}");
    let copies = copies_in(&home.join("game-libs"));
    assert_eq!(copies.len(), 1, "one copy: {copies:?}");
    assert!(copies[0].ends_with("テスト"), "named after the game, in its engine's folder: {copies:?}");
    assert!(copies[0].join("Translation/project.db").is_file(), "the project beside the game");
    assert!(!home.join("projects").exists(), "no separate projects folder");
    let copies = [copies[0].join("Game")];
    assert_eq!(std::fs::read(copies[0].join("save/file1.rpgsave")).unwrap(), b"player save");
    assert!(copies[0].join("data/Items.json").is_file());
    std::fs::remove_dir_all(&game).unwrap();
    let again = ask(&mut api, json!({"id": 2, "method": "add", "params": {"path": copies[0]}}), is_end);
    assert_eq!(again["event"], "done", "{again}");
    drop(api);
    let _ = child.wait();
    assert_eq!(copies_in(&home.join("game-libs")).len(), 1, "the same game, not a second one");
}

/// A game added before game-libs (English already in its own folder) moves into game-libs, and Put Japanese Back still
/// gives it its original files.
#[test]
fn an_older_library_game_moves_into_game_libs() {
    use std::io::BufRead;
    let p = place();
    let game = make_game(&p.0);
    let before = snapshot(&game);
    let home = p.0.join("home");
    let run = Run { home: &home, base: None };
    let dir = p.0.join("project");
    let d = dir.to_str().unwrap();
    run.ok(&["import", game.to_str().unwrap(), "--project-dir", d]);
    let uid = uid_of(&run, d);
    run.ok(&["review", d, "--set", &uid, "Healing Potion"]);
    // copies made in game-libs before `<title>/Game`: right in game-libs, and `<engine>/<title>`
    let flat = make_game(&home.join("game-libs"));
    run.ok(&["import", flat.to_str().unwrap(), "--project-dir", p.0.join("project2").to_str().unwrap()]);
    let filed = home.join("game-libs/Some Engine/filed");
    std::fs::create_dir_all(filed.parent().unwrap()).unwrap();
    std::fs::rename(make_game(&p.0.join("x")), &filed).unwrap();
    run.ok(&["import", filed.to_str().unwrap(), "--project-dir", p.0.join("project3").to_str().unwrap()]);
    let mut child = Command::new(env!("CARGO_BIN_EXE_gametl-engine"))
        .arg("api")
        .env("GAMETL_HOME", &home)
        .env("GAMETL_KEY_SERVICE", "gametl-studio-test-never-written-commands")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let stdout = std::io::BufReader::new(child.stdout.take().unwrap()).lines();
    let mut api = (child.stdin.take().unwrap(), stdout);
    let is_end = |m: &Value| matches!(m["event"].as_str(), Some("done" | "failed"));
    let end = ask(&mut api, json!({"id": 1, "method": "run", "params": {"game": d, "action": "build"}}), is_end);
    assert_eq!(end["event"], "done", "{end}");
    let moved = ask(&mut api, json!({"id": 2, "method": "move_to_game_libs", "params": {}}), is_end);
    assert_eq!(moved["result"]["moved"], 3, "{moved}");
    assert!(!game.exists(), "on the same drive the folder itself moved");
    assert!(!dir.exists(), "the project moved too");
    let copies = copies_in(&home.join("game-libs"));
    assert_eq!(copies.len(), 3, "each in its engine's folder: {copies:?}");
    for c in &copies {
        assert!(c.join("Game/data/Items.json").is_file() && c.join("Translation/project.db").is_file(), "{c:?}");
    }
    assert!(
        copies.iter().any(|c| c.ends_with("Some Engine/filed")),
        "an <engine>/<title> copy stays where it is: {copies:?}"
    );
    let title = copies.iter().find(|c| c.ends_with("テスト")).unwrap();
    let copy = title.join("Game");
    let d = title.join("Translation");
    let d = d.to_str().unwrap();
    assert!(std::fs::read_to_string(copy.join("data/Items.json")).unwrap().contains("Healing Potion"));
    let end = ask(&mut api, json!({"id": 5, "method": "run", "params": {"game": d, "action": "build"}}), is_end);
    assert_eq!(end["event"], "done", "the moved project still builds: {end}");
    let back = ask(&mut api, json!({"id": 3, "method": "put_japanese_back", "params": {"game": d}}), |m| m["id"] == 3);
    assert!(back.get("error").is_none_or(Value::is_null), "{back}");
    let again = ask(&mut api, json!({"id": 4, "method": "move_to_game_libs", "params": {}}), is_end);
    assert_eq!(again["result"]["moved"], 0, "already there: {again}");
    drop(api);
    let _ = child.wait();
    assert_eq!(std::fs::read(copy.join("data/Items.json")).unwrap(), before["data/Items.json"]);
}

/// Hard rule: English written into the game's own folder never changes the original, and Put Japanese Back gives the
/// game folder back byte for byte (saves untouched, files GameTL added removed).
#[test]
fn put_japanese_back_restores_the_game_folder_byte_for_byte() {
    use std::io::BufRead;
    let p = place();
    let game = make_game(&p.0);
    write(&game.join("save/file1.rpgsave"), b"player save");
    let before = snapshot(&game);
    let run = Run { home: &p.0.join("home"), base: None };
    let dir = p.0.join("project");
    let d = dir.to_str().unwrap();
    run.ok(&["import", game.to_str().unwrap(), "--project-dir", d]);
    assert!(dir.join("original/data/Items.json").is_file(), "the game uses its own folder by default");
    let uid = uid_of(&run, d);
    run.ok(&["review", d, "--set", &uid, "Healing Potion"]);

    let mut child = Command::new(env!("CARGO_BIN_EXE_gametl-engine"))
        .arg("api")
        .env("GAMETL_HOME", p.0.join("home"))
        .env("GAMETL_KEY_SERVICE", "gametl-studio-test-never-written-commands")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let stdout = std::io::BufReader::new(child.stdout.take().unwrap()).lines();
    let mut api = (child.stdin.take().unwrap(), stdout);
    let is_end = |m: &Value| matches!(m["event"].as_str(), Some("done" | "failed"));
    let end = ask(&mut api, json!({"id": 1, "method": "run", "params": {"game": d, "action": "build"}}), is_end);
    assert_eq!(end["event"], "done", "{end}");
    let items = std::fs::read_to_string(game.join("data/Items.json")).unwrap();
    assert!(items.contains("Healing Potion"), "{items}");
    let original = std::fs::read(dir.join("original/data/Items.json")).unwrap();
    assert_eq!(original, before["data/Items.json"], "the hard-linked original changed");
    assert_eq!(std::fs::read(game.join("save/file1.rpgsave")).unwrap(), b"player save");

    let back = ask(&mut api, json!({"id": 2, "method": "put_japanese_back", "params": {"game": d}}), |m| m["id"] == 2);
    assert!(back.get("error").is_none_or(Value::is_null), "{back}");
    drop(api);
    let _ = child.wait();
    let after = snapshot(&game);
    assert_eq!(after.keys().collect::<Vec<_>>(), before.keys().collect::<Vec<_>>());
    for (rel, bytes) in &before {
        assert!(after[rel] == *bytes, "{rel} differs after Put Japanese Back");
    }
}

/// What the stand-in OpenRouter was sent, and how it misbehaves next.
#[derive(Default)]
struct Provider {
    /// POST /batches received (every one would be a paid job on OpenRouter)
    posts: usize,
    /// POST /chat/completions received
    chats: usize,
    /// the next POST /batches creates its job, but the answer never arrives (the connection drops)
    lose_next_reply: bool,
    /// GET /batches leaves the jobs out (the provider's list doesn't show them)
    list_hides: bool,
    /// the next GET /batches/{id} answers 404 (a job just made can be invisible for a moment)
    not_found_once: bool,
    /// chat answers hold a code placeholder that no line has
    garbled: bool,
    /// each job: id, metadata, requests
    jobs: Vec<(String, Value, Vec<Value>)>,
}

/// A chat answer for a translation request: "Healing Potion" for every line it asks for.
fn translated(body: &Value) -> Value {
    let user = body["messages"].as_array().into_iter().flatten().find(|m| m["role"] == "user");
    let asked: Value =
        serde_json::from_str(user.and_then(|m| m["content"].as_str()).unwrap_or("{}")).unwrap_or_default();
    let n = asked["translate"].as_array().map_or(0, Vec::len);
    let content = Value::from(vec!["Healing Potion"; n]).to_string();
    json!({"id": "chat-1", "model": "test/model", "usage": {"cost": 0.0}, "choices": [{"message": {"content": content}}]})
}

/// A stand-in OpenRouter for Batch: jobs are created by POST /batches and are finished the first time they are asked
/// for.
fn openrouter() -> (String, std::sync::Arc<std::sync::Mutex<Provider>>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let state = std::sync::Arc::new(std::sync::Mutex::new(Provider::default()));
    let shared = state.clone();
    std::thread::spawn(move || {
        for s in listener.incoming().flatten() {
            let mut s = s;
            let Some((first, body)) = read_request(&mut s) else { continue };
            let mut p = shared.lock().unwrap();
            let path = first.split(' ').nth(1).unwrap_or("").to_string();
            if first.starts_with("POST") && path == "/batches" {
                p.posts += 1;
                let id = format!("batch-{}", p.posts);
                let requests = body["requests"].as_array().cloned().unwrap_or_default();
                p.jobs.push((id.clone(), body["metadata"].clone(), requests));
                if std::mem::take(&mut p.lose_next_reply) {
                    continue; // dropped without an answer: the job exists, the engine never hears its id
                }
                reply(&mut s, 200, &json!({"id": id, "status": "validating", "model": "test/model"}));
            } else if first.starts_with("POST") && path == "/chat/completions" {
                p.chats += 1;
                let mut answer = translated(&body);
                if p.garbled {
                    let content = answer["choices"][0]["message"]["content"].as_str().unwrap_or_default();
                    answer["choices"][0]["message"]["content"] = content.replace("Potion", "\u{27e6}9\u{27e7}").into();
                }
                reply(&mut s, 200, &answer);
            } else if path.starts_with("/batches?") {
                let data: Vec<Value> = if p.list_hides {
                    Vec::new()
                } else {
                    p.jobs.iter().map(|(id, meta, _)| json!({"id": id, "metadata": meta})).collect()
                };
                reply(&mut s, 200, &json!({"data": data}));
            } else if let Some(id) = path.strip_prefix("/batches/") {
                if std::mem::take(&mut p.not_found_once) {
                    reply(&mut s, 404, &json!({"error": {"message": "not found"}}));
                    continue;
                }
                match p.jobs.iter().find(|(j, ..)| j == id) {
                    Some((_, _, requests)) => {
                        let results: Vec<Value> = requests
                            .iter()
                            .map(|r| {
                                json!({"custom_id": r["custom_id"],
                                       "response": {"status_code": 200, "body": translated(&r["body"])}})
                            })
                            .collect();
                        reply(&mut s, 200, &json!({"id": id, "status": "completed", "results": results}));
                    }
                    None => reply(&mut s, 404, &json!({"error": {"message": "not found"}})),
                }
            } else {
                reply(&mut s, 404, &json!({"error": {"message": format!("not here: {first}")}}));
            }
        }
    });
    (base, state)
}

/// A made-up game ready for Batch: imported, the model set, and a Batch probe that worked (as `probe` records it).
fn batch_game(p: &Place, base: &str) -> (PathBuf, String) {
    let game = make_game(&p.0);
    let run = Run { home: &p.0.join("home"), base: Some(base.to_string()) };
    let dir = p.0.join("project");
    let d = dir.to_str().unwrap().to_string();
    run.ok(&["import", game.to_str().unwrap(), "--project-dir", &d]);
    run.ok(&["settings", &d, "--model", "test/model"]);
    let db = rusqlite::Connection::open(dir.join("project.db")).unwrap();
    db.execute("INSERT INTO probes(at, kind, requested_model, ok) VALUES(1, 'batch', 'test/model:batch', 1)", [])
        .unwrap();
    (dir, d)
}

fn english_of(run: &Run, d: &str) -> String {
    run.ok(&["review", d, "--search", "回復薬"])
}

/// A wrong code in the answer for a line never retried before is retried, then reported: it does not stop the translation.
#[test]
fn a_garbled_chat_answer_does_not_stop_the_translation() {
    let p = place();
    let (base, provider) = openrouter();
    let (_, d) = batch_game(&p, &base);
    provider.lock().unwrap().garbled = true;
    let run = Run { home: &p.0.join("home"), base: Some(base) };
    run.ok(&["translate", &d, "--mode", "chat"]);
    assert!(english_of(&run, &d).contains("untranslated"));
    assert!(provider.lock().unwrap().chats > 1);
}

/// Batch answers are read once; running again (or Resume) never sends the lines a second time.
#[test]
fn batch_answers_are_imported_once_and_never_sent_again() {
    let p = place();
    let (base, provider) = openrouter();
    let (_, d) = batch_game(&p, &base);
    let run = Run { home: &p.0.join("home"), base: Some(base) };
    let first = last_json(&run.ok(&["translate", &d, "--mode", "batch"]));
    assert_eq!(first["submitted_jobs"], json!([1]), "{first}");
    assert!(english_of(&run, &d).contains("untranslated"), "not answered yet");
    let second = last_json(&run.ok(&["translate", &d, "--mode", "batch"]));
    assert_eq!(second["refreshed"]["imported"], 1, "{second}");
    assert!(english_of(&run, &d).contains("Healing Potion"));
    run.ok(&["resume", &d]);
    run.ok(&["translate", &d, "--mode", "batch"]);
    let p = provider.lock().unwrap();
    assert_eq!((p.posts, p.chats), (1, 0), "one Batch job, nothing sent twice");
}

/// The job was made but its answer was lost: the next run finds it in OpenRouter's list instead of sending it again.
#[test]
fn a_lost_batch_reply_is_found_again_not_sent_twice() {
    let p = place();
    let (base, provider) = openrouter();
    let (_, d) = batch_game(&p, &base);
    let run = Run { home: &p.0.join("home"), base: Some(base) };
    provider.lock().unwrap().lose_next_reply = true;
    run.refused(&["translate", &d, "--mode", "batch"]);
    let again = last_json(&run.ok(&["translate", &d, "--mode", "batch"]));
    assert_eq!(again["refreshed"]["imported"], 1, "{again}");
    assert_eq!(again["submitted_jobs"], json!([]), "{again}");
    assert!(english_of(&run, &d).contains("Healing Potion"));
    assert_eq!(provider.lock().unwrap().posts, 1);
}

/// A lost answer and a job OpenRouter doesn't list: its lines stay blocked (never resent on a guess) until the user
/// releases the job; then they go by normal requests.
#[test]
fn an_unknown_batch_job_blocks_its_lines_until_released() {
    let p = place();
    let (base, provider) = openrouter();
    let (_, d) = batch_game(&p, &base);
    let run = Run { home: &p.0.join("home"), base: Some(base) };
    {
        let mut p = provider.lock().unwrap();
        p.lose_next_reply = true;
        p.list_hides = true;
    }
    run.refused(&["translate", &d, "--mode", "batch"]);
    for _ in 0..2 {
        let blocked = last_json(&run.ok(&["translate", &d, "--mode", "batch"]));
        assert_eq!(blocked["refreshed"]["unknown"], 1, "{blocked}");
        assert_eq!(blocked["blocked_in_active_jobs"], 2, "{blocked}"); // both lines of the game
    }
    assert_eq!(provider.lock().unwrap().posts, 1, "an unknown job is never sent again on its own");
    run.refused(&["jobs", &d, "--release", "1"]); // only after checking the dashboard
    let jobs = last_json(&run.ok(&["jobs", &d, "--release", "1", "--confirm"]));
    assert_eq!(jobs[0]["state"], "released", "{jobs}");
    run.ok(&["translate", &d, "--mode", "batch"]);
    assert!(english_of(&run, &d).contains("Healing Potion"));
    let p = provider.lock().unwrap();
    // one normal request per game file (requests never mix files), no new Batch job
    assert_eq!((p.posts, p.chats), (1, 2), "released lines go by normal requests, not a new Batch job");
}

/// OpenRouter answering 404 for a job it just made is not a failure: the job is checked again later, not resubmitted.
#[test]
fn a_new_batch_job_answering_404_is_checked_again_not_resubmitted() {
    let p = place();
    let (base, provider) = openrouter();
    let (_, d) = batch_game(&p, &base);
    let run = Run { home: &p.0.join("home"), base: Some(base) };
    run.ok(&["translate", &d, "--mode", "batch"]);
    provider.lock().unwrap().not_found_once = true;
    let missing = last_json(&run.ok(&["translate", &d, "--mode", "batch"]));
    assert_eq!(missing["refreshed"]["imported"], 0, "{missing}");
    assert_eq!(missing["blocked_in_active_jobs"], 2, "{missing}"); // both lines of the game
    let found = last_json(&run.ok(&["translate", &d, "--mode", "batch"]));
    assert_eq!(found["refreshed"]["imported"], 1, "{found}");
    assert!(english_of(&run, &d).contains("Healing Potion"));
    assert_eq!(provider.lock().unwrap().posts, 1);
}

/// "Start over" clears the AI's lines, never yours.
#[test]
fn your_own_edits_survive_translating_again_from_the_start() {
    let p = place();
    let (base, provider) = openrouter();
    let (_, d) = batch_game(&p, &base);
    let run = Run { home: &p.0.join("home"), base: Some(base.clone()) };
    run.ok(&["translate", &d, "--mode", "chat"]);
    let uid = uid_of(&run, &d);
    run.ok(&["review", &d, "--set", &uid, "My Potion"]);
    let sent = provider.lock().unwrap().chats;
    let (mut child, mut api) = start_api(&p.0.join("home"), &base);
    let params = json!({"game": d, "mode": "chat", "redo": true});
    let end = ask(&mut api, json!({"id": 1, "method": "translate", "params": params}), |m| {
        matches!(m["event"].as_str(), Some("done" | "failed"))
    });
    assert_eq!(end["event"], "done", "{end}");
    drop(api);
    let _ = child.wait();
    assert!(provider.lock().unwrap().chats > sent, "the AI's lines were sent again");
    assert!(english_of(&run, &d).contains("My Potion"));
}

/// Delete Forever deletes only what the Recycle Bin refused, whatever else it is asked for.
#[test]
fn delete_forever_takes_only_what_the_bin_refused() {
    let p = place();
    let game = make_game(&p.0);
    let home = p.0.join("home");
    let run = Run { home: &home, base: None };
    run.ok(&["import", game.to_str().unwrap()]);
    let bystander = p.0.join("bystander");
    write(&bystander.join("keep.txt"), b"keep");
    let (mut child, mut api) = start_api(&home, "http://127.0.0.1:9");
    let mut call = |method: &str, params: Value| {
        let answer = ask(&mut api, json!({"id": 1, "method": method, "params": params}), |m| m["id"] == 1);
        assert!(answer.get("error").is_none_or(Value::is_null), "{answer}");
        answer["result"].clone()
    };
    let id = call("games", json!({}))[0]["id"].clone();
    let offered = call("remove_files", json!({"game": id}));
    let project = offered[0]["path"].as_str().unwrap().to_string();
    let left = call("remove", json!({"game": id, "delete": [project]}))["left"].clone();
    assert_eq!(left, json!([project]), "the Bin refused it");
    let asked = json!({"paths": [project, bystander.to_str().unwrap(), game.to_str().unwrap()]});
    let still = call("delete_forever", asked)["left"].clone();
    assert_eq!(still, json!([bystander.to_str().unwrap(), game.to_str().unwrap()]));
    drop(api);
    let _ = child.wait();
    assert!(!Path::new(&project).exists());
    assert!(bystander.join("keep.txt").is_file() && game.join("Game.exe").is_file());
}

type Api = (std::process::ChildStdin, std::io::Lines<std::io::BufReader<std::process::ChildStdout>>);

/// `gametl-engine api` with a stand-in OpenRouter and a Recycle Bin that takes nothing.
fn start_api(home: &Path, base: &str) -> (std::process::Child, Api) {
    use std::io::BufRead;
    let mut child = Command::new(env!("CARGO_BIN_EXE_gametl-engine"))
        .arg("api")
        .env("GAMETL_HOME", home)
        .env("GAMETL_OPENROUTER_BASE", base)
        .env("GAMETL_TEST_TRASH", "refuse")
        .env("OPENROUTER_API_KEY", "test-key-not-real")
        .env("GAMETL_KEY_SERVICE", "gametl-studio-test-never-written-commands")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let lines = std::io::BufReader::new(child.stdout.take().unwrap()).lines();
    let api = (child.stdin.take().unwrap(), lines);
    (child, api)
}

/// Reload Latest needs a handoff to look at, then watches its folder again.
#[test]
fn reload_latest_watches_the_agent_folder_again() {
    let p = place();
    let game = make_game(&p.0);
    let home = p.0.join("home");
    let dir = p.0.join("project");
    let d = dir.to_str().unwrap();
    Run { home: &home, base: None }.ok(&["import", game.to_str().unwrap(), "--project-dir", d]);
    let (mut child, mut api) = start_api(&home, "http://127.0.0.1:9");
    let reload = json!({"id": 1, "method": "agent_reload", "params": {"game": d}});
    let none = ask(&mut api, reload.clone(), |m| m["id"] == 1);
    assert!(none["error"].as_str().is_some_and(|e| e.contains("No AI agent folder")), "{none}");
    write(&dir.join("agent-pictures/pictures.json"), b"{}");
    let again = ask(&mut api, reload, |m| m["id"] == 1);
    assert_eq!(again["result"], json!({"active": true}), "{again}");
    ask(&mut api, json!({"id": 2, "method": "agent_stop", "params": {"game": d}}), |m| m["id"] == 2);
    drop(api);
    let _ = child.wait();
}
