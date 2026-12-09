use super::*;
use crate::forms::{Field, string};
use std::path::Path;

impl Studio {
    pub(super) fn rpc(
        &self,
        method: &'static str,
        params: Value,
        w: &Window,
        cx: &mut Context<Self>,
        ok: impl FnOnce(&mut Self, Value, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let generation = self.generation;
        self.request_global(
            move |e| e.call(method, params),
            move |s, result, w, cx| match result {
                Ok(v) if s.generation == generation => ok(s, v, w, cx),
                Ok(_) => {}
                Err(e) => s.message(format!("{e:#}"), cx),
            },
            w,
            cx,
        )
    }
    pub(super) fn message(&mut self, text: impl Into<String>, cx: &mut Context<Self>) {
        self.undo_game = None;
        self.status = text.into();
        self.log(self.status.clone());
        // The alert goes away by itself after a while; a newer message starts its own wait.
        let shown = self.status.clone();
        self.alert_timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_secs(8))
                .await;
            let _ = this.update(cx, |s, cx| {
                if s.status == shown {
                    s.status.clear();
                    cx.notify();
                }
            });
        }));
        cx.notify()
    }
    fn log(&mut self, line: String) {
        if self.activity.len() >= 5000 {
            self.activity.pop_front();
        }
        self.activity.push_back(line);
    }
    pub(super) fn refresh_view(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.selected.clone() {
            self.navigate(Destination::Page(id, self.tab), w, cx)
        }
    }
    fn job_of(&self, event: &Value) -> Option<usize> {
        self.jobs_running
            .iter()
            .position(|j| j.game.as_deref() == event["game"].as_str())
    }
    pub(super) fn event(&mut self, v: Value, w: &mut Window, cx: &mut Context<Self>) {
        if v["event"] == "scan"
            && let Some(game) = v["game"].as_str()
        {
            self.scans.insert(game.to_owned(), v.clone());
        }
        self.picture_event(&v, w, cx);
        if v["event"] == "transfer"
            && v["state"] == "done"
            && v["kind"] == "agent"
            && let Some(prompt) = v["result"]["prompt"].as_str()
        {
            self.agent_dialog(prompt.to_owned(), &v["result"], cx);
            return;
        }
        match string(&v["event"]) {
            "log" => {
                let job = self.job_of(&v);
                let name = job
                    .filter(|_| self.jobs_running.len() > 1)
                    .map(|i| self.job_name(&self.jobs_running[i]));
                let line = string(&v["text"]);
                self.log(name.map_or(line.into(), |n| format!("{n}: {line}")));
            }
            "progress" => {
                let mut status =
                    format!("{} · {} / {}", string(&v["stage"]), v["done"], v["total"]);
                if let (Some(n), Some(total)) = (v["lines"].as_u64(), v["lines_total"].as_u64()) {
                    status.push_str(&format!(" · {n} / {total} lines"));
                }
                if let Some(left) = v["left"].as_u64().filter(|n| *n > 0) {
                    if left < 60 {
                        status.push_str(" · under a minute left");
                    } else {
                        status.push_str(&format!(" · about {} min left", left.div_ceil(60)));
                    }
                }
                if let Some(cost) = v["cost"].as_f64() {
                    status.push_str(&format!(" · ${cost:.3}"));
                }
                if let Some(i) = self.job_of(&v) {
                    // lines when the task counts them (requests differ a lot in size), else its own steps
                    let of = |done: &str, total: &str| {
                        Some(v[done].as_f64()? / v[total].as_f64().filter(|n| *n > 0.)?)
                    };
                    let share = of("lines", "lines_total").or_else(|| of("done", "total"));
                    self.jobs_running[i].share = share.unwrap_or(0.).clamp(0., 1.) as f32;
                    self.jobs_running[i].progress = status;
                }
            }
            "done" | "failed" => {
                let job = self.job_of(&v).map(|i| self.jobs_running.remove(i));
                let task = job
                    .as_ref()
                    .map_or_else(|| "Task".into(), |j| self.job_name(j));
                let msg = if let Some(e) = v["error"].as_str() {
                    format!("{task}: {e}")
                } else if v["result"]["cancelled"] == true {
                    "Translation stopped. Completed translations are saved.".into()
                } else if let Some(remaining) = v["result"]["remaining"].as_u64().filter(|n| *n > 0)
                {
                    format!(
                        "Translation incomplete. {remaining} distinct texts still need translation."
                    )
                } else {
                    format!("{task} finished")
                };
                self.message(msg, cx);
                crate::report::ask_attention(w);
                let worked = v["error"].is_null() && v["result"]["cancelled"] != true;
                if let Some(job) = job
                    && let Some(game) = job.game
                    && worked
                {
                    if job.play {
                        self.start_game(game.clone(), w, cx);
                    }
                    // "Make the English game when the translation is done": ahead of anything waiting
                    if job.build {
                        self.queue.push_front(Queued {
                            label: "Building English game".into(),
                            method: "run",
                            params: json!({"game": game, "action": "build"}),
                            build: false,
                        });
                    }
                }
                let added = v["result"]["game"].as_str().map(str::to_owned);
                // a game just added: build its English copy at once (nothing translated), so it can be played and the
                // in-game tools used right away; translating is the user's choice later
                if let Some(game) = added.clone()
                    && worked
                {
                    self.queue.push_front(Queued {
                        label: "Building English game".into(),
                        method: "run",
                        params: json!({"game": game, "action": "build"}),
                        build: false,
                    });
                }
                if added.is_none() && self.tab == Tab::Overview {
                    self.refresh_view(w, cx);
                }
                self.refresh_library(added, w, cx);
                self.next_task(w, cx);
            }
            "transfer" => {
                let kind = string(&v["kind"]);
                let result = &v["result"];
                let count = |key: &str| result[key].as_array().map_or(0, Vec::len);
                let label = match kind {
                    "export" => "Picture export",
                    "import" => "Picture import",
                    _ => "Picture handoff",
                };
                let message = match (kind, string(&v["state"])) {
                    (_, "failed") => format!("{label} failed · {}", string(&v["error"])),
                    ("export", "done") => format!(
                        "Exported {} PNGs to {} · {} skipped",
                        result["count"],
                        string(&result["folder"]),
                        count("failed")
                    ),
                    ("import", "done") => format!(
                        "Imported {} · unchanged {} · missing {} · resized {} · problems {}",
                        count("imported"),
                        result["unchanged"],
                        count("missing"),
                        count("resized"),
                        count("problems")
                    ),
                    _ => format!("{label} · {}", string(&v["state"])),
                };
                for key in ["failed", "missing", "problems", "resized", "transparency"] {
                    for item in result[key].as_array().into_iter().flatten() {
                        if let Some(line) = item.as_str() {
                            self.log(format!("{label} · {key}: {line}"));
                        }
                    }
                }
                self.message(message, cx)
            }
            "game" | "redraw" => {
                let state = string(&v["state"]);
                if v["event"] == "game"
                    && let Some(game) = v["game"].as_str()
                {
                    if state == "closed" {
                        self.playing.remove(game);
                    } else {
                        self.playing.insert(game.to_owned(), state.to_owned());
                    }
                }
                self.message(
                    v["error"]
                        .as_str()
                        .map(str::to_owned)
                        .unwrap_or_else(|| format!("{} · {state}", string(&v["event"]))),
                    cx,
                );
                if self.selected.as_deref() == v["game"].as_str()
                    && self.tab == Tab::Overview
                    && v["event"] == "game"
                {
                    self.refresh_view(w, cx);
                }
            }
            _ => {}
        }
        cx.notify();
    }
    /// Runs a task now, or puts it in line behind the running ones.
    pub(super) fn task(
        &mut self,
        label: &str,
        method: &'static str,
        p: Value,
        w: &Window,
        cx: &mut Context<Self>,
    ) {
        self.task_then(label.into(), method, p, false, w, cx)
    }
    /// `build`: make the English game when this task has worked.
    pub(super) fn task_then(
        &mut self,
        label: String,
        method: &'static str,
        p: Value,
        build: bool,
        w: &Window,
        cx: &mut Context<Self>,
    ) {
        // the same job asked for again replaces the one waiting
        self.queue.retain(|q| {
            q.method != method
                || ["game", "action", "path"]
                    .iter()
                    .any(|k| q.params[k] != p[k])
        });
        self.queue.push_back(Queued {
            label,
            method,
            params: p.clone(),
            build,
        });
        self.next_task(w, cx);
        let n = self.queue.len();
        if self.queue.back().is_some_and(|q| q.params == p) {
            self.message(format!("Added to the queue · {n} waiting"), cx);
        }
    }
    /// Starts every waiting task that may run now. A job never overtakes an earlier one of its game, and
    /// nothing overtakes a library job.
    fn next_task(&mut self, w: &Window, cx: &mut Context<Self>) {
        let mut i = 0;
        let mut waiting: Vec<String> = vec![];
        while i < self.queue.len() {
            let q = &self.queue[i];
            let game = task_game(q.method, &q.params).map(str::to_owned);
            if fits(&self.jobs_running, game.as_deref())
                && game.as_ref().is_none_or(|g| !waiting.contains(g))
                && (game.is_some() || waiting.is_empty())
            {
                let q = self.queue.remove(i).unwrap();
                self.start_task(q, w, cx);
            } else if let Some(game) = game {
                waiting.push(game);
                i += 1;
            } else {
                break;
            }
        }
    }
    fn start_task(&mut self, q: Queued, w: &Window, cx: &mut Context<Self>) {
        let (method, p) = (q.method, q.params);
        let game = task_game(method, &p).map(str::to_owned);
        self.jobs_running.push(ActiveTask {
            game: game.clone(),
            label: q.label.clone(),
            progress: String::new(),
            share: 0.,
            build: q.build,
            play: false,
        });
        self.log(q.label);
        cx.notify();
        self.request_global(
            move |e| e.call::<Value>(method, p),
            move |s, r, w, cx| {
                if let Err(e) = r {
                    s.jobs_running.retain(|j| j.game != game);
                    s.message(format!("{e:#}"), cx);
                    s.next_task(w, cx);
                }
            },
            w,
            cx,
        )
    }
    /// "Translating · Harbor"
    pub(super) fn job_name(&self, job: &ActiveTask) -> String {
        let title = job.game.as_deref().and_then(|id| {
            let games = &self.library.as_ref()?.games;
            games.iter().find(|g| g.id == id)?.title.clone()
        });
        match title {
            Some(title) => format!("{} · {title}", job.label),
            None => job.label.clone(),
        }
    }
    fn start_game(&self, game: String, w: &Window, cx: &mut Context<Self>) {
        self.rpc("start", json!({"game":game}), w, cx, |s, r, _, cx| {
            s.message(r["warning"].as_str().unwrap_or("Starting game…"), cx)
        });
    }
    /// Stops that game's task and drops what waits for it; None stops everything. Nothing may start by
    /// itself afterwards (translations cost money).
    pub(super) fn cancel_task(&mut self, game: Option<String>, w: &Window, cx: &mut Context<Self>) {
        match &game {
            Some(game) => self
                .queue
                .retain(|q| task_game(q.method, &q.params) != Some(game)),
            None => self.queue.clear(),
        }
        let params = game.map_or(json!({}), |game| json!({"game": game}));
        self.rpc("cancel", params, w, cx, |s, result, _, cx| {
            if result["cancelling"] == true && !s.jobs_running.is_empty() {
                s.message("Stopping after the current operation…", cx);
            }
        });
    }
    pub(super) fn action_button(
        &self,
        label: &str,
        key: &str,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let key = key.to_owned();
        let label = label.to_owned();
        div()
            .id(SharedString::from(format!("{key}-{label}")))
            .debug_selector({
                let label = label.clone();
                move || label
            })
            .flex_none()
            .px_4()
            .py(px(4.))
            .rounded_md()
            .text_sm()
            .cursor_pointer()
            .font_weight(FontWeight::SEMIBOLD)
            .bg(cx.theme().primary)
            .text_color(cx.theme().primary_foreground)
            .hover(|s| s.bg(cx.theme().primary_hover))
            .child(label.clone())
            .on_click(cx.listener(move |s, _, w, cx| {
                crate::session::click(cx, &label);
                s.run_action(key.clone(), w, cx)
            }))
    }
    /// Flutter's "Translate with an AI Agent": the message to paste into an agent and where the pictures are.
    fn agent_dialog(&mut self, prompt: String, result: &Value, cx: &mut Context<Self>) {
        let folder = string(&result["folder"]).to_owned();
        let skipped = result["skipped"].as_array().map_or(0, Vec::len);
        let pictures = result["pictures"]
            .as_u64()
            .map_or("The".into(), |n| n.to_string());
        let mut text = format!(
            "{pictures} plain picture(s) are ready, with no text marked. The agent finds the text itself and \
             returns whole translated pictures.\n\n1. Copy this message and paste it into Claude, Codex or another \
             AI agent that can open files on this computer:\n\n{prompt}\n\n2. Keep GameTL open. Each picture the \
             agent finishes is put into the game by itself: watch the Pictures list. 3. Put the English into the \
             game to see them there.\n\nFolder: {folder}"
        );
        if skipped > 0 {
            text.push_str(&format!(
                "\n{skipped} picture(s) in a format GameTL cannot read were left out."
            ));
        }
        self.form(
            "Translate with an AI Agent",
            text,
            vec![Field::flag("show", "Also show the folder", false)],
            "Copy Message",
            move |s, p, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(prompt));
                if p["show"] == true {
                    cx.open_with_system(Path::new(&folder));
                }
                s.message("Message copied. Paste it into your AI agent.", cx);
            },
            cx,
        )
    }
    /// A running text finder whose Pictures page isn't showing.
    pub(super) fn running_scan(&self) -> Option<(&String, &Value)> {
        self.scans.iter().find(|(game, scan)| {
            scan["state"] == "running"
                && !(self.tab == Tab::Pictures && self.selected.as_ref() == Some(*game))
        })
    }
    /// "Scanning pictures N%" while the text finder runs and its Pictures page isn't showing; opens it.
    pub(super) fn scan_chip(&self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let (game, scan) = self.running_scan()?;
        let (done, total) = (
            scan["done"].as_u64().unwrap_or(0),
            scan["total"].as_u64().unwrap_or(0),
        );
        let label = match (done * 100).checked_div(total) {
            Some(percent) => format!("Scanning pictures {percent}%"),
            None => "Scanning pictures".into(),
        };
        let game = game.clone();
        Some(
            div()
                .id("scan-chip")
                .debug_selector(|| "scan chip".into())
                .px_3()
                .py_1()
                .rounded_md()
                .text_sm()
                .cursor_pointer()
                .bg(cx.theme().secondary)
                .child(label)
                .on_click(cx.listener(move |s, _, w, cx| {
                    crate::session::click(cx, "Scanning pictures");
                    s.navigate(Destination::Page(game.clone(), Tab::Pictures), w, cx)
                })),
        )
    }
    /// An Overview card that opens a page (Flutter's Explore tiles); greyed out without a key.
    pub(super) fn tile(
        &self,
        name: &'static str,
        line: String,
        key: Option<&'static str>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        crate::card(cx)
            .id(SharedString::from(format!("tile-{name}")))
            .debug_selector(move || format!("tile {name}"))
            .flex()
            .items_center()
            .gap_3()
            .child(
                div()
                    .size(px(36.))
                    .rounded_lg()
                    .bg(cx.theme().secondary)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        crate::icon(match name {
                            "Text" => "file-text",
                            "Pictures" => "image",
                            _ => "gamepad-2",
                        })
                        .text_color(cx.theme().foreground),
                    ),
            )
            .child(
                div()
                    .child(
                        div()
                            .text_lg()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(name),
                    )
                    .child(crate::detail(cx, line)),
            )
            .map(|d| match key {
                None => d.opacity(0.45),
                Some(key) => d
                    .cursor_pointer()
                    .hover(|s| s.border_color(cx.theme().ring))
                    .on_click(cx.listener(move |s, _, w, cx| {
                        crate::session::click(cx, name);
                        s.navigate(
                            Destination::Action(Box::new(move |s, w, cx| s.action(key, w, cx))),
                            w,
                            cx,
                        )
                    })),
            })
    }
    /// action_button's quiet twin, for actions beside the page's one main button.
    pub(super) fn quiet_action_button(
        &self,
        label: &str,
        key: &str,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let key = key.to_owned();
        crate::button_with_id(
            cx,
            SharedString::from(format!("{key}-{label}")),
            SharedString::from(label.to_owned()),
        )
        .on_click(cx.listener(move |s, _, w, cx| s.run_action(key.clone(), w, cx)))
    }
    pub(super) fn action(&mut self, key: &str, w: &mut Window, cx: &mut Context<Self>) {
        let Some(game) = self.selected.clone() else {
            return;
        };
        let params = json!({"game":game});
        match key {
            "scan" | "check" | "build" | "resume" => {
                let label = match key {
                    "scan" => "Scanning game",
                    "check" => "Checking translation",
                    "build" => "Building English game",
                    _ => "Checking batch jobs",
                };
                self.task(label, "run", json!({"game":game,"action":key}), w, cx)
            }
            "onefolder" => self.form(
                "Use One Folder?",
                "GameTL backs up saves, moves English into the original game folder, then moves the separate English copy to the Trash.",
                vec![], "Use One Folder",
                move |s,_,w,cx| s.task("Moving English","run",json!({"game":game,"action":"onefolder"}),w,cx),
                cx
            ),
            "translate" => self.translation(game,w,cx),
            "unsure_translate" => self.decide_unsure(game, true, Some("translate"), w, cx),
            "unsure_keep" => {
                let n = self.overview.as_ref().map_or(0, |o| o.progress.needs_review);
                self.form(
                    "Leave Them Untranslated?",
                    format!("The {} lines GameTL isn't sure are shown in the game stay as they are. You can still                              translate any of them on the Text page.", count(n)),
                    vec![], "Leave Untranslated",
                    move |s,_,w,cx| s.decide_unsure(game, false, None, w, cx),
                    cx,
                )
            }
            // on the Overview, a missing or old English copy is built first; the game starts when that finishes
            "play" if !self.play.is_null() && !(self.play["copy"].is_string() && self.play["ready"] == true) => {
                self.task("Building English game", "run", json!({"game":game,"action":"build"}), w, cx);
                // only when it started now: a game must not launch by itself much later
                if self.queue.iter().all(|q| q.params["game"] != json!(game))
                    && let Some(job) = self.jobs_running.iter_mut().find(|j| j.game.as_ref() == Some(&game))
                {
                    job.play = true;
                }
            }
            "play" => self.start_game(game, w, cx),
            "playpage" => self.open(game,Tab::Overview,w,cx),
            "images" => self.open(game,Tab::Pictures,w,cx),
            "review" | "todo" | "problems" | "layout" | "textpage" => {
                self.text_query.update(cx, |i, cx| i.set_value("", w, cx));
                self.text_filter = match key {
                    "review" => "Needs a decision",
                    "todo" => "Untranslated",
                    "problems" => "Errors",
                    "layout" => "Warnings",
                    _ => "All",
                }.into();
                self.open(game,Tab::Text,w,cx)
            }
            "showgame" | "showproject" => if let Some(g)=self.game(&game) {
                let path=Path::new(if key=="showgame" {&g.source_path} else {&g.project_dir});
                if path.is_file() { cx.reveal_path(path) } else { cx.open_with_system(path) }
            },
            "wolf_unpack" => self.rpc("unpack_info",params.clone(),w,cx,move |s,r,_,cx| {
                let mut info=format!("Destination: {}",string(&r["dest"]));
                if r["tool_ready"]!=true { info.push_str("\nGameTL will download the unpacking tool."); }
                s.form("Make a Readable Copy",info,vec![],"Make Copy",move|s,_,w,cx|s.task("Unpacking","unpack",params,w,cx),cx)
            }),
            _ => self.more_action(key,game,w,cx),
        }
    }

    pub(super) fn game_menu(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        use crate::menus::{danger, item};
        self.navigate(
            Destination::Action(Box::new(|s, w, cx| {
                let act = |key: &'static str| {
                    move |s: &mut Studio, w: &mut Window, cx: &mut Context<Studio>| {
                        s.action(key, w, cx)
                    }
                };
                s.open_menu(
                    "Game Menu",
                    vec![
                        item("languages", "Translate", act("translate")),
                        item("check", "Check Translation", act("check")),
                        item("refresh-cw", "Scan Again", act("scan")),
                        None,
                        item("tag", "Name and Tags", act("metadata")),
                        item("image", "Choose Cover Picture", act("cover")),
                        item(
                            "refresh-cw",
                            "Use Title Screen as Cover",
                            act("reset_cover"),
                        ),
                        None,
                        item("folder-open", "Show Game Folder", act("showgame")),
                        item("folder-open", "Show Project Folder", act("showproject")),
                        item("settings", "Game Options", act("options")),
                        None,
                        item("upload", "Export Translations", act("export_text")),
                        item("download", "Import Translations", act("import_text")),
                        None,
                        danger("x", "Remove From Library", act("remove")),
                    ],
                    w,
                    cx,
                );
            })),
            w,
            cx,
        )
    }
}

