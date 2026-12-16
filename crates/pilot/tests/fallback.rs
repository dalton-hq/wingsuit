//! Task 36: the LLM as a fallback. An unsure pick asks the Plan role (accepted only within the
//! picker's top 3); a request the rules cannot split is split by the LLM; Holo's and Claude's
//! points map to window points; a step about to show the Stuck card asks the Deep role first.
//!
//! Hermetic: `FakeLlm`, `FakeDriver` and `FakeDecider`, on paused time.

mod common;

use std::sync::Arc;

use common::*;
use serde_json::{Value, json};
use wingsuit_eyes::candidates::{self, Candidate, CandidateList};
use wingsuit_llm::fake::FakeLlm;
use wingsuit_llm::{LlmError, LlmRequest, Part};
use wingsuit_pilot::agent::AgentInput;
use wingsuit_pilot::commit::Phase;
use wingsuit_pilot::compose;
use wingsuit_pilot::config::PilotConfig;
use wingsuit_pilot::fallback::{self, llm_pick};
use wingsuit_pilot::plan::{self, split_with_llm};
use wingsuit_pilot::step::{Intent, StepOutcome, run_step};
use wingsuit_pilot::vision::{self, claude_point, holo_point};
use wingsuit_proto::messages::Mark;
use wingsuit_proto::screen::{ActionKind, Rect};

fn intent(text: &str, hint: Option<ActionKind>) -> Intent {
    Intent {
        utterance: 1,
        text: text.into(),
        hint,
        dictation: None,
        keys: None,
        phase: Phase::EndOfTurn,
    }
}

fn list(scores: &[f32]) -> CandidateList {
    CandidateList {
        win: MAIL,
        items: scores
            .iter()
            .enumerate()
            .map(|(i, s)| Candidate {
                n: i as u32 + 1,
                element_idx: i as u32,
                score: *s,
                line: format!("{}. btn \"Item {}\"", i + 1, i + 1),
            })
            .collect(),
    }
}

fn json_answer(v: Value) -> Result<wingsuit_llm::LlmResponse, LlmError> {
    end_turn(&v.to_string())
}

/// Every property name anywhere in a JSON schema.
fn property_names(schema: &Value, out: &mut Vec<String>) {
    match schema {
        Value::Object(map) => {
            if let Some(Value::Object(props)) = map.get("properties") {
                out.extend(props.keys().cloned());
            }
            for v in map.values() {
                property_names(v, out);
            }
        }
        Value::Array(items) => items.iter().for_each(|v| property_names(v, out)),
        _ => {}
    }
}

fn no_reasoning_fields(req: &LlmRequest) {
    let mut names = Vec::new();
    property_names(req.json_schema.as_ref().expect("a schema"), &mut names);
    for name in names {
        let n = name.to_lowercase();
        for bad in ["reasoning", "rationale", "thinking", "trace"] {
            assert!(!n.contains(bad), "schema field {name}");
        }
    }
}

fn n_of(transcript: &str, hint: Option<ActionKind>, label: &str) -> u32 {
    let l = candidates::build(&mail(), transcript, hint, 40);
    l.items
        .iter()
        .find(|c| c.line.contains(&format!("\"{label}\"")))
        .unwrap()
        .n
}

// ---------------------------------------------------------------- llm pick

#[tokio::test(start_paused = true)]
async fn llm_pick_accepted_only_in_top3() {
    // Top 3 by score: 2 (0.9), 4 (0.7), 3 (0.5). Number 1 leads the list but scores low.
    let l = list(&[0.1, 0.9, 0.5, 0.7, 0.2]);
    let cases = [
        (json!({"n": 4}), Some(4)),
        (json!({"n": 2}), Some(2)),
        (json!({"n": 1}), None),
        (json!({"n": 5}), None),
        (json!({"n": 9}), None),
        (json!({"n": null}), None),
    ];
    for (answer, want) in cases {
        let local = Arc::new(FakeLlm::new(vec![json_answer(answer.clone())]));
        let router = llm_router(Arc::new(FakeLlm::new(vec![])), local.clone(), false);
        assert_eq!(llm_pick(&router, "click item", &l).await, want, "{answer}");
        let (model, req) = &local.requests()[0];
        assert_eq!(model, "qwen3.5:9b", "the Plan role");
        assert_eq!(req.messages.len(), 1);
        no_reasoning_fields(req);
        assert_eq!(
            req.json_schema,
            Some(json!({
                "type": "object",
                "properties": {"n": {"anyOf": [{"type": "integer"}, {"type": "null"}]}},
                "required": ["n"],
                "additionalProperties": false
            }))
        );
    }
    // A failed call is no pick.
    let local = Arc::new(FakeLlm::new(vec![Err(LlmError::Timeout)]));
    let router = llm_router(Arc::new(FakeLlm::new(vec![])), local, false);
    assert_eq!(llm_pick(&router, "click item", &l).await, None);
}

