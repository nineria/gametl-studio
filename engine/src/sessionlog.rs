//! Live session log for testing (gametl/sessionlog.py): `<app home>/logs/session.log`, the previous run kept as
//! `session.prev.log`. The Rust engine starts the log; the Python engine behind it only adds lines.
use crate::secrets::redact;
use crate::store::app_home;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

static LOCK: Mutex<()> = Mutex::new(());
/// The command line keeps no session log: it could run beside the window, whose log this is.
pub static QUIET: AtomicBool = AtomicBool::new(false);

pub fn log_dir() -> PathBuf {
    let d = app_home().join("logs");
    let _ = std::fs::create_dir_all(&d);
    d
}

pub fn path() -> PathBuf {
    log_dir().join("session.log")
}

pub fn start(window: &str) {
    let p = path();
    if p.exists() {
        let prev = p.with_file_name("session.prev.log");
        let _ = std::fs::remove_file(&prev);
        let _ = std::fs::rename(&p, &prev);
    }
    write("START", &format!("{window} session, rust engine {}", env!("CARGO_PKG_VERSION")));
}

pub fn write(kind: &str, msg: &str) {
    if QUIET.load(Ordering::SeqCst) {
        return;
    }
    let line = format!("{} [{kind}] {}", chrono::Local::now().format("%H:%M:%S"), redact(msg)).replace('\r', "");
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path()) {
        let _ = f.write_all(format!("{line}\n").as_bytes());
    }
}
