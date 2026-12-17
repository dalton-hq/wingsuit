//! Step controls must provide a receipt before another press is offered.
use super::*;
use wingsuit_proto::screen::WindowSnapshot;

fn page(label: &str, value: &str) -> WindowSnapshot {
    let mut site = link_page("https://example.com/", "Example", label);
    site.elements[0].frame = site.info.frame;
    let button = &mut site.elements[2];
    button.role = "AXButton".into();
    button.frame = r(220., 180.);
    button.frame.w = 32.;
    button.path = "AXWindow/AXWebArea/AXGroup/AXButton".into();
    let mut counter = el(33, "AXStaticText", value, r(172., 180.));
    counter.frame.w = 36.;
    counter.path = "AXWindow/AXWebArea/AXGroup/AXStaticText".into();
    site.elements.push(counter);
    site
}

const START: &str = r#"{"kind":"web","target":"https://example.com/","service":"Counter","success":"Reach the requested value","intent":"act","count":1}"#;
const PRESS: &str =
    r#"{"action":"click","target":1,"note":"Changing the setting","value":"","proof":""}"#;

#[tokio::test(start_paused = true)]
async fn a_verified_neighboring_value_allows_the_next_intentional_step() {
    for (label, initial, delta) in [("+", 10, 1), ("−", 14, -1), ("Increase", 10, 1)] {
        let opener = Arc::new(FakeOpener::default());
        let llm = Arc::new(FakeLlm::new(vec![
            end_turn(START),
            end_turn(PRESS),
            end_turn(PRESS),
            end_turn(r#"{"action":"finish","target":0,"note":"Done","value":"12","proof":"R1"}"#),
            end_turn(r#"{"status":"complete","reason":"12 is the requested value"}"#),
        ]));
        let p = web_pilot_with(
            opener.clone(),
            picker(&[]),
            PilotConfig::default(),
            Some(llm_router(llm.clone(), llm.clone(), false)),
        );
        p.fake.on_click("m:32", move |s| {
            let number = &mut s.elements[3].label;
            *number = (number.parse::<i32>().unwrap() + delta).to_string();
        });
        type_in(&p, "Open an online counter and set it to 12").await;
        until(|| !opener.opened().is_empty()).await;
        p.fake.add_window(page(label, &initial.to_string()));
        idle(&p).await;
        assert_eq!(
            clicks(&p.fake),
            ["m:32", "m:32"],
            "{label} {:?}",
            outcomes(&p)
        );
        assert!(
            matches!(outcomes(&p).as_slice(), [StepOutcome::Answered {text}] if text=="12"),
            "{label} {:?}",
            outcomes(&p)
        );
        let offered = format!("{:?}", llm.requests()[2].1.messages);
        assert!(!offered.contains("Already pressed"), "{offered}");
        assert!(
            offered.contains("11") || offered.contains("13"),
            "{offered}"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn the_second_glide_binds_only_its_own_counter() {
    for change in [
        "value",
        "position",
        "removed",
        "replaced",
        "field",
        "dialog",
        "banner",
        "countdown",
    ] {
        let opener = Arc::new(FakeOpener::default());
        let llm = Arc::new(FakeLlm::new(vec![
            end_turn(START),
            end_turn(PRESS),
            end_turn(PRESS),
            end_turn(
                r#"{"action":"ask","target":0,"note":"Check","value":"Anything else?","proof":""}"#,
            ),
        ]));
        let p = web_pilot_with(
            opener.clone(),
            picker(&[]),
            PilotConfig::default(),
            Some(llm_router(llm.clone(), llm.clone(), false)),
        );
        p.fake.on_click("m:32", |s| {
            let number = &mut s.elements[3].label;
            *number = (number.parse::<i32>().unwrap() + 1).to_string();
        });
        type_in(&p, "Open an online counter and set it to 12").await;
        until(|| !opener.opened().is_empty()).await;
        let mut site = page("+", "10");
        let role = if change == "field" {
            "AXTextField"
        } else {
            "AXStaticText"
        };
        let mut other = el(
            40,
            role,
            if change == "countdown" { "8" } else { "47" },
            r(460., 360.),
        );
        other.path = format!("AXWindow/AXWebArea/AXGroup/{role}");
        site.elements.push(other);
        p.fake.add_window(site.clone());
        until(|| p.ui.actions_at_cursor.lock().unwrap().contains(&1) || !outcomes(&p).is_empty())
            .await;
        assert!(
            p.ui.actions_at_cursor.lock().unwrap().contains(&1),
            "{change} {:?}",
            outcomes(&p)
        );
        assert_eq!(clicks(&p.fake), ["m:32"], "{change}");
        site.elements[3].label = "11".into();
        match change {
            "value" => site.elements[3].label = "12".into(),
            "position" => site.elements[3].frame.x += 4.,
            "removed" => {
                site.elements.remove(3);
            }
            "replaced" => site.elements[3].path = "AXWindow/AXWebArea/AXStaticText".into(),
            "field" => site.elements[4].value = Some("edited".into()),
            "dialog" => site.elements[4].path = "AXWindow/AXWebArea/AXDialog/AXStaticText".into(),
            "banner" => site.elements[4].label = "46".into(),
            "countdown" => site.elements[4].label = "7".into(),
            _ => unreachable!(),
        }
        p.fake.add_window(site);
        idle(&p).await;
        let expected = if matches!(change, "banner" | "countdown") {
            2
        } else {
            1
        };
        assert_eq!(
            clicks(&p.fake).len(),
            expected,
            "{change} {:?}",
            outcomes(&p)
        );
        assert!(
            matches!(outcomes(&p).as_slice(), [StepOutcome::Question(_)]),
            "{change} {:?}",
            outcomes(&p)
        );
    }
}

#[tokio::test(start_paused = true)]
async fn one_receipt_cannot_be_reused_when_the_next_step_stalls() {
    let opener = Arc::new(FakeOpener::default());
    let llm = Arc::new(FakeLlm::new(vec![
        end_turn(START),
        end_turn(PRESS),
        end_turn(PRESS),
        end_turn(PRESS),
        end_turn(
            r#"{"action":"ask","target":0,"note":"Check","value":"The value hasn't changed. Continue?","proof":""}"#,
        ),
    ]));
    let p = web_pilot_with(
        opener.clone(),
        picker(&[]),
        PilotConfig::default(),
        Some(llm_router(llm.clone(), llm.clone(), false)),
    );
    p.fake.on_click("m:32", |s| {
        s.elements[3].value = Some("1".into());
    });
    type_in(&p, "Open an online counter and set it to 3").await;
    until(|| !opener.opened().is_empty()).await;
    let mut site = page("+", "");
    site.elements[3].value = Some("0".into());
    p.fake.add_window(site);
    idle(&p).await;
    assert_eq!(clicks(&p.fake), ["m:32", "m:32"], "{:?}", outcomes(&p));
    assert!(matches!(
        outcomes(&p).as_slice(),
        [StepOutcome::Question(_)]
    ));
    assert!(format!("{:?}", llm.requests()[3].1.messages).contains("Already pressed"));
}

#[tokio::test(start_paused = true)]
async fn a_repaint_or_unrelated_number_does_not_authorize_a_second_click() {
    for case in [
        "unchanged",
        "repaint",
        "far",
        "wrong way",
        "jump",
        "different page",
        "mode",
        "renumbered",
        "reflow",
        "number moved",
        "link",
        "dialog",
        "foreign frame",
        "different group",
        "ambiguous",
        "secure",
        "button caption",
        "unrelated update",
    ] {
        let opener = Arc::new(FakeOpener::default());
        let repeat = if case == "renumbered" {
            r#"{"action":"click","target":2,"note":"Continue","value":"","proof":""}"#
        } else {
            PRESS
        };
        let mut turns = vec![end_turn(START), end_turn(PRESS)];
        if case == "link" {
            // A links-only page has a separate relevance check before
            // the first press. It cannot authorize a second press.
            turns.push(end_turn(r#"{"suitable":true,"reason":"Open the control"}"#));
        }
        turns.extend([
            end_turn(repeat),
            end_turn(
                r#"{"action":"ask","target":0,"note":"Check","value":"Which setting?","proof":""}"#,
            ),
        ]);
        let llm = Arc::new(FakeLlm::new(turns));
        let p = web_pilot_with(
            opener.clone(),
            picker(&[]),
            PilotConfig::default(),
            Some(llm_router(llm.clone(), llm.clone(), false)),
        );
        let mut site = page(if case == "mode" { "Practice" } else { "+" }, "10");
        match case {
            "far" => site.elements[3].frame.y += 180.,
            "dialog" => {
                for el in &mut site.elements[2..] {
                    el.path = el.path.replace("AXGroup", "AXDialog");
                }
            }
            "link" => {
                site.elements[2].role = "AXLink".into();
                site.elements[2].path = "AXWindow/AXWebArea/AXGroup/AXLink".into();
            }
            "foreign frame" => {
                site.elements[3].path = "AXWindow/AXWebArea/AXWebArea/AXGroup/AXStaticText".into()
            }
            "different group" => site.elements[3].path = "AXWindow/AXWebArea/AXStaticText".into(),
            "button caption" => {
                site.elements[3].path = "AXWindow/AXWebArea/AXGroup/AXButton/AXStaticText".into()
            }
            "secure" => site.elements[3].secure = true,
            "ambiguous" => {
                let mut other = site.elements[3].clone();
                other.idx = 34;
                other.token = "m:34".into();
                other.frame.x = 258.;
                other.label = "88".into();
                site.elements.push(other);
            }
            _ => (),
        }
        p.fake.on_click("m:32", move |s| {
            s.elements[3].label = match case {
                "unchanged" | "unrelated update" | "repaint" | "renumbered" => "10",
                "jump" => "12",
                "wrong way" => "9",
                _ => "11",
            }
            .into();
            match case {
                "different page" => {
                    for el in &mut s.elements[..2] {
                        el.value = Some("https://example.com/next".into());
                    }
                }
                "reflow" => {
                    for el in &mut s.elements[2..] {
                        el.frame.y += 60.;
                    }
                }
                "number moved" => s.elements[3].frame.x += 6.,
                "renumbered" | "unrelated update" | "repaint" => {
                    let role = if case == "renumbered" {
                        "AXButton"
                    } else {
                        "AXStaticText"
                    };
                    let mut ad = el(37, role, "11", r(420., 285.));
                    ad.path = format!("AXWindow/AXWebArea/{role}");
                    s.elements.insert(2, ad);
                    if case == "repaint" {
                        s.elements[3].idx = 38;
                        s.elements[3].token = "m:38".into();
                    }
                }
                _ => (),
            }
        });
        type_in(&p, "Open an online counter and set it to 12").await;
        until(|| !opener.opened().is_empty()).await;
        p.fake.add_window(site);
        idle(&p).await;
        assert_eq!(clicks(&p.fake), ["m:32"], "{case} {:?}", outcomes(&p));
        assert!(typed(&p.fake).is_empty());
    }
}

/// Choosing a method belongs to the agent. What the user actually wants
/// is a separate question. Neither one authorizes an unchecked action.
#[tokio::test(start_paused = true)]
async fn delegated_methods_get_one_fresh_look_and_user_decisions_still_wait() {
    for needs_user in [false, true] {
        let opener = Arc::new(FakeOpener::default());
        let mut plan: serde_json::Value = serde_json::from_str(START).unwrap();
        plan["choose_method"] = serde_json::json!(true);
        let ask = r#"{"action":"ask","target":0,"note":"Clarifying","value":"Which control should I try?","proof":""}"#;
        let mut replies = vec![end_turn(&plan.to_string()), end_turn(ask)];
        if needs_user {
            replies.push(end_turn(r#"{"action":"ask","target":0,"note":"","value":"Which profile is yours?","proof":""}"#));
        } else {
            replies.extend([
                end_turn(PRESS),
                end_turn(
                    r#"{"action":"finish","target":0,"note":"Done","value":"12","proof":"R1"}"#,
                ),
                end_turn(r#"{"status":"complete","reason":"The visible reading is now 12"}"#),
            ]);
        }
        let llm = Arc::new(FakeLlm::new(replies));
        let p = web_pilot_with(
            opener.clone(),
            picker(&[]),
            PilotConfig::default(),
            Some(llm_router(llm.clone(), llm.clone(), false)),
        );
        p.fake
            .on_click("m:32", |s| s.elements[3].label = "12".into());
        type_in(&p, "Open an online counter and set it to 12").await;
        until(|| !opener.opened().is_empty()).await;
        p.fake.add_window(page("+", "11"));
        idle(&p).await;
        let result = outcomes(&p);
        assert!(format!("{:?}", llm.requests()[2].1.messages).contains("Unsent question"));
        if needs_user {
            assert!(clicks(&p.fake).is_empty());
            assert!(
                matches!(result.as_slice(),[StepOutcome::Question(q)] if q=="Which profile is yours?"),
                "{result:?}"
            );
        } else {
            assert_eq!(clicks(&p.fake), ["m:32"], "{result:?}");
            assert!(
                matches!(result.as_slice(),[StepOutcome::Answered{text}] if text=="12"),
                "{result:?}"
            );
        }
    }
}
