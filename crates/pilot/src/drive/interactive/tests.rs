use super::*;
use wingsuit_proto::screen::WindowRef;

#[test]
fn interrupted_repetitions_preserve_verified_progress_and_status() {
    let mut progress = Progress::new(WebRequest {
        url: "https://example.org/".into(),
        browser: None,
    });
    let pending = || StepOutcome::Question("Continue?".into());
    assert!(matches!(progress.report(pending(), 4), StepOutcome::Question(s) if s == "Continue?"));
    progress.completed = 2;
    assert!(
        matches!(progress.report(pending(), 4), StepOutcome::Question(s) if s == "Completed 2 of 4. Continue?")
    );
    assert!(
        matches!(progress.report(failed("Stopped."), 4), StepOutcome::Failed(s) if s == "Completed 2 of 4. Stopped.")
    );
    assert!(matches!(
        progress.report(StepOutcome::Cancelled, 4),
        StepOutcome::Cancelled
    ));
}

fn screen() -> WindowSnapshot {
    let mut els = vec![];
    for (i, (role, label)) in [
        ("AXWebArea", "Tool"),
        ("AXTextField", "smart search field"),
        ("AXStaticText", "Tools"),
        ("AXButton", "A"),
        ("AXButton", "B"),
        ("AXButton", "C"),
        ("AXButton", "Enter"),
        ("AXButton", "Share"),
        ("AXStaticText", "Updated"),
        ("AXButton", "Install"),
        ("AXButton", "Buy"),
        ("AXButton", "D"),
    ]
    .into_iter()
    .enumerate()
    {
        els.push(Element {
            role: role.to_string(),
            label: label.to_string(),
            idx: i as u32,
            token: format!("t{i}"),
            value: (i < 2).then(|| "https://www.example.org/".into()),
            enabled: true,
            focused: false,
            secure: false,
            frame: Rect {
                x: 10. + i as f64 * 40.,
                y: 95.,
                w: 35.,
                h: 24.,
            },
            path: match i {
                0 => "AXWindow/AXWebArea".into(),
                1 => "AXWindow/AXToolbar/AXTextField".into(),
                9 => "AXWindow/AXWebArea/AXWebArea/AXButton".into(),
                _ => format!("AXWindow/AXWebArea/{role}"),
            },
        });
    }
    els[0].frame = Rect {
        x: 5.,
        y: 60.,
        w: 600.,
        h: 600.,
    };
    WindowSnapshot {
        info: WindowInfo {
            win: WindowRef {
                pid: 15,
                window_id: 3,
            },
            app_name: "Safari".into(),
            bundle_id: "com.apple.Safari".into(),
            title: "Tool".into(),
            focused: false,
            on_screen: true,
            frame: Rect {
                x: 0.,
                y: 0.,
                w: 640.,
                h: 800.,
            },
        },
        elements: els,
        t_ns: 0,
    }
}

#[test]
fn controls_do_not_include_nested_ads_risky_actions_or_browser_ui() {
    let snap = screen();
    let labels: Vec<_> = controls(&snap, &[])
        .iter()
        .map(|e| e.label.as_str())
        .collect();
    assert_eq!(labels, ["A", "B", "C", "Enter", "D"]);
}

#[test]
fn sequence_refuses_missing_duplicate_or_offscreen_keys_before_input() {
    let mut snap = screen();
    assert!(sequence(&snap, "BAD", &[]).is_some());
    for s in ["BAD!", "A\nB", "ABC1", "", "ABCDABCDABCDABCDABCD"] {
        assert!(sequence(&snap, s, &[]).is_none());
    }
    snap.elements[11].frame.y = 1100.;
    assert!(sequence(&snap, "BAD", &[]).is_none());
    let mut dupe = snap.elements[3].clone();
    dupe.frame.y += 50.;
    snap.elements.push(dupe);
    assert!(sequence(&snap, "BCBA", &[]).is_none());
}

fn keypad() -> (Screen, Decision) {
    let mut snap = screen();
    snap.elements.truncate(7);
    let page = Screen {
        page: WebRequest {
            url: snap.elements[0].value.clone().unwrap(),
            browser: None,
        },
        controls: describe_controls(&snap, &[], &Default::default()),
        snap,
        results: String::new(),
        layout: String::new(),
        picture: None,
        close: None,
    };
    let d = Decision {
        action: Action::Keys,
        target: 4,
        value: "CAB".into(),
        note: String::new(),
        proof: String::new(),
        support: vec![],
    };
    (page, d)
}

#[test]
fn only_an_offered_local_commit_can_end_a_grouped_sequence() {
    let (mut page, mut d) = keypad();
    for (label, expected) in [
        ("Enter", true),
        ("RETURN", true),
        ("↵", true),
        ("Check", true),
        ("Check answer", true),
        ("Calculate", true),
        ("Practice", false),
        ("Enter contest", false),
        ("Backspace", false),
        ("Change mode", false),
        ("Share", false),
        ("Post", false),
        ("Submit", false),
    ] {
        page.snap.elements[6].label = label.into();
        page.controls = describe_controls(&page.snap, &[], &Default::default());
        assert_eq!(keypad_input(&page, &d, &[]).is_ok(), expected, "{label}");
        assert_eq!(
            scope::proposal(&page, &d, &[]).is_some(),
            expected,
            "{label}"
        );
    }
    page.snap.elements[6].label = "Enter".into();
    page.controls = describe_controls(&page.snap, &[], &Default::default());
    d.action = Action::Click;
    let pressed = Pressed::from_decision(&page, &d, &[]).unwrap();
    assert_eq!(pressed.exclude(&mut page, &[]), [4]);
    d.action = Action::Keys;
    assert!(keypad_input(&page, &d, &[]).is_err());
    d.target = 0;
    assert!(keypad_input(&page, &d, &[]).unwrap().finish.is_none());
    let mut cover = page.snap.elements[3].clone();
    cover.role = "AXImage".into();
    cover.path = "AXWindow/AXWebArea/AXImage".into();
    cover.token = "cover".into();
    cover.idx = 99;
    page.snap.elements.push(cover);
    assert!(keypad_input(&page, &d, &[]).is_err());
    page.snap.elements.pop();
    page.controls = page.controls.lines().skip(1).collect::<Vec<_>>().join("\n");
    assert!(keypad_input(&page, &d, &[]).is_err());
}

