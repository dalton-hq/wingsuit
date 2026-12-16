//! "Open that X file" opens the one file the words name, in the background: no model, no look
//! at a window. A fake file tree and a fake opener; nothing real is listed or opened.

mod common;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use common::*;
use wingsuit_decide::{FakeDecider, Router};
use wingsuit_hands::fake::DriverCall;
use wingsuit_llm::fake::FakeLlm;
use wingsuit_llm::router::LlmRouter;
use wingsuit_pilot::config::PilotConfig;
use wingsuit_pilot::copy;
use wingsuit_pilot::events::PilotEvent;
use wingsuit_pilot::files::{Entry, Files};
use wingsuit_pilot::pilot::{Pilot, PilotDeps};
use wingsuit_pilot::step::StepOutcome;
use wingsuit_pilot::ui::UiOut;
use wingsuit_pilot::web::{Browser, Opener};
use wingsuit_proto::clock::now_ns;
use wingsuit_proto::screen::ActionKind;
use wingsuit_trace::{MemorySink, Tracer, names};

const HOME: &str = "/Users/sam";
const LIVE: &str = "uhh open that blue-swatch pic from the tests folder in preview";
const SWATCH: &str = "/Users/sam/WingsuitTests/blue-swatch.png";

/// Files and folders under [`HOME`]; a trailing `/` is a folder.
struct FakeFiles(Vec<&'static str>);

#[async_trait]
impl Files for FakeFiles {
    fn home(&self) -> PathBuf {
        HOME.into()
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
    pages: Mutex<usize>,
    fails: bool,
}

#[async_trait]
impl Opener for FakeOpener {
    async fn open(&self, _url: &str, _browser: Option<Browser>) -> Result<(), String> {
        *self.pages.lock().unwrap() += 1;
        Ok(())
    }

    async fn open_file(&self, path: &Path, app: Option<&str>) -> Result<(), String> {
        self.files
            .lock()
            .unwrap()
            .push((path.into(), app.map(String::from)));
        if self.fails {
            Err("The file does not exist".into())
        } else {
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
            ui: ui.clone() as Arc<dyn UiOut>,
            tracer,
            cfg: Arc::new(cfg),
            llm: llm.map(|l| tokio::sync::watch::channel(l).1),
            ocr: None,
            skills: None,
            facts: None,
        },
        Some(opener),
        Some(Arc::new(swatch())),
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

fn opened(label: &str) -> StepOutcome {
    StepOutcome::Done {
        action: ActionKind::Open,
        label: label.into(),
        n: 0,
        changed: true,
    }
}

/// Nothing was asked of a model or done in a window.
fn untouched(p: &P) {
    assert!(p.decider.requests().is_empty(), "a model was asked");
    assert!(
        !p.fake.calls().iter().any(|c| matches!(
            c,
            DriverCall::Snapshot { .. } | DriverCall::OpenApp { .. } | DriverCall::Click { .. }
        )),
        "the desktop was touched: {:?}",
        p.fake.calls()
    );
}

#[tokio::test(start_paused = true)]
async fn the_named_file_opens_in_the_named_app_with_no_model() {
    let opener = Arc::new(FakeOpener::default());
    let p = file_pilot(&opener);
    type_in(&p, LIVE).await;
    idle(&p).await;

    assert_eq!(
        opener.files(),
        [(PathBuf::from(SWATCH), Some("Preview".to_string()))]
    );
    assert_eq!(outcomes(&p), [opened("blue-swatch.png in Preview")]);
    untouched(&p);

    let rules = marks_named(&p.sink, names::DECIDE_RULE);
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0].attrs["rule"], "file");
    let actions = marks_named(&p.sink, names::DRIVER_ACTION);
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].attrs["action"], "open");
    assert_eq!(actions[0].attrs["ok"], true);
    // Privacy: no file name or path in the trace.
    for span in rules.iter().chain(&actions) {
        let attrs = format!("{:?}", span.attrs);
        assert!(!attrs.contains("swatch"), "{attrs}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_spoken_request_opens_once() {
    let opener = Arc::new(FakeOpener::default());
    let p = file_pilot(&opener);
    say(&p, 1, LIVE).await;
    idle(&p).await;

    assert_eq!(opener.files().len(), 1);
    untouched(&p);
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

#[tokio::test(start_paused = true)]
async fn with_no_app_named_the_file_uses_its_own() {
    let opener = Arc::new(FakeOpener::default());
    let p = file_pilot(&opener);
    type_in(&p, "open the blue swatch").await;
    idle(&p).await;

    assert_eq!(opener.files(), [(PathBuf::from(SWATCH), None)]);
    assert_eq!(outcomes(&p), [opened("blue-swatch.png in its app")]);
    untouched(&p);
}

#[tokio::test(start_paused = true)]
async fn an_installed_app_can_be_named() {
    let opener = Arc::new(FakeOpener::default());
    let p = file_pilot(&opener);
    p.fake.set_apps(vec!["Sketch".into()]);
    type_in(&p, "open the blue swatch pic with sketch").await;
    idle(&p).await;

    assert_eq!(
        opener.files(),
        [(PathBuf::from(SWATCH), Some("Sketch".to_string()))]
    );
}

#[tokio::test(start_paused = true)]
async fn a_dry_run_opens_nothing() {
    let opener = Arc::new(FakeOpener::default());
    let p = file_pilot(&opener);
    type_task(&p, "t1", LIVE, Some(true)).await;
    idle(&p).await;

    assert!(opener.files().is_empty());
    assert_eq!(
        task_outcomes(&p, "t1")
            .into_iter()
            .map(|(_, o)| o)
            .collect::<Vec<_>>(),
        [StepOutcome::WouldDo {
            action: ActionKind::Open,
            label: "blue-swatch.png in Preview".into(),
            n: 0,
        }]
    );
}

#[tokio::test(start_paused = true)]
async fn a_file_that_will_not_open_says_so() {
    let opener = Arc::new(FakeOpener {
        fails: true,
        ..FakeOpener::default()
    });
    let p = file_pilot(&opener);
    type_in(&p, LIVE).await;
    idle(&p).await;

    let text = copy::file_failed("blue-swatch.png");
    assert_eq!(text, "Couldn't open blue-swatch.png.");
    assert_eq!(outcomes(&p), [StepOutcome::Failed(text.clone())]);
    assert!(bars(&p.ui).iter().any(|b| b.text == text));
}

#[tokio::test(start_paused = true)]
async fn words_no_file_answers_to_take_the_usual_path() {
    let opener = Arc::new(FakeOpener::default());
    let p = file_pilot(&opener);
    type_in(&p, "open the green swatch pic").await;
    idle(&p).await;

    assert!(opener.files().is_empty());
    assert!(!p.decider.requests().is_empty(), "the picker was not asked");
}

#[tokio::test(start_paused = true)]
async fn a_follow_on_goes_to_the_loop() {
    let opener = Arc::new(FakeOpener::default());
    let cloud = Arc::new(FakeLlm::new(vec![]));
    let local = Arc::new(FakeLlm::new(vec![]));
    let p = file_pilot_with(
        opener.clone(),
        PilotConfig::default(),
        Some(llm_router(cloud.clone(), local.clone(), true)),
    );
    type_in(&p, "open the blue swatch pic and save it as small.png").await;
    idle(&p).await;

    assert!(opener.files().is_empty());
    assert!(!cloud.requests().is_empty() || !local.requests().is_empty());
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

#[tokio::test(start_paused = true)]
async fn a_blackout_app_or_an_unknown_one_opens_nothing() {
    for (said, apps, blackout) in [
        // Named, and on the user's blackout list.
        (LIVE, vec![], Some("com.apple.Preview")),
        // On the default list, not running.
        (
            "open the blue swatch pic in 1password",
            vec!["1Password"],
            None,
        ),
        // Running, with its bundle id on the user's list.
        (
            "open the blue swatch pic with mail",
            vec!["Mail"],
            Some("com.apple.mail"),
        ),
        // Not an app at all.
        ("open the blue swatch pic in dark mode", vec![], None),
    ] {
        let opener = Arc::new(FakeOpener::default());
        let mut cfg = PilotConfig::default();
        cfg.blackout.extend(blackout.map(String::from));
        let p = file_pilot_with(opener.clone(), cfg, None);
        p.fake
            .set_apps(apps.into_iter().map(String::from).collect());
        type_in(&p, said).await;
        idle(&p).await;

        assert!(opener.files().is_empty(), "{said:?}");
    }
}
