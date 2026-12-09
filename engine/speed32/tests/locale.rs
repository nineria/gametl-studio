//! Japanese mode: a probe program started through the helper sees code page 932, converts Shift-JIS to Japanese
//! (itself and in Windows' own conversions), opens Shift-JIS file names and gets them back in Shift-JIS, also on a PC
//! set to another language. Speed alone leaves the language as it is.
use std::path::Path;
use std::process::Command;

fn probe(hooks: &str, dir: &Path) -> String {
    let _ = std::fs::remove_file(dir.join("日本.txt"));
    let out = dir.join("out.txt");
    let status = Command::new(env!("CARGO_BIN_EXE_gametl-speed32"))
        .arg(env!("CARGO_BIN_EXE_gametl-localeprobe"))
        .arg(&out)
        .arg(dir)
        .env("GAMETL_HOOKS", hooks)
        .status()
        .unwrap();
    assert!(status.success(), "{status}");
    std::fs::read_to_string(out).unwrap()
}

#[test]
fn japanese_mode_reads_shift_jis() {
    let dll = Path::new(env!("CARGO_BIN_EXE_gametl-speed32")).with_file_name("gametl_speedhook.dll");
    assert!(dll.is_file(), "build the DLL first: {}", dll.display());
    let dir = std::env::temp_dir().join(format!("gametl-locale-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let ja = probe("ja", &dir);
    let both = probe("speed,ja", &dir);
    let speed = probe("speed", &dir);
    let _ = std::fs::remove_dir_all(&dir);
    let want = "acp=932\nacp_by_name=932\ntext=日本\nntdll=日本\nfile=true\nlisted=true";
    assert_eq!(ja, want);
    assert_eq!(both, want);
    // on a Japanese PC everything above holds anyway
    if !speed.starts_with("acp=932") {
        // (the garbled name it made instead lists as the same bytes, so `listed` says nothing here)
        assert!(speed.contains("text=“ú–{") && speed.contains("file=false"), "{speed}");
    }
}
