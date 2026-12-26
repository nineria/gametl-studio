//! The Play page (gametl/api.py m_play … m_export_zip, overview.start_game, library.py start_target and the memory flag,
//! share.py). Everything here works on the English copy or the game's own folder holding GameTL's English, never on the
//! untouched originals; a file is only ever replaced by renaming a new one over it.
use crate::adapters::{GameType, rmgame, rust_type, wolftools};
use crate::api::text;
use crate::library::{resolve, truthy};
use crate::play::gametools;
use crate::project::inplace;
use crate::project::{Project, Result};
use crate::store::{Library, path_str};
use crate::tasks::{Hub, TaskCtx};
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};
use zip::write::SimpleFileOptions;

pub const METHODS: &[&str] =
    &["play", "start", "set_play", "backup", "restore", "install_check", "install_patch", "export_zip"];

use crate::store::e;

/// programs in a game folder that never start the game
const HELPER_EXES: &[&str] = &[
    "notification_helper.exe",
    "unitycrashhandler64.exe",
    "unitycrashhandler32.exe",
    "crashpad_handler.exe",
    "uninstall.exe",
    "unins000.exe",
    "dxsetup.exe",
    "vc_redist.x64.exe",
    "vc_redist.x86.exe",
    "vcredist_x64.exe",
    "vcredist_x86.exe",
    "ue4prereqsetup_x64.exe",
    "uepreqsetup_x64.exe",
    "crashreportclient.exe",
    "dxwebsetup.exe",
    "oalinst.exe",
    "payload.exe",
];

/// library.exe_candidates: programs (relative paths) in a game folder that could start it: the top folder and one level
/// down.
fn exe_candidates(folder: &Path) -> Vec<String> {
    let usable = |p: &PathBuf| p.is_file() && !HELPER_EXES.contains(&rmgame::file_name(p).to_lowercase().as_str());
    let mut found: Vec<String> =
        rmgame::glob(folder, "exe").iter().filter(|p| usable(p)).map(|p| rmgame::file_name(p)).collect();
    let mut deeper = Vec::new();
    for en in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        if en.path().is_dir() {
            deeper.extend(rmgame::glob(&en.path(), "exe").into_iter().filter(|p| usable(p)));
        }
    }
    rmgame::sort_paths(&mut deeper);
    for p in deeper {
        if let Ok(rel) = p.strip_prefix(folder) {
            found.push(rel.to_string_lossy().replace('\\', "/"));
        }
    }
    found
}

/// library.default_exe
fn default_exe(folder: &Path) -> Option<String> {
    let names = exe_candidates(folder);
    for want in ["game.exe", "nw.exe"] {
        if let Some(n) = names.iter().find(|n| !n.contains('/') && n.to_lowercase() == want) {
            return Some(n.clone());
        }
    }
    // "Game_Patched.exe" is what a fan patch leaves to be started; the patcher itself never starts the game
    let top = || names.iter().filter(|n| !n.contains('/'));
    let has = |n: &str, word: &str| n.to_lowercase().contains(word);
    top()
        .find(|n| has(n, "patched"))
        .or_else(|| top().find(|n| !has(n, "patch") && !has(n, "setup") && !has(n, "install")))
        .or_else(|| top().next())
        .or(names.first())
        .cloned()
}

/// library.start_target: how to start the English copy: (command, program). No command: open the program normally. A
/// program the user chose replaces the engine's usual one but keeps its arguments (Unreal: -NotInstalled).
fn start_target(
    gt: &dyn GameType,
    det: &Value,
    copy: &Path,
    chosen: Option<&str>,
) -> (Option<Vec<String>>, Option<PathBuf>) {
    let cmd = gt.launch_command(copy, det);
    if let Some(mine) = chosen.filter(|c| !c.is_empty() && copy.join(c).is_file()) {
        let exe = copy.join(mine);
        let full = cmd.map(|c| {
            let mut out = vec![path_str(&exe)];
            out.extend(c.into_iter().skip(1));
            out
        });
        return (full, Some(exe));
    }
    if let Some(c) = cmd {
        let exe = PathBuf::from(&c[0]);
        return (Some(c), Some(exe));
    }
    (None, default_exe(copy).map(|d| copy.join(d)))
}

