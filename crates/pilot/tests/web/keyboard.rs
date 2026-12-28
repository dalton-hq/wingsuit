//! Desktop web views can require foreground access for text entry.
use super::*;
use wingsuit_proto::screen::Rect;

/// A desktop app registered to open web links. Its editor lives in its own
/// document, with no browser toolbar. Background typing is explicitly refused.
fn editor_page() -> WindowSnapshot {
    let mut page = guide_page();
    page.info = info(
        page.info.win,
        "Workbench",
        "test.workbench",
        "Project",
        true,
    );
    page.elements.truncate(1);
    page.elements[0].frame = page.info.frame;
    page.elements[0].value = Some("workbench://app/project".into());
    let mut field = el(31, "AXTextArea", "Message Project", r(200., 500.));
    field.path = "AXWindow/AXWebArea/AXTextArea".into();
    page.elements.push(field);
    page
}

fn editor(replies: &[&str]) -> (P, Arc<FakeLlm>) {
    let (p, _, llm) = page_pilot_on(editor_page(), replies);
    p.fake.set_web_apps(&[("Workbench", "test.workbench")]);
    p.fake.needs_foreground("type_text");
    (p, llm)
}

const DRAFT: &str = r#"{"note":"Drafting","actions":[{"do":"type","n":1,"text":"Look at café #3?"},{"do":"key","keys":"return"}],"done":false}"#;

async fn keyboard_ask(p: &P) -> u64 {
    ask_while_typing(p, "prepare a question about the café").await
}

async fn ask_while_typing(p: &P, request: &str) -> u64 {
    type_in(p, request).await;
    until(|| bars(&p.ui).iter().any(|b| b.borrow_id.is_some())).await;
    assert!(foreground_calls(p).is_empty());
    assert_eq!(typed(&p.fake).len(), 1);
    let ask = bars(&p.ui)
        .into_iter()
        .find(|b| b.borrow_id.is_some())
        .unwrap();
    assert!(ask.text.contains("Workbench") && ask.text.contains("keyboard"));
    ask.borrow_id.unwrap()
}

async fn allow_keyboard(p: &P, borrow_id: u64) {
    send(
        p,
        PilotEvent::AllowForeground {
            agent: "A".into(),
            borrow_id,
        },
    )
    .await;
    idle(p).await;
}

#[tokio::test(start_paused = true)]
async fn refused_typing_asks_then_rebinds_the_editor_and_returns_control_to_the_planner() {
    let (p, llm) = editor(&[
        DRAFT,
        r#"{"note":"Checked","actions":[],"answer":"Draft ready.","done":true}"#,
        r#"{"verdict":"achieved","reason":"draft visible"}"#,
    ]);
    let win = guide_page().info.win;
    p.fake.fresh_tokens(win);
    let id = keyboard_ask(&p).await;
    allow_keyboard(&p, id).await;
    let writes = typed(&p.fake);
    assert_eq!(writes.len(), 2);
    assert_ne!(writes[0].0, writes[1].0);
    assert_eq!(writes[1].1, "Look at café #3?");
    assert_eq!(foreground_calls(&p), [true, false]);
    assert!(pressed(&p.fake).is_empty());
    assert!(point_clicks(&p).is_empty());
    assert!(observation(&llm, 1).contains("Look at café #3?"));
    assert_eq!(
        p.fake.snapshot_of(win).unwrap().elements[1]
            .value
            .as_deref(),
        Some("Look at café #3?")
    );
}

#[tokio::test(start_paused = true)]
async fn refused_typing_without_permission_explains_the_block_and_never_sends() {
    let (p, _) = editor(&[DRAFT]);
    keyboard_ask(&p).await;
    idle(&p).await;
    assert_eq!(typed(&p.fake).len(), 1);
    assert!(foreground_calls(&p).is_empty() && pressed(&p.fake).is_empty());
    let bar = bars(&p.ui).pop().unwrap().text;
    assert!(
        bar.contains("background") && bar.contains("keyboard"),
        "{bar}"
    );
}

#[tokio::test(start_paused = true)]
async fn refused_typing_cannot_follow_a_replacement_draft_or_document() {
    for idx in [0, 1] {
        let (p, _) = editor(&[DRAFT]);
        let id = keyboard_ask(&p).await;
        let mut next = p.fake.snapshot_of(guide_page().info.win).unwrap();
        next.elements[idx].value = Some(
            if idx == 0 {
                "workbench://app/elsewhere"
            } else {
                "private draft"
            }
            .into(),
        );
        p.fake.add_window(next);
        allow_keyboard(&p, id).await;
        assert_eq!(typed(&p.fake).len(), 1);
        assert!(pressed(&p.fake).is_empty());
        assert!(!bars(&p.ui).pop().unwrap().text.contains("private draft"));
    }
}

#[tokio::test(start_paused = true)]
async fn a_selection_change_while_waiting_for_the_keyboard_cancels_the_write() {
    let (p, _) = editor(&[DRAFT]);
    let win = guide_page().info.win;
    let id = keyboard_ask(&p).await;
    let mut next = p.fake.snapshot_of(win).unwrap();
    let mut row = el(32, "AXRow", "Another conversation", r(30., 40.));
    row.selected = true;
    next.elements.push(row);
    p.fake.add_window(next);
    allow_keyboard(&p, id).await;
    assert_eq!(typed(&p.fake).len(), 1);
    assert!(pressed(&p.fake).is_empty());
    assert_eq!(p.fake.snapshot_of(win).unwrap().elements[1].value, None);
}

#[tokio::test(start_paused = true)]
async fn refused_typing_needs_readback_before_any_dependent_action() {
    let (p, llm) = editor(&[
        DRAFT,
        r#"{"note":"Sending","actions":[{"do":"key","keys":"return"}],"done":false}"#,
    ]);
    p.fake.drops_text(guide_page().info.win);
    let id = keyboard_ask(&p).await;
    allow_keyboard(&p, id).await;
    assert_eq!(typed(&p.fake).len(), 2);
    assert_eq!(foreground_calls(&p), [true, false]);
    assert!(pressed(&p.fake).is_empty());
    assert_eq!(turns(&llm).len(), 1);
    let bar = bars(&p.ui).pop().unwrap().text;
    assert!(bar.contains("verify") && bar.contains("text"), "{bar}");
}

const PRESS_RETURN: &str =
    r#"{"note":"Confirming","actions":[{"do":"key","keys":"return"}],"done":false}"#;

