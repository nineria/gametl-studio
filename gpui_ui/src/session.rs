//! The session log for live testing, like Flutter's session_log.dart: clicks (with the button's label), pages,
//! games, dialogs and crashes go to the engine's `session.log` through its `note` method. Typed text is never
//! logged: a click line names the button, not a field's contents.
use crate::Job;
use gpui::{App, Global};
use serde_json::{Value, json};
use std::sync::{OnceLock, mpsc};
use std::time::Duration;

/// Kept per app (each test window has its own); crashes use the process-wide copy.
struct Session {
    jobs: mpsc::Sender<Job>,
    /// Where the window is ("Overview", a dialog's title…): the context of each click line.
    place: String,
}
impl Global for Session {}

static CRASH_JOBS: OnceLock<mpsc::Sender<Job>> = OnceLock::new();

/// Sends notes to the engine the window uses. Only the real window connects (tests choose to).
pub fn connect(cx: &mut App, jobs: mpsc::Sender<Job>) {
    let _ = CRASH_JOBS.set(jobs.clone());
    cx.set_global(Session {
        jobs,
        place: String::new(),
    });
}

pub fn set_where(cx: &mut App, place: &str) {
    if cx.try_global::<Session>().is_some_and(|s| s.place != place) {
        place.clone_into(&mut cx.global_mut::<Session>().place);
    }
}

pub fn note(cx: &App, kind: &'static str, text: impl Into<String>) {
    if let Some(session) = cx.try_global::<Session>() {
        send(&session.jobs, kind, text.into());
    }
}

pub fn click(cx: &App, label: &str) {
    if let Some(session) = cx.try_global::<Session>() {
        let label: String = label.replace('\n', " ").chars().take(80).collect();
        send(
            &session.jobs,
            "CLICK",
            format!("{}: '{label}'", session.place),
        );
    }
}

/// Queues one line; the receiver hears when the engine has written it.
fn send(jobs: &mpsc::Sender<Job>, kind: &'static str, text: String) -> Option<mpsc::Receiver<()>> {
    let (done, written) = mpsc::channel();
    jobs.send(Box::new(move |engine| {
        if let Ok(engine) = engine {
            let _ = engine.call::<Value>("note", json!({"kind": kind, "text": text}));
        }
        let _ = done.send(());
    }))
    .ok()?;
    Some(written)
}

/// Logs crashes of the window itself, then lets the usual panic message through.
pub fn catch_crashes() {
    let shown = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let trace = std::backtrace::Backtrace::force_capture();
        if let Some(written) = CRASH_JOBS
            .get()
            .and_then(|jobs| send(jobs, "CRASH", format!("{info}\n{trace}")))
        {
            // The engine thread writes it; a panic on that thread just times out.
            let _ = written.recv_timeout(Duration::from_secs(2));
        }
        shown(info);
    }));
}
