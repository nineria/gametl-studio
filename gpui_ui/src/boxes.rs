use super::{Studio, button, detail};
use crate::engine::Picture;
use gpui::prelude::*;
use gpui::*;
use gpui_component::ActiveTheme;
use std::{cell::Cell, rc::Rc};

type PixelBox = [i32; 4];
type PixelPoint = [i32; 2];

fn corners([l, t, r, b]: PixelBox) -> [PixelPoint; 4] {
    [[l, t], [r, t], [r, b], [l, b]]
}
fn rect([x, y]: PixelPoint, [a, b]: PixelPoint) -> PixelBox {
    [x.min(a), y.min(b), x.max(a), y.max(b)]
}

#[derive(Clone, Copy)]
enum Drag {
    Create(PixelPoint),
    Move(PixelPoint, PixelBox),
    Resize(PixelPoint),
}

pub(super) struct BoxEditor {
    pub(super) picture: Picture,
    // Canvas bounds and mouse positions are both window-relative logical pixels.
    bounds: Rc<Cell<Bounds<Pixels>>>,
    pub(super) selected: Option<usize>,
    drag: Option<Drag>,
    pub(super) edit_revision: u64,
}

impl BoxEditor {
    /// Remove box / Delete / Backspace.
    pub fn remove_selected(&mut self) -> bool {
        let Some(i) = self.selected.take() else {
            return false;
        };
        self.picture.boxes.remove(i);
        self.edit_revision += 1;
        self.drag = None;
        true
    }
    pub fn new(picture: Picture) -> Self {
        let mut editor = Self {
            picture,
            bounds: Default::default(),
            selected: None,
            drag: None,
            edit_revision: 0,
        };
        editor.constrain_boxes();
        editor
    }
    fn constrain_boxes(&mut self) {
        let picture = &mut self.picture;
        for b in &mut picture.boxes {
            let bound = |x: i32, y: i32| {
                [
                    x.clamp(0, picture.width as i32),
                    y.clamp(0, picture.height as i32),
                ]
            };
            *b = rect(bound(b[0], b[1]), bound(b[2], b[3]));
        }
    }
    pub(super) fn apply_detection(&mut self, boxes: Vec<PixelBox>, revision: u64) -> bool {
        if self.edit_revision != revision || self.drag.is_some() {
            return false;
        }
        self.picture.boxes = boxes;
        self.constrain_boxes();
        self.selected = None;
        true
    }
    fn point(&self, at: Point<Pixels>) -> PixelPoint {
        let area = self.bounds.get();
        let unit = at - area.origin;
        [
            (unit.x / area.size.width * self.picture.width as f32)
                .round()
                .clamp(0., self.picture.width as f32) as i32,
            (unit.y / area.size.height * self.picture.height as f32)
                .round()
                .clamp(0., self.picture.height as f32) as i32,
        ]
    }
    fn down(&mut self, at: Point<Pixels>) {
        let bounds = self.bounds.get();
        if bounds.size.width <= px(0.) || !bounds.contains(&at) {
            return;
        }
        let p = self.point(at);
        if let Some(i) = self.selected {
            let pts = corners(self.picture.boxes[i]);
            let scale = f32::from(bounds.size.width) / self.picture.width as f32;
            if let Some((c, _)) = pts
                .iter()
                .enumerate()
                .map(|(i, q)| {
                    let distance = ((q[0] - p[0]) as f32).hypot((q[1] - p[1]) as f32) * scale;
                    (i, distance)
                })
                .filter(|(_, d)| *d <= 9.)
                .min_by(|a, b| a.1.total_cmp(&b.1))
            {
                self.drag = Some(Drag::Resize(pts[(c + 2) % 4]));
                return;
            }
        }
        if let Some(i) = self
            .picture
            .boxes
            .iter()
            .rposition(|b| p[0] >= b[0] && p[0] <= b[2] && p[1] >= b[1] && p[1] <= b[3])
        {
            self.selected = Some(i);
            self.drag = Some(Drag::Move(p, self.picture.boxes[i]));
        } else {
            self.selected = Some(self.picture.boxes.len());
            self.picture.boxes.push(rect(p, p));
            self.drag = Some(Drag::Create(p));
        }
    }
    fn motion(&mut self, at: Point<Pixels>) {
        let (Some(i), Some(drag)) = (self.selected, self.drag) else {
            return;
        };
        let p = self.point(at);
        let next = match drag {
            Drag::Create(anchor) | Drag::Resize(anchor) => rect(anchor, p),
            Drag::Move(start, b) => {
                let width = b[2] - b[0];
                let height = b[3] - b[1];
                let x = (b[0] + p[0] - start[0]).clamp(0, self.picture.width as i32 - width);
                let y = (b[1] + p[1] - start[1]).clamp(0, self.picture.height as i32 - height);
                [x, y, x + width, y + height]
            }
        };
        if next != self.picture.boxes[i] {
            self.picture.boxes[i] = next;
            if !matches!(drag, Drag::Create(_)) {
                self.edit_revision += 1;
            }
        }
    }
    fn finish(&mut self, at: Point<Pixels>) {
        self.motion(at);
        if let (Some(i), Some(Drag::Create(_))) = (self.selected, self.drag) {
            let b = self.picture.boxes[i];
            if b[2] - b[0] < 4 || b[3] - b[1] < 4 {
                self.picture.boxes.remove(i);
                self.selected = None;
            } else {
                self.edit_revision += 1;
            }
        }
        self.drag = None;
    }
}

