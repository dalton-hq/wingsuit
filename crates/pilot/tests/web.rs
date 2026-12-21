//! A request that only opens a web page goes straight to the browser: no model, no look at a
//! window. A fake opener records requests for foreground and background presentation.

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
use wingsuit_pilot::events::PilotEvent;
use wingsuit_pilot::pilot::{Pilot, PilotDeps};
use wingsuit_pilot::step::StepOutcome;
use wingsuit_pilot::ui::UiOut;
use wingsuit_pilot::web::{Browser, OpenMode, Opener};
use wingsuit_proto::clock::now_ns;
use wingsuit_proto::screen::WindowInfo;
use wingsuit_trace::{MemorySink, Tracer, names};

/// Records what it was asked to open.
#[derive(Default)]
struct FakeOpener {
    opened: Mutex<Vec<(String, Option<Browser>)>>,
    modes: Mutex<Vec<OpenMode>>,
    shown: Mutex<Vec<String>>,
    shown_windows: Mutex<Vec<WindowInfo>>,
    exposure_checks: Mutex<Vec<WindowInfo>>,
    covered: bool,
    disappeared: bool,
    on_show: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    fails: bool,
}

#[async_trait]
impl Opener for FakeOpener {
    async fn show_app(&self, app: &str) -> Result<(), String> {
        self.shown.lock().unwrap().push(app.to_owned());
        if let Some(change) = self.on_show.lock().unwrap().take() {
            change();
        }
        Ok(())
    }

    async fn show_window(&self, win: &WindowInfo) -> Result<(), String> {
        self.shown_windows.lock().unwrap().push(win.clone());
        if self.fails {
            return Err("requested window is no longer available".into());
        }
        if let Some(change) = self.on_show.lock().unwrap().take() {
            change();
        }
        Ok(())
    }

    async fn window_exposed(&self, win: &WindowInfo) -> Result<bool, String> {
        self.exposure_checks.lock().unwrap().push(win.clone());
        if self.disappeared {
            Err("window is outside this Space".into())
        } else {
            Ok(!self.covered)
        }
    }

