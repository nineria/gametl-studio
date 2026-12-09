use crate::{Studio, button, detail};
use gpui::{prelude::*, *};
use gpui_component::ActiveTheme;
use gpui_component::input::{Input, InputState};
use serde_json::{Value, json};

/// Works out a form's live line from its current values.
pub(super) type LiveLine = Box<dyn Fn(&Value) -> String>;
pub(super) type Submit = Box<dyn FnOnce(&mut Studio, Value, &mut Window, &mut Context<Studio>)>;
pub(super) struct Form {
    pub title: String,
    pub description: String,
    pub fields: Vec<Field>,
    submit_label: &'static str,
    submit: Submit,
    expanded: Option<usize>,
    /// A line worked out from the current choices (the Translate dialog's price), shown under the fields.
    pub live: Option<LiveLine>,
    /// A second, quiet button before the main one ("Change Options"): closes the form and runs this.
    pub alt: Option<(&'static str, Submit)>,
}
impl Form {
    /// The fields' current values, as the submit closure gets them.
    pub(super) fn values(&self, cx: &App) -> Value {
        let mut params = json!({});
        for f in self
            .fields
            .iter()
            .filter(|f| !matches!(f.control, Control::Heading))
        {
            params[&f.key] = match &f.control {
                Control::Text(i) => json!(i.read(cx).value().as_str()),
                Control::Bool(on) => json!(on),
                Control::Choice(v, _) => v.clone(),
                Control::Heading => Value::Null,
            };
        }
        params
    }
}
pub(super) struct Field {
    key: String,
    label: String,
    control: Control,
    /// A choice listed in the order another choice names ("Rank models by"): (that field's key, {its value: [values
    /// of this field, best first]}). Picking a ranking also picks its first entry here.
    order_by: Option<(String, Value)>,
}
enum Control {
    Text(Entity<InputState>),
    Bool(bool),
    Choice(Value, Vec<(Value, String)>),
    /// A section's name; holds no value.
    Heading,
}
impl Field {
    pub fn text(key: &str, label: &str, initial: &str, w: &mut Window, cx: &mut App) -> Self {
        Self::input(key, label, initial, false, w, cx)
    }
    pub fn input(
        key: &str,
        label: &str,
        initial: &str,
        secret: bool,
        w: &mut Window,
        cx: &mut App,
    ) -> Self {
        let input = cx.new(|cx| {
            InputState::new(w, cx)
                .masked(secret)
                .default_value(initial.to_owned())
        });
        Self {
            key: key.into(),
            label: label.into(),
            control: Control::Text(input),
            order_by: None,
        }
    }
    pub fn heading(label: &str) -> Self {
        Self {
            key: String::new(),
            label: label.into(),
            control: Control::Heading,
            order_by: None,
        }
    }
    pub fn flag(key: &str, label: &str, on: bool) -> Self {
        Self {
            key: key.into(),
            label: label.into(),
            control: Control::Bool(on),
            order_by: None,
        }
    }
    pub fn choice(key: &str, label: &str, selected: Value, options: Vec<(Value, String)>) -> Self {
        Self {
            key: key.into(),
            label: label.into(),
            control: Control::Choice(selected, options),
            order_by: None,
        }
    }
    /// This choice is listed in the order the choice `by` picks; `orders` maps each of its values to ours, best first.
    pub fn ordered_by(mut self, by: &str, orders: Value) -> Self {
        self.order_by = Some((by.into(), orders));
        self
    }
}

impl Form {
    fn choice_value(&self, key: &str) -> Option<&Value> {
        self.fields
            .iter()
            .find(|f| f.key == key)
            .and_then(|f| match &f.control {
                Control::Choice(v, _) => Some(v),
                _ => None,
            })
    }
    /// The options of field `i` in the order its ranking field asks for (unranked ones last, as given).
    fn shown_options(&self, i: usize) -> Vec<(Value, String)> {
        let field = &self.fields[i];
        let Control::Choice(_, opts) = &field.control else {
            return Vec::new();
        };
        let mut opts = opts.clone();
        if let Some((by, orders)) = &field.order_by
            && let Some(order) = self
                .choice_value(by)
                .and_then(|r| orders[string(r)].as_array())
        {
            opts.sort_by_key(|(v, _)| order.iter().position(|o| o == v).unwrap_or(usize::MAX));
        }
        opts
    }
    /// After choice `key` changed: fields ranked by it pick their new first entry.
    fn follow_ranking(&mut self, key: &str) {
        let Some(rank) = self.choice_value(key).map(|v| string(v).to_owned()) else {
            return;
        };
        for f in &mut self.fields {
            if let (Some((by, orders)), Control::Choice(val, _)) = (&f.order_by, &mut f.control)
                && by == key
                && let Some(first) = orders[&rank].as_array().and_then(|o| o.first())
            {
                *val = first.clone();
            }
        }
    }
}
pub(super) fn string(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}
pub(super) fn choices(v: &Value) -> Vec<(Value, String)> {
    if let Some(obj) = v.as_object() {
        return obj
            .iter()
            .map(|(k, n)| (json!(k), string(n).into()))
            .collect();
    }
    v.as_array()
        .into_iter()
        .flatten()
        .map(|item| {
            if item.is_object() {
                (item["id"].clone(), string(&item["name"]).into())
            } else {
                (item.clone(), string(item).into())
            }
        })
        .collect()
}
pub(super) fn options(values: &[(&str, &str)]) -> Vec<(Value, String)> {
    values
        .iter()
        .map(|(v, n)| (json!(v), n.to_string()))
        .collect()
}
impl Studio {
    /// A dialog that only shows text, with one button that closes it.
    pub(super) fn info_form(
        &mut self,
        title: impl Into<String>,
        text: impl Into<String>,
        button: &'static str,
        cx: &mut Context<Self>,
    ) {
        self.form(title, text, vec![], button, |_, _, _, _| {}, cx)
    }

