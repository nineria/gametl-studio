use super::*;
use crate::forms::{Field, options, string};

impl Studio {
    pub(super) fn picture_rows(&self) -> &[engine::PictureRow] {
        self.pictures.as_ref().map_or(&[], |p| p.rows.as_slice())
    }

    pub(super) fn visible_pictures(&self, cx: &App) -> Vec<usize> {
        let q = self.picture_query.read(cx).value().trim().to_lowercase();
        self.picture_rows()
            .iter()
            .enumerate()
            .filter(|(_, row)| {
                row.path.to_lowercase().contains(&q)
                    && match self.picture_filter.as_str() {
                        "Has text" => {
                            row.status == "unreviewed"
                                && (row.marked || row.boxes.is_some_and(|n| n > 0))
                        }
                        "No text found" => crate::boxes::picture_status(row) == "No text found",
                        "To check" => row.status == "unreviewed",
                        "Reviewed" => row.status != "unreviewed",
                        _ => true,
                    }
            })
            .map(|(i, _)| i)
            .collect()
    }

    pub(super) fn next_to_check(&mut self, w: &Window, cx: &mut Context<Self>) -> bool {
        let visible = self.visible_pictures(cx);
        let at = visible.partition_point(|&i| i <= self.picture_index);
        let next = visible[at..]
            .iter()
            .chain(&visible[..at])
            .copied()
            .find(|&i| {
                (i != self.picture_index || self.browse_pictures)
                    && self.picture_rows()[i].status == "unreviewed"
            });
        if let Some(index) = next {
            self.browse_pictures = false;
            if index != self.picture_index || self.picture.is_none() {
                self.load_picture(index, w, cx);
            } else {
                cx.notify();
            }
            true
        } else {
            self.message("No other unchecked picture matches this view.", cx);
            false
        }
    }

    pub(super) fn next_to_check_button(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        crate::primary_button(cx, "Next to Check").on_click(cx.listener(|s, _, w, cx| {
            s.next_to_check(w, cx);
        }))
    }

    pub(super) fn browse_pictures(&mut self, w: &Window, cx: &mut Context<Self>) {
        self.browse_pictures = true;
        cx.notify();
        self.request_thumbs(w, cx);
    }

    /// Asks the engine for the thumbnails it hasn't made yet; they arrive one by one as `thumb` events.
    pub(super) fn request_thumbs(&self, w: &Window, cx: &mut Context<Self>) {
        let missing: Vec<_> = self
            .picture_rows()
            .iter()
            .filter(|row| row.thumbnail.is_none())
            .map(|row| &row.path)
            .collect();
        if !missing.is_empty() {
            self.rpc(
                "thumbs",
                json!({"game": self.selected, "paths": missing}),
                w,
                cx,
                |_, _, _, _| {},
            );
        }
    }

    fn update_pictures(&self, reload: bool, w: &Window, cx: &mut Context<Self>) {
        let Some(game) = self.selected.clone() else {
            return;
        };
        let shown_game = game.clone();
        let generation = self.generation;
        self.request_global(
            move |e| e.pictures(&game),
            move |s, r, w, cx| {
                if s.tab != Tab::Pictures || s.selected.as_ref() != Some(&shown_game) {
                    return;
                }
                match r {
                    Ok(list) => {
                        s.set_picture_rows(list);
                        if reload && s.generation == generation {
                            s.load_picture(s.picture_index, w, cx)
                        }
                    }
                    Err(e) => s.message(format!("{e:#}"), cx),
                }
            },
            w,
            cx,
        );
    }

