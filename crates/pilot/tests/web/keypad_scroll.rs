//! Move the document during an actual cursor preview, after the preceding
//! symbol's receipt. These tests use the same fake page as other grouped input.
use super::*;
use wingsuit_proto::messages::ActivityKind;

#[path = "recovery.rs"]
mod recovery;

#[tokio::test(start_paused = true)]
async fn a_bad_final_control_cannot_leave_a_partial_sequence_on_the_page() {
    for label in ["Change mode", "Enter contest", "Post", "Share", "Check"] {
        let opener = Arc::new(FakeOpener::default());
        let mut replies = vec![end_turn(
            r#"{"kind":"web","target":"https://example.com/","service":"Studio","success":"Complete an exercise","intent":"act","count":1}"#,
        )];
        // The last case withholds a previously pressed, otherwise valid key.
        if label == "Check" {
            replies.push(end_turn(
                r#"{"action":"click","target":3,"note":"Check","value":"","proof":""}"#,
            ));
        }
        replies.extend([
            end_turn(r#"{"action":"keys","target":3,"note":"Enter","value":"AB","proof":""}"#),
            end_turn(r#"{"action":"ask","target":0,"note":"","value":"Which entry?","proof":""}"#),
        ]);
        let llm = Arc::new(FakeLlm::new(replies));
        let p = web_pilot_with(
            opener.clone(),
            picker(&[]),
            PilotConfig::default(),
            Some(llm_router(llm.clone(), llm.clone(), false)),
        );
        type_in(&p, TASK).await;
        until(|| !opener.opened().is_empty()).await;
        let mut page = input_page();
        page.elements[4].label = label.into();
        p.fake.add_window(page);
        idle(&p).await;
        let expected = if label == "Check" {
            vec!["m:43"]
        } else {
            vec![]
        };
        assert_eq!(clicks(&p.fake), expected, "{label}: {:?}", outcomes(&p));
        let final_read = format!("{:?}", llm.requests().last().unwrap().1.messages);
        assert!(
            final_read.contains("Nothing was pressed"),
            "{label}: {final_read}"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_link_that_becomes_the_current_page_during_preview_cannot_reload_it() {
    let opener = Arc::new(FakeOpener::default());
    let stop =
        || end_turn(r#"{"action":"stop","target":0,"note":"","value":"No next step","proof":""}"#);
    let llm = Arc::new(FakeLlm::new(vec![
        end_turn(
            r#"{"kind":"web","target":"https://example.com/","service":"Studio","success":"Complete an exercise","intent":"act","count":1}"#,
        ),
        end_turn(r#"{"action":"click","target":1,"note":"Start","value":"","proof":""}"#),
        stop(),
        stop(),
    ]));
    let p = web_pilot_with(
        opener.clone(),
        picker(&[]),
        PilotConfig::default(),
        Some(llm_router(llm.clone(), llm.clone(), false)),
    );
    type_in(&p, TASK).await;
    until(|| !opener.opened().is_empty()).await;
    let mut page = stage("https://example.com/", 0);
    page.elements[3].role = "AXLink".into();
    page.elements[3].path = "AXWindow/AXWebArea/AXLink".into();
    p.fake.add_window(page.clone());
    until(|| p.ui.actions_at_cursor.lock().unwrap().contains(&0)).await;
    // The page URL, target, label, token and position all stay unchanged.
    page.elements[3].value = Some("current".into());
    p.fake.add_window(page);
    idle(&p).await;
    assert!(clicks(&p.fake).is_empty(), "{:?}", outcomes(&p));
    let requests = llm.requests();
    assert!(requests.len() >= 3);
    let fresh = format!("{:?}", requests[2].1.messages);
    assert!(fresh.contains("Current page matches"), "{fresh}");
}

#[tokio::test(start_paused = true)]
async fn an_ordinary_page_click_following_scroll_retries_only_before_dispatch() {
    for dispatched in [false, true] {
        let opener = Arc::new(FakeOpener::default());
        let click =
            || end_turn(r#"{"action":"click","target":1,"note":"Answer","value":"","proof":""}"#);
        let llm = Arc::new(FakeLlm::new(vec![
            end_turn(
                r#"{"kind":"web","target":"https://example.com/","service":"Studio","success":"Complete an exercise","intent":"act","count":1}"#,
            ),
            click(),
            click(),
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
        p.fake
            .set_latency_for("click", std::time::Duration::from_millis(120));
        p.fake
            .on_click("new:35", |site| *site = stage("https://example.com/", 2));
        type_in(&p, TASK).await;
        until(|| !opener.opened().is_empty()).await;
        let mut page = stage("https://example.com/", 1);
        let win = page.info.win;
        p.fake.add_window(page.clone());
        until(|| {
            if dispatched {
                !clicks(&p.fake).is_empty()
            } else {
                p.ui.actions_at_cursor.lock().unwrap().contains(&0)
            }
        })
        .await;
        for item in page.elements.iter_mut().filter(|e| e.role == "AXButton") {
            item.frame.y += 48.;
            item.token = format!("new:{}", item.idx);
        }
        p.fake.add_window(page);
        send(
            &p,
            PilotEvent::Activity {
                win,
                kind: ActivityKind::Scroll,
                x: 128.,
                y: 250.,
                t_ns: now_ns(),
            },
        )
        .await;
        idle(&p).await;
        if dispatched {
            assert_eq!(clicks(&p.fake), ["m:35"], "{:?}", outcomes(&p));
            assert!(matches!(outcomes(&p).as_slice(), [StepOutcome::Failed(_)]));
        } else {
            assert_eq!(clicks(&p.fake), ["new:35"], "{:?}", outcomes(&p));
            assert!(matches!(
                outcomes(&p).as_slice(),
                [StepOutcome::Answered { .. }]
            ));
        }
    }
}

async fn interrupt(change: &str, received: usize) -> (P, Arc<FakeLlm>) {
    let opener = Arc::new(FakeOpener::default());
    let marker = match change {
        "glide current" => Some(("AXLink", "Practice", None)),
        "glide selection" => Some(("AXRadioButton", "Practice", Some("1"))),
        "glide heading" | "receipt mode" => Some(("AXHeading", "Practice", None)),
        "glide text" | "receipt text" | "glide child" | "receipt child" => {
            Some(("AXStaticText", "Practice session", None))
        }
        "glide status" => Some(("AXStaticText", "", Some("Practice session"))),
        "glide timed mode" | "glide timed tick" => {
            Some(("AXStaticText", "Practice 0:00:12.001", None))
        }
        "glide ticker" => Some(("AXStaticText", "Elapsed 00:01", None)),
        _ => None,
    };
    let allow = if marker.is_some() && change != "glide current" {
        r#"{"suitable":true,"evidence":"W1","reason":"The sequence exercise is ready."}"#
    } else {
        r#"{"allow":true,"reason":"The sequence exercise is ready."}"#
    };
    let mut replies = vec![
        end_turn(
            r#"{"kind":"web","target":"https://example.com/","service":"Studio","success":"Complete a sequence","intent":"act","count":1}"#,
        ),
        end_turn(
            r#"{"action":"keys","value":"AB","target":3,"note":"Entering the sequence","proof":""}"#,
        ),
        end_turn(allow),
    ];
    if change == "after dispatch" {
        // A bug that retried the whole decision would have permission.
        replies.push(end_turn(allow));
    }
    replies.extend([
        end_turn(r#"{"action":"finish","target":0,"note":"Done","value":"Exercise completed","proof":"R1"}"#),
        end_turn(r#"{"status":"complete","reason":"The page confirms completion."}"#),
    ]);
    let llm = Arc::new(FakeLlm::new(replies));
    let p = web_pilot_with(
        opener.clone(),
        picker(&[]),
        PilotConfig::default(),
        Some(llm_router(llm.clone(), llm.clone(), false)),
    );
    let resize = change == "glide resize";
    let swap_focus = change == "glide focus";
    let no_receipt = change == "glide unconfirmed";
    let mode_changed = matches!(change, "receipt mode" | "receipt text" | "receipt child");
    for prefix in ["m", "fresh"] {
        for (i, label) in ["A", "B"].into_iter().enumerate() {
            p.fake
                .on_click(&format!("{prefix}:{}", 41 + i), move |site| {
                    if no_receipt && i == 1 {
                        return;
                    }
                    let mut e = el(
                        48 + i as u32,
                        "AXStaticText",
                        label,
                        r(90. + 100. * i as f64, site.elements[2].frame.y - 65.),
                    );
                    e.path = "AXWindow/AXWebArea/AXStaticText".into();
                    site.elements.push(e);
                    if mode_changed && i == 0 {
                        site.elements[5].label = "Assessment".into();
                    }
                    if resize && i == 0 {
                        site.info.frame.w += 40.;
                    }
                    if swap_focus && i == 0 {
                        for (j, name) in ["Left", "Right"].iter().enumerate() {
                            let mut field = el(
                                61 + j as u32,
                                "AXTextField",
                                name,
                                r(30. + 100. * j as f64, 300.),
                            );
                            field.path = "AXWindow/AXWebArea/AXTextField".into();
                            field.value = Some("A".into());
                            field.focused = j == 0;
                            site.elements.push(field);
                        }
                    }
                });
        }
        p.fake.on_click(&format!("{prefix}:43"), |site| {
            *site = stage("https://example.com/", 2)
        });
    }
    if change == "after dispatch" {
        p.fake
            .set_latency_for("click", std::time::Duration::from_millis(120));
    }
    type_in(
        &p,
        "Open a way to practice sequences and complete an exercise",
    )
    .await;
    until(|| !opener.opened().is_empty()).await;
    let mut page = input_page();
    if let Some((role, label, value)) = marker {
        let mut mode = el(91, role, label, r(40., 120.));
        mode.path = match change {
            "glide child" | "receipt child" => "AXWindow/AXWebArea/AXHeading/AXStaticText".into(),
            "glide status" => "AXWindow/AXWebArea/AXAlert/AXStaticText".into(),
            _ => format!("AXWindow/AXWebArea/{role}"),
        };
        mode.value = value.map(str::to_owned);
        page.elements.push(mode);
    }
    let win = page.info.win;
    p.fake.add_window(page);
    if mode_changed {
        idle(&p).await;
        return (p, llm);
    }
    until(|| {
        if change == "after dispatch" {
            clicks(&p.fake).len() > received
        } else {
            p.ui.actions_at_cursor.lock().unwrap().contains(&received)
        }
    })
    .await;
    let mut fresh = p.fake.snapshot_of(win).unwrap();
    // The token can be replaced with no movement and no scroll event. A
    // cached cursor preview must never be the token used for delivery.
    if let Some(change) = change.strip_prefix("glide ") {
        fresh.elements[3].token = "fresh:42".into();
        match change {
            "token" | "resize" | "unconfirmed" => (),
            "current" => fresh.elements[5].value = Some("current".into()),
            "selection" => fresh.elements[5].value = Some("0".into()),
            "heading" | "text" | "child" => fresh.elements[5].label = "Assessment".into(),
            "status" => fresh.elements[5].value = Some("Official session restored".into()),
            "timed mode" => fresh.elements[5].label = "Assessment 0:00:12.250".into(),
            "timed tick" => fresh.elements[5].label = "Practice 0:00:12.250".into(),
            "ticker" => fresh.elements[5].label = "Elapsed 00:02".into(),
            "focus" => {
                for field in fresh
                    .elements
                    .iter_mut()
                    .filter(|e| matches!(e.idx, 61 | 62))
                {
                    field.focused = !field.focused;
                }
            }
            "prefix" => fresh.elements.last_mut().unwrap().label = "Z".into(),
            "permission" => {
                fresh.elements.push(el(85, "AXButton", "Allow", r(5., 10.)));
                fresh
                    .elements
                    .push(el(86, "AXStaticText", "Camera access", r(5., 42.)));
            }
            "secure" => fresh.elements[3].secure = true,
            "disabled" => fresh.elements[3].enabled = false,
            "different page" => {
                for item in &mut fresh.elements[..2] {
                    item.value = Some("https://example.com/another".into());
                }
            }
            _ => unreachable!(),
        }
        p.fake.add_window(fresh);
        idle(&p).await;
        assert_eq!(snapshots_of(&p.fake, MAIL), 0);
        return (p, llm);
    }
    for e in &mut fresh.elements[2..] {
        e.token = format!("fresh:{}", e.idx);
        e.frame.y += 35.;
    }
    match change {
        "prefix" => fresh.elements.last_mut().unwrap().label = "Z".into(),
        "ambiguous" => {
            let mut other = fresh.elements[3].clone();
            other.path = "AXWindow/AXWebArea/AXGroup/AXButton".into();
            other.idx = 180;
            other.token = "another".into();
            other.frame.y += 90.;
            fresh.elements.push(other);
        }
        "result" => {
            let mut info = el(86, "AXStaticText", "A different mode", r(28., 130.));
            info.path = "AXWindow/AXWebArea/AXStaticText".into();
            fresh.elements.push(info);
        }
        "different page" => {
            for item in &mut fresh.elements[..2] {
                item.value = Some("https://example.com/another".into());
            }
        }
        "disabled" => fresh.elements[3].enabled = false,
        "momentum" | "momentum switch" | "momentum stop" | "momentum hung"
        | "momentum hung stop" => p
            .fake
            .set_latency_for("snapshot", std::time::Duration::from_millis(140)),
        "after dispatch" | "moved" | "manual takeover" => (),
        _ => unreachable!(),
    }
    p.fake.add_window(fresh);
    let input = |kind| PilotEvent::Activity {
        win,
        kind,
        x: 128.,
        y: 250.,
        t_ns: now_ns(),
    };
    if change == "manual takeover" {
        send(&p, input(ActivityKind::MouseDown)).await;
        until(|| !marks_named(&p.sink, names::TAKEOVER).is_empty()).await;
    }
    send(&p, input(ActivityKind::Scroll)).await;
    if change.starts_with("momentum") {
        until(|| {
            bars(&p.ui)
                .iter()
                .any(|b| b.text.contains("Checking the remaining buttons"))
        })
        .await;
        let mut rolling = p.fake.snapshot_of(win).unwrap();
        for e in &mut rolling.elements[2..] {
            e.frame.y += 15.;
        }
        p.fake.add_window(rolling);
        send(&p, input(ActivityKind::Scroll)).await;
        if change != "momentum" {
            // The first corrective read takes 140 ms. Intervene while
            // waiting for a quiet viewport, before the final read.
            tokio::time::sleep(std::time::Duration::from_millis(180)).await;
            if change.starts_with("momentum hung") {
                p.fake
                    .set_latency_for("snapshot", std::time::Duration::from_secs(60));
                tokio::time::sleep(std::time::Duration::from_millis(220)).await;
                if change == "momentum hung stop" {
                    send(
                        &p,
                        PilotEvent::Stop {
                            agent: None,
                            t_ns: now_ns(),
                        },
                    )
                    .await;
                    assert!(
                        p.pilot.idle(std::time::Duration::from_millis(300)).await,
                        "Stop waited on a pending page read."
                    );
                } else {
                    assert!(
                        p.pilot.idle(std::time::Duration::from_secs(3)).await,
                        "A hung page read blocked the turn."
                    );
                }
            } else if change == "momentum stop" {
                send(
                    &p,
                    PilotEvent::Stop {
                        agent: None,
                        t_ns: now_ns(),
                    },
                )
                .await;
            } else {
                let mut switched = p.fake.snapshot_of(win).unwrap();
                switched.elements.last_mut().unwrap().label = "X".into();
                p.fake.add_window(switched);
            }
        }
    }
    if change == "manual takeover" {
        tokio::time::sleep(std::time::Duration::from_millis(600)).await;
        assert_eq!(clicks(&p.fake), ["m:41"]);
        assert!(outcomes(&p).is_empty());
        send(
            &p,
            PilotEvent::Stop {
                agent: None,
                t_ns: now_ns(),
            },
        )
        .await;
    }
    idle(&p).await;
    assert_eq!(snapshots_of(&p.fake, MAIL), 0);
    (p, llm)
}

async fn reads_between_presses(change: &str) -> Vec<usize> {
    let (p, _) = interrupt(change, 1).await;
    assert_eq!(
        clicks(&p.fake),
        ["m:41", "fresh:42", "m:43"],
        "{:?}",
        outcomes(&p)
    );
    assert!(matches!(
        outcomes(&p).as_slice(),
        [StepOutcome::Answered { .. }]
    ));
    let calls = p.fake.calls();
    let between: Vec<_> = calls
        .split(|call| matches!(call, DriverCall::Click { .. }))
        .skip(1)
        .take(2)
        .map(|calls| {
            calls
                .iter()
                .filter(|c| matches!(c, DriverCall::Snapshot { .. }))
                .count()
        })
        .collect();
    assert!(p.ui.actions_at_cursor.lock().unwrap().contains(&2));
    between
}

#[tokio::test(start_paused = true)]
async fn a_received_symbol_can_preview_the_next_key_but_never_authorize_its_click() {
    // Receipt for A + fresh dispatch for B. The separate final button
    // still gets a new preview read after B's receipt and before dispatch.
    assert_eq!(reads_between_presses("glide token").await, [2, 3]);
    assert_eq!(reads_between_presses("glide ticker").await, [2, 3]);
    assert_eq!(reads_between_presses("glide timed tick").await, [2, 3]);
    // A resize after A invalidates the shortcut but not the click if the
    // normal full pipeline can independently revalidate the same button.
    assert_eq!(reads_between_presses("glide resize").await, [3, 3]);
    // The next click did land, but never produced its receipt. Do not
    // repeat that key or continue on to the submit button.
    let (p, _) = interrupt("glide unconfirmed", 1).await;
    assert_eq!(clicks(&p.fake), ["m:41", "fresh:42"]);
    assert!(matches!(outcomes(&p).as_slice(), [StepOutcome::Failed(_)]));
}

#[tokio::test(start_paused = true)]
async fn silent_changes_during_receipt_or_the_next_key_preview_invalidate_the_click() {
    for change in [
        "receipt mode",
        "receipt text",
        "receipt child",
        "glide current",
        "glide selection",
        "glide heading",
        "glide text",
        "glide child",
        "glide status",
        "glide timed mode",
        "glide permission",
        "glide different page",
        "glide prefix",
        "glide secure",
        "glide disabled",
        "glide focus",
    ] {
        let (p, _) = interrupt(change, 1).await;
        assert_eq!(clicks(&p.fake), ["m:41"], "{change}: {:?}", outcomes(&p));
        assert!(matches!(
            outcomes(&p).as_slice(),
            [StepOutcome::Failed(_) | StepOutcome::Blocked(_)]
        ));
    }
}

#[tokio::test(start_paused = true)]
async fn scroll_after_a_verified_prefix_repreviews_only_the_undelivered_button() {
    for (change, delivered) in [("moved", 1), ("moved", 2), ("momentum", 1)] {
        let (p, llm) = interrupt(change, delivered).await;
        let expected = if delivered == 1 {
            ["m:41", "fresh:42", "fresh:43"]
        } else {
            ["m:41", "m:42", "fresh:43"]
        };
        assert_eq!(clicks(&p.fake), expected, "{:?}", outcomes(&p));
        assert!(matches!(
            outcomes(&p).as_slice(),
            [StepOutcome::Answered { .. }]
        ));
        assert!(
            p.ui.actions_at_cursor
                .lock()
                .unwrap()
                .iter()
                .filter(|&&n| n == delivered)
                .count()
                >= 2
        );
        assert!(marks_named(&p.sink, names::TAKEOVER).is_empty());
        assert_eq!(llm.requests().len(), 5);
    }
}

#[tokio::test(start_paused = true)]
async fn scroll_cannot_replay_ambiguous_changed_or_possibly_delivered_input() {
    for change in [
        "prefix",
        "ambiguous",
        "different page",
        "result",
        "disabled",
        "manual takeover",
        "momentum stop",
        "momentum switch",
        "momentum hung stop",
        "momentum hung",
    ] {
        let (p, _) = interrupt(change, 1).await;
        assert_eq!(clicks(&p.fake), ["m:41"], "{change}: {:?}", outcomes(&p));
        assert!(
            !outcomes(&p)
                .iter()
                .any(|o| matches!(o, StepOutcome::Answered { .. } | StepOutcome::Done { .. }))
        );
    }
    for delivered in [0, 1, 2] {
        let (p, _) = interrupt("after dispatch", delivered).await;
        assert_eq!(
            clicks(&p.fake).len(),
            delivered + 1,
            "{delivered}: {:?}",
            outcomes(&p)
        );
        assert!(matches!(outcomes(&p).as_slice(), [StepOutcome::Failed(_)]));
    }
}
