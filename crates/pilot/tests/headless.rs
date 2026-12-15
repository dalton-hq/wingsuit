//! A question with no shell to answer it. In headless mode (`wingsuit mcp` without the app) a
//! step never waits on "Which one?": it ends at once, and its outcome tells the agent that the
//! user is needed. A question open when the shell goes away ends the same way.
//!
//! Hermetic: `FakeDriver`, `FakeDecider`, on paused time.

mod common;

use std::time::Duration;

use common::*;
use wingsuit_pilot::commit::Phase;
use wingsuit_pilot::config::PilotConfig;
use wingsuit_pilot::copy;
use wingsuit_pilot::events::PilotEvent;
use wingsuit_pilot::step::{Intent, StepOutcome, run_step};
use wingsuit_proto::messages::Mark;

fn intent(text: &str) -> Intent {
    Intent {
        utterance: 1,
        text: text.into(),
        hint: None,
        dictation: None,
        keys: None,
        phase: Phase::EndOfTurn,
    }
}

fn badges(ui: &OrderUi) -> usize {
    ui.rec
        .marks()
        .iter()
        .filter(|m| matches!(m, Mark::Badges { .. }))
        .count()
}

/// T35 re-review Minor 3: a headless step whose pick is unsure returns at once, as "no answer":
/// the user is needed, and the outcome says so.
#[tokio::test(start_paused = true)]
async fn a_headless_ask_returns_at_once() {
    let cfg = PilotConfig {
        headless: true,
        ..PilotConfig::default()
    };
    let s = step_harness(
        mail_driver(),
        false,
        unsure_picker(&[rule("reply", "Reply", "click")], 0.3),
        cfg,
    );
    let out = tokio::time::timeout(
        Duration::from_secs(1),
        run_step(&s.ctx, &mail_win(), &intent("click the reply")),
    )
    .await
    .expect("never waits for an answer");
    assert_eq!(out, StepOutcome::Blocked(copy::HEADLESS_ASK.to_string()));
    assert!(clicks(&s.fake).is_empty());
    assert_eq!(badges(&s.ui), 0, "no badges nobody can see");
    let bar = bars(&s.ui).last().cloned().unwrap();
    assert_eq!(bar.text, copy::HEADLESS_ASK);
}

/// A question open on an agent's task when the shell detaches ends at once, the same way: the
/// task's report says the user was needed.
#[tokio::test(start_paused = true)]
async fn a_detach_during_an_open_ask_ends_it() {
    let p = pilot_harness(
        mail_driver(),
        false,
        unsure_picker(&[rule("reply", "Reply", "click")], 0.3),
        PilotConfig::default(),
        None,
    );
    type_task(&p, "t1", "click the reply", None).await;
    until(|| badges(&p.ui) > 0).await;
    send(&p, PilotEvent::Shell { attached: false }).await;
    tokio::time::timeout(Duration::from_secs(1), idle(&p))
        .await
        .expect("the question ended");
    let outcomes = task_outcomes(&p, "t1");
    assert_eq!(
        outcomes.last().map(|(_, o)| o.clone()),
        Some(StepOutcome::Blocked(copy::HEADLESS_ASK.to_string())),
        "{outcomes:?}"
    );
    assert!(clicks(&p.fake).is_empty());
}

/// The user's own request runs on when the shell leaves, but its open question has nobody to
/// answer it either: it ends too.
#[tokio::test(start_paused = true)]
async fn a_detach_ends_the_users_own_open_ask() {
    let p = pilot_harness(
        mail_driver(),
        false,
        unsure_picker(&[rule("reply", "Reply", "click")], 0.3),
        PilotConfig::default(),
        None,
    );
    type_in(&p, "click the reply").await;
    until(|| badges(&p.ui) > 0).await;
    send(&p, PilotEvent::Shell { attached: false }).await;
    tokio::time::timeout(Duration::from_secs(1), idle(&p))
        .await
        .expect("the question ended");
    let outcomes = status(&p).outcomes;
    assert_eq!(
        outcomes.last().map(|(_, o)| o.clone()),
        Some(StepOutcome::Blocked(copy::HEADLESS_ASK.to_string())),
        "{outcomes:?}"
    );
}
