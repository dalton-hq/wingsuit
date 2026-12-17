//! Task 36: composed text. The LLM's words stream into a text field a whole word at a time,
//! behind the ghost cursor; a refusal or an error puts the field back; Stop stops at once.
//!
//! Hermetic: `FakeLlm`, a delta-exact `DeltaLlm`, `FakeDriver` and `FakeDecider`, on paused time.

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::*;
use wingsuit_hands::ElementRef;
use wingsuit_hands::fake::DriverCall;
use wingsuit_llm::fake::FakeLlm;
use wingsuit_llm::{LlmClient, LlmError, Part, StopReason};
use wingsuit_pilot::agent::AgentInput;
use wingsuit_pilot::commit::Phase;
use wingsuit_pilot::compose::{self, COMPOSE_FAILED, compose_into, is_compose};
use wingsuit_pilot::config::PilotConfig;
use wingsuit_pilot::copy;
use wingsuit_pilot::rollback::Scope;
use wingsuit_pilot::step::{Intent, StepOutcome, run_step};
use wingsuit_proto::messages::Mark;
use wingsuit_proto::screen::ActionKind;

fn body() -> ElementRef {
    ElementRef::from_element(MAIL, &element("Body"))
}

fn intent(text: &str) -> Intent {
    Intent {
        utterance: 1,
        text: text.into(),
        hint: Some(ActionKind::Type),
        dictation: None,
        keys: None,
        phase: Phase::EndOfTurn,
    }
}

fn harness(llm: Arc<wingsuit_llm::router::LlmRouter>) -> S {
    llm_step_harness(
        mail_driver(),
        picker(&[
            rule("note", "Body", "type"),
            rule("button", "Send", "click"),
        ]),
        PilotConfig::default(),
        Some(llm),
        None,
    )
}

/// Words stream (and go in), then the model refuses.
fn refused() -> Script {
    Script {
        deltas: vec!["Sure", " thing", " here"],
        gap: Duration::from_millis(50),
        end: Ok(StopReason::Refusal(None)),
    }
}

#[test]
fn is_compose_rules() {
    for yes in [
        "write a note about lunch",
        "draft a reply to Dana",
        "compose an email to the team",
        "reply with something friendly",
        "say something about the weather",
        "write a reply",
        "leave a note about the deadline",
        "Write A short thank-you",
        // T36 Important 1: the phrase is contained, not a whole word.
        "write an email to Sam about Friday",
        "write an apology to Dana",
        "write me a short bio",
        "write me an intro for the talk",
        "draft an answer to the landlord",
        "write a reply",
        // Fix round 2, Minor 2: one word may stand between "write" and "a".
        "write her a note",
        "write Sam an email",
        // Fix round 3, Minor 4: "draft" + [the|my] + a field noun.
        "draft the email to Sam about Friday",
        "draft reply to Dana",
        "draft my message to the team",
        "Draft the note for Monday",
        // Fix round 4, Minor 2: the verb after "please" or "can you".
        "please draft the email to Sam",
        "can you draft my message to the team",
    ] {
        assert!(is_compose(yes), "{yes}");
    }
    for no in [
        // A quote marker: the user's own words follow, typed as said.
        "write a note saying I'm late",
        "reply that I'm in",
        "draft the message the text is ready",
        // No compose phrase at all.
        "click send",
        "type hello",
        "open notes",
        "rewrite",
        "rewrite all of it",
        // A phrase is whole words: Mail's Drafts mailbox is no compose request.
        "click drafts",
        "open the composer",
        "write about it later",
        // A quote marker still wins: the user's own words follow.
        "write an email saying I'm late",
        "write me a note that says hi",
        // Fix round 2, Minor 2: a draft that is already there is no compose request.
        "delete the draft",
        "save as draft",
        "open the draft",
        "send the draft email",
        "draft",
        // Fix round 4, Minor 2: "draft" after another verb is the noun.
        "delete draft email",
        "send draft reply",
        "open draft email",
        "discard draft message",
    ] {
        assert!(!is_compose(no), "{no}");
    }
}