#[test]
fn every_letter_must_remain_visible_at_dispatch() {
    for role in ["AXLink", "AXImage", "AXWebArea"] {
        let (mut page, d) = keypad();
        let key = keypad_input(&page, &d, &[]).unwrap().keys[0];
        let aim = target(&page.snap, &page.page, key);
        let mut veil = key.clone();
        veil.idx = 63;
        veil.role = role.into();
        veil.label = "Read more".into();
        veil.token = "cover".into();
        veil.path = format!("AXWindow/AXWebArea/{role}");
        veil.frame.x += key.frame.w - 2.;
        page.snap.elements.push(veil);
        assert!(aim.target(&page.snap, &page.snap.info).is_none());
        let now = &page.snap.elements[5];
        let covered = target(&page.snap, &page.page, now);
        assert!(covered.target(&page.snap, &page.snap.info).is_none());
        page.snap.elements.last_mut().unwrap().frame.y += 80.;
        assert!(aim.target(&page.snap, &page.snap.info).is_some());
    }
}

#[test]
fn a_local_commit_must_stay_unique_and_uncovered_through_preview() {
    for change in [
        "extra",
        "duplicate",
        "cover",
        "clipped",
        "distant",
        "dialog",
    ] {
        let (mut page, d) = keypad();
        let finish = keypad_input(&page, &d, &[]).unwrap().finish.unwrap();
        let aim = target(&page.snap, &page.page, finish);
        assert!(aim.target(&page.snap, &page.snap.info).is_some());
        let mut other = finish.clone();
        other.token = "overlay".into();
        other.idx = 99;
        match change {
            "extra" | "duplicate" => {
                other.frame.x += 50.;
                other.path = "AXWindow/AXWebArea/AXGroup/AXButton".into();
                if change == "extra" {
                    other.label = "Check".into();
                }
                page.snap.elements.push(other);
            }
            "cover" => {
                other.role = "AXImage".into();
                other.path = "AXWindow/AXWebArea/AXImage".into();
                page.snap.elements.push(other);
            }
            "clipped" => page.snap.elements[6].frame.y = 55.,
            "distant" => page.snap.elements[6].frame.y += 320.,
            "dialog" => page.snap.elements[6].path = "AXWindow/AXWebArea/AXDialog/AXButton".into(),
            _ => unreachable!(),
        }
        page.controls = describe_controls(&page.snap, &[], &Default::default());
        assert!(keypad_input(&page, &d, &[]).is_err(), "{change}");
        assert!(
            aim.target(&page.snap, &page.snap.info).is_none(),
            "{change}"
        );
    }
}

fn spaced_keypad(path_role: &str, ink_only: bool) -> (Screen, Decision) {
    let (mut page, mut d) = keypad();
    let mut key = page.snap.elements[3].clone();
    key.path = format!("AXWindow/AXWebArea/{path_role}");
    page.snap.elements.truncate(2);
    for (row, (letters, start, pitch)) in [
        ("QWERTYUIOP", 35., 60.),
        ("ASDFGHJKL", 38., 67.),
        ("ZXCVBNM", 132., 57.5),
    ]
    .into_iter()
    .enumerate()
    {
        for (i, letter) in letters.chars().enumerate() {
            key.label = letter.to_string();
            key.token = key.label.clone();
            key.idx = page.snap.elements.len() as u32;
            let (w, h) = if ink_only {
                (7. + f64::from(key.idx % 11), 22.)
            } else {
                (48., 50.)
            };
            key.frame = Rect {
                x: start + i as f64 * pitch - w / 2.,
                y: 400. + row as f64 * 60. - h / 2.,
                w,
                h,
            };
            page.snap.elements.push(key.clone());
        }
    }
    key.label = "Enter".into();
    key.token = "enter".into();
    key.idx = page.snap.elements.len() as u32;
    key.frame.w = if ink_only { 51. } else { 74. };
    key.frame.x = 555. - key.frame.w / 2.;
    page.snap.elements.push(key);
    page.controls = describe_controls(&page.snap, &[], &Default::default());
    d.target = 27;
    (page, d)
}

fn docked_keypad() -> (Screen, Decision) {
    let (mut page, d) = spaced_keypad("AXStaticText", true);
    page.snap.elements[0].frame.w = 630.;
    page.snap.elements[0].frame.h = 980.;
    let mut dock = page.snap.elements[0].clone();
    dock.label = "Banner".into();
    dock.path.push_str("/AXWebArea");
    dock.token = "frame".into();
    dock.idx = 70;
    dock.frame = Rect {
        x: 24.,
        y: 510.,
        w: 592.,
        h: 290.,
    };
    page.snap.elements.push(dock);
    page.controls = describe_controls(&page.snap, &[], &Default::default());
    (page, d)
}