#[tokio::test(start_paused = true)]
async fn requesting_a_fresh_view_only_raises_the_unique_lent_window_and_discards_the_batch() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let refresh = r#"{"note":"Checking the window","actions":[{"do":"open","app":"Workbench","front":true},{"do":"type","n":1,"text":"stale"}],"done":false}"#;
    for (allowed, unique) in [(true, true), (false, true), (true, false)] {
        let (p, opener, llm) = page_pilot_on(editor_page(), &[refresh, SOLVED, VERDICT]);
        p.fake.set_web_apps(&[("Workbench", "test.workbench")]);
        let shown = Arc::new(AtomicBool::new(false));
        let visible = shown.clone();
        *opener.on_show.lock().unwrap() = Some(Box::new(move || {
            visible.store(true, Ordering::Relaxed);
        }));
        p.fake.on_read(guide_page().info.win, move |s| {
            s.info.on_screen = shown.load(Ordering::Relaxed);
            s.info.other_desktop = !s.info.on_screen;
            if s.info.on_screen {
                s.elements[1].label = "Message New project".into();
            }
        });
        if !unique {
            let mut peer = editor_page();
            peer.info.win.window_id += 1;
            peer.info.focused = false;
            peer.info.on_screen = false;
            peer.info.other_desktop = true;
            p.fake.add_window(peer);
        }
        send(&p, input_policy(allowed)).await;
        type_task(&p, "view", "Check the project in Workbench", None).await;
        idle(&p).await;
        let shown = allowed && unique;
        assert_eq!(opener.shown.lock().unwrap().len(), usize::from(shown));
        assert_eq!(observation(&llm, 1).contains("Message New project"), shown);
        if !allowed {
            assert!(observation(&llm, 1).contains("foreground access"));
        } else if !unique {
            assert!(observation(&llm, 1).contains("multiple windows"));
        }
        assert!(typed(&p.fake).is_empty() && pressed(&p.fake).is_empty());
        assert!(pointer_asks(&p).is_empty());
    }
}

