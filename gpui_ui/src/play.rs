//! The Play parts of the Overview: in-game tools, save backups, the game's folder and sharing.
use super::*;
use crate::forms::string;
use crate::workflows::{file_name, section};

impl Studio {
    /// The in-game tools switch, its keys and what it can do (Flutter's In-Game Tools card).
    pub(super) fn tools_rows(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let tools = &self.play["tools"];
        let on = tools["on"] == true;
        let pairs = |key: &str| -> Vec<(String, String)> {
            tools[key]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|pair| {
                    let pair = pair.as_array()?;
                    Some((
                        pair.first()?.as_str()?.to_owned(),
                        pair.get(1)?.as_str()?.to_owned(),
                    ))
                })
                .collect()
        };
        // The switch: a track with a knob, green when on.
        let switch = div()
            .id("tools-switch")
            .debug_selector(|| "tools-switch".into())
            .flex_none()
            .w(px(46.))
            .h(px(26.))
            .p(px(3.))
            .rounded_full()
            .cursor_pointer()
            .bg(if on {
                cx.theme().success
            } else {
                cx.theme().secondary_active
            })
            .flex()
            .when(on, |d| d.justify_end())
            .child(div().size(px(20.)).rounded_full().bg(gpui::white()))
            .on_click(cx.listener(move |s, _, w, cx| {
                crate::session::click(cx, "Tools panel switch");
                let Some(game) = s.selected.clone() else {
                    return;
                };
                let done: &'static str = if on {
                    "In-game tools off"
                } else {
                    "In-game tools on. Press the key shown below in the game."
                };
                s.changed(
                    "set_play",
                    json!({"game": game, "game_tools": !on}),
                    done,
                    w,
                    cx,
                );
            }));
        let mut rows = vec![
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(div().font_weight(FontWeight::SEMIBOLD).child(if on {
                            "Tools panel is on"
                        } else {
                            "Tools panel is off"
                        }))
                        .child(detail(
                            cx,
                            "Cheats, speed and fixes for stuck games, inside the English copy only. \
                             Takes effect the next time you press Play.",
                        )),
                )
                .child(switch)
                .into_any_element(),
        ];
        let keys = pairs("keys");
        if on && !keys.is_empty() {
            let line: Vec<_> = keys
                .into_iter()
                .map(|(key, what)| format!("{key} {what}"))
                .collect();
            rows.push(detail(cx, line.join("  ·  ")).into_any_element());
        }
        rows
    }

    /// Back Up Now, the backups folder, and every backup with its own Restore.
    pub(super) fn backup_rows(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let p = &self.play;
        let n = p["backup_count"].as_u64().unwrap_or(0);
        let folder = string(&p["backups_dir"]).to_owned();
        let mut rows = vec![
            div()
                .flex()
                .flex_col()
                .items_start()
                .gap_2()
                .child(detail(
                    cx,
                    match n {
                        0 => "No backups yet".to_owned(),
                        1 => "1 backup".to_owned(),
                        n => format!("{n} backups"),
                    },
                ))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .child(self.quiet_action_button("Back Up Saves", "backup", cx))
                        .when(!folder.is_empty(), |d| {
                            d.child(crate::show_in_files(cx, "show-backups", folder, false))
                        }),
                )
                .into_any_element(),
        ];
        for (i, b) in p["backups"].as_array().into_iter().flatten().enumerate() {
            let name = string(&b["name"]).to_owned();
            let time = b["time"].as_str().unwrap_or(&name).to_owned();
            let files = b["files"].as_u64().unwrap_or(0);
            rows.push(
                div()
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap_2()
                    .child(detail(
                        cx,
                        format!("{time} · {files} file{}", if files == 1 { "" } else { "s" }),
                    ))
                    .child(
                        crate::button_with_id(cx, ("restore", i), "Restore".into()).on_click(
                            cx.listener(move |s, _, _, cx| {
                                s.restore_backup(name.clone(), time.clone(), cx)
                            }),
                        ),
                    )
                    .into_any_element(),
            );
        }
        rows
    }

    pub(super) fn restore_backup(&mut self, name: String, time: String, cx: &mut Context<Self>) {
        let Some(game) = self.selected.clone() else {
            return;
        };
        self.form(
            "Restore This Backup?",
            format!(
                "The saves from {time} replace the English copy's current saves. The current saves are backed up first."
            ),
            vec![],
            "Restore",
            move |s, _, w, cx| {
                s.changed(
                    "restore",
                    json!({"game": game, "name": name}),
                    "Backup restored",
                    w,
                    cx,
                )
            },
            cx,
        )
    }

    /// "Starting…" or "Running": the engine's answer, or the `game` events since it was read.
    pub(super) fn playing_state(&self) -> Option<&'static str> {
        let state = self.play["playing"].as_str().or_else(|| {
            self.selected
                .as_ref()
                .and_then(|game| self.playing.get(game))
                .map(String::as_str)
        })?;
        Some(if state == "starting" {
            "Starting…"
        } else {
            "Running"
        })
    }

    /// Under the Overview once there is an English copy: the game's folder and sharing, in-game tools, save backups.
    pub(super) fn play_cards(&self, _wide: bool, cx: &mut Context<Self>) -> Option<Div> {
        let p = &self.play;
        let copy = p["copy"].as_str()?.to_owned();
        let row = || div().flex().flex_wrap().items_center().gap_2();
        // the English usually goes into the game's own folder: there is no separate copy then
        let mut files = section(
            cx,
            if p["in_place"] == true {
                "Game Folder"
            } else {
                "English Copy"
            },
        )
        .child(div().min_w_0().child(detail(
            cx,
            match p["program"]["shown"].as_str() {
                Some(exe) => format!("Starts {exe} · {copy}"),
                None => copy.clone(),
            },
        )))
        .child(
            row()
                .child(crate::show_in_files(cx, "show-copy", copy, false))
                .child(self.quiet_action_button("Launch Settings", "launch", cx))
                .child(self.quiet_action_button("Export English Game ZIP", "zip", cx)),
        );
        if let Some(zip) = p["export"]["zip"].as_str() {
            files = files.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(div().child(detail(cx, format!("Game .zip · {}", file_name(zip)))))
                    .child(row().child(crate::show_in_files(cx, "show-zip", zip.to_owned(), true))),
            );
        }
        if let Some(zip) = p["patch"]["zip"].as_str() {
            files = files.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(div().min_w_0().child(detail(
                        cx,
                        format!("Patch · {} · {} files", file_name(zip), p["patch"]["files"]),
                    )))
                    .child(
                        row()
                            .child(crate::show_in_files(cx, "show-patch", zip.to_owned(), true))
                            .child(self.quiet_action_button("Install Patch…", "install", cx)),
                    ),
            );
        }
        // Tools on top; folder and save backups share one card below it.
        let files = files
            .child(
                div()
                    .mt_2()
                    .text_lg()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Save Backups"),
            )
            .children(self.backup_rows(cx));
        let mut cards = div().flex().flex_col().gap_4();
        if p["tools"].is_object() {
            cards = cards.child(section(cx, "In-Game Tools").children(self.tools_rows(cx)));
        }
        Some(cards.child(files))
    }
}
