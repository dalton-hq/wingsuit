//! A changed viewport cannot earn or erase credit for an activity.
use super::*;

const SITE: &str = "https://example.com/";
const PLAN: &str = r#"{"kind":"web","target":"https://example.com/","service":"Studio","success":"Complete an exercise","intent":"act","count":1}"#;
const FINISH: &str =
    r#"{"action":"finish","target":0,"note":"Done","value":"Exercise completed","proof":"R1"}"#;

async fn open_activity(script: &[&str]) -> (P, Arc<FakeLlm>) {
    let opener = Arc::new(FakeOpener::default());
    let replies = std::iter::once(PLAN)
        .chain(script.iter().copied())
        .map(end_turn)
        .collect();
    let llm = Arc::new(FakeLlm::new(replies));
    let p = web_pilot_with(
        opener.clone(),
        picker(&[]),
        PilotConfig::default(),
        Some(llm_router(llm.clone(), llm.clone(), false)),
    );
    type_in(&p, TASK).await;
    until(|| !opener.opened().is_empty() || !outcomes(&p).is_empty()).await;
    assert_eq!(opener.opened().len(), 1);
    (p, llm)
}

fn scrolls(p: &P) -> Vec<(String, i32)> {
    p.fake
        .calls()
        .into_iter()
        .filter_map(|call| match call {
            DriverCall::Scroll { target, dy, .. } => Some((target.token, dy)),
            _ => None,
        })
        .collect()
}

#[tokio::test(start_paused = true)]
async fn scrolling_an_old_completion_into_view_cannot_complete_an_activity() {
    let (p, llm) = open_activity(&[
        r#"{"action":"down","target":1,"note":"Read below","value":"","proof":""}"#,
        FINISH,
        FINISH,
        FINISH,
    ])
    .await;
    let mut page = stage(SITE, 0);
    page.elements[0].frame.h = 1200.;
    let mut previous = el(70, "AXStaticText", "Exercise completed", r(40., 715.));
    previous.path = "AXWindow/AXWebArea/AXStaticText".into();
    page.elements.push(previous);
    // The earlier completion already exists below the fold at launch.
    // Move the document during delivery, without changing any of its text.
    p.fake.set_latency_for("scroll", ms(100));
    p.fake.add_window(page.clone());
    until(|| !scrolls(&p).is_empty() || !outcomes(&p).is_empty()).await;
    for el in &mut page.elements {
        if el.path.contains("/AXWebArea") {
            el.frame.y -= 400.;
        }
    }
    p.fake.add_window(page);
    idle(&p).await;

    assert_eq!(scrolls(&p), [("m:34".to_owned(), -5)]);
    assert!(clicks(&p.fake).is_empty());
    assert!(!p.fake.calls().iter().any(|call| matches!(
        call,
        DriverCall::ClickPoint { .. } | DriverCall::TypeText { .. } | DriverCall::PressKeys { .. }
    )));
    let requests = llm.requests();
    let before = format!("{:?}", requests[1].1.messages);
    let after = format!("{:?}", requests[2].1.messages);
    assert!(!before.contains("Exercise completed"), "{before}");
    assert!(after.contains("Exercise completed"), "{after}");
    let rules = marks_named(&p.sink, names::DECIDE_RULE);
    let result = rules
        .iter()
        .find(|s| s.attrs["rule"] == "web.result")
        .unwrap();
    assert_eq!(result.attrs["eligible"], false);
    assert_eq!(result.attrs["verified"], false);
    assert!(matches!(outcomes(&p).as_slice(), [StepOutcome::Failed(_)]));
}

fn with_docked_keypad() -> WindowSnapshot {
    use wingsuit_proto::screen::Rect;
    let mut page = stage(SITE, 2);
    page.elements.truncate(3);
    page.elements[0].frame.h = 950.;
    for (i, label) in ["A", "B", "C", "D", "E", "F", "Check"]
        .into_iter()
        .enumerate()
    {
        let mut key = el(50 + i as u32, "AXButton", label, r(480., 409.));
        key.path = "AXWindow/AXWebArea/AXButton".into();
        if label != "Check" {
            key.frame = Rect {
                x: 150. + i as f64 * 72.,
                y: 326.,
                w: 48.,
                h: 28.,
            };
        }
        page.elements.push(key);
    }
    let mut panel = el(
        60,
        "AXWebArea",
        "Banner",
        Rect {
            x: 100.,
            y: 420.,
            w: 600.,
            h: 180.,
        },
    );
    panel.path = "AXWindow/AXWebArea/AXWebArea".into();
    page.elements.push(panel);
    page
}

#[tokio::test(start_paused = true)]
async fn automatic_reveal_scrolls_one_line_on_an_exposed_key_and_cannot_claim_credit() {
    let (p, llm) = open_activity(&[FINISH, FINISH, FINISH]).await;
    let mut page = with_docked_keypad();
    page.elements[0].frame.y = 90.;
    // A historical outcome in the left margin comes into view beside
    // the fixed panel. The submit key starts partially under the panel.
    page.elements[2].frame = r(10., 645.);
    p.fake.set_latency_for("scroll", ms(100));
    p.fake.add_window(page.clone());
    until(|| !scrolls(&p).is_empty() || !outcomes(&p).is_empty()).await;
    for el in &mut page.elements {
        if el.path.starts_with("AXWindow/AXWebArea") && el.idx != 60 {
            el.frame.y -= 80.;
        }
    }
    p.fake.add_window(page);
    idle(&p).await;

    assert_eq!(scrolls(&p), [("m:50".to_owned(), -1)]);
    assert!(clicks(&p.fake).is_empty());
    let requests = llm.requests();
    let first = format!("{:?}", requests[1].1.messages);
    assert!(first.contains("Exercise completed"), "{first}");
    let rules = marks_named(&p.sink, names::DECIDE_RULE);
    assert!(rules.iter().any(|s| s.attrs["rule"] == "web.reveal"));
    assert!(rules.iter().any(|s| s.attrs["rule"] == "web.result"
        && s.attrs["eligible"] == false
        && s.attrs["verified"] == false));
    assert!(matches!(outcomes(&p).as_slice(), [StepOutcome::Failed(_)]));
}

#[tokio::test(start_paused = true)]
async fn a_new_docked_keypad_cannot_scroll_away_a_result_earned_by_start() {
    let (p, _) = open_activity(&[
        r#"{"action":"click","target":1,"note":"Start","value":"","proof":""}"#,
        FINISH,
        r#"{"status":"complete","reason":"The current exercise was completed."}"#,
    ])
    .await;
    p.fake.on_click("m:34", |page| *page = with_docked_keypad());
    p.fake.add_window(stage(SITE, 0));
    idle(&p).await;

    assert_eq!(clicks(&p.fake), ["m:34"]);
    assert!(scrolls(&p).is_empty(), "the result was already visible");
    assert!(
        matches!(
            outcomes(&p).as_slice(),
            [StepOutcome::Answered { text }] if text == "Exercise completed"
        ),
        "{:?}",
        outcomes(&p)
    );
}
