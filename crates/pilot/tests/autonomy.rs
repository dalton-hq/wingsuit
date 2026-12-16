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

// ---------------------------------------------------------------- ruling 4: answers to an ask

#[test]
fn numbers_and_skips_read_as_answers() {
    use wingsuit_pilot::answer::{AskReply, parse_answer};
    for text in [
        "2",
        "2.",
        "two",
        "Two!",
        "number two",
        "number 2",
        "the second one",
        "The second one.",
        "second",
        "the second",
        "#2",
        "option 2",
        "option two",
        "2nd",
    ] {
        assert_eq!(parse_answer(text), Some(AskReply::Choice(2)), "{text:?}");
    }
    assert_eq!(parse_answer("1"), Some(AskReply::Choice(1)));
    assert_eq!(parse_answer("the first one"), Some(AskReply::Choice(1)));
    assert_eq!(parse_answer("four"), Some(AskReply::Choice(4)));
    for text in [
        "skip",
        "none",
        "cancel",
        "never mind",
        "Never mind.",
        "nevermind",
    ] {
        assert_eq!(parse_answer(text), Some(AskReply::Skip), "{text:?}");
    }
    for text in [
        "open notes",
        "click 2",
        "2 apples",
        "second thoughts",
        "stop",
        "",
        "0",
        "the one",
    ] {
        assert_eq!(parse_answer(text), None, "{text:?}");
    }
}

#[test]
fn the_most_recent_ask_takes_the_answer() {
    use wingsuit_pilot::agent::Asks;
    let asks = Arc::new(Asks::default());
    assert_eq!(asks.latest(), None);
    let a = asks.open("A");
    let b = asks.open("B");
    assert_eq!(asks.latest().as_deref(), Some("B"));
    drop(b);
    assert_eq!(asks.latest().as_deref(), Some("A"), "B's ask is closed");
    drop(a);
    assert_eq!(asks.latest(), None);
}

/// A risky pick the picker is unsure of: it never guesses, it asks.
fn risky_unsure() -> wingsuit_decide::FakeDecider {
    picker_tuned(
        &[rule("thing", "Save", "click")],
        Tune {
            p: 0.3,
            risk_level: 3,
            ..Tune::default()
        },
    )
}

fn ack_count(p: &P) -> usize {
    marks_named(&p.sink, wingsuit_trace::names::ACK_SHOWN).len()
}

fn pilot_badges(p: &P) -> Vec<Mark> {
    badges(&p.ui)
}

async fn ask_open(p: &P) {
    until(|| !pilot_badges(p).is_empty()).await;
}

#[tokio::test(start_paused = true)]
async fn a_typed_number_answers_the_open_ask() {
    let p = pilot_harness(
        mail_driver(),
        false,
        risky_unsure(),
        PilotConfig::default(),
        None,
    );
    type_in(&p, "click the thing").await;
    ask_open(&p).await;
    let picked = picks(&p.decider);
    type_in(&p, "2").await;
    idle(&p).await;
    assert_eq!(clicks(&p.fake).len(), 1, "the answer was acted on");
    assert_eq!(ack_count(&p), 1, "no second ack");
    assert_eq!(picks(&p.decider), picked, "no new request");
    assert!(!status(&p).busy);
    assert!(
        status(&p)
            .outcomes
            .iter()
            .all(|(text, _)| text == "click the thing"),
        "{:?}",
        status(&p).outcomes
    );
}

#[tokio::test(start_paused = true)]
async fn a_spoken_number_answers_the_open_ask() {
    let p = pilot_harness(
        mail_driver(),
        false,
        risky_unsure(),
        PilotConfig::default(),
        None,
    );
    type_in(&p, "click the thing").await;
    ask_open(&p).await;
    let picked = picks(&p.decider);
    say(&p, 1, "the second one").await;
    idle(&p).await;
    assert_eq!(clicks(&p.fake).len(), 1, "the answer was acted on");
    assert_eq!(ack_count(&p), 1, "no second ack");
    assert_eq!(picks(&p.decider), picked, "no new request");
    let thinking =
        p.ui.rec
            .bars()
            .iter()
            .filter(|b| b.kind == wingsuit_proto::messages::BarKind::Thinking)
            .count();
    assert_eq!(thinking, 1, "only the request's own ack");
}