#[tokio::test(start_paused = true)]
async fn unsure_pick_takes_the_llm_answer_in_top3() {
    let flag = n_of("click flag", Some(ActionKind::Click), "Flag");
    let cloud = Arc::new(FakeLlm::new(vec![json_answer(json!({"n": flag}))]));
    let s = llm_step_harness(
        mail_driver(),
        unsure_picker(&[rule("flag", "Save", "click")], 0.3),
        PilotConfig::default(),
        Some(llm_router(
            cloud.clone(),
            Arc::new(FakeLlm::new(vec![])),
            true,
        )),
        None,
    );
    let out = run_step(
        &s.ctx,
        &mail_win(),
        &intent("click flag", Some(ActionKind::Click)),
    )
    .await;
    assert!(
        matches!(&out, StepOutcome::Done { label, .. } if label == "Flag"),
        "{out:?}"
    );
    assert_eq!(clicks(&s.fake), vec![token_of("Flag")]);
    assert_eq!(cloud.requests()[0].0, "claude-opus-5-5", "the Plan role");
}

#[tokio::test(start_paused = true)]
async fn unsure_pick_outside_top3_is_not_taken() {
    // "Body" is last by score for "click flag": not in the top 3. The LLM's answer is dropped,
    // and the picker's own pick is tried and checked instead of asking (ruling 3).
    let body = n_of("click flag", Some(ActionKind::Click), "Body");
    let cloud = Arc::new(FakeLlm::new(vec![json_answer(json!({"n": body}))]));
    let s = llm_step_harness(
        mail_driver(),
        unsure_picker(&[rule("flag", "Save", "click")], 0.3),
        PilotConfig::default(),
        Some(llm_router(
            cloud.clone(),
            Arc::new(FakeLlm::new(vec![])),
            true,
        )),
        None,
    );
    let out = run_step(
        &s.ctx,
        &mail_win(),
        &intent("click flag", Some(ActionKind::Click)),
    )
    .await;
    assert!(
        matches!(&out, StepOutcome::Done { label, .. } if label == "Save"),
        "{out:?}"
    );
    assert_eq!(clicks(&s.fake), vec![token_of("Save")], "never Body");
    assert!(
        !s.ui
            .rec
            .marks()
            .iter()
            .any(|m| matches!(m, Mark::Badges { .. })),
        "no ask"
    );
    assert_eq!(cloud.requests().len(), 1);
}

/// Ruling 3: asking is the last resort, so even a very unsure pick (below 0.2) gets the LLM's
/// second opinion. Here the LLM has none either, and vision cannot look (the window is not
/// leased), so the safe pick is guessed; that guess does nothing visible (a real AXPress), nor
/// does the next one: then it asks.
#[tokio::test(start_paused = true)]
async fn very_unsure_pick_asks_after_the_llm_and_the_guesses() {
    let cloud = Arc::new(FakeLlm::new(vec![json_answer(json!({"n": null}))]));
    let s = llm_step_harness_with(
        mail_driver(),
        true,
        unsure_picker(&[rule("flag", "Save", "click")], 0.1),
        PilotConfig::default(),
        Some(llm_router(
            cloud.clone(),
            Arc::new(FakeLlm::new(vec![])),
            true,
        )),
        None,
    );
    let ctx = s.ctx.clone();
    let task = tokio::spawn(async move {
        run_step(
            &ctx,
            &mail_win(),
            &intent("click flag", Some(ActionKind::Click)),
        )
        .await
    });
    until(|| {
        s.ui.rec
            .marks()
            .iter()
            .any(|m| matches!(m, Mark::Badges { .. }))
    })
    .await;
    assert_eq!(clicks(&s.fake).len(), 2, "two guesses before the ask");
    s.tx.send(AgentInput::Skip).await.unwrap();
    assert_eq!(task.await.unwrap(), StepOutcome::Asked { answered: false });
    assert_eq!(cloud.requests().len(), 1, "below 0.2 the LLM is asked too");
}

