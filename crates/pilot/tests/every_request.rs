//! Every request goes to the agent. No word list, phrase rule, app-name rule or site rule
//! decides what words mean before the model reads them: the agent's first turn is the first
//! thing that hears the request, whether it was typed in the panel, said, or sent as a task.
//! With no model there is no guess either: the pill says what to fix.
//!
//! Paused tokio time and fakes only: no real app, mic or network.
mod common;

use std::sync::Arc;

use common::*;
use wingsuit_hands::fake::{DriverCall, FakeDriver};
use wingsuit_llm::{LlmRequest, Part, fake::FakeLlm};
use wingsuit_pilot::{config::PilotConfig, copy, events::PilotEvent, step::StepOutcome};
use wingsuit_proto::{
    clock::now_ns,
    messages::BarFeedback,
    screen::{WindowRef, WindowSnapshot},
};

const NOTES: WindowRef = WindowRef {
    pid: 41,
    window_id: 410,
};

/// A focused note with a body and a New button.
fn note() -> WindowSnapshot {
    let mut body = el(1, "AXTextArea", "Body", r(10., 60.));
    body.value = Some("Shopping".into());
    body.focused = true;
    WindowSnapshot {
        info: info(NOTES, "Notes", "com.apple.Notes", "Shopping", true),
        elements: vec![el(0, "AXButton", "New", r(10., 10.)), body],
        t_ns: 1,
    }
}

fn desk() -> Arc<FakeDriver> {
    let d = Arc::new(FakeDriver::default());
    d.add_window(note());
    d.set_apps(["Notes", "Safari", "Calculator"].map(String::from).to_vec());
    d
}

