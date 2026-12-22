//! The Ask box submits an instruction. Legacy clients and speech may still
//! dictate bare text. No real apps or model clients participate in these tests.
mod common;

use common::*;
use std::sync::Arc;
use std::time::Duration;
use tokio::time::Instant;
use wingsuit_hands::fake::{DriverCall, FakeDriver};
use wingsuit_llm::{Part, fake::FakeLlm};
use wingsuit_pilot::{
    config::{ListenMode, PilotConfig},
    copy,
    events::PilotEvent,
    step::StepOutcome,
};
use wingsuit_proto::{
    clock::now_ns,
    messages::{AgentState, BarFeedback},
    screen::{WindowRef, WindowSnapshot},
};

const BOARD: WindowRef = WindowRef {
    pid: 19,
    window_id: 4,
};
const ASK: &str =
    r#"{"note":"Checking","actions":[],"answer":null,"ask":"Which chart?","done":false}"#;
/// The agent's first question is held once; asked again, it goes out.
const ASKS: [&str; 2] = [ASK, ASK];

fn board() -> WindowSnapshot {
    WindowSnapshot {
        info: info(BOARD, "Fresco", "test.fresco", "Studio", false),
        elements: vec![el(0, "AXButton", "Glow", r(10., 10.))],
        t_ns: 1,
    }
}

fn harness(driver: Arc<FakeDriver>, replies: &[&str]) -> (P, Arc<FakeLlm>) {
    harness_cfg(driver, replies, PilotConfig::default())
}

fn harness_cfg(driver: Arc<FakeDriver>, replies: &[&str], cfg: PilotConfig) -> (P, Arc<FakeLlm>) {
    let brain = Arc::new(FakeLlm::new(replies.iter().map(|s| end_turn(s)).collect()));
    let router = llm_router(brain.clone(), brain.clone(), true);
    let p = llm_pilot_harness(
        driver,
        picker(&[rule("type", "Body", "type")]),
        cfg,
        tokio::sync::watch::channel(router).1,
    );
    (p, brain)
}

async fn panel(p: &P, request: &str) {
    send(
        p,
        PilotEvent::UserTask {
            text: request.into(),
            t_ns: now_ns(),
        },
    )
    .await;
    idle(p).await;
}

#[tokio::test(start_paused = true)]
async fn dismiss_clears_an_idle_question_without_answering_it() {
    let (p, brain) = harness(studio(), &ASKS);
    panel(
        &p,
        "Make a new text file named Example.txt in my Projects folder",
    )
    .await;
    let bars = p.ui.rec.bars();
    assert_eq!(bars.last().unwrap().feedback, Some(BarFeedback::Question));
    assert!(
        bars.last().is_some_and(|bar| bar.text.contains('?')),
        "{bars:?}"
    );
    send(&p, PilotEvent::UserDismiss).await;
    until(|| p.ui.rec.bars().len() > bars.len()).await;
    assert!(!p.ui.rec.bars().last().unwrap().text.contains('?'));
    // Only the turns that asked: dismissing sends nothing back to the agent.
    assert_eq!(brain.requests().len(), ASKS.len());
    no_effect(&p);
}

/// The agent decides: a request about a file is the agent's like any other. Here it asks
/// its own question, and nothing touches a file.
#[tokio::test(start_paused = true)]
async fn a_file_request_the_agent_keeps_runs_no_file_tool() {
    let (p, brain) = harness(studio(), &ASKS);
    panel(
        &p,
        "Make a new text file named Example.txt in my Projects folder",
    )
    .await;
    let bars = p.ui.rec.bars();
    assert!(
        bars.last()
            .is_some_and(|bar| bar.text.contains("Which chart?")),
        "{bars:?}"
    );
    assert_eq!(brain.requests().len(), ASKS.len());
    no_effect(&p);
}

/// The words of model input `i`. A turn after a setback also carries a picture
/// of the window before them.
fn input(brain: &FakeLlm, i: usize) -> String {
    let calls = brain.requests();
    calls[i].1.messages[0]
        .parts
        .iter()
        .find_map(|part| match part {
            Part::Text(text) => Some(text.clone()),
            _ => None,
        })
        .expect("every model input has words")
}

