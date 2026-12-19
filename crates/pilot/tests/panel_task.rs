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
    let (p, brain) = harness(studio(), &[FILES_TURN]);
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
    // Only the task loop's turn that handed the request to the new-file tool.
    only_the_handoff(&brain);
    no_effect(&p);
}

/// The agent decides: a request one of Wingsuit's file tools could take is still the agent's,
/// and a tool runs only when the agent hands it over. Here it asks its own question instead.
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

/// The agent works in the app the request names. It sees the other open apps by
/// name, never their contents, and never an app on the blackout list.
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
    for i in 0..brain.requests().len() {
        let text = input(&brain, i);
        for unrelated in ["Thursday", "1Password", "Dana", "Lunch"] {
            assert!(!text.contains(unrelated), "{text}");
        }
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

/// The only places the agent never starts: a private app or browsing window in
/// front, and words that carry a secret. Nothing is read, and no model hears
/// the request.
#[tokio::test(start_paused = true)]
async fn a_private_window_prompt_or_secret_never_reaches_the_agent() {
    for (request, change) in [
        ("Illuminate this chart", "private"),
        ("Illuminate this chart", "private browser"),
        ("Illuminate this chart with my API key SAMPLE", "none"),
    ] {
        let (p, brain) = harness(target_driver(change), &[ASK]);
        panel(&p, request).await;
        assert!(brain.requests().is_empty(), "{request} {change}");
        assert_eq!(picks(&p.decider), 0);
        assert!(
            !p.fake
                .calls()
                .iter()
                .any(|c| matches!(c, DriverCall::Snapshot { .. })),
            "{change}"
        );
        assert!(
            matches!(
                status(&p).outcomes.as_slice(),
                [(_, StepOutcome::Blocked(_))]
            ),
            "{change}: {:?}",
            status(&p)
        );
        no_effect(&p);
    }
}

/// Words no rule accounts for, an app that is not open, two apps, a hidden or
/// duplicated window, a macOS prompt in front, or no focus at all: the agent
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
        ("Illuminate this chart in Fresco", "duplicate"),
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
            "cli" => type_task(&p, "t1", &format!("type {payload}"), None).await,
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
const MENU_GLOW: &str =
    r#"{"note":"Adding glow","actions":[{"do":"menu","path":["Effects","Glow"]}],"done":false}"#;

fn menu_presses(d: &FakeDriver) -> Vec<Vec<String>> {
    d.calls()
        .into_iter()
        .filter_map(|c| match c {
            DriverCall::PressMenu { path, .. } => Some(path),
            _ => None,
        })
        .collect()
}

/// Fresco with an Effects menu whose Glow item shows a confirmation in the board.
fn studio_with_menus() -> Arc<FakeDriver> {
    let driver = studio();
    driver.set_menus(
        BOARD.pid,
        vec![wingsuit_proto::screen::MenuCommand {
            path: vec!["Effects".into(), "Glow".into()],
            enabled: true,
            shortcut: None,
        }],
    );
    driver.on_menu_press(&["Effects", "Glow"], |_, win| {
        if let Some(s) = win {
            s.elements
                .push(el(1, "AXStaticText", "Glow enabled", r(20., 60.)));
        }
    });
    driver
}

/// An instruction no phrase rule was written for gets the whole loop: the
/// app's menus, its text and every kind of action, not a list of the
/// controls whose labels the user happened to say.
#[tokio::test(start_paused = true)]
async fn an_unfamiliar_task_gets_the_whole_loop_with_menus_and_window_text() {
    let (p, brain) = harness(studio_with_menus(), &[MENU_GLOW, DONE]);
    panel(&p, "Illuminate this chart in Fresco").await;
    assert_eq!(
        menu_presses(&p.fake),
        [vec!["Effects".to_string(), "Glow".to_string()]],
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
    assert!(input(&brain, 0).contains("Effects > Glow"));
    assert_eq!(snapshots_of(&p.fake, VAULT), 0);
}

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

/// Without a model the rules still run what they can read.
#[tokio::test(start_paused = true)]
async fn without_a_model_a_readable_panel_command_still_runs_by_rule() {
    let p = pilot_harness(
        board_in_front(),
        false,
        picker(&[rule("glow", "Glow", "click")]),
        PilotConfig::default(),
        None,
    );
    panel(&p, "click Glow").await;
    assert_eq!(board_clicks(&p.fake), ["m:0"], "{:?}", status(&p));
    assert_eq!(picks(&p.decider), 1);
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

/// Every model input after the turns that drafted and confirmed the first question, as text.
fn later_inputs(brain: &FakeLlm) -> Vec<String> {
    (ASKED.len()..brain.requests().len())
        .map(|i| input(brain, i))
        .collect()
}

/// The agent's own question waits for one reply in the panel. The reply goes
/// on with the same goal, in the window that asked.
#[tokio::test(start_paused = true)]
async fn a_reply_to_the_agents_question_continues_the_same_goal() {
    let (p, brain) = harness(studio(), &[ASK, ASK, GLOW, DONE]);
    let goal = "Illuminate the illustration in Fresco";
    panel(&p, goal).await;
    assert_eq!(models_of(&brain), ASKED);
    assert!(
        matches!(
            status(&p).outcomes.as_slice(),
            [(_, StepOutcome::Question(_))]
        ),
        "{:?}",
        status(&p)
    );
    no_effect(&p);
    panel(&p, "the sales chart").await;
    assert_eq!(clicks(&p.fake), ["m:0"], "{:?}", status(&p));
    let seen = input(&brain, ASKED.len());
    for part in [goal, "Which chart?", "the sales chart"] {
        assert!(seen.contains(part), "{part}: {seen}");
    }
    assert_eq!(snapshots_of(&p.fake, MAIL), 0);
    assert_eq!(snapshots_of(&p.fake, VAULT), 0);
    assert!(typed(&p.fake).is_empty());
}

/// A question the user closed, stopped, outlived or moved past is over. Words
/// sent after it, or typed before it appeared, are a request of their own and
/// never continue the old goal.
#[tokio::test(start_paused = true)]
async fn the_panel_forgets_old_questions_and_question_replies_cannot_be_commands() {
    for change in [
        "dismiss",
        "lost shell",
        "stop",
        "expiry",
        "before ask",
        "new request",
        "blocked",
        "command",
    ] {
        let driver = studio();
        let (p, brain) = harness(driver.clone(), &ASKS);
        let before = now_ns();
        panel(&p, "Illuminate the illustration using Glow in Fresco").await;
        assert_eq!(models_of(&brain), ASKED, "{change}");
        let mut answer = "the sales chart";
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
            "expiry" => tokio::time::advance(std::time::Duration::from_secs(46)).await,
            "lost shell" => {
                send(&p, PilotEvent::Shell { attached: false }).await;
                send(&p, PilotEvent::Shell { attached: true }).await;
            }
            "new request" => panel(&p, "Summarize this email in Mail").await,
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
        for seen in later_inputs(&brain) {
            assert!(!seen.contains("You asked"), "{change}: {seen}");
        }
        assert!(clicks(&p.fake).is_empty(), "{change}");
        assert_eq!(snapshots_of(&p.fake, VAULT), 0, "{change}");
        if change == "command" {
            assert_eq!(typed(&p.fake), [(token_of("Body"), "welcome".into())]);
        } else {
            no_effect(&p);
        }
    }
}

/// A reply belongs to the exact window that asked. When that window now shows
/// another document, belongs to another app or is gone, the old goal does not
/// go on there.
#[tokio::test(start_paused = true)]
async fn a_reply_does_not_follow_a_recycled_window_or_another_task() {
    for change in [
        "different document",
        "different app",
        "different id",
        "hidden",
        "dismiss",
        "new task",
    ] {
        let driver = studio();
        let (p, brain) = harness(driver.clone(), &[ASK, ASK, ASK]);
        let original = "Illuminate the illustration in Fresco";
        panel(&p, original).await;
        assert_eq!(models_of(&brain), ASKED);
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
        } else {
            panel(&p, "Glow").await;
        }
        for seen in later_inputs(&brain) {
            assert!(
                !seen.contains("You asked") && !seen.contains(original),
                "{change}: {seen}"
            );
        }
        assert_eq!(snapshots_of(&driver, BOARD), before, "{change}");
        no_effect(&p);
    }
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
