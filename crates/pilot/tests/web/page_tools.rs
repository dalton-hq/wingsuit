//! On an open page the planner keeps its tools: several actions per turn,
//! keys, and a fresh read when a click can't be verified. The page address is
//! still checked before every action, so a navigation ends the batch. A page
//! Wingsuit finds and opens itself goes to the same loop, pinned to that page.
use super::*;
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
    assert_eq!(turns(&llm).len(), 2, "{:?}", outcomes(&p));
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
    assert_eq!(turns(&llm).len(), 2);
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

/// Breaks if the request's words decide what a press that changed nothing means. On a page it
/// ends the batch however the request was said: the rest was planned on a press that did nothing.
#[tokio::test(start_paused = true)]
async fn a_press_that_changes_nothing_on_a_page_ends_the_batch_whatever_the_request_says() {
    for request in [
        "nyt wordle is open in safari, finish the game",
        "in the wordle in safari, press c and then r on its keyboard",
    ] {
        let (probe, _, probe_llm) = page_pilot(&[SOLVED]);
        panel(&probe, request).await;
        let first = observation(&probe_llm, 0);
        let c = number(&first, "add c");
        let r = number(&first, "add r");
        let batch = format!(
            r#"{{"note":"Guessing","actions":[{{"do":"click","n":{c}}},{{"do":"click","n":{r}}}],"answer":null,"ask":null,"done":false}}"#
        );
        let (p, _, llm) = page_pilot(&[&batch, SOLVED]);
        p.fake.on_click("m:50", |_| {});
        // Pressed, then clicked where it is: still nothing. Planned on text alone, it is looked
        // at before anyone is asked for the mouse.
        panel(&p, request).await;
        assert_eq!(clicks(&p.fake), ["m:50"], "{request}: {:?}", outcomes(&p));
        assert!(
            pointer_asks(&p).is_empty(),
            "{request}: asked before a look"
        );
        assert!(foreground_calls(&p).is_empty(), "the mouse was taken");
        let after = observation(&llm, 1);
        assert!(after.contains("did not change"), "{request}: {after}");
    }
}

