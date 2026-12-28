//! Mid-task corrections: words the user says after speaking over a running task loop join
//! that loop's goal. They never wait in the queue as a new request that runs after it.
//!
//! Hermetic: a scripted LLM whose turns read the goal they are sent, a `FakeDriver` editor
//! with Bigger and Smaller buttons, a picker that is never asked, and paused time.

mod common;

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use common::*;
use serde_json::json;
use tokio::sync::mpsc::Sender;
use wingsuit_hands::fake::{DriverCall, FakeDriver};
use wingsuit_llm::{LlmClient, LlmError, LlmEvent, LlmRequest, LlmResponse, Part, StopReason};
use wingsuit_pilot::config::{ListenMode, PilotConfig};
use wingsuit_pilot::events::PilotEvent;
use wingsuit_proto::clock::now_ns;
use wingsuit_proto::messages::{ActivityKind, AgentState};
use wingsuit_proto::screen::{Rect, WindowRef, WindowSnapshot};
use wingsuit_trace::names;

// ---------------------------------------------------------------- a scripted loop model

type Turn = Box<dyn Fn(&str) -> String + Send + Sync>;

/// Answers each task-loop call with the next scripted turn, after that turn's delay. A turn
/// reads the user text it was sent. Calls of other roles find nothing.
struct ScriptLlm {
    turns: Mutex<VecDeque<(Duration, Turn)>>,
    seen: Mutex<Vec<String>>,
}

impl ScriptLlm {
    fn slow(turns: Vec<(Duration, Turn)>) -> Arc<Self> {
        Arc::new(Self {
            turns: Mutex::new(turns.into()),
            seen: Mutex::new(Vec::new()),
        })
    }

    /// The user text of every task-loop call so far, in order.
    fn seen(&self) -> Vec<String> {
        self.seen.lock().unwrap().clone()
    }
}

fn last_text(req: &LlmRequest) -> String {
    req.messages
        .last()
        .map(|m| {
            m.parts
                .iter()
                .filter_map(|p| match p {
                    Part::Text(t) => Some(t.as_str()),
                    Part::ImagePng(_) => None,
                })
                .collect()
        })
        .unwrap_or_default()
}

#[async_trait]
impl LlmClient for ScriptLlm {
    async fn complete(&self, _model: &str, req: &LlmRequest) -> Result<LlmResponse, LlmError> {
        let looped = req.system.starts_with(wingsuit_pilot::drive::DRIVE_PROMPT)
            || req
                .system
                .starts_with(wingsuit_pilot::drive::LOCAL_DRIVE_PROMPT);
        if !looped {
            return Ok(answer("{}".into()));
        }
        let text = last_text(req);
        self.seen.lock().unwrap().push(text.clone());
        let next = self.turns.lock().unwrap().pop_front();
        let Some((delay, turn)) = next else {
            return Err(LlmError::Http("ScriptLlm: no turn left".into()));
        };
        tokio::time::sleep(delay).await;
        Ok(answer(turn(&text)))
    }

    async fn stream(
        &self,
        model: &str,
        req: &LlmRequest,
        _tx: Sender<LlmEvent>,
    ) -> Result<LlmResponse, LlmError> {
        self.complete(model, req).await
    }

    fn provider(&self) -> &'static str {
        "script"
    }
}

fn answer(text: String) -> LlmResponse {
    LlmResponse {
        text,
        stop: StopReason::EndTurn,
        input_tokens: 10,
        cached_tokens: 0,
        output_tokens: 5,
        answered_by: None,
    }
}

fn turn(note: &str, actions: Vec<serde_json::Value>, done: bool) -> serde_json::Value {
    json!({"note": note, "actions": actions, "done": done, "answer": null, "ask": null})
}

fn click(n: u64) -> serde_json::Value {
    json!({"do": "click", "n": n, "text": null, "keys": null, "path": null, "app": null, "dir": null})
}

/// The number the observation gives the element labelled `label`.
fn n_of(seen: &str, label: &str) -> u64 {
    seen.lines()
        .find(|l| {
            l.contains(&format!("\"{label}\""))
                && l.split('.')
                    .next()
                    .is_some_and(|n| n.trim().parse::<u64>().is_ok())
        })
        .and_then(|l| l.split('.').next())
        .and_then(|n| n.trim().parse().ok())
        .unwrap_or_else(|| panic!("no {label} in:\n{seen}"))
}

/// Clicks Smaller once the goal it is sent says so, else Bigger.
fn resize() -> Turn {
    Box::new(|seen: &str| {
        let label = if seen.contains("make it smaller") {
            "Smaller"
        } else {
            "Bigger"
        };
        turn("Changing the size", vec![click(n_of(seen, label))], false).to_string()
    })
}

fn finished() -> Turn {
    let text = turn("Done", vec![], true).to_string();
    Box::new(move |_| text.clone())
}

// ---------------------------------------------------------------- an editor

const EDITOR: WindowRef = WindowRef {
    pid: 3,
    window_id: 30,
};
const BIGGER: &str = "m:0";
const SMALLER: &str = "m:1";

