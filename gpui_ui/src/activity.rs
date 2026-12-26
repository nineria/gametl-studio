//! Alerts and the Activity bar (the running task's log).
use super::*;

impl Studio {
    /// Bottom right, over the page: the last message with a close button. Running tasks show in the Overview and
    /// the Activity bar, not here.
    pub(super) fn alert(&self, cx: &mut Context<Self>) -> Option<Div> {
        if self.status.is_empty() {
            return None;
        }
        let message = (!self.status.is_empty()).then(|| {
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(div().flex_1().min_w_0().child(self.status.clone()))
                .when(self.undo_game.is_some(), |d| {
                    d.child(
                        button(cx, "Undo").on_click(cx.listener(|s, _, w, cx| s.undo_bulk(w, cx))),
                    )
                })
                .child(icon_button(cx, "Close Message", "x").on_click(cx.listener(
                    |s, _, _, cx| {
                        s.status.clear();
                        cx.notify()
                    },
                )))
        });
        Some(
            div().absolute().right_6().bottom_6().max_w(px(460.)).child(
                div()
                    .id("alert")
                    .debug_selector(|| "alert".into())
                    .occlude()
                    .px_4()
                    .py_3()
                    .rounded_xl()
                    .bg(cx.theme().popover)
                    .border_1()
                    .border_color(cx.theme().border)
                    .flex()
                    .flex_col()
                    .gap_2()
                    .text_sm()
                    .children(message),
            ),
        )
    }

    /// The bottom bar: what the app is doing, Stop, and the Activity log when it is open.
    pub(super) fn control_bar(&self, cx: &mut Context<Self>) -> Option<Div> {
        if !self.show_log {
            return None;
        }
        let bar = div()
            .flex_none()
            .mx_6()
            .mb_4()
            .px_4()
            .py_2()
            .rounded_xl()
            .bg(cx.theme().popover)
            .border_1()
            .border_color(cx.theme().border)
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Activity"),
                    )
                    .when(!self.jobs_running.is_empty(), |d| {
                        d.child(
                            button_with_id(cx, "activity-stop", "Stop".into())
                                .on_click(cx.listener(|s, _, w, cx| s.cancel_task(None, w, cx))),
                        )
                    })
                    .when(!self.activity.is_empty(), |d| {
                        d.child(button_with_id(cx, "activity-copy", "Copy".into()).on_click(
                            cx.listener(|s, _, _, cx| {
                                let text =
                                    s.activity.iter().cloned().collect::<Vec<_>>().join("\n");
                                cx.write_to_clipboard(ClipboardItem::new_string(text));
                                s.status = "Activity copied".into();
                                cx.notify();
                            }),
                        ))
                        .child(
                            button_with_id(cx, "activity-clear", "Clear".into()).on_click(
                                cx.listener(|s, _, _, cx| {
                                    s.activity.clear();
                                    cx.notify();
                                }),
                            ),
                        )
                    }),
            )
            .child(
                div()
                    .id("activity")
                    .h(px(160.))
                    .overflow_y_scroll()
                    .children(
                        self.activity
                            .iter()
                            .rev()
                            .map(|line| detail(cx, line.clone())),
                    ),
            );
        Some(bar)
    }
}

impl Studio {
    /// F1: every key GameTL knows, in one list.
    pub(super) fn shortcuts(&mut self, cx: &mut Context<Self>) {
        let ctrl = if cfg!(target_os = "macos") {
            "⌘"
        } else {
            "Ctrl+"
        };
        self.info_form(
            "Keyboard Shortcuts",
            format!(
                "Anywhere\n\
                 {ctrl}1 / 2 / 3 · Overview, Text, Pictures\n\
                 {ctrl}F · Search\n\
                 {ctrl}O · Add a game\n\
                 {ctrl}, · Settings\n\
                 Esc · Back to the Overview, or close a dialog\n\
                 F12 · Report a problem\n\
                 F1 · This list\n\n\
                 Text page\n\
                 ↑ / ↓ · Previous or next line\n\
                 {ctrl}Enter · Save and go to the next line\n\
                 {ctrl}S · Save\n\n\
                 Pictures page\n\
                 Delete · Remove the chosen box\n\n\
                 In the game (with In-Game Tools on)\n\
                 F8 · Tools panel (WOLF games: F7)\n\
                 F6 · Game speed\n\
                 Hold Ctrl · Speed up"
            ),
            "Close",
            cx,
        )
    }
}