    fn set_picture_rows(&mut self, list: engine::Pictures) {
        let current = self.picture_rows().get(self.picture_index).map(|r| &r.path);
        let index = list
            .rows
            .iter()
            .position(|r| Some(&r.path) == current)
            .unwrap_or(0);
        let chosen: std::collections::HashSet<_> = self
            .picture_picks
            .iter()
            .filter_map(|&i| self.picture_rows().get(i).map(|r| &r.path))
            .collect();
        self.picture_picks = list
            .rows
            .iter()
            .enumerate()
            .filter(|(_, r)| chosen.contains(&r.path))
            .map(|(i, _)| i)
            .collect();
        self.picture_anchor = self
            .picture_anchor
            .and_then(|i| self.picture_rows().get(i))
            .and_then(|row| list.rows.iter().position(|r| r.path == row.path));
        self.picture_index = index;
        self.pictures = Some(list);
    }

    pub(super) fn picture_event(&mut self, v: &Value, w: &mut Window, cx: &mut Context<Self>) {
        if self.tab != Tab::Pictures || self.selected.as_deref() != v["game"].as_str() {
            return;
        }
        if let Some(p) = self.pictures.as_mut() {
            match string(&v["event"]) {
                "thumb" => {
                    if let (Some(path), Some(file)) = (v["path"].as_str(), v["file"].as_str())
                        && let Some(row) = p.rows.iter_mut().find(|r| r.path == path)
                    {
                        row.thumbnail = Some(file.into());
                    }
                }
                "scan" => p.scan = v.clone(),
                "found" => {
                    if let Some((index, row)) = p
                        .rows
                        .iter_mut()
                        .enumerate()
                        .find(|(_, r)| Some(r.path.as_str()) == v["path"].as_str())
                    {
                        row.boxes = v["boxes"]
                            .as_array()
                            .map(Vec::len)
                            .or_else(|| v["boxes"].as_u64().map(|n| n as usize));
                        if index == self.picture_index
                            && row.status == "unreviewed"
                            && row.boxes.is_some_and(|count| count > 0)
                        {
                            if let Some(pic) = &self.picture {
                                let current = pic.read(cx);
                                if current.picture.english.is_none()
                                    && current.picture.boxes.is_empty()
                                    && let Ok(boxes) = serde_json::from_value(v["boxes"].clone())
                                {
                                    pic.update(cx, |editor, cx| {
                                        if editor.apply_detection(boxes, 0) {
                                            cx.notify();
                                        }
                                    });
                                }
                            } else if self.loading {
                                // The in-flight preview may predate the saved detection.
                                self.load_picture(index, w, cx);
                            }
                        }
                    }
                }
                "redraw" => {
                    if let Some(path) = v["path"].as_str()
                        && (v["state"] == "done" || v["state"] == "failed")
                    {
                        if p.rows
                            .get(self.picture_index)
                            .is_some_and(|r| r.path == path)
                        {
                            self.refresh_picture_result(w, cx);
                        }
                        self.update_pictures(false, w, cx);
                    }
                }
                "agent" => {
                    p.agent = v["active"] == true;
                    if let Some(paths) = v["new"].as_array().filter(|paths| !paths.is_empty()) {
                        let current = p.rows.get(self.picture_index).map(|r| r.path.as_str());
                        if paths.iter().any(|path| path.as_str() == current) {
                            self.refresh_picture_result(w, cx);
                        }
                        self.update_pictures(false, w, cx);
                    }
                }
                "transfer"
                    if v["state"] == "done"
                        && v["kind"] == "import"
                        && v["result"]["imported"]
                            .as_array()
                            .is_some_and(|a| !a.is_empty()) =>
                {
                    self.refresh_picture_result(w, cx);
                    self.update_pictures(false, w, cx);
                }
                _ => {}
            }
        }
    }

