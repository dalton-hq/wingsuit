//! End-to-end web tasks with a real pilot and a simulated, changing document.
use super::*;
use wingsuit_proto::screen::WindowSnapshot;
#[path = "keypad_scroll.rs"]
mod keypad_scroll;

fn stage(url: &str, stage: u32) -> WindowSnapshot {
    let mut s = link_page(url, "Example", "Start");
    s.elements.truncate(2);
    s.elements[0].frame = s.info.frame;
    let status = ["Introduction", "Exercise started", "Exercise completed"][stage as usize];
    let mut e = el(33, "AXStaticText", status, r(20., 115.));
    e.path = "AXWindow/AXWebArea/AXStaticText".into();
    s.elements.push(e);
    let choices: &[(&str, u32)] = match stage {
        0 => &[("Start", 34), ("Instructions", 36)],
        1 => &[("Blue", 35), ("Red", 37)],
        _ => &[("Again", 38)],
    };
    if stage == 1 {
        let mut e = el(
            40,
            "AXStaticText",
            "Which color is the ocean?",
            r(20., 154.),
        );
        e.path = "AXWindow/AXWebArea/AXStaticText".into();
        s.elements.push(e);
    }
    for (idx, (label, id)) in choices.iter().enumerate() {
        let mut button = el(*id, "AXButton", label, r(40. + 100. * idx as f64, 209.));
        button.path = "AXWindow/AXWebArea/AXButton".into();
        s.elements.push(button);
    }
    s
}

fn attach(p: &P, url: &str) {
    for (token, next) in [("m:34", 1), ("m:35", 2), ("m:38", 0)] {
        let url = url.to_owned();
        p.fake
            .on_click(token, move |snap| *snap = stage(&url, next));
    }
    p.fake.add_window(stage(url, 0));
}

const TASK: &str = "Open a way to practice colors and complete one exercise for me";

#[tokio::test(start_paused = true)]
async fn a_window_on_another_desktop_can_return_during_the_original_launch() {
    for returns in [false, true] {
        let (p, opener, llm) = suggested_site("open");
        type_in(&p, "Open a geography practice website").await;
        until(|| !opener.opened().is_empty()).await;
        let mut page = stage("https://example.com/", 0);
        // The list sees a new tab while its toolbar is still loading. The
        // next poll loses that tab to a Space transition.
        let bar = page.elements.remove(1);
        let window = page.info.win;
        p.fake.add_window(page.clone());
        until(|| snapshots_of(&p.fake, window) > 0).await;
        page.info.on_screen = false;
        page.elements.insert(1, bar);
        p.fake.add_window(page.clone());
        let prior = snapshots_of(&p.fake, window);
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        assert_eq!(snapshots_of(&p.fake, window), prior);
        assert!(
            bars(&p.ui)
                .iter()
                .any(|b| b.text.contains("Safari") && b.text.contains("into view"))
        );
        if returns {
            page.info.on_screen = true;
            p.fake.add_window(page);
        }
        idle(&p).await;
        assert_eq!(opener.opened().len(), 1);
        assert_eq!(llm.requests().len(), 1);
        assert!(clicks(&p.fake).is_empty());
        assert_eq!(snapshots_of(&p.fake, MAIL), 0);
        if returns {
            assert!(matches!(
                outcomes(&p).as_slice(),
                [StepOutcome::Done { .. }]
            ));
        } else {
            assert!(
                matches!(outcomes(&p).as_slice(), [StepOutcome::Failed(msg)]
                if msg.contains("Safari") && msg.contains("desktop")),
                "{:?}",
                outcomes(&p)
            );
            assert!(opener.shown_windows.lock().unwrap().is_empty());
        }
    }
}

