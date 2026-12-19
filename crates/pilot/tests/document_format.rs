//! A request to format and save one existing document in the background.
mod common;

use common::*;
use std::sync::Arc;
use wingsuit_hands::Effect;
use wingsuit_hands::fake::{DriverCall, FakeDriver, Scripting};
use wingsuit_llm::fake::FakeLlm;
use wingsuit_pilot::config::PilotConfig;
use wingsuit_pilot::drive::{DriveEnd, Goal, NoHost, drive};
use wingsuit_proto::screen::{WindowInfo, WindowSnapshot};

fn goal(text: &str) -> Goal {
    Goal {
        utterance: 1,
        text: text.into(),
    }
}

// ---------------------------------------------------------------- an exact size
//
// An exact size is a tool of the task loop (`{"do":"size","n":14}`), not a sentence the pilot
// parses: the model chooses it, the tool steps and reads the size back, and Save is the
// model's own next action.

const LADDER: [f64; 8] = [9., 10., 11., 12., 13., 14., 18., 24.];

const SIZE_GOAL: &str = "set the font in that memo doc to 14 pt and save it";

fn turn(actions: &str, done: bool) -> Result<wingsuit_llm::LlmResponse, wingsuit_llm::LlmError> {
    end_turn(&format!(
        r#"{{"note":"Sizing the text","actions":[{actions}],"done":{done},"answer":null,"ask":null}}"#
    ))
}

