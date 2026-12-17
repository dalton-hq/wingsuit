//! Menu words said like a teammate (QA 2026-12-16, s12 and s13): a reason before a command
//! ("spotify's kinda loud, knock it down a notch"), volume words, "flip", and a named item
//! that is greyed out.

mod common;

use std::sync::Arc;

use common::*;
use wingsuit_decide::FakeDecider;
use wingsuit_hands::fake::{DriverCall, FakeDriver};
use wingsuit_pilot::commit::Phase;
use wingsuit_pilot::config::PilotConfig;
use wingsuit_pilot::events::PilotEvent;
use wingsuit_pilot::step::{Intent, StepOutcome, run_step};
use wingsuit_pilot::vision::{FakeOcr, Ocr};
use wingsuit_proto::clock::now_ns;
use wingsuit_proto::messages::TextBox;
use wingsuit_proto::screen::{MenuCommand, Rect, WindowRef, WindowSnapshot};

const SPOTIFY: WindowRef = WindowRef {
    pid: 4242,
    window_id: 77,
};

/// Spotify's window as accessibility shows it on the user's Mac: 13 elements (the window,
/// its three traffic lights, the menu bar and its eight items) and no text field.
fn spotify_window(focused: bool) -> WindowSnapshot {
    let frame = Rect {
        x: 100.0,
        y: 50.0,
        w: 1200.0,
        h: 800.0,
    };
    let mut elements = vec![el(0, "AXWindow", "Spotify Premium", frame)];
    for (i, label) in ["close window", "full screen", "minimize window"]
        .iter()
        .enumerate()
    {
        let at = Rect {
            x: 108.0 + 20.0 * i as f64,
            y: 58.0,
            w: 14.0,
            h: 14.0,
        };
        elements.push(el(1 + i as u32, "AXButton", label, at));
    }
    elements.push(el(4, "AXMenuBar", "", r(0.0, 0.0)));
    for (i, title) in [
        "Apple", "Spotify", "File", "Edit", "View", "Playback", "Window", "Help",
    ]
    .iter()
    .enumerate()
    {
        elements.push(el(5 + i as u32, "AXMenuBarItem", title, r(0.0, 0.0)));
    }
    assert_eq!(elements.len(), 13);
    let mut info = info(
        SPOTIFY,
        "Spotify",
        "com.spotify.client",
        "Spotify Premium",
        focused,
    );
    info.frame = frame;
    WindowSnapshot {
        info,
        elements,
        t_ns: 0,
    }
}

fn cmd(path: &[&str], enabled: bool) -> MenuCommand {
    MenuCommand {
        path: path.iter().map(|s| s.to_string()).collect(),
        enabled,
        shortcut: None,
    }
}

/// The Playback menu read over AX on the user's Mac, with a few others. `loaded`: something
/// is loaded, so Shuffle and Repeat are enabled.
fn menus(loaded: bool) -> Vec<MenuCommand> {
    vec![
        cmd(&["Spotify", "About Spotify"], true),
        cmd(&["Spotify", "Quit Spotify"], true),
        cmd(&["Edit", "Paste"], true),
        cmd(&["Playback", "Play"], true),
        cmd(&["Playback", "Next"], true),
        cmd(&["Playback", "Previous"], true),
        cmd(&["Playback", "Seek Forward"], true),
        cmd(&["Playback", "Seek Backward"], true),
        cmd(&["Playback", "Shuffle"], loaded),
        cmd(&["Playback", "Repeat"], loaded),
        cmd(&["Playback", "Volume Up"], true),
        cmd(&["Playback", "Volume Down"], true),
    ]
}

/// Notes (a text window) in front, Spotify behind it.
fn desk(loaded: bool) -> Arc<FakeDriver> {
    let d = Arc::new(FakeDriver::default());
    d.add_window(notes_window());
    d.add_window(spotify_window(false));
    d.set_menus(SPOTIFY.pid, menus(loaded));
    d
}

fn notes_window() -> WindowSnapshot {
    let win = WindowRef {
        pid: 500,
        window_id: 5,
    };
    let frame = Rect {
        x: 0.0,
        y: 0.0,
        w: 800.0,
        h: 600.0,
    };
    let mut note = el(1, "AXTextArea", "Note", Rect { ..frame });
    note.focused = true;
    let mut info = info(win, "Notes", "com.apple.Notes", "Notes", true);
    info.frame = frame;
    WindowSnapshot {
        info,
        elements: vec![note],
        t_ns: 0,
    }
}

/// A picker that takes the first option of every question.
fn first_pick() -> FakeDecider {
    picker(&[])
}