const LAA: u16 = 0x0020; // IMAGE_FILE_LARGE_ADDRESS_AWARE

fn pe_header(data: &[u8]) -> Option<usize> {
    if data.len() < 64 || &data[..2] != b"MZ" {
        return None;
    }
    let pe = u32::from_le_bytes(data[0x3c..0x40].try_into().ok()?) as usize;
    (pe + 26 <= data.len() && &data[pe..pe + 4] == b"PE\0\0").then_some(pe)
}

/// library.exe_info: (bits, large address aware) of a Windows program.
pub fn exe_info(exe: &Path) -> Option<(i64, bool)> {
    use std::io::Read;
    let mut head = Vec::with_capacity(4096);
    std::fs::File::open(exe).ok()?.take(4096).read_to_end(&mut head).ok()?;
    let pe = pe_header(&head)?;
    let chars = u16::from_le_bytes([head[pe + 22], head[pe + 23]]);
    let magic = u16::from_le_bytes([head[pe + 24], head[pe + 25]]);
    Some((if magic == 0x20b { 64 } else { 32 }, chars & LAA != 0))
}

/// library.set_large_address_aware: lets a 32-bit program use up to 4 GB of memory. The program is written as a new file,
/// so GameTL's untouched view of the original keeps the unchanged one. True when the file changed.
fn set_large_address_aware(exe: &Path, on: bool) -> Result<bool> {
    match exe_info(exe) {
        Some((32, laa)) if laa != on => {}
        _ => return Ok(false),
    }
    let mut data = std::fs::read(exe).map_err(e)?;
    let pe = pe_header(&data[..data.len().min(4096)]).ok_or("not a Windows program")?;
    let chars = u16::from_le_bytes([data[pe + 22], data[pe + 23]]);
    let new = if on { chars | LAA } else { chars & !LAA };
    data[pe + 22..pe + 24].copy_from_slice(&new.to_le_bytes());
    inplace::replace_bytes(exe, &data)?;
    Ok(true)
}

fn flag(pr: &Project, key: &str) -> Result<bool> {
    Ok(pr.meta(key)?.is_some_and(|v| truthy(&v)))
}

/// overview.apply_more_memory: switching it off only undoes GameTL's own change (a program the game's makers already marked
/// keeps its mark).
fn apply_more_memory(pr: &Project, exe: &Path) -> Result<()> {
    if flag(pr, "more_memory")? {
        if set_large_address_aware(exe, true)? {
            pr.set_meta("more_memory_added", &json!(true))?;
        }
    } else if flag(pr, "more_memory_added")? {
        set_large_address_aware(exe, false)?;
        pr.set_meta("more_memory_added", &json!(false))?;
    }
    Ok(())
}

fn pairs(rows: &[(&str, &str)]) -> Value {
    Value::Array(rows.iter().map(|(a, b)| json!([a, b])).collect())
}

