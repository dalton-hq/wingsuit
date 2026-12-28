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
    // The second look also knows what opened the item since.
    let asked = checks[1].lines().next().unwrap();
    let asked: serde_json::Value = serde_json::from_str(asked).unwrap();
    let opened = asked["steps"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|step| step.as_str())
        .any(|step| step.starts_with("click") && step.contains("Launch planning"));
    assert!(opened, "{asked}");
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
        for preference in [
            "Use type on the numbered field",
            "least interruption",
            "empty field can take a whole value with set",
            "Set can fill an empty field in the background",
            "prefer the matching visible control",
        ] {
            assert!(!prompt.contains(preference), "{preference}");
        }
    }
}

#[tokio::test(start_paused = true)]
async fn entry_and_submission_follow_the_agents_independent_choices() {
    for replace in [false, true] {
        for button in [false, true] {
            let edit = if replace {
                set_turn("Message Design review", "Any news?")
            } else {
                write("Any news?")
            };
            let send: Turn = if button {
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
            let llm = ScriptLlm::new(vec![edit, send, says(answer_turn("Sent."))]);
            llm.reviews.lock().unwrap().extend([PROCEED; 2]);
            let h = harness(PilotConfig::default(), llm.clone(), vec![]);
            h.s.fake.add_window(rooms());
            h.menus
                .on_action_late(if button { "m:0" } else { "return" }, |s| {
                    s.elements[1].value = None
                });
            drive(
                &h.s.ctx,
                &rooms().info,
                &goal("send Design review a message about the news"),
                h.host.as_ref(),
            )
            .await;
            assert_eq!(sets(&h.s.fake).len(), usize::from(replace));
            assert_eq!(typed(&h.s.fake).len(), usize::from(!replace));
            assert_eq!(clicks(&h.s.fake).len(), usize::from(button));
            assert_eq!(pressed(&h.s.fake).len(), usize::from(!button));
            assert_eq!(llm.reviewed.lock().unwrap().len(), 2);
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

#[tokio::test(start_paused = true)]
async fn a_stale_window_from_the_browser_can_recover_and_send_once() {
    let open = |app: &str| {
        says(turn(
            "Returning to the chat",
            vec![act(json!({"do":"open","app":app}))],
            false,
        ))
    };
    let llm = ScriptLlm::new(vec![
        open("Messages — Old title"),
        open("Messages"),
        write("Please update issue 28."),
        submit(),
        says(answer_turn("Sent.")),
    ]);
    llm.reviews.lock().unwrap().extend([PROCEED; 2]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    let page = browser_page("https://example.com/issue/28");
    h.s.fake.add_window(page.clone());
    h.s.fake.add_window(rooms());
    h.menus
        .on_action_late("return", |s| s.elements[1].value = None);
    drive(
        &h.s.ctx,
        &page.info,
        &goal("In Messages ask Design review to update issue 28"),
        h.host.as_ref(),
    )
    .await;
    assert!(llm.seen(1).contains("window choice"));
    assert!(opened(&h.s.fake).iter().all(|app| app == "Messages"));
    assert_eq!(typed_into(&h.s.fake), [CHAT]);
    assert_eq!(pressed(&h.s.fake), ["return"]);
    assert_eq!(llm.reviewed.lock().unwrap().len(), 2);
}

#[tokio::test(start_paused = true)]
async fn returning_from_a_browser_requires_the_same_active_chat_and_editor() {
    for changed in [false, true] {
        let llm = ScriptLlm::new(vec![
            says(turn(
                "Checking the page",
                vec![act(json!({"do":"open","app":"Safari"}))],
                false,
            )),
            says(turn(
                "Returning",
                vec![act(json!({"do":"open","app":"Messages"}))],
                false,
            )),
            write("Any news?"),
        ]);
        let h = harness(PilotConfig::default(), llm.clone(), vec![]);
        h.s.fake.add_window(rooms());
        h.s.fake
            .add_window(browser_page("https://example.com/update"));
        let calls = llm.clone();
        h.s.fake.on_read(CHAT, move |s| {
            if changed && calls.requests().len() >= 2 {
                s.elements[4].label = "Another room".into();
            }
        });
        drive(
            &h.s.ctx,
            &rooms().info,
            &goal("Read the page in Safari and come back to this chat in Messages"),
            h.host.as_ref(),
        )
        .await;
        let reviews = llm.reviewed.lock().unwrap();
        assert_eq!(reviews.len(), 1);
        assert_eq!(
            reviews[0].contains(r#""returned_to_editor":true"#),
            !changed
        );
        assert!(typed(&h.s.fake).is_empty());
    }
}

#[tokio::test(start_paused = true)]
async fn a_numbered_reference_requires_the_same_name_and_number_on_the_active_item() {
    const REVIEW: &str = r#"{"requested":"Issue 28","evidence":"Message Issue #28","reason":"Active item.","expects_reply":false,"decision":"proceed"}"#;
    for (active, heading, sidebar, expected) in [
        ("Issue #28", "Issue #28", "Other", true),
        ("Issue #28", "Issue #28", "Issue 28", false),
        ("Issue #280", "Issue #280", "Issue #28", false),
        ("Other #28", "Other #28", "Issue #28", false),
        ("Issue #29", "Issue #29", "Issue #28", false),
        ("Issue #28", "Issue #29", "Issue #28", false),
        ("Issue #29", "Issue #28", "Issue #28", false),
    ] {
        let llm = ScriptLlm::new(vec![write("Send the update."), says(answer_turn("Read."))]);
        llm.reviews.lock().unwrap().push_back(REVIEW);
        let h = harness(PilotConfig::default(), llm, vec![]);
        let mut view = rooms();
        view.elements[1].label = format!("Message {active}");
        view.elements[2].label = sidebar.into();
        view.elements[4].label = heading.into();
        h.s.fake.add_window(view);
        drive(
            &h.s.ctx,
            &rooms().info,
            &goal("Draft an update in Issue 28"),
            h.host.as_ref(),
        )
        .await;
        assert_eq!(typed(&h.s.fake).len(), usize::from(expected), "{active}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_repeated_missing_destination_asks_once_without_writing() {
    let llm = ScriptLlm::new(vec![write("Private draft"), write("Private draft")]);
    llm.reviews.lock().unwrap().extend([LAUNCH; 2]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    h.s.fake.add_window(rooms());
    let out = drive(
        &h.s.ctx,
        &rooms().info,
        &goal("Ask Launch planning about the release"),
        h.host.as_ref(),
    )
    .await;
    assert!(matches!(out.end, DriveEnd::Asked(ref q) if q.contains("title")));
    assert_eq!(llm.requests().len(), 2);
    assert!(typed(&h.s.fake).is_empty() && pressed(&h.s.fake).is_empty());
    let spans = marks_named(&h.s.sink, "drive.review");
    assert_eq!(spans[0].attrs["check"], "missing_active_name");
    assert_eq!(
        spans[0].attrs["sources"],
        json!(["window", "heading", "editor"])
    );
    assert_eq!(spans[1].attrs["decision"], "ask");
    for span in spans {
        let data = span.attrs.to_string();
        for private in ["Launch planning", "Design review", "Private draft"] {
            assert!(!data.contains(private), "{data}");
        }
    }
}

const UNCLEAR: &str = r#"{"decision":"clarify","reason":"The speaker might have said piano."}"#;

#[tokio::test(start_paused = true)]
async fn unclear_dictation_never_changes_the_message_or_enters_the_trace() {
    let llm = ScriptLlm::new(vec![write("Change the panel")]);
    llm.reviews.lock().unwrap().push_back(UNCLEAR);
    let h = harness(PilotConfig::default(), llm, vec![]);
    h.s.fake.add_window(rooms());
    let out = drive(
        &h.s.ctx,
        &rooms().info,
        &goal("Tell Design review exactly 'Change the piano'"),
        h.host.as_ref(),
    )
    .await;
    assert!(matches!(out.end, DriveEnd::Asked(ref q) if q.contains("wording")));
    assert!(typed(&h.s.fake).is_empty() && pressed(&h.s.fake).is_empty());
    let spans = marks_named(&h.s.sink, "drive.review");
    assert_eq!(spans[0].attrs["check"], "unclear_wording");
    assert!(!spans[0].attrs.to_string().contains("piano"));
}

#[tokio::test(start_paused = true)]
async fn unclear_follow_up_stops_without_restarting_a_previous_send() {
    let llm = ScriptLlm::new(vec![
        write("Any news?"),
        submit(),
        write("Change the panel"),
    ]);
    llm.reviews
        .lock()
        .unwrap()
        .extend([PROCEED, PROCEED, UNCLEAR]);
    let h = harness(PilotConfig::default(), llm, vec![]);
    h.s.fake.add_window(rooms());
    h.menus
        .on_action_late("return", |s| s.elements[1].value = None);
    let out = drive(
        &h.s.ctx,
        &rooms().info,
        &goal("Ask Design review for news and then send 'Change the piano'"),
        h.host.as_ref(),
    )
    .await;
    assert!(matches!(out.end, DriveEnd::Stopped(ref msg) if msg.contains("wording")));
    assert_eq!(typed(&h.s.fake).len(), 1);
    assert_eq!(pressed(&h.s.fake), ["return"]);
}

/// "The next room" and a name heard wrong are written nowhere on screen.
/// Breaks if code that looks for those words overrules a review that says which open item they mean.
/// Breaks too if another item's own name, called a description, lets a message into this one.
#[tokio::test(start_paused = true)]
async fn a_described_or_misheard_destination_is_the_open_item_and_never_another_one() {
    for (goal_text, requested, label, allowed) in [
        ("ask the next room for news", "next room", 1, true),
        ("ask Designer view for news", "Designer view", 2, true),
        // A numbered chat still needs matching labels.
        ("ask Issue 28 for news", "Issue 28", 2, false),
        // The review points at no open item.
        ("ask the next room for news", "next room", 0, false),
        ("ask the next room for news", "next room", 99, false),
        // Words that are not in the request.
        ("ask the next room for news", "last room", 1, false),
        // The name of an item in the list that is not the open one.
        ("ask Launch planning for news", "Launch planning", 1, false),
    ] {
        let reply = json!({
            "requested": requested, "described": true, "label": label,
            "evidence": "The heading is Design review", "reason": "This is the item meant.",
            "expects_reply": false, "decision": "proceed"
        });
        let llm = ScriptLlm::new(vec![write("Any news?"), says(answer_turn("Checked."))]);
        llm.reviews
            .lock()
            .unwrap()
            .push_back(reply.to_string().leak());
        let h = harness(PilotConfig::default(), llm.clone(), vec![]);
        h.s.fake.add_window(rooms());
        drive(&h.s.ctx, &rooms().info, &goal(goal_text), h.host.as_ref()).await;
        assert_eq!(typed(&h.s.fake).len(), usize::from(allowed), "{reply}");
        let asked = llm.reviewed.lock().unwrap();
        assert!(
            asked[0].contains(r#""n":1"#) && asked[0].contains(r#""n":2"#),
            "the open items are numbered: {}",
            asked[0]
        );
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

/// The trace explains a rejection without the secrets typed in the run.
#[tokio::test(start_paused = true)]
async fn a_rejected_review_traces_its_reason_model_and_tokens() {
    const REFUSES: &str = r#"{"decision":"replan","reason":"The editor holds hunter2."}"#;
    let llm = ScriptLlm::new(vec![write("Any news?"), says(answer_turn("Stopped."))]);
    llm.reviews.lock().unwrap().push_back(REFUSES);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    h.s.ctx.typed_secret("hunter2");
    h.s.fake.add_window(rooms());
    drive(
        &h.s.ctx,
        &rooms().info,
        &goal("write in Launch planning"),
        h.host.as_ref(),
    )
    .await;
    let spans = marks_named(&h.s.sink, "drive.review");
    assert_eq!(spans.len(), 1, "{spans:?}");
    let model = llm.review_calls.lock().unwrap()[0].0.clone();
    assert_eq!(
        spans[0].attrs,
        json!({
            "model": model,
            "input_tokens": 1,
            "output_tokens": 1,
            "decision": "replan",
            "reason": "The editor holds (hidden).",
        })
    );
}

/// A placement that only prepares skips its own review, never the one a send gets.
#[tokio::test(start_paused = true)]
async fn a_send_in_a_placement_is_reviewed_even_when_the_batch_only_prepares() {
    let mut plan = turn(
        "Sending",
        vec![act(json!({"do":"key","keys":"return"}))],
        false,
    );
    plan["placement"] = json!("destination");
    plan["places"] = json!(false);
    let llm = ScriptLlm::new(vec![says(plan), says(answer_turn("Stopped."))]);
    llm.reviews.lock().unwrap().push_back(REPLAN);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    h.s.fake.add_window(rooms());
    drive(
        &h.s.ctx,
        &rooms().info,
        &goal("put the file in Launch planning"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(llm.reviewed.lock().unwrap().len(), 1);
    assert!(pressed(&h.s.fake).is_empty());
}

/// Clicks the control `label` to put an item somewhere.
fn place_with(label: &'static str) -> Turn {
    Box::new(move |seen: &str| {
        let click = act(json!({"do":"click","n":n_of(seen, label)}));
        let mut plan = turn("Adding", vec![click], false);
        plan["placement"] = json!("destination");
        plan["places"] = json!(true);
        plan.to_string()
    })
}

/// The window takes another title while a review is under way.
fn retitled_in_review(h: &Harness, llm: &Arc<ScriptLlm>, win: WindowRef) {
    let llm = llm.clone();
    h.s.fake.on_read(win, move |s| {
        if !llm.reviewed.lock().unwrap().is_empty() {
            s.info.title = "Now playing".into();
        }
    });
}

const ADDS: &str = r#"{"requested":"","evidence":"The button adds it","reason":"Adds the file","expects_reply":false,"decision":"proceed","item":"file","destination":"Design review"}"#;

/// An app can put what is playing in its title.
/// Only an approval that named a destination, or one for an editor, rests on that title.
#[tokio::test(start_paused = true)]
async fn a_title_change_ends_only_an_approval_that_rests_on_it() {
    const NAMED: &str = r#"{"requested":"Design review","evidence":"Design review","reason":"Adds the file","expects_reply":false,"decision":"proceed","item":"file","destination":"Design review"}"#;
    for (step, review, runs) in [
        (place_with("Launch planning"), ADDS, true),
        (place_with("Launch planning"), NAMED, false),
        (write("Any news?"), PROCEED, false),
    ] {
        let llm = ScriptLlm::new(vec![step, says(answer_turn("Checked."))]);
        llm.reviews.lock().unwrap().push_back(review);
        let h = harness(PilotConfig::default(), llm.clone(), vec![]);
        h.s.fake.add_window(rooms());
        retitled_in_review(&h, &llm, CHAT);
        drive(
            &h.s.ctx,
            &rooms().info,
            &goal("put the file in Design review"),
            h.host.as_ref(),
        )
        .await;
        assert_eq!(clicks(&h.s.fake).len(), usize::from(runs), "{review}");
        assert!(typed(&h.s.fake).is_empty(), "{review}");
        assert_eq!(
            llm.seen(1).contains("changed after you read it"),
            !runs,
            "{review}"
        );
    }
}

/// A press on a page is checked against the page's title as well, so it goes by the one the page has when the review ends.
#[tokio::test(start_paused = true)]
async fn a_page_that_takes_another_title_in_a_review_still_gets_the_press() {
    let llm = ScriptLlm::new(vec![place_with("Later"), says(answer_turn("Checked."))]);
    llm.reviews.lock().unwrap().push_back(ADDS);
    let mut page = browser_page("https://example.com/list");
    page.elements[2].label = "Later".into();
    let h = pages::on_page(&llm, &page);
    h.s.fake
        .on_click("m:2", |s| s.elements[2].label = "Added".into());
    retitled_in_review(&h, &llm, MAIL);
    pages::run(&h, &page, "put the file in the list").await;
    assert_eq!(clicks(&h.s.fake), ["m:2"]);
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
