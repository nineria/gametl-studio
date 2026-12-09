use super::{Destination, Studio, button, detail, session};
use crate::engine::{Line, Lines};
use gpui::prelude::*;
use gpui::*;
use gpui_component::ActiveTheme;
use gpui_component::input::{Input, InputState};
use serde_json::{Value, json};

pub(super) const WRONG_LINE_COUNT: &str = "Wrong number of lines";

pub(super) struct Editor {
    pub rows: Vec<Line>,
    pub index: usize,
    pub input: Entity<InputState>,
    target: String,
    pub(super) scroll: UniformListScrollHandle,
    /// The open line's `line` answer (kind, notes, group, issues), with the row it belongs to.
    pub details: Option<(usize, Value)>,
    /// "Apply to all N lines like this" for Keep Original / Translate It.
    pub whole_group: bool,
}

impl Editor {
    pub fn line_counts(&self, cx: &App) -> Option<(usize, usize)> {
        let row = &self.rows[self.index];
        (row.line_count_issue == Some(true)).then(|| {
            let count = |text: &str| text.split('\n').count();
            (count(&self.input.read(cx).value()), count(&row.source))
        })
    }

    pub fn new(lines: Lines, w: &mut Window, cx: &mut Context<Studio>) -> Option<Self> {
        let first = lines.rows.first()?;
        let input = field(&first.translation, w, cx);
        Some(Self {
            rows: lines.rows,
            index: 0,
            input,
            target: lines.target_language,
            scroll: UniformListScrollHandle::new(),
            details: None,
            whole_group: false,
        })
    }
    pub fn details(&self) -> Option<&Value> {
        self.details
            .as_ref()
            .filter(|(i, _)| *i == self.index)
            .map(|(_, d)| d)
    }
    pub fn changed(&self, cx: &App) -> Option<(String, String)> {
        let row = &self.rows[self.index];
        let value = self.input.read(cx).value();
        (value.as_ref() != row.translation).then(|| (row.uid.clone(), value.to_string()))
    }
    pub fn reset_input(&mut self, w: &mut Window, cx: &mut Context<Studio>) {
        // A new field gives each line its own undo history and IME composition.
        self.input = field(&self.rows[self.index].translation, w, cx);
    }
    pub fn select(&mut self, index: usize, w: &mut Window, cx: &mut Context<Studio>) {
        if index == self.index || index >= self.rows.len() {
            return;
        }
        self.index = index;
        self.whole_group = false;
        self.reset_input(w, cx);
    }
}

fn field(text: &str, w: &mut Window, cx: &mut App) -> Entity<InputState> {
    let input = cx.new(|cx| {
        InputState::new(w, cx)
            .multi_line(true)
            .rows(3)
            .default_value(text.to_owned())
    });
    input.update(cx, |input, cx| input.focus(w, cx));
    input
}

impl Studio {
    /// Reads the open line's details: its problems, whether it is shown to the player, its group.
    pub(super) fn load_line_details(&self, w: &Window, cx: &mut Context<Self>) {
        let Some(editor) = &self.editor else { return };
        let index = editor.index;
        if editor.details().is_some() {
            return;
        }
        let uid = editor.rows[index].uid.clone();
        self.rpc(
            "line",
            json!({"game": self.selected, "uid": uid}),
            w,
            cx,
            move |s, details, _, _| {
                // The page generation guards the row list. A newer save supersedes this read.
                if let Some(editor) = &mut s.editor
                    && editor.rows.get(index).is_some_and(|r| r.uid == uid)
                {
                    let row = &mut editor.rows[index];
                    if row.issue.is_some() {
                        row.line_count_issue.get_or_insert_with(|| {
                            details["issues"].as_array().is_some_and(|issues| {
                                issues
                                    .iter()
                                    .any(|issue| issue["title"] == WRONG_LINE_COUNT)
                            })
                        });
                    }
                    if editor.details.as_ref().is_none_or(|(i, _)| *i != index) {
                        editor.details = Some((index, details));
                    }
                }
            },
        )
    }

    /// Keep Original / Translate It for the open line (or its whole group), like Flutter's `_decide`.
    pub(super) fn decide_line(&mut self, translate: bool, w: &mut Window, cx: &mut Context<Self>) {
        let (Some(game), Some(editor)) = (self.selected.clone(), &self.editor) else {
            return;
        };
        let mut params = json!({
            "game": game,
            "uids": [editor.rows[editor.index].uid],
            "translate": translate,
        });
        if editor.whole_group
            && let Some(group) = editor
                .details()
                .and_then(|d| d["group"].as_str())
                .filter(|g| !g.is_empty())
        {
            params["group"] = json!(group);
        }
        self.rpc("decide", params, w, cx, move |s, _, w, cx| {
            s.message(
                if translate {
                    "It will be translated the next time you press Translate."
                } else {
                    "Kept the original. It no longer counts as left to translate."
                },
                cx,
            );
            s.refresh_view(w, cx);
        })
    }