// ---------------------------------------------------------------- plan split

#[tokio::test(start_paused = true)]
async fn split_with_llm_schema_has_no_reasoning_field() {
    let local = Arc::new(FakeLlm::new(vec![json_answer(json!({"steps": [
        {"app": "Mail", "instruction": "find the invoice from Acme"},
        {"app": null, "instruction": "reply that it's paid"}
    ]}))]));
    let router = llm_router(Arc::new(FakeLlm::new(vec![])), local.clone(), false);
    let tasks = split_with_llm(&router, "find the invoice from Acme and say it's paid").await;
    assert_eq!(tasks.len(), 2);
    assert_eq!(tasks[0].text, "find the invoice from Acme");
    assert_eq!(tasks[0].app_hint.as_deref(), Some("Mail"));
    assert_eq!(tasks[1].text, "reply");
    assert_eq!(tasks[1].dictation.as_deref(), Some("it's paid"));

    let (model, req) = &local.requests()[0];
    assert_eq!(model, "qwen3.5:9b");
    no_reasoning_fields(req);
    assert_eq!(
        req.json_schema,
        Some(json!({
            "type": "object",
            "properties": {
                "steps": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "app": {"anyOf": [{"type": "string"}, {"type": "null"}]},
                            "instruction": {"type": "string"}
                        },
                        "required": ["app", "instruction"],
                        "additionalProperties": false
                    }
                }
            },
            "required": ["steps"],
            "additionalProperties": false
        }))
    );
    // A failed or malformed answer is no split: the rule split stands.
    let bad = Arc::new(FakeLlm::new(vec![end_turn("not json")]));
    let router = llm_router(Arc::new(FakeLlm::new(vec![])), bad, false);
    assert!(split_with_llm(&router, "x").await.is_empty());
}

#[test]
fn llm_split_only_for_one_task_with_two_verbs() {
    let one = |t: &str| plan::split(&wingsuit_pilot::spans::segment(t));
    let text = "save the draft before you send it";
    assert!(plan::needs_llm_split(&one(text), text));
    let text = "save the draft";
    assert!(!plan::needs_llm_split(&one(text), text));
    let text = "open notes and type hello";
    assert!(!plan::needs_llm_split(&one(text), text), "{:?}", one(text));
    // A verb right after another verb, or after "the", names a button: one command.
    for text in [
        "click reply",
        "press send",
        "click the reply button",
        "hit the send button",
    ] {
        assert!(!plan::needs_llm_split(&one(text), text), "{text}");
    }
}

#[tokio::test(start_paused = true)]
async fn pilot_splits_with_the_llm_when_the_rules_cannot() {
    let cloud = Arc::new(FakeLlm::new(vec![json_answer(json!({"steps": [
        {"app": null, "instruction": "save"},
        {"app": null, "instruction": "click flag"}
    ]}))]));
    let (_tx, rx) = tokio::sync::watch::channel(llm_router(
        cloud.clone(),
        Arc::new(FakeLlm::new(vec![])),
        true,
    ));
    let p = llm_pilot_harness(
        mail_driver(),
        picker(&[rule("flag", "Flag", "click"), rule("save", "Save", "click")]),
        PilotConfig::default(),
        rx,
    );
    type_in(&p, "save the draft before you send it").await;
    idle(&p).await;
    assert_eq!(clicks(&p.fake), vec![token_of("Save"), token_of("Flag")]);
    assert_eq!(cloud.requests()[0].0, "claude-opus-5-5");
}

// ---------------------------------------------------------------- points

