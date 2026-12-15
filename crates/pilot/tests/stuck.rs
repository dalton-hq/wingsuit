//! Loops and the Stuck card: the same action on the same screen a third time, or a second
//! failed check, stops the step and asks the user to point or skip.

mod common;

use common::*;
use wingsuit_hands::fake::DriverCall;
use wingsuit_pilot::agent::AgentInput;
use wingsuit_pilot::commit::Phase;
use wingsuit_pilot::config::PilotConfig;
use wingsuit_pilot::copy;
use wingsuit_pilot::events::PilotEvent;
use wingsuit_pilot::step::{Intent, SHOW_ME, StepOutcome, run_step};
use wingsuit_proto::clock::now_ns;
use wingsuit_proto::messages::{ActivityKind, AgentState, BarKind, Mark, StuckReply};
use wingsuit_proto::screen::ActionKind;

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

fn save_card() -> Mark {
    Mark::Stuck {
        agent: "A".into(),
        anchor: Some(frame_of("Save")),
        title: "I tried twice and can't find Save.".into(),
        subtitle: "Point at it, or tell me where it is.".into(),
    }
}

#[tokio::test(start_paused = true)]
async fn three_repeats_show_stuck_card() {
    // The driver confirms each click, so each step passes its check, but nothing on screen
    // changes: the third time the same click meets the same screen, it is a loop.
    let s = step_harness(
        mail_driver(),
        false,
        picker(&[rule("save", "Save", "click")]),
        PilotConfig::default(),
    );
    for _ in 0..2 {
        let out = run_step(&s.ctx, &mail_win(), &intent("save")).await;
        assert!(matches!(out, StepOutcome::Done { .. }), "{out:?}");
    }
    let ctx = s.ctx.clone();
    let third = tokio::spawn(async move { run_step(&ctx, &mail_win(), &intent("save")).await });
    until(|| !stucks(&s.ui).is_empty()).await;

    // Copy exact, pinned in `copy`.
    assert_eq!(stucks(&s.ui), vec![save_card()]);
    assert_eq!(
        copy::stuck_title("Save"),
        "I tried twice and can't find Save."
    );
    assert_eq!(copy::STUCK_SUBTITLE, "Point at it, or tell me where it is.");
    let bar = bars(&s.ui).last().cloned().unwrap();
    assert_eq!(bar.kind, BarKind::Waiting);
    assert_eq!(bar.text, "I tried twice and can't find Save.");
    assert_eq!(bar.agents[0].state, AgentState::Waiting);
    // The stuck card persists until answered.
    let ttl = s.ui.rec.msgs().into_iter().find_map(|m| match m {
        wingsuit_proto::messages::CoreMsg::OverlayDraw {
            mark: Mark::Stuck { .. },
            ttl_ms,
            ..
        } => Some(ttl_ms),
        _ => None,
    });
    assert_eq!(ttl, Some(None));
    // The third click never landed.
    assert_eq!(clicks(&s.fake).len(), 2);

    s.tx.send(AgentInput::Skip).await.unwrap();
    assert_eq!(third.await.unwrap(), StepOutcome::Stuck { skipped: true });
    assert_eq!(clicks(&s.fake).len(), 2);
    assert_eq!(bars(&s.ui).last().unwrap().kind, BarKind::Idle);
}

#[tokio::test(start_paused = true)]
async fn second_failed_check_shows_stuck_card() {
    let s = step_harness(
        mail_driver(),
        true,
        picker(&[rule("save", "Save", "click")]),
        PilotConfig::default(),
    );
    let ctx = s.ctx.clone();
    let task = tokio::spawn(async move { run_step(&ctx, &mail_win(), &intent("save")).await });
    until(|| !stucks(&s.ui).is_empty()).await;
    assert_eq!(stucks(&s.ui), vec![save_card()]);
    assert_eq!(
        clicks(&s.fake),
        vec![token_of("Save"), token_of("Save")],
        "tried twice: the first try and one retry"
    );
    s.tx.send(AgentInput::Skip).await.unwrap();
    assert_eq!(task.await.unwrap(), StepOutcome::Stuck { skipped: true });
}