/// "Saved in Windows Credential Manager · GameTL · $20.11 of $20.00 used this month" (Flutter's `_keyLine`).
pub(super) fn key_line(k: &Value) -> String {
    if k["key"] != true {
        return "No key saved. Translating needs one: create it at openrouter.ai/keys.".into();
    }
    if let Some(problem) = k["problem"].as_str() {
        return problem.into();
    }
    let a = &k["account"];
    let monthly = a["limit_reset"] == "monthly";
    let used = monthly
        .then(|| a["usage_monthly"].as_f64())
        .flatten()
        .or_else(|| a["usage"].as_f64());
    let mut parts = vec![if k["env"] == true {
        "From the OPENROUTER_API_KEY setting".to_owned()
    } else {
        format!("Saved in {}", string(&k["store"]))
    }];
    if let Some(label) = a["label"].as_str() {
        parts.push(label.into());
    }
    match (a["limit"].as_f64(), used) {
        (Some(limit), used) => parts.push(format!(
            "{} of {} used{}",
            money(used.unwrap_or(0.0)),
            money(limit),
            if monthly { " this month" } else { "" }
        )),
        (None, Some(used)) => parts.push(format!("{} used", money(used))),
        _ => {}
    }
    parts.join(" · ")
}

/// A glass card with a title, for one part of a page.
pub(super) fn section(cx: &App, title: &'static str) -> Div {
    crate::card(cx).flex().flex_col().gap_3().child(
        div()
            .text_lg()
            .font_weight(FontWeight::SEMIBOLD)
            .child(title),
    )
}

/// The last part of a path, for a label next to its Show in Explorer button.
pub(super) fn file_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// A price as the window shows it: "$0.12", or "less than $0.01".
pub(super) fn money(usd: f64) -> String {
    if usd < 0.01 {
        "less than $0.01".to_owned()
    } else {
        format!("${usd:.2}")
    }
}

impl Studio {
    /// A game-menu action, after an unsaved edit is saved (like leaving the page).
    fn run_action(&mut self, key: String, w: &mut Window, cx: &mut Context<Self>) {
        self.navigate(
            Destination::Action(Box::new(move |s, w, cx| s.action(&key, w, cx))),
            w,
            cx,
        )
    }
}