const TOOL_FEATURES: &[(&str, &str)] = &[
    ("Game speed", "Game and walking speed, skip battle animations, always run"),
    ("God mode", "HP, MP and TP stay full"),
    ("Walk through walls", "Also: no random battles"),
    ("Battle", "Win, lose or escape now; one-hit kills; enemies to 1 HP"),
    ("Gold", "Set the party's gold"),
    ("Party", "Levels, stats, class, skills, equipment and states of every character"),
    ("Items", "Add or remove any item; lock a count"),
    ("Switches", "Turn any switch on or off; lock it"),
    ("Variables", "Change any variable; lock it"),
    ("Map", "Minimap, doors and transfers, click to teleport"),
    ("Events", "Self switches, the running event, run common events"),
    ("Fixes", "Get a stuck game moving again"),
    ("Music", "Play any music or sound"),
    ("Window", "Window size, full screen, auto-save"),
];
const KIRIKIRI_TOOL_FEATURES: &[(&str, &str)] = &[
    ("Skip everything", "Ctrl and Skip also go through text you haven't read yet"),
    ("Instant text", "No typing effect"),
    ("Auto mode", "Turn auto-reading on or off"),
    ("Fast-forward", "Skip to the next choice"),
    ("Flags", "See and change the story's flags (f)"),
    ("System flags", "Gallery, endings and unlocks (sf)"),
    ("Jump", "Jump to any chapter or scene"),
    ("Quick save", "Quick save and load anywhere there's a save point"),
];
const WOLF_TOOL_FEATURES: &[(&str, &str)] = &[
    ("Game speed", "F6: ×1–×5 (32-bit games on Windows, started with Play)"),
    ("Walk through walls", "Walk anywhere on the map"),
    ("Walking speed", "Four faster speeds, or the game's own"),
    ("Instant text", "Messages appear at once"),
    ("Quick save", "Save and load anywhere (slot 99)"),
    ("Places", "Go to any place the game itself takes you to"),
];
const VXACE_TOOL_FEATURES: &[(&str, &str)] = &[
    ("Game speed", "Game speed ×1–×5, always run, instant text"),
    ("God mode", "HP, MP and TP stay full"),
    ("Walk through walls", "Also: no random battles"),
    ("Battle", "Win, lose or escape now; one-hit kills; enemies to 1 HP"),
    ("Gold", "Set the party's gold"),
    ("Party", "Level, experience, class, stats, equipment and skills; add or remove members"),
    ("Items", "Add or remove any item, weapon or armor; lock a count"),
    ("Switches", "Turn any switch on or off; lock it"),
    ("Variables", "Change any variable; lock it"),
    ("Maps", "Teleport to any map"),
    ("Events", "Self switches, run common events"),
    ("Fixes", "Get a stuck game moving again; skip missing files or script errors"),
];

/// overview.tool_features and TOOL_KEYS, or None when the game's engine has no tools (of RGSS games only VX Ace).
fn tools_of(pr: &Project, det: &Value) -> Option<(Value, Value)> {
    let f8 = ("F8", "panel");
    let speed = [f8, ("F6", "speed ×1–×5"), ("Ctrl", "hold to speed up")];
    match pr.adapter.as_str() {
        "rgss" if det.pointer("/details/rgss").and_then(Value::as_i64) == Some(3) => {
            Some((pairs(&speed), pairs(VXACE_TOOL_FEATURES)))
        }
        "kirikiri" => Some((pairs(&[f8, ("Ctrl", "hold to skip")]), pairs(KIRIKIRI_TOOL_FEATURES))),
        "rpgmaker-mvmz" => Some((pairs(&speed), pairs(TOOL_FEATURES))),
        "wolf" if crate::adapters::wolf::det_readable(det) => {
            Some((pairs(&[("F7", "menu")]), pairs(WOLF_TOOL_FEATURES)))
        }
        _ => None,
    }
}

/// share.default_name: `<title> (English)`, without characters a file name can't hold.
fn default_name(title: &str) -> String {
    let safe: String =
        title.chars().map(|c| if "<>:\"/\\|?*".contains(c) || (c as u32) < 32 { '_' } else { c }).collect();
    let name = safe.trim_matches([' ', '.']);
    format!("{} (English)", if name.is_empty() { "Game" } else { name })
}

fn last_export(pr: &Project) -> Result<Value> {
    Ok(pr
        .meta("last_export_zip")?
        .filter(|x| x.get("zip").and_then(Value::as_str).is_some_and(|z| !z.is_empty() && Path::new(z).is_file()))
        .unwrap_or(Value::Null))
}