#[tokio::test(start_paused = true)]
async fn show_me_records_click_without_clicking() {
    let s = step_harness(
        mail_driver(),
        true,
        picker(&[rule("save", "Save", "click")]),
        PilotConfig::default(),
    );
    let ctx = s.ctx.clone();
    let task = tokio::spawn(async move { run_step(&ctx, &mail_win(), &intent("save")).await });
    until(|| !stucks(&s.ui).is_empty()).await;
    let before = s.fake.calls().len();

    // The user points at Flag: that is the answer.
    let (x, y) = frame_of("Flag").center();
    s.tx.send(AgentInput::ShowMe { x, y }).await.unwrap();
    assert_eq!(task.await.unwrap(), StepOutcome::Stuck { skipped: false });

    // Nothing clicked: the user's own click did it.
    let after: Vec<DriverCall> = s.fake.calls()[before..].to_vec();
    assert!(
        !after
            .iter()
            .any(|c| matches!(c, DriverCall::Click { .. } | DriverCall::ClickPoint { .. })),
        "{after:?}"
    );
    let shown = marks_named(&s.sink, SHOW_ME);
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0].attrs["label"], "Flag");
    assert_eq!(shown[0].attrs["role"], "AXButton");
    assert_eq!(shown[0].attrs["path"], "0/3");
    // The card is gone.
    let cleared = s.ui.rec.msgs().into_iter().any(|m| {
        matches!(
            m,
            wingsuit_proto::messages::CoreMsg::OverlayClear { id: Some(_) }
        )
    });
    assert!(cleared);
}

#[tokio::test(start_paused = true)]
async fn stop_during_stuck_card_cancels() {
    let s = step_harness(
        mail_driver(),
        true,
        picker(&[rule("save", "Save", "click")]),
        PilotConfig::default(),
    );
    let ctx = s.ctx.clone();
    let task = tokio::spawn(async move { run_step(&ctx, &mail_win(), &intent("save")).await });
    until(|| !stucks(&s.ui).is_empty()).await;
    s.ctx.cancel.cancel();
    assert_eq!(task.await.unwrap(), StepOutcome::Cancelled);
    assert_eq!(clicks(&s.fake).len(), 2);
}

#[tokio::test(start_paused = true)]
async fn mid_sentence_never_waits_on_the_card() {
    let s = step_harness(
        mail_driver(),
        true,
        picker(&[rule("subject", "Subject", "click")]),
        PilotConfig::default(),
    );
    // A Safe click (into a field) mid-sentence that never shows a change: tried twice, then
    // it defers to the turn end instead of putting up a card the user cannot answer yet.
    let mut i = intent("click the subject");
    i.phase = Phase::MidSentence;
    i.hint = Some(ActionKind::Click);
    let out = run_step(&s.ctx, &mail_win(), &i).await;
    assert!(
        matches!(out, StepOutcome::Deferred),
        "a probe never asks: {out:?}"
    );
    assert_eq!(clicks(&s.fake).len(), 2);
    assert!(stucks(&s.ui).is_empty());
}

// ---------------------------------------------------------------- through the controller

#[tokio::test(start_paused = true)]
async fn skip_moves_on() {
    let fake = mail_driver();
    fake.on_click(&token_of("Reply"), |s| {
        s.info.title = "Re: Re: Thursday".into()
    });
    let p = pilot_harness(
        fake,
        true,
        picker(&[
            rule("click save", "Save", "click"),
            rule("click reply", "Reply", "click"),
        ]),
        PilotConfig::default(),
        None,
    );
    type_in(&p, "click save then click reply").await;
    until(|| !stucks(&p.ui).is_empty()).await;
    assert!(
        !clicks(&p.fake).contains(&token_of("Reply")),
        "waits on the card"
    );
    send(
        &p,
        PilotEvent::Stuck {
            agent: "A".into(),
            reply: StuckReply::Skip,
        },
    )
    .await;
    idle(&p).await;
    assert_eq!(clicks(&p.fake).last(), Some(&token_of("Reply")));
    let st = status(&p);
    assert!(
        matches!(
            &st.outcomes[..],
            [
                (_, StepOutcome::Stuck { skipped: true }),
                (_, StepOutcome::Done { .. })
            ]
        ),
        "{:?}",
        st.outcomes
    );
}

