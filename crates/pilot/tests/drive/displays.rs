//! Cross-display discovery with fake windows. Only the chosen window may be read.
use super::*;

const LEFT: WindowRef = WindowRef {
    pid: MAIL.pid,
    window_id: 89,
};

fn two_screens(fake: &FakeDriver) {
    let main = Rect {
        x: 0.,
        y: 0.,
        w: 1440.,
        h: 900.,
    };
    fake.set_display_frames(vec![main, Rect { x: -1440., ..main }]);
}

fn on_left(mut snap: WindowSnapshot) -> WindowSnapshot {
    snap.info.focused = false;
    snap.info.frame.x -= 1400.;
    for e in &mut snap.elements {
        e.frame.x -= 1400.;
    }
    snap
}

fn campaign() -> WindowSnapshot {
    let mut page = on_left(browser_page("https://example.com/launch"));
    page.info.win = LEFT;
    page.info.title = "Launch campaign — unpublished draft".into();
    page.elements[1].label.clone_from(&page.info.title);
    page.elements[2].label = "Review replies".into();
    page
}

#[tokio::test(start_paused = true)]
async fn a_stale_window_from_a_page_never_becomes_an_app_launch() {
    for label in [r#"Notes — "Gone""#, "Notes - “Gone”", "Notes — Shared"] {
        let llm = ScriptLlm::new(vec![
            says(turn(
                "Finding the document",
                vec![act(json!({"do":"open","app":label}))],
                false,
            )),
            says(answer_turn("No unique match.")),
        ]);
        let h = harness(PilotConfig::default(), llm.clone(), vec![]);
        let start = browser_page("https://example.com/chat");
        h.s.fake.add_window(start.clone());
        h.s.fake.add_window(second_note("Shared"));
        let mut duplicate = second_note("Shared");
        duplicate.info.win.window_id += 1;
        h.s.fake.add_window(duplicate);
        let out = drive(
            &h.s.ctx,
            &start.info,
            &goal("Go back to the document"),
            h.host.as_ref(),
        )
        .await;
        assert_eq!(out.win.win, start.info.win, "{label}");
        assert!(opened(&h.s.fake).is_empty(), "{label}");
        assert!(llm.seen(1).contains("window choice"), "{label}");
    }
}

