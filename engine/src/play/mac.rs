//! Playing on a Mac: RPG Maker MV/MZ games run in the Mac build of their own player, NW.js, which the user keeps in
//! `~/Applications/RPG Maker Player/nwjs.app`. Other Windows games can't be played here yet.
use crate::project::Result;
use crate::project::inplace;
use crate::store::{e, path_str};
use serde_json::{Value, json};
use std::path::Path;

pub const PLAYER: &str = "Applications/RPG Maker Player/nwjs.app/Contents/MacOS/nwjs";

/// The command that starts the game in `copy`, or None when the player or the game's package.json is missing.
pub fn nwjs_command(copy: &Path) -> Result<Option<Vec<String>>> {
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
    match home.map(|h| h.join(PLAYER)).filter(|p| p.is_file()) {
        Some(player) => command(&player, copy),
        None => Ok(None),
    }
}

/// Mac NW.js refuses a package.json without a `name`, so such a game's copy gets one.
fn command(player: &Path, copy: &Path) -> Result<Option<Vec<String>>> {
    let pkg = copy.join("package.json");
    if !pkg.is_file() {
        return Ok(None);
    }
    let raw = std::fs::read(&pkg).map_err(e)?;
    let mut data: Value = serde_json::from_slice(raw.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&raw)).map_err(e)?;
    if data["name"].as_str().is_none_or(|n| n.trim().is_empty()) {
        data["name"] = json!("gametl-game");
        // never written into: the game folder's original is a hard link
        inplace::replace_bytes(&pkg, crate::pyjson::dumps_indent(&data, 4, false).as_bytes())?;
    }
    Ok(Some(vec![path_str(player), path_str(copy)]))
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_nameless_package_gets_a_name_and_the_game_folder_is_started() {
        let dir = std::env::temp_dir().join(format!("gametl-nwjs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("package.json"), r#"{"name":"","main":"index.html"}"#).unwrap();
        let cmd = super::command(std::path::Path::new("player"), &dir).unwrap().unwrap();
        assert_eq!(cmd, ["player".to_string(), crate::store::path_str(&dir)]);
        let saved = std::fs::read_to_string(dir.join("package.json")).unwrap();
        assert!(saved.contains("gametl-game") && saved.contains("index.html"));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