/// A Notes-like window with a note and buttons that make its text bigger or smaller.
fn editor() -> WindowSnapshot {
    let mut body = el(
        2,
        "AXTextArea",
        "Note",
        Rect {
            x: 200.0,
            y: 100.0,
            w: 500.0,
            h: 400.0,
        },
    );
    body.value = Some("Old note".into());
    WindowSnapshot {
        info: info(EDITOR, "Notes", "com.apple.Notes", "Notes", true),
        elements: vec![
            el(0, "AXButton", "Bigger", r(500.0, 10.0)),
            el(1, "AXButton", "Smaller", r(600.0, 10.0)),
            body,
        ],
        t_ns: 1,
    }
}

/// A pilot with the editor in front (Mail behind it) and `llm` as its local task-loop model.
fn pilot(llm: Arc<ScriptLlm>, cfg: PilotConfig, decider: wingsuit_decide::FakeDecider) -> P {
    let fake = mail_driver();
    fake.add_window(editor());
    let mut m = mail();
    m.info.focused = false;
    fake.add_window(m);
    fake.on_click(BIGGER, |s| s.info.title = "Notes (bigger)".into());
    fake.on_click(SMALLER, |s| s.info.title = "Notes (smaller)".into());
    let router = llm_router(
        Arc::new(wingsuit_llm::fake::FakeLlm::new(vec![])),
        llm,
        false,
    );
    let (tx, rx) = tokio::sync::watch::channel(router);
    std::mem::forget(tx);
    llm_pilot_harness(fake, decider, cfg, rx)
}

/// The editor's buttons that were clicked, in order.
fn clicked(fake: &FakeDriver) -> Vec<String> {
    fake.calls()
        .into_iter()
        .filter_map(|c| match c {
            DriverCall::Click { target, .. } if target.win == EDITOR => Some(target.token),
            _ => None,
        })
        .collect()
}

/// Starts "bump the font up a bit" and speaks over the loop while it plans its first step.
async fn interrupt(p: &P, llm: &ScriptLlm) {
    type_in(p, "bump the font up a bit").await;
    until(|| llm.seen().len() == 1).await;
    send(p, PilotEvent::BargeIn { t_ns: now_ns() }).await;
}

/// A first plan that is still thinking when the user speaks, then two fast ones.
fn script() -> Arc<ScriptLlm> {
    ScriptLlm::slow(vec![
        (Duration::from_secs(5), resize()),
        (Duration::ZERO, resize()),
        (Duration::ZERO, finished()),
    ])
}

/// The same, after a first step that landed: from there on the window is one the loop works in.
fn script_after_a_step() -> Arc<ScriptLlm> {
    ScriptLlm::slow(vec![
        (Duration::ZERO, resize()),
        (Duration::from_secs(5), resize()),
        (Duration::ZERO, resize()),
        (Duration::ZERO, finished()),
    ])
}

// ---------------------------------------------------------------- corrections

#[tokio::test(start_paused = true)]
async fn only_an_accepted_correction_changes_the_panel_goal() {
    let delay = Duration::from_secs(5);
    let llm = ScriptLlm::slow(vec![
        (delay, resize()),
        (delay, resize()),
        (Duration::ZERO, finished()),
    ]);
    let p = pilot(llm.clone(), PilotConfig::default(), picker(&[]));
    say(&p, 1, "Update my note").await;
    until(|| llm.seen().len() == 1).await;
    let goal = || status(&p).progress_panel().agents[0].goal.clone();
    assert_eq!(goal().as_deref(), Some("Update a note"));
    panel_text(&p, "Actually, format the text").await;
    until(|| llm.seen().len() == 2).await;
    assert_eq!(goal().as_deref(), Some("Format text"));
    idle(&p).await;
    assert_eq!(goal(), None);
}

/// Breaks if a correction spoken over a running loop waits in the queue as a new request
/// instead of reaching the loop's goal.
#[tokio::test(start_paused = true)]
async fn words_said_over_a_running_loop_join_its_goal() {
    let llm = script();
    let p = pilot(llm.clone(), PilotConfig::default(), picker(&[]));
    interrupt(&p, &llm).await;
    say(&p, 2, "actually make it smaller").await;
    idle(&p).await;

    let seen = llm.seen();
    assert!(
        seen.get(1)
            .is_some_and(|s| s.contains("actually make it smaller")),
        "the loop's next plan never saw the correction: {seen:#?}"
    );
    assert_eq!(
        clicked(&p.fake),
        vec![SMALLER],
        "only the corrected step ran"
    );
    let outcomes = status(&p).outcomes;
    assert!(
        outcomes
            .iter()
            .all(|(said, _)| said != "actually make it smaller"),
        "the correction also ran as a request of its own: {outcomes:#?}"
    );
}

