//! The messages to the window, and its tasks: up to `LIMIT` run at once, never two on one game.
use crate::{pyjson, sessionlog};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

pub const BUSY: &str = "Something is already running. Wait for it to finish, or cancel it.";

/// How many tasks run side by side.
const LIMIT: usize = 2;

pub struct Running {
    pub id: i64,
    /// the game it works on; None: it touches the library, so it runs alone
    game: Option<String>,
    /// set to stop the task
    pub cancel: Arc<AtomicBool>,
}

#[derive(Default)]
struct State {
    next_task: i64,
    running: Vec<Running>,
}

pub struct Hub {
    out: Mutex<std::io::Stdout>,
    state: Mutex<State>,
    threads: Mutex<Vec<std::thread::JoinHandle<()>>>,
    /// (game, picture) → the state of its AI redraw
    redraws: Mutex<HashMap<(String, String), String>>,
    /// game → the picture export or import running
    transfers: Mutex<HashMap<String, String>>,
    /// the command line: messages shown as plain lines, not as JSON for the window
    pub plain: AtomicBool,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Hub {
    pub fn new() -> Arc<Hub> {
        Arc::new(Hub {
            out: Mutex::new(std::io::stdout()),
            state: Mutex::new(State::default()),
            threads: Mutex::new(Vec::new()),
            redraws: Mutex::new(HashMap::new()),
            transfers: Mutex::new(HashMap::new()),
            plain: AtomicBool::new(false),
        })
    }

    /// One message line to the window.
    pub fn send(&self, line: &str) {
        let mut o = lock(&self.out);
        let _ = o.write_all(line.as_bytes());
        let _ = o.write_all(b"\n");
        let _ = o.flush();
    }

    pub fn send_json(&self, msg: &Value) {
        if self.plain.load(Ordering::SeqCst) {
            match msg.get("event").and_then(Value::as_str) {
                Some("log") => {
                    println!("{}", crate::secrets::redact(msg.get("text").and_then(Value::as_str).unwrap_or("")));
                }
                Some("progress") => {
                    let f = |k: &str| msg.get(k).map_or(String::new(), crate::pystr::str_value);
                    print!("  {}: {}/{}\r", f("stage"), f("done"), f("total"));
                    let _ = std::io::Write::flush(&mut std::io::stdout());
                }
                _ => {}
            }
            return;
        }
        self.send(&crate::secrets::redact(&pyjson::dumps(msg, true)));
    }

    /// A task is running.
    pub fn busy(&self) -> bool {
        !lock(&self.state).running.is_empty()
    }

    /// Stops that game's task (None: every task). Was one running?
    pub fn cancel(&self, game: Option<&str>) -> bool {
        let state = lock(&self.state);
        let mut any = false;
        for r in state.running.iter().filter(|r| game.is_none() || r.game.as_deref() == game) {
            r.cancel.store(true, Ordering::SeqCst);
            any = true;
        }
        any
    }

    /// A picture's AI redraw state.
    pub fn redraw_state(&self, game: &str, path: &str) -> Option<String> {
        lock(&self.redraws).get(&(game.to_string(), path.to_string())).cloned()
    }

    /// Remembers a picture's AI redraw state (None: finished).
    pub fn set_redraw(&self, game: &str, path: &str, state: Option<&str>) {
        let key = (game.to_string(), path.to_string());
        let mut all = lock(&self.redraws);
        match state {
            Some(s) => {
                all.insert(key, s.to_string());
            }
            None => {
                all.remove(&key);
            }
        }
    }

    /// Is this picture queued or being redrawn?
    pub fn redraw_busy(&self, game: &str, path: &str) -> bool {
        self.redraw_state(game, path).is_some_and(|s| s == "queued" || s == "running")
    }

    /// The game's AI redraws queued or running: {path: state}.
    pub fn redraws_of(&self, game: &str) -> Value {
        let all = lock(&self.redraws);
        let mut paths: Vec<&(String, String)> = all.keys().filter(|k| k.0 == game).collect();
        paths.sort();
        Value::Object(paths.into_iter().map(|k| (k.1.clone(), Value::String(all[k].clone()))).collect())
    }

    /// The picture export or import running for a game ("export" / "import" / "agent").
    pub fn transfer_of(&self, game: &str) -> Option<String> {
        lock(&self.transfers).get(game).cloned()
    }

    /// A picture export, import or agent hand-off: noted and told to the window.
    pub fn transfer_event(&self, m: &Value) {
        self.note_transfer(m);
        self.send_json(m);
    }

    fn note_transfer(&self, m: &Value) {
        let text = |k: &str| m.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let mut all = lock(&self.transfers);
        if text("state") == "running" {
            all.insert(text("game"), text("kind"));
        } else {
            all.remove(&text("game"));
        }
    }

    /// For the command line: what a task uses, for work done on this thread.
    pub fn task_here(self: &Arc<Hub>) -> TaskCtx {
        TaskCtx { hub: self.clone(), id: 1, game: None, cancel: Arc::new(AtomicBool::new(false)) }
    }

    /// Starts a task (`work` on its own thread) → {"task": n}, or BUSY when it can't run beside the running ones.
    pub fn start(
        self: &Arc<Hub>,
        game: Option<&str>,
        work: impl FnOnce(&TaskCtx) -> Result<Value, String> + Send + 'static,
    ) -> Result<Value, String> {
        let (id, cancel) = {
            let mut st = lock(&self.state);
            let clash = st.running.iter().any(|r| game.is_none() || r.game.is_none() || r.game.as_deref() == game);
            if clash || st.running.len() >= LIMIT {
                return Err(BUSY.into());
            }
            st.next_task += 1;
            let cancel = Arc::new(AtomicBool::new(false));
            let id = st.next_task;
            st.running.push(Running { id, game: game.map(String::from), cancel: cancel.clone() });
            (st.next_task, cancel)
        };
        let ctx = TaskCtx { hub: self.clone(), id, game: game.map(String::from), cancel };
        let th = std::thread::spawn(move || {
            let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(&ctx)))
                .unwrap_or_else(|_| Err("the task stopped unexpectedly".into()));
            {
                lock(&ctx.hub.state).running.retain(|r| r.id != id);
            }
            match res {
                Ok(result) => {
                    sessionlog::write("DONE", &format!("task {id}"));
                    ctx.hub.send_json(&json!({"event": "done", "task": id, "game": ctx.game, "result": result}));
                }
                Err(e) => {
                    sessionlog::write("ERROR", &format!("task {id}: {e}"));
                    ctx.hub.send_json(&json!({"event": "failed", "task": id, "game": ctx.game, "error": e}));
                }
            }
        });
        lock(&self.threads).push(th);
        Ok(json!({"task": id}))
    }

    /// The window closed: stop the running tasks and wait for them to save.
    pub fn finish(&self) {
        self.cancel(None);
        let threads: Vec<_> = lock(&self.threads).drain(..).collect();
        for t in threads {
            let _ = t.join();
        }
    }
}