static PLAYING: LazyLock<Mutex<HashMap<String, String>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// m_play: what the Play page shows.
fn play(lib: &Library, pr: &Project) -> Result<Value> {
    let j = crate::project::journey::overview(lib, pr, false)?;
    let gt = rust_type(&pr.adapter).ok_or_else(|| format!("unknown game type {}", pr.adapter))?;
    let det = pr.meta("detect")?.unwrap_or(Value::Null);
    let patch = pr.meta("last_patch")?.unwrap_or(Value::Null);
    let copy = j.pointer("/folders/copy").cloned().unwrap_or(Value::Null);
    let title = pr.title()?;
    let shown_patch = match patch.get("zip").and_then(Value::as_str).filter(|z| !z.is_empty()) {
        Some(z) => json!({"zip": z, "files": patch.get("files").cloned().unwrap_or(json!(0))}),
        None => Value::Null,
    };
    let mut out = json!({
        "title": title, "copy": copy, "in_place": pr.in_place()?, "ready": j.get("ready"), "playing": crate::pictures::picturepage::lock(&PLAYING).get(&pr.id),
        "cover": crate::pictures::picturetransfer::cover_files(&pr.dir).pop().map(|c| path_str(&c)), "program": null, "memory": null,
        "japanese": null,
        "tools": null, "backups": [], "backup_count": 0, "backups_dir": null,
        "playtest": pr.meta("playtest")?.filter(truthy).unwrap_or(json!({})),
        "patch": shown_patch, "export": last_export(pr)?, "export_name": format!("{}.zip", default_name(&title)),
    });
    let Some(copy) = copy.as_str().map(PathBuf::from) else { return Ok(out) };
    let chosen = pr.meta("launch_exe")?.and_then(|v| v.as_str().map(String::from));
    let (_, exe) = start_target(gt.as_ref(), &det, &copy, chosen.as_deref());
    if let Some(exe) = exe.filter(|x| x.is_file()) {
        let shown = match exe.strip_prefix(&copy) {
            Ok(r) => r.to_string_lossy().replace('\\', "/"),
            Err(_) => rmgame::file_name(&exe),
        };
        let mine = chosen.as_deref().is_some_and(|c| !c.is_empty() && copy.join(c).is_file());
        out["program"] = json!({"shown": shown, "mine": mine, "choices": exe_candidates(&copy)});
        if let Some((bits, laa)) = exe_info(&exe) {
            // Japanese mode: 32-bit games start through the helper
            let helper = bits == 32 && wolftools::speed_launcher().is_some();
            if helper {
                out["japanese"] = json!({"on": flag(pr, "japanese")?});
            }
            if bits == 32 {
                // a 32-bit game can be allowed 4 GB instead of 2
                out["memory"] =
                    json!({"already": laa && !flag(pr, "more_memory_added")?, "on": flag(pr, "more_memory")?});
            }
        }
    }
    if let Some((keys, features)) = tools_of(pr, &det) {
        out["tools"] = json!({"on": flag(pr, "game_tools")?, "keys": keys, "features": features});
    }
    let backups = gametools::list_backups(&pr.dir);
    out["backups"] = Value::Array(
        backups.iter().take(8).map(|b| json!({"name": b.name, "time": b.time, "files": b.files})).collect(),
    );
    out["backup_count"] = json!(backups.len());
    out["backups_dir"] = json!(path_str(&gametools::backups_dir(&pr.dir)));
    Ok(out)
}

fn saved_copy(pr: &Project) -> Result<Option<PathBuf>> {
    Ok(pr.meta("playable_copy")?.and_then(|v| v.as_str().map(PathBuf::from)).filter(|c| !c.as_os_str().is_empty()))
}

#[cfg(windows)]
fn open_normally(exe: &Path) -> Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    let wide: Vec<u16> = exe.as_os_str().encode_wide().chain([0]).collect();
    let verb: Vec<u16> = "open".encode_utf16().chain([0]).collect();
    // SW_SHOWNORMAL
    let done = unsafe {
        ShellExecuteW(std::ptr::null_mut(), verb.as_ptr(), wide.as_ptr(), std::ptr::null(), std::ptr::null(), 1)
    };
    if done as usize <= 32 { Err(format!("Windows couldn't open {}", path_str(exe))) } else { Ok(()) }
}

#[cfg(not(windows))]
fn open_normally(exe: &Path) -> Result<()> {
    Err(format!(
        "Can’t Start {} Here — On a Mac only RPG Maker MV/MZ games play so far, and they need NW.js at ~/{}.",
        path_str(exe),
        crate::play::mac::PLAYER
    ))
}

