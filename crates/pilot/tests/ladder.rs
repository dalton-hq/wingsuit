//! The decide ladder never strands a task: rule → picker → Plan-role pick → vision → guesses →
//! ask. Each rung that is out (a vision miss, a cold model past its deadline, the picker down)
//! hands the step to the next one, and the bar says what is going on while a model thinks.
//!
//! Every test runs on paused tokio time with the fakes: no real app, mic, model or network.

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::*;
use wingsuit_decide::{DecideError, FakeDecider};
use wingsuit_hands::fake::FakeDriver;
use wingsuit_llm::fake::FakeLlm;
use wingsuit_pilot::agent::AgentInput;
use wingsuit_pilot::commit::Phase;
use wingsuit_pilot::config::PilotConfig;
use wingsuit_pilot::copy;
use wingsuit_pilot::step::{Intent, StepOutcome, run_step};
use wingsuit_proto::messages::{BarKind, Mark};
use wingsuit_proto::screen::{Rect, WindowInfo, WindowRef, WindowSnapshot};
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

/// A Chromium app's sparse tree: 13 buttons.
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

/// The number of `label` among the candidates for `text` in `snap`.
fn number_of(snap: &WindowSnapshot, text: &str, label: &str) -> u32 {
    let list = wingsuit_eyes::candidates::build(snap, text, None, 40);
    list.items
        .iter()
        .find(|c| {
            snap.elements
                .iter()
                .any(|e| e.idx == c.element_idx && e.label == label)
        })
        .unwrap()
        .n
}

