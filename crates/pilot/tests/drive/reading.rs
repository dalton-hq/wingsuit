//! Reading what a window holds beyond what it shows: a long article, a long document. The
//! agent gets the page's own words, finds a place in them, and its lists follow a scroll.

use super::pages::{on_page, run};
use super::*;

const ARTICLE: &str = "https://encyclopedia.example/wiki/Puffin";

/// The page `ARTICLE` as Chromium tells it with its window showing lines `from` to `from + 20`
/// of 300: what is above or below them sits on the window's edge, a point high.
fn article(from: usize) -> WindowSnapshot {
    let mut page = browser_page(ARTICLE);
    page.info.win = SAFARI;
    page.info.title = "Puffin".into();
    page.elements.truncate(2);
    page.elements[1].value = Some(ARTICLE.into());
    let window = page.info.frame;
    page.elements[1].frame = Rect {
        x: window.x,
        y: window.y + 60.,
        w: window.w,
        h: window.h - 60.,
    };
    for i in 0..300 {
        let mut line = el(
            2 + i as u32,
            "AXStaticText",
            &format!("line {i} of it"),
            r(20., 0.),
        );
        line.path = "AXWindow/AXWebArea/AXStaticText".into();
        (line.frame.y, line.frame.h) = if i < from {
            (window.y + 60., 1.)
        } else if i < from + 20 {
            (window.y + 70. + 20. * (i - from) as f64, 18.)
        } else {
            (window.y + window.h - 1., 1.)
        };
        page.elements.push(line);
    }
    page
}

/// The whole article: what its 300 lines say, with one fact far down.
fn words() -> String {
    let mut lines: Vec<String> = (0..300).map(|i| format!("line {i} of it")).collect();
    lines[250] = "Behaviour. They mate for life. A puffin in the wild can live 20 years or more, \
                  and the oldest known one reached 41."
        .into();
    lines.join("\n")
}

fn reads(llm: &Arc<ScriptLlm>) -> Harness {
    let page = article(0);
    let h = on_page(llm, &page);
    h.s.fake.set_page_text(SAFARI, ARTICLE, &words());
    h
}

/// What is between `<tag>` and `</tag>`.
fn block<'a>(seen: &'a str, tag: &str) -> &'a str {
    let rest = seen.split_once(&format!("<{tag}>\n"));
    rest.and_then(|(_, rest)| rest.split_once(&format!("</{tag}>")))
        .map_or("", |(inside, _)| inside)
}

/// Live 2026-12-20: "tell me how long puffins live", on a long article, took eleven turns and
/// 53 seconds and ended without the answer: the agent was shown the top of the page on every
/// turn, whatever it did to get further down.
#[tokio::test(start_paused = true)]
async fn a_long_page_gives_all_its_words_the_first_time_it_is_seen() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen: &str| {
            assert!(block(seen, "page_text").contains("the oldest known one reached 41"));
            let wait = act(json!({"do": "wait"}));
            turn("Waiting", vec![wait], false).to_string()
        }),
        // All of it again on every turn would only cost time: `find` reads it from here on.
        Box::new(|seen: &str| {
            let again = block(seen, "page_text");
            assert!(!again.contains("line 200 of it"), "{again}");
            assert!(again.contains("find"), "{again}");
            answer_turn("About 20 years.").to_string()
        }),
    ]);
    let h = reads(&llm);
    let end = run(&h, &article(0), "how long do puffins live?").await;
    assert!(matches!(end, DriveEnd::Done { .. }), "{end:?}");
    assert_eq!(llm.requests().len(), 2);
}

/// A page whose words are all in the list needs no second copy of them.
#[tokio::test(start_paused = true)]
async fn a_page_shown_in_full_is_not_shown_twice() {
    let llm = ScriptLlm::new(vec![says(answer_turn("Read it."))]);
    let mut page = article(0);
    page.elements.truncate(30);
    let h = on_page(&llm, &page);
    h.s.fake.set_page_text(SAFARI, ARTICLE, "line 1 of it");
    run(&h, &page, "what does it say?").await;
    assert!(!llm.seen(0).contains("<page_text>"), "{}", llm.seen(0));
}

