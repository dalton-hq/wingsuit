//! Finish the task, don't ask: vision before any ask, sparse windows read with OCR, asking only
//! as the true last resort, "open X" that succeeds when X runs, and plans that go on past a
//! step that asked.
//!
//! Every test runs on paused tokio time with the fakes: no real app, mic, model or network.

mod common;

use std::sync::Arc;

use common::*;
use wingsuit_hands::DriverError;
use wingsuit_hands::fake::{DriverCall, FakeDriver, OnOpen};
use wingsuit_llm::fake::FakeLlm;
use wingsuit_pilot::commit::Phase;
use wingsuit_pilot::config::PilotConfig;
use wingsuit_pilot::copy;
use wingsuit_pilot::step::{Intent, StepOutcome, run_step};
use wingsuit_pilot::vision::{FakeOcr, Ocr};
use wingsuit_proto::messages::{BarKind, Mark, StepStatus, TextBox};
use wingsuit_proto::screen::{ActionKind, Rect, WindowInfo, WindowRef, WindowSnapshot};
use wingsuit_trace::names;

const SPOTIFY: WindowRef = WindowRef {
    pid: 5,
    window_id: 50,
};

/// The Deep role's local model.
const HOLO: &str = "hf.co/prithivMLmods/Holo-3.1-9B-GGUF:Q4_K_M";

const SPOTIFY_LABELS: [&str; 13] = [
    "Home",
    "Search",
    "Your Library",
    "Create playlist",
    "Liked Songs",
    "Previous",
    "Play",
    "Next",
    "Shuffle",
    "Repeat",
    "Queue",
    "Devices",
    "Volume",
];

/// A Chromium app's sparse tree: 13 buttons, as the trace saw (`driver.snapshot {"elements":13}`).
fn spotify() -> WindowSnapshot {
    WindowSnapshot {
        info: info(SPOTIFY, "Spotify", "com.spotify.client", "Spotify", true),
        elements: SPOTIFY_LABELS
            .iter()
            .enumerate()
            .map(|(i, label)| {
                el(
                    i as u32,
                    "AXButton",
                    label,
                    r(10.0 + 50.0 * (i % 4) as f64, 40.0 + 40.0 * (i / 4) as f64),
                )
            })
            .collect(),
        t_ns: 1,
    }
}

fn spotify_win() -> WindowInfo {
    spotify().info
}

fn spotify_driver() -> Arc<FakeDriver> {
    let d = Arc::new(FakeDriver::default());
    d.add_window(spotify());
    d.add_window(mail());
    d
}

fn intent(text: &str) -> Intent {
    Intent {
        utterance: 1,
        text: text.into(),
        hint: None,
        dictation: None,
        keys: None,
        phase: Phase::EndOfTurn,
    }
}

fn badges(s: &S) -> Vec<Mark> {
    s.ui.rec
        .marks()
        .into_iter()
        .filter(|m| matches!(m, Mark::Badges { .. }))
        .collect()
}

fn token_in(snap: &WindowSnapshot, label: &str) -> String {
    snap.elements
        .iter()
        .find(|e| e.label == label)
        .unwrap()
        .token
        .clone()
}

/// The label of candidate `n` for `text` in `snap`, and its frame.
fn candidate(snap: &WindowSnapshot, text: &str, n: u32) -> (String, Rect) {
    let list = wingsuit_eyes::candidates::build(snap, text, None, 40);
    let c = list.by_n(n).unwrap();
    let e = snap
        .elements
        .iter()
        .find(|e| e.idx == c.element_idx)
        .unwrap();
    (e.label.clone(), e.frame)
}

/// Holo's answer for the centre of `frame` in the 800 × 600 window at (0, 0).
fn holo_at(frame: Rect) -> String {
    let (x, y) = frame.center();
    format!(
        r#"{{"point_2d": [{}, {}]}}"#,
        (x / 800.0 * 1000.0).round(),
        (y / 600.0 * 1000.0).round()
    )
}

/// Local models only: the user's setup (`privacy.local_only`, Holo for Deep).
fn local_router(local: Arc<FakeLlm>) -> Arc<wingsuit_llm::router::LlmRouter> {
    llm_router(Arc::new(FakeLlm::new(vec![])), local, false)
}