fn presses(d: &FakeDriver) -> Vec<Vec<String>> {
    d.calls()
        .into_iter()
        .filter_map(|c| match c {
            DriverCall::PressMenu { path, .. } => Some(path),
            _ => None,
        })
        .collect()
}

fn path(p: &[&str]) -> Vec<String> {
    p.iter().map(|s| s.to_string()).collect()
}

async fn run(loaded: bool, said: &str) -> P {
    let p = pilot_harness(
        desk(loaded),
        false,
        first_pick(),
        PilotConfig::default(),
        None,
    );
    type_in(&p, said).await;
    idle(&p).await;
    p
}

#[tokio::test(start_paused = true)]
async fn a_reason_before_the_command_presses_volume_down_in_spotify() {
    let p = run(true, "spotify's kinda loud, knock it down a notch").await;
    assert_eq!(
        presses(&p.fake),
        vec![path(&["Playback", "Volume Down"])],
        "{:?}",
        status(&p).outcomes
    );
    assert!(typed(&p.fake).is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_greyed_out_item_says_so_and_presses_nothing() {
    let p = run(false, "flip shuffle on spotify will ya").await;
    assert!(
        p.fake.calls().iter().all(|c| !acts(c)),
        "{:?}",
        p.fake.calls()
    );
    assert_eq!(
        status(&p).outcomes.last().map(|(_, o)| o.clone()),
        Some(StepOutcome::Failed(
            "Shuffle is greyed out in Spotify right now.".into()
        ))
    );
}

/// An enabled item that matches the words wins over a greyed-out one.
#[tokio::test(start_paused = true)]
async fn a_greyed_out_word_does_not_stop_an_enabled_match() {
    let p = run(false, "play spotify on shuffle").await;
    assert_eq!(
        presses(&p.fake),
        vec![path(&["Playback", "Play"])],
        "{:?}",
        status(&p).outcomes
    );
}

#[tokio::test(start_paused = true)]
async fn flip_presses_shuffle_when_it_is_enabled() {
    let p = run(true, "flip shuffle on spotify will ya").await;
    assert_eq!(
        presses(&p.fake),
        vec![path(&["Playback", "Shuffle"])],
        "{:?}",
        status(&p).outcomes
    );
    assert!(typed(&p.fake).is_empty());
}

#[tokio::test(start_paused = true)]
async fn teammate_volume_words_press_the_right_item() {
    for (said, want) in [
        ("make spotify quieter", "Volume Down"),
        ("spotify's too quiet, bump it up", "Volume Up"),
    ] {
        let p = run(true, said).await;
        assert_eq!(
            presses(&p.fake),
            vec![path(&["Playback", want])],
            "{said}: {:?}",
            status(&p).outcomes
        );
        assert!(typed(&p.fake).is_empty(), "{said}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_volume_correction_runs_both_menu_steps_in_the_named_app() {
    for (said, first, second) in [
        (
            "turn spotify down a notch… nah wait, put it back up",
            "Volume Down",
            "Volume Up",
        ),
        (
            "Turn Spotify up a notch... wait, put it back down.",
            "Volume Up",
            "Volume Down",
        ),
    ] {
        let llm = Arc::new(wingsuit_llm::fake::FakeLlm::new(vec![]));
        let router = llm_router(llm.clone(), llm.clone(), false);
        let (_tx, rx) = tokio::sync::watch::channel(router);
        let p = llm_pilot_harness(desk(true), first_pick(), PilotConfig::default(), rx);
        type_in(&p, said).await;
        idle(&p).await;
        assert_eq!(
            presses(&p.fake),
            vec![path(&["Playback", first]), path(&["Playback", second])],
            "{said}: {:?}",
            status(&p).outcomes
        );
        assert_eq!(snapshots_of(&p.fake, notes_window().info.win), 0);
        assert!(typed(&p.fake).is_empty());
        assert!(llm.requests().is_empty());
    }
}

#[tokio::test(start_paused = true)]
async fn a_disabled_volume_step_never_presses_the_opposite_item_instead() {
    for (disabled, expected) in [
        ("Volume Down", vec![]),
        ("Volume Up", vec![path(&["Playback", "Volume Down"])]),
    ] {
        let d = desk(true);
        let mut items = menus(true);
        for item in &mut items {
            item.enabled = item.path.last().is_some_and(|title| title != disabled);
        }
        d.set_menus(SPOTIFY.pid, items);
        let p = pilot_harness(d, false, first_pick(), PilotConfig::default(), None);
        type_in(&p, "turn spotify down a notch… nah wait, put it back up").await;
        idle(&p).await;
        assert_eq!(presses(&p.fake), expected, "{disabled}");
        assert_eq!(
            status(&p).outcomes.last().map(|(_, o)| o.clone()),
            Some(StepOutcome::Failed(format!(
                "{disabled} is greyed out in Spotify right now."
            )))
        );
    }
}

/// With a model for the task loop, the s12 words still take the one-step path.
#[tokio::test(start_paused = true)]
async fn the_reason_and_command_keep_the_fast_path() {
    let llm = Arc::new(wingsuit_llm::fake::FakeLlm::new(vec![]));
    let router = llm_router(llm.clone(), llm.clone(), false);
    let (_tx, rx) = tokio::sync::watch::channel(router);
    let p = llm_pilot_harness(desk(true), first_pick(), PilotConfig::default(), rx);
    for said in [
        "spotify's kinda loud, knock it down a notch",
        "Spotify’s kinda loud. Knock it down a notch.",
    ] {
        type_in(&p, said).await;
        idle(&p).await;
    }
    assert_eq!(
        presses(&p.fake),
        vec![path(&["Playback", "Volume Down"]); 2]
    );
    assert!(typed(&p.fake).is_empty());
    let asked: Vec<_> = llm.requests().into_iter().map(|(_, r)| r).collect();
    assert!(asked.is_empty(), "{asked:#?}");
}

/// Mid-sentence, the command is never tried in the app in front without its reason, which
/// names another: here "open the menu" alone would click in Notes before the turn ends.
#[tokio::test(start_paused = true)]
async fn a_partial_with_a_reason_never_fires_in_the_front_window() {
    let p = pilot_harness(
        desk(true),
        false,
        first_pick(),
        PilotConfig::default(),
        None,
    );
    for _ in 0..2 {
        send(
            &p,
            PilotEvent::Partial {
                utterance: 1,
                text: "spotify's acting up, open the menu".into(),
                t_ns: now_ns(),
            },
        )
        .await;
        tokio::task::yield_now().await;
    }
    idle(&p).await;
    assert!(
        p.fake.calls().iter().all(|c| !acts(c)),
        "{:?}",
        p.fake.calls()
    );
}

#[tokio::test(start_paused = true)]
async fn plain_dictation_is_still_typed_in_the_text_window() {
    let decider = picker(&[rule("see", "Note", "type")]);
    let p = pilot_harness(desk(true), false, decider, PilotConfig::default(), None);
    type_in(&p, "see you at five").await;
    idle(&p).await;
    assert_eq!(typed(&p.fake).len(), 1);
    assert_eq!(presses(&p.fake), Vec::<Vec<String>>::new());
}

fn acts(c: &DriverCall) -> bool {
    matches!(
        c,
        DriverCall::Click { .. }
            | DriverCall::ClickPoint { .. }
            | DriverCall::TypeText { .. }
            | DriverCall::PressKeys { .. }
            | DriverCall::PressMenu { .. }
    )
}

/// Spotify is read with OCR too (its window says too little): the text on screen joins the
/// menu commands, and never replaces them.
#[tokio::test(start_paused = true)]
async fn the_screen_text_of_a_sparse_window_keeps_the_menu_commands() {
    let said = "flip shuffle on spotify will ya";
    let s = with_screen_text(true, &["Home", "Search", "Your Library"]);
    let out = run_step(&s.ctx, &spotify_window(true).info, &intent(said)).await;
    assert_eq!(
        presses(&s.fake),
        vec![path(&["Playback", "Shuffle"])],
        "{said}: {out:?}"
    );
    assert_eq!(ocr_calls(&s), 1, "{said}: the screen was read");
}

/// QA 2026-12-16 (s12 live): with the screen's text added, the picker had 41 lines to choose
/// from and timed out. Volume words name the volume item by rule: no screen read, no model.
#[tokio::test(start_paused = true)]
async fn volume_words_take_the_volume_item_before_any_screen_read() {
    let said = "spotify's kinda loud, knock it down a notch";
    let s = with_screen_text(true, &["Home", "Search", "Your Library"]);
    let out = run_step(&s.ctx, &spotify_window(true).info, &intent(said)).await;
    assert_eq!(
        presses(&s.fake),
        vec![path(&["Playback", "Volume Down"])],
        "{said}: {out:?}"
    );
    assert_eq!(ocr_calls(&s), 0, "the rule needs no screen text");
    assert_eq!(marks_named(&s.sink, "decide.rule").len(), 1);
}

fn ocr_calls(s: &S) -> usize {
    marks_named(&s.sink, "vision.fallback").len()
}

/// A greyed-out item is only reported when the screen shows nothing the words name either.
#[tokio::test(start_paused = true)]
async fn words_on_screen_win_over_a_greyed_out_item() {
    let s = with_screen_text(false, &["Shuffle"]);
    let said = "flip shuffle on spotify will ya";
    let out = run_step(&s.ctx, &spotify_window(true).info, &intent(said)).await;
    assert!(matches!(out, StepOutcome::Done { .. }), "{out:?}");
    assert!(presses(&s.fake).is_empty());

    let s = with_screen_text(false, &["Home"]);
    let out = run_step(&s.ctx, &spotify_window(true).info, &intent(said)).await;
    assert_eq!(
        out,
        StepOutcome::Failed("Shuffle is greyed out in Spotify right now.".into())
    );
    assert!(s.fake.calls().iter().all(|c| !acts(c)));
}

/// A step over Spotify's window, with an OCR that reads `lines` on it.
fn with_screen_text(loaded: bool, lines: &[&str]) -> S {
    let boxes = lines
        .iter()
        .enumerate()
        .map(|(i, text)| TextBox {
            text: text.to_string(),
            frame: Rect {
                x: 140.0,
                y: 120.0 + 40.0 * i as f64,
                w: 90.0,
                h: 20.0,
            },
            confidence: 0.95,
        })
        .collect();
    let d = Arc::new(FakeDriver::default());
    d.add_window(spotify_window(true));
    d.set_menus(SPOTIFY.pid, menus(loaded));
    let ocr: Arc<dyn Ocr> = Arc::new(FakeOcr::new(boxes));
    // No window lease in a bare step: let it capture, as an agent that leased the window does.
    let cfg = PilotConfig {
        capture_only_leased: false,
        ..PilotConfig::default()
    };
    // Picks the screen's "Shuffle" text when it is offered, else the first candidate.
    let decider = picker(&[rule("Spotify", "Shuffle", "click")]);
    llm_step_harness(d, decider, cfg, None, Some(ocr))
}

fn intent(text: &str) -> Intent {
    Intent {
        utterance: 1,
        text: text.into(),
        hint: wingsuit_pilot::plan::hint_for(text, false),
        dictation: None,
        keys: None,
        phase: Phase::EndOfTurn,
    }
}

const EDIT: WindowRef = WindowRef {
    pid: 600,
    window_id: 6,
};
const CURSOR: WindowRef = WindowRef {
    pid: 700,
    window_id: 7,
};

/// A focused TextEdit document with Cursor's window behind it.
fn textedit_and_cursor() -> Arc<FakeDriver> {
    let d = Arc::new(FakeDriver::default());
    for (win, app, bundle, focused) in [
        (EDIT, "TextEdit", "com.apple.TextEdit", true),
        (CURSOR, "Cursor", "com.todesktop.cursor", false),
    ] {
        let mut body = el(1, "AXTextArea", "Body", r(20.0, 40.0));
        body.focused = focused;
        d.add_window(WindowSnapshot {
            info: info(win, app, bundle, "draft", focused),
            elements: vec![body],
            t_ns: 0,
        });
    }
    d
}

/// Review I2: "the cursor" in a command is not the Cursor app.
#[tokio::test(start_paused = true)]
async fn an_everyday_word_never_takes_the_task_from_the_window_in_front() {
    let p = pilot_harness(
        textedit_and_cursor(),
        false,
        first_pick(),
        PilotConfig::default(),
        None,
    );
    type_in(&p, "move the cursor to the end of the line").await;
    idle(&p).await;
    assert_eq!(
        snapshots_of(&p.fake, CURSOR),
        0,
        "{:?}",
        status(&p).outcomes
    );
    assert!(snapshots_of(&p.fake, EDIT) > 0);
}

/// An app said as the subject of the reason ("slack is being noisy") is the app, as
/// "slack's being noisy" is: the command goes there, and the reason is not typed.
#[tokio::test(start_paused = true)]
async fn an_app_that_is_the_subject_of_the_reason_gets_the_command() {
    let d = textedit_and_cursor();
    const SLACK: WindowRef = WindowRef {
        pid: 800,
        window_id: 8,
    };
    d.add_window(WindowSnapshot {
        info: info(
            SLACK,
            "Slack",
            "com.tinyspeck.slackmacgap",
            "general",
            false,
        ),
        elements: vec![el(1, "AXTextArea", "Body", r(20.0, 40.0))],
        t_ns: 0,
    });
    d.set_menus(EDIT.pid, vec![cmd(&["TextEdit", "Quit TextEdit"], true)]);
    d.set_menus(SLACK.pid, vec![cmd(&["Slack", "Quit Slack"], true)]);
    let p = pilot_harness(d, false, first_pick(), PilotConfig::default(), None);
    type_in(&p, "slack is being noisy, quit it").await;
    idle(&p).await;
    assert_eq!(
        presses(&p.fake),
        vec![path(&["Slack", "Quit Slack"])],
        "{:?}",
        status(&p).outcomes
    );
    assert!(typed(&p.fake).is_empty());
}