fn quiet(cmd: &mut Command) -> &mut Command {
    // the game never shares GameTL's input and output: `gametl api` talks to its window over them
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())
}

/// overview.start_game: tools as chosen, saves backed up, more memory if asked for: the process to follow (None when the
/// system starts it on its own) and a warning when preparing failed (it still starts).
fn start_game(pr: &Project, gt: &dyn GameType, det: &Value) -> Result<(Option<Child>, Option<String>)> {
    let copy = saved_copy(pr)?.filter(|c| c.is_dir()).ok_or("No English Copy Yet — Make the English copy first.")?;
    let chosen = pr.meta("launch_exe")?.and_then(|v| v.as_str().map(String::from));
    let (mut cmd, exe) = start_target(gt, det, &copy, chosen.as_deref());
    let exe_ok = exe.as_ref().is_some_and(|x| x.is_file());
    // A helper starts a 32-bit game when it is needed: WOLF has no game speed of its own (with the tools on, F6 runs its
    // clock faster), and Japanese mode makes the game see Japanese Windows
    let speed = pr.adapter == "wolf" && cmd.is_none() && flag(pr, "game_tools")?;
    let japanese = flag(pr, "japanese")?;
    let mut hooks = None;
    if (speed || japanese)
        && let (Some(x), Some(launcher)) = (exe.as_ref().filter(|x| x.is_file()), wolftools::speed_launcher())
        && wolftools::is_32bit(x)
    {
        let mut full = vec![path_str(&launcher)];
        full.extend(cmd.take().unwrap_or_else(|| vec![path_str(x)]));
        cmd = Some(full);
        hooks = Some(
            [(speed, "speed"), (japanese, "ja")].iter().filter(|h| h.0).map(|h| h.1).collect::<Vec<_>>().join(","),
        );
    }
    if !exe_ok && cmd.is_none() {
        return Err(format!("Can’t Start the Game — No game .exe found in {}", path_str(&copy)));
    }
    if let (Some(c), true) = (cmd.as_mut(), pr.in_place()?) {
        c.retain(|a| a != "-NotInstalled"); // the game's own folder keeps using the game's own saves
    }
    // files GameTL adds to the game's own folder are noted, so Put Japanese Back removes them again
    let warning = inplace::recording(pr, || -> Result<Option<String>> {
        let prepared = (|| -> Result<()> {
            gametools::set_tools(&copy, flag(pr, "game_tools")?)?;
            gametools::backup_saves(&copy, &pr.dir)?;
            if let Some(x) = exe.as_ref().filter(|x| x.is_file()) {
                apply_more_memory(pr, x)?;
            }
            Ok(())
        })();
        match prepared {
            Err(why) => Ok(Some(format!("The game still starts. {why}"))),
            Ok(()) => Ok(None),
        }
    })?;
    if cfg!(target_os = "macos")
        && pr.adapter == "rpgmaker-mvmz"
        && let Some(native) = inplace::recording(pr, || crate::play::mac::nwjs_command(&copy))?
    {
        cmd = Some(native);
    }
    if let Some(c) = cmd {
        let mut command = Command::new(&c[0]);
        if let Some(h) = &hooks {
            command.env("GAMETL_HOOKS", h);
        }
        let child = quiet(command.args(&c[1..]).current_dir(&copy)).spawn().map_err(e)?;
        return Ok((Some(child), warning));
    }
    open_normally(exe.as_deref().ok_or("no program")?)?;
    Ok((None, warning))
}