#[tokio::test(start_paused = true)]
async fn streams_words_into_field() {
    let cloud = Arc::new(DeltaLlm::new(vec![script(&[
        "I'm", " in,", " see", " you",
    ])]));
    let local = Arc::new(DeltaLlm::default());
    let s = harness(llm_router(cloud.clone(), local.clone(), true));

    let n = compose_into(&s.ctx, &body(), "reply that I'm in", "App: Mail")
        .await
        .unwrap();

    let typed = typed(&s.fake);
    let texts: Vec<&str> = typed.iter().map(|(_, t)| t.as_str()).collect();
    assert_eq!(texts.concat(), "I'm in, see you");
    assert_eq!(n, "I'm in, see you".chars().count());
    // Whole words only: every run but the last ends on whitespace, and none starts with it.
    for t in &texts[..texts.len() - 1] {
        assert!(t.ends_with(' '), "{texts:?}");
    }
    for t in &texts {
        assert!(!t.starts_with(' '), "{texts:?}");
    }
    assert!(
        texts.len() >= 3,
        "streamed, not typed at the end: {texts:?}"
    );
    assert!(typed.iter().all(|(tok, _)| *tok == token_of("Body")));
    assert_eq!(
        value_of(&s.fake, "Body").unwrap(),
        "Hi Dana, I'm in, see you"
    );
    // Cloud compose: the compose model, single turn, the context and the request.
    assert_eq!(cloud.models(), vec!["claude-haiku-5-5"]);
    let (_, req) = &cloud.requests()[0];
    assert_eq!(req.messages.len(), 1);
    let Part::Text(text) = &req.messages[0].parts[0] else {
        panic!("text first")
    };
    assert!(text.contains("App: Mail") && text.contains("reply that I'm in"));
    assert!(local.requests().is_empty());
}

#[tokio::test(start_paused = true)]
async fn ghost_cursor_shows_writing_before_first_word() {
    let cloud = Arc::new(DeltaLlm::new(vec![script(&["See", " you", " soon"])]));
    let s = harness(llm_router(cloud, Arc::new(DeltaLlm::default()), true));
    compose_into(&s.ctx, &body(), "say bye", "").await.unwrap();

    let first_type = s
        .fake
        .calls()
        .iter()
        .position(|c| matches!(c, DriverCall::TypeText { .. }))
        .unwrap();
    let at = s.ui.calls_at_cursor.lock().unwrap().clone();
    assert!(
        !at.is_empty() && at[0] <= first_type,
        "{at:?} vs {first_type}"
    );
    let (x, y) = frame_of("Body").center();
    let cursor = cursors(&s.ui).into_iter().next().unwrap();
    let Mark::GhostCursor {
        x: cx,
        y: cy,
        label,
        ..
    } = cursor
    else {
        unreachable!()
    };
    assert_eq!((cx, cy), (x, y));
    assert_eq!(label, format!("A · {}", compose::WRITING));
    assert_eq!(compose::WRITING, "Writing");
}

#[tokio::test(start_paused = true)]
async fn refusal_restores_field_value() {
    // Haiku refuses mid-stream. A refusal is never retried (T36 Minor 3).
    let cloud = Arc::new(DeltaLlm::new(vec![refused(), refused()]));
    let s = harness(llm_router(
        cloud.clone(),
        Arc::new(DeltaLlm::default()),
        true,
    ));

    let err = compose_into(&s.ctx, &body(), "write a note", "")
        .await
        .unwrap_err();
    assert!(matches!(err, LlmError::Refused(_)), "{err:?}");
    // Words went in, and the field was put back with `set_value` to its value from before.
    assert!(!typed(&s.fake).is_empty());
    let sets = set_values(&s.fake);
    assert!(!sets.is_empty());
    assert!(
        sets.iter()
            .all(|(tok, v)| *tok == token_of("Body") && v == "Hi Dana, ")
    );
    assert_eq!(value_of(&s.fake, "Body").unwrap(), "Hi Dana, ");
    assert_eq!(cloud.models(), vec!["claude-haiku-5-5"]);
    assert_eq!(
        COMPOSE_FAILED,
        "I couldn't write that. Say it yourself or try again."
    );
    assert_eq!(bars(&s.ui).last().unwrap().text, COMPOSE_FAILED);
}

