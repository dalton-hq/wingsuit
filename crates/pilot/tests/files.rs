//! A pilot with a file tree and a file opener: words still being said reach nothing, and
//! an app request never goes to the file opener. A fake file tree and a fake opener; nothing
//! real is listed or opened.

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
use wingsuit_pilot::ui::UiOut;
use wingsuit_pilot::web::{Browser, OpenMode, Opener};
use wingsuit_proto::clock::now_ns;
use wingsuit_proto::screen::{WindowInfo, WindowRef, WindowSnapshot};
use wingsuit_trace::{MemorySink, Tracer};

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
            llm: Some(tokio::sync::watch::channel(llm.unwrap_or_else(cant)).1),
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

/// A model on this Mac only that says it can't: nothing leaves loopback.
fn cant() -> Arc<LlmRouter> {
    let model = Arc::new(FakeLlm::new(vec![end_turn(
        r#"{"note":"Can't","actions":[],"answer":"I can't do that here.","ask":null,"done":true}"#,
    )]));
    llm_router(model.clone(), model, false)
}

fn file_pilot(opener: &Arc<FakeOpener>) -> P {
    file_pilot_with(opener.clone(), PilotConfig::default(), None)
}

/// Nothing was done in a window, and none was read but the one in front.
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