/// Breaks if a link that changes its own page in place (a tab, the next step of an exercise,
/// a key drawn as a link) is an unverified click: the batch would stop there, and the next
/// turn would hear the click may not have happened.
#[tokio::test(start_paused = true)]
async fn a_link_that_changes_its_page_in_place_is_a_verified_click() {
    let mut page = game();
    let key = page
        .elements
        .iter_mut()
        .find(|e| e.label == "add c")
        .expect("the c key");
    key.role = "AXLink".into();
    key.path = "AXWindow/AXWebArea/AXGroup/AXLink".into();
    let (probe, _, probe_llm) = page_pilot_on(page.clone(), &[SOLVED]);
    panel(&probe, "nyt wordle is open in safari, finish the game").await;
    let first = observation(&probe_llm, 0);
    let c = number(&first, "add c");
    let r = number(&first, "add r");
    let batch = format!(
        r#"{{"note":"Guessing","actions":[{{"do":"click","n":{c}}},{{"do":"click","n":{r}}}],"answer":null,"ask":null,"done":false}}"#
    );
    let (p, _, llm) = page_pilot_on(page, &[&batch, SOLVED]);
    panel(&p, "nyt wordle is open in safari, finish the game").await;
    assert_eq!(clicks(&p.fake), ["m:50", "m:51"], "{:?}", outcomes(&p));
    let after = observation(&llm, 1);
    assert!(
        after.contains("1st letter, C") && !after.contains("couldn't be verified"),
        "{after}"
    );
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

/// The board of `a_spot_in_the_picture_is_clicked_where_it_shows`: the page's own area at
/// 0,80 800×520 in an 800×600 window, a drawn cell with no label at 300,300, and a risky
/// button at 40,200. The window's pixels are white.
fn drawn_board() -> (WindowSnapshot, Vec<u8>) {
    use wingsuit_proto::screen::Rect;
    let mut page = game();
    page.elements.truncate(2);
    page.elements[0].frame = Rect {
        x: 0.,
        y: 80.,
        w: 800.,
        h: 520.,
    };
    let mut cell = el(
        70,
        "AXGroup",
        "",
        Rect {
            x: 300.,
            y: 300.,
            w: 50.,
            h: 50.,
        },
    );
    cell.path = "AXWindow/AXWebArea/AXGroup/AXGroup".into();
    let mut delete = el(71, "AXButton", "Delete account", r(40., 200.));
    delete.path = "AXWindow/AXWebArea/AXGroup/AXButton".into();
    page.elements.extend([cell, delete]);
    (page, board_png(&vec![255u8; 800 * 600 * 3]))
}

fn board_png(pixels: &[u8]) -> Vec<u8> {
    let mut png = Vec::new();
    let mut encoder = png::Encoder::new(&mut png, 800, 600);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    encoder
        .write_header()
        .unwrap()
        .write_image_data(pixels)
        .unwrap();
    png
}

/// [`drawn_board`]'s window with a dark dot around (325, 325) on screen.
fn board_with_a_dot() -> Vec<u8> {
    let mut pixels = vec![255u8; 800 * 600 * 3];
    for y in 318..332 {
        for x in 318..332 {
            pixels[(y * 800 + x) * 3..][..3].fill(20);
        }
    }
    board_png(&pixels)
}

/// Every turn of the wheel over a point: where, to which side, and how many lines.
fn wheels(p: &P) -> Vec<((f64, f64), String, u32)> {
    p.fake
        .calls()
        .into_iter()
        .filter_map(|call| match call {
            DriverCall::ScrollPoint {
                at,
                direction,
                lines,
                ..
            } => Some((at, direction, lines)),
            _ => None,
        })
        .collect()
}

/// One turn that takes the step `action` and is not done yet.
fn step(action: &str) -> String {
    format!(r#"{{"note":"Moving","actions":[{action}],"answer":null,"ask":null,"done":false}}"#)
}

/// A sideways scroll turns the wheel over the middle of the window, in the background.
/// A view that moves is pushed once, one that springs back is pushed once more and hard, and one that never moves gets no third push.
/// Breaks if the first picture after a push is trusted: a phone's page still shows its way back then.
#[tokio::test(start_paused = true)]
async fn a_view_that_springs_back_gets_one_hard_push() {
    // Each case: the fewest lines that turn the page, the pushes sent, and what the next turn is told.
    for (needs, pushes, said) in [
        (1, vec![6], "the view moved"),
        (100, vec![6, 250], "the view moved"),
        (1000, vec![6, 250], "the view is where it was"),
    ] {
        let (page, white) = drawn_board();
        let win = page.info.win;
        let (p, _, llm) = page_pilot_on(page, &[&step(r#"{"do":"scroll_right"}"#), SOLVED]);
        p.fake.set_capture(win, white.clone());
        let fake = p.fake.clone();
        // The page to the right, all black.
        let next = board_png(&vec![0u8; 800 * 600 * 3]);
        p.fake.on_scroll_point(win, move |lines| {
            fake.set_capture(win, next.clone());
            // A push that is too light shows the next page, then lets go of it.
            if lines < needs {
                let (fake, back) = (fake.clone(), white.clone());
                tokio::spawn(async move {
                    tokio::time::sleep(ms(400)).await;
                    fake.set_capture(win, back);
                });
            }
        });
        panel(&p, "nyt wordle is open in safari, finish the game").await;
        let sent: Vec<_> = pushes
            .into_iter()
            .map(|lines| ((400., 300.), "right".to_string(), lines))
            .collect();
        assert_eq!(wheels(&p), sent, "{needs}");
        let next = observation(&llm, 1);
        assert!(next.contains(said), "{needs}: {next}");
    }
}

/// A scroll at a spot in the picture turns the wheel over the point it shows, up and down too.
/// A spot outside the picture, or one given on a turn without a picture, turns nothing.
#[tokio::test(start_paused = true)]
async fn a_scroll_at_a_spot_goes_where_the_spot_shows() {
    // The picture is the page's area: picture (325, 245) is (325, 325) on screen.
    // Each case: whether the turn before asked for a picture, the spot, and where the wheel turns.
    for (looked, at, lands) in [
        (true, "[325,245]", Some((325., 325.))),
        (true, "[900,245]", None),
        (false, "[325,245]", None),
    ] {
        let (page, white) = drawn_board();
        let win = page.info.win;
        let (look, scroll) = (
            step(r#"{"do":"look"}"#),
            step(&format!(r#"{{"do":"scroll_down","at":{at}}}"#)),
        );
        // The look goes first only when the case has one.
        let replies: Vec<&str> = if looked {
            vec![look.as_str(), scroll.as_str(), SOLVED]
        } else {
            vec![scroll.as_str(), SOLVED]
        };
        let (p, _, _) = page_pilot_on(page, &replies);
        p.fake.set_capture(win, white);
        let fake = p.fake.clone();
        p.fake.on_scroll_point(win, move |_| {
            fake.set_capture(win, board_png(&vec![0u8; 800 * 600 * 3]))
        });
        panel(&p, "nyt wordle is open in safari, finish the game").await;
        let sent: Vec<_> = lands
            .into_iter()
            .map(|at| (at, "down".to_string(), 6))
            .collect();
        assert_eq!(wheels(&p), sent, "{at} {looked}");
    }
}

/// A numbered part longer than its window scrolls sideways by the middle of what shows of it.
#[tokio::test(start_paused = true)]
async fn a_numbered_part_scrolls_sideways_where_it_shows() {
    let (mut page, white) = drawn_board();
    let win = page.info.win;
    // It starts at 700 and runs 1000 past the window's right edge at 800.
    let mut strip = el(
        72,
        "AXButton",
        "Photo strip",
        wingsuit_proto::screen::Rect {
            x: 700.,
            y: 400.,
            w: 1100.,
            h: 100.,
        },
    );
    strip.path = "AXWindow/AXWebArea/AXGroup/AXButton".into();
    page.elements.push(strip);
    // The numbers the first turn is shown.
    let (probe, _, probe_llm) = page_pilot_on(page.clone(), &[SOLVED]);
    panel(&probe, "nyt wordle is open in safari, finish the game").await;
    let listed = numbers(&observation(&probe_llm, 0), "Photo strip");
    assert_eq!(listed.len(), 1);
    let scroll = step(&format!(r#"{{"do":"scroll_left","n":{}}}"#, listed[0]));
    let (p, _, _) = page_pilot_on(page, &[&scroll, SOLVED]);
    p.fake.set_capture(win, white);
    panel(&p, "nyt wordle is open in safari, finish the game").await;
    let (at, direction, _) = wheels(&p).swap_remove(0);
    assert_eq!((at, direction.as_str()), ((750., 450.), "left"));
}

/// Text typed with no number after a click at a spot goes where the spot is, never into the
/// field typed in before it. Breaks if it goes to the batch's last field: on httpbin's form in
/// Dia the delivery time, a field with no number, was clicked at its spot and "1930" went into
/// the E-mail field (2026-12-18).
#[tokio::test(start_paused = true)]
async fn text_after_a_spot_goes_where_the_spot_is() {
    use wingsuit_proto::screen::Rect;
    let (mut page, png) = drawn_board();
    let mut hours = el(
        72,
        "AXIncrementor",
        "Hours Preferred delivery time:",
        Rect {
            x: 315.,
            y: 315.,
            w: 20.,
            h: 20.,
        },
    );
    hours.path = "AXWindow/AXWebArea/AXGroup/AXGroup/AXIncrementor".into();
    let mut email = el(73, "AXTextField", "E-mail address:", r(40., 400.));
    email.path = "AXWindow/AXWebArea/AXGroup/AXTextField".into();
    page.elements.extend([hours, email]);
    let win = page.info.win;
    let look = r#"{"note":"Reading the form","actions":[{"do":"look"}],"answer":null,"ask":null,"done":false}"#;
    let (probe, _, probe_llm) = page_pilot_on(page.clone(), &[look, SOLVED]);
    probe.fake.set_capture(win, png.clone());
    panel(&probe, "fill in the email and a delivery time of 19:30").await;
    let field = numbers(&observation(&probe_llm, 1), "E-mail address:");
    assert_eq!(field.len(), 1);
    // The picture is the page's area: picture (325, 245) is (325, 325) on screen.
    let fill = format!(
        r#"{{"note":"Filling","actions":[{{"do":"type","n":{},"text":"jane@example.com"}},{{"do":"click","at":[325,245]}},{{"do":"type","n":null,"text":"1930"}}],"answer":null,"ask":null,"done":false}}"#,
        field[0]
    );
    let (p, _, _) = page_pilot_on(page, &[look, &fill, SOLVED]);
    p.fake.set_capture(win, png);
    panel(&p, "fill in the email and a delivery time of 19:30").await;
    let typed: Vec<(String, String)> = p
        .fake
        .calls()
        .into_iter()
        .filter_map(|c| match c {
            DriverCall::TypeText { target, text, .. }
            | DriverCall::TypeSlowly { target, text, .. } => Some((target.token, text)),
            _ => None,
        })
        .collect();
    assert_eq!(
        typed,
        [
            ("m:73".to_string(), "jane@example.com".to_string()),
            ("m:72".to_string(), "1930".to_string())
        ],
        "{:?}",
        outcomes(&p)
    );
}

/// A board drawn without controls has nothing to number. The turn that sees the page's picture
/// clicks a spot in it, in the picture's own pixels, and Wingsuit clicks that point on screen
/// in the background. The turn is told the picture's size. A spot outside the picture, or one
/// given on a turn without a picture, is never clicked; one over a risky control is auto-approved.
#[tokio::test(start_paused = true)]
async fn a_spot_in_the_picture_is_clicked_where_it_shows() {
    let look = r#"{"note":"Reading the board","actions":[{"do":"look"}],"answer":null,"ask":null,"done":false}"#;
    let click = |at: &str| {
        format!(
            r#"{{"note":"Placing a circle","actions":[{{"do":"click","at":{at}}}],"answer":null,"ask":null,"done":false}}"#
        )
    };
    // The picture is the page's area: picture (325, 245) is (325, 325) on screen.
    for (looked, at, lands) in [
        (true, "[325,245]", Some((325., 325.))),
        (true, "[900,245]", None),
        (true, "[45,125]", Some((45., 205.))),
        (false, "[325,245]", None),
    ] {
        let (page, png) = drawn_board();
        let win = page.info.win;
        let spot = click(at);
        let replies: Vec<&str> = if looked {
            vec![look, &spot, SOLVED]
        } else {
            vec![&spot, SOLVED]
        };
        let (p, _, llm) = page_pilot_on(page, &replies);
        p.fake.set_capture(win, png);
        panel(&p, "nyt wordle is open in safari, finish the game").await;
        let points: Vec<(f64, f64)> = p
            .fake
            .calls()
            .into_iter()
            .filter_map(|c| match c {
                DriverCall::ClickPoint { x, y, .. } => Some((x, y)),
                _ => None,
            })
            .collect();
        assert_eq!(
            points,
            lands.into_iter().collect::<Vec<_>>(),
            "{at} {looked}"
        );
        let counted = marks_named(&p.sink, wingsuit_trace::names::CONFIRM_AUTO).len();
        assert_eq!(counted, usize::from(at == "[45,125]"), "{at}");
        if looked {
            let seen = llm
                .requests()
                .iter()
                .map(|(_, request)| shown(request))
                .find(|text| text.contains("<look>"))
                .expect("a turn after the look");
            assert!(seen.contains("800×520"), "{seen}");
        }
        let after = shown(&llm.requests()[replies.len() - 1].1);
        assert_eq!(
            after.contains("failed"),
            lands.is_none(),
            "{at} {looked}: {after}"
        );
    }
}

/// A spot click a locked screen refuses ends the run like any other action: no turn after it.
#[tokio::test(start_paused = true)]
async fn a_spot_click_a_locked_screen_refuses_ends_the_run() {
    let look = r#"{"note":"Reading the board","actions":[{"do":"look"}],"answer":null,"ask":null,"done":false}"#;
    let spot = r#"{"note":"Placing a circle","actions":[{"do":"click","at":[325,245]}],"answer":null,"ask":null,"done":false}"#;
    let (page, png) = drawn_board();
    let win = page.info.win;
    let (p, _, llm) = page_pilot_on(page, &[look, spot, SOLVED]);
    p.fake.set_capture(win, png);
    p.fake
        .fail_on("click_point", wingsuit_hands::DriverError::ScreenLocked);
    panel(&p, "nyt wordle is open in safari, finish the game").await;
    assert_eq!(llm.requests().len(), 2, "no turn after the locked screen");
}

/// A spot clicked in the background tells the next turn how to click it again when its
/// picture shows nothing changed: with the person's mouse. Live 2026-12-19: spot clicks on a
/// Reddit vote said only "the next picture shows what it did", the vote stayed off, and the
/// run repeated the same click until it stopped itself.
#[tokio::test(start_paused = true)]
async fn a_spot_clicked_in_the_background_says_how_to_click_it_again() {
    let look = r#"{"note":"Reading the board","actions":[{"do":"look"}],"answer":null,"ask":null,"done":false}"#;
    let spot = r#"{"note":"Placing a circle","actions":[{"do":"click","at":[325,245]}],"answer":null,"ask":null,"done":false}"#;
    let (page, png) = drawn_board();
    let win = page.info.win;
    let (p, _, llm) = page_pilot_on(page, &[look, spot, SOLVED, VERDICT]);
    p.fake.set_capture(win, png);
    panel(&p, "nyt wordle is open in safari, finish the game").await;
    let asked = llm.requests();
    assert!(asked.len() >= 3, "{}", asked.len());
    let after = shown(&asked[2].1);
    assert!(
        after.contains("click the spot again with mouse_click"),
        "{after}"
    );
}

/// A board that takes background clicks: the first spot shows in the pixels, so the batch goes on
/// in the background and nobody is asked for their mouse.
#[tokio::test(start_paused = true)]
async fn a_board_that_takes_background_clicks_never_asks_for_the_mouse() {
    let look = r#"{"note":"Reading the board","actions":[{"do":"look"}],"answer":null,"ask":null,"done":false}"#;
    let spots = r#"{"note":"Placing circles","actions":[{"do":"click","at":[325,245]},{"do":"click","at":[327,247]},{"do":"click","at":[329,249]}],"answer":null,"ask":null,"done":false}"#;
    let (page, png) = drawn_board();
    let win = page.info.win;
    let cell = page.elements[2].token.clone();
    let (p, _, llm) = page_pilot_on(page, &[look, spots, SOLVED, VERDICT]);
    p.fake.set_capture(win, png);
    p.fake.points_land(win);
    // A dot where the click lands, in the window's pixels.
    let fake = p.fake.clone();
    p.fake
        .on_click(&cell, move |_| fake.set_capture(win, board_with_a_dot()));
    panel(&p, "nyt wordle is open in safari, finish the game").await;
    let points = p
        .fake
        .calls()
        .iter()
        .filter(|c| matches!(c, DriverCall::ClickPoint { .. }))
        .count();
    assert_eq!(points, 3);
    assert!(
        marks_named(&p.sink, wingsuit_trace::names::DRIVE_MOUSE_ASK).is_empty(),
        "nobody is asked for the mouse"
    );
    let after = shown(&llm.requests()[2].1);
    assert!(after.contains("done in the background"), "{after}");
}

/// A think hands the next turn to the reasoning model with the window's picture: a board drawn
/// without labels is worked out from its pixels at once. Breaks if the reasoning turn goes in
/// blind: a hard Binairo run in Dia spent a 7 s Opus turn, and a 1.4 s look, only to ask for
/// the picture (2026-12-18).
#[tokio::test(start_paused = true)]
async fn a_think_turn_sees_the_window() {
    let think = r#"{"note":"Working it out","actions":[{"do":"think"}],"answer":null,"ask":null,"done":false}"#;
    let (page, png) = drawn_board();
    let win = page.info.win;
    let (p, _, llm) = page_pilot_on(page, &[think, SOLVED]);
    p.fake.set_capture(win, png);
    panel(&p, "nyt wordle is open in safari, finish the game").await;
    let asked = turns(&llm);
    assert_eq!(asked.len(), 2);
    let pictured = |r: &wingsuit_llm::LlmRequest| {
        r.messages.iter().any(|m| {
            m.parts
                .iter()
                .any(|part| matches!(part, wingsuit_llm::Part::ImagePng(_)))
        })
    };
    assert!(!pictured(&asked[0].1), "the quick turn reads text");
    assert!(pictured(&asked[1].1), "the reasoning turn sees");
    assert!(
        shown(&asked[1].1).contains("800×520"),
        "{}",
        shown(&asked[1].1)
    );
}

/// A password field on a page is covered in the picture, and there is no picture when its place is not certain.
#[tokio::test(start_paused = true)]
async fn a_picture_never_shows_a_password_field() {
    use wingsuit_proto::screen::Rect;
    let think = r#"{"note":"Working it out","actions":[{"do":"think"}],"answer":null,"ask":null,"done":false}"#;
    let field = Rect {
        x: 200.,
        y: 400.,
        w: 120.,
        h: 30.,
    };
    // Each case: what happens to the field, and whether the turn still gets a picture.
    for (case, pictured) in [("stays", true), ("moves", false), ("missed", false)] {
        let (mut page, png) = drawn_board();
        let win = page.info.win;
        let mut secret = el(80, "AXTextField", "Password", field);
        secret.path = "AXWindow/AXWebArea/AXGroup/AXTextField".into();
        secret.secure = true;
        if case != "missed" {
            page.elements.push(secret);
        }
        let (p, _, llm) = page_pilot_on(page.clone(), &[think, SOLVED]);
        p.fake.set_capture(win, png);
        // The keyboard is in a password field that the read does not tell of.
        p.fake.set_secure_focus((case == "missed").then_some(true));
        p.fake
            .set_latency_for("capture_png", std::time::Duration::from_millis(100));
        let moves = async {
            if case == "moves" {
                let taken = |c: &DriverCall| matches!(c, DriverCall::CapturePng { .. });
                until(|| p.fake.calls().iter().any(taken)).await;
                page.elements.last_mut().unwrap().frame.y -= 60.;
                p.fake.add_window(page.clone());
            }
        };
        let request = "nyt wordle is open in safari, finish the game";
        tokio::join!(panel(&p, request), moves);
        let asked = turns(&llm);
        let image = asked[1]
            .1
            .messages
            .iter()
            .flat_map(|m| &m.parts)
            .find_map(|part| match part {
                wingsuit_llm::Part::ImagePng(png) => Some(png.clone()),
                wingsuit_llm::Part::Text(_) => None,
            });
        assert_eq!(image.is_some(), pictured, "{case}");
        let Some(image) = image else { continue };
        let mut reader = png::Decoder::new(std::io::Cursor::new(image))
            .read_info()
            .unwrap();
        let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
        reader.next_frame(&mut pixels).unwrap();
        // The page starts at y 80, and the picture has a pixel for each point.
        let red = |x: usize, y: usize| pixels[((y - 80) * 800 + x) * 4];
        assert_ne!(red(260, 415), 255, "the field");
        assert_eq!(red(260, 460), 255, "below it");
    }
}

/// A look at a page also reads the page's own rows: each cell where it is, with the color
/// behind it, measured on this Mac. A game's key colors reach even a planner that cannot see
/// the pixels.
#[tokio::test(start_paused = true)]
async fn a_look_at_a_page_reads_its_rows_and_their_colors() {
    use wingsuit_proto::screen::Rect;
    let mut page = game();
    page.elements.truncate(2);
    page.elements[0].frame = Rect {
        x: 0.,
        y: 80.,
        w: 800.,
        h: 520.,
    };
    for (i, key) in ["c", "r"].iter().enumerate() {
        let mut button = el(
            50 + i as u32,
            "AXButton",
            &format!("add {key}"),
            r(20. + 100. * i as f64, 300.),
        );
        button.path = "AXWindow/AXWebArea/AXGroup/AXButton".into();
        page.elements.push(button);
    }
    // White, with a green key and a yellow key, at the window's own scale.
    let (green, yellow) = ([0x6a, 0xaa, 0x64], [0xc9, 0xb4, 0x58]);
    let pixels: Vec<u8> = (0..800 * 600)
        .flat_map(|i| {
            let (x, y) = (i % 800, i / 800);
            match (x, y) {
                (20..100, 300..324) => green,
                (120..200, 300..324) => yellow,
                _ => [255, 255, 255],
            }
        })
        .collect();
    let mut png = Vec::new();
    let mut encoder = png::Encoder::new(&mut png, 800, 600);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    encoder
        .write_header()
        .unwrap()
        .write_image_data(&pixels)
        .unwrap();
    let win = page.info.win;
    let look = r#"{"note":"Reading the board","actions":[{"do":"look"}],"answer":null,"ask":null,"done":false}"#;
    // In the cloud the turn after the look sees the picture itself: no model describes it.
    let (p, _, llm) = page_pilot_on(page, &[look, SOLVED]);
    p.fake.set_capture(win, png);
    panel(&p, "nyt wordle is open in safari, finish the game").await;
    let seen = llm
        .requests()
        .iter()
        .map(|(_, request)| shown(request))
        .find(|text| text.contains("<look>"))
        .expect("a turn after the look");
    assert!(seen.contains("\"add c\" green#6aaa64"), "{seen}");
    assert!(seen.contains("\"add r\" yellow#c9b458"), "{seen}");
}

/// A solved word game: the loop circles the winning row and says so. The row is a group with no
/// action, so it reaches the planner as a `<text>` line with its own t-number.
#[tokio::test(start_paused = true)]
async fn a_solved_game_circles_the_winning_row() {
    use wingsuit_proto::messages::Mark;
    use wingsuit_proto::screen::{Rect, WindowRef};
    const PAGE: WindowRef = WindowRef {
        pid: 64,
        window_id: 42,
    };
    let row_frame = Rect {
        x: 20.,
        y: 150.,
        w: 240.,
        h: 24.,
    };
    let solved_board = || {
        let mut page = game();
        for (tile, key) in page
            .elements
            .iter_mut()
            .filter(|e| e.role == "AXImage")
            .zip(KEYS)
        {
            let letter = key.to_ascii_uppercase();
            tile.label = tile.label.replace("empty", &format!("{letter}, correct"));
        }
        let mut row = el(45, "AXGroup", "Row 1", row_frame);
        row.path = "AXWindow/AXWebArea/AXGroup".into();
        page.elements.push(row);
        page
    };
    // The t-number the first observation gives the row.
    let (probe, _, probe_llm) = page_pilot_on(solved_board(), &[SOLVED]);
    probe.fake.set_front(PAGE);
    panel(&probe, "nyt wordle is open in safari, finish the game").await;
    let first = observation(&probe_llm, 0);
    let row = first
        .lines()
        .find_map(|l| {
            l.strip_suffix(". Row 1")?
                .strip_prefix('t')?
                .parse::<u32>()
                .ok()
        })
        .unwrap_or_else(|| panic!("no t-number for Row 1 in {first}"));

    let solved = format!(
        r#"{{"note":"Solved","actions":[],"answer":"Solved it: CRANE","ask":null,"done":true,"show":{{"n":[],"t":[{row}],"text":"Got it"}}}}"#
    );
    let (p, _, _) = page_pilot_on(solved_board(), &[&solved]);
    p.fake.set_front(PAGE);
    panel(&p, "nyt wordle is open in safari, finish the game").await;
    let marks: Vec<Mark> =
        p.ui.rec
            .marks()
            .into_iter()
            .filter(|m| matches!(m, Mark::Circle { .. } | Mark::ArrowNote { .. }))
            .collect();
    assert_eq!(
        marks,
        [
            Mark::Circle { rect: row_frame },
            Mark::ArrowNote {
                target: row_frame,
                text: "Got it".into()
            }
        ],
        "{:?}",
        outcomes(&p)
    );
}

/// An element of a document embedded in the page.
fn inner(
    idx: u32,
    role: &str,
    label: &str,
    frame: wingsuit_proto::screen::Rect,
) -> wingsuit_proto::screen::Element {
    let mut e = el(idx, role, label, frame);
    e.path = format!("AXWindow/AXWebArea/AXWebArea/{role}");
    e
}

/// `page` with a document embedded at `frame`, holding `inside`, as the tree lists them.
fn embedding(
    mut page: WindowSnapshot,
    frame: wingsuit_proto::screen::Rect,
    label: &str,
    inside: Vec<wingsuit_proto::screen::Element>,
) -> WindowSnapshot {
    let mut root = el(72, "AXWebArea", label, frame);
    root.path = "AXWindow/AXWebArea/AXWebArea".into();
    root.value = Some("https://embedded.example/private?token=1".into());
    page.elements.push(root);
    page.elements.extend(inside);
    page
}

/// The whole area the game's page shows.
const PAGE_AREA: wingsuit_proto::screen::Rect = wingsuit_proto::screen::Rect {
    x: 0.,
    y: 80.,
    w: 800.,
    h: 520.,
};

/// The game under a document the size of the page, with one button in it. The page has words
/// of its own the pixels can show or not: a site can park a copy of itself there unseen.
fn under_a_document(label: &str, button: &str) -> WindowSnapshot {
    use wingsuit_proto::screen::Rect;
    let mut page = game();
    page.elements[0].frame = PAGE_AREA;
    let said = |idx, text: &str, x, y, w| {
        let mut e = el(idx, "AXStaticText", text, Rect { x, y, w, h: 20. });
        e.path = "AXWindow/AXWebArea/AXStaticText".into();
        e
    };
    page.elements.extend([
        said(70, "Wordle", 360., 100., 80.),
        said(71, "Guess the word in six tries", 300., 330., 200.),
    ]);
    embedding(
        page,
        PAGE_AREA,
        label,
        vec![inner(73, "AXButton", button, r(700., 90.))],
    )
}

fn read(text: &str, x: f64, y: f64, w: f64) -> wingsuit_proto::messages::TextBox {
    wingsuit_proto::messages::TextBox {
        text: text.into(),
        frame: wingsuit_proto::screen::Rect { x, y, w, h: 16. },
        confidence: 0.9,
    }
}

/// A pilot whose window shows `boxes` as its words and `page` as its tree.
fn seeing_pilot(
    page: WindowSnapshot,
    boxes: Vec<wingsuit_proto::messages::TextBox>,
    replies: &[&str],
) -> (P, Arc<FakeLlm>) {
    let llm = Arc::new(FakeLlm::new(replies.iter().map(|r| end_turn(r)).collect()));
    let p = web_pilot_seeing(
        Arc::new(FakeOpener::default()),
        picker(&[]),
        PilotConfig::default(),
        Some(llm_router(llm.clone(), llm.clone(), true)),
        Some(Arc::new(wingsuit_pilot::vision::FakeOcr::new(boxes))),
    );
    let mut inactive = mail();
    inactive.info.focused = false;
    p.fake.add_window(inactive);
    p.fake.set_capture(page.info.win, drawn_board().1);
    p.fake.add_window(page);
    wire(&p);
    (p, llm)
}

/// A turn that clicks the controls labelled `labels`, by the numbers `observation` gives them.
fn presses(observation: &str, labels: &[&str]) -> String {
    let actions: Vec<String> = labels
        .iter()
        .map(|l| format!(r#"{{"do":"click","n":{}}}"#, number(observation, l)))
        .collect();
    format!(
        r#"{{"note":"Pressing","actions":[{}],"answer":null,"ask":null,"done":false}}"#,
        actions.join(",")
    )
}

const FINISH_WORDLE: &str = "nyt wordle is open in safari, finish the game";

/// The page's own words read where the tree puts them: nothing covers it, and what the hidden
/// document holds is not offered.
#[tokio::test(start_paused = true)]
async fn a_document_nobody_sees_leaves_the_page_as_it_is() {
    let shows = || {
        vec![
            read("Wordle", 365., 104., 70.),
            read("Guess the word in six tries", 305., 332., 190.),
            read("ENTER", 30., 344., 60.),
        ]
    };
    let page = || under_a_document("Preload", "Parked");
    let (probe, probe_llm) = seeing_pilot(page(), shows(), &[SOLVED]);
    panel(&probe, FINISH_WORDLE).await;
    let first = observation(&probe_llm, 0);
    assert!(!first.contains("<cover>"), "{first}");
    assert!(!first.contains("Parked"), "{first}");

    let (p, llm) = seeing_pilot(page(), shows(), &[&presses(&first, &["enter"]), SOLVED]);
    panel(&p, FINISH_WORDLE).await;
    assert_eq!(clicks(&p.fake), ["m:60"], "{:?}", outcomes(&p));
    assert_eq!(turns(&llm).len(), 2, "{:?}", outcomes(&p));
}

/// A document over the page is told by its shape, whatever language it speaks: its own controls
/// come first, the turn sees the window, and the model closes it by pressing its button like any
/// other. No phrase is read.
#[tokio::test(start_paused = true)]
async fn what_covers_a_page_is_shown_first_and_closed_by_its_own_button() {
    let ad = || vec![read("Anzeige", 350., 90., 100.)];
    let page = || under_a_document("Anzeige", "Schließen");
    let (probe, probe_llm) = seeing_pilot(page(), ad(), &[SOLVED]);
    panel(&probe, FINISH_WORDLE).await;
    let first = observation(&probe_llm, 0);
    assert!(first.contains("<cover>"), "{first}");
    assert!(
        first.contains("1. button \"Schließen\" · in front"),
        "{first}"
    );
    assert!(!first.contains("embedded.example"), "{first}");

    let (p, llm) = seeing_pilot(page(), ad(), &[&presses(&first, &["Schließen"]), SOLVED]);
    p.fake.on_click("m:73", |s| {
        s.elements
            .retain(|e| !e.path.starts_with("AXWindow/AXWebArea/AXWebArea"));
    });
    panel(&p, FINISH_WORDLE).await;
    assert_eq!(clicks(&p.fake), ["m:73"], "{:?}", outcomes(&p));
    assert!(point_clicks(&p).is_empty(), "{:?}", point_clicks(&p));
    let asked = llm.requests();
    assert!(pictured(&asked[0].1), "the turn sees what covers the page");
    let after = shown(&asked[1].1);
    assert!(!after.contains("<cover>"), "{after}");
    assert!(!after.contains("nothing visibly changed"), "{after}");
}

/// A control under a cover may be pressed by its element, which needs no point on the screen. A
/// click at its point would land on whatever lies over it, so none is made.
#[tokio::test(start_paused = true)]
async fn a_press_under_a_cover_is_never_made_at_its_point() {
    let ad = || vec![read("Anzeige", 350., 90., 100.)];
    let page = || under_a_document("Anzeige", "Schließen");
    let (probe, probe_llm) = seeing_pilot(page(), ad(), &[SOLVED]);
    panel(&probe, FINISH_WORDLE).await;
    let first = observation(&probe_llm, 0);

    let (p, llm) = seeing_pilot(page(), ad(), &[&presses(&first, &["enter"]), SOLVED]);
    p.fake.on_click("m:60", |_| {});
    panel(&p, FINISH_WORDLE).await;
    assert_eq!(clicks(&p.fake), ["m:60"], "{:?}", outcomes(&p));
    assert!(point_clicks(&p).is_empty(), "{:?}", point_clicks(&p));
    let after = observation(&llm, 1);
    assert!(
        after.contains("something lies over that control"),
        "{after}"
    );
}

/// A form a page embeds (an application, a booking, a payment) is part of the page: its controls
/// are listed where they sit, filled and pressed like the page's own, and what they change counts.
#[tokio::test(start_paused = true)]
async fn an_embedded_form_is_worked_like_the_page() {
    use wingsuit_proto::screen::Rect;
    let form = || {
        embedding(
            game(),
            Rect {
                x: 100.,
                y: 380.,
                w: 400.,
                h: 200.,
            },
            "Bewerbung",
            vec![
                inner(73, "AXTextField", "Vorname", r(120., 400.)),
                inner(74, "AXCheckBox", "Einverstanden", r(120., 440.)),
                inner(75, "AXButton", "Weiter", r(120., 480.)),
            ],
        )
    };
    let goal = "fill in the form on the wordle page that's open in safari";
    let (probe, _, probe_llm) = page_pilot_on(form(), &[SOLVED]);
    panel(&probe, goal).await;
    let first = observation(&probe_llm, 0);
    assert!(!first.contains("<cover>"), "{first}");
    assert!(!first.contains("embedded.example"), "{first}");
    assert!(first.contains("\"Weiter\" · embedded"), "{first}");
    let fill = format!(
        r#"{{"note":"Filling","actions":[{{"do":"type","n":{},"text":"Ada"}},{{"do":"click","n":{}}}],"answer":null,"ask":null,"done":false}}"#,
        number(&first, "Vorname"),
        number(&first, "Weiter"),
    );
    let (p, _, llm) = page_pilot_on(form(), &[&fill, SOLVED]);
    p.fake.on_click("m:75", |s| {
        if let Some(next) = s.elements.iter_mut().find(|e| e.idx == 75) {
            next.label = "Fertig".into();
        }
    });
    panel(&p, goal).await;
    assert_eq!(clicks(&p.fake), ["m:75"], "{:?}", outcomes(&p));
    assert!(point_clicks(&p).is_empty(), "{:?}", point_clicks(&p));
    let after = observation(&llm, 1);
    assert!(after.contains("= \"Ada\""), "{after}");
    assert!(after.contains("\"Fertig\""), "{after}");
    assert!(!after.contains("nothing visibly changed"), "{after}");
}

/// An advert beside the page that changes on its own is not the press the model made: a press
/// that did nothing still reads as one.
#[tokio::test(start_paused = true)]
async fn an_embedded_document_changing_by_itself_is_not_the_press() {
    use wingsuit_proto::screen::Rect;
    let page = || {
        embedding(
            game(),
            Rect {
                x: 500.,
                y: 380.,
                w: 250.,
                h: 200.,
            },
            "",
            vec![inner(73, "AXLink", "Schuhe", r(520., 400.))],
        )
    };
    let (probe, _, probe_llm) = page_pilot_on(page(), &[SOLVED]);
    panel(&probe, FINISH_WORDLE).await;
    let first = observation(&probe_llm, 0);
    let (p, _, llm) = page_pilot_on(page(), &[&presses(&first, &["enter"]), SOLVED]);
    p.fake.on_click("m:60", |s| {
        if let Some(ad) = s.elements.iter_mut().find(|e| e.idx == 73) {
            ad.label = "Hüte".into();
        }
    });
    panel(&p, FINISH_WORDLE).await;
    let after = observation(&llm, 1);
    assert!(after.contains("\"Hüte\""), "{after}");
    assert!(after.contains("the page did not change"), "{after}");
}

const BOARD: &str = "https://www.linkedin.com/games/tango/";

/// A logic board: a row of identical empty cells, the way a grid game names them.
fn board() -> WindowSnapshot {
    let mut page = guide_page();
    page.info.title = "Tango | LinkedIn".into();
    page.info.focused = true;
    page.elements[0].label = "Tango | LinkedIn".into();
    page.elements[0].value = Some(BOARD.into());
    page.elements[1].value = Some(BOARD.into());
    page.elements.truncate(2);
    for i in 0..4u32 {
        let mut cell = el(
            40 + i,
            "AXButton",
            "Empty",
            r(20. + 70. * f64::from(i), 150.),
        );
        cell.path = "AXWindow/AXWebArea/AXGroup/AXButton".into();
        page.elements.push(cell);
    }
    page
}

/// The numbers the observation gives every element labelled `label`, top to bottom.
fn numbers(observation: &str, label: &str) -> Vec<u32> {
    observation
        .lines()
        .filter_map(|line| {
            let (n, rest) = line.trim().split_once(". ")?;
            (rest.split('"').nth(1) == Some(label))
                .then(|| n.parse().ok())
                .flatten()
        })
        .collect()
}

#[tokio::test(start_paused = true)]
async fn a_cell_among_identical_cells_is_clicked_where_the_planner_chose() {
    let (probe, _, probe_llm) = page_pilot_on(board(), &[SOLVED]);
    panel(&probe, "play the tango game that's open").await;
    let first = observation(&probe_llm, 0);
    let cells = numbers(&first, "Empty");
    assert_eq!(cells.len(), 4, "{first}");
    let play = format!(
        r#"{{"note":"Placing a sun","actions":[{{"do":"click","n":{}}},{{"do":"click","n":{}}}],"answer":null,"ask":null,"done":false}}"#,
        cells[2], cells[0]
    );

    let (p, _, _) = page_pilot_on(board(), &[&play, SOLVED]);
    p.fake.on_click("m:42", |s| {
        if let Some(cell) = s.elements.iter_mut().find(|e| e.idx == 42) {
            cell.label = "Sun".into();
        }
    });
    p.fake.on_click("m:40", |s| {
        if let Some(cell) = s.elements.iter_mut().find(|e| e.idx == 40) {
            cell.label = "Sun".into();
        }
    });
    panel(&p, "play the tango game that's open").await;
    assert_eq!(clicks(&p.fake), ["m:42", "m:40"], "{:?}", outcomes(&p));
}

#[tokio::test(start_paused = true)]
async fn a_cell_among_identical_cells_is_refused_when_the_board_moved() {
    let (probe, _, probe_llm) = page_pilot_on(board(), &[SOLVED]);
    panel(&probe, "play the tango game that's open").await;
    let first = observation(&probe_llm, 0);
    let cells = numbers(&first, "Empty");
    let play = format!(
        r#"{{"note":"Placing suns","actions":[{{"do":"click","n":{}}},{{"do":"click","n":{}}}],"answer":null,"ask":null,"done":false}}"#,
        cells[0], cells[2]
    );

    // The first press shifts every cell along: the third twin is no longer where the planner saw it.
    let (p, _, _) = page_pilot_on(board(), &[&play, SOLVED]);
    p.fake.on_click("m:40", |s| {
        for cell in s.elements.iter_mut().filter(|e| e.label == "Empty") {
            cell.frame.x += 35.;
        }
    });
    panel(&p, "play the tango game that's open").await;
    assert_eq!(clicks(&p.fake), ["m:40"], "{:?}", outcomes(&p));
}

/// The point clicks a session made, and whether each was in front.
fn point_clicks(p: &P) -> Vec<(f64, f64, bool)> {
    let mut front = false;
    p.fake
        .calls()
        .into_iter()
        .filter_map(|c| match c {
            DriverCall::SetForegroundAllowed { allowed, .. } => {
                front = allowed;
                None
            }
            DriverCall::ClickPoint { x, y, .. } => Some((x, y, front)),
            _ => None,
        })
        .collect()
}

fn foreground_calls(p: &P) -> Vec<bool> {
    p.fake
        .calls()
        .into_iter()
        .filter_map(|c| match c {
            DriverCall::SetForegroundAllowed { allowed, .. } => Some(allowed),
            _ => None,
        })
        .collect()
}

fn pointer_asks(p: &P) -> Vec<wingsuit_proto::messages::BarState> {
    p.ui.rec
        .bars()
        .into_iter()
        .filter(|b| b.text == copy::borrow_pointer("Safari"))
        .collect()
}

#[tokio::test(start_paused = true)]
async fn a_mouse_request_on_another_desktop_needs_permission_and_a_fresh_plan() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let open = r#"{"note":"Opening details","actions":[{"do":"mouse_click","n":1},{"do":"key","keys":"tab"}],"done":false}"#;
    for (allowed, still_closed) in [(false, true), (true, false), (true, true)] {
        let mut page = guide_page();
        page.info.focused = true;
        let win = page.info.win;
        let moved = r(270., 180.);
        let mut status = el(33, "AXStaticText", "Details closed", r(150., 240.));
        status.path = "AXWindow/AXWebArea/AXStaticText".into();
        page.elements.push(status);
        let checked = if allowed {
            r#"{"note":"Checked","actions":[],"answer":"Details are open.","done":true}"#
        } else {
            r#"{"note":"Blocked","actions":[],"answer":"I couldn't reach Details.","done":true}"#
        };
        let click =
            r#"{"note":"Opening details","actions":[{"do":"mouse_click","n":1}],"done":false}"#;
        let needs_click = allowed && still_closed;
        let replies = if needs_click {
            vec![open, click, checked, VERDICT]
        } else {
            vec![open, checked, VERDICT]
        };
        let (p, opener, llm) = page_pilot_on(page, &replies);
        let visible = Arc::new(AtomicBool::new(false));
        let on_show = visible.clone();
        *opener.on_show.lock().unwrap() = Some(Box::new(move || {
            on_show.store(true, Ordering::Relaxed);
        }));
        p.fake.on_read(win, move |s| {
            s.info.on_screen = visible.load(Ordering::Relaxed);
            s.info.other_desktop = !s.info.on_screen;
            if s.info.on_screen && still_closed {
                s.elements[2].frame = moved;
            } else if s.info.on_screen {
                // The button is unchanged and still clickable, but clicking would close Details.
                s.elements[3].label = "Details are already open".into();
            }
        });
        p.fake
            .on_click("m:32", |s| s.elements[3].label = "Details opened".into());
        send(
            &p,
            PilotEvent::Config(Arc::new(PilotConfig {
                always_allow_mouse_keyboard: allowed,
                ..PilotConfig::default()
            })),
        )
        .await;
        panel(&p, "Open Details if still closed").await;
        let plans = turns(&llm);
        assert!(shown(&plans[0].1).contains("Details closed"));
        assert_eq!(opener.shown.lock().unwrap().len(), usize::from(allowed));
        let next = shown(&plans[1].1);
        assert_eq!(
            next.contains("Details are already open"),
            !still_closed,
            "{next}"
        );
        assert!(clicks(&p.fake).is_empty());
        if needs_click {
            let (x, y) = moved.center();
            assert_eq!(point_clicks(&p), [(x, y, true)]);
        } else {
            assert!(point_clicks(&p).is_empty());
        }
        assert!(pressed(&p.fake).is_empty());
        assert!(pointer_asks(&p).is_empty());
        if !allowed {
            assert!(foreground_calls(&p).is_empty());
        }
    }
}

fn label_now(p: &P, win: wingsuit_proto::screen::WindowRef, idx: u32) -> String {
    p.fake
        .snapshot_of(win)
        .expect("the board")
        .elements
        .into_iter()
        .find(|e| e.idx == idx)
        .map(|e| e.label)
        .unwrap_or_default()
}

/// LinkedIn Tango: the board listens for the real mouse. A press and a background click land and
/// change nothing. Planned on text alone, the first press is looked at; pressed again after the
/// look, the loop asks once to use the mouse, never takes it unasked, and after the user's yes
/// plays the rest of that goal with it, the screen given back after every click.
#[tokio::test(start_paused = true)]
async fn a_board_that_ignores_background_clicks_is_played_with_the_mouse_after_a_yes() {
    let (probe, _, probe_llm) = page_pilot_on(board(), &[SOLVED]);
    panel(&probe, "play the tango game that's open").await;
    let first = observation(&probe_llm, 0);
    let cells = numbers(&first, "Empty");
    let play = format!(
        r#"{{"note":"Placing suns","actions":[{{"do":"click","n":{}}},{{"do":"click","n":{}}}],"answer":null,"ask":null,"done":false}}"#,
        cells[2], cells[0]
    );

    let page = board();
    let win = page.info.win;
    let (p, _, _) = page_pilot_on(page, &[&play, &play, SOLVED]);
    p.fake.pointer_only(win);
    // The turn after the look sees the window, as in the cloud.
    p.fake.set_capture(win, drawn_board().1);
    for idx in [40, 42] {
        p.fake.on_click(&format!("m:{idx}"), move |s| {
            if let Some(cell) = s.elements.iter_mut().find(|e| e.idx == idx) {
                cell.label = "Sun".into();
            }
        });
    }
    send(
        &p,
        PilotEvent::UserTask {
            text: "play the tango game that's open".into(),
            t_ns: now_ns(),
        },
    )
    .await;
    until(|| !pointer_asks(&p).is_empty()).await;
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert!(
        foreground_calls(&p).is_empty(),
        "the mouse was taken before a yes"
    );
    assert!(
        point_clicks(&p).iter().all(|(_, _, front)| !front),
        "{:?}",
        point_clicks(&p)
    );
    let ask = pointer_asks(&p).pop().unwrap();
    send(
        &p,
        PilotEvent::AllowForeground {
            agent: "A".into(),
            borrow_id: ask.borrow_id.expect("an Allow the user can tap"),
        },
    )
    .await;
    idle(&p).await;

    assert_eq!(label_now(&p, win, 42), "Sun", "{:?}", outcomes(&p));
    assert_eq!(label_now(&p, win, 40), "Sun", "{:?}", outcomes(&p));
    assert_eq!(pointer_asks(&p).len(), 1, "asked once for the whole goal");
    // Each click in front alone: lent, clicked, given back.
    assert_eq!(foreground_calls(&p), [true, false, true, false]);
    let front: Vec<_> = point_clicks(&p).into_iter().filter(|c| c.2).collect();
    // At the cells' centres: (20 + 70·2 + w/2, 150 + h/2) and (20 + w/2, ...).
    assert_eq!(front.len(), 2, "{front:?}");
    assert!(front[0].0 > front[1].0, "{front:?}");
    // The first cell was pressed before the look and again after it; the second went straight
    // to the mouse: no press that might land late.
    assert_eq!(clicks(&p.fake), ["m:42", "m:42"]);
}

/// Live 2026-12-19: today's Tango was solved, and a fresh tab showed the finished board. The
/// quick planner, reading text alone, pressed a cell; the board took neither the press nor a
/// click at its point, and the loop asked for the user's mouse and waited a minute. A press
/// planned without a picture that changes nothing is looked at first: the next turn sees the
/// window, and seeing the board finished, the model stops there.
#[tokio::test(start_paused = true)]
async fn a_press_planned_without_a_picture_is_looked_at_before_the_mouse_is_asked_for() {
    let (probe, _, probe_llm) = page_pilot_on(board(), &[SOLVED]);
    panel(&probe, "play the tango game that's open").await;
    let cells = numbers(&observation(&probe_llm, 0), "Empty");
    let play = format!(
        r#"{{"note":"Placing a sun","actions":[{{"do":"click","n":{}}}],"answer":null,"ask":null,"done":false}}"#,
        cells[1]
    );
    let page = board();
    let win = page.info.win;
    let (p, _, llm) = page_pilot_on(page, &[&play, SOLVED]);
    p.fake.pointer_only(win);
    p.fake.set_capture(win, drawn_board().1);
    panel(&p, "play the tango game that's open").await;
    assert!(pointer_asks(&p).is_empty(), "{:?}", outcomes(&p));
    assert!(foreground_calls(&p).is_empty(), "the mouse was taken");
    // The planner's turns, not the audit of its "done".
    let asked: Vec<_> = llm
        .requests()
        .into_iter()
        .filter(|(_, r)| !r.system.starts_with(wingsuit_pilot::drive::VERIFY_PROMPT))
        .collect();
    assert_eq!(asked.len(), 2, "{:?}", outcomes(&p));
    assert!(!pictured(&asked[0].1), "the press was planned on text");
    assert!(pictured(&asked[1].1), "the next turn sees the window");
    let next = shown(&asked[1].1);
    assert!(next.contains("picture"), "{next}");
}

/// A press planned from a picture of the window that changes nothing, even by a click at its
/// point, asks for the mouse at once: the model already saw the board it pressed.
#[tokio::test(start_paused = true)]
async fn a_press_planned_from_a_picture_asks_for_the_mouse_at_once() {
    let (probe, _, probe_llm) = page_pilot_on(board(), &[SOLVED]);
    panel(&probe, "play the tango game that's open").await;
    let cells = numbers(&observation(&probe_llm, 0), "Empty");
    let look =
        r#"{"note":"Looking","actions":[{"do":"look"}],"answer":null,"ask":null,"done":false}"#;
    let play = format!(
        r#"{{"note":"Placing a sun","actions":[{{"do":"click","n":{}}}],"answer":null,"ask":null,"done":false}}"#,
        cells[1]
    );
    let page = board();
    let win = page.info.win;
    let (p, _, llm) = page_pilot_on(page, &[look, &play, SOLVED]);
    p.fake.pointer_only(win);
    p.fake.set_capture(win, drawn_board().1);
    send(
        &p,
        PilotEvent::UserTask {
            text: "play the tango game that's open".into(),
            t_ns: now_ns(),
        },
    )
    .await;
    until(|| !pointer_asks(&p).is_empty()).await;
    let asked = llm.requests();
    assert_eq!(asked.len(), 2, "asked on the turn that saw the board");
    assert!(pictured(&asked[1].1));
    // The person says no by stopping from the pill.
    send(
        &p,
        PilotEvent::Stop {
            agent: Some("A".into()),
            t_ns: now_ns(),
        },
    )
    .await;
    idle(&p).await;
    assert!(
        foreground_calls(&p).is_empty(),
        "the mouse was taken on a no"
    );
}

/// Live 2026-12-17: an ask to use the mouse nobody answered held one click for 412 s. An ask left
/// unanswered for a minute is a no: it is withdrawn, the mouse is never taken, and the goal goes
/// on without it.
#[tokio::test(start_paused = true)]
async fn an_ask_for_the_mouse_nobody_answers_is_a_no_after_a_minute() {
    let (probe, _, probe_llm) = page_pilot_on(board(), &[SOLVED]);
    panel(&probe, "play the tango game that's open").await;
    let first = observation(&probe_llm, 0);
    let cells = numbers(&first, "Empty");
    let play = format!(
        r#"{{"note":"Placing suns","actions":[{{"do":"click","n":{}}}],"answer":null,"ask":null,"done":false}}"#,
        cells[2]
    );
    let page = board();
    let win = page.info.win;
    let (p, _, _) = page_pilot_on(page, &[&play, &play, SOLVED]);
    p.fake.pointer_only(win);
    // The turn after the look sees the window, as in the cloud.
    p.fake.set_capture(win, drawn_board().1);
    send(
        &p,
        PilotEvent::UserTask {
            text: "play the tango game that's open".into(),
            t_ns: now_ns(),
        },
    )
    .await;
    until(|| !pointer_asks(&p).is_empty()).await;
    let started = tokio::time::Instant::now();
    assert!(
        p.pilot.idle(std::time::Duration::from_secs(600)).await,
        "the goal waited on the ask for good"
    );
    assert!(started.elapsed() < std::time::Duration::from_secs(120));
    assert!(foreground_calls(&p).is_empty(), "the mouse was never taken");
    assert_eq!(pointer_asks(&p).len(), 1);
}

/// A form whose checkboxes the page's read shows no state for (Dia: no value, `selected` false
/// even when ticked). Its press can't show in the text, so no change there says nothing: a
/// click at its centre would untick it, and the user's mouse would be asked for to untick it
/// again. Each box is pressed once, and the next turn checks the picture.
fn order_form() -> WindowSnapshot {
    let mut page = guide_page();
    page.info.title = "httpbin.org/forms/post".into();
    page.info.focused = true;
    page.elements.truncate(2);
    for (i, label) in ["Bacon", "Onion"].into_iter().enumerate() {
        let i = u32::try_from(i).unwrap();
        let mut boxed = el(
            40 + i,
            "AXCheckBox",
            label,
            r(20., 150. + 40. * f64::from(i)),
        );
        boxed.path = "AXWindow/AXWebArea/AXGroup/AXCheckBox".into();
        page.elements.push(boxed);
    }
    page
}

#[tokio::test(start_paused = true)]
async fn a_checkbox_whose_state_the_page_hides_is_pressed_once() {
    let (probe, _, probe_llm) = page_pilot_on(order_form(), &[SOLVED]);
    panel(&probe, "tick bacon and onion").await;
    let first = observation(&probe_llm, 0);
    let (bacon, onion) = (numbers(&first, "Bacon"), numbers(&first, "Onion"));
    assert_eq!((bacon.len(), onion.len()), (1, 1), "{first}");
    let tick = format!(
        r#"{{"note":"Ticking","actions":[{{"do":"click","n":{}}},{{"do":"click","n":{}}}],"answer":null,"ask":null,"done":false}}"#,
        bacon[0], onion[0]
    );
    // The text-only plan goes again with the picture, and that plan runs.
    let (p, _, llm) = page_pilot_on(order_form(), &[&tick, &tick, SOLVED]);
    panel(&p, "tick bacon and onion").await;
    assert_eq!(clicks(&p.fake), ["m:40", "m:41"], "{:?}", outcomes(&p));
    assert!(point_clicks(&p).is_empty(), "{:?}", point_clicks(&p));
    assert!(pointer_asks(&p).is_empty());
    // The next turn hears what to check.
    let next = observation(&llm, 2);
    assert!(next.contains("picture"), "{next}");
}

fn pictured(request: &wingsuit_llm::LlmRequest) -> bool {
    request.messages.iter().any(|m| {
        m.parts
            .iter()
            .any(|part| matches!(part, wingsuit_llm::Part::ImagePng(_)))
    })
}

/// A turn that reads only text can't tell a ticked box from an empty one on a page that hides
/// their state, and a press flips it: its plan to press one is planned again by a turn that sees
/// the window, and only that plan runs. Breaks if the blind plan runs: on httpbin's form in Dia
/// the planner pressed Bacon and Onion on a form that had them ticked, and unticked both
/// (2026-12-18).
#[tokio::test(start_paused = true)]
async fn a_blind_press_of_a_box_whose_state_is_hidden_is_planned_again_seeing() {
    let (probe, _, probe_llm) = page_pilot_on(order_form(), &[SOLVED]);
    panel(&probe, "make sure bacon is ticked").await;
    let bacon = numbers(&observation(&probe_llm, 0), "Bacon");
    assert_eq!(bacon.len(), 1);
    let blind = format!(
        r#"{{"note":"Ticking","actions":[{{"do":"click","n":{}}}],"answer":null,"ask":null,"done":false}}"#,
        bacon[0]
    );
    // The turn that sees finds Bacon ticked already.
    let page = order_form();
    let win = page.info.win;
    let (p, _, llm) = page_pilot_on(page, &[&blind, SOLVED]);
    p.fake.set_capture(win, drawn_board().1);
    panel(&p, "make sure bacon is ticked").await;
    let asked = turns(&llm);
    assert_eq!(asked.len(), 2);
    assert!(!pictured(&asked[0].1), "the quick turn reads text");
    assert!(pictured(&asked[1].1), "the press is planned again seeing");
    let again = shown(&asked[1].1);
    assert!(again.contains("Bacon"), "{again}");
    assert!(clicks(&p.fake).is_empty(), "{:?}", outcomes(&p));
}

/// Choosing an option that is already chosen changes nothing, so a text-only turn's press of a
/// radio button whose state the page hides runs at once: no turn is spent to see it first.
#[tokio::test(start_paused = true)]
async fn a_blind_choice_of_an_option_runs_at_once() {
    let form = || {
        let mut page = order_form();
        for e in page.elements.iter_mut().filter(|e| e.role == "AXCheckBox") {
            e.role = "AXRadioButton".into();
            e.path = "AXWindow/AXWebArea/AXGroup/AXRadioButton".into();
        }
        page
    };
    let (probe, _, probe_llm) = page_pilot_on(form(), &[SOLVED]);
    panel(&probe, "choose bacon").await;
    let bacon = numbers(&observation(&probe_llm, 0), "Bacon");
    assert_eq!(bacon.len(), 1);
    let choose = format!(
        r#"{{"note":"Choosing","actions":[{{"do":"click","n":{}}}],"answer":null,"ask":null,"done":false}}"#,
        bacon[0]
    );
    let (p, _, llm) = page_pilot_on(form(), &[&choose, SOLVED]);
    panel(&p, "choose bacon").await;
    assert_eq!(clicks(&p.fake), ["m:40"], "{:?}", outcomes(&p));
    assert!(!pictured(&llm.requests()[0].1));
}

/// httpbin's pizza form in Dia: its Submit button takes no press in the background (the driver
/// says the press probably did nothing, and the page doesn't change) but takes a click.
/// The press that did nothing goes once by the pointer in the background, and the order
/// goes through. It never stopped at "I can't tell if Submit order went through".
fn submit_form() -> WindowSnapshot {
    let mut page = guide_page();
    page.info.title = "httpbin.org/forms/post".into();
    page.info.focused = true;
    page.elements.truncate(2);
    let mut submit = el(40, "AXButton", "Submit order", r(20., 150.));
    submit.path = "AXWindow/AXWebArea/AXButton".into();
    page.elements.push(submit);
    page
}

/// A pointer click that empties the page fails instead of counting the change as success.
#[tokio::test(start_paused = true)]
async fn losing_the_document_does_not_confirm_a_pointer_click() {
    let (probe, _, llm) = page_pilot_on(submit_form(), &[SOLVED]);
    panel(&probe, "submit the order").await;
    let n = numbers(&observation(&llm, 0), "Submit order")[0];
    let press = format!(
        r#"{{"note":"Submitting","actions":[{{"do":"click","n":{n}}}],"answer":null,"ask":null,"done":false}}"#
    );
    let page = submit_form();
    let win = page.info.win;
    let (p, _, _) = page_pilot_on(page, &[&press, SOLVED]);
    p.fake.pointer_only(win);
    p.fake.points_land(win);
    p.fake.presses_noop(win);
    // The click leaves only the address bar, as a crashed tab does.
    p.fake.on_click("m:40", |s| {
        s.elements.retain(|e| e.idx == 31);
    });
    panel(&p, "submit the order").await;
    assert_eq!(point_clicks(&p).len(), 1);
    assert!(pointer_asks(&p).is_empty());
    let spans = p.sink.spans();
    let click = spans
        .iter()
        .find(|s| s.name == names::DRIVE_ACTION && s.attrs["do"] == "click")
        .unwrap();
    assert_eq!(
        click.attrs["outcome"],
        "failed: the page disappeared. Check the result before trying again"
    );
}

#[tokio::test(start_paused = true)]
async fn a_submit_the_page_ignored_goes_once_more_by_the_pointer() {
    let (probe, _, probe_llm) = page_pilot_on(submit_form(), &[SOLVED]);
    panel(&probe, "submit the order").await;
    let submit = numbers(&observation(&probe_llm, 0), "Submit order");
    assert_eq!(submit.len(), 1);
    let press = format!(
        r#"{{"note":"Submitting","actions":[{{"do":"click","n":{}}}],"answer":null,"ask":null,"done":false}}"#,
        submit[0]
    );
    let page = submit_form();
    let win = page.info.win;
    let (p, _, _) = page_pilot_on(page, &[&press, SOLVED]);
    p.fake.pointer_only(win);
    p.fake.points_land(win);
    p.fake.presses_noop(win);
    p.fake.on_click("m:40", |s| {
        if let Some(button) = s.elements.iter_mut().find(|e| e.idx == 40) {
            button.label = "Order received".into();
        }
    });
    panel(&p, "submit the order").await;
    assert_eq!(
        label_now(&p, win, 40),
        "Order received",
        "{:?}",
        outcomes(&p)
    );
    assert_eq!(clicks(&p.fake), ["m:40"], "pressed once");
    let points = point_clicks(&p);
    assert_eq!(points.len(), 1, "{points:?}");
    assert!(!points[0].2, "in the background");
    assert!(pointer_asks(&p).is_empty());
}

/// The order goes through by the pointer, but the page that says so comes 1.5 s after the click,
/// as a form's POST does: the click is read as landed, not as "I can't tell". Breaks if the
/// click of a commit waits for the page only as long as a toggle's (400 ms): on httpbin's form
/// in Dia the order went through and the run said it couldn't tell (2026-12-18).
#[tokio::test(start_paused = true)]
async fn a_submit_whose_page_comes_late_is_read_as_landed() {
    use std::time::Duration;
    use tokio::time::Instant;
    let (probe, _, probe_llm) = page_pilot_on(submit_form(), &[SOLVED]);
    panel(&probe, "submit the order").await;
    let submit = numbers(&observation(&probe_llm, 0), "Submit order");
    assert_eq!(submit.len(), 1);
    let press = format!(
        r#"{{"note":"Submitting","actions":[{{"do":"click","n":{}}}],"answer":null,"ask":null,"done":false}}"#,
        submit[0]
    );
    let page = submit_form();
    let win = page.info.win;
    let (p, _, _) = page_pilot_on(page, &[&press, SOLVED]);
    p.fake.pointer_only(win);
    p.fake.points_land(win);
    p.fake.presses_noop(win);
    let clicked: Arc<Mutex<Option<Instant>>> = Arc::default();
    let at = clicked.clone();
    p.fake.on_click("m:40", move |_| {
        at.lock().unwrap().get_or_insert_with(Instant::now);
    });
    let at = clicked.clone();
    p.fake.on_read(win, move |s| {
        let landed = at
            .lock()
            .unwrap()
            .is_some_and(|t| t.elapsed() >= Duration::from_millis(1500));
        if landed && let Some(button) = s.elements.iter_mut().find(|e| e.idx == 40) {
            button.label = "Order received".into();
        }
    });
    panel(&p, "submit the order").await;
    let done = outcomes(&p);
    assert!(
        matches!(done.last(), Some(StepOutcome::Answered { .. })),
        "{done:?}"
    );
    assert_eq!(label_now(&p, win, 40), "Order received");
    assert_eq!(clicks(&p.fake), ["m:40"], "pressed once");
    assert_eq!(point_clicks(&p).len(), 1, "clicked once");
}

/// httpbin's form with its E-mail field already focused, as after typing into it.
fn focused_email_form() -> WindowSnapshot {
    let mut page = guide_page();
    page.info.title = "httpbin.org/forms/post".into();
    page.info.focused = true;
    page.elements.truncate(2);
    let mut field = el(40, "AXTextField", "E-mail address:", r(20., 150.));
    field.path = "AXWindow/AXWebArea/AXTextField".into();
    field.value = Some("jane@example.com".into());
    field.focused = true;
    page.elements.push(field);
    page
}

/// A click into the field that has the focus changes nothing a read shows, but its check
/// passes: it is done, with no click at the point and no ask for the user's mouse. Breaks if a
/// press whose check passed still goes down the pointer ladder: on httpbin's form in Dia a click
/// into the focused E-mail field asked for the mouse, and the run waited out its 7 minutes
/// (2026-12-18).
#[tokio::test(start_paused = true)]
async fn a_click_into_the_focused_field_is_done_without_the_mouse() {
    let (probe, _, probe_llm) = page_pilot_on(focused_email_form(), &[SOLVED]);
    panel(&probe, "click the email field").await;
    let email = numbers(&observation(&probe_llm, 0), "E-mail address:");
    assert_eq!(email.len(), 1);
    let click = format!(
        r#"{{"note":"Into the field","actions":[{{"do":"click","n":{}}}],"answer":null,"ask":null,"done":false}}"#,
        email[0]
    );
    let (p, _, _) = page_pilot_on(focused_email_form(), &[&click, SOLVED]);
    panel(&p, "click the email field").await;
    assert_eq!(clicks(&p.fake), ["m:40"], "{:?}", outcomes(&p));
    assert!(point_clicks(&p).is_empty(), "{:?}", point_clicks(&p));
    assert!(pointer_asks(&p).is_empty());
}

/// A press the driver reports as delivered but unverified (`Unverifiable`) may have landed: a
/// risky one is never sent again by the pointer.
#[tokio::test(start_paused = true)]
async fn a_submit_that_may_have_landed_is_never_sent_again() {
    let (probe, _, probe_llm) = page_pilot_on(submit_form(), &[SOLVED]);
    panel(&probe, "submit the order").await;
    let submit = numbers(&observation(&probe_llm, 0), "Submit order");
    let press = format!(
        r#"{{"note":"Submitting","actions":[{{"do":"click","n":{}}}],"answer":null,"ask":null,"done":false}}"#,
        submit[0]
    );
    let page = submit_form();
    let win = page.info.win;
    let (p, _, _) = page_pilot_on(page, &[&press, SOLVED]);
    p.fake.pointer_only(win);
    p.fake.points_land(win);
    panel(&p, "submit the order").await;
    assert_eq!(clicks(&p.fake), ["m:40"]);
    assert!(point_clicks(&p).is_empty(), "{:?}", point_clicks(&p));
}

/// Breaks if a background click that errors ends the goal: in Dia the driver once refused it
/// outright, and the loop stopped before it could ask for the mouse. The error is traced, and
/// the ask still comes.
#[tokio::test(start_paused = true)]
async fn a_background_click_that_errors_still_leads_to_the_mouse_ask() {
    let (probe, _, probe_llm) = page_pilot_on(board(), &[SOLVED]);
    panel(&probe, "play the tango game that's open").await;
    let cells = numbers(&observation(&probe_llm, 0), "Empty");
    let play = format!(
        r#"{{"note":"Placing a sun","actions":[{{"do":"click","n":{}}}],"answer":null,"ask":null,"done":false}}"#,
        cells[1]
    );
    let page = board();
    let win = page.info.win;
    let (p, _, _) = page_pilot_on(page, &[&play, &play, SOLVED]);
    p.fake.pointer_only(win);
    // The turn after the look sees the window, as in the cloud.
    p.fake.set_capture(win, drawn_board().1);
    p.fake.on_click("m:41", |s| {
        if let Some(cell) = s.elements.iter_mut().find(|e| e.idx == 41) {
            cell.label = "Sun".into();
        }
    });
    p.fake.fail_on(
        "click_point",
        wingsuit_hands::DriverError::Protocol("tool_invocation_failed: boom".into()),
    );
    send(
        &p,
        PilotEvent::UserTask {
            text: "play the tango game that's open".into(),
            t_ns: now_ns(),
        },
    )
    .await;
    until(|| !pointer_asks(&p).is_empty()).await;
    let ask = pointer_asks(&p).pop().unwrap();
    send(
        &p,
        PilotEvent::AllowForeground {
            agent: "A".into(),
            borrow_id: ask.borrow_id.unwrap(),
        },
    )
    .await;
    idle(&p).await;
    assert_eq!(label_now(&p, win, 41), "Sun", "{:?}", outcomes(&p));
    let traced: Vec<_> = p
        .sink
        .spans()
        .into_iter()
        .filter(|s| s.name == names::DRIVE_POINTER)
        .map(|s| s.attrs)
        .collect();
    assert!(
        traced[0]["error"]
            .as_str()
            .is_some_and(|e| e.contains("boom")),
        "{traced:?}"
    );
}

/// Breaks if a page's own clock counts as a click landing. Tango's timer ticks every second, so
/// a press that changed nothing looked like a change, and the loop never asked for the mouse.
#[tokio::test(start_paused = true)]
async fn a_ticking_clock_is_not_a_click_that_landed() {
    let mut page = board();
    let mut clock = el(39, "AXStaticText", "0:01", r(300., 100.));
    clock.value = Some("0:01".into());
    clock.path = "AXWindow/AXWebArea/AXStaticText".into();
    page.elements.insert(2, clock);
    let (probe, _, probe_llm) = page_pilot_on(page.clone(), &[SOLVED]);
    panel(&probe, "play the tango game that's open").await;
    let cells = numbers(&observation(&probe_llm, 0), "Empty");
    let play = format!(
        r#"{{"note":"Placing a sun","actions":[{{"do":"click","n":{}}}],"answer":null,"ask":null,"done":false}}"#,
        cells[1]
    );
    let win = page.info.win;
    let (p, _, _) = page_pilot_on(page, &[&play, &play, SOLVED]);
    p.fake.pointer_only(win);
    // The turn after the look sees the window, as in the cloud.
    p.fake.set_capture(win, drawn_board().1);
    p.fake.on_read(win, |s| {
        if let Some(clock) = s.elements.iter_mut().find(|e| e.idx == 39) {
            let next = format!("0:{:02}", clock.label[2..].parse::<u32>().unwrap_or(0) + 1);
            clock.label.clone_from(&next);
            clock.value = Some(next);
        }
    });
    p.fake.on_click("m:41", |s| {
        if let Some(cell) = s.elements.iter_mut().find(|e| e.idx == 41) {
            cell.label = "Sun".into();
        }
    });
    send(
        &p,
        PilotEvent::UserTask {
            text: "play the tango game that's open".into(),
            t_ns: now_ns(),
        },
    )
    .await;
    until(|| !pointer_asks(&p).is_empty()).await;
    let ask = pointer_asks(&p).pop().unwrap();
    send(
        &p,
        PilotEvent::AllowForeground {
            agent: "A".into(),
            borrow_id: ask.borrow_id.unwrap(),
        },
    )
    .await;
    idle(&p).await;
    assert_eq!(label_now(&p, win, 41), "Sun", "{:?}", outcomes(&p));
}

/// Tango cycles a cell: one click is a sun, a second a moon. Tango in Dia ignores the press
/// and takes a point click at the cell. Breaks if the loop presses first on every click (slow,
/// and a late press could double a move), or if a second click on a cell this batch just changed
/// is lost because its label moved on ("Empty" is now "Sun").
#[tokio::test(start_paused = true)]
async fn once_a_point_click_lands_the_batch_plays_by_point_and_a_cell_can_be_clicked_twice() {
    let (probe, _, probe_llm) = page_pilot_on(board(), &[SOLVED]);
    panel(&probe, "play the tango game that's open").await;
    let cells = numbers(&observation(&probe_llm, 0), "Empty");
    let play = format!(
        r#"{{"note":"A moon, then a sun","actions":[{{"do":"click","n":{a}}},{{"do":"click","n":{a}}},{{"do":"click","n":{b}}}],"answer":null,"ask":null,"done":false}}"#,
        a = cells[1],
        b = cells[2]
    );
    let page = board();
    let win = page.info.win;
    let (p, _, _) = page_pilot_on(page, &[&play, SOLVED]);
    p.fake.pointer_only(win);
    p.fake.points_land(win);
    for idx in [41, 42] {
        p.fake.on_click(&format!("m:{idx}"), move |s| {
            if let Some(cell) = s.elements.iter_mut().find(|e| e.idx == idx) {
                cell.label = if cell.label == "Empty" { "Sun" } else { "Moon" }.into();
            }
        });
    }
    panel(&p, "play the tango game that's open").await;
    assert_eq!(label_now(&p, win, 41), "Moon", "{:?}", outcomes(&p));
    assert_eq!(label_now(&p, win, 42), "Sun", "{:?}", outcomes(&p));
    assert!(pointer_asks(&p).is_empty(), "the mouse was never needed");
    assert!(foreground_calls(&p).is_empty());
    // Pressed once, to learn the page ignores presses; by point after that.
    assert_eq!(clicks(&p.fake), ["m:41"]);
    assert_eq!(point_clicks(&p).len(), 3, "{:?}", point_clicks(&p));
}

/// Real work landed, then one step failed, then "done" on a board that shows the goal reached.
/// The failed step casts doubt once: the next turn is told it failed and looks again, and a
/// second "done" stands. Breaks if a failed step vetoes "done" for good: a solved 6x6 Binairo
/// in Dia ("Congratulations! You have solved the puzzle") then ended "I couldn't verify the last
/// step" (2026-12-18).
#[tokio::test(start_paused = true)]
async fn a_failed_step_after_real_work_is_doubted_once_not_a_veto() {
    let (probe, _, probe_llm) = page_pilot_on(board(), &[SOLVED]);
    panel(&probe, "play the tango game that's open").await;
    let cells = numbers(&observation(&probe_llm, 0), "Empty");
    // A sun that lands, then a number that names nothing: that click fails.
    let play = format!(
        r#"{{"note":"A sun","actions":[{{"do":"click","n":{a}}},{{"do":"click","n":9999}}],"answer":null,"ask":null,"done":false}}"#,
        a = cells[0],
    );
    let page = board();
    let win = page.info.win;
    let (p, _, llm) = page_pilot_on(page, &[&play, SOLVED, SOLVED]);
    p.fake.on_click("m:40", |s| {
        if let Some(cell) = s.elements.iter_mut().find(|e| e.idx == 40) {
            cell.label = "Sun".into();
        }
    });
    panel(&p, "play the tango game that's open").await;
    assert_eq!(label_now(&p, win, 40), "Sun", "{:?}", outcomes(&p));
    assert!(
        matches!(outcomes(&p).as_slice(), [StepOutcome::Answered { text }] if text == "Solved in one guess"),
        "{:?}",
        outcomes(&p)
    );
    let asked = turns(&llm);
    assert_eq!(asked.len(), 3, "one more look, then done stands");
    let doubt = format!("{:?}", asked[2].1.messages);
    assert!(doubt.contains("failed"), "{doubt}");
    assert_eq!(clicks(&p.fake), ["m:40"], "nothing is repeated on its own");
}

/// A click that failed, then a point click that landed: the point click is a real result, so
/// it settles the failure, and "done" stands. Breaks if point clicks leave no receipt: the
/// solved board then ends "I couldn't verify the last step" (Tango in Dia, 2026-12-18).
#[tokio::test(start_paused = true)]
async fn a_point_click_that_lands_settles_an_earlier_failed_click() {
    let (probe, _, probe_llm) = page_pilot_on(board(), &[SOLVED]);
    panel(&probe, "play the tango game that's open").await;
    let cells = numbers(&observation(&probe_llm, 0), "Empty");
    // A sun by point, then a number that names nothing: that click fails.
    let first = format!(
        r#"{{"note":"A sun","actions":[{{"do":"click","n":{a}}},{{"do":"click","n":9999}}],"answer":null,"ask":null,"done":false}}"#,
        a = cells[1],
    );
    // Another cell, by point.
    let second = format!(
        r#"{{"note":"Another sun","actions":[{{"do":"click","n":{b}}}],"answer":null,"ask":null,"done":false}}"#,
        b = cells[2],
    );
    let page = board();
    let win = page.info.win;
    let (p, _, _) = page_pilot_on(page, &[&first, &second, SOLVED]);
    p.fake.pointer_only(win);
    p.fake.points_land(win);
    for idx in [41, 42] {
        p.fake.on_click(&format!("m:{idx}"), move |s| {
            if let Some(cell) = s.elements.iter_mut().find(|e| e.idx == idx) {
                cell.label = "Sun".into();
            }
        });
    }
    panel(&p, "play the tango game that's open").await;
    assert_eq!(label_now(&p, win, 42), "Sun", "{:?}", outcomes(&p));
    assert!(
        matches!(outcomes(&p).as_slice(), [StepOutcome::Answered { text }] if text == "Solved in one guess"),
        "{:?}",
        outcomes(&p)
    );
}

// ---------------------------------------------------------------- the person's mouse

const VERDICT: &str = r#"{"verdict":"achieved","reason":"done"}"#;

/// Live 2026-12-19, Reddit in Dia: an Upvote the page's read shows no state for was pressed, the
/// picture showed it still off, and it was pressed again and again in the background until the
/// run stopped as a loop. Pressed again after the picture, a box like that goes by the person's
/// mouse, on their yes: never a second background press.
#[tokio::test(start_paused = true)]
async fn a_box_pressed_again_after_its_picture_goes_by_the_persons_mouse() {
    let (probe, _, probe_llm) = page_pilot_on(order_form(), &[SOLVED]);
    panel(&probe, "tick bacon").await;
    let bacon = numbers(&observation(&probe_llm, 0), "Bacon");
    assert_eq!(bacon.len(), 1);
    let tick = format!(
        r#"{{"note":"Ticking","actions":[{{"do":"click","n":{}}}],"answer":null,"ask":null,"done":false}}"#,
        bacon[0]
    );
    let page = order_form();
    let win = page.info.win;
    // Planned blind, planned again seeing, pressed; pressed again after the picture.
    let (p, _, _) = page_pilot_on(page, &[&tick, &tick, &tick, SOLVED, VERDICT]);
    p.fake.pointer_only(win);
    p.fake.set_capture(win, drawn_board().1);
    send(
        &p,
        PilotEvent::UserTask {
            text: "tick bacon".into(),
            t_ns: now_ns(),
        },
    )
    .await;
    until(|| !pointer_asks(&p).is_empty()).await;
    assert!(
        foreground_calls(&p).is_empty(),
        "the mouse was taken before a yes"
    );
    let ask = pointer_asks(&p).pop().unwrap();
    send(
        &p,
        PilotEvent::AllowForeground {
            agent: "A".into(),
            borrow_id: ask.borrow_id.expect("an Allow the user can tap"),
        },
    )
    .await;
    idle(&p).await;
    // One press in the background; the second time, the person's mouse at the box's centre.
    assert_eq!(clicks(&p.fake), ["m:40"], "{:?}", outcomes(&p));
    let front: Vec<_> = point_clicks(&p).into_iter().filter(|c| c.2).collect();
    assert_eq!(front, [(60., 162., true)], "{:?}", point_clicks(&p));
    assert_eq!(pointer_asks(&p).len(), 1);
}

/// One yes lends the mouse for that window beyond the goal it was asked for: the next request's
/// click there goes with it, unasked. A Stop takes it back.
#[tokio::test(start_paused = true)]
async fn the_mouse_lent_for_a_window_serves_the_next_request_until_a_stop() {
    let (probe, _, probe_llm) = page_pilot_on(board(), &[SOLVED]);
    panel(&probe, "play the tango game that's open").await;
    let cells = numbers(&observation(&probe_llm, 0), "Empty");
    let look =
        r#"{"note":"Looking","actions":[{"do":"look"}],"answer":null,"ask":null,"done":false}"#;
    let by_mouse = format!(
        r#"{{"note":"Placing a sun","actions":[{{"do":"click","n":{},"how":"mouse"}}],"answer":null,"ask":null,"done":false}}"#,
        cells[0]
    );
    let plain = |i: usize| {
        format!(
            r#"{{"note":"Placing a sun","actions":[{{"do":"click","n":{}}}],"answer":null,"ask":null,"done":false}}"#,
            cells[i]
        )
    };
    let (second, third) = (plain(1), plain(2));
    let page = board();
    let win = page.info.win;
    let (p, _, _) = page_pilot_on(
        page,
        &[
            look, &by_mouse, SOLVED, VERDICT, &second, SOLVED, VERDICT, &third, SOLVED, VERDICT,
        ],
    );
    p.fake.pointer_only(win);
    p.fake.set_capture(win, drawn_board().1);
    for idx in [40, 41, 42] {
        p.fake.on_click(&format!("m:{idx}"), move |s| {
            if let Some(cell) = s.elements.iter_mut().find(|e| e.idx == idx) {
                cell.label = "Sun".into();
            }
        });
    }
    let ask_and_allow = async {
        until(|| !pointer_asks(&p).is_empty()).await;
        let ask = pointer_asks(&p).pop().unwrap();
        send(
            &p,
            PilotEvent::AllowForeground {
                agent: "A".into(),
                borrow_id: ask.borrow_id.expect("an Allow the user can tap"),
            },
        )
        .await;
    };
    send(
        &p,
        PilotEvent::UserTask {
            text: "place a sun in the first cell".into(),
            t_ns: now_ns(),
        },
    )
    .await;
    ask_and_allow.await;
    idle(&p).await;
    assert_eq!(label_now(&p, win, 40), "Sun", "{:?}", outcomes(&p));

    // The next request: no ask, the click goes with the mouse.
    panel(&p, "place a sun in the second cell").await;
    assert_eq!(label_now(&p, win, 41), "Sun", "{:?}", outcomes(&p));
    assert_eq!(pointer_asks(&p).len(), 1, "asked again");
    assert!(clicks(&p.fake).is_empty(), "{:?}", clicks(&p.fake));

    // After a Stop the mouse is the person's again: a plain click is a press.
    send(
        &p,
        PilotEvent::Stop {
            agent: None,
            t_ns: now_ns(),
        },
    )
    .await;
    idle(&p).await;
    let fronts = point_clicks(&p).iter().filter(|c| c.2).count();
    panel(&p, "place a sun in the third cell").await;
    assert_eq!(clicks(&p.fake), ["m:42"], "{:?}", outcomes(&p));
    assert_eq!(
        point_clicks(&p).iter().filter(|c| c.2).count(),
        fronts,
        "the mouse was used after the Stop"
    );
}

#[path = "keyboard.rs"]
mod keyboard;