#[tokio::test(start_paused = true)]
async fn refusal_before_any_word_types_nothing() {
    // The refusal is read before buffered deltas: text that streamed before it never goes in.
    let early = || Script {
        deltas: vec!["Sure", " thing"],
        gap: Duration::ZERO,
        end: Ok(StopReason::Refusal(None)),
    };
    let cloud = Arc::new(DeltaLlm::new(vec![early(), early()]));
    let s = harness(llm_router(cloud, Arc::new(DeltaLlm::default()), true));
    assert!(
        compose_into(&s.ctx, &body(), "write a note", "")
            .await
            .is_err()
    );
    assert!(typed(&s.fake).is_empty());
    assert!(set_values(&s.fake).is_empty(), "nothing to put back");
    assert_eq!(value_of(&s.fake, "Body").unwrap(), "Hi Dana, ");
}

#[tokio::test(start_paused = true)]
async fn max_tokens_is_a_failure_and_the_retry_can_land() {
    let cloud = Arc::new(DeltaLlm::new(vec![
        Script {
            deltas: vec!["Half", " a"],
            gap: Duration::ZERO,
            end: Ok(StopReason::MaxTokens),
        },
        script(&["All", " good"]),
    ]));
    let s = harness(llm_router(
        cloud.clone(),
        Arc::new(DeltaLlm::default()),
        true,
    ));
    compose_into(&s.ctx, &body(), "write a note", "")
        .await
        .unwrap();
    assert_eq!(value_of(&s.fake, "Body").unwrap(), "Hi Dana, All good");
    assert_eq!(cloud.models(), vec!["claude-haiku-5-5", "claude-opus-5-5"]);
}

#[tokio::test(start_paused = true)]
async fn local_only_uses_local_model_id() {
    let cloud = Arc::new(FakeLlm::new(vec![end_turn("never")]));
    let local = Arc::new(FakeLlm::new(vec![end_turn("On my way")]));
    let s = harness(llm_router(cloud.clone(), local.clone(), false));
    compose_into(&s.ctx, &body(), "write a note", "")
        .await
        .unwrap();
    let models: Vec<String> = local.requests().into_iter().map(|(m, _)| m).collect();
    assert_eq!(models, vec!["qwen3.5:9b"]);
    assert!(cloud.requests().is_empty());
    assert_eq!(value_of(&s.fake, "Body").unwrap(), "Hi Dana, On my way");
}

#[tokio::test(start_paused = true)]
async fn local_only_failure_never_calls_the_cloud() {
    let cloud = Arc::new(FakeLlm::new(vec![end_turn("never")]));
    let local = Arc::new(FakeLlm::new(vec![
        Err(LlmError::Http("ollama down".into())),
        Err(LlmError::Http("ollama down".into())),
    ]));
    let s = harness(llm_router(cloud.clone(), local.clone(), false));
    assert!(
        compose_into(&s.ctx, &body(), "write a note", "")
            .await
            .is_err()
    );
    // The retry stays local: `local_compose`, never Anthropic.
    let models: Vec<String> = local.requests().into_iter().map(|(m, _)| m).collect();
    assert_eq!(models, vec!["qwen3.5:9b", "qwen3.5:9b"]);
    assert!(cloud.requests().is_empty());
    assert!(typed(&s.fake).is_empty());
}

