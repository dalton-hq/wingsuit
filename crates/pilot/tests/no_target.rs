//! An unrelated foreground window is not a set of possible answers to a request.

mod common;

use std::sync::Arc;

use common::*;
use wingsuit_hands::fake::FakeDriver;
use wingsuit_llm::fake::FakeLlm;
use wingsuit_pilot::agent::AgentInput;
use wingsuit_pilot::commit::Phase;
use wingsuit_pilot::config::PilotConfig;
use wingsuit_pilot::spans::{SpanLabel, segment};
use wingsuit_pilot::step::{Intent, StepOutcome, run_step};
use wingsuit_proto::messages::{Badge, Mark};
use wingsuit_proto::screen::{ActionKind, WindowInfo};
use wingsuit_trace::names;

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

fn dictation(text: &str) -> Intent {
    Intent {
        hint: Some(ActionKind::Type),
        dictation: Some(text.into()),
        ..intent(text)
    }
}

fn editor(confidence: f32, replies: Option<&[&str]>) -> (S, WindowInfo) {
    editor_with_action(confidence, replies, "click")
}

fn editor_with_action(
    confidence: f32,
    replies: Option<&[&str]>,
    action: &'static str,
) -> (S, WindowInfo) {
    let fake = Arc::new(FakeDriver::default());
    let mut snap = mail();
    snap.info = info(MAIL, "Editor", "test.editor", "Project", true);
    snap.elements = [
        "Open",
        "Windows",
        "New",
        "Word",
        "Play",
        "Search",
        "More",
        "Profile A",
        "Profile B",
    ]
    .iter()
    .enumerate()
    .map(|(i, name)| el(i as u32, "AXButton", name, r(50.0, 40.0 + i as f64 * 40.0)))
    .collect();
    let win = snap.info.clone();
    fake.add_window(snap);
    let router = replies.map(|answers| {
        let local = FakeLlm::new(answers.iter().map(|s| end_turn(s)).collect());
        llm_router(Arc::new(FakeLlm::new(vec![])), Arc::new(local), false)
    });
    let s = llm_step_harness(
        fake,
        unsure_picker(&[rule("", "Open", action)], confidence),
        PilotConfig::default(),
        router,
        None,
    );
    (s, win)
}

fn badges(s: &S) -> Option<Vec<Badge>> {
    s.ui.rec.marks().into_iter().find_map(|m| match m {
        Mark::Badges { badges, .. } => Some(badges),
        _ => None,
    })
}

fn assert_single_prompt(s: &S, expected: &str) {
    assert!(s.ui.rec.marks().iter().any(|m| matches!(
        m, Mark::Badges { question, hint, .. }
        if question == expected && hint == "Say 1 or click it"
    )));
    assert!(bars(&s.ui).iter().any(|b| b.text == expected));
}

#[test]
fn flagging_a_message_is_an_order_but_a_flag_as_a_noun_remains_dictation() {
    for text in ["flag it", "flag this message", "flag the email"] {
        assert_eq!(segment(text)[0].label, SpanLabel::Command, "{text}");
    }
    for text in ["flag of France", "flag day", "‘flag this message’"] {
        assert_eq!(segment(text)[0].label, SpanLabel::Dictation, "{text}");
    }
}

async fn assert_no_target(s: &S, win: &WindowInfo, text: &str) {
    let result = tokio::time::timeout(ms(30_000), run_step(&s.ctx, win, &intent(text))).await;
    assert!(
        clicks(&s.fake).is_empty(),
        "guessed in the editor for {text}"
    );
    assert!(
        badges(s).is_none(),
        "numbered unrelated controls for {text}"
    );
    assert!(marks_named(&s.sink, names::DECIDE_GUESS).is_empty());
    let StepOutcome::Question(question) = result.unwrap() else {
        panic!("expected a clarification for {text}");
    };
    assert!(question.contains("app") && question.contains("website"));
    assert!(bars(&s.ui).iter().any(|b| b.text == question));
}