    pub(super) fn picture_tools(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        use crate::menus::item;
        let Some(p) = &self.pictures else { return };
        let agent = p.agent;
        let act = |key: &'static str| {
            move |s: &mut Studio, w: &mut Window, cx: &mut Context<Studio>| {
                s.picture_action(key, w, cx)
            }
        };
        self.open_menu(
            "Picture Tools",
            vec![
                item("wand-sparkles", "Draw English Text Locally", act("draw")),
                item("image", "Redraw Whole Picture…", act("whole")),
                None,
                item("scan-text", "Mark as Having Text", act("has-text")),
                item("square", "Mark as No Text", act("no-text")),
                item("circle-check", "Keep as Is", act("keep")),
                item("rotate-ccw", "Undo Last Change", act("undo")),
                item("refresh-cw", "Revert to Original", act("revert")),
                None,
                item("upload", "Export PNG Files", act("export")),
                item("download", "Import Edited PNG Files", act("import")),
                if agent {
                    item("square-stop", "Stop Watching for Edits", act("stopagent"))
                } else {
                    item("wand-sparkles", "Translate With External AI…", act("agent"))
                },
                item(
                    "refresh-cw",
                    "Reload Latest From External AI",
                    act("reloadagent"),
                ),
                None,
                item("image", "Use This Picture as the Game Cover", act("cover")),
                item(
                    "refresh-cw",
                    "Scan the Game Again for Pictures",
                    act("rescan"),
                ),
                item("scan-text", "Start Background Text Search", act("scan")),
                item(
                    "square-stop",
                    "Stop Background Text Search",
                    act("stopscan"),
                ),
                item(
                    "square",
                    "Mark Pictures With No Detected Text…",
                    act("mark-empty"),
                ),
            ],
            w,
            cx,
        )
    }

    pub(super) fn picture_action(&mut self, key: &str, w: &mut Window, cx: &mut Context<Self>) {
        let (Some(game), Some(row)) = (
            self.selected.clone(),
            self.picture_rows().get(self.picture_index),
        ) else {
            return;
        };
        let path = row.path.clone();
        let params = json!({"game":game,"path":path});
        match key {
            "find" => {
                let Some(pic) = self.picture.clone() else {
                    return;
                };
                let revision = pic.read(cx).edit_revision;
                self.rpc("find_text", params, w, cx, move |s, v, _, cx| {
                    let Ok(boxes) = serde_json::from_value::<Vec<[i32; 4]>>(v["boxes"].clone())
                    else {
                        s.message("The text finder returned invalid box coordinates.", cx);
                        return;
                    };
                    let count = boxes.len();
                    if let Some(row) = s
                        .pictures
                        .as_mut()
                        .and_then(|p| p.rows.iter_mut().find(|r| r.path == path))
                    {
                        row.boxes = Some(count);
                    }
                    if s.picture.as_ref() != Some(&pic) {
                        return;
                    }
                    if pic.update(cx, |editor, cx| {
                        let applied = editor.apply_detection(boxes, revision);
                        if applied {
                            cx.notify();
                        }
                        applied
                    }) {
                        s.picture_english = false;
                        s.message(
                            if count == 0 {
                                "No text found. Drag a box around any missed text.".into()
                            } else {
                                format!("Found {count} text areas. Check the boxes before redraw.")
                            },
                            cx,
                        );
                    } else {
                        s.message(
                            format!("Text search found {count} areas. Your box edits were kept."),
                            cx,
                        );
                    }
                })
            }
            "redraw" | "whole" => {
                let Some(pic) = &self.picture else { return };
                let boxes = pic.read(cx).picture.boxes.clone();
                let whole = key == "whole";
                if !whole && boxes.is_empty() {
                    self.message("Draw a box around the text first.", cx);
                    return;
                }
                self.rpc("image_model",params.clone(),w,cx,move|s,model,w,cx|{
                    let scope=if whole && boxes.is_empty(){"The full image will be uploaded and replaced."}else if whole{"The full image will be uploaded. Only the boxed areas will be replaced."}else{"Only crops from the drawn boxes will be uploaded."};
                    let field=Field::text("english","English wording (optional)","",w,cx);
                    s.form(if whole{"Send Whole Picture?"}else{"Redraw Boxed Text?"},format!("{path}\n{scope} OpenRouter charges for {}.",string(&model)),vec![field],if whole{"Send Whole Picture"}else{"Send Boxes"},move|s,p,w,cx|{
                        s.rpc("redraw",json!({"game":game,"path":path,"boxes":boxes,"whole":whole,"english":p["english"]}),w,cx,|s,_,_,cx|s.message("Picture queued for redraw",cx))
                    },cx)
                });
            }
            "draw" => {
                let Some(pic) = &self.picture else { return };
                let pic = pic.read(cx);
                let Some(area) = pic
                    .selected
                    .or_else(|| (pic.picture.boxes.len() == 1).then_some(0))
                    .and_then(|i| pic.picture.boxes.get(i))
                    .copied()
                else {
                    self.message("Select or draw a text box first.", cx);
                    return;
                };
                let fields = vec![
                    Field::text("text", "English text", "", w, cx),
                    Field::text("size", "Font size in pixels", "24", w, cx),
                    Field::text("color", "Text colour (hex)", "#ffffff", w, cx),
                    Field::choice(
                        "fill",
                        "Background",
                        json!("sample"),
                        options(&[
                            ("sample", "Sample Nearby Colour"),
                            ("none", "Keep Artwork"),
                            ("#000000ff", "Black"),
                        ]),
                    ),
                ];
                self.form("Draw English Text",path.clone(),fields,"Draw Text",move|s,p,w,cx|{
                    let Ok(size)=string(&p["size"]).parse::<u32>() else{s.message("Enter a whole number for font size.",cx);return};
                    s.picture_change("add_text",json!({"game":game,"path":path,"box":area,"text":p["text"],"size":size,"color":p["color"],"fill":p["fill"]}),w,cx)
                },cx);
            }
            "undo" | "revert" => {
                let (method, label) = if key == "undo" {
                    ("undo_picture", "Undo Last Change")
                } else {
                    ("revert_picture", "Revert to Original")
                };
                self.form(
                    label,
                    path,
                    vec![],
                    "Confirm",
                    move |s, _, w, cx| s.picture_change(method, params, w, cx),
                    cx,
                )
            }
            "keep" | "has-text" | "no-text" => {
                let params = json!({"game":game,"path":path,"status":key});
                let marked_game = game.clone();
                let generation = self.generation;
                self.request_global(
                    move |e| {
                        e.call::<Value>("mark_picture", params)?;
                        e.pictures(&marked_game)
                    },
                    move |s, result, w, cx| {
                        if s.tab != Tab::Pictures || s.selected.as_ref() != Some(&game) {
                            return;
                        }
                        match result {
                            Ok(list) => {
                                s.set_picture_rows(list);
                                if s.generation == generation
                                    && !s.browse_pictures
                                    && !s.next_to_check(w, cx)
                                {
                                    s.load_picture(s.picture_index, w, cx);
                                }
                            }
                            Err(e) => s.message(format!("{e:#}"), cx),
                        }
                    },
                    w,
                    cx,
                );
            }
            "cover" => {
                let Some(picture) = &self.picture else { return };
                let shown = &picture.read(cx).picture;
                let file = match (&shown.english, self.picture_english) {
                    (Some(english), true) => english.clone(),
                    _ => shown.original.clone(),
                };
                self.rpc(
                    "set_cover",
                    json!({"game": game, "path": file}),
                    w,
                    cx,
                    |s, _, w, cx| {
                        s.message("This picture is now the game's cover.", cx);
                        s.refresh_library(None, w, cx);
                    },
                )
            }
            "rescan" => self.action("scan", w, cx),
            "scan" | "stopscan" => self.picture_change(
                "picture_scan",
                json!({"game":game,"run":key=="scan"}),
                w,
                cx,
            ),
            "mark-empty" => self.review_empty_pictures(game, w, cx),
            "stopagent" => self.form(
                "Stop the Picture Handoff?",
                "GameTL will stop watching for finished pictures.",
                vec![],
                "Stop Watching",
                move |s, _, w, cx| {
                    s.rpc("agent_stop", params, w, cx, |s, _, _, cx| {
                        s.message("Stopped watching for edited pictures", cx)
                    })
                },
                cx,
            ),
            "reloadagent" => self.rpc("agent_reload", params, w, cx, |s, _, _, cx| {
                s.message("Looking for the latest pictures from the AI agent…", cx)
            }),
            "export" | "agent" => self.prepare_picture_export(game, key == "agent", w, cx),
            "import" => self.pick(
                true,
                false,
                "Choose the exported picture folder",
                w,
                cx,
                move |s, folder, _, cx| {
                    s.form(
                        "Import Edited PNG Files",
                        folder.display().to_string(),
                        vec![],
                        "Import",
                        move |s, _, w, cx| {
                            s.start_picture_transfer(
                                "import_pictures",
                                json!({"game":game,"folder":folder}),
                                w,
                                cx,
                            )
                        },
                        cx,
                    )
                },
            ),
            _ => {}
        }
    }

    fn review_empty_pictures(&self, game: String, w: &Window, cx: &mut Context<Self>) {
        self.rpc("mark_no_text_found",json!({"game":game,"dry":true}),w,cx,move|s,result,_,cx|{
            let mut paths=result["paths"].as_array().cloned().unwrap_or_default();
            if s.picture.as_ref().is_some_and(|p|!p.read(cx).picture.boxes.is_empty())
                && let Some(open)=s.picture_rows().get(s.picture_index){
                paths.retain(|p|p.as_str()!=Some(open.path.as_str()));
            }
            if paths.is_empty(){s.message("No unreviewed pictures have an empty text search result.",cx);return}
            let prompt=format!("The text search found no words in {} unreviewed pictures. It can miss small or decorative lettering.",paths.len());
            s.form("Mark Pictures as No Text?",prompt,vec![],"Mark as No Text",move|s,_,w,cx|{
                s.rpc("mark_no_text_found",json!({"game":game,"paths":paths}),w,cx,|s,result,w,cx|{
                    s.message(format!("Pictures marked as no text · {}",result["marked"]),cx);
                    s.update_pictures(false,w,cx)
                });
            },cx);
        })
    }

    fn prepare_picture_export(
        &self,
        game: String,
        handoff: bool,
        w: &Window,
        cx: &mut Context<Self>,
    ) {
        self.rpc("export_info",json!({"game":game}),w,cx,move|s,r,_,cx|{
            let total=r["todo"].as_u64().unwrap_or_default();
            let found=r["text"].as_u64().unwrap_or_default();
            if total==0 {s.message("Every picture has already been reviewed.",cx);return}
            let mut choices=vec![(json!(false),format!("All {total} pictures still to check"))];
            if found>0 {choices.push((json!(true),format!("{found} with detected text")));}
            let field=Field::choice("only_text","Include",json!(found>0),choices);
            let description=if handoff{
                "GameTL prepares whole PNG pictures, OCR hints and instructions to copy to Claude, Codex or another external AI. It watches for finished pictures and imports them automatically. A new handoff replaces the previous handoff folder. You choose whether to share it."
            }else{
                "GameTL creates a folder of editable PNGs and a manifest for importing your changes."
            };
            s.form(if handoff{"Translate With External AI?"}else{"Export PNG Files"},description,vec![field],if handoff{"Prepare Whole PNGs"}else{"Choose Folder"},move|s,p,w,cx|{
                let mut params=json!({"game":game,"only_text":p["only_text"]});
                if handoff{
                    s.start_picture_transfer("agent_start",params,w,cx);
                }else{
                    s.pick(true,false,"Export Pictures Here",w,cx,move|s,folder,w,cx|{
                        params["folder"]=json!(folder);
                        s.start_picture_transfer("export_pictures",params,w,cx)
                    });
                }
            },cx)
        })
    }

    pub(super) fn start_picture_transfer(
        &self,
        method: &'static str,
        params: Value,
        w: &Window,
        cx: &mut Context<Self>,
    ) {
        // The acknowledgement and completion event arrive independently. Only events set the status.
        self.rpc(method, params, w, cx, |_, _, _, _| {})
    }

    fn refresh_picture_result(&self, w: &Window, cx: &mut Context<Self>) {
        let (Some(game), Some(row)) = (
            self.selected.clone(),
            self.picture_rows().get(self.picture_index),
        ) else {
            return;
        };
        let path = row.path.clone();
        self.request(
            move |e| e.picture(&game, &path),
            |s, r, _, cx| match r {
                Ok(pic) => {
                    if s.picture.as_ref().is_some_and(|p| {
                        let previous = &p.read(cx).picture;
                        previous.original == pic.original && previous.english == pic.english
                    }) {
                        return;
                    }
                    s.picture_english = pic.english.is_some();
                    s.picture = Some(cx.new(|_| BoxEditor::new(pic)));
                }
                Err(e) => s.message(format!("{e:#}"), cx),
            },
            w,
            cx,
        )
    }

    fn picture_change(
        &self,
        method: &'static str,
        params: Value,
        w: &Window,
        cx: &mut Context<Self>,
    ) {
        let current = self
            .picture_rows()
            .get(self.picture_index)
            .map(|r| r.path.as_str());
        let affects_open = params["path"]
            .as_str()
            .is_some_and(|path| Some(path) == current)
            || params["paths"]
                .as_array()
                .is_some_and(|paths| paths.iter().any(|p| p.as_str() == current));
        let params_run = params["run"] == true;
        let game = self.selected.clone();
        let generation = self.generation;
        self.request_global(
            move |e| e.call::<Value>(method, params),
            move |s, result, w, cx| {
                let result = match result {
                    Ok(result) => result,
                    Err(e) => {
                        s.message(format!("{e:#}"), cx);
                        return;
                    }
                };
                if s.tab != Tab::Pictures || s.selected != game {
                    return;
                }
                let message = match method {
                    "redraw_many" => format!(
                        "Pictures queued · {}. Skipped · {}",
                        result["queued"], result["skipped"]
                    ),
                    "undo_picture" if result["undone"] == false => {
                        "No picture change to undo".into()
                    }
                    "picture_scan" if params_run => "Text search started".into(),
                    "picture_scan" => {
                        "Text search paused. Resume carries on where it stopped.".into()
                    }
                    "undo_picture" | "undo_pictures" => "Change undone".into(),
                    "revert_picture" | "revert_pictures" => "Back to the original picture".into(),
                    "mark_picture" | "mark_pictures" => "Picture marked".into(),
                    _ => "Done".into(),
                };
                s.message(message, cx);
                s.update_pictures(
                    affects_open && method != "redraw_many" && s.generation == generation,
                    w,
                    cx,
                )
            },
            w,
            cx,
        )
    }

    pub(super) fn batch_picture_tools(&mut self, cx: &mut Context<Self>) {
        let count = self.picture_picks.len();
        if count == 0 {
            return;
        }
        let items = options(&[
            ("has-text", "Mark as Having Text"),
            ("no-text", "Mark as No Text"),
            ("keep", "Keep as Is"),
            ("undo", "Undo Last Change"),
            ("revert", "Revert to Originals"),
            ("boxes", "Redraw Detected Boxes…"),
            ("whole", "Redraw Whole Pictures…"),
        ]);
        self.form(
            "Edit Selected Pictures",
            format!("{count} pictures selected"),
            vec![Field::choice("action", "Action", json!("has-text"), items)],
            "Continue",
            move |s, p, w, cx| {
                s.batch_picture_action(string(&p["action"]), w, cx);
            },
            cx,
        )
    }

    fn batch_picture_action(&mut self, action: &str, w: &Window, cx: &mut Context<Self>) {
        let Some(game) = self.selected.clone() else {
            return;
        };
        let paths: Vec<_> = self
            .picture_picks
            .iter()
            .filter_map(|i| self.picture_rows().get(*i))
            .map(|r| r.path.clone())
            .collect();
        let count = paths.len();
        if count == 0 {
            return;
        }
        if matches!(action, "boxes" | "whole") {
            let whole = action == "whole";
            self.rpc("image_model",json!({"game":game}),w,cx,move|s,m,_,cx|{
                    let scope=if whole{"Full images will be uploaded. Images without boxes will be replaced in full."}else{"Detected text crops will be uploaded. Pictures without detected text are skipped."};
                    s.form("Confirm AI Redraw",format!("{count} selected pictures. {scope} OpenRouter charges for {}.",string(&m)),vec![],if whole{"Send Whole Pictures"}else{"Send Crops"},move|s,_,w,cx|s.picture_change("redraw_many",json!({"game":game,"paths":paths,"whole":whole}),w,cx),cx)
                });
        } else {
            let method = match action {
                "undo" => "undo_pictures",
                "revert" => "revert_pictures",
                _ => "mark_pictures",
            };
            let params = json!({"game":game,"paths":paths,"status":action});
            // marks and undo can be changed back; reverting throws work away, so it still asks
            if !self.ask_first && action != "revert" {
                return self.picture_change(method, params, w, cx);
            }
            self.form(
                "Apply to selected pictures?",
                format!("{action} · {count} pictures"),
                vec![],
                "Apply",
                move |s, _, w, cx| s.picture_change(method, params, w, cx),
                cx,
            )
        }
    }
}