#[tokio::test(start_paused = true)]
async fn an_installed_app_can_have_a_dash_in_its_name() {
    let app = "Writer - Studio";
    let llm = ScriptLlm::new(vec![
        says(turn(
            "Opening the app",
            vec![act(json!({"do":"open","app":app}))],
            false,
        )),
        says(answer_turn("Opened.")),
    ]);
    let h = harness(PilotConfig::default(), llm, vec![]);
    h.s.fake.set_apps(vec![app.into()]);
    drive(
        &h.s.ctx,
        &notes_win(),
        &goal("Open Writer - Studio"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(opened(&h.s.fake), [app]);
}

#[tokio::test(start_paused = true)]
async fn a_repeated_stale_window_choice_asks_for_the_window() {
    let open = || {
        says(turn(
            "Finding the document",
            vec![act(json!({"do":"open","app":"Notes — Missing"}))],
            false,
        ))
    };
    let llm = ScriptLlm::new(vec![open(), open()]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("Find the missing window"),
        h.host.as_ref(),
    )
    .await;
    assert!(matches!(out.end, DriveEnd::Asked(ref q) if q.contains("window")));
    assert_eq!(llm.requests().len(), 2);
    assert!(opened(&h.s.fake).is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_shortened_window_line_keeps_the_identity_of_the_document() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen| {
            let line = seen.lines().find(|s| s.contains("Quarterly")).unwrap();
            assert!(line.contains('…') && line.contains("[window "));
            turn(
                "Opening the document",
                vec![act(json!({"do":"open","app":line}))],
                false,
            )
            .to_string()
        }),
        says(answer_turn("Read.")),
    ]);
    let h = harness(PilotConfig::default(), llm, vec![]);
    h.s.fake.add_window(second_note(
        "Quarterly planning for the entire department and the engineering team",
    ));
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("Read my other document"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(out.win.win, SECOND);
    assert!(opened(&h.s.fake).is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_verified_page_can_switch_to_a_second_browser_window_without_reading_it_first() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen| {
            assert!(seen.contains("screen 1"), "{seen}");
            assert!(
                !seen.contains("unpublished") && !seen.contains("Review replies"),
                "{seen}"
            );
            assert!(
                !seen.contains("Incognito") && !seen.contains("1Password"),
                "{seen}"
            );
            let line = seen
                .lines()
                .find(|s| {
                    s.starts_with("Safari — ") && s.contains("screen 2") && s.contains("left")
                })
                .expect("a distinct option for the other screen");
            assert!(line.contains("matches goal"), "{line}");
            turn(
                "Checking campaign",
                vec![act(json!({"do":"open","app":line}))],
                false,
            )
            .to_string()
        }),
        says(answer_turn("Read.")),
    ]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    two_screens(&h.s.fake);
    let start = browser_page("https://example.com/chat");
    h.s.fake.add_window(start.clone());
    h.s.fake.add_window(campaign());
    let mut private = campaign();
    private.info.win.window_id += 1;
    private.info.title = "Launch campaign - Incognito".into();
    h.s.fake.add_window(private.clone());
    let result = drive(
        &h.s.ctx,
        &start.info,
        &goal("Compare the campaign to this page"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(result.win.win, LEFT, "{result:?}");
    assert!(llm.seen(1).contains("Review replies"), "{}", llm.seen(1));
    assert_eq!(snapshots_of(&h.s.fake, private.info.win), 0);
    assert_eq!(snapshots_of(&h.s.fake, VAULT), 0);
    assert!(
        !h.s.fake
            .calls()
            .iter()
            .any(|c| matches!(c, DriverCall::OpenApp { .. }))
    );
}

#[tokio::test(start_paused = true)]
async fn correcting_the_app_replans_on_its_screen_and_keeps_the_request() {
    let llm = ScriptLlm::new(vec![
        says(turn("Reading", vec![act(json!({"do":"wait"}))], false)),
        says(answer_turn("Read.")),
    ]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    two_screens(&h.s.fake);
    h.s.fake.add_window(campaign());
    h.s.fake
        .add_window(browser_page("https://example.com/chat"));
    let host = adding_before_second_look("No, use Safari");
    let result = drive(&h.s.ctx, &notes_win(), &goal("Go over the campaign"), &host).await;
    assert_eq!(result.win.win, LEFT, "{result:?}");
    let next = llm.seen(1);
    assert!(
        next.contains("Review replies")
            && next.contains("Go over the campaign")
            && next.contains("No, use Safari"),
        "{next}"
    );
    assert_eq!(snapshots_of(&h.s.fake, MAIL), 0);
    assert_eq!(*host.rec.entered.lock().unwrap(), [NOTES, LEFT]);
}

#[tokio::test(start_paused = true)]
async fn a_crowded_display_never_buries_the_other_screen() {
    let llm = ScriptLlm::new(vec![says(answer_turn("Read."))]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    two_screens(&h.s.fake);
    for i in 1..=20 {
        let mut clutter = second_note(&format!("Document {i}"));
        clutter.info.win.window_id = i;
        h.s.fake.add_window(clutter);
    }
    let mut other = campaign();
    other.info.win.pid = 909;
    h.s.fake.add_window(other.clone());
    drive(
        &h.s.ctx,
        &notes_win(),
        &goal("What do you see on both screens?"),
        h.host.as_ref(),
    )
    .await;
    let seen = llm.seen(0);
    assert!(
        seen.lines()
            .any(|line| line.starts_with("Safari — ") && line.contains("screen 2")),
        "{seen}"
    );
    assert!(!seen.contains("unpublished"));
    assert_eq!(snapshots_of(&h.s.fake, other.info.win), 0);
}

#[tokio::test(start_paused = true)]
async fn an_explicit_screen_breaks_a_tie_between_two_dia_windows() {
    let llm = ScriptLlm::new(vec![says(answer_turn("Read."))]);
    let (p, _) = pilot_with(llm.clone(), vec![], picker(&[]));
    two_screens(&p.fake);
    p.fake.set_web_apps(&[("Dia", "test.dia")]);
    let mut left = campaign();
    left.info.app_name = "Dia".into();
    left.info.bundle_id = "test.dia".into();
    let mut main = left.clone();
    main.info.win = MAIL;
    main.info.frame.x = 0.;
    main.elements[2].label = "Other window".into();
    p.fake.add_window(main);
    p.fake.add_window(left);
    type_in(&p, "It’s in Dia on the left screen, go over my campaign").await;
    idle(&p).await;
    assert!(llm.seen(0).contains("Review replies"), "{}", llm.seen(0));
    assert_eq!(snapshots_of(&p.fake, MAIL), 0);
    assert_eq!(snapshots_of(&p.fake, NOTES), 0);
}

#[tokio::test(start_paused = true)]
async fn an_app_name_alone_opens_the_best_matching_browser_window() {
    let llm = ScriptLlm::new(vec![
        says(turn(
            "Checking",
            vec![act(json!({"do":"open","app":"Safari"}))],
            false,
        )),
        says(answer_turn("Read.")),
    ]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    two_screens(&h.s.fake);
    h.s.fake.add_window(campaign());
    h.s.fake
        .add_window(browser_page("https://example.com/chat"));
    h.s.fake.add_window(second_note("Safari"));
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("Compare my campaign to the note"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(out.win.win, LEFT, "{out:?}");
    assert!(llm.seen(1).contains("Review replies"));
    assert_eq!(snapshots_of(&h.s.fake, MAIL), 0);
}

#[tokio::test(start_paused = true)]
async fn an_answer_naming_another_app_overrides_the_question_window() {
    let llm = ScriptLlm::new(vec![
        asks_which_list(),
        asks_which_list(),
        says(answer_turn("Read.")),
    ]);
    let (p, _) = pilot_with(llm.clone(), vec![], picker(&[]));
    two_screens(&p.fake);
    p.fake.add_window(campaign());
    type_in(&p, "Go over my campaign").await;
    idle(&p).await;
    let previous = snapshots_of(&p.fake, NOTES);
    type_in(&p, "Use Safari").await;
    idle(&p).await;
    let seen = llm.seen(2);
    assert!(
        seen.contains("Review replies") && seen.contains("They answered: Use Safari"),
        "{seen}"
    );
    assert_eq!(snapshots_of(&p.fake, NOTES), previous);
}

#[tokio::test(start_paused = true)]
async fn a_stale_window_choice_never_launches_an_app_or_reads_a_replacement() {
    for change in ["closed", "private", "moved"] {
        let fake = mail_driver();
        fake.add_window(notes());
        two_screens(&fake);
        fake.add_window(campaign());
        let desktop = fake.clone();
        let llm = ScriptLlm::new(vec![
            Box::new(move |seen| {
                let line = seen.lines().find(|s| s.starts_with("Safari — ")).unwrap();
                let mut target = campaign();
                match change {
                    "closed" => desktop.close_window(LEFT),
                    "private" => {
                        target.info.title.push_str(" - Incognito");
                        desktop.add_window(target);
                    }
                    _ => {
                        target.info.frame.x = 50.;
                        desktop.add_window(target);
                    }
                }
                turn(
                    "Checking",
                    vec![act(json!({"do":"open","app":line}))],
                    false,
                )
                .to_string()
            }),
            says(answer_turn("Changed.")),
        ]);
        let host = RecHost::default();
        let router = llm_router(llm.clone(), llm.clone(), false);
        let s = llm_step_harness_with_driver(
            fake.clone(),
            fake.clone(),
            PilotConfig::default(),
            router,
        );
        let out = drive(&s.ctx, &notes_win(), &goal("read the campaign"), &host).await;
        assert_eq!(out.win.win, NOTES, "{change}: {out:?}");
        assert_eq!(snapshots_of(&fake, LEFT), 0);
        assert!(opened(&fake).is_empty());
    }
}

#[tokio::test(start_paused = true)]
async fn two_b_rechecks_the_corrected_visible_app_before_using_its_controls() {
    let llm = ScriptLlm::new(vec![
        work_here(),
        says(json!({"actions":[{"do":"wait"}]})),
        work_here(),
        says(answer_turn("Old note")),
    ]);
    let h = compact_harness(llm.clone());
    let host = adding_before_second_look("Read the note in Notes instead.");
    let out = drive(&h.s.ctx, &mail_win(), &goal("Wait here"), &host).await;
    assert_eq!(out.win.win, NOTES);
    assert_eq!(out.actions, 1);
    assert_eq!(
        llm.seen(2),
        "Current app: Notes\nOriginal user request: Wait here\nLatest user update: Read the note in Notes instead."
    );
    assert!(llm.seen(3).contains("Old note"));
}

#[test]
fn planners_can_choose_a_listed_window_in_the_same_app() {
    use wingsuit_pilot::drive::{DRIVE_PROMPT, LOCAL_DRIVE_PROMPT};
    for prompt in [DRIVE_PROMPT, LOCAL_DRIVE_PROMPT] {
        assert!(prompt.contains("across screens") && prompt.contains("same app"));
    }
}

/// Same arrangement as a laptop with an offset external monitor. The campaign
/// is open in a browser while the current chat also contains a campaign link.
#[tokio::test(start_paused = true)]
async fn a_spoken_review_in_the_dia_app_uses_the_right_screen_instead_of_a_chat_link() {
    let llm = ScriptLlm::new(vec![says(answer_turn("Read."))]);
    let (p, _) = pilot_with(llm.clone(), vec![], picker(&[]));
    p.fake.set_display_frames(vec![
        Rect {
            x: 0.,
            y: 0.,
            w: 1800.,
            h: 1169.,
        },
        Rect {
            x: 1800.,
            y: -124.,
            w: 2560.,
            h: 1440.,
        },
    ]);
    p.fake.set_web_apps(&[("Dia", "test.dia")]);
    let mut chat = notes();
    chat.info.app_name = "T3 Code (Beta)".into();
    chat.info.bundle_id = "test.t3".into();
    chat.info.title = "Launch campaign".into();
    chat.elements[0].label = "Open the updated campaign".into();
    p.fake.add_window(chat);
    let mut browser = campaign();
    browser.info.app_name = "Dia".into();
    browser.info.bundle_id = "test.dia".into();
    // Most, but not all, of the window is on the right display.
    browser.info.frame.x = 1700.;
    for e in &mut browser.elements {
        e.frame.x += 3100.;
    }
    p.fake.add_window(browser);
    say(&p, 11, "Use the Dia app to go over the campaign").await;
    idle(&p).await;
    let first = llm.seen(0);
    assert!(
        first.contains("<window>App: Dia")
            && first.contains("screen 2 (right of main)")
            && first.contains("Review replies"),
        "{first}"
    );
    assert!(!first.contains("Open the updated campaign"), "{first}");
    assert!(clicks(&p.fake).is_empty());
    let turns = marks_named(&p.sink, "drive.turn");
    assert_eq!(turns[0].attrs["screen"], 2);
    assert!(!turns[0].attrs.to_string().contains("unpublished"));
}

#[tokio::test(start_paused = true)]
async fn an_app_only_open_cannot_choose_between_matching_windows() {
    for case in ["listed", "truncated", "appeared"] {
        let fake = mail_driver();
        fake.add_window(notes());
        two_screens(&fake);
        fake.add_window(campaign());
        let mut peer = campaign();
        peer.info.win.window_id += 1;
        let other = peer.info.win;
        if case != "appeared" {
            fake.add_window(peer.clone());
        }
        if case == "truncated" {
            // The list reserves a place for the left display. Only one of
            // its two matching windows fits after the named app's windows.
            for i in 1..=16 {
                let mut clutter = second_note(&format!("Document {i}"));
                clutter.info.win.window_id = 100 + i;
                fake.add_window(clutter);
            }
        }
        let desktop = fake.clone();
        let llm = ScriptLlm::new(vec![
            Box::new(move |seen| {
                let listed = seen.lines().filter(|s| s.starts_with("Safari — ")).count();
                assert_eq!(listed, if case == "listed" { 2 } else { 1 }, "{seen}");
                if case == "appeared" {
                    desktop.add_window(peer.clone());
                }
                turn(
                    "Checking",
                    vec![act(json!({"do":"open","app":"Safari"}))],
                    false,
                )
                .to_string()
            }),
            says(answer_turn("Which campaign?")),
        ]);
        let router = llm_router(llm.clone(), llm.clone(), false);
        let s = llm_step_harness_with_driver(
            fake.clone(),
            fake.clone(),
            PilotConfig::default(),
            router,
        );
        let out = drive(
            &s.ctx,
            &notes_win(),
            &goal("Compare the campaign with this in Notes"),
            &RecHost::default(),
        )
        .await;
        assert_eq!(out.win.win, NOTES, "{case}: {out:?}");
        assert!(opened(&fake).is_empty(), "{case}");
        for win in [LEFT, other] {
            assert_eq!(snapshots_of(&fake, win), 0, "{case}");
        }
    }
}

#[tokio::test(start_paused = true)]
async fn quoted_text_does_not_suggest_a_browser_window() {
    let llm = ScriptLlm::new(vec![says(answer_turn("Read."))]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    two_screens(&h.s.fake);
    h.s.fake.add_window(campaign());
    drive(
        &h.s.ctx,
        &notes_win(),
        &goal("Find the phrase “launch campaign on the left screen” here"),
        h.host.as_ref(),
    )
    .await;
    let seen = llm.seen(0);
    assert!(seen.contains("Safari — "), "{seen}");
    assert!(!seen.contains("title matches goal"), "{seen}");
}
