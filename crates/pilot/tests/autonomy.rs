//! The autonomy pass: obvious commands happen without a model, a number said or typed while an
//! ask is open answers it, and asking comes last.
//!
//! Every test runs on paused tokio time with the fakes: no real app, mic or network.

mod common;

use std::sync::Arc;

use common::*;
use wingsuit_hands::fake::{DriverCall, FakeDriver};
use wingsuit_pilot::commit::Phase;
use wingsuit_pilot::config::PilotConfig;
use wingsuit_pilot::step::{Intent, StepOutcome, run_step};
use wingsuit_proto::messages::Mark;
use wingsuit_proto::screen::ActionKind;
use wingsuit_trace::Span;

/// The `decide.rule` span: a step decided by a rule, with no model call.
const DECIDE_RULE: &str = "decide.rule";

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

/// Mail on screen, and these apps installed.
fn with_apps(apps: &[&str]) -> Arc<FakeDriver> {
    let d = mail_driver();
    d.set_apps(apps.iter().map(|a| a.to_string()).collect());
    d
}

/// The apps `open_app` was called for, in order.
fn opened(d: &FakeDriver) -> Vec<String> {
    d.calls()
        .into_iter()
        .filter_map(|c| match c {
            DriverCall::OpenApp { app, .. } => Some(app),
            _ => None,
        })
        .collect()
}

fn badges(ui: &OrderUi) -> Vec<Mark> {
    ui.rec
        .marks()
        .into_iter()
        .filter(|m| matches!(m, Mark::Badges { .. }))
        .collect()
}

fn rule_spans(s: &S) -> Vec<Span> {
    marks_named(&s.sink, DECIDE_RULE)
}

// ---------------------------------------------------------------- ruling 1: apps by name

#[tokio::test(start_paused = true)]
async fn open_a_misspelt_app_opens_it_with_no_picker_call() {
    let s = step_harness(
        with_apps(&["Mail", "Notes", "Safari", "Spotify", "Slack"]),
        false,
        picker(&[rule("spotfiy", "Slack", "open")]),
        PilotConfig::default(),
    );
    let out = run_step(&s.ctx, &mail_win(), &intent("open spotfiy")).await;
    assert!(
        matches!(&out, StepOutcome::Done { action: ActionKind::Open, label, .. } if label == "Spotify"),
        "{out:?}"
    );
    assert_eq!(opened(&s.fake), vec!["Spotify".to_string()]);
    assert_eq!(picks(&s.decider), 0, "no picker call");
    assert!(badges(&s.ui).is_empty(), "no ask");
    let rule = rule_spans(&s);
    assert_eq!(rule.len(), 1, "one decide.rule span");
    assert_eq!(rule[0].attrs["rule"], "app_name");
}

#[tokio::test(start_paused = true)]
async fn apps_resolve_by_short_name_and_alias() {
    for (said, app) in [
        ("open chrome", "Google Chrome"),
        ("open vs code", "Visual Studio Code"),
        ("launch vscode", "Visual Studio Code"),
        ("switch to spotify", "Spotify"),
        ("open Spotify.app", "Spotify"),
    ] {
        let s = step_harness(
            with_apps(&[
                "Mail",
                "Google Chrome",
                "Visual Studio Code",
                "Spotify",
                "Xcode",
            ]),
            false,
            picker(&[]),
            PilotConfig::default(),
        );
        let out = run_step(&s.ctx, &mail_win(), &intent(said)).await;
        assert!(
            matches!(&out, StepOutcome::Done { action: ActionKind::Open, label, .. } if label == app),
            "{said}: {out:?}"
        );
        assert_eq!(picks(&s.decider), 0, "{said}: no picker call");
        assert_eq!(rule_spans(&s).len(), 1, "{said}");
    }
}

#[tokio::test(start_paused = true)]
async fn the_exact_name_beats_a_longer_one() {
    let s = step_harness(
        with_apps(&["Mail", "Notes Pro", "Notes"]),
        false,
        picker(&[rule("notes", "Notes Pro", "open")]),
        PilotConfig::default(),
    );
    let out = run_step(&s.ctx, &mail_win(), &intent("open notes")).await;
    assert!(
        matches!(&out, StepOutcome::Done { action: ActionKind::Open, label, .. } if label == "Notes"),
        "{out:?}"
    );
    assert_eq!(picks(&s.decider), 0);
    assert!(badges(&s.ui).is_empty(), "no ask");
}

#[tokio::test(start_paused = true)]
async fn a_real_tie_goes_to_the_picker_not_to_an_ask() {
    // "lotion" is one letter from both Notion and Motion.
    let s = step_harness(
        with_apps(&["Mail", "Notion", "Motion"]),
        false,
        picker(&[rule("lotion", "Motion", "open")]),
        PilotConfig::default(),
    );
    let out = run_step(&s.ctx, &mail_win(), &intent("open lotion")).await;
    assert!(
        matches!(&out, StepOutcome::Done { action: ActionKind::Open, label, .. } if label == "Motion"),
        "{out:?}"
    );
    assert_eq!(picks(&s.decider), 1, "the picker broke the tie");
    assert!(badges(&s.ui).is_empty(), "no ask");
    assert!(rule_spans(&s).is_empty(), "no rule pick");
}
