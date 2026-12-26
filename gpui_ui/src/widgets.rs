//! The window's shared building blocks: buttons, pills, cards, tabs, icons.
use super::*;

pub(super) fn pill(cx: &App, text: impl Into<SharedString>) -> Div {
    div()
        .flex_none()
        .px_2()
        .py(px(2.))
        .rounded_md()
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .bg(cx.theme().secondary)
        .border_1()
        .border_color(cx.theme().border)
        .child(text.into())
}

/// The page's one main action: the blue button.
pub(super) fn primary_button(cx: &App, label: &'static str) -> Stateful<Div> {
    pill_button(cx, label.into(), label.into(), true)
}

/// A status badge: the same height as a button, tinted with its colour.
pub(super) fn badge(text: impl Into<SharedString>, tone: Hsla) -> Div {
    let mut fill = tone;
    fill.a = 0.16;
    div()
        .flex_none()
        .px_3()
        .py(px(4.))
        .rounded_md()
        .text_sm()
        .font_weight(FontWeight::SEMIBOLD)
        .bg(fill)
        .border_1()
        .border_color(tone)
        .text_color(tone)
        .child(text.into())
}

/// A card that groups related things.
pub(super) fn card(cx: &App) -> Div {
    div()
        // Inside a grid or a row a card may shrink below its content's width instead of pushing past the window.
        .min_w_0()
        .p_4()
        .rounded_xl()
        .bg(cx.theme().muted)
        .border_1()
        .border_color(cx.theme().border)
}

/// A filter tab: the chosen one filled. `small` for narrow panels.
pub(super) fn underline_tab(
    cx: &App,
    id: SharedString,
    label: &'static str,
    on: bool,
    small: bool,
) -> Stateful<Div> {
    let tab = div()
        .id(id)
        .flex_none()
        .py_1()
        .rounded_md()
        .cursor_pointer()
        .text_color(if on {
            cx.theme().foreground
        } else {
            cx.theme().muted_foreground
        })
        .when(on, |d| {
            d.font_weight(FontWeight::SEMIBOLD)
                .bg(cx.theme().secondary_active)
        })
        .hover(|d| d.text_color(cx.theme().foreground))
        .child(label);
    if small {
        tab.px_2().text_xs()
    } else {
        tab.px_3().text_sm()
    }
}

/// A thin bar filled to `share` (0–1).
pub(super) fn progress_bar(cx: &App, share: f32, fill: Hsla) -> Div {
    div()
        .h(px(4.))
        .rounded_full()
        .bg(cx.theme().secondary)
        .child(div().h_full().rounded_full().bg(fill).w(relative(share)))
}

/// A segmented control ("Overview | Text | Pictures | Play").
pub(super) fn segments(cx: &App) -> Div {
    div().flex().p(px(2.)).rounded_lg().bg(cx.theme().secondary)
}

/// One choice in `segments`; the chosen one is raised.
pub(super) fn segment(
    cx: &App,
    id: impl Into<ElementId>,
    label: &'static str,
    on: bool,
) -> Stateful<Div> {
    let raised = if cx.theme().mode.is_dark() {
        cx.theme().secondary_active
    } else {
        cx.theme().popover
    };
    button_with_id(cx, id, label.into())
        .py(px(2.))
        .bg(gpui::transparent_black())
        .when(on, |b| b.bg(raised))
}

pub(super) fn detail(cx: &App, text: impl Into<String>) -> Div {
    div()
        .text_sm()
        .text_color(cx.theme().muted_foreground)
        .child(text.into())
}

pub(super) fn button(cx: &App, label: &'static str) -> Stateful<Div> {
    button_with_id(cx, label, label.into())
}

/// A button whose label repeats on the page (one "Restore" per backup): its own id, the label for the log.
pub(super) fn button_with_id(
    cx: &App,
    id: impl Into<ElementId>,
    label: SharedString,
) -> Stateful<Div> {
    pill_button(cx, id.into(), label, false)
}

/// A quiet button with an icon before its label.
pub(super) fn icon_text_button(cx: &App, label: &'static str, name: &'static str) -> Stateful<Div> {
    // The icon is added after the label; the reversed row shows it first.
    pill_button(cx, label.into(), label.into(), false)
        .flex()
        .flex_row_reverse()
        .items_center()
        .gap_2()
        .child(icon(name).size(px(16.)).text_color(cx.theme().foreground))
}