impl Render for BoxEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (w, h) = (self.picture.width, self.picture.height);
        let bounds = self.bounds.clone();
        let boxes = self.picture.boxes.clone();
        let selected = self.selected;
        let overlay = canvas(
            move |viewport, _, _| {
                let area = ObjectFit::Contain.get_bounds(viewport, size(w.into(), h.into()));
                bounds.set(area);
                area
            },
            move |_, area, window, _| {
                let scale = area.size.width / px(w as f32);
                let position = |[x, y]: PixelPoint| {
                    area.origin + point(px(x as f32 * scale), px(y as f32 * scale))
                };
                for (i, b) in boxes.iter().enumerate() {
                    let pts = corners(*b);
                    let color = if Some(i) == selected {
                        rgb(0xffbf47)
                    } else {
                        rgb(0x28bcdf)
                    };
                    window.paint_quad(outline(
                        Bounds::from_corners(position(pts[0]), position(pts[2])),
                        color,
                        BorderStyle::Solid,
                    ));
                    if Some(i) == selected {
                        for p in pts {
                            window.paint_quad(fill(
                                Bounds::new(
                                    position(p) - point(px(3.), px(3.)),
                                    size(px(6.), px(6.)),
                                ),
                                color,
                            ));
                        }
                    }
                }
            },
        )
        .absolute()
        .inset_0();
        let caption = self
            .selected
            .map(|i| {
                let [l, t, r, b] = self.picture.boxes[i];
                format!(
                    "Box {}    ({l}, {t}) – ({r}, {b})    {} × {} px",
                    i + 1,
                    r - l,
                    b - t
                )
            })
            .unwrap_or_else(|| {
                format!("{w} × {h} px · Drag to draw a box. Drag a corner to resize.")
            });
        div()
            .flex_col()
            .flex()
            .flex_1()
            .min_h_0()
            .gap_2()
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .rounded_xl()
                    .bg(crate::look::stage())
                    .child(
                        img(self.picture.original.clone())
                            .absolute()
                            .inset_0()
                            .size_full()
                            .object_fit(ObjectFit::Contain),
                    )
                    .child(overlay)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|s, e: &MouseDownEvent, _, cx| {
                            s.down(e.position);
                            cx.notify();
                        }),
                    )
                    .on_mouse_move(cx.listener(|s, e: &MouseMoveEvent, _, cx| {
                        if s.drag.is_some() {
                            s.motion(e.position);
                            cx.notify();
                        }
                    }))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|s, e: &MouseUpEvent, _, cx| {
                            s.finish(e.position);
                            cx.notify();
                        }),
                    )
                    .on_mouse_up_out(
                        MouseButton::Left,
                        cx.listener(|s, e: &MouseUpEvent, _, cx| {
                            if s.drag.is_some() {
                                s.finish(e.position);
                                cx.notify();
                            }
                        }),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(detail(cx, caption).flex_1().min_w_0().truncate())
                    .child(stage_picker(cx)),
            )
            .child(div().h(px(32.)).when(selected.is_some(), |d| {
                d.child(
                    button(cx, "Remove Box").on_click(cx.listener(|s, _, _, cx| {
                        if s.remove_selected() {
                            cx.notify();
                        }
                    })),
                )
            }))
    }
}

/// The background behind the picture, to read lettering on a clear picture.
fn stage_picker<T: 'static>(cx: &mut Context<T>) -> Div {
    let mut row = crate::segments(cx);
    for (i, name) in crate::look::STAGES.into_iter().enumerate() {
        let on = crate::look::chosen_stage() == i;
        row = row.child(
            crate::segment(cx, ("stage", i), name, on).on_click(cx.listener(move |_, _, _, cx| {
                crate::look::set_stage(i);
                cx.notify();
            })),
        );
    }
    row
}