/// api._follow: {"event": "game", "game", "state": starting|running|closed, "code", "quick", "title"}.
fn follow(hub: Arc<Hub>, gid: String, title: String, mut child: Child) {
    std::thread::spawn(move || {
        let since = Instant::now();
        let mut state = "starting";
        hub.send_json(&json!({"event": "game", "game": gid, "state": state}));
        let code = loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    break status.code().map_or(-1, |c| if cfg!(windows) { c as u32 as i64 } else { c as i64 });
                }
                Ok(None) => {}
                Err(_) => break -1,
            }
            if state == "starting" && since.elapsed() >= Duration::from_secs(3) {
                state = "running";
                crate::pictures::picturepage::lock(&PLAYING).insert(gid.clone(), state.to_string());
                hub.send_json(&json!({"event": "game", "game": gid, "state": state}));
            }
            std::thread::sleep(Duration::from_millis(500));
        };
        crate::pictures::picturepage::lock(&PLAYING).remove(&gid);
        // closed right after starting: the window says so
        let quick = since.elapsed() < Duration::from_secs(10) && code != 0;
        hub.send_json(
            &json!({"event": "game", "game": gid, "state": "closed", "code": code, "quick": quick, "title": title}),
        );
    });
}

fn set_play(pr: &Project, gt: &dyn GameType, det: &Value, p: &Map<String, Value>) -> Result<Value> {
    let copy = saved_copy(pr)?.filter(|c| c.is_dir());
    let or_none = |v: &Value| if truthy(v) { v.clone() } else { Value::Null };
    if let Some(v) = p.get("launch_exe") {
        pr.set_meta("launch_exe", &or_none(v))?;
    }
    if let Some(v) = p.get("japanese") {
        pr.set_meta("japanese", &json!(truthy(v)))?;
    }
    if let Some(v) = p.get("game_tools") {
        pr.set_meta("game_tools", &json!(truthy(v)))?;
        if let Some(c) = &copy {
            gametools::set_tools(c, truthy(v))?;
        }
    }
    if let Some(v) = p.get("more_memory") {
        pr.set_meta("more_memory", &json!(truthy(v)))?;
        if let Some(c) = &copy {
            let chosen = pr.meta("launch_exe")?.and_then(|v| v.as_str().map(String::from));
            if let (_, Some(exe)) = start_target(gt, det, c, chosen.as_deref())
                && exe.is_file()
            {
                apply_more_memory(pr, &exe)?;
            }
        }
    }
    Ok(json!({"ok": true}))
}

/// share.py: file types already compressed: stored as they are, much faster and hardly bigger.
const STORED: &[&str] = &[
    ".png",
    ".jpg",
    ".jpeg",
    ".webp",
    ".gif",
    ".ogg",
    ".m4a",
    ".mp3",
    ".opus",
    ".wav",
    ".mp4",
    ".webm",
    ".ogv",
    ".wmv",
    ".avi",
    ".mpg",
    ".mkv",
    ".zip",
    ".7z",
    ".rar",
    ".gz",
    ".xp3",
    ".pak",
    ".ypf",
    ".asar",
    ".rgssad",
    ".rgss2a",
    ".rgss3a",
    ".wolf",
    ".bundle",
    ".assets",
    ".resource",
    ".ucas",
    ".utoc",
    ".woff",
    ".woff2",
    ".png_",
    ".ogg_",
    ".m4a_",
    ".rpgmvp",
    ".rpgmvo",
    ".rpgmvm",
];

fn zip_time(path: &Path) -> Option<zip::DateTime> {
    use chrono::{Datelike, Timelike};
    let when: chrono::DateTime<chrono::Local> = std::fs::metadata(path).ok()?.modified().ok()?.into();
    zip::DateTime::from_date_and_time(
        when.year() as u16,
        when.month() as u8,
        when.day() as u8,
        when.hour() as u8,
        when.minute() as u8,
        when.second() as u8,
    )
    .ok()
}