#[tokio::test(start_paused = true)]
async fn show_me_answer_comes_from_a_mouse_down_in_the_agents_window() {
    let p = pilot_harness(
        mail_driver(),
        true,
        picker(&[rule("click save", "Save", "click")]),
        PilotConfig::default(),
        None,
    );
    type_in(&p, "click save").await;
    until(|| !stucks(&p.ui).is_empty()).await;
    let (x, y) = frame_of("Flag").center();
    send(
        &p,
        PilotEvent::Stuck {
            agent: "A".into(),
            reply: StuckReply::ShowMe,
        },
    )
    .await;
    // A click in another window is not the answer.
    send(
        &p,
        PilotEvent::Activity {
            win: VAULT,
            kind: ActivityKind::MouseDown,
            x,
            y,
            t_ns: now_ns(),
        },
    )
    .await;
    tokio::time::sleep(ms(50)).await;
    assert!(marks_named(&p.sink, SHOW_ME).is_empty());
    send(
        &p,
        PilotEvent::Activity {
            win: MAIL,
            kind: ActivityKind::MouseDown,
            x,
            y,
            t_ns: now_ns(),
        },
    )
    .await;
    idle(&p).await;
    let shown = marks_named(&p.sink, SHOW_ME);
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0].attrs["label"], "Flag");
    assert_eq!(clicks(&p.fake).len(), 2, "the pilot never clicked Flag");
    let st = status(&p);
    assert!(matches!(
        &st.outcomes[..],
        [(_, StepOutcome::Stuck { skipped: false })]
    ));
}

// ---------------------------------------------------------------- fix round 1

/// Minor 2: with no shell attached there is nobody to answer the card. The step ends Blocked
/// with the card's text instead of waiting until Stop.
#[tokio::test(start_paused = true)]
async fn headless_stuck_card_blocks_instead_of_waiting() {
    let s = step_harness(
        mail_driver(),
        true,
        picker(&[rule("save", "Save", "click")]),
        PilotConfig {
            headless: true,
            ..PilotConfig::default()
        },
    );
    let ctx = s.ctx.clone();
    let task = tokio::spawn(async move { run_step(&ctx, &mail_win(), &intent("save")).await });
    let out = tokio::time::timeout(std::time::Duration::from_secs(30), task)
        .await
        .expect("never waits on the card")
        .unwrap();
    assert_eq!(out, StepOutcome::Blocked(copy::stuck_title("Save")));
    assert_eq!(clicks(&s.fake).len(), 2);
}

/// Minor 8: the same scroll again and again (scrolls seldom change the tree) is not a loop.
#[tokio::test(start_paused = true)]
async fn repeated_scrolls_never_trip_the_loop_card() {
    let s = step_harness(
        mail_driver(),
        false,
        picker(&[rule("scroll", "Body", "scroll")]),
        PilotConfig::default(),
    );
    let scroll = Intent {
        hint: Some(ActionKind::Scroll),
        ..intent("scroll down")
    };
    for _ in 0..4 {
        let ctx = s.ctx.clone();
        let i = scroll.clone();
        let task = tokio::spawn(async move { run_step(&ctx, &mail_win(), &i).await });
        let out = tokio::time::timeout(std::time::Duration::from_secs(30), task)
            .await
            .expect("never waits on a card")
            .unwrap();
        assert!(
            matches!(
                out,
                StepOutcome::Done {
                    action: ActionKind::Scroll,
                    ..
                }
            ),
            "{out:?}"
        );
    }
    assert!(stucks(&s.ui).is_empty());
    let scrolls = s
        .fake
        .calls()
        .iter()
        .filter(|c| matches!(c, DriverCall::Scroll { .. }))
        .count();
    assert_eq!(scrolls, 4);
}