#[tokio::test(start_paused = true)]
async fn stop_after_two_words_types_nothing_more() {
    let cloud = Arc::new(DeltaLlm::new(vec![Script {
        deltas: vec!["I'm", " in,", " see", " you", " there", " soon"],
        gap: Duration::from_millis(100),
        end: Ok(StopReason::EndTurn),
    }]));
    let s = harness(llm_router(cloud, Arc::new(DeltaLlm::default()), true));
    let ctx = s.ctx.clone();
    let task = tokio::spawn(async move { compose_into(&ctx, &body(), "write a note", "").await });
    until(|| typed(&s.fake).len() == 2).await;
    s.ctx.cancel.cancel();
    let _ = task.await.unwrap();
    tokio::time::sleep(Duration::from_secs(2)).await;

    assert_eq!(typed(&s.fake).len(), 2, "nothing typed after Stop");
    assert!(set_values(&s.fake).is_empty(), "the field is left as it is");
    // "undo that" (a later request) can still put it back: the value from before is logged.
    assert_eq!(s.ctx.undo.lock().await.len(), 1);
}

#[tokio::test(start_paused = true)]
async fn undo_that_restores_a_composed_field() {
    let cloud = Arc::new(DeltaLlm::new(vec![script(&["Running", " late"])]));
    let s = harness(llm_router(cloud, Arc::new(DeltaLlm::default()), true));
    s.ctx.undo.lock().await.begin_task();
    s.ctx.undo.lock().await.begin_step();
    compose_into(&s.ctx, &body(), "write a note", "")
        .await
        .unwrap();
    assert_eq!(value_of(&s.fake, "Body").unwrap(), "Hi Dana, Running late");

    let report = s
        .ctx
        .undo
        .lock()
        .await
        .rollback(&s.ctx, Scope::LastStep)
        .await;
    assert_eq!(report.undone, 1);
    assert_eq!(value_of(&s.fake, "Body").unwrap(), "Hi Dana, ");
}

#[tokio::test(start_paused = true)]
async fn compose_step_types_into_the_picked_field() {
    let cloud = Arc::new(DeltaLlm::new(vec![script(&["Lunch", " at", " noon?"])]));
    let s = harness(llm_router(
        cloud.clone(),
        Arc::new(DeltaLlm::default()),
        true,
    ));
    let out = run_step(&s.ctx, &mail_win(), &intent("write a note about lunch")).await;
    assert!(
        matches!(&out, StepOutcome::Done { action: ActionKind::Type, label, .. } if label == "Body"),
        "{out:?}"
    );
    assert_eq!(
        value_of(&s.fake, "Body").unwrap(),
        "Hi Dana, Lunch at noon?"
    );
    // The context names the window; the instruction is the user's words.
    let (_, req) = &cloud.requests()[0];
    let Part::Text(text) = &req.messages[0].parts[0] else {
        panic!()
    };
    assert!(text.contains("Re: Thursday"), "{text}");
    assert!(text.contains("write a note about lunch"), "{text}");
    // No click: the words went straight in.
    assert!(clicks(&s.fake).is_empty());
}

#[tokio::test(start_paused = true)]
async fn compose_asks_when_the_pick_is_not_a_text_field() {
    let cloud = Arc::new(DeltaLlm::new(vec![script(&["Never"])]));
    let s = harness(llm_router(
        cloud.clone(),
        Arc::new(DeltaLlm::default()),
        true,
    ));
    let ctx = s.ctx.clone();
    let task = tokio::spawn(async move {
        run_step(&ctx, &mail_win(), &intent("say something about the button")).await
    });
    until(|| {
        s.ui.rec
            .marks()
            .iter()
            .any(|m| matches!(m, Mark::Badges { .. }))
    })
    .await;
    s.tx.send(AgentInput::Skip).await.unwrap();
    assert_eq!(task.await.unwrap(), StepOutcome::Asked { answered: false });
    assert!(typed(&s.fake).is_empty());
    assert!(clicks(&s.fake).is_empty());
    assert!(cloud.requests().is_empty(), "no model call for a button");
}