impl Studio {
    /// The Pictures page: one picture on a dark stage with its tools in one row, or the browser grid.
    pub(super) fn picture_page(&self, width: Pixels, cx: &mut Context<Self>) -> Div {
        if self.browse_pictures {
            return self.picture_browser(width, cx);
        }
        let main = self.picture_main(cx);
        if width < px(900.) {
            return main;
        }
        // Wide: every picture in a sidebar beside the open one, to move through and manage many quickly.
        div()
            .flex()
            .flex_1()
            .min_h_0()
            .gap_4()
            .child(self.picture_sidebar(cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .min_h_0()
                    .child(main),
            )
    }

    /// The open picture with its tools.
    fn picture_main(&self, cx: &mut Context<Self>) -> Div {
        let mut body = div().flex().flex_col().flex_1().min_h_0().gap_3();
        let has_english = self
            .picture
            .as_ref()
            .is_some_and(|p| p.read(cx).picture.english.is_some());
        if let Some(row) = self.picture_rows().get(self.picture_index) {
            let i = self.picture_index;
            let count = self.picture_rows().len();
            body = body.child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(
                        crate::icon_button(cx, "Previous Picture", "chevron-left")
                            .when(i == 0, |d| d.opacity(0.35))
                            .on_click(cx.listener(move |s, _, w, cx| {
                                if i > 0 {
                                    s.load_picture(i - 1, w, cx)
                                }
                            })),
                    )
                    .child(
                        crate::icon_button(cx, "Next Picture", "chevron-right")
                            .when(i + 1 >= count, |d| d.opacity(0.35))
                            .on_click(cx.listener(move |s, _, w, cx| {
                                if i + 1 < s.picture_rows().len() {
                                    s.load_picture(i + 1, w, cx)
                                }
                            })),
                    )
                    .child(
                        div()
                            .ml_1()
                            .flex_none()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format!("{} of {count}", i + 1)),
                    )
                    .child(
                        div()
                            .min_w(px(80.))
                            .flex_1()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .child(detail(cx, row.path.clone())),
                    )
                    .child(crate::badge(
                        picture_status(row),
                        status_tone(&row.status, cx),
                    ))
                    .when(has_english, |d| {
                        // Original | English, like the page pill.
                        let english = self.picture_english;
                        d.child(
                            crate::segments(cx).children(
                                [
                                    ("View Original", "Original", false),
                                    ("View English", "English", true),
                                ]
                                .map(|(id, label, wants)| {
                                    crate::segment(cx, id, label, english == wants).on_click(
                                        cx.listener(move |s, _, _, cx| {
                                            s.picture_english = wants;
                                            cx.notify()
                                        }),
                                    )
                                }),
                            ),
                        )
                    })
                    .child(
                        button(cx, "Browse Pictures")
                            .on_click(cx.listener(|s, _, w, cx| s.browse_pictures(w, cx))),
                    )
                    .child(
                        button(cx, "Find Text")
                            .on_click(cx.listener(|s, _, w, cx| s.picture_action("find", w, cx))),
                    )
                    .child(
                        button(cx, "Redraw With AI")
                            .on_click(cx.listener(|s, _, w, cx| s.picture_action("redraw", w, cx))),
                    )
                    .child(
                        button(cx, "Picture Tools")
                            .on_click(cx.listener(|s, _, w, cx| s.picture_tools(w, cx))),
                    )
                    .child(
                        crate::icon_text_button(cx, "Translate With External AI…", "wand-sparkles")
                            .on_click(cx.listener(|s, _, w, cx| s.picture_action("agent", w, cx))),
                    )
                    .child(self.next_to_check_button(cx)),
            );
        }
        let stage = crate::card(cx)
            .p_2()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|s, _, w, cx| {
                    cx.stop_propagation();
                    s.picture_tools(w, cx);
                }),
            );
        if let Some(picture) = &self.picture {
            if self.picture_english
                && let Some(path) = &picture.read(cx).picture.english
            {
                return body.child(
                    stage
                        .child(
                            div()
                                .flex_1()
                                .min_h_0()
                                .rounded_xl()
                                .bg(crate::look::stage())
                                .child(
                                    img(path.clone()).size_full().object_fit(ObjectFit::Contain),
                                ),
                        )
                        .child(div().flex().justify_end().child(stage_picker(cx))),
                );
            }
            body.child(
                stage.child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .flex_col()
                        .child(picture.clone()),
                ),
            )
        } else {
            body.child(detail(
                cx,
                self.error.clone().unwrap_or_else(|| {
                    if self.loading {
                        "Loading pictures…"
                    } else {
                        "No pictures in this project."
                    }
                    .into()
                }),
            ))
        }
    }
}

/// The colour of a picture status badge: amber to do, green done, grey otherwise.
pub(super) fn status_tone(status: &str, cx: &App) -> Hsla {
    match status {
        "unreviewed" | "rejected" => cx.theme().warning,
        "localized" | "approved" => cx.theme().success,
        _ => cx.theme().muted_foreground,
    }
}