/// The window as clicking `label` leaves it: a sheet opens, so the check sees a change.
fn opens_sheet(fake: &FakeDriver, snap: &WindowSnapshot, label: &str) {
    fake.on_click(&token_in(snap, label), |snap| {
        snap.elements
            .push(el(99, "AXSheet", "Sheet", r(100.0, 300.0)));
    });
}

fn leased(s: &S, win: WindowRef) {
    s.ctx.leases.lock().unwrap().acquire("A", win).unwrap();
}

// ---------------------------------------------------------------- ruling 1: vision before an ask

#[tokio::test(start_paused = true)]
async fn an_unsure_pick_in_a_sparse_window_goes_to_vision_not_an_ask() {
    let text = "play my liked songs";
    let (second, frame) = candidate(&spotify(), text, 2);
    let fake = spotify_driver();
    opens_sheet(&fake, &spotify(), &second);
    let local = Arc::new(FakeLlm::new(vec![end_turn(&holo_at(frame))]));
    let s = llm_step_harness_with(
        fake,
        true,
        unsure_picker(&[rule("liked", "Home", "click")], 0.3),
        PilotConfig::default(),
        Some(local_router(local.clone())),
        None,
    );
    leased(&s, SPOTIFY);
    let out = tokio::time::timeout(ms(60_000), run_step(&s.ctx, &spotify_win(), &intent(text)))
        .await
        .expect("it waited on an ask");
    assert!(
        matches!(&out, StepOutcome::Done { label, changed: true, .. } if *label == second),
        "{out:?}"
    );
    assert_eq!(
        clicks(&s.fake),
        vec![token_in(&spotify(), &second)],
        "the element under the point, by its token"
    );
    assert!(badges(&s).is_empty(), "no ask");
    // Straight to vision: the one model call is the Deep role's point.
    let reqs = local.requests();
    assert_eq!(reqs.len(), 1, "{reqs:?}");
    assert_eq!(reqs[0].0, HOLO);
    let vision = marks_named(&s.sink, names::DECIDE_VISION);
    assert_eq!(vision.len(), 1);
    assert_eq!(vision[0].attrs["model"], HOLO);
    assert_eq!(vision[0].attrs["outcome"], "element");
    assert_eq!(vision[0].attrs["n"], 2);
}