#[tokio::test(start_paused = true)]
async fn a_frozen_editor_can_be_refreshed_under_the_existing_loan_without_retyping() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let (p, opener, llm) = page_pilot_on(editor_page(), &[DRAFT, SOLVED, VERDICT]);
    p.fake.set_web_apps(&[("Workbench", "test.workbench")]);
    p.fake.needs_foreground("type_text");
    let visible = Arc::new(AtomicBool::new(false));
    let shown = visible.clone();
    *opener.on_show.lock().unwrap() = Some(Box::new(move || {
        shown.store(true, Ordering::Relaxed);
    }));
    p.fake.on_read(guide_page().info.win, move |s| {
        if visible.load(Ordering::Relaxed) {
            s.info.on_screen = true;
            s.info.other_desktop = false;
            s.elements[1].value = Some("Look at café #3?".into());
        } else if s.elements[1].value.take().is_some() {
            s.info.on_screen = false;
            s.info.other_desktop = true;
        }
    });
    send(&p, input_policy(true)).await;
    panel(&p, "Draft a question about the café").await;
    assert_eq!(*opener.shown.lock().unwrap(), ["Workbench"]);
    assert_eq!(foreground_calls(&p), [true, false]);
    assert_eq!(typed(&p.fake).len(), 2);
    assert!(observation(&llm, 1).contains("Look at café #3?"));
    assert!(pressed(&p.fake).is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_delayed_draft_on_another_desktop_is_verified_without_another_write() {
    let (p, llm) = editor(&[DRAFT, SOLVED, VERDICT]);
    let win = guide_page().info.win;
    let start = std::sync::OnceLock::new();
    p.fake.on_read(win, move |s| {
        if s.elements[1].value.is_some() {
            start.get_or_init(tokio::time::Instant::now);
        }
        if let Some(sent) = start.get() {
            s.info.on_screen = false;
            s.info.other_desktop = true;
            s.elements[1].value =
                (sent.elapsed().as_millis() >= 1500).then(|| "Look at café #3?".to_owned());
        }
    });
    send(&p, input_policy(true)).await;
    panel(&p, "Draft a question about the café").await;
    assert_eq!(typed(&p.fake).len(), 2, "one refusal, one accepted write");
    assert!(pressed(&p.fake).is_empty());
    assert_eq!(foreground_calls(&p), [true, false]);
    assert!(
        turns(&llm).len() >= 2,
        "the agent should see the verified draft"
    );
    assert!(observation(&llm, 1).contains("Look at café #3?"));
}

#[tokio::test(start_paused = true)]
async fn off_desktop_text_cannot_confirm_a_changed_document_or_selection() {
    for change_page in [true, false] {
        let (p, llm) = editor(&[DRAFT, PRESS_RETURN]);
        p.fake.on_read(guide_page().info.win, move |s| {
            if s.elements[1].value.is_some() {
                s.info.on_screen = false;
                s.info.other_desktop = true;
                if change_page {
                    s.elements[0].value = Some("workbench://app/another".into());
                } else {
                    s.elements[0].selected = true;
                }
            }
        });
        send(&p, input_policy(true)).await;
        panel(&p, "Draft a question about the café").await;
        assert_eq!(typed(&p.fake).len(), 2);
        assert_eq!(turns(&llm).len(), 1);
        assert!(pressed(&p.fake).is_empty());
    }
}

#[tokio::test(start_paused = true)]
async fn a_refused_off_desktop_write_uses_the_existing_loan_and_rebinds_before_typing() {
    use std::sync::atomic::{AtomicBool, Ordering};

    for changed_document in [false, true] {
        let (p, opener, llm) = page_pilot_on(
            editor_page(),
            &[DRAFT, DRAFT, PRESS_RETURN, SOLVED, VERDICT],
        );
        let win = guide_page().info.win;
        p.fake.set_web_apps(&[("Workbench", "test.workbench")]);
        p.fake.needs_foreground("type_text");
        p.fake.needs_foreground("press_keys");
        p.fake.fresh_tokens(win);
        let visible = Arc::new(AtomicBool::new(false));
        let shown = visible.clone();
        let driver = p.fake.clone();
        *opener.on_show.lock().unwrap() = Some(Box::new(move || {
            assert_eq!(typed(&driver).len(), 1, "first try in the background");
            assert!(pressed(&driver).is_empty());
            shown.store(true, Ordering::Relaxed);
        }));
        p.fake.on_read(win, move |s| {
            s.info.on_screen = visible.load(Ordering::Relaxed);
            s.info.other_desktop = !s.info.on_screen;
            s.elements[1].focused = s.info.on_screen;
            if s.info.on_screen && changed_document {
                s.elements[0].value = Some("workbench://app/another".into());
            }
        });
        p.fake.on_keys(win, "return", |s| {
            assert!(s.info.on_screen && s.elements[1].focused);
            assert_eq!(s.elements[1].value.as_deref(), Some("Look at café #3?"));
            s.elements[1].value = None;
        });
        send(&p, input_policy(true)).await;
        panel(
            &p,
            "Type a question about the café and submit it with Return",
        )
        .await;
        assert_eq!(*opener.shown.lock().unwrap(), ["Workbench"]);
        assert!(bars(&p.ui).iter().all(|b| b.borrow_id.is_none()));
        assert!(set_values(&p.fake).is_empty());
        let writes = typed(&p.fake);
        if changed_document {
            assert_eq!(writes.len(), 1, "only the refused attempt");
            assert!(pressed(&p.fake).is_empty());
            continue;
        }
        assert!(observation(&llm, 1).contains("No input was sent"));
        assert_eq!(
            writes.len(),
            3,
            "two explicit refusals and one accepted write"
        );
        assert_ne!(writes[0].0, writes[2].0, "rebind after switching desktops");
        assert!(observation(&llm, 2).contains("Field 1 contains exactly what you typed"));
        assert_eq!(pressed(&p.fake), ["return"]);
        assert_eq!(
            foreground_calls(&p),
            [true, false, true, false, true, false]
        );
        assert_eq!(p.fake.snapshot_of(win).unwrap().elements[1].value, None);
    }
}

#[tokio::test(start_paused = true)]
async fn an_off_desktop_key_waits_for_a_new_plan_with_visible_focus() {
    use std::sync::atomic::{AtomicBool, Ordering};

    for key in ["left", "return"] {
        let stale = format!(
            r#"{{"note":"Editing","actions":[{{"do":"key","keys":"{key}"}},{{"do":"type","n":1,"text":"stale"}}],"done":false}}"#
        );
        let fresh = format!(
            r#"{{"note":"Editing","actions":[{{"do":"key","keys":"{key}"}}],"done":false}}"#
        );
        let mut page = editor_page();
        let win = page.info.win;
        page.elements[1].value = Some("Existing draft".into());
        let (p, opener, llm) = page_pilot_on(page, &[&stale, &fresh, SOLVED, VERDICT]);
        p.fake.set_web_apps(&[("Workbench", "test.workbench")]);
        p.fake.needs_foreground("press_keys");
        let visible = Arc::new(AtomicBool::new(false));
        let shown = visible.clone();
        let driver = p.fake.clone();
        *opener.on_show.lock().unwrap() = Some(Box::new(move || {
            assert!(
                pressed(&driver).is_empty(),
                "no blind key on another desktop"
            );
            shown.store(true, Ordering::Relaxed);
        }));
        p.fake.on_read(win, move |s| {
            s.info.on_screen = visible.load(Ordering::Relaxed);
            s.info.other_desktop = !s.info.on_screen;
            if s.info.on_screen {
                s.elements[1].focused = true;
                s.elements[1].label = "Message Visible project".into();
            }
        });
        let planner = llm.clone();
        let delivered = Arc::new(AtomicBool::new(false));
        let sent = delivered.clone();
        p.fake.on_keys(win, key, move |s| {
            assert!(s.info.on_screen && s.elements[1].focused);
            assert_eq!(turns(&planner).len(), 2, "discard the off-desktop plan");
            assert!(!sent.swap(true, Ordering::Relaxed), "never replay the key");
            if key == "return" {
                s.elements[1].value = None;
            }
        });
        send(&p, input_policy(true)).await;
        panel(&p, &format!("Press {key} once in the editor")).await;
        assert_eq!(*opener.shown.lock().unwrap(), ["Workbench"]);
        assert!(bars(&p.ui).iter().all(|b| b.borrow_id.is_none()));
        assert!(observation(&llm, 1).contains("Message Visible project"));
        assert!(typed(&p.fake).is_empty(), "discard the stale batch");
        assert!(delivered.load(Ordering::Relaxed));
        assert_eq!(pressed(&p.fake), [key, key], "one refusal, one delivery");
    }
}

#[tokio::test(start_paused = true)]
async fn a_verified_editor_on_another_desktop_can_use_background_controls_without_a_loan() {
    let write = r#"{"note":"Drafting","actions":[{"do":"set","n":1,"text":"Look at café #3?"}],"done":false}"#;
    let click = r#"{"note":"Previewing","actions":[{"do":"click","n":1}],"done":false}"#;
    let (p, _) = editor(&[DRAFT, write, click, SOLVED, VERDICT]);
    let win = guide_page().info.win;
    p.fake.on_read(win, |s| {
        s.info.on_screen = false;
        s.info.other_desktop = true;
        if s.elements.len() == 2 && s.elements[1].value.is_some() {
            let mut btn = el(32, "AXButton", "Preview", r(400., 520.));
            btn.path = "AXWindow/AXWebArea/AXButton".into();
            s.elements.push(btn);
        }
    });
    p.fake.on_click("m:32", |s| {
        assert_eq!(s.elements[1].value.as_deref(), Some("Look at café #3?"));
        s.elements[2].label = "Close preview".into();
    });
    send(&p, input_policy(false)).await;
    panel(&p, "Preview a question about the café").await;
    assert_eq!(typed(&p.fake).len(), 1, "one refused background write");
    // Setting a page field focuses that exact control before writing it.
    assert_eq!(clicks(&p.fake), ["m:31", "m:32"]);
    assert!(pressed(&p.fake).is_empty());
    assert!(bars(&p.ui).iter().all(|b| b.borrow_id.is_none()));
    assert!(foreground_calls(&p).is_empty() && point_clicks(&p).is_empty());
}

#[tokio::test(start_paused = true)]
async fn an_unavailable_window_during_readback_never_retypes_or_follows_a_replacement_page() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    for (hidden_reads, replaced) in [(7, false), (1, true), (usize::MAX, false)] {
        let (p, llm) = editor(&[
            DRAFT,
            PRESS_RETURN,
            r#"{"note":"Checked","actions":[],"answer":"Sent.","done":true}"#,
            r#"{"verdict":"achieved","reason":"message appeared"}"#,
        ]);
        let win = guide_page().info.win;
        let reads = AtomicUsize::new(0);
        p.fake.on_read(win, move |s| {
            s.elements[1].focused = true;
            if s.elements[1].value.as_deref() == Some("Look at café #3?") {
                let hidden = reads.fetch_add(1, Ordering::Relaxed) < hidden_reads;
                s.info.on_screen = !hidden;
                s.info.other_desktop = false;
                if !hidden && replaced {
                    s.elements[0].value = Some("workbench://app/another".into());
                }
            }
        });
        p.fake.on_keys(win, "return", |s| {
            assert!(s.info.on_screen && !s.info.other_desktop);
            s.elements[1].value = None;
        });
        let id = ask_while_typing(&p, "Type a question and submit it with Return").await;
        allow_keyboard(&p, id).await;
        assert_eq!(typed(&p.fake).len(), 2, "one refused and one accepted");
        if replaced || hidden_reads == usize::MAX {
            assert!(pressed(&p.fake).is_empty());
            assert_eq!(turns(&llm).len(), 1);
        } else {
            assert_eq!(pressed(&p.fake), ["return"]);
        }
    }
}

#[tokio::test(start_paused = true)]
async fn an_unverified_return_explains_the_missing_evidence_and_is_never_replayed() {
    let (p, llm) = editor(&[PRESS_RETURN, PRESS_RETURN]);
    panel(&p, "press return once").await;
    assert_eq!(pressed(&p.fake), ["return"]);
    assert_eq!(turns(&llm).len(), 1);
    let bar = bars(&p.ui).pop().unwrap().text;
    assert!(
        bar.contains("Return") && bar.contains("no change") && bar.contains("Check"),
        "{bar}"
    );
    let panel = status(&p).progress_panel();
    assert_eq!(
        panel.agents[0].steps.last().unwrap().text,
        "Couldn’t verify the result"
    );
}

