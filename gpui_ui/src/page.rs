//! The open game's page: the toolbar above it, and what the Overview shows.
use super::*;
use crate::workflows::section;

impl Studio {
    /// Above every page: the game's name, its pages, Game menu, Activity and Settings.
    pub(super) fn toolbar(&self, cx: &mut Context<Self>) -> Div {
        // the Overview has the name large in its card
        let title = self
            .selected_game()
            .filter(|_| self.tab != Tab::Overview)
            .map(|g| g.name().to_owned())
            .unwrap_or_default();
        div()
            .flex_none()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .px_4()
            .py_2()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                div()
                    .flex_1()
                    .min_w(px(80.))
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
            .children(self.scan_chip(cx))
            .when(self.selected.is_some(), |d| {
                d.child(self.page_tabs(cx)).child(
                    button(cx, "Game Menu").on_click(cx.listener(|s, _, w, cx| s.game_menu(w, cx))),
                )
            })
            .child(
                icon_button(cx, "Activity", "activity").on_click(cx.listener(|s, _, _, cx| {
                    s.show_log = !s.show_log;
                    cx.notify();
                })),
            )
            .child(
                icon_button(cx, "Settings", "settings")
                    .on_click(cx.listener(|s, _, w, cx| s.settings(w, cx))),
            )
    }

    /// Overview / Text / Pictures / Play as a segmented control.
    pub(super) fn page_tabs(&self, cx: &mut Context<Self>) -> Div {
        let mut tabs = segments(cx);
        if let Some(id) = &self.selected {
            for tab in [Tab::Overview, Tab::Text, Tab::Pictures] {
                let game = id.clone();
                tabs = tabs.child(
                    segment(cx, tab.name(), tab.name(), self.tab == tab).on_click(cx.listener(
                        move |s, _, w, cx| s.navigate(Destination::Page(game.clone(), tab), w, cx),
                    )),
                );
            }
        }
        tabs
    }

    /// The home screen's hub, each thing once: a top card with the cover, name, progress and next step; under it the
    /// Text and Pictures tiles and what needs attention, with the play cards beside them in a wide window.
    /// The other steps are in the Game menu.
    pub(super) fn content(&self, width: Pixels, cx: &mut Context<Self>) -> Div {
        let wide = width >= px(700.);
        let body = div().flex().flex_col().gap_4();
        if let Some(error) = &self.error {
            return body.text_color(cx.theme().danger).child(error.clone());
        }
        let Some(overview) = &self.overview else {
            let status = match &self.library {
                None => "Opening library…",
                Some(library) if library.total == 0 => "Your library has no games yet.",
                Some(library) if library.games.is_empty() => {
                    "No games match your saved tag filter."
                }
                Some(_) => "Loading overview…",
            };
            return body.child(status);
        };
        let progress = &overview.progress;
        // a built copy with nothing translated is not "ready to play" in English
        let in_english = progress.translated > 0 || progress.selected == 0;
        let status = if overview.ready && in_english {
            Some("Ready to play")
        } else if overview.errors.unwrap_or(0) > 0 {
            Some("Needs fixes")
        } else if overview.jobs.unwrap_or(0) > 0 {
            Some("Batch running")
        } else {
            None
        };
        let share =
            progress.translated.min(progress.selected) as f32 / progress.selected.max(1) as f32;

        // a task working on this game: its progress stands where the translated share and the next step are
        let running = self
            .jobs_running
            .iter()
            .find(|j| j.game.is_some() && j.game == self.selected);

        // The hero: title, labels, progress and the next step.
        let mut actions = div().flex().flex_wrap().items_center().gap_2();
        if let Some(job) = running {
            let game = job.game.clone();
            let waiting = self.queue.len();
            actions = actions
                .child(
                    button_with_id(cx, "cancel-job", "Cancel Task".into()).on_click(cx.listener(
                        move |s, _, w, cx| {
                            // a library task runs alone: cancelling it leaves the waiting jobs in line
                            let kept = game.is_none().then(|| std::mem::take(&mut s.queue));
                            s.cancel_task(game.clone(), w, cx);
                            s.queue.extend(kept.into_iter().flatten());
                        },
                    )),
                )
                .when(waiting > 0, |d| {
                    d.child(detail(cx, format!("{waiting} more waiting")))
                });
        }
        // Play Game leads as the one filled button; the next step (Translate…) is small and optional
        if running.is_none() && !self.play.is_null() {
            actions = actions.child(
                self.action_button("Play Game", "play", cx)
                    .px_6()
                    .py_2()
                    .text_base(),
            );
        }
        if running.is_none()
            && overview.supported
            && !overview.next.key.is_empty()
            && !matches!(overview.next.key.as_str(), "play" | "playpage")
        {
            actions = actions.child(div().id("next-step").child(if self.play.is_null() {
                self.action_button(&overview.next.label, &overview.next.key, cx)
                    .px_6()
                    .py_2()
                    .text_base()
                    .into_any_element()
            } else {
                self.quiet_action_button(&overview.next.label, &overview.next.key, cx)
                    .px_3()
                    .py_1()
                    .text_sm()
                    .into_any_element()
            }));
        }
        // the price belongs with Translate, not next to Play
        let price = self
            .price
            .clone()
            .filter(|_| running.is_none() && overview.next.key == "translate");
        let tags = self
            .selected_game()
            .map(|g| g.tags.clone())
            .unwrap_or_default();
        let cover = self.selected_game().and_then(|g| g.cover.clone());
        let info = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .text_2xl()
                    .font_weight(FontWeight::BOLD)
                    .line_clamp(2)
                    .child(overview.title.clone()),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .when(!overview.engine.is_empty(), |d| {
                        d.child(pill(cx, overview.engine.clone()))
                    })
                    .when(!overview.languages.source.is_empty(), |d| {
                        d.child(pill(
                            cx,
                            format!(
                                "{} → {}",
                                overview.languages.source, overview.languages.target
                            ),
                        ))
                    })
                    .when_some(self.playing_state(), |d, state| d.child(pill(cx, state)))
                    .when_some(status, |d, status| {
                        d.child(if status == "Ready to play" {
                            pill_icon(cx, "check", status)
                        } else {
                            pill(cx, status)
                        })
                    })
                    .children(tags.into_iter().map(|t| pill(cx, t))),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(progress_bar(
                        cx,
                        running.map_or(share, |j| j.share),
                        cx.theme().primary,
                    ))
                    .child(detail(
                        cx,
                        match running {
                            Some(job) if job.progress.is_empty() => format!("{}…", job.label),
                            Some(job) => format!(
                                "{} · {}% · {}",
                                job.label,
                                (job.share * 100.).floor(),
                                job.progress
                            ),
                            None => format!(
                                "{}% · {} of {} lines in {}",
                                (share * 100.).floor(),
                                count(progress.translated),
                                count(progress.selected),
                                overview.languages.target
                            ),
                        },
                    )),
            )
            .child(actions);
        let side = if wide { 176. } else { 96. };
        let hero = card(cx)
            .flex()
            .items_start()
            .gap_4()
            .child(thumb(cx, cover, &overview.title, side).text_3xl())
            .child(info);