    pub(super) fn form(
        &mut self,
        title: impl Into<String>,
        description: impl Into<String>,
        fields: Vec<Field>,
        submit_label: &'static str,
        submit: impl FnOnce(&mut Self, Value, &mut Window, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        let (title, description) = (title.into(), description.into());
        let shown: String = format!("dialog opened | {title} | {description}")
            .chars()
            .take(400)
            .collect();
        crate::session::note(cx, "DIALOG", shown.replace('\n', " "));
        self.form = Some(Form {
            title,
            description,
            fields,
            submit_label,
            submit: Box::new(submit),
            expanded: None,
            live: None,
            alt: None,
        });
        cx.notify();
    }
    /// F12 while a dialog or menu is open: the report goes on top, the dialog comes back after.
    pub(super) fn report_over(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self
            .form
            .as_ref()
            .is_some_and(|f| f.title == "Report a Problem")
        {
            return;
        }
        self.menu = None;
        self.parked = self.form.take();
        self.more_action("report", String::new(), w, cx);
    }

    pub(super) fn submit_form(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = self.form.take() else { return };
        let params = form.values(cx);
        (form.submit)(self, params, w, cx);
        if self.form.is_none() {
            self.form = self.parked.take();
        }
        cx.notify();
    }
    pub(super) fn form_view(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let f = self.form.as_ref().unwrap();
        let mut fields = div()
            .id("fields")
            .overflow_y_scroll()
            .min_h_0()
            .flex()
            .flex_col()
            .gap_3()
            .py_1()
            .when(!f.description.is_empty(), |d| {
                d.child(detail(cx, f.description.clone()))
            });
        for (i, field) in f.fields.iter().enumerate() {
            let mut row = div().flex_none().flex().flex_col().gap_1();
            // as in a Mac settings window: the name on the left, its control beside it
            let labelled = |control: AnyElement| {
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .w(px(150.))
                            .flex_none()
                            .flex()
                            .justify_end()
                            .child(detail(cx, field.label.clone())),
                    )
                    .child(div().flex_1().min_w_0().child(control))
            };
            match &field.control {
                Control::Heading => {
                    row = row
                        .pt_2()
                        .border_b_1()
                        .border_color(cx.theme().border)
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(field.label.clone())
                }
                Control::Text(input) => {
                    row = row.child(labelled(Input::new(input).into_any_element()))
                }
                Control::Bool(on) => {
                    row = row.child(
                        div()
                            .id(("flag", i))
                            .cursor_pointer()
                            .py_1()
                            .pl(px(162.))
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                crate::icon(if *on { "square-check" } else { "square" })
                                    .text_color(cx.theme().foreground),
                            )
                            .child(field.label.clone())
                            .on_click(cx.listener(move |s, _, _, cx| {
                                if let Some(f) = &mut s.form
                                    && let Field {
                                        label,
                                        control: Control::Bool(on),
                                        ..
                                    } = &mut f.fields[i]
                                {
                                    crate::session::click(cx, label);
                                    *on = !*on;
                                }
                                cx.notify();
                            })),
                    )
                }
                Control::Choice(value, opts) => {
                    let current = opts
                        .iter()
                        .find(|(v, _)| v == value)
                        .map(|(_, s)| s.as_str())
                        .unwrap_or(string(value));
                    row = row.child(labelled(
                        div()
                            .id(("choice", i))
                            .bg(cx.theme().secondary)
                            .rounded_md()
                            .cursor_pointer()
                            .px_3()
                            .py_1()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(current.to_owned())
                            .child(
                                crate::icon("chevron-down")
                                    .size(px(16.))
                                    .text_color(cx.theme().muted_foreground),
                            )
                            .on_click(cx.listener(move |s, _, _, cx| {
                                if let Some(f) = &mut s.form {
                                    f.expanded = if f.expanded == Some(i) { None } else { Some(i) }
                                }
                                cx.notify();
                            }))
                            .into_any_element(),
                    ));
                    if f.expanded == Some(i) {
                        for (j, (v, name)) in f.shown_options(i).iter().enumerate() {
                            let v = v.clone();
                            row = row.child(
                                div()
                                    .id(("option", j))
                                    .cursor_pointer()
                                    .ml(px(162.))
                                    .rounded_md()
                                    .px_3()
                                    .py_1()
                                    .hover(|d| d.bg(cx.theme().secondary_hover))
                                    .child(name.clone())
                                    .on_click(cx.listener(move |s, _, _, cx| {
                                        if let Some(f) = &mut s.form
                                            && let Control::Choice(val, opts) =
                                                &mut f.fields[i].control
                                        {
                                            if let Some((_, name)) =
                                                opts.iter().find(|(o, _)| *o == v)
                                            {
                                                crate::session::click(cx, name);
                                            }
                                            *val = v.clone();
                                            f.expanded = None;
                                            let key = f.fields[i].key.clone();
                                            f.follow_ranking(&key);
                                        }
                                        cx.notify();
                                    })),
                            );
                        }
                    }
                }
            }
            fields = fields.child(row);
        }
        // A card over the dimmed page; it keeps the keyboard (Esc closes it) and the mouse while it is open.
        div()
            .id("form-overlay")
            .absolute()
            .inset_0()
            .p_6()
            .flex()
            .items_center()
            .justify_center()
            .text_color(cx.theme().foreground)
            .bg(cx.theme().overlay)
            .occlude()
            .track_focus(&self.form_focus)
            .key_context("Form")
            .on_action(cx.listener(|s, _: &crate::ReportProblem, w, cx| s.report_over(w, cx)))
            .on_action(cx.listener(|s, _: &crate::Back, _, cx| {
                s.form = s.parked.take();
                cx.notify();
            }))
            .child(
                div()
                    .w_full()
                    .max_w(px(610.))
                    .max_h_full()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .p_5()
                    .rounded_xl()
                    .bg(cx.theme().popover)
                    .border_1()
                    .border_color(cx.theme().border)
                    .child(
                        div()
                            .text_lg()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(f.title.clone()),
                    )
                    .child(fields)
                    .when_some(f.live.as_ref(), |d, live| {
                        d.child(
                            div()
                                .debug_selector(|| "form live".into())
                                .p_3()
                                .rounded_md()
                                .bg(cx.theme().secondary)
                                .child(live(&f.values(cx))),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap_2()
                            .child(button(cx, "Cancel").on_click(cx.listener(|s, _, _, cx| {
                                s.form = s.parked.take();
                                cx.notify();
                            })))
                            .when_some(f.alt.as_ref().map(|(label, _)| *label), |d, label| {
                                d.child(button(cx, label).on_click(cx.listener(|s, _, w, cx| {
                                    if let Some(form) = s.form.take() {
                                        let params = form.values(cx);
                                        if let Some((_, run)) = form.alt {
                                            run(s, params, w, cx);
                                        }
                                    }
                                    cx.notify();
                                })))
                            })
                            .child(
                                // The default button is blue; one that destroys never is (Apple's rule).
                                if f.submit_label.starts_with("Delete")
                                    || f.submit_label.starts_with("Remove")
                                {
                                    button(cx, f.submit_label).text_color(cx.theme().danger)
                                } else {
                                    crate::primary_button(cx, f.submit_label)
                                }
                                .on_click(cx.listener(|s, _, w, cx| s.submit_form(w, cx))),
                            ),
                    )
                    // slides down into place, as a Mac sheet does
                    .with_animation(
                        SharedString::from(format!("sheet-{}", f.title)),
                        crate::look::appear(),
                        |d, t| d.relative().top(px((t - 1.) * 20.)),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{Control, Field, Form, options};
    use serde_json::json;

    fn form(fields: Vec<Field>) -> Form {
        Form {
            title: String::new(),
            description: String::new(),
            fields,
            submit_label: "OK",
            submit: Box::new(|_, _, _, _| {}),
            expanded: None,
            live: None,
            alt: None,
        }
    }

    #[test]
    fn a_ranked_choice_follows_its_ranking() {
        let orders = json!({"value": ["b", "a", "c"], "cheapest": ["c", "b", "a"]});
        let mut f = form(vec![
            Field::choice(
                "rank",
                "Rank models by",
                json!("value"),
                options(&[("value", "Best value"), ("cheapest", "Cheapest")]),
            ),
            Field::choice(
                "model",
                "Text model",
                json!("a"),
                options(&[("a", "A"), ("b", "B"), ("c", "C")]),
            )
            .ordered_by("rank", orders),
        ]);
        let ids = |f: &Form| {
            f.shown_options(1)
                .into_iter()
                .map(|(v, _)| v)
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(&f), [json!("b"), json!("a"), json!("c")]);
        assert_eq!(f.choice_value("model"), Some(&json!("a"))); // the saved choice stays until the ranking changes
        if let Control::Choice(v, _) = &mut f.fields[0].control {
            *v = json!("cheapest");
        }
        f.follow_ranking("rank");
        assert_eq!(ids(&f), [json!("c"), json!("b"), json!("a")]);
        assert_eq!(f.choice_value("model"), Some(&json!("c"))); // the new ranking's best is picked
    }
}
