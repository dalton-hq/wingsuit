use super::*;

// Two accessible destinations in the same window. Keyboard focus alone
// gives no evidence about which destination the user meant.
fn rooms() -> WindowSnapshot {
    let mut s = chat();
    s.elements[1].label = "Message Design review".into();
    s.elements.extend([
        el(2, "AXButton", "Launch planning", r(2., 30.)),
        el(3, "AXButton", "Design review", r(2., 65.)),
        el(4, "AXHeading", "Design review", r(300., 30.)),
    ]);
    s
}

const PROCEED: &str = r#"{"requested":"Design review","evidence":"Design review","reason":"The open room matches.","expects_reply":false,"decision":"proceed"}"#;
const LAUNCH: &str = r#"{"requested":"Launch planning","evidence":"Launch planning","reason":"The editor belongs to Launch planning.","expects_reply":false,"decision":"proceed"}"#;
const REPLAN: &str = r#"{"decision":"replan","reason":"The editor belongs to Design review. Launch planning is only a navigation choice."}"#;

fn write(text: &str) -> Turn {
    says(turn(
        "Drafting",
        vec![act(json!({"do":"type","text":text}))],
        false,
    ))
}

fn submit() -> Turn {
    says(turn(
        "Sending",
        vec![act(json!({"do":"key","keys":"return"}))],
        false,
    ))
}