/// Nothing was done to any app. Reading and looking are fine, except that the
/// blackout app is never captured.
fn no_effect(p: &P) {
    assert!(
        p.fake.calls().iter().all(|call| match call {
            DriverCall::CapturePng { win, .. } => *win != VAULT,
            call => matches!(
                call,
                DriverCall::ListWindows
                    | DriverCall::ListApps
                    | DriverCall::Snapshot { .. }
                    | DriverCall::MenuCommands { .. }
                    | DriverCall::EndSession { .. }
            ),
        }),
        "{:?}",
        p.fake.calls()
    );
}

#[tokio::test(start_paused = true)]
async fn unknown_clauses_stay_together_even_when_a_neighbor_is_a_command() {
    for request in [
        "Annotate these swatches",
        "Annotate these swatches then click Glow",
        "Click Glow then annotate these swatches",
        "Can you juxtapose this palette with the selected sample?",
    ] {
        let (p, brain) = harness(mail_driver(), &ASKS);
        panel(&p, request).await;
        assert_eq!(models_of(&brain), ASKED, "{request}: {:?}", status(&p));
        assert!(input(&brain, 0).contains(request), "{request}");
        assert_eq!(picks(&p.decider), 0);
        assert_eq!(snapshots_of(&p.fake, VAULT), 0);
        assert!(matches!(
            status(&p).outcomes.as_slice(),
            [(_, StepOutcome::Question(_))]
        ));
        no_effect(&p);
    }
}

/// Two windows with `change` applied, for the target tests.
fn target_driver(change: &str) -> Arc<FakeDriver> {
    let driver = mail_driver();
    let mut front = mail();
    match change {
        "no focus" => front.info.focused = false,
        "private" => front.info.bundle_id = vault().info.bundle_id,
        "prompt" => front.info.bundle_id = "com.apple.SecurityAgent".into(),
        "private browser" => {
            front.info.bundle_id = "com.apple.Safari".into();
            front.info.app_name = "Safari".into();
            front.info.title = "Private Browsing".into();
        }
        "duplicate" => {
            let mut second = board();
            second.info.win.window_id += 1;
            driver.add_window(second);
        }
        _ => (),
    }
    driver.add_window(front);
    driver.add_window(board());
    if change == "hidden" {
        driver.set_on_screen("Fresco", false);
    }
    driver
}

/// Two equally plausible documents now get a target question before either
/// document (or the unrelated focused Mail window) goes to a planner.
#[tokio::test(start_paused = true)]
async fn duplicate_app_windows_ask_before_sending_a_chart_to_the_planner() {
    let (p, brain) = harness(target_driver("duplicate"), &ASKS);
    panel(&p, "Illuminate this chart in Fresco").await;
    assert!(brain.requests().is_empty());
    assert!(matches!(
        status(&p).outcomes.as_slice(),
        [(_, StepOutcome::Question(_))]
    ));
    assert!(
        p.fake
            .calls()
            .iter()
            .all(|c| matches!(c, DriverCall::ListWindows))
    );
}

/// Words no rule accounts for, an app that is not open, two apps, a hidden
/// window, a macOS prompt in front, or no focus at all: the agent
/// gets the goal and works it out. Wingsuit never asks which app first, never
/// reads the prompt, and never falls back to typing the words into the front
/// field.
#[tokio::test(start_paused = true)]
async fn an_unclear_or_ambiguous_target_goes_to_the_agent_not_into_a_field() {
    for (request, change) in [
        ("Hello everyone", "none"),
        ("Illuminate this chart in MissingApp", "none"),
        ("Illuminate this chart inside MissingApp", "none"),
        ("Illuminate this chart in MissingApp from Fresco", "none"),
        ("Illuminate this chart in Fresco from MissingApp", "none"),
        ("Illuminate this chart in Fresco", "hidden"),
        ("Illuminate this chart in Fresco and in Mail", "none"),
        ("Illuminate this chart in Fresco or Mail", "none"),
        ("Illuminate this chart", "no focus"),
        ("Illuminate this chart", "prompt"),
    ] {
        let (p, brain) = harness(target_driver(change), &ASKS);
        panel(&p, request).await;
        assert_eq!(
            models_of(&brain),
            ASKED,
            "{request} {change}: {:?}",
            status(&p)
        );
        assert!(input(&brain, 0).contains(request), "{request} {change}");
        assert_eq!(picks(&p.decider), 0);
        assert_eq!(snapshots_of(&p.fake, VAULT), 0, "{request} {change}");
        if change == "prompt" {
            assert_eq!(snapshots_of(&p.fake, MAIL), 0, "the prompt is never read");
        }
        assert!(
            matches!(
                status(&p).outcomes.as_slice(),
                [(_, StepOutcome::Question(_))]
            ),
            "{request} {change}: {:?}",
            status(&p)
        );
        no_effect(&p);
    }
}

