//! The library sidebar: search, tag chips and one row per game.
use super::*;

impl Studio {
    /// The games the library list shows: the search and the status chip.
    pub(super) fn shown_games(&self, cx: &App) -> Vec<(usize, &engine::Game)> {
        let query = self.search.read(cx).value().to_lowercase();
        let Some(library) = &self.library else {
            return vec![];
        };
        library
            .games
            .iter()
            .enumerate()
            .filter(|(_, game)| {
                query.is_empty()
                    || game
                        .title
                        .as_deref()
                        .unwrap_or(&game.id)
                        .to_lowercase()
                        .contains(&query)
                    || game.engine.to_lowercase().contains(&query)
                    || game.tags.iter().any(|t| t.to_lowercase().contains(&query))
            })
            .collect()
    }

    /// The window's left column: the library, the same on every page.
    pub(super) fn sidebar(&self, cx: &mut Context<Self>) -> Div {
        div()
            .w(px(SIDEBAR))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .gap_2()
            .pt_3()
            .bg(cx.theme().sidebar)
            .border_r_1()
            .border_color(cx.theme().sidebar_border)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .px_3()
                    .child(
                        div()
                            .flex_1()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Library"),
                    )
                    .child(
                        icon_button(cx, "Filter", "tag")
                            .on_click(cx.listener(|s, _, w, cx| s.library_filter(w, cx))),
                    )
                    .child(
                        button(cx, "Add Game")
                            .on_click(cx.listener(|s, _, w, cx| s.add_menu(w, cx))),
                    ),
            )
            .child(div().px_3().child(Input::new(&self.search)))
            .children(self.tag_chips(cx))
            .child(self.game_list(cx))
    }

    /// The library's tags as chips under the search: a click shows or hides that tag's games.
    pub(super) fn tag_chips(&self, cx: &mut Context<Self>) -> Option<Div> {
        let library = self.library.as_ref()?;
        if library.known_tags.is_empty() {
            return None;
        }
        let mut chips = div().flex().flex_wrap().items_center().gap_1().px_3();
        let names = library
            .known_tags
            .iter()
            .cloned()
            .chain(std::iter::once(String::new()));
        for (i, tag) in names.enumerate() {
            let on = library.chosen_tags.contains(&tag);
            let label = if tag.is_empty() {
                "No tags".to_owned()
            } else {
                tag.clone()
            };
            chips = chips.child(
                button_with_id(cx, ("tag-chip", i), label.into())
                    .text_xs()
                    .when(on, |b| {
                        b.bg(cx.theme().primary)
                            .text_color(cx.theme().primary_foreground)
                    })
                    .on_click(cx.listener(move |s, _, w, cx| s.toggle_tag(tag.clone(), w, cx))),
            );
        }
        Some(chips)
    }

    pub(super) fn toggle_tag(&mut self, tag: String, w: &mut Window, cx: &mut Context<Self>) {
        let Some(library) = &self.library else { return };
        let mut tags = library.chosen_tags.clone();
        if let Some(at) = tags.iter().position(|t| *t == tag) {
            tags.remove(at);
        } else {
            tags.push(tag);
        }
        self.rpc(
            "set_library_view",
            json!({"tags": tags}),
            w,
            cx,
            |s, _, w, cx| s.refresh_library(None, w, cx),
        );
    }

    /// One row per game: its cover small, then its name.
    fn game_list(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let mut list = div()
            .id("library")
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap(px(2.))
            .px_2()
            .pb_2()
            .overflow_y_scroll();
        let games = self.shown_games(cx);
        if games.is_empty() {
            list = list.child(div().px_1().child(detail(
                cx,
                match &self.library {
                    None => "Opening library…",
                    Some(library) if library.total == 0 => {
                        "Your library has no games yet. Add a game, or drop its folder on this window."
                    }
                    Some(_) => "No games match.",
                },
            )));
        }
        for (index, game) in games {
            let id = game.id.clone();
            let menu_id = game.id.clone();
            let selected = self.selected.as_ref() == Some(&id);
            let name = game.title.clone().unwrap_or_else(|| game.id.clone());
            let thumb = thumb(cx, game.cover.clone(), &name, 40.);
            list = list.child(
                div()
                    .id(("game", index))
                    .debug_selector(|| format!("game {}", game.name()))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .text_sm()
                    .cursor_pointer()
                    .map(|d| {
                        if selected {
                            d.bg(cx.theme().accent)
                                .text_color(cx.theme().accent_foreground)
                        } else {
                            d.hover(|s| s.bg(cx.theme().sidebar_accent))
                        }
                    })
                    .child(thumb)
                    .child(div().flex_1().min_w_0().truncate().child(name))
                    .on_click(cx.listener(move |studio, _, w, cx| {
                        studio.navigate(Destination::Page(id.clone(), Tab::Overview), w, cx)
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |studio, _, w, cx| {
                            session::click(cx, "right-click game");
                            if studio.selected.as_ref() != Some(&menu_id) {
                                studio.navigate(
                                    Destination::Page(menu_id.clone(), Tab::Overview),
                                    w,
                                    cx,
                                );
                            }
                            if studio.selected.as_ref() == Some(&menu_id) {
                                studio.game_menu(w, cx);
                            }
                        }),
                    ),
            );
        }
        list
    }

    /// Shown only while files are dragged over the window: drop to add the game.
    pub(super) fn drop_hint(&self, cx: &App) -> Div {
        div()
            .absolute()
            .inset_0()
            .invisible()
            // Its own hover, not the root group's: a widget that blocks the mouse in front of the root made the
            // group count as not hovered, so the hint never showed. This box covers the whole window.
            // gpui gives an element a hit area only if it has a listener, so this empty one is what makes
            // `drag_over` ever match.
            .on_mouse_move(|_, _, _| {})
            .drag_over::<ExternalPaths>(|s, _, _, _| s.visible())
            .p_6()
            .flex()
            .items_center()
            .justify_center()
            .bg(cx.theme().overlay)
            .child(
                div()
                    .w_full()
                    .h_full()
                    .rounded_xl()
                    .border_2()
                    .border_dashed()
                    .border_color(cx.theme().ring)
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .child(
                        div()
                            .text_xl()
                            .font_weight(FontWeight::BOLD)
                            .child("Drop to add this game"),
                    )
                    .child(detail(cx, "A game folder, or the game's program file.")),
            )
    }
}
