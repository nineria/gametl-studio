#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

use gpui_component::ActiveTheme;
mod activity;
mod assets;
mod boxes;
mod editor;
mod forms;
mod home;
mod library;
mod look;
mod menus;
mod page;
mod picture_tools;
mod picture_views;
mod play;
mod report;
mod review;
mod session;
mod settings;
mod widgets;
mod workflows;
use forms::Form;
use gpui_component::input::{Input, InputEvent, InputState};
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use widgets::*;
mod engine;
#[cfg(test)]
mod workflow_tests;

use anyhow::{Result, anyhow};
use boxes::BoxEditor;
use editor::Editor;
use engine::{Engine, Library, Overview};
use gpui::prelude::*;
use gpui::*;
use gpui_component::Root;
use std::sync::mpsc;

actions!(
    preview,
    [
        Save,
        NextLine,
        PreviousLine,
        ReportProblem,
        Back,
        FocusSearch,
        DeleteBox,
        GoOverview,
        GoText,
        GoPictures,
        OpenSettings,
        ToggleActivity,
        ShowShortcuts,
        AddGame,
        ShowGameMenu,
        Quit
    ]
);

/// The library sidebar's width.
const SIDEBAR: f32 = 272.;

type Job = Box<dyn FnOnce(&mut Result<Engine>) + Send>;

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Overview,
    Text,
    Pictures,
}

type StudioAction = Box<dyn FnOnce(&mut Studio, &mut Window, &mut Context<Studio>)>;

impl Tab {
    fn name(self) -> &'static str {
        match self {
            Tab::Overview => "Overview",
            Tab::Text => "Text",
            Tab::Pictures => "Pictures",
        }
    }
}

enum Destination {
    Stay,
    Page(String, Tab),
    Row(usize),
    Close,
    Action(StudioAction),
}

struct Queued {
    label: String,
    method: &'static str,
    params: Value,
    build: bool,
}

/// A task the engine is running.
struct ActiveTask {
    /// the game it works on; None: it touches the library, so it runs alone
    game: Option<String>,
    label: String,
    progress: String,
    /// how far it is, 0 to 1, once the engine says
    share: f32,
    build: bool,
    play: bool,
}

/// The engine's rule (tasks.rs): two at once, never two on one game, a library task alone.
fn fits(running: &[ActiveTask], game: Option<&str>) -> bool {
    running.len() < 2
        && running
            .iter()
            .all(|j| game.is_some() && j.game.is_some() && j.game.as_deref() != game)
}

fn task_game<'a>(method: &str, params: &'a Value) -> Option<&'a str> {
    params["game"]
        .as_str()
        .filter(|_| !matches!(method, "add" | "unpack" | "move_to_game_libs"))
}

struct Studio {
    jobs: mpsc::Sender<Job>,
    library: Option<Library>,
    selected: Option<String>,
    overview: Option<Overview>,
    /// The last Overview of each game, shown while the fresh one loads.
    overviews: HashMap<String, Overview>,
    error: Option<String>,
    tab: Tab,
    /// Pages visited, for the mouse's back and forward buttons; `at` is the open one.
    history: Vec<(String, Tab)>,
    at: usize,
    /// The dialog under "Report a Problem", back when that closes.
    parked: Option<Form>,
    /// Ask before a right-click menu changes pictures (a setting).
    ask_first: bool,
    editor: Option<Editor>,
    pictures: Option<engine::Pictures>,
    picture_picks: std::collections::BTreeSet<usize>,
    picture_anchor: Option<usize>,
    browse_pictures: bool,
    picture_index: usize,
    picture: Option<Entity<BoxEditor>>,
    loading: bool,
    saving: bool,
    generation: u64,
    focus: FocusHandle,
    /// The open dialog's keyboard: Esc closes it, and the page's keys stay quiet underneath.
    form_focus: FocusHandle,
    notice: String,
    form: Option<Form>,
    /// The open click menu, if any.
    menu: Option<menus::Menu>,
    status: String,
    jobs_running: Vec<ActiveTask>,
    activity: VecDeque<String>,
    show_log: bool,
    search: Entity<InputState>,
    play: Value,
    picture_query: Entity<InputState>,
    picture_filter: String,
    picture_english: bool,
    text_filter: String,
    text_query: Entity<InputState>,
    marked: std::collections::BTreeSet<usize>,
    anchor: Option<usize>,
    /// Games whose English copy is starting or running (engine `game` events).
    playing: std::collections::HashMap<String, String>,
    /// A line was clicked: keep the keyboard in the list (↑/↓ change lines) instead of the translation box.
    list_focus: bool,
    /// Hides the last message after a while.
    alert_timer: Option<Task<()>>,
    /// The background text finder's last `scan` event per game.
    scans: std::collections::HashMap<String, Value>,
    /// The Overview's "305 lines · about $0.40" under the Translate button.
    price: Option<String>,
    /// Tasks waiting for the running one.
    queue: VecDeque<Queued>,
    /// The last message is about a change to many lines of this game: it shows Undo.
    undo_game: Option<String>,
}

