use super::{Destination, Engine, Job, Studio, Tab};
use gpui::{AppContext, TestAppContext, VisualTestContext};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::mpsc,
    time::{Duration, Instant},
};

/// Run queued engine work and its GPUI callbacks in order, including any follow-up reads.
fn settle(jobs: &mpsc::Receiver<Job>, engine: &mut anyhow::Result<Engine>, cx: &VisualTestContext) {
    while let Ok(job) = jobs.try_recv() {
        job(engine);
        cx.run_until_parked();
    }
}

fn window(
    app: &mut TestAppContext,
) -> (
    gpui::Entity<Studio>,
    &mut VisualTestContext,
    mpsc::Receiver<Job>,
) {
    app.update(super::init);

    let (sender, jobs) = mpsc::channel();
    let mut studio = None;
    let (_, cx) = app.add_window_view(|w, cx| {
        let view = cx.new(|cx| Studio::with_worker(sender, w, cx));
        studio = Some(view.clone());
        gpui_component::Root::new(view, w, cx)
    });
    cx.simulate_resize(gpui::size(gpui::px(980.), gpui::px(680.)));
    let studio = studio.unwrap();
    (studio, cx, jobs)
}

fn wait_task(
    studio: &gpui::Entity<Studio>,
    jobs: &mpsc::Receiver<Job>,
    engine: &mut anyhow::Result<Engine>,
    cx: &mut VisualTestContext,
) {
    let deadline = Instant::now() + Duration::from_secs(40);
    loop {
        cx.run_until_parked();
        settle(jobs, engine, cx);
        if cx.update(|_, cx| studio.read(cx).jobs_running.is_empty()) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for engine event"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    settle(jobs, engine, cx);
}

fn engine_command(dir: &Path) -> Command {
    let exe = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../target/release")
        .join(format!("gametl-engine{}", std::env::consts::EXE_SUFFIX));
    let mut cmd = Command::new(exe);
    cmd.env("GAMETL_HOME", dir.join("library"));
    // never the saved key: on a Mac each new build reading it asks for the Keychain password
    cmd.env("GAMETL_KEY_SERVICE", "gametl-studio-gpui-test");
    cmd
}

fn import_catalog(dir: &Path, name: &str, content: &str) {
    let path = dir.join(format!("{name}.json"));
    fs::write(&path, content).unwrap();
    let out = engine_command(dir)
        .arg("import")
        .arg(path)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
#[ignore = "build the release engine first (see the GPUI preview instructions)"]
fn edits_survive_navigation_and_an_engine_restart() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["Harbor", "Forest"] {
        import_catalog(dir.path(), name, r#"{"魔法の森":"","古い道具":""}"#);
    }
    let connect = || {
        Engine::spawn({
            let mut cmd = engine_command(dir.path());
            cmd.arg("api");
            cmd
        })
    };
    let mut engine = connect();
    let mut app = TestAppContext::single();
    let (studio, cx, jobs) = window(&mut app);
    settle(&jobs, &mut engine, cx);
    let (game, other) = cx.update(|_, cx| {
        let games = &studio.read(cx).library.as_ref().unwrap().games;
        (games[0].id.clone(), games[1].id.clone())
    });
    cx.update(|w, cx| studio.update(cx, |s, cx| s.open(game.clone(), Tab::Text, w, cx)));
    settle(&jobs, &mut engine, cx);
    cx.simulate_input("Healing herb · 薬草");
    cx.simulate_keystrokes("alt-down");
    cx.update(|_, cx| {
        assert!(
            studio.read(cx).saving,
            "Alt+Down should save the edited line"
        )
    });
    settle(&jobs, &mut engine, cx);
    cx.update(|_, cx| assert_eq!(studio.read(cx).editor.as_ref().unwrap().index, 1));
    cx.simulate_input("Medicinal herb · 草药");
    cx.update(|w, cx| {
        studio.update(cx, |s, cx| {
            s.navigate(Destination::Page(other.clone(), Tab::Overview), w, cx)
        })
    });
    settle(&jobs, &mut engine, cx);
    cx.update(|_, cx| assert_eq!(studio.read(cx).selected.as_ref(), Some(&other)));
    drop(engine);
    app.quit();

    let mut reopened = connect();
    assert!(
        reopened
            .as_mut()
            .unwrap()
            .lines(&other)
            .unwrap()
            .rows
            .iter()
            .all(|r| r.translation.is_empty())
    );
    let mut app = TestAppContext::single();
    let (studio, cx, jobs) = window(&mut app);
    settle(&jobs, &mut reopened, cx);
    cx.update(|w, cx| studio.update(cx, |s, cx| s.open(game, Tab::Text, w, cx)));
    settle(&jobs, &mut reopened, cx);
    cx.update(|_, cx| {
        let editor = studio.read(cx).editor.as_ref().unwrap();
        assert_eq!(
            editor.input.read(cx).value().as_str(),
            "Healing herb · 薬草"
        );
        assert_eq!(editor.rows[1].translation, "Medicinal herb · 草药");
    });
}

fn game_fixture(dir: &Path) -> (PathBuf, anyhow::Result<Engine>) {
    let game = dir.join("Harbor");
    for sub in ["data", "js", "img/titles1"] {
        fs::create_dir_all(game.join(sub)).unwrap();
    }
    for (name, content) in [
        ("js/rpg_core.js", "// v1.6.2"),
        ("js/plugins.js", "var $plugins = [];"),
        ("index.html", "<html></html>"),
        ("Game.exe", "MZ"),
        ("data/MapInfos.json", "[null]"),
        (
            "data/System.json",
            r#"{"gameTitle":"テスト","terms":{"messages":{},"commands":[],"basic":[],"params":[]}}"#,
        ),
        (
            "data/Items.json",
            r#"[null,{"id":1,"name":"回復薬です","description":"","price":10,"note":""}]"#,
        ),
    ] {
        fs::write(game.join(name), content).unwrap();
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    fs::copy(
        root.join("assets/app-icon/app_icon_128.png"),
        game.join("img/titles1/Title.png"),
    )
    .unwrap();
    let mut cmd = Command::new(
        root.join("../target/release")
            .join(format!("gametl-engine{}", std::env::consts::EXE_SUFFIX)),
    );
    // never the real saved key: with one, adding a game opens the Translate dialog
    cmd.arg("api")
        .env("GAMETL_HOME", dir.join("library"))
        .env("GAMETL_KEY_SERVICE", "gametl-studio-gpui-test");
    let mut engine = Engine::spawn(cmd);
    let _: Value = engine
        .as_mut()
        .unwrap()
        .call(
            "set_settings",
            json!({"english_in_place":false,"auto_find_text":false}),
        )
        .unwrap();
    (game, engine)
}

#[test]
#[ignore = "requires the release engine"]
fn next_to_check_respects_filters_marks_and_manual_navigation() {
    let dir = tempfile::tempdir().unwrap();
    let (game, mut engine) = game_fixture(dir.path());
    let files = game.join("img/titles1");
    for name in ["A_Menu.png", "B_Other.png", "C_Menu.png"] {
        fs::copy(files.join("Title.png"), files.join(name)).unwrap();
    }
    let mut app = TestAppContext::single();
    let (studio, cx, jobs) = window(&mut app);
    settle(&jobs, &mut engine, cx);
    cx.update(|w, cx| studio.update(cx, |s, cx| s.check_add(game, w, cx)));
    wait_task(&studio, &jobs, &mut engine, cx);
    cx.update(|w, cx| {
        studio.update(cx, |s, cx| {
            s.open(s.selected.clone().unwrap(), Tab::Pictures, w, cx)
        })
    });
    settle(&jobs, &mut engine, cx);
    cx.update(|w, cx| {
        studio.update(cx, |s, cx| {
            assert!(s.picture_rows()[0].path.ends_with("A_Menu.png"));
            s.picture_query
                .update(cx, |input, cx| input.set_value("  MENU  ", w, cx));
            assert!(s.picture_rows().iter().all(|r| r.thumbnail.is_none()));
            s.browse_pictures(w, cx);
        })
    });
    settle(&jobs, &mut engine, cx);
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        cx.run_until_parked();
        if cx.update(|_, cx| {
            studio
                .read(cx)
                .picture_rows()
                .iter()
                .all(|r| r.thumbnail.as_ref().is_some_and(|p| p.is_file()))
        }) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "thumbnail events did not reach the browser"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    cx.update(|w, cx| {
        studio.update(cx, |s, cx| {
            assert!(s.next_to_check(w, cx));
            assert!(!s.browse_pictures);
            assert!(
                s.picture_rows()[s.picture_index]
                    .path
                    .ends_with("C_Menu.png")
            );
            s.picture_action("has-text", w, cx);
        })
    });
    settle(&jobs, &mut engine, cx);
    cx.update(|w, cx| {
        studio.update(cx, |s, cx| {
            assert_eq!(
                s.picture_index, 0,
                "review wraps to the first matching picture"
            );
            s.picture_filter = "No text found".into();
            assert!(s.visible_pictures(cx).iter().all(|&i| {
                let r = &s.picture_rows()[i];
                !r.marked && r.boxes == Some(0)
            }));
            s.picture_filter = "Has text".into();
            assert!(s.next_to_check(w, cx));
            assert!(s.picture_rows()[s.picture_index].marked);
            s.picture_action("no-text", w, cx);
        })
    });
    settle(&jobs, &mut engine, cx);
    cx.update(|w, cx| {
        studio.update(cx, |s, cx| {
            assert_eq!(s.picture_rows()[s.picture_index].status, "no-text");
            assert!(
                !s.next_to_check(w, cx),
                "no pending picture matches Has text"
            );
            s.picture_filter = "To check".into();
            assert!(s.next_to_check(w, cx));
            assert_eq!(s.picture_index, 0);
            s.picture_action("keep", w, cx);
            // Moving before the mark returns must keep the user's new selection.
            s.load_picture(1, w, cx);
        })
    });
    settle(&jobs, &mut engine, cx);
    cx.update(|_, cx| {
        let s = studio.read(cx);
        assert_eq!(s.picture_rows()[0].status, "keep");
        assert!(
            s.picture_rows().iter().all(|r| r.thumbnail.is_some()),
            "list refresh returns cached thumbnails"
        );
        assert!(
            s.picture_rows()[s.picture_index]
                .path
                .ends_with("B_Other.png")
        );
        assert!(s.picture.is_some());
    });
}

/// Drive the same Studio entry points that the Overview and Pictures pages call.
/// Every file, including the game itself, belongs to the temporary library.
#[test]
#[ignore = "requires the release engine"]
fn import_edit_picture_check_and_build() {
    let dir = tempfile::tempdir().unwrap();
    let (game, mut engine) = game_fixture(dir.path());
    let original = fs::read(game.join("data/Items.json")).unwrap();
    let mut app = TestAppContext::single();
    let (studio, cx, jobs) = window(&mut app);
    settle(&jobs, &mut engine, cx);
    cx.update(|w, cx| studio.update(cx, |s, cx| s.check_add(game.clone(), w, cx)));
    wait_task(&studio, &jobs, &mut engine, cx);
    let id = cx.update(|_, cx| {
        let s = studio.read(cx);
        assert!(s.overview.is_some(), "overview {:?} {}", s.error, s.status);
        s.selected.clone().unwrap()
    });
    cx.update(|w, cx| studio.update(cx, |s, cx| s.open(id.clone(), Tab::Text, w, cx)));
    settle(&jobs, &mut engine, cx);
    let row = cx.update(|_, cx| {
        studio
            .read(cx)
            .editor
            .as_ref()
            .unwrap()
            .rows
            .iter()
            .position(|r| r.source == "回復薬です")
            .unwrap()
    });
    cx.update(|w, cx| studio.update(cx, |s, cx| s.navigate(Destination::Row(row), w, cx)));
    cx.simulate_input("Healing herb");
    cx.update(|w, cx| {
        studio.update(cx, |s, cx| {
            s.navigate(Destination::Page(id.clone(), Tab::Pictures), w, cx)
        })
    });
    settle(&jobs, &mut engine, cx);
    cx.update(|w, cx| {
        studio.update(cx, |s, cx| {
            let path = s.picture_rows()[0].path.clone();
            let found = json!({"event":"found","game":id,"path":path,"boxes":[[10,12,80,90]]});
            let mut other = found.clone();
            other["game"] = json!("other");
            s.event(other, w, cx);
            assert!(
                s.picture
                    .as_ref()
                    .unwrap()
                    .read(cx)
                    .picture
                    .boxes
                    .is_empty()
            );
            s.event(found, w, cx);
            assert_eq!(s.picture_rows()[0].boxes, Some(1));
            assert_eq!(
                s.picture.as_ref().unwrap().read(cx).picture.boxes,
                [[10, 12, 80, 90]]
            );
            s.picture_action("keep", w, cx);
        })
    });
    settle(&jobs, &mut engine, cx);
    cx.update(|w, cx| {
        studio.update(cx, |s, cx| {
            let row = &s.picture_rows()[0];
            assert_ne!(row.status, "unreviewed");
            s.event(
                json!({"event":"found","game":id,"path":row.path,"boxes":[[10,12,80,90]]}),
                w,
                cx,
            );
            assert!(
                s.picture
                    .as_ref()
                    .unwrap()
                    .read(cx)
                    .picture
                    .boxes
                    .is_empty()
            );
        })
    });
    // the game page's bar follows the running task, counted in lines when it says them
    cx.update(|w, cx| {
        studio.update(cx, |s, cx| {
            s.jobs_running.push(crate::ActiveTask {
                game: Some(id.clone()),
                label: "Translating".into(),
                progress: String::new(),
                share: 0.,
                build: false,
                play: false,
            });
            let progress = json!({"event":"progress","game":id,"stage":"chat","done":1,
                "total":10,"lines":25,"lines_total":100});
            s.event(progress, w, cx);
            assert_eq!(s.jobs_running.pop().unwrap().share, 0.25);
        })
    });
    for key in ["check", "build"] {
        cx.update(|w, cx| studio.update(cx, |s, cx| s.action(key, w, cx)));
        wait_task(&studio, &jobs, &mut engine, cx);
        cx.update(|_, cx| {
            assert!(
                studio.read(cx).status.ends_with("finished"),
                "{key}: {}",
                studio.read(cx).status
            )
        });
    }
    cx.update(|w, cx| studio.update(cx, |s, cx| s.open(id.clone(), Tab::Overview, w, cx)));
    settle(&jobs, &mut engine, cx);
    cx.update(|_, cx| {
        let play = &studio.read(cx).play;
        let copy = Path::new(play["copy"].as_str().expect("built English game"));
        assert!(
            fs::read_to_string(copy.join("data/Items.json"))
                .unwrap()
                .contains("Healing herb")
        );
        assert!(Path::new(play["patch"]["zip"].as_str().expect("built patch")).is_file());
    });
    assert_eq!(fs::read(game.join("data/Items.json")).unwrap(), original);
}

#[test]
#[ignore = "requires the release engine"]
fn edited_pngs_survive_repeat_export_and_import_into_the_open_preview() {
    let dir = tempfile::tempdir().unwrap();
    let (game, mut engine) = game_fixture(dir.path());
    let mut app = TestAppContext::single();
    let (studio, cx, jobs) = window(&mut app);
    settle(&jobs, &mut engine, cx);
    let wait = |engine: &mut anyhow::Result<Engine>,
                cx: &mut VisualTestContext,
                ready: &dyn Fn(&Studio) -> bool| {
        let until = Instant::now() + Duration::from_secs(30);
        loop {
            cx.run_until_parked();
            settle(&jobs, engine, cx);
            if cx.update(|_, cx| ready(studio.read(cx))) {
                return;
            }
            assert!(
                Instant::now() < until,
                "timed out: {}",
                cx.update(|_, cx| studio.read(cx).status.clone())
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    cx.update(|w, cx| studio.update(cx, |s, cx| s.check_add(game, w, cx)));
    wait(&mut engine, cx, &|s| {
        s.selected.is_some() && s.jobs_running.is_empty()
    });
    let id = cx.update(|_, cx| studio.read(cx).selected.clone().unwrap());
    cx.update(|w, cx| studio.update(cx, |s, cx| s.open(id.clone(), Tab::Pictures, w, cx)));
    settle(&jobs, &mut engine, cx);
    let transfers = dir.path().join("exports");
    fs::create_dir(&transfers).unwrap();
    let transfer =
        |method, params, engine: &mut anyhow::Result<Engine>, cx: &mut VisualTestContext| {
            cx.update(|w, cx| {
                studio.update(cx, |s, cx| {
                    s.status.clear();
                    s.start_picture_transfer(method, params, w, cx);
                })
            });
            wait(engine, cx, &|s| {
                s.status.starts_with("Exported ")
                    || s.status.starts_with("Imported ")
                    || s.status.contains("failed")
            });
            cx.update(|_, cx| {
                assert!(
                    !studio.read(cx).status.contains("failed"),
                    "{}",
                    studio.read(cx).status
                )
            });
        };
    let export = json!({"game":id,"folder":transfers,"only_text":false});
    transfer("export_pictures", export.clone(), &mut engine, cx);
    let folder = fs::read_dir(&transfers)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let manifest: Value =
        serde_json::from_slice(&fs::read(folder.join("gametl-pictures.json")).unwrap()).unwrap();
    let file = folder.join(manifest["pictures"][0]["file"].as_str().unwrap());
    let edited =
        fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/app-icon/app_icon_64.png"))
            .unwrap();
    fs::write(&file, &edited).unwrap();
    transfer("export_pictures", export, &mut engine, cx);
    assert_eq!(fs::read_dir(&transfers).unwrap().count(), 2);
    assert_eq!(fs::read(&file).unwrap(), edited);
    // An unreadable edit should be reported alongside the successfully imported edit.
    let mut manifest = manifest;
    let mut bad = manifest["pictures"][0].clone();
    bad["file"] = json!("damaged.png");
    manifest["pictures"].as_array_mut().unwrap().push(bad);
    fs::write(folder.join("damaged.png"), b"invalid picture").unwrap();
    fs::write(
        folder.join("gametl-pictures.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    transfer(
        "import_pictures",
        json!({"game":id,"folder":folder}),
        &mut engine,
        cx,
    );
    cx.update(|_, cx| {
        let s = studio.read(cx);
        assert!(s.status.starts_with("Imported 1 ·"), "{}", s.status);
        assert!(s.status.contains("problems 1"));
        assert!(s.activity.iter().any(|line| line.contains("damaged.png")));
        assert!(s.picture_english);
        assert_eq!(s.picture_rows()[s.picture_index].status, "localized");
        assert!(
            s.picture
                .as_ref()
                .unwrap()
                .read(cx)
                .picture
                .english
                .as_ref()
                .unwrap()
                .is_file()
        );
    });
}

#[test]
#[ignore = "requires the release engine"]
fn bulk_review_and_replace_respect_filtered_lines() {
    let dir = tempfile::tempdir().unwrap();
    import_catalog(
        dir.path(),
        "Harbor",
        r#"{"魔法の森":"","古い道具":"","薬草":""}"#,
    );
    let mut cmd = engine_command(dir.path());
    cmd.arg("api");
    let mut engine = Engine::spawn(cmd);
    let e = engine.as_mut().unwrap();
    let game = e.library().unwrap().games[0].id.clone();
    let rows = e.lines(&game).unwrap().rows;
    let manual = rows[1].uid.clone();
    e.save(&game, &manual, "OldForest").unwrap();
    let external = dir.path().join("ManualTransFile.json");
    fs::write(&external, json!({&rows[0].source: "OldHerb"}).to_string()).unwrap();
    let _: Value = e
        .call("import_translations", json!({"game":game,"path":external}))
        .unwrap();
    let mut app = TestAppContext::single();
    let (studio, cx, jobs) = window(&mut app);
    settle(&jobs, &mut engine, cx);
    cx.update(|w, cx| studio.update(cx, |s, cx| s.open(game.clone(), Tab::Text, w, cx)));
    settle(&jobs, &mut engine, cx);
    cx.update(|w, cx| {
        studio.update(cx, |s, cx| {
            s.go(Destination::Row(1), w, cx);
            s.marked.extend([0, 1, 2]);
            s.review_action("keep", w, cx);
            assert_eq!(
                s.form.as_ref().unwrap().description,
                "1 eligible out of 3 targeted."
            );
            s.submit_form(w, cx);
        })
    });
    settle(&jobs, &mut engine, cx);
    cx.update(|w, cx| {
        studio.update(cx, |s, cx| {
            let ed = s.editor.as_ref().unwrap();
            assert_eq!(ed.index, 1);
            assert_eq!(ed.rows[2].state, "kept");
            s.text_filter = "My edits".into();
            s.text_query
                .update(cx, |i, cx| i.set_value("  Old  ", w, cx));
            assert_eq!(s.visible_lines(cx), vec![1]);
            s.review_action("replace", w, cx);
            // The search term is prefilled. An empty replacement removes it.
            s.submit_form(w, cx);
        })
    });
    settle(&jobs, &mut engine, cx);
    cx.update(|w, cx| {
        studio.update(cx, |s, cx| {
            assert_eq!(s.form.as_ref().unwrap().title, "Replace in 1 line?");
            s.submit_form(w, cx);
        })
    });
    settle(&jobs, &mut engine, cx);
    let rows = engine.as_mut().unwrap().lines(&game).unwrap().rows;
    assert_eq!(rows[0].translation, "OldHerb");
    assert_eq!(rows[0].state, "done");
    assert_eq!(rows[1].translation, "Forest");
    assert_eq!(rows[1].state, "mine");
    cx.update(|w, cx| {
        studio.update(cx, |s, cx| {
            s.text_filter = "All".into();
            s.review_menu(w, cx);
            assert_eq!(s.editor.as_ref().unwrap().index, 0);
            s.review_action("approve_shown", w, cx);
            assert_eq!(
                s.form.as_ref().unwrap().description,
                "1 eligible out of 1 targeted."
            );
            s.submit_form(w, cx);
        })
    });
    settle(&jobs, &mut engine, cx);
    // The message offers Undo: the approved line is back as it was, then approved again.
    cx.update(|_, cx| assert!(studio.read(cx).undo_game.is_some()));
    cx.update(|w, cx| studio.update(cx, |s, cx| s.undo_bulk(w, cx)));
    settle(&jobs, &mut engine, cx);
    let e = engine.as_mut().unwrap();
    assert_eq!(e.lines(&game).unwrap().rows[0].state, "done");
    let _: Value = e
        .call("approve", json!({"game":game,"uids":[rows[0].uid]}))
        .unwrap();
    cx.update(|w, cx| studio.update(cx, |s, cx| s.action("todo", w, cx)));
    settle(&jobs, &mut engine, cx);
    cx.update(|_, cx| assert!(studio.read(cx).text_query.read(cx).value().is_empty()));
    let e = engine.as_mut().unwrap();
    assert_eq!(e.lines(&game).unwrap().rows[0].state, "mine");
    // Keeping the mixed selection must not mark either translated original as internal.
    for row in &rows[..2] {
        e.save(&game, &row.uid, "").unwrap();
    }
    assert!(
        e.lines(&game).unwrap().rows[..2]
            .iter()
            .all(|r| r.state == "todo")
    );
    // Those edits came after the last change to many lines: it can't be undone any more.
    let late = e.call::<Value>("undo", json!({"game":game})).unwrap_err();
    assert!(format!("{late:#}").contains("changed again"), "{late:#}");
}

#[test]
#[ignore = "requires the release engine"]
fn clear_translation_keeps_cancelled_draft_and_reports_line_counts() {
    let dir = tempfile::tempdir().unwrap();
    import_catalog(dir.path(), "Harbor", r#"{"薬草\n森\n": "", "森": ""}"#);
    let mut cmd = engine_command(dir.path());
    cmd.arg("api");
    let mut engine = Engine::spawn(cmd);
    let game = engine.as_mut().unwrap().library().unwrap().games[0]
        .id
        .clone();
    let rows = engine.as_mut().unwrap().lines(&game).unwrap().rows;
    engine
        .as_mut()
        .unwrap()
        .save(&game, &rows[0].uid, "Herb")
        .unwrap();
    drop(engine);

    for command in ["apply", "validate"] {
        let out = engine_command(dir.path())
            .arg(command)
            .arg(&game)
            .output()
            .unwrap();
        assert!(
            if command == "validate" {
                out.status.code() == Some(2)
            } else {
                out.status.success()
            },
            "{command}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let mut cmd = engine_command(dir.path());
    cmd.arg("api");
    let mut engine = Engine::spawn(cmd);

    let mut app = TestAppContext::single();
    let (studio, cx, jobs) = window(&mut app);
    settle(&jobs, &mut engine, cx);
    cx.update(|w, cx| studio.update(cx, |s, cx| s.open(game.clone(), Tab::Text, w, cx)));
    settle(&jobs, &mut engine, cx);
    cx.run_until_parked();
    let row = cx.update(|w, cx| {
        let mut row = 0;
        studio.update(cx, |s, cx| {
            row = s
                .editor
                .as_ref()
                .unwrap()
                .rows
                .iter()
                .position(|r| r.source == "薬草\n森\n")
                .unwrap();
            s.go(Destination::Row(row), w, cx);
            assert_eq!(s.editor.as_ref().unwrap().line_counts(cx), Some((1, 3)));
        });
        row
    });
    cx.update(|w, cx| {
        studio.update(cx, |s, cx| {
            s.editor
                .as_ref()
                .unwrap()
                .input
                .update(cx, |i, cx| i.set_value("Draft\nline\n", w, cx));
        })
    });
    cx.update(|_, cx| {
        studio.update(cx, |s, cx| {
            assert_eq!(s.editor.as_ref().unwrap().line_counts(cx), Some((3, 3)));
            s.clear_translation(cx);
            assert!(s.form.is_some());
        })
    });
    cx.run_until_parked();
    let cancel = cx
        .debug_bounds("Cancel")
        .expect("Cancel button is rendered");
    cx.simulate_click(
        gpui::point(
            cancel.origin.x + cancel.size.width / 2.,
            cancel.origin.y + cancel.size.height / 2.,
        ),
        gpui::Modifiers::default(),
    );
    cx.update(|_, cx| {
        studio.update(cx, |s, cx| {
            assert!(s.form.is_none());
            assert_eq!(
                s.editor.as_ref().unwrap().input.read(cx).value().as_str(),
                "Draft\nline\n"
            );
        })
    });
    assert_eq!(
        engine.as_mut().unwrap().lines(&game).unwrap().rows[row].translation,
        "Herb"
    );

    cx.update(|w, cx| {
        studio.update(cx, |s, cx| {
            s.editor
                .as_ref()
                .unwrap()
                .input
                .update(cx, |i, cx| i.set_value("Draft\nline\n", w, cx));
            s.navigate(Destination::Stay, w, cx);
        })
    });
    settle(&jobs, &mut engine, cx);
    let rows = engine.as_mut().unwrap().lines(&game).unwrap().rows;
    assert_eq!(rows[row].translation, "Draft\nline\n");
    cx.update(|w, cx| {
        studio.update(cx, |s, cx| {
            assert_eq!(s.editor.as_ref().unwrap().line_counts(cx), None);
            s.clear_translation(cx);
            s.submit_form(w, cx);
        })
    });
    settle(&jobs, &mut engine, cx);
    let rows = engine.as_mut().unwrap().lines(&game).unwrap().rows;
    assert!(rows[row].translation.is_empty());
    assert_eq!(rows[row].state, "todo");
    cx.update(|w, cx| {
        studio.update(cx, |s, cx| {
            s.go(Destination::Row(1 - row), w, cx);
            assert_eq!(s.editor.as_ref().unwrap().index, 1 - row);
            assert_eq!(s.editor.as_ref().unwrap().line_counts(cx), None);
        })
    });
}

#[test]
#[ignore = "requires the release engine"]
fn translate_review_restart_and_stop() {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;

    let dir = tempfile::tempdir().unwrap();
    import_catalog(dir.path(), "Harbor", r#"{"魔法の森":"","回復薬":""}"#);
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let (pending, received) = mpsc::channel();
    let (release, resume) = mpsc::channel();
    let mut cmd = engine_command(dir.path());
    cmd.arg("api").env("OPENROUTER_API_KEY", "test-only").env(
        "GAMETL_OPENROUTER_BASE",
        format!("http://{}", listener.local_addr().unwrap()),
    );
    let mut engine = Engine::spawn(cmd);
    let e = engine.as_mut().unwrap();
    let game = e.library().unwrap().games[0].id.clone();
    let rows = e.lines(&game).unwrap().rows;
    e.save(&game, &rows[0].uid, "My edit").unwrap();
    let server = std::thread::spawn(move || {
        let mut chats = 0;
        while chats < 2 {
            let (mut socket, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(&mut socket);
            let mut request = String::new();
            reader.read_line(&mut request).unwrap();
            let mut size = 0;
            loop {
                let mut line = String::new();
                assert!(reader.read_line(&mut line).unwrap() > 0);
                if line == "\r\n" {
                    break;
                }
                if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    size = v.trim().parse().unwrap();
                }
            }
            let mut body = vec![0; size];
            reader.read_exact(&mut body).unwrap();
            let reply = if request.starts_with("GET /models ") {
                json!({"data":[{"id":"deepseek/deepseek-v4-pro","pricing":{"prompt":"0.000001","completion":"0.000002"}}]})
            } else {
                assert!(request.starts_with("POST /chat/completions "), "{request}");
                chats += 1;
                if chats == 2 {
                    pending.send(()).unwrap();
                    resume.recv_timeout(Duration::from_secs(15)).unwrap();
                }
                json!({"usage":{"cost":0.001},"choices":[{"message":{"content":"[\"Forest\"]"}}]})
            }.to_string();
            write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}", reply.len()).unwrap();
        }
    });

    let mut app = TestAppContext::single();
    let (studio, cx, jobs) = window(&mut app);
    settle(&jobs, &mut engine, cx);
    for restart in [false, true] {
        cx.update(|w, cx| studio.update(cx, |s, cx| s.action("translate", w, cx)));
        settle(&jobs, &mut engine, cx);
        cx.update(|w, cx| {
            studio.update(cx, |s, cx| {
                let form = s.form.as_ref().unwrap();
                assert_eq!(form.title, "Translate Game");
                if !restart {
                    // one click: the price is in the dialog; Translate starts at once and builds the game after
                    assert!(
                        form.description.starts_with("Translate 1 line"),
                        "{}",
                        form.description
                    );
                    assert!(form.alt.is_some(), "Change Options");
                    s.submit_form(w, cx);
                    assert!(s.jobs_running.iter().any(|j| j.build));
                    // another job waits its turn, once
                    for _ in 0..2 {
                        s.task("Scanning game", "run", json!({"game":"other"}), w, cx);
                    }
                    assert_eq!(s.queue.len(), 1);
                    s.queue.clear();
                    return;
                }
                s.submit_form(w, cx);
                let review = s.form.as_ref().unwrap();
                assert!(review.description.contains("Estimated charge"));
                assert!(review.description.contains("clears 1 machine or imported"));
                assert!(
                    s.jobs_running.is_empty(),
                    "Reviewing the price must not start a task"
                );
                s.submit_form(w, cx);
            })
        });
        settle(&jobs, &mut engine, cx);
        if restart {
            received.recv_timeout(Duration::from_secs(15)).unwrap();
            cx.update(|w, cx| studio.update(cx, |s, cx| s.cancel_task(None, w, cx)));
            settle(&jobs, &mut engine, cx);
            cx.update(|_, cx| assert!(studio.read(cx).status.starts_with("Stopping")));
            release.send(()).unwrap();
        }
        wait_task(&studio, &jobs, &mut engine, cx);
        cx.update(|_, cx| {
            let status = &studio.read(cx).status;
            if restart {
                assert!(status.contains("Translation stopped"), "{status}");
            } else {
                // the English game was made after the translation
                assert!(
                    status.starts_with("Building English game") && status.ends_with("finished")
                );
            }
        });
    }
    server.join().unwrap();
    let rows = engine.as_mut().unwrap().lines(&game).unwrap().rows;
    assert_eq!(rows[0].translation, "My edit");
    assert_eq!(rows[1].translation, "Forest");
    engine
        .as_mut()
        .unwrap()
        .save(&game, &rows[1].uid, "Reviewed")
        .unwrap();
    cx.update(|w, cx| studio.update(cx, |s, cx| s.action("translate", w, cx)));
    settle(&jobs, &mut engine, cx);
    cx.update(|_, cx| {
        let s = studio.read(cx);
        assert!(s.form.is_none() && s.jobs_running.is_empty());
        assert!(s.status.contains("no lines queued"));
    });
}

#[test]
#[ignore = "requires the release engine"]
fn two_games_run_together_and_a_waiting_job_starts_by_itself() {
    let dir = tempfile::tempdir().unwrap();
    import_catalog(dir.path(), "Harbor", r#"{"森": "Forest"}"#);
    import_catalog(dir.path(), "Lantern", r#"{"灯": "Lamp"}"#);
    let mut cmd = engine_command(dir.path());
    cmd.arg("api");
    let mut engine = Engine::spawn(cmd);
    let mut app = TestAppContext::single();
    let (studio, cx, jobs) = window(&mut app);
    settle(&jobs, &mut engine, cx);
    cx.update(|w, cx| {
        studio.update(cx, |s, cx| {
            let games = &s.library.as_ref().unwrap().games;
            let ids = [games[0].id.clone(), games[1].id.clone()];
            for (game, action) in [(&ids[0], "check"), (&ids[1], "check"), (&ids[0], "scan")] {
                let params = json!({"game": game, "action": action});
                s.task("Working", "run", params, w, cx);
            }
            assert_eq!((s.jobs_running.len(), s.queue.len()), (2, 1));
        })
    });
    wait_task(&studio, &jobs, &mut engine, cx);
    cx.update(|_, cx| {
        let s = studio.read(cx);
        assert!(s.queue.is_empty());
        let finished = s.activity.iter().filter(|l| l.ends_with("finished"));
        assert_eq!(finished.count(), 3, "{:?}", s.activity);
    });
}

#[test]
#[ignore = "requires the release engine"]
fn session_log_records_games_pages_clicks_and_dialogs() {
    let dir = tempfile::tempdir().unwrap();
    import_catalog(dir.path(), "Harbor", r#"{"森": ""}"#);
    let mut cmd = engine_command(dir.path());
    cmd.arg("api");
    let mut engine = Engine::spawn(cmd);

    let mut app = TestAppContext::single();
    let (studio, cx, jobs) = window(&mut app);
    cx.update(|_, cx| {
        let jobs = studio.read(cx).jobs.clone();
        super::session::connect(cx, jobs)
    });
    settle(&jobs, &mut engine, cx);
    let game = cx.update(|_, cx| studio.read(cx).selected.clone().unwrap());
    cx.update(|w, cx| studio.update(cx, |s, cx| s.open(game.clone(), Tab::Text, w, cx)));
    settle(&jobs, &mut engine, cx);
    cx.run_until_parked();
    let menu = cx.debug_bounds("Game Menu").expect("Game menu is rendered");
    cx.simulate_click(menu.center(), gpui::Modifiers::default());
    settle(&jobs, &mut engine, cx);

    let log = fs::read_to_string(dir.path().join("library/logs/session.log")).unwrap();
    for line in [
        "[GAME] opened Harbor",
        "[PAGE] Overview (Harbor)",
        "[PAGE] Text (Harbor)",
        "[CLICK] Text: 'Game Menu'",
        "[DIALOG] menu opened | Game Menu",
    ] {
        assert!(log.contains(line), "{line} missing from:\n{log}");
    }
}

#[test]
#[ignore = "requires the release engine"]
fn library_shows_every_game_right_click_menu_and_escape() {
    let dir = tempfile::tempdir().unwrap();
    import_catalog(dir.path(), "Harbor", r#"{"森": ""}"#);
    import_catalog(dir.path(), "Lantern", r#"{"灯": ""}"#);
    let mut cmd = engine_command(dir.path());
    cmd.arg("api");
    let mut engine = Engine::spawn(cmd);
    let games = engine.as_mut().unwrap().library().unwrap().games;
    let harbor = games
        .iter()
        .find(|g| g.title.as_deref() == Some("Harbor"))
        .unwrap();
    let harbor = harbor.id.clone();
    let uid = engine.as_mut().unwrap().lines(&harbor).unwrap().rows[0]
        .uid
        .clone();
    engine
        .as_mut()
        .unwrap()
        .save(&harbor, &uid, "Forest")
        .unwrap();

    let mut app = TestAppContext::single();
    let (studio, cx, jobs) = window(&mut app);
    settle(&jobs, &mut engine, cx);
    cx.run_until_parked();
    // GPUI 0.2 never forgets debug bounds, so ask the list itself which games it shows.
    let shown = |cx: &mut VisualTestContext, name: &str| {
        cx.update(|_, cx| {
            let s = studio.read(cx);
            s.shown_games(cx)
                .iter()
                .any(|(_, g)| format!("game {}", g.title.as_deref().unwrap_or(&g.id)) == name)
        })
    };
    assert!(shown(cx, "game Harbor") && shown(cx, "game Lantern"));

    let lantern = cx.debug_bounds("game Lantern").unwrap().center();
    let lantern_id = games.iter().find(|g| g.id != harbor).unwrap().id.clone();
    cx.simulate_mouse_down(
        lantern,
        gpui::MouseButton::Right,
        gpui::Modifiers::default(),
    );
    cx.simulate_mouse_up(
        lantern,
        gpui::MouseButton::Right,
        gpui::Modifiers::default(),
    );
    settle(&jobs, &mut engine, cx);
    cx.update(|_, cx| {
        let s = studio.read(cx);
        assert_eq!(s.selected.as_deref(), Some(lantern_id.as_str()));
        assert_eq!(s.menu.as_ref().map(|m| m.title.as_ref()), Some("Game Menu"));
    });

    cx.update(|_, cx| {
        studio.update(cx, |s, cx| {
            s.menu = None;
            cx.notify();
        })
    });
    cx.simulate_resize(gpui::size(gpui::px(600.), gpui::px(680.)));
    cx.update(|w, cx| studio.update(cx, |s, cx| s.open(lantern_id.clone(), Tab::Text, w, cx)));
    settle(&jobs, &mut engine, cx);
    assert!(cx.update(|_, cx| studio.read(cx).tab == Tab::Text));
    cx.simulate_keystrokes("escape");
    assert!(cx.update(|_, cx| studio.read(cx).tab == Tab::Overview));
}

#[test]
#[ignore = "requires the release engine"]
fn overview_shows_languages_and_explore_tiles() {
    let dir = tempfile::tempdir().unwrap();
    import_catalog(dir.path(), "Harbor", r#"{"森": ""}"#);
    let mut cmd = engine_command(dir.path());
    cmd.arg("api");
    let mut engine = Engine::spawn(cmd);
    let game = engine.as_mut().unwrap().library().unwrap().games[0]
        .id
        .clone();
    let uid = engine.as_mut().unwrap().lines(&game).unwrap().rows[0]
        .uid
        .clone();
    engine
        .as_mut()
        .unwrap()
        .save(&game, &uid, "Forest")
        .unwrap();
    drop(engine);
    for command in ["apply", "validate"] {
        engine_command(dir.path())
            .arg(command)
            .arg(&game)
            .output()
            .unwrap();
    }
    let mut cmd = engine_command(dir.path());
    cmd.arg("api");
    let mut engine = Engine::spawn(cmd);

    let mut app = TestAppContext::single();
    let (studio, cx, jobs) = window(&mut app);
    settle(&jobs, &mut engine, cx);
    cx.run_until_parked();
    cx.update(|_, cx| {
        let s = studio.read(cx);
        let o = s.overview.as_ref().expect("overview loaded");
        assert!(!o.languages.source.is_empty() && !o.languages.target.is_empty());
    });
    for tile in ["tile Text", "tile Pictures"] {
        assert!(cx.debug_bounds(tile).is_some(), "{tile} is rendered");
    }

    // A tall window shows the whole home screen, tiles included.
    cx.simulate_resize(gpui::size(gpui::px(980.), gpui::px(1600.)));
    cx.run_until_parked();
    let text = cx.debug_bounds("tile Text").unwrap().center();
    cx.simulate_click(text, gpui::Modifiers::default());
    settle(&jobs, &mut engine, cx);
    assert!(cx.update(|_, cx| studio.read(cx).tab == Tab::Text));
}

#[test]
#[ignore = "requires the release engine"]
fn text_line_decisions_problem_card_menu_and_keys() {
    let dir = tempfile::tempdir().unwrap();
    import_catalog(
        dir.path(),
        "Harbor",
        r#"{"森\n林": "", "灯": "", "空": ""}"#,
    );
    let mut cmd = engine_command(dir.path());
    cmd.arg("api");
    let mut engine = Engine::spawn(cmd);

    let mut app = TestAppContext::single();
    let (studio, cx, jobs) = window(&mut app);
    settle(&jobs, &mut engine, cx);
    let game = cx.update(|_, cx| studio.read(cx).selected.clone().unwrap());
    cx.update(|w, cx| studio.update(cx, |s, cx| s.open(game.clone(), Tab::Text, w, cx)));
    settle(&jobs, &mut engine, cx);
    let row_of = |cx: &mut VisualTestContext, source: &str| {
        cx.update(|_, cx| {
            let e = studio.read(cx).editor.as_ref().unwrap();
            e.rows.iter().position(|r| r.source == source).unwrap()
        })
    };
    let state_of = |engine: &mut anyhow::Result<Engine>, row: usize| {
        engine.as_mut().unwrap().lines(&game).unwrap().rows[row]
            .state
            .clone()
    };
    let (two_lines, lamp, sky) = (row_of(cx, "森\n林"), row_of(cx, "灯"), row_of(cx, "空"));

    // A saved problem shows "What's wrong" on the line itself.
    cx.update(|w, cx| studio.update(cx, |s, cx| s.go(Destination::Row(two_lines), w, cx)));
    settle(&jobs, &mut engine, cx);
    cx.update(|w, cx| {
        studio.update(cx, |s, cx| {
            let input = s.editor.as_ref().unwrap().input.clone();
            input.update(cx, |i, cx| i.set_value("Forest", w, cx));
            s.navigate(Destination::Stay, w, cx);
        })
    });
    settle(&jobs, &mut engine, cx);
    cx.update(|_, cx| {
        let details = studio
            .read(cx)
            .editor
            .as_ref()
            .unwrap()
            .details()
            .cloned()
            .unwrap();
        let titles: Vec<_> = details["issues"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["title"].clone())
            .collect();
        assert!(
            titles.contains(&json!(super::editor::WRONG_LINE_COUNT)),
            "{titles:?}"
        );
    });
    assert!(cx.debug_bounds("issue card").is_some());

    // Keep Original on an untranslated line.
    cx.update(|w, cx| studio.update(cx, |s, cx| s.go(Destination::Row(sky), w, cx)));
    settle(&jobs, &mut engine, cx);
    let keep = cx.debug_bounds("Leave Untranslated").unwrap().center();
    cx.simulate_click(keep, gpui::Modifiers::default());
    settle(&jobs, &mut engine, cx);
    assert_eq!(state_of(&mut engine, sky), "kept");

    // "Shown to the player?" Translate It brings a kept line back.
    cx.update(|w, cx| {
        studio.update(cx, |s, cx| {
            s.go(Destination::Row(sky), w, cx);
            let e = s.editor.as_mut().unwrap();
            e.rows[e.index].state = "decide".into();
            s.decide_line(true, w, cx);
        })
    });
    settle(&jobs, &mut engine, cx);
    assert_eq!(state_of(&mut engine, sky), "todo");

    // Right-click a line: the line menu for it, Keep Original through the usual confirm.
    cx.run_until_parked();
    let lamp_row = cx.debug_bounds(match lamp {
        0 => "line 1",
        1 => "line 2",
        _ => "line 3",
    });
    let at = lamp_row.unwrap().center();
    cx.simulate_mouse_down(at, gpui::MouseButton::Right, gpui::Modifiers::default());
    cx.simulate_mouse_up(at, gpui::MouseButton::Right, gpui::Modifiers::default());
    settle(&jobs, &mut engine, cx);
    cx.update(|w, cx| {
        studio.update(cx, |s, cx| {
            assert_eq!(s.editor.as_ref().unwrap().index, lamp);
            assert_eq!(s.menu.as_ref().unwrap().title.as_ref(), "Line Menu");
            s.choose_menu(0, w, cx);
            assert_eq!(s.form.as_ref().unwrap().title, "Leave Untranslated?");
            s.submit_form(w, cx);
        })
    });
    settle(&jobs, &mut engine, cx);
    assert_eq!(state_of(&mut engine, lamp), "kept");

    // A clicked line keeps the keyboard in the list: ↓ moves on, Ctrl+F goes to the search.
    cx.run_until_parked();
    let first = cx.debug_bounds("line 1").unwrap().center();
    cx.simulate_click(first, gpui::Modifiers::default());
    settle(&jobs, &mut engine, cx);
    cx.simulate_keystrokes("down");
    settle(&jobs, &mut engine, cx);
    assert_eq!(
        cx.update(|_, cx| studio.read(cx).editor.as_ref().unwrap().index),
        1
    );
    cx.simulate_keystrokes("secondary-f");
    assert!(cx.update(|w, cx| {
        let query = studio.read(cx).text_query.clone();
        gpui::Focusable::focus_handle(query.read(cx), cx).is_focused(w)
    }));
}

#[test]
#[ignore = "requires the release engine"]
fn pictures_cover_rescan_scan_chip_agent_dialog_and_delete_key() {
    let dir = tempfile::tempdir().unwrap();
    let (game, mut engine) = game_fixture(dir.path());
    let mut app = TestAppContext::single();
    let (studio, cx, jobs) = window(&mut app);
    settle(&jobs, &mut engine, cx);
    cx.update(|w, cx| studio.update(cx, |s, cx| s.check_add(game, w, cx)));
    wait_task(&studio, &jobs, &mut engine, cx);
    let id = cx.update(|_, cx| studio.read(cx).selected.clone().unwrap());
    cx.update(|w, cx| studio.update(cx, |s, cx| s.open(id.clone(), Tab::Pictures, w, cx)));
    settle(&jobs, &mut engine, cx);
    assert!(cx.update(|_, cx| studio.read(cx).picture.is_some()));

    // Delete removes the chosen box.
    cx.update(|_, cx| {
        let picture = studio.read(cx).picture.clone().unwrap();
        picture.update(cx, |e, _| {
            e.picture.boxes.push([1, 1, 10, 10]);
            e.selected = Some(e.picture.boxes.len() - 1);
        });
    });
    let boxes = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| {
            studio
                .read(cx)
                .picture
                .clone()
                .unwrap()
                .read(cx)
                .picture
                .boxes
                .len()
        })
    };
    let before = boxes(cx);
    cx.simulate_keystrokes("delete");
    assert_eq!(boxes(cx), before - 1);

    // The open picture becomes the cover.
    cx.update(|w, cx| studio.update(cx, |s, cx| s.picture_action("cover", w, cx)));
    settle(&jobs, &mut engine, cx);
    let cover = cx.update(|_, cx| {
        let s = studio.read(cx);
        s.library
            .as_ref()
            .unwrap()
            .games
            .iter()
            .find(|g| g.id == id)
            .unwrap()
            .cover
            .clone()
    });
    assert!(cover.is_some_and(|c| c.is_file()));

    // Scan the game again runs the scan task.
    cx.update(|w, cx| studio.update(cx, |s, cx| s.picture_action("rescan", w, cx)));
    assert_eq!(
        cx.update(|_, cx| studio
            .read(cx)
            .jobs_running
            .first()
            .map(|j| j.label.clone()))
            .as_deref(),
        Some("Scanning game")
    );
    wait_task(&studio, &jobs, &mut engine, cx);

    // The text finder's progress shows as a chip on other pages and opens Pictures.
    cx.update(|w, cx| {
        studio.update(cx, |s, cx| {
            let scan = json!({"event":"scan","game":id,"state":"running","done":1,"total":4});
            s.event(scan, w, cx);
            s.open(id.clone(), Tab::Overview, w, cx);
        })
    });
    settle(&jobs, &mut engine, cx);
    cx.run_until_parked();
    let chip = cx
        .debug_bounds("scan chip")
        .expect("scan chip is shown")
        .center();
    cx.simulate_click(chip, gpui::Modifiers::default());
    settle(&jobs, &mut engine, cx);
    assert!(cx.update(|_, cx| studio.read(cx).tab == Tab::Pictures));
    assert!(cx.update(|_, cx| studio.read(cx).running_scan().is_none()));

    // The visible external-AI button prepares real files and shows a message to copy.
    cx.run_until_parked();
    let external = cx
        .debug_bounds("Translate With External AI…")
        .unwrap()
        .center();
    cx.simulate_click(external, Default::default());
    settle(&jobs, &mut engine, cx);
    cx.update(|w, cx| {
        studio.update(cx, |s, cx| {
            let form = s.form.as_ref().unwrap();
            assert_eq!(form.title, "Translate With External AI?");
            assert!(form.description.contains("whole PNG pictures"));
            s.submit_form(w, cx);
        })
    });
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        cx.run_until_parked();
        settle(&jobs, &mut engine, cx);
        if cx.update(|_, cx| {
            studio
                .read(cx)
                .form
                .as_ref()
                .is_some_and(|f| f.title == "Translate with an AI Agent")
        }) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "external AI handoff did not complete"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    cx.update(|w, cx| {
        studio.update(cx, |s, cx| {
            assert!(
                s.form
                    .as_ref()
                    .unwrap()
                    .description
                    .contains("Keep GameTL open")
            );
            s.submit_form(w, cx);
        })
    });
    let copied = cx
        .update(|_, cx| cx.read_from_clipboard().and_then(|c| c.text()))
        .unwrap();
    assert!(copied.contains("Please translate the text in the pictures"));
    assert!(copied.contains("Read "));
}

#[test]
#[ignore = "requires the release engine"]
fn play_page_status_tools_switch_and_backup_list() {
    let dir = tempfile::tempdir().unwrap();
    let (game, mut engine) = game_fixture(dir.path());
    let mut app = TestAppContext::single();
    let (studio, cx, jobs) = window(&mut app);
    cx.simulate_resize(gpui::size(gpui::px(980.), gpui::px(1600.)));
    settle(&jobs, &mut engine, cx);
    cx.update(|w, cx| studio.update(cx, |s, cx| s.check_add(game, w, cx)));
    wait_task(&studio, &jobs, &mut engine, cx);
    let id = cx.update(|_, cx| studio.read(cx).selected.clone().unwrap());
    cx.update(|w, cx| studio.update(cx, |s, cx| s.action("check", w, cx)));
    wait_task(&studio, &jobs, &mut engine, cx);
    cx.update(|w, cx| studio.update(cx, |s, cx| s.open(id.clone(), Tab::Overview, w, cx)));
    settle(&jobs, &mut engine, cx);
    // no English copy yet: Play builds it first and starts the game after
    cx.update(|w, cx| studio.update(cx, |s, cx| s.action("play", w, cx)));
    cx.update(|_, cx| {
        let s = studio.read(cx);
        assert_eq!(s.jobs_running[0].label, "Building English game");
        assert!(s.jobs_running[0].play && s.jobs_running[0].game.as_deref() == Some(id.as_str()));
    });
    // (the made-up game can't run: don't start it)
    cx.update(|_, cx| studio.update(cx, |s, _| s.jobs_running[0].play = false));
    wait_task(&studio, &jobs, &mut engine, cx);
    cx.update(|w, cx| studio.update(cx, |s, cx| s.open(id.clone(), Tab::Overview, w, cx)));
    settle(&jobs, &mut engine, cx);
    cx.run_until_parked();
    let play = |cx: &mut VisualTestContext| cx.update(|_, cx| studio.read(cx).play.clone());
    assert!(play(cx)["copy"].is_string(), "built English copy");
    for shown in ["show-copy", "show-patch", "show-backups"] {
        assert!(cx.debug_bounds(shown).is_some(), "{shown} is rendered");
    }

    // The tools switch on the page turns the in-game tools on and off.
    if play(cx)["tools"].is_object() {
        let was = play(cx)["tools"]["on"] == true;
        let switch = cx.debug_bounds("tools-switch").unwrap().center();
        cx.simulate_click(switch, gpui::Modifiers::default());
        settle(&jobs, &mut engine, cx);
        assert_eq!(play(cx)["tools"]["on"] == true, !was);
    }

    // A backup appears in the list with its own Restore, which asks first.
    let copy = PathBuf::from(play(cx)["copy"].as_str().unwrap());
    for saves in [copy.join("save"), copy.join("www/save")] {
        fs::create_dir_all(&saves).unwrap();
        fs::write(saves.join("file1.rpgsave"), "made-up save").unwrap();
    }
    cx.update(|w, cx| studio.update(cx, |s, cx| s.action("backup", w, cx)));
    settle(&jobs, &mut engine, cx);
    assert!(
        !play(cx)["backups"].as_array().unwrap().is_empty(),
        "a backup was made"
    );
    cx.run_until_parked();
    let restore = cx
        .debug_bounds("restore-0")
        .expect("one Restore per backup")
        .center();
    cx.simulate_click(restore, gpui::Modifiers::default());
    cx.update(|w, cx| {
        studio.update(cx, |s, cx| {
            assert_eq!(s.form.as_ref().unwrap().title, "Restore This Backup?");
            s.submit_form(w, cx);
        })
    });
    settle(&jobs, &mut engine, cx);
    assert_eq!(
        cx.update(|_, cx| studio.read(cx).status.clone()),
        "Backup restored"
    );
}

#[test]
#[ignore = "requires the release engine"]
fn translate_price_follows_choices_and_settings_show_key_and_library() {
    let dir = tempfile::tempdir().unwrap();
    import_catalog(dir.path(), "Harbor", r#"{"森": ""}"#);
    let mut cmd = engine_command(dir.path());
    // Never the real saved key or OpenRouter: an empty test entry and a closed port.
    cmd.arg("api")
        .env("GAMETL_KEY_SERVICE", "gametl-studio-gpui-test")
        .env("GAMETL_OPENROUTER_BASE", "http://127.0.0.1:9")
        .env_remove("OPENROUTER_API_KEY");
    let mut engine = Engine::spawn(cmd);
    let mut app = TestAppContext::single();
    let (studio, cx, jobs) = window(&mut app);
    settle(&jobs, &mut engine, cx);
    let game = cx.update(|_, cx| studio.read(cx).selected.clone().unwrap());

    let info = json!({
        "lines": 10, "done": 3, "characters": 120, "key": true,
        "model": "a", "mode": "chat", "source": "Auto-detect", "target": "English", "detected": "Japanese",
        "sources": ["Auto-detect", "Japanese"], "targets": ["English"],
        "models": [{"id": "a", "name": "Alpha", "default": true,
                    "chat": 0.5, "batch": 0.8, "redo_chat": 0.9, "redo_batch": 1.2}]
    });
    let live = |cx: &mut VisualTestContext, change: Value| {
        cx.update(|_, cx| {
            let form = studio.read(cx).form.as_ref().unwrap();
            let mut values = form.values(cx);
            for (k, v) in change.as_object().unwrap() {
                values[k] = v.clone();
            }
            (form.live.as_ref().unwrap())(&values)
        })
    };
    cx.update(|_, cx| studio.update(cx, |s, cx| s.translation_choices(game.clone(), info, cx)));
    cx.run_until_parked();
    assert!(cx.debug_bounds("form live").is_some());
    let fast = live(cx, json!({}));
    assert!(
        fast.starts_with("About $0.50") && fast.contains("with Alpha · Fast"),
        "{fast}"
    );
    assert!(fast.contains("Batch costs more than Fast"), "{fast}");
    let batch_redo = live(cx, json!({"mode": "batch", "redo": true}));
    assert!(
        batch_redo.starts_with("About $1.20") && batch_redo.contains("including the 3 lines"),
        "{batch_redo}"
    );

    cx.update(|w, cx| {
        studio.update(cx, |s, cx| {
            s.form = None;
            s.settings(w, cx);
        })
    });
    settle(&jobs, &mut engine, cx);
    cx.update(|_, cx| {
        let form = studio.read(cx).form.as_ref().expect("Settings opened");
        assert_eq!(form.title, "Settings");
        assert!(
            form.description.contains("Library folder · "),
            "{}",
            form.description
        );
        assert!(
            form.description.contains("No key saved"),
            "{}",
            form.description
        );
    });
}

#[test]
#[ignore = "requires the release engine"]
fn page_shortcuts_settings_and_activity_buttons() {
    let dir = tempfile::tempdir().unwrap();
    import_catalog(dir.path(), "Harbor", r#"{"森": ""}"#);
    let mut cmd = engine_command(dir.path());
    cmd.arg("api")
        .env("GAMETL_KEY_SERVICE", "gametl-studio-gpui-test")
        .env("GAMETL_OPENROUTER_BASE", "http://127.0.0.1:9")
        .env_remove("OPENROUTER_API_KEY");
    let mut engine = Engine::spawn(cmd);
    let mut app = TestAppContext::single();
    let (studio, cx, jobs) = window(&mut app);
    settle(&jobs, &mut engine, cx);
    let tab = |cx: &mut VisualTestContext| cx.update(|_, cx| studio.read(cx).tab);

    for (keys, expected) in [
        ("secondary-2", Tab::Text),
        ("secondary-3", Tab::Pictures),
        ("secondary-1", Tab::Overview),
    ] {
        cx.update(|w, cx| studio.read(cx).focus.focus(w));
        cx.simulate_keystrokes(keys);
        settle(&jobs, &mut engine, cx);
        assert!(tab(cx) == expected, "{keys}");
    }

    cx.simulate_keystrokes("secondary-,");
    settle(&jobs, &mut engine, cx);
    assert_eq!(
        cx.update(|_, cx| studio.read(cx).form.as_ref().map(|f| f.title.clone())),
        Some("Settings".into())
    );
    cx.update(|_, cx| {
        studio.update(cx, |s, cx| {
            s.form = None;
            cx.notify();
        })
    });
    cx.update(|w, cx| studio.read(cx).focus.focus(w));
    cx.simulate_keystrokes("secondary-alt-l");
    cx.update(|_, cx| {
        studio.update(cx, |s, cx| {
            assert!(s.show_log);
            s.message("First line", cx);
            s.message("Second line", cx);
        })
    });
    cx.run_until_parked();
    let copy = cx.debug_bounds("activity-copy").unwrap().center();
    cx.simulate_click(copy, gpui::Modifiers::default());
    let copied = cx
        .update(|_, cx| cx.read_from_clipboard().and_then(|c| c.text()))
        .unwrap();
    assert!(
        copied.contains("First line") && copied.contains("Second line"),
        "{copied}"
    );
    let clear = cx.debug_bounds("activity-clear").unwrap().center();
    cx.simulate_click(clear, gpui::Modifiers::default());
    assert!(cx.update(|_, cx| studio.read(cx).activity.is_empty()));
}

#[test]
#[ignore = "requires the release engine"]
fn tag_chips_filter_the_library() {
    let dir = tempfile::tempdir().unwrap();
    import_catalog(dir.path(), "Harbor", r#"{"森": ""}"#);
    import_catalog(dir.path(), "Lantern", r#"{"灯": ""}"#);
    let mut cmd = engine_command(dir.path());
    cmd.arg("api");
    let mut engine = Engine::spawn(cmd);
    let games = engine.as_mut().unwrap().library().unwrap().games;
    let harbor = games
        .iter()
        .find(|g| g.title.as_deref() == Some("Harbor"))
        .unwrap()
        .id
        .clone();
    let _: Value = engine
        .as_mut()
        .unwrap()
        .call("set_tags", json!({"game": harbor, "tags": "RPG"}))
        .unwrap();

    let mut app = TestAppContext::single();
    let (studio, cx, jobs) = window(&mut app);
    settle(&jobs, &mut engine, cx);
    cx.run_until_parked();
    let titles = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| {
            let s = studio.read(cx);
            s.library
                .as_ref()
                .unwrap()
                .games
                .iter()
                .filter_map(|g| g.title.clone())
                .collect::<Vec<_>>()
        })
    };
    assert_eq!(titles(cx).len(), 2);
    let chip = cx
        .debug_bounds("tag-chip-0")
        .expect("the RPG chip")
        .center();
    cx.simulate_click(chip, gpui::Modifiers::default());
    settle(&jobs, &mut engine, cx);
    assert_eq!(titles(cx), vec!["Harbor".to_owned()]);
    cx.run_until_parked();
    let chip = cx.debug_bounds("tag-chip-0").unwrap().center();
    cx.simulate_click(chip, gpui::Modifiers::default());
    settle(&jobs, &mut engine, cx);
    assert_eq!(titles(cx).len(), 2);
}

#[test]
#[ignore = "requires the release engine"]
fn picture_shift_selection_and_context_menu_work_in_grid_and_sidebar() {
    let dir = tempfile::tempdir().unwrap();
    let (game, mut engine) = game_fixture(dir.path());
    let files = game.join("img/titles1");
    for name in ["A_Menu.png", "B_Other.png", "C_Menu.png", "D_Menu.png"] {
        fs::copy(files.join("Title.png"), files.join(name)).unwrap();
    }
    let mut app = TestAppContext::single();
    let (studio, cx, jobs) = window(&mut app);
    settle(&jobs, &mut engine, cx);
    cx.update(|w, cx| studio.update(cx, |s, cx| s.check_add(game, w, cx)));
    wait_task(&studio, &jobs, &mut engine, cx);
    cx.update(|w, cx| {
        studio.update(cx, |s, cx| {
            s.open(s.selected.clone().unwrap(), Tab::Pictures, w, cx);
        })
    });
    settle(&jobs, &mut engine, cx);
    cx.simulate_resize(gpui::size(gpui::px(1500.), gpui::px(1000.)));
    let shift = gpui::Modifiers {
        shift: true,
        ..Default::default()
    };
    let control = gpui::Modifiers {
        control: true,
        ..Default::default()
    };
    for browser in [true, false] {
        cx.update(|w, cx| {
            studio.update(cx, |s, cx| {
                s.picture_query
                    .update(cx, |input, cx| input.set_value("Menu", w, cx));
                s.clear_picks(cx);
                s.picture_index = 0;
                s.browse_pictures = browser;
                cx.notify();
            })
        });
        cx.run_until_parked();
        let (second_selector, third_selector) = if browser {
            ("picture tile 2", "picture tile 3")
        } else {
            ("sidebar picture 2", "sidebar picture 3")
        };
        let third = cx.debug_bounds(third_selector).unwrap().center();
        cx.simulate_click(third, shift);
        cx.update(|_, cx| {
            let s = studio.read(cx);
            assert_eq!(
                s.picture_picks.iter().copied().collect::<Vec<_>>(),
                [0, 2, 3]
            );
            assert_eq!(s.browse_pictures, browser);
            assert_eq!(s.picture_index, 0);
        });
        let second = cx.debug_bounds(second_selector).unwrap().center();
        cx.simulate_click(second, control);
        cx.update(|_, cx| {
            assert_eq!(
                studio
                    .read(cx)
                    .picture_picks
                    .iter()
                    .copied()
                    .collect::<Vec<_>>(),
                [0, 3]
            )
        });
        // Right-clicking a selected picture keeps the group; applying marks only that group.
        cx.simulate_mouse_down(third, gpui::MouseButton::Right, Default::default());
        cx.simulate_mouse_up(third, gpui::MouseButton::Right, Default::default());
        cx.run_until_parked();
        let mark = cx.debug_bounds("menu Mark as No Text").unwrap().center();
        cx.simulate_click(mark, Default::default());
        cx.update(|w, cx| {
            studio.update(cx, |s, cx| {
                assert_eq!(s.picture_picks.len(), 2);
                assert_eq!(
                    s.form.as_ref().unwrap().title,
                    "Apply to selected pictures?"
                );
                s.submit_form(w, cx);
                // Moving while the mark is being saved must not discard its list update.
                s.load_picture(1, w, cx);
            })
        });
        jobs.try_recv().unwrap()(&mut engine);
        cx.run_until_parked();
        // Move again after saving, while the follow-up list read is pending.
        cx.update(|w, cx| studio.update(cx, |s, cx| s.load_picture(0, w, cx)));
        settle(&jobs, &mut engine, cx);
        cx.update(|_, cx| {
            let s = studio.read(cx);
            assert_eq!(s.picture_index, 0);
            assert_eq!(s.picture_rows()[0].status, "no-text");
            assert_eq!(
                super::boxes::picture_status(&s.picture_rows()[0]),
                "No text"
            );
            assert_eq!(s.picture_rows()[3].status, "no-text");
            assert_eq!(s.picture_rows()[1].status, "unreviewed");
            assert_eq!(s.picture_rows()[2].status, "unreviewed");
        });
        // Right-clicking outside the selection targets just that picture.
        cx.run_until_parked();
        let second = cx.debug_bounds(second_selector).unwrap().center();
        cx.simulate_mouse_down(second, gpui::MouseButton::Right, Default::default());
        cx.simulate_mouse_up(second, gpui::MouseButton::Right, Default::default());
        cx.update(|_, cx| {
            studio.update(cx, |s, cx| {
                assert_eq!(s.picture_picks.iter().copied().collect::<Vec<_>>(), [2]);
                s.menu = None;
                s.picture_filter = "All".into();
                s.clear_picks(cx);
            })
        });
    }
}