#[tokio::test(start_paused = true)]
async fn never_mind_skips_the_open_ask() {
    for skip in ["never mind", "cancel"] {
        let p = pilot_harness(
            mail_driver(),
            false,
            risky_unsure(),
            PilotConfig::default(),
            None,
        );
        type_in(&p, "click the thing").await;
        ask_open(&p).await;
        type_in(&p, skip).await;
        idle(&p).await;
        assert!(clicks(&p.fake).is_empty(), "{skip}");
        assert_eq!(ack_count(&p), 1, "{skip}: no second ack");
        assert!(
            status(&p)
                .outcomes
                .iter()
                .any(|(_, out)| *out == StepOutcome::Asked { answered: false }),
            "{skip}: {:?}",
            status(&p).outcomes
        );
        assert!(
            marks_named(&p.sink, wingsuit_trace::names::STOP_ALL_REQUESTED).is_empty(),
            "{skip}: an answer, not a stop"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn after_the_ask_a_number_is_a_request_again() {
    let p = pilot_harness(
        mail_driver(),
        false,
        risky_unsure(),
        PilotConfig::default(),
        None,
    );
    type_in(&p, "click the thing").await;
    ask_open(&p).await;
    type_in(&p, "2").await;
    idle(&p).await;
    assert_eq!(ack_count(&p), 1);
    type_in(&p, "2").await;
    // A normal request, with its ack: the unsure picker asks about it in turn.
    until(|| pilot_badges(&p).len() == 2).await;
    assert_eq!(ack_count(&p), 2, "a normal request, with its ack");
    type_in(&p, "never mind").await;
    idle(&p).await;
    assert!(
        status(&p).outcomes.iter().any(|(text, _)| text == "2"),
        "{:?}",
        status(&p).outcomes
    );
}

// ---------------------------------------------------------------- ruling 5: an ask with no frames

/// A tie between two apps, and a picker that is unsure and scores the open risky: it asks.
fn app_tie_asks() -> (Arc<FakeDriver>, wingsuit_decide::FakeDecider) {
    (
        with_apps(&["Mail", "Notion", "Motion"]),
        picker_tuned(
            &[rule("lotion", "Motion", "open")],
            Tune {
                p: 0.3,
                risk_level: 3,
                ..Tune::default()
            },
        ),
    )
}

#[tokio::test(start_paused = true)]
async fn an_app_ask_lists_its_options_and_anchors_at_the_bar() {
    let (fake, decider) = app_tie_asks();
    let s = step_harness(fake, false, decider, PilotConfig::default());
    let ctx = s.ctx.clone();
    let task =
        tokio::spawn(async move { run_step(&ctx, &mail_win(), &intent("open lotion")).await });
    until(|| !badges(&s.ui).is_empty()).await;
    let Mark::Badges {
        badges: shown,
        options,
        anchor,
        ..
    } = &badges(&s.ui)[0]
    else {
        unreachable!()
    };
    let numbers: Vec<u32> = shown.iter().map(|b| b.n).collect();
    assert_eq!(numbers, vec![1, 2, 3]);
    // The tied apps lead, best named first; equal scores keep the installed order.
    assert_eq!(
        options,
        &vec![
            "Notion".to_string(),
            "Motion".to_string(),
            "Mail".to_string()
        ]
    );
    assert_eq!(
        anchor.area(),
        0.0,
        "no window corner: the shell puts it at the bar"
    );
    s.tx.send(wingsuit_pilot::agent::AgentInput::Answer(2))
        .await
        .unwrap();
    let out = task.await.unwrap();
    assert!(
        matches!(&out, StepOutcome::Done { action: ActionKind::Open, label, .. } if label == "Motion"),
        "{out:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_window_ask_keeps_its_badges_on_the_elements() {
    let s = step_harness(mail_driver(), false, risky_unsure(), PilotConfig::default());
    let ctx = s.ctx.clone();
    let task =
        tokio::spawn(async move { run_step(&ctx, &mail_win(), &intent("click the thing")).await });
    until(|| !badges(&s.ui).is_empty()).await;
    let Mark::Badges {
        badges: shown,
        options,
        anchor,
        ..
    } = &badges(&s.ui)[0]
    else {
        unreachable!()
    };
    assert!(options.is_empty(), "the elements carry the numbers");
    assert!(shown.iter().all(|b| b.rect.area() > 0.0));
    assert!(anchor.area() > 0.0);
    s.tx.send(wingsuit_pilot::agent::AgentInput::Skip)
        .await
        .unwrap();
    task.await.unwrap();
}

/// The hang the user hit: "open spotfiy", a card with no numbers, a typed "1" that became a
/// new request queued behind the ask, and a bar stuck on Thinking.
#[tokio::test(start_paused = true)]
async fn a_typed_number_never_leaves_the_bar_thinking() {
    // The rule opens Spotify: no ask at all, and the "1" after it is a request of its own.
    let p = pilot_harness(
        with_apps(&["Mail", "Spotify", "Slack"]),
        false,
        picker(&[]),
        PilotConfig::default(),
        None,
    );
    type_in(&p, "open spotfiy").await;
    idle(&p).await;
    assert_eq!(opened(&p.fake), vec!["Spotify".to_string()]);
    assert_eq!(picks(&p.decider), 0);
    type_in(&p, "1").await;
    idle(&p).await;
    let last = p.ui.rec.bars().last().cloned().unwrap();
    assert_ne!(last.kind, wingsuit_proto::messages::BarKind::Thinking);

    // An app ask that is open: the typed "1" answers it, and nothing is left waiting.
    let (fake, decider) = app_tie_asks();
    let p = pilot_harness(fake, false, decider, PilotConfig::default(), None);
    type_in(&p, "open lotion").await;
    ask_open(&p).await;
    type_in(&p, "1").await;
    idle(&p).await;
    assert_eq!(opened(&p.fake), vec!["Notion".to_string()]);
    assert_eq!(ack_count(&p), 1, "no second request");
    let st = status(&p);
    assert!(!st.busy);
    assert!(
        st.agents
            .iter()
            .all(|a| a.state != wingsuit_proto::messages::AgentState::Waiting),
        "{:?}",
        st.agents
    );
    let last = p.ui.rec.bars().last().cloned().unwrap();
    assert_ne!(last.kind, wingsuit_proto::messages::BarKind::Thinking);
}

// ---------------------------------------------------------------- rulings 2 and 3: ask comes last

/// The candidates for `text` in Mail, best first, by label.
fn ranked(text: &str) -> Vec<String> {
    let list = wingsuit_eyes::candidates::build(&mail(), text, None, 40);
    list.items
        .iter()
        .map(|c| {
            mail()
                .elements
                .into_iter()
                .find(|e| e.idx == c.element_idx)
                .unwrap()
                .label
        })
        .collect()
}

/// The first candidate for `text` that is not `but`.
fn next_after(text: &str, but: &str) -> String {
    ranked(text).into_iter().find(|l| l != but).unwrap()
}

#[tokio::test(start_paused = true)]
async fn a_safe_unsure_pick_is_tried_and_verified_without_an_ask() {
    let s = step_harness(
        mail_driver(),
        false,
        unsure_picker(&[rule("thing", "Reply", "click")], 0.3),
        PilotConfig::default(),
    );
    let out = tokio::time::timeout(
        ms(60_000),
        run_step(&s.ctx, &mail_win(), &intent("click the thing")),
    )
    .await
    .expect("it waited on an ask");
    assert!(
        matches!(&out, StepOutcome::Done { label, .. } if label == "Reply"),
        "{out:?}"
    );
    assert_eq!(clicks(&s.fake), vec![token_of("Reply")]);
    assert!(badges(&s.ui).is_empty(), "no ask");
}

#[tokio::test(start_paused = true)]
async fn a_failed_guess_tries_the_next_candidate() {
    // The second guess is one the picker didn't choose: only a label the words name (final
    // review I5). "save" names Save.
    let text = "click the thing to save";
    let second = next_after(text, "Reply");
    assert_eq!(second, "Save");
    let fake = mail_driver();
    // Only the second guess shows anything: it opens a sheet.
    fake.on_click(&token_of(&second), |snap| {
        snap.elements
            .push(el(9, "AXSheet", "Sheet", r(100.0, 300.0)));
    });
    let s = step_harness(
        fake,
        true,
        unsure_picker(&[rule("thing", "Reply", "click")], 0.3),
        PilotConfig::default(),
    );
    let out = tokio::time::timeout(ms(60_000), run_step(&s.ctx, &mail_win(), &intent(text)))
        .await
        .expect("it waited on an ask");
    assert!(
        matches!(&out, StepOutcome::Done { label, .. } if *label == second),
        "{out:?}"
    );
    assert_eq!(clicks(&s.fake), vec![token_of("Reply"), token_of(&second)]);
    assert!(badges(&s.ui).is_empty(), "no ask");
}

#[tokio::test(start_paused = true)]
async fn two_failed_guesses_then_it_asks() {
    let text = "click the thing to save";
    let second = next_after(text, "Reply");
    assert_eq!(second, "Save");
    // A real AXPress: nothing on screen changes, so no guess can be verified.
    let s = step_harness(
        mail_driver(),
        true,
        unsure_picker(&[rule("thing", "Reply", "click")], 0.3),
        PilotConfig::default(),
    );
    let ctx = s.ctx.clone();
    let task = tokio::spawn(async move { run_step(&ctx, &mail_win(), &intent(text)).await });
    until(|| !badges(&s.ui).is_empty()).await;
    assert_eq!(
        clicks(&s.fake),
        vec![token_of("Reply"), token_of(&second)],
        "two tries before the ask"
    );
    s.tx.send(wingsuit_pilot::agent::AgentInput::Skip)
        .await
        .unwrap();
    assert_eq!(task.await.unwrap(), StepOutcome::Asked { answered: false });
    assert_eq!(clicks(&s.fake).len(), 2);
}

#[tokio::test(start_paused = true)]
async fn a_risky_unsure_pick_never_guesses() {
    // A risky score, or a risky label (Send is on the rule floor): it asks, with nothing clicked.
    for (decider, text) in [
        (risky_unsure(), "click the thing"),
        (
            unsure_picker(&[rule("send", "Send", "click")], 0.3),
            "click send",
        ),
    ] {
        let s = step_harness(mail_driver(), false, decider, PilotConfig::default());
        let ctx = s.ctx.clone();
        let task = tokio::spawn(async move { run_step(&ctx, &mail_win(), &intent(text)).await });
        until(|| !badges(&s.ui).is_empty()).await;
        assert!(clicks(&s.fake).is_empty(), "{text}: no guess");
        s.tx.send(wingsuit_pilot::agent::AgentInput::Skip)
            .await
            .unwrap();
        assert_eq!(task.await.unwrap(), StepOutcome::Asked { answered: false });
        assert!(clicks(&s.fake).is_empty(), "{text}");
    }
}

#[tokio::test(start_paused = true)]
async fn the_llm_pick_runs_before_a_guess_or_an_ask() {
    use serde_json::json;
    use wingsuit_llm::fake::FakeLlm;
    // 0.55 is above the ask threshold but below firing: the LLM still gets its say first.
    let text = "click flag";
    let list = wingsuit_eyes::candidates::build(&mail(), text, None, 40);
    let flag = list
        .items
        .iter()
        .find(|c| c.line.contains("\"Flag\""))
        .unwrap()
        .n;
    let cloud = Arc::new(FakeLlm::new(vec![end_turn(
        &json!({ "n": flag }).to_string(),
    )]));
    let s = llm_step_harness(
        mail_driver(),
        unsure_picker(&[rule("flag", "Save", "click")], 0.55),
        PilotConfig::default(),
        Some(llm_router(
            cloud.clone(),
            Arc::new(FakeLlm::new(vec![])),
            true,
        )),
        None,
    );
    let out = tokio::time::timeout(ms(60_000), run_step(&s.ctx, &mail_win(), &intent(text)))
        .await
        .expect("it waited on an ask");
    assert_eq!(cloud.requests().len(), 1, "the LLM pick ran");
    assert!(
        matches!(&out, StepOutcome::Done { label, .. } if label == "Flag"),
        "{out:?}"
    );
    assert_eq!(clicks(&s.fake), vec![token_of("Flag")]);
}