/// Breaks if the loop sits out a wait for words on screen while the user is telling it something else.
#[tokio::test(start_paused = true)]
async fn words_said_while_the_loop_waits_for_the_screen_end_the_wait() {
    let wait: Turn = Box::new(|_| {
        let wait = json!({"do": "wait", "text": "Export finished"});
        turn("Waiting", vec![wait], false).to_string()
    });
    let llm = ScriptLlm::slow(vec![
        (Duration::ZERO, wait),
        (Duration::ZERO, resize()),
        (Duration::ZERO, finished()),
    ]);
    let p = pilot(llm.clone(), PilotConfig::default(), picker(&[]));
    type_in(&p, "bump the font up a bit").await;
    until(|| llm.seen().len() == 1).await;
    // The words never show, so the wait has most of its 30 s left.
    tokio::time::sleep(ms(2_000)).await;
    assert_eq!(llm.seen().len(), 1, "still waiting");
    send(&p, PilotEvent::BargeIn { t_ns: now_ns() }).await;
    say(&p, 2, "actually make it smaller").await;
    let said = tokio::time::Instant::now();
    // The last two turns can both run between two polls.
    until(|| llm.seen().len() >= 2).await;
    assert!(
        said.elapsed() < Duration::from_secs(5),
        "{:?}",
        said.elapsed()
    );
    idle(&p).await;
    assert!(llm.seen()[1].contains("actually make it smaller"));
    assert_eq!(clicked(&p.fake), vec![SMALLER]);
}

/// Breaks if, while the pilot always listens, words the user says to someone else in the room
/// join the loop's goal before the pilot has checked that they were for it.
#[tokio::test(start_paused = true)]
async fn always_listening_words_for_someone_else_never_reach_the_loop() {
    let llm = script();
    let cfg = PilotConfig {
        listen_mode: ListenMode::Always,
        ..PilotConfig::default()
    };
    let not_for_me = Tune {
        for_me: 0.01,
        ..Tune::default()
    };
    let p = pilot(llm.clone(), cfg, picker_tuned(&[], not_for_me));
    interrupt(&p, &llm).await;
    say(&p, 2, "sure, I'll make it smaller for you later").await;
    idle(&p).await;

    let seen = llm.seen();
    assert!(
        seen.iter().all(|s| !s.contains("make it smaller")),
        "words for someone else reached the loop: {seen:#?}"
    );
    assert_eq!(
        clicked(&p.fake),
        vec![BIGGER],
        "the loop kept the user's own goal"
    );
}

/// Breaks if Always listening, unable to tell whether words were for it, names its model server
/// or a Terminal command on the pill instead of saying what was lost, plainly.
#[tokio::test(start_paused = true)]
async fn always_listening_that_cannot_check_words_says_so_plainly() {
    use wingsuit_decide::{DecideError, FakeDecider};
    use wingsuit_pilot::copy::{ALWAYS_DOWN, ALWAYS_SLOW};
    for (err, want) in [
        (
            DecideError::Unavailable("connection refused".into()),
            ALWAYS_DOWN,
        ),
        (DecideError::Timeout, ALWAYS_SLOW),
    ] {
        let cfg = PilotConfig {
            listen_mode: ListenMode::Always,
            ..PilotConfig::default()
        };
        let down = FakeDecider::new(move |_| Err(err.clone()));
        let llm = script();
        let p = pilot(llm.clone(), cfg, down);
        say(&p, 1, "make the font bigger").await;
        idle(&p).await;
        let texts: Vec<String> = bars(&p.ui).into_iter().map(|b| b.text).collect();
        assert!(texts.iter().any(|t| t == want), "{texts:#?}");
        assert!(llm.seen().is_empty(), "unchecked words reached the loop");
    }
}

/// Breaks if words the loop took but never read (it ran out of turns while the user spoke)
/// are dropped instead of running as a request of their own, as they did before.
#[tokio::test(start_paused = true)]
async fn words_the_loop_never_read_run_as_their_own_request() {
    let llm = ScriptLlm::slow(vec![
        (Duration::ZERO, resize()),
        (Duration::ZERO, resize()),
        (Duration::ZERO, finished()),
    ]);
    let mut cfg = PilotConfig::default();
    cfg.drive.max_turns = 1;
    let p = pilot(llm.clone(), cfg, picker(&[]));
    // The loop's only click is still landing when the user speaks over it.
    p.fake.set_latency_for("click", Duration::from_secs(3));
    type_in(&p, "bump the font up a bit").await;
    until(|| clicked(&p.fake).len() == 1).await;
    send(&p, PilotEvent::BargeIn { t_ns: now_ns() }).await;
    say(&p, 2, "actually make it smaller").await;
    idle(&p).await;

    let outcomes = status(&p).outcomes;
    assert!(
        outcomes
            .iter()
            .any(|(said, _)| said == "actually make it smaller"),
        "the words never ran: {outcomes:#?}"
    );
}

