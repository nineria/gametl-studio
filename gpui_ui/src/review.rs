use super::*;
use crate::forms::{Field, choices, options, string};

impl Studio {
    pub(super) fn changed(
        &self,
        method: &'static str,
        p: Value,
        label: &'static str,
        w: &Window,
        cx: &mut Context<Self>,
    ) {
        self.rpc(method, p, w, cx, move |s, _, w, cx| {
            s.message(label, cx);
            if matches!(method, "decide" | "approve" | "fix_punctuation" | "replace") {
                s.offer_undo(cx);
            }
            s.refresh_view(w, cx);
        });
    }
    /// The last message gets an Undo button (a change to many lines; see the engine's `undo`).
    pub(super) fn offer_undo(&mut self, cx: &mut Context<Self>) {
        self.undo_game = self.selected.clone();
        cx.notify();
    }
    /// Puts the lines back as they were before the last change to many lines.
    pub(super) fn undo_bulk(&mut self, w: &Window, cx: &mut Context<Self>) {
        let Some(game) = self.undo_game.take().or_else(|| self.selected.clone()) else {
            return;
        };
        self.rpc("undo", json!({"game": game}), w, cx, |s, _, w, cx| {
            s.message("Undone: the lines are back as they were", cx);
            s.refresh_view(w, cx);
        });
    }
    pub(super) fn more_action(
        &mut self,
        key: &str,
        game: String,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let params = json!({"game":game});
        match key {
            "metadata" => {
                let Some(g) = self.game(&game) else {
                    return;
                };
                let fields = vec![
                    Field::text(
                        "title",
                        "Game name",
                        g.title.as_deref().unwrap_or(""),
                        w,
                        cx,
                    ),
                    Field::text(
                        "tags",
                        "Tags, separated by commas",
                        &g.tags.join(", "),
                        w,
                        cx,
                    ),
                ];
                self.form(
                    "Game Details",
                    "",
                    fields,
                    "Save Details",
                    move |s, p, w, cx| {
                        s.rpc(
                            "rename",
                            json!({"game":game,"title":p["title"]}),
                            w,
                            cx,
                            move |s, _, w, cx| {
                                s.rpc(
                                    "set_tags",
                                    json!({"game":game,"tags":p["tags"]}),
                                    w,
                                    cx,
                                    |s, _, w, cx| {
                                        s.refresh_library(None, w, cx);
                                        s.refresh_view(w, cx)
                                    },
                                )
                            },
                        );
                    },
                    cx,
                )
            }
            "cover" => self.pick(
                false,
                true,
                "Choose Cover Picture",
                w,
                cx,
                move |s, path, w, cx| {
                    s.rpc(
                        "set_cover",
                        json!({"game":game,"path":path}),
                        w,
                        cx,
                        |s, _, w, cx| s.refresh_library(None, w, cx),
                    )
                },
            ),
            "reset_cover" => self.rpc("reset_cover", params, w, cx, |s, _, w, cx| {
                s.refresh_library(None, w, cx)
            }),
            "options" => self.rpc("options", params, w, cx, move |s, v, w, cx| {
                let fields = v["options"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|o| {
                        let (k, l) = (string(&o["key"]), string(&o["text"]));
                        if o["kind"] == "bool" {
                            Field::flag(k, l, o["value"] == true)
                        } else {
                            Field::text(
                                k,
                                l,
                                &o["value"]
                                    .as_str()
                                    .map(str::to_owned)
                                    .unwrap_or_else(|| o["value"].to_string()),
                                w,
                                cx,
                            )
                        }
                    })
                    .collect();
                s.form(
                    "Game Options",
                    string(&v["engine"]),
                    fields,
                    "Save Options",
                    move |s, p, w, cx| {
                        s.changed(
                            "set_options",
                            json!({"game":game,"values":p}),
                            "Options saved",
                            w,
                            cx,
                        )
                    },
                    cx,
                )
            }),
            "import_text" => self.pick(
                false,
                true,
                "Import Translations",
                w,
                cx,
                move |s, path, w, cx| {
                    s.rpc(
                        "import_translations",
                        json!({"game":game,"path":path}),
                        w,
                        cx,
                        |s, r, w, cx| {
                            s.message(
                                format!(
                                    "Imported {} translations · {} unmatched · {} invalid",
                                    r["applied"], r["unmatched"], r["invalid"]
                                ),
                                cx,
                            );
                            s.refresh_view(w, cx)
                        },
                    )
                },
            ),
            "export_text" => self.rpc("export_formats", json!({}), w, cx, move |s, r, _, cx| {
                let opts = |key: &str| {
                    r[key]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|v| (v["key"].clone(), string(&v["text"]).into()))
                        .collect()
                };
                let fields = vec![
                    Field::choice("format", "File format", json!("mtool"), opts("formats")),
                    Field::choice("which", "Include", json!("all"), opts("lines")),
                ];
                s.form(
                    "Export Translations",
                    "",
                    fields,
                    "Choose Destination",
                    move |s, mut p, w, cx| {
                        let ext = r["formats"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .find(|v| v["key"] == p["format"])
                            .and_then(|v| v["ext"].as_str())
                            .unwrap_or("json");
                        let name = if p["format"] == "mtool" {
                            "ManualTransFile.json".into()
                        } else {
                            format!("translations.{ext}")
                        };
                        s.save_path(&name, w, cx, move |s, path, w, cx| {
                            p["path"] = json!(path);
                            p["game"] = json!(game);
                            s.rpc("export_translations", p, w, cx, |s, r, _, cx| {
                                s.message(format!("Exported {} lines", r["count"]), cx)
                            });
                        })
                    },
                    cx,
                )
            }),
            "remove" => self.remove_dialog(game, w, cx),
            "launch" => {
                let p = &self.play;
                let mut fields = Vec::new();
                if let Some(program) = p["program"].as_object() {
                    let mut exe = options(&[("", "Automatic")]);
                    exe.extend(choices(&program["choices"]));
                    fields.push(Field::choice(
                        "launch_exe",
                        "Start program",
                        if program["mine"] == true {
                            program["shown"].clone()
                        } else {
                            json!("")
                        },
                        exe,
                    ));
                }
                if !p["tools"].is_null() {
                    fields.push(Field::flag(
                        "game_tools",
                        "Enable in-game tools",
                        p["tools"]["on"] == true,
                    ));
                }
                if !p["memory"].is_null() && p["memory"]["already"] != true {
                    fields.push(Field::flag(
                        "more_memory",
                        "Let this 32-bit game use more memory",
                        p["memory"]["on"] == true,
                    ));
                }
                if !p["japanese"].is_null() {
                    fields.push(Field::flag(
                        "japanese",
                        "Run in Japanese mode (fixes garbled text and missing files in older games)",
                        p["japanese"]["on"] == true,
                    ));
                }
                self.form(
                    "Launch Settings",
                    "",
                    fields,
                    "Save Settings",
                    move |s, mut p, w, cx| {
                        p["game"] = json!(game);
                        s.changed("set_play", p, "Launch settings saved", w, cx)
                    },
                    cx,
                )
            }
            "backup" => self.rpc("backup", params, w, cx, |s, r, w, cx| {
                s.message(
                    if r["made"] == true {
                        "Backup saved"
                    } else {
                        "Saves are already backed up"
                    },
                    cx,
                );
                s.refresh_view(w, cx)
            }),
            "zip" => self.save_path(
                self.play["export_name"].as_str().unwrap_or("English.zip"),
                w,
                cx,
                move |s, path, w, cx| {
                    s.task(
                        "Exporting English game",
                        "export_zip",
                        json!({"game":game,"path":path}),
                        w,
                        cx,
                    )
                },
            ),
            "install" => self.pick(
                true,
                false,
                "Choose game folder for the patch",
                w,
                cx,
                move |s, folder, w, cx| {
                    let p = json!({"game":game,"folder":folder});
                    s.rpc("install_check", p.clone(), w, cx, move |s, r, _, cx| {
                        if r["patch"] != true {
                            s.message("Build a patch first.", cx);
                            return;
                        }
                        s.form(
                            "Install Verified Patch?",
                            format!(
                                "{} {}",
                                if r["original"] == true {
                                    "Install into the original game folder? A backup is kept."
                                } else {
                                    "Install the patch into"
                                },
                                folder.display()
                            ),
                            vec![],
                            "Install Patch",
                            move |s, _, w, cx| {
                                s.task("Installing patch", "install_patch", p, w, cx)
                            },
                            cx,
                        )
                    })
                },
            ),
            "report" => {
                let capture = crate::report::snapshot(w);
                let description = match &capture {
                    Ok(_) => {
                        "Save a note and a screenshot of this window to your local session log."
                            .into()
                    }
                    Err(e) => {
                        format!("Window capture unavailable ({e}). You can still save a note.")
                    }
                };
                let mut fields = vec![Field::text("note", "What happened?", "", w, cx)];
                if capture.is_ok() {
                    fields.push(Field::flag(
                        "attach",
                        "Include this window screenshot",
                        true,
                    ));
                }
                self.form(
                    "Report a Problem",
                    description,
                    fields,
                    "Save Report",
                    move |s, mut p, w, cx| {
                        if p["attach"] == true {
                            p["png"] = json!(capture.ok());
                        }
                        p["page"] = json!(match s.tab {
                            Tab::Overview => "overview",
                            Tab::Text => "text",
                            Tab::Pictures => "pictures",
                        });
                        s.rpc("report", p, w, cx, |s, _, _, cx| {
                            s.message("Report saved to the session log", cx)
                        })
                    },
                    cx,
                )
            }
            e => self.message(format!("Unavailable action: {e}"), cx),
        }
    }
    fn remove_dialog(&self, game: String, w: &Window, cx: &mut Context<Self>) {
        let id = game.clone();
        self.request(move|e|Ok((e.call::<Vec<Value>>("remove_files",json!({"game":id}))?,e.call::<bool>("english_inside",json!({"game":id}))?)),
            move|s,result,_,cx|{
            let (files,inside)=match result{Ok(v)=>v,Err(e)=>{s.message(format!("{e:#}"),cx);return}};
            let mut fields=Vec::new();
            if inside{fields.push(Field::flag("restore","Put the original Japanese files back",true));}
            for (i,f) in files.iter().enumerate(){
                fields.push(Field::flag(&format!("file{i}"),&format!("Move {} to Trash · {} ({})",string(&f["kind"]),string(&f["path"]),string(&f["size"])),false));
            }
            s.form("Remove From Library?","Choose the files to move to Trash. Unchecked files stay on disk.",fields,"Remove",move|s,p,w,cx|{
                let selected:Vec<_>=files.iter().enumerate().filter(|(i,_)|p[format!("file{i}")]==true).map(|(_,v)|v).collect();
                let original=selected.iter().find(|v|v["kind"]=="original").map(|v|string(&v["path"]).to_owned());
                let params=json!({"game":game,"restore":p["restore"]==true,"delete":selected.iter().map(|v|&v["path"]).collect::<Vec<_>>()});
                let remove=move|s:&mut Studio,w:&mut Window,cx:&mut Context<Studio>|s.rpc("remove",params,w,cx,|s,r,w,cx|{
                    s.refresh_library(None,w,cx);
                    if let Some(left)=r["left"].as_array().filter(|l|!l.is_empty()){
                        let paths=left.clone();let names=paths.iter().map(string).collect::<Vec<_>>().join("\n");
                        s.form("Files still on disk",format!("These files could not be moved to Trash. Permanently delete them?\n{names}"),vec![],"Delete Permanently",move|s,_,w,cx|s.rpc("delete_forever",json!({"paths":paths}),w,cx,|s,r,_,cx|{
                            let left=r["left"].as_array().cloned().unwrap_or_default();
                            if left.is_empty(){return s.message("Files deleted",cx)}
                            let names=left.iter().map(|p|format!("• {}",string(p))).collect::<Vec<_>>().join("\n");
                            s.info_form("Some files were kept",format!("These folders could not be deleted, maybe because the game is still running. Close it, then delete them yourself:\n{names}"),"OK",cx)
                        }),cx)
                    }else{s.message("Removed from library",cx)}
                });
                if let Some(path)=original{s.form("Delete Original Game?",format!("Move the original game folder {path} to Trash?"),vec![],"Delete Original",move|s,_,w,cx|remove(s,w,cx),cx)}else{remove(s,w,cx)}
            },cx)
        },w,cx)
    }
    pub(super) fn review_menu(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.navigate(
            Destination::Action(Box::new(|s, w, cx| {
                let shown = s.visible_lines(cx);
                let Some(&first) = shown.first() else { return };
                if let Some(e) = &s.editor
                    && !shown.contains(&e.index)
                {
                    s.go(Destination::Row(first), w, cx);
                }
                use crate::menus::item;
                let act = |key: &'static str| {
                    move |s: &mut Studio, w: &mut Window, cx: &mut Context<Studio>| {
                        s.review_action(key, w, cx)
                    }
                };
                s.open_menu(
                    "Text Tools",
                    vec![
                        item("info", "Line Details", act("details")),
                        item("rotate-ccw", "Translation History", act("history")),
                        None,
                        item("languages", "Translate Chosen Lines", act("select")),
                        item("square", "Leave Chosen Lines Untranslated", act("keep")),
                        item(
                            "circle-check",
                            "Mark Chosen Translations as Checked",
                            act("approve"),
                        ),
                        None,
                        item(
                            "languages",
                            "Translate This Group of Lines",
                            act("group_translate"),
                        ),
                        item("square", "Leave This Group Untranslated", act("group_keep")),
                        None,
                        item(
                            "square",
                            "Leave Matching Lines Untranslated",
                            act("keep_shown"),
                        ),
                        item(
                            "circle-check",
                            "Mark Matching Translations as Checked",
                            act("approve_shown"),
                        ),
                        None,
                        item("search", "Find and Replace…", act("replace")),
                        item("wand-sparkles", "Fix Punctuation", act("punctuation")),
                        None,
                        item("rotate-ccw", "Undo Last Change to Many Lines", act("undo")),
                    ],
                    w,
                    cx,
                );
            })),
            w,
            cx,
        )
    }
    pub(super) fn review_action(&mut self, key: &str, w: &mut Window, cx: &mut Context<Self>) {
        let (Some(game), Some(editor)) = (self.selected.clone(), self.editor.as_ref()) else {
            return;
        };
        let uid = &editor.rows[editor.index].uid;
        let visible = self.visible_lines(cx);
        let selected: Vec<usize> = if self.marked.is_empty() {
            vec![editor.index]
        } else {
            visible
                .iter()
                .copied()
                .filter(|i| self.marked.contains(i))
                .collect()
        };
        match key {
            "undo" => self.undo_bulk(w, cx),
            "group_translate" | "group_keep" => {
                let translate = key == "group_translate";
                self.rpc(
                    "line",
                    json!({"game":game,"uid":uid}),
                    w,
                    cx,
                    move |s, r, _, cx| {
                        let Some(group) = r["group"].as_str().filter(|g| !g.is_empty()) else {
                            s.message("This line has no group.", cx);
                            return;
                        };
                        let params =
                            json!({"game":game,"uids":[],"group":group,"translate":translate});
                        s.form(
                            if translate {
                                "Translate the Group?"
                            } else {
                                "Leave the Group Untranslated?"
                            },
                            format!("{group} · {} lines", r["group_size"]),
                            vec![],
                            "Apply",
                            move |s, _, w, cx| {
                                s.changed("decide", params, "Group decision saved", w, cx)
                            },
                            cx,
                        )
                    },
                )
            }
            "select" | "keep" | "approve" | "keep_shown" | "approve_shown" => {
                let targets = if key.ends_with("_shown") {
                    visible
                } else {
                    selected
                };
                let (allowed, title, empty): (&[&str], _, _) = match key {
                    "select" => (
                        &["decide", "kept"],
                        "Queue lines for translation?",
                        "Choose lines that need a decision or were kept in the original.",
                    ),
                    "keep" | "keep_shown" => (
                        &["todo", "decide"],
                        "Leave Untranslated?",
                        "No targeted lines are untranslated or awaiting a decision.",
                    ),
                    _ => (
                        &["done"],
                        "Mark as Checked?",
                        "No chosen lines have a translation waiting to be checked.",
                    ),
                };
                let uids: Vec<_> = targets
                    .iter()
                    .map(|i| &editor.rows[*i])
                    .filter(|r| allowed.contains(&r.state.as_str()))
                    .map(|r| &r.uid)
                    .collect();
                if uids.is_empty() {
                    self.message(empty, cx);
                    return;
                }
                let count = uids.len();
                let method = if key.starts_with("approve") {
                    "approve"
                } else {
                    "decide"
                };
                let params = json!({"game":game,"uids":uids,"translate":key=="select"});
                self.form(
                    title,
                    format!("{count} eligible out of {} targeted.", targets.len()),
                    vec![],
                    "Apply",
                    move |s, _, w, cx| {
                        s.rpc(method, params, w, cx, move |s, _, w, cx| {
                            s.message(format!("Lines updated: {count}"), cx);
                            s.offer_undo(cx);
                            s.refresh_view(w, cx);
                        })
                    },
                    cx,
                )
            }
            "history" => self.rpc(
                "history",
                json!({"game":game,"uid":uid}),
                w,
                cx,
                |s, v, _, cx| {
                    let history = v
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|r| {
                            format!(
                                "{} · {} · {}\n{}\n{}",
                                string(&r["at"]),
                                string(&r["origin"]),
                                string(&r["status"]),
                                string(&r["note"]),
                                string(&r["text"])
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    s.info_form(
                        "Translation History",
                        if history.is_empty() {
                            "No changes recorded.".into()
                        } else {
                            history
                        },
                        "Done",
                        cx,
                    )
                },
            ),
            "details" => self.rpc(
                "line",
                json!({"game":game,"uid":uid}),
                w,
                cx,
                |s, r, _, cx| {
                    let mut lines = vec![
                        string(&r["kind"]).to_owned(),
                        string(&r["speaker"]).into(),
                        string(&r["context"]).into(),
                    ];
                    for issue in r["issues"].as_array().into_iter().flatten() {
                        lines.push(format!(
                            "{}\n{}\n{}",
                            string(&issue["title"]),
                            string(&issue["detail"]),
                            string(&issue["fix"])
                        ));
                    }
                    s.info_form(
                        "Line Details",
                        lines
                            .into_iter()
                            .filter(|s| !s.is_empty())
                            .collect::<Vec<_>>()
                            .join("\n"),
                        "Done",
                        cx,
                    )
                },
            ),
            "punctuation" => self.form(
                "Fix Punctuation?",
                "Apply punctuation corrections to the game's translations.",
                vec![],
                "Fix Punctuation",
                move |s, _, w, cx| {
                    s.changed(
                        "fix_punctuation",
                        json!({"game":game}),
                        "Punctuation checked",
                        w,
                        cx,
                    )
                },
                cx,
            ),
            "replace" => {
                let ids = |rows: &[usize]| {
                    rows.iter()
                        .map(|i| editor.rows[*i].uid.clone())
                        .collect::<Vec<_>>()
                };
                let shown_uids = ids(&visible);
                let selected_uids = ids(&selected);
                let scoped = !self.marked.is_empty();
                let scope = if scoped {
                    "selected"
                } else if visible.len() < editor.rows.len() {
                    "shown"
                } else {
                    "all"
                };
                let fields = vec![
                    Field::text(
                        "find",
                        "Find",
                        self.text_query.read(cx).value().trim(),
                        w,
                        cx,
                    ),
                    Field::text("replace", "Replace with", "", w, cx),
                    Field::flag("regex", "Regular expression", false),
                    Field::flag("case", "Match case", false),
                    Field::flag("word", "Whole word", false),
                    Field::choice(
                        "scope",
                        "Search within",
                        json!(scope),
                        options(&[
                            ("all", "All lines in the game"),
                            ("shown", "Matching lines in the list"),
                            ("selected", "Selected lines"),
                        ]),
                    ),
                ];
                self.form(
                    "Find and Replace",
                    "Preview the changes before applying them.",
                    fields,
                    "Preview",
                    move |s, mut p, w, cx| {
                        p["game"] = json!(game);
                        match string(&p["scope"]) {
                            "selected" => p["uids"] = json!(selected_uids),
                            "shown" => p["uids"] = json!(shown_uids),
                            _ => {}
                        }
                        s.rpc("find_changes", p.clone(), w, cx, move |s, r, _, cx| {
                            let count = r["count"].as_u64().unwrap_or(0);
                            if count == 0 {
                                s.message("No matching translations", cx);
                                return;
                            }
                            let rows = r["preview"]
                                .as_array()
                                .into_iter()
                                .flatten()
                                .map(|v| format!("{} → {}", string(&v[0]), string(&v[1])))
                                .collect::<Vec<_>>()
                                .join("\n");
                            s.form(
                                format!(
                                    "Replace in {count} {}?",
                                    if count == 1 { "line" } else { "lines" }
                                ),
                                rows,
                                vec![],
                                "Replace",
                                move |s, _, w, cx| {
                                    s.rpc("replace", p, w, cx, |s, result, w, cx| {
                                        let mut message =
                                            format!("Lines changed: {}.", result["changed"]);
                                        if let Some(n) =
                                            result["problems"].as_u64().filter(|n| *n > 0)
                                        {
                                            message.push_str(&format!(
                                                " {n} need a translation check."
                                            ));
                                        }
                                        s.message(message, cx);
                                        s.offer_undo(cx);
                                        s.refresh_view(w, cx);
                                    })
                                },
                                cx,
                            )
                        });
                    },
                    cx,
                )
            }
            _ => {}
        }
    }
}