impl Studio {
    pub(super) fn picture_context_menu(&mut self, i: usize, w: &Window, cx: &mut Context<Self>) {
        use crate::menus::item;
        if self.picture_rows().get(i).is_none() {
            return;
        }
        if !self.picture_picks.contains(&i) {
            self.picture_picks.clear();
            self.picture_picks.insert(i);
            self.picture_anchor = Some(i);
        }
        let mut items = vec![
            item("image", "Open Picture", move |s, w, cx| {
                s.browse_pictures = false;
                s.load_picture(i, w, cx);
            }),
            None,
        ];
        for (icon, label, action) in [
            ("scan-text", "Mark as Having Text", "has-text"),
            ("square", "Mark as No Text", "no-text"),
            ("circle-check", "Keep as Is", "keep"),
            ("rotate-ccw", "Undo Last Change", "undo"),
            ("refresh-cw", "Revert to Originals", "revert"),
            ("wand-sparkles", "Redraw Detected Boxes…", "boxes"),
            ("image", "Redraw Whole Pictures…", "whole"),
        ] {
            items.push(item(icon, label, move |s, w, cx| {
                s.batch_picture_action(action, w, cx)
            }));
        }
        items.extend([
            None,
            item(
                "wand-sparkles",
                "Translate Unchecked With External AI…",
                |s, w, cx| s.picture_action("agent", w, cx),
            ),
            item("check", "Choose All Visible Pictures", |s, _, cx| {
                s.pick_visible(cx)
            }),
            item("x", "Clear Selection", |s, _, cx| s.clear_picks(cx)),
            None,
            item(
                if self.ask_first {
                    "square-check"
                } else {
                    "square"
                },
                "Ask Before Applying",
                |s, w, cx| {
                    s.ask_first = !s.ask_first;
                    s.rpc(
                        "set_settings",
                        json!({"ask_first": s.ask_first}),
                        w,
                        cx,
                        |_, _, _, _| {},
                    );
                },
            ),
        ]);
        self.open_menu(
            format!("{} pictures selected", self.picture_picks.len()),
            items,
            w,
            cx,
        );
    }
}