#[tokio::test(start_paused = true)]
async fn a_conflicting_editor_gets_a_new_plan_before_any_write() {
    let llm = ScriptLlm::new(vec![
        write("wrong draft"),
        Box::new(|seen| {
            turn(
                "Choosing",
                vec![act(json!({"do":"click","n":n_of(seen,"Launch planning")}))],
                false,
            )
            .to_string()
        }),
        write("Which date works?"),
        submit(),
        says(turn("Checked", vec![], true)),
    ]);
    llm.reviews.lock().unwrap().extend([REPLAN, LAUNCH, LAUNCH]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    h.s.fake.add_window(rooms());
    h.menus.on_action_late("m:2", |s| {
        s.elements[1].label = "Message Launch planning".into();
        s.elements[4].label = "Launch planning".into();
    });
    h.menus
        .on_action_late("return", |s| s.elements[1].value = None);
    drive(
        &h.s.ctx,
        &rooms().info,
        &goal("ask Launch planning about the date"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(
        typed(&h.s.fake),
        [("m:1".into(), "Which date works?".into())]
    );
    assert_eq!(pressed(&h.s.fake), ["return"]);
    assert!(llm.seen(1).contains("only a navigation choice"));
    let checks = llm.reviewed.lock().unwrap();
    assert!(checks[0].contains("Message Design review") && checks[0].contains("wrong draft"));
    assert!(checks[1].contains("Message Launch planning"));
}

#[tokio::test(start_paused = true)]
async fn a_cleared_editor_and_a_wait_do_not_justify_a_second_submission() {
    for click in [false, true] {
        let send: Turn = if click {
            Box::new(|seen| {
                turn(
                    "Sending",
                    vec![act(json!({"do":"click","n":n_of(seen,"Send")}))],
                    false,
                )
                .to_string()
            })
        } else {
            submit()
        };
        let llm = ScriptLlm::new(vec![
            write("Any news?"),
            send,
            says(turn("Reading", vec![act(json!({"do":"wait"}))], false)),
            write("Are there any updates?"),
            says(answer_turn("Waiting for a reply.")),
        ]);
        llm.reviews.lock().unwrap().extend([
            PROCEED,
            PROCEED,
            r#"{"decision":"replan","reason":"That question was already submitted."}"#,
        ]);
        let mut cfg = PilotConfig::default();
        cfg.drive.history = 1;
        let h = harness(cfg, llm.clone(), vec![]);
        h.s.fake.add_window(rooms());
        h.menus
            .on_action_late(if click { "m:0" } else { "return" }, |s| {
                s.elements[1].value = None
            });
        drive(
            &h.s.ctx,
            &rooms().info,
            &goal("ask Design review for news and get their reply"),
            h.host.as_ref(),
        )
        .await;
        assert_eq!(typed(&h.s.fake).len(), 1);
        assert_eq!(pressed(&h.s.fake).len() + clicks(&h.s.fake).len(), 1);
        let checks = llm.reviewed.lock().unwrap();
        assert_eq!(checks.len(), 3);
        assert!(checks[2].contains("<submissions>") && checks[2].contains("Message Design review"));
        assert!(checks[2].contains("Any news?"));
        assert!(llm.seen(4).contains("already submitted"));
    }
}

#[tokio::test(start_paused = true)]
async fn a_missing_review_cannot_approve_a_draft_or_send() {
    for action in [
        write("no confirmation"),
        submit(),
        Box::new(|seen| {
            turn(
                "Editing",
                vec![act(
                    json!({"do":"set","n":n_of(seen,"Message Design review"),"text":"new"}),
                )],
                false,
            )
            .to_string()
        }),
    ] {
        let llm = ScriptLlm::new(vec![action]);
        let h = harness(PilotConfig::default(), llm.clone(), vec![]);
        h.s.fake.add_window(rooms());
        let out = drive(
            &h.s.ctx,
            &rooms().info,
            &goal("send the update to Launch planning"),
            h.host.as_ref(),
        )
        .await;
        assert_eq!(llm.reviewed.lock().unwrap().len(), 1);
        assert!(matches!(out.end, DriveEnd::Stopped(_)));
        assert!(typed(&h.s.fake).is_empty() && pressed(&h.s.fake).is_empty());
    }
}

#[tokio::test(start_paused = true)]
async fn distinct_requested_messages_are_allowed_after_review() {
    let llm = ScriptLlm::new(vec![
        write("Any news?"),
        submit(),
        write("What is the budget?"),
        submit(),
        says(answer_turn("Sent both questions.")),
    ]);
    llm.reviews.lock().unwrap().extend([PROCEED; 4]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    h.s.fake.add_window(rooms());
    h.menus
        .on_action_late("return", |s| s.elements[1].value = None);
    drive(
        &h.s.ctx,
        &rooms().info,
        &goal("ask Design review for news, then send a separate question about the budget"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(pressed(&h.s.fake), ["return", "return"]);
    assert_eq!(typed(&h.s.fake).len(), 2);
    assert_eq!(llm.reviewed.lock().unwrap().len(), 4);
}

#[tokio::test(start_paused = true)]
async fn a_send_by_position_gets_the_same_destination_check() {
    let llm = ScriptLlm::new(vec![
        look(),
        says(turn(
            "Submitting",
            vec![act(json!({"do":"click","at":[715,512]}))],
            false,
        )),
        says(answer_turn("It is a different room.")),
    ]);
    llm.reviews.lock().unwrap().push_back(REPLAN);
    let h = cloud_harness(llm.clone());
    h.s.ctx
        .leases
        .lock()
        .unwrap()
        .acquire(&h.s.ctx.name, CHAT)
        .unwrap();
    h.s.fake.add_window(rooms());
    *h.menus.screen.lock().unwrap() = Some(grey_png(800, 600));
    drive(
        &h.s.ctx,
        &rooms().info,
        &goal("send the draft to Launch planning"),
        h.host.as_ref(),
    )
    .await;
    assert!(
        !h.s.fake
            .calls()
            .iter()
            .any(|c| matches!(c, DriverCall::ClickPoint { .. }))
    );
    assert_eq!(llm.reviewed.lock().unwrap().len(), 1);
}

#[test]
fn the_agent_can_choose_an_input_method_when_the_goal_leaves_it_open() {
    for prompt in [
        wingsuit_pilot::drive::DRIVE_PROMPT,
        wingsuit_pilot::drive::LOCAL_DRIVE_PROMPT,
    ] {
        assert!(prompt.contains("requested input method"));
        assert!(prompt.contains("background") && prompt.contains("empty field"));
        assert!(!prompt.contains("Use type on the numbered field"));
    }
}

#[tokio::test(start_paused = true)]
async fn a_rejected_edit_returns_to_the_agent_before_interrupting_the_user() {
    for choose_keyboard in [false, true] {
        let llm = ScriptLlm::new(vec![
            write("Any news?"),
            if choose_keyboard {
                write("Any news?")
            } else {
                set_turn("Message Design review", "Any news?")
            },
            submit(),
            says(answer_turn("Sent.")),
        ]);
        llm.reviews.lock().unwrap().extend([PROCEED; 3]);
        let mut h = harness(PilotConfig::default(), llm.clone(), vec![]);
        if !choose_keyboard {
            Arc::get_mut(&mut h.s.ctx).unwrap().llm =
                Some(llm_router(llm.clone(), llm.clone(), true));
            h.s.ctx
                .leases
                .lock()
                .unwrap()
                .acquire(&h.s.ctx.name, CHAT)
                .unwrap();
            *h.menus.screen.lock().unwrap() = Some(grey_png(1600, 1200));
        }
        h.s.fake.add_window(rooms());
        h.s.fake.needs_foreground("type_text");
        h.menus
            .on_action_late("return", |s| s.elements[1].value = None);
        drive(
            &h.s.ctx,
            &rooms().info,
            &goal("ask Design review for news"),
            h.host.as_ref(),
        )
        .await;
        assert_eq!(mouse_asks(&h), usize::from(choose_keyboard));
        assert!(llm.seen(1).contains("refused background typing"));
        if choose_keyboard {
            // The host kept the keyboard. No action may follow that refusal.
            assert!(sets(&h.s.fake).is_empty());
            assert!(pressed(&h.s.fake).is_empty());
        } else {
            let requests = llm.requests();
            assert_eq!(requests[1].0, REASON_MODEL);
            assert!(!images(&requests[1].1).is_empty());
            assert!(llm.seen(1).contains("set") && llm.seen(1).contains("keyboard access"));
            assert_eq!(sets(&h.s.fake), [("m:1".into(), "Any news?".into())]);
            assert_eq!(pressed(&h.s.fake), ["return"]);
        }
    }
}

#[tokio::test(start_paused = true)]
async fn a_rejected_edit_cannot_be_followed_by_a_stale_send_button() {
    let llm = ScriptLlm::new(vec![
        write("Any news?"),
        Box::new(|seen| {
            turn(
                "Sending",
                vec![act(json!({"do":"click","n":n_of(seen,"Send")}))],
                false,
            )
            .to_string()
        }),
        says(answer_turn("No draft.")),
    ]);
    llm.reviews.lock().unwrap().extend([PROCEED; 2]);
    let h = harness(PilotConfig::default(), llm, vec![]);
    h.s.fake.add_window(rooms());
    h.s.fake.needs_foreground("type_text");
    drive(
        &h.s.ctx,
        &rooms().info,
        &goal("ask Design review for news"),
        h.host.as_ref(),
    )
    .await;
    assert!(clicks(&h.s.fake).is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_late_submit_receipt_belongs_to_the_verified_draft() {
    for (same_editor, same_heading) in [(true, true), (false, true), (true, false)] {
        let llm = ScriptLlm::new(vec![
            set_turn("Message Design review", "Any news?"),
            Box::new(|seen| {
                turn(
                    "Sending",
                    vec![act(json!({"do":"click","n":n_of(seen,"Send")}))],
                    false,
                )
                .to_string()
            }),
            says(answer_turn("I see the submission.")),
        ]);
        llm.reviews.lock().unwrap().extend([PROCEED; 2]);
        let h = harness(PilotConfig::default(), llm.clone(), vec![]);
        let mut s = rooms();
        s.elements[1].focused = false;
        h.s.fake.add_window(s);
        h.menus
            .unverified
            .store(true, std::sync::atomic::Ordering::SeqCst);
        h.menus.on_action_late("m:0", move |s| {
            s.elements[1].value = None;
            if !same_editor {
                s.elements[1].label = "Message Launch planning".into();
            }
            if !same_heading {
                s.elements[4].label = "Launch planning".into();
            }
        });
        let out = drive(
            &h.s.ctx,
            &rooms().info,
            &goal("ask Design review for news"),
            h.host.as_ref(),
        )
        .await;
        assert_eq!(clicks(&h.s.fake), ["m:0"]);
        let verified = same_editor && same_heading;
        assert_eq!(out.cant_tell.is_none(), verified, "{out:?}");
        assert_eq!(llm.requests().len(), if verified { 3 } else { 2 });
        if verified {
            assert!(llm.seen(2).contains("Any news?"));
        }
    }
}

/// A reviewer can confuse the destination in the navigation list with
/// the one the editor belongs to. Reproduce that mistaken approval even
/// though the driver would happily accept the wrong write.
#[tokio::test(start_paused = true)]
async fn a_navigation_choice_cannot_ground_a_write_or_submit() {
    for action in [
        write("What is next?"),
        set_turn("Message Design review", "What is next?"),
        submit(),
    ] {
        let llm = ScriptLlm::new(vec![action, says(answer_turn("I need another view."))]);
        llm.reviews.lock().unwrap().push_back(LAUNCH);
        let h = harness(PilotConfig::default(), llm.clone(), vec![]);
        let mut view = rooms();
        view.elements
            .push(el(5, "AXStaticText", "Unrelated content", r(200., 120.)));
        h.s.fake.add_window(view);
        drive(
            &h.s.ctx,
            &rooms().info,
            &goal("ask Launch planning what is next"),
            h.host.as_ref(),
        )
        .await;
        assert!(
            typed(&h.s.fake).is_empty()
                && sets(&h.s.fake).is_empty()
                && pressed(&h.s.fake).is_empty()
        );
        assert!(llm.seen(1).contains("Nothing in the proposed batch ran"));
        let checked = llm.reviewed.lock().unwrap();
        assert!(checked[0].contains("Message Design review"));
        assert!(!checked[0].contains("Unrelated content"));
    }
}

#[tokio::test(start_paused = true)]
async fn review_uses_reasoning_and_the_actual_editor_before_any_refusal() {
    let llm = ScriptLlm::new(vec![write("Any news?"), says(answer_turn("Written."))]);
    llm.reviews.lock().unwrap().push_back(PROCEED);
    let h = cloud_harness(llm.clone());
    h.s.ctx
        .leases
        .lock()
        .unwrap()
        .acquire(&h.s.ctx.name, CHAT)
        .unwrap();
    let mut s = rooms();
    s.elements[2].selected = true;
    s.elements[1].focused = false;
    h.s.fake.add_window(s);
    *h.menus.screen.lock().unwrap() = Some(grey_png(800, 600));
    drive(
        &h.s.ctx,
        &rooms().info,
        &goal("write in Design review"),
        h.host.as_ref(),
    )
    .await;
    let calls = llm.review_calls.lock().unwrap();
    let (model, req) = &calls[0];
    assert_eq!(model, REASON_MODEL);
    assert_eq!(req.effort, Some(wingsuit_llm::Effort::Medium));
    assert!(!images(req).is_empty());
    let text = text_of(req, 0);
    assert!(
        text.contains(r#""editor":"Message Design review""#),
        "{text}"
    );
    assert!(text.contains("Launch planning") && text.contains("selected"));
    assert_eq!(typed(&h.s.fake).len(), 1);
}

#[tokio::test(start_paused = true)]
async fn an_approval_must_connect_a_named_destination_to_the_observed_label() {
    for (goal_text, reply, allowed) in [
        (
            "ask Launch planning for news",
            r#"{"requested":"Launch planning","evidence":"Message Design review","reason":"Looks right.","expects_reply":false,"decision":"proceed"}"#,
            false,
        ),
        ("ask Launch planning for news", PROCEED, false),
        ("ask Design reviewer for news", PROCEED, false),
        (
            "Ask the “Design review” conversation in the app about delays",
            r#"{"requested":"Design review","evidence":"The heading is Design review and the editor is Message Design review.","reason":"Both identify the requested room.","expects_reply":false,"decision":"proceed"}"#,
            true,
        ),
        (
            "ask design review for news",
            r#"{"requested":"design review","evidence":"Message Design review","reason":"The editor matches.","expects_reply":false,"decision":"proceed"}"#,
            true,
        ),
        (
            "draft a question in the current editor",
            r#"{"requested":"","evidence":"Message Design review","reason":"This is the current editor.","expects_reply":false,"decision":"proceed"}"#,
            true,
        ),
    ] {
        let llm = ScriptLlm::new(vec![write("Any news?"), says(answer_turn("Checked."))]);
        llm.reviews.lock().unwrap().push_back(reply);
        let h = harness(PilotConfig::default(), llm, vec![]);
        h.s.fake.add_window(rooms());
        drive(&h.s.ctx, &rooms().info, &goal(goal_text), h.host.as_ref()).await;
        assert_eq!(typed(&h.s.fake).len(), usize::from(allowed), "{reply}");
    }
}

const QUESTION: &str = r#"{"requested":"Design review","evidence":"Design review","reason":"The question needs a reply.","expects_reply":true,"decision":"proceed"}"#;
const PENDING: &str =
    r#"{"verdict":"waiting_for_reply","reason":"Only the outgoing message is visible."}"#;
const ANSWERED: &str = r#"{"verdict":"answered","reason":"The new answer says Friday."}"#;

fn conversation(h: &Harness) {
    h.s.fake.add_window(rooms());
    h.menus.on_action_late("return", |s| {
        s.elements[1].value = None;
        s.elements
            .push(el(5, "AXStaticText", "When can we ship?", r(100., 200.)));
    });
}

#[tokio::test(start_paused = true)]
async fn a_question_needs_a_new_reply_even_when_the_send_batch_claimed_done() {
    let llm = ScriptLlm::new(vec![
        write("When can we ship?"),
        says(turn(
            "Sent",
            vec![act(json!({"do":"key","keys":"return"}))],
            true,
        )),
        says(answer_turn("Sent. They are working on it.")),
        says(answer_turn("We can ship on Friday.")),
    ]);
    llm.reviews.lock().unwrap().extend([QUESTION; 2]);
    llm.script_verdicts(&[PENDING, ANSWERED]);
    let h = cloud_harness(llm.clone());
    conversation(&h);
    let fake = h.s.fake.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(12)).await;
        let mut snap = fake.snapshot_of(CHAT).unwrap();
        snap.elements
            .push(el(6, "AXStaticText", "Friday works.", r(100., 300.)));
        fake.add_window(snap);
    });
    let start = tokio::time::Instant::now();
    let out = drive(
        &h.s.ctx,
        &rooms().info,
        &goal("Ask Design review when we can ship"),
        h.host.as_ref(),
    )
    .await;
    assert!(
        matches!(&out.end, DriveEnd::Done {answer: Some(s)} if s.contains("Friday")),
        "{:?}",
        out.end
    );
    assert!(start.elapsed() < Duration::from_secs(18));
    assert!(llm.seen(2).contains("When can we ship?"));
    assert!(llm.seen(3).contains("Friday works."));
    assert_eq!(llm.audit_models(), [REASON_MODEL, REASON_MODEL]);
    assert!(text_of(&llm.audits()[1], 0).contains("Friday works."));
    assert_eq!(pressed(&h.s.fake), ["return"]);
    assert_eq!(typed(&h.s.fake).len(), 1);
}

#[tokio::test(start_paused = true)]
async fn an_unverified_or_delivery_only_verdict_cannot_certify_a_reply() {
    for verdict in ["{}", r#"{"verdict":"achieved","reason":"Sent."}"#] {
        let llm = ScriptLlm::new(vec![
            write("When can we ship?"),
            submit(),
            says(answer_turn("Sent.")),
        ]);
        llm.reviews.lock().unwrap().extend([QUESTION; 2]);
        llm.script_verdicts(&[verdict]);
        let h = harness(PilotConfig::default(), llm.clone(), vec![]);
        conversation(&h);
        let out = drive(
            &h.s.ctx,
            &rooms().info,
            &goal("Ask Design review when we can ship"),
            h.host.as_ref(),
        )
        .await;
        assert!(matches!(out.end, DriveEnd::Stopped(_)), "{:?}", out.end);
        assert_eq!(pressed(&h.s.fake), ["return"]);
        assert_eq!(llm.audits().len(), 1);
    }
}

#[tokio::test(start_paused = true)]
async fn a_delivery_only_request_can_finish_without_a_reply_even_for_a_question() {
    let llm = ScriptLlm::new(vec![
        write("When can we ship?"),
        submit(),
        says(answer_turn("Sent.")),
    ]);
    llm.reviews.lock().unwrap().extend([PROCEED; 2]);
    llm.script_verdicts(&[r#"{"verdict":"achieved","reason":"Sent."}"#]);
    let h = cloud_harness(llm.clone());
    conversation(&h);
    let out = drive(
        &h.s.ctx,
        &rooms().info,
        &goal("Send Design review the message 'When can we ship?'"),
        h.host.as_ref(),
    )
    .await;
    assert!(matches!(out.end, DriveEnd::Done { .. }), "{:?}", out.end);
    assert_eq!(pressed(&h.s.fake), ["return"]);
    assert_eq!(llm.audit_models(), [SEE_MODEL]);
}

#[tokio::test(start_paused = true)]
async fn stopping_while_waiting_for_a_reply_ends_the_wait_without_retrying() {
    let llm = ScriptLlm::new(vec![
        write("When can we ship?"),
        submit(),
        says(turn("Checking", vec![act(json!({"do":"wait"}))], false)),
    ]);
    llm.reviews.lock().unwrap().extend([QUESTION; 2]);
    let h = cloud_harness(llm.clone());
    conversation(&h);
    let cancel = h.s.ctx.cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(6)).await;
        cancel.cancel();
    });
    let out = drive(
        &h.s.ctx,
        &rooms().info,
        &goal("Ask Design review when we can ship"),
        h.host.as_ref(),
    )
    .await;
    assert!(matches!(out.end, DriveEnd::Cancelled), "{:?}", out.end);
    assert_eq!(pressed(&h.s.fake), ["return"]);
    assert_eq!(llm.requests().len(), 3);
}

#[tokio::test(start_paused = true)]
async fn a_missing_reply_waits_only_until_the_goal_deadline_and_never_resends() {
    let llm = ScriptLlm::new(vec![
        write("When can we ship?"),
        submit(),
        says(answer_turn("Sent.")),
    ]);
    llm.reviews.lock().unwrap().extend([QUESTION; 2]);
    llm.script_verdicts(&[PENDING]);
    let mut cfg = PilotConfig::default();
    cfg.drive.local_total_ms = 6_000;
    let h = harness(cfg, llm.clone(), vec![]);
    conversation(&h);
    let start = tokio::time::Instant::now();
    let out = drive(
        &h.s.ctx,
        &rooms().info,
        &goal("Ask Design review when we can ship"),
        h.host.as_ref(),
    )
    .await;
    assert!(
        matches!(out.end, DriveEnd::Stopped(ref s) if s.contains("reply")),
        "{:?}",
        out.end
    );
    assert!(start.elapsed() < Duration::from_secs(7));
    assert_eq!(pressed(&h.s.fake), ["return"]);
    assert_eq!(llm.requests().len(), 3);
}

#[tokio::test(start_paused = true)]
async fn heading_levels_are_not_part_of_the_destination_name() {
    let llm = ScriptLlm::new(vec![write("Any news?"), says(answer_turn("Written."))]);
    llm.reviews.lock().unwrap().push_back(PROCEED);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    let mut s = rooms();
    s.elements[4].value = Some("2".into());
    let mut numbered = el(5, "AXHeading", "Phase: 3", r(300., 90.));
    numbered.value = Some("1".into());
    let mut value = el(6, "AXHeading", "", r(300., 150.));
    value.value = Some("Notes".into());
    s.elements.extend([numbered, value]);
    h.s.fake.add_window(s);
    drive(
        &h.s.ctx,
        &rooms().info,
        &goal("write in Design review"),
        h.host.as_ref(),
    )
    .await;
    for evidence in [llm.seen(0), llm.reviewed.lock().unwrap()[0].clone()] {
        assert!(!evidence.contains("Design review: 2"), "{evidence}");
        assert!(
            evidence.contains("Design review")
                && evidence.contains("Phase: 3")
                && evidence.contains("Notes"),
            "{evidence}"
        );
    }
}
