//! The agent's own `go`: from the Ask panel, the task loop opens a web address through the web
//! rule's opener and checks, in the background, and then works on that page. No real browser
//! or model takes part: a fake browser shows the page it is asked to open.

mod common;

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use common::*;
use wingsuit_decide::Router;
use wingsuit_hands::fake::FakeDriver;
use wingsuit_llm::Part;
use wingsuit_llm::fake::FakeLlm;
use wingsuit_pilot::config::PilotConfig;
use wingsuit_pilot::pilot::{Pilot, PilotDeps};
use wingsuit_pilot::step::StepOutcome;
use wingsuit_pilot::ui::UiOut;
use wingsuit_pilot::web::{Browser, OpenMode, Opener};
use wingsuit_proto::screen::{WindowInfo, WindowRef, WindowSnapshot};
use wingsuit_trace::{MemorySink, Tracer};

const SAFARI: WindowRef = WindowRef {
    pid: 40,
    window_id: 400,
};
const PRICING: &str = "https://example.com/pricing";

/// The page at `url` in Safari, once loaded: the Pro plan's price in its text.
fn page(url: &str) -> WindowSnapshot {
    let mut bar = el(0, "AXTextField", "Address bar", r(50., 30.));
    bar.value = Some(url.into());
    bar.path = "AXWindow/AXToolbar/AXTextField".into();
    let mut root = el(1, "AXWebArea", "Pricing", r(0., 60.));
    root.path = "AXWindow/AXWebArea".into();
    root.value = Some(url.into());
    let mut price = el(2, "AXStaticText", "Pro: $12 a month", r(35., 190.));
    price.path = "AXWindow/AXWebArea/AXStaticText".into();
    WindowSnapshot {
        info: info(SAFARI, "Safari", "com.apple.Safari", "Pricing", false),
        elements: vec![bar, root, price],
        t_ns: 1,
    }
}

/// A browser that shows each page it is asked to open, and records how it was asked.
struct FakeBrowser {
    driver: Arc<FakeDriver>,
    opened: Mutex<Vec<(String, OpenMode)>>,
    shown: Mutex<usize>,
}

#[async_trait]
impl Opener for FakeBrowser {
    async fn open(&self, url: &str, _: Option<&Browser>, mode: OpenMode) -> Result<(), String> {
        self.opened.lock().unwrap().push((url.into(), mode));
        self.driver.add_window(page(url));
        Ok(())
    }

    async fn show_app(&self, _: &str) -> Result<(), String> {
        *self.shown.lock().unwrap() += 1;
        Ok(())
    }

    async fn show_window(&self, _: &WindowInfo) -> Result<(), String> {
        *self.shown.lock().unwrap() += 1;
        Ok(())
    }
}

/// A pilot over the Mail desktop with that browser and a cloud model answering `replies`.
fn go_pilot(replies: &[&str]) -> (P, Arc<FakeBrowser>, Arc<FakeLlm>) {
    let fake = mail_driver();
    let browser = Arc::new(FakeBrowser {
        driver: fake.clone(),
        opened: Mutex::new(Vec::new()),
        shown: Mutex::new(0),
    });
    let brain = Arc::new(FakeLlm::new(replies.iter().map(|s| end_turn(s)).collect()));
    let decider = Arc::new(picker(&[]));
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
            cfg: Arc::new(PilotConfig::default()),
            llm: Some(
                tokio::sync::watch::channel(llm_router(brain.clone(), brain.clone(), true)).1,
            ),
            ocr: None,
            skills: None,
            facts: None,
        },
        Some(browser.clone()),
    );
    let p = P {
        fake,
        decider,
        ui,
        sink,
        pilot,
        skills: None,
    };
    (p, browser, brain)
}

/// The words of model request `i`.
fn seen(brain: &FakeLlm, i: usize) -> String {
    brain.requests()[i].1.messages[0]
        .parts
        .iter()
        .find_map(|part| match part {
            Part::Text(text) => Some(text.clone()),
            _ => None,
        })
        .unwrap_or_default()
}

