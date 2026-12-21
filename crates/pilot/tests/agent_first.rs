//! The planner is the default for any request the exact rules don't cover.
//! It starts in the window the request names, or the one in front, and keeps
//! its whole toolset: it never gets a cut-down mode that asks for a label.
//!
//! Paused tokio time and fakes only: no real app, mic or network.
mod common;

use common::*;
use std::sync::Arc;
use wingsuit_hands::fake::FakeDriver;
use wingsuit_llm::{Effort, LlmRequest, Part, fake::FakeLlm};
use wingsuit_pilot::{config::PilotConfig, events::PilotEvent, step::StepOutcome};
use wingsuit_proto::{
    clock::now_ns,
    screen::{WindowRef, WindowSnapshot},
};

const STUDIO: WindowRef = WindowRef {
    pid: 19,
    window_id: 4,
};

/// A focused drawing app with a focused caption field and one button.
fn studio() -> WindowSnapshot {
    let mut caption = el(1, "AXTextField", "Caption", r(10., 60.));
    caption.focused = true;
    WindowSnapshot {
        info: info(STUDIO, "Fresco", "test.fresco", "Swatches", true),
        elements: vec![el(0, "AXButton", "Glow", r(10., 10.)), caption],
        t_ns: 1,
    }
}

/// Mail behind the studio, and the password manager further back.
fn desk() -> Arc<FakeDriver> {
    let d = Arc::new(FakeDriver::default());
    let mut behind = mail();
    behind.info.focused = false;
    d.add_window(behind);
    d.add_window(vault());
    d.add_window(studio());
    d
}