/// Breaks if words the loop took are lost when it stops before any plan read them (here its
/// next plan fails): they run as a request of their own, as words it never took do.
#[tokio::test(start_paused = true)]
async fn words_the_loop_took_but_never_planned_with_run_as_their_own_request() {
    // The first plan is still thinking when the user speaks, and there is no second.
    let llm = ScriptLlm::slow(vec![(Duration::from_secs(5), resize())]);
    let p = pilot(llm.clone(), PilotConfig::default(), picker(&[]));
    interrupt(&p, &llm).await;
    say(&p, 2, "actually make it smaller").await;
    idle(&p).await;

    let seen = llm.seen();
    assert!(
        seen.get(1)
            .is_some_and(|s| s.contains("They added: actually make it smaller")),
        "the loop never took the words: {seen:#?}"
    );
    let outcomes = status(&p).outcomes;
    assert!(
        outcomes
            .iter()
            .any(|(said, _)| said == "actually make it smaller"),
        "the words never ran: {outcomes:#?}"
    );
}

/// Starts "bump the font up a bit" with its first click still landing (3 s) on return.
async fn clicking(p: &P) {
    p.fake.set_latency_for("click", Duration::from_secs(3));
    type_in(p, "bump the font up a bit").await;
    until(|| clicked(&p.fake).len() == 1).await;
}

/// Breaks if words the loop took but never read still run after the user said stop.
#[tokio::test(start_paused = true)]
async fn stop_drops_words_the_loop_never_read() {
    let llm = script();
    let p = pilot(llm.clone(), PilotConfig::default(), picker(&[]));
    clicking(&p).await;
    send(&p, PilotEvent::BargeIn { t_ns: now_ns() }).await;
    say(&p, 2, "actually make it smaller").await;
    send(&p, PilotEvent::BargeIn { t_ns: now_ns() }).await;
    say(&p, 3, "stop").await;
    idle(&p).await;

    let outcomes = status(&p).outcomes;
    assert!(
        outcomes
            .iter()
            .all(|(said, _)| said != "actually make it smaller"),
        "the words ran after stop: {outcomes:#?}"
    );
    assert_eq!(clicked(&p.fake), vec![BIGGER], "nothing ran after stop");
}

/// Breaks if words the loop took still run after the user said stop: handed back unheard by a
/// stopped loop, they are dropped like words it never took.
#[tokio::test(start_paused = true)]
async fn stop_drops_words_the_loop_took_but_never_planned_with() {
    let llm = ScriptLlm::slow(vec![
        (Duration::from_secs(5), resize()),
        (Duration::from_secs(5), resize()),
    ]);
    let p = pilot(llm.clone(), PilotConfig::default(), picker(&[]));
    interrupt(&p, &llm).await;
    say(&p, 2, "actually make it smaller").await;
    // The plan that reads the words is still thinking when the user says stop.
    until(|| llm.seen().len() == 2).await;
    send(&p, PilotEvent::BargeIn { t_ns: now_ns() }).await;
    say(&p, 3, "stop").await;
    idle(&p).await;

    let seen = llm.seen();
    assert!(
        seen.get(1)
            .is_some_and(|s| s.contains("They added: actually make it smaller")),
        "the loop never took the words: {seen:#?}"
    );
    let outcomes = status(&p).outcomes;
    assert!(
        outcomes
            .iter()
            .all(|(said, _)| said != "actually make it smaller"),
        "the words ran after stop: {outcomes:#?}"
    );
    assert!(clicked(&p.fake).is_empty(), "nothing ran after stop");
}

/// Breaks if words said over a stopped loop that is still winding down go to that loop, which
/// never reads them, instead of running as a request of their own.
#[tokio::test(start_paused = true)]
async fn words_said_over_a_stopped_loop_run_as_their_own_request() {
    let llm = script();
    let p = pilot(llm.clone(), PilotConfig::default(), picker(&[]));
    clicking(&p).await;
    say(&p, 2, "stop").await;
    send(&p, PilotEvent::BargeIn { t_ns: now_ns() }).await;
    say(&p, 3, "actually make it smaller").await;
    idle(&p).await;

    let outcomes = status(&p).outcomes;
    assert!(
        outcomes
            .iter()
            .any(|(said, _)| said == "actually make it smaller"),
        "the words never ran: {outcomes:#?}"
    );
}

/// Breaks if the loop's question forgets a correction: the reply must go on with the goal as
/// corrected, not as first said.
#[tokio::test(start_paused = true)]
async fn a_reply_to_the_loops_question_keeps_the_correction() {
    let mut ask = turn("Checking", vec![], false);
    ask["ask"] = json!("How much smaller?");
    let ask = ask.to_string();
    let llm = ScriptLlm::slow(vec![
        (Duration::from_secs(5), resize()),
        // The loop holds its first question once: the model asks it twice.
        (Duration::ZERO, {
            let ask = ask.clone();
            Box::new(move |_| ask.clone())
        }),
        (Duration::ZERO, Box::new(move |_| ask.clone())),
        (ms(100), resize()),
        (Duration::ZERO, finished()),
    ]);
    let p = pilot(llm.clone(), PilotConfig::default(), picker(&[]));
    interrupt(&p, &llm).await;
    say(&p, 2, "actually make it smaller").await;
    until(|| llm.seen().len() == 3).await;
    idle(&p).await;
    type_in(&p, "two sizes").await;
    until(|| llm.seen().len() == 4).await;
    let panel = status(&p).progress_panel();
    assert_eq!(panel.agents[0].goal.as_deref(), Some("Reduce the size"));
    idle(&p).await;

    let seen = llm.seen();
    assert!(
        seen.get(3)
            .is_some_and(|s| s.contains("actually make it smaller")
                && s.contains("They answered: two sizes")),
        "the reply lost the correction: {seen:#?}"
    );
    assert_eq!(clicked(&p.fake), vec![SMALLER]);
}