#[tokio::test(start_paused = true)]
async fn compose_into_a_blackout_window_sends_nothing() {
    let cloud = Arc::new(FakeLlm::new(vec![end_turn("never")]));
    let s = harness(llm_router(
        cloud.clone(),
        Arc::new(DeltaLlm::default()),
        true,
    ));
    let vault_field = ElementRef::from_element(VAULT, &vault().elements[0]);
    assert!(
        compose_into(&s.ctx, &vault_field, "write a note", "secret")
            .await
            .is_err()
    );
    assert!(cloud.requests().is_empty());
    assert!(typed(&s.fake).is_empty());
}

#[tokio::test(start_paused = true)]
async fn custom_instructions_follow_the_stable_prompt() {
    let cloud = Arc::new(FakeLlm::new(vec![end_turn("Ok")]));
    let s = llm_step_harness(
        mail_driver(),
        picker(&[]),
        PilotConfig {
            instructions: "Sign every note with -- D.".into(),
            ..PilotConfig::default()
        },
        Some(llm_router(
            cloud.clone() as Arc<dyn LlmClient>,
            Arc::new(DeltaLlm::default()),
            true,
        )),
        None,
    );
    compose_into(&s.ctx, &body(), "write a note", "")
        .await
        .unwrap();
    let (_, req) = &cloud.requests()[0];
    assert!(req.system.starts_with(compose::PROMPT));
    assert!(req.system.ends_with("Sign every note with -- D."));
}

/// A harness whose Body field's value cannot be read.
fn unreadable_body_harness(cloud: Arc<DeltaLlm>) -> S {
    let fake = mail_driver();
    let mut win = fake.snapshot_of(MAIL).unwrap();
    for e in &mut win.elements {
        if e.label == "Body" {
            e.value = None;
        }
    }
    fake.add_window(win);
    llm_step_harness(
        fake,
        picker(&[rule("note", "Body", "type")]),
        PilotConfig::default(),
        Some(llm_router(cloud, Arc::new(DeltaLlm::default()), true)),
        None,
    )
}

/// A value that could not be read is never guessed: a failure puts nothing back (not "").
#[tokio::test(start_paused = true)]
async fn a_failure_never_blanks_a_field_it_could_not_read() {
    let s = unreadable_body_harness(Arc::new(DeltaLlm::new(vec![refused(), refused()])));
    compose_into(&s.ctx, &body(), "write a note", "")
        .await
        .unwrap_err();
    assert!(!typed(&s.fake).is_empty(), "words went in");
    assert!(set_values(&s.fake).is_empty(), "{:?}", set_values(&s.fake));
}

/// "undo that" cannot put back a value it never knew: it says so and writes nothing.
#[tokio::test(start_paused = true)]
async fn undo_of_a_compose_into_an_unreadable_field_writes_nothing() {
    let s = unreadable_body_harness(Arc::new(DeltaLlm::new(vec![script(&["Running", " late"])])));
    s.ctx.undo.lock().await.begin_task();
    s.ctx.undo.lock().await.begin_step();
    compose_into(&s.ctx, &body(), "write a note", "")
        .await
        .unwrap();
    let report = s
        .ctx
        .undo
        .lock()
        .await
        .rollback(&s.ctx, Scope::LastStep)
        .await;
    assert_eq!(report.undone, 0, "{report:?}");
    assert_eq!(report.not_undone, ["Body"], "{report:?}");
    assert!(set_values(&s.fake).is_empty(), "{:?}", set_values(&s.fake));
}