#[test]
fn reveal_uses_a_clear_upper_row_and_stops_once_the_commit_is_exposed() {
    let (mut page, d) = docked_keypad();
    let anchor = reveal_anchor(&page.snap, &[]).unwrap();
    assert_eq!(anchor.label, "Q");
    assert!(exposed(&page.snap, anchor));
    assert!(keypad_input(&page, &d, &[]).is_err());
    assert!(reveal_anchor(&page.snap, &["private".into()]).is_none());
    for key in &mut page.snap.elements[2..29] {
        key.frame.y -= 80.;
    }
    page.controls = describe_controls(&page.snap, &[], &Default::default());
    assert!(reveal_anchor(&page.snap, &[]).is_none());
    assert!(keypad_input(&page, &d, &[]).is_ok());
}

#[test]
fn reveal_does_not_scroll_unknown_frames_or_unrelated_forms() {
    for change in ["other frame", "separate", "deep", "multiple", "secure"] {
        let (mut page, _) = docked_keypad();
        let els = &mut page.snap.elements;
        match change {
            "other frame" => els.last_mut().unwrap().label = "Video".into(),
            "separate" => els[28].path = "AXWindow/AXWebArea/AXForm/AXButton".into(),
            "deep" => els[28].frame.y += 85.,
            "multiple" => {
                let mut other = els[28].clone();
                other.token = "other".into();
                other.frame.y -= 300.;
                other.idx = 99;
                els.push(other);
            }
            "secure" => els[16].secure = true,
            _ => unreachable!(),
        }
        assert!(reveal_anchor(&page.snap, &[]).is_none(), "{change}");
    }
}

#[test]
fn covered_link_text_can_never_authorize_capture_or_bypass_a_secure_control() {
    let (mut page, _) = docked_keypad();
    let mut link = page.snap.elements[2].clone();
    link.token = "covered".into();
    link.idx = 88;
    link.label = "Local secrets".into();
    link.role = "AXLink".into();
    link.path = "AXWindow/AXWebArea/AXLink".into();
    link.frame.y = 620.;
    page.snap.elements.push(link);
    assert!(visual::control_root(&page.snap, &[]).is_some());
    assert!(visual::page_root(&page.snap, &[]).is_none());
    let i = page.snap.elements.len() - 1;
    page.snap.elements[i].focused = true;
    assert!(visual::control_root(&page.snap, &[]).is_none());
    page.snap.elements[i].focused = false;
    page.snap.elements[i].secure = true;
    assert!(visual::control_root(&page.snap, &[]).is_none());
    page.snap.elements[i].secure = false;
    page.snap.elements[i].frame.y = 498.;
    assert!(visual::control_root(&page.snap, &[]).is_none());
}

#[test]
fn native_and_pressable_text_keypads_bind_only_the_local_submit() {
    for (path_role, ink_only) in [
        ("AXButton", false),
        ("AXButton", true),
        ("AXStaticText", true),
    ] {
        let (mut page, d) = spaced_keypad(path_role, ink_only);
        if path_role == "AXStaticText" {
            for key in page
                .snap
                .elements
                .iter_mut()
                .filter(|e| e.role == "AXButton")
            {
                key.value = Some(key.label.clone());
            }
            page.controls = describe_controls(&page.snap, &[], &Default::default());
        }
        let submit = keypad_input(&page, &d, &[]).unwrap().finish.unwrap();
        let aim = target(&page.snap, &page.page, submit);
        assert!(aim.target(&page.snap, &page.snap.info).is_some());
        page.snap.elements.last_mut().unwrap().frame.y -= 300.;
        page.controls = describe_controls(&page.snap, &[], &Default::default());
        assert!(keypad_input(&page, &d, &[]).is_err());
        assert!(has_keypad(&page.snap, &[]));
        assert!(!local_commit(
            &page.snap,
            page.snap.elements.last().unwrap()
        ));
    }
}

#[test]
fn a_control_value_can_only_echo_a_scripted_caption() {
    for path in ["AXButton", "AXStaticText"] {
        let (mut page, d) = spaced_keypad(path, true);
        let key = page.snap.elements.last_mut().unwrap();
        key.value = Some(if path == "AXButton" {
            key.label.clone()
        } else {
            "unrelated".into()
        });
        page.controls = describe_controls(&page.snap, &[], &Default::default());
        assert!(keypad_input(&page, &d, &[]).is_err());
    }
}

#[test]
fn pressable_text_spacing_never_waives_visibility_or_joins_an_unrelated_group() {
    for change in ["cover", "separate", "unrelated"] {
        let (mut page, d) = spaced_keypad("AXStaticText", true);
        let submit = keypad_input(&page, &d, &[]).unwrap().finish.unwrap();
        let aim = target(&page.snap, &page.page, submit);
        match change {
            "cover" => {
                let mut overlay = page.snap.elements[2].clone();
                overlay.role = "AXImage".into();
                overlay.path = "AXWindow/AXWebArea/AXImage".into();
                overlay.token = "overlay".into();
                overlay.idx = 90;
                page.snap.elements.push(overlay);
            }
            "separate" => page.snap.elements[2].frame.y -= 200.,
            "unrelated" => {
                page.snap.elements[2].path = "AXWindow/AXWebArea/AXGroup/AXStaticText".into()
            }
            _ => unreachable!(),
        }
        assert!(keypad_input(&page, &d, &[]).is_err(), "{change}");
        assert!(
            aim.target(&page.snap, &page.snap.info).is_none(),
            "{change}"
        );
    }
}