// ---------------------------------------------------------------- typed corrections

/// Text the user sends from the panel's field.
async fn panel_text(p: &P, text: &str) {
    send(
        p,
        PilotEvent::UserTask {
            text: text.into(),
            t_ns: now_ns(),
        },
    )
    .await;
}

/// Breaks if text typed into the panel over the user's running loop waits in the queue as a
/// task of its own instead of joining the loop's goal, or if the plan the loop was making
/// without it still acts.
#[tokio::test(start_paused = true)]
async fn text_typed_in_the_panel_over_a_running_loop_joins_its_goal() {
    let llm = script();
    let p = pilot(llm.clone(), PilotConfig::default(), picker(&[]));
    type_in(&p, "bump the font up a bit").await;
    // The first plan is still thinking when the user sends the correction.
    until(|| llm.seen().len() == 1).await;
    panel_text(&p, "actually make it smaller").await;
    idle(&p).await;

    let seen = llm.seen();
    assert!(
        seen.get(1)
            .is_some_and(|s| s.contains("They added: actually make it smaller")),
        "the loop's next plan never saw the correction: {seen:#?}"
    );
    assert_eq!(
        clicked(&p.fake),
        vec![SMALLER],
        "only the corrected step ran"
    );
    let outcomes = status(&p).outcomes;
    assert!(
        outcomes
            .iter()
            .all(|(said, _)| said != "actually make it smaller"),
        "the correction also ran as a request of its own: {outcomes:#?}"
    );
}

/// Breaks if text typed on the older typed channel over the user's running loop waits in the
/// queue instead of joining the loop's goal, as panel text does.
#[tokio::test(start_paused = true)]
async fn text_typed_over_a_running_loop_joins_its_goal() {
    let llm = script();
    let p = pilot(llm.clone(), PilotConfig::default(), picker(&[]));
    type_in(&p, "bump the font up a bit").await;
    until(|| llm.seen().len() == 1).await;
    type_in(&p, "actually make it smaller").await;
    idle(&p).await;

    assert_eq!(clicked(&p.fake), vec![SMALLER], "{:#?}", llm.seen());
    let outcomes = status(&p).outcomes;
    assert!(
        outcomes
            .iter()
            .all(|(said, _)| said != "actually make it smaller"),
        "the correction also ran as a request of its own: {outcomes:#?}"
    );
}

/// The person's own `kind` of input lands in the editor.
async fn use_the_editor(p: &P, kind: ActivityKind) {
    send(
        p,
        PilotEvent::Activity {
            win: EDITOR,
            kind,
            x: 1.0,
            y: 1.0,
            t_ns: now_ns(),
        },
    )
    .await;
}

/// A click in a window the loop has only looked at takes nothing from it: the person goes on
/// with their own work where they asked from. The loop never pauses for it; it reads the window
/// again, since the click may have changed what it planned on.
#[tokio::test(start_paused = true)]
async fn a_click_in_a_window_the_loop_only_looked_at_pauses_nothing() {
    let llm = ScriptLlm::slow(vec![
        (Duration::from_secs(5), resize()),
        (Duration::ZERO, finished()),
    ]);
    let p = pilot(llm.clone(), PilotConfig::default(), picker(&[]));
    type_in(&p, "bump the font up a bit").await;
    until(|| llm.seen().len() == 1).await;
    // Only a fresh read between user input and the planned click can validate the target.
    let before = p.fake.calls().len();
    use_the_editor(&p, ActivityKind::MouseDown).await;
    idle(&p).await;

    assert!(
        !p.ui.rec.bars().iter().any(|b| b.text.contains("paused")),
        "{:#?}",
        p.ui.rec.bars()
    );
    assert_eq!(clicked(&p.fake), vec![BIGGER], "the step ran once");
    let calls = p.fake.calls();
    let rechecked = calls[before..]
        .iter()
        .take_while(|call| !matches!(call, DriverCall::Click { .. }))
        .any(|call| matches!(call, DriverCall::Snapshot { win: EDITOR, .. }));
    assert!(rechecked, "read the editor again before clicking");
    assert_eq!(llm.seen().len(), 2, "kept the plan for the same button");
}