/// share.export_zip: the English copy in one file to share, without saves or in-game tools: {zip, files, bytes}. Written as
/// `<zip>.partial` and renamed when complete, so a cancelled or failed export never leaves a broken zip behind. The copy
/// isn't changed.
fn export_zip(ctx: &TaskCtx, copy: &Path, dest: &Path, name: &str) -> Result<Value> {
    if !copy.is_dir() {
        return Err("The English copy is missing. Use Make English Copy on the Overview first.".into());
    }
    // the zip doesn't exist yet: where it goes is judged by its folder, the way the copy's own path is written
    let copy = resolve(copy);
    let folder = dest.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    if resolve(folder).starts_with(&copy) {
        return Err("Save the .zip outside the game's folder.".into());
    }
    let dest = std::path::absolute(dest).map_err(e)?;
    let changed = gametools::without_tools(&copy)?;
    let names: Vec<String> =
        inplace::files(&copy).into_iter().filter(|n| !matches!(changed.get(n), Some(None))).collect();
    let mut names = names;
    names.sort_by(|a, b| a.chars().cmp(b.chars()));
    let mut total = 0u64;
    for n in &names {
        total += std::fs::metadata(copy.join(n)).map_err(e)?.len();
    }
    ctx.log(&format!(
        "Zipping {} files ({} MB) — saves and in-game tools are left out",
        crate::library::thousands(names.len() as i64),
        crate::library::thousands((total as f64 / 1e6).round_ties_even() as i64)
    ));
    let part = inplace::with_suffix_added(&dest, ".partial");
    let written = (|| -> Result<()> {
        let mut z = zip::ZipWriter::new(std::fs::File::create(&part).map_err(e)?);
        let (mut done, last) = (0u64, names.len().saturating_sub(1));
        for (k, n) in names.iter().enumerate() {
            if ctx.cancelled() {
                return Err("Export cancelled.".into());
            }
            let f = copy.join(n);
            let size = std::fs::metadata(&f).map_err(e)?.len();
            let low = n.to_lowercase();
            let suffix =
                low.rsplit('/').next().and_then(|b| b.rfind('.').filter(|i| *i > 0).map(|i| &b[i..])).unwrap_or("");
            let stored = STORED.contains(&suffix);
            let method = if stored { zip::CompressionMethod::Stored } else { zip::CompressionMethod::Deflated };
            let mut options = SimpleFileOptions::default()
                .compression_method(method)
                .compression_level((!stored).then_some(6))
                .large_file(size >= 0xffff_0000);
            if let Some(t) = zip_time(&f) {
                options = options.last_modified_time(t);
            }
            z.start_file(format!("{name}/{n}"), options).map_err(e)?;
            match changed.get(n) {
                Some(Some(data)) => std::io::Write::write_all(&mut z, data).map_err(e)?,
                _ => {
                    let mut from = std::fs::File::open(&f).map_err(e)?;
                    std::io::copy(&mut from, &mut z).map_err(e)?;
                }
            }
            done += size;
            if k % 50 == 0 || k == last {
                let (mb, all) = ((done / 1_000_000) as i64, ((total / 1_000_000) as i64).max(1));
                ctx.progress("Zipping", mb, all, None, None, None, None);
            }
        }
        z.finish().map_err(e)?;
        Ok(())
    })();
    if let Err(why) = written {
        let _ = std::fs::remove_file(&part);
        return Err(why);
    }
    if let Err(why) = crate::project::inplace::rename(&part, &dest) {
        let _ = std::fs::remove_file(&part);
        return Err(e(why));
    }
    let bytes = std::fs::metadata(&dest).map_err(e)?.len();
    ctx.log(&format!(
        "Saved {} ({} MB)",
        rmgame::file_name(&dest),
        crate::library::thousands((bytes as f64 / 1e6).round_ties_even() as i64)
    ));
    Ok(json!({"zip": path_str(&dest), "files": names.len(), "bytes": bytes}))
}