/// The engine's picture status in plain words.
pub(super) fn picture_status(row: &crate::engine::PictureRow) -> &'static str {
    match row.status.as_str() {
        "unreviewed" if row.marked || row.boxes.is_some_and(|n| n > 0) => "Has text",
        "unreviewed" if row.boxes == Some(0) => "No text found",
        "unreviewed" => "To check",
        "localized" => "In English",
        "no-text" | "empty" => "No text",
        "keep" => "Kept as is",
        "approved" => "Approved",
        "rejected" => "Redraw Again",
        _ => "Checked",
    }
}

#[cfg(test)]
mod tests {
    use super::{BoxEditor, Picture};
    use gpui::{Bounds, ObjectFit, point, px, size};

    #[test]
    fn picture_labels_follow_manual_marks_and_scan_results() {
        let mut row = crate::engine::PictureRow {
            path: "menu.png".into(),
            status: "unreviewed".into(),
            boxes: None,
            thumbnail: None,
            marked: false,
        };
        assert_eq!(super::picture_status(&row), "To check");
        row.boxes = Some(0);
        assert_eq!(super::picture_status(&row), "No text found");
        row.marked = true;
        assert_eq!(super::picture_status(&row), "Has text");
        row.marked = false;
        row.boxes = Some(2);
        assert_eq!(super::picture_status(&row), "Has text");
        for (status, label) in [
            ("no-text", "No text"),
            ("keep", "Kept as is"),
            ("localized", "In English"),
            ("unreviewed", "Has text"),
        ] {
            row.status = status.into();
            assert_eq!(super::picture_status(&row), label);
        }
        row.boxes = None;
        assert_eq!(super::picture_status(&row), "To check");
    }

    #[gpui::test]
    fn rendered_preview_resizes_the_selected_box(cx: &mut gpui::TestAppContext) {
        cx.update(crate::init);
        let icon = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("assets/app-icon/app_icon_128.png");
        use gpui::{Context, Entity, Window, prelude::*};
        struct Host(Entity<BoxEditor>);
        impl Render for Host {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                gpui::div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .child(self.0.clone())
            }
        }
        let (host, cx) = cx.add_window_view(|_, cx| {
            Host(cx.new(|_| {
                BoxEditor::new(Picture {
                    original: icon,
                    english: None,
                    width: 128,
                    height: 128,
                    boxes: vec![],
                })
            }))
        });
        let editor = cx.update(|_, cx| host.read(cx).0.clone());
        cx.simulate_resize(size(px(640.), px(520.)));
        cx.run_until_parked();
        let area = cx.update(|_, cx| editor.read(cx).bounds.get());
        assert!(area.size.width > px(128.), "preview area {area:?}");
        let position = |x: f32, y: f32| {
            area.origin + point(area.size.width * (x / 128.), area.size.height * (y / 128.))
        };
        let mut drag = |from, to| {
            let left = gpui::MouseButton::Left;
            cx.simulate_mouse_down(from, left, Default::default());
            cx.simulate_mouse_move(to, left, Default::default());
            cx.simulate_mouse_up(to, left, Default::default());
        };
        drag(position(16., 16.), position(48., 48.));
        drag(position(48., 48.), position(96., 80.));
        cx.update(|_, cx| assert_eq!(editor.read(cx).picture.boxes, [[16, 16, 96, 80]]));
    }
    #[test]
    fn scaled_letterboxed_picture_creates_resizes_and_clamps_in_source_pixels() {
        let mut e = BoxEditor::new(Picture {
            original: "preview.png".into(),
            english: None,
            width: 800,
            height: 400,
            boxes: vec![],
        });
        let viewport = Bounds::new(point(px(100.), px(50.)), size(px(400.), px(400.)));
        e.bounds
            .set(ObjectFit::Contain.get_bounds(viewport, size(800u32.into(), 400u32.into())));
        let at = |x, y| point(px(x), px(y));
        e.down(at(120., 75.));
        assert!(e.selected.is_none());
        e.down(at(150., 175.));
        assert!(!e.apply_detection(vec![], 0), "preserve the active drag");
        e.finish(at(250., 225.));
        assert!(!e.apply_detection(vec![], 0), "preserve the completed box");
        assert_eq!(e.picture.boxes, [[100, 50, 300, 150]]);
        e.down(at(250., 225.));
        e.finish(at(350., 380.));
        assert_eq!(e.picture.boxes, [[100, 50, 500, 400]]);
        e.down(at(200., 200.));
        e.finish(at(0., 0.));
        assert_eq!(e.picture.boxes, [[0, 0, 400, 350]]);
        assert!(e.apply_detection(vec![[900, 450, -10, -5]], e.edit_revision));
        assert_eq!(e.picture.boxes, [[0, 0, 800, 400]]);
    }
}