/// T36 Important 3: the model fails after the first word, in a field whose value could not be
/// read. Nothing can put it back, so no retry types after it: the step says some text was left,
/// and "undo that" knows of it (it cannot be undone).
#[tokio::test(start_paused = true)]
async fn a_failed_compose_into_an_unreadable_field_is_not_retried() {
    let failing = Script {
        deltas: vec!["I'm", " in,", " see"],
        gap: Duration::from_millis(50),
        end: Err(LlmError::Http("overloaded".into())),
    };
    let cloud = Arc::new(DeltaLlm::new(vec![failing, script(&["Sounds", " good"])]));
    let s = unreadable_body_harness(cloud.clone());
    s.ctx.undo.lock().await.begin_task();
    let out = run_step(&s.ctx, &mail_win(), &intent("write a note about lunch")).await;
    assert_eq!(out, StepOutcome::Failed(copy::COMPOSE_PARTIAL.to_string()));
    assert_eq!(
        copy::COMPOSE_PARTIAL,
        "I couldn't finish writing that. Some text was left in the field."
    );
    assert!(!typed(&s.fake).is_empty(), "words went in");
    assert_eq!(cloud.requests().len(), 1, "never retried");
    assert!(set_values(&s.fake).is_empty());
    let bar = bars(&s.ui).last().cloned().unwrap();
    assert_eq!(bar.text, copy::COMPOSE_PARTIAL);
    let report = s
        .ctx
        .undo
        .lock()
        .await
        .rollback(&s.ctx, Scope::LastStep)
        .await;
    assert_eq!(report.not_undone, vec!["Body".to_string()]);
    assert!(set_values(&s.fake).is_empty());
}

/// How a restore can fail: the driver errors, or it answers but the value did not land.
#[derive(Clone, Copy, Debug)]
enum RestoreFails {
    Err,
    NotOk,
}

/// Fix round 2, Important 1: the field reads, but putting it back fails. Words are in it, so
/// another model's words would go in after them: no retry, "undo that" knows of the step, and
/// the bar says some text was left. Both failure shapes: an error, and an outcome not `ok`.
#[tokio::test(start_paused = true)]
async fn a_failed_restore_after_words_went_in_is_not_retried() {
    for shape in [RestoreFails::Err, RestoreFails::NotOk] {
        let failing = Script {
            deltas: vec!["I'm", " in,", " see"],
            gap: Duration::from_millis(50),
            end: Err(LlmError::Http("overloaded".into())),
        };
        let cloud = Arc::new(DeltaLlm::new(vec![failing, script(&["Sounds", " good"])]));
        let s = harness(llm_router(
            cloud.clone(),
            Arc::new(DeltaLlm::default()),
            true,
        ));
        match shape {
            RestoreFails::Err => s.fake.fail_on(
                "set_value",
                wingsuit_hands::DriverError::Protocol("AXValue is read-only".into()),
            ),
            RestoreFails::NotOk => s.fake.refuse_nth("set_value", 1),
        }
        s.ctx.undo.lock().await.begin_task();
        let out = run_step(&s.ctx, &mail_win(), &intent("write a note about lunch")).await;
        assert_eq!(
            out,
            StepOutcome::Failed(copy::COMPOSE_PARTIAL.to_string()),
            "{shape:?}"
        );
        assert!(!typed(&s.fake).is_empty(), "{shape:?}: words went in");
        assert_eq!(set_values(&s.fake).len(), 1, "{shape:?}: one restore tried");
        assert_eq!(cloud.requests().len(), 1, "{shape:?}: never retried");
        assert!(
            !value_of(&s.fake, "Body").unwrap().contains("Sounds"),
            "{shape:?}"
        );
        let bar = bars(&s.ui).last().cloned().unwrap();
        assert_eq!(bar.text, copy::COMPOSE_PARTIAL, "{shape:?}");
        assert_eq!(
            s.ctx.undo.lock().await.len(),
            1,
            "{shape:?}: logged for undo"
        );
    }
}