#[tokio::test(start_paused = true)]
async fn after_a_refused_write_the_agent_can_read_the_result_and_choose_a_new_control() {
    let open =
        r#"{"note":"Finding the app","actions":[{"do":"open","app":"Workbench"}],"done":false}"#;
    let inspect =
        r#"{"note":"Checking the new options","actions":[{"do":"click","n":1}],"done":false}"#;
    let (p, llm) = editor(&[
        open,
        DRAFT,
        inspect,
        r#"{"note":"Checked","actions":[],"answer":"Preview is open.","done":true}"#,
        r#"{"verdict":"achieved","reason":"checked"}"#,
    ]);
    let win = guide_page().info.win;
    p.fake.add_window(mail());
    let mut background = p.fake.snapshot_of(win).unwrap();
    background.info.focused = false;
    p.fake.add_window(background);
    p.fake.set_front(MAIL);
    p.fake.on_read(win, |snap| {
        if snap.elements.len() == 2 && snap.elements[1].value.is_some() {
            let mut btn = el(32, "AXButton", "Preview", r(400., 520.));
            btn.path = "AXWindow/AXWebArea/AXButton".into();
            snap.elements.push(btn);
        }
    });
    p.fake.on_click("m:32", |snap| {
        snap.elements[2].label = "Close preview".into()
    });
    let id = ask_while_typing(&p, "Open Workbench and preview a question about the café").await;
    allow_keyboard(&p, id).await;
    assert!(observation(&llm, 0).contains("Mail"));
    assert!(observation(&llm, 1).contains("Message Project"));
    assert!(observation(&llm, 2).contains(r#"1. button "Preview""#));
    assert_eq!(point_clicks(&p), [(440., 532., true)]);
    assert_eq!(
        p.fake.snapshot_of(win).unwrap().elements[2].label,
        "Close preview"
    );
    assert!(pressed(&p.fake).is_empty());
}

#[tokio::test(start_paused = true)]
async fn foreground_typing_reports_an_unconfirmed_focus_without_exposing_driver_text() {
    let (p, _) = editor(&[DRAFT, DRAFT]);
    let id = keyboard_ask(&p).await;
    let error = wingsuit_hands::DriverError::Protocol("target_focus_unconfirmed".into());
    p.fake.fail_on("type_text", error);
    p.fake.fail_on(
        "type_text",
        wingsuit_hands::DriverError::BackgroundUnsupported("type_text".into()),
    );
    p.fake.fail_on(
        "type_text",
        wingsuit_hands::DriverError::Protocol("target_focus_unconfirmed".into()),
    );
    allow_keyboard(&p, id).await;
    let bar = bars(&p.ui).pop().unwrap().text;
    assert!(
        bar.contains("focus") && !bar.contains("target_focus_unconfirmed"),
        "{bar}"
    );
    assert!(pressed(&p.fake).is_empty());
    assert_eq!(foreground_calls(&p), [true, false, true, false]);
}

#[tokio::test(start_paused = true)]
async fn a_focus_refusal_lets_the_planner_decide_how_to_reach_the_field() {
    let (p, llm) = editor(&[
        DRAFT,
        r#"{"note":"Focusing","actions":[{"do":"mouse_click","n":1}],"done":false}"#,
        DRAFT,
        r#"{"note":"Checked","actions":[],"answer":"Draft ready.","done":true}"#,
        r#"{"verdict":"achieved","reason":"draft visible"}"#,
    ]);
    let id = keyboard_ask(&p).await;
    p.fake.fail_on(
        "type_text",
        wingsuit_hands::DriverError::Protocol("target_focus_unconfirmed".into()),
    );
    allow_keyboard(&p, id).await;
    assert!(turns(&llm).len() >= 4, "{:?}", outcomes(&p));
    let seen = observation(&llm, 1);
    assert!(
        seen.contains("focus") && seen.contains("nothing was typed"),
        "{seen}"
    );
    assert_eq!(point_clicks(&p).len(), 1);
    assert!(point_clicks(&p)[0].2);
    assert!(observation(&llm, 3).contains("Look at café #3?"));
    assert!(pressed(&p.fake).is_empty());
}

#[tokio::test(start_paused = true)]
async fn stopping_with_the_keyboard_question_open_invalidates_a_late_yes() {
    let (p, _) = editor(&[DRAFT]);
    let id = keyboard_ask(&p).await;
    send(
        &p,
        PilotEvent::Stop {
            agent: Some("A".into()),
            t_ns: now_ns(),
        },
    )
    .await;
    allow_keyboard(&p, id).await;
    assert!(foreground_calls(&p).is_empty() && pressed(&p.fake).is_empty());
    assert_eq!(typed(&p.fake).len(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_native_editor_can_use_the_same_keyboard_loan() {
    let (p, llm) = editor(&[
        DRAFT,
        r#"{"note":"Checked","actions":[],"answer":"Draft ready.","done":true}"#,
        r#"{"verdict":"achieved","reason":"draft visible"}"#,
    ]);
    let win = guide_page().info.win;
    let mut native = p.fake.snapshot_of(win).unwrap();
    native.elements.remove(0);
    native.elements[0].path = "AXWindow/AXTextArea".into();
    native.elements[0].label = "Notes".into();
    p.fake.set_web_apps(&[]);
    p.fake.add_window(native);
    p.fake.fresh_tokens(win);
    let id = keyboard_ask(&p).await;
    allow_keyboard(&p, id).await;
    assert_eq!(foreground_calls(&p), [true, false]);
    assert!(pressed(&p.fake).is_empty());
    assert_eq!(
        p.fake.snapshot_of(win).unwrap().elements[0]
            .value
            .as_deref(),
        Some("Look at café #3?")
    );
    assert!(observation(&llm, 1).contains("Look at café #3?"));
}

/// A click in the cropped image must land on the corresponding screen point,
/// even when the app paints its content behind the native window controls.
#[tokio::test(start_paused = true)]
async fn the_agent_sees_the_document_and_can_click_and_type_where_it_looks() {
    let (p, llm) = editor(&[
        r#"{"note":"Inspecting","actions":[{"do":"look"}],"done":false}"#,
        r#"{"note":"Choosing a field","actions":[{"do":"click","at":[325,287]}],"done":false}"#,
        DRAFT,
        r#"{"note":"Checked","actions":[],"answer":"Draft ready.","done":true}"#,
        r#"{"verdict":"achieved","reason":"draft visible"}"#,
    ]);
    let win = guide_page().info.win;
    let mut page = p.fake.snapshot_of(win).unwrap();
    page.elements[1].frame = r(285., 313.);
    let mut close = el(
        33,
        "AXButton",
        "close window",
        Rect {
            x: 15.,
            y: 20.,
            w: 16.,
            h: 16.,
        },
    );
    close.path = "AXWindow/AXButton".into();
    page.elements.push(close);
    p.fake.add_window(page);
    p.fake.set_capture(win, board_with_a_dot());
    p.fake.points_land(win);
    p.fake
        .on_click("m:31", |snap| snap.elements[1].focused = true);
    let id = keyboard_ask(&p).await;
    allow_keyboard(&p, id).await;
    assert!(pictured(&turns(&llm)[1].1));
    assert_eq!(point_clicks(&p), [(325., 325., false)]);
    let after = p.fake.snapshot_of(win).unwrap();
    assert!(after.elements[1].focused);
    assert_eq!(after.elements[1].value.as_deref(), Some("Look at café #3?"));
    assert!(pressed(&p.fake).is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_focused_field_click_does_not_need_to_change_the_text_to_have_worked() {
    let (p, llm) = editor(&[
        DRAFT,
        r#"{"note":"Positioning","actions":[{"do":"mouse_click","n":1}],"done":false}"#,
        r#"{"note":"Checked","actions":[],"answer":"Field focused.","done":true}"#,
        r#"{"verdict":"achieved","reason":"focus visible"}"#,
    ]);
    let win = guide_page().info.win;
    p.fake.on_read(win, |s| s.elements[1].focused = true);
    let id = keyboard_ask(&p).await;
    allow_keyboard(&p, id).await;
    assert_eq!(point_clicks(&p), [(240., 512., true)]);
    let after = observation(&llm, 2);
    assert!(after.contains("field has keyboard focus"), "{after}");
    assert!(pressed(&p.fake).is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_composer_line_break_waits_for_a_separate_keyboard_action_after_readback() {
    let (p, llm) = editor(&[
        r#"{"note":"Sending","actions":[{"do":"type","n":1,"text":"Hello!\n"}],"done":true}"#,
        PRESS_RETURN,
        r#"{"note":"Checked","actions":[],"answer":"Submitted.","done":true}"#,
        r#"{"verdict":"achieved","reason":"message appeared"}"#,
    ]);
    let win = guide_page().info.win;
    p.fake.on_read(win, |s| s.elements[1].focused = true);
    p.fake.on_keys(win, "return", |s| {
        assert_eq!(s.elements[1].value.as_deref(), Some("Hello!"));
        s.elements[1].value = None;
    });
    let id = ask_while_typing(&p, "Send Hello! with Return").await;
    allow_keyboard(&p, id).await;
    let writes = typed(&p.fake);
    assert_eq!(writes.len(), 2, "one refused, one accepted");
    assert!(writes.iter().all(|(_, text)| text == "Hello!"));
    assert!(observation(&llm, 1).contains("Return was not pressed"));
    assert!(observation(&llm, 1).contains("Field 1 contains exactly what you typed"));
    assert_eq!(pressed(&p.fake), ["return"]);
    assert_eq!(p.fake.snapshot_of(win).unwrap().elements[1].value, None);
}

#[tokio::test(start_paused = true)]
async fn a_key_the_agent_chooses_for_a_focused_editor_can_use_the_keyboard() {
    let (p, llm) = editor(&[
        DRAFT,
        PRESS_RETURN,
        r#"{"note":"Checked","actions":[],"answer":"Submitted.","done":true}"#,
        r#"{"verdict":"achieved","reason":"question appeared"}"#,
    ]);
    let win = guide_page().info.win;
    p.fake.on_read(win, |s| s.elements[1].focused = true);
    p.fake.on_keys(win, "return", |s| {
        assert_eq!(s.elements[1].value.as_deref(), Some("Look at café #3?"));
        s.elements[1].value = None;
    });
    let id = ask_while_typing(&p, "Type a question and press Return to submit it").await;
    allow_keyboard(&p, id).await;
    assert!(observation(&llm, 1).contains("Look at café #3?"));
    assert!(observation(&llm, 1).contains("Field 1 contains exactly what you typed"));
    assert_eq!(p.fake.snapshot_of(win).unwrap().elements[1].value, None);
    assert!(!observation(&llm, 2).contains("contains exactly what you typed"));
    assert_eq!(foreground_calls(&p), [true, false, true, false]);
    assert_eq!(pressed(&p.fake), ["return"]);
}

#[tokio::test(start_paused = true)]
async fn return_can_add_a_heading_and_the_actual_message_to_the_same_document() {
    for (appended, changed, redraw) in [
        (true, false, false),
        (true, false, true),
        (true, true, true),
        (false, false, true),
        (false, false, false),
    ] {
        let (p, llm) = editor(&[DRAFT, PRESS_RETURN, SOLVED, VERDICT]);
        let win = guide_page().info.win;
        let mut page = p.fake.snapshot_of(win).unwrap();
        page.elements[1].focused = true;
        page.elements
            .push(el(40, "AXHeading", "Project", r(110., 140.)));
        page.elements
            .push(el(41, "AXStaticText", "Look at café #3?", r(110., 170.)));
        if redraw {
            page.elements
                .push(el(44, "AXHeading", "Previous author", r(110., 180.)));
        }
        p.fake.add_window(page);
        // A scrolling transcript evicts an old heading and briefly disables the
        // editor while the newly submitted message is laid out.
        let reads = std::sync::atomic::AtomicUsize::new(0);
        p.fake.on_read(win, move |s| {
            // A rich text editor also exposes its own draft as static text.
            s.elements.retain(|e| e.idx != 45);
            if let Some(draft) = s.elements[1].value.as_deref() {
                let mut echo = el(45, "AXStaticText", draft, r(200., 500.));
                echo.path = "AXWindow/AXWebArea/AXTextArea/AXStaticText".into();
                s.elements.push(echo);
            }
            if redraw && s.elements.iter().any(|e| e.label == "Author") {
                s.elements[1].enabled =
                    reads.fetch_add(1, std::sync::atomic::Ordering::Relaxed) > 0;
            }
        });
        p.fake
            .set_key_effect(win, "return", wingsuit_hands::driver::Effect::Unverifiable);
        p.fake.on_keys(win, "return", move |s| {
            let draft = s.elements[1].value.take().unwrap();
            s.elements.retain(|e| e.idx != 45);
            if changed {
                s.elements[2].label = "Other conversation".into();
            }
            if redraw {
                s.elements.pop();
            }
            s.elements
                .push(el(42, "AXHeading", "Author", r(110., 190.)));
            if appended {
                s.elements
                    .push(el(43, "AXStaticText", &draft, r(110., 220.)));
            }
        });
        send(&p, input_policy(true)).await;
        panel(&p, "Type a question about the café and press Return").await;
        assert_eq!(pressed(&p.fake), ["return"]);
        assert_eq!(turns(&llm).len() > 2, appended && !changed);
    }
}

#[tokio::test(start_paused = true)]
async fn the_keyboard_cannot_follow_focus_to_another_control_during_permission() {
    let (p, _) = editor(&[PRESS_RETURN]);
    let win = guide_page().info.win;
    let mut page = p.fake.snapshot_of(win).unwrap();
    page.elements[1].focused = true;
    page.elements[1].value = Some("a draft".into());
    p.fake.add_window(page.clone());
    p.fake.needs_foreground("press_keys");
    type_in(&p, "Press Return to submit my draft").await;
    until(|| bars(&p.ui).iter().any(|b| b.borrow_id.is_some())).await;
    let id = bars(&p.ui).iter().find_map(|b| b.borrow_id).unwrap();
    page.elements[1].focused = false;
    p.fake.add_window(page);
    allow_keyboard(&p, id).await;
    assert_eq!(
        pressed(&p.fake),
        ["return"],
        "only the explicitly refused background call"
    );
    assert!(bars(&p.ui).last().unwrap().text.contains("changed"));
}

#[tokio::test(start_paused = true)]
async fn an_unverified_key_on_the_lent_keyboard_is_never_replayed() {
    let (p, llm) = editor(&[DRAFT, PRESS_RETURN, PRESS_RETURN]);
    let win = guide_page().info.win;
    p.fake.on_read(win, |s| s.elements[1].focused = true);
    let id = ask_while_typing(&p, "Type a question and submit it").await;
    allow_keyboard(&p, id).await;
    assert_eq!(foreground_calls(&p), [true, false, true, false]);
    assert_eq!(pressed(&p.fake), ["return"]);
    assert_eq!(turns(&llm).len(), 2);
    assert!(bars(&p.ui).last().unwrap().text.contains("no change"));
    assert_eq!(
        status(&p).progress_panel().agents[0]
            .steps
            .last()
            .unwrap()
            .text,
        "Couldn’t verify the result"
    );
}

#[tokio::test(start_paused = true)]
async fn replanning_cannot_duplicate_a_verified_draft_or_run_the_stale_send() {
    let repeat = r#"{"note":"Trying again","actions":[{"do":"type","text":"Look at café #3?"},{"do":"key","keys":"return"}],"done":false}"#;
    let (p, llm) = editor(&[
        DRAFT,
        repeat,
        r#"{"note":"Checked","actions":[],"answer":"Draft ready.","done":true}"#,
        r#"{"verdict":"achieved","reason":"draft visible"}"#,
    ]);
    let win = guide_page().info.win;
    p.fake.fresh_tokens(win);
    let id = keyboard_ask(&p).await;
    allow_keyboard(&p, id).await;
    assert_eq!(typed(&p.fake).len(), 2, "one refused, one accepted");
    assert!(pressed(&p.fake).is_empty());
    assert_eq!(
        p.fake.snapshot_of(win).unwrap().elements[1]
            .value
            .as_deref(),
        Some("Look at café #3?")
    );
    assert!(observation(&llm, 2).contains("already"));
}

#[tokio::test(start_paused = true)]
async fn side_by_side_editors_are_distinguishable_even_with_the_same_label() {
    let (p, llm) = editor(&[r#"{"note":"Checked","actions":[],"answer":"Two.","done":true}"#]);
    let mut page = p.fake.snapshot_of(guide_page().info.win).unwrap();
    let mut right = page.elements[1].clone();
    right.idx = 32;
    right.token = "m:32".into();
    right.frame.x = 500.;
    page.elements.insert(1, right);
    p.fake.add_window(page);
    panel(&p, "how many editors are there?").await;
    let shown = observation(&llm, 0);
    let editors: Vec<_> = shown
        .lines()
        .filter(|l| l.contains("area \"Message Project\""))
        .collect();
    assert_eq!(editors.len(), 2);
    assert!(
        editors[0].contains("left") && editors[1].contains("right"),
        "{editors:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_persistent_planner_stops_after_being_shown_the_verified_entry() {
    let (p, llm) = editor(&[DRAFT, DRAFT, DRAFT, DRAFT]);
    let id = keyboard_ask(&p).await;
    allow_keyboard(&p, id).await;
    assert_eq!(typed(&p.fake).len(), 2);
    assert!(pressed(&p.fake).is_empty());
    assert_eq!(turns(&llm).len(), 3);
    let bar = bars(&p.ui).pop().unwrap().text;
    assert!(bar.contains("already") && !bar.contains("café"), "{bar}");
}

#[tokio::test(start_paused = true)]
async fn editor_positions_follow_geometry_even_when_focus_changes_the_ranking() {
    let (p, llm) = editor(&[r#"{"note":"Checked","actions":[],"answer":"Three.","done":true}"#]);
    let mut page = p.fake.snapshot_of(guide_page().info.win).unwrap();
    for (idx, x) in [(32, 360.), (33, 520.)] {
        let mut next = page.elements[1].clone();
        next.idx = idx;
        next.token = format!("m:{idx}");
        next.frame.x = x;
        next.focused = idx == 33;
        page.elements.push(next);
    }
    p.fake.add_window(page);
    panel(&p, "which Message Project field has focus?").await;
    let shown = observation(&llm, 0);
    let editors: Vec<_> = shown
        .lines()
        .filter(|l| l.contains("area \"Message Project\"") && !l.contains("Focused:"))
        .collect();
    assert_eq!(editors.len(), 3);
    assert!(
        editors[0].contains("right")
            && editors[1].contains("left")
            && editors[2].contains("2 of 3"),
        "{editors:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_refused_editor_write_cannot_be_followed_by_blind_return() {
    let (p, _) = editor(&[DRAFT, PRESS_RETURN]);
    let id = keyboard_ask(&p).await;
    p.fake.fail_on(
        "type_text",
        wingsuit_hands::DriverError::Protocol("target_focus_unconfirmed".into()),
    );
    allow_keyboard(&p, id).await;
    assert!(pressed(&p.fake).is_empty());
    assert!(bars(&p.ui).last().unwrap().text.contains("focus"));
}

#[tokio::test(start_paused = true)]
async fn an_editor_loan_does_not_upgrade_a_refused_window_shortcut() {
    let (p, _) = editor(&[
        DRAFT,
        r#"{"note":"Finding","actions":[{"do":"key","keys":"cmd+f"}],"done":false}"#,
        r#"{"note":"Checked","actions":[],"answer":"Draft ready.","done":true}"#,
        r#"{"verdict":"achieved","reason":"draft visible"}"#,
    ]);
    p.fake
        .on_read(guide_page().info.win, |s| s.elements[1].focused = true);
    p.fake.needs_foreground("press_keys");
    let id = keyboard_ask(&p).await;
    allow_keyboard(&p, id).await;
    assert_eq!(pressed(&p.fake), ["cmd+f"]);
    assert_eq!(foreground_calls(&p), [true, false]);
}

#[tokio::test(start_paused = true)]
async fn navigation_can_be_verified_by_a_changed_caret_without_a_text_change() {
    let (p, llm) = editor(&[
        DRAFT,
        r#"{"note":"Moving","actions":[{"do":"key","keys":"left"}],"done":false}"#,
        r#"{"note":"Checked","actions":[],"answer":"Caret moved.","done":true}"#,
        r#"{"verdict":"achieved","reason":"caret moved"}"#,
    ]);
    let win = guide_page().info.win;
    p.fake.on_read(win, |s| s.elements[1].focused = true);
    p.fake.set_text_caret(win, Some((16, 0)));
    let id = keyboard_ask(&p).await;
    tokio::join!(allow_keyboard(&p, id), async {
        until(|| !pressed(&p.fake).is_empty()).await;
        p.fake.set_text_caret(win, Some((15, 0)));
    });
    assert_eq!(pressed(&p.fake), ["left"]);
    assert!(turns(&llm).len() >= 3);
    assert!(observation(&llm, 2).contains("used the keyboard"));
}

#[tokio::test(start_paused = true)]
async fn a_direct_editor_click_reports_the_focus_that_the_new_observation_proves() {
    let (p, llm) = editor(&[
        r#"{"note":"Focusing","actions":[{"do":"click","n":1}],"done":false}"#,
        r#"{"note":"Checked","actions":[],"answer":"Field focused.","done":true}"#,
        r#"{"verdict":"achieved","reason":"focus visible"}"#,
    ]);
    let win = guide_page().info.win;
    p.fake.on_read(win, |s| s.elements[1].focused = true);
    p.fake.pointer_only(win);
    panel(&p, "click the empty text area").await;
    assert_eq!(clicks(&p.fake).len(), 1);
    assert!(point_clicks(&p).is_empty());
    assert!(observation(&llm, 1).contains("field has keyboard focus"));
}

fn input_policy(enabled: bool) -> PilotEvent {
    PilotEvent::Config(Arc::new(PilotConfig {
        always_allow_mouse_keyboard: enabled,
        ..PilotConfig::default()
    }))
}

#[tokio::test(start_paused = true)]
async fn a_reviewed_type_in_an_empty_editor_uses_existing_permission_without_replanning() {
    let review = r#"{"requested":"Project","evidence":"Message Project","reason":"The editor matches.","expects_reply":false,"decision":"proceed"}"#;
    let (p, llm) = editor(&[DRAFT, review, PRESS_RETURN, review, SOLVED, VERDICT]);
    let win = guide_page().info.win;
    let mut page = p.fake.snapshot_of(win).unwrap();
    let mut heading = el(32, "AXHeading", "Project", r(200., 100.));
    heading.path = "AXWindow/AXWebArea/AXHeading".into();
    page.elements.push(heading);
    page.elements[1].focused = true;
    p.fake.add_window(page);
    p.fake.on_keys(win, "return", |s| {
        assert_eq!(s.elements[1].value.as_deref(), Some("Look at café #3?"));
        s.elements[1].value = None;
    });
    send(&p, input_policy(true)).await;
    panel(&p, "Send Project a question about the café").await;
    assert_eq!(
        typed(&p.fake).len(),
        2,
        "one refusal and one verified write"
    );
    assert!(
        !p.fake
            .calls()
            .iter()
            .any(|call| matches!(call, DriverCall::SetValue { .. }))
    );
    assert!(pointer_asks(&p).is_empty());
    assert!(observation(&llm, 2).contains("Field 1 contains exactly what you typed"));
    assert_eq!(pressed(&p.fake), ["return"]);
    assert_eq!(foreground_calls(&p), [true, false, true, false]);
}

#[tokio::test(start_paused = true)]
async fn always_allow_uses_the_keyboard_only_when_needed_and_is_not_a_timed_loan() {
    let (p, _) = editor(&[DRAFT, SOLVED, VERDICT, DRAFT, SOLVED, VERDICT]);
    let original = p.fake.snapshot_of(guide_page().info.win).unwrap();
    send(&p, input_policy(true)).await;
    panel(&p, "prepare a question about the café").await;
    assert!(bars(&p.ui).iter().all(|b| b.borrow_id.is_none()));
    assert_eq!(typed(&p.fake).len(), 2);
    assert_eq!(foreground_calls(&p), [true, false]);
    assert!(pressed(&p.fake).is_empty());

    p.fake.add_window(original);
    send(&p, input_policy(false)).await;
    type_in(&p, "prepare a question about the café").await;
    until(|| bars(&p.ui).iter().any(|b| b.borrow_id.is_some())).await;
    assert_eq!(typed(&p.fake).len(), 3);
    assert_eq!(foreground_calls(&p), [true, false]);
    let id = bars(&p.ui).iter().find_map(|b| b.borrow_id).unwrap();
    allow_keyboard(&p, id).await;
    assert_eq!(foreground_calls(&p), [true, false, true, false]);
}

#[tokio::test(start_paused = true)]
async fn always_allow_can_answer_an_open_input_request() {
    let (p, _) = editor(&[DRAFT, SOLVED, VERDICT]);
    keyboard_ask(&p).await;
    send(&p, input_policy(true)).await;
    idle(&p).await;
    assert_eq!(typed(&p.fake).len(), 2);
    assert_eq!(foreground_calls(&p), [true, false]);
}

#[tokio::test(start_paused = true)]
async fn always_allow_is_inactive_without_an_interactive_shell() {
    for headless in [true, false] {
        let (p, _) = editor(&[DRAFT]);
        send(
            &p,
            PilotEvent::Config(Arc::new(PilotConfig {
                headless,
                always_allow_mouse_keyboard: true,
                ..PilotConfig::default()
            })),
        )
        .await;
        if !headless {
            send(&p, PilotEvent::Shell { attached: false }).await;
        }
        panel(&p, "prepare a question about the café").await;
        assert!(bars(&p.ui).iter().all(|b| b.borrow_id.is_none()));
        assert!(foreground_calls(&p).is_empty());
        assert!(pressed(&p.fake).is_empty());
    }
}

#[tokio::test(start_paused = true)]
async fn always_allow_does_not_preempt_a_background_click() {
    let (probe, _, llm) = page_pilot_on(order_form(), &[SOLVED]);
    panel(&probe, "tick bacon").await;
    let bacon = number(&observation(&llm, 0), "Bacon");
    let tick =
        format!(r#"{{"note":"Ticking","actions":[{{"do":"click","n":{bacon}}}],"done":false}}"#);
    let win = order_form().info.win;
    let (p, _, _) = page_pilot_on(order_form(), &[&tick, &tick, &tick, SOLVED, VERDICT]);
    p.fake.pointer_only(win);
    p.fake.set_capture(win, drawn_board().1);
    send(&p, input_policy(true)).await;
    panel(&p, "tick bacon").await;
    assert_eq!(clicks(&p.fake), ["m:40"]);
    assert_eq!(foreground_calls(&p), [true, false]);
    assert!(pointer_asks(&p).is_empty());
    assert_eq!(point_clicks(&p), [(60., 162., true)]);
}

/// A click that waits while another agent has the mouse was aimed at the window as it was.
/// Once the person used that window meanwhile it is not sent, and the agent looks again.
#[tokio::test(start_paused = true)]
async fn a_click_queued_behind_another_agent_is_planned_again_once_the_person_used_the_window() {
    let (probe, _, llm) = page_pilot_on(order_form(), &[SOLVED]);
    panel(&probe, "tick bacon").await;
    let bacon = number(&observation(&llm, 0), "Bacon");
    let tick =
        format!(r#"{{"note":"Ticking","actions":[{{"do":"click","n":{bacon}}}],"done":false}}"#);
    let win = order_form().info.win;
    // Planned blind, planned again seeing and pressed in the background, then pressed with the person's mouse.
    let replies: [&str; 6] = [&tick, &tick, &tick, SOLVED, VERDICT, SOLVED];
    let (p, _, llm) = page_pilot_on(order_form(), &replies);
    // Only the person's mouse reaches the box.
    p.fake.pointer_only(win);
    p.fake.set_capture(win, drawn_board().1);
    let cancel = tokio_util::sync::CancellationToken::new();
    let holder = p.pilot.agents().lend("B", &cancel, |_| {}).await.unwrap();
    send(&p, input_policy(true)).await;
    let task = PilotEvent::UserTask {
        text: "tick bacon".into(),
        t_ns: now_ns(),
    };
    send(&p, task).await;
    until(|| {
        status(&p)
            .agents
            .iter()
            .any(|a| a.steps.iter().any(|s| s.text == copy::waiting_for("B")))
    })
    .await;
    // How many plans were made before the person's click.
    let planned = turns(&llm).len();
    send(
        &p,
        PilotEvent::Activity {
            win,
            kind: wingsuit_proto::messages::ActivityKind::MouseDown,
            x: 1.0,
            y: 1.0,
            t_ns: now_ns(),
        },
    )
    .await;
    until(|| p.pilot.tx.capacity() == p.pilot.tx.max_capacity()).await;
    drop(holder);
    until(|| turns(&llm).len() > planned).await;
    let told = shown(&turns(&llm)[planned].1);
    assert!(told.contains(copy::DRIVE_VIEW_MOVED), "{told}");
    idle(&p).await;
    assert!(foreground_calls(&p).is_empty(), "the mouse was taken");
}

const PLAY: &str = "play the tango game that's open";
const FOX: &str = "the quick brown fox jumps over the lazy";

/// A board whose cell takes text in front, after a click on it with the mouse.
async fn cell_that_takes_text(text: &str) -> P {
    let (probe, _, llm) = page_pilot_on(board(), &[SOLVED]);
    panel(&probe, PLAY).await;
    let cell = numbers(&observation(&llm, 0), "Empty")[0];
    let look = r#"{"note":"Looking","actions":[{"do":"look"}],"done":false}"#;
    let fill = format!(
        r#"{{"note":"Filling","actions":[{{"do":"click","n":{cell},"how":"mouse"}},{{"do":"type","n":{cell},"text":"{text}"}}],"done":false}}"#
    );
    let win = board().info.win;
    let (p, _, _) = page_pilot_on(board(), &[look, &fill, SOLVED, VERDICT]);
    p.fake.pointer_only(win);
    p.fake.set_capture(win, drawn_board().1);
    p.fake.on_click("m:40", |s| {
        if let Some(cell) = s.elements.iter_mut().find(|e| e.idx == 40) {
            cell.label = "Sun".into();
        }
    });
    p.fake.set_latency_for("type_front_text", ms(1000));
    send(&p, input_policy(true)).await;
    p
}

fn typed_in_front(p: &P) -> Vec<String> {
    p.fake
        .calls()
        .into_iter()
        .filter_map(|c| match c {
            DriverCall::TypeFrontText { text, .. } => Some(text),
            _ => None,
        })
        .collect()
}

#[tokio::test(start_paused = true)]
async fn text_in_front_goes_in_stretches_under_one_lend() {
    let p = cell_that_takes_text(FOX).await;
    panel(&p, PLAY).await;
    assert_eq!(
        typed_in_front(&p),
        ["the quick brown fox jumps over", " the lazy"],
        "{:?}",
        outcomes(&p)
    );
    // One lend for the click and one for the text.
    assert_eq!(foreground_calls(&p), [true, false, true, false]);
    assert!(typed(&p.fake).is_empty() && pressed(&p.fake).is_empty());
}

#[tokio::test(start_paused = true)]
async fn nothing_more_is_typed_in_front_after_a_stop_or_a_withdrawn_permission() {
    for event in [
        input_policy(false),
        PilotEvent::Stop {
            agent: None,
            t_ns: now_ns(),
        },
    ] {
        let p = cell_that_takes_text(FOX).await;
        send(
            &p,
            PilotEvent::UserTask {
                text: PLAY.into(),
                t_ns: now_ns(),
            },
        )
        .await;
        until(|| !typed_in_front(&p).is_empty()).await;
        send(&p, event).await;
        idle(&p).await;
        assert_eq!(typed_in_front(&p), ["the quick brown fox jumps over"]);
        assert_eq!(foreground_calls(&p).last(), Some(&false));
        assert!(typed(&p.fake).is_empty() && pressed(&p.fake).is_empty());
    }
}

#[tokio::test(start_paused = true)]
async fn always_allow_can_be_revoked_while_another_agent_holds_the_screen() {
    for event in [
        input_policy(false),
        PilotEvent::Shell { attached: false },
        PilotEvent::Stop {
            agent: None,
            t_ns: now_ns(),
        },
    ] {
        let (p, _) = editor(&[DRAFT]);
        let cancel = tokio_util::sync::CancellationToken::new();
        let holder = p.pilot.agents().lend("B", &cancel, |_| {}).await.unwrap();
        send(&p, input_policy(true)).await;
        type_in(&p, "prepare a question about the café").await;
        until(|| {
            status(&p)
                .agents
                .iter()
                .any(|a| a.steps.iter().any(|s| s.text == copy::waiting_for("B")))
        })
        .await;
        send(&p, event).await;
        until(|| p.pilot.tx.capacity() == p.pilot.tx.max_capacity()).await;
        drop(holder);
        idle(&p).await;
        assert!(foreground_calls(&p).is_empty());
        assert_eq!(typed(&p.fake).len(), 1);
        assert!(pressed(&p.fake).is_empty());
    }
}

#[tokio::test(start_paused = true)]
async fn disabling_always_allow_requires_a_fresh_loan_before_return() {
    let (p, _) = editor(&[DRAFT, PRESS_RETURN]);
    let win = guide_page().info.win;
    let tx = p.pilot.tx.clone();
    let revoked = std::sync::atomic::AtomicBool::new(false);
    p.fake.on_read(win, move |s| {
        s.elements[1].focused = true;
        if s.elements[1].value.as_deref() == Some("Look at café #3?")
            && !revoked.swap(true, std::sync::atomic::Ordering::Relaxed)
        {
            tx.try_send(input_policy(false)).unwrap();
        }
    });
    // A real read leaves the pilot time to take the setting in.
    p.fake.set_latency_for("snapshot", ms(1));
    send(&p, input_policy(true)).await;
    type_in(&p, "Type a question and submit it with Return").await;
    until(|| bars(&p.ui).iter().any(|b| b.borrow_id.is_some())).await;
    assert_eq!(typed(&p.fake).len(), 2);
    assert_eq!(foreground_calls(&p), [true, false]);
    assert!(pressed(&p.fake).is_empty());
    send(
        &p,
        PilotEvent::Stop {
            agent: None,
            t_ns: now_ns(),
        },
    )
    .await;
    idle(&p).await;
    assert!(pressed(&p.fake).is_empty());
}