    /// Right-click on a line: the actions for it, or for every chosen line.
    pub(super) fn line_menu(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        use crate::menus::item;
        let n = self.marked.len().max(1);
        let lines = if n == 1 {
            "1 line".to_owned()
        } else {
            format!("{n} lines")
        };
        self.open_menu(
            "Line Menu",
            vec![
                item(
                    "square",
                    format!("Leave Untranslated ({lines})"),
                    |s, w, cx| s.review_action("keep", w, cx),
                ),
                item("languages", format!("Translate ({lines})"), |s, w, cx| {
                    s.review_action("select", w, cx)
                }),
                None,
                item(
                    "rotate-ccw",
                    "Show Change History of This Line",
                    |s, w, cx| s.review_action("history", w, cx),
                ),
            ],
            w,
            cx,
        )
    }

    /// What the check found on the open line and how to fix it (Flutter's issue card).
    fn issue_cards(&self, cx: &App) -> Vec<Div> {
        let Some(details) = self.editor.as_ref().and_then(Editor::details) else {
            return vec![];
        };
        details["issues"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|issue| {
                let tone = if issue["severity"] == "error" {
                    cx.theme().danger
                } else {
                    cx.theme().warning
                };
                let text = |key: &str| issue[key].as_str().unwrap_or_default().to_owned();
                div()
                    .debug_selector(|| "issue card".into())
                    .p_3()
                    .rounded_md()
                    .border_1()
                    .border_color(tone)
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(tone)
                            .child(format!("What's wrong: {}", text("title"))),
                    )
                    .when(!text("detail").is_empty(), |d| d.child(text("detail")))
                    .when(!text("fix").is_empty(), |d| {
                        d.child(div().font_weight(FontWeight::SEMIBOLD).child("How to fix"))
                            .child(text("fix"))
                    })
            })
            .collect()
    }

    /// "Shown to the player?" for a line that needs a decision.
    fn decision(&self, cx: &mut Context<Self>) -> Option<Div> {
        let editor = self.editor.as_ref()?;
        if editor.rows[editor.index].state != "decide" {
            return None;
        }
        let details = editor.details();
        let notes = details
            .and_then(|d| d["notes"].as_str())
            .filter(|n| !n.is_empty())
            .unwrap_or("GameTL could not tell whether this text appears on screen.")
            .to_owned();
        let group_size = details.and_then(|d| d["group_size"].as_u64()).unwrap_or(0);
        Some(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .pt_2()
                .border_t_1()
                .border_color(cx.theme().border)
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Shown to the player?"),
                )
                .child(detail(cx, notes))
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(
                            button(cx, "Leave Untranslated")
                                .on_click(cx.listener(|s, _, w, cx| s.decide_line(false, w, cx))),
                        )
                        .child(
                            button(cx, "Translate It")
                                .bg(cx.theme().secondary_active)
                                .on_click(cx.listener(|s, _, w, cx| s.decide_line(true, w, cx))),
                        ),
                )
                .when(group_size > 1, |d| {
                    let on = editor.whole_group;
                    d.child(
                        div()
                            .id("whole-group")
                            .debug_selector(|| "whole group".into())
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                crate::icon(if on { "square-check" } else { "square" })
                                    .text_color(cx.theme().foreground),
                            )
                            .child(format!("Apply to all {group_size} lines like this"))
                            .on_click(cx.listener(|s, _, _, cx| {
                                session::click(cx, "Apply to all lines like this");
                                if let Some(e) = &mut s.editor {
                                    e.whole_group = !e.whole_group;
                                }
                                cx.notify();
                            })),
                    )
                }),
        )
    }

    pub(super) fn clear_translation(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = &self.editor else { return };
        let row = &editor.rows[editor.index];
        if self.saving || row.translation.is_empty() {
            return;
        }
        let input = editor.input.clone();
        let uid = row.uid.clone();
        self.form(
            "Clear This Translation?",
            "The game will show the original text for this line.",
            vec![],
            "Clear",
            move |s, _, w, cx| {
                if !s.saving && s.editor.as_ref().is_some_and(|e| e.input == input) {
                    s.save_edit(uid, String::new(), Destination::Stay, w, cx);
                }
            },
            cx,
        )
    }

    pub(super) fn visible_lines(&self, cx: &App) -> Vec<usize> {
        let Some(e) = &self.editor else { return vec![] };
        let q = self.text_query.read(cx).value().trim().to_lowercase();
        e.rows
            .iter()
            .enumerate()
            .filter(|(_, r)| {
                (match self.text_filter.as_str() {
                    "Needs a decision" => r.state == "decide",
                    "Untranslated" => r.state == "todo",
                    "My edits" => r.state == "mine",
                    "Left untranslated" => r.state == "kept",
                    "Translated" => matches!(r.state.as_str(), "done" | "mine"),
                    "Errors" => r.issue.as_deref() == Some("error"),
                    "Warnings" => r.issue.as_deref() == Some("warning"),
                    _ => true,
                }) && (q.is_empty()
                    || [&r.source, &r.translation, &r.uid]
                        .iter()
                        .any(|s| s.to_lowercase().contains(&q)))
            })
            .map(|(i, _)| i)
            .collect()
    }
    fn filter_text(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.navigate(
            Destination::Action(Box::new(|s, _, cx| {
                let opts = [
                    "All",
                    "Needs a decision",
                    "Untranslated",
                    "Translated",
                    "My edits",
                    "Left untranslated",
                    "Errors",
                    "Warnings",
                ]
                .into_iter()
                .map(|v| (serde_json::json!(v), v.to_owned()))
                .collect();
                s.form(
                    "Filter lines",
                    "",
                    vec![crate::forms::Field::choice(
                        "filter",
                        "Show",
                        serde_json::json!(s.text_filter),
                        opts,
                    )],
                    "Apply",
                    |s, p, w, cx| {
                        let name = crate::forms::string(&p["filter"]).to_owned();
                        s.set_text_filter(&name, w, cx)
                    },
                    cx,
                )
            })),
            w,
            cx,
        );
    }
    pub(super) fn move_line(&mut self, delta: isize, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(editor) = &self.editor {
            let visible = self.visible_lines(cx);
            if visible.is_empty() {
                return;
            }
            let next = visible[visible
                .iter()
                .position(|i| *i == editor.index)
                .map_or(0, |n| n.saturating_add_signed(delta).min(visible.len() - 1))];
            // Arrow keys in the list stay in the list; Alt+arrows and Ctrl+Enter stay in the box.
            self.list_focus = self.focus.is_focused(w);
            self.navigate(Destination::Row(next), w, cx);
        }
    }

    /// The Text page: the lines in a glass card, the open line's editor in another (side by side when wide).
    pub(super) fn text_page(&self, wide: bool, cx: &mut Context<Self>) -> Div {
        let body = div().flex().flex_col().flex_1().min_h_0().gap_3();
        let Some(editor) = &self.editor else {
            return body.child(self.error.clone().unwrap_or_else(|| {
                if self.loading {
                    "Loading lines…"
                } else {
                    "No text lines in this project."
                }
                .into()
            }));
        };
        let visible = std::rc::Rc::new(self.visible_lines(cx));
        let shown = visible.len();
        let show_editor = visible.contains(&editor.index);
        let rows = uniform_list(
            "lines",
            visible.len(),
            cx.processor(move |s, range: std::ops::Range<usize>, _, cx| {
                let editor = s.editor.as_ref().unwrap();
                range
                    .map(|n| {
                        let i = visible[n];
                        let row = &editor.rows[i];
                        let open = i == editor.index;
                        let dot = if row.issue.as_deref() == Some("error") {
                            cx.theme().danger
                        } else {
                            match row.state.as_str() {
                                "done" => cx.theme().success,
                                "mine" => cx.theme().link,
                                "decide" => cx.theme().warning,
                                _ => cx.theme().border,
                            }
                        };
                        let first = |text: &str| text.lines().next().unwrap_or_default().to_owned();
                        div()
                            .id(("line", i))
                            .debug_selector(move || format!("line {}", i + 1))
                            .w_full()
                            .h(px(52.))
                            .mx_1()
                            .px_3()
                            .rounded_md()
                            .flex()
                            .items_center()
                            .gap_3()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .cursor_pointer()
                            .hover(|d| d.bg(cx.theme().list_hover))
                            .when(s.marked.contains(&i), |d| d.bg(cx.theme().secondary_active))
                            .when(open, |d| {
                                d.bg(cx.theme().accent)
                                    .text_color(cx.theme().accent_foreground)
                            })
                            .child(div().size(px(8.)).flex_none().rounded_full().bg(dot))
                            .child(
                                div()
                                    .w(px(36.))
                                    .flex_none()
                                    .text_xs()
                                    .when(!open, |d| d.text_color(cx.theme().muted_foreground))
                                    .child((i + 1).to_string()),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .child(div().text_sm().child(first(&row.source)))
                                    .child(
                                        div()
                                            .text_xs()
                                            .when(!open, |d| {
                                                d.text_color(cx.theme().muted_foreground)
                                            })
                                            .child(if row.translation.is_empty() {
                                                "—".to_owned()
                                            } else {
                                                first(&row.translation)
                                            }),
                                    ),
                            )
                            .on_click(cx.listener(move |s, event: &ClickEvent, w, cx| {
                                let mods = event.modifiers();
                                if mods.shift {
                                    let v = s.visible_lines(cx);
                                    let anchor =
                                        s.anchor.unwrap_or(s.editor.as_ref().unwrap().index);
                                    let start = v.iter().position(|&i| i == anchor).unwrap_or(n);
                                    s.marked.extend(&v[start.min(n)..=start.max(n)]);
                                } else if mods.control || mods.platform {
                                    if s.marked.is_empty() {
                                        let active = s.editor.as_ref().unwrap().index;
                                        if s.visible_lines(cx).contains(&active) {
                                            s.marked.insert(active);
                                        }
                                    }
                                    if !s.marked.insert(i) {
                                        s.marked.remove(&i);
                                    }
                                    s.anchor = Some(i);
                                } else {
                                    s.marked.clear();
                                    s.anchor = Some(i);
                                }
                                s.list_focus = event.click_count() < 2;
                                s.navigate(Destination::Row(i), w, cx)
                            }))
                            .on_mouse_down(
                                MouseButton::Right,
                                cx.listener(move |s, _, w, cx| {
                                    session::click(cx, "right-click line");
                                    if !s.marked.contains(&i) {
                                        s.marked.clear();
                                        s.anchor = Some(i);
                                        s.list_focus = true;
                                        s.navigate(Destination::Row(i), w, cx);
                                    }
                                    if s.editor.as_ref().is_some_and(|e| e.index == i) {
                                        s.line_menu(w, cx);
                                    }
                                }),
                            )
                    })
                    .collect()
            }),
        )
        .track_scroll(editor.scroll.clone())
        .flex_1()
        .min_h_0();

        // The common filters as tabs; the Filter button keeps the full list.
        let tabs = [
            "All",
            "Untranslated",
            "Needs a decision",
            "Errors",
            "Warnings",
        ]
        .map(|name| {
            let label = if name == "Errors" { "Problems" } else { name };
            let id = SharedString::from(format!("filter-{name}"));
            crate::underline_tab(cx, id, label, self.text_filter == name, false)
                .debug_selector(move || format!("filter {name}"))
                .on_click(cx.listener(move |s, _, w, cx| {
                    session::click(cx, name);
                    s.set_text_filter(name, w, cx);
                }))
        });
        let list = crate::card(cx)
            .p_2()
            .flex()
            .flex_col()
            .gap_2()
            .min_h_0()
            .map(|d| {
                if wide {
                    d.w(px(460.)).flex_none().h_full()
                } else {
                    d.h(px(320.))
                }
            })
            .child(
                div()
                    .px_2()
                    .pt_1()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(120.))
                            .child(Input::new(&self.text_query)),
                    )
                    .child(
                        button(cx, "Filter")
                            .on_click(cx.listener(|s, _, w, cx| s.filter_text(w, cx))),
                    )
                    .when(shown > 0, |d| {
                        d.child(
                            button(cx, "Text Tools")
                                .on_click(cx.listener(|s, _, w, cx| s.review_menu(w, cx))),
                        )
                    })
                    .when(shown > 0 && self.text_filter == "Untranslated", |d| {
                        // the same dialog as the Overview's Translate: it shows the price and retries lines that failed
                        d.child(button(cx, "Translate").on_click(cx.listener(|s, _, w, cx| {
                            if let Some(game) = s.selected.clone() {
                                s.translation(game, w, cx)
                            }
                        })))
                    }),
            )
            .child(div().px_1().flex().flex_wrap().gap_1().children(tabs))
            .child(
                detail(
                    cx,
                    format!(
                        "{} · {shown} matching · {} selected",
                        self.text_filter,
                        self.marked.len()
                    ),
                )
                .px_2(),
            )
            .child(rows);

        let mut pane = div().flex().flex_col().gap_3();
        if !show_editor {
            pane = pane.child(detail(
                cx,
                if shown == 0 {
                    "No matching lines."
                } else {
                    "Choose a line to edit it."
                },
            ));
        } else {
            let row = &editor.rows[editor.index];
            let state = match row.state.as_str() {
                "mine" => "Edited",
                "done" => "Translated",
                "decide" => "Needs a decision",
                "kept" => "Left untranslated",
                _ => "Untranslated",
            };
            pane = pane
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .text_lg()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(format!("Line {} of {}", editor.index + 1, editor.rows.len())),
                        )
                        .child(crate::pill(cx, state))
                        .when_some(row.issue.as_deref(), |d, issue| {
                            d.child(crate::pill(
                                cx,
                                if issue == "error" { "Problem" } else { "Worth a look" },
                            ))
                        }),
                )
                .child(
                    div()
                        .id("source")
                        .max_h(px(140.))
                        .overflow_y_scroll()
                        .p_3()
                        .rounded_md()
                        .bg(cx.theme().secondary)
                        .text_lg()
                        .child(row.source.clone()),
                )
                .child(detail(cx, editor.target.clone()))
                .child(div().w_full().child(Input::new(&editor.input).disabled(self.saving)))
                .when_some(editor.line_counts(cx), |d, (actual, original)| {
                    let hint = if actual == original {
                        ""
                    } else {
                        " · Only explicit line breaks count."
                    };
                    d.child(detail(
                        cx,
                        format!("Translated lines · {actual}     Original lines · {original}{hint}"),
                    ))
                })
                .children(self.issue_cards(cx))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(
                            button(cx, "Previous")
                                .on_click(cx.listener(|s, _, w, cx| s.move_line(-1, w, cx))),
                        )
                        .child(
                            button(cx, "Next")
                                .on_click(cx.listener(|s, _, w, cx| s.move_line(1, w, cx))),
                        )
                        .child(div().flex_1())
                        .when(!self.saving && !row.translation.is_empty(), |d| {
                            d.child(
                                button(cx, "Clear")
                                    .on_click(cx.listener(|s, _, _, cx| s.clear_translation(cx))),
                            )
                        })
                        .when(!self.saving && row.state == "todo", |d| {
                            d.child(
                                button(cx, "Leave Untranslated").on_click(
                                    cx.listener(|s, _, w, cx| s.decide_line(false, w, cx)),
                                ),
                            )
                        })
                        .child(crate::primary_button(cx, "Save").on_click(
                            cx.listener(|s, _, w, cx| s.navigate(Destination::Stay, w, cx)),
                        )),
                )
                .children(self.decision(cx))
                .child(detail(
                    cx,
                    if self.notice.is_empty() {
                        "↑ / ↓ in the list (Alt+↑ / ↓ while typing) changes lines and saves your edit. Ctrl+F searches. Double-click a line to type."
                    } else {
                        &self.notice
                    },
                ));
        }
        body.child(
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .gap_4()
                .when(!wide, |d| d.flex_col())
                .child(list)
                .child(
                    crate::card(cx)
                        .id("line-editor")
                        .p_5()
                        .min_h_0()
                        .min_w_0()
                        .overflow_y_scroll()
                        .map(|d| {
                            if wide {
                                d.flex_1().h_full()
                            } else {
                                d.flex_1()
                            }
                        })
                        .child(pane.w_full()),
                ),
        )
    }

    /// One of the filter tabs (or the Filter form): show those lines and open the first.
    fn set_text_filter(&mut self, name: &str, w: &mut Window, cx: &mut Context<Self>) {
        self.text_filter = name.into();
        self.marked.clear();
        self.anchor = None;
        if let Some(i) = self.visible_lines(cx).first() {
            self.navigate(Destination::Row(*i), w, cx)
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::field;
    use gpui::{EntityInputHandler, TestAppContext};
    #[gpui::test]
    fn japanese_and_chinese_composition_respect_utf16_offsets(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        cx.add_empty_window().update(|w, cx| {
            let input = field("🌿", w, cx);
            input.update(cx, |s, cx| {
                s.replace_and_mark_text_in_range(Some(2..2), "くすり", None, w, cx);
                assert_eq!(s.marked_text_range(w, cx), Some(2..5));
                s.replace_text_in_range(None, "薬", w, cx);
                s.replace_and_mark_text_in_range(Some(3..3), "yao", None, w, cx);
                s.replace_text_in_range(None, "药", w, cx);
                assert_eq!(s.marked_text_range(w, cx), None);
                assert_eq!(s.value().as_str(), "🌿薬药");
            });
        });
    }
}
