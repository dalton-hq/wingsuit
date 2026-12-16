//! Teach mode: a how-to question is shown, never acted on, until the user says "just do it".
//!
//! Every test runs on paused tokio time and touches no real app, mic or network.

mod common;

use std::collections::BTreeMap;
use std::sync::Arc;

use common::*;
use serde_json::json;
use wingsuit_decide::{
    Answer, DecideError, FakeDecider, Question, SystemOneRequest, SystemOneResponse,
};
use wingsuit_eyes::candidates;
use wingsuit_hands::fake::{DriverCall, FakeDriver};
use wingsuit_llm::fake::FakeLlm;
use wingsuit_llm::router::LlmRole;
use wingsuit_pilot::agent::AgentInput;
use wingsuit_pilot::config::PilotConfig;
use wingsuit_pilot::copy;
use wingsuit_pilot::events::PilotEvent;
use wingsuit_pilot::step::StepOutcome;
use wingsuit_pilot::teach::{self, TeachOutcome, TeachStep};
use wingsuit_proto::clock::now_ns;
use wingsuit_proto::messages::{ActivityKind, BarKind, CoreMsg, Mark, StepStatus};
use wingsuit_proto::screen::{Rect, WindowSnapshot};

// ---------------------------------------------------------------- fixtures

fn step(n: u32, label: &str) -> TeachStep {
    TeachStep {
        n,
        note: format!("Click {label}"),
        label: label.into(),
    }
}

/// The driver calls that change something: teach mode must never make one.
fn actions(d: &FakeDriver) -> Vec<DriverCall> {
    d.calls()
        .into_iter()
        .filter(|c| {
            matches!(
                c,
                DriverCall::Click { .. }
                    | DriverCall::ClickPoint { .. }
                    | DriverCall::TypeText { .. }
                    | DriverCall::PressKeys { .. }
                    | DriverCall::Scroll { .. }
                    | DriverCall::SetValue { .. }
                    | DriverCall::OpenApp { .. }
            )
        })
        .collect()
}

fn circles(ui: &OrderUi) -> Vec<Rect> {
    ui.rec
        .marks()
        .into_iter()
        .filter_map(|m| match m {
            Mark::Circle { rect } => Some(rect),
            _ => None,
        })
        .collect()
}

fn notes(ui: &OrderUi) -> Vec<String> {
    ui.rec
        .marks()
        .into_iter()
        .filter_map(|m| match m {
            Mark::Note { text, .. } => Some(text),
            _ => None,
        })
        .collect()
}

fn highlights(ui: &OrderUi) -> Vec<Option<String>> {
    ui.rec
        .marks()
        .into_iter()
        .filter_map(|m| match m {
            Mark::Highlight { caption, .. } => Some(caption),
            _ => None,
        })
        .collect()
}

/// The ids of every mark drawn, and of every mark cleared one by one.
fn drawn_and_cleared(ui: &OrderUi) -> (Vec<u64>, Vec<u64>) {
    let mut drawn = Vec::new();
    let mut cleared = Vec::new();
    for m in ui.rec.msgs() {
        match m {
            CoreMsg::OverlayDraw { id, .. } => drawn.push(id),
            CoreMsg::OverlayClear { id: Some(id) } => cleared.push(id),
            _ => {}
        }
    }
    (drawn, cleared)
}

fn center(label: &str) -> (f64, f64) {
    frame_of(label).center()
}

fn spawn_run(s: &S, steps: Vec<TeachStep>) -> tokio::task::JoinHandle<TeachOutcome> {
    let ctx = s.ctx.clone();
    tokio::spawn(async move { teach::run(&ctx, &mail_win(), &steps).await })
}

// ---------------------------------------------------------------- a picker that hears a question

fn choice(criteria: &wingsuit_decide::wire::Criteria, best: &str, p: f32) -> Answer {
    let rest = if criteria.len() > 1 {
        (1.0 - p) / (criteria.len() - 1) as f32
    } else {
        0.0
    };
    Answer::Choice {
        best: best.to_string(),
        probs: criteria
            .keys()
            .map(|k| (k.clone(), if k == best { p } else { rest.min(p - 0.01) }))
            .collect(),
    }
}

/// Hears "how …" as a question (at `conf`) and anything else as a command. Picks the element
/// whose label the user's words name.
fn asker(conf: f32) -> FakeDecider {
    FakeDecider::new(move |req: &SystemOneRequest| {
        let state = req.state.to_lowercase();
        let question = state.contains("\"how ")
            || state.contains("\"where ")
            || state.contains("\"show me how");
        let mut answers = BTreeMap::new();
        for (id, q) in &req.questions {
            let a = match (id.as_str(), q) {
                ("element", Question::Choice { criteria, .. }) => {
                    let best = criteria
                        .iter()
                        .find(|(_, line)| {
                            ["reply", "flag", "save", "send", "body"].iter().any(|w| {
                                state.contains(w)
                                    && line.to_lowercase().contains(&format!("\"{w}\""))
                            })
                        })
                        .map(|(k, _)| k.clone())
                        .unwrap_or_else(|| criteria.keys().next().unwrap().clone());
                    choice(criteria, &best, 0.9)
                }
                ("action", Question::Choice { criteria, .. }) => {
                    let action = if state.contains("scroll") {
                        "scroll"
                    } else {
                        "click"
                    };
                    choice(criteria, action, 0.95)
                }
                ("kind", Question::Choice { criteria, .. }) => {
                    if question {
                        choice(criteria, "question", conf)
                    } else {
                        choice(criteria, "command", 0.9)
                    }
                }
                (_, Question::Choice { criteria, .. }) => {
                    choice(criteria, &criteria.keys().next().unwrap().clone(), 0.9)
                }
                ("for_me", Question::Noul { .. }) => Answer::Noul { yes: 0.9 },
                (_, Question::Noul { .. }) => Answer::Noul { yes: 0.1 },
                (_, Question::Score { criteria, .. }) => Answer::Score {
                    best: 1,
                    probs: (0..criteria.len())
                        .map(|i| if i == 1 { 0.8 } else { 0.05 })
                        .collect(),
                },
            };
            answers.insert(id.clone(), a);
        }
        Ok::<_, DecideError>(SystemOneResponse {
            answers,
            server_ms: None,
        })
    })
}

