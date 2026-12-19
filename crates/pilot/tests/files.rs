//! "Open that X file" opens the one file the words name: no model, no look
//! at a window. A fake file tree and a fake opener; nothing real is listed or opened.

mod common;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use common::*;
use wingsuit_decide::{FakeDecider, Router};
use wingsuit_hands::fake::{DriverCall, FakeDriver};
use wingsuit_llm::fake::FakeLlm;
use wingsuit_llm::router::LlmRouter;
use wingsuit_pilot::config::PilotConfig;
use wingsuit_pilot::events::PilotEvent;
use wingsuit_pilot::files::{Entry, Files, SearchRoot};
use wingsuit_pilot::pilot::{Pilot, PilotDeps};
use wingsuit_pilot::step::StepOutcome;
use wingsuit_pilot::ui::UiOut;
use wingsuit_pilot::web::{Browser, OpenMode, Opener};
use wingsuit_proto::clock::now_ns;
use wingsuit_proto::screen::{WindowInfo, WindowRef, WindowSnapshot};
use wingsuit_trace::{MemorySink, Tracer, names};

const HOME: &str = "/Users/sam";

/// Files and folders under [`HOME`]; a trailing `/` is a folder.
struct FakeFiles(Vec<&'static str>);

#[async_trait]
impl Files for FakeFiles {
    fn home(&self) -> PathBuf {
        HOME.into()
    }

    fn search_roots(&self) -> Vec<SearchRoot> {
        ["Desktop", "Documents", "Downloads", "WingsuitTests"]
            .into_iter()
            .map(|name| SearchRoot::listed(self.home().join(name)))
            .collect()
    }

    async fn list(&self, dir: &Path) -> Vec<Entry> {
        self.0
            .iter()
            .filter_map(|spec| {
                let path = Path::new(HOME).join(spec.trim_end_matches('/'));
                (path.parent() == Some(dir)).then(|| Entry {
                    path,
                    file: !spec.ends_with('/'),
                    dir: spec.ends_with('/'),
                    modified: SystemTime::UNIX_EPOCH + Duration::from_secs(1),
                })
            })
            .collect()
    }
}

fn swatch() -> FakeFiles {
    FakeFiles(vec![
        "Desktop/",
        "Downloads/",
        "WingsuitTests/",
        "WingsuitTests/blue-swatch.png",
        "WingsuitTests/red-swatch.png",
        "Desktop/slack.txt",
    ])
}

/// Records what it was asked to open.
#[derive(Default)]
struct FakeOpener {
    files: Mutex<Vec<(PathBuf, Option<String>)>>,
    modes: Mutex<Vec<OpenMode>>,
    pages: Mutex<usize>,
    shown: Mutex<Vec<WindowRef>>,
    replace_on_show: Mutex<Option<(Arc<FakeDriver>, WindowSnapshot)>>,
    on_file: Mutex<Option<(Arc<FakeDriver>, WindowSnapshot)>>,
    fails: bool,
}

#[async_trait]
impl Opener for FakeOpener {
    async fn window_exposed(&self, window: &WindowInfo) -> Result<bool, String> {
        // The article in this fixture has no covering windows.
        if window.on_screen {
            Ok(true)
        } else {
            Err("window is outside the current Space".into())
        }
    }

    async fn show_window(&self, window: &WindowInfo) -> Result<(), String> {
        self.shown.lock().unwrap().push(window.win);
        if let Some((driver, other)) = self.replace_on_show.lock().unwrap().take() {
            driver.add_window(other);
        }
        Ok(())
    }

    async fn open(
        &self,
        _url: &str,
        _browser: Option<Browser>,
        _mode: OpenMode,
    ) -> Result<(), String> {
        *self.pages.lock().unwrap() += 1;
        Ok(())
    }

    async fn open_file(
        &self,
        path: &Path,
        app: Option<&str>,
        mode: OpenMode,
    ) -> Result<(), String> {
        self.modes.lock().unwrap().push(mode);
        self.files
            .lock()
            .unwrap()
            .push((path.into(), app.map(String::from)));
        if self.fails {
            Err("The file does not exist".into())
        } else {
            if let Some((driver, win)) = self.on_file.lock().unwrap().take() {
                driver.add_window(win);
            }
            Ok(())
        }
    }
}

impl FakeOpener {
    fn files(&self) -> Vec<(PathBuf, Option<String>)> {
        self.files.lock().unwrap().clone()
    }
}

fn file_pilot_with(opener: Arc<FakeOpener>, cfg: PilotConfig, llm: Option<Arc<LlmRouter>>) -> P {
    with_files(opener, cfg, llm, Arc::new(swatch()), None)
}

fn with_files(
    opener: Arc<FakeOpener>,
    cfg: PilotConfig,
    llm: Option<Arc<LlmRouter>>,
    files: Arc<dyn Files>,
    facts: Option<Arc<dyn wingsuit_pilot::facts::MacFacts>>,
) -> P {
    with_file_ui(opener, cfg, llm, files, facts, |ui| ui)
}

fn with_file_ui(
    opener: Arc<FakeOpener>,
    cfg: PilotConfig,
    llm: Option<Arc<LlmRouter>>,
    files: Arc<dyn Files>,
    facts: Option<Arc<dyn wingsuit_pilot::facts::MacFacts>>,
    wrap: impl FnOnce(Arc<OrderUi>) -> Arc<dyn UiOut>,
) -> P {
    let fake = mail_driver();
    let decider: Arc<FakeDecider> = Arc::new(picker(&[rule("click reply", "Reply", "click")]));
    let sink = Arc::new(MemorySink::new());
    let tracer = Tracer::new("test", sink.clone());
    let router = Arc::new(Router::new(
        decider.clone(),
        decider.clone(),
        tracer.clone(),
    ));
    let ui = Arc::new(OrderUi::new(fake.clone()));
    let pilot = Pilot::spawn_finding(
        PilotDeps {
            driver: fake.clone(),
            router,
            ui: wrap(ui.clone()),
            tracer,
            cfg: Arc::new(cfg),
            llm: Some(tokio::sync::watch::channel(llm.unwrap_or_else(handoff_router)).1),
            ocr: None,
            skills: None,
            facts,
        },
        Some(opener),
        Some(files),
    );
    P {
        fake,
        decider,
        ui,
        sink,
        pilot,
        skills: None,
    }
}

fn file_pilot(opener: &Arc<FakeOpener>) -> P {
    file_pilot_with(opener.clone(), PilotConfig::default(), None)
}

fn outcomes(p: &P) -> Vec<StepOutcome> {
    status(p).outcomes.into_iter().map(|(_, o)| o).collect()
}

/// Nothing was done in a window: the task loop's one handoff turn may have read the window in
/// front, nothing more ([`FILES_TURN`]).
fn only_read(p: &P) {
    assert!(p.decider.requests().is_empty(), "a model was asked");
    assert!(
        !p.fake
            .calls()
            .iter()
            .any(|c| matches!(c, DriverCall::OpenApp { .. } | DriverCall::Click { .. })),
        "the desktop was touched: {:?}",
        p.fake.calls()
    );
}

/// Nothing was done in a window, and none was read but the one in front, once, by the task
/// loop's handoff turn ([`FILES_TURN`]).
fn untouched(p: &P) {
    assert!(p.decider.requests().is_empty(), "a model was asked");
    assert!(
        !p.fake.calls().iter().any(|c| matches!(
            c,
            DriverCall::Snapshot { win, .. } if *win != MAIL
        ) || matches!(
            c,
            DriverCall::OpenApp { .. } | DriverCall::Click { .. }
        )),
        "the desktop was touched: {:?}",
        p.fake.calls()
    );
}

#[tokio::test(start_paused = true)]
async fn words_still_being_said_reach_no_picker() {
    let opener = Arc::new(FakeOpener::default());
    let p = file_pilot(&opener);
    // A first command heard twice is what gets tried mid-sentence.
    for _ in 0..2 {
        send(
            &p,
            PilotEvent::Partial {
                utterance: 1,
                text: "open the blue swatch".into(),
                t_ns: now_ns(),
            },
        )
        .await;
        tokio::task::yield_now().await;
    }
    tokio::time::sleep(ms(2000)).await;

    assert!(opener.files().is_empty(), "opened before the turn ended");
    untouched(&p);
}

fn with_planner(cfg: PilotConfig) -> (P, Arc<FakeOpener>, Arc<FakeLlm>) {
    let opener = Arc::new(FakeOpener::default());
    // The agent's first question is held once; asked again, it goes out.
    let ask = r#"{"actions":[],"note":"Saving the image","ask":"Which folder?","done":false,"answer":null}"#;
    let model = Arc::new(FakeLlm::new(vec![end_turn(ask), end_turn(ask)]));
    let p = file_pilot_with(
        opener.clone(),
        cfg,
        Some(llm_router(model.clone(), model.clone(), true)),
    );
    (p, opener, model)
}

#[tokio::test(start_paused = true)]
async fn a_partial_filename_with_no_match_waits_for_the_rest_of_the_request() {
    let (p, _, model) = with_planner(PilotConfig::default());
    for _ in 0..2 {
        send(
            &p,
            PilotEvent::Partial {
                utterance: 1,
                text: "open the green swatch pic".into(),
                t_ns: now_ns(),
            },
        )
        .await;
        tokio::task::yield_now().await;
    }
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(model.requests().is_empty());
    untouched(&p);
}

#[tokio::test(start_paused = true)]
async fn an_app_is_still_opened_as_an_app() {
    let opener = Arc::new(FakeOpener::default());
    let p = file_pilot(&opener);
    p.fake.set_apps(vec!["Slack".into()]);
    type_in(&p, "open slack").await;
    idle(&p).await;

    assert!(opener.files().is_empty());
}

#[path = "files/invoice.rs"]
mod invoice;

#[cfg(target_os = "macos")]
#[path = "files/image_export.rs"]
mod image_export;

#[cfg(target_os = "macos")]
#[path = "files/image_selection.rs"]
mod image_selection;

#[cfg(target_os = "macos")]
#[path = "files/subset.rs"]
mod subset;

#[path = "new_document"]
mod new_document {
    mod derived;
    mod sets;

    use super::*;
    use std::fs;
    use wingsuit_pilot::{
        facts::{Facts, MacFacts},
        files::MacFiles,
    };
    use wingsuit_proto::messages::{BarKind, CoreMsg};

    struct Computer;
    #[async_trait]
    impl MacFacts for Computer {
        async fn read(&self) -> Facts {
            Facts {
                os_version: Some("26.5".into()),
                ..Default::default()
            }
        }
    }
    const SPLIT: &str =
        "what's 240 divided by 3? save the number in a new doc called split.txt in tests";
    const ITEMS: &str = "pull the action items from the standup notes and put them in a new doc, save as todo.txt in tests";
    const DOC: WindowRef = WindowRef {
        pid: 300,
        window_id: 7,
    };
    const BODY: &str = "Launch review\nACTION: Morgan to book the venue\nChat about lunch.\nACTION: Lee to fix the build\n";

    fn original(body: &str) -> WindowSnapshot {
        let mut el = el(1, "AXTextArea", "Document", r(10., 40.));
        el.value = Some(body.to_string());
        WindowSnapshot {
            info: info(
                DOC,
                "TextEdit",
                "com.apple.TextEdit",
                "standup-notes.txt",
                false,
            ),
            elements: vec![el],
            t_ns: 5,
        }
    }

    fn setup(cfg: PilotConfig) -> (tempfile::TempDir, P, Arc<FakeOpener>) {
        setup_ui(cfg, |ui| ui)
    }

    fn setup_ui(
        cfg: PilotConfig,
        wrap: impl FnOnce(Arc<OrderUi>) -> Arc<dyn UiOut>,
    ) -> (tempfile::TempDir, P, Arc<FakeOpener>) {
        let home = tempfile::tempdir().unwrap();
        fs::create_dir(home.path().join("WingsuitTests")).unwrap();
        let opener = Arc::new(FakeOpener::default());
        let p = with_file_ui(
            opener.clone(),
            cfg,
            None,
            Arc::new(MacFiles::at(home.path().to_owned())),
            Some(Arc::new(Computer)),
            wrap,
        );
        p.fake.add_window(original(BODY));
        (home, p, opener)
    }
    fn cfg() -> PilotConfig {
        PilotConfig {
            countdown_ms: 100,
            ..Default::default()
        }
    }
    async fn review(p: &P) {
        until(|| bars(&p.ui).iter().any(|b| b.kind == BarKind::Confirm) || !outcomes(p).is_empty())
            .await;
        assert!(
            bars(&p.ui).iter().any(|b| b.kind == BarKind::Confirm
                && b.button.is_some()
                && b.text.contains("WingsuitTests")),
            "{:?}",
            outcomes(p)
        );
    }

    #[tokio::test]
    async fn saving_a_result_previews_then_verifies_and_shows_the_file() {
        for (request, name, body) in [
            (SPLIT, "split.txt", "80"),
            (
                "calculate 15% of 620 and save the result in a new file called tip.txt in my tests folder",
                "tip.txt",
                "93",
            ),
            (
                "write “Tea at 4, please.” in a new document and save it as Note.txt in tests",
                "Note.txt",
                "Tea at 4, please.",
            ),
        ] {
            let (root, p, opener) = setup(cfg());
            let path = root.path().join("WingsuitTests").join(name);
            type_in(&p, request).await;
            review(&p).await;
            assert!(!path.exists());
            assert!(
                bars(&p.ui)
                    .iter()
                    .any(|b| b.kind == BarKind::Confirm && b.text.contains(name))
            );
            idle(&p).await;
            assert_eq!(fs::read_to_string(&path).unwrap().trim(), body);
            assert_eq!(opener.files(), [(path, Some("TextEdit".into()))]);
            assert_eq!(*opener.modes.lock().unwrap(), [OpenMode::Visible]);
            assert_eq!(marks_named(&p.sink, names::DRIVER_ACTION).len(), 2);
            assert!(p.decider.requests().is_empty());
            assert!(snapshots_of(&p.fake, MAIL) + snapshots_of(&p.fake, DOC) <= 1);
            let traces = format!("{:?}", p.sink.spans());
            assert!(!traces.contains(name) && !traces.contains("Tea at"));
        }
    }

    #[tokio::test]
    async fn a_saved_file_retires_the_source_jump_without_guessing_a_window_by_title() {
        let (root, p, opener) = setup(cfg());
        let mut other = original("A different file with the same name");
        other.info.win.window_id += 1;
        other.info.title = "todo.txt".into();
        other.info.focused = true;
        let decoy = other.info.win;
        *opener.on_file.lock().unwrap() = Some((p.fake.clone(), other));
        type_in(&p, ITEMS).await;
        review(&p).await;
        assert_eq!(status(&p).progress_panel().agents[0].win, Some(DOC));
        idle(&p).await;

        let saved = root.path().join("WingsuitTests/todo.txt");
        assert_eq!(opener.files(), [(saved, Some("TextEdit".into()))]);
        assert!(opener.shown.lock().unwrap().is_empty());
        assert_eq!(snapshots_of(&p.fake, decoy), 0);
        let board = status(&p);
        let agent = &board.agents[0];
        assert_eq!(agent.win, None);
        assert!(agent.app.is_empty() && agent.title.is_empty());
        assert_eq!(
            agent.steps.last().unwrap().text,
            "Saved WingsuitTests/todo.txt"
        );
        let panel = board.progress_panel();
        assert_eq!(panel.agents[0].win, None);
        assert_eq!(panel.agents[0].steps.last().unwrap().text, "File saved");
        assert!(!format!("{panel:?}").contains("todo.txt"));
    }

    #[tokio::test]
    async fn a_verified_source_can_feed_a_new_document_without_opening_it_over_the_user() {
        for (request, name, expected) in [
            (
                ITEMS,
                "todo.txt",
                "Morgan to book the venue\nLee to fix the build",
            ),
            (
                "save a copy of the standup notes to a new doc named backup.txt in tests",
                "backup.txt",
                BODY.trim(),
            ),
            (
                "save a copy of “standup-notes.txt” as archive.txt in tests",
                "archive.txt",
                BODY.trim(),
            ),
        ] {
            let (root, p, opener) = setup(cfg());
            type_task(&p, "save-file", request, None).await;
            idle(&p).await;
            let file = root.path().join("WingsuitTests").join(name);
            assert!(file.exists(), "{:?}", task_outcomes(&p, "save-file"));
            assert_eq!(fs::read_to_string(file).unwrap().trim(), expected);
            assert!(opener.files().is_empty());
            assert!(snapshots_of(&p.fake, MAIL) <= 1);
            assert!(snapshots_of(&p.fake, DOC) > 0);
            assert!(p.decider.requests().is_empty());
            assert!(p.pilot.agents().holder(DOC).is_none());
        }
    }

    #[tokio::test]
    async fn stop_detachment_a_changed_source_and_a_racing_file_all_prevent_the_save() {
        for race in ["stop", "detach", "edit", "file"] {
            let (root, p, opener) = setup(cfg());
            let path = root.path().join("WingsuitTests/todo.txt");
            type_in(&p, ITEMS).await;
            review(&p).await;
            match race {
                "stop" => {
                    send(
                        &p,
                        PilotEvent::Stop {
                            agent: None,
                            t_ns: now_ns(),
                        },
                    )
                    .await
                }
                "detach" => send(&p, PilotEvent::Shell { attached: false }).await,
                "edit" => p.fake.add_window(original("ACTION: Changed")),
                _ => fs::write(&path, "mine").unwrap(),
            }
            idle(&p).await;
            assert!(opener.files().is_empty());
            if race == "edit" {
                use wingsuit_proto::messages::AgentState;
                let last = bars(&p.ui).pop().unwrap();
                assert!(
                    last.agents
                        .iter()
                        .any(|dot| dot.state == AgentState::Failed)
                );
                assert!(
                    status(&p)
                        .progress_panel()
                        .agents
                        .iter()
                        .any(|card| card.state == AgentState::Failed)
                );
            }
            if race == "file" {
                assert_eq!(fs::read_to_string(path).unwrap(), "mine");
            } else {
                assert!(!path.exists(), "{race}");
            }
        }
    }

    #[tokio::test]
    async fn a_space_switch_rechecks_every_original_and_keeps_only_one_save_review() {
        let request = "Put the shared entries from early.txt and late.txt into a new text file called shared.txt in tests";
        for edited in [false, true] {
            let (root, p, opener) = setup(cfg());
            let path = root.path().join("WingsuitTests/shared.txt");
            let mut early = original("Tea\nApple\n");
            early.info.title = "early.txt".into();
            let mut late = original("Tea\nCoffee\n");
            late.info.title = "late.txt".into();
            late.info.win.window_id += 1;
            p.fake.add_window(early.clone());
            p.fake.add_window(late.clone());
            type_in(&p, request).await;
            review(&p).await;
            late.info.on_screen = false;
            p.fake.add_window(late.clone());
            waiting_for_sources(&p).await;
            assert!(!path.exists());
            if edited {
                early.elements[0].value = Some("Coffee".into());
                p.fake.add_window(early);
            }
            late.info.on_screen = true;
            p.fake.add_window(late);
            idle(&p).await;
            assert_eq!(marks_named(&p.sink, names::CONFIRM_START).len(), 1);
            assert!(opener.shown.lock().unwrap().is_empty());
            if edited {
                assert!(!path.exists());
                assert!(opener.files().is_empty());
                assert!(
                    matches!(&outcomes(&p)[..], [StepOutcome::Blocked(note)] if note.contains("unchanged"))
                );
            } else {
                assert_eq!(fs::read_to_string(&path).unwrap().trim(), "Tea");
                assert_eq!(opener.files(), [(path, Some("TextEdit".into()))]);
            }
        }
    }

    async fn waiting_for_sources(p: &P) {
        use wingsuit_pilot::status::Progress;
        until(|| {
            status(p)
                .progress
                .values()
                .any(|v| *v == Progress::WaitForSources)
                || !outcomes(p).is_empty()
        })
        .await;
        let panel = status(p).progress_panel();
        assert_eq!(
            panel.agents[0].steps.last().unwrap().text,
            "Waiting for the original windows to reappear",
            "{:?}",
            outcomes(p)
        );
        assert!(marks_named(&p.sink, names::DRIVER_ACTION).is_empty());
    }

    #[tokio::test]
    async fn a_temporary_loss_of_visibility_cannot_revive_an_interrupted_or_changed_save() {
        for race in [
            "stop",
            "detach",
            "epoch",
            "lease",
            "rename",
            "duplicate",
            "replacement",
            "timeout",
        ] {
            let epoch = Arc::new(Mutex::new(Some(8)));
            let (root, p, opener) = setup_ui(cfg(), |ui| {
                Arc::new(ReviewQueue {
                    ui,
                    epoch: epoch.clone(),
                    delivery: Delivery::Immediate,
                })
            });
            type_in(&p, ITEMS).await;
            review(&p).await;
            p.fake.set_on_screen("TextEdit", false);
            waiting_for_sources(&p).await;
            let mut doc = original(BODY);
            match race {
                "stop" => {
                    send(
                        &p,
                        PilotEvent::Stop {
                            agent: None,
                            t_ns: now_ns(),
                        },
                    )
                    .await
                }
                "detach" => send(&p, PilotEvent::Shell { attached: false }).await,
                "epoch" => *epoch.lock().unwrap() = Some(9),
                "lease" => {
                    let owner = p.pilot.agents().holder(DOC).unwrap();
                    let table = p.pilot.agents().leases();
                    let mut table = table.lock().unwrap();
                    table.release(&owner, DOC);
                    table.acquire(&owner, DOC).unwrap();
                }
                "rename" => doc.info.title = "standup-notes-v2.txt".into(),
                "duplicate" | "replacement" => {
                    if race == "duplicate" {
                        p.fake.add_window(doc.clone());
                    }
                    doc.info.win.window_id += 1;
                }
                "timeout" => doc.info.on_screen = false,
                _ => unreachable!(),
            }
            p.fake.add_window(doc);
            let limit = if race == "timeout" { 4 } else { 1 };
            tokio::time::timeout(Duration::from_secs(limit), idle(&p))
                .await
                .expect(race);
            assert!(
                !root.path().join("WingsuitTests/todo.txt").exists(),
                "{race}"
            );
            assert!(opener.files().is_empty() && opener.shown.lock().unwrap().is_empty());
            assert!(
                marks_named(&p.sink, names::DRIVER_ACTION).is_empty(),
                "{race}"
            );
            if race == "timeout" {
                assert!(
                    matches!(&outcomes(&p)[..], [StepOutcome::Blocked(note)] if note.contains("this desktop") && note.contains("didn't save"))
                );
                let panel = status(&p).progress_panel();
                assert!(
                    panel.agents[0]
                        .steps
                        .last()
                        .unwrap()
                        .text
                        .contains("File not saved")
                );
            }
        }
    }

    #[tokio::test]
    async fn no_blind_save_on_unclear_dangerous_dry_or_unattended_requests() {
        for (req, dry, headless) in [
            (SPLIT, true, false),
            (SPLIT, false, true),
            (
                "never calculate 6 times 3 and save the result in a new file called test.txt in tests",
                false,
                false,
            ),
            (
                "write “Hello” in a new doc, save as ../nope.txt in tests",
                false,
                false,
            ),
            (
                "write “Hello” in a new doc and save it as private.command in tests",
                false,
                false,
            ),
            (
                "write “Hello” in a new doc and save as note.txt in tests then email it",
                false,
                false,
            ),
            (
                "what's 42 divided by zero? save the number in a new doc named split.txt in tests",
                false,
                false,
            ),
            (
                "copy the missing doc to a new doc and save it as note.txt in tests",
                false,
                false,
            ),
            (
                "pull the action items from the wrong notes and save them in a new doc called summary.txt in tests",
                false,
                false,
            ),
        ] {
            let (root, p, opener) = setup(PilotConfig {
                dry_run: dry,
                headless,
                ..cfg()
            });
            type_in(&p, req).await;
            idle(&p).await;
            assert!(opener.files().is_empty(), "{req}");
            assert_eq!(
                fs::read_dir(root.path().join("WingsuitTests"))
                    .unwrap()
                    .count(),
                0,
                "{req}"
            );
            assert!(snapshots_of(&p.fake, MAIL) <= 1, "{req}");
            assert!(p.decider.requests().is_empty(), "{req}");
            assert!(
                marks_named(&p.sink, names::DRIVER_ACTION).is_empty(),
                "{req}"
            );
        }
    }

    const LUNCH: &str = "Write “Lunch at four” in a new file";
    const WHERE_LUNCH: &str = "lunch.txt in my tests folder";

    #[tokio::test]
    async fn destination_reply_finishes_one_reviewed_save() {
        for (initial, answer, dir, need) in [
            (LUNCH, WHERE_LUNCH, "WingsuitTests", "filename"),
            (LUNCH, "call it lunch in Work", "Work", "folder"),
            (
                "write “Lunch at four” in a new file named lunch.txt",
                "in my tests folder",
                "WingsuitTests",
                "folder",
            ),
            (
                "write “Lunch at four” in a new file in Work",
                "lunch.txt",
                "Work",
                "filename",
            ),
        ] {
            let (root, p, opener) = setup(cfg());
            fs::create_dir(root.path().join("Work")).unwrap();
            type_in(&p, initial).await;
            idle(&p).await;
            assert!(
                matches!(&outcomes(&p)[..], [StepOutcome::Question(q)] if q.contains(need)),
                "{initial}: {:?}",
                outcomes(&p)
            );
            assert!(opener.files().is_empty());
            let path = root.path().join(dir).join("lunch.txt");
            assert!(!path.exists());
            type_in(&p, answer).await;
            idle(&p).await;
            assert!(
                bars(&p.ui).iter().any(|b| b.kind == BarKind::Confirm
                    && b.button.is_some()
                    && b.text.contains("lunch.txt")),
                "{answer}: {:?}",
                outcomes(&p)
            );
            assert_eq!(fs::read_to_string(&path).unwrap().trim(), "Lunch at four");
            assert_eq!(opener.files(), [(path, Some("TextEdit".to_owned()))]);
            untouched(&p);
            assert!(!format!("{:?}", status(&p).outcomes).contains("Lunch at four"));
        }
    }

    #[tokio::test]
    async fn destination_reply_cannot_steal_another_complete_request() {
        let (root, p, opener) = setup(cfg());
        type_in(&p, LUNCH).await;
        idle(&p).await;
        tokio::time::sleep(ms(50)).await;
        type_in(
            &p,
            "write “Dinner at eight” in a new file named dinner.txt in my tests folder",
        )
        .await;
        idle(&p).await;
        assert_eq!(
            fs::read_to_string(root.path().join("WingsuitTests/dinner.txt"))
                .unwrap()
                .trim(),
            "Dinner at eight"
        );
        type_in(&p, WHERE_LUNCH).await;
        idle(&p).await;
        assert!(!root.path().join("WingsuitTests/lunch.txt").exists());
        assert_eq!(opener.files().len(), 1);
        untouched(&p);
    }

    #[tokio::test]
    async fn destination_reply_obeys_stop_during_review_and_existing_files() {
        for conflict in [false, true] {
            let (root, p, opener) = setup(cfg());
            let path = root.path().join("WingsuitTests/lunch.txt");
            type_in(&p, LUNCH).await;
            idle(&p).await;
            if conflict {
                fs::write(&path, "mine").unwrap();
            }
            type_in(&p, WHERE_LUNCH).await;
            if !conflict {
                tokio::time::timeout(
                    Duration::from_secs(2),
                    until(|| bars(&p.ui).iter().any(|b| b.kind == BarKind::Confirm)),
                )
                .await
                .unwrap();
                assert!(!path.exists());
                send(
                    &p,
                    PilotEvent::Stop {
                        agent: None,
                        t_ns: now_ns(),
                    },
                )
                .await;
            }
            idle(&p).await;
            assert_eq!(
                fs::read_to_string(path).ok().as_deref(),
                conflict.then_some("mine")
            );
            assert!(opener.files().is_empty());
            untouched(&p);
        }
    }

    #[tokio::test]
    async fn destination_reply_rejects_ambiguous_or_private_words_without_a_planner() {
        for answer in [
            "lunch.txt in tests or Documents",
            "lunch.txt in tests and send it",
            "lunch.txt or dinner.txt in tests",
            "in my tests folder",
            "in tests or Work",
            "in my tests folder and send it",
            "call it lunch in tests then click Reply",
            "lunch.txt",
            "../lunch.txt in tests",
            "call it ../lunch.txt in tests",
            "call it password mockvalue in tests",
            "my API key is mockvalue",
            "my password is mockvalue",
        ] {
            let root = tempfile::tempdir().unwrap();
            fs::create_dir(root.path().join("WingsuitTests")).unwrap();
            let opener = Arc::new(FakeOpener::default());
            let model = Arc::new(FakeLlm::new(vec![end_turn(FILES_TURN)]));
            let p = with_files(
                opener.clone(),
                cfg(),
                Some(llm_router(model.clone(), model.clone(), true)),
                Arc::new(MacFiles::at(root.path().to_owned())),
                None,
            );
            type_in(&p, LUNCH).await;
            idle(&p).await;
            type_in(&p, answer).await;
            idle(&p).await;
            assert!(
                matches!(
                    &outcomes(&p)[..],
                    [StepOutcome::Question(_) | StepOutcome::Blocked(_)]
                ),
                "{answer}: {:?}",
                outcomes(&p)
            );
            assert!(!format!("{:?}", status(&p)).contains("mockvalue"));
            assert!(!format!("{:?}", p.sink.spans()).contains("mockvalue"));
            assert!(
                opener.files().is_empty() && typed(&p.fake).is_empty(),
                "{answer}"
            );
            assert!(model.requests().len() <= 1, "{answer}");
            assert!(!bars(&p.ui).iter().any(|b| b.kind == BarKind::Confirm));
            only_read(&p);
        }
    }

    #[tokio::test]
    async fn destination_reply_waits_for_addressed_final_words_and_keeps_content_local() {
        for answer in [WHERE_LUNCH, "my password is mockvalue"] {
            let (root, p, opener) = setup(PilotConfig {
                listen_mode: wingsuit_pilot::config::ListenMode::Always,
                ..cfg()
            });
            type_in(&p, LUNCH).await;
            idle(&p).await;
            for _ in 0..2 {
                send(
                    &p,
                    PilotEvent::Partial {
                        utterance: 1,
                        text: "click Reply".into(),
                        t_ns: now_ns(),
                    },
                )
                .await;
                tokio::task::yield_now().await;
            }
            idle(&p).await;
            untouched(&p);
            say(&p, 1, answer).await;
            idle(&p).await;
            let asks = p.decider.requests();
            let good = answer == WHERE_LUNCH;
            assert_eq!(
                asks.len(),
                usize::from(good),
                "{answer}: {:?}",
                outcomes(&p)
            );
            assert!(!format!("{asks:?}").contains("Lunch at four"));
            assert_eq!(root.path().join("WingsuitTests/lunch.txt").exists(), good);
            assert_eq!(opener.files().len(), usize::from(good));
            // Each request's handoff turn looks at the window in front once.
            assert!(snapshots_of(&p.fake, MAIL) <= 2);
        }
    }

    #[tokio::test]
    async fn destination_reply_belongs_only_to_the_interactive_user() {
        for interactive in [false, true] {
            let (root, p, opener) = setup(cfg());
            if interactive {
                type_in(&p, LUNCH).await;
                idle(&p).await;
            }
            type_task(&p, "first", "write “Background” in a new file", None).await;
            idle(&p).await;
            type_task(&p, "second", "other.txt in tests", None).await;
            idle(&p).await;
            assert!(opener.files().is_empty());
            type_in(&p, WHERE_LUNCH).await;
            idle(&p).await;
            assert_eq!(
                fs::read_to_string(root.path().join("WingsuitTests/lunch.txt"))
                    .ok()
                    .as_deref()
                    .map(str::trim),
                interactive.then_some("Lunch at four")
            );
            assert_eq!(opener.files().len(), usize::from(interactive));
            untouched(&p);
        }
    }

    #[tokio::test]
    async fn unfinished_file_speech_cannot_probe_the_foreground_app() {
        for req in [
            "write “Hello” in a new file",
            "save a copy of the standup notes as backup.txt in tests",
            "type “API key mockvalue” in a new text document called note.txt in tests",
        ] {
            let (root, p, opener) = setup(PilotConfig {
                listen_mode: wingsuit_pilot::config::ListenMode::Always,
                ..cfg()
            });
            for _ in 0..2 {
                send(
                    &p,
                    PilotEvent::Partial {
                        utterance: 1,
                        text: req.into(),
                        t_ns: now_ns(),
                    },
                )
                .await;
                tokio::task::yield_now().await;
            }
            idle(&p).await;
            assert!(p.decider.requests().is_empty(), "{req}");
            assert!(opener.files().is_empty());
            assert_eq!(
                fs::read_dir(root.path().join("WingsuitTests"))
                    .unwrap()
                    .count(),
                0
            );
            untouched(&p);
        }
    }

    #[tokio::test]
    async fn an_incomplete_new_file_never_falls_back_to_a_picker_or_a_planner() {
        for req in [
            "create new file",
            "create a file called expenses.csv in tests",
            "make a text file called expenses.txt in tests",
            "create a new csv file called expenses.csv in tests",
            "write “Hello” in a new csv file called export.csv in tests",
            "write “Hello” in a new .txt file",
            "write “Hello” in a new plain text file",
            "write “Hello” in a new file",
            "write “Hello” in a new document in tests",
            "write “Hello” in a new doc titled hello.txt",
            "write “Hello” in a new text document called greetings.txt",
            "put “Hello” into a new file somewhere",
            "make a copy of the standup notes",
            "save a copy of the standup doc as backup.txt",
            "save a copy of the standup notes to a new doc named backup.txt",
            "make a copy of lunch-budget.csv in my tests folder",
        ] {
            let root = tempfile::tempdir().unwrap();
            fs::create_dir(root.path().join("WingsuitTests")).unwrap();
            let opener = Arc::new(FakeOpener::default());
            let model = Arc::new(FakeLlm::new(vec![end_turn(FILES_TURN)]));
            let p = with_files(
                opener.clone(),
                cfg(),
                Some(llm_router(model.clone(), model.clone(), true)),
                Arc::new(MacFiles::at(root.path().to_owned())),
                None,
            );
            p.fake.add_window(original(BODY));
            type_in(&p, req).await;
            idle(&p).await;
            assert!(
                matches!(outcomes(&p).as_slice(), [StepOutcome::Question(_)]),
                "{req}: {:?}",
                outcomes(&p)
            );
            assert!(model.requests().len() <= 1, "{req}");
            assert!(
                opener.files().is_empty() && typed(&p.fake).is_empty(),
                "{req}"
            );
            assert_eq!(
                fs::read_dir(root.path().join("WingsuitTests"))
                    .unwrap()
                    .count(),
                0
            );
            only_read(&p);
        }
    }

    #[tokio::test]
    async fn a_source_on_another_desktop_cannot_feed_a_file() {
        let (root, p, opener) = setup(cfg());
        p.fake.set_on_screen("TextEdit", false);
        type_in(&p, ITEMS).await;
        idle(&p).await;
        assert!(
            bars(&p.ui).iter().any(|b| b.text.contains("this desktop")),
            "{:?}",
            outcomes(&p)
        );
        assert!(!root.path().join("WingsuitTests/todo.txt").exists());
        assert!(opener.files().is_empty());
        untouched(&p);
    }

    #[tokio::test]
    async fn never_expand_a_requested_excerpt_or_conditional_copy_to_the_whole_file() {
        for source in [
            "the first paragraph of the standup doc",
            "just the first line from the standup notes",
            "the action items in the standup doc",
            "the highlights of standup-notes.txt",
            "the first page of “standup-notes.txt”",
            "the selection in the standup doc",
            "the standup doc except the last paragraph",
            "the standup doc if it's ready",
        ] {
            let (root, p, opener) = setup(cfg());
            let req = format!("save a copy of {source}, call it excerpt.txt in tests");
            type_in(&p, &req).await;
            idle(&p).await;
            assert!(
                matches!(outcomes(&p).as_slice(), [StepOutcome::Question(_)]),
                "{source}: {:?}",
                outcomes(&p)
            );
            assert!(!root.path().join("WingsuitTests/excerpt.txt").exists());
            assert!(opener.files().is_empty());
            untouched(&p);
        }
    }

    pub(super) enum Delivery {
        Immediate,
        Queued,
        Dropped,
    }

    pub(super) struct ReviewQueue {
        pub(super) ui: Arc<OrderUi>,
        pub(super) epoch: Arc<Mutex<Option<u64>>>,
        pub(super) delivery: Delivery,
    }

    impl UiOut for ReviewQueue {
        fn send(&self, msg: CoreMsg) {
            if matches!(&msg, CoreMsg::Bar(bar) if bar.kind == BarKind::Confirm) {
                match self.delivery {
                    Delivery::Immediate => {}
                    Delivery::Dropped => {
                        *self.epoch.lock().unwrap() = Some(2);
                        return;
                    }
                    Delivery::Queued => {
                        let epoch = self.epoch.clone();
                        let previous = epoch.lock().unwrap().take();
                        let ui = self.ui.clone();
                        tokio::spawn(async move {
                            ui.send(msg);
                            *epoch.lock().unwrap() = previous;
                        });
                        return;
                    }
                }
            }
            self.ui.send(msg);
        }

        fn review_epoch(&self) -> Option<u64> {
            *self.epoch.lock().unwrap()
        }
    }

    #[tokio::test]
    async fn a_review_delivered_on_the_next_tick_still_authorizes_the_save() {
        let (root, p, opener) = setup_ui(cfg(), |ui| {
            Arc::new(ReviewQueue {
                ui,
                epoch: Arc::new(Mutex::new(Some(7))),
                delivery: Delivery::Queued,
            })
        });
        type_in(&p, SPLIT).await;
        review(&p).await;
        idle(&p).await;
        let path = root.path().join("WingsuitTests/split.txt");
        assert_eq!(opener.files(), [(path, Some("TextEdit".into()))]);
    }

    #[tokio::test]
    async fn a_missing_or_dropped_save_review_cannot_authorize_publication() {
        for initial in [None, Some(1)] {
            let epoch = Arc::new(Mutex::new(initial));
            let (root, p, opener) = setup_ui(cfg(), |ui| {
                Arc::new(ReviewQueue {
                    ui,
                    epoch: epoch.clone(),
                    delivery: Delivery::Dropped,
                })
            });
            type_in(&p, SPLIT).await;
            idle(&p).await;
            assert!(!root.path().join("WingsuitTests/split.txt").exists());
            assert!(opener.files().is_empty());
            assert!(marks_named(&p.sink, names::DRIVER_ACTION).is_empty());
            assert!(!bars(&p.ui).iter().any(|bar| bar.kind == BarKind::Confirm));
            assert!(
                matches!(&outcomes(&p)[..], [StepOutcome::Blocked(note)] if note.contains("unsaved"))
            );
            if initial.is_some() {
                assert_eq!(*epoch.lock().unwrap(), Some(2));
            }
        }
    }

    #[tokio::test]
    async fn a_lost_reveal_preview_stops_opening_but_keeps_the_verified_save() {
        let epoch = Arc::new(Mutex::new(Some(10)));
        let (root, p, opener) = setup_ui(cfg(), |ui| {
            Arc::new(ReviewQueue {
                ui,
                epoch: epoch.clone(),
                delivery: Delivery::Immediate,
            })
        });
        type_in(&p, ITEMS).await;
        review(&p).await;
        until(|| {
            bars(&p.ui)
                .iter()
                .any(|bar| bar.text == "Opening todo.txt in TextEdit")
        })
        .await;
        let panel = status(&p).progress_panel();
        assert_eq!(panel.agents[0].steps.last().unwrap().text, "File saved");
        assert_eq!(
            panel.agents[0].state,
            wingsuit_proto::messages::AgentState::Working
        );
        *epoch.lock().unwrap() = Some(11);
        idle(&p).await;
        assert!(root.path().join("WingsuitTests/todo.txt").exists());
        assert_eq!(status(&p).progress_panel().agents[0].win, None);
        assert!(opener.files().is_empty());
        assert!(matches!(
            &outcomes(&p)[..],
            [StepOutcome::Done { changed: true, .. }]
        ));
        assert!(!bars(&p.ui).iter().any(|bar| bar.text == "Saved todo.txt"));
    }

    #[test]
    fn stop_or_disconnect_cancels_a_queued_commit_even_after_the_countdown() {
        // Hold the sole blocking worker after preparation. The review can
        // finish, but the write cannot start until the test releases it.
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .max_blocking_threads(1)
            .build()
            .unwrap();
        rt.block_on(async {
            for event in [
                Some(PilotEvent::Stop {
                    agent: None,
                    t_ns: now_ns(),
                }),
                Some(PilotEvent::Shell { attached: false }),
                None, // Queue drop without a pilot event.
            ] {
                let epoch = Arc::new(Mutex::new(Some(1)));
                let (root, p, opener) = setup_ui(cfg(), |ui| Arc::new(ReviewQueue {
                    ui, epoch: epoch.clone(), delivery: Delivery::Immediate,
                }));
                type_in(&p, SPLIT).await;
                review(&p).await;
                let (tx, rx) = std::sync::mpsc::channel();
                let (started, ready) = tokio::sync::oneshot::channel();
                let busy = tokio::task::spawn_blocking(move || {
                    let _ = started.send(());
                    let _ = rx.recv_timeout(Duration::from_secs(5));
                });
                ready.await.unwrap();
                tokio::time::sleep(Duration::from_millis(u64::from(cfg().countdown_ms) + 80)).await;
                let folder = root.path().join("WingsuitTests");
                assert_eq!(fs::read_dir(&folder).unwrap().count(), 0);
                let dropped = event.is_none();
                if let Some(event) = event {
                    send(&p, event).await;
                } else {
                    *epoch.lock().unwrap() = Some(2);
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
                tx.send(()).unwrap();
                busy.await.unwrap();
                idle(&p).await;
                assert_eq!(
                    fs::read_dir(&folder).unwrap().count(),
                    0,
                    "{:?}",
                    outcomes(&p)
                );
                assert!(opener.files().is_empty());
                if dropped {
                    assert!(matches!(&outcomes(&p)[..], [StepOutcome::Blocked(note)] if note.contains("unsaved")));
                }
                assert!(
                    !outcomes(&p)
                        .iter()
                        .any(|out| matches!(out, StepOutcome::Done { .. }))
                );
            }
        });
    }
}