/// Words that are not an instruction still go to the planner, which may ask; they are never
/// typed into the field in front.
#[tokio::test(start_paused = true)]
async fn words_that_are_not_an_instruction_go_to_the_planner_and_are_never_typed() {
    let (p, brain) = harness(mail_driver(), &[ASK]);
    panel(&p, "Hello everyone").await;
    assert_eq!(models_of(&brain), ASKED, "{:?}", status(&p));
    assert!(input(&brain, 0).contains("Hello everyone"));
    assert_eq!(picks(&p.decider), 0);
    assert_eq!(snapshots_of(&p.fake, VAULT), 0);
    assert!(matches!(
        status(&p).outcomes.as_slice(),
        [(_, StepOutcome::Question(_))]
    ));
    no_effect(&p);
}

/// Bare words written to `wingsuit do` are a request, as in the Ask panel: the agent takes
/// them, and nothing is typed on the rules' guess. Live 2026-12-18: "in TextEdit, make eggs
/// bold" was typed into the note.
#[tokio::test(start_paused = true)]
async fn bare_words_written_to_a_task_go_to_the_agent_not_into_a_field() {
    let (p, brain) = harness(mail_driver(), &[ASK]);
    type_task(&p, "t1", "morning sunshine", None).await;
    idle(&p).await;
    assert!(typed(&p.fake).is_empty(), "{:?}", typed(&p.fake));
    assert!(input(&brain, 0).contains("morning sunshine"));
}

#[tokio::test(start_paused = true)]
async fn an_unavailable_planner_never_falls_back_to_the_picker() {
    let p = pilot_harness(
        mail_driver(),
        false,
        picker(&[rule("type", "Body", "type")]),
        PilotConfig::default(),
        None,
    );
    panel(&p, "Reconcile these balances").await;
    assert_eq!(
        p.ui.rec.bars().last().unwrap().feedback,
        Some(BarFeedback::Problem)
    );
    let bars = p.ui.rec.bars().len();
    assert_eq!(status(&p).agents[0].state, AgentState::Failed);
    send(&p, PilotEvent::UserDismiss).await;
    until(|| p.ui.rec.bars().len() > bars).await;
    assert_eq!(status(&p).agents[0].state, AgentState::Failed);
    assert!(matches!(
        status(&p).outcomes.as_slice(),
        [(_, StepOutcome::Blocked(_))]
    ));
    assert_eq!(picks(&p.decider), 0);
    no_effect(&p);
}

const GLOW: &str = r#"{"note":"Applying Glow","actions":[{"do":"click","n":1}],"done":false}"#;
const DONE: &str = r#"{"note":"Checked","actions":[],"done":true}"#;

/// "Which app should I use?" is a question Wingsuit can answer itself: the
/// task starts in the window in front, and the loop sees the others.
#[tokio::test(start_paused = true)]
async fn a_task_that_names_no_app_starts_in_the_window_in_front_without_asking() {
    let driver = studio();
    let mut front = board();
    front.info.focused = true;
    driver.add_window(front);
    let mut behind = mail();
    behind.info.focused = false;
    driver.add_window(behind);
    let (p, brain) = harness(driver, &[GLOW, DONE]);
    panel(&p, "Illuminate the illustration").await;
    assert_eq!(clicks(&p.fake), ["m:0"], "{:?}", status(&p));
    assert!(
        matches!(
            status(&p).outcomes.as_slice(),
            [(_, StepOutcome::Done { .. })]
        ),
        "{:?}",
        status(&p)
    );
    assert!(input(&brain, 0).contains("Illuminate the illustration"));
    assert_eq!(snapshots_of(&p.fake, VAULT), 0);
}

