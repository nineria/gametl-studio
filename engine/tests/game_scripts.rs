//! The scripts GameTL puts into games, run for real under Node.js with stand-ins for the game engine's objects (skipped
//! when Node isn't installed), and the Ruby one checked by hand: there is no Ruby here to run it.
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;

fn engine_dir() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn resource(name: &str) -> String {
    std::fs::read_to_string(engine_dir().join("resources").join(name)).unwrap()
}

fn temp_file(name: &str, text: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("gametl-scripts-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join(name);
    std::fs::write(&f, text).unwrap();
    f
}

/// Runs a harness on a script → the JSON it printed last, or None when Node isn't installed.
fn node(harness: &str, script: &Path, more: &[&str]) -> Option<Value> {
    let path = engine_dir().join("tests").join("fixtures").join(harness);
    let out = match Command::new("node").arg(path).arg(script).args(more).output() {
        Ok(out) => out,
        Err(_) => {
            eprintln!("Node.js isn't installed: skipped");
            return None;
        }
    };
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let text = String::from_utf8_lossy(&out.stdout);
    Some(serde_json::from_str(text.trim().lines().last().unwrap()).unwrap())
}

#[test]
fn the_tools_script_works_in_mv_and_mz_style_game_objects() {
    let script = temp_file("GameTL_Tools.js", &resource("GameTL_Tools.js"));
    let Some(res) = node("tools_harness.js", &script, &[]) else { return };
    let all = res.as_object().unwrap();
    assert!(!all.is_empty());
    let failed: Vec<&String> = all.iter().filter(|(_, ok)| ok.as_bool() != Some(true)).map(|(k, _)| k).collect();
    assert!(failed.is_empty(), "{failed:?}");
}

fn auto_fit(engine: &str) {
    // the values as Apply fills them in for "shrink long lines, nothing else"
    let js = resource("GameTL_Presentation.js")
        .replace("%FONT_SIZE%", "0")
        .replace("%WRAP%", "false")
        .replace("%FIT%", "true")
        .replace("%MIN_FIT%", "0.55")
        .replace("%PICTURE_NAMES%", "{}");
    let script = temp_file(&format!("GameTL_Presentation_{engine}.js"), &js);
    let Some(res) = node("autofit_harness.js", &script, &[engine]) else { return };
    for k in ["short_unchanged", "long_shrunk_to_min", "mid_fits", "sprite_squeezed_to_edge"] {
        assert_eq!(res[k], Value::Bool(true), "{k}: {res}");
    }
}

#[test]
fn auto_fit_shrinks_only_lines_wider_than_their_window_in_mv() {
    auto_fit("mv");
}

#[test]
fn auto_fit_shrinks_only_lines_wider_than_their_window_in_mz() {
    auto_fit("mz");
}

/// Every block opened is closed, so the game doesn't stop at start with a SyntaxError.
#[test]
fn the_vx_ace_tools_script_is_balanced_ruby() {
    let src = resource("GameTL_Tools.rb");
    assert!(src.is_ascii());
    let strings = regex::Regex::new(r#""[^"]*""#).unwrap();
    let opening = regex::Regex::new(r"^(module|class|def|if|unless|until|while|case|begin)\b").unwrap();
    let block = regex::Regex::new(r"\bdo(\s*\|[^|]*\|)?$").unwrap();
    let closing = regex::Regex::new(r"^end\b").unwrap();
    let (mut opens, mut closes) = (0, 0);
    for line in src.lines() {
        let before_comment = line.split(" #").next().unwrap_or("");
        let code = strings.replace_all(before_comment, "\"\"");
        let code = code.trim();
        if code.starts_with('#') {
            continue;
        }
        opens += usize::from(opening.is_match(code)) + usize::from(block.is_match(code));
        closes += usize::from(closing.is_match(code));
    }
    assert!(opens > 0);
    assert_eq!(opens, closes);
}