pub(super) fn pill_button(
    cx: &App,
    id: ElementId,
    label: SharedString,
    main: bool,
) -> Stateful<Div> {
    let selector = id.to_string();
    let logged = label.clone();
    div()
        .id(id)
        .debug_selector(move || selector)
        .flex_none()
        .px_3()
        .py(px(4.))
        .rounded_md()
        .text_sm()
        .cursor_pointer()
        .map(|d| {
            let t = cx.theme();
            if main {
                let hover = t.primary_hover;
                d.font_weight(FontWeight::SEMIBOLD)
                    .bg(t.primary)
                    .text_color(t.primary_foreground)
                    .hover(move |s| s.bg(hover))
            } else {
                let hover = t.secondary_hover;
                d.font_weight(FontWeight::MEDIUM)
                    .bg(t.secondary)
                    .hover(move |s| s.bg(hover))
            }
        })
        .on_mouse_up(MouseButton::Left, move |_, _, cx| {
            session::click(cx, &logged)
        })
        .child(label)
}

/// A Lucide icon from `assets/icons` (see assets.rs), drawn in the current text colour.
pub(super) fn icon(name: &'static str) -> Svg {
    svg()
        .path(SharedString::from(format!("icons/{name}.svg")))
        .size(px(16.))
        .flex_none()
        .text_color(gpui::white())
}

/// A small label with an icon before its text ("✓ Ready to play").
pub(super) fn pill_icon(cx: &App, name: &'static str, text: impl Into<SharedString>) -> Div {
    pill(cx, text)
        .flex()
        .flex_row_reverse()
        .items_center()
        .gap_1()
        .child(icon(name).size(px(13.)).text_color(cx.theme().foreground))
}

/// A square button showing an icon; `name` is what the session log and tests know it by.
pub(super) fn icon_button(cx: &App, name: &'static str, icon_name: &'static str) -> Stateful<Div> {
    div()
        .id(name)
        .debug_selector(move || name.to_owned())
        .flex_none()
        .size(px(28.))
        .rounded_md()
        .flex()
        .items_center()
        .justify_center()
        .bg(cx.theme().secondary)
        .cursor_pointer()
        .hover(|s| s.bg(cx.theme().secondary_hover))
        .on_mouse_up(MouseButton::Left, move |_, _, cx| session::click(cx, name))
        .child(icon(icon_name).text_color(cx.theme().foreground))
}

/// "Show in Explorer": opens `path` (a folder), or with `reveal` shows the file in its folder.
pub(super) fn show_in_files(
    cx: &App,
    id: &'static str,
    path: String,
    reveal: bool,
) -> Stateful<Div> {
    button_with_id(cx, id, SHOW_IN_FILES.into()).on_click(move |_, _, cx| {
        if reveal {
            cx.reveal_path(std::path::Path::new(&path))
        } else {
            cx.open_with_system(std::path::Path::new(&path))
        }
    })
}

pub(super) const SHOW_IN_FILES: &str = if cfg!(target_os = "macos") {
    "Show in Finder"
} else {
    "Show in Explorer"
};

/// A square of cover art. The picture is laid over its box (gpui otherwise sizes it by its own shape) and the box
/// trims it: `Cover` paints a wide picture past the sides.
pub(super) fn art(cover: std::path::PathBuf, side: f32) -> Div {
    div()
        .size(px(side))
        .flex_none()
        .relative()
        .overflow_hidden()
        .child(
            img(cover)
                .absolute()
                .inset_0()
                .size_full()
                .object_fit(ObjectFit::Cover)
                .rounded_md(),
        )
}

/// A game's cover, or its first letter where it has none.
pub(super) fn thumb(cx: &App, cover: Option<std::path::PathBuf>, name: &str, side: f32) -> Div {
    if let Some(cover) = cover {
        return art(cover, side);
    }
    // a letter, not the "[" or "【" many titles start with
    let initial = name
        .chars()
        .find(|c| c.is_alphabetic())
        .or_else(|| name.chars().next())
        .map(String::from)
        .unwrap_or_default();
    div()
        .size(px(side))
        .flex_none()
        .rounded_md()
        .bg(cx.theme().secondary)
        .flex()
        .items_center()
        .justify_center()
        .font_weight(FontWeight::BOLD)
        .child(initial)
}

/// A count as people read it: 34241 → "34,241".
pub(super) fn count(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn counts_get_thousands_commas() {
        assert_eq!(
            [0, 999, 1000, 34241, 1234567].map(super::count),
            ["0", "999", "1,000", "34,241", "1,234,567"]
        );
    }
}