/// A memo whose text is at `sizes`, with a loop that sizes it to `n` and then saves.
fn sizing(sizes: Option<Vec<f64>>, ladder: Vec<f64>, n: u32, then: &str) -> (S, WindowInfo) {
    let win = info(MAIL, "TextEdit", "com.apple.TextEdit", "memo.rtf", false);
    let fake = Arc::new(FakeDriver::default());
    fake.add_window(WindowSnapshot {
        info: win.clone(),
        elements: vec![],
        t_ns: 1,
    });
    fake.set_key_effect(win.win, "cmd+s", Effect::Confirmed);
    if let Some(sizes) = sizes {
        fake.set_font_sizes(win.win, sizes);
    }
    fake.set_font_ladder(win.win, ladder);
    let llm = Arc::new(FakeLlm::new(vec![
        turn(&format!(r#"{{"do":"size","n":{n}}}{then}"#), false),
        turn("", true),
    ]));
    let router = llm_router(llm.clone(), llm, false);
    let s = llm_step_harness(
        fake,
        picker(&[]),
        PilotConfig::default(),
        Some(router),
        None,
    );
    s.ctx
        .leases
        .lock()
        .unwrap()
        .acquire(&s.ctx.name, win.win)
        .unwrap();
    (s, win)
}

const SAVE: &str = r#",{"do":"key","keys":"cmd+s"}"#;

#[tokio::test(start_paused = true)]
async fn the_size_tool_steps_up_to_it_reads_it_back_and_the_loop_saves() {
    let (s, win) = sizing(Some(vec![12., 12.]), LADDER.to_vec(), 14, SAVE);
    let out = drive(&s.ctx, &win, &goal(SIZE_GOAL), &NoHost).await;
    assert_eq!(out.end, DriveEnd::Done { answer: None });
    assert_eq!(pressed(&s.fake), ["cmd+a", "cmd++", "cmd++", "cmd+s"]);
    assert_eq!(
        wingsuit_hands::Driver::font_sizes(s.fake.as_ref(), &win).await,
        Some(vec![14., 14.])
    );
}

#[tokio::test(start_paused = true)]
async fn a_size_press_that_did_nothing_is_tried_once_more() {
    // The menu route sometimes does not resolve, and the raw shortcut behind it changes nothing
    // in the background. The tool reads the size back, so it can see that and press again.
    let (s, win) = sizing(Some(vec![13., 13.]), LADDER.to_vec(), 14, SAVE);
    s.fake.drop_font_presses(win.win, 1);
    let out = drive(&s.ctx, &win, &goal(SIZE_GOAL), &NoHost).await;
    assert_eq!(out.end, DriveEnd::Done { answer: None });
    assert_eq!(pressed(&s.fake), ["cmd+a", "cmd++", "cmd++", "cmd+s"]);
    assert_eq!(
        wingsuit_hands::Driver::font_sizes(s.fake.as_ref(), &win).await,
        Some(vec![14., 14.])
    );
}

#[tokio::test(start_paused = true)]
async fn a_size_press_that_keeps_doing_nothing_stops_and_the_batch_never_saves() {
    let (s, win) = sizing(Some(vec![12.]), LADDER.to_vec(), 14, SAVE);
    s.fake.drop_font_presses(win.win, 5);
    let out = drive(&s.ctx, &win, &goal(SIZE_GOAL), &NoHost).await;
    let keys = pressed(&s.fake);
    assert!(!keys.iter().any(|k| k == "cmd+s"), "{keys:?}");
    assert_eq!(keys.iter().filter(|k| *k == "cmd++").count(), 2, "{keys:?}");
    assert!(
        !matches!(out.end, DriveEnd::Done { answer: Some(_) }),
        "{:?}",
        out.end
    );
}

#[tokio::test(start_paused = true)]
async fn the_size_tool_can_step_down() {
    let (s, win) = sizing(Some(vec![18.]), LADDER.to_vec(), 14, SAVE);
    let out = drive(&s.ctx, &win, &goal(SIZE_GOAL), &NoHost).await;
    assert_eq!(out.end, DriveEnd::Done { answer: None });
    assert_eq!(pressed(&s.fake), ["cmd+a", "cmd+-", "cmd+s"]);
}

#[tokio::test(start_paused = true)]
async fn a_size_the_steps_skip_over_fails_the_action_and_the_batch_never_saves() {
    let (s, win) = sizing(Some(vec![12.]), vec![12., 13., 18., 24.], 14, SAVE);
    let out = drive(&s.ctx, &win, &goal(SIZE_GOAL), &NoHost).await;
    // The failed size ends its batch, so the Save planned behind it never runs.
    assert!(
        !pressed(&s.fake).iter().any(|k| k == "cmd+s"),
        "{:?}",
        pressed(&s.fake)
    );
    let why = format!("{:?}", out.end);
    assert!(
        !matches!(out.end, DriveEnd::Done { answer: Some(_) }),
        "{why}"
    );
}

#[tokio::test(start_paused = true)]
async fn text_in_two_sizes_is_never_flattened_by_the_size_tool() {
    let (s, win) = sizing(Some(vec![12., 18.]), LADDER.to_vec(), 14, SAVE);
    let _ = drive(&s.ctx, &win, &goal(SIZE_GOAL), &NoHost).await;
    assert_eq!(pressed(&s.fake), ["cmd+a"]);
    assert_eq!(
        wingsuit_hands::Driver::font_sizes(s.fake.as_ref(), &win).await,
        Some(vec![12., 18.])
    );
}

#[tokio::test(start_paused = true)]
async fn a_document_already_at_the_size_is_not_stepped() {
    let (s, win) = sizing(Some(vec![14.]), LADDER.to_vec(), 14, SAVE);
    let out = drive(&s.ctx, &win, &goal(SIZE_GOAL), &NoHost).await;
    assert_eq!(out.end, DriveEnd::Done { answer: None });
    assert_eq!(pressed(&s.fake), ["cmd+a", "cmd+s"]);
}

#[tokio::test(start_paused = true)]
async fn an_unreadable_size_is_never_guessed() {
    let (s, win) = sizing(None, LADDER.to_vec(), 14, SAVE);
    let _ = drive(&s.ctx, &win, &goal(SIZE_GOAL), &NoHost).await;
    assert!(
        !pressed(&s.fake)
            .iter()
            .any(|k| k == "cmd+s" || k == "cmd++")
    );
}

#[tokio::test(start_paused = true)]
async fn a_size_nobody_means_is_refused_before_anything_is_pressed() {
    let (s, win) = sizing(Some(vec![12.]), LADDER.to_vec(), 400, SAVE);
    let _ = drive(&s.ctx, &win, &goal(SIZE_GOAL), &NoHost).await;
    assert!(pressed(&s.fake).is_empty(), "{:?}", pressed(&s.fake));
}

#[tokio::test(start_paused = true)]
async fn the_size_tool_is_only_for_a_rich_text_document_the_agent_holds() {
    // A plain window with no readable font: the tool refuses without pressing anything.
    let win = info(MAIL, "Preview", "com.apple.Preview", "scan.png", false);
    let fake = Arc::new(FakeDriver::default());
    fake.add_window(WindowSnapshot {
        info: win.clone(),
        elements: vec![],
        t_ns: 1,
    });
    let llm = Arc::new(FakeLlm::new(vec![turn(r#"{"do":"size","n":14}"#, false)]));
    let router = llm_router(llm.clone(), llm, false);
    let s = llm_step_harness(
        fake,
        picker(&[]),
        PilotConfig::default(),
        Some(router),
        None,
    );
    s.ctx
        .leases
        .lock()
        .unwrap()
        .acquire(&s.ctx.name, win.win)
        .unwrap();
    let _ = drive(&s.ctx, &win, &goal("make the text 14 pt"), &NoHost).await;
    assert!(pressed(&s.fake).is_empty(), "{:?}", pressed(&s.fake));
}

/// The sizes the size tool asked the app's scripting interface for, in order.
fn scripted(d: &FakeDriver) -> Vec<u32> {
    d.calls()
        .into_iter()
        .filter_map(|c| match c {
            DriverCall::SetFontSize { points, .. } => Some(points),
            _ => None,
        })
        .collect()
}

#[tokio::test(start_paused = true)]
async fn the_size_tool_sets_the_exact_size_through_the_apps_scripting_when_it_can() {
    // TextEdit's Bigger and Smaller only work while it is the active app; its scripting
    // interface sets the size in the background, in one step.
    let (s, win) = sizing(Some(vec![12., 12.]), LADDER.to_vec(), 14, SAVE);
    s.fake.set_scripting(win.win, Scripting::Lands);
    let out = drive(&s.ctx, &win, &goal(SIZE_GOAL), &NoHost).await;
    assert_eq!(out.end, DriveEnd::Done { answer: None });
    assert_eq!(scripted(&s.fake), [14]);
    assert_eq!(pressed(&s.fake), ["cmd+a", "cmd+s"]);
    assert_eq!(
        wingsuit_hands::Driver::font_sizes(s.fake.as_ref(), &win).await,
        Some(vec![14., 14.])
    );
    let routes: Vec<_> = marks_named(&s.sink, wingsuit_trace::names::DRIVER_ACTION)
        .into_iter()
        .filter_map(|span| span.attrs.get("format_route").cloned())
        .collect();
    // The fake's select-all is a shortcut; the size itself went through scripting.
    assert_eq!(routes, ["shortcut", "apple_events"]);
}

#[tokio::test(start_paused = true)]
async fn a_refused_automation_grant_falls_back_to_pressing() {
    let (s, win) = sizing(Some(vec![12., 12.]), LADDER.to_vec(), 14, SAVE);
    s.fake.set_scripting(win.win, Scripting::Refused);
    let out = drive(&s.ctx, &win, &goal(SIZE_GOAL), &NoHost).await;
    assert_eq!(out.end, DriveEnd::Done { answer: None });
    assert_eq!(scripted(&s.fake), [14]);
    assert_eq!(pressed(&s.fake), ["cmd+a", "cmd++", "cmd++", "cmd+s"]);
    assert_eq!(
        wingsuit_hands::Driver::font_sizes(s.fake.as_ref(), &win).await,
        Some(vec![14., 14.])
    );
}

#[tokio::test(start_paused = true)]
async fn a_scripted_size_that_changed_nothing_falls_back_to_pressing() {
    // The app took the event and the size read back unchanged: the presses still get there.
    let (s, win) = sizing(Some(vec![12.]), LADDER.to_vec(), 14, SAVE);
    s.fake.set_scripting(win.win, Scripting::ChangesNothing);
    let out = drive(&s.ctx, &win, &goal(SIZE_GOAL), &NoHost).await;
    assert_eq!(out.end, DriveEnd::Done { answer: None });
    assert_eq!(scripted(&s.fake), [14]);
    assert_eq!(pressed(&s.fake), ["cmd+a", "cmd++", "cmd++", "cmd+s"]);
}

#[tokio::test(start_paused = true)]
async fn without_a_scripting_route_the_size_tool_only_presses() {
    let (s, win) = sizing(Some(vec![12.]), LADDER.to_vec(), 14, SAVE);
    let out = drive(&s.ctx, &win, &goal(SIZE_GOAL), &NoHost).await;
    assert_eq!(out.end, DriveEnd::Done { answer: None });
    assert!(scripted(&s.fake).is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_document_already_at_the_size_is_never_scripted() {
    let (s, win) = sizing(Some(vec![14.]), LADDER.to_vec(), 14, SAVE);
    s.fake.set_scripting(win.win, Scripting::Lands);
    let out = drive(&s.ctx, &win, &goal(SIZE_GOAL), &NoHost).await;
    assert_eq!(out.end, DriveEnd::Done { answer: None });
    assert!(scripted(&s.fake).is_empty());
    assert_eq!(pressed(&s.fake), ["cmd+a", "cmd+s"]);
}

#[tokio::test(start_paused = true)]
async fn mixed_sizes_are_never_flattened_by_scripting_either() {
    let (s, win) = sizing(Some(vec![12., 18.]), LADDER.to_vec(), 14, SAVE);
    s.fake.set_scripting(win.win, Scripting::Lands);
    let _ = drive(&s.ctx, &win, &goal(SIZE_GOAL), &NoHost).await;
    assert!(scripted(&s.fake).is_empty());
    assert_eq!(
        wingsuit_hands::Driver::font_sizes(s.fake.as_ref(), &win).await,
        Some(vec![12., 18.])
    );
}