async fn click_at(p: &P, (x, y): (f64, f64)) {
    send(
        p,
        PilotEvent::Activity {
            win: MAIL,
            kind: ActivityKind::MouseDown,
            x,
            y,
            t_ns: now_ns(),
        },
    )
    .await;
}

// ---------------------------------------------------------------- detection and planning

#[test]
fn how_to_detection() {
    for yes in [
        "how do I add a mask?",
        "How to export a PDF",
        "how can i reply to Dana",
        "Where is the Save button?",
        "where do I set the margins",
        "show me how to flag this",
        "  How do I reply",
    ] {
        assert!(teach::is_how_to(yes), "{yes}");
    }
    for no in [
        "reply to Dana",
        "click save",
        "however you like",
        "show me the totals",
        "somewhere is fine",
        "how",
        "",
    ] {
        assert!(!teach::is_how_to(no), "{no}");
    }
}

#[tokio::test(start_paused = true)]
async fn no_llm_single_step_from_top_candidate() {
    let snap = mail();
    let list = candidates::build(&snap, "how do i reply", None, 40);
    let top = list.items[0].clone();
    let top_label = snap
        .elements
        .iter()
        .find(|e| e.idx == top.element_idx)
        .unwrap()
        .label
        .clone();
    assert_eq!(top_label, "Reply", "the words rank Reply first");
    let steps = teach::plan_steps(None, "how do i reply", &list).await;
    assert_eq!(
        steps,
        vec![TeachStep {
            n: top.n,
            note: "Click Reply".into(),
            label: "Reply".into(),
        }]
    );
}

#[tokio::test(start_paused = true)]
async fn plan_steps_use_the_plan_role_and_keep_five_at_most() {
    let snap = mail();
    let list = candidates::build(&snap, "how do i save and send", None, 40);
    let n_of = |label: &str| {
        let idx = snap.elements.iter().find(|e| e.label == label).unwrap().idx;
        list.items.iter().find(|c| c.element_idx == idx).unwrap().n
    };
    let (save, send) = (n_of("Save"), n_of("Send"));
    let answer = json!({"steps": [
        {"n": save, "note": "Click Save first"},
        {"n": send, "note": "Then click Send"},
        {"n": 0, "note": "Click Export"},
        {"n": save, "note": "4"},
        {"n": save, "note": "5"},
        {"n": save, "note": "6"},
    ]});
    let local = Arc::new(FakeLlm::new(vec![end_turn(&answer.to_string())]));
    let cloud = Arc::new(FakeLlm::new(vec![]));
    // No consent: the local plan model answers, nothing goes to the cloud.
    let router = llm_router(cloud.clone(), local.clone(), false);
    let steps = teach::plan_steps(Some(&router), "how do i save and send", &list).await;
    assert_eq!(steps.len(), 5, "at most five steps: {steps:?}");
    assert_eq!(
        steps[0],
        TeachStep {
            n: save,
            note: "Click Save first".into(),
            label: "Save".into()
        }
    );
    assert_eq!(steps[1].label, "Send");
    // A step whose element is not on screen yet is named by its note.
    assert_eq!(
        steps[2],
        TeachStep {
            n: 0,
            note: "Click Export".into(),
            label: "Export".into()
        }
    );
    assert!(cloud.requests().is_empty());
    let reqs = local.requests();
    assert_eq!(reqs.len(), 1);
    let (_, plan_model) = router.pick(LlmRole::Plan);
    assert_eq!(reqs[0].0, plan_model, "the Plan role's model");
    let schema = reqs[0].1.json_schema.clone().expect("a schema");
    assert_eq!(schema["required"], json!(["steps"]));
    assert_eq!(
        schema["properties"]["steps"]["items"]["required"],
        json!(["n", "note"])
    );

    // A failed call falls back to the top candidate.
    let local = Arc::new(FakeLlm::new(vec![]));
    let router = llm_router(Arc::new(FakeLlm::new(vec![])), local, false);
    let steps = teach::plan_steps(Some(&router), "how do i reply", &list).await;
    assert_eq!(steps.len(), 1);
}

// ---------------------------------------------------------------- run

