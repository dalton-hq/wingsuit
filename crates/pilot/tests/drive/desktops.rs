//! Windows on a desktop (a macOS Space) that isn't showing. Nobody sees them, and the driver
//! reads and works them like any other: an app whose window is there is not an app with no
//! window, and a document that opens there is not lost.

use super::*;

/// `second_note`, on a desktop that isn't showing.
fn hidden_note(title: &str) -> WindowSnapshot {
    let mut snap = second_note(title);
    snap.info.on_screen = false;
    snap.info.other_desktop = true;
    snap
}

fn writes_eggs() -> Turn {
    Box::new(|seen: &str| {
        let n = n_of(seen, "Note");
        turn(
            "Writing",
            vec![act(json!({"do": "type", "n": n, "text": "eggs"}))],
            false,
        )
        .to_string()
    })
}

/// The marks drawn on the person's screen.
fn marks(h: &Harness) -> usize {
    h.s.ui
        .rec
        .msgs()
        .iter()
        .filter(|m| matches!(m, CoreMsg::OverlayDraw { .. }))
        .count()
}

/// Live 2026-12-20: with another app in full screen on the second display, File > New put the
/// new document on the desktop behind it. The agent never saw it, went back to the old document
/// and took the words there for its own.
#[tokio::test(start_paused = true)]
async fn a_document_that_opens_on_another_desktop_is_where_the_loop_goes_on() {
    let llm = ScriptLlm::new(vec![
        says(turn(
            "New note",
            vec![act(json!({"do": "key", "keys": "cmd+n"}))],
            false,
        )),
        writes_eggs(),
        says(turn("Done", vec![], true)),
    ]);
    llm.script_verdicts(&[r#"{"verdict":"achieved","reason":""}"#]);
    let h = cloud_harness(llm.clone());
    let fake = h.menus.fake.clone();
    let opens = fake.clone();
    fake.on_keys(NOTES, "cmd+n", move |_| {
        opens.add_window(hidden_note("New Note"))
    });
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("start a new note that says eggs"),
        h.host.as_ref(),
    )
    .await;
    assert!(matches!(out.end, DriveEnd::Done { .. }), "{:?}", out.end);
    assert_eq!(out.win.win, SECOND);
    assert_eq!(typed_into(&fake), [SECOND]);
    let seen = llm.seen(1);
    assert!(seen.contains("opened a window, \"New Note\""), "{seen}");
    assert!(seen.contains("on another desktop"), "{seen}");
    // One mark: the shortcut's, in the window on screen. Where the hidden one would be, the
    // person sees something else.
    assert_eq!(marks(&h), 1);
}

/// A window that was on another desktop before the run is the person's, never one it opened.
#[tokio::test(start_paused = true)]
async fn a_window_already_on_another_desktop_is_not_taken_for_a_new_one() {
    let llm = ScriptLlm::new(vec![writes_eggs(), says(turn("Done", vec![], true))]);
    llm.script_verdicts(&[r#"{"verdict":"achieved","reason":""}"#]);
    let h = cloud_harness(llm.clone());
    h.s.fake.add_window(hidden_note("Old list"));
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("add eggs to the note"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(out.win.win, NOTES, "{out:?}");
    let seen = llm.seen(0);
    assert!(
        seen.contains(r#"Notes — "Old list" (on another desktop)"#),
        "{seen}"
    );
}

/// "open" goes to an app's window wherever it is: no launch, no wait, no "no window open".
#[tokio::test(start_paused = true)]
async fn an_app_whose_window_is_on_another_desktop_is_worked_there() {
    let llm = ScriptLlm::new(vec![
        says(turn(
            "Opening Notes",
            vec![act(json!({"do": "open", "app": "Notes"}))],
            false,
        )),
        writes_eggs(),
        says(turn("Done", vec![], true)),
    ]);
    llm.script_verdicts(&[r#"{"verdict":"achieved","reason":""}"#]);
    let h = cloud_harness(llm.clone());
    h.s.fake.set_other_desktop("Notes");
    let out = drive(
        &h.s.ctx,
        &mail_win(),
        &goal("add eggs to my note"),
        h.host.as_ref(),
    )
    .await;
    assert!(matches!(out.end, DriveEnd::Done { .. }), "{:?}", out.end);
    assert_eq!(typed_into(&h.s.fake), [NOTES]);
    assert!(
        !h.s.fake
            .calls()
            .iter()
            .any(|c| matches!(c, DriverCall::OpenApp { .. })),
        "it was open already"
    );
}

/// A window on screen is the one "open" goes to, whatever else the app has elsewhere.
#[tokio::test(start_paused = true)]
async fn a_window_on_screen_comes_before_one_on_another_desktop() {
    let llm = ScriptLlm::new(vec![
        says(turn(
            "Opening Notes",
            vec![act(json!({"do": "open", "app": "Notes"}))],
            false,
        )),
        says(answer_turn("Read.")),
    ]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    h.s.fake.add_window(hidden_note("Old list"));
    let out = drive(
        &h.s.ctx,
        &mail_win(),
        &goal("what does my note say"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(out.win.win, NOTES, "{out:?}");
}

/// The line the windows block gives it, its note included, opens it.
#[tokio::test(start_paused = true)]
async fn a_listed_window_on_another_desktop_opens_by_its_line() {
    for line in [
        r#"Notes — "customer.txt""#,
        r#"Notes — "customer.txt" (on another desktop)"#,
    ] {
        let llm = ScriptLlm::new(vec![
            says(turn(
                "Reading the customer document",
                vec![act(json!({"do": "open", "app": line}))],
                false,
            )),
            says(answer_turn("Read.")),
        ]);
        let h = harness(PilotConfig::default(), llm.clone(), vec![]);
        h.s.fake.add_window(hidden_note("customer.txt"));
        let out = drive(
            &h.s.ctx,
            &notes_win(),
            &goal("read the customer document in Notes"),
            h.host.as_ref(),
        )
        .await;
        assert_eq!(out.win.win, SECOND, "{line}: {out:?}");
    }
}

/// The person's own mouse can't reach a window that isn't showing, so it is never asked for.
#[tokio::test(start_paused = true)]
async fn the_mouse_is_never_asked_for_on_another_desktop() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen: &str| {
            let n = n_of(seen, "Share");
            turn(
                "Pressing Share",
                vec![act(json!({"do": "mouse_click", "n": n}))],
                false,
            )
            .to_string()
        }),
        says(answer_turn("It can't be pressed from here.")),
    ]);
    let h = cloud_harness(llm.clone());
    h.s.fake.set_other_desktop("Notes");
    let mut start = notes_win();
    start.on_screen = false;
    start.other_desktop = true;
    let _ = drive(
        &h.s.ctx,
        &start,
        &goal("press Share in my note"),
        h.host.as_ref(),
    )
    .await;
    let seen = llm.seen(1);
    assert!(seen.contains(copy::MOUSE_ON_ANOTHER_DESKTOP), "{seen}");
    assert_eq!(
        h.host.mouse_asks.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "nobody is asked"
    );
}