#[tokio::test]
async fn a_stably_distant_submit_cannot_be_clicked_as_a_standalone_button() {
    use std::sync::Arc;
    use wingsuit_decide::{FakeDecider, Router};
    use wingsuit_hands::fake::FakeDriver;
    use wingsuit_trace::{MemorySink, Tracer};

    let (mut page, mut d) = spaced_keypad("AXStaticText", true);
    page.snap.elements.last_mut().unwrap().frame.y -= 300.;
    page.controls = describe_controls(&page.snap, &[], &Default::default());
    d.action = Action::Click;
    d.value.clear();
    let driver = Arc::new(FakeDriver::default());
    let tracer = Tracer::new("submit", Arc::new(MemorySink::new()));
    let fake = Arc::new(FakeDecider::new(|_| panic!("no new decisions")));
    let (ctx, _) = AgentCtx::new(
        "A",
        driver.clone(),
        Arc::new(Router::new(fake.clone(), fake, tracer.clone())),
        Arc::new(crate::ui::NullUi),
        tracer,
        Arc::new(Default::default()),
    );
    let mut session = Session {
        ctx: &ctx,
        win: page.snap.info.clone(),
        goal: &Goal {
            utterance: 1,
            text: "Check the entry".into(),
        },
        host: &crate::drive::NoHost,
        plan: &destination::Plan {
            choose_method: false,
            pages: vec![page.page.clone()],
            intent: destination::Intent::Act,
            count: 1,
            success: "Checked".into(),
        },
        completed: 0,
        actions: 0,
        taken: true,
    };
    let note = session
        .execute(&page, &d, &mut correction::State::default())
        .await
        .unwrap();
    assert!(note.contains("Nothing was pressed"), "{note}");
    assert!(driver.calls().is_empty());
}

#[test]
fn restored_entries_stay_untouched_even_when_no_address_or_title_changes() {
    let (mut page, _) = keypad();
    for (i, label) in ["L", "M", "N"].iter().enumerate() {
        let mut e = page.snap.elements[3].clone();
        e.idx = 24 + i as u32;
        e.frame.y += 50.;
        e.frame.x += 46. * i as f64;
        e.label = label.to_string();
        e.token = format!("other-{i}");
        page.snap.elements.push(e);
    }
    let new_task = "Find a place to do rehearsal exercises";
    for original in [
        "R1 \"LBC\" | 1:L blue#123456 2:B blue#123456 3:C grey#c0c0c0",
        "R1 \"AB\" | 1:A 2:B\nR2 \"LM\" | 1:L 2:M",
    ] {
        page.results = original.into();
        assert!(scope::protect_existing(&page, new_task, &[]));
        assert!(scope::protect_existing(
            &page,
            "Don't resume my old entries",
            &[]
        ));
        assert!(!scope::protect_existing(
            &page,
            "Please resume my session",
            &[]
        ));
    }
    for initial in ["", "R1 \"7\" | 1:7\nR2 \"2\" | 1:2", "R1 \"Ready\""] {
        page.results = initial.into();
        assert!(!scope::protect_existing(&page, new_task, &[]));
    }
    assert!(scope::is_entry(Action::Click, Some(&page.snap.elements[6])));
    assert!(scope::is_entry(Action::Click, Some(&page.snap.elements[3])));
    assert!(!scope::is_entry(Action::Down, Some(&page.snap.elements[3])));
}

#[test]
fn another_instance_requires_one_visible_ordinary_button_and_never_a_reset() {
    let (mut page, _) = keypad();
    let mut action = page.snap.elements[3].clone();
    action.frame.y += 140.;
    action.idx = 99;
    action.token = "repeat".into();
    action.label = "Try again!".into();
    page.snap.elements.push(action.clone());
    let eligible = |page: &Screen| scope::repeat_offer(page, &[]).is_some();
    assert!(eligible(&page));
    assert!(scope::repeat_offer(&page, &["anything".into()]).is_none());
    for label in [
        "Reset",
        "Reset another",
        "Restart again",
        "Submit again",
        "Send again",
        "Share again",
        "Accept another invitation",
        "New",
        "Start over",
        "Next",
    ] {
        page.snap.elements.last_mut().unwrap().label = label.into();
        assert!(!eligible(&page), "{label}");
    }
    let item = page.snap.elements.last_mut().unwrap();
    item.label = "Next exercise".into();
    item.role = "AXLink".into();
    assert!(!eligible(&page));
    page.snap.elements.last_mut().unwrap().role = "AXButton".into();
    assert!(eligible(&page));
    action.frame.y += 78.;
    action.idx += 1;
    action.token = "second".into();
    page.snap.elements.push(action);
    assert!(!eligible(&page));
    page.snap.elements.last_mut().unwrap().role = "AXImage".into();
    page.snap.elements.last_mut().unwrap().frame.y -= 78.;
    assert!(!eligible(&page));
}

#[test]
fn scope_checks_the_first_entry_and_its_final_control_without_private_values() {
    let (mut page, mut d) = keypad();
    let first = scope::proposal(&page, &d, &[]).unwrap();
    assert!(first.contains("CAB") && first.contains("Enter"), "{first}");
    let hidden = scope::proposal(&page, &d, &["CAB".into()]).unwrap();
    assert!(
        !hidden.contains("CAB") && hidden.contains("Enter"),
        "{hidden}"
    );
    let mut field = page.snap.elements[1].clone();
    field.token = "field".into();
    field.idx = 98;
    field.path = "AXWindow/AXWebArea/AXTextField".into();
    field.label = "First name".into();
    field.value = Some("CAB".into());
    field.frame.y += 60.;
    page.snap.elements.push(field);
    let hidden = scope::proposal(&page, &d, &[]).unwrap();
    assert!(
        !hidden.contains("CAB") && hidden.contains("Enter"),
        "{hidden}"
    );
    d.target = 0;
    let plain = scope::proposal(&page, &d, &[]).unwrap();
    assert!(!plain.contains("CAB") && !plain.contains("submit"));
}