#[tokio::test(start_paused = true)]
async fn teach_draws_steps_circle_note() {
    let s = step_harness(mail_driver(), false, picker(&[]), PilotConfig::default());
    let run = spawn_run(&s, vec![step(1, "Reply"), step(2, "Flag")]);
    until(|| !circles(&s.ui).is_empty()).await;

    let marks = s.ui.rec.marks();
    let steps = marks
        .iter()
        .find_map(|m| match m {
            Mark::Steps { steps } => Some(steps.clone()),
            _ => None,
        })
        .expect("a Steps mark");
    let labels: Vec<(u32, String)> = steps.iter().map(|s| (s.n, s.label.clone())).collect();
    assert_eq!(labels, vec![(1, "Reply".into()), (2, "Flag".into())]);
    assert_eq!(circles(&s.ui), vec![frame_of("Reply")]);
    assert_eq!(notes(&s.ui), vec!["Click Reply".to_string()]);
    // The bar says what to do, and waits for the user.
    let bar = s.ui.rec.bars().last().cloned().expect("a bar");
    assert_eq!(bar.kind, BarKind::Waiting);
    assert_eq!(bar.text, "Click Reply");
    // Shown, never done.
    assert!(actions(&s.fake).is_empty(), "{:?}", actions(&s.fake));
    // None of the teach marks takes clicks: the user's own click reaches the app.
    for m in s.ui.rec.marks() {
        assert!(
            !matches!(
                m,
                Mark::Badges { .. } | Mark::Confirm { .. } | Mark::Stuck { .. }
            ),
            "{m:?}"
        );
    }
    s.ctx.cancel.cancel();
    assert_eq!(run.await.unwrap(), TeachOutcome::Cancelled);
}

#[tokio::test(start_paused = true)]
async fn advances_on_user_click_inside_target() {
    let s = step_harness(mail_driver(), false, picker(&[]), PilotConfig::default());
    let run = spawn_run(&s, vec![step(1, "Reply"), step(2, "Flag")]);
    until(|| circles(&s.ui).len() == 1).await;
    let looks = snapshots_of(&s.fake, MAIL);

    let (x, y) = center("Reply");
    s.tx.send(AgentInput::ShowMe { x, y }).await.unwrap();
    until(|| circles(&s.ui).len() == 2).await;
    assert_eq!(circles(&s.ui)[1], frame_of("Flag"));
    assert_eq!(notes(&s.ui).last().unwrap(), "Click Flag");
    // The UI changes after a click: it looked again before drawing the next step.
    assert!(snapshots_of(&s.fake, MAIL) > looks);

    let (x, y) = center("Flag");
    s.tx.send(AgentInput::ShowMe { x, y }).await.unwrap();
    assert_eq!(run.await.unwrap(), TeachOutcome::Finished);
    assert_eq!(highlights(&s.ui), vec![Some("Done".to_string())]);
    assert!(actions(&s.fake).is_empty());
    // Every step mark came down; only the Done highlight may stay up (it fades).
    let (drawn, cleared) = drawn_and_cleared(&s.ui);
    let done_id =
        s.ui.rec
            .msgs()
            .into_iter()
            .find_map(|m| match m {
                CoreMsg::OverlayDraw {
                    id,
                    mark: Mark::Highlight { .. },
                    ttl_ms,
                } => {
                    assert!(ttl_ms.is_some(), "the Done highlight fades");
                    Some(id)
                }
                _ => None,
            })
            .unwrap();
    for id in drawn {
        assert!(id == done_id || cleared.contains(&id), "mark {id} left up");
    }
}

#[tokio::test(start_paused = true)]
async fn click_outside_target_does_not_advance() {
    let s = step_harness(mail_driver(), false, picker(&[]), PilotConfig::default());
    let run = spawn_run(&s, vec![step(1, "Reply"), step(2, "Flag")]);
    until(|| circles(&s.ui).len() == 1).await;

    // On Flag, not Reply.
    let (x, y) = center("Flag");
    s.tx.send(AgentInput::ShowMe { x, y }).await.unwrap();
    tokio::time::sleep(ms(5000)).await;
    assert_eq!(circles(&s.ui), vec![frame_of("Reply")]);
    assert!(highlights(&s.ui).is_empty());
    assert!(!run.is_finished());

    s.ctx.cancel.cancel();
    assert_eq!(run.await.unwrap(), TeachOutcome::Cancelled);
}

#[tokio::test(start_paused = true)]
async fn stop_clears_every_teach_mark() {
    let s = step_harness(mail_driver(), false, picker(&[]), PilotConfig::default());
    let run = spawn_run(&s, vec![step(1, "Reply"), step(2, "Flag")]);
    until(|| circles(&s.ui).len() == 1).await;
    s.ctx.cancel.cancel();
    assert_eq!(run.await.unwrap(), TeachOutcome::Cancelled);
    let (drawn, cleared) = drawn_and_cleared(&s.ui);
    assert!(!drawn.is_empty());
    for id in drawn {
        assert!(cleared.contains(&id), "mark {id} left up after Stop");
    }
    assert!(highlights(&s.ui).is_empty());
}