fn harness(replies: &[&str]) -> (P, Arc<FakeLlm>) {
    let brain = Arc::new(FakeLlm::new(replies.iter().map(|s| end_turn(s)).collect()));
    let router = llm_router(brain.clone(), brain.clone(), true);
    let p = llm_pilot_harness(
        desk(),
        picker(&[]),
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

fn words(req: &LlmRequest) -> String {
    req.messages
        .iter()
        .flat_map(|m| &m.parts)
        .filter_map(|p| match p {
            Part::Text(t) => Some(t.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The first model call is the agent's own turn, and it hears the request as said.
fn first_call_is_the_agent(brain: &FakeLlm, said: &str) {
    let calls = brain.requests();
    let (_, first) = calls.first().expect("the model hears the request");
    assert!(
        first.system.starts_with("You are the hands of Wingsuit"),
        "the first model call is the agent's turn: {}",
        &first.system[..first.system.len().min(80)]
    );
    assert!(words(first).contains(said), "{}", words(first));
}

fn opened(d: &FakeDriver) -> Vec<String> {
    d.calls()
        .into_iter()
        .filter_map(|c| match c {
            DriverCall::OpenApp { app, .. } => Some(app),
            _ => None,
        })
        .collect()
}

fn keys(d: &FakeDriver) -> Vec<String> {
    d.calls()
        .into_iter()
        .filter_map(|c| match c {
            DriverCall::PressKeys { keys, .. } => Some(keys),
            _ => None,
        })
        .collect()
}

const OPEN_SAFARI: &str =
    r#"{"note":"Opening Safari","actions":[{"do":"open","app":"Safari"}],"done":false}"#;
const ZOOM_IN: &str =
    r#"{"note":"Zooming in","actions":[{"do":"key","keys":"cmd+="}],"done":false}"#;
const DONE: &str = r#"{"note":"Done","actions":[],"done":true}"#;
const ACHIEVED: &str = r#"{"verdict":"achieved","reason":"it shows"}"#;

#[tokio::test(start_paused = true)]
async fn a_one_step_request_reaches_its_first_action_after_one_model_call() {
    let (p, brain) = harness(&[OPEN_SAFARI, DONE, ACHIEVED]);
    panel(&p, "open Safari").await;
    first_call_is_the_agent(&brain, "open Safari");
    assert_eq!(opened(&p.fake), ["Safari"], "{:?}", status(&p));
}

#[tokio::test(start_paused = true)]
async fn a_shortcut_word_is_the_agent_s_to_read() {
    let (p, brain) = harness(&[ZOOM_IN, DONE, ACHIEVED]);
    panel(&p, "zoom in").await;
    first_call_is_the_agent(&brain, "zoom in");
    assert_eq!(keys(&p.fake), ["cmd+="], "{:?}", status(&p));
}

#[tokio::test(start_paused = true)]
async fn a_sum_is_answered_by_the_agent() {
    let answer = r#"{"note":"Working it out","actions":[],"done":true,"answer":"It is 44.1."}"#;
    let (p, brain) = harness(&[answer, ACHIEVED]);
    panel(&p, "what's 18% of 245").await;
    first_call_is_the_agent(&brain, "what's 18% of 245");
    assert!(
        status(&p)
            .outcomes
            .iter()
            .any(|(_, o)| matches!(o, StepOutcome::Answered { text } if text.contains("44.1"))),
        "{:?}",
        status(&p)
    );
}

#[tokio::test(start_paused = true)]
async fn undo_words_are_the_agent_s_to_carry_out() {
    let undo = r#"{"note":"Undoing","actions":[{"do":"key","keys":"cmd+z"}],"done":false}"#;
    let (p, brain) = harness(&[undo, DONE, ACHIEVED]);
    panel(&p, "undo that").await;
    first_call_is_the_agent(&brain, "undo that");
    assert_eq!(keys(&p.fake), ["cmd+z"], "{:?}", status(&p));
}

#[tokio::test(start_paused = true)]
async fn a_how_to_question_is_the_agent_s_to_answer() {
    let answer = r#"{"note":"Explaining","actions":[],"done":true,"answer":"Choose File, then Export as PDF."}"#;
    let (p, brain) = harness(&[answer, ACHIEVED]);
    panel(&p, "how do I export a PDF?").await;
    first_call_is_the_agent(&brain, "how do I export a PDF?");
}

#[tokio::test(start_paused = true)]
async fn a_spoken_request_goes_to_the_agent_at_the_end_of_the_turn_never_before() {
    let (p, brain) = harness(&[OPEN_SAFARI, DONE, ACHIEVED]);
    for _ in 0..3 {
        send(
            &p,
            PilotEvent::Partial {
                utterance: 1,
                text: "open safari".into(),
                t_ns: now_ns(),
            },
        )
        .await;
        tokio::time::sleep(ms(400)).await;
    }
    // Nothing acts on words still being said, and no model hears them yet.
    assert!(opened(&p.fake).is_empty(), "{:?}", p.fake.calls());
    assert!(brain.requests().is_empty());
    send(
        &p,
        PilotEvent::Final {
            utterance: 1,
            text: "open safari".into(),
            t_ns: now_ns(),
        },
    )
    .await;
    send(
        &p,
        PilotEvent::TurnEnd {
            t_ns: now_ns(),
            forced: false,
        },
    )
    .await;
    idle(&p).await;
    first_call_is_the_agent(&brain, "open safari");
    assert_eq!(opened(&p.fake), ["Safari"]);
}

/// The turn ends and the final transcript never comes: the words heard so far are a guess
/// still being made, so nothing runs and the pill asks for the request again.
#[tokio::test(start_paused = true)]
async fn a_turn_whose_final_never_comes_is_asked_for_again() {
    let (p, brain) = harness(&[OPEN_SAFARI, DONE, ACHIEVED]);
    send(
        &p,
        PilotEvent::Partial {
            utterance: 1,
            text: "open safari".into(),
            t_ns: now_ns(),
        },
    )
    .await;
    send(
        &p,
        PilotEvent::TurnEnd {
            t_ns: now_ns(),
            forced: false,
        },
    )
    .await;
    tokio::time::sleep(ms(5_000)).await;
    idle(&p).await;
    assert!(brain.requests().is_empty(), "{:?}", brain.requests());
    assert!(opened(&p.fake).is_empty(), "{:?}", p.fake.calls());
    let bars = bars(&p.ui);
    assert_eq!(
        bars.last().map(|b| b.text.as_str()),
        Some(copy::SAY_AGAIN),
        "{bars:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn an_agent_s_task_goes_to_the_agent_too() {
    let (p, brain) = harness(&[OPEN_SAFARI, DONE, ACHIEVED]);
    type_task(&p, "t1", "open Safari", None).await;
    idle(&p).await;
    first_call_is_the_agent(&brain, "open Safari");
    assert_eq!(opened(&p.fake), ["Safari"]);
}

#[tokio::test(start_paused = true)]
async fn with_no_model_the_pill_says_what_to_fix_and_nothing_runs() {
    let p = pilot_harness(desk(), false, picker(&[]), PilotConfig::default(), None);
    panel(&p, "open Safari").await;
    assert!(opened(&p.fake).is_empty(), "{:?}", p.fake.calls());
    let bars = bars(&p.ui);
    let last = bars.last().expect("a bar");
    assert_eq!(last.text, copy::NO_MODEL, "{bars:?}");
    assert_eq!(last.feedback, Some(BarFeedback::Problem));
    assert_eq!(
        copy::NO_MODEL,
        "No model is set up. Open Settings › Models."
    );
}

#[tokio::test(start_paused = true)]
async fn words_holding_a_password_never_reach_the_model() {
    let (p, brain) = harness(&[DONE]);
    panel(&p, "type hunter2 into the password field").await;
    assert!(brain.requests().is_empty(), "{:?}", brain.requests());
    assert!(typed(&p.fake).is_empty());
}

/// The spoken request was refused: no model heard it, and the pill says why.
fn refused_for_a_password(p: &P, brain: &FakeLlm) {
    assert!(brain.requests().is_empty(), "{:?}", brain.requests());
    assert!(opened(&p.fake).is_empty(), "{:?}", p.fake.calls());
    let bars = bars(&p.ui);
    assert_eq!(
        bars.last().map(|b| b.text.as_str()),
        Some(copy::SECURE_FOCUS),
        "{bars:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn words_said_while_the_driver_tells_of_a_focused_password_field_are_refused_unread() {
    let (p, brain) = harness(&[OPEN_SAFARI, DONE, ACHIEVED]);
    p.fake.set_secure_focus(Some(true));
    say(&p, 1, "open safari").await;
    idle(&p).await;
    refused_for_a_password(&p, &brain);
    assert_eq!(snapshots_of(&p.fake, NOTES), 0);
}

/// When the driver knows the focus, the check reads no window: one read fewer than when it does not.
#[tokio::test(start_paused = true)]
async fn words_said_while_the_driver_tells_of_no_password_field_go_on_without_a_read() {
    let mut reads = Vec::new();
    for known in [Some(false), None] {
        let (p, brain) = harness(&[OPEN_SAFARI, DONE, ACHIEVED]);
        p.fake.set_secure_focus(known);
        say(&p, 1, "open safari").await;
        idle(&p).await;
        first_call_is_the_agent(&brain, "open safari");
        assert_eq!(opened(&p.fake), ["Safari"]);
        reads.push(snapshots_of(&p.fake, NOTES));
    }
    assert_eq!(reads[0] + 1, reads[1]);
}

#[tokio::test(start_paused = true)]
async fn words_said_over_a_focused_password_field_the_driver_cannot_tell_are_refused() {
    let (p, brain) = harness(&[OPEN_SAFARI, DONE, ACHIEVED]);
    let mut page = note();
    page.elements[1].secure = true;
    p.fake.add_window(page);
    say(&p, 1, "open safari").await;
    idle(&p).await;
    refused_for_a_password(&p, &brain);
    // One read while the words were said and one to check the field in focus.
    assert_eq!(snapshots_of(&p.fake, NOTES), 2);
}

/// The driver is never asked about the focus of an app on the blackout list.
#[tokio::test(start_paused = true)]
async fn the_focus_of_an_app_on_the_blackout_list_is_never_asked_for() {
    let (p, brain) = harness(&[OPEN_SAFARI, DONE, ACHIEVED]);
    let (mut back, mut front) = (note(), vault());
    back.info.focused = false;
    front.info.focused = true;
    p.fake.add_window(back);
    p.fake.add_window(front);
    p.fake.set_secure_focus(Some(true));
    say(&p, 1, "open safari").await;
    idle(&p).await;
    first_call_is_the_agent(&brain, "open safari");
}