/// "The march invoice" can name a row in the app in front as easily as a file.
/// A rule reading the words cannot tell, so it does not ask the person to open
/// a document: the agent looks in front first and works there.
#[tokio::test(start_paused = true)]
async fn words_that_only_seem_to_name_a_document_go_to_the_agent_in_front() {
    // A clause beside a command also draws build/wingsuit's one crew question
    // (are these separate jobs?). An empty answer leaves the request with the agent.
    for (request, crew) in [
        ("approve the march invoice", false),
        (
            "the acme invoice is all wrapped up, move it over to done",
            true,
        ),
    ] {
        let driver = mail_driver();
        let mut front = WindowSnapshot {
            info: info(BOARD, "Ledger", "test.ledger", "Invoices", true),
            elements: vec![
                el(0, "AXButton", "Approve", r(10., 10.)),
                el(1, "AXStaticText", "Acme, March", r(10., 40.)),
            ],
            t_ns: 1,
        };
        front.info.focused = true;
        driver.add_window(front);
        let mut behind = mail();
        behind.info.focused = false;
        driver.add_window(behind);
        driver.on_click("m:0", |s| {
            s.elements
                .push(el(2, "AXStaticText", "Approved", r(20., 60.)));
        });
        let script: &[&str] = if crew {
            &[r#"{"agents": []}"#, GLOW, DONE]
        } else {
            &[GLOW, DONE]
        };
        let (p, brain) = harness(driver, script);
        panel(&p, request).await;
        let first = usize::from(crew);
        assert!(
            brain.requests().len() > first,
            "{request}: {:?}",
            status(&p)
        );
        assert!(input(&brain, first).contains(request), "{request}");
        assert!(input(&brain, first).contains("Acme, March"), "{request}");
        assert_eq!(clicks(&p.fake), ["m:0"], "{request}: {:?}", status(&p));
        assert!(
            matches!(
                status(&p).outcomes.as_slice(),
                [(_, StepOutcome::Done { .. })]
            ),
            "{request}: {:?}",
            status(&p)
        );
        assert_eq!(snapshots_of(&p.fake, VAULT), 0);
    }
}

/// Fresco's board in front of Mail; Glow shows a confirmation when clicked.
fn board_in_front() -> Arc<FakeDriver> {
    let driver = mail_driver();
    let mut front = board();
    front.info.focused = true;
    driver.add_window(front);
    let mut behind = mail();
    behind.info.focused = false;
    driver.add_window(behind);
    driver.on_click("m:0", |s| {
        s.elements
            .push(el(1, "AXStaticText", "Glow enabled", r(20., 60.)));
    });
    driver
}

/// The controls clicked in the board.
fn board_clicks(d: &FakeDriver) -> Vec<String> {
    d.calls()
        .into_iter()
        .filter_map(|c| match c {
            DriverCall::Click { target, .. } if target.win == BOARD => Some(target.token),
            _ => None,
        })
        .collect()
}

/// A command the rules can read still has to be matched to the screen, and one
/// step may not finish it ("…, her email is …"). With a model, the Ask panel
/// gives it whole to the agent, which checks the outcome; the quick picker is
/// not asked. Typed text and key shortcuts stay with the rules.
#[tokio::test(start_paused = true)]
async fn a_readable_command_in_the_panel_goes_to_the_agent_when_a_model_is_set() {
    for request in [
        "click Glow",
        "add a glow to the board, the client wants it brighter",
    ] {
        let (p, brain) = harness(board_in_front(), &[GLOW, DONE]);
        panel(&p, request).await;
        assert!(!brain.requests().is_empty(), "{request}: {:?}", status(&p));
        assert!(input(&brain, 0).contains(request), "{request}");
        assert_eq!(picks(&p.decider), 0, "{request}");
        assert_eq!(clicks(&p.fake), board_clicks(&p.fake), "{request}");
        assert_eq!(
            board_clicks(&p.fake),
            ["m:0"],
            "{request}: {:?}",
            status(&p)
        );
        assert!(
            matches!(
                status(&p).outcomes.as_slice(),
                [(_, StepOutcome::Done { .. })]
            ),
            "{request}: {:?}",
            status(&p)
        );
    }
}

fn studio() -> Arc<FakeDriver> {
    let driver = mail_driver();
    driver.add_window(board());
    driver.on_click("m:0", |s| {
        s.elements
            .push(el(1, "AXStaticText", "Glow enabled", r(20., 60.)));
    });
    driver
}

/// Closing the Ask panel while the agent works neither cancels the work nor
/// hides the question it then asks: background work goes on.
#[tokio::test(start_paused = true)]
async fn closing_the_panel_while_the_agent_works_keeps_its_work_and_its_question() {
    for (response, should_act) in [(ASK, false), (GLOW, true)] {
        let mut first = script(&[response]);
        first.gap = std::time::Duration::from_secs(1);
        // A drafted question is confirmed by a reasoning turn before it goes up.
        let rest: &[&str] = if should_act {
            &[DONE, DONE]
        } else {
            &[ASK, GLOW, DONE]
        };
        let mut scripts = vec![first];
        scripts.extend(rest.iter().map(|r| script(&[r])));
        let brain = Arc::new(DeltaLlm::new(scripts));
        let router = llm_router(brain.clone(), brain.clone(), true);
        let p = llm_pilot_harness(
            studio(),
            picker(&[]),
            PilotConfig::default(),
            tokio::sync::watch::channel(router).1,
        );
        send(
            &p,
            PilotEvent::UserTask {
                text: "Illuminate this chart using Glow in Fresco".into(),
                t_ns: now_ns(),
            },
        )
        .await;
        for _ in 0..100 {
            if !brain.requests().is_empty() {
                break;
            }
            tokio::time::advance(std::time::Duration::from_millis(5)).await;
        }
        assert_eq!(brain.requests().len(), 1);
        send(&p, PilotEvent::UserDismiss).await;
        idle(&p).await;
        if should_act {
            assert_eq!(clicks(&p.fake), ["m:0"]);
            assert!(matches!(
                status(&p).outcomes.as_slice(),
                [(_, StepOutcome::Done { .. })]
            ));
        } else {
            assert!(
                p.ui.rec.bars().last().is_some_and(|b| b.text.contains('?')),
                "{:?}",
                p.ui.rec.bars().last()
            );
            panel(&p, "the sales chart").await;
            assert_eq!(clicks(&p.fake), ["m:0"], "{:?}", status(&p));
            assert!(
                matches!(
                    status(&p).outcomes.as_slice(),
                    [.., (_, StepOutcome::Done { .. })]
                ),
                "{:?}",
                status(&p)
            );
        }
    }
}

#[tokio::test(start_paused = true)]
async fn a_polite_app_request_cannot_become_text_in_the_current_editor() {
    for launch in ["Launch Fresco", "Please open Fresco", "Please go to Fresco"] {
        let driver = studio();
        driver.set_apps(vec!["Fresco".into(), "Mail".into()]);
        let p = pilot_harness(
            driver,
            false,
            picker(&[rule("type", "Body", "type")]),
            PilotConfig::default(),
            None,
        );
        panel(&p, launch).await;
        assert!(typed(&p.fake).is_empty(), "{launch} {:?}", status(&p));
        assert_eq!(snapshots_of(&p.fake, MAIL), 0, "{launch}");
        assert_eq!(snapshots_of(&p.fake, VAULT), 0);
    }
}

const ACHIEVED: &str = r#"{"verdict":"achieved","reason":"it shows"}"#;

/// "Done" needs the final check's own yes. A check with no answer leaves the pill at rest. In
/// Always mode the word sits beside the microphone, never in place of the person's speech.
#[tokio::test(start_paused = true)]
async fn the_pill_says_done_only_when_the_final_check_confirmed_it() {
    for (script, word) in [
        (&[GLOW, DONE, ACHIEVED][..], Some(copy::DONE)),
        (&[GLOW, DONE][..], None),
    ] {
        for listen_mode in [ListenMode::Hold, ListenMode::Always] {
            let cfg = PilotConfig {
                listen_mode,
                ..PilotConfig::default()
            };
            let (p, _) = harness_cfg(board_in_front(), script, cfg);
            panel(&p, "Illuminate the illustration").await;
            assert_eq!(board_clicks(&p.fake), ["m:0"], "{:?}", status(&p));
            let bar = p.ui.rec.bars().pop().unwrap();
            let (text, detail) = match listen_mode {
                ListenMode::Always => ("", word),
                _ => (word.unwrap_or_default(), None),
            };
            assert_eq!(bar.text, text, "{listen_mode:?}: {bar:?}");
            assert_eq!(bar.detail.as_deref(), detail, "{listen_mode:?}: {bar:?}");
        }
    }
}

/// The pointer only shows an action: its speed never holds one back.
#[tokio::test(start_paused = true)]
async fn an_action_never_waits_for_the_pointer() {
    let cfg = PilotConfig {
        cursor_speed_ms: 600_000,
        ..PilotConfig::default()
    };
    let (p, _) = harness_cfg(board_in_front(), &[GLOW, DONE, ACHIEVED], cfg);
    let start = Instant::now();
    panel(&p, "Illuminate the illustration").await;
    assert!(!cursors(&p.ui).is_empty(), "the pointer is shown");
    let click = p
        .fake
        .calls()
        .iter()
        .position(|c| matches!(c, DriverCall::Click { .. }))
        .expect("a click");
    let after = p.fake.call_times()[click] - start;
    assert!(after < Duration::from_secs(60), "{after:?}");
}