#[tokio::test(start_paused = true)]
async fn missing_next_step_says_look_for_it() {
    let s = step_harness(mail_driver(), false, picker(&[]), PilotConfig::default());
    let run = spawn_run(&s, vec![step(1, "Reply"), step(0, "Export")]);
    until(|| circles(&s.ui).len() == 1).await;
    let (x, y) = center("Reply");
    s.tx.send(AgentInput::ShowMe { x, y }).await.unwrap();

    // Export never shows up: after 3 s its note goes up with no circle.
    tokio::time::sleep(ms(2900)).await;
    assert!(!notes(&s.ui).contains(&"Look for Export".to_string()));
    until(|| notes(&s.ui).contains(&"Look for Export".to_string())).await;
    assert_eq!(circles(&s.ui).len(), 1, "no circle without the element");

    // Once it appears, it is circled.
    let mut snap: WindowSnapshot = s.fake.snapshot_of(MAIL).unwrap();
    snap.elements
        .push(el(9, "AXMenuItem", "Export", r(500.0, 300.0)));
    s.fake.add_window(snap);
    until(|| circles(&s.ui).len() == 2).await;
    assert_eq!(circles(&s.ui)[1], r(500.0, 300.0));
    s.tx.send(AgentInput::ShowMe { x: 510.0, y: 310.0 })
        .await
        .unwrap();
    assert_eq!(run.await.unwrap(), TeachOutcome::Finished);
    assert!(actions(&s.fake).is_empty());
}

#[tokio::test(start_paused = true)]
async fn just_do_it_returns_the_step_it_reached() {
    let s = step_harness(mail_driver(), false, picker(&[]), PilotConfig::default());
    let run = spawn_run(&s, vec![step(1, "Reply"), step(2, "Flag")]);
    until(|| circles(&s.ui).len() == 1).await;
    let (x, y) = center("Reply");
    s.tx.send(AgentInput::ShowMe { x, y }).await.unwrap();
    until(|| circles(&s.ui).len() == 2).await;
    s.tx.send(AgentInput::JustDoIt).await.unwrap();
    assert_eq!(run.await.unwrap(), TeachOutcome::JustDoIt(1));
    // Teach mode itself never acts; its marks come down for the acting to show its own.
    assert!(actions(&s.fake).is_empty());
    let (drawn, cleared) = drawn_and_cleared(&s.ui);
    for id in drawn {
        assert!(cleared.contains(&id), "mark {id} left up");
    }
}

// ---------------------------------------------------------------- the pilot

fn teach_pilot(conf: f32) -> P {
    let fake = mail_driver();
    pilot_harness(fake, false, asker(conf), PilotConfig::default(), None)
}

#[tokio::test(start_paused = true)]
async fn pilot_routes_a_how_to_question_to_teach_mode() {
    let p = teach_pilot(0.9);
    type_in(&p, "how do I reply?").await;
    until(|| !circles(&p.ui).is_empty()).await;
    assert_eq!(circles(&p.ui), vec![frame_of("Reply")]);
    assert_eq!(notes(&p.ui), vec!["Click Reply".to_string()]);

    // The user's own click on Reply finishes the lesson.
    click_at(&p, center("Reply")).await;
    idle(&p).await;
    assert_eq!(highlights(&p.ui), vec![Some("Done".to_string())]);
    assert!(actions(&p.fake).is_empty(), "{:?}", actions(&p.fake));
}

#[tokio::test(start_paused = true)]
async fn just_do_it_acts_on_remaining() {
    let p = teach_pilot(0.9);
    type_in(&p, "how do I reply?").await;
    until(|| !circles(&p.ui).is_empty()).await;
    assert!(actions(&p.fake).is_empty());

    type_in(&p, "just do it").await;
    idle(&p).await;
    // The remaining step ran through run_step: the cursor first, then the click.
    assert_eq!(clicks(&p.fake), vec![token_of("Reply")]);
    let cursor_at = p.ui.actions_at_cursor.lock().unwrap().clone();
    assert_eq!(
        cursor_at.first(),
        Some(&0),
        "the cursor showed before the click"
    );
    // "just do it" was never itself run as a command.
    let asked: Vec<String> = p
        .decider
        .requests()
        .iter()
        .filter(|r| r.questions.contains_key("element"))
        .map(|r| r.state.clone())
        .collect();
    assert!(asked.iter().all(|s| !s.contains("just do it")), "{asked:?}");
}

#[tokio::test(start_paused = true)]
async fn an_unsure_question_runs_as_a_command() {
    // Below 0.6 the pilot does not teach: it acts, as before.
    let p = teach_pilot(0.5);
    type_in(&p, "how do I reply?").await;
    idle(&p).await;
    assert!(circles(&p.ui).is_empty());
    assert_eq!(clicks(&p.fake), vec![token_of("Reply")]);
}

#[tokio::test(start_paused = true)]
async fn teach_never_looks_at_a_blackout_app() {
    let fake = Arc::new(FakeDriver::default());
    let mut v = vault();
    v.info.focused = true;
    fake.add_window(v);
    let p = pilot_harness(fake, false, asker(0.9), PilotConfig::default(), None);
    type_in(&p, "how do I copy the password?").await;
    idle(&p).await;
    assert_eq!(snapshots_of(&p.fake, VAULT), 0);
    assert!(captures(&p.fake) == 0);
    assert!(circles(&p.ui).is_empty());
    let text = copy::cant_look("1Password");
    assert_eq!(
        text,
        "I can't look at 1Password. It's on your Never look at list."
    );
    assert!(
        p.ui.rec.bars().iter().any(|b| b.text == text),
        "{:?}",
        p.ui.rec.bars()
    );
}