/// Clicks and keys in a window the loop has already worked in hold nothing.
/// The loop reads the window again and goes on without a Resume.
#[tokio::test(start_paused = true)]
async fn using_a_window_the_loop_works_in_pauses_nothing() {
    // A click and a key are both the person's own work.
    for kind in [ActivityKind::MouseDown, ActivityKind::KeyDown] {
        // The second step is planned while the person works in the same window.
        let smaller: Turn = Box::new(|seen: &str| {
            let step = click(n_of(seen, "Smaller"));
            turn("Changing the size", vec![step], false).to_string()
        });
        let llm = ScriptLlm::slow(vec![
            (Duration::ZERO, resize()),
            (Duration::from_secs(5), smaller),
            (Duration::ZERO, finished()),
        ]);
        let p = pilot(llm.clone(), PilotConfig::default(), picker(&[]));
        type_in(&p, "bump the font up a bit").await;
        until(|| llm.seen().len() == 2).await;
        use_the_editor(&p, kind).await;
        idle(&p).await;

        assert!(
            !p.ui.rec.bars().iter().any(|b| b.text.contains("paused")),
            "{kind:?}: {:#?}",
            p.ui.rec.bars()
        );
        assert_eq!(clicked(&p.fake), vec![BIGGER, SMALLER], "{kind:?}");
    }
}

/// A window the loop has left is free again, for the person and for the other agents.
#[tokio::test(start_paused = true)]
async fn a_window_the_loop_left_is_given_back() {
    // Works in the editor, then moves to Mail and thinks there.
    let to_mail: Turn = Box::new(|_| {
        let open = serde_json::json!({"do": "open", "app": "Mail"});
        turn("Opening Mail", vec![open], false).to_string()
    });
    let llm = ScriptLlm::slow(vec![
        (Duration::ZERO, resize()),
        (Duration::ZERO, to_mail),
        (Duration::from_secs(5), finished()),
    ]);
    let p = pilot(llm.clone(), PilotConfig::default(), picker(&[]));
    type_in(&p, "bump the font up a bit").await;
    until(|| llm.seen().len() == 3).await;

    let agents = p.pilot.agents();
    assert_eq!(agents.holder(MAIL).as_deref(), Some("A"));
    assert_eq!(agents.holder(EDITOR), None, "the editor is still held");
    idle(&p).await;
}

/// The run of the agent its card stands for, which Pause names.
fn seat(p: &P) -> u64 {
    status(p).agents[0].seat.expect("the loop is at work")
}

/// The user presses Pause on the loop's card.
async fn hold_the_loop(p: &P) {
    let pause = PilotEvent::Pause {
        agent: "A".into(),
        seat: seat(p),
    };
    send(p, pause).await;
    until(|| {
        status(p)
            .agents
            .iter()
            .any(|a| a.state == AgentState::Paused)
    })
    .await;
}

/// The loop has not moved while held, and the bar still says it is paused.
fn still_held(p: &P, llm: &ScriptLlm) {
    assert_eq!(clicked(&p.fake).len(), 1, "the loop went on while held");
    assert_eq!(llm.seen().len(), 2, "the loop planned while held");
    let bars = p.ui.rec.bars();
    assert_eq!(
        bars.last().map(|b| b.text.as_str()),
        Some("Agent A paused in Notes"),
        "the bar left the pause: {bars:#?}"
    );
}

/// Breaks if a correction typed while the user holds the loop paused lets the loop go on
/// before they resume it, or takes the paused bar down: the typed words wait for the loop, and
/// it stays paused.
#[tokio::test(start_paused = true)]
async fn text_typed_while_the_loop_is_paused_waits_for_resume() {
    let llm = script_after_a_step();
    let p = pilot(llm.clone(), PilotConfig::default(), picker(&[]));
    type_in(&p, "bump the font up a bit").await;
    until(|| llm.seen().len() == 2).await;
    hold_the_loop(&p).await;
    panel_text(&p, "actually make it smaller").await;
    tokio::time::sleep(Duration::from_secs(30)).await;

    still_held(&p, &llm);
    say(&p, 3, "keep going").await;
    idle(&p).await;

    assert_eq!(clicked(&p.fake), vec![BIGGER, SMALLER], "{:#?}", llm.seen());
}

/// Breaks if a correction said while the user holds the loop paused lets the loop go on
/// before they resume it, or takes the paused bar down, as a typed one must not.
#[tokio::test(start_paused = true)]
async fn words_said_while_the_loop_is_paused_wait_for_resume() {
    let llm = script_after_a_step();
    let p = pilot(llm.clone(), PilotConfig::default(), picker(&[]));
    type_in(&p, "bump the font up a bit").await;
    until(|| llm.seen().len() == 2).await;
    hold_the_loop(&p).await;
    send(&p, PilotEvent::BargeIn { t_ns: now_ns() }).await;
    say(&p, 2, "actually make it smaller").await;
    tokio::time::sleep(Duration::from_secs(30)).await;

    still_held(&p, &llm);
    say(&p, 3, "keep going").await;
    idle(&p).await;

    assert_eq!(clicked(&p.fake), vec![BIGGER, SMALLER], "{:#?}", llm.seen());
}