/// A page that loads new words at the same address is a new page to read.
#[tokio::test(start_paused = true)]
async fn a_page_that_changed_under_the_same_address_is_read_again() {
    let fake = Arc::new(std::sync::OnceLock::<Arc<FakeDriver>>::new());
    let browser = fake.clone();
    let llm = ScriptLlm::new(vec![
        Box::new(move |_: &str| {
            let gulls: Vec<String> = (0..300)
                .map(|i| format!("gulls nest on roofs {i}"))
                .collect();
            let browser = browser.get().unwrap();
            browser.set_page_text(SAFARI, ARTICLE, &gulls.join("\n"));
            let mut page = article(0);
            for (line, gull) in page.elements[2..].iter_mut().zip(&gulls) {
                line.label.clone_from(gull);
            }
            browser.add_window(page);
            turn("Waiting", vec![act(json!({"do": "wait"}))], false).to_string()
        }),
        Box::new(|seen: &str| {
            assert!(block(seen, "page_text").contains("gulls nest on roofs"));
            answer_turn("On roofs.").to_string()
        }),
    ]);
    let h = reads(&llm);
    let _ = fake.set(h.s.fake.clone());
    run(&h, &article(0), "where do they nest?").await;
    assert_eq!(llm.requests().len(), 2);
}

#[tokio::test(start_paused = true)]
async fn find_shows_the_places_that_have_the_words() {
    let llm = ScriptLlm::new(vec![
        says(turn(
            "Looking it up",
            vec![act(json!({"do": "find", "text": "lifespan, Live, oldest"}))],
            false,
        )),
        Box::new(|seen: &str| {
            let found = block(seen, "found");
            assert!(found.contains("can live 20 years or more"), "{seen}");
            assert!(!found.contains("line 10 of it"), "{found}");
            answer_turn("About 20 years.").to_string()
        }),
    ]);
    let h = reads(&llm);
    run(&h, &article(0), "how long do puffins live?").await;
    assert_eq!(llm.requests().len(), 2);
    // Nothing is pressed or moved to find them.
    let moved = |c: &DriverCall| {
        matches!(
            c,
            DriverCall::Scroll { .. } | DriverCall::PressKeys { .. } | DriverCall::Click { .. }
        )
    };
    assert!(!h.s.fake.calls().iter().any(moved));
}

#[tokio::test(start_paused = true)]
async fn words_found_nowhere_are_said_to_be_nowhere() {
    let llm = ScriptLlm::new(vec![
        says(turn(
            "Looking it up",
            vec![act(json!({"do": "find", "text": "penguin"}))],
            false,
        )),
        says(answer_turn("It says nothing about penguins.")),
    ]);
    let h = reads(&llm);
    run(&h, &article(0), "what does it say about penguins?").await;
    let seen = llm.seen(1);
    assert!(seen.contains("nowhere in it"), "{seen}");
    assert!(!seen.contains("<found>"), "{seen}");
}

/// The words of a question rather than words to look for: the places that have most of them.
#[tokio::test(start_paused = true)]
async fn a_whole_question_finds_the_places_that_have_most_of_its_words() {
    let llm = ScriptLlm::new(vec![
        says(turn(
            "Looking it up",
            vec![act(
                json!({"do": "find", "text": "how many years do puffins live in the wild"}),
            )],
            false,
        )),
        Box::new(|seen: &str| {
            assert!(block(seen, "found").contains("can live 20 years"), "{seen}");
            answer_turn("About 20 years.").to_string()
        }),
    ]);
    run(&reads(&llm), &article(0), "how long do puffins live?").await;
    assert_eq!(llm.requests().len(), 2);
}

/// In an app's window, the words are its own: a document longer than what a turn shows of it.
#[tokio::test(start_paused = true)]
async fn find_reads_all_of_a_long_document() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen: &str| {
            assert!(!seen.contains("The code for the gate is blue"), "{seen}");
            let find = act(json!({"do": "find", "text": "gate"}));
            turn("Looking it up", vec![find], false).to_string()
        }),
        Box::new(|seen: &str| {
            assert!(block(seen, "found").contains("The code for the gate is blue"));
            answer_turn("Blue.").to_string()
        }),
    ]);
    let h = cloud_harness(llm.clone());
    let mut snap = notes();
    let mut lines: Vec<String> = (0..900).map(|i| format!("entry {i}")).collect();
    lines[600] = "The code for the gate is blue.".into();
    snap.elements[1].value = Some(lines.join("\n"));
    h.s.fake.add_window(snap);
    let goal = goal("what's the code for the gate in my note?");
    drive(&h.s.ctx, &notes_win(), &goal, h.host.as_ref()).await;
    assert_eq!(llm.requests().len(), 2);
}

