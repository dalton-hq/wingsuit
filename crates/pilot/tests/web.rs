//! A request that only opens a web page goes straight to the browser: no model, no look at a
//! window, nothing brought to the front.

mod common;

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use common::*;
use wingsuit_decide::{FakeDecider, Router};
use wingsuit_hands::fake::DriverCall;
use wingsuit_llm::fake::FakeLlm;
use wingsuit_llm::router::LlmRouter;
use wingsuit_pilot::config::{ListenMode, PilotConfig};
use wingsuit_pilot::copy;
use wingsuit_pilot::pilot::{Pilot, PilotDeps};
use wingsuit_pilot::step::StepOutcome;
use wingsuit_pilot::ui::UiOut;
use wingsuit_pilot::web::{Browser, Opener};
use wingsuit_proto::screen::ActionKind;
use wingsuit_trace::{MemorySink, Tracer, names};

/// Records what it was asked to open.
#[derive(Default)]
struct FakeOpener {
    opened: Mutex<Vec<(String, Option<Browser>)>>,
    default: Option<Browser>,
    fails: bool,
}

#[async_trait]
impl Opener for FakeOpener {
    async fn open(&self, url: &str, browser: Option<Browser>) -> Result<(), String> {
        self.opened.lock().unwrap().push((url.into(), browser));
        if self.fails {
            Err("Unable to find application named 'Safari'".into())
        } else {
            Ok(())
        }
    }

    async fn default_browser(&self) -> Option<Browser> {
        self.default
    }
}

impl FakeOpener {
    fn opened(&self) -> Vec<(String, Option<Browser>)> {
        self.opened.lock().unwrap().clone()
    }
}

