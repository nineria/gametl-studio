//! The Pictures page's views: the text-finding card, the sidebar and the browser.
use super::*;
use crate::forms::string;

impl Studio {
    /// The text finder's progress with Pause / Resume (Pause keeps what was found; Resume carries on).
    pub(super) fn scan_card(&self, cx: &mut Context<Self>) -> Option<Div> {
        let scan = &self.pictures.as_ref()?.scan;
        let state = string(&scan["state"]);
        let (done, total) = (
            scan["done"].as_u64().unwrap_or(0),
            scan["total"].as_u64().unwrap_or(0),
        );
        let share = if total > 0 {
            done as f32 / total as f32
        } else {
            0.
        };
        let (title, line) = match state {
            "running" => (
                "Finding text in pictures",
                format!(
                    "{done} of {total}{}",
                    match string(&scan["left"]) {
                        "" => String::new(),
                        left => format!(" · {left}"),
                    }
                ),
            ),
            "stopped" => ("Text search paused", format!("{done} of {total} searched")),
            "done" => (
                "Text search finished",
                format!(
                    "{total} picture{} searched",
                    if total == 1 { "" } else { "s" }
                ),
            ),
            _ => (
                "Text search",
                "Finds the text in every picture, on this computer.".to_owned(),
            ),
        };
        let running = state == "running";
        Some(
            crate::card(cx)
                .p_3()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            crate::icon("scan-text")
                                .size(px(16.))
                                .text_color(if running {
                                    cx.theme().success
                                } else {
                                    cx.theme().muted_foreground
                                }),
                        )
                        .child(
                            div()
                                .flex_1()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(title),
                        )
                        .map(|d| match state {
                            "running" => {
                                d.child(crate::icon_text_button(cx, "Pause", "pause").on_click(
                                    cx.listener(|s, _, w, cx| s.picture_action("stopscan", w, cx)),
                                ))
                            }
                            "done" => d,
                            "stopped" => {
                                d.child(crate::icon_text_button(cx, "Resume", "play").on_click(
                                    cx.listener(|s, _, w, cx| s.picture_action("scan", w, cx)),
                                ))
                            }
                            _ => d.child(crate::icon_text_button(cx, "Start", "play").on_click(
                                cx.listener(|s, _, w, cx| s.picture_action("scan", w, cx)),
                            )),
                        }),
                )
                .when(total > 0, |d| {
                    let fill = if running {
                        cx.theme().success
                    } else {
                        cx.theme().muted_foreground
                    };
                    d.child(crate::progress_bar(cx, share, fill))
                })
                .child(detail(cx, line)),
        )
    }

    /// The Pictures sidebar: text search, search box and filters, then every matching picture (drawn as it
    /// scrolls, so thousands stay quick) with a tick to choose it; the chosen ones get actions at the bottom.
    pub(super) fn picture_sidebar(&self, cx: &mut Context<Self>) -> Div {
        let indices = std::rc::Rc::new(self.visible_pictures(cx));
        let count = indices.len();
        let rows = uniform_list(
            "picture-sidebar",
            count,
            cx.processor(move |s, range: std::ops::Range<usize>, _, cx| {
                range
                    .map(|n| {
                        let i = indices[n];
                        let pic = &s.picture_rows()[i];
                        let open = i == s.picture_index;
                        let picked = s.picture_picks.contains(&i);
                        let name = pic.path.rsplit('/').next().unwrap_or(&pic.path).to_owned();
                        let tone = crate::boxes::status_tone(&pic.status, cx);
                        div()
                            .id(("side-picture", i))
                            .debug_selector(move || format!("sidebar picture {i}"))
                            .w_full()
                            .h(px(60.))
                            .px_2()
                            .rounded_md()
                            .flex()
                            .items_center()
                            .gap_2()
                            .cursor_pointer()
                            .hover(|d| d.bg(cx.theme().list_hover))
                            .when(picked, |d| d.bg(cx.theme().secondary_active))
                            .when(open, |d| {
                                d.bg(cx.theme().accent)
                                    .text_color(cx.theme().accent_foreground)
                            })
                            .child(
                                div()
                                    .id(("side-pick", i))
                                    .size(px(20.))
                                    .flex_none()
                                    .rounded_full()
                                    .border_1()
                                    .border_color(cx.theme().muted_foreground)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .when(picked, |d| {
                                        d.bg(cx.theme().accent).child(
                                            crate::icon("check")
                                                .size(px(12.))
                                                .text_color(cx.theme().accent_foreground),
                                        )
                                    })
                                    .on_click(cx.listener(move |s, e: &ClickEvent, _, cx| {
                                        cx.stop_propagation();
                                        s.select_picture(i, e.modifiers(), true, cx);
                                    })),
                            )
                            .child(
                                div()
                                    .w(px(64.))
                                    .h(px(44.))
                                    .flex_none()
                                    .relative()
                                    .rounded_md()
                                    .bg(crate::look::stage())
                                    .when_some(pic.thumbnail.clone(), |d, path| {
                                        d.child(
                                            img(path)
                                                .absolute()
                                                .inset_0()
                                                .size_full()
                                                .object_fit(ObjectFit::Contain),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .child(div().text_sm().child(name))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_1()
                                            .text_xs()
                                            .child(div().size(px(7.)).rounded_full().bg(tone))
                                            .child(crate::boxes::picture_status(pic)),
                                    ),
                            )
                            .on_click(cx.listener(move |s, e: &ClickEvent, w, cx| {
                                if !s.select_picture(i, e.modifiers(), false, cx) {
                                    s.load_picture(i, w, cx);
                                }
                            }))
                            .on_mouse_down(
                                MouseButton::Right,
                                cx.listener(move |s, _, w, cx| {
                                    cx.stop_propagation();
                                    s.picture_context_menu(i, w, cx);
                                }),
                            )
                    })
                    .collect()
            }),
        )
        .flex_1()
        .min_h_0();
        let tabs = self.picture_filter_tabs("side", true, cx);
        let picks = self.picture_picks.len();
        crate::card(cx)
            .w(px(360.))
            .flex_none()
            .h_full()
            .p_3()
            .flex()
            .flex_col()
            .gap_3()
            .children(self.scan_card(cx))
            .child(Input::new(&self.picture_query))
            .child(div().flex().flex_wrap().gap_2().children(tabs))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().child(detail(
                        cx,
                        format!("{count} picture{}", if count == 1 { "" } else { "s" }),
                    )))
                    .child(
                        crate::button_with_id(cx, "side-select-all", "Choose All".into())
                            .on_click(cx.listener(|s, _, _, cx| s.pick_visible(cx))),
                    ),
            )
            .child(rows)
            .when(picks > 0, |d| {
                d.child(
                    div()
                        .pt_2()
                        .border_t_1()
                        .border_color(cx.theme().border)
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(div().flex_1().text_sm().child(format!("{picks} chosen")))
                        .child(
                            crate::button_with_id(cx, "side-clear", "Clear".into())
                                .on_click(cx.listener(|s, _, _, cx| s.clear_picks(cx))),
                        )
                        .child(
                            crate::primary_button(cx, "Edit Chosen")
                                .on_click(cx.listener(|s, _, _, cx| s.batch_picture_tools(cx))),
                        ),
                )
            })
    }

    /// Every matching picture as a grid of thumbnail cards (only the rows on screen are drawn).
    pub(super) fn picture_browser(&self, width: Pixels, cx: &mut Context<Self>) -> Div {
        let indices = std::rc::Rc::new(self.visible_pictures(cx));
        let count = indices.len();
        let columns = (((width - px(48.)) / px(200.)).floor() as usize).max(2);
        let grid = uniform_list(
            "picture-browser",
            count.div_ceil(columns),
            cx.processor(move |s, range: std::ops::Range<usize>, _, cx| {
                range
                    .map(|r| {
                        let mut row = div().h(px(196.)).w_full().flex().gap_3().pb_3();
                        for n in r * columns..(r * columns + columns) {
                            let Some(&i) = indices.get(n) else {
                                row = row.child(div().flex_1());
                                continue;
                            };
                            let pic = &s.picture_rows()[i];
                            let status = crate::boxes::picture_status(pic);
                            let badge = match pic.boxes {
                                Some(n) if n > 0 && pic.status == "unreviewed" => {
                                    format!("{status} · {n} boxes")
                                }
                                _ => status.to_owned(),
                            };
                            let picked = s.picture_picks.contains(&i);
                            let open = i == s.picture_index;
                            let name = pic.path.rsplit('/').next().unwrap_or(&pic.path).to_owned();
                            row = row.child(
                                div()
                                    .id(("picture-tile", i))
                                    .debug_selector(move || format!("picture tile {i}"))
                                    .relative()
                                    .flex_1()
                                    .min_w_0()
                                    .p_2()
                                    .rounded_xl()
                                    .bg(cx.theme().muted)
                                    .border_2()
                                    .border_color(if open {
                                        cx.theme().ring
                                    } else if picked {
                                        cx.theme().accent
                                    } else {
                                        cx.theme().border
                                    })
                                    .cursor_pointer()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(
                                        div()
                                            .relative()
                                            .h(px(112.))
                                            .rounded_md()
                                            .bg(crate::look::stage())
                                            .when_some(pic.thumbnail.clone(), |d, path| {
                                                d.child(
                                                    img(path)
                                                        .absolute()
                                                        .inset_0()
                                                        .size_full()
                                                        .object_fit(ObjectFit::Contain),
                                                )
                                            }),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(FontWeight::MEDIUM)
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .child(name),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(cx.theme().muted_foreground)
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .child(badge),
                                    )
                                    .child(
                                        div()
                                            .id(("pick", i))
                                            .absolute()
                                            .top_3()
                                            .left_3()
                                            .size(px(24.))
                                            .rounded_full()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .text_xs()
                                            .border_1()
                                            .border_color(cx.theme().ring)
                                            .map(|d| {
                                                if picked {
                                                    d.bg(cx.theme().accent)
                                                        .text_color(cx.theme().accent_foreground)
                                                        .child(
                                                            crate::icon("check")
                                                                .size(px(14.))
                                                                .text_color(
                                                                    cx.theme().accent_foreground,
                                                                ),
                                                        )
                                                } else {
                                                    d.bg(crate::look::glass(cx))
                                                }
                                            })
                                            .on_click(cx.listener(
                                                move |s, e: &ClickEvent, _, cx| {
                                                    cx.stop_propagation();
                                                    s.select_picture(i, e.modifiers(), true, cx);
                                                },
                                            )),
                                    )
                                    .on_click(cx.listener(move |s, e: &ClickEvent, w, cx| {
                                        if !s.select_picture(i, e.modifiers(), false, cx) {
                                            s.browse_pictures = false;
                                            s.load_picture(i, w, cx);
                                        }
                                    }))
                                    .on_mouse_down(
                                        MouseButton::Right,
                                        cx.listener(move |s, _, w, cx| {
                                            cx.stop_propagation();
                                            s.picture_context_menu(i, w, cx);
                                        }),
                                    ),
                            );
                        }
                        row
                    })
                    .collect()
            }),
        )
        .flex_1()
        .min_h_0();
        let tabs = self.picture_filter_tabs("picture", false, cx);
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .gap_3()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(
                        crate::icon_text_button(cx, "Back to Picture", "chevron-left").on_click(
                            cx.listener(|s, _, _, cx| {
                                s.browse_pictures = false;
                                cx.notify()
                            }),
                        ),
                    )
                    .child(div().w(px(260.)).child(Input::new(&self.picture_query)))
                    .children(tabs)
                    .child(div().flex_1())
                    .child(
                        crate::icon_text_button(cx, "Translate With External AI…", "wand-sparkles")
                            .on_click(cx.listener(|s, _, w, cx| s.picture_action("agent", w, cx))),
                    )
                    .child(
                        button(cx, "Select Matching")
                            .on_click(cx.listener(|s, _, _, cx| s.pick_visible(cx))),
                    )
                    .when(!self.picture_picks.is_empty(), |d| {
                        d.child(
                            button(cx, "Clear Selection")
                                .on_click(cx.listener(|s, _, _, cx| s.clear_picks(cx))),
                        )
                        .child(
                            crate::primary_button(cx, "Edit Selection")
                                .on_click(cx.listener(|s, _, _, cx| s.batch_picture_tools(cx))),
                        )
                    })
                    .when(self.picture_picks.is_empty(), |d| {
                        d.child(self.next_to_check_button(cx))
                    }),
            )
            .child(detail(
                cx,
                format!(
                    "{count} picture{} · {} chosen",
                    if count == 1 { "" } else { "s" },
                    self.picture_picks.len()
                ),
            ))
            .child(grid)
    }

    /// The picture filters as underlined tabs (the sidebar's small, the browser's normal size).
    pub(super) fn picture_filter_tabs(
        &self,
        prefix: &str,
        small: bool,
        cx: &mut Context<Self>,
    ) -> [Stateful<Div>; 5] {
        ["All", "To check", "Has text", "No text found", "Reviewed"].map(|label| {
            let id = SharedString::from(format!("{prefix}-filter-{label}"));
            crate::underline_tab(cx, id, label, self.picture_filter == label, small).on_click(
                cx.listener(move |s, _, _, cx| {
                    crate::session::click(cx, label);
                    s.picture_filter = label.into();
                    s.clear_picks(cx)
                }),
            )
        })
    }

    /// Modified clicks select without opening the picture or leaving the browser.
    pub(super) fn select_picture(
        &mut self,
        i: usize,
        modifiers: Modifiers,
        toggle: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let selecting = toggle || modifiers.shift || modifiers.control || modifiers.platform;
        if modifiers.shift {
            let visible = self.visible_pictures(cx);
            if let Some(end) = visible.iter().position(|&row| row == i) {
                let anchor = self.picture_anchor.unwrap_or(self.picture_index);
                let start = visible.iter().position(|&row| row == anchor).unwrap_or(end);
                self.picture_picks
                    .extend(&visible[start.min(end)..=start.max(end)]);
                self.picture_anchor = Some(visible[start]);
            }
        } else {
            if selecting {
                if !self.picture_picks.insert(i) {
                    self.picture_picks.remove(&i);
                }
            } else {
                self.picture_picks.clear();
            }
            self.picture_anchor = Some(i);
        }
        crate::session::click(
            cx,
            if selecting {
                "choose picture"
            } else {
                "open picture"
            },
        );
        cx.notify();
        selecting
    }

    /// Choose every picture the filter shows.
    pub(super) fn pick_visible(&mut self, cx: &mut Context<Self>) {
        let visible = self.visible_pictures(cx);
        self.picture_anchor = visible.first().copied();
        self.picture_picks = visible.into_iter().collect();
        cx.notify()
    }

    pub(super) fn clear_picks(&mut self, cx: &mut Context<Self>) {
        self.picture_picks.clear();
        self.picture_anchor = None;
        cx.notify()
    }
}
