//! The Ask box submits an instruction. Legacy clients and speech may still
//! dictate bare text. No real apps or model clients participate in these tests.
mod common;

use common::*;
use std::sync::Arc;
use wingsuit_hands::fake::{DriverCall, FakeDriver};
use wingsuit_llm::{Part, fake::FakeLlm};
use wingsuit_pilot::{config::PilotConfig, events::PilotEvent, step::StepOutcome};
use wingsuit_proto::{
    clock::now_ns,
    messages::{AgentState, BarFeedback, BarKind},
    screen::{WindowRef, WindowSnapshot},
};

const BOARD: WindowRef = WindowRef {
    pid: 19,
    window_id: 4,
};
const ASK: &str =
    r#"{"note":"Checking","actions":[],"answer":null,"ask":"Which chart?","done":false}"#;

fn board() -> WindowSnapshot {
    WindowSnapshot {
        info: info(BOARD, "Fresco", "test.fresco", "Studio", false),
        elements: vec![el(0, "AXButton", "Glow", r(10., 10.))],
        t_ns: 1,
    }
}

fn harness(driver: Arc<FakeDriver>, replies: &[&str]) -> (P, Arc<FakeLlm>) {
    let brain = Arc::new(FakeLlm::new(replies.iter().map(|s| end_turn(s)).collect()));
    let router = llm_router(brain.clone(), brain.clone(), true);
    let p = llm_pilot_harness(
        driver,
        picker(&[rule("type", "Body", "type")]),
        PilotConfig::default(),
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
async fn dismiss_clears_an_idle_file_question_without_answering_it() {
    let (p, brain) = harness(studio(), &[]);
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
    assert!(brain.requests().is_empty());
    no_effect(&p);
}

#[tokio::test(start_paused = true)]
async fn a_declarative_clarification_without_an_agent_card_can_be_dismissed() {
    let (p, brain) = harness(studio(), &[]);
    panel(&p, "Illuminate this chart in MissingApp").await;
    let bars = p.ui.rec.bars();
    let prompt = bars.last().unwrap();
    assert_eq!(prompt.feedback, Some(BarFeedback::Question));
    assert!(!prompt.text.contains('?'));
    assert!(status(&p).progress_panel().agents.is_empty());
    send(&p, PilotEvent::UserDismiss).await;
    until(|| p.ui.rec.bars().len() > bars.len()).await;
    assert_ne!(p.ui.rec.bars().last().unwrap().kind, BarKind::Waiting);
    assert!(brain.requests().is_empty());
    no_effect(&p);
}

fn input(brain: &FakeLlm, i: usize) -> String {
    let calls = brain.requests();
    let Part::Text(text) = &calls[i].1.messages[0].parts[0] else {
        panic!("only a text observation was expected");
    };
    text.clone()
}

fn no_effect(p: &P) {
    assert!(
        p.fake.calls().iter().all(|call| matches!(
            call,
            DriverCall::ListWindows
                | DriverCall::ListApps
                | DriverCall::Snapshot { .. }
                | DriverCall::MenuCommands { .. }
                | DriverCall::EndSession { .. }
        )),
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
        let (p, brain) = harness(mail_driver(), &[ASK]);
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

#[tokio::test(start_paused = true)]
async fn panel_clicks_a_named_control_in_only_the_named_app_and_checks_the_result() {
    let (p, brain) = harness(studio(), &[GLOW, DONE]);
    panel(&p, "Illuminate this chart using Glow in Fresco").await;
    assert_eq!(clicks(&p.fake), ["m:0"], "{:?}", status(&p));
    assert!(typed(&p.fake).is_empty());
    assert_eq!(snapshots_of(&p.fake, MAIL), 0);
    assert_eq!(snapshots_of(&p.fake, VAULT), 0);
    assert!(snapshots_of(&p.fake, BOARD) >= 2);
    assert!(
        matches!(
            status(&p).outcomes.as_slice(),
            [(_, StepOutcome::Done { .. })]
        ),
        "{:?}",
        status(&p)
    );
    // The other open windows are the loop's workspace, so their names may
    // appear. Their contents and any blacked-out app never do.
    for i in 0..brain.requests().len() {
        let text = input(&brain, i);
        for unrelated in ["1Password", "Vault", "Dana", "Lunch"] {
            assert!(!text.contains(unrelated), "{text}");
        }
    }
}

#[tokio::test(start_paused = true)]
async fn an_unclear_ambiguous_or_private_target_never_falls_back_to_a_field() {
    for (request, change) in [
        ("Illuminate this chart in MissingApp", "none"),
        ("Illuminate this chart inside MissingApp", "none"),
        ("Illuminate this chart in MissingApp from Fresco", "none"),
        ("Illuminate this chart in Fresco from MissingApp", "none"),
        ("Illuminate this chart in Fresco", "hidden"),
        ("Illuminate this chart in Fresco", "duplicate"),
        ("Illuminate this chart in Fresco and in Mail", "none"),
        ("Illuminate this chart in Fresco or Mail", "none"),
        ("Illuminate this chart", "no focus"),
        ("Illuminate this chart", "private"),
        ("Illuminate this chart", "prompt"),
        ("Illuminate this chart", "private browser"),
        ("Illuminate this chart with my API key SAMPLE", "none"),
    ] {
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
        let (p, brain) = harness(driver, &[ASK]);
        panel(&p, request).await;
        assert!(brain.requests().is_empty(), "{request} {change}");
        assert_eq!(picks(&p.decider), 0);
        assert!(
            !p.fake
                .calls()
                .iter()
                .any(|c| matches!(c, DriverCall::Snapshot { .. }))
        );
        assert!(
            matches!(
                status(&p).outcomes.as_slice(),
                [(_, StepOutcome::Question(_) | StepOutcome::Blocked(_))]
            ),
            "{:?}",
            status(&p)
        );
        no_effect(&p);
    }
}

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

#[tokio::test(start_paused = true)]
async fn explicit_text_and_legacy_inputs_still_dictate() {
    for source in ["explicit", "quoted", "legacy", "speech", "cli"] {
        let (p, brain) = harness(mail_driver(), &[ASK]);
        let payload = "morning sunshine";
        match source {
            "explicit" => panel(&p, &format!("type {payload}")).await,
            "quoted" => panel(&p, &format!("type \"{payload}\"")).await,
            "legacy" => type_in(&p, payload).await,
            "speech" => say(&p, 33, payload).await,
            "cli" => type_task(&p, "legacy", payload, None).await,
            _ => unreachable!(),
        }
        idle(&p).await;
        assert_eq!(
            typed(&p.fake),
            [(token_of("Body"), payload.to_string())],
            "{source}"
        );
        assert!(brain.requests().is_empty(), "{source}");
    }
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

fn studio() -> Arc<FakeDriver> {
    let driver = mail_driver();
    driver.add_window(board());
    driver.on_click("m:0", |s| {
        s.elements
            .push(el(1, "AXStaticText", "Glow enabled", r(20., 60.)));
    });
    driver
}

#[tokio::test(start_paused = true)]
async fn the_panel_forgets_old_questions_and_question_replies_cannot_be_commands() {
    for change in [
        "dismiss",
        "lost shell",
        "stop",
        "expiry",
        "before ask",
        "new request",
        "app missing",
        "duplicate",
        "blocked",
        "command",
    ] {
        // Nothing has focus, so a request that names no app has no window
        // to start in and asks which app to use.
        let driver = studio();
        let mut unfocused = mail();
        unfocused.info.focused = false;
        driver.add_window(unfocused);
        let (p, brain) = harness(driver.clone(), &[GLOW, DONE]);
        let before = now_ns();
        panel(&p, "Illuminate the illustration using Glow").await;
        assert!(brain.requests().is_empty(), "{change} {:?}", status(&p));
        let mut answer = "Fresco";
        match change {
            "dismiss" => send(&p, PilotEvent::UserDismiss).await,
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
            "expiry" => tokio::time::advance(std::time::Duration::from_secs(31)).await,
            "lost shell" => {
                send(&p, PilotEvent::Shell { attached: false }).await;
                send(&p, PilotEvent::Shell { attached: true }).await;
            }
            "new request" => panel(&p, "2+3").await,
            "app missing" => driver.set_on_screen("Fresco", false),
            "duplicate" => {
                let mut other = board();
                other.info.win.window_id += 1;
                driver.add_window(other);
            }
            "blocked" => answer = "1Password",
            "command" => answer = "type welcome",
            "before ask" => (),
            _ => unreachable!(),
        }
        let t_ns = if change == "before ask" {
            before
        } else {
            now_ns()
        };
        send(
            &p,
            PilotEvent::UserTask {
                text: answer.into(),
                t_ns,
            },
        )
        .await;
        idle(&p).await;
        assert!(brain.requests().is_empty(), "{change} {:?}", status(&p));
        assert_eq!(snapshots_of(&p.fake, BOARD), 0);
        assert_eq!(snapshots_of(&p.fake, VAULT), 0);
        if change == "command" {
            assert_eq!(typed(&p.fake), [(token_of("Body"), "welcome".into())]);
        } else {
            no_effect(&p);
        }
    }
}

#[tokio::test(start_paused = true)]
async fn a_native_control_reply_does_not_follow_a_recycled_window_or_another_task() {
    for change in [
        "different document",
        "different app",
        "different id",
        "hidden",
        "dismiss",
        "new task",
    ] {
        let driver = studio();
        let (p, brain) = harness(driver.clone(), &[ASK, ASK]);
        let original = "Illuminate the illustration in Fresco";
        panel(&p, original).await;
        assert_eq!(models_of(&brain), ASKED);
        // The requests the later words make start here.
        let later = brain.requests().len();
        let before = snapshots_of(&driver, BOARD);
        let mut other = board();
        match change {
            "different document" => other.info.title = "Study".into(),
            "different app" => other.info.bundle_id = "test.different".into(),
            "different id" => {
                driver.set_on_screen("Fresco", false);
                other.info.win.window_id += 1;
            }
            "hidden" => other.info.on_screen = false,
            "dismiss" => send(&p, PilotEvent::UserDismiss).await,
            "new task" => (),
            _ => unreachable!(),
        }
        driver.add_window(other);
        if change == "new task" {
            panel(&p, "Soften this chart in Mail").await;
            assert_eq!(brain.requests().len(), later + 1);
            assert!(!input(&brain, later).contains(original));
        } else {
            // Not a reply any more: the words are a request of their own,
            // read in the window in front, never the old goal or window.
            panel(&p, "Glow").await;
            for i in later..brain.requests().len() {
                let seen = input(&brain, i);
                assert!(!seen.contains(original), "{change}: {seen}");
                assert!(!seen.contains("Which chart?"), "{change}: {seen}");
            }
        }
        assert_eq!(snapshots_of(&driver, BOARD), before, "{change}");
        no_effect(&p);
    }
}

#[tokio::test(start_paused = true)]
async fn a_late_answer_cannot_rearm_a_dismissed_question_or_cancel_valid_work() {
    for (response, should_act) in [(ASK, false), (GLOW, true)] {
        let mut first = script(&[response]);
        first.gap = std::time::Duration::from_secs(1);
        let brain = Arc::new(DeltaLlm::new(vec![first, script(&[DONE])]));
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
            assert!(!p.ui.rec.bars().last().is_some_and(|b| b.text.contains('?')));
            let later = brain.requests().len();
            panel(&p, "Glow").await;
            for (_, request) in brain.requests().iter().skip(later) {
                let seen = format!("{:?}", request.messages);
                assert!(!seen.contains("Illuminate this chart"), "{seen}");
                assert!(!seen.contains("Which chart?"), "{seen}");
            }
            no_effect(&p);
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