#[tokio::test(start_paused = true)]
async fn stop_ends_teach_mode() {
    let p = teach_pilot(0.9);
    type_in(&p, "how do I reply?").await;
    until(|| !circles(&p.ui).is_empty()).await;
    send(
        &p,
        PilotEvent::Hotkey {
            action: wingsuit_proto::messages::HotkeyAction::EscEsc,
            t_ns: now_ns(),
        },
    )
    .await;
    idle(&p).await;
    // Every teach mark came down, and the lesson's line is no longer at work.
    let (drawn, cleared) = drawn_and_cleared(&p.ui);
    assert!(!drawn.is_empty());
    for id in drawn {
        assert!(cleared.contains(&id), "mark {id} left up after Stop");
    }
    let lines: Vec<StepStatus> = status(&p)
        .agents
        .iter()
        .flat_map(|a| a.steps.iter().map(|l| l.status))
        .collect();
    assert!(!lines.is_empty());
    assert!(lines.iter().all(|s| *s != StepStatus::Active), "{lines:?}");
    // A click after the stop does nothing.
    click_at(&p, center("Reply")).await;
    idle(&p).await;
    assert!(highlights(&p.ui).is_empty());
    assert!(actions(&p.fake).is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_spoken_how_to_never_fires_mid_sentence() {
    let p = teach_pilot(0.9);
    // "show me how …" starts with a command verb, and a scroll is safe: stable partials would
    // fire it mid-sentence, but a how-to question never fires.
    for _ in 0..3 {
        send(
            &p,
            PilotEvent::Partial {
                utterance: 1,
                text: "show me how to scroll the body".into(),
                t_ns: now_ns(),
            },
        )
        .await;
        tokio::task::yield_now().await;
    }
    tokio::time::sleep(ms(500)).await;
    assert!(actions(&p.fake).is_empty(), "{:?}", actions(&p.fake));
    say(&p, 1, "show me how to scroll the body").await;
    until(|| !circles(&p.ui).is_empty()).await;
    assert!(actions(&p.fake).is_empty());
    // "just do it", said, acts.
    say(&p, 2, "just do it").await;
    idle(&p).await;
    assert!(!actions(&p.fake).is_empty());
}

// ---------------------------------------------------------------- which window a lesson is in

/// The marks a lesson draws.
fn lesson_marks(ui: &OrderUi) -> Vec<Mark> {
    ui.rec
        .marks()
        .into_iter()
        .filter(|m| {
            matches!(
                m,
                Mark::Steps { .. }
                    | Mark::Circle { .. }
                    | Mark::Note { .. }
                    | Mark::Highlight { .. }
            )
        })
        .collect()
}

const NUMBERS: wingsuit_proto::screen::WindowRef = wingsuit_proto::screen::WindowRef {
    pid: 5,
    window_id: 50,
};

/// Review 37 Important 1: Numbers runs with no window on screen and Mail is in front. A lesson
/// about Numbers is never drawn over Mail, and "just do it" acts nowhere.
#[tokio::test(start_paused = true)]
async fn a_lesson_about_a_windowless_app_never_opens_over_another() {
    let fake = mail_driver();
    let mut hidden = WindowSnapshot {
        info: info(NUMBERS, "Numbers", "com.apple.iWork.Numbers", "Q4", false),
        elements: vec![el(0, "AXButton", "Export", r(10.0, 10.0))],
        t_ns: 1,
    };
    hidden.info.on_screen = false;
    fake.add_window(hidden);
    let p = pilot_harness(fake, false, asker(0.9), PilotConfig::default(), None);
    type_in(&p, "how do I export in Numbers?").await;
    idle(&p).await;
    assert!(lesson_marks(&p.ui).is_empty(), "{:?}", lesson_marks(&p.ui));
    assert_eq!(snapshots_of(&p.fake, MAIL), 0, "Mail was never looked at");
    let text = copy::no_window("Numbers");
    assert_eq!(text, "I can't find a Numbers window.");
    let last = p.ui.rec.bars().last().cloned().unwrap();
    assert_eq!(
        (last.kind, last.text.as_str()),
        (BarKind::Waiting, text.as_str())
    );

    type_in(&p, "just do it").await;
    idle(&p).await;
    assert!(actions(&p.fake).is_empty(), "{:?}", actions(&p.fake));
    assert!(lesson_marks(&p.ui).is_empty());
}

/// A command about the same windowless app says the same thing.
#[tokio::test(start_paused = true)]
async fn a_command_about_a_windowless_app_says_it_cannot_find_it() {
    let fake = mail_driver();
    let mut hidden = WindowSnapshot {
        info: info(NUMBERS, "Numbers", "com.apple.iWork.Numbers", "Q4", false),
        elements: vec![el(0, "AXButton", "Export", r(10.0, 10.0))],
        t_ns: 1,
    };
    hidden.info.on_screen = false;
    fake.add_window(hidden);
    let p = pilot_harness(fake, false, asker(0.9), PilotConfig::default(), None);
    type_in(&p, "click export in Numbers").await;
    idle(&p).await;
    assert!(actions(&p.fake).is_empty());
    let last = p.ui.rec.bars().last().cloned().unwrap();
    assert_eq!(last.text, copy::no_window("Numbers"));
}

/// Mail in front; Numbers is installed but not running (no window of it is listed at all).
fn numbers_not_running() -> P {
    let fake = mail_driver();
    fake.set_apps(vec!["Mail".into(), "Numbers".into(), "Safari".into()]);
    pilot_harness(fake, false, asker(0.9), PilotConfig::default(), None)
}

/// Out of scope 1 of the 37-38 re-review: a command about an app that is not running never
/// acts on another app's window (not the focused one, not a quick window). Final review I7: it
/// opens the app first, in the background as "open X" does, and works in its window.
#[tokio::test(start_paused = true)]
async fn a_command_about_an_app_not_running_opens_it_first() {
    let p = numbers_not_running();
    type_in(&p, "click export in Numbers").await;
    idle(&p).await;
    assert_eq!(opens(&p.fake), vec!["Numbers".to_string()]);
    let in_mail: Vec<DriverCall> = actions(&p.fake)
        .into_iter()
        .filter(|c| !matches!(c, DriverCall::OpenApp { .. }))
        .collect();
    assert!(in_mail.is_empty(), "{in_mail:?}");
    assert_eq!(snapshots_of(&p.fake, MAIL), 0, "Mail was never looked at");
    let out = status(&p).outcomes;
    assert_eq!(out[0].0, "open Numbers", "{out:?}");
    assert!(
        matches!(&out[0].1, StepOutcome::Done { label, .. } if label == "Numbers"),
        "{out:?}"
    );
    assert_eq!(out[1].0, "click export in Numbers", "{out:?}");
    let not_open = copy::not_open("Numbers");
    assert!(!p.ui.rec.bars().iter().any(|b| b.text == not_open));
}

/// The same for a lesson: nothing is planned or drawn over Mail, and "just do it" acts
/// nowhere.
#[tokio::test(start_paused = true)]
async fn a_lesson_about_an_app_not_running_says_it_is_not_open() {
    let p = numbers_not_running();
    type_in(&p, "how do I export in Numbers?").await;
    idle(&p).await;
    assert!(lesson_marks(&p.ui).is_empty(), "{:?}", lesson_marks(&p.ui));
    assert_eq!(snapshots_of(&p.fake, MAIL), 0, "Mail was never looked at");
    let last = p.ui.rec.bars().last().cloned().unwrap();
    assert_eq!(last.text, copy::not_open("Numbers"));
    type_in(&p, "just do it").await;
    idle(&p).await;
    assert!(actions(&p.fake).is_empty(), "{:?}", actions(&p.fake));
    assert!(lesson_marks(&p.ui).is_empty());
}

/// T37-38 fix-2 re-review Important: a command that starts with "open" but opens something
/// inside the app ("open the File menu in Numbers") is no "open Numbers": with Numbers not
/// running it never acts in Mail. Final review I7: Numbers is opened in the background first,
/// and the step works in its window.
#[tokio::test(start_paused = true)]
async fn opening_a_menu_in_an_app_not_running_opens_the_app_first() {
    let p = numbers_not_running();
    type_in(&p, "open the File menu in Numbers").await;
    idle(&p).await;
    let opened = opens(&p.fake);
    assert!(
        !opened.is_empty() && opened.iter().all(|a| a == "Numbers"),
        "{opened:?}"
    );
    let in_mail: Vec<DriverCall> = actions(&p.fake)
        .into_iter()
        .filter(|c| !matches!(c, DriverCall::OpenApp { .. }))
        .collect();
    assert!(in_mail.is_empty(), "{in_mail:?}");
    assert_eq!(snapshots_of(&p.fake, MAIL), 0, "Mail was never looked at");
    let not_open = copy::not_open("Numbers");
    assert!(!p.ui.rec.bars().iter().any(|b| b.text == not_open));
}

/// The same with Numbers running but no window of it on screen: never the focused window.
#[tokio::test(start_paused = true)]
async fn opening_a_menu_in_an_app_with_no_window_never_uses_another() {
    let fake = mail_driver();
    let mut hidden = WindowSnapshot {
        info: info(NUMBERS, "Numbers", "com.apple.iWork.Numbers", "Q4", false),
        elements: vec![el(0, "AXMenuBarItem", "File", r(10.0, 10.0))],
        t_ns: 1,
    };
    hidden.info.on_screen = false;
    fake.add_window(hidden);
    let p = pilot_harness(fake, false, asker(0.9), PilotConfig::default(), None);
    type_in(&p, "open the File menu in Numbers").await;
    idle(&p).await;
    assert!(actions(&p.fake).is_empty(), "{:?}", actions(&p.fake));
    let last = p.ui.rec.bars().last().cloned().unwrap();
    assert_eq!(last.text, copy::no_window("Numbers"));
}

/// "open Numbers" itself still opens it; a place in the window ("in the toolbar") is no app
/// and still works in the window in front.
#[tokio::test(start_paused = true)]
async fn open_and_in_window_places_still_work_with_the_app_list() {
    let p = numbers_not_running();
    type_in(&p, "open Numbers").await;
    idle(&p).await;
    assert!(
        p.fake
            .calls()
            .iter()
            .any(|c| matches!(c, DriverCall::OpenApp { app, .. } if app == "Numbers")),
        "{:?}",
        p.fake.calls()
    );
    let p = numbers_not_running();
    type_in(&p, "click reply in the toolbar").await;
    idle(&p).await;
    assert_eq!(clicks(&p.fake), vec![token_of("Reply")]);
}

/// An unnamed lesson with no usable window asks which window. (QA 2026-12-16: with no window
/// focused, the frontmost usable one is used, so the only window here is a macOS prompt, the
/// user's to answer.)
#[tokio::test(start_paused = true)]
async fn an_unnamed_lesson_with_no_window_in_front_asks_which() {
    let fake = Arc::new(FakeDriver::default());
    let mut m = mail();
    m.info.focused = false;
    m.info.app_name = "UserNotificationCenter".into();
    fake.add_window(m);
    let p = pilot_harness(fake, false, asker(0.9), PilotConfig::default(), None);
    type_in(&p, "how do I reply?").await;
    idle(&p).await;
    assert!(lesson_marks(&p.ui).is_empty());
    assert_eq!(snapshots_of(&p.fake, MAIL), 0);
    let last = p.ui.rec.bars().last().cloned().unwrap();
    assert_eq!(last.text, copy::WHICH_WINDOW);
}

// ---------------------------------------------------------------- review 37 minors

/// Every Note drawn: where, and what it says.
fn note_marks(ui: &OrderUi) -> Vec<(Rect, String)> {
    ui.rec
        .marks()
        .into_iter()
        .filter_map(|m| match m {
            Mark::Note { anchor, text } => Some((anchor, text)),
            _ => None,
        })
        .collect()
}

/// Minor 1: a step whose element is not on screen shows its own note at once, anchored to the
/// window: at the start, and after the user's click.
#[tokio::test(start_paused = true)]
async fn a_missing_target_shows_its_own_note_at_once() {
    let s = step_harness(mail_driver(), false, picker(&[]), PilotConfig::default());
    let run = spawn_run(&s, vec![step(0, "Export"), step(2, "Flag")]);
    tokio::time::sleep(ms(10)).await;
    assert_eq!(
        note_marks(&s.ui),
        vec![(mail_win().frame, "Click Export".to_string())]
    );
    assert!(circles(&s.ui).is_empty());
    assert_eq!(s.ui.rec.bars().last().unwrap().text, "Click Export");
    s.ctx.cancel.cancel();
    assert_eq!(run.await.unwrap(), TeachOutcome::Cancelled);

    let s = step_harness(mail_driver(), false, picker(&[]), PilotConfig::default());
    let run = spawn_run(&s, vec![step(1, "Reply"), step(0, "Export")]);
    until(|| circles(&s.ui).len() == 1).await;
    let (x, y) = center("Reply");
    s.tx.send(AgentInput::ShowMe { x, y }).await.unwrap();
    tokio::time::sleep(ms(10)).await;
    assert_eq!(
        note_marks(&s.ui).last().cloned(),
        Some((mail_win().frame, "Click Export".to_string())),
        "step 2's own note, not step 1's"
    );
    assert_eq!(s.ui.rec.bars().last().unwrap().text, "Click Export");
    s.ctx.cancel.cancel();
    assert_eq!(run.await.unwrap(), TeachOutcome::Cancelled);
}

/// Minor 2: a new request from the user ends the lesson (its marks come down) and runs.
#[tokio::test(start_paused = true)]
async fn a_new_request_ends_the_lesson() {
    let p = teach_pilot(0.9);
    type_in(&p, "how do I reply?").await;
    until(|| !circles(&p.ui).is_empty()).await;
    type_in(&p, "click flag").await;
    idle(&p).await;
    assert_eq!(clicks(&p.fake), vec![token_of("Flag")]);
    let lesson: Vec<u64> =
        p.ui.rec
            .msgs()
            .into_iter()
            .filter_map(|m| match m {
                CoreMsg::OverlayDraw {
                    id,
                    mark: Mark::Steps { .. } | Mark::Circle { .. } | Mark::Note { .. },
                    ..
                } => Some(id),
                _ => None,
            })
            .collect();
    let (_, cleared) = drawn_and_cleared(&p.ui);
    assert!(!lesson.is_empty());
    for id in lesson {
        assert!(cleared.contains(&id), "lesson mark {id} left up");
    }
    assert!(highlights(&p.ui).is_empty(), "the lesson did not finish");
}

/// Minor 2: an agent's task does not end the lesson; it queues behind it as before.
#[tokio::test(start_paused = true)]
async fn an_agent_task_queues_behind_the_lesson() {
    let p = teach_pilot(0.9);
    send(&p, PilotEvent::Shell { attached: true }).await;
    type_in(&p, "how do I reply?").await;
    until(|| !circles(&p.ui).is_empty()).await;
    type_task(&p, "t1", "click flag", None).await;
    tokio::time::sleep(ms(2000)).await;
    assert!(actions(&p.fake).is_empty(), "the task waits");
    let (_, cleared) = drawn_and_cleared(&p.ui);
    assert!(cleared.is_empty(), "the lesson is still up");
    click_at(&p, center("Reply")).await;
    idle(&p).await;
    assert_eq!(highlights(&p.ui), vec![Some("Done".to_string())]);
    assert_eq!(clicks(&p.fake), vec![token_of("Flag")]);
}

/// Minor 3: "just do it" while the lesson is still being planned is held, then acts on every
/// step once the plan exists. The lesson is never shown, and the words never run as a command.
#[tokio::test(start_paused = true)]
async fn just_do_it_while_the_lesson_is_planned_acts_on_every_step() {
    let fake = mail_driver();
    fake.set_latency_for("snapshot", ms(500));
    let p = pilot_harness(fake, false, asker(0.9), PilotConfig::default(), None);
    type_in(&p, "how do I reply?").await;
    until(|| snapshots_of(&p.fake, MAIL) >= 1).await;
    type_in(&p, "just do it").await;
    tokio::time::sleep(ms(5000)).await;
    assert_eq!(clicks(&p.fake), vec![token_of("Reply")]);
    assert!(circles(&p.ui).is_empty(), "the lesson was never shown");
    idle(&p).await;
}

/// Re-review N8: a "just do it" typed after the how-to but before its lesson starts (the
/// windows are still being listed) is never dropped: the lesson acts on every step.
#[tokio::test(start_paused = true)]
async fn just_do_it_before_the_lesson_starts_is_kept() {
    let fake = mail_driver();
    fake.set_latency_for("list_windows", ms(500));
    let p = pilot_harness(fake, false, asker(0.9), PilotConfig::default(), None);
    type_in(&p, "how do I reply?").await;
    until(|| !p.fake.calls().is_empty()).await;
    assert_eq!(
        p.fake.calls(),
        vec![DriverCall::ListWindows],
        "still listing"
    );
    type_in(&p, "just do it").await;
    tokio::time::sleep(ms(5000)).await;
    assert_eq!(clicks(&p.fake), vec![token_of("Reply")]);
    assert!(circles(&p.ui).is_empty(), "the lesson was never shown");
    idle(&p).await;
}

/// Re-review N8: the same while the how-to waits behind an earlier request. The "just do it"
/// is the lesson's, never the earlier request's.
#[tokio::test(start_paused = true)]
async fn just_do_it_while_the_how_to_is_queued_is_kept() {
    let fake = mail_driver();
    fake.set_latency_for("click", ms(1000));
    let p = pilot_harness(fake, false, asker(0.9), PilotConfig::default(), None);
    type_in(&p, "click flag").await;
    until(|| !clicks(&p.fake).is_empty()).await;
    type_in(&p, "how do I reply?").await;
    type_in(&p, "just do it").await;
    idle(&p).await;
    assert_eq!(clicks(&p.fake), vec![token_of("Flag"), token_of("Reply")]);
    assert!(circles(&p.ui).is_empty(), "the lesson was never shown");
}

/// Minor 5: a two-step plan from the Plan role, one click by the user, then "just do it": only
/// the second step's element is clicked.
#[tokio::test(start_paused = true)]
async fn just_do_it_after_one_click_acts_on_the_rest_only() {
    let answer = json!({"steps": [
        {"n": 0, "note": "Click Reply"},
        {"n": 0, "note": "Click Flag"},
    ]});
    let local = Arc::new(FakeLlm::new(vec![end_turn(&answer.to_string())]));
    let router = llm_router(Arc::new(FakeLlm::new(vec![])), local.clone(), false);
    let (_keep, rx) = tokio::sync::watch::channel(router);
    let p = llm_pilot_harness(mail_driver(), asker(0.9), PilotConfig::default(), rx);
    type_in(&p, "how do I reply and flag it?").await;
    until(|| circles(&p.ui).len() == 1).await;
    assert_eq!(local.requests().len(), 1, "planned by the Plan role");
    click_at(&p, center("Reply")).await;
    until(|| circles(&p.ui).len() == 2).await;
    type_in(&p, "just do it").await;
    idle(&p).await;
    assert_eq!(clicks(&p.fake), vec![token_of("Flag")]);
}

/// Minor 7: a window with nothing in it has nothing to show.
#[tokio::test(start_paused = true)]
async fn nothing_to_show_in_an_empty_window() {
    let fake = Arc::new(FakeDriver::default());
    let mut m = mail();
    m.elements.clear();
    fake.add_window(m);
    let p = pilot_harness(fake, false, asker(0.9), PilotConfig::default(), None);
    type_in(&p, "how do I reply?").await;
    idle(&p).await;
    assert!(lesson_marks(&p.ui).is_empty());
    let last = p.ui.rec.bars().last().cloned().unwrap();
    assert_eq!(
        (last.kind, last.text.as_str()),
        (BarKind::Waiting, copy::NOTHING_TO_SHOW)
    );
    assert!(
        status(&p)
            .outcomes
            .iter()
            .any(|(_, o)| *o
                == wingsuit_pilot::step::StepOutcome::Failed(copy::NOTHING_TO_SHOW.into())),
        "{:?}",
        status(&p).outcomes
    );
}

/// Minor 2's limit: once "just do it" acts on the steps, the lesson is over. A new request
/// then queues behind the acting, as any request does, and never cancels it.
#[tokio::test(start_paused = true)]
async fn a_new_request_after_just_do_it_queues_behind_the_acting() {
    let p = teach_pilot(0.9);
    type_in(&p, "how do I reply?").await;
    until(|| !circles(&p.ui).is_empty()).await;
    p.fake.set_latency_for("snapshot", ms(500));
    type_in(&p, "just do it").await;
    tokio::time::sleep(ms(100)).await;
    type_in(&p, "click flag").await;
    idle(&p).await;
    assert_eq!(clicks(&p.fake), vec![token_of("Reply"), token_of("Flag")]);
}

fn opens(d: &FakeDriver) -> Vec<String> {
    d.calls()
        .into_iter()
        .filter_map(|c| match c {
            DriverCall::OpenApp { app, .. } => Some(app),
            _ => None,
        })
        .collect()
}