    async fn open(
        &self,
        url: &str,
        browser: Option<&Browser>,
        mode: OpenMode,
    ) -> Result<(), String> {
        self.modes.lock().unwrap().push(mode);
        self.opened
            .lock()
            .unwrap()
            .push((url.into(), browser.cloned()));
        if self.fails {
            Err("Unable to find application named 'Safari'".into())
        } else {
            Ok(())
        }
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
    web_pilot_seeing(opener, decider, cfg, llm, None)
}

/// A web pilot that reads the text in its windows' pixels with `ocr`.
fn web_pilot_seeing(
    opener: Arc<FakeOpener>,
    decider: FakeDecider,
    cfg: PilotConfig,
    llm: Option<Arc<LlmRouter>>,
    ocr: Option<Arc<dyn wingsuit_pilot::vision::Ocr>>,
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
            ocr,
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

// ---------------------------------------------------------------- the task loop on a page

/// What request `i` showed the model: its first text part.
/// The task loop's own turns: every request but the audits of a "done".
fn turns(llm: &FakeLlm) -> Vec<(String, wingsuit_llm::LlmRequest)> {
    llm.requests()
        .into_iter()
        .filter(|(_, req)| !req.system.starts_with(wingsuit_pilot::drive::VERIFY_PROMPT))
        .collect()
}

fn observation(llm: &FakeLlm, i: usize) -> String {
    shown(&llm.requests()[i].1)
}

fn shown(request: &wingsuit_llm::LlmRequest) -> String {
    // A turn with a picture has it before its words.
    request
        .messages
        .first()
        .map(|m| {
            m.parts
                .iter()
                .filter_map(|p| match p {
                    wingsuit_llm::Part::Text(text) => Some(text.as_str()),
                    wingsuit_llm::Part::ImagePng(_) => None,
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The number the task loop's observation gives the element labelled `label`.
fn listed(observation: &str, label: &str) -> Option<u32> {
    observation.lines().find_map(|line| {
        let (n, rest) = line.trim().split_once(". ")?;
        (rest.split('"').nth(1) == Some(label))
            .then(|| n.parse().ok())
            .flatten()
    })
}

fn number(observation: &str, label: &str) -> u32 {
    listed(observation, label).unwrap_or_else(|| panic!("{label} is not listed in {observation}"))
}

/// One loop turn that asks the person `question`.
fn asks(question: &str) -> String {
    format!(r#"{{"note":"Checking","actions":[],"answer":null,"ask":"{question}","done":false}}"#)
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
async fn a_page_with_a_follow_up_takes_the_usual_path() {
    let opener = Arc::new(FakeOpener::default());
    let p = web_pilot(&opener);
    type_in(&p, "open example.com and click reply").await;
    idle(&p).await;
    assert!(opener.opened().is_empty());
}

fn link_page(url: &str, title: &str, label: &str) -> wingsuit_proto::screen::WindowSnapshot {
    let mut page = guide_page();
    page.info.title = title.into();
    page.elements[0].label = title.into();
    page.elements[0].value = Some(url.into());
    page.elements[1].value = Some(url.into());
    let link = &mut page.elements[2];
    link.role = "AXLink".into();
    link.path = "AXWindow/AXWebArea/AXGroup/AXLink".into();
    link.label = label.into();
    page
}

const GUIDE: &str = "https://example.org/guide";
const DETAILS: &str = "open example.org/guide and press the Details button";

fn guide_page() -> wingsuit_proto::screen::WindowSnapshot {
    use wingsuit_proto::screen::{WindowRef, WindowSnapshot};
    let guide = WindowRef {
        pid: 64,
        window_id: 42,
    };
    let mut area = el(30, "AXWebArea", "Example", r(12., 112.));
    area.path = "AXWindow/AXWebArea".into();
    let mut bar = el(31, "AXTextField", "smart search field", r(20., 30.));
    bar.path = "AXWindow/AXToolbar/AXTextField".into();
    bar.value = Some(GUIDE.into());
    let mut details = el(32, "AXButton", "Details", r(150., 180.));
    details.path = "AXWindow/AXWebArea/AXButton".into();
    WindowSnapshot {
        info: info(
            guide,
            "Safari",
            "com.apple.Safari",
            "Example — Guide",
            false,
        ),
        elements: vec![area, bar, details],
        t_ns: 1,
    }
}

#[tokio::test(start_paused = true)]
async fn a_matching_heading_is_not_a_button() {
    let opener = Arc::new(FakeOpener::default());
    let p = web_pilot(&opener);
    let mut page = guide_page();
    page.elements[0].value = Some(GUIDE.into());
    page.elements[1].value = None;
    page.elements[2].role = "AXHeading".into();
    page.elements[2].path = "AXWindow/AXWebArea/AXHeading".into();
    p.fake.add_window(page);
    type_in(&p, DETAILS).await;
    idle(&p).await;
    assert!(clicks(&p.fake).is_empty());
    assert_eq!(snapshots_of(&p.fake, MAIL), 0);
}

fn suggested_site(intent: &str) -> (P, Arc<FakeOpener>, Arc<FakeLlm>) {
    let opener = Arc::new(FakeOpener::default());
    let plan = serde_json::json!({
        "service": "Geography practice", "success": "Opened",
        "kind": "web", "target": "https://example.com/",
        "alternatives": ["https://localhost/", "https://example.org/"],
        "intent": intent, "count": 1
    });
    let llm = Arc::new(FakeLlm::new(vec![
        end_turn(&plan.to_string()),
        // The loop holds its first question once: the model asks it twice.
        end_turn(&asks("Which difficulty?")),
        end_turn(&asks("Which difficulty?")),
    ]));
    let p = web_pilot_with(
        opener.clone(),
        picker(&[]),
        PilotConfig::default(),
        Some(llm_router(llm.clone(), llm.clone(), false)),
    );
    (p, opener, llm)
}

async fn submit_show(p: &P, id: &str, text: &str, dry_run: bool) {
    send(
        p,
        PilotEvent::Typed {
            text: text.into(),
            t_ns: now_ns(),
            task: Some(wingsuit_pilot::events::TaskTag {
                id: id.into(),
                overrides: wingsuit_proto::messages::TaskOverrides {
                    dry_run: Some(dry_run),
                    show: true,
                },
            }),
        },
    )
    .await;
}

async fn show_task(p: &P, id: &str, text: &str, dry_run: bool) {
    submit_show(p, id, text, dry_run).await;
    idle(p).await;
}

#[tokio::test(start_paused = true)]
async fn show_task_requires_a_connected_shell_and_interactive_core() {
    for headless in [true, false] {
        let opener = Arc::new(FakeOpener::default());
        let p = web_pilot_with(
            opener.clone(),
            picker(&[]),
            PilotConfig {
                headless,
                ..Default::default()
            },
            None,
        );
        if !headless {
            send(&p, PilotEvent::Shell { attached: false }).await;
        }
        show_task(&p, "job", "open example.com", false).await;
        assert!(opener.opened().is_empty());
        assert!(
            matches!(task_outcomes(&p, "job").as_slice(), [(_, StepOutcome::Blocked(reason))] if reason.contains("--show"))
        );
    }
}

fn practice_window(id: u32, focused: bool) -> wingsuit_proto::screen::WindowSnapshot {
    let mut page = link_page("https://example.com/", "Example — Practice", "Begin");
    page.info.win.window_id = id;
    page.info.focused = focused;
    page.elements[0].frame = page.info.frame;
    page
}

#[tokio::test(start_paused = true)]
async fn duplicate_visible_pages_do_not_authorize_background_or_link_launches() {
    for quiet in [false, true] {
        let (p, opener, _) = suggested_site("open");
        p.fake.add_window(practice_window(1, true));
        p.fake.add_window(practice_window(2, false));
        if quiet {
            type_task(&p, "job", "Open a geography practice website", None).await;
        } else {
            type_in(&p, "Open example.com in Safari and click the Begin link").await;
        }
        idle(&p).await;
        assert!(opener.shown_windows.lock().unwrap().is_empty());
        assert!(opener.opened().is_empty());
        assert!(clicks(&p.fake).is_empty());
    }
}

#[path = "web/achievement.rs"]
mod achievement;

#[path = "web/transfer.rs"]
mod transfer;

#[path = "web/page_tools.rs"]
mod page_tools;