/// Asked something only a web page shows, the agent opens the page itself: the web rule's
/// opener, in the background, nothing raised; then it reads the page and answers.
#[tokio::test(start_paused = true)]
async fn the_agent_opens_a_page_through_the_web_rule_in_the_background() {
    let go = format!(
        r#"{{"note":"Opening the pricing page","actions":[{{"do":"go","url":"{PRICING}","n":null,"text":null,"keys":null,"path":null,"app":null,"dir":null}}],"done":false,"answer":null,"ask":null}}"#
    );
    let answer = r#"{"note":"Found it","actions":[],"done":true,"answer":"The Pro plan is $12 a month.","ask":null}"#;
    let verdict = r#"{"verdict":"achieved","reason":"the page shows $12 a month"}"#;
    let (p, browser, brain) = go_pilot(&[&go, answer, verdict]);
    type_in(&p, "how much is the pro plan on their pricing page").await;
    idle(&p).await;
    assert_eq!(
        *browser.opened.lock().unwrap(),
        [(PRICING.to_string(), OpenMode::Background)],
        "{:?}",
        status(&p)
    );
    assert_eq!(*browser.shown.lock().unwrap(), 0);
    // Two turns, then the audit checks the answer against the page.
    assert_eq!(brain.requests().len(), 3, "{:?}", status(&p));
    let page = seen(&brain, 1);
    assert!(
        page.contains("Safari") && page.contains("$12 a month"),
        "{page}"
    );
    let audit = seen(&brain, 2);
    assert!(
        audit.contains("<answer>The Pro plan is $12 a month.</answer>"),
        "{audit}"
    );
    assert!(
        matches!(
            status(&p).outcomes.as_slice(),
            [(_, StepOutcome::Answered { text })] if text.contains("$12")
        ),
        "{:?}",
        status(&p)
    );
}

/// Safari in front showing a page on this Mac: its address is no web address, so the loop
/// never reads or acts in it.
fn local_page() -> WindowSnapshot {
    let mut bar = el(0, "AXTextField", "Address bar", r(50., 30.));
    bar.value = Some("file:///Users/me/plans.html".into());
    bar.path = "AXWindow/AXToolbar/AXTextField".into();
    let mut root = el(1, "AXWebArea", "plans", r(0., 60.));
    root.path = "AXWindow/AXWebArea".into();
    root.value = Some("file:///Users/me/plans.html".into());
    let mut text = el(2, "AXStaticText", "Surprise party on Friday", r(35., 190.));
    text.path = "AXWindow/AXWebArea/AXStaticText".into();
    WindowSnapshot {
        info: info(
            WindowRef {
                pid: 40,
                window_id: 401,
            },
            "Safari",
            "com.apple.Safari",
            "plans",
            true,
        ),
        elements: vec![bar, root, text],
        t_ns: 1,
    }
}

/// A tab whose page can't be verified stays hidden, but it is no dead end: the agent may still
/// open the page the request names, in the background, and work there.
#[tokio::test(start_paused = true)]
async fn from_a_tab_that_cannot_be_verified_the_agent_still_opens_the_page_it_needs() {
    const WIKI: &str = "https://en.wikipedia.org/wiki/Eiffel_Tower";
    let go = format!(
        r#"{{"note":"Opening the article","actions":[{{"do":"go","url":"{WIKI}"}}],"done":false,"answer":null,"ask":null}}"#
    );
    let answer = r#"{"note":"Found it","actions":[],"done":true,"answer":"It was completed in 1889.","ask":null}"#;
    let (p, browser, brain) = go_pilot(&[&go, answer]);
    p.fake.add_window(local_page());
    type_task(
        &p,
        "t1",
        "in Safari, find out on Wikipedia when the Eiffel Tower was completed",
        None,
    )
    .await;
    idle(&p).await;
    assert_eq!(
        *browser.opened.lock().unwrap(),
        [(WIKI.to_string(), OpenMode::Background)],
        "{:?}",
        status(&p)
    );
    assert_eq!(*browser.shown.lock().unwrap(), 0);
    for (_, request) in brain.requests() {
        assert!(
            !format!("{:?}", request.messages).contains("Surprise party"),
            "the hidden page was shown"
        );
    }
    assert!(
        matches!(
            status(&p).outcomes.as_slice(),
            [(_, StepOutcome::Answered { text })] if text.contains("1889")
        ),
        "{:?}",
        status(&p)
    );
}