        let pictures = &overview.pictures;
        let tiles = [
            (
                "Text",
                match progress.units {
                    1 => "1 line found".into(),
                    n => format!("{} lines found", count(n)),
                },
                Some("textpage"),
            ),
            (
                "Pictures",
                if !pictures.supported {
                    "Not for this game".into()
                } else if pictures.likely > 0 {
                    format!("{} may have text", count(pictures.likely))
                } else if pictures.to_check > 0 {
                    format!("{} to check", count(pictures.to_check))
                } else {
                    format!("{} pictures", count(pictures.total))
                },
                pictures.supported.then_some("images"),
            ),
        ];
        let mut main = div().min_w_0().flex().flex_col().gap_4().child(
            div()
                .grid()
                .grid_cols(if wide { 2 } else { 1 })
                .gap_4()
                .children(tiles.map(|(name, line, key)| self.tile(name, line, key, cx))),
        );

        // The Playtest card is gone (user decision 2026-11-25): skip its reminder. The Pictures tile already says
        // how many pictures may have text.
        let attention: Vec<_> = overview
            .attention
            .iter()
            .filter(|a| a.key != "playpage" && a.key != "images")
            .collect();
        if !attention.is_empty() {
            let mut list = section(cx, "Needs Your Attention");
            for item in attention {
                list = list.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_3()
                                .child(icon("info").size(px(16.)).text_color(cx.theme().warning))
                                .child(div().flex_1().min_w_0().child(item.text.clone())),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap_2()
                                .when(!item.key.is_empty(), |d| {
                                    d.child(self.quiet_action_button(&item.label, &item.key, cx))
                                })
                                // the unsure lines in one go, instead of one by one on the Text page
                                .when(item.key == "review", |d| {
                                    d.child(self.quiet_action_button(
                                        "Leave All Untranslated",
                                        "unsure_keep",
                                        cx,
                                    ))
                                    .child(
                                        self.quiet_action_button(
                                            "Translate All",
                                            "unsure_translate",
                                            cx,
                                        ),
                                    )
                                }),
                        ),
                );
            }
            main = main.child(list);
        }
        // Play comes first, translating is the optional group below it (user report 2026-12-09)
        let muted = cx.theme().muted_foreground;
        let group = |name: &'static str, inner: Div| {
            div()
                .flex()
                .flex_col()
                .gap_3()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(muted)
                        .child(name),
                )
                .child(inner)
        };
        let play = self.play_cards(wide, cx);
        body.child(hero)
            .children(play.map(|play| group("Play", play)))
            .child(group(
                "Translate",
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .children(price.map(|p| detail(cx, p)))
                    .child(main),
            ))
    }
}