#[test]
fn page_decisions_need_live_evidence_not_a_success_claim() {
    let snap = screen();
    let results = proof::results(&snap, &layout::summary(&snap, None, &[]), &[]);
    assert!(proof::check("", &results, &results, "Updated", true));
    for invalid in ["Succeeded", "", "Install", "smart search field", "Enter"] {
        assert!(!proof::check("", &results, &results, invalid, true));
    }
}

#[test]
fn original_snapshot_does_not_authorize_a_click_after_changes() {
    let snap = screen();
    let page = WebRequest {
        url: "https://www.example.org/".into(),
        browser: None,
    };
    let aim = target(&snap, &page, &snap.elements[6]);
    assert!(aim.target(&snap, &snap.info).is_some());
    let mut stale = snap.clone();
    stale.elements[6].token = "new".into();
    assert!(aim.target(&stale, &snap.info).is_some());
    stale.elements[8].label = "Changing time".into();
    // Even a short ordinary label can signal a different restored session.
    assert!(aim.target(&stale, &snap.info).is_none());
    stale.elements[8].label = "Q".into();
    assert!(aim.target(&stale, &snap.info).is_none());
    stale = snap.clone();
    stale.elements[6].frame.y += 40.;
    assert!(aim.target(&stale, &snap.info).is_none());
    stale = snap.clone();
    stale.elements[0].value = Some("https://changed.example.org/".into());
    assert!(aim.target(&stale, &snap.info).is_none());

    let mut ticking = snap.clone();
    ticking.elements[8].label = "Elapsed 00:00:12".into();
    let current = target(&ticking, &page, &ticking.elements[6]);
    ticking.elements[8].label = "Elapsed 00:00:13".into();
    assert!(current.target(&ticking, &ticking.info).is_some());
    ticking.elements[8].label = "Overtime 00:00:13".into();
    assert!(current.target(&ticking, &ticking.info).is_none());
}

#[test]
fn equal_fields_cannot_swap_focus_while_a_key_is_being_previewed() {
    let mut snap = screen();
    for i in 0..2 {
        let mut field = snap.elements[1].clone();
        field.path = "AXWindow/AXWebArea/AXTextField".into();
        field.label = "Amount".into();
        field.value = Some("8".into());
        field.token = format!("input-{i}");
        field.focused = i == 0;
        field.frame.y += 90. * f64::from(i + 1);
        snap.elements.push(field);
    }
    let before = control_state(&snap);
    let n = snap.elements.len();
    snap.elements[n - 1].focused = true;
    snap.elements[n - 2].focused = false;
    assert_ne!(before, control_state(&snap));
    snap.elements[n - 1].focused = false;
    snap.elements[n - 2].focused = true;
    snap.elements[3].focused = true;
    assert_eq!(
        before,
        control_state(&snap),
        "buttons can take focus after a press"
    );
}

#[test]
fn changed_prefix_is_not_acknowledgement_of_a_key() {
    assert!(typed("CI", "CIT", 't'));
    assert!(typed("1", "12", '2'));
    assert!(!typed("CI", "CA", 'a'));
    assert!(!typed("CI", "CIAA", 'a'));
    assert!(!typed("CI", "CI", 'i'));
}

#[test]
fn insertion_is_verified_among_surrounding_live_glyphs() {
    assert!(typed("31XY", "31bXY", 'B'));
    assert!(typed("XY", "ZXY", 'Z'));
    assert!(!typed("31XY", "31CYB", 'B'));
    assert!(!typed("31XY", "31BYY", 'B'));
    assert!(!typed("31XY", "31BBXY", 'B'));
}

#[test]
fn value_only_static_glyphs_are_visible_but_private_and_control_children_are_excluded() {
    let mut snap = screen();
    snap.elements[8].label.clear();
    snap.elements[8].value = Some("N".to_string());
    let mut child = snap.elements[8].clone();
    child.label = "V".into();
    for part in [
        "AXButton",
        "AXTextField",
        "AXTextArea",
        "AXComboBox",
        "AXLink",
    ] {
        child.path = format!("AXWindow/AXWebArea/{part}/AXStaticText");
        snap.elements.push(child.clone());
    }
    assert_eq!(glyphs(&snap), "N");
    let old = control_state(&snap);
    snap.elements[8].value = Some("K".to_string());
    assert_ne!(old, control_state(&snap));
    assert_eq!(glyphs(&snap), "K");
}

#[test]
fn a_rendering_page_is_not_ready_just_because_the_browser_has_an_address() {
    let mut snap = screen();
    assert!(page_ready(&snap));
    snap.elements.truncate(2);
    assert!(!page_ready(&snap));
    let mut child = screen().elements[8].clone();
    child.path = "AXWindow/AXWebArea/AXWebArea/AXStaticText".into();
    snap.elements.push(child);
    assert!(!page_ready(&snap));
}

#[test]
fn no_submit_twice_for_an_existing_sequence_or_a_missing_render() {
    let entered = vec![String::from("C4BA"), String::from("BBD4")];
    assert!(duplicate(&entered, "c4ba"));
    assert!(!duplicate(&entered, "BA"));
    assert!(!duplicate(&entered, "D4BA"));
}

#[test]
fn a_glyph_receipt_requires_the_same_document_and_window() {
    let snap = screen();
    let page = WebRequest {
        url: "https://www.example.org/".into(),
        browser: None,
    };
    let mut next = snap.clone();
    next.info.title = "changed title while rendering".into();
    assert!(same_document(&next, &snap.info, &page));
    next.info.win.window_id += 1;
    assert!(!same_document(&next, &snap.info, &page));
    next.info = snap.info.clone();
    next.elements[0].value = Some("https://www.example.org/other".into());
    assert!(!same_document(&next, &snap.info, &page));
}