fn web_pilot_with(
    opener: Arc<FakeOpener>,
    decider: FakeDecider,
    cfg: PilotConfig,
    llm: Option<Arc<LlmRouter>>,
) -> P {
    let fake = mail_driver();
    let decider = Arc::new(decider);
    let sink = Arc::new(MemorySink::new());
    let tracer = Tracer::new("test", sink.clone());
    let router = Arc::new(Router::new(
        decider.clone(),
        decider.clone(),
        tracer.clone(),
    ));
    let ui = Arc::new(OrderUi::new(fake.clone()));
    let pilot = Pilot::spawn_opening(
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

fn web_pilot(opener: &Arc<FakeOpener>) -> P {
    web_pilot_with(
        opener.clone(),
        picker(&[rule("click reply", "Reply", "click")]),
        PilotConfig::default(),
        None,
    )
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
async fn an_address_goes_straight_to_the_browser() {
    let opener = Arc::new(FakeOpener::default());
    let p = web_pilot(&opener);
    type_in(&p, "open example.com in safari").await;
    idle(&p).await;

    assert_eq!(
        opener.opened(),
        [("https://example.com".to_string(), Some(Browser::Safari))]
    );
    assert_eq!(outcomes(&p), [opened("example.com in Safari")]);
    untouched(&p);
    let rules = marks_named(&p.sink, names::DECIDE_RULE);
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0].attrs["rule"], "web");
    assert_eq!(marks_named(&p.sink, names::DRIVER_ACTION).len(), 1);
}

#[tokio::test(start_paused = true)]
async fn the_label_names_the_default_browser() {
    for (default, label) in [
        (Some(Browser::Chrome), "en.wikipedia.org in Chrome"),
        (None, "en.wikipedia.org in your browser"),
    ] {
        let opener = Arc::new(FakeOpener {
            default,
            ..FakeOpener::default()
        });
        let p = web_pilot(&opener);
        type_in(&p, "look up octopus on wikipedia for me").await;
        idle(&p).await;
        // The default browser is left to LaunchServices: no app is named to `open`.
        assert_eq!(
            opener.opened(),
            [(
                "https://en.wikipedia.org/wiki/Special:Search?search=octopus".to_string(),
                None
            )]
        );
        assert_eq!(outcomes(&p), [opened(label)]);
    }
}

#[tokio::test(start_paused = true)]
async fn a_lookup_never_reaches_a_language_model() {
    let opener = Arc::new(FakeOpener::default());
    let cloud = Arc::new(FakeLlm::new(vec![]));
    let local = Arc::new(FakeLlm::new(vec![]));
    let p = web_pilot_with(
        opener.clone(),
        picker(&[]),
        PilotConfig::default(),
        Some(llm_router(cloud.clone(), local.clone(), true)),
    );
    type_in(&p, "pull up the wikipedia page for the golden gate bridge").await;
    idle(&p).await;

    assert_eq!(opener.opened().len(), 1);
    assert!(cloud.requests().is_empty() && local.requests().is_empty());
    untouched(&p);
}

#[tokio::test(start_paused = true)]
async fn a_spoken_address_opens_once() {
    let opener = Arc::new(FakeOpener::default());
    let p = web_pilot(&opener);
    say(&p, 1, "open example.com in safari").await;
    idle(&p).await;

    assert_eq!(opener.opened().len(), 1);
    untouched(&p);
}

#[tokio::test(start_paused = true)]
async fn overheard_words_open_nothing() {
    let opener = Arc::new(FakeOpener::default());
    let p = web_pilot_with(
        opener.clone(),
        picker_tuned(
            &[],
            Tune {
                for_me: 0.05,
                ..Tune::default()
            },
        ),
        PilotConfig {
            listen_mode: ListenMode::Always,
            ..PilotConfig::default()
        },
        None,
    );
    say(&p, 1, "go to example.com").await;
    idle(&p).await;

    assert!(opener.opened().is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_dry_run_opens_nothing() {
    let opener = Arc::new(FakeOpener::default());
    let p = web_pilot(&opener);
    type_task(&p, "t1", "open example.com", Some(true)).await;
    idle(&p).await;

    assert!(opener.opened().is_empty());
    assert_eq!(
        task_outcomes(&p, "t1")
            .into_iter()
            .map(|(_, o)| o)
            .collect::<Vec<_>>(),
        [StepOutcome::WouldDo {
            action: ActionKind::Open,
            label: "example.com in your browser".into(),
            n: 0,
        }]
    );
}

#[tokio::test(start_paused = true)]
async fn a_page_that_will_not_open_says_so() {
    let opener = Arc::new(FakeOpener {
        fails: true,
        ..FakeOpener::default()
    });
    let p = web_pilot(&opener);
    type_in(&p, "open example.com in safari").await;
    idle(&p).await;

    let text = copy::web_failed(Some(Browser::Safari));
    assert_eq!(outcomes(&p), [StepOutcome::Failed(text.clone())]);
    assert!(bars(&p.ui).iter().any(|b| b.text == text));
}

#[tokio::test(start_paused = true)]
async fn an_app_is_still_opened_as_an_app() {
    for (said, apps) in [("open Notes", "Notes"), ("open draw.io", "draw.io")] {
        let opener = Arc::new(FakeOpener::default());
        let p = web_pilot(&opener);
        p.fake.set_apps(vec![apps.to_string()]);
        type_in(&p, said).await;
        idle(&p).await;
        assert!(opener.opened().is_empty(), "{said:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_page_with_a_follow_up_takes_the_usual_path() {
    let opener = Arc::new(FakeOpener::default());
    let p = web_pilot(&opener);
    type_in(&p, "open example.com and click reply").await;
    idle(&p).await;
    assert!(opener.opened().is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_new_request_after_a_stop_still_opens() {
    let opener = Arc::new(FakeOpener::default());
    let p = web_pilot(&opener);
    type_in(&p, "stop").await;
    type_in(&p, "go to news.ycombinator.com").await;
    idle(&p).await;
    assert_eq!(opener.opened().len(), 1);
}
