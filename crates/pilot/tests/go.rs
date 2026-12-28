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
use wingsuit_pilot::events::PilotEvent;
use wingsuit_pilot::pilot::{Pilot, PilotDeps};
use wingsuit_pilot::step::StepOutcome;
use wingsuit_pilot::ui::UiOut;
use wingsuit_pilot::web::{Browser, OpenMode, Opener};
use wingsuit_proto::messages::AgentState;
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
    /// Where the site sends the tab on to, whatever address was asked.
    sends_to: Mutex<Option<&'static str>>,
    /// The browser's window is on a desktop that isn't showing.
    other_desktop: std::sync::atomic::AtomicBool,
    /// What changes on screen instead of the page opening.
    instead: Mutex<Option<WindowSnapshot>>,
}

#[async_trait]
impl Opener for FakeBrowser {
    async fn open(&self, url: &str, _: Option<&Browser>, mode: OpenMode) -> Result<(), String> {
        self.opened.lock().unwrap().push((url.into(), mode));
        if let Some(other) = self.instead.lock().unwrap().take() {
            self.driver.add_window(other);
            return Ok(());
        }
        let lands = self.sends_to.lock().unwrap().unwrap_or(url);
        let mut shown = page(lands);
        if self.other_desktop.load(std::sync::atomic::Ordering::SeqCst) {
            shown.info.on_screen = false;
            shown.info.other_desktop = true;
        }
        self.driver.add_window(shown);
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
        sends_to: Mutex::new(None),
        other_desktop: false.into(),
        instead: Mutex::new(None),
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

/// An address can send the tab on to another site (a short link, a name that moved, a sign-in):
/// where it settles is the page that opened. The agent is told that address, and does not wait
/// out the whole launch for it.
#[tokio::test(start_paused = true)]
async fn an_address_that_sends_the_tab_on_to_another_site_is_opened() {
    let go = format!(
        r#"{{"note":"Opening the pricing page","actions":[{{"do":"go","url":"{PRICING}"}}],"done":false,"answer":null,"ask":null}}"#
    );
    let answer = r#"{"note":"Found it","actions":[],"done":true,"answer":"The Pro plan is $12 a month.","ask":null}"#;
    let verdict = r#"{"verdict":"achieved","reason":"the page shows $12 a month"}"#;
    let (p, browser, brain) = go_pilot(&[&go, answer, verdict]);
    *browser.sends_to.lock().unwrap() = Some("https://plans.example.net/pro");
    let began = tokio::time::Instant::now();
    type_in(&p, "how much is the pro plan on their pricing page").await;
    idle(&p).await;
    let page = seen(&brain, 1);
    assert!(page.contains("$12 a month"), "{page}");
    assert!(
        page.contains("done: https://plans.example.net/pro is open"),
        "{page}"
    );
    assert!(began.elapsed().as_secs() < 8, "{:?}", began.elapsed());
}

/// Live 2026-12-20: a page's "wants to know your location" bubble is a window of the browser
/// too, with no title, in front of the one with the tabs. Taken for the window an address opens
/// in, it made every address that sends the tab on wait out the whole launch and fail.
#[tokio::test(start_paused = true)]
async fn a_bubble_over_the_browser_is_not_where_a_page_opens() {
    let go = format!(
        r#"{{"note":"Opening the pricing page","actions":[{{"do":"go","url":"{PRICING}"}}],"done":false,"answer":null,"ask":null}}"#
    );
    let answer = r#"{"note":"Found it","actions":[],"done":true,"answer":"The Pro plan is $12 a month.","ask":null}"#;
    let verdict = r#"{"verdict":"achieved","reason":"the page shows $12 a month"}"#;
    let (p, browser, brain) = go_pilot(&[&go, answer, verdict]);
    let mut bubble = page("https://example.org/");
    // The window list is front to back.
    bubble.info.win.window_id = 390;
    bubble.info.title = String::new();
    bubble.elements.clear();
    let mut before = page("https://example.org/");
    before.info.title = "Birds".into();
    p.fake.add_window(bubble);
    p.fake.add_window(before);
    *browser.sends_to.lock().unwrap() = Some("https://plans.example.net/pro");
    type_in(&p, "how much is the pro plan on their pricing page").await;
    idle(&p).await;
    let page = seen(&brain, 1);
    assert!(
        page.contains("done: https://plans.example.net/pro is open"),
        "{page}"
    );
}

/// Live 2026-12-20: asked for a page the browser's front tab already showed, the open made a new
/// tab with the very same title, so no window seemed to change: 14.6 s, then "Couldn't open that
/// page". Its exact address tells it. A page of that title at another address never counts.
#[tokio::test(start_paused = true)]
async fn a_page_the_browser_already_shows_is_found_by_its_address() {
    let go = format!(
        r#"{{"note":"Opening the pricing page","actions":[{{"do":"go","url":"{PRICING}","app":"Safari"}}],"done":false,"answer":null,"ask":null}}"#
    );
    let answer = r#"{"note":"Found it","actions":[],"done":true,"answer":"The Pro plan is $12 a month.","ask":null}"#;
    let verdict = r#"{"verdict":"achieved","reason":"the page shows $12 a month"}"#;
    for (stays, found) in [(PRICING, true), ("https://other.example/pricing", false)] {
        let (p, browser, brain) = go_pilot(&[&go, answer, verdict, answer, verdict]);
        p.fake.add_window(page(stays));
        *browser.instead.lock().unwrap() = Some(page(stays));
        let began = tokio::time::Instant::now();
        type_in(&p, "how much is the pro plan on their pricing page").await;
        idle(&p).await;
        let after = seen(&brain, 1);
        assert_eq!(after.contains("is open in Safari"), found, "{after}");
        assert_eq!(after.contains("$12 a month"), found, "{after}");
        if found {
            assert!(began.elapsed().as_secs() < 8, "{:?}", began.elapsed());
        }
    }
}

/// The person's own page that only changes its title meanwhile is never taken for it: the open
/// goes to the browser's front window, so a window behind is not where it landed.
#[tokio::test(start_paused = true)]
async fn a_page_behind_that_changes_its_title_is_not_where_the_open_landed() {
    let go = format!(
        r#"{{"note":"Opening the pricing page","actions":[{{"do":"go","url":"{PRICING}"}}],"done":false,"answer":null,"ask":null}}"#
    );
    let answer =
        r#"{"note":"No page","actions":[],"done":true,"answer":"It did not open.","ask":null}"#;
    let (p, browser, brain) = go_pilot(&[&go, answer, answer, answer]);
    let window = |id: u32, title: &str, words: &str| {
        let mut at = page("https://mail.example/inbox");
        at.info.win.window_id = id;
        at.info.title = title.into();
        at.elements[2].label = words.into();
        at
    };
    // Front to back: the window the browser opens into, then the person's mail.
    p.fake.add_window(window(390, "Reading", "An article"));
    p.fake
        .add_window(window(401, "Inbox (3)", "A private note"));
    // The browser never shows the page, and the mail's count goes up.
    let mail = window(401, "Inbox (4)", "A private note");
    *browser.instead.lock().unwrap() = Some(mail);
    type_in(&p, "how much is the pro plan on their pricing page").await;
    idle(&p).await;
    for (_, request) in brain.requests() {
        assert!(
            !format!("{:?}", request.messages).contains("A private note"),
            "the person's own page was shown"
        );
    }
}

/// Safari in front on a page that tells no address, so the loop never reads or acts in it.
fn local_page() -> WindowSnapshot {
    let mut bar = el(0, "AXTextField", "Address bar", r(50., 30.));
    bar.path = "AXWindow/AXToolbar/AXTextField".into();
    let mut root = el(1, "AXWebArea", "plans", r(0., 60.));
    root.path = "AXWindow/AXWebArea".into();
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

/// A pause while a page is checked and brought forward only delays it.
/// After Resume it is checked again, shown and worked in.
#[tokio::test(start_paused = true)]
async fn a_pause_while_a_page_is_brought_forward_only_delays_it() {
    let go = format!(
        r#"{{"note":"Opening the pricing page","actions":[{{"do":"go","url":"{PRICING}","app":"Safari","front":true}}],"done":false,"answer":null,"ask":null}}"#
    );
    let answer = r#"{"note":"Found it","actions":[],"done":true,"answer":"The Pro plan is $12 a month.","ask":null}"#;
    let verdict = r#"{"verdict":"achieved","reason":"the page shows $12 a month"}"#;
    // While the page is looked for, before it is raised, and after.
    for after in [250, 750, 1250] {
        let (p, browser, brain) = go_pilot(&[&go, answer, verdict, answer, verdict]);
        // Safari has the page open already, so it is only brought forward.
        let mut open = page(PRICING);
        open.info.title = "Pricing | Example".into();
        p.fake.add_window(open);
        // Every read of the page takes half a second.
        p.fake.set_latency_for("snapshot", ms(500));
        type_in(&p, "how much is the pro plan on their pricing page").await;
        until(|| brain.requests().len() == 1).await;
        tokio::time::sleep(ms(after)).await;
        let pause = PilotEvent::Pause {
            agent: "A".into(),
            seat: status(&p).agents[0].seat.unwrap(),
        };
        send(&p, pause).await;
        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        assert_eq!(status(&p).agents[0].state, AgentState::Paused, "{after}");
        assert_eq!(brain.requests().len(), 1, "{after}: planned while paused");

        send(&p, PilotEvent::Resume { agent: "A".into() }).await;
        idle(&p).await;
        assert!(
            matches!(
                status(&p).outcomes.as_slice(),
                [(_, StepOutcome::Answered { text })] if text.contains("$12")
            ),
            "{after}: {:?}",
            status(&p)
        );
        assert!(*browser.shown.lock().unwrap() > 0, "{after}: never shown");
        assert!(browser.opened.lock().unwrap().is_empty(), "{after}");
    }
}

/// The browser's only window is on a desktop that isn't showing: the page opens there and is
/// read there. Live 2026-12-20: it had opened, and 12 s later the agent was told to have the
/// window brought into view.
#[tokio::test(start_paused = true)]
async fn a_page_that_opens_on_another_desktop_is_read_there() {
    let (p, browser, brain) = go_pilot(&[
        r#"{"note":"Opening the pricing page","question":true,"actions":[{"do":"go","url":"https://example.com/pricing"}],"answer":null,"ask":null,"done":false}"#,
        r#"{"note":"Read it","question":true,"actions":[],"answer":"Pro is $12 a month.","ask":null,"done":true}"#,
    ]);
    browser
        .other_desktop
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let started = tokio::time::Instant::now();
    type_in(&p, "how much is the Pro plan on example.com").await;
    idle(&p).await;
    assert!(
        started.elapsed() < std::time::Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
    let after = seen(&brain, 1);
    assert!(after.contains("Pro: $12 a month"), "{after}");
    assert!(after.contains("(on another desktop)"), "{after}");
    assert_eq!(*browser.shown.lock().unwrap(), 0, "nothing is brought up");
    assert!(
        matches!(
            status(&p).outcomes.as_slice(),
            [(_, StepOutcome::Answered { .. })]
        ),
        "{:?}",
        status(&p)
    );
}

/// A browser stops reporting what changes on a page nobody can see, so a step there would be
/// blind: typed words and presses wait for the window. A link loads a new page, which it does
/// report. Live 2026-12-20: Chromium took a name and a choice on such a page, sent them with the
/// form, and showed neither.
#[tokio::test(start_paused = true)]
async fn a_page_on_another_desktop_is_never_filled_in_blind() {
    for (step, refused) in [
        (r#"{"do":"type","n":1,"text":"Tal"}"#, true),
        (r#"{"do":"click","n":2}"#, true),
        (r#"{"do":"click","n":3}"#, false),
    ] {
        let act = format!(
            r#"{{"note":"Working","question":false,"actions":[{step}],"answer":null,"ask":null,"done":false}}"#
        );
        let (p, browser, brain) = go_pilot(&[
            r#"{"note":"Opening the form","question":false,"actions":[{"do":"go","url":"https://example.com/pricing"}],"answer":null,"ask":null,"done":false}"#,
            &act,
            r#"{"note":"Asking","question":false,"actions":[],"answer":null,"ask":"Could you bring Safari here?","done":false}"#,
        ]);
        let mut form = page(PRICING);
        form.info.on_screen = false;
        form.info.other_desktop = true;
        for (at, role, label) in [
            (3, "AXTextField", "Name"),
            (4, "AXButton", "Choose Pro"),
            (5, "AXLink", "Terms"),
        ] {
            let mut el = el(at, role, label, r(35., 200. + 40. * f64::from(at)));
            el.path = format!("AXWindow/AXWebArea/{role}");
            form.elements.push(el);
        }
        *browser.instead.lock().unwrap() = Some(form);
        type_in(&p, "sign me up on example.com").await;
        idle(&p).await;
        let after = seen(&brain, 2);
        assert_eq!(
            after.contains(wingsuit_pilot::copy::PAGE_ON_ANOTHER_DESKTOP),
            refused,
            "{step}: {after}"
        );
    }
}