/// What a running task uses: its log and progress events, its stop switch.
pub struct TaskCtx {
    hub: Arc<Hub>,
    pub id: i64,
    game: Option<String>,
    cancel: Arc<AtomicBool>,
}

/// A task's log, for the threads that send its requests.
#[derive(Clone)]
pub struct Logger {
    hub: Arc<Hub>,
    id: i64,
    game: Option<String>,
}

impl Logger {
    pub fn log(&self, m: &str) {
        sessionlog::write("LOG", m);
        self.hub.send_json(&json!({"event": "log", "task": self.id, "game": self.game, "text": m}));
    }
}

impl TaskCtx {
    pub fn logger(&self) -> Logger {
        Logger { hub: self.hub.clone(), id: self.id, game: self.game.clone() }
    }

    pub fn cancel_flag(&self) -> Arc<AtomicBool> {
        self.cancel.clone()
    }

    pub fn log(&self, m: &str) {
        sessionlog::write("LOG", m);
        self.hub.send_json(&json!({"event": "log", "task": self.id, "game": self.game, "text": m}));
    }

    /// lines / lines_total / left (seconds, or None while unknown): a translation's lines and time left.
    #[allow(clippy::too_many_arguments)]
    pub fn progress(
        &self,
        stage: &str,
        done: i64,
        total: i64,
        cost: Option<f64>,
        lines: Option<i64>,
        lines_total: Option<i64>,
        left: Option<f64>,
    ) {
        self.hub.send_json(
            &json!({"event": "progress", "task": self.id, "game": self.game, "stage": stage, "done": done,
                                   "total": total, "cost": cost, "lines": lines, "lines_total": lines_total,
                                   "left": left.map(|l| l.round_ties_even() as i64)}),
        );
    }

    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }

    /// provider.sleep_interruptible: wait, or less when the task is stopped.
    pub fn sleep(&self, seconds: f64) {
        let end = std::time::Instant::now() + Duration::from_secs_f64(seconds.max(0.0));
        while std::time::Instant::now() < end && !self.cancelled() {
            std::thread::sleep(
                Duration::from_millis(250).min(end.saturating_duration_since(std::time::Instant::now())),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    fn held(hub: &Arc<Hub>, game: Option<&str>) -> Result<mpsc::Sender<()>, String> {
        let (release, wait) = mpsc::channel::<()>();
        hub.start(game, move |_| {
            let _ = wait.recv();
            Ok(Value::Null)
        })?;
        Ok(release)
    }

    #[test]
    fn two_games_run_together_and_no_more() {
        let hub = Hub::new();
        let a = held(&hub, Some("a")).unwrap();
        assert!(held(&hub, Some("a")).is_err(), "same game");
        assert!(held(&hub, None).is_err(), "a library task runs alone");
        let b = held(&hub, Some("b")).unwrap();
        assert!(held(&hub, Some("c")).is_err(), "limit");
        assert!(hub.cancel(Some("a")) && !hub.cancel(Some("c")));
        drop((a, b));
        hub.finish();
        let alone = held(&hub, None).unwrap();
        assert!(held(&hub, Some("a")).is_err(), "nothing beside a library task");
        drop(alone);
        hub.finish();
    }
}