#[tokio::test(start_paused = true)]
async fn a_weak_pick_and_a_model_abstention_cannot_authorize_an_unrelated_click() {
    for text in [
        "open Wordle and win it",
        "play unlimited Wordle",
        "go to Wordle and play it",
        "click the thermostat",
    ] {
        let (s, win) = editor(0.2925, Some(&[r#"{"n":null}"#]));
        assert_no_target(&s, &win, text).await;
        assert_eq!(
            marks_named(&s.sink, names::DECIDE_LLM)[0].attrs["outcome"],
            "none"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn misclassified_dictation_cannot_turn_a_button_into_a_text_destination() {
    let (mut s, win) = editor_with_action(0.2925, Some(&[r#"{"n":null}"#]), "type");
    Arc::get_mut(&mut s.ctx).unwrap().hand_off = true;
    let task = dictation("unlimited Wordle");
    let result = tokio::time::timeout(ms(30_000), run_step(&s.ctx, &win, &task)).await;
    assert!(badges(&s).is_none());
    assert!(clicks(&s.fake).is_empty());
    assert!(typed(&s.fake).is_empty());
    assert!(marks_named(&s.sink, names::DECIDE_LLM).is_empty());
    assert!(s.decider.requests().is_empty());
    assert!(matches!(result, Ok(StepOutcome::Question(_))));
}

#[tokio::test(start_paused = true)]
async fn an_uncertain_dictation_offers_just_the_fields_and_keeps_the_original_target_ids() {
    let plan = Arc::new(FakeLlm::new(vec![end_turn(r#"{"n":null}"#)]));
    let s = llm_step_harness(
        mail_driver(),
        unsure_picker(&[rule("", "Body", "type")], 0.2925),
        PilotConfig::default(),
        Some(llm_router(
            plan.clone(),
            Arc::new(FakeLlm::new(vec![])),
            true,
        )),
        None,
    );
    let ctx = s.ctx.clone();
    let task =
        tokio::spawn(async move { run_step(&ctx, &mail_win(), &dictation("my own words")).await });
    until(|| badges(&s).is_some()).await;
    let choices = badges(&s).unwrap();
    assert_eq!(choices.len(), 2);
    let body = choices
        .iter()
        .find(|b| b.rect == element("Body").frame)
        .unwrap();
    assert!(choices.iter().any(|b| b.rect == element("Subject").frame));
    let remote = format!("{:?}", plan.requests()[0].1.messages);
    let requests = format!("{:?} {remote}", s.decider.requests());
    assert!(!remote.contains("Body") && !remote.contains("Subject"));
    for private in ["Reply", "Hi Dana", "Thursday", "Lunch", "my own words"] {
        assert!(!requests.contains(private), "shared {private}");
    }
    s.tx.send(AgentInput::Answer(body.n)).await.unwrap();
    assert!(matches!(
        task.await.unwrap(),
        StepOutcome::Done {
            action: ActionKind::Type,
            ..
        }
    ));
    assert_eq!(typed(&s.fake), vec![("m:5".into(), "my own words".into())]);
}

#[tokio::test(start_paused = true)]
async fn bare_dictation_preserves_an_empty_editor_even_without_a_focus_flag() {
    let text = "Just my own words.";
    for focused in [true, false] {
        let (s, _) = editor_with_action(0.95, None, "type");
        let mut snap = mail();
        snap.elements
            .retain(|e| e.label == "Body" || e.label == "Save");
        let body = snap
            .elements
            .iter_mut()
            .find(|e| e.label == "Body")
            .unwrap();
        body.value = Some(String::new());
        body.focused = focused;
        s.fake.add_window(snap);
        let result = run_step(&s.ctx, &mail_win(), &dictation(text)).await;
        assert!(matches!(
            result,
            StepOutcome::Done {
                action: ActionKind::Type,
                ..
            }
        ));
        assert_eq!(typed(&s.fake), vec![("m:5".into(), text.into())]);
        assert!(clicks(&s.fake).is_empty());
        assert!(badges(&s).is_none());
    }
}

#[tokio::test(start_paused = true)]
async fn one_uncertain_text_field_asks_for_confirmation_in_place() {
    let (s, _) = editor_with_action(0.2925, Some(&[r#"{"n":null}"#]), "type");
    let mut snap = mail();
    snap.elements.retain(|e| e.label != "Subject");
    s.fake.add_window(snap);
    let ctx = s.ctx.clone();
    let task =
        tokio::spawn(async move { run_step(&ctx, &mail_win(), &dictation("my own words")).await });
    until(|| badges(&s).is_some()).await;
    assert_eq!(badges(&s).unwrap().len(), 1);
    assert_single_prompt(&s, "Type here?");
    s.tx.send(AgentInput::Skip).await.unwrap();
    assert_eq!(task.await.unwrap(), StepOutcome::Asked { answered: false });
    assert!(typed(&s.fake).is_empty());
    assert!(clicks(&s.fake).is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_missing_target_cannot_turn_into_a_numbered_question() {
    let (s, win) = editor(0.04, Some(&[r#"{"n":null}"#]));
    assert_no_target(&s, &win, "find my flight itinerary").await;
}

#[tokio::test(start_paused = true)]
async fn an_unrelated_action_prediction_cannot_offer_a_numbered_question() {
    let (s, win) = editor_with_action(0.2925, Some(&[r#"{"n":null}"#]), "scroll");
    assert_no_target(&s, &win, "find my flight itinerary").await;
}

#[tokio::test(start_paused = true)]
async fn a_vision_miss_and_a_late_plan_abstention_also_require_a_target() {
    let (s, win) = editor(0.2925, Some(&["{}", r#"{"n":null}"#]));
    s.ctx.leases.lock().unwrap().acquire("A", win.win).unwrap();
    assert_no_target(&s, &win, "play unlimited Wordle").await;
    assert_eq!(marks_named(&s.sink, names::DECIDE_VISION).len(), 1);
    assert_eq!(marks_named(&s.sink, names::DECIDE_LLM).len(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_task_handoff_happens_before_a_question_or_a_guess() {
    let (mut s, win) = editor(0.2925, Some(&[r#"{"n":null}"#]));
    Arc::get_mut(&mut s.ctx).unwrap().hand_off = true;
    let out = run_step(&s.ctx, &win, &intent("find my flight itinerary")).await;
    assert_eq!(out, StepOutcome::Deferred);
    assert!(clicks(&s.fake).is_empty());
    assert!(badges(&s).is_none());
}

#[tokio::test(start_paused = true)]
async fn a_generic_goal_with_no_model_and_no_target_does_not_guess() {
    let (s, win) = editor(0.55, None);
    assert_no_target(&s, &win, "take care of that").await;
}

#[tokio::test(start_paused = true)]
async fn an_action_named_as_the_object_is_still_a_valid_label() {
    let (s, win) = editor(0.04, Some(&[r#"{"n":null}"#]));
    let ctx = s.ctx.clone();
    let task =
        tokio::spawn(async move { run_step(&ctx, &win, &intent("click the Play button")).await });
    until(|| task.is_finished() || badges(&s).is_some()).await;
    let choices = badges(&s).expect("the named Play button should be available");
    assert_single_prompt(&s, "Is this the one?");
    assert_eq!(choices.len(), 1);
    assert_eq!(choices[0].rect, r(50.0, 200.0));
    s.tx.send(AgentInput::Answer(1)).await.unwrap();
    assert!(matches!(task.await.unwrap(), StepOutcome::Done { label, .. } if label == "Play"));
}

#[tokio::test(start_paused = true)]
async fn a_real_ambiguity_numbers_only_matches_and_maps_the_answer_back_to_the_target() {
    let (s, win) = editor(0.2925, Some(&[r#"{"n":null}"#]));
    let ctx = s.ctx.clone();
    let task = tokio::spawn(async move { run_step(&ctx, &win, &intent("open profile")).await });
    until(|| badges(&s).is_some()).await;
    let choices = badges(&s).unwrap();
    assert_eq!(choices.iter().map(|b| b.n).collect::<Vec<_>>(), vec![1, 2]);
    assert_eq!(choices[0].rect, r(50.0, 320.0));
    assert_eq!(choices[1].rect, r(50.0, 360.0));
    s.tx.send(AgentInput::Answer(3)).await.unwrap();
    s.tx.send(AgentInput::Answer(2)).await.unwrap();
    let out = task.await.unwrap();
    assert!(
        matches!(&out, StepOutcome::Done { label, .. } if label == "Profile B"),
        "{out:?}"
    );
    assert_eq!(clicks(&s.fake).len(), 1);
}

fn browser_fields() -> wingsuit_proto::screen::WindowSnapshot {
    let mut snap = mail();
    snap.info = info(MAIL, "Safari", "com.apple.Safari", "Writing desk", true);
    let mut address = el(10, "AXTextField", "Smart Search Field", r(40., 20.));
    address.path = "AXWindow/AXToolbar/AXTextField".into();
    address.value = Some("https://example.org/draft".into());
    let mut page = el(11, "AXWebArea", "Writing desk", r(30., 80.));
    page.path = "AXWindow/AXWebArea".into();
    page.value = address.value.clone();
    let mut body = el(12, "AXTextArea", "Body", r(42., 100.));
    body.focused = true;
    body.path = "AXWindow/AXWebArea/AXGroup/AXTextArea".into();
    body.value = Some(String::new());
    snap.elements = vec![address, page, body];
    snap
}

fn browser_step(snap: wingsuit_proto::screen::WindowSnapshot) -> (S, WindowInfo) {
    let win = snap.info.clone();
    let fake = Arc::new(FakeDriver::default());
    fake.add_window(snap);
    let s = step_harness(
        fake,
        false,
        picker(&[rule("", "", "type")]),
        PilotConfig::default(),
    );
    (s, win)
}

#[tokio::test(start_paused = true)]
async fn stray_instructions_cannot_be_typed_into_browser_chrome_search_or_background_fields() {
    for case in [
        "toolbar",
        "blank toolbar",
        "combo",
        "unfocused",
        "background",
        "search box",
        "search page",
        "results URL",
        "suggestion",
        "nested",
        "ambiguous",
        "native toolbar",
    ] {
        let mut snap = browser_fields();
        match case {
            "toolbar" | "blank toolbar" | "combo" | "native toolbar" => {
                snap.elements.truncate(1);
                let bar = &mut snap.elements[0];
                bar.focused = true;
                if case == "blank toolbar" {
                    bar.label.clear();
                }
                if case == "combo" {
                    bar.role = "AXComboBox".into();
                    bar.path = "AXWindow/AXComboBox".into();
                    snap.info = info(MAIL, "Google Chrome", "com.google.Chrome", "Blank", true);
                }
                if case == "native toolbar" {
                    snap.info = mail_win();
                }
            }
            "unfocused" => snap.elements[2].focused = false,
            "background" => snap.info.focused = false,
            "search box" => snap.elements[2].label = "Search this site".into(),
            "search page" => snap.info.title = "Acoustic drums - Search results".into(),
            "results URL" => {
                snap.elements[1].value = Some("https://example.org/search?q=drums".into())
            }
            "suggestion" => {
                snap.elements[2].path = "AXWindow/AXWebArea/AXComboBox/AXTextArea".into()
            }
            "nested" => snap.elements[2].path = "AXWindow/AXWebArea/AXWebArea/AXTextArea".into(),
            "ambiguous" => snap.elements[0].focused = true,
            _ => unreachable!(),
        }
        let (s, win) = browser_step(snap);
        let task = dictation("keep going, finish the challenge");
        let result = tokio::time::timeout(ms(1000), run_step(&s.ctx, &win, &task)).await;
        assert!(typed(&s.fake).is_empty(), "{case}: {:?}", typed(&s.fake));
        assert!(clicks(&s.fake).is_empty() && badges(&s).is_none(), "{case}");
        assert!(s.decider.requests().is_empty(), "{case}");
        assert!(
            matches!(result, Ok(StepOutcome::Question(_))),
            "{case}: {result:?}"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn focused_web_writing_and_explicit_address_entry_remain_available() {
    for explicit in [false, true] {
        let mut snap = browser_fields();
        let (task, id, text) = if explicit {
            snap.elements.truncate(1);
            snap.elements[0].focused = true;
            (
                Intent {
                    text: "type in the address bar".into(),
                    ..dictation("example.org")
                },
                "m:10",
                "example.org",
            )
        } else {
            (dictation("A quiet morning."), "m:12", "A quiet morning.")
        };
        let (s, win) = browser_step(snap);
        let out = run_step(&s.ctx, &win, &task).await;
        assert!(
            matches!(
                out,
                StepOutcome::Done {
                    action: ActionKind::Type,
                    ..
                }
            ),
            "{out:?}"
        );
        assert_eq!(typed(&s.fake), vec![(id.into(), text.into())]);
        if !explicit {
            let request = format!("{:?}", s.decider.requests());
            assert!(
                !request.contains("Smart Search Field")
                    && !request.contains("example.org")
                    && !request.contains(text)
            );
        }
    }
}

#[tokio::test(start_paused = true)]
async fn changing_pages_or_moving_focus_during_preview_cancels_bare_dictation() {
    for change in ["focus", "background", "navigation"] {
        let mut snap = browser_fields();
        let (s, win) = browser_step(snap.clone());
        let ctx = s.ctx.clone();
        let step =
            tokio::spawn(async move { run_step(&ctx, &win, &dictation("A quiet morning.")).await });
        until(|| !cursors(&s.ui).is_empty() || step.is_finished()).await;
        match change {
            "focus" => {
                snap.elements[0].focused = true;
                snap.elements[2].focused = false;
            }
            "background" => snap.info.focused = false,
            "navigation" => {
                let other = Some("https://example.org/other".into());
                snap.elements[0].value = other.clone();
                snap.elements[1].value = other;
            }
            _ => unreachable!(),
        }
        s.fake.add_window(snap);
        let out = step.await.unwrap();
        assert!(typed(&s.fake).is_empty(), "{change}: {out:?}");
        assert!(clicks(&s.fake).is_empty() && badges(&s).is_none());
    }
}

#[tokio::test(start_paused = true)]
async fn generated_text_and_unaddressed_type_cannot_fall_back_to_the_location_bar() {
    for task in [
        intent("write a note about tomorrow"),
        Intent {
            text: "type this".into(),
            ..dictation("try the next challenge")
        },
    ] {
        let mut snap = browser_fields();
        snap.elements.truncate(1);
        snap.elements[0].focused = true;
        let win = snap.info.clone();
        let fake = Arc::new(FakeDriver::default());
        fake.add_window(snap);
        let model = Arc::new(FakeLlm::new(vec![end_turn("Composed text")]));
        let mut s = llm_step_harness(
            fake,
            picker(&[rule("", "Smart Search Field", "type")]),
            PilotConfig::default(),
            Some(llm_router(model.clone(), model.clone(), false)),
            None,
        );
        Arc::get_mut(&mut s.ctx).unwrap().hand_off = true;
        let result = tokio::time::timeout(ms(1000), run_step(&s.ctx, &win, &task)).await;
        assert!(typed(&s.fake).is_empty(), "{task:?}: {:?}", typed(&s.fake));
        assert!(model.requests().is_empty() && s.decider.requests().is_empty());
        assert!(matches!(result, Ok(StepOutcome::Question(_))), "{result:?}");
    }
}
