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
use wingsuit_proto::messages::BarButton;
use wingsuit_proto::screen::{ActionKind, WindowInfo, WindowRef};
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
    default: Option<Browser>,
    fails: bool,
}

#[async_trait]
impl Opener for FakeOpener {
    async fn show_app(&self, app: &str) -> Result<(), String> {
        self.shown.lock().unwrap().push(app.to_owned());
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
        browser: Option<Browser>,
        mode: OpenMode,
    ) -> Result<(), String> {
        self.modes.lock().unwrap().push(mode);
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

/// A model that answers from a script, read against what it was shown: `«label»` in a reply
/// becomes the number the request's observation gives that element (0, no number, when it
/// is not listed), so a scripted loop turn clicks by label the way the planner does.
struct Labels(Arc<FakeLlm>);

#[async_trait]
impl wingsuit_llm::LlmClient for Labels {
    async fn complete(
        &self,
        model: &str,
        request: &wingsuit_llm::LlmRequest,
    ) -> Result<wingsuit_llm::LlmResponse, wingsuit_llm::LlmError> {
        let mut answer = self.0.complete(model, request).await?;
        let seen = shown(request);
        while let Some(start) = answer.text.find('«') {
            let open = start + '«'.len_utf8();
            let Some(len) = answer.text[open..].find('»') else {
                break;
            };
            let n = listed(&seen, &answer.text[open..open + len]).unwrap_or(0);
            answer
                .text
                .replace_range(start..open + len + '»'.len_utf8(), &n.to_string());
        }
        Ok(answer)
    }

    async fn stream(
        &self,
        model: &str,
        req: &wingsuit_llm::LlmRequest,
        _: tokio::sync::mpsc::Sender<wingsuit_llm::LlmEvent>,
    ) -> Result<wingsuit_llm::LlmResponse, wingsuit_llm::LlmError> {
        self.complete(model, req).await
    }

    fn provider(&self) -> &'static str {
        "fake"
    }
}

/// A web pilot whose model answers `replies` in order, on this Mac (one model for every
/// role, so a loop turn never escalates).
fn labelled_pilot(opener: &Arc<FakeOpener>, replies: &[&str]) -> (P, Arc<FakeLlm>) {
    let llm = Arc::new(FakeLlm::new(replies.iter().map(|r| end_turn(r)).collect()));
    let labels: Arc<dyn wingsuit_llm::LlmClient> = Arc::new(Labels(llm.clone()));
    let p = web_pilot_with(
        opener.clone(),
        picker(&[]),
        PilotConfig::default(),
        Some(llm_router(labels.clone(), labels, false)),
    );
    (p, llm)
}

/// One loop turn that runs `actions` in order.
fn acts(note: &str, actions: &[&str]) -> String {
    format!(
        r#"{{"note":"{note}","actions":[{}],"answer":null,"ask":null,"done":false}}"#,
        actions.join(",")
    )
}

/// A click on the element labelled `label`.
fn click(label: &str) -> String {
    format!(r#"{{"do":"click","n":«{label}»}}"#)
}

/// One loop turn that asks the person `question`.
fn asks(question: &str) -> String {
    format!(r#"{{"note":"Checking","actions":[],"answer":null,"ask":"{question}","done":false}}"#)
}

/// One loop turn that sees the goal reached and says `answer`.
fn finished(answer: &str) -> String {
    format!(r#"{{"note":"Done","actions":[],"answer":"{answer}","ask":null,"done":true}}"#)
}

/// One loop turn that leaves the page, because `why`.
fn leaves(why: &str) -> String {
    acts("Leaving", &[&format!(r#"{{"do":"leave","text":"{why}"}}"#)])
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
    assert_eq!(*opener.modes.lock().unwrap(), [OpenMode::Visible]);
    untouched(&p);
    let rules = marks_named(&p.sink, names::DECIDE_RULE);
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0].attrs["rule"], "web");
    let previews = marks_named(&p.sink, names::OVERLAY_SHOWN);
    let actions = marks_named(&p.sink, names::DRIVER_ACTION);
    assert_eq!((previews.len(), actions.len()), (1, 1));
    assert_eq!(previews[0].attrs["mark"], "bar");
    assert_eq!(previews[0].agent, actions[0].agent);
    assert_eq!(previews[0].utterance, actions[0].utterance);
    assert!(previews[0].start_ns <= actions[0].start_ns);
}

#[tokio::test(start_paused = true)]
async fn the_page_and_browser_are_visible_and_stoppable_before_launch() {
    for text in [
        "open example.com in safari",
        "open example.com and click Pricing",
    ] {
        let opener = Arc::new(FakeOpener::default());
        let p = web_pilot(&opener);
        type_in(&p, text).await;
        until(|| {
            !opener.opened().is_empty()
                || bars(&p.ui).iter().any(|b| {
                    b.text.starts_with("Opening example.com in ")
                        && b.button == Some(BarButton::Stop)
                })
        })
        .await;
        assert!(opener.opened().is_empty(), "{text}");
        tokio::time::sleep(std::time::Duration::from_millis(40)).await;
        send(
            &p,
            PilotEvent::Stop {
                agent: None,
                t_ns: now_ns(),
            },
        )
        .await;
        idle(&p).await;
        assert!(opener.opened().is_empty(), "{text}");
        assert!(marks_named(&p.sink, names::DRIVER_ACTION).is_empty());
        untouched(&p);
    }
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
    assert_eq!(*opener.modes.lock().unwrap(), [OpenMode::Visible]);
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
    assert!(marks_named(&p.sink, names::OVERLAY_SHOWN).is_empty());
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
        assert_eq!(*opener.shown.lock().unwrap(), [apps], "{said:?}");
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

/// A macOS prompt, focused in front of everything.
fn prompt_window() -> wingsuit_proto::screen::WindowSnapshot {
    wingsuit_proto::screen::WindowSnapshot {
        info: info(
            WindowRef {
                pid: 900,
                window_id: 90,
            },
            "UserNotificationCenter",
            "com.apple.UserNotificationCenter",
            "",
            true,
        ),
        elements: vec![],
        t_ns: 1,
    }
}

/// A macOS prompt that was already up before the request (another app's consent, say) is the
/// user's to answer and has nothing to do with the page: the page still opens and is worked.
#[tokio::test(start_paused = true)]
async fn a_prompt_already_up_before_the_page_opens_does_not_stop_it() {
    let opener = Arc::new(FakeOpener::default());
    let p = web_pilot(&opener);
    p.fake.add_window(prompt_window());
    type_in(&p, "open example.com and click Pricing").await;
    until(|| !opener.opened().is_empty()).await;
    p.fake
        .add_window(link_page("https://example.com", "Example", "Pricing"));
    idle(&p).await;
    assert!(
        !outcomes(&p)
            .iter()
            .any(|o| *o == StepOutcome::Waiting(copy::MACOS_PROMPT.into())),
        "{:?}",
        outcomes(&p)
    );
    assert!(!cursors(&p.ui).is_empty(), "{:?}", outcomes(&p));
}

/// A prompt that comes up while the page opens may be the open's own: the user answers it
/// first.
#[tokio::test(start_paused = true)]
async fn a_prompt_that_comes_up_while_the_page_opens_is_left_to_the_user() {
    let opener = Arc::new(FakeOpener::default());
    let p = web_pilot(&opener);
    type_in(&p, "open example.com and click Pricing").await;
    until(|| !opener.opened().is_empty()).await;
    p.fake.add_window(prompt_window());
    idle(&p).await;
    assert_eq!(
        outcomes(&p),
        [StepOutcome::Waiting(copy::MACOS_PROMPT.into())]
    );
}

#[tokio::test(start_paused = true)]
async fn a_fast_load_shows_the_open_and_draws_the_target_before_the_old_poll_interval() {
    let opener = Arc::new(FakeOpener::default());
    let p = web_pilot(&opener);
    type_in(&p, "open example.com and click Pricing").await;
    until(|| !opener.opened().is_empty()).await;
    let start = tokio::time::Instant::now();
    let open_bars = bars(&p.ui);
    p.fake
        .add_window(link_page("https://example.com", "Example", "Pricing"));
    until(|| !cursors(&p.ui).is_empty()).await;
    assert!(
        start.elapsed() < std::time::Duration::from_millis(200),
        "{:?}",
        start.elapsed()
    );
    assert!(
        open_bars
            .iter()
            .any(|b| b.text.contains("example.com") && b.button.is_some()),
        "{open_bars:?}"
    );
    assert_eq!(*p.ui.actions_at_cursor.lock().unwrap(), [0]);
    idle(&p).await;
}

#[tokio::test(start_paused = true)]
async fn a_fresh_launch_only_reveals_a_covered_page_on_a_visible_request() {
    let request = "open example.com in Safari and click Pricing";
    for mode in ["covered", "show", "exposed", "background", "cli", "missing"] {
        let opener = Arc::new(FakeOpener {
            covered: mode != "exposed",
            disappeared: mode == "missing",
            ..Default::default()
        });
        let p = web_pilot(&opener);
        match mode {
            "show" => submit_show(&p, "shown", request, false).await,
            "cli" => type_task(&p, "quiet", request, None).await,
            "background" => type_in(&p, &format!("in the background, {request}")).await,
            _ => type_in(&p, request).await,
        }
        until(|| !opener.opened().is_empty() || !outcomes(&p).is_empty()).await;
        let page = link_page("https://example.com/", "Example", "Pricing");
        p.fake.add_window(page.clone());
        p.fake.on_click("m:32", |s| s.info.title = "Pricing".into());
        idle(&p).await;
        assert_eq!(opener.opened().len(), 1, "{mode}");
        let reveal = matches!(mode, "covered" | "show");
        assert_eq!(
            *opener.shown_windows.lock().unwrap(),
            reveal
                .then_some(page.info.clone())
                .into_iter()
                .collect::<Vec<_>>(),
            "{mode}"
        );
        let visible = !matches!(mode, "background" | "cli");
        let checks = opener.exposure_checks.lock().unwrap();
        assert_eq!(!checks.is_empty(), visible, "{mode}");
        assert!(checks.iter().all(|checked| checked == &page.info));
        assert!(opener.shown.lock().unwrap().is_empty());
        assert_eq!(
            clicks(&p.fake).len(),
            usize::from(!opener.disappeared),
            "{mode}"
        );
        assert_eq!(snapshots_of(&p.fake, MAIL), 0);
    }
}

#[tokio::test(start_paused = true)]
async fn a_fresh_covered_page_is_revalidated_and_takeover_retires_the_reveal() {
    for event in [
        "takeover",
        "stop",
        "document changed",
        "different Space",
        "after reveal",
    ] {
        let opener = Arc::new(FakeOpener {
            covered: true,
            ..Default::default()
        });
        let p = web_pilot(&opener);
        type_in(&p, "open example.com in Safari and click Pricing").await;
        until(|| !opener.opened().is_empty()).await;
        let mut page = link_page("https://example.com/", "Example", "Pricing");
        p.fake.add_window(page.clone());
        until(|| !opener.exposure_checks.lock().unwrap().is_empty()).await;
        assert!(opener.shown_windows.lock().unwrap().is_empty());
        match event {
            "takeover" => {
                send(
                    &p,
                    PilotEvent::Activity {
                        win: page.info.win,
                        kind: wingsuit_proto::messages::ActivityKind::MouseDown,
                        x: 10.,
                        y: 10.,
                        t_ns: now_ns(),
                    },
                )
                .await;
                until(|| !marks_named(&p.sink, names::TAKEOVER).is_empty()).await;
                send(&p, PilotEvent::Resume { agent: "A".into() }).await;
            }
            "stop" => {
                send(
                    &p,
                    PilotEvent::Stop {
                        agent: None,
                        t_ns: now_ns(),
                    },
                )
                .await;
            }
            "different Space" => {
                page.info.on_screen = false;
                p.fake.add_window(page);
            }
            _ => {
                let changed = link_page("https://example.com/other", "Example", "Pricing");
                if event == "after reveal" {
                    let driver = p.fake.clone();
                    *opener.on_show.lock().unwrap() =
                        Some(Box::new(move || driver.add_window(changed)));
                } else {
                    p.fake.add_window(changed);
                }
            }
        }
        idle(&p).await;
        assert_eq!(opener.opened().len(), 1, "{event}");
        assert_eq!(
            opener.shown_windows.lock().unwrap().len(),
            usize::from(event == "after reveal"),
            "{event}"
        );
        assert!(clicks(&p.fake).is_empty(), "{event}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_late_link_waits_on_its_page_without_opening_again_or_ignoring_stop() {
    for finish in ["ready", "changed", "stop", "missing"] {
        let opener = Arc::new(FakeOpener::default());
        let p = web_pilot(&opener);
        let mut loading = link_page("https://example.com", "Example", "Pricing");
        loading.elements.pop();
        let win = loading.info.win;
        p.fake.add_window(loading);
        p.fake.on_click("m:32", |s| s.info.title = "Pricing".into());
        type_in(&p, "open example.com and click Pricing").await;
        until(|| snapshots_of(&p.fake, win) > 0).await;
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        assert!(clicks(&p.fake).is_empty());
        assert!(outcomes(&p).is_empty(), "{finish} {:?}", outcomes(&p));
        assert!(
            bars(&p.ui)
                .iter()
                .any(|b| b.text.to_lowercase().contains("pricing") && b.button.is_some())
        );
        let start = tokio::time::Instant::now();
        if finish == "stop" {
            send(
                &p,
                PilotEvent::Stop {
                    agent: None,
                    t_ns: now_ns(),
                },
            )
            .await;
        }
        if finish != "missing" {
            let url = if finish == "changed" {
                "https://example.com/other"
            } else {
                "https://example.com/"
            };
            p.fake
                .add_window(link_page(url, "Example | Ready", "Pricing"));
        }
        idle(&p).await;
        assert_eq!(
            clicks(&p.fake).len(),
            usize::from(finish == "ready"),
            "{finish} {:?}",
            outcomes(&p)
        );
        assert!(opener.opened().is_empty());
        assert_eq!(opener.shown_windows.lock().unwrap().len(), 1);
        assert!(opener.shown.lock().unwrap().is_empty());
        assert_eq!(snapshots_of(&p.fake, MAIL), 0);
        assert!(
            start.elapsed() < std::time::Duration::from_secs(5),
            "{finish}"
        );
        if finish == "stop" {
            assert!(start.elapsed() < std::time::Duration::from_millis(100));
        }
    }
}

#[tokio::test(start_paused = true)]
async fn a_control_that_moves_or_changes_role_after_the_glide_is_not_the_one_shown() {
    for moved in [true, false] {
        let opener = Arc::new(FakeOpener::default());
        let p = web_pilot(&opener);
        let mut page = link_page("https://example.com/", "Example", "Pricing");
        p.fake.add_window(page.clone());
        type_in(&p, "open example.com and click Pricing").await;
        until(|| !cursors(&p.ui).is_empty()).await;
        if moved {
            page.elements[2].frame = r(390., 420.);
        } else {
            page.elements[2].role = "AXButton".into();
            page.elements[2].path = "AXWindow/AXWebArea/AXButton".into();
        }
        p.fake.add_window(page);
        idle(&p).await;
        assert!(clicks(&p.fake).is_empty(), "moved={moved}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_local_launch_clicks_only_the_exact_visible_link_after_the_page_loads() {
    for (said, url, browser, loaded, title, label) in [
        (
            "Open example dot com and click Learn more.",
            "https://example.com",
            None,
            "https://example.com/",
            "Example Domain",
            "Learn more",
        ),
        (
            "Open Safari and go to meadow.org/Guide?item=One&id=2 then click the Spring guide link",
            "https://meadow.org/Guide?item=One&id=2",
            Some(Browser::Safari),
            "https://meadow.org/Guide?item=One&id=2",
            "The 2026 Guide",
            "Spring  guide",
        ),
        (
            "Can you open GitHub in Safari and then click on Pricing for me?",
            "https://github.com",
            Some(Browser::Safari),
            "https://github.com/",
            "GitHub",
            "Pricing",
        ),
        (
            "In Safari, open Hacker News and click the new link",
            "https://news.ycombinator.com",
            Some(Browser::Safari),
            "https://news.ycombinator.com/",
            "Hacker News",
            "new",
        ),
        (
            "Go to apple.com, then click the “Mac” link.",
            "https://apple.com",
            None,
            "https://www.apple.com/",
            "Apple",
            "Mac",
        ),
        (
            "Look up octopus on wikipedia and click the References link",
            "https://en.wikipedia.org/wiki/Special:Search?search=octopus",
            None,
            "https://en.wikipedia.org/wiki/Octopus",
            "Octopus - Wikipedia",
            "References",
        ),
    ] {
        let opener = Arc::new(FakeOpener::default());
        let p = web_pilot(&opener);
        type_in(&p, said).await;
        until(|| !opener.opened().is_empty() || !outcomes(&p).is_empty()).await;
        assert_eq!(
            opener.opened(),
            [(url.into(), browser)],
            "{said} {:?}",
            outcomes(&p)
        );
        assert_eq!(*opener.modes.lock().unwrap(), [OpenMode::Visible]);
        assert!(clicks(&p.fake).is_empty());
        p.fake.add_window(link_page(loaded, title, label));
        p.fake
            .on_click("m:32", |s| s.info.title = "The next page".into());
        idle(&p).await;
        assert_eq!(clicks(&p.fake), ["m:32"], "{said} {:?}", outcomes(&p));
        assert_eq!(snapshots_of(&p.fake, MAIL), 0);
        assert_eq!(picks(&p.decider), 0);
        assert!(!p.ui.actions_at_cursor.lock().unwrap().is_empty());
        assert!(
            matches!(
                &outcomes(&p)[..],
                [StepOutcome::Done {
                    action: ActionKind::Click,
                    ..
                }]
            ),
            "{said} {:?}",
            outcomes(&p)
        );
    }
}

#[tokio::test(start_paused = true)]
async fn explicit_site_names_and_spoken_addresses_use_the_browser() {
    for (said, url, browser) in [
        ("Open GitHub", "https://github.com", None),
        (
            "Open Git Hub in Safari",
            "https://github.com",
            Some(Browser::Safari),
        ),
        ("Go to You Tube", "https://www.youtube.com", None),
        ("Open the Apple website", "https://www.apple.com", None),
        (
            "In Chrome, open Hacker News",
            "https://news.ycombinator.com",
            Some(Browser::Chrome),
        ),
        ("Open example dot org", "https://example.org", None),
    ] {
        let opener = Arc::new(FakeOpener::default());
        let p = web_pilot(&opener);
        type_in(&p, said).await;
        idle(&p).await;
        assert_eq!(
            opener.opened(),
            [(url.into(), browser)],
            "{said} {:?}",
            outcomes(&p)
        );
        assert_eq!(*opener.modes.lock().unwrap(), [OpenMode::Visible]);
        untouched(&p);
    }
}

#[tokio::test(start_paused = true)]
async fn launch_click_obeys_the_explicit_role_confirmation_and_dry_run() {
    for dry in [true, false] {
        let opener = Arc::new(FakeOpener::default());
        let p = web_pilot(&opener);
        let mut page = link_page("https://example.com/", "Example", "Delete");
        page.elements[2].role = "AXButton".into();
        page.elements[2].path = "AXWindow/AXWebArea/AXButton".into();
        p.fake.add_window(page);
        type_task(
            &p,
            "check",
            "open example.com and press the Delete button",
            Some(dry),
        )
        .await;
        idle(&p).await;
        assert!(!dry || clicks(&p.fake).is_empty());
        assert_eq!(confirms(&p.ui), usize::from(!dry), "{:?}", outcomes(&p));
        assert_eq!(snapshots_of(&p.fake, MAIL), 0);
        assert_eq!(picks(&p.decider), 0);
    }
}

#[tokio::test(start_paused = true)]
async fn a_loaded_site_reuses_the_requested_browser_and_never_plans_an_exact_link() {
    for (said, visible) in [
        ("Open github.com in Safari and click the Pricing link", true),
        (
            "Open github.com in Safari in the background and click the Pricing link",
            false,
        ),
    ] {
        let opener = Arc::new(FakeOpener::default());
        let llm = Arc::new(FakeLlm::new(vec![]));
        let p = web_pilot_with(
            opener.clone(),
            picker(&[]),
            PilotConfig::default(),
            Some(llm_router(llm.clone(), llm.clone(), false)),
        );
        let mut page = link_page("https://github.com/", "GitHub", "Pricing");
        let mut ad = el(33, "AXWebArea", "Ad", r(150., 130.));
        ad.path = "AXWindow/AXWebArea/AXWebArea".into();
        let mut mimic = el(34, "AXLink", "Pricing", r(120., 100.));
        mimic.path = "AXWindow/AXWebArea/AXWebArea/AXLink".into();
        page.elements.extend([ad, mimic]);
        p.fake.add_window(page);
        p.fake.on_click("m:32", |s| s.info.title = "Pricing".into());
        type_in(&p, said).await;
        idle(&p).await;
        assert_eq!(clicks(&p.fake), ["m:32"], "{said} {:?}", outcomes(&p));
        assert_eq!(
            opener.shown_windows.lock().unwrap().len(),
            usize::from(visible)
        );
        assert!(opener.shown.lock().unwrap().is_empty());
        assert!(opener.opened().is_empty());
        assert!(llm.requests().is_empty());
        assert_eq!(snapshots_of(&p.fake, MAIL), 0);
    }
}

#[tokio::test(start_paused = true)]
async fn the_planner_follows_the_verified_destination_after_a_known_redirect() {
    for (after, calls) in [
        ("https://www.apple.com/help", 2),
        ("https://apple.com/help", 1),
        ("https://www.apple.com.evil.org/help", 1),
    ] {
        let opener = Arc::new(FakeOpener::default());
        let llm = Arc::new(FakeLlm::new(vec![
            end_turn(
                r#"{"actions":[{"do":"click","n":1}],"note":"Opening support","done":false,"ask":null,"answer":null}"#,
            ),
            end_turn(r#"{"actions":[],"note":"Ready","done":true,"ask":null,"answer":null}"#),
        ]));
        let p = web_pilot_with(
            opener,
            picker(&[]),
            PilotConfig::default(),
            Some(llm_router(llm.clone(), llm.clone(), false)),
        );
        p.fake
            .add_window(link_page("https://www.apple.com/", "Apple", "Support"));
        p.fake.on_click("m:32", move |s| {
            s.info.title = "Help".into();
            s.elements[0].value = Some(after.into());
            s.elements[1].value = Some(after.into());
        });
        type_in(&p, "Open apple.com and find the support section").await;
        idle(&p).await;
        assert_eq!(clicks(&p.fake), ["m:32"], "{after} {:?}", outcomes(&p));
        assert_eq!(llm.requests().len(), calls, "{after} {:?}", outcomes(&p));
        assert_eq!(snapshots_of(&p.fake, MAIL), 0);
    }
}

/// A page control that moves the page elsewhere on the same site is followed even when the batch
/// goes on after the click (a wait for the new page): the next turn plans on the new address.
/// Live 2026-12-19: a settings page's "Take action" opened its admin pages, the batch waited for
/// them, and the run stopped with "I couldn't verify the requested page".
#[tokio::test(start_paused = true)]
async fn a_move_within_the_site_is_followed_when_the_batch_goes_on_after_the_click() {
    let opener = Arc::new(FakeOpener::default());
    let llm = Arc::new(FakeLlm::new(vec![
        end_turn(
            r#"{"actions":[{"do":"click","n":1},{"do":"wait"}],"note":"Opening support","done":false,"ask":null,"answer":null}"#,
        ),
        end_turn(r#"{"actions":[],"note":"Ready","done":true,"ask":null,"answer":null}"#),
    ]));
    let p = web_pilot_with(
        opener,
        picker(&[]),
        PilotConfig::default(),
        Some(llm_router(llm.clone(), llm.clone(), false)),
    );
    p.fake
        .add_window(link_page("https://www.apple.com/", "Apple", "Support"));
    p.fake.on_click("m:32", |s| {
        s.info.title = "Help".into();
        s.elements[0].value = Some("https://www.apple.com/help".into());
        s.elements[1].value = Some("https://www.apple.com/help".into());
    });
    type_in(&p, "Open apple.com and find the support section").await;
    idle(&p).await;
    assert_eq!(clicks(&p.fake), ["m:32"], "{:?}", outcomes(&p));
    assert_eq!(llm.requests().len(), 2, "{:?}", outcomes(&p));
}

/// Any step of a batch can move the page within its site, not only a click that ends it: a
/// return in a search field, a spot clicked in the picture. The next turn plans on the new
/// address of the same site; another site still stops the run.
#[tokio::test(start_paused = true)]
async fn a_key_that_moves_the_page_within_the_site_is_followed() {
    for (after, calls) in [
        ("https://www.apple.com/search?q=help", 2),
        ("https://www.example.org/help", 1),
    ] {
        let opener = Arc::new(FakeOpener::default());
        let llm = Arc::new(FakeLlm::new(vec![
            end_turn(
                r#"{"actions":[{"do":"key","keys":"return"},{"do":"wait"}],"note":"Searching","done":false,"ask":null,"answer":null}"#,
            ),
            end_turn(r#"{"actions":[],"note":"Ready","done":true,"ask":null,"answer":null}"#),
        ]));
        let p = web_pilot_with(
            opener,
            picker(&[]),
            PilotConfig::default(),
            Some(llm_router(llm.clone(), llm.clone(), false)),
        );
        let page = link_page("https://www.apple.com/", "Apple", "Support");
        let win = page.info.win;
        p.fake.add_window(page);
        p.fake.on_keys(win, "return", move |s| {
            s.info.title = "Results".into();
            s.elements[0].value = Some(after.into());
            s.elements[1].value = Some(after.into());
        });
        type_in(&p, "Open apple.com and search it for help").await;
        idle(&p).await;
        assert_eq!(llm.requests().len(), calls, "{after} {:?}", outcomes(&p));
    }
}

/// The page a crashed tab shows instead of its document: the browser's own words and a Reload
/// button, no web area at all. The window, its address bar and its title stay.
fn crash(s: &mut wingsuit_proto::screen::WindowSnapshot) {
    s.elements.retain(|e| e.path.contains("AXToolbar"));
    let mut words = el(
        40,
        "AXStaticText",
        "This tab needs to reload",
        r(300., 300.),
    );
    words.path = "AXWindow/AXGroup/AXStaticText".into();
    let mut reload = el(41, "AXButton", "Reload", r(300., 340.));
    reload.path = "AXWindow/AXGroup/AXButton".into();
    s.elements.extend([words, reload]);
}

/// The tab, reloaded: the document is back, at `address`.
fn reloaded(address: &'static str) -> impl Fn(&mut wingsuit_proto::screen::WindowSnapshot) {
    move |s| {
        let page = link_page(address, "Help", "Contact");
        s.info.title = page.info.title.clone();
        s.elements = page.elements;
    }
}

fn crash_run(turns: Vec<&str>) -> (P, Arc<FakeLlm>, WindowRef) {
    let llm = Arc::new(FakeLlm::new(turns.into_iter().map(end_turn).collect()));
    let p = web_pilot_with(
        Arc::new(FakeOpener::default()),
        picker(&[]),
        PilotConfig::default(),
        Some(llm_router(llm.clone(), llm.clone(), false)),
    );
    let page = link_page("https://www.apple.com/", "Apple", "Support");
    let win = page.info.win;
    p.fake.add_window(page);
    p.fake.on_click("m:32", crash);
    (p, llm, win)
}

const CLICK_SUPPORT: &str = r#"{"actions":[{"do":"click","n":1}],"note":"Opening support","done":false,"ask":null,"answer":null}"#;
const READY: &str = r#"{"actions":[],"note":"Ready","done":true,"ask":null,"answer":null}"#;

/// A step that moves the page can crash its tab: the window keeps its address bar but shows no
/// page at all. Live 2026-12-19: Dia showed "This tab needs to reload" each time Google
/// Analytics changed its route in the background, and the run stopped with "I couldn't verify
/// the requested page". The loop reloads the tab in the background, goes on on the page the
/// reload shows when it is the same site, and tells the agent; the crash page is never shown.
#[tokio::test(start_paused = true)]
async fn a_tab_that_lost_its_page_after_a_step_is_reloaded_and_the_run_goes_on() {
    let (p, llm, win) = crash_run(vec![CLICK_SUPPORT, READY]);
    p.fake
        .on_keys(win, "cmd+r", reloaded("https://www.apple.com/help"));
    type_in(&p, "Open apple.com and find the support section").await;
    idle(&p).await;
    assert_eq!(pressed(&p.fake), ["cmd+r"], "{:?}", outcomes(&p));
    let turns = turns(&llm);
    assert_eq!(turns.len(), 2, "{:?}", outcomes(&p));
    let second = shown(&turns[1].1);
    assert!(second.contains("reloaded"), "{second}");
    assert!(!second.contains("This tab needs to reload"), "{second}");
    assert!(
        !outcomes(&p)
            .iter()
            .any(|o| matches!(o, StepOutcome::Failed(m) if m == copy::DRIVE_PAGE_CHANGED)),
        "{:?}",
        outcomes(&p)
    );
}

/// The crash can show a turn later, after a step that did not move the page (a wait), with the
/// browser's own title for the blank tab: the same window with no page is still reloaded.
#[tokio::test(start_paused = true)]
async fn a_tab_that_crashes_a_turn_later_is_reloaded_too() {
    const WAIT: &str = r#"{"actions":[{"do":"wait"}],"note":"Waiting for the page","done":false,"ask":null,"answer":null}"#;
    let (p, llm, win) = crash_run(vec![CLICK_SUPPORT, WAIT, READY]);
    p.fake.on_click("m:32", |s| {
        s.info.title = "Help".into();
        s.elements[0].value = Some("https://www.apple.com/help".into());
        s.elements[1].value = Some("https://www.apple.com/help".into());
    });
    let once = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let model = llm.clone();
    p.fake.on_read(win, move |s| {
        if model.requests().len() >= 2 && !once.swap(true, std::sync::atomic::Ordering::SeqCst) {
            crash(s);
            s.info.title = "Something went wrong".into();
        }
    });
    p.fake
        .on_keys(win, "cmd+r", reloaded("https://www.apple.com/help"));
    type_in(&p, "Open apple.com and find the support section").await;
    idle(&p).await;
    assert_eq!(pressed(&p.fake), ["cmd+r"], "{:?}", outcomes(&p));
    let turns = turns(&llm);
    assert_eq!(turns.len(), 3, "{:?}", outcomes(&p));
    assert!(shown(&turns[2].1).contains("reloaded"));
}

/// One of the browser's own tab buttons, outside the page.
fn tab_button(idx: u32, title: &str) -> wingsuit_proto::screen::Element {
    let mut tab = el(idx, "AXRadioButton", title, r(20., 60. + f64::from(idx)));
    tab.path = "AXWindow/AXGroup/AXTabGroup/AXRadioButton".into();
    tab
}

/// The page with its tab button, and a click on its link that opens `address` in a new tab
/// (`new_tab`) or in the same one.
fn opening_run(address: &'static str, new_tab: bool) -> (P, Arc<FakeLlm>, WindowRef) {
    let (p, llm, win) = crash_run(vec![CLICK_SUPPORT, READY]);
    let mut page = link_page("https://www.apple.com/", "Apple", "Support");
    page.elements.push(tab_button(50, "Apple"));
    p.fake.add_window(page);
    p.fake.on_click("m:32", move |s| {
        s.info.title = "Video".into();
        s.elements[0].value = Some(address.into());
        s.elements[1].value = Some(address.into());
        s.elements[2].label = "Play".into();
        if new_tab {
            s.elements.push(tab_button(51, "Video"));
        }
    });
    (p, llm, win)
}

/// A link that opens another site in a new tab (a task card's "Watch video" opening YouTube,
/// live 2026-12-19) ended the run with "I couldn't verify the requested page". The tab the step
/// opened is closed, which brings back the tab that opened it, and the run goes on there; the
/// agent is told to stay on the site, or `go` to another one.
#[tokio::test(start_paused = true)]
async fn a_link_that_opens_another_site_in_a_new_tab_is_closed_and_the_run_goes_on() {
    let (p, llm, win) = opening_run("https://www.youtube.com/watch?v=1", true);
    p.fake.on_keys(win, "cmd+w", |s| {
        let mut page = link_page("https://www.apple.com/", "Apple", "Support");
        page.elements.push(tab_button(50, "Apple"));
        s.info.title = page.info.title.clone();
        s.elements = page.elements;
    });
    type_in(&p, "Open apple.com and find the support section").await;
    idle(&p).await;
    assert_eq!(pressed(&p.fake), ["cmd+w"], "{:?}", outcomes(&p));
    let turns = turns(&llm);
    assert_eq!(turns.len(), 2, "{:?}", outcomes(&p));
    let second = shown(&turns[1].1);
    assert!(second.contains("new tab"), "{second}");
    assert!(!second.contains("youtube"), "{second}");
}

/// A new tab that stays in front after it was closed once ends the run: one key, never a second.
#[tokio::test(start_paused = true)]
async fn a_new_tab_that_will_not_close_is_closed_once_and_the_run_stops() {
    let (p, llm, _) = opening_run("https://www.youtube.com/watch?v=1", true);
    type_in(&p, "Open apple.com and find the support section").await;
    idle(&p).await;
    assert_eq!(pressed(&p.fake), ["cmd+w"]);
    assert_eq!(turns(&llm).len(), 1);
    assert!(
        outcomes(&p)
            .iter()
            .any(|o| matches!(o, StepOutcome::Failed(m) if m == copy::DRIVE_PAGE_CHANGED)),
        "{:?}",
        outcomes(&p)
    );
}

/// Without a new tab, a step that took the tab itself to another site still ends the run: no
/// key is pressed, nothing on the other site is shown. A new tab on the same site is followed,
/// and kept.
#[tokio::test(start_paused = true)]
async fn only_a_new_tab_on_another_site_is_closed() {
    for (address, new_tab, turns_left) in [
        ("https://www.youtube.com/watch?v=1", false, 1),
        ("https://www.apple.com/help", true, 2),
    ] {
        let (p, llm, _) = opening_run(address, new_tab);
        type_in(&p, "Open apple.com and find the support section").await;
        idle(&p).await;
        assert!(
            pressed(&p.fake).is_empty(),
            "{address} {:?}",
            pressed(&p.fake)
        );
        assert_eq!(
            turns(&llm).len(),
            turns_left,
            "{address} {:?}",
            outcomes(&p)
        );
    }
}

/// A tab that stays blank after its reloads, or that a reload takes to another site, ends the
/// run as before: a bounded number of reloads, and no model turn on a page it cannot verify.
#[tokio::test(start_paused = true)]
async fn a_tab_that_stays_blank_or_reloads_elsewhere_still_stops() {
    for elsewhere in [false, true] {
        let (p, llm, win) = crash_run(vec![CLICK_SUPPORT, READY]);
        if elsewhere {
            p.fake
                .on_keys(win, "cmd+r", reloaded("https://accounts.example.org/login"));
        }
        type_in(&p, "Open apple.com and find the support section").await;
        idle(&p).await;
        let presses = pressed(&p.fake);
        assert!(
            !presses.is_empty() && presses.len() <= 2,
            "{elsewhere} {presses:?}"
        );
        assert!(presses.iter().all(|k| k == "cmd+r"), "{presses:?}");
        assert_eq!(turns(&llm).len(), 1, "{elsewhere} {:?}", outcomes(&p));
        assert_eq!(clicks(&p.fake), ["m:32"], "{elsewhere}");
        assert!(
            outcomes(&p)
                .iter()
                .any(|o| matches!(o, StepOutcome::Failed(_))),
            "{elsewhere} {:?}",
            outcomes(&p)
        );
    }
}

#[tokio::test(start_paused = true)]
async fn an_unverified_or_ambiguous_link_never_falls_back_to_a_model_or_other_window() {
    let base = link_page("https://example.com/Plan", "Example", "Pricing");
    let mut cases = vec![];
    for address in [
        "https://example.com/plan",
        "https://example.com/Plan?account=2",
        "https://www.example.com/Plan",
        "https://example.com.evil.net/Plan",
        "https://example.com@another.org/Plan",
        "http://example.com/Plan",
    ] {
        cases.push(link_page(address, "Example", "Pricing"));
    }
    let mut mismatch = base.clone();
    mismatch.elements[1].value = Some("https://another.org/Plan".into());
    cases.push(mismatch);
    let mut duplicate = base.clone();
    duplicate.elements.push(duplicate.elements[2].clone());
    cases.push(duplicate);
    let mut offscreen = base.clone();
    offscreen.elements[2].frame = r(3000., 3000.);
    cases.push(offscreen);
    let mut mimic = base.clone();
    mimic.elements[2].path = "AXWindow/AXToolbar/AXLink".into();
    cases.push(mimic);
    let mut disabled = base.clone();
    disabled.elements[2].enabled = false;
    cases.push(disabled);
    let mut button = base.clone();
    button.elements[2].role = "AXButton".into();
    cases.push(button);
    cases.push(link_page(
        "https://example.com/Plan",
        "Example",
        "Pricing for teams",
    ));
    for page in cases {
        let opener = Arc::new(FakeOpener::default());
        let llm = Arc::new(FakeLlm::new(vec![]));
        let p = web_pilot_with(
            opener,
            picker(&[rule("click", "Reply", "click")]),
            PilotConfig::default(),
            Some(llm_router(llm.clone(), llm.clone(), false)),
        );
        p.fake.add_window(page.clone());
        type_in(&p, "open example.com/Plan and click the Pricing link").await;
        idle(&p).await;
        assert!(clicks(&p.fake).is_empty(), "{page:?}");
        assert!(llm.requests().is_empty(), "{page:?}");
        assert_eq!(snapshots_of(&p.fake, MAIL), 0);
        assert_eq!(picks(&p.decider), 0);
        assert!(!matches!(&outcomes(&p)[..], [StepOutcome::Done { .. }]));
    }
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

const GUIDE: &str = "https://example.org/guide";
const DETAILS: &str = "open example.org/guide and press the Details button";
const IN_SAFARI: &str = "Open Safari and go to example.org/guide and press the Details button";

#[tokio::test(start_paused = true)]
async fn address_only_does_not_click_a_control() {
    let opener = Arc::new(FakeOpener::default());
    let p = web_pilot(&opener);
    type_in(&p, "open example.org/guide in Safari").await;
    idle(&p).await;
    assert_eq!(opener.opened(), [(GUIDE.into(), Some(Browser::Safari))]);
    assert_eq!(*opener.modes.lock().unwrap(), [OpenMode::Visible]);
    untouched(&p);
}

#[tokio::test(start_paused = true)]
async fn launch_alone_cannot_complete_a_followup() {
    for said in [
        "open example.org/guide in Safari and press the Details button",
        IN_SAFARI,
        "go to example.org/guide in Safari and click the Details button",
    ] {
        let opener = Arc::new(FakeOpener::default());
        let p = web_pilot(&opener);
        type_in(&p, said).await;
        idle(&p).await;
        assert_eq!(
            opener.opened(),
            [(GUIDE.into(), Some(Browser::Safari))],
            "{said}"
        );
        assert_eq!(*opener.modes.lock().unwrap(), [OpenMode::Visible]);
        assert!(opener.shown.lock().unwrap().is_empty());
        assert!(
            matches!(&outcomes(&p)[..], [StepOutcome::Failed(_)]),
            "{:?}",
            outcomes(&p)
        );
        untouched(&p);
    }
}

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
async fn a_reused_page_can_be_stopped_before_it_appears_or_receives_a_click() {
    for (request, page, site) in [
        (DETAILS, guide_page(), "example.org"),
        (
            "open example.com in Safari and click Pricing",
            link_page("https://example.com/", "Example", "Pricing"),
            "example.com",
        ),
    ] {
        let opener = Arc::new(FakeOpener::default());
        let p = web_pilot(&opener);
        p.fake.add_window(page);
        type_in(&p, request).await;
        until(|| {
            !opener.shown_windows.lock().unwrap().is_empty()
                || !marks_named(&p.sink, names::OVERLAY_SHOWN).is_empty()
        })
        .await;
        assert!(opener.shown_windows.lock().unwrap().is_empty(), "{request}");
        assert!(
            bars(&p.ui)
                .iter()
                .any(|b| b.text.contains(site) && b.button.is_some())
        );
        send(
            &p,
            PilotEvent::Stop {
                agent: None,
                t_ns: now_ns(),
            },
        )
        .await;
        idle(&p).await;
        assert!(opener.shown_windows.lock().unwrap().is_empty() && opener.opened().is_empty());
        assert!(marks_named(&p.sink, names::DRIVER_ACTION).is_empty());
        assert!(clicks(&p.fake).is_empty());
    }
}

#[tokio::test(start_paused = true)]
async fn an_existing_page_is_revealed_by_window_id_even_if_another_tab_is_frontmost() {
    for (said, target) in [
        (IN_SAFARI, guide_page()),
        (DETAILS, guide_page()),
        (
            "Open example.com in Safari and click Pricing",
            link_page("https://example.com/", "Example", "Pricing"),
        ),
        (
            "Open example.com and click Pricing",
            link_page(
                "https://example.com/",
                "Example | How private browsing works",
                "Pricing",
            ),
        ),
    ] {
        let opener = Arc::new(FakeOpener::default());
        let p = web_pilot(&opener);
        let mut news = link_page("https://news.example.org/", "News", "Pricing");
        news.info.win.window_id += 1;
        news.info.focused = true;
        news.elements[2].token = "news:1".into();
        let other = news.info.win;
        p.fake.add_window(news);
        p.fake.add_window(target.clone());
        type_in(&p, said).await;
        idle(&p).await;
        assert!(opener.shown.lock().unwrap().is_empty(), "{said}");
        assert_eq!(
            *opener.shown_windows.lock().unwrap(),
            [target.info],
            "{said}"
        );
        assert!(opener.opened().is_empty());
        assert_eq!(snapshots_of(&p.fake, other), 0);
        assert_eq!(clicks(&p.fake), ["m:32"], "{said} {:?}", outcomes(&p));
        let previews = marks_named(&p.sink, names::OVERLAY_SHOWN);
        let actions = marks_named(&p.sink, names::DRIVER_ACTION);
        assert_eq!(actions[0].attrs["action"], "open");
        assert_eq!(actions[0].attrs["reused"], true);
        assert_eq!(previews[0].attrs["mark"], "bar");
        assert_eq!(previews[0].utterance, actions[0].utterance);
        assert!(previews[0].start_ns <= actions[0].start_ns);
    }
}

#[tokio::test(start_paused = true)]
async fn a_browser_reveal_requires_a_unique_public_page_and_a_working_window_route() {
    for (said, target) in [
        (IN_SAFARI, guide_page()),
        (
            "Open example.com in Safari and click Pricing",
            link_page("https://example.com/", "Example", "Pricing"),
        ),
    ] {
        for case in [
            "duplicated",
            "private",
            "incognito",
            "failed",
            "url",
            "title",
            "window",
        ] {
            let opener = Arc::new(FakeOpener {
                fails: case == "failed",
                ..Default::default()
            });
            let p = web_pilot(&opener);
            let mut page = target.clone();
            match case {
                "duplicated" => {
                    let mut second = page.clone();
                    second.info.win.window_id += 1;
                    p.fake.add_window(second);
                }
                "private" => page.info.title.push_str(" — Private Browsing"),
                "incognito" => page.info.title.push_str(" - Incognito"),
                "url" | "title" | "window" => {
                    let driver = p.fake.clone();
                    let mut changed = page.clone();
                    *opener.on_show.lock().unwrap() = Some(Box::new(move || {
                        match case {
                            "url" => {
                                changed.elements[0].value = None;
                                changed.elements[1]
                                    .value
                                    .as_mut()
                                    .unwrap()
                                    .push_str("?tab=other");
                            }
                            "window" => changed.info.bundle_id = "com.google.Chrome".into(),
                            _ => changed.info.title.push_str(" (other)"),
                        }
                        driver.add_window(changed);
                    }));
                }
                _ => {}
            }
            p.fake.add_window(page);
            type_in(&p, said).await;
            idle(&p).await;
            assert!(opener.shown.lock().unwrap().is_empty(), "{said} {case}");
            assert!(opener.opened().is_empty(), "{said} {case}");
            assert_eq!(
                opener.shown_windows.lock().unwrap().len(),
                usize::from(!matches!(case, "duplicated" | "private" | "incognito")),
                "{said} {case}"
            );
            assert!(
                clicks(&p.fake).is_empty(),
                "{said} {case} {:?}",
                outcomes(&p)
            );
            assert!(cursors(&p.ui).is_empty(), "{said} {case}");
        }
    }
}

#[tokio::test(start_paused = true)]
async fn an_existing_page_stays_in_the_background_for_cli_quiet_and_dry_requests() {
    for (said, target) in [
        (DETAILS, guide_page()),
        (
            "Open example.com and click Pricing",
            link_page("https://example.com/", "Example", "Pricing"),
        ),
    ] {
        for mode in ["cli", "quiet", "dry", "headless"] {
            let opener = Arc::new(FakeOpener::default());
            let p = web_pilot_with(
                opener.clone(),
                picker(&[]),
                PilotConfig {
                    headless: mode == "headless",
                    dry_run: mode == "dry",
                    ..Default::default()
                },
                None,
            );
            p.fake.add_window(target.clone());
            match mode {
                "cli" => type_task(&p, "job", said, None).await,
                "quiet" => type_in(&p, &format!("in the background, {said}")).await,
                _ => type_in(&p, said).await,
            }
            idle(&p).await;
            assert!(opener.shown.lock().unwrap().is_empty(), "{said} {mode}");
            assert!(
                opener.shown_windows.lock().unwrap().is_empty(),
                "{said} {mode}"
            );
            assert!(opener.opened().is_empty(), "{said} {mode}");
            assert_eq!(
                clicks(&p.fake).len(),
                usize::from(mode != "dry"),
                "{said} {mode} {:?}",
                outcomes(&p)
            );
        }
    }
}

/// A page opened in the background into a browser window on another desktop: the person hears
/// where it is, not that the page could not be checked. Live 2026-12-18: Dia's only windows
/// were on another desktop, and "open Tango and solve today's puzzle" ended "I couldn't verify
/// the requested page".
#[tokio::test(start_paused = true)]
async fn a_page_opened_in_the_background_on_another_desktop_says_where_it_is() {
    let opener = Arc::new(FakeOpener::default());
    let p = web_pilot(&opener);
    type_task(&p, "job", "Open example.com and click Pricing", None).await;
    until(|| !opener.opened().is_empty()).await;
    let mut page = link_page("https://example.com/", "Example", "Pricing");
    page.info.on_screen = false;
    p.fake.add_window(page);
    idle(&p).await;
    let out = task_outcomes(&p, "job");
    assert!(
        out.iter()
            .any(|(_, o)| matches!(o, StepOutcome::Failed(msg) if msg.contains("desktop"))),
        "{out:?}"
    );
    assert!(clicks(&p.fake).is_empty());
    assert!(opener.shown_windows.lock().unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_button_or_url_that_changes_during_preview_is_not_pressed() {
    for changed in ["frame", "url", "path"] {
        let opener = Arc::new(FakeOpener::default());
        let p = web_pilot(&opener);
        let mut page = guide_page();
        p.fake.add_window(page.clone());
        type_in(&p, DETAILS).await;
        until(|| !cursors(&p.ui).is_empty() || !outcomes(&p).is_empty()).await;
        assert!(!cursors(&p.ui).is_empty(), "{:?}", outcomes(&p));
        match changed {
            "frame" => page.elements.last_mut().unwrap().frame.x += 80.,
            "url" => page.elements[1]
                .value
                .as_mut()
                .unwrap()
                .push_str("?view=other"),
            _ => {
                page.elements.last_mut().unwrap().path =
                    "AXWindow/AXWebArea/AXGroup/AXButton".into()
            }
        }
        p.fake.add_window(page);
        idle(&p).await;
        assert!(clicks(&p.fake).is_empty(), "{changed}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_page_does_not_guess_on_a_spoof_or_repeat_a_stalled_click() {
    for spoof in [true, false] {
        let opener = Arc::new(FakeOpener::default());
        let p = web_pilot(&opener);
        let mut page = guide_page();
        if spoof {
            page.elements[1].value = Some(format!("{GUIDE}.fake"));
        }
        p.fake.add_window(page);
        type_in(&p, DETAILS).await;
        idle(&p).await;
        if spoof {
            assert_eq!(opener.opened(), [(GUIDE.into(), None)]);
        } else {
            assert!(opener.opened().is_empty());
        }
        assert_eq!(
            opener.shown_windows.lock().unwrap().len(),
            usize::from(!spoof)
        );
        assert!(opener.shown.lock().unwrap().is_empty());
        assert_eq!(
            clicks(&p.fake).len(),
            usize::from(!spoof),
            "{:?}",
            outcomes(&p)
        );
        assert_eq!(snapshots_of(&p.fake, MAIL), 0);
        if spoof {
            assert!(matches!(&outcomes(&p)[..], [StepOutcome::Failed(_)]));
        }
    }
}

#[tokio::test(start_paused = true)]
async fn the_exact_control_must_still_be_available_after_preview() {
    for change in ["removed", "renamed", "unchanged"] {
        let opener = Arc::new(FakeOpener::default());
        let p = web_pilot(&opener);
        let mut page = guide_page();
        p.fake.add_window(page.clone());
        type_in(&p, DETAILS).await;
        until(|| !cursors(&p.ui).is_empty() || !outcomes(&p).is_empty()).await;
        assert!(!cursors(&p.ui).is_empty(), "{:?}", outcomes(&p));
        match change {
            "removed" => {
                page.elements.pop();
            }
            "renamed" => page.elements[2].label = "Archive".into(),
            _ => {}
        }
        p.fake.add_window(page);
        idle(&p).await;
        assert_eq!(
            clicks(&p.fake).len(),
            usize::from(change == "unchanged"),
            "{change}"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_web_followup_never_reads_the_unrelated_foreground_or_sends_it_to_the_model() {
    let opener = Arc::new(FakeOpener::default());
    let llm = Arc::new(FakeLlm::new(vec![]));
    let p = web_pilot_with(
        opener.clone(),
        picker(&[rule("click", "Reply", "click")]),
        PilotConfig::default(),
        Some(llm_router(llm.clone(), llm.clone(), false)),
    );
    type_in(&p, "open example.com in Safari and click Reply").await;
    idle(&p).await;
    assert_eq!(
        opener.opened(),
        [("https://example.com".into(), Some(Browser::Safari))]
    );
    assert!(llm.requests().is_empty());
    assert_eq!(*opener.modes.lock().unwrap(), [OpenMode::Visible]);
    assert!(opener.shown.lock().unwrap().is_empty());
    untouched(&p);
    assert!(!matches!(&outcomes(&p)[..], [StepOutcome::Done { .. }]));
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

#[tokio::test(start_paused = true)]
async fn a_control_that_disappears_after_success_is_not_clicked_twice() {
    let opener = Arc::new(FakeOpener::default());
    let p = web_pilot(&opener);
    p.fake.add_window(guide_page());
    p.fake.on_click("m:32", |snap| {
        snap.info.title = "Example — Details".into();
        snap.elements.pop();
    });
    type_in(&p, DETAILS).await;
    idle(&p).await;
    assert_eq!(clicks(&p.fake).len(), 1, "{:?}", outcomes(&p));
    assert!(opener.opened().is_empty());
}

#[tokio::test(start_paused = true)]
async fn automatic_and_explicitly_quiet_opens_keep_focus() {
    for said in [
        "open example.com",
        "open example.com in the background",
        "in the background, open example.com",
        "open example.org/guide in background",
        "open example.org/guide and press the Details button in the background",
        "open example.org/guide in the background and press the Details button",
    ] {
        let opener = Arc::new(FakeOpener::default());
        let p = web_pilot(&opener);
        if said == "open example.com" {
            type_task(&p, "background", said, None).await;
        } else {
            type_in(&p, said).await;
        }
        idle(&p).await;
        assert_eq!(
            *opener.modes.lock().unwrap(),
            [OpenMode::Background],
            "{said}"
        );
        assert!(opener.shown.lock().unwrap().is_empty());
    }
}

#[tokio::test(start_paused = true)]
async fn running_apps_are_shown_only_when_requested_by_the_user() {
    for (said, task, visible) in [
        ("launch Mail", false, true),
        ("open Mail", true, false),
        ("open Mail in the background", false, false),
    ] {
        let opener = Arc::new(FakeOpener::default());
        let p = web_pilot(&opener);
        p.fake.set_apps(vec!["Mail".to_string()]);
        if task {
            type_task(&p, "background", said, None).await;
        } else {
            type_in(&p, said).await;
        }
        idle(&p).await;
        assert!(
            matches!(
                &outcomes(&p)[..],
                [StepOutcome::Done {
                    action: ActionKind::Open,
                    ..
                }]
            ),
            "{said}: {:?}",
            outcomes(&p)
        );
        assert_eq!(
            opener.shown.lock().unwrap().len(),
            usize::from(visible),
            "{said}"
        );
        assert!(
            !p.fake
                .calls()
                .iter()
                .any(|c| matches!(c, DriverCall::OpenApp { .. }))
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_partial_launch_stays_hidden_until_a_matching_final_without_replaying() {
    for (spoken, shown) in [
        ("open Notes", true),
        ("open Notes in the background", false),
    ] {
        let opener = Arc::new(FakeOpener::default());
        let p = web_pilot(&opener);
        p.fake.set_apps(vec!["Notes".to_owned()]);
        for _ in 0..2 {
            send(
                &p,
                PilotEvent::Partial {
                    utterance: 1,
                    text: "open Notes".into(),
                    t_ns: now_ns(),
                },
            )
            .await;
            tokio::task::yield_now().await;
        }
        let launches = || {
            p.fake
                .calls()
                .iter()
                .filter(|c| matches!(c, DriverCall::OpenApp { .. }))
                .count()
        };
        until(|| launches() == 1).await;
        assert!(opener.shown.lock().unwrap().is_empty());
        send(
            &p,
            PilotEvent::Final {
                utterance: 1,
                text: spoken.into(),
                t_ns: now_ns(),
            },
        )
        .await;
        send(
            &p,
            PilotEvent::TurnEnd {
                forced: false,
                t_ns: now_ns(),
            },
        )
        .await;
        idle(&p).await;
        assert_eq!(launches(), 1);
        assert_eq!(opener.shown.lock().unwrap().len(), usize::from(shown));
    }
}

#[tokio::test(start_paused = true)]
async fn foreground_is_not_inferred_from_a_model_or_taken_by_parallel_agents() {
    for (request, want) in [
        ("can you start a new note", vec![]),
        ("open Notes and start a new note", vec!["Notes"]),
        ("open Notes in the background and start a new note", vec![]),
    ] {
        let opener = Arc::new(FakeOpener::default());
        let llm = Arc::new(FakeLlm::new(vec![
            end_turn(
                r#"{"actions":[{"do":"open","app":"Notes"}],"note":"I'll use Notes.","done":false,"ask":null,"answer":null}"#,
            ),
            end_turn(r#"{"actions":[],"note":"Ready","done":true,"ask":null,"answer":null}"#),
        ]));
        let p = web_pilot_with(
            opener.clone(),
            picker(&[]),
            PilotConfig::default(),
            Some(llm_router(llm.clone(), llm.clone(), false)),
        );
        p.fake.set_apps(vec!["Notes".to_owned()]);
        type_in(&p, request).await;
        idle(&p).await;
        assert!(
            p.fake
                .calls()
                .iter()
                .any(|c| matches!(c, DriverCall::OpenApp {app,..} if app == "Notes")),
            "{request} {:?}",
            outcomes(&p)
        );
        assert_eq!(*opener.shown.lock().unwrap(), want, "{request}");
    }
    let opener = Arc::new(FakeOpener::default());
    let p = web_pilot(&opener);
    p.fake.add_window(guide_page());
    p.fake
        .set_apps(vec!["Mail".to_owned(), "Safari".to_owned()]);
    type_in(&p, "open Mail and open Safari").await;
    idle(&p).await;
    assert_eq!(status(&p).agents.len(), 2, "{:?}", outcomes(&p));
    assert!(opener.shown.lock().unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn names_that_include_background_are_still_visible_open_requests() {
    let opener = Arc::new(FakeOpener::default());
    let p = web_pilot(&opener);
    type_in(&p, "open example.com/background").await;
    idle(&p).await;
    assert_eq!(*opener.modes.lock().unwrap(), [OpenMode::Visible]);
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

#[tokio::test(start_paused = true)]
async fn an_open_only_prediction_cannot_complete_a_requested_activity() {
    for request in [
        "Win a geography challenge for me",
        "Play a geography challenge and win",
        "Open a way to practice geography for me and win as much as possible",
        "Open a geography website and chart the terrain",
        "Visit a geography website then find the highest peak",
    ] {
        let (p, opener, llm) = suggested_site("open");
        type_in(&p, request).await;
        until(|| !opener.opened().is_empty() || !outcomes(&p).is_empty()).await;
        let mut page = link_page("https://example.com/", "Example", "Begin");
        page.elements[0].frame = page.info.frame;
        p.fake.add_window(page);
        idle(&p).await;
        assert_eq!(llm.requests().len(), 3, "{request} {:?}", outcomes(&p));
        assert!(
            matches!(outcomes(&p).as_slice(), [StepOutcome::Question(q)] if q == "Which difficulty?"),
            "{request} {:?}",
            outcomes(&p)
        );
        assert_eq!(snapshots_of(&p.fake, MAIL), 0);
    }
}

#[tokio::test(start_paused = true)]
async fn an_unloaded_site_can_try_a_validated_alternative_before_input_only() {
    let (p, opener, _) = suggested_site("open");
    type_in(&p, "Open a geography practice website").await;
    until(|| opener.opened().len() > 1 || !outcomes(&p).is_empty()).await;
    p.fake
        .add_window(link_page("https://example.org/", "Example", "Begin"));
    idle(&p).await;
    assert_eq!(
        opener.opened(),
        [
            ("https://example.com/".into(), Some(Browser::Safari)),
            ("https://example.org/".into(), Some(Browser::Safari)),
        ]
    );
    assert_eq!(outcomes(&p), [opened("example.org in Safari")]);
    assert_eq!(snapshots_of(&p.fake, MAIL), 0);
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
async fn show_task_previews_the_resolved_host_and_stop_prevents_opening() {
    for stop in [false, true] {
        let (p, opener, _) = suggested_site("open");
        submit_show(&p, "visible", "Open a geography practice website", false).await;
        until(|| {
            bars(&p.ui).iter().any(|b| b.text.starts_with("Opening "))
                || !opener.opened().is_empty()
        })
        .await;
        assert!(opener.opened().is_empty());
        let shown = bars(&p.ui);
        assert!(
            shown
                .iter()
                .any(|b| b.text.starts_with("Opening example.com in ")
                    && b.button == Some(BarButton::Stop)),
            "{shown:?}"
        );
        if stop {
            send(
                &p,
                PilotEvent::Stop {
                    agent: None,
                    t_ns: now_ns(),
                },
            )
            .await;
        } else {
            until(|| !opener.opened().is_empty()).await;
            p.fake
                .add_window(link_page("https://example.com/", "Example", "Begin"));
        }
        idle(&p).await;
        let results = task_outcomes(&p, "visible");
        if stop {
            assert!(opener.opened().is_empty());
            assert!(
                matches!(results.as_slice(), [(_, StepOutcome::Cancelled)]),
                "{results:?}"
            );
        } else {
            assert_eq!(*opener.modes.lock().unwrap(), [OpenMode::Visible]);
            assert!(
                matches!(results.as_slice(), [(_, StepOutcome::Done { .. })]),
                "{results:?}"
            );
        }
    }
}

#[tokio::test(start_paused = true)]
async fn show_task_reveals_the_requested_window_and_stays_tracked() {
    let opener = Arc::new(FakeOpener::default());
    let p = web_pilot(&opener);
    let page = guide_page();
    p.fake.add_window(page.clone());
    show_task(&p, "shown", DETAILS, false).await;
    assert_eq!(*opener.shown_windows.lock().unwrap(), [page.info]);
    assert!(!task_outcomes(&p, "shown").is_empty());
    assert_eq!(clicks(&p.fake), ["m:32"]);
}

#[tokio::test(start_paused = true)]
async fn show_task_is_local_and_respects_dry_and_explicit_background() {
    let opener = Arc::new(FakeOpener::default());
    let p = web_pilot(&opener);
    show_task(&p, "shown", "open example.com", false).await;
    show_task(&p, "quiet", "in the background, open example.org", false).await;
    show_task(&p, "dry", "open example.net", true).await;
    type_task(&p, "normal", "open example.com", None).await;
    idle(&p).await;
    assert_eq!(
        *opener.modes.lock().unwrap(),
        [
            OpenMode::Visible,
            OpenMode::Background,
            OpenMode::Background
        ]
    );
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

#[tokio::test(start_paused = true)]
async fn a_cancelled_or_changed_landing_page_never_opens_an_alternative() {
    for interruption in ["stop", "changed", "permission prompt", "off screen"] {
        let (p, opener, llm) = suggested_site("act");
        type_in(&p, "Play a geography challenge and win").await;
        until(|| !opener.opened().is_empty()).await;
        if interruption == "stop" {
            send(
                &p,
                PilotEvent::Stop {
                    agent: None,
                    t_ns: now_ns(),
                },
            )
            .await;
        } else {
            let mut page = link_page("https://another.example.org/", "Different page", "Begin");
            if interruption == "permission prompt" {
                page.info.app_name = "SecurityAgent".into();
                page.info.bundle_id = "com.apple.SecurityAgent".into();
            } else if interruption == "off screen" {
                page.info.on_screen = false;
            }
            p.fake.add_window(page);
        }
        idle(&p).await;
        assert_eq!(opener.opened().len(), 1, "{interruption}");
        assert_eq!(llm.requests().len(), 1);
        assert!(clicks(&p.fake).is_empty());
    }
}

#[tokio::test(start_paused = true)]
async fn an_activity_preserves_the_explicit_browser_before_or_after_the_destination() {
    for request in [
        "In Chrome, play a geography challenge and win",
        "Open Chrome and play a geography challenge",
        "Open a geography website in Chrome and win",
        "Play a geography challenge and win in Chrome",
    ] {
        let (p, opener, _) = suggested_site("open");
        p.fake.set_apps(vec!["Google Chrome".into()]);
        type_in(&p, request).await;
        until(|| !opener.opened().is_empty() || !outcomes(&p).is_empty()).await;
        assert_eq!(
            opener.opened(),
            [("https://example.com/".into(), Some(Browser::Chrome))],
            "{request} {:?}",
            outcomes(&p)
        );
        send(
            &p,
            PilotEvent::Stop {
                agent: None,
                t_ns: now_ns(),
            },
        )
        .await;
        idle(&p).await;
        assert_eq!(snapshots_of(&p.fake, MAIL), 0);
    }
}

fn conversation() -> (P, Arc<FakeOpener>, Arc<FakeLlm>) {
    let opener = Arc::new(FakeOpener::default());
    let llm = Arc::new(FakeLlm::new(vec![
        end_turn(r#"{"kind":"ask","target":"Which practice service?","intent":"act","count":1}"#),
        end_turn(
            r#"{"kind":"web","target":"https://example.com/","service":"Atlas Practice","success":"Complete the challenge","intent":"act","count":1}"#,
        ),
        // The loop holds its first question once: the model asks each one twice.
        end_turn(&asks("Which difficulty?")),
        end_turn(&asks("Which difficulty?")),
        end_turn(&asks("Which region?")),
        end_turn(&asks("Which region?")),
        end_turn(&asks("Which level?")),
        end_turn(&asks("Which level?")),
        end_turn(&asks("Which map?")),
        end_turn(&asks("Which map?")),
    ]));
    let p = web_pilot_with(
        opener.clone(),
        picker(&[]),
        PilotConfig::default(),
        Some(llm_router(llm.clone(), llm.clone(), false)),
    );
    (p, opener, llm)
}

async fn clarify_destination(p: &P, opener: &FakeOpener) {
    type_in(
        p,
        "Open a way to practice geography and complete the challenge",
    )
    .await;
    idle(p).await;
    assert!(
        matches!(outcomes(p).as_slice(), [StepOutcome::Question(q)] if q == "Which practice service?")
    );
    type_in(p, "Atlas Practice!").await;
    until(|| !opener.opened().is_empty()).await;
    let mut page = link_page("https://example.com/", "Example", "Begin");
    page.elements[0].frame = page.info.frame;
    p.fake.add_window(page);
    idle(p).await;
    assert!(
        matches!(outcomes(p).as_slice(), [StepOutcome::Question(q)] if q=="Which difficulty?"),
        "{:?}",
        outcomes(p)
    );
}

#[tokio::test(start_paused = true)]
async fn pill_keeps_the_goal_through_correction_short_commands_and_resume() {
    let (p, opener, llm) = conversation();
    clarify_destination(&p, &opener).await;
    for (index, (reply, question)) in [
        ("play!", "Which region?"),
        ("keep going, finish the challenge", "Which level?"),
        ("continue", "Which map?"),
    ]
    .into_iter()
    .enumerate()
    {
        type_in(&p, reply).await;
        idle(&p).await;
        assert!(
            matches!(outcomes(&p).as_slice(), [StepOutcome::Question(q)] if q==question),
            "{reply} {:?}",
            outcomes(&p)
        );
        let calls = llm.requests();
        assert_eq!(calls.len(), 6 + 2 * index);
        let input = format!("{:?}", calls.last().unwrap().1.messages);
        for expected in ["complete the challenge", "Atlas Practice!", reply] {
            assert!(input.contains(expected), "{input}");
        }
        assert_eq!(opener.opened().len(), 1);
        assert_eq!(snapshots_of(&p.fake, MAIL), 0);
        assert!(clicks(&p.fake).is_empty());
    }
}

#[tokio::test(start_paused = true)]
async fn pill_rechecks_the_document_on_a_followup_even_when_its_title_matches() {
    let (p, opener, llm) = conversation();
    clarify_destination(&p, &opener).await;
    let mut other = link_page("https://example.com/private", "Example", "Private target");
    other.elements[0].frame = other.info.frame;
    p.fake.add_window(other);
    type_in(&p, "play!").await;
    idle(&p).await;
    assert_eq!(llm.requests().len(), 4);
    assert_eq!(opener.opened().len(), 1);
    assert!(clicks(&p.fake).is_empty());
    assert!(matches!(outcomes(&p).as_slice(), [StepOutcome::Failed(_)]));
}

fn practice_window(id: u32, focused: bool) -> wingsuit_proto::screen::WindowSnapshot {
    let mut page = link_page("https://example.com/", "Example — Practice", "Begin");
    page.info.win.window_id = id;
    page.info.focused = focused;
    page.elements[0].frame = page.info.frame;
    page
}

#[tokio::test(start_paused = true)]
async fn a_visible_public_request_prefers_the_verified_focused_copy() {
    for count in [2, 7] {
        let (p, opener, _) = suggested_site("open");
        let target = practice_window(98, true);
        for i in 1..count {
            p.fake.add_window(practice_window(i, false));
        }
        p.fake.add_window(target.clone());
        type_in(&p, "Open a geography practice website").await;
        idle(&p).await;
        assert_eq!(outcomes(&p), [opened("example.com in Safari")]);
        assert_eq!(*opener.shown_windows.lock().unwrap(), [target.info]);
        assert!(opener.opened().is_empty());
        for i in 1..count {
            assert_eq!(snapshots_of(&p.fake, practice_window(i, false).info.win), 0);
        }
    }
}

#[tokio::test(start_paused = true)]
async fn ambiguous_public_copies_launch_once_and_only_bind_the_new_document() {
    for count in [2, 6] {
        let (p, opener, llm) = suggested_site("act");
        for i in 0..count {
            p.fake.add_window(practice_window(i + 1, false));
        }
        type_in(&p, "Play a geography challenge").await;
        until(|| !opener.opened().is_empty() || !outcomes(&p).is_empty()).await;
        assert_eq!(
            opener.opened(),
            [("https://example.com/".into(), Some(Browser::Safari))]
        );
        let fresh = practice_window(98, true);
        p.fake.add_window(fresh.clone());
        idle(&p).await;
        assert!(
            matches!(outcomes(&p).as_slice(), [StepOutcome::Question(q)] if q == "Which difficulty?"),
            "{:?}",
            outcomes(&p)
        );
        assert_eq!(llm.requests().len(), 3);
        assert!(snapshots_of(&p.fake, fresh.info.win) > 0);
        assert!(opener.shown_windows.lock().unwrap().is_empty());
        assert_eq!(opener.opened().len(), 1);
        assert_eq!(*opener.modes.lock().unwrap(), [OpenMode::Visible]);
        assert!(clicks(&p.fake).is_empty());
    }
}

#[tokio::test(start_paused = true)]
async fn a_fresh_public_launch_cannot_fall_back_to_a_stale_or_unverified_copy() {
    for change in [
        "none",
        "wrong url",
        "private",
        "off screen",
        "conflicting roots",
        "duplicate",
        "retitled",
        "previously hidden",
    ] {
        let (p, opener, llm) = suggested_site("act");
        p.fake.add_window(practice_window(1, false));
        p.fake.add_window(practice_window(2, false));
        if change == "previously hidden" {
            let mut hidden = practice_window(98, false);
            hidden.info.on_screen = false;
            p.fake.add_window(hidden);
        }
        type_in(&p, "Play a geography challenge").await;
        until(|| !opener.opened().is_empty() || !outcomes(&p).is_empty()).await;
        assert_eq!(opener.opened().len(), 1, "{change}");
        let mut new = practice_window(98, true);
        match change {
            // Another site. A page elsewhere on the same site is where the open landed
            // (`a_page_wingsuit_opens_may_land_elsewhere_on_the_same_site`).
            "wrong url" => {
                new.elements[0].value = Some("https://example.org/".into());
                new.elements[1].value = new.elements[0].value.clone();
            }
            "private" => new.info.title.push_str(" — Private Browsing"),
            "off screen" => new.info.on_screen = false,
            "conflicting roots" => new.elements.push(new.elements[0].clone()),
            "duplicate" => p.fake.add_window(practice_window(99, true)),
            "retitled" => {
                new.info.win.window_id = 1;
                new.info.title.push_str(" (2)");
            }
            _ => {}
        }
        if change != "none" {
            p.fake.add_window(new);
        }
        idle(&p).await;
        assert_eq!(opener.opened().len(), 1, "{change}");
        assert_eq!(llm.requests().len(), 1, "{change}");
        assert!(opener.shown_windows.lock().unwrap().is_empty(), "{change}");
        assert!(clicks(&p.fake).is_empty());
        assert!(
            !outcomes(&p)
                .iter()
                .any(|o| matches!(o, StepOutcome::Done { .. })),
            "{change}"
        );
    }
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

#[tokio::test(start_paused = true)]
async fn a_focused_title_match_does_not_override_a_different_document() {
    let (p, opener, _) = suggested_site("open");
    let target = practice_window(3, false);
    let mut wrong = practice_window(2, true);
    wrong.elements[0].value = Some("https://example.com/account".into());
    wrong.elements[1].value = wrong.elements[0].value.clone();
    p.fake.add_window(wrong);
    p.fake.add_window(target.clone());
    type_in(&p, "Open a geography practice website").await;
    idle(&p).await;
    assert_eq!(outcomes(&p), [opened("example.com in Safari")]);
    assert_eq!(*opener.shown_windows.lock().unwrap(), [target.info]);
    assert!(opener.opened().is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_clean_launch_can_be_cancelled_or_load_a_tab_in_a_different_window() {
    for stop in [true, false] {
        let (p, opener, _) = suggested_site("open");
        p.fake.add_window(practice_window(1, false));
        p.fake.add_window(practice_window(2, false));
        let mut news = link_page("https://news.example.org/", "News", "Begin");
        news.info.win.window_id = 98;
        p.fake.add_window(news);
        type_in(&p, "Open a geography practice website").await;
        until(|| {
            bars(&p.ui)
                .iter()
                .any(|b| b.text.starts_with("Opening example.com"))
        })
        .await;
        if stop {
            send(
                &p,
                PilotEvent::Stop {
                    agent: None,
                    t_ns: now_ns(),
                },
            )
            .await;
        } else {
            until(|| !opener.opened().is_empty()).await;
            p.fake.add_window(practice_window(98, true));
        }
        idle(&p).await;
        assert!(opener.shown_windows.lock().unwrap().is_empty());
        assert_eq!(opener.opened().len(), usize::from(!stop));
        if !stop {
            assert_eq!(outcomes(&p), [opened("example.com in Safari")]);
        }
        assert!(clicks(&p.fake).is_empty());
    }
}

#[tokio::test(start_paused = true)]
async fn a_recent_page_is_scoped_to_the_same_session_and_the_next_related_turn() {
    for event in ["other request", "stop", "expiry", "detached", "settings"] {
        let (p, opener, llm) = conversation();
        clarify_destination(&p, &opener).await;
        match event {
            "stop" => type_in(&p, "stop").await,
            "expiry" => tokio::time::advance(std::time::Duration::from_secs(160)).await,
            "detached" => {
                send(&p, PilotEvent::Shell { attached: false }).await;
                send(&p, PilotEvent::Shell { attached: true }).await;
            }
            "settings" => send(&p, PilotEvent::Config(Arc::new(PilotConfig::default()))).await,
            _ => type_in(&p, "open example.org in Safari").await,
        }
        idle(&p).await;
        let before = llm.requests().len();
        let opened = opener.opened().len();
        type_in(&p, "keep going").await;
        idle(&p).await;
        assert_eq!(llm.requests().len(), before, "{event}");
        assert_eq!(before, 4, "{event}");
        assert_eq!(opener.opened().len(), opened, "{event}");
        assert!(typed(&p.fake).is_empty());
        let marks = marks_named(&p.sink, names::DECIDE_RULE);
        let ends = marks
            .iter()
            .filter(|m| m.attrs["rule"] == "web.end")
            .collect::<Vec<_>>();
        assert_eq!(ends.len(), 2, "{event}");
        assert_eq!(ends[1].attrs["resumed"], true);
        assert!(!ends[1].attrs.to_string().contains("Atlas"));
    }
}

fn missing_detail(first: &str) -> (P, Arc<FakeOpener>, Arc<FakeLlm>) {
    let opener = Arc::new(FakeOpener::default());
    let llm = Arc::new(FakeLlm::new(vec![
        end_turn(first),
        // The loop holds its first question once: the model asks it twice.
        end_turn(&asks("Which style?")),
        end_turn(&asks("Which style?")),
    ]));
    let p = web_pilot_with(
        opener.clone(),
        picker(&[]),
        PilotConfig::default(),
        Some(llm_router(llm.clone(), llm.clone(), false)),
    );
    (p, opener, llm)
}

#[tokio::test(start_paused = true)]
async fn an_answer_to_a_destination_question_is_bound_locally_without_an_extra_model_prediction() {
    for (response, reply) in [
        (
            r#"{"kind":"web","service":"Practice","success":"Finish a lesson","target":"https://example.com/practice","intent":"act","count":99}"#,
            "3",
        ),
        (
            r#"{"kind":"web","service":"Practice","success":"Finish a lesson","target":"http://localhost/","intent":"act","count":1}"#,
            "https://example.com/practice",
        ),
        (
            r#"{"kind":"ask","target":"What site should I use to run five times?","intent":"act","count":5}"#,
            "example.com/practice",
        ),
    ] {
        let (p, opener, llm) = missing_detail(response);
        type_in(&p, "Open a way to practice geography and finish the lesson").await;
        idle(&p).await;
        assert!(
            matches!(outcomes(&p).as_slice(), [StepOutcome::Question(_)]),
            "{reply} {:?}",
            outcomes(&p)
        );
        type_in(&p, reply).await;
        until(|| {
            !opener.opened().is_empty() || !typed(&p.fake).is_empty() || llm.requests().len() > 1
        })
        .await;
        let mut site = link_page("https://example.com/practice", "Example", "Begin");
        site.elements[0].frame = site.info.frame;
        p.fake.add_window(site);
        idle(&p).await;
        assert!(typed(&p.fake).is_empty(), "{reply}");
        assert_eq!(
            opener.opened(),
            [(
                "https://example.com/practice".to_string(),
                Some(Browser::Safari)
            )],
            "{reply} {:?}",
            outcomes(&p)
        );
        assert_eq!(snapshots_of(&p.fake, MAIL), 0);
        let calls = llm.requests();
        assert_eq!(calls.len(), 3);
        // The task loop gets the person's words and their answer, never a planner's reading.
        let input = observation(&llm, 1);
        assert!(
            input.contains("finish the lesson")
                && input.contains(&format!("They answered: {reply}")),
            "{input}"
        );
        assert!(matches!(outcomes(&p).as_slice(),[StepOutcome::Question(q)] if q=="Which style?"));
    }
}

#[path = "web/achievement.rs"]
mod achievement;

#[path = "web/transfer.rs"]
mod transfer;

#[path = "web/page_tools.rs"]
mod page_tools;