/// One of the Play page's methods.
pub fn call(method: &str, lib: &Library, hub: &Arc<Hub>, p: &Map<String, Value>) -> Result<Value> {
    let pr = Project::open(lib, text(p, "game")?)?;
    let det = pr.meta("detect")?.unwrap_or(Value::Null);
    let gt = rust_type(&pr.adapter).ok_or_else(|| format!("unknown game type {}", pr.adapter))?;
    match method {
        "play" => play(lib, &pr),
        "start" => {
            let title = pr.title()?;
            if crate::pictures::picturepage::lock(&PLAYING).contains_key(&pr.id) {
                return Err(format!("{title} is already running"));
            }
            let (child, warning) = start_game(&pr, gt.as_ref(), &det)?;
            let followed = child.is_some();
            if let Some(child) = child {
                crate::pictures::picturepage::lock(&PLAYING).insert(pr.id.clone(), "starting".to_string());
                follow(hub.clone(), pr.id.clone(), title, child);
            }
            Ok(json!({"warning": warning, "followed": followed}))
        }
        "set_play" => set_play(&pr, gt.as_ref(), &det, p),
        "backup" => {
            let made = match saved_copy(&pr)? {
                Some(c) => gametools::backup_saves(&c, &pr.dir)?.is_some(),
                None => false,
            };
            Ok(json!({"made": made}))
        }
        "restore" => {
            let copy = saved_copy(&pr)?.ok_or("Make the English copy first.")?;
            gametools::restore_backup(&copy, &pr.dir, text(p, "name")?)?;
            Ok(json!({"ok": true}))
        }
        "install_check" => {
            let zip = pr.meta("last_patch")?.and_then(|x| x.get("zip").and_then(Value::as_str).map(String::from));
            let there = zip.is_some_and(|z| !z.is_empty() && Path::new(&z).is_file());
            let same = resolve(Path::new(text(p, "folder")?)) == resolve(&pr.game()?);
            Ok(json!({"patch": there, "original": same}))
        }
        "install_patch" => {
            let zip = pr.meta("last_patch")?.and_then(|x| x.get("zip").and_then(Value::as_str).map(PathBuf::from));
            let zip = zip.filter(|z| z.is_file()).ok_or("Make the English copy first.")?;
            let folder = PathBuf::from(text(p, "folder")?);
            hub.start(Some(text(p, "game")?), move |ctx| {
                let log = |m: &str| ctx.log(m);
                crate::project::patch::install_patch(&zip, &folder, false, &log, true)
            })
        }
        "export_zip" => {
            let copy = saved_copy(&pr)?.filter(|c| c.is_dir()).ok_or("Make the English copy first.")?;
            let name = default_name(&pr.title()?);
            let dest = PathBuf::from(text(p, "path")?);
            let pdir = pr.dir.clone();
            hub.start(Some(text(p, "game")?), move |ctx| {
                let res = export_zip(ctx, &copy, &dest, &name)?;
                let lib = Library::open().map_err(e)?;
                let q = Project::open(&lib, &path_str(&pdir))?;
                let mut saved = res.clone();
                saved["at"] = json!(chrono::Local::now().format("%Y-%m-%d %H:%M").to_string());
                q.set_meta("last_export_zip", &saved)?;
                Ok(res)
            })
        }
        other => Err(format!("unknown method {other:?}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zip_names_hold_no_bad_characters() {
        assert_eq!(default_name("A: B/C?"), "A_ B_C_ (English)");
        assert_eq!(default_name(" ..."), "Game (English)");
    }

    #[test]
    fn a_patched_program_starts_instead_of_the_patcher() {
        let dir = std::env::temp_dir().join(format!("gametl-patched-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["Apply_Patch.exe", "story.exe"] {
            std::fs::write(dir.join(name), b"").unwrap();
        }
        assert_eq!(default_exe(&dir).as_deref(), Some("story.exe"));
        std::fs::write(dir.join("story_Patched_Fix.exe"), b"").unwrap();
        assert_eq!(default_exe(&dir).as_deref(), Some("story_Patched_Fix.exe"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn programs_are_read_as_python_does() {
        let dir = std::env::temp_dir().join(format!("gametl-exe-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("g.exe");
        let mut data = vec![0u8; 256];
        data[..2].copy_from_slice(b"MZ");
        data[0x3c] = 0x80;
        data[0x80..0x84].copy_from_slice(b"PE\0\0");
        data[0x80 + 24..0x80 + 26].copy_from_slice(&0x10bu16.to_le_bytes());
        std::fs::write(&exe, &data).unwrap();
        assert_eq!(exe_info(&exe), Some((32, false)));
        assert!(set_large_address_aware(&exe, true).unwrap());
        assert_eq!(exe_info(&exe), Some((32, true)));
        assert!(!set_large_address_aware(&exe, true).unwrap());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
