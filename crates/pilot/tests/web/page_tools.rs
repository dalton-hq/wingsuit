//! On an open page the planner keeps its tools: several actions per turn,
//! keys, and a fresh read when a click can't be verified. The page address is
//! still checked before every action, so a navigation ends the batch.
use super::*;
use wingsuit_llm::Part;
use wingsuit_proto::screen::WindowSnapshot;

const GAME: &str = "https://www.nytimes.com/games/wordle/index.html";
const KEYS: [&str; 5] = ["c", "r", "a", "n", "e"];
const ORDINALS: [&str; 5] = ["1st", "2nd", "3rd", "4th", "5th"];

/// A word game: five tiles, an on-screen key per letter and an Enter key.
fn game() -> WindowSnapshot {
    let mut page = guide_page();
    page.info.title = "Wordle — The New York Times".into();
    page.info.focused = true;
    page.elements[0].label = "Wordle".into();
    page.elements[0].value = Some(GAME.into());
    page.elements[1].value = Some(GAME.into());
    page.elements.truncate(2);
    for (i, ordinal) in ORDINALS.iter().enumerate() {
        let mut tile = el(
            40 + i as u32,
            "AXImage",
            &format!("{ordinal} letter, empty"),
            r(20. + 40. * i as f64, 150.),
        );
        tile.path = "AXWindow/AXWebArea/AXGroup/AXImage".into();
        page.elements.push(tile);
    }
    for (i, key) in KEYS.iter().enumerate() {
        let mut button = el(
            50 + i as u32,
            "AXButton",
            &format!("add {key}"),
            r(20. + 40. * i as f64, 300.),
        );
        button.path = "AXWindow/AXWebArea/AXGroup/AXButton".into();
        page.elements.push(button);
    }
    let mut enter = el(60, "AXButton", "enter", r(20., 340.));
    enter.path = "AXWindow/AXWebArea/AXGroup/AXButton".into();
    page.elements.push(enter);
    page
}

/// Each key fills the next empty tile; Enter scores the row.
fn wire(p: &P) {
    for (i, key) in KEYS.iter().enumerate() {
        let letter = key.to_ascii_uppercase();
        p.fake.on_click(&format!("m:{}", 50 + i), move |s| {
            if let Some(tile) = s
                .elements
                .iter_mut()
                .find(|e| e.label.ends_with("letter, empty"))
            {
                tile.label = tile.label.replace("empty", &letter);
            }
        });
    }
    p.fake.on_click("m:60", |s| {
        for tile in s.elements.iter_mut().filter(|e| e.role == "AXImage") {
            tile.label.push_str(", correct");
        }
    });
}

fn page_pilot(replies: &[&str]) -> (P, Arc<FakeOpener>, Arc<FakeLlm>) {
    page_pilot_on(game(), replies)
}

fn page_pilot_on(page: WindowSnapshot, replies: &[&str]) -> (P, Arc<FakeOpener>, Arc<FakeLlm>) {
    let opener = Arc::new(FakeOpener::default());
    let llm = Arc::new(FakeLlm::new(replies.iter().map(|r| end_turn(r)).collect()));
    let p = web_pilot_with(
        opener.clone(),
        picker(&[]),
        PilotConfig::default(),
        Some(llm_router(llm.clone(), llm.clone(), true)),
    );
    let mut inactive = mail();
    inactive.info.focused = false;
    p.fake.add_window(inactive);
    p.fake.add_window(page);
    wire(&p);
    (p, opener, llm)
}

async fn panel(p: &P, request: &str) {
    send(
        p,
        PilotEvent::UserTask {
            text: request.into(),
            t_ns: now_ns(),
        },
    )
    .await;
    idle(p).await;
}

fn observation(llm: &FakeLlm, i: usize) -> String {
    let Part::Text(text) = &llm.requests()[i].1.messages[0].parts[0] else {
        panic!("a text observation");
    };
    text.clone()
}

/// The number the observation gives the element labelled `label`.
fn number(observation: &str, label: &str) -> u32 {
    observation
        .lines()
        .find_map(|line| {
            let (n, rest) = line.split_once(". ")?;
            rest.ends_with(&format!("\"{label}\""))
                .then(|| n.trim().parse().ok())?
        })
        .unwrap_or_else(|| panic!("{label} is not listed in {observation}"))
}

const SOLVED: &str =
    r#"{"note":"Solved","actions":[],"answer":"Solved in one guess","ask":null,"done":true}"#;