/// Breaks if speaking over a loop the user paused, and then saying nothing, lets it go on: silence ends only the pause that speaking made.
#[tokio::test(start_paused = true)]
async fn silence_leaves_a_paused_loop_paused() {
    let llm = script_after_a_step();
    let p = pilot(llm.clone(), PilotConfig::default(), picker(&[]));
    type_in(&p, "bump the font up a bit").await;
    until(|| llm.seen().len() == 2).await;
    hold_the_loop(&p).await;
    send(&p, PilotEvent::BargeIn { t_ns: now_ns() }).await;
    say(&p, 2, "").await;
    tokio::time::sleep(Duration::from_secs(30)).await;

    still_held(&p, &llm);
    say(&p, 3, "keep going").await;
    idle(&p).await;

    assert!(llm.seen().len() > 2, "the loop goes on once resumed");
}

/// Breaks if a Pause pressed as one task ends holds the next one, which the user never paused.
#[tokio::test(start_paused = true)]
async fn a_late_pause_never_holds_the_next_task() {
    let llm = ScriptLlm::slow(vec![
        (Duration::from_secs(5), resize()),
        (Duration::ZERO, finished()),
        (Duration::from_secs(5), resize()),
        (Duration::ZERO, finished()),
    ]);
    let p = pilot(llm.clone(), PilotConfig::default(), picker(&[]));
    type_in(&p, "bump the font up a bit").await;
    until(|| llm.seen().len() == 1).await;
    let old = seat(&p);
    idle(&p).await;
    type_in(&p, "now make it smaller").await;
    until(|| llm.seen().len() == 3).await;
    assert_ne!(seat(&p), old);
    let late = PilotEvent::Pause {
        agent: "A".into(),
        seat: old,
    };
    send(&p, late).await;
    idle(&p).await;

    assert!(
        !p.ui.rec.bars().iter().any(|b| b.text.contains("paused")),
        "{:#?}",
        p.ui.rec.bars()
    );
    assert_eq!(clicked(&p.fake), vec![BIGGER, SMALLER], "{:#?}", llm.seen());
}

/// Breaks if a Pause while the loop checks its last answer loses that answer: a paused agent shows nothing, so the answer has to come after Resume.
#[tokio::test(start_paused = true)]
async fn an_answer_checked_during_a_pause_is_shown_after_resume() {
    const SAYS: &str = "Your note says: Old note";
    let answered = || -> Turn {
        let mut said = turn("Read it", vec![], true);
        said["answer"] = json!(SAYS);
        Box::new(move |_| said.to_string())
    };
    let llm = ScriptLlm::slow(vec![
        (Duration::from_secs(5), answered()),
        (Duration::ZERO, answered()),
    ]);
    let p = pilot(llm.clone(), PilotConfig::default(), picker(&[]));
    let shown = || p.ui.rec.bars().iter().any(|b| b.text.contains(SAYS));
    type_in(&p, "bump the font up a bit").await;
    until(|| llm.seen().len() == 1).await;
    // The answer comes after 5 s, and its check then takes 2 s.
    p.fake.set_latency_for("snapshot", Duration::from_secs(2));
    tokio::time::sleep(Duration::from_millis(5500)).await;
    hold_the_loop(&p).await;
    tokio::time::sleep(Duration::from_secs(10)).await;

    assert!(!shown(), "answered while paused: {:#?}", p.ui.rec.bars());
    say(&p, 2, "keep going").await;
    idle(&p).await;

    assert!(shown(), "the answer was lost: {:#?}", p.ui.rec.bars());
}

/// Breaks if text the loop took in but never read comes back as overheard speech instead of
/// as the typed request it was: while the pilot always listens, speech must first pass the
/// check that it was for the pilot, and here that check says no to anything spoken.
#[tokio::test(start_paused = true)]
async fn text_typed_over_a_loop_that_never_reads_it_runs_as_typed() {
    let llm = ScriptLlm::slow(vec![
        (Duration::ZERO, resize()),
        (Duration::ZERO, resize()),
        (Duration::ZERO, finished()),
    ]);
    let mut cfg = PilotConfig {
        listen_mode: ListenMode::Always,
        ..PilotConfig::default()
    };
    cfg.drive.max_turns = 1;
    let not_for_me = Tune {
        for_me: 0.01,
        ..Tune::default()
    };
    let p = pilot(llm.clone(), cfg, picker_tuned(&[], not_for_me));
    // The loop's only click is still landing when the user types over it.
    p.fake.set_latency_for("click", Duration::from_secs(3));
    type_in(&p, "bump the font up a bit").await;
    until(|| clicked(&p.fake).len() == 1).await;
    panel_text(&p, "actually make it smaller").await;
    idle(&p).await;

    let outcomes = status(&p).outcomes;
    assert!(
        outcomes
            .iter()
            .any(|(said, _)| said == "actually make it smaller"),
        "the text never ran: {outcomes:#?}"
    );
}

// ---------------------------------------------------------------- the panel's hint

/// The panel says text typed now changes the running task.
fn changes_task(p: &P) -> bool {
    status(p).progress_panel().changes_task
}