#[test]
fn masked_input_and_unrelated_data_never_acknowledge_a_letter() {
    let before = screen();
    let mut after = before.clone();
    after.elements[8].value = Some("D".into());
    assert!(!received(&before, &after, 'D'));
    let mut field = before.elements[1].clone();
    field.path = "AXWindow/AXWebArea/AXTextField".into();
    field.value = Some("DC".into());
    field.focused = true;
    after.elements.push(field.clone());
    let mut before = before;
    field.value = Some("D".into());
    before.elements.push(field);
    assert!(received(&before, &after, 'c'));
    after.elements.last_mut().unwrap().secure = true;
    assert!(!received(&before, &after, 'c'));
}

#[test]
fn finishing_uses_a_valid_citation_even_when_the_short_answer_is_in_the_note() {
    let outcome = Decision {
        note: "The conversion finished.".into(),
        action: Action::Finish,
        target: 0,
        value: String::new(),
        proof: "R2".into(),
        support: vec![],
    };
    let before = "R1 \"Status\"";
    let shown = "R1 \"Status\"\nR2 \"Converted\"";
    assert_eq!(
        completion(&outcome, before, shown, shown, false).as_deref(),
        Some("The conversion finished.")
    );
    assert!(completion(&outcome, shown, shown, shown, false).is_none());
    assert!(completion(&outcome, before, shown, before, false).is_none());
    assert!(
        completion(
            &Decision {
                proof: String::new(),
                ..outcome
            },
            before,
            shown,
            shown,
            false
        )
        .is_none()
    );
}

#[test]
fn repeated_button_names_require_stable_distinct_positions() {
    let mut snap = screen();
    let page = WebRequest {
        url: "https://www.example.org/".into(),
        browser: None,
    };
    let mut second = snap.elements[6].clone();
    second.frame.y += 70.;
    second.token = "other".into();
    snap.elements.push(second);
    let is_enter = |el: &&&Element| el.label == "Enter";
    assert_eq!(controls(&snap, &[]).iter().filter(is_enter).count(), 2);
    let pinned = target(&snap, &page, snap.elements.last().unwrap());
    assert_eq!(pinned.target(&snap, &snap.info).unwrap().token, "other");
    let mut moved = snap.clone();
    moved.elements[6].frame.y += 11.;
    assert!(pinned.target(&moved, &moved.info).is_none());
    moved.elements[6].frame.y = snap.elements.last().unwrap().frame.y;
    assert!(pinned.target(&moved, &moved.info).is_none());
    assert_eq!(controls(&moved, &[]).iter().filter(is_enter).count(), 0);
}