#[tokio::test(start_paused = true)]
async fn a_whole_guess_runs_as_one_batch_of_page_clicks() {
    // Plan from the numbers the first observation will show.
    let (probe, _, probe_llm) = page_pilot(&[SOLVED]);
    panel(&probe, "nyt wordle is open in safari, finish the game").await;
    let first = observation(&probe_llm, 0);
    let mut actions: Vec<String> = KEYS
        .iter()
        .map(|k| {
            format!(
                r#"{{"do":"click","n":{}}}"#,
                number(&first, &format!("add {k}"))
            )
        })
        .collect();
    actions.push(format!(
        r#"{{"do":"click","n":{}}}"#,
        number(&first, "enter")
    ));
    let guess = format!(
        r#"{{"note":"Guessing CRANE","actions":[{}],"answer":null,"ask":null,"done":false}}"#,
        actions.join(",")
    );

    let (p, opener, llm) = page_pilot(&[&guess, SOLVED]);
    panel(&p, "nyt wordle is open in safari, finish the game").await;
    assert!(opener.opened().is_empty());
    assert_eq!(
        clicks(&p.fake),
        ["m:50", "m:51", "m:52", "m:53", "m:54", "m:60"],
        "{:?}",
        outcomes(&p)
    );
    assert_eq!(llm.requests().len(), 2, "{:?}", outcomes(&p));
    let after = observation(&llm, 1);
    assert!(after.contains("1st letter, C, correct"), "{after}");
    assert!(!first.contains("one action per observation"), "{first}");
    assert!(
        matches!(outcomes(&p).as_slice(), [StepOutcome::Answered { .. }]),
        "{:?}",
        outcomes(&p)
    );
}

#[tokio::test(start_paused = true)]
async fn keys_reach_an_open_page() {
    let typed = r#"{"note":"Typing the guess","actions":[{"do":"key","keys":"c r a n e return"}],"answer":null,"ask":null,"done":false}"#;
    let (p, _, llm) = page_pilot(&[typed, SOLVED]);
    panel(&p, "nyt wordle is open in safari, finish the game").await;
    assert_eq!(pressed(&p.fake), ["c r a n e return"], "{:?}", outcomes(&p));
    assert_eq!(llm.requests().len(), 2);
    let after = observation(&llm, 1);
    assert!(
        !after.contains("not available") && !after.contains("numbered control within"),
        "{after}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_click_that_leaves_the_page_ends_the_batch() {
    let (probe, _, probe_llm) = page_pilot(&[SOLVED]);
    panel(&probe, "nyt wordle is open in safari, finish the game").await;
    let first = observation(&probe_llm, 0);
    let c = number(&first, "add c");
    let r = number(&first, "add r");
    let batch = format!(
        r#"{{"note":"Guessing","actions":[{{"do":"click","n":{c}}},{{"do":"click","n":{r}}}],"answer":null,"ask":null,"done":false}}"#
    );
    let (p, _, _) = page_pilot(&[&batch, SOLVED]);
    p.fake.on_click("m:50", |s| {
        s.elements[0].value = Some("https://ads.example.net/landing".into());
        s.elements[1].value = Some("https://ads.example.net/landing".into());
        s.info.title = "Sponsored".into();
    });
    panel(&p, "nyt wordle is open in safari, finish the game").await;
    assert_eq!(clicks(&p.fake), ["m:50"], "{:?}", outcomes(&p));
}

/// A full board: six rows of five tiles under a page's worth of its own text. Every tile
/// reaches the planner, the newest row included, and so does every key.
#[tokio::test(start_paused = true)]
async fn the_whole_board_reaches_the_planner() {
    let mut page = game();
    for i in 0..16 {
        let mut line = el(
            100 + i,
            "AXStaticText",
            &format!("Page note {i}"),
            r(20., 20. + i as f64),
        );
        line.path = "AXWindow/AXWebArea/AXGroup/AXStaticText".into();
        page.elements.insert(2, line);
    }
    for row in 2..=6u32 {
        for (i, ordinal) in ORDINALS.iter().enumerate() {
            let mut tile = el(
                200 + row * 10 + i as u32,
                "AXImage",
                &format!("Row {row}, {ordinal} letter, empty"),
                r(20. + 40. * i as f64, 150. + 40. * row as f64),
            );
            tile.path = "AXWindow/AXWebArea/AXGroup/AXImage".into();
            page.elements.push(tile);
        }
    }
    // The rest of the keyboard, and the page's own links around it.
    let rest: Vec<char> = ('a'..='z').filter(|c| !"crane".contains(*c)).collect();
    for (i, key) in rest.iter().enumerate() {
        let mut button = el(
            300 + i as u32,
            "AXButton",
            &format!("add {key}"),
            r(20. + 20. * i as f64, 380.),
        );
        button.path = "AXWindow/AXWebArea/AXGroup/AXButton".into();
        page.elements.push(button);
    }
    for i in 0..50u32 {
        let mut link = el(
            400 + i,
            "AXLink",
            &format!("Section {i}"),
            r(20. + 10. * i as f64, 500.),
        );
        link.path = "AXWindow/AXWebArea/AXGroup/AXLink".into();
        page.elements.push(link);
    }
    let (p, _, llm) = page_pilot_on(page, &[SOLVED]);
    panel(&p, "nyt wordle is open in safari, finish the game").await;
    let first = observation(&llm, 0);
    assert!(first.contains("Page note 0"), "{first}");
    assert!(first.contains("Row 6, 5th letter, empty"), "{first}");
    for key in 'a'..='z' {
        number(&first, &format!("add {key}"));
    }
    number(&first, "enter");
    for i in 0..50 {
        number(&first, &format!("Section {i}"));
    }
}
