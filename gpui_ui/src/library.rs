//! Adding games and choosing the library folder.
use super::*;
use crate::forms::{Field, choices, options, string};
use std::path::{Path, PathBuf};

impl Studio {
    pub(super) fn refresh_library(
        &self,
        select: Option<String>,
        w: &Window,
        cx: &mut Context<Self>,
    ) {
        self.request_global(
            Engine::library,
            move |s, result, w, cx| match result {
                Ok(lib) => {
                    let gone = s
                        .selected
                        .as_ref()
                        .is_some_and(|id| !lib.games.iter().any(|g| &g.id == id));
                    let next = select.or_else(|| {
                        if gone || s.selected.is_none() {
                            lib.games.first().map(|g| g.id.clone())
                        } else {
                            None
                        }
                    });
                    s.library = Some(lib);
                    if let Some(id) = next {
                        s.navigate(Destination::Page(id, Tab::Overview), w, cx)
                    } else if gone {
                        s.selected = None;
                        s.overview = None;
                        s.editor = None;
                        s.picture = None;
                        s.tab = Tab::Overview;
                        s.generation += 1;
                    }
                }
                Err(e) => s.message(format!("{e:#}"), cx),
            },
            w,
            cx,
        )
    }

    pub(super) fn pick(
        &self,
        folders: bool,
        has_file: bool,
        label: &'static str,
        w: &Window,
        cx: &mut Context<Self>,
        chosen: impl FnOnce(&mut Self, PathBuf, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let result = cx.prompt_for_paths(PathPromptOptions {
            files: has_file,
            directories: folders,
            multiple: false,
            prompt: Some(label.into()),
        });
        let generation = self.generation;
        cx.spawn_in(w, async move |this, cx| {
            let response = result.await;
            let _ = this.update_in(cx, |s, w, cx| {
                if generation != s.generation {
                    return;
                }
                match response {
                    Ok(Ok(Some(paths))) => {
                        if let Some(p) = paths.into_iter().next() {
                            chosen(s, p, w, cx)
                        }
                    }
                    Ok(Err(e)) => s.message(e.to_string(), cx),
                    _ => {}
                }
            });
        })
        .detach()
    }

    pub(super) fn save_path(
        &self,
        name: &str,
        w: &Window,
        cx: &mut Context<Self>,
        chosen: impl FnOnce(&mut Self, PathBuf, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let dir = self
            .library
            .as_ref()
            .map(|lib| Path::new(&lib.home))
            .unwrap_or(Path::new("."));
        let result = cx.prompt_for_new_path(dir, Some(name));
        let generation = self.generation;
        cx.spawn_in(w, async move |this, cx| {
            let response = result.await;
            let _ = this.update_in(cx, |s, w, cx| {
                if generation != s.generation {
                    return;
                }
                match response {
                    Ok(Ok(Some(p))) => chosen(s, p, w, cx),
                    Ok(Err(e)) => s.message(e.to_string(), cx),
                    _ => {}
                }
            });
        })
        .detach()
    }

    pub(super) fn add_menu(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        use crate::menus::item;
        let browse = |folder: bool| {
            move |s: &mut Studio, w: &mut Window, cx: &mut Context<Studio>| {
                s.pick(folder, !folder, "Choose Game", w, cx, |s, path, w, cx| {
                    s.check_add(path, w, cx)
                });
            }
        };
        self.open_menu(
            "Add Game",
            vec![
                item("folder-open", "Game Folder…", browse(true)),
                item("file-text", "Program or Catalog File…", browse(false)),
            ],
            w,
            cx,
        );
    }

    pub(super) fn check_add(&mut self, path: PathBuf, w: &Window, cx: &mut Context<Self>) {
        self.rpc(
            "check_game",
            json!({"path":path}),
            w,
            cx,
            move |s, v, w, cx| {
                if v["originals"] == true {
                    s.form(
                        "Add Game",
                        format!("{} has saved Japanese originals.", string(&v["title"])),
                        vec![Field::flag(
                            "use_originals",
                            "Use the Saved Japanese Files",
                            true,
                        )],
                        "Add Game",
                        move |s, opt, w, cx| {
                            s.task(
                                "Adding game",
                                "add",
                                json!({"path":path,"use_originals":opt["use_originals"]}),
                                w,
                                cx,
                            )
                        },
                        cx,
                    );
                } else {
                    s.task("Adding game", "add", json!({"path":path}), w, cx)
                }
            },
        );
    }

    pub(super) fn library_location(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.navigate(
            Destination::Action(Box::new(|s, _, cx| {
                let home = s
                    .library
                    .as_ref()
                    .map(|l| l.home.clone())
                    .unwrap_or_default();
                let mut actions = options(&[
                    ("open", "Open Current Library Folder"),
                    ("clean", "Review Missing Games"),
                    ("move", "Move all games into GameTL's game-libs folder"),
                ]);
                if std::env::var_os("GAMETL_HOME").is_none() {
                    actions.extend(options(&[
                        ("choose", "Choose Another Library…"),
                        ("default", "Use Default Library"),
                    ]));
                }
                s.form(
                    "Library folder",
                    home.clone(),
                    vec![Field::choice("action", "Action", json!("open"), actions)],
                    "Continue",
                    move |s, p, w, cx| match string(&p["action"]) {
                        "open" => cx.reveal_path(Path::new(&home)),
                        "move" => s.task("Moving games", "move_to_game_libs", json!({}), w, cx),
                        "clean" => s.rpc("missing_games", json!({}), w, cx, |s, r, _, cx| {
                            let names = r
                                .as_array()
                                .into_iter()
                                .flatten()
                                .map(|v| string(&v["title"]))
                                .collect::<Vec<_>>();
                            if names.is_empty() {
                                s.message("All game folders are present", cx);
                                return;
                            }
                            s.form(
                                "Remove Missing Library Entries?",
                                names.join("\n"),
                                vec![],
                                "Remove Entries",
                                |s, _, w, cx| {
                                    s.rpc("remove_missing", json!({}), w, cx, |s, r, w, cx| {
                                        s.message(format!("Removed {} entries", r["removed"]), cx);
                                        s.refresh_library(None, w, cx)
                                    })
                                },
                                cx,
                            )
                        }),
                        "choose" => s.pick(
                            true,
                            false,
                            "Choose library folder",
                            w,
                            cx,
                            |s, path, w, cx| s.switch_library(Some(&path), w, cx),
                        ),
                        _ => s.switch_library(None, w, cx),
                    },
                    cx,
                );
            })),
            w,
            cx,
        );
    }

    pub(super) fn switch_library(
        &mut self,
        path: Option<&Path>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.jobs_running.is_empty() {
            self.message("Wait for the running task before changing libraries.", cx);
            return;
        }
        if let Err(e) = engine::choose_library(path) {
            self.message(format!("{e:#}"), cx);
            return;
        }
        w.replace_root(cx, |w, cx| {
            let view = cx.new(|cx| Studio::new(w, cx));
            Root::new(view, w, cx)
        });
    }

    pub(super) fn library_filter(&self, w: &Window, cx: &mut Context<Self>) {
        self.rpc("library_view", json!({}), w, cx, |s, v, _, cx| {
            let tags = v["tags"].as_array().cloned().unwrap_or_default();
            let mut fields = vec![
                Field::choice("sort", "Order", v["sort"].clone(), choices(&v["sorts"])),
                Field::flag("all", "Match every selected tag", v["all"] == true),
            ];
            let mut names = vec![String::new()];
            names.extend(choices(&v["known"]).into_iter().map(|(_, name)| name));
            for (i, name) in names.iter().enumerate() {
                fields.push(Field::flag(
                    &format!("tag{i}"),
                    if name.is_empty() { "No tags" } else { name },
                    tags.contains(&json!(name)),
                ));
            }
            s.form(
                "Library Filters",
                "",
                fields,
                "Apply",
                move |s, opts, w, cx| {
                    let tags: Vec<_> = names
                        .into_iter()
                        .enumerate()
                        .filter_map(|(i, n)| (opts[format!("tag{i}")] == true).then_some(n))
                        .collect();
                    s.rpc(
                        "set_library_view",
                        json!({"sort":opts["sort"],"all":opts["all"],"tags":tags}),
                        w,
                        cx,
                        |s, _, w, cx| s.refresh_library(None, w, cx),
                    );
                },
                cx,
            );
        });
    }
}