#[test]
fn holo_point_variants() {
    let frame = Rect {
        x: 100.0,
        y: 50.0,
        w: 800.0,
        h: 600.0,
    };
    let want = (100.0 + 0.503 * 800.0, 50.0 + 0.848 * 600.0);
    for raw in [
        "[503, 848]",
        r#"{"point": [503, 848]}"#,
        r#"{"point_2d": [503, 848]}"#,
        r#"{"point_2d": [503, 848]};"#,
        " {\"point_2d\": [503,848]} ; ",
    ] {
        let (x, y) = holo_point(raw, frame).unwrap_or_else(|| panic!("{raw}"));
        assert!(
            (x - want.0).abs() < 1e-9 && (y - want.1).abs() < 1e-9,
            "{raw}"
        );
    }
    for bad in ["", "nothing", "[503]", r#"{"box": [1, 2]}"#, "[1200, 5]"] {
        assert_eq!(holo_point(bad, frame), None, "{bad}");
    }
}

#[test]
fn claude_point_scales() {
    let frame = Rect {
        x: 10.0,
        y: 20.0,
        w: 800.0,
        h: 600.0,
    };
    // A 2x Retina capture of an 800x600-pt window: image px are half points.
    assert_eq!(
        claude_point((800.0, 600.0), (1600, 1200), frame),
        (410.0, 320.0)
    );
    assert_eq!(claude_point((0.0, 0.0), (1600, 1200), frame), (10.0, 20.0));
    // Downscaled to fit: still maps to the window.
    let (x, y) = claude_point((1190.0, 773.0), (2380, 1546), frame);
    assert!((x - 410.0).abs() < 1e-9 && (y - 320.0).abs() < 1e-9);
}

#[test]
fn prompts_are_long_and_stable() {
    for (name, p) in [
        ("compose", compose::PROMPT),
        ("plan", plan::PLAN_PROMPT),
        ("pick", fallback::PICK_PROMPT),
        ("deep", vision::DEEP_PROMPT),
    ] {
        // ≥ 512 tokens to be cached: about 4 characters a token in English prose.
        assert!(p.len() >= 2600, "{name}: {} chars", p.len());
        assert!(p.split_whitespace().count() >= 400, "{name}");
    }
}

// ---------------------------------------------------------------- deep think on stuck

#[tokio::test(start_paused = true)]
async fn deep_think_before_stuck_card() {
    let fake = mail_driver();
    // Flag is what works: clicking it changes the window.
    fake.on_click(&token_of("Flag"), |snap| snap.info.title = "Flagged".into());
    let flag = n_of("save", None, "Flag");
    let cloud = Arc::new(FakeLlm::new(vec![json_answer(
        json!({"n": flag, "x": null, "y": null}),
    )]));
    let s = llm_step_harness_with(
        fake.clone(),
        true,
        picker(&[rule("save", "Save", "click")]),
        PilotConfig {
            capture_only_leased: false,
            ..PilotConfig::default()
        },
        Some(llm_router(
            cloud.clone(),
            Arc::new(FakeLlm::new(vec![])),
            true,
        )),
        None,
    );
    let out = run_step(&s.ctx, &mail_win(), &intent("save", None)).await;
    assert!(
        matches!(&out, StepOutcome::Done { label, .. } if label == "Flag"),
        "{out:?}"
    );
    assert_eq!(
        clicks(&s.fake),
        vec![token_of("Save"), token_of("Save"), token_of("Flag")]
    );
    assert!(stucks(&s.ui).is_empty(), "no card: deep think found it");
    let (model, req) = &cloud.requests()[0];
    assert_eq!(model, "claude-fable-5-2", "the Deep role");
    // Single turn, the screenshot and the numbered list.
    assert_eq!(req.messages.len(), 1);
    assert!(
        req.messages[0]
            .parts
            .iter()
            .any(|p| matches!(p, Part::ImagePng(_)))
    );
    assert!(
        req.messages[0]
            .parts
            .iter()
            .any(|p| matches!(p, Part::Text(t) if t.contains(&format!("{flag}. button \"Flag\""))))
    );
    no_reasoning_fields(req);
}