fn harness(driver: Arc<FakeDriver>, replies: &[&str]) -> (P, Arc<FakeLlm>) {
    let brain = Arc::new(FakeLlm::new(replies.iter().map(|s| end_turn(s)).collect()));
    let router = llm_router(brain.clone(), brain.clone(), true);
    let p = llm_pilot_harness(
        driver,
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

/// The words of model input `i`. A turn after a setback also carries a picture of the window
/// before them.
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

const TYPE_OCEAN: &str =
    r#"{"note":"Annotating","actions":[{"do":"type","n":null,"text":"ocean"}],"done":false}"#;
const DONE: &str = r#"{"note":"Checked","actions":[],"done":true}"#;

#[tokio::test(start_paused = true)]
async fn a_named_app_on_another_display_is_read_before_the_focused_chat() {
    let d = desk();
    let mut campaign = mail();
    campaign.info.focused = false;
    campaign.info.title = "Launch campaign".into();
    campaign.info.frame.x = -1600.;
    for el in &mut campaign.elements {
        el.frame.x -= 1600.;
    }
    let mut other = mail();
    other.info.focused = false;
    other.info.win.window_id += 10;
    d.add_window(other);
    d.add_window(campaign);
    let (p, brain) = harness(d, &[DONE]);
    panel(&p, "Go over the campaign in Mail").await;
    let seen = input(&brain, 0);
    assert!(
        seen.contains(r#"<window>App: Mail — window "Launch campaign""#),
        "{seen}"
    );
    assert_eq!(snapshots_of(&p.fake, STUDIO), 0);
    assert!(snapshots_of(&p.fake, MAIL) > 0);
    assert_eq!(snapshots_of(&p.fake, VAULT), 0);
}

#[tokio::test(start_paused = true)]
async fn ambiguous_or_literal_app_names_do_not_redirect_the_observation() {
    for request in [
        "Change the caption to “use Mail”",
        "Write 'use Mail' here",
        "Review this in Mailbox",
        "Compare this in Fresco with the draft in Mail",
        "Don't use Mail",
    ] {
        let (p, brain) = harness(desk(), &[DONE]);
        panel(&p, request).await;
        let seen = input(&brain, 0);
        assert!(seen.contains("<window>App: Fresco"), "{request}: {seen}");
        assert_eq!(snapshots_of(&p.fake, MAIL), 0);
    }
}

#[tokio::test(start_paused = true)]
async fn an_unfamiliar_request_gets_the_full_planner_in_the_front_window() {
    let (p, brain) = harness(desk(), &[TYPE_OCEAN, DONE]);
    panel(&p, "Annotate these swatches").await;
    assert_eq!(
        typed(&p.fake),
        [("m:1".to_string(), "ocean".to_string())],
        "{:?}",
        status(&p)
    );
    assert!(
        matches!(
            status(&p).outcomes.as_slice(),
            [(_, StepOutcome::Done { .. })]
        ),
        "{:?}",
        status(&p)
    );
    let system = &brain.requests()[0].1.system;
    assert!(
        system.starts_with("You are the hands of Wingsuit"),
        "{system}"
    );
    assert!(input(&brain, 0).contains("Annotate these swatches"));
    assert_eq!(snapshots_of(&p.fake, VAULT), 0);
    assert_eq!(snapshots_of(&p.fake, MAIL), 0);
}

#[tokio::test(start_paused = true)]
async fn a_request_that_names_no_app_starts_in_the_front_window_instead_of_asking() {
    let (p, brain) = harness(desk(), &[TYPE_OCEAN, DONE]);
    panel(&p, "Annotate the swatches").await;
    assert_eq!(
        typed(&p.fake),
        [("m:1".to_string(), "ocean".to_string())],
        "{:?}",
        status(&p)
    );
    assert!(
        matches!(
            status(&p).outcomes.as_slice(),
            [(_, StepOutcome::Done { .. })]
        ),
        "{:?}",
        status(&p)
    );
    assert!(input(&brain, 0).contains("Annotate the swatches"));
    assert_eq!(snapshots_of(&p.fake, VAULT), 0);
}

/// A blackout app in front is never read or worked in: the agent starts in the next window,
/// told so, and says it can't when the request was about the one in front.
#[tokio::test(start_paused = true)]
async fn a_blackout_app_in_front_is_never_the_start() {
    let d = Arc::new(FakeDriver::default());
    let mut back = studio();
    back.info.focused = false;
    d.add_window(back);
    let mut front = vault();
    front.info.focused = true;
    d.add_window(front);
    let cant =
        r#"{"note":"Can't","actions":[],"done":true,"answer":"I can't use the window in front."}"#;
    let (p, brain) = harness(d, &[cant, DONE]);
    panel(&p, "Annotate the drawing").await;
    assert!(typed(&p.fake).is_empty(), "{:?}", status(&p));
    assert_eq!(snapshots_of(&p.fake, VAULT), 0);
    let goal = input(&brain, 0);
    assert!(
        goal.contains(wingsuit_pilot::copy::FRONT_OFF_LIMITS),
        "{goal}"
    );
    assert!(goal.contains("App: Fresco"), "{goal}");
}

// ---------------------------------------------------------------- escalation
//
// A hard turn gets a stronger mind: after an action fails, after the loop believed it was done
// and was not, after an answer it could not read, or before it would ask the person. The next
// turn goes to the reasoning model with room to think, and the goal stays there.

const CLICK_MISSING: &str =
    r#"{"note":"Trying the glow","actions":[{"do":"click","n":7}],"done":false}"#;
const ASK_CAPTION: &str =
    r#"{"note":"Unsure","actions":[],"done":false,"ask":"Which caption should I write?"}"#;
const ASK_AGAIN: &str = r#"{"note":"Still unsure","actions":[],"done":false,"ask":"Which word should the caption say?"}"#;
const NOT_YET: &str = r#"{"verdict":"not_achieved","reason":"the caption is still empty"}"#;
const ACHIEVED: &str = r#"{"verdict":"achieved","reason":""}"#;

/// The planner's turns: the requests with the task loop's system prompt, in order.
fn turns(brain: &FakeLlm) -> Vec<(String, LlmRequest)> {
    brain
        .requests()
        .into_iter()
        .filter(|(_, req)| {
            req.json_schema
                .as_ref()
                .is_some_and(|s| s.to_string().contains("actions"))
        })
        .collect()
}

fn thinks_hard(req: &LlmRequest) -> bool {
    matches!(req.effort, Some(Effort::Medium | Effort::High)) && req.max_tokens >= 8_000
}

fn done(p: &P) -> bool {
    matches!(
        status(p).outcomes.as_slice(),
        [(_, StepOutcome::Done { .. })]
    )
}

#[tokio::test(start_paused = true)]
async fn a_failed_action_hands_the_rest_of_the_goal_to_the_reasoning_model() {
    let (p, brain) = harness(desk(), &[CLICK_MISSING, TYPE_OCEAN, DONE]);
    panel(&p, "Annotate these swatches").await;
    assert_eq!(
        typed(&p.fake),
        [("m:1".to_string(), "ocean".to_string())],
        "{:?}",
        status(&p)
    );
    assert!(done(&p), "{:?}", status(&p));
    let turns = turns(&brain);
    assert_eq!(turns[0].0, PLAN_MODEL);
    assert_eq!(turns[0].1.effort, Some(Effort::Low));
    assert_eq!(
        turns[1].0, REASON_MODEL,
        "the turn after a failure escalates"
    );
    assert!(thinks_hard(&turns[1].1), "{:?}", turns[1].1.effort);
    assert_eq!(turns[2].0, REASON_MODEL, "the goal stays escalated");
    assert!(input(&brain, 1).contains("7 is not in the list"));
}

#[tokio::test(start_paused = true)]
async fn before_asking_the_loop_tries_again_with_the_reasoning_model() {
    let (p, brain) = harness(desk(), &[ASK_CAPTION, TYPE_OCEAN, DONE]);
    panel(&p, "Annotate these swatches").await;
    assert_eq!(
        typed(&p.fake),
        [("m:1".to_string(), "ocean".to_string())],
        "{:?}",
        status(&p)
    );
    assert!(done(&p), "the person is never asked: {:?}", status(&p));
    let turns = turns(&brain);
    assert_eq!(turns[0].0, PLAN_MODEL);
    assert_eq!(turns[1].0, REASON_MODEL);
    assert!(thinks_hard(&turns[1].1));
    assert!(
        input(&brain, 1).contains("Which caption should I write?"),
        "the stronger turn sees the question it should resolve"
    );
}

#[tokio::test(start_paused = true)]
async fn a_question_the_reasoning_model_still_needs_reaches_the_person() {
    let (p, brain) = harness(desk(), &[ASK_CAPTION, ASK_AGAIN]);
    panel(&p, "Annotate these swatches").await;
    assert!(typed(&p.fake).is_empty());
    assert!(
        matches!(status(&p).outcomes.as_slice(), [(_, StepOutcome::Question(q))] if q == "Which word should the caption say?"),
        "{:?}",
        status(&p)
    );
    assert_eq!(turns(&brain).len(), 2);
}

#[tokio::test(start_paused = true)]
async fn when_the_reasoning_model_is_unavailable_the_drafted_question_still_reaches_the_person() {
    let (p, brain) = harness(desk(), &[ASK_CAPTION]);
    panel(&p, "Annotate these swatches").await;
    assert!(
        matches!(status(&p).outcomes.as_slice(), [(_, StepOutcome::Question(q))] if q == "Which caption should I write?"),
        "{:?}",
        status(&p)
    );
    assert_eq!(turns(&brain)[1].0, REASON_MODEL);
}

#[tokio::test(start_paused = true)]
async fn a_done_the_audit_rejects_hands_the_next_turn_to_the_reasoning_model() {
    let (p, brain) = harness(desk(), &[TYPE_OCEAN, DONE, NOT_YET, DONE, ACHIEVED]);
    panel(&p, "Annotate these swatches").await;
    assert!(done(&p), "{:?}", status(&p));
    let turns = turns(&brain);
    assert_eq!(turns[1].0, PLAN_MODEL);
    assert_eq!(turns[2].0, REASON_MODEL, "a rejected done escalates");
}

#[tokio::test(start_paused = true)]
async fn an_answer_the_planner_garbles_twice_goes_to_the_reasoning_model() {
    let (p, brain) = harness(desk(), &["not json", "still not json", TYPE_OCEAN, DONE]);
    panel(&p, "Annotate these swatches").await;
    assert_eq!(
        typed(&p.fake),
        [("m:1".to_string(), "ocean".to_string())],
        "{:?}",
        status(&p)
    );
    assert!(done(&p), "{:?}", status(&p));
    let calls = brain.requests();
    assert_eq!(calls[0].0, PLAN_MODEL);
    assert_eq!(calls[2].0, REASON_MODEL);
}

/// Local-only mode never leaves this Mac: the reasoning role there is the local planner, the
/// same model. A drafted question is still held once (the agent-default design, L2): the same
/// local model hears what a question is for, and asked again, the question goes out.
#[tokio::test(start_paused = true)]
async fn local_only_mode_stays_on_this_mac_and_holds_a_question_once() {
    let brain = Arc::new(FakeLlm::new(
        [ASK_CAPTION, ASK_CAPTION, TYPE_OCEAN, DONE]
            .iter()
            .map(|s| end_turn(s))
            .collect(),
    ));
    let router = llm_router(brain.clone(), brain.clone(), false);
    let p = llm_pilot_harness(
        desk(),
        picker(&[]),
        PilotConfig::default(),
        tokio::sync::watch::channel(router).1,
    );
    panel(&p, "Annotate these swatches").await;
    assert!(
        brain
            .requests()
            .iter()
            .all(|(model, _)| model == LOCAL_MODEL),
        "{:?}",
        brain.requests().iter().map(|(m, _)| m).collect::<Vec<_>>()
    );
    assert_eq!(brain.requests().len(), 2);
    assert!(
        matches!(status(&p).outcomes.as_slice(), [(_, StepOutcome::Question(q))] if q == "Which caption should I write?"),
        "{:?}",
        status(&p)
    );
}

/// A cloud model that answers like `inner`, each call after its scripted delay.
struct Slow {
    inner: Arc<FakeLlm>,
    delays: std::sync::Mutex<std::collections::VecDeque<std::time::Duration>>,
}

#[async_trait::async_trait]
impl wingsuit_llm::LlmClient for Slow {
    async fn complete(
        &self,
        model: &str,
        req: &LlmRequest,
    ) -> Result<wingsuit_llm::LlmResponse, wingsuit_llm::LlmError> {
        let delay = self.delays.lock().unwrap().pop_front().unwrap_or_default();
        tokio::time::sleep(delay).await;
        self.inner.complete(model, req).await
    }

    async fn stream(
        &self,
        model: &str,
        req: &LlmRequest,
        _tx: tokio::sync::mpsc::Sender<wingsuit_llm::LlmEvent>,
    ) -> Result<wingsuit_llm::LlmResponse, wingsuit_llm::LlmError> {
        self.complete(model, req).await
    }

    fn provider(&self) -> &'static str {
        "slow"
    }
}

/// The reasoning model thinks before it answers: an escalated turn has far longer than a quick
/// turn's ten seconds, and the goal keeps it.
#[tokio::test(start_paused = true)]
async fn the_reasoning_model_has_time_to_think() {
    let brain = Arc::new(FakeLlm::new(
        [CLICK_MISSING, TYPE_OCEAN, DONE]
            .iter()
            .map(|s| end_turn(s))
            .collect(),
    ));
    let secs = std::time::Duration::from_secs;
    let slow = Arc::new(Slow {
        inner: brain.clone(),
        delays: std::sync::Mutex::new([secs(1), secs(40), secs(1)].into()),
    });
    let router = llm_router(slow.clone(), slow, true);
    let p = llm_pilot_harness(
        desk(),
        picker(&[]),
        PilotConfig::default(),
        tokio::sync::watch::channel(router).1,
    );
    panel(&p, "Annotate these swatches").await;
    assert_eq!(
        typed(&p.fake),
        [("m:1".to_string(), "ocean".to_string())],
        "{:?}",
        status(&p)
    );
    assert!(done(&p), "{:?}", status(&p));
    let turns = turns(&brain);
    assert_eq!(turns[1].0, REASON_MODEL);
    assert_eq!(
        turns[2].0, REASON_MODEL,
        "a slow but working reasoning model is kept"
    );
}

const THINK: &str = r#"{"note":"Working it out","actions":[{"do":"think"}],"done":false}"#;

/// The planner knows when a step needs careful reasoning (a puzzle, a plan with many
/// constraints): it can hand the next turn to the reasoning model itself. Thinking touches
/// nothing on screen.
#[tokio::test(start_paused = true)]
async fn the_planner_can_hand_a_hard_step_to_the_reasoning_model_itself() {
    let (p, brain) = harness(desk(), &[THINK, TYPE_OCEAN, DONE]);
    panel(&p, "Annotate these swatches").await;
    assert_eq!(
        typed(&p.fake),
        [("m:1".to_string(), "ocean".to_string())],
        "{:?}",
        status(&p)
    );
    assert!(done(&p), "{:?}", status(&p));
    let turns = turns(&brain);
    assert_eq!(turns[0].0, PLAN_MODEL);
    assert_eq!(turns[1].0, REASON_MODEL);
    assert!(thinks_hard(&turns[1].1));
    assert!(clicks(&p.fake).is_empty(), "thinking presses nothing");
}

/// On this Mac the reasoning role is the local planner itself: a think there would only cost a
/// slow turn, so the local schema never offers it.
#[test]
fn the_cloud_schema_offers_think_and_the_local_one_does_not() {
    let cloud = wingsuit_pilot::drive::drive_schema().to_string();
    assert!(cloud.contains("\"think\""), "{cloud}");
    let local = include_str!("../src/prompts/drive-local.json");
    assert!(!local.contains("\"think\""));
}

/// The prompts promise what the loop does: up to sixty actions a turn from the cloud planner (a
/// dozen from the local one) on any window, web pages included; a think on the cloud planner; and a planner that works out labels, moves and
/// answers itself instead of asking for them.
#[test]
fn the_prompts_promise_what_the_loop_does() {
    use wingsuit_pilot::drive::{DRIVE_PROMPT, LOCAL_DRIVE_PROMPT, MAX_BATCH};
    // A worked-out puzzle goes out whole: one reasoning turn, every move, then a check.
    assert_eq!(MAX_BATCH, 60);
    assert!(
        DRIVE_PROMPT.contains("one to sixty actions"),
        "{DRIVE_PROMPT}"
    );
    assert!(
        DRIVE_PROMPT.contains("give every move in one batch"),
        "{DRIVE_PROMPT}"
    );
    assert!(
        LOCAL_DRIVE_PROMPT.contains("1 to 12 actions"),
        "{LOCAL_DRIVE_PROMPT}"
    );
    assert!(!LOCAL_DRIVE_PROMPT.contains("one numbered page control per turn"));
    assert!(DRIVE_PROMPT.contains(r#"{"do": "think"}"#));
    assert!(!LOCAL_DRIVE_PROMPT.contains("think"));
    for prompt in [DRIVE_PROMPT, LOCAL_DRIVE_PROMPT] {
        assert!(prompt.contains("Never ask which"), "{prompt}");
    }
}

/// Some pages show state only by color: a tile's result, a red error border, a greyed-out key.
/// The element list cannot carry it, so the planner knows to look, and a look reports it.
#[test]
fn color_is_state_the_planner_looks_for() {
    use wingsuit_pilot::drive::{DRIVE_PROMPT, LOOK_PROMPT};
    assert!(DRIVE_PROMPT.contains("only by color"), "{DRIVE_PROMPT}");
    assert!(LOOK_PROMPT.contains("color"), "{LOOK_PROMPT}");
    assert!(LOOK_PROMPT.contains("row by row"), "{LOOK_PROMPT}");
}

const MEMO: WindowRef = WindowRef {
    pid: 23,
    window_id: 9,
};

/// A font size for one named document is the loop's to do with the app's own menus: the guard
/// that asks "which document?" about a file name never sees a title word and "doc" in a
/// formatting request, no rule parses the size out of the sentence, and no tool is kept for one
/// app's fonts.
#[tokio::test(start_paused = true)]
async fn a_font_size_request_reaches_the_loop_which_uses_the_apps_own_menus() {
    let d = desk();
    let win = info(MEMO, "TextEdit", "com.apple.TextEdit", "memo.rtf", true);
    d.add_window(WindowSnapshot {
        info: win.clone(),
        elements: vec![],
        t_ns: 1,
    });
    d.set_key_effect(MEMO, "cmd+s", wingsuit_hands::Effect::Confirmed);
    d.set_menus(
        MEMO.pid,
        vec![wingsuit_proto::screen::MenuCommand {
            path: vec!["Format".into(), "Font".into(), "Bigger".into()],
            enabled: true,
            shortcut: Some("cmd+plus".into()),
        }],
    );
    let (p, brain) = harness(
        d,
        &[
            r#"{"note":"To the memo","actions":[{"do":"open","app":"TextEdit","front":false}],"done":false}"#,
            r#"{"note":"Sizing","actions":[{"do":"menu","path":["Format","Font","Bigger"]},{"do":"key","keys":"cmd+s"}],"done":false}"#,
            DONE,
        ],
    );
    panel(&p, "make the font in that memo doc bigger and save it").await;
    assert!(
        p.fake.calls().iter().any(|c| c.method() == "press_menu"),
        "{:?}",
        p.fake.calls()
    );
    assert_eq!(pressed(&p.fake), ["cmd+s"], "{:?}", status(&p));
    assert!(input(&brain, 0).contains("memo doc"));
}

/// No planner is offered a font-size tool for one app: the model sizes text through the app's
/// own menus or Fonts panel, and a turn that still writes `size` is refused as unknown.
#[test]
fn no_planner_is_offered_a_size_tool() {
    let cloud = wingsuit_pilot::drive::drive_schema().to_string();
    assert!(!cloud.contains("\"size\""), "{cloud}");
    assert!(!wingsuit_pilot::drive::DRIVE_PROMPT.contains(r#"{"do": "size""#));
    assert!(!include_str!("../src/prompts/drive-local.json").contains("\"size\""));
    assert!(!include_str!("../src/prompts/drive-local.md").contains("\"size\""));
    assert!(
        wingsuit_pilot::drive::parse_turn(
            r#"{"note":"","actions":[{"do":"size","n":14}],"done":false}"#
        )
        .is_err()
    );
    assert!(
        !wingsuit_pilot::drive::VERIFY_PROMPT.contains("The text is now 14 pt."),
        "the audit names no tool that is gone"
    );
}

/// Both planners can leave a page that cannot do the request, and neither has a tool that closes
/// pop-ups for it: what covers a page is listed like the rest of it, and the model presses its
/// own controls.
#[test]
fn both_planners_can_leave_a_page_and_close_a_cover_with_its_own_controls() {
    use wingsuit_pilot::drive::{DRIVE_PROMPT, LOCAL_DRIVE_PROMPT, drive_schema};
    let cloud = drive_schema().to_string();
    let local = include_str!("../src/prompts/drive-local.json");
    for offered in [&cloud, local] {
        assert!(offered.contains("\"leave\""), "{offered}");
        assert!(!offered.contains("\"close\""), "{offered}");
    }
    for prompt in [DRIVE_PROMPT, LOCAL_DRIVE_PROMPT] {
        assert!(prompt.contains("in front"), "{prompt}");
        assert!(!prompt.contains(r#""close""#), "{prompt}");
    }
}

/// Pressing a control more than once is the planner's to plan, not a phrase Wingsuit listens
/// for: both prompts say every press goes in one turn, because a later turn cannot press
/// again a control that changed nothing.
#[test]
fn both_planners_are_told_a_repeated_press_goes_in_one_turn() {
    use wingsuit_pilot::drive::{DRIVE_PROMPT, LOCAL_DRIVE_PROMPT};
    for prompt in [DRIVE_PROMPT, LOCAL_DRIVE_PROMPT] {
        assert!(prompt.contains("more than once"), "{prompt}");
    }
}

/// Breaks if a think still waits for a reasoning model that is down. In a Tango run the
/// reasoning model timed out once; the planner then asked to think every other turn, each think
/// did nothing, and the goal ran out of turns. Once it is down, a think is answered: decide now.
#[tokio::test(start_paused = true)]
async fn a_think_with_the_reasoning_model_down_is_told_to_decide_now() {
    let brain = Arc::new(FakeLlm::new(
        [THINK, THINK, TYPE_OCEAN, DONE]
            .iter()
            .map(|s| end_turn(s))
            .collect(),
    ));
    let secs = std::time::Duration::from_secs;
    let slow = Arc::new(Slow {
        inner: brain.clone(),
        // The quick turn, then a reasoning turn that never answers in time.
        delays: std::sync::Mutex::new([secs(1), secs(600)].into()),
    });
    let router = llm_router(slow.clone(), slow, true);
    let p = llm_pilot_harness(
        desk(),
        picker(&[]),
        PilotConfig::default(),
        tokio::sync::watch::channel(router).1,
    );
    send(
        &p,
        PilotEvent::UserTask {
            text: "Annotate these swatches".into(),
            t_ns: now_ns(),
        },
    )
    .await;
    // The reasoning turn waits out its whole budget first.
    assert!(p.pilot.idle(std::time::Duration::from_secs(600)).await);
    assert!(done(&p), "{:?}", status(&p));
    let turns = turns(&brain);
    assert!(turns.iter().all(|(model, _)| model == PLAN_MODEL));
    let after_second_think = format!("{:?}", turns[2].1.messages);
    assert!(
        after_second_think.contains("no deeper turn"),
        "{after_second_think}"
    );
}

const ABACUS: WindowRef = WindowRef {
    pid: 31,
    window_id: 12,
};

/// A calculator in front: keys and a display row, no text field.
fn abacus() -> Arc<FakeDriver> {
    let d = Arc::new(FakeDriver::default());
    let mut behind = studio();
    behind.info.focused = false;
    d.add_window(behind);
    let mut keys: Vec<_> = [
        "All Clear",
        "9",
        "8",
        "7",
        "6",
        "5",
        "Multiply",
        "Subtract",
        "Equals",
    ]
    .iter()
    .enumerate()
    .map(|(i, k)| el(i as u32, "AXButton", k, r(10. + 40. * i as f64, 200.)))
    .collect();
    let mut display = el(9, "AXStaticText", "", r(10., 40.));
    display.token = String::new();
    display.value = Some("0".into());
    keys.push(display);
    d.add_window(WindowSnapshot {
        info: info(ABACUS, "Abacus", "test.abacus", "Abacus", true),
        elements: keys,
        t_ns: 1,
    });
    for i in 0..9u32 {
        d.on_click(&format!("m:{i}"), |s| {
            let shown = s.elements[9].value.get_or_insert_default();
            shown.push('·');
        });
    }
    d
}

const SUM: &str = r#"{"note":"Working it out","actions":[{"do":"click","n":1},{"do":"click","n":2}],"done":false}"#;
const RESULT: &str = r#"{"note":"Read the display","actions":[],"done":true,"answer":"62,955"}"#;

const SUM_REQUEST: &str = "in Abacus, clear it and work out 987 times 65 minus 1200";

/// A written task the parser takes for words to type, in a window with nowhere to type them,
/// is a request: from `wingsuit do` or the MCP server the planner takes it, as from the panel,
/// instead of asking which app to use.
#[tokio::test(start_paused = true)]
async fn a_sum_in_a_named_calculator_goes_to_the_planner_from_the_command_line() {
    let (p, brain) = harness(abacus(), &[SUM, RESULT]);
    type_task(&p, "t1", SUM_REQUEST, None).await;
    idle(&p).await;
    assert!(!brain.requests().is_empty(), "{:?}", status(&p));
    assert!(
        brain.requests()[0]
            .1
            .system
            .starts_with("You are the hands of Wingsuit"),
        "{:?}",
        status(&p)
    );
    assert!(
        matches!(
            status(&p).outcomes.as_slice(),
            [(_, StepOutcome::Done { .. } | StepOutcome::Answered { .. })]
        ),
        "{:?}",
        status(&p)
    );
}

#[tokio::test(start_paused = true)]
async fn a_sum_in_a_named_calculator_goes_to_the_planner_from_the_panel() {
    let (p, brain) = harness(abacus(), &[SUM, RESULT]);
    panel(&p, SUM_REQUEST).await;
    assert!(!brain.requests().is_empty(), "{:?}", status(&p));
    assert!(
        matches!(
            status(&p).outcomes.as_slice(),
            [(_, StepOutcome::Done { .. } | StepOutcome::Answered { .. })]
        ),
        "{:?}",
        status(&p)
    );
}

/// Spoken, the same words go to the planner too: no rule decides they were dictation.
#[tokio::test(start_paused = true)]
async fn a_spoken_sum_goes_to_the_planner_too() {
    let (p, brain) = harness(abacus(), &[SUM, RESULT]);
    say(&p, 40, SUM_REQUEST).await;
    idle(&p).await;
    assert!(!brain.requests().is_empty(), "{:?}", status(&p));
    assert!(input(&brain, 0).contains(SUM_REQUEST));
}

/// <goal> of model request `i`.
fn goal_of(brain: &FakeLlm, i: usize) -> String {
    let words = input(brain, i);
    let start = words.find("<goal>").map_or(0, |s| s + "<goal>".len());
    let end = words.find("</goal>").unwrap_or(words.len());
    words[start..end].to_string()
}

/// A step the rules can't do hands the task loop the rest of the request, not its own clause:
/// a later clause leans on the earlier one ("… below it"), and never runs as a goal of its own.
#[tokio::test(start_paused = true)]
async fn a_step_that_hands_off_gives_the_loop_the_rest_of_the_request() {
    let (p, brain) = harness(abacus(), &[SUM, RESULT]);
    type_task(
        &p,
        "t1",
        "in Abacus, clear it, then work out 987 times 65 minus 1200 below it",
        None,
    )
    .await;
    idle(&p).await;
    assert!(!brain.requests().is_empty(), "{:?}", status(&p));
    let goal = goal_of(&brain, 0);
    assert!(
        goal.contains("clear it") && goal.contains("987 times 65"),
        "{goal}"
    );
    assert_eq!(status(&p).outcomes.len(), 1, "{:?}", status(&p));
}

/// A writing app that runs with no window open, as TextEdit does once its last document closes.
fn scribe_without_a_window() -> Arc<FakeDriver> {
    use wingsuit_hands::fake::OnOpen;
    use wingsuit_proto::screen::MenuCommand;
    let d = desk();
    d.set_apps(vec!["Scribe".into()]);
    d.on_open("Scribe", OnOpen::Never);
    let menu = |path: &[&str], shortcut: &str| MenuCommand {
        path: path.iter().map(|s| s.to_string()).collect(),
        enabled: true,
        shortcut: Some(shortcut.into()),
    };
    // The first app the fake opens gets pid 10 001.
    d.set_menus(
        10_001,
        vec![
            menu(&["File", "New"], "cmd+n"),
            menu(&["File", "Open…"], "cmd+o"),
        ],
    );
    let shown = d.clone();
    d.on_menu_press(&["File", "New"], move |_, _| {
        let mut page = el(1, "AXTextArea", "", r(10., 60.));
        page.focused = true;
        shown.add_window(WindowSnapshot {
            info: info(
                WindowRef {
                    pid: 10_001,
                    window_id: 77,
                },
                "Scribe",
                "test.scribe",
                "Untitled",
                false,
            ),
            elements: vec![page],
            t_ns: 1,
        });
    });
    d
}

const OPEN_SCRIBE: &str =
    r#"{"note":"Opening Scribe","actions":[{"do":"open","app":"Scribe"}],"done":false}"#;
const NEW_DOCUMENT: &str =
    r#"{"note":"A new document","actions":[{"do":"menu","path":["File","New"]}],"done":false}"#;
const WRITE_OCEAN: &str =
    r#"{"note":"Writing","actions":[{"do":"type","n":1,"text":"ocean"}],"done":false}"#;

/// An app that runs with no window open is still a place to work: its menu bar is the way in,
/// and the command that makes a window takes the loop into it.
#[tokio::test(start_paused = true)]
async fn an_app_with_no_window_is_entered_by_its_menu_bar() {
    let (p, brain) = harness(
        scribe_without_a_window(),
        &[OPEN_SCRIBE, NEW_DOCUMENT, WRITE_OCEAN, DONE],
    );
    panel(&p, "jot ocean down in Scribe").await;
    assert_eq!(
        typed(&p.fake),
        [("m:1".to_string(), "ocean".to_string())],
        "{:?}",
        status(&p)
    );
    let menus = input(&brain, 1);
    assert!(
        menus.contains("File > New") || menus.contains("File › New"),
        "{menus}"
    );
    assert!(
        matches!(
            status(&p).outcomes.as_slice(),
            [(_, StepOutcome::Done { .. })]
        ),
        "{:?}",
        status(&p)
    );
}

/// The window a menu command makes in an app with no window is checked like any other: a
/// private browsing window is never worked in.
#[tokio::test(start_paused = true)]
async fn a_private_window_made_from_the_menu_bar_is_never_worked_in() {
    let d = scribe_without_a_window();
    let shown = d.clone();
    d.on_menu_press(&["File", "New"], move |_, _| {
        shown.add_window(WindowSnapshot {
            info: info(
                WindowRef {
                    pid: 10_001,
                    window_id: 78,
                },
                "Scribe",
                // A browser's private window: Scribe stands in for a browser here.
                "com.apple.Safari",
                "Untitled — Private Browsing",
                false,
            ),
            elements: vec![el(1, "AXTextArea", "", r(10., 60.))],
            t_ns: 1,
        });
    });
    let (p, _) = harness(d, &[OPEN_SCRIBE, NEW_DOCUMENT, WRITE_OCEAN, DONE]);
    panel(&p, "jot ocean down in Scribe").await;
    assert!(typed(&p.fake).is_empty(), "{:?}", status(&p));
    assert_eq!(
        snapshots_of(
            &p.fake,
            WindowRef {
                pid: 10_001,
                window_id: 78
            }
        ),
        0
    );
    assert!(
        matches!(
            status(&p).outcomes.as_slice(),
            [(_, StepOutcome::Blocked(_))]
        ),
        "{:?}",
        status(&p)
    );
}

/// A written request for an app that runs with no window open never acts in the app in front,
/// even when its words name the app only in passing: the task loop takes the whole request,
/// opens the app by its menu bar and does it there.
#[tokio::test(start_paused = true)]
async fn a_task_for_an_app_with_no_window_never_types_in_another_app() {
    let (p, brain) = harness(
        scribe_without_a_window(),
        &[OPEN_SCRIBE, NEW_DOCUMENT, WRITE_OCEAN, DONE],
    );
    let request = "in Scribe, make a new document with the title Shopping in bold on the first line, then eggs, milk and bread on their own lines below it";
    type_task(&p, "t1", request, None).await;
    idle(&p).await;
    let typed_in: Vec<_> = p
        .fake
        .calls()
        .into_iter()
        .filter_map(|c| match c {
            wingsuit_hands::fake::DriverCall::TypeText { target, .. } => Some(target.win),
            _ => None,
        })
        .collect();
    let scribe = WindowRef {
        pid: 10_001,
        window_id: 77,
    };
    assert_eq!(typed_in, [scribe], "{:?}", status(&p));
    assert_eq!(goal_of(&brain, 0), request);
    assert!(
        matches!(
            status(&p).outcomes.as_slice(),
            [(_, StepOutcome::Done { .. })]
        ),
        "{:?}",
        status(&p)
    );
}

const SELECT_SWATCHES: &str =
    r#"{"note":"Finding it","actions":[{"do":"select","n":1,"text":"Swatches"}],"done":false}"#;

/// A typed request (`wingsuit do`) for a named app, in front or behind another window: what was
/// typed into any field, and the models that heard it.
async fn typed_task_in_fresco(request: &str, in_front: bool) -> (Vec<String>, Arc<FakeLlm>) {
    typed_task_in(request, in_front, studio(), "Caption").await
}

/// The list in a TextEdit document, as live: one text area in focus, holding the list.
const LIST: &str = "Groceries\neggs\nalmond milk\nbread";

fn note() -> WindowSnapshot {
    let mut body = el(1, "AXTextArea", LIST, r(10., 60.));
    body.value = Some(LIST.into());
    body.focused = true;
    WindowSnapshot {
        info: info(STUDIO, "TextEdit", "com.apple.TextEdit", "Untitled", true),
        elements: vec![body],
        t_ns: 1,
    }
}

async fn typed_task_in(
    request: &str,
    in_front: bool,
    window: WindowSnapshot,
    field: &'static str,
) -> (Vec<String>, Arc<FakeLlm>) {
    let brain = Arc::new(FakeLlm::new(
        [SELECT_SWATCHES, DONE, ACHIEVED]
            .iter()
            .map(|s| end_turn(s))
            .collect(),
    ));
    let router = llm_router(brain.clone(), brain.clone(), true);
    let d = Arc::new(FakeDriver::default());
    if in_front {
        d.add_window(window);
    } else {
        d.add_window(mail());
        let mut behind = window;
        behind.info.focused = false;
        d.add_window(behind);
    }
    let p = llm_pilot_harness(
        d,
        // As live: the picker is sure the words go in the field in focus.
        picker(&[rule("", field, "type")]),
        PilotConfig::default(),
        tokio::sync::watch::channel(router).1,
    );
    // As live: the app is open, so its shell shows the task.
    send(&p, PilotEvent::Shell { attached: true }).await;
    type_task(&p, "t1", request, None).await;
    idle(&p).await;
    let typed = p
        .fake
        .calls()
        .into_iter()
        .filter_map(|c| match c {
            wingsuit_hands::fake::DriverCall::TypeText { text, .. } => Some(text),
            _ => None,
        })
        .collect();
    (typed, brain)
}

/// A change typed for a named app behind the window in front (`wingsuit do`): the app's name is
/// never typed as text, and the agent gets the whole request. Live 2026-12-18: "in TextEdit,
/// change milk to oat milk in the list" typed "in TextEdit" into the document over its title
/// (the segmenter's side is pinned in `spans.rs`).
#[tokio::test(start_paused = true)]
async fn a_typed_task_goes_to_the_agent_whole_and_no_clause_is_typed_as_text() {
    let request = "in Fresco, change Swatches to Sunset in the caption";
    let (typed, brain) = typed_task_in_fresco(request, false).await;
    assert!(typed.iter().all(|t| !t.contains("Fresco")), "{typed:?}");
    assert_eq!(goal_of(&brain, 0), request);
}

/// A typed request the rules cannot read is a request, not words to type: the agent takes it
/// whole. Live 2026-12-18: `wingsuit do "in TextEdit, make eggs bold"` typed the whole sentence
/// into the document.
#[tokio::test(start_paused = true)]
async fn a_typed_request_the_rules_cannot_read_is_never_typed_as_text() {
    for (request, in_front) in [
        ("make the caption bold", true),
        ("in Fresco, make Swatches bold", true),
        ("in Fresco, make Swatches bold", false),
    ] {
        let (typed, brain) = typed_task_in_fresco(request, in_front).await;
        assert!(
            typed.iter().all(|t| !t.contains("bold")),
            "{request}: {typed:?}"
        );
        assert_eq!(goal_of(&brain, 0), request, "{request}");
    }
    for in_front in [true, false] {
        let request = "in TextEdit, make eggs bold";
        let (typed, brain) = typed_task_in(request, in_front, note(), LIST).await;
        assert!(
            typed.iter().all(|t| !t.contains("bold")),
            "{in_front}: {typed:?}"
        );
        assert_eq!(goal_of(&brain, 0), request, "{in_front}");
    }
}

/// The grammar the provider compiles has a size limit of its own, which only the API knows:
/// `schema_live` asks it, and is run whenever this schema changes. Live 2026-12-20: 15 kinds of
/// action with `agents` and `show` beside them were refused by every Claude model ("the
/// compiled grammar is too large"), so every cloud turn would have failed. With 11 kinds and
/// plain strings it compiles with room for two more fields. These counts are where it last did.
#[test]
fn the_cloud_schema_stays_the_size_the_api_compiles() {
    fn walk(v: &serde_json::Value, widest: &mut usize) {
        match v {
            serde_json::Value::Object(map) => {
                if let Some(serde_json::Value::Array(any)) = map.get("anyOf") {
                    *widest = (*widest).max(any.len());
                }
                map.values().for_each(|v| walk(v, widest));
            }
            serde_json::Value::Array(items) => items.iter().for_each(|v| walk(v, widest)),
            _ => {}
        }
    }
    let mut widest = 0;
    walk(&wingsuit_pilot::drive::drive_schema(), &mut widest);
    assert!((2..=11).contains(&widest), "{widest}");
    // Nullable parts cost the most: answer, ask, checklist, agents (and its app), show (and
    // its text), and the actions' own union.
    let schema = wingsuit_pilot::drive::drive_schema().to_string();
    assert!(schema.matches("anyOf").count() <= 8, "{schema}");
}