/// With a model, an unsure pick is the task loop's: it sees the window too, can take more than
/// one action, and checks the outcome. Live 2026-12-18: "in TextEdit, change oat milk to almond
/// milk in the list" spent 3 s on a look at the pixels, clicked the words "oat milk", and only
/// then went to the loop.
#[tokio::test(start_paused = true)]
async fn an_unsure_pick_goes_to_the_task_loop_before_any_look_or_click() {
    let text = "play my liked songs";
    let (_, frame) = candidate(&spotify(), text, 2);
    let local = Arc::new(FakeLlm::new(vec![end_turn(&holo_at(frame))]));
    let mut s = llm_step_harness_with(
        spotify_driver(),
        true,
        unsure_picker(&[rule("liked", "Home", "click")], 0.3),
        PilotConfig::default(),
        Some(local_router(local.clone())),
        None,
    );
    Arc::get_mut(&mut s.ctx).unwrap().hand_off = true;
    leased(&s, SPOTIFY);
    let out = run_step(&s.ctx, &spotify_win(), &intent(text)).await;
    assert_eq!(out, StepOutcome::Deferred);
    assert!(clicks(&s.fake).is_empty());
    assert!(badges(&s).is_empty(), "no ask");
    assert!(local.requests().is_empty(), "no look at the pixels");
    assert!(marks_named(&s.sink, names::DECIDE_VISION).is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_vision_miss_then_guesses_then_the_ask() {
    // Vision finds nothing; the guesses do nothing visible (a real AXPress): only then the ask.
    let local = Arc::new(FakeLlm::new(vec![end_turn("{}")]));
    let s = llm_step_harness_with(
        spotify_driver(),
        true,
        unsure_picker(&[rule("liked", "Home", "click")], 0.3),
        PilotConfig::default(),
        Some(local_router(local.clone())),
        None,
    );
    leased(&s, SPOTIFY);
    let ctx = s.ctx.clone();
    let task = tokio::spawn(async move {
        run_step(&ctx, &spotify_win(), &intent("play my liked songs")).await
    });
    until(|| !badges(&s).is_empty()).await;
    // Vision first, then the Plan role's pick (it has no answer either: no script left).
    let reqs = local.requests();
    assert_eq!(reqs.len(), 2, "vision, then the Plan role");
    assert_eq!(reqs[0].0, HOLO);
    assert_ne!(reqs[1].0, HOLO);
    assert_eq!(
        clicks(&s.fake).len(),
        2,
        "two verified guesses before the ask"
    );
    let vision = marks_named(&s.sink, names::DECIDE_VISION);
    assert_eq!(vision[0].attrs["outcome"], "none");
    assert_eq!(marks_named(&s.sink, names::DECIDE_GUESS).len(), 2);
    s.tx.send(wingsuit_pilot::agent::AgentInput::Skip)
        .await
        .unwrap();
    assert_eq!(task.await.unwrap(), StepOutcome::Asked { answered: false });
}

#[tokio::test(start_paused = true)]
async fn with_no_vision_a_very_unsure_safe_pick_is_still_guessed() {
    // 0.1 is under the old 0.2 floor: with no vision to turn to, it is guessed and checked.
    let fake = spotify_driver();
    opens_sheet(&fake, &spotify(), "Home");
    let s = step_harness(
        fake,
        true,
        unsure_picker(&[rule("liked", "Home", "click")], 0.1),
        PilotConfig::default(),
    );
    let out = tokio::time::timeout(
        ms(60_000),
        run_step(&s.ctx, &spotify_win(), &intent("play my liked songs")),
    )
    .await
    .expect("it waited on an ask");
    assert!(
        matches!(&out, StepOutcome::Done { label, .. } if label == "Home"),
        "{out:?}"
    );
    assert!(badges(&s).is_empty(), "no ask");
    let guess = marks_named(&s.sink, names::DECIDE_GUESS);
    assert_eq!(guess.len(), 1);
    assert_eq!(guess[0].attrs["outcome"], "verified");
}

/// Mail with a second Send button: which one is a real question, and a wrong send is not undone.
fn two_sends() -> Arc<FakeDriver> {
    let d = Arc::new(FakeDriver::default());
    let mut m = mail();
    m.elements.push(el(6, "AXButton", "Send", r(500.0, 20.0)));
    d.add_window(m);
    d
}

#[tokio::test(start_paused = true)]
async fn a_risky_ambiguous_step_still_asks_with_vision_on() {
    // The Plan role may still settle it (its pick would count down); here it can't tell either.
    let llm = Arc::new(FakeLlm::new(vec![
        end_turn(r#"{"n": null}"#),
        end_turn(r#"{"point_2d": [10, 10]}"#),
    ]));
    let s = llm_step_harness(
        two_sends(),
        unsure_picker(&[rule("send", "Send", "click")], 0.3),
        PilotConfig {
            capture_only_leased: false,
            ..PilotConfig::default()
        },
        Some(local_router(llm.clone())),
        None,
    );
    let ctx = s.ctx.clone();
    let task =
        tokio::spawn(async move { run_step(&ctx, &mail_win(), &intent("click send")).await });
    until(|| !badges(&s).is_empty()).await;
    assert!(clicks(&s.fake).is_empty(), "no guess");
    assert_eq!(
        llm.requests().len(),
        1,
        "the Plan role's pick, never vision"
    );
    assert_eq!(marks_named(&s.sink, names::DECIDE_LLM).len(), 1);
    assert!(marks_named(&s.sink, names::DECIDE_VISION).is_empty());
    s.tx.send(wingsuit_pilot::agent::AgentInput::Skip)
        .await
        .unwrap();
    assert_eq!(task.await.unwrap(), StepOutcome::Asked { answered: false });
}

#[tokio::test(start_paused = true)]
async fn a_blackout_app_is_never_shown_to_vision() {
    let llm = Arc::new(FakeLlm::new(vec![end_turn(r#"{"point_2d": [10, 10]}"#)]));
    let ocr = Arc::new(FakeOcr::new(vec![]));
    let s = llm_step_harness(
        mail_driver(),
        unsure_picker(&[rule("copy", "Copy password", "click")], 0.3),
        PilotConfig {
            capture_only_leased: false,
            ..PilotConfig::default()
        },
        Some(local_router(llm.clone())),
        Some(ocr.clone() as Arc<dyn Ocr>),
    );
    let out = run_step(&s.ctx, &vault().info, &intent("click copy password")).await;
    assert!(matches!(out, StepOutcome::Blocked(_)), "{out:?}");
    assert!(llm.requests().is_empty());
    assert_eq!(captures(&s.fake), 0);
    assert_eq!(ocr.calls(), 0);
    assert!(marks_named(&s.sink, names::DECIDE_VISION).is_empty());
}

// ---------------------------------------------------------------- ruling 2: sparse windows

#[tokio::test(start_paused = true)]
async fn a_sparse_window_offers_the_ocr_text_too() {
    // "Daily Mix 1" is only in the pixels: the OCR lines join the 13 buttons as candidates.
    let ocr = Arc::new(FakeOcr::new(vec![TextBox {
        text: "Daily Mix 1".into(),
        frame: Rect {
            x: 300.0,
            y: 400.0,
            w: 90.0,
            h: 20.0,
        },
        confidence: 0.95,
    }]));
    let s = llm_step_harness(
        spotify_driver(),
        picker(&[rule("daily", "Daily Mix 1", "click")]),
        PilotConfig {
            capture_only_leased: false,
            ..PilotConfig::default()
        },
        None,
        Some(ocr.clone() as Arc<dyn Ocr>),
    );
    let out = run_step(&s.ctx, &spotify_win(), &intent("click daily mix 1")).await;
    assert!(
        matches!(&out, StepOutcome::Done { label, .. } if label == "Daily Mix 1"),
        "{out:?}"
    );
    assert_eq!(ocr.calls(), 1);
    let points: Vec<(f64, f64)> = s
        .fake
        .calls()
        .into_iter()
        .filter_map(|c| match c {
            DriverCall::ClickPoint { x, y, .. } => Some((x, y)),
            _ => None,
        })
        .collect();
    assert_eq!(points, vec![(345.0, 410.0)]);
    // The picker saw both: the tree's buttons and the OCR's text.
    let element = s
        .decider
        .requests()
        .iter()
        .find_map(|r| r.questions.get("element").cloned())
        .unwrap();
    let wingsuit_decide::Question::Choice { criteria, .. } = element else {
        panic!()
    };
    assert!(criteria.iter().any(|(_, l)| l.contains("\"Daily Mix 1\"")));
    assert!(criteria.iter().any(|(_, l)| l.contains("\"Liked Songs\"")));
}

#[test]
fn poor_accessibility_apps_are_listed_in_one_place() {
    use wingsuit_eyes::sparse::{SPARSE_BELOW, poor_ax};
    assert_eq!(SPARSE_BELOW, 25);
    for bundle in [
        "com.spotify.client",
        "com.tinyspeck.slackmacgap",
        "com.hnc.Discord",
        "com.microsoft.VSCode",
        "notion.id",
    ] {
        assert!(poor_ax(bundle), "{bundle}");
    }
    assert!(!poor_ax("com.apple.mail"));
}

// ---------------------------------------------------------------- ruling 4: open X

fn with_apps(apps: &[&str]) -> Arc<FakeDriver> {
    let d = mail_driver();
    d.set_apps(apps.iter().map(|a| a.to_string()).collect());
    d
}

fn opened(d: &FakeDriver) -> Vec<String> {
    d.calls()
        .into_iter()
        .filter_map(|c| match c {
            DriverCall::OpenApp { app, .. } => Some(app),
            _ => None,
        })
        .collect()
}

#[tokio::test(start_paused = true)]
async fn open_an_app_that_shows_no_window_is_done() {
    let fake = with_apps(&["Mail", "Spotify"]);
    fake.on_open("Spotify", OnOpen::Never);
    let p = pilot_harness(fake, false, picker(&[]), PilotConfig::default(), None);
    type_in(&p, "open spotify").await;
    idle(&p).await;
    assert_eq!(opened(&p.fake), vec!["Spotify".to_string()]);
    let st = status(&p);
    assert!(
        matches!(
            &st.outcomes.last().unwrap().1,
            StepOutcome::Done { action: ActionKind::Open, label, .. } if label == "Spotify"
        ),
        "{:?}",
        st.outcomes
    );
    let step = &st.agents[0].steps[0];
    assert_eq!(step.status, StepStatus::Done);
    assert_eq!(step.text, "Opening Spotify");
    let last = p.ui.rec.bars().last().cloned().unwrap();
    assert_ne!(last.kind, BarKind::Waiting, "{last:?}");
}

#[tokio::test(start_paused = true)]
async fn open_an_app_that_never_starts_fails_plainly() {
    let fake = with_apps(&["Mail", "Spotify"]);
    fake.fail_on(
        "open_app",
        DriverError::NotFound("Spotify didn't start".into()),
    );
    let p = pilot_harness(fake, false, picker(&[]), PilotConfig::default(), None);
    type_in(&p, "open spotify").await;
    idle(&p).await;
    let want = copy::didnt_open("Spotify");
    assert_eq!(want, "Spotify didn't open.");
    let st = status(&p);
    assert_eq!(
        st.outcomes.last().unwrap().1,
        StepOutcome::Failed(want.clone())
    );
    let last = p.ui.rec.bars().last().cloned().unwrap();
    assert_eq!((last.kind, last.text), (BarKind::Waiting, want));
}

// ---------------------------------------------------------------- ruling 5: plans keep going

/// A risky pick the picker is unsure of: the step asks.
fn risky_unsure() -> wingsuit_decide::FakeDecider {
    picker_tuned(
        &[rule("thing", "Save", "click")],
        Tune {
            p: 0.3,
            risk_level: 3,
            ..Tune::default()
        },
    )
}

/// One agent for the whole request: its steps run one after another, in order.
fn one_agent() -> PilotConfig {
    PilotConfig {
        max_agents: 1,
        ..PilotConfig::default()
    }
}

#[tokio::test(start_paused = true)]
async fn a_skipped_ask_goes_on_to_an_independent_step() {
    // The steps are in different apps (the planner's grouping): opening Notes needs nothing the
    // click in Mail would have done.
    let p = pilot_harness(
        with_apps(&["Mail", "Notes"]),
        false,
        risky_unsure(),
        one_agent(),
        None,
    );
    type_in(&p, "click the thing then open notes").await;
    until(|| {
        p.ui.rec
            .marks()
            .iter()
            .any(|m| matches!(m, Mark::Badges { .. }))
    })
    .await;
    type_in(&p, "never mind").await;
    idle(&p).await;
    assert_eq!(opened(&p.fake), vec!["Notes".to_string()], "it went on");
    let st = status(&p);
    let outs: Vec<&StepOutcome> = st.outcomes.iter().map(|(_, o)| o).collect();
    assert_eq!(outs[0], &StepOutcome::Asked { answered: false }, "{outs:?}");
    assert!(
        matches!(
            outs[1],
            StepOutcome::Done {
                action: ActionKind::Open,
                ..
            }
        ),
        "{outs:?}"
    );
    assert_eq!(st.agents[0].steps[0].status, StepStatus::Failed, "reported");
}

#[tokio::test(start_paused = true)]
async fn a_stuck_step_goes_on_to_an_independent_step() {
    // A real AXPress that changes nothing: the click is stuck, then Notes opens.
    let p = pilot_harness(
        with_apps(&["Mail", "Notes"]),
        true,
        picker(&[rule("save", "Save", "click")]),
        one_agent(),
        None,
    );
    type_in(&p, "click save then open notes").await;
    until(|| !stucks(&p.ui).is_empty()).await;
    send(
        &p,
        wingsuit_pilot::events::PilotEvent::Stuck {
            agent: "A".into(),
            reply: wingsuit_proto::messages::StuckReply::Skip,
        },
    )
    .await;
    idle(&p).await;
    assert_eq!(opened(&p.fake), vec!["Notes".to_string()]);
}

#[tokio::test(start_paused = true)]
async fn a_step_that_depends_on_a_skipped_ask_does_not_run() {
    // "then click reply" names no app of its own: it may need what the first step would have
    // done, so the plan stops there, as before.
    let p = pilot_harness(
        with_apps(&["Mail", "Notes"]),
        false,
        risky_unsure(),
        one_agent(),
        None,
    );
    type_in(&p, "click the thing then click reply").await;
    until(|| {
        p.ui.rec
            .marks()
            .iter()
            .any(|m| matches!(m, Mark::Badges { .. }))
    })
    .await;
    type_in(&p, "never mind").await;
    idle(&p).await;
    assert!(clicks(&p.fake).is_empty());
    assert_eq!(status(&p).outcomes.len(), 1, "{:?}", status(&p).outcomes);
}