#[tokio::test(start_paused = true)]
async fn deep_think_never_repeats_the_failed_click() {
    let fake = mail_driver();
    let save = n_of("save", None, "Save");
    let cloud = Arc::new(FakeLlm::new(vec![json_answer(
        json!({"n": save, "x": null, "y": null}),
    )]));
    let s = llm_step_harness_with(
        fake.clone(),
        true,
        picker(&[rule("save", "Save", "click")]),
        PilotConfig::default(),
        Some(llm_router(
            cloud.clone(),
            Arc::new(FakeLlm::new(vec![])),
            true,
        )),
        None,
    );
    let c = s.ctx.clone();
    let task = tokio::spawn(async move { run_step(&c, &mail_win(), &intent("save", None)).await });
    until(|| !stucks(&s.ui).is_empty()).await;
    assert_eq!(clicks(&fake), vec![token_of("Save"), token_of("Save")]);
    assert_eq!(cloud.requests().len(), 1, "asked once");
    // Unleased: no screenshot went with it.
    assert!(
        !cloud.requests()[0].1.messages[0]
            .parts
            .iter()
            .any(|p| matches!(p, Part::ImagePng(_)))
    );
    assert_eq!(captures(&fake), 0);
    s.tx.send(AgentInput::Skip).await.unwrap();
    assert_eq!(task.await.unwrap(), StepOutcome::Stuck { skipped: true });
}

// ---------------------------------------------------------------- a swapped target's risk

/// T36 Minor 2: the picker scored its own pick (Save) as high risk; the LLM's second opinion
/// takes Flag instead. Flag is scored by its own label's rule floor, never by Save's score: it
/// fires with no countdown.
#[tokio::test(start_paused = true)]
async fn an_llm_pick_never_keeps_the_risk_score_of_another_element() {
    let flag = n_of("click flag", Some(ActionKind::Click), "Flag");
    let cloud = Arc::new(FakeLlm::new(vec![json_answer(json!({"n": flag}))]));
    let s = llm_step_harness(
        mail_driver(),
        picker_tuned(
            &[rule("flag", "Save", "click")],
            Tune {
                p: 0.3,
                risk_level: 4,
                ..Tune::default()
            },
        ),
        PilotConfig::default(),
        Some(llm_router(
            cloud.clone(),
            Arc::new(FakeLlm::new(vec![])),
            true,
        )),
        None,
    );
    let out = run_step(
        &s.ctx,
        &mail_win(),
        &intent("click flag", Some(ActionKind::Click)),
    )
    .await;
    assert!(
        matches!(&out, StepOutcome::Done { label, .. } if label == "Flag"),
        "{out:?}"
    );
    assert_eq!(confirms(&s.ui), 0, "scored as Flag, not as Save");
    assert_eq!(clicks(&s.fake), vec![token_of("Flag")]);
}

/// The same for deep think's element: it is scored by its own label. "Delete draft" is Risky
/// by the rule floor, so it counts down, though the failed pick was safe.
#[tokio::test(start_paused = true)]
async fn deep_thinks_element_is_scored_by_its_own_label() {
    let fake = mail_driver();
    let mut m = mail();
    m.elements
        .push(el(6, "AXButton", "Delete draft", r(500.0, 20.0)));
    fake.add_window(m.clone());
    fake.on_click("m:6", |snap| snap.info.title = "Deleted".into());
    let list = candidates::build(&m, "save", None, PilotConfig::default().max_pick);
    let delete = list
        .items
        .iter()
        .find(|c| c.line.contains("\"Delete draft\""))
        .unwrap()
        .n;
    let cloud = Arc::new(FakeLlm::new(vec![json_answer(
        json!({"n": delete, "x": null, "y": null}),
    )]));
    let s = llm_step_harness_with(
        fake.clone(),
        true,
        picker(&[rule("save", "Save", "click")]),
        PilotConfig::default(),
        Some(llm_router(
            cloud.clone(),
            Arc::new(FakeLlm::new(vec![])),
            true,
        )),
        None,
    );
    let ctx = s.ctx.clone();
    let task =
        tokio::spawn(async move { run_step(&ctx, &mail_win(), &intent("save", None)).await });
    until(|| confirms(&s.ui) > 0 || clicks(&fake).len() > 2).await;
    assert_eq!(clicks(&fake).len(), 2, "no click before the countdown");
    let out = task.await.unwrap();
    assert!(
        matches!(&out, StepOutcome::Done { label, .. } if label == "Delete draft"),
        "{out:?}"
    );
    assert_eq!(clicks(&fake).last().map(String::as_str), Some("m:6"));
}