#[test]
fn a_model_can_cite_only_a_result_id_or_abstain() {
    let choices = schema()["properties"]["proof"]["enum"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert!(choices.contains(&json!("R1")) && choices.contains(&json!("")));
    assert!(!choices.contains(&json!("Done")));
}

#[test]
fn a_visual_recheck_requires_both_cloud_choices_and_never_modifies_destination_prompts() {
    use std::sync::Arc;
    use wingsuit_llm::{
        fake::FakeLlm,
        router::{LlmConfig, Provider},
    };
    for (allowed, plan, deep) in [
        (false, true, true),
        (true, false, true),
        (true, true, false),
        (true, true, true),
    ] {
        let client = Arc::new(FakeLlm::new(vec![]));
        let mut cfg = LlmConfig::default();
        if !plan {
            cfg.plan.0.provider = Provider::Ollama;
        }
        if !deep {
            cfg.deep.0.provider = Provider::Ollama;
        }
        let router = LlmRouter::new(cfg, Some(client.clone()), client, allowed);
        for phase in ["destination", "page", "outcome", "scope", "calculation"] {
            let (role, parts) =
                destination::content(&router, phase, "observation".into(), Some(vec![1, 2, 3]));
            let use_image = allowed && plan && deep && matches!(phase, "page" | "outcome");
            assert_eq!(
                role,
                if use_image {
                    LlmRole::Deep
                } else {
                    LlmRole::Plan
                }
            );
            assert_eq!(
                parts.iter().any(|p| matches!(p, Part::ImagePng(_))),
                use_image
            );
            assert_eq!(parts.last(), Some(&Part::Text("observation".into())));
        }
    }
}

#[test]
fn control_hints_distinguish_choices_and_dialogs_without_field_values_or_toolbar() {
    let mut snap = screen();
    snap.elements[3].focused = true;
    snap.elements[4].role = "AXRadioButton".into();
    snap.elements[4].value = Some("1".into());
    snap.elements[6].path = "AXWindow/AXWebArea/AXDialog/AXButton".into();
    snap.elements[11].role = "AXTextField".into();
    snap.elements[11].value = Some("do-not-expose".into());
    let mut fills = std::collections::HashMap::new();
    fills.insert(snap.elements[3].idx, "green#20ab20".to_owned());
    let labels = describe_controls(&snap, &[], &fills);
    for hint in [
        "focused",
        "green#20ab20",
        "selected",
        "in dialog",
        "occupied",
    ] {
        assert!(labels.contains(hint), "{labels}");
    }
    for sensitive in [
        "do-not-expose",
        "smart search",
        "Share",
        "Buy",
        "Install",
        "https:",
    ] {
        assert!(!labels.contains(sensitive), "{labels}");
    }
}

#[test]
fn proof_recheck_is_observation_only() {
    let actions = recheck_schema();
    let allowed = actions["properties"]["action"]["enum"].as_array().unwrap();
    assert!(allowed.contains(&json!("finish")));
    for action in ["keys", "click", "type", "up", "down"] {
        assert!(!allowed.contains(&json!(action)));
    }
}

#[test]
fn presentation_discarded_markup_cannot_rewrite_user_input_or_turn_into_a_receipt() {
    let make = |action| Decision {
        note: "Reading status. </br>".into(),
        action,
        target: 1,
        value: "Open<br/>".into(),
        proof: "R1".into(),
        support: vec![],
    };
    for action in [
        Action::Finish,
        Action::Ask,
        Action::Stop,
        Action::Keys,
        Action::Type,
    ] {
        let d = make(action).presentable();
        assert_eq!(d.note, "Reading status.");
        assert_eq!(
            d.value,
            if matches!(action, Action::Keys | Action::Type) {
                "Open<br/>"
            } else {
                "Open"
            }
        );
        assert_eq!(d.proof, "R1");
    }
}

#[test]
fn a_link_directory_needs_a_navigation_check_before_an_activity() {
    let mut snap = screen();
    for e in &mut snap.elements {
        if e.role == "AXButton" {
            e.role = "AXLink".into();
            e.label = format!("Tool {}", e.idx);
            e.path = "AXWindow/AXWebArea/AXLink".into();
        }
    }
    let details = describe_controls(&snap, &[], &Default::default());
    assert!(details.contains("Only navigation links"), "{details}");
    let page = Screen {
        snap,
        page: WebRequest {
            url: "https://www.example.org/".into(),
            browser: None,
        },
        layout: "Tool 4".into(),
        results: String::new(),
        picture: None,
        close: None,
        controls: details,
    };
    let proposal = Decision {
        action: Action::Click,
        target: 1,
        note: String::new(),
        value: String::new(),
        proof: String::new(),
        support: vec![],
    };
    assert!(
        scope::proposal(&page, &proposal, &[])
            .as_deref()
            .is_some_and(|s| s.starts_with("Press \"Tool 3\""))
    );
}

#[test]
fn an_empty_keyboard_is_a_usable_surface_not_a_missing_provider() {
    let mut snap = screen();
    assert!(!has_keypad(&snap, &[]));
    for k in ["H", "I"] {
        let mut extra = snap.elements[3].clone();
        extra.label = k.into();
        extra.idx = snap.elements.len() as u32;
        extra.token = format!("item-{k}");
        snap.elements.push(extra);
    }
    assert!(has_keypad(&snap, &[]));
    assert!(!has_keypad(&snap, &["H".into()]));
    snap.elements.last_mut().unwrap().frame.y += 1200.;
    assert!(!has_keypad(&snap, &[]));
}

#[test]
fn the_current_navigation_item_remains_evidence_after_the_click_is_withheld() {
    let mut snap = screen();
    let link = &mut snap.elements[6];
    link.role = "AXLink".into();
    link.path = "AXWindow/AXWebArea/AXLink".into();
    link.label = "Practice workspace".into();
    link.value = Some("current".into());
    let labels = describe_controls(&snap, &[], &Default::default());
    let mut page = Screen {
        snap,
        page: WebRequest {
            url: "https://www.example.org/some_path".into(),
            browser: None,
        },
        layout: String::new(),
        results: String::new(),
        picture: None,
        close: None,
        controls: labels,
    };
    let action = Decision {
        action: Action::Click,
        target: 4,
        note: String::new(),
        value: String::new(),
        proof: String::new(),
        support: vec![],
    };
    let used = Pressed::from_decision(&page, &action, &[]).unwrap();
    for n in 0..2 {
        assert!(
            page.controls
                .contains("Current page matches \"Practice workspace\""),
            "{}",
            page.controls
        );
        assert!(!page.controls.contains("some_path"));
        if n == 0 {
            assert_eq!(used.exclude(&mut page, &[]), [4]);
        }
    }
}

#[test]
fn closing_an_overlay_only_unwinds_the_same_documents_fragment() {
    let page = WebRequest {
        url: "https://www.example.org/task?mode=2#cover".into(),
        browser: None,
    };
    for (address, allowed) in [
        (page.url.as_str(), true),
        ("https://www.example.org/task?mode=2", true),
        ("https://www.example.org/task?mode=1", false),
        ("https://www.example.org/task?mode=2#another", false),
        ("https://www.example.org/task", false),
        ("https://www.example.org/private", false),
        ("https://www.example.org:8443/task?mode=2", false),
        ("https://other.example.org/task?mode=2", false),
    ] {
        let mut snap = screen();
        snap.elements[0].value = Some(address.into());
        snap.elements[1].value = Some(address.into());
        let mut win = snap.info.clone();
        let res = Transition::LayerDismissed.resolve(&snap, &mut win, &page);
        assert_eq!(
            res.as_ref().map(|p| p.url.as_str()),
            allowed.then_some(address),
            "{address}"
        );
        assert_eq!(
            Transition::Same.resolve(&snap, &mut win, &page).is_some(),
            address == page.url
        );
        win.win.window_id += 1;
        assert!(
            Transition::LayerDismissed
                .resolve(&snap, &mut win, &page)
                .is_none()
        );
    }
}

#[test]
fn a_new_full_viewport_layer_vetoes_an_existing_preview_and_does_not_leave_the_device() {
    let mut snap = screen();
    let page = WebRequest {
        url: snap.elements[0].value.clone().unwrap(),
        browser: None,
    };
    let action = target(&snap, &page, &snap.elements[6]);
    assert!(action.target(&snap, &snap.info).is_some());
    let mut layer = snap.elements[0].clone();
    layer.path.push_str("/AXWebArea");
    layer.value = Some("https://www.example.org/private-layer-name".into());
    layer.label = "private-layer-title".into();
    layer.idx = 300;
    layer.token = "cover".into();
    snap.elements.push(layer);
    assert!(dismiss::obstructed(&snap));
    assert!(action.target(&snap, &snap.info).is_none());
    let layout = layout::summary(&snap, None, &[]);
    let results = proof::results(&snap, &layout, &[]);
    let controls = describe_controls(&snap, &[], &Default::default());
    for prompt in [layout, results, controls] {
        assert!(!prompt.contains("private-layer"), "{prompt}");
    }
}

#[test]
fn an_intercepted_navigation_requires_a_new_cover_on_the_same_document() {
    let mut snap = screen();
    let page = WebRequest {
        url: snap.elements[0].value.clone().unwrap(),
        browser: None,
    };
    let original = snap.info.clone();
    for e in &mut snap.elements[..2] {
        e.value = Some(format!("{}#panel", page.url));
    }
    assert!(!interrupted_link(&snap, &original, &page));
    let mut cover = snap.elements[0].clone();
    cover.idx = 909;
    cover.path.push_str("/AXWebArea");
    cover.value = None;
    snap.elements.push(cover);
    assert!(interrupted_link(&snap, &original, &page));
    let mut unrelated = original.clone();
    unrelated.win.window_id += 1;
    assert!(!interrupted_link(&snap, &unrelated, &page));
    for url in [
        "https://www.example.org/other#panel",
        "https://www.example.org/",
        "https://other.example.org/#panel",
        "https://www.example.org/?q=1#panel",
    ] {
        for e in &mut snap.elements[..2] {
            e.value = Some(url.into());
        }
        assert!(!interrupted_link(&snap, &original, &page), "{url}");
    }
}

#[test]
fn an_unmarked_link_cannot_inherit_a_public_link_preview() {
    let mut snap = screen();
    let page = WebRequest {
        url: snap.elements[0].value.clone().unwrap(),
        browser: None,
    };
    let el = &mut snap.elements[6];
    el.role = "AXLink".into();
    el.path = "AXWindow/AXWebArea/AXLink".into();
    el.label = "Practice".into();
    el.value = Some("navigation".into());
    let request = target(&snap, &page, &snap.elements[6]);
    assert!(request.target(&snap, &snap.info).is_some());
    snap.elements[6].value = None;
    assert!(request.target(&snap, &snap.info).is_none());
}

#[test]
fn a_restored_document_can_offer_one_named_route_without_reusing_its_inputs() {
    let (mut page, _) = spaced_keypad("AXButton", false);
    page.results = "R1 \"AB\" | 1:A 2:B\nR2 \"CD\" | 1:C 2:D".into();
    let request = "Open a way to browse the library collection for me";
    let mut link = page.snap.elements[2].clone();
    link.idx = 80;
    link.frame.y = 178.;
    link.role = "AXLink".into();
    link.label = "Library".into();
    link.token = "library".into();
    link.path = "AXWindow/AXWebArea/AXLink".into();
    link.value = Some("direct-navigation".into());
    page.snap.elements.push(link.clone());
    assert!(scope::protect_existing(&page, request, &[]));
    let section = separate_section(&page, request, &[]).unwrap();
    assert_eq!(section.url, "https://www.example.org/library");
    assert!(route_still_offered(
        &page,
        &page.page,
        &section,
        request,
        &[]
    ));
    assert!(separate_section(&page, request, &["private".into()]).is_none());
    assert!(separate_section(&page, "Open a way to browse the directory", &[]).is_none());
    link.idx += 1;
    link.frame.x += 260.;
    link.label = "Collection".into();
    link.token = "collection".into();
    page.snap.elements.push(link);
    assert!(separate_section(&page, request, &[]).is_none());
    page.snap.elements.pop();
    page.snap.elements.last_mut().unwrap().value = Some("navigation".into());
    assert!(!route_still_offered(
        &page,
        &page.page,
        &section,
        request,
        &[]
    ));
    assert!(separate_section(&page, request, &[]).is_none());
}

#[test]
fn a_direct_retry_requires_a_user_named_path_and_corresponding_driver_marker() {
    let snap = screen();
    let root = WebRequest {
        url: "https://www.example.org/".into(),
        browser: Some(web::Browser::Safari),
    };
    let mut el = snap.elements[6].clone();
    el.role = "AXLink".into();
    el.label = "Library".into();
    el.value = Some("direct-navigation".into());
    let original = "Open a way to browse a library for me";
    assert_eq!(
        requested_path(&root, &el, original, &[]).unwrap().url,
        "https://www.example.org/library"
    );
    for request in [
        "Open a way to browse a librarycard for me",
        "Open the library on example.org",
        "Open a way to browse a private collection",
        "Open a way to browse a library/v2",
    ] {
        assert!(
            requested_path(&root, &el, request, &[]).is_none(),
            "{request}"
        );
    }
    assert!(requested_path(&root, &el, original, &["Library".into()]).is_none());
    assert!(
        requested_path(
            &WebRequest {
                url: "https://www.example.org/account".into(),
                browser: root.browser
            },
            &el,
            original,
            &[]
        )
        .is_none()
    );
    for marker in ["current", "navigation", "https://www.example.org/library"] {
        el.value = Some(marker.into());
        assert!(requested_path(&root, &el, original, &[]).is_none());
    }
    el.value = Some("direct-navigation".into());
    el.label = "Delete".into();
    assert!(requested_path(&root, &el, "Open a way to delete for me", &[]).is_none());
}