/// The frame of `label` in `snap`.
fn frame_in(snap: &WindowSnapshot, label: &str) -> Rect {
    snap.elements
        .iter()
        .find(|e| e.label == label)
        .unwrap()
        .frame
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

/// Local models only (`privacy.local_only`): qwen for Plan, Holo for Deep.
fn local_router(local: Arc<dyn wingsuit_llm::LlmClient>) -> Arc<wingsuit_llm::router::LlmRouter> {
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

fn models(llm: &FakeLlm) -> Vec<String> {
    llm.requests().into_iter().map(|(m, _)| m).collect()
}

// ---------------------------------------------------------------- fix 1: the LLM pick after a vision miss

#[tokio::test(start_paused = true)]
async fn a_vision_miss_in_a_sparse_window_turns_to_the_llm_pick() {
    let text = "play my liked songs";
    let liked = number_of(&spotify(), text, "Liked Songs");
    let fake = spotify_driver();
    opens_sheet(&fake, &spotify(), "Liked Songs");
    let local = Arc::new(FakeLlm::new(vec![
        end_turn("{}"),
        end_turn(&format!(r#"{{"n": {liked}}}"#)),
    ]));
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
        matches!(&out, StepOutcome::Done { label, changed: true, .. } if label == "Liked Songs"),
        "{out:?}"
    );
    assert!(badges(&s).is_empty(), "no ask");
    let m = models(&local);
    assert_eq!(m.len(), 2, "vision, then the Plan role: {m:?}");
    assert_eq!(m[0], HOLO);
    assert_ne!(m[1], HOLO);
    assert_eq!(
        clicks(&s.fake),
        vec![token_in(&spotify(), "Liked Songs")],
        "the Plan role's pick, before any guess"
    );
    assert!(marks_named(&s.sink, names::DECIDE_GUESS).is_empty());
    let llm = marks_named(&s.sink, names::DECIDE_LLM);
    assert_eq!(llm.len(), 1);
    assert_eq!(llm[0].attrs["outcome"], "picked");
}

#[tokio::test(start_paused = true)]
async fn a_vision_pick_that_fails_its_check_turns_to_the_llm_pick() {
    let text = "play my liked songs";
    let liked = number_of(&spotify(), text, "Liked Songs");
    let fake = spotify_driver();
    // Vision points at Shuffle: a real AXPress that changes nothing.
    opens_sheet(&fake, &spotify(), "Liked Songs");
    let local = Arc::new(FakeLlm::new(vec![
        end_turn(&holo_at(frame_in(&spotify(), "Shuffle"))),
        end_turn(&format!(r#"{{"n": {liked}}}"#)),
    ]));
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
        matches!(&out, StepOutcome::Done { label, changed: true, .. } if label == "Liked Songs"),
        "{out:?}"
    );
    assert_eq!(
        clicks(&s.fake),
        vec![
            token_in(&spotify(), "Shuffle"),
            token_in(&spotify(), "Liked Songs")
        ]
    );
    assert_eq!(models(&local).len(), 2);
    assert!(badges(&s).is_empty(), "no ask");
}

// ---------------------------------------------------------------- fix 2: the blind floor once vision is out

#[tokio::test(start_paused = true)]
async fn a_very_unsure_pick_is_guessed_when_vision_finds_nothing() {
    // Kev at 0.1, vision answers nothing, the Plan role can't tell: two guesses, then the ask.
    let text = "play my liked songs";
    let local = Arc::new(FakeLlm::new(vec![
        end_turn("{}"),
        end_turn(r#"{"n": null}"#),
    ]));
    let s = llm_step_harness_with(
        spotify_driver(),
        true,
        unsure_picker(&[rule("liked", "Home", "click")], 0.1),
        PilotConfig::default(),
        Some(local_router(local.clone())),
        None,
    );
    leased(&s, SPOTIFY);
    let ctx = s.ctx.clone();
    let task = tokio::spawn(async move { run_step(&ctx, &spotify_win(), &intent(text)).await });
    until(|| !badges(&s).is_empty()).await;
    assert_eq!(
        clicks(&s.fake),
        vec![
            token_in(&spotify(), "Home"),
            token_in(&spotify(), "Liked Songs")
        ],
        "the picker's own, then one whose label matches the words"
    );
    assert_eq!(marks_named(&s.sink, names::DECIDE_GUESS).len(), 2);
    s.tx.send(AgentInput::Skip).await.unwrap();
    assert_eq!(task.await.unwrap(), StepOutcome::Asked { answered: false });
}

#[tokio::test(start_paused = true)]
async fn a_very_unsure_pick_is_guessed_when_vision_cannot_capture() {
    // Vision is configured, but the window can't be captured (`no_capture`): vision is out.
    let fake = spotify_driver();
    opens_sheet(&fake, &spotify(), "Home");
    fake.fail_on(
        "capture_png",
        wingsuit_hands::DriverError::Io("no pixels".into()),
    );
    let local = Arc::new(FakeLlm::new(vec![end_turn(r#"{"n": null}"#)]));
    let s = llm_step_harness_with(
        fake,
        true,
        unsure_picker(&[rule("liked", "Home", "click")], 0.1),
        PilotConfig::default(),
        Some(local_router(local.clone())),
        None,
    );
    leased(&s, SPOTIFY);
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
    let vision = marks_named(&s.sink, names::DECIDE_VISION);
    assert_eq!(vision[0].attrs["outcome"], "no_capture");
}

// ---------------------------------------------------------------- fix 3: risky words and the second guess

/// A window with an invitation's Decline button and two others.
fn invite_driver() -> Arc<FakeDriver> {
    let d = Arc::new(FakeDriver::default());
    let mut m = mail();
    m.elements = vec![
        el(0, "AXButton", "Accept", r(100.0, 20.0)),
        el(1, "AXButton", "Decline", r(200.0, 20.0)),
        el(2, "AXButton", "Maybe", r(300.0, 20.0)),
    ];
    d.add_window(m);
    d
}

#[tokio::test(start_paused = true)]
async fn an_unsure_decline_asks_and_is_never_guessed() {
    let s = step_harness(
        invite_driver(),
        true,
        unsure_picker(&[rule("decline", "Decline", "click")], 0.1),
        PilotConfig::default(),
    );
    let ctx = s.ctx.clone();
    let task =
        tokio::spawn(async move { run_step(&ctx, &mail_win(), &intent("decline it")).await });
    until(|| !badges(&s).is_empty()).await;
    assert!(clicks(&s.fake).is_empty(), "no guess");
    assert!(marks_named(&s.sink, names::DECIDE_GUESS).is_empty());
    s.tx.send(AgentInput::Skip).await.unwrap();
    assert_eq!(task.await.unwrap(), StepOutcome::Asked { answered: false });
}

#[tokio::test(start_paused = true)]
async fn a_sure_decline_counts_down_first() {
    let s = step_harness(
        invite_driver(),
        false,
        picker(&[rule("decline", "Decline", "click")]),
        PilotConfig::default(),
    );
    let out = run_step(&s.ctx, &mail_win(), &intent("decline it")).await;
    assert!(
        matches!(&out, StepOutcome::Done { label, .. } if label == "Decline"),
        "{out:?}"
    );
    assert_eq!(
        confirms(&s.ui),
        1,
        "a countdown, even with every category off"
    );
}

#[tokio::test(start_paused = true)]
async fn a_second_guess_needs_a_label_that_matches_the_words() {
    // No other button says anything like "thingamajig": one guess (the picker's own), then ask.
    let s = step_harness(
        mail_driver(),
        true,
        unsure_picker(&[rule("thingamajig", "Flag", "click")], 0.1),
        PilotConfig::default(),
    );
    let ctx = s.ctx.clone();
    let task =
        tokio::spawn(
            async move { run_step(&ctx, &mail_win(), &intent("press the thingamajig")).await },
        );
    until(|| !badges(&s).is_empty()).await;
    assert_eq!(clicks(&s.fake), vec![token_of("Flag")]);
    assert_eq!(marks_named(&s.sink, names::DECIDE_GUESS).len(), 1);
    s.tx.send(AgentInput::Skip).await.unwrap();
    assert_eq!(task.await.unwrap(), StepOutcome::Asked { answered: false });
}

// ---------------------------------------------------------------- fix 7: the picker down is not the end

/// A picker that is not running: every request is refused.
fn kev_down() -> FakeDecider {
    FakeDecider::new(|_| Err(DecideError::Unavailable("connection refused".into())))
}

#[tokio::test(start_paused = true)]
async fn with_the_picker_down_the_llm_pick_finishes_the_step() {
    let text = "click reply";
    let reply = number_of(&mail(), text, "Reply");
    let llm = Arc::new(FakeLlm::new(vec![end_turn(&format!(
        r#"{{"n": {reply}}}"#
    ))]));
    let s = llm_step_harness(
        mail_driver(),
        kev_down(),
        PilotConfig::default(),
        Some(local_router(llm.clone())),
        None,
    );
    let out = run_step(&s.ctx, &mail_win(), &intent(text)).await;
    assert!(
        matches!(&out, StepOutcome::Done { label, .. } if label == "Reply"),
        "{out:?}"
    );
    assert_eq!(clicks(&s.fake), vec![token_of("Reply")]);
    // The notice still goes up: the user should still start the picker.
    let notice = copy::missing("Kev", "Run wingsuit models up.");
    assert!(
        bars(&s.ui)
            .iter()
            .any(|b| b.kind == BarKind::Waiting && b.text == notice),
        "{:?}",
        bars(&s.ui)
    );
}

#[tokio::test(start_paused = true)]
async fn with_the_picker_down_and_no_llm_answer_the_step_waits_as_before() {
    let llm = Arc::new(FakeLlm::new(vec![end_turn(r#"{"n": null}"#)]));
    let s = llm_step_harness(
        mail_driver(),
        kev_down(),
        PilotConfig::default(),
        Some(local_router(llm.clone())),
        None,
    );
    let out = run_step(&s.ctx, &mail_win(), &intent("click reply")).await;
    assert_eq!(
        out,
        StepOutcome::Waiting(copy::missing("Kev", "Run wingsuit models up."))
    );
    assert!(clicks(&s.fake).is_empty());
    assert_eq!(llm.requests().len(), 1);
}

// ---------------------------------------------------------------- fix 4: deadlines and words while models think

/// An LLM that answers `text` only after `after`: a cold model loading.
struct Slow {
    after: Duration,
    text: &'static str,
    calls: std::sync::Mutex<Vec<String>>,
}

impl Slow {
    fn new(after: Duration, text: &'static str) -> Self {
        Self {
            after,
            text,
            calls: std::sync::Mutex::new(Vec::new()),
        }
    }
}

#[async_trait::async_trait]
impl wingsuit_llm::LlmClient for Slow {
    async fn complete(
        &self,
        model: &str,
        _req: &wingsuit_llm::LlmRequest,
    ) -> Result<wingsuit_llm::LlmResponse, wingsuit_llm::LlmError> {
        self.calls.lock().unwrap().push(model.to_string());
        tokio::time::sleep(self.after).await;
        end_turn(self.text)
    }

    async fn stream(
        &self,
        model: &str,
        req: &wingsuit_llm::LlmRequest,
        _tx: tokio::sync::mpsc::Sender<wingsuit_llm::LlmEvent>,
    ) -> Result<wingsuit_llm::LlmResponse, wingsuit_llm::LlmError> {
        self.complete(model, req).await
    }

    fn provider(&self) -> &'static str {
        "slow"
    }
}

#[test]
fn model_deadlines_default_to_ten_and_twenty_seconds() {
    let cfg = PilotConfig::default();
    assert_eq!(cfg.llm_pick_timeout_ms, 10_000);
    assert_eq!(cfg.vision_timeout_ms, 20_000);
}

#[tokio::test(start_paused = true)]
async fn a_slow_llm_pick_gives_way_at_its_deadline_and_the_bar_says_so() {
    // Mail is not leased, so vision can't look: past the pick's deadline the step guesses.
    let fake = mail_driver();
    let slow = Arc::new(Slow::new(Duration::from_secs(120), r#"{"n": 1}"#));
    let s = llm_step_harness(
        fake,
        unsure_picker(&[rule("reply", "Reply", "click")], 0.3),
        PilotConfig::default(),
        Some(local_router(slow.clone())),
        None,
    );
    let start = tokio::time::Instant::now();
    let out = tokio::time::timeout(
        ms(120_000),
        run_step(&s.ctx, &mail_win(), &intent("click reply")),
    )
    .await
    .expect("it waited on an ask");
    let took = start.elapsed();
    assert!(
        matches!(&out, StepOutcome::Done { label, .. } if label == "Reply"),
        "{out:?}"
    );
    assert!(
        took >= Duration::from_secs(10) && took < Duration::from_secs(15),
        "{took:?}"
    );
    assert!(
        bars(&s.ui)
            .iter()
            .any(|b| b.kind == BarKind::Thinking && b.text == copy::THINKING_IT_OVER),
        "{:?}",
        bars(&s.ui)
    );
    assert_eq!(copy::THINKING_IT_OVER, "Thinking it over\u{2026}");
    let llm = marks_named(&s.sink, names::DECIDE_LLM);
    assert_eq!(llm[0].attrs["outcome"], "timeout");
}

#[tokio::test(start_paused = true)]
async fn a_slow_vision_call_gives_way_at_its_deadline_and_the_bar_says_so() {
    let fake = spotify_driver();
    opens_sheet(&fake, &spotify(), "Home");
    let slow = Arc::new(Slow::new(Duration::from_secs(300), r#"{"n": null}"#));
    let s = llm_step_harness_with(
        fake,
        true,
        unsure_picker(&[rule("liked", "Home", "click")], 0.1),
        PilotConfig::default(),
        Some(local_router(slow.clone())),
        None,
    );
    leased(&s, SPOTIFY);
    let start = tokio::time::Instant::now();
    let out = tokio::time::timeout(
        ms(120_000),
        run_step(&s.ctx, &spotify_win(), &intent("play my liked songs")),
    )
    .await
    .expect("it waited on an ask");
    let took = start.elapsed();
    assert!(
        matches!(&out, StepOutcome::Done { label, .. } if label == "Home"),
        "{out:?}"
    );
    // Vision's 20 s, then the Plan pick's 10 s, then the guess.
    assert!(
        took >= Duration::from_secs(30) && took < Duration::from_secs(40),
        "{took:?}"
    );
    assert!(
        bars(&s.ui)
            .iter()
            .any(|b| b.kind == BarKind::Thinking && b.text == copy::LOOKING_AT_SCREEN),
        "{:?}",
        bars(&s.ui)
    );
    assert_eq!(copy::LOOKING_AT_SCREEN, "Looking at the screen\u{2026}");
    let vision = marks_named(&s.sink, names::DECIDE_VISION);
    assert_eq!(vision[0].attrs["outcome"], "timeout");
}

// ---------------------------------------------------------------- fix 5: a step in a closed app opens it

const NUMBERS: WindowRef = WindowRef {
    pid: 9,
    window_id: 90,
};

/// Numbers' first window, as it comes up after a cold launch.
fn numbers() -> WindowSnapshot {
    WindowSnapshot {
        info: info(
            NUMBERS,
            "Numbers",
            "com.apple.iWork.Numbers",
            "Untitled",
            false,
        ),
        elements: vec![
            // Buttons here: menu-bar items are the menu rule's business, not this one's.
            el(30, "AXButton", "File", r(40.0, 0.0)),
            el(31, "AXButton", "Edit", r(90.0, 0.0)),
            el(32, "AXButton", "Table", r(200.0, 60.0)),
        ],
        t_ns: 1,
    }
}

fn opened(d: &FakeDriver) -> Vec<String> {
    d.calls()
        .into_iter()
        .filter_map(|c| match c {
            wingsuit_hands::fake::DriverCall::OpenApp { app, .. } => Some(app),
            _ => None,
        })
        .collect()
}

#[tokio::test(start_paused = true)]
async fn a_step_in_an_app_that_is_not_running_opens_it_first() {
    // Mail is in front; Numbers is installed but not running. Its window comes 2 s after launch.
    let fake = mail_driver();
    fake.set_apps(vec!["Mail".into(), "Numbers".into()]);
    fake.on_open(
        "Numbers",
        wingsuit_hands::fake::OnOpen::Later {
            snapshot: numbers(),
            after: Duration::from_secs(2),
        },
    );
    let p = pilot_harness(
        fake,
        false,
        picker(&[rule("file", "File", "click")]),
        PilotConfig::default(),
        None,
    );
    type_in(&p, "click File in Numbers").await;
    idle(&p).await;
    assert_eq!(
        opened(&p.fake),
        vec!["Numbers".to_string()],
        "in the background"
    );
    assert_eq!(
        clicks(&p.fake),
        vec![token_in(&numbers(), "File")],
        "in Numbers' window, never Mail's"
    );
    let st = status(&p);
    let outs: Vec<&StepOutcome> = st.outcomes.iter().map(|(_, o)| o).collect();
    assert!(
        matches!(outs.last(), Some(StepOutcome::Done { label, .. }) if label == "File"),
        "{outs:?}"
    );
    let not_open = copy::not_open("Numbers");
    assert!(
        !p.ui.rec.bars().iter().any(|b| b.text == not_open),
        "no \"say open Numbers first\""
    );
}

#[tokio::test(start_paused = true)]
async fn a_closed_app_that_never_opens_ends_the_step_plainly() {
    let fake = mail_driver();
    fake.set_apps(vec!["Mail".into(), "Numbers".into()]);
    fake.fail_on(
        "open_app",
        wingsuit_hands::DriverError::NotFound("Numbers didn't start".into()),
    );
    let p = pilot_harness(
        fake,
        false,
        picker(&[rule("file", "File", "click")]),
        PilotConfig::default(),
        None,
    );
    type_in(&p, "click File in Numbers").await;
    idle(&p).await;
    assert!(clicks(&p.fake).is_empty(), "never in another app's window");
    let st = status(&p);
    assert_eq!(
        st.outcomes.last().unwrap().1,
        StepOutcome::Failed(copy::didnt_open("Numbers"))
    );
}

// ---------------------------------------------------------------- the words while models think, with two agents

#[tokio::test(start_paused = true)]
async fn with_two_agents_a_thinking_agent_shows_in_the_joint_bar() {
    let fake = mail_driver();
    let mut nums = numbers();
    nums.elements
        .push(el(33, "AXButton", "Update totals", r(300.0, 60.0)));
    fake.add_window(nums);
    let slow = Arc::new(Slow::new(Duration::from_secs(120), r#"{"n": null}"#));
    let (_tx, rx) = tokio::sync::watch::channel(local_router(slow.clone()));
    let p = llm_pilot_harness(
        fake,
        unsure_picker(
            &[
                rule("dana", "Reply", "click"),
                rule("totals", "Update totals", "click"),
            ],
            0.3,
        ),
        PilotConfig::default(),
        rx,
    );
    type_in(&p, "reply to Dana in Mail, then update totals in Numbers").await;
    until(|| {
        p.ui.rec.bars().iter().any(|b| {
            b.kind == BarKind::Agents
                && b.text
                    .contains(&format!("A {}", copy::THINKING_IT_OVER.to_lowercase()))
        })
    })
    .await;
    assert!(
        !p.ui
            .rec
            .bars()
            .iter()
            .any(|b| b.kind == BarKind::Thinking && b.text == copy::THINKING_IT_OVER),
        "never one agent's bar over the group's"
    );
    idle(&p).await;
}