/// After a scroll the lines are those the window shows now, and the step says the view moved:
/// told "nothing visibly changed", the agent took it for a page that can't be scrolled.
#[tokio::test(start_paused = true)]
async fn the_lines_follow_the_page_as_it_scrolls() {
    for step in [
        json!({"do": "scroll_down"}),
        json!({"do": "key", "keys": "pagedown"}),
    ] {
        let llm = ScriptLlm::new(vec![
            Box::new(move |seen: &str| {
                assert!(block(seen, "text").contains("line 3 of it"), "{seen}");
                turn("Going down", vec![act(step.clone())], false).to_string()
            }),
            Box::new(|seen: &str| {
                let text = block(seen, "text");
                assert!(text.contains("line 205 of it"), "{text}");
                assert!(!seen.contains("nothing visibly changed"), "{seen}");
                assert!(seen.contains("the view moved"), "{seen}");
                answer_turn("Read it.").to_string()
            }),
        ]);
        let h = reads(&llm);
        h.s.fake.on_scroll(SAFARI, |snap, _| *snap = article(200));
        h.s.fake
            .on_keys(SAFARI, "pagedown", |snap| *snap = article(200));
        run(&h, &article(0), "what does the end of it say?").await;
        assert_eq!(llm.requests().len(), 2);
    }
}

/// Paging down a page that moves every time is getting somewhere, though its words stay the
/// same; paging one that doesn't move is not.
#[tokio::test(start_paused = true)]
async fn paging_through_a_page_is_not_going_in_circles() {
    let page_down = || {
        says(turn(
            "Going down",
            vec![act(json!({"do": "key", "keys": "pagedown"}))],
            false,
        ))
    };
    let mut turns: Vec<Turn> = (0..6).map(|_| page_down()).collect();
    turns.push(says(answer_turn("Read it.")));
    let llm = ScriptLlm::new(turns);
    let h = reads(&llm);
    let at = std::sync::atomic::AtomicUsize::new(0);
    h.s.fake.on_keys(SAFARI, "pagedown", move |snap| {
        let from = at.fetch_add(20, std::sync::atomic::Ordering::SeqCst) + 20;
        *snap = article(from);
    });
    let end = run(&h, &article(0), "read it to the end").await;
    assert!(matches!(end, DriveEnd::Done { .. }), "{end:?}");
}

/// A message's paragraph is read to its end when the window has room for it.
#[tokio::test(start_paused = true)]
async fn a_long_paragraph_is_read_to_its_end() {
    let llm = ScriptLlm::new(vec![says(answer_turn("At nine."))]);
    let h = cloud_harness(llm.clone());
    let mut snap = notes();
    let words = "We moved things around a little after the last call and ".repeat(6);
    let said = el(
        2,
        "AXStaticText",
        &format!("{words}so the meeting is at nine."),
        r(200., 520.),
    );
    snap.elements.push(said);
    h.s.fake.add_window(snap);
    let goal = goal("when is the meeting?");
    drive(&h.s.ctx, &notes_win(), &goal, h.host.as_ref()).await;
    assert!(
        llm.seen(0).contains("so the meeting is at nine."),
        "{}",
        llm.seen(0)
    );
}

/// A browser doesn't report a page's scrolling on a desktop that isn't showing. The agent is
/// told so and what reads the page there, rather than scrolling blind.
#[tokio::test(start_paused = true)]
async fn a_long_page_on_another_desktop_is_read_and_never_scrolled_or_typed_into() {
    for blind in [
        json!({"do": "scroll_down"}),
        json!({"do": "key", "keys": "pagedown"}),
        json!({"do": "type", "text": "puffin"}),
    ] {
        let llm = ScriptLlm::new(vec![
            Box::new(move |_: &str| turn("Going on", vec![act(blind.clone())], false).to_string()),
            says(turn(
                "Looking it up",
                vec![act(json!({"do": "find", "text": "oldest"}))],
                false,
            )),
            Box::new(|seen: &str| {
                assert!(block(seen, "found").contains("reached 41"), "{seen}");
                answer_turn("41 years.").to_string()
            }),
        ]);
        let h = reads(&llm);
        h.s.fake.set_other_desktop("Safari");
        let mut start = article(0);
        start.info.on_screen = false;
        start.info.other_desktop = true;
        run(&h, &start, "how old was the oldest puffin?").await;
        let seen = llm.seen(1);
        assert!(seen.contains(copy::PAGE_ON_ANOTHER_DESKTOP), "{seen}");
        let acted = |c: &DriverCall| {
            matches!(
                c,
                DriverCall::Scroll { .. }
                    | DriverCall::PressKeys { .. }
                    | DriverCall::TypeText { .. }
                    | DriverCall::TypeSlowly { .. }
            )
        };
        assert!(!h.s.fake.calls().iter().any(acted));
    }
}