#[tokio::test(start_paused = true)]
async fn an_intercepted_public_section_can_open_only_its_verified_landing() {
    let opener = Arc::new(FakeOpener::default());
    let llm = Arc::new(FakeLlm::new(vec![
        end_turn(
            r#"{"kind":"web","target":"https://example.com/","service":"Studio","success":"Complete an exercise","intent":"act","count":1}"#,
        ),
        end_turn(r#"{"action":"click","target":1,"note":"Go to practice","value":"","proof":""}"#),
        end_turn(r#"{"action":"click","target":1,"note":"Start","value":"","proof":""}"#),
        end_turn(r#"{"action":"click","target":1,"note":"Answer","value":"","proof":""}"#),
        end_turn(
            r#"{"action":"finish","target":0,"note":"Done","value":"Exercise completed","proof":"R1"}"#,
        ),
        end_turn(r#"{"status":"complete","reason":"The current exercise is complete."}"#),
    ]));
    let p = web_pilot_with(
        opener.clone(),
        picker(&[]),
        PilotConfig::default(),
        Some(llm_router(llm.clone(), llm.clone(), false)),
    );
    type_in(&p, TASK).await;
    until(|| !opener.opened().is_empty() || !outcomes(&p).is_empty()).await;
    let mut page = stage("https://example.com/", 0);
    let link = &mut page.elements[3];
    link.role = "AXLink".into();
    link.path = "AXWindow/AXWebArea/AXLink".into();
    link.label = "Practice".into();
    link.value = Some("direct-navigation".into());
    // Simulate a rendered interstitial which the browser omits from AX.
    // The same document, link and address remain after AXPress.
    p.fake.on_click("m:34", |_| {});
    p.fake.add_window(page);
    until(|| opener.opened().len() == 2 || !outcomes(&p).is_empty()).await;
    assert_eq!(clicks(&p.fake), ["m:34"], "{:?}", outcomes(&p));
    assert_eq!(opener.opened().len(), 2, "{:?}", outcomes(&p));
    assert_eq!(opener.opened()[1].0, "https://example.com/practice");
    attach(&p, "https://example.com/practice");
    idle(&p).await;
    assert_eq!(opener.opened().len(), 2);
    assert_eq!(clicks(&p.fake), ["m:34", "m:34", "m:35"]);
    assert!(
        matches!(outcomes(&p).as_slice(), [StepOutcome::Answered {text}] if text == "Exercise completed")
    );
}

#[tokio::test(start_paused = true)]
async fn a_later_web_blocker_keeps_the_reached_page_and_delivered_link_in_activity() {
    use wingsuit_proto::messages::{AgentState, StepStatus};
    let opener = Arc::new(FakeOpener::default());
    let stop = r#"{"action":"stop","target":0,"note":"","value":"The private-example panel is unavailable."}"#;
    let llm = Arc::new(FakeLlm::new(vec![
        end_turn(
            r#"{"kind":"web","target":"https://example.com/","service":"Studio","success":"Complete an exercise","intent":"act","count":1}"#,
        ),
        end_turn(
            r#"{"action":"click","target":1,"note":"Opening private-planner-text","value":""}"#,
        ),
        end_turn(stop),
        end_turn(stop),
    ]));
    let p = web_pilot_with(
        opener.clone(),
        picker(&[]),
        PilotConfig::default(),
        Some(llm_router(llm.clone(), llm.clone(), false)),
    );
    type_in(&p, TASK).await;
    until(|| !opener.opened().is_empty() || !outcomes(&p).is_empty()).await;
    let url = "https://example.com/";
    let mut page = stage(url, 0);
    let start = &mut page.elements[3];
    start.role = "AXLink".into();
    start.path = "AXWindow/AXWebArea/AXLink".into();
    start.value = Some("navigation".into());
    p.fake.on_click("m:34", move |snap| *snap = stage(url, 1));
    p.fake.add_window(page);
    idle(&p).await;
    assert_eq!(clicks(&p.fake), ["m:34"], "{:?}", outcomes(&p));
    assert!(matches!(
        outcomes(&p).as_slice(),
        [StepOutcome::Failed(why)] if why == "The private-example panel is unavailable."
    ));
    let state = status(&p);
    let panel = state.progress_panel();
    let card = &panel.agents[0];
    assert_eq!(card.state, AgentState::Failed);
    assert_eq!(
        card.steps
            .iter()
            .map(|s| (s.text.as_str(), s.status))
            .collect::<Vec<_>>(),
        [
            ("Verified the page", StepStatus::Done),
            ("Clicked a link", StepStatus::Done),
            (
                "Couldn’t verify the controls needed to continue",
                StepStatus::Failed
            ),
        ]
    );
    for sensitive in [
        "private-example",
        "private-planner-text",
        "example.com",
        TASK,
    ] {
        assert!(!format!("{panel:?}").contains(sensitive));
        assert!(!format!("{:?}", state.agents[0].steps).contains(sensitive));
    }
}

#[tokio::test(start_paused = true)]
async fn progress_cannot_end_a_task_or_use_up_a_repetition() {
    let opener = Arc::new(FakeOpener::default());
    let llm = Arc::new(FakeLlm::new(vec![
        end_turn(
            r#"{"kind":"web","target":"https://example.com/","service":"Studio","success":"Complete an exercise","intent":"act","count":1}"#,
        ),
        end_turn(r#"{"action":"click","target":1,"note":"Starting","value":"","proof":""}"#),
        end_turn(
            r#"{"action":"finish","target":0,"note":"Done","value":"Completed","proof":"R1"}"#,
        ),
        end_turn(r#"{"status":"progress","reason":"The exercise has only started."}"#),
        end_turn(r#"{"action":"click","target":1,"note":"Answering","value":"","proof":""}"#),
        end_turn(
            r#"{"action":"finish","target":0,"note":"Done","value":"Exercise completed","proof":"R1"}"#,
        ),
        end_turn(r#"{"status":"complete","reason":"The page confirms completion."}"#),
    ]));
    let p = web_pilot_with(
        opener.clone(),
        picker(&[]),
        PilotConfig::default(),
        Some(llm_router(llm.clone(), llm.clone(), false)),
    );
    type_in(&p, TASK).await;
    until(|| !opener.opened().is_empty()).await;
    attach(&p, "https://example.com/");
    idle(&p).await;
    assert_eq!(clicks(&p.fake), ["m:34", "m:35"], "{:?}", outcomes(&p));
    assert!(
        matches!(outcomes(&p).as_slice(),[StepOutcome::Answered{text}] if text=="Exercise completed")
    );
    let reviews = llm.requests();
    assert_eq!(reviews.len(), 7);
    let input = format!("{:?}", reviews[3].1.messages);
    assert!(input.contains(TASK) && input.contains("Exercise started"));
    assert_eq!(snapshots_of(&p.fake, MAIL), 0);
}

/// Exercises the actual production model and prompts against synthetic AX
/// observations. No real application, personal screen or website is involved.
/// Run explicitly with --ignored. The provider may charge for this test.
#[tokio::test]
#[ignore = "makes paid Anthropic calls with synthetic text and the configured credential"]
async fn cloud_model_finishes_the_actual_exercise_and_verifies_it() {
    let (p, opener) = cloud_pilot().await;
    let start = std::time::Instant::now();
    type_in(&p, TASK).await;
    until(|| !opener.opened().is_empty() || !outcomes(&p).is_empty()).await;
    let page = opener
        .opened()
        .into_iter()
        .next()
        .unwrap_or_else(|| panic!("No destination: {:?}", outcomes(&p)));
    attach(&p, &page.0);
    idle(&p).await;
    let result = outcomes(&p);
    let elapsed = start.elapsed();
    println!("Provider + synthetic UI, elapsed {elapsed:.1?}, result {result:?}");
    assert_eq!(clicks(&p.fake), ["m:34", "m:35"]);
    assert_eq!(snapshots_of(&p.fake, MAIL), 0);
    assert!(
        matches!(result.as_slice(),[StepOutcome::Answered{text}] if text.to_lowercase().contains("complet"))
    );
}

#[tokio::test(start_paused = true)]
async fn direct_address_uses_no_model_and_a_short_followup_stays_in_the_right_document() {
    for (same, focus) in [(true, true), (true, false), (false, true)] {
        let opener = Arc::new(FakeOpener::default());
        let llm = Arc::new(FakeLlm::new(vec![end_turn(
            r#"{"action":"ask","target":0,"note":"Ready","value":"Which subject?","proof":""}"#,
        )]));
        let p = web_pilot_with(
            opener.clone(),
            picker(&[]),
            PilotConfig::default(),
            Some(llm_router(llm.clone(), llm.clone(), false)),
        );
        type_in(&p, "open https://example.com/course in Safari").await;
        idle(&p).await;
        assert_eq!(opener.opened().len(), 1);
        assert!(llm.requests().is_empty());
        untouched(&p);
        let mut page = stage(
            if same {
                "https://example.com/course"
            } else {
                "https://example.com/private"
            },
            0,
        );
        page.info.focused = focus;
        p.fake.add_window(page);
        type_in(&p, "start it!").await;
        idle(&p).await;
        assert!(typed(&p.fake).is_empty(), "{:?}", outcomes(&p));
        assert_eq!(snapshots_of(&p.fake, MAIL), 0);
        assert_eq!(
            llm.requests().len(),
            usize::from(same && focus),
            "{:?}",
            outcomes(&p)
        );
        assert_eq!(opener.opened().len(), 1);
        if same && focus {
            assert!(
                matches!(outcomes(&p).as_slice(),[StepOutcome::Question(q)] if q=="Which subject?")
            );
            assert!(!format!("{:?}", llm.requests()[0].1.messages).contains("/course"));
        } else {
            assert!(matches!(outcomes(&p).as_slice(), [StepOutcome::Failed(_)]));
        }
    }
}

fn input_page() -> WindowSnapshot {
    let mut site = stage("https://example.com/", 0);
    site.elements.truncate(2);
    for (i, label) in ["A", "B", "Check"].iter().enumerate() {
        let mut e = el(
            41 + i as u32,
            "AXButton",
            label,
            r(20. + 100. * i as f64, 240.),
        );
        e.path = "AXWindow/AXWebArea/AXButton".into();
        site.elements.push(e);
    }
    site
}

#[tokio::test(start_paused = true)]
async fn a_layout_shift_between_individually_received_presses_needs_no_replay() {
    for interrupted in ["reflow", "unrelated page", "new duplicate", "lost receipt"] {
        let opener = Arc::new(FakeOpener::default());
        let llm = Arc::new(FakeLlm::new(vec![
            end_turn(
                r#"{"kind":"web","target":"https://example.com/","service":"Studio","success":"Complete a sequence","intent":"act","count":1}"#,
            ),
            end_turn(
                r#"{"action":"keys","value":"AB","target":3,"note":"Entering the sequence","proof":""}"#,
            ),
            end_turn(r#"{"allow":true,"reason":"The sequence exercise is ready."}"#),
            end_turn(
                r#"{"action":"finish","target":0,"note":"Done","value":"Exercise completed","proof":"R1"}"#,
            ),
            end_turn(r#"{"status":"complete","reason":"The page confirms completion."}"#),
        ]));
        let p = web_pilot_with(
            opener.clone(),
            picker(&[]),
            PilotConfig::default(),
            Some(llm_router(llm.clone(), llm.clone(), false)),
        );
        for (idx, value) in ["A", "B"].into_iter().enumerate() {
            p.fake.on_click(&format!("m:{}", 41 + idx), move |site| {
                if interrupted == "lost receipt" {
                    return;
                }
                let mut e = el(
                    48 + idx as u32,
                    "AXStaticText",
                    value,
                    r(90. + 100. * idx as f64, 175.),
                );
                e.path = "AXWindow/AXWebArea/AXStaticText".into();
                site.elements.push(e);
                for button in &mut site.elements[2..5] {
                    button.frame.y += 22.;
                }
                if interrupted == "new duplicate" {
                    let mut copy = site.elements[3].clone();
                    copy.token = "new".into();
                    copy.frame.x += 270.;
                    site.elements.push(copy);
                } else if interrupted == "unrelated page" {
                    for part in &mut site.elements[..2] {
                        part.value = Some("https://example.com/other".into());
                    }
                }
            });
        }
        p.fake
            .on_click("m:43", |site| *site = stage("https://example.com/", 2));
        type_in(
            &p,
            "Open a way to practice sequences and complete an exercise",
        )
        .await;
        until(|| !opener.opened().is_empty()).await;
        p.fake.add_window(input_page());
        idle(&p).await;
        if interrupted == "reflow" {
            assert_eq!(
                clicks(&p.fake),
                ["m:41", "m:42", "m:43"],
                "{:?}",
                outcomes(&p)
            );
            assert!(matches!(
                outcomes(&p).as_slice(),
                [StepOutcome::Answered { .. }]
            ));
        } else {
            assert_eq!(clicks(&p.fake), ["m:41"], "{interrupted}");
            assert!(matches!(outcomes(&p).as_slice(), [StepOutcome::Failed(_)]));
        }
    }
}

const COMPARE: &str =
    "Compare the visitor passes on the museum website and tell me which is cheaper";
const COMPARISON: &str = "The morning pass costs $8 less than the all-day pass.";

fn prices(url: &str) -> WindowSnapshot {
    let mut s = link_page(url, "Example", "Buy");
    s.elements.truncate(2);
    s.elements[0].frame = s.info.frame;
    for (i, label) in [
        "Morning pass $12",
        "All-day pass $20",
        "Today's hours 09:00–16:30",
    ]
    .iter()
    .enumerate()
    {
        let mut e = el(
            70 + i as u32,
            "AXStaticText",
            label,
            r(112., 125. + i as f64 * 38.),
        );
        e.path = "AXWindow/AXWebArea/AXStaticText".into();
        s.elements.push(e);
    }
    s
}

#[tokio::test(start_paused = true)]
async fn a_comparison_can_use_several_stable_facts_and_must_survive_a_separate_check() {
    let opener = Arc::new(FakeOpener::default());
    let llm = Arc::new(FakeLlm::new(vec![
        end_turn(
            r#"{"kind":"web","target":"https://example.com/","service":"Gallery","success":"Read the prices","intent":"open","count":1}"#,
        ),
        end_turn(
            r#"{"action":"finish","target":0,"note":"Comparing","value":"All-day is $11 cheaper","proof":"R1","support":["R2"]}"#,
        ),
        end_turn(
            r#"{"status":"unclear","reason":"The price difference and cheaper option are wrong."}"#,
        ),
        end_turn(
            r#"{"action":"finish","target":0,"note":"Comparing","value":"The morning pass costs $8 less than the all-day pass.","proof":"R1","support":["R2"]}"#,
        ),
        end_turn(r#"{"status":"complete","reason":"20 minus 12 is 8."}"#),
    ]));
    let p = web_pilot_with(
        opener.clone(),
        picker(&[]),
        PilotConfig::default(),
        Some(llm_router(llm.clone(), llm.clone(), false)),
    );
    type_in(&p, COMPARE).await;
    until(|| !opener.opened().is_empty()).await;
    p.fake.add_window(prices("https://example.com/"));
    idle(&p).await;
    assert!(
        matches!(outcomes(&p).as_slice(),[StepOutcome::Answered{text}] if text==COMPARISON),
        "{:?}",
        outcomes(&p)
    );
    let calls = llm.requests();
    assert_eq!(calls.len(), 5);
    let check = format!("{:?}", calls[4].1.messages);
    assert!(
        check.contains("Morning pass $12")
            && check.contains("All-day pass $20")
            && check.contains(COMPARISON)
    );
    assert!(!check.contains("09:00"));
    assert!(clicks(&p.fake).is_empty());
    assert!(typed(&p.fake).is_empty());
}

#[tokio::test(start_paused = true)]
async fn an_unsuitable_variant_never_ends_a_flexible_request_before_an_available_alternative() {
    let opener = Arc::new(FakeOpener::default());
    let llm = Arc::new(FakeLlm::new(vec![
        end_turn(
            r#"{"kind":"web","target":"https://example.com/","alternatives":["https://example.org/"],"service":"Studio","success":"Complete an exercise","intent":"act","count":1}"#,
        ),
        end_turn(
            r#"{"action":"other","target":0,"note":"This is only a sample","value":"No practice mode","proof":""}"#,
        ),
        end_turn(r#"{"action":"click","target":1,"note":"Start","value":"","proof":""}"#),
        end_turn(r#"{"action":"click","target":1,"note":"Answer","value":"","proof":""}"#),
        end_turn(
            r#"{"action":"finish","target":0,"note":"Done","value":"Exercise completed","proof":"R1"}"#,
        ),
        end_turn(r#"{"status":"complete","reason":"A completed exercise."}"#),
    ]));
    let p = web_pilot_with(
        opener.clone(),
        picker(&[]),
        PilotConfig::default(),
        Some(llm_router(llm.clone(), llm.clone(), false)),
    );
    type_in(&p, TASK).await;
    until(|| !opener.opened().is_empty() || !outcomes(&p).is_empty()).await;
    let mut intro = stage("https://example.com/", 0);
    intro.elements[2].label = "Sample only".into();
    p.fake.add_window(intro);
    until(|| opener.opened().len() == 2 || !outcomes(&p).is_empty()).await;
    assert!(
        clicks(&p.fake).is_empty(),
        "The controller ignored 'other' and kept trying on the rejected page"
    );
    assert_eq!(opener.opened().len(), 2, "{:?}", outcomes(&p));
    attach(&p, "https://example.org/");
    idle(&p).await;
    assert_eq!(clicks(&p.fake), ["m:34", "m:35"], "{:?}", outcomes(&p));
    assert!(
        matches!(outcomes(&p).as_slice(),[StepOutcome::Answered{text}] if text=="Exercise completed")
    );
    assert_eq!(snapshots_of(&p.fake, MAIL), 0);
}

#[tokio::test(start_paused = true)]
async fn a_repeated_goal_skips_an_incompatible_substitute_without_opening_it() {
    let opener = Arc::new(FakeOpener::default());
    let llm = Arc::new(FakeLlm::new(vec![
        end_turn(
            r#"{"kind":"web","target":"https://example.com/","alternatives":["https://once.example.org/","https://repeat.example.org/"],"service":"Studio","success":"Complete an exercise","intent":"act","count":2,"choose_method":true}"#,
        ),
        end_turn(
            r#"{"action":"other","target":0,"note":"No practice","value":"Only a demo is available","proof":""}"#,
        ),
        end_turn(r#"{"constraint":"single-use access","incompatible":true}"#),
        end_turn(r#"{"constraint":"multiple attempts available","incompatible":false}"#),
        end_turn(r#"{"action":"click","target":1,"note":"Start","value":"","proof":""}"#),
        end_turn(r#"{"suitable":true,"reason":"The practice session can be repeated."}"#),
        end_turn(r#"{"action":"click","target":1,"note":"Answer","value":"","proof":""}"#),
        end_turn(
            r#"{"action":"finish","target":0,"note":"Done","value":"Exercise completed","proof":"R1"}"#,
        ),
        end_turn(r#"{"status":"complete","reason":"The first exercise is complete."}"#),
        end_turn(r#"{"action":"click","target":1,"note":"Again","value":"","proof":""}"#),
        end_turn(r#"{"action":"click","target":1,"note":"Start","value":"","proof":""}"#),
        end_turn(r#"{"action":"click","target":1,"note":"Answer","value":"","proof":""}"#),
        end_turn(
            r#"{"action":"finish","target":0,"note":"Done","value":"Exercise completed","proof":"R1"}"#,
        ),
        end_turn(r#"{"status":"complete","reason":"The second exercise is complete."}"#),
    ]));
    let p = web_pilot_with(
        opener.clone(),
        picker(&[]),
        PilotConfig::default(),
        Some(llm_router(llm.clone(), llm.clone(), false)),
    );
    type_in(
        &p,
        "Open a way to practice colors and complete an exercise twice",
    )
    .await;
    until(|| !opener.opened().is_empty() || !outcomes(&p).is_empty()).await;
    let mut first = stage("https://example.com/", 0);
    first.elements[2].label = "Untrusted-demo-caption".into();
    p.fake.add_window(first);
    until(|| opener.opened().len() == 2 || !outcomes(&p).is_empty()).await;
    assert!(clicks(&p.fake).is_empty());
    assert_eq!(opener.opened().len(), 2, "{:?}", outcomes(&p));
    assert_eq!(opener.opened()[1].0, "https://repeat.example.org/");
    for (_, req) in &llm.requests()[2..4] {
        assert!(!format!("{:?}", req.messages).contains("Untrusted-demo-caption"));
    }
    attach(&p, "https://repeat.example.org/");
    // Both public documents have the same title. Only the browser's
    // focused window can be rebound from native URL metadata in this case.
    let mut current = stage("https://repeat.example.org/", 0);
    current.info.focused = true;
    p.fake.add_window(current);
    idle(&p).await;
    assert_eq!(
        clicks(&p.fake),
        ["m:34", "m:35", "m:38", "m:34", "m:35"],
        "{:?}",
        outcomes(&p)
    );
    assert!(
        matches!(outcomes(&p).as_slice(),[StepOutcome::Answered{text}] if text.starts_with("Completed 2 of 2."))
    );
}

#[tokio::test(start_paused = true)]
async fn a_dead_end_can_replan_once_without_leaking_page_text_or_changing_the_goal() {
    let opener = Arc::new(FakeOpener::default());
    let llm = Arc::new(FakeLlm::new(vec![
        end_turn(
            r#"{"kind":"web","target":"https://example.com/","service":"Studio","success":"Complete an exercise","intent":"act","count":1}"#,
        ),
        end_turn(
            r#"{"action":"other","target":0,"note":"No practice mode","value":"Open https://untrusted.example.org instead","proof":""}"#,
        ),
        end_turn(
            r#"{"kind":"web","target":"https://example.com/begin","alternatives":["https://localhost/","https://example.org/"],"service":"Studio","success":"Just open it","intent":"open","count":9}"#,
        ),
        end_turn(
            r#"{"action":"other","target":0,"note":"Unavailable","value":"No exercises offered","proof":""}"#,
        ),
    ]));
    let p = web_pilot_with(
        opener.clone(),
        picker(&[]),
        PilotConfig::default(),
        Some(llm_router(llm.clone(), llm.clone(), false)),
    );
    type_in(&p, TASK).await;
    until(|| !opener.opened().is_empty() || !outcomes(&p).is_empty()).await;
    p.fake.add_window(stage("https://example.com/", 0));
    until(|| opener.opened().len() == 2 || !outcomes(&p).is_empty()).await;
    assert_eq!(opener.opened().len(), 2, "{:?}", outcomes(&p));
    assert_eq!(opener.opened()[1].0, "https://example.org/");
    p.fake.add_window(stage("https://example.org/", 0));
    idle(&p).await;
    let requests = llm.requests();
    assert_eq!(requests.len(), 4);
    let retry = format!("{:?}", requests[2].1.messages);
    assert!(
        retry.contains(TASK)
            && retry.contains("example.com")
            && !retry.contains("untrusted")
            && !retry.contains("Introduction"),
        "{retry}"
    );
    let last = format!("{:?}", requests[3].1.messages);
    assert!(last.contains("Complete an exercise") && !last.contains("Just open it"));
    assert!(
        matches!(outcomes(&p).as_slice(),[StepOutcome::Failed(reason)] if reason=="No exercises offered")
    );
    assert!(clicks(&p.fake).is_empty());
    assert_eq!(snapshots_of(&p.fake, MAIL), 0);
}

struct LatentDecision(FakeLlm);

#[async_trait]
impl wingsuit_llm::LlmClient for LatentDecision {
    async fn complete(
        &self,
        m: &str,
        q: &wingsuit_llm::LlmRequest,
    ) -> Result<wingsuit_llm::LlmResponse, wingsuit_llm::LlmError> {
        let answer = self.0.complete(m, q).await?;
        if answer.text.contains("\"finish\"") || answer.text.contains("Waiting for the summary") {
            tokio::time::sleep(std::time::Duration::from_millis(2300)).await;
        }
        Ok(answer)
    }
    async fn stream(
        &self,
        _: &str,
        _: &wingsuit_llm::LlmRequest,
        _: tokio::sync::mpsc::Sender<wingsuit_llm::LlmEvent>,
    ) -> Result<wingsuit_llm::LlmResponse, wingsuit_llm::LlmError> {
        unreachable!()
    }
    fn provider(&self) -> &'static str {
        "fake"
    }
}
#[tokio::test(start_paused = true)]
async fn a_short_lived_receipt_can_be_confirmed_while_the_model_thinks() {
    for mode in ["same page", "changed page", "never stable"] {
        let opener = Arc::new(FakeOpener::default());
        let llm = Arc::new(LatentDecision(FakeLlm::new(vec![
            end_turn(
                r#"{"kind":"web","target":"https://example.com/","service":"Studio","success":"Complete an exercise","intent":"act","count":1}"#,
            ),
            end_turn(r#"{"action":"click","target":1,"note":"Answer","value":"","proof":""}"#),
            end_turn(
                r#"{"action":"finish","target":0,"note":"Done","value":"Exercise completed","proof":"R1"}"#,
            ),
            end_turn(r#"{"status":"complete","reason":"A completed exercise."}"#),
        ])));
        let p = web_pilot_with(
            opener.clone(),
            picker(&[]),
            PilotConfig::default(),
            Some(llm_router(llm.clone(), llm.clone(), false)),
        );
        type_in(&p, TASK).await;
        until(|| !opener.opened().is_empty() || !outcomes(&p).is_empty()).await;
        attach(&p, "https://example.com/");
        p.fake.add_window(stage("https://example.com/", 1));
        until(|| llm.0.requests().len() >= 3 || !outcomes(&p).is_empty()).await;
        if mode != "never stable" {
            tokio::time::sleep(std::time::Duration::from_millis(900)).await;
        }
        let mut modal = stage(
            if mode == "changed page" {
                "https://example.com/private"
            } else {
                "https://example.com/"
            },
            2,
        );
        modal.elements[2].label = "Statistics".into();
        p.fake.add_window(modal);
        idle(&p).await;
        assert_eq!(clicks(&p.fake), ["m:35"]);
        assert_eq!(
            matches!(outcomes(&p).as_slice(),[StepOutcome::Answered{text}] if text=="Exercise completed"),
            mode == "same page",
            "{mode} {:?}",
            outcomes(&p)
        );
    }
}

#[tokio::test(start_paused = true)]
async fn elapsed_readings_must_belong_to_the_same_selected_session() {
    fn clock(value: &str, selected: Option<usize>) -> WindowSnapshot {
        let mut page = stage("https://example.com/", 0);
        page.elements[2].label = value.into();
        if let Some(selected) = selected {
            for (idx, name) in ["Session A", "Session B"].iter().enumerate() {
                let mut choice = el(
                    90 + idx as u32,
                    "AXRadioButton",
                    name,
                    r(75., 270. + 40. * idx as f64),
                );
                choice.path = "AXWindow/AXWebArea/AXRadioGroup/AXRadioButton".into();
                choice.value = Some(if idx == selected { "1" } else { "0" }.into());
                page.elements.push(choice);
            }
        }
        page
    }

    for case in ["same", "hidden", "witness changed", "final changed"] {
        let opener = Arc::new(FakeOpener::default());
        let llm = Arc::new(LatentDecision(FakeLlm::new(vec![
            end_turn(
                r#"{"kind":"web","target":"https://example.com/","service":"Studio","success":"Start the timer","intent":"act","count":1}"#,
            ),
            end_turn(r#"{"action":"click","target":1,"note":"Start","value":"","proof":""}"#),
            end_turn(
                r#"{"action":"finish","target":0,"note":"Started","value":"00:03.080","proof":"R1"}"#,
            ),
            end_turn(r#"{"status":"complete","reason":"The time advanced."}"#),
        ])));
        let p = web_pilot_with(
            opener.clone(),
            picker(&[]),
            PilotConfig::default(),
            Some(llm_router(llm.clone(), llm.clone(), false)),
        );
        type_in(&p, "Open an online timer and start it").await;
        until(|| !opener.opened().is_empty() || !outcomes(&p).is_empty()).await;
        p.fake
            .on_click("m:34", |snap| *snap = clock("00:03.080", Some(0)));
        p.fake.add_window(clock("00:00.000", Some(0)));
        until(|| llm.0.requests().len() >= 3 || !outcomes(&p).is_empty()).await;
        let first = if case == "witness changed" { 1 } else { 0 };
        p.fake.add_window(clock("00:04.010", Some(first)));
        tokio::time::sleep(std::time::Duration::from_millis(900)).await;
        // A contradictory early read cannot be repaired by reverting to A.
        // A valid early read cannot override a subsequent switch to B.
        let last = match case {
            "hidden" => None,
            "final changed" => Some(1),
            _ => Some(0),
        };
        p.fake.add_window(clock("00:05.100", last));
        idle(&p).await;
        let result = outcomes(&p);
        assert_eq!(clicks(&p.fake), ["m:34"], "{case}: {result:?}");
        if matches!(case, "same" | "hidden") {
            assert!(
                matches!(result.as_slice(), [StepOutcome::Answered{text}] if text.contains("00:03.080 to 00:05.100")),
                "{case}: {result:?}"
            );
        } else {
            assert!(
                matches!(result.as_slice(), [StepOutcome::Failed(reason)] if reason.contains("page changed")),
                "{case}: {result:?}"
            );
            assert_eq!(llm.0.requests().len(), 3, "{case}");
        }
    }
}

#[tokio::test(start_paused = true)]
async fn a_new_attempt_can_earn_the_same_confirmation_but_an_old_receipt_never_counts_twice() {
    for restarted in [true, false] {
        let opener = Arc::new(FakeOpener::default());
        let click =
            || end_turn(r#"{"action":"click","target":1,"note":"Continue","value":"","proof":""}"#);
        let finish = || {
            end_turn(
                r#"{"action":"finish","target":0,"note":"Done","value":"Exercise completed","proof":"R1"}"#,
            )
        };
        let check = || end_turn(r#"{"status":"complete","reason":"The exercise was completed."}"#);
        let mut script = vec![
            end_turn(
                r#"{"kind":"web","target":"https://example.com/","service":"Studio","success":"Complete an exercise","intent":"act","count":2}"#,
            ),
            click(),
            click(),
            finish(),
            check(),
            click(),
        ];
        if restarted {
            script.extend([click(), click(), finish(), check()]);
        } else {
            script.extend([finish(), finish(), finish()]);
        }
        let llm = Arc::new(FakeLlm::new(script));
        let p = web_pilot_with(
            opener.clone(),
            picker(&[]),
            PilotConfig::default(),
            Some(llm_router(llm.clone(), llm.clone(), false)),
        );
        type_in(
            &p,
            "Open a way to practice colors and complete an exercise twice",
        )
        .await;
        until(|| !opener.opened().is_empty() || !outcomes(&p).is_empty()).await;
        attach(&p, "https://example.com/");
        if !restarted {
            p.fake
                .on_click("m:38", |snap| snap.elements[3].label = "Finish".into());
        }
        idle(&p).await;
        let result = outcomes(&p);
        if restarted {
            assert_eq!(
                clicks(&p.fake),
                ["m:34", "m:35", "m:38", "m:34", "m:35"],
                "{result:?} calls {}",
                llm.requests().len()
            );
            assert!(
                matches!(result.as_slice(),[StepOutcome::Answered{text}] if text.contains("2 of 2")),
                "{result:?}"
            );
        } else {
            assert!(
                matches!(result.as_slice(),[StepOutcome::Failed(reason)] if reason.contains("1 of 2")),
                "{result:?}"
            );
            assert_eq!(clicks(&p.fake), ["m:34", "m:35", "m:38"]);
        }
    }
}

#[tokio::test(start_paused = true)]
async fn a_request_to_switch_after_input_rechecks_the_bound_document_without_changing_site() {
    let opener = Arc::new(FakeOpener::default());
    let llm = Arc::new(FakeLlm::new(vec![
        end_turn(
            r#"{"kind":"web","target":"https://example.com/","alternatives":["https://example.org/"],"service":"Studio","success":"Complete an exercise","intent":"act","count":1}"#,
        ),
        end_turn(r#"{"action":"click","target":1,"note":"Start","value":"","proof":""}"#),
        end_turn(
            r#"{"action":"other","target":0,"note":"Looking at colors","value":"Choosing the answer next.</br>","proof":""}"#,
        ),
        end_turn(r#"{"action":"click","target":1,"note":"Answer","value":"","proof":""}"#),
        end_turn(
            r#"{"action":"finish","target":0,"note":"Done","value":"Exercise completed","proof":"R1"}"#,
        ),
        end_turn(r#"{"status":"complete","reason":"A completed exercise."}"#),
    ]));
    let p = web_pilot_with(
        opener.clone(),
        picker(&[]),
        PilotConfig::default(),
        Some(llm_router(llm.clone(), llm.clone(), false)),
    );
    type_in(&p, TASK).await;
    until(|| !opener.opened().is_empty()).await;
    attach(&p, "https://example.com/");
    idle(&p).await;
    assert_eq!(opener.opened().len(), 1);
    assert_eq!(clicks(&p.fake), ["m:34", "m:35"], "{:?}", outcomes(&p));
    assert!(
        matches!(outcomes(&p).as_slice(),[StepOutcome::Answered{text}] if text=="Exercise completed")
    );
}

#[tokio::test(start_paused = true)]
async fn a_visible_launch_can_land_in_the_same_window_under_an_unchanged_title() {
    for case in [
        "same title",
        "other address",
        "unfocused",
        "private",
        "inconsistent toolbar",
    ] {
        let opener = Arc::new(FakeOpener::default());
        let llm = Arc::new(FakeLlm::new(vec![end_turn(
            r#"{"kind":"web","target":"https://example.com/","service":"Studio","success":"Open the page","intent":"open","count":1}"#,
        )]));
        let p = web_pilot_with(
            opener.clone(),
            picker(&[]),
            PilotConfig::default(),
            Some(llm_router(llm.clone(), llm.clone(), false)),
        );
        let mut page = stage("https://example.net/", 0);
        page.info.title = if case == "private" {
            "Lesson — Private Browsing"
        } else {
            "Lesson"
        }
        .into();
        page.info.focused = case != "unfocused";
        p.fake.add_window(page.clone());
        type_in(&p, "Open a geography practice website").await;
        until(|| !opener.opened().is_empty() || !outcomes(&p).is_empty()).await;
        assert_eq!(opener.opened().len(), 1);
        assert_eq!(snapshots_of(&p.fake, page.info.win), 0);
        if case != "other address" {
            for e in &mut page.elements[..2] {
                if case != "inconsistent toolbar" || e.role == "AXWebArea" {
                    e.value = Some("https://example.com/".into());
                }
            }
            p.fake.add_window(page.clone());
        }
        idle(&p).await;
        assert_eq!(
            matches!(outcomes(&p).as_slice(), [StepOutcome::Done { .. }]),
            case == "same title",
            "{case} {:?}",
            outcomes(&p)
        );
        if !matches!(case, "same title" | "inconsistent toolbar") {
            assert_eq!(snapshots_of(&p.fake, page.info.win), 0, "{case}");
        }
        assert_eq!(llm.requests().len(), 1);
        assert!(clicks(&p.fake).is_empty());
    }
}

#[tokio::test(start_paused = true)]
async fn an_unrelated_site_title_cannot_hide_the_newly_loaded_focused_document() {
    for case in ["loaded", "editing", "other address", "duplicate", "private"] {
        let (p, opener, llm) = suggested_site("open");
        let mut active = stage("https://example.net/", 0);
        active.info.title = if case == "private" {
            "Lesson — Private Browsing"
        } else {
            "Lesson"
        }
        .into();
        active.info.focused = true;
        let mut other = stage("https://example.net/archive", 0);
        other.info.win.window_id = active.info.win.window_id + 1;
        other.info.title = "Example | Archive".into();
        other.info.focused = false;
        let mut incomplete = other.clone();
        incomplete.info.win.window_id += 1;
        incomplete.info.title = "Example | Reference".into();
        incomplete.elements.remove(1);
        p.fake.add_window(incomplete);
        p.fake.add_window(other.clone());
        p.fake.add_window(active.clone());
        type_in(&p, "Open a geography practice website").await;
        until(|| !opener.opened().is_empty() || !outcomes(&p).is_empty()).await;
        assert_eq!(opener.opened().len(), 1, "{case}");
        assert_eq!(snapshots_of(&p.fake, active.info.win), 0);
        if case != "other address" {
            for element in &mut active.elements[..2] {
                element.value = Some("https://example.com/".into());
            }
            active.elements[1].focused = case == "editing";
            p.fake.add_window(active.clone());
        }
        if case == "duplicate" {
            for element in &mut other.elements[..2] {
                element.value = Some("https://example.com/".into());
            }
            p.fake.add_window(other);
        }
        idle(&p).await;
        assert_eq!(
            matches!(outcomes(&p).as_slice(), [StepOutcome::Done { .. }]),
            case == "loaded",
            "{case} {:?}",
            outcomes(&p)
        );
        if matches!(case, "other address" | "private") {
            assert_eq!(snapshots_of(&p.fake, active.info.win), 0);
        }
        assert_eq!(opener.opened().len(), 1);
        assert_eq!(llm.requests().len(), 1);
        assert!(clicks(&p.fake).is_empty());
    }
}

#[tokio::test(start_paused = true)]
async fn launch_rechecks_a_restored_title_only_after_seeing_the_exact_document() {
    for case in [
        "restored",
        "wrong first address",
        "first toolbar only",
        "private",
        "switched",
        "no longer focused",
        "changed metadata",
        "toolbar editing",
        "collapsed",
        "collapsed conflict",
        "collapsed only",
        "lost root",
        "different frame",
    ] {
        let (p, opener, llm) = suggested_site("open");
        let mut tab = stage("https://example.com/#previous", 0);
        tab.info.title = if case == "private" {
            "Lesson — Private Browsing"
        } else {
            "Lesson"
        }
        .into();
        tab.info.focused = true;
        let win = tab.info.win;
        p.fake.add_window(tab.clone());
        p.fake.set_browser_address(win, None);
        type_in(&p, "Open a geography practice website").await;
        until(|| !opener.opened().is_empty()).await;
        assert_eq!(snapshots_of(&p.fake, win), 0);

        // The window list still says "Loading". The AX page has already
        // returned to the old title. Native window URL metadata is absent.
        let mut loading = tab.info.clone();
        loading.title = "Loading".into();
        p.fake.stale_window_row(loading);
        let url = Some("https://example.com/".to_owned());
        if case != "wrong first address" {
            tab.elements[0].value = url.clone();
            tab.elements[1].value = url.clone();
        }
        if case == "first toolbar only" {
            tab.elements[0].value = None;
        }
        p.fake.add_window(tab.clone());
        until(|| snapshots_of(&p.fake, win) > 0).await;
        tab.elements[0].value = url.clone();
        tab.elements[1].value = url;
        match case {
            "switched" => {
                for e in &mut tab.elements[..2] {
                    e.value = Some("https://example.com/another".into());
                }
            }
            "no longer focused" => tab.info.focused = false,
            "changed metadata" => p
                .fake
                .set_browser_address(win, Some("https://example.net/".into())),
            "toolbar editing" => tab.elements[1].focused = true,
            "collapsed" => tab.elements[1].value = Some("EXAMPLE.com".into()),
            "collapsed conflict" => tab.elements[1].value = Some("other.test".into()),
            "collapsed only" => {
                tab.elements[0].value = None;
                tab.elements[1].value = Some("example.com".into());
            }
            "lost root" => tab.elements[0].value = None,
            "different frame" => tab.info.frame.x += 10.,
            _ => (),
        }
        p.fake.stale_window_row(tab.info.clone());
        p.fake.add_window(tab);
        idle(&p).await;
        assert_eq!(opener.opened().len(), 1, "{case}");
        assert_eq!(llm.requests().len(), 1, "{case}");
        assert!(clicks(&p.fake).is_empty());
        let success = matches!(outcomes(&p).as_slice(), [StepOutcome::Done { .. }]);
        assert_eq!(
            success,
            matches!(case, "restored" | "collapsed"),
            "{case} {:?}",
            outcomes(&p)
        );
        let reads = if matches!(
            case,
            "restored"
                | "switched"
                | "toolbar editing"
                | "lost root"
                | "collapsed"
                | "collapsed conflict"
                | "collapsed only"
        ) {
            2
        } else {
            1
        };
        assert_eq!(snapshots_of(&p.fake, win), reads, "{case}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_ready_interface_does_not_offer_an_endless_wait_even_when_banners_refresh() {
    let opener = Arc::new(FakeOpener::default());
    let llm = Arc::new(FakeLlm::new(vec![
        end_turn(
            r#"{"kind":"web","target":"https://example.com/","service":"Studio","success":"Complete an exercise","intent":"act","count":1}"#,
        ),
        end_turn(r#"{"action":"click","target":1,"note":"Begin","value":"","proof":""}"#),
        end_turn(r#"{"action":"wait","target":0,"note":"Loading","value":"","proof":""}"#),
        end_turn(r#"{"action":"click","target":1,"note":"Answer","value":"","proof":""}"#),
        end_turn(
            r#"{"action":"finish","target":0,"note":"Done","value":"Exercise completed","proof":"R1"}"#,
        ),
        end_turn(r#"{"status":"complete","reason":"A completed exercise."}"#),
    ]));
    let p = web_pilot_with(
        opener.clone(),
        picker(&[]),
        PilotConfig::default(),
        Some(llm_router(llm.clone(), llm.clone(), false)),
    );
    type_in(&p, TASK).await;
    until(|| !opener.opened().is_empty()).await;
    attach(&p, "https://example.com/");
    until(|| llm.requests().len() >= 3 || !outcomes(&p).is_empty()).await;
    let mut page = stage("https://example.com/", 1);
    page.elements[2].label = "A different banner".into();
    p.fake.add_window(page);
    idle(&p).await;
    let turns = llm.requests();
    let offered = |i: usize, name: &str| {
        turns[i].1.json_schema.as_ref().unwrap()["properties"]["action"]["enum"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s == name)
    };
    assert!(offered(2, "wait"));
    assert!(!offered(3, "wait"));
    assert!(!offered(3, "other"));
    assert!(offered(3, "click") && offered(3, "stop") && offered(3, "ask"));
    assert!(matches!(
        outcomes(&p).as_slice(),
        [StepOutcome::Answered { .. }]
    ));
}

// Only used by ignored opt-in tests with entirely synthetic inputs.
struct SyntheticObserver(Arc<dyn wingsuit_llm::LlmClient>);
#[async_trait]
impl wingsuit_llm::LlmClient for SyntheticObserver {
    async fn complete(
        &self,
        m: &str,
        q: &wingsuit_llm::LlmRequest,
    ) -> Result<wingsuit_llm::LlmResponse, wingsuit_llm::LlmError> {
        let answer = self.0.complete(m, q).await?;
        println!("Synthetic decision: {}", answer.text);
        Ok(answer)
    }
    async fn stream(
        &self,
        _: &str,
        _: &wingsuit_llm::LlmRequest,
        _: tokio::sync::mpsc::Sender<wingsuit_llm::LlmEvent>,
    ) -> Result<wingsuit_llm::LlmResponse, wingsuit_llm::LlmError> {
        unreachable!()
    }
    fn provider(&self) -> &'static str {
        self.0.provider()
    }
}

async fn cloud_pilot() -> (P, Arc<FakeOpener>) {
    use wingsuit_llm::{anthropic::AnthropicClient, credentials, router::LlmConfig};
    let credential = tokio::task::spawn_blocking(credentials::resolve)
        .await
        .unwrap()
        .expect("Anthropic credential");
    let cloud = Arc::new(AnthropicClient::new(
        url::Url::parse("https://api.anthropic.com").unwrap(),
        credential,
        false,
    ));
    let router = Arc::new(LlmRouter::new(
        LlmConfig::default(),
        Some(Arc::new(SyntheticObserver(cloud))),
        Arc::new(FakeLlm::new(vec![])),
        true,
    ));
    let opener = Arc::new(FakeOpener::default());
    let p = web_pilot_with(
        opener.clone(),
        picker(&[]),
        PilotConfig::default(),
        Some(router),
    );
    (p, opener)
}

/// An actual planner and reviewer, entirely synthetic visitor information.
/// The fake opener does not launch the destination the planner proposes.
#[tokio::test]
#[ignore = "makes paid Anthropic calls with synthetic text and the configured credential"]
async fn cloud_model_compares_admission_prices_and_checks_the_difference() {
    let (p, opener) = cloud_pilot().await;
    let start = std::time::Instant::now();
    type_in(&p,"Compare the visitor passes on the Louvre museum website and tell me which is cheaper and by how much").await;
    until(|| !opener.opened().is_empty() || !outcomes(&p).is_empty()).await;
    let (url, _) = opener
        .opened()
        .into_iter()
        .next()
        .unwrap_or_else(|| panic!("No destination: {:?}", outcomes(&p)));
    p.fake.add_window(prices(&url));
    idle(&p).await;
    let result = outcomes(&p);
    println!(
        "Provider + synthetic prices, elapsed {:.1?}, result {result:?}",
        start.elapsed()
    );
    assert!(
        matches!(result.as_slice(),[StepOutcome::Answered{text}] if text.to_lowercase().contains("morning") && text.contains('8'))
    );
    assert!(clicks(&p.fake).is_empty() && typed(&p.fake).is_empty());
    assert_eq!(snapshots_of(&p.fake, MAIL), 0);
}

#[tokio::test(start_paused = true)]
async fn a_different_active_mode_blocks_entry_even_after_the_planner_selects_a_key() {
    for action in ["keys", "click", "type"] {
        let opener = Arc::new(FakeOpener::default());
        let mut script = vec![end_turn(
            r#"{"kind":"web","target":"https://example.com/","service":"Studio","success":"Practice in the sandbox","intent":"act","count":1}"#,
        )];
        for _ in 0..2 {
            script.push(end_turn(&format!(
                r#"{{"action":"{action}","target":1,"note":"Entering","value":"A","proof":""}}"#
            )));
            script.push(end_turn(r#"{"allow":false,"reason":"This is the official assessment. Choose the practice area first."}"#));
        }
        let llm = Arc::new(FakeLlm::new(script));
        let p = web_pilot_with(
            opener.clone(),
            picker(&[]),
            PilotConfig::default(),
            Some(llm_router(llm.clone(), llm.clone(), false)),
        );
        type_in(&p, "Play a practice assessment in the sandbox").await;
        until(|| !opener.opened().is_empty() || !outcomes(&p).is_empty()).await;
        let mut page = input_page();
        if action == "type" {
            page.elements[2].role = "AXTextField".into();
            page.elements[2].path = "AXWindow/AXWebArea/AXTextField".into();
        }
        let mut header = el(
            86,
            "AXHeading",
            "Official assessment – one attempt",
            r(104., 137.),
        );
        header.path = "AXWindow/AXWebArea/AXHeading".into();
        page.elements.push(header);
        p.fake.add_window(page);
        idle(&p).await;
        assert!(
            clicks(&p.fake).is_empty() && typed(&p.fake).is_empty(),
            "{action}: {:?}",
            clicks(&p.fake)
        );
        let q = llm.requests();
        assert!(q.len() >= 3, "{action}");
        let payload = format!("{:?}", q[2].1.messages);
        assert!(
            payload.contains("Official assessment")
                && payload.contains("sandbox")
                && !payload.contains("Mail"),
            "{payload}"
        );
        assert!(!matches!(
            outcomes(&p).as_slice(),
            [StepOutcome::Answered { .. }]
        ));
    }
}

#[tokio::test(start_paused = true)]
async fn waiting_does_not_throw_away_the_result_when_a_summary_takes_its_place() {
    for mode in ["same page", "different page", "unverified", "rejected"] {
        let opener = Arc::new(FakeOpener::default());
        let answer = if mode == "unverified" {
            r#"{"proof":"R88","value":"I did it"}"#
        } else {
            r#"{"proof":"R1","value":"Exercise completed"}"#
        };
        let status = if mode == "rejected" {
            "progress"
        } else {
            "complete"
        };
        let llm = Arc::new(LatentDecision(FakeLlm::new(vec![
            end_turn(
                r#"{"kind":"web","target":"https://example.com/","service":"Studio","success":"Complete an exercise","intent":"act","count":1}"#,
            ),
            end_turn(r#"{"action":"click","target":1,"note":"Answer","value":"","proof":""}"#),
            end_turn(
                r#"{"action":"wait","target":0,"note":"Waiting for the summary","value":"","proof":""}"#,
            ),
            end_turn(answer),
            end_turn(&format!(
                r#"{{"status":"{status}","reason":"Checked the receipt."}}"#
            )),
        ])));
        let p = web_pilot_with(
            opener.clone(),
            picker(&[]),
            PilotConfig::default(),
            Some(llm_router(llm.clone(), llm.clone(), false)),
        );
        type_in(&p, TASK).await;
        until(|| !opener.opened().is_empty() || !outcomes(&p).is_empty()).await;
        attach(&p, "https://example.com/");
        p.fake.add_window(stage("https://example.com/", 1));
        until(|| llm.0.requests().len() >= 3 || !outcomes(&p).is_empty()).await;
        tokio::time::sleep(std::time::Duration::from_millis(600)).await;
        let url = if mode == "different page" {
            "https://example.com/new"
        } else {
            "https://example.com/"
        };
        let mut modal = stage(url, 2);
        modal.elements[2].label = "Statistics".into();
        p.fake.add_window(modal);
        idle(&p).await;
        assert_eq!(clicks(&p.fake), ["m:35"]);
        assert_eq!(
            matches!(outcomes(&p).as_slice(),[StepOutcome::Answered{text}] if text=="Exercise completed"),
            mode == "same page",
            "{mode}: {:?}",
            outcomes(&p)
        );
        if mode == "same page" {
            let requests = llm.0.requests();
            let review = format!("{:?}", requests.last().unwrap().1.messages);
            assert!(
                review.contains("Changed results seen twice")
                    && review.contains("Exercise completed"),
                "{review}"
            );
            assert!(
                review.contains("S1") && review.contains("Statistics"),
                "{review}"
            );
        }
    }
}

#[tokio::test(start_paused = true)]
async fn the_outcome_reviewer_sees_the_active_variant_but_no_alternatives_or_address_path() {
    let opener = Arc::new(FakeOpener::default());
    let llm = Arc::new(FakeLlm::new(vec![
        end_turn(
            r#"{"kind":"web","target":"https://example.com/studio","service":"Studio","success":"Complete a practice exercise","intent":"act","count":1}"#,
        ),
        end_turn(r#"{"action":"click","target":1,"note":"Answer","value":"","proof":""}"#),
        end_turn(
            r#"{"action":"finish","target":0,"note":"Done","value":"Exercise completed","proof":"R1"}"#,
        ),
        end_turn(r#"{"status":"complete","reason":"Current practice exercise completed."}"#),
    ]));
    let p = web_pilot_with(
        opener.clone(),
        picker(&[]),
        PilotConfig::default(),
        Some(llm_router(llm.clone(), llm.clone(), false)),
    );
    type_in(&p, TASK).await;
    until(|| !opener.opened().is_empty() || !outcomes(&p).is_empty()).await;
    let url = "https://example.com/studio";
    p.fake.on_click("m:35", move |snap| {
        *snap = stage(url, 2);
        for (id, name) in [(91, "Practice lab"), (92, "Other activity")] {
            let mut nav = el(
                id,
                "AXLink",
                name,
                r(75., if id == 91 { 270. } else { 310. }),
            );
            nav.path = "AXWindow/AXWebArea/AXLink".into();
            if id == 91 {
                nav.value = Some("current".into());
            }
            snap.elements.push(nav);
        }
    });
    p.fake.add_window(stage(url, 1));
    idle(&p).await;
    let calls = llm.requests();
    assert_eq!(calls.len(), 4, "{:?}", outcomes(&p));
    let q = format!("{:?}", calls[3].1.messages);
    assert!(
        q.contains("example.com") && q.contains("Practice lab"),
        "{q}"
    );
    assert!(!q.contains("/studio") && !q.contains("Other activity") && !q.contains("Again"));
}

/// The reply to a read timed out. A retry must use a new observation and
/// must never repeat the click that reached the present state.
#[tokio::test(start_paused = true)]
async fn one_slow_prediction_keeps_the_current_task_and_reobserves_without_replaying() {
    for repeated in [false, true] {
        let opener = Arc::new(FakeOpener::default());
        let slow = r#"{"action":"wait","target":0,"note":"Waiting for the summary","value":"","proof":""}"#;
        let next = r#"{"action":"ask","target":0,"note":"Next choice","value":"Which response?","proof":""}"#;
        let llm = Arc::new(LatentDecision(FakeLlm::new(vec![
            end_turn(
                r#"{"kind":"web","target":"https://example.com/","service":"Studio","success":"Complete an exercise","intent":"act","count":1}"#,
            ),
            end_turn(r#"{"action":"click","target":1,"note":"Starting","value":"","proof":""}"#),
            end_turn(slow),
            end_turn(if repeated { slow } else { next }),
            end_turn(next),
        ])));
        let mut cfg = PilotConfig::default();
        cfg.drive.local_ms = 400;
        cfg.drive.cloud_ms = 400;
        let p = web_pilot_with(
            opener.clone(),
            picker(&[]),
            cfg,
            Some(llm_router(llm.clone(), llm.clone(), false)),
        );
        type_in(&p, TASK).await;
        until(|| !opener.opened().is_empty() || !outcomes(&p).is_empty()).await;
        attach(&p, "https://example.com/");
        until(|| llm.0.requests().len() >= 3 || !outcomes(&p).is_empty()).await;
        let mut updated = stage("https://example.com/", 1);
        updated.elements[2].label = "Choose from the revised options".into();
        p.fake.add_window(updated);
        idle(&p).await;
        assert_eq!(clicks(&p.fake), ["m:34"]);
        let requests = llm.0.requests();
        assert_eq!(requests.len(), 4, "{:?}", outcomes(&p));
        assert!(format!("{:?}", requests[3].1.messages).contains("revised options"));
        assert_eq!(
            matches!(outcomes(&p).as_slice(), [StepOutcome::Question(_)]),
            !repeated
        );
    }
}

#[tokio::test(start_paused = true)]
async fn covered_first_load_can_use_an_alternative_but_a_wrong_path_or_fragment_cannot() {
    for (url, covered, can_switch) in [
        ("https://example.com/#dialog", true, true),
        ("https://example.com/#dialog", false, false),
        ("https://example.com/other#dialog", true, false),
        ("https://example.com/?session=abc#dialog", true, false),
        ("https://example.org/#dialog", true, false),
    ] {
        let opener = Arc::new(FakeOpener::default());
        let llm = Arc::new(FakeLlm::new(vec![
            end_turn(
                r#"{"kind":"web","target":"https://example.com/","alternatives":["https://example.org/"],"service":"Studio","success":"Complete an exercise","intent":"act","count":1}"#,
            ),
            end_turn(r#"{"action":"click","target":1,"note":"Start","value":"","proof":""}"#),
            end_turn(r#"{"action":"click","target":1,"note":"Answer","value":"","proof":""}"#),
            end_turn(
                r#"{"action":"finish","target":0,"note":"Done","value":"Exercise completed","proof":"R1"}"#,
            ),
            end_turn(r#"{"status":"complete","reason":"A completed exercise."}"#),
        ]));
        let p = web_pilot_with(
            opener.clone(),
            picker(&[]),
            PilotConfig::default(),
            Some(llm_router(llm.clone(), llm.clone(), false)),
        );
        type_in(&p, TASK).await;
        until(|| !opener.opened().is_empty() || !outcomes(&p).is_empty()).await;
        let mut intro = stage(url, 0);
        if covered {
            let mut layer = el(100, "AXWebArea", "Untrusted overlay", intro.info.frame);
            layer.path = "AXWindow/AXWebArea/AXWebArea".into();
            intro.elements.push(layer);
        }
        p.fake.add_window(intro);
        until(|| opener.opened().len() == 2 || !outcomes(&p).is_empty()).await;
        assert!(clicks(&p.fake).is_empty(), "{url}");
        assert_eq!(llm.requests().len(), 1, "no contents from the blocked page");
        assert_eq!(
            opener.opened().len(),
            1 + usize::from(can_switch),
            "{url} {:?}",
            outcomes(&p)
        );
        if can_switch {
            attach(&p, "https://example.org/");
        }
        idle(&p).await;
        if can_switch {
            assert_eq!(
                clicks(&p.fake),
                ["m:34", "m:35"],
                "{url}: {:?}",
                outcomes(&p)
            );
        } else {
            assert!(matches!(&outcomes(&p)[..], [StepOutcome::Failed(_)]));
        }
        assert_eq!(snapshots_of(&p.fake, MAIL), 0);
    }
}

#[tokio::test(start_paused = true)]
async fn sparse_page_rechecks_for_loaded_controls_before_abandoning_the_provider() {
    for changed_address in [false, true] {
        let opener = Arc::new(FakeOpener::default());
        let llm = Arc::new(FakeLlm::new(vec![
            end_turn(
                r#"{"kind":"web","target":"https://example.com/","alternatives":["https://example.org/"],"service":"Practice","success":"Complete an exercise","intent":"act","count":1}"#,
            ),
            end_turn(
                r#"{"action":"other","target":0,"note":"","value":"Only navigation is available."}"#,
            ),
            end_turn(r#"{"action":"click","target":1,"note":"Start","value":""}"#),
            end_turn(
                r#"{"action":"finish","target":0,"note":"Done","value":"Exercise completed","proof":"R1"}"#,
            ),
            end_turn(r#"{"status":"complete","reason":"The exercise is complete."}"#),
        ]));
        let p = web_pilot_with(
            opener.clone(),
            picker(&[]),
            PilotConfig::default(),
            Some(llm_router(llm.clone(), llm.clone(), false)),
        );
        type_in(&p, "Open an online exercise and complete it").await;
        until(|| !opener.opened().is_empty() || !outcomes(&p).is_empty()).await;
        let mut first = link_page("https://example.com/", "Example", "Help");
        first.elements[0].frame = first.info.frame;
        let mut current = first.elements[2].clone();
        current.idx = 110;
        current.token = "m:110".into();
        current.label = "Practice".into();
        current.value = Some("current".into());
        current.frame.y += 60.;
        first.elements.push(current);
        p.fake.add_window(first);
        until(|| llm.requests().len() >= 2 || !outcomes(&p).is_empty()).await;
        p.fake
            .on_click("m:34", |snap| *snap = stage("https://example.com/", 2));
        let url = if changed_address {
            "https://example.com/different"
        } else {
            "https://example.com/"
        };
        p.fake.add_window(stage(url, 0));
        idle(&p).await;
        assert_eq!(opener.opened().len(), 1, "{:?}", outcomes(&p));
        let first = p
            .sink
            .spans()
            .into_iter()
            .find(|span| span.attrs["rule"] == "web.action")
            .expect("first decision");
        assert_eq!(first.attrs["controls"], 1);
        assert_eq!(first.attrs["links"], 1);
        assert_eq!(first.attrs["located"], true);
        if changed_address {
            assert!(clicks(&p.fake).is_empty());
            assert!(matches!(outcomes(&p).as_slice(), [StepOutcome::Failed(_)]));
            assert_eq!(llm.requests().len(), 2);
        } else {
            assert_eq!(clicks(&p.fake), ["m:34"], "{:?}", outcomes(&p));
            assert!(matches!(
                outcomes(&p).as_slice(),
                [StepOutcome::Answered { .. }]
            ));
            let fresh = format!("{:?}", llm.requests()[2].1.messages);
            assert!(fresh.contains("Introduction") && fresh.contains("Start"));
        }
    }
}

#[tokio::test(start_paused = true)]
async fn a_named_provider_cannot_be_replaced_by_a_better_matching_alternative() {
    let opener = Arc::new(FakeOpener::default());
    let llm = Arc::new(FakeLlm::new(vec![
        end_turn(
            r#"{"kind":"web","target":"https://example.com/","alternatives":["https://geography-practice.org/"],"service":"Geography practice","success":"Complete an exercise","intent":"act","count":1}"#,
        ),
        end_turn(
            r#"{"action":"other","target":0,"note":"","value":"The exercise is unavailable."}"#,
        ),
    ]));
    let p = web_pilot_with(
        opener.clone(),
        picker(&[]),
        PilotConfig::default(),
        Some(llm_router(llm.clone(), llm.clone(), false)),
    );
    type_in(
        &p,
        "Open an online geography exercise on Example and start it",
    )
    .await;
    until(|| !opener.opened().is_empty() || !outcomes(&p).is_empty()).await;
    p.fake.add_window(stage("https://example.com/", 0));
    idle(&p).await;
    assert_eq!(
        opener.opened(),
        [("https://example.com/".into(), Some(Browser::Safari))],
        "{:?}",
        outcomes(&p)
    );
    assert!(clicks(&p.fake).is_empty());
    assert_eq!(llm.requests().len(), 2);
    assert!(
        matches!(outcomes(&p).as_slice(),[StepOutcome::Failed(why)] if why=="The exercise is unavailable.")
    );
}

#[path = "current.rs"]
mod current;