/// Breaks if the panel's field misses the one loop of the user's own that typed text would
/// change, while it runs or is paused, or still says so once it is done.
#[tokio::test(start_paused = true)]
async fn the_panel_says_typed_text_changes_the_users_running_task() {
    let llm = script_after_a_step();
    let p = pilot(llm.clone(), PilotConfig::default(), picker(&[]));
    assert!(!changes_task(&p), "nothing runs yet");
    type_in(&p, "bump the font up a bit").await;
    until(|| llm.seen().len() == 2).await;
    assert!(changes_task(&p), "the loop runs");
    hold_the_loop(&p).await;
    assert!(changes_task(&p), "the held loop reads it once resumed");
    say(&p, 3, "keep going").await;
    idle(&p).await;
    assert!(!changes_task(&p), "the loop is done");
}

// ---------------------------------------------------------------- the trace

/// The marks named `name`: their utterance, agent and attrs.
fn marks(p: &P, name: &str) -> Vec<(Option<u64>, Option<String>, serde_json::Value)> {
    marks_named(&p.sink, name)
        .into_iter()
        .map(|s| (s.utterance, s.agent, s.attrs))
        .collect()
}

/// Breaks if the trace loses a correction's way into the loop (sent, then read by its next
/// plan), or if a mark carries more than where the words came from: never the words.
#[tokio::test(start_paused = true)]
async fn the_trace_follows_a_correction_into_the_loop() {
    let llm = script();
    let p = pilot(llm.clone(), PilotConfig::default(), picker(&[]));
    interrupt(&p, &llm).await;
    say(&p, 2, "actually make it smaller").await;
    idle(&p).await;

    assert_eq!(
        marks(&p, names::CORRECTION_SENT),
        vec![(Some(2), Some("A".into()), json!({"source": "voice"}))]
    );
    assert_eq!(
        marks(&p, names::CORRECTION_READ),
        vec![(Some(2), Some("A".into()), json!({}))]
    );
    assert!(marks(&p, names::CORRECTION_RETURNED).is_empty());
}

/// Breaks if the trace misnames where a typed correction came from: the panel's field, or the
/// older typed channel.
#[tokio::test(start_paused = true)]
async fn the_trace_says_where_a_typed_correction_came_from() {
    let llm = script();
    let p = pilot(llm.clone(), PilotConfig::default(), picker(&[]));
    type_in(&p, "bump the font up a bit").await;
    until(|| llm.seen().len() == 1).await;
    panel_text(&p, "actually make it smaller").await;
    idle(&p).await;
    let sent = marks(&p, names::CORRECTION_SENT);
    assert_eq!(sent.len(), 1, "{sent:#?}");
    assert_eq!(sent[0].2, json!({"source": "panel"}));

    let llm = script();
    let p = pilot(llm.clone(), PilotConfig::default(), picker(&[]));
    type_in(&p, "bump the font up a bit").await;
    until(|| llm.seen().len() == 1).await;
    type_in(&p, "actually make it smaller").await;
    idle(&p).await;
    let sent = marks(&p, names::CORRECTION_SENT);
    assert_eq!(sent.len(), 1, "{sent:#?}");
    assert_eq!(sent[0].2, json!({"source": "typed"}));
}

/// Breaks if the trace loses a correction the loop never planned with: it runs as a request of
/// its own, or a stop drops it.
#[tokio::test(start_paused = true)]
async fn the_trace_says_how_an_unread_correction_came_back() {
    let llm = ScriptLlm::slow(vec![
        (Duration::ZERO, resize()),
        (Duration::ZERO, resize()),
        (Duration::ZERO, finished()),
    ]);
    let mut cfg = PilotConfig::default();
    cfg.drive.max_turns = 1;
    let p = pilot(llm.clone(), cfg, picker(&[]));
    clicking(&p).await;
    send(&p, PilotEvent::BargeIn { t_ns: now_ns() }).await;
    say(&p, 2, "actually make it smaller").await;
    idle(&p).await;
    assert!(marks(&p, names::CORRECTION_READ).is_empty());
    assert_eq!(
        marks(&p, names::CORRECTION_RETURNED),
        vec![(Some(2), Some("A".into()), json!({"outcome": "request"}))]
    );

    let p = pilot(script(), PilotConfig::default(), picker(&[]));
    clicking(&p).await;
    send(&p, PilotEvent::BargeIn { t_ns: now_ns() }).await;
    say(&p, 2, "actually make it smaller").await;
    send(&p, PilotEvent::BargeIn { t_ns: now_ns() }).await;
    say(&p, 3, "stop").await;
    idle(&p).await;
    assert_eq!(
        marks(&p, names::CORRECTION_RETURNED),
        vec![(Some(2), Some("A".into()), json!({"outcome": "dropped"}))]
    );
}

/// Breaks if a loop prompt stops saying how a correction reads in the goal, so a model could
/// take "They added:" words as more of the first request instead of a change to it.
#[test]
fn both_loop_prompts_say_the_newest_words_win() {
    for prompt in [
        wingsuit_pilot::drive::DRIVE_PROMPT,
        wingsuit_pilot::drive::LOCAL_DRIVE_PROMPT,
    ] {
        assert!(
            prompt.contains("They added:") && prompt.contains("newest words win"),
            "{prompt}"
        );
    }
}