impl Studio {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (jobs, work) = mpsc::channel::<Job>();
        std::thread::spawn(move || {
            let mut engine = Engine::start();
            for job in work {
                job(&mut engine);
            }
        });
        session::connect(cx, jobs.clone());
        Self::with_worker(jobs, window, cx)
    }

    fn with_worker(jobs: mpsc::Sender<Job>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search games or tags"));
        let text_query =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search text or translation"));
        let picture_query =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search picture paths"));
        for (index, input) in [&search, &text_query, &picture_query]
            .into_iter()
            .enumerate()
        {
            cx.subscribe(input, move |s, _, event, cx| {
                if matches!(event, InputEvent::Change) {
                    if index == 1 {
                        s.marked.clear();
                        s.anchor = None;
                    }
                    if index == 2 {
                        s.picture_picks.clear();
                        s.picture_anchor = None;
                    }
                    cx.notify();
                }
            })
            .detach();
        }
        let studio = Self {
            jobs,
            form: None,
            menu: None,
            status: String::new(),
            jobs_running: Vec::new(),
            activity: VecDeque::new(),
            show_log: false,
            search,
            play: Value::Null,
            picture_query,
            picture_filter: "All".into(),
            picture_english: false,
            text_filter: "All".into(),
            text_query,
            marked: Default::default(),
            anchor: None,
            playing: Default::default(),
            list_focus: false,
            alert_timer: None,
            scans: Default::default(),
            price: None,
            queue: VecDeque::new(),
            undo_game: None,
            library: None,
            selected: None,
            overview: None,
            overviews: HashMap::new(),
            error: None,
            tab: Tab::Overview,
            history: Vec::new(),
            at: 0,
            parked: None,
            ask_first: true,
            editor: None,
            pictures: None,
            picture_picks: Default::default(),
            picture_anchor: None,
            browse_pictures: false,
            picture_index: 0,
            picture: None,
            loading: true,
            saving: false,
            generation: 0,
            focus: cx.focus_handle(),
            form_focus: cx.focus_handle(),
            notice: String::new(),
        };
        studio.request_global(
            |e| e.call::<Value>("settings", json!({})),
            |s, r, w, cx| {
                if let Ok(v) = r {
                    s.ask_first = v["ask_first"] != false;
                    Self::appearance(&v["appearance"], w, cx)
                }
            },
            window,
            cx,
        );
        studio.request_global(
            |e| Ok(e.events()),
            |_, result, w, cx| {
                if let Ok(events) = result {
                    cx.spawn_in(w, async move |this, cx| {
                        while let Ok(event) = events.recv().await {
                            if this
                                .update_in(cx, |s, w, cx| s.event(event, w, cx))
                                .is_err()
                            {
                                return;
                            }
                        }
                        let _ = this.update_in(cx, |s, _, cx| {
                            s.jobs_running.clear();
                            s.queue.clear();
                            s.status = "Engine disconnected. Restart GameTL Studio.".into();
                            cx.notify();
                        });
                    })
                    .detach();
                }
            },
            window,
            cx,
        );
        studio.request(
            Engine::library,
            |s, result, w, cx| {
                s.loading = false;
                match result {
                    Ok(lib) => {
                        let first = lib.games.first().map(|g| g.id.clone());
                        s.library = Some(lib);
                        if let Some(id) = first {
                            s.open(id, Tab::Overview, w, cx);
                        }
                    }
                    Err(e) => s.error = Some(format!("Could not open the library. {e:#}")),
                }
            },
            window,
            cx,
        );
        let weak = cx.weak_entity();
        window.on_window_should_close(cx, move |w, cx| {
            weak.update(cx, |s, cx| {
                if s.saving {
                    return false;
                }
                if s.editor.as_ref().is_some_and(|e| e.changed(cx).is_some()) {
                    s.navigate(Destination::Close, w, cx);
                    return false;
                }
                true
            })
            .unwrap_or(true)
        });
        studio
    }

    // Engine I/O is serialized on one thread. Only responses to the current page can update it.
    fn request<T: Send + 'static>(
        &self,
        call: impl FnOnce(&mut Engine) -> Result<T> + Send + 'static,
        receive: impl FnOnce(&mut Self, Result<T>, &mut Window, &mut Context<Self>) + 'static,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let generation = self.generation;
        self.request_global(
            call,
            move |s, result, w, cx| {
                if s.generation == generation {
                    receive(s, result, w, cx);
                }
            },
            window,
            cx,
        )
    }

    /// `request` for what a page shows: loading ends either way, a failure becomes the page's error.
    fn load<T: Send + 'static>(
        &self,
        call: impl FnOnce(&mut Engine) -> Result<T> + Send + 'static,
        ok: impl FnOnce(&mut Self, T, &mut Window, &mut Context<Self>) + 'static,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.request(
            call,
            |s, result, w, cx| {
                s.loading = false;
                match result {
                    Ok(v) => ok(s, v, w, cx),
                    Err(e) => s.error = Some(format!("{e:#}")),
                }
            },
            window,
            cx,
        )
    }

    fn request_global<T: Send + 'static>(
        &self,
        call: impl FnOnce(&mut Engine) -> Result<T> + Send + 'static,
        receive: impl FnOnce(&mut Self, Result<T>, &mut Window, &mut Context<Self>) + 'static,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let (send, response) = async_channel::bounded(1);
        let _ = self.jobs.send(Box::new(move |engine| {
            let result = engine.as_mut().map_err(|e| anyhow!("{e:#}")).and_then(call);
            let _ = send.send_blocking(result);
        }));
        cx.spawn_in(window, async move |this, cx| {
            let result = response
                .recv()
                .await
                .unwrap_or_else(|_| Err(anyhow!("Engine disconnected")));
            let _ = this.update_in(cx, |s, w, cx| {
                receive(s, result, w, cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn navigate(&mut self, dest: Destination, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        if let Some(editor) = &self.editor
            && editor.input.update(cx, |input, cx| {
                input.marked_text_range(window, cx).is_some()
            })
        {
            self.notice = "Finish composing the text before leaving this line.".into();
            cx.notify();
            return;
        }
        let change = self
            .editor
            .as_ref()
            .and_then(|e| e.changed(cx))
            .filter(|(_, text)| !text.trim().is_empty() || matches!(dest, Destination::Stay));
        if let Some((uid, text)) = change {
            self.save_edit(uid, text, dest, window, cx);
        } else {
            self.go(dest, window, cx);
        }
    }

    fn save_edit(
        &mut self,
        uid: String,
        text: String,
        dest: Destination,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let prior_input = self.editor.as_ref().unwrap().input.read(cx).value();
        let game = self.selected.clone().unwrap();
        let submitted = text.clone();
        self.saving = true;
        self.notice = "Saving…".into();
        cx.notify();
        self.request(
            move |e| e.save(&game, &uid, &submitted),
            move |s, result, w, cx| {
                s.saving = false;
                match result {
                    Ok(saved) => {
                        let editor = s.editor.as_mut().unwrap();
                        if let (Some(issues), Some((i, details))) =
                            (saved.issues.clone(), &mut editor.details)
                            && *i == editor.index
                        {
                            details["issues"] = issues;
                        }
                        let row = &mut editor.rows[editor.index];
                        row.line_count_issue =
                            Some(saved.problems.iter().any(|p| p == editor::WRONG_LINE_COUNT));
                        if !saved.problems.is_empty() {
                            row.issue = Some("error".into());
                        } else if row.issue.as_deref() == Some("error") {
                            row.issue = None;
                        }
                        row.state = saved.state.clone();
                        row.translation = if saved.state == "todo" {
                            String::new()
                        } else {
                            text
                        };
                        s.notice = if saved.state == "todo" {
                            "Cleared. The game will show the original text for this line.".into()
                        } else if saved.problems.is_empty() {
                            "Saved".into()
                        } else {
                            format!("Saved with a problem. {}", saved.problems.join(" · "))
                        };
                        if editor.input.read(cx).value() != prior_input {
                            // Input may have changed before the disabled editor rendered.
                            s.navigate(dest, w, cx);
                        } else {
                            if saved.state == "todo" {
                                editor.reset_input(w, cx);
                            }
                            s.go(dest, w, cx);
                        }
                    }
                    Err(e) => s.notice = format!("Could not save this line. {e:#}"),
                }
            },
            window,
            cx,
        );
    }

    /// Ctrl+1–3: the open game's page, saving an edit first like the page buttons.
    fn go_tab(&mut self, tab: Tab, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(game) = self.selected.clone()
            && self.tab != tab
        {
            self.navigate(Destination::Page(game, tab), w, cx);
        }
    }

    /// One page back (-1) or forward (1), as in a browser.
    fn travel(&mut self, step: isize, w: &mut Window, cx: &mut Context<Self>) {
        if self.form.is_some() || self.saving {
            return;
        }
        if let Some(to) = self.at.checked_add_signed(step)
            && let Some((game, tab)) = self.history.get(to).cloned()
            && self.game(&game).is_some()
        {
            self.at = to;
            self.navigate(Destination::Page(game, tab), w, cx);
        }
    }

    fn go(&mut self, dest: Destination, window: &mut Window, cx: &mut Context<Self>) {
        match dest {
            Destination::Stay => {}
            Destination::Page(id, tab) => self.open(id, tab, window, cx),
            Destination::Row(i) => {
                let pos = self.visible_lines(cx).iter().position(|n| *n == i);
                if let Some(editor) = &mut self.editor {
                    editor.select(i, window, cx);
                    if let Some(n) = pos {
                        editor.scroll.scroll_to_item(n, ScrollStrategy::Center);
                    }
                    if std::mem::take(&mut self.list_focus) {
                        self.focus.focus(window);
                    } else {
                        editor.input.update(cx, |input, cx| input.focus(window, cx));
                    }
                }
                self.load_line_details(window, cx);
            }
            Destination::Action(action) => action(self, window, cx),
            Destination::Close => window.remove_window(),
        }
        cx.notify();
    }

    fn open(&mut self, game: String, tab: Tab, w: &mut Window, cx: &mut Context<Self>) {
        if self.selected.as_ref() != Some(&game) || self.tab != tab {
            let title = self
                .game(&game)
                .map(|g| g.name().to_owned())
                .unwrap_or_default();
            if self.selected.as_ref() != Some(&game) {
                session::note(cx, "GAME", format!("opened {title}"));
            }
            session::note(cx, "PAGE", format!("{} ({title})", tab.name()));
        }
        let previous_line = self
            .editor
            .as_ref()
            .filter(|_| tab == Tab::Text && self.selected.as_ref() == Some(&game))
            .map(|e| e.rows[e.index].uid.clone());
        self.generation += 1;
        // kept while the same game reloads, so the page doesn't jump
        if self.selected.as_ref() != Some(&game) {
            self.play = Value::Null;
        }
        if self.history.get(self.at) != Some(&(game.clone(), tab)) {
            self.history.truncate(self.at + 1);
            self.history.push((game.clone(), tab));
            self.at = self.history.len() - 1;
        }
        self.selected = Some(game.clone());
        self.tab = tab;
        self.marked.clear();
        self.anchor = None;
        self.picture_english = false;
        self.error = None;
        self.overview = (tab == Tab::Overview)
            .then(|| self.overviews.get(&game).cloned())
            .flatten();
        self.price = None;
        self.editor = None;
        self.pictures = None;
        self.picture_picks.clear();
        self.picture_anchor = None;
        self.browse_pictures = false;
        self.picture = None;
        self.loading = true;
        self.notice.clear();
        self.focus.focus(w);
        match tab {
            Tab::Overview => self.load(
                {
                    let game = game.clone();
                    move |e| e.overview(&game)
                },
                move |s, ov, w, cx| {
                    if ov.next.key == "translate" {
                        s.rpc(
                            "translate_info",
                            json!({"game": game}),
                            w,
                            cx,
                            |s, info, _, _| s.price = settings::price_line(&info),
                        );
                    }
                    if let Some(id) = &s.selected {
                        s.overviews.insert(id.clone(), ov.clone());
                    }
                    s.overview = Some(ov);
                    // the Play parts of the Overview; a game that can't be played has none
                    if let Some(game) = s.selected.clone() {
                        s.request(
                            move |e| e.call::<Value>("play", json!({"game": game})),
                            |s, play, _, _| s.play = play.unwrap_or(Value::Null),
                            w,
                            cx,
                        );
                    }
                },
                w,
                cx,
            ),
            Tab::Text => self.load(
                move |e| e.lines(&game),
                move |s, lines, w, cx| {
                    s.editor = Editor::new(lines, w, cx);
                    let visible = s.visible_lines(cx);
                    if let Some(editor) = &mut s.editor
                        && !visible.is_empty()
                    {
                        let pos = previous_line
                            .and_then(|uid| visible.iter().position(|i| editor.rows[*i].uid == uid))
                            .unwrap_or(0);
                        editor.select(visible[pos], w, cx);
                        editor.scroll.scroll_to_item(pos, ScrollStrategy::Center);
                        s.load_line_details(w, cx);
                    }
                },
                w,
                cx,
            ),
            Tab::Pictures => self.load(
                move |e| e.pictures(&game),
                |s, list, w, cx| {
                    s.pictures = Some(list);
                    if !s.picture_rows().is_empty() {
                        s.load_picture(0, w, cx);
                        // The sidebar shows every picture small: start making the missing thumbnails.
                        s.request_thumbs(w, cx);
                    }
                },
                w,
                cx,
            ),
        }
        cx.notify();
    }

    fn load_picture(&mut self, index: usize, w: &Window, cx: &mut Context<Self>) {
        let Some(path) = self.picture_rows().get(index).map(|row| row.path.clone()) else {
            return;
        };
        let game = self.selected.clone().unwrap();
        self.generation += 1;
        self.loading = true;
        self.picture_index = index;
        self.picture_english = false;
        self.error = None;
        self.picture = None;
        self.load(
            move |e| e.picture(&game, &path),
            |s, pic, _, cx| {
                s.picture_english = pic.english.is_some();
                s.picture = Some(cx.new(|_| BoxEditor::new(pic)));
            },
            w,
            cx,
        );
        cx.notify();
    }

    fn game(&self, id: &str) -> Option<&engine::Game> {
        self.library.as_ref()?.games.iter().find(|g| g.id == id)
    }

    fn selected_game(&self) -> Option<&engine::Game> {
        self.game(self.selected.as_ref()?)
    }
}

impl Render for Studio {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.form.is_some() || self.menu.is_some() {
            if !self.form_focus.contains_focused(w, cx) {
                self.form_focus.focus(w);
            }
        } else if self.form_focus.contains_focused(w, cx) {
            self.focus.focus(w);
        }
        session::set_where(
            cx,
            match &self.form {
                Some(form) => &form.title,
                None => self.tab.name(),
            },
        );
        let home = self.tab == Tab::Overview || self.selected.is_none();
        let width = w.viewport_size().width - px(SIDEBAR);
        let body = if home {
            div()
                .id("overview")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .p_4()
                .child(self.content(width, cx))
                .into_any_element()
        } else {
            let body = match self.tab {
                Tab::Text => self.text_page(width >= px(900.), cx),
                _ => self.picture_page(width, cx),
            };
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .p_4()
                .child(body)
                .into_any_element()
        };
        let toolbar = self.toolbar(cx);
        let page = div().flex_1().min_h_0().flex().flex_col().child(body);
        let control = self.control_bar(cx);
        div()
            .on_drop(cx.listener(|s, paths: &ExternalPaths, w, cx| {
                if let Some(path) = paths.paths().first() {
                    session::note(cx, "CLICK", "dropped a game folder");
                    s.check_add(path.clone(), w, cx);
                }
            }))
            .group("window")
            .on_mouse_down(
                MouseButton::Navigate(NavigationDirection::Back),
                cx.listener(|s, _, w, cx| s.travel(-1, w, cx)),
            )
            .on_mouse_down(
                MouseButton::Navigate(NavigationDirection::Forward),
                cx.listener(|s, _, w, cx| s.travel(1, w, cx)),
            )
            .relative()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(
                div()
                    .size_full()
                    .flex()
                    .track_focus(&self.focus)
                    .key_context("Studio")
                    .on_action(cx.listener(|s, _: &ReportProblem, w, cx| {
                        s.more_action("report", String::new(), w, cx)
                    }))
                    .on_action(
                        cx.listener(|s, _: &Save, w, cx| s.navigate(Destination::Stay, w, cx)),
                    )
                    .on_action(cx.listener(|s, _: &NextLine, w, cx| s.move_line(1, w, cx)))
                    .on_action(cx.listener(|s, _: &PreviousLine, w, cx| s.move_line(-1, w, cx)))
                    .on_action(
                        cx.listener(|s, _: &GoOverview, w, cx| s.go_tab(Tab::Overview, w, cx)),
                    )
                    .on_action(cx.listener(|s, _: &GoText, w, cx| s.go_tab(Tab::Text, w, cx)))
                    .on_action(
                        cx.listener(|s, _: &GoPictures, w, cx| s.go_tab(Tab::Pictures, w, cx)),
                    )
                    .on_action(cx.listener(|s, _: &OpenSettings, w, cx| s.settings(w, cx)))
                    .on_action(cx.listener(|s, _: &AddGame, w, cx| s.add_menu(w, cx)))
                    // like closing the window: an unsaved line is saved first
                    .on_action(
                        cx.listener(|s, _: &Quit, w, cx| s.navigate(Destination::Close, w, cx)),
                    )
                    .on_action(cx.listener(|s, _: &ShowGameMenu, w, cx| {
                        if s.selected.is_some() {
                            s.game_menu(w, cx)
                        }
                    }))
                    .on_action(cx.listener(|s, _: &ShowShortcuts, _, cx| s.shortcuts(cx)))
                    .on_action(cx.listener(|s, _: &ToggleActivity, _, cx| {
                        s.show_log = !s.show_log;
                        cx.notify()
                    }))
                    .on_action(cx.listener(|s, _: &DeleteBox, _, cx| {
                        if s.tab == Tab::Pictures
                            && !s.picture_english
                            && let Some(picture) = &s.picture
                        {
                            picture.update(cx, |editor, cx| {
                                if editor.remove_selected() {
                                    cx.notify();
                                }
                            });
                        }
                    }))
                    .on_action(cx.listener(|s, _: &FocusSearch, w, cx| {
                        let search = match s.tab {
                            Tab::Text if s.editor.is_some() => &s.text_query,
                            Tab::Pictures if s.pictures.is_some() => &s.picture_query,
                            _ => &s.search,
                        };
                        search.update(cx, |input, cx| input.focus(w, cx));
                    }))
                    .on_action(cx.listener(|s, _: &Back, w, cx| {
                        if s.tab != Tab::Overview {
                            s.go_tab(Tab::Overview, w, cx)
                        }
                    }))
                    .child(self.sidebar(cx))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .flex()
                            .flex_col()
                            .child(toolbar)
                            .child(page)
                            .children(control),
                    ),
            )
            .children(self.alert(cx).map(|alert| {
                let key = format!("alert-{}-{}", self.jobs_running.len(), self.status);
                alert.with_animation(SharedString::from(key), look::appear(), |d, t| {
                    d.opacity(t).right(px(21. - (1. - t) * 48.))
                })
            }))
            .when_some(self.form.as_ref().map(|f| f.title.clone()), |d, title| {
                d.child(self.form_view(cx).with_animation(
                    SharedString::from(format!("form-{title}")),
                    look::appear(),
                    |d, t| d.opacity(t),
                ))
            })
            .children(self.menu_view(w.viewport_size(), cx))
            .child(self.drop_hint(cx))
    }
}

impl Studio {}

#[cfg(target_os = "macos")]
use gpui::{Menu, MenuItem};

fn init(cx: &mut App) {
    gpui_component::init(cx);
    cx.bind_keys([
        KeyBinding::new("f12", ReportProblem, Some("Studio")),
        KeyBinding::new("f12", ReportProblem, Some("Form")),
        KeyBinding::new("f1", ShowShortcuts, Some("Studio")),
        KeyBinding::new("escape", Back, Some("Studio")),
        KeyBinding::new("escape", Back, Some("Form")),
        KeyBinding::new("up", PreviousLine, Some("Studio")),
        KeyBinding::new("down", NextLine, Some("Studio")),
        KeyBinding::new("secondary-f", FocusSearch, Some("Studio")),
        KeyBinding::new("delete", DeleteBox, Some("Studio")),
        KeyBinding::new("secondary-1", GoOverview, Some("Studio")),
        KeyBinding::new("secondary-2", GoText, Some("Studio")),
        KeyBinding::new("secondary-3", GoPictures, Some("Studio")),
        KeyBinding::new("secondary-,", OpenSettings, Some("Studio")),
        KeyBinding::new("secondary-alt-l", ToggleActivity, Some("Studio")),
        KeyBinding::new("backspace", DeleteBox, Some("Studio")),
        KeyBinding::new("secondary-s", Save, Some("Studio")),
        KeyBinding::new("secondary-o", AddGame, Some("Studio")),
        KeyBinding::new("alt-down", NextLine, Some("Studio")),
        KeyBinding::new("alt-up", PreviousLine, Some("Studio")),
        KeyBinding::new("secondary-enter", NextLine, Some("Studio")),
    ]);
    // a Mac app is expected to have ⌘Q and Quit in its menu; Quit saves first, as closing the window does
    #[cfg(target_os = "macos")]
    {
        cx.bind_keys([KeyBinding::new("cmd-q", Quit, Some("Studio"))]);
        cx.set_menus(vec![Menu {
            name: "GameTL Studio".into(),
            items: vec![MenuItem::action("Quit GameTL Studio", Quit)],
        }]);
    }
}

fn main() {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--check-engine")) {
        if engine::check_bundle().is_err() {
            std::process::exit(1);
        }
        return;
    }
    session::catch_crashes();
    Application::new()
        .with_assets(assets::Assets)
        .run(|cx: &mut App| {
            init(cx);
            cx.on_window_closed(|cx| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
            let bounds = Bounds::centered(None, size(px(1180.), px(760.)), cx);
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    titlebar: Some(TitlebarOptions {
                        title: Some("GameTL Studio".into()),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                |w, cx| {
                    let view = cx.new(|cx| Studio::new(w, cx));
                    cx.new(|cx| Root::new(view, w, cx))
                },
            )
            .expect("Could not open GameTL Studio");
            cx.activate(true);
        });
}