/// A bakery's orders in a table: what each row's cells say, the last with a button to press.
/// A row in `away` is scrolled off, so Chromium puts all of it on the window's edge.
fn orders(rows: &[[&str; 3]], away: &[usize]) -> WindowSnapshot {
    let mut page = browser_page(ARTICLE);
    page.info.win = SAFARI;
    page.elements.truncate(2);
    let window = page.info.frame;
    let mut add = |role: &str, label: &str, path: &str, x: f64, row: usize| {
        let idx = page.elements.len() as u32;
        let mut e = el(idx, role, label, r(x, window.y + 80. + 30. * row as f64));
        if away.contains(&row) {
            (e.frame.y, e.frame.h) = (window.y + window.h - 1., 1.);
        }
        e.path = format!("AXWindow/AXWebArea/AXTable{path}");
        page.elements.push(e);
    };
    add("AXTable", "", "", 20., 0);
    for (i, row) in rows.iter().enumerate() {
        add("AXRow", "", "/AXRow", 20., i);
        for (c, word) in row.iter().enumerate() {
            let x = 20. + 90. * c as f64;
            add("AXCell", word, "/AXRow/AXCell", x, i);
            if !word.is_empty() {
                add("AXStaticText", word, "/AXRow/AXCell/AXStaticText", x, i);
            }
        }
        add("AXCell", "", "/AXRow/AXCell", 290., i);
        add("AXButton", "Delete", "/AXRow/AXCell/AXButton", 290., i);
    }
    page
}

/// Live 2026-12-20: "how many rye loaves are ordered in total?" The second row for rye loaves
/// had lost its words, because the first one had already said them.
#[tokio::test(start_paused = true)]
async fn a_table_is_read_row_by_row_with_every_cell_in_its_place() {
    let llm = ScriptLlm::new(vec![says(answer_turn("Four."))]);
    let page = orders(
        &[
            ["Ada Moss", "Rye loaf", "3"],
            ["Cleo Park", "", "24"],
            ["Dan Wills", "Rye loaf", "1"],
            ["Eve Lund", "Rye loaf", "1"],
        ],
        &[2, 3],
    );
    let h = on_page(&llm, &page);
    run(&h, &page, "how many rye loaves?").await;
    let seen = llm.seen(0);
    let button = |row: usize| {
        let nth = seen.lines().filter(|l| l.ends_with("button \"Delete\""));
        nth.map(|l| l.split('.').next().unwrap())
            .nth(row)
            .unwrap()
            .to_owned()
    };
    let text = block(&seen, "text");
    for line in [
        format!("Ada Moss | Rye loaf | 3 | [{}]", button(0)),
        format!("Cleo Park | | 24 | [{}]", button(1)),
        "Dan Wills | Rye loaf | 1".to_owned(),
        "Eve Lund | Rye loaf | 1".to_owned(),
    ] {
        assert!(text.contains(&line), "{line}\n{seen}");
    }
    // The cells' own words are nowhere a second time.
    assert_eq!(text.matches("Ada Moss").count(), 1, "{text}");
}

/// Words that stand in two places are two things to read; a copy in the same place is one.
#[tokio::test(start_paused = true)]
async fn the_same_words_in_two_places_are_read_twice() {
    let llm = ScriptLlm::new(vec![says(answer_turn("Two."))]);
    let mut page = browser_page(ARTICLE);
    page.info.win = SAFARI;
    page.elements.truncate(2);
    for (i, (role, y)) in [
        ("AXHeading", 100.),
        ("AXStaticText", 100.),
        ("AXStaticText", 200.),
    ]
    .into_iter()
    .enumerate()
    {
        let mut e = el(2 + i as u32, role, "Payment due", r(20., y));
        e.path = format!("AXWindow/AXWebArea/{role}");
        page.elements.push(e);
    }
    let h = on_page(&llm, &page);
    run(&h, &page, "how many payments are due?").await;
    let seen = llm.seen(0);
    let text = block(&seen, "text");
    assert_eq!(text.matches("Payment due").count(), 2, "{text}");
    // Either could be meant, so neither can be marked.
    assert!(!text.contains("t2. Payment due"), "{text}");
}
