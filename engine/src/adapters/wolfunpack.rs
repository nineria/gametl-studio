//! Packed WOLF games (gametl/adapters/wolf/unpack.py): an unpacked copy GameTL can translate. The archives use a different
//! encryption for almost every WOLF version, so GameTL uses UberWolf, a free MIT-licensed tool by Sinflower, whose
//! command-line program is downloaded once from its GitHub release after the user agrees, and checked against a fixed
//! SHA-256. The original game folder is only read: the game is copied (never its saves) and unpacked there.
use super::wolffmt;
use crate::adapters::rmgame;
use crate::project::inplace;
use crate::project::scan::sha256_file;
use crate::store::{app_home, path_str};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

type Result<T> = std::result::Result<T, String>;

const VERSION: &str = "v0.6.4";
const SHA256: &str = "0c9645733ae9544df11ee0c859a7f2cb51aa547d5d13f7935cb480bdab96fb3a";
pub const TOOL_SIZE: i64 = 1_827_328;
/// the copy + the unpacked data + room to spare
const SPACE_FACTOR: f64 = 2.2;

use crate::store::e;

fn tool_path() -> PathBuf {
    app_home().join("tools").join(format!("UberWolf-{VERSION}")).join("UberWolfCli.exe")
}

pub fn tool_ready() -> bool {
    let p = tool_path();
    p.is_file() && sha256_file(&p).is_ok_and(|h| h == SHA256)
}

/// unpack.download_tool: UberWolfCli.exe from its GitHub release (only when missing), its SHA-256 checked.
fn download_tool(log: &dyn Fn(&str)) -> Result<PathBuf> {
    let dest = tool_path();
    if tool_ready() {
        return Ok(dest);
    }
    if let Some(d) = dest.parent() {
        std::fs::create_dir_all(d).map_err(e)?;
    }
    log(&format!("Downloading UberWolf {VERSION} from GitHub…"));
    let tmp = dest.with_extension("part");
    let url = format!("https://github.com/Sinflower/UberWolf/releases/download/{VERSION}/UberWolfCli.exe");
    let got = (|| -> std::result::Result<(), String> {
        let agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(600))).build();
        let agent: ureq::Agent = agent.into();
        let mut answer = agent.get(&url).call().map_err(e)?;
        let mut body = answer.body_mut().as_reader();
        let mut f = std::fs::File::create(&tmp).map_err(e)?;
        std::io::copy(&mut body, &mut f).map_err(e)?;
        Ok(())
    })();
    if let Err(why) = got {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("UberWolf couldn't be downloaded ({why}). Check the internet connection and try again."));
    }
    if sha256_file(&tmp)? != SHA256 {
        let _ = std::fs::remove_file(&tmp);
        return Err("The downloaded UberWolf file isn't the expected one, so it was deleted and not used.".into());
    }
    inplace::rename(&tmp, &dest).map_err(e)?;
    Ok(dest)
}

/// unpack.folder_size
pub fn folder_size(path: &Path) -> u64 {
    let mut total = 0;
    for en in std::fs::read_dir(path).into_iter().flatten().flatten() {
        let p = en.path();
        if p.is_dir() {
            total += folder_size(&p);
        } else if let Ok(m) = std::fs::metadata(&p) {
            total += m.len();
        }
    }
    total
}

/// unpack.default_destination: "<game> (unpacked)" beside it.
pub fn default_destination(game: &Path) -> PathBuf {
    let name = rmgame::file_name(game);
    game.parent().unwrap_or(game).join(format!("{name} (unpacked)"))
}

/// unpack.readable: the game's common events can be read as plain data (unpacked, not WOLF Pro-encrypted).
fn readable(game: &Path) -> bool {
    std::fs::read(game.join("Data").join("BasicData").join("CommonEvent.dat"))
        .is_ok_and(|d| wolffmt::walk_common_events(&d).is_ok())
}

