//! Click menus: a short list of actions that opens at the pointer (Game menu, Text tools, Picture tools, a line's
//! right-click menu, Add game). One click on an item runs it; a click outside or Esc closes the menu.
use crate::{Studio, icon, session};
use gpui::prelude::*;
use gpui::*;
use gpui_component::ActiveTheme;
use std::rc::Rc;

pub(super) type MenuRun = Rc<dyn Fn(&mut Studio, &mut Window, &mut Context<Studio>)>;

pub(super) struct MenuItem {
    icon: &'static str,
    label: SharedString,
    danger: bool,
    run: MenuRun,
}

pub(super) struct Menu {
    pub title: SharedString,
    /// `None` draws a divider.
    pub items: Vec<Option<MenuItem>>,
    at: Point<Pixels>,
}

/// One action in a menu.
pub(super) fn item(
    icon: &'static str,
    label: impl Into<SharedString>,
    run: impl Fn(&mut Studio, &mut Window, &mut Context<Studio>) + 'static,
) -> Option<MenuItem> {
    Some(MenuItem {
        icon,
        label: label.into(),
        danger: false,
        run: Rc::new(run),
    })
}

/// An action that removes or deletes something, drawn in the warning colour.
pub(super) fn danger(
    icon: &'static str,
    label: impl Into<SharedString>,
    run: impl Fn(&mut Studio, &mut Window, &mut Context<Studio>) + 'static,
) -> Option<MenuItem> {
    item(icon, label, run).map(|i| MenuItem { danger: true, ..i })
}

const WIDTH: f32 = 300.;

impl Studio {
    /// Opens a menu at the pointer.
    pub(super) fn open_menu(
        &mut self,
        title: impl Into<SharedString>,
        items: Vec<Option<MenuItem>>,
        w: &Window,
        cx: &mut Context<Self>,
    ) {
        let title = title.into();
        session::note(cx, "DIALOG", format!("menu opened | {title}"));
        self.menu = Some(Menu {
            title,
            items,
            at: w.mouse_position(),
        });
        cx.notify();
    }

    /// Runs the menu's `index`-th entry (dividers count) and closes the menu.
    pub(super) fn choose_menu(&mut self, index: usize, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(menu) = self.menu.take() {
            if let Some(Some(item)) = menu.items.get(index) {
                session::click(cx, &item.label);
                let run = item.run.clone();
                run(self, w, cx);
            }
            cx.notify();
        }
    }

    pub(super) fn menu_view(
        &self,
        viewport: Size<Pixels>,
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        let menu = self.menu.as_ref()?;
        // Keep the whole list inside the window: open upwards or to the left when there is no room.
        let height = px(48.
            + menu
                .items
                .iter()
                .map(|i| if i.is_some() { 38. } else { 9. })
                .sum::<f32>());
        let x = menu.at.x.min(viewport.width - px(WIDTH + 12.)).max(px(12.));
        let y = if menu.at.y + height > viewport.height - px(12.) {
            (menu.at.y - height).max(px(12.))
        } else {
            menu.at.y
        };
        let mut list = div()
            .absolute()
            .left(x)
            .top(y)
            .w(px(WIDTH))
            .p_2()
            .rounded_xl()
            .bg(cx.theme().popover)
            .border_1()
            .border_color(cx.theme().border)
            .shadow_lg()
            .flex()
            .flex_col()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .px_3()
                    .pt_1()
                    .pb_2()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(cx.theme().muted_foreground)
                    .child(menu.title.clone()),
            );
        for (i, entry) in menu.items.iter().enumerate() {
            let Some(entry) = entry else {
                list = list.child(div().h(px(1.)).my_1().mx_2().bg(cx.theme().border));
                continue;
            };
            let label = entry.label.clone();
            let tone = if entry.danger {
                cx.theme().danger
            } else {
                cx.theme().foreground
            };
            list = list.child(
                div()
                    .id(("menu-item", i))
                    .debug_selector(move || format!("menu {label}"))
                    .flex()
                    .items_center()
                    .gap_3()
                    .px_3()
                    .py_1()
                    .rounded_md()
                    .cursor_pointer()
                    .text_sm()
                    .text_color(tone)
                    .hover(|d| d.bg(cx.theme().secondary_hover))
                    .child(icon(entry.icon).size(px(16.)).text_color(if entry.danger {
                        cx.theme().danger
                    } else {
                        cx.theme().muted_foreground
                    }))
                    .child(entry.label.clone())
                    .on_click(cx.listener(move |s, _, w, cx| s.choose_menu(i, w, cx))),
            );
        }
        Some(
            div()
                .id("menu-layer")
                .absolute()
                .inset_0()
                .occlude()
                .track_focus(&self.form_focus)
                .key_context("Form")
                .on_action(cx.listener(|s, _: &crate::Back, _, cx| s.close_menu(cx)))
                .on_action(cx.listener(|s, _: &crate::ReportProblem, w, cx| s.report_over(w, cx)))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|s, _, _, cx| s.close_menu(cx)),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|s, _, _, cx| s.close_menu(cx)),
                )
                .child(list),
        )
    }
}

impl Studio {
    fn close_menu(&mut self, cx: &mut Context<Self>) {
        self.menu = None;
        cx.notify();
    }
}