/// T36 Minor 1: a Stop during compose ends the step as `Cancelled` (not a finished step), and
/// the "Writing" cursor is taken down, as any stopped step's is.
#[tokio::test(start_paused = true)]
async fn stop_during_compose_is_cancelled_and_clears_the_cursor() {
    let cloud = Arc::new(DeltaLlm::new(vec![Script {
        deltas: vec!["I'm", " in,", " see", " you", " there", " soon"],
        gap: Duration::from_millis(100),
        end: Ok(StopReason::EndTurn),
    }]));
    let s = harness(llm_router(cloud, Arc::new(DeltaLlm::default()), true));
    let ctx = s.ctx.clone();
    let task = tokio::spawn(async move {
        run_step(&ctx, &mail_win(), &intent("write a note about lunch")).await
    });
    until(|| typed(&s.fake).len() == 2).await;
    s.ctx.cancel.cancel();
    assert_eq!(task.await.unwrap(), StepOutcome::Cancelled);
    let msgs = s.ui.rec.msgs();
    let cursor = msgs
        .iter()
        .find_map(|m| match m {
            wingsuit_proto::messages::CoreMsg::OverlayDraw {
                id,
                mark: Mark::GhostCursor { .. },
                ..
            } => Some(*id),
            _ => None,
        })
        .expect("a cursor");
    assert!(
        msgs.iter().any(|m| matches!(
            m,
            wingsuit_proto::messages::CoreMsg::OverlayClear { id: Some(i) } if *i == cursor
        )),
        "the cursor is cleared"
    );
}

/// T36 Minor 3: a refusal is never retried on another model (a `reasoning_extraction` refusal
/// must not be, and a refusal carries no category to tell it apart).
#[tokio::test(start_paused = true)]
async fn a_refusal_is_never_retried() {
    for refusal in [
        Ok(StopReason::Refusal(None)),
        Err(LlmError::Refused(Some("reasoning_extraction".into()))),
    ] {
        let cloud = Arc::new(DeltaLlm::new(vec![
            Script {
                deltas: vec![],
                gap: Duration::ZERO,
                end: refusal,
            },
            script(&["All", " good"]),
        ]));
        let s = harness(llm_router(
            cloud.clone(),
            Arc::new(DeltaLlm::default()),
            true,
        ));
        let res = compose_into(&s.ctx, &body(), "write a note", "").await;
        assert!(res.is_err(), "{res:?}");
        assert_eq!(cloud.requests().len(), 1, "never retried");
        assert!(typed(&s.fake).is_empty());
    }
}

/// T36 Minor 7: called directly, compose never streams into something that takes no text.
#[tokio::test(start_paused = true)]
async fn compose_into_refuses_a_button() {
    let cloud = Arc::new(DeltaLlm::new(vec![script(&["Hello"])]));
    let s = harness(llm_router(
        cloud.clone(),
        Arc::new(DeltaLlm::default()),
        true,
    ));
    let send = ElementRef::from_element(MAIL, &element("Send"));
    let res = compose_into(&s.ctx, &send, "write a note", "").await;
    assert!(res.is_err(), "{res:?}");
    assert!(cloud.requests().is_empty());
    assert!(typed(&s.fake).is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_model_too_big_for_this_mac_is_named_in_the_bar_and_not_retried() {
    let msg = "qwen3.5:9b needs about 6 GB of memory, more than this 16 GB Mac can spare for one model. Pick a smaller local model (such as qwen3.5:4b) in Settings.";
    let too_big = || Script {
        deltas: vec![],
        gap: Duration::from_millis(10),
        end: Err(LlmError::NotEnoughMemory(msg.into())),
    };
    let local = Arc::new(DeltaLlm::new(vec![too_big(), too_big()]));
    let s = harness(llm_router(
        Arc::new(DeltaLlm::default()),
        local.clone(),
        false,
    ));
    let err = compose_into(&s.ctx, &body(), "write a note", "")
        .await
        .unwrap_err();
    assert!(matches!(err, LlmError::NotEnoughMemory(_)), "{err:?}");
    // The same model would be refused again: one try, and the bar says what to do.
    assert_eq!(local.models().len(), 1);
    assert!(typed(&s.fake).is_empty());
    assert_eq!(bars(&s.ui).last().unwrap().text, msg);
}