/// unpack.check_space: refuses when the drive has too little free space.
fn check_space(game: &Path, dest: &Path) -> Result<()> {
    let need = (folder_size(game) as f64 * SPACE_FACTOR) as u64;
    let on = dest.parent().unwrap_or(dest);
    let Ok(free) = fs4::available_space(on) else { return Ok(()) };
    if free < need {
        return Err(format!(
            "Not enough free space on {}: about {:.1} GB is needed, {:.1} GB is free.",
            dest.ancestors().last().map_or(String::new(), path_str),
            need as f64 / 1e9,
            free as f64 / 1e9
        ));
    }
    Ok(())
}

/// The tool's words and whether it ended within the hour.
fn run_tool(tool: &Path, exe: &Path, cwd: &Path) -> Result<String> {
    let mut cmd = Command::new(tool);
    cmd.args(["-u", "-o"]).arg(exe).current_dir(cwd).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = cmd.spawn().map_err(e)?;
    let pipe = |mut r: Box<dyn std::io::Read + Send>| {
        std::thread::spawn(move || {
            let mut out = Vec::new();
            let _ = r.read_to_end(&mut out);
            String::from_utf8_lossy(&out).into_owned()
        })
    };
    let out = child.stdout.take().map(|o| pipe(Box::new(o)));
    let err = child.stderr.take().map(|o| pipe(Box::new(o)));
    let since = Instant::now();
    loop {
        if child.try_wait().map_err(e)?.is_some() {
            break;
        }
        if since.elapsed() > Duration::from_secs(3600) {
            let _ = child.kill();
            return Err("UberWolf didn't finish within an hour.".into());
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    let said = |h: Option<std::thread::JoinHandle<String>>| h.and_then(|t| t.join().ok()).unwrap_or_default();
    Ok(said(out) + &said(err))
}

/// unpack.unpack_copy: the game copied to "<game> (unpacked)" beside it (never its saves), its archives unpacked there and
/// removed. The original folder is only read; a copy that doesn't work out is removed again.
pub fn unpack_copy(game: &Path, exe_name: &str, log: &dyn Fn(&str)) -> Result<PathBuf> {
    let dest = default_destination(game);
    let shown = rmgame::file_name(&dest);
    if dest.exists() {
        return Err(format!("“{shown}” already exists. Remove or rename it first."));
    }
    if !game.join(exe_name).is_file() {
        let name = if exe_name.is_empty() { "Game.exe" } else { exe_name };
        return Err(format!("The game's program ({name}) wasn't found."));
    }
    check_space(game, &dest)?;
    // for tests: a stand-in for the downloaded tool
    let tool = match std::env::var_os("GAMETL_TEST_UBERWOLF") {
        Some(t) => PathBuf::from(t),
        None => download_tool(log)?,
    };
    log(&format!("Copying the game to “{shown}” (saves are not copied)…"));
    let work = (|| -> Result<()> {
        std::fs::create_dir_all(&dest).map_err(e)?;
        // player saves stay with the original game
        for en in std::fs::read_dir(game).map_err(e)?.flatten() {
            let name = en.file_name().to_string_lossy().into_owned();
            if matches!(name.to_lowercase().as_str(), "save" | "save_mtool") {
                continue;
            }
            if en.path().is_dir() {
                inplace::copy_tree(&en.path(), &dest.join(&name), &|_| false)?;
            } else {
                inplace::copy_keeping_time(&en.path(), &dest.join(&name))?;
            }
        }
        log("Unpacking the game data with UberWolf…");
        let said = run_tool(&tool, &dest.join(exe_name), &dest)?;
        if !readable(&dest) {
            let detail = crate::pystr::strip(&said);
            let chars: Vec<char> = detail.chars().collect();
            let tail: String = chars[chars.len().saturating_sub(300)..].iter().collect();
            let mut message = "UberWolf couldn't unpack this game.".to_string();
            if !tail.is_empty() {
                message += &format!(" It said: {tail}");
            }
            return Err(message);
        }
        for folder in [dest.clone(), dest.join("Data")] {
            for a in rmgame::glob(&folder, "wolf") {
                std::fs::remove_file(a).map_err(e)?;
            }
        }
        Ok(())
    })();
    if let Err(why) = work {
        let _ = std::fs::remove_dir_all(&dest);
        return Err(why);
    }
    log("Unpacked.");
    Ok(dest)
}
