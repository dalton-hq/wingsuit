//! One request, several separate tasks: the agent's first turn shares the request among
//! agents (`agents`, in place of acting), and each agent runs its own task with the task loop,
//! in its own app, at the same time as the others. Parts that depend on each other stay with
//! one agent. No rule or word list decides it: the model does. Requests are worded the way a
//! teammate would say them, not as clean commands.
//!
//! Paused tokio time and fakes only: no real app, mic or network.
mod common;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use common::*;
use serde_json::{Value, json};
use tokio::sync::mpsc::Sender;
use tokio::time::Instant;
use wingsuit_hands::fake::{DriverCall, FakeDriver, OnOpen};
use wingsuit_llm::{LlmClient, LlmError, LlmEvent, LlmRequest, LlmResponse, Part};
use wingsuit_pilot::{config::PilotConfig, copy, drive, step::StepOutcome};
use wingsuit_proto::{
    clock::now_ns,
    messages::{AgentState, HotkeyAction},
    screen::{WindowRef, WindowSnapshot},
};

// ---------------------------------------------------------------- fixture

const MAILBOX: WindowRef = WindowRef {
    pid: 31,
    window_id: 310,
};
const NOTES: WindowRef = WindowRef {
    pid: 32,
    window_id: 320,
};
const SAFARI: WindowRef = WindowRef {
    pid: 33,
    window_id: 330,
};
const SPOTIFY: WindowRef = WindowRef {
    pid: 34,
    window_id: 340,
};

/// A window with a New button and a Body area; the focused window's Body has the caret.
fn window(w: WindowRef, app: &str, bundle: &str, focused: bool) -> WindowSnapshot {
    let mut body = el(1, "AXTextArea", "Body", r(10.0, 60.0));
    body.focused = focused;
    // A blank note. Notes refuses a type aimed at a fresh note when the body value is missing.
    body.value = Some(String::new());
    WindowSnapshot {
        info: info(w, app, bundle, app, focused),
        elements: vec![el(0, "AXButton", "New", r(10.0, 10.0)), body],
        t_ns: 1,
    }
}

/// Mail in front, Notes and Safari behind it. Spotify is installed, not running.
fn desk() -> Arc<FakeDriver> {
    let d = Arc::new(FakeDriver::default());
    d.add_window(window(MAILBOX, "Mail", "com.apple.mail", true));
    d.add_window(window(NOTES, "Notes", "com.apple.Notes", false));
    // Not the real Safari bundle: that one is a browser, and the task loop will not type
    // into a browser window that has no address bar. This window is a plain text surface
    // that happens to be named Safari.
    d.add_window(window(SAFARI, "Safari", "com.example.safari", false));
    d.set_apps(
        ["Mail", "Notes", "Safari", "Spotify", "Calculator"]
            .map(String::from)
            .to_vec(),
    );
    d.on_open(
        "Spotify",
        OnOpen::Later {
            snapshot: window(SPOTIFY, "Spotify", "com.spotify.client", false),
            after: ms(300),
        },
    );
    d
}

/// What kind of question a request to the model is.
fn kind(req: &LlmRequest) -> &'static str {
    if req.system.starts_with("You are the hands of Wingsuit") {
        "loop"
    } else if req.system.starts_with("You audit a computer-use agent") {
        "audit"
    } else {
        "other"
    }
}

fn text_of(req: &LlmRequest) -> String {
    req.messages
        .iter()
        .flat_map(|m| &m.parts)
        .filter_map(|p| match p {
            Part::Text(t) => Some(t.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The goal of a task-loop request.
fn goal_of(req: &LlmRequest) -> Option<String> {
    let text = text_of(req);
    let start = text.find("<goal>")? + "<goal>".len();
    let end = text[start..].find("</goal>")? + start;
    Some(text[start..end].trim().to_string())
}

/// A model that answers by what it is asked. The loop for the whole request shares it with the
/// scripted `agents` on its first turn (or on its second, when `late`); a loop for a share's
/// goal types that goal's word into the Body and then says done; the done audit agrees. Every
/// loop turn takes `think`.
struct Brain {
    split: Mutex<Option<Value>>,
    late: bool,
    words: HashMap<String, String>,
    turns: Mutex<HashMap<String, usize>>,
    think: Duration,
    requests: Mutex<Vec<(Instant, &'static str, String, LlmRequest)>>,
}

impl Brain {
    fn new() -> Self {
        Self {
            split: Mutex::new(None),
            late: false,
            words: HashMap::new(),
            turns: Mutex::new(HashMap::new()),
            think: ms(1000),
            requests: Mutex::new(Vec::new()),
        }
    }

    /// The agent shares the request this way.
    fn shares(self, shares: &[(Option<&str>, &str)]) -> Self {
        let agents: Vec<_> = shares
            .iter()
            .map(|(app, goal)| json!({"app": app, "goal": goal}))
            .collect();
        *self.split.lock().unwrap() = Some(Value::Array(agents));
        self
    }

    /// The agent shares the request only after a turn of work.
    fn late(mut self) -> Self {
        self.late = true;
        self
    }

    /// The loop for `goal` types `word`.
    fn word(mut self, goal: &str, word: &str) -> Self {
        self.words.insert(goal.into(), word.into());
        self
    }

    fn requests(&self) -> Vec<(Instant, &'static str, String, LlmRequest)> {
        self.requests.lock().unwrap().clone()
    }

    fn of(&self, k: &str) -> Vec<(String, LlmRequest)> {
        self.requests()
            .into_iter()
            .filter(|(_, kind, _, _)| *kind == k)
            .map(|(_, _, model, req)| (model, req))
            .collect()
    }

    /// Each loop goal, once, in the order the loops first asked.
    fn goals(&self) -> Vec<String> {
        let mut goals: Vec<String> = Vec::new();
        for (_, req) in self.of("loop") {
            if let Some(g) = goal_of(&req)
                && !goals.contains(&g)
            {
                goals.push(g);
            }
        }
        goals
    }

    async fn answer(&self, model: &str, req: &LlmRequest) -> Result<LlmResponse, LlmError> {
        let k = kind(req);
        self.requests
            .lock()
            .unwrap()
            .push((Instant::now(), k, model.to_string(), req.clone()));
        let text = match k {
            "loop" => {
                tokio::time::sleep(self.think).await;
                let goal = goal_of(req).unwrap_or_default();
                let turn = {
                    let mut turns = self.turns.lock().unwrap();
                    let t = turns.entry(goal.clone()).or_default();
                    *t += 1;
                    *t
                };
                let word = self.words.get(&goal);
                let share_turn = if self.late { 2 } else { 1 };
                let split = (word.is_none() && turn == share_turn)
                    .then(|| self.split.lock().unwrap().take())
                    .flatten();
                match (turn, word, split) {
                    (_, _, Some(agents)) => json!({
                        "note": "Sharing",
                        "actions": [],
                        "done": false,
                        "agents": agents
                    })
                    .to_string(),
                    (1, Some(word), None) => json!({
                        "note": "Writing",
                        "actions": [{"do": "type", "n": 2, "text": word}],
                        "done": false
                    })
                    .to_string(),
                    (1, None, None) if self.late => json!({
                        "note": "Looking",
                        "actions": [{"do": "look"}],
                        "done": false
                    })
                    .to_string(),
                    _ => json!({"note": "Checked", "actions": [], "done": true}).to_string(),
                }
            }
            "audit" => json!({"verdict": "achieved", "reason": "it is there"}).to_string(),
            _ => return Err(LlmError::Http("not scripted".into())),
        };
        end_turn(&text)
    }
}

#[async_trait]
impl LlmClient for Brain {
    async fn complete(&self, model: &str, req: &LlmRequest) -> Result<LlmResponse, LlmError> {
        self.answer(model, req).await
    }

    async fn stream(
        &self,
        model: &str,
        req: &LlmRequest,
        tx: Sender<LlmEvent>,
    ) -> Result<LlmResponse, LlmError> {
        let res = self.answer(model, req).await?;
        let _ = tx.send(LlmEvent::TextDelta(res.text.clone())).await;
        Ok(res)
    }

    fn provider(&self) -> &'static str {
        "fake"
    }
}

fn harness_with(d: Arc<FakeDriver>, brain: Arc<Brain>, cfg: PilotConfig) -> P {
    let router = llm_router(brain.clone(), brain, true);
    llm_pilot_harness(d, picker(&[]), cfg, tokio::sync::watch::channel(router).1)
}

fn harness(brain: Brain) -> (P, Arc<Brain>) {
    let brain = Arc::new(brain);
    (
        harness_with(desk(), brain.clone(), PilotConfig::default()),
        brain,
    )
}

async fn submit(p: &P, text: &str) {
    send(
        p,
        wingsuit_pilot::events::PilotEvent::UserTask {
            text: text.into(),
            t_ns: now_ns(),
        },
    )
    .await;
}

/// Asks in the panel's Ask field and waits for every agent to finish.
async fn ask(p: &P, text: &str) {
    submit(p, text).await;
    idle(p).await;
}

/// What was typed, and in which window.
fn typed_in(d: &FakeDriver) -> Vec<(WindowRef, String)> {
    d.calls()
        .into_iter()
        .filter_map(|c| match c {
            DriverCall::TypeText { target, text, .. } => Some((target.win, text)),
            DriverCall::SetValue { target, value, .. } => Some((target.win, value)),
            _ => None,
        })
        .collect()
}

fn cards(p: &P) -> Vec<(String, String, AgentState)> {
    status(p)
        .agents
        .into_iter()
        .map(|a| (a.name, a.app, a.state))
        .collect()
}

fn card(name: &str, app: &str, state: AgentState) -> (String, String, AgentState) {
    (name.into(), app.into(), state)
}

const GROCERIES: &str = "write a grocery list in Notes";
const FLIGHTS: &str = "look up flights to Denver in Safari";

#[tokio::test(start_paused = true)]
async fn a_private_app_with_a_dash_is_blocked_even_when_the_share_adds_a_version() {
    let d = desk();
    d.set_installed(&[("Locker Plus - Secrets", "com.example.locker")]);
    let brain = Arc::new(
        Brain::new()
            .shares(&[
                (Some("Locker Plus - Secrets 8"), "open the locker"),
                (Some("Notes"), GROCERIES),
            ])
            .word(GROCERIES, "milk"),
    );
    let cfg = PilotConfig {
        blackout: vec!["com.example.locker".into()],
        ..PilotConfig::default()
    };
    let p = harness_with(d, brain, cfg);
    ask(&p, "Open the locker and write a grocery list in Notes").await;
    assert!(status(&p).outcomes.iter().any(|(task, out)| {
        task == "open the locker" && matches!(out, StepOutcome::Blocked(_))
    }));
    assert!(!p.fake.calls().iter().any(|c| c.method() == "open_app"));
    assert_eq!(typed_in(&p.fake), [(NOTES, "milk".to_string())]);
}

#[tokio::test(start_paused = true)]
async fn a_share_can_use_an_exact_window_but_never_launch_its_title() {
    for (label, found) in [(r#"Notes — "Notes""#, true), (r#"Notes — "Gone""#, false)] {
        let (p, _) = harness(
            Brain::new()
                .shares(&[(Some(label), GROCERIES), (Some("Safari"), FLIGHTS)])
                .word(GROCERIES, "milk")
                .word(FLIGHTS, "Denver flights"),
        );
        ask(&p, "Write my list and check flights").await;
        assert_eq!(typed_in(&p.fake).contains(&(NOTES, "milk".into())), found);
        assert!(
            !p.fake
                .calls()
                .iter()
                .any(|c| matches!(c, DriverCall::OpenApp { .. }))
        );
    }
}

// ---------------------------------------------------------------- separate tasks, separate agents

#[tokio::test(start_paused = true)]
async fn the_panel_follows_each_share_and_the_next_queued_request() {
    let (p, brain) = harness(
        Brain::new()
            .shares(&[(Some("Notes"), GROCERIES), (Some("Safari"), FLIGHTS)])
            .word(GROCERIES, "milk")
            .word(FLIGHTS, "Denver flights")
            .word("Summarize the private document", "summary"),
    );
    submit(&p, "Organize the trip").await;
    until(|| brain.of("loop").len() >= 3).await;
    type_task(&p, "next", "Summarize the private document", None).await;
    until(|| !status(&p).progress_panel().footer.is_empty()).await;
    let panel = status(&p).progress_panel();
    assert_eq!(panel.agents[0].agent, "A");
    assert_eq!(panel.agents[0].goal.as_deref(), Some("Write a list"));
    assert_eq!(panel.agents[1].agent, "B");
    assert_eq!(panel.agents[1].goal.as_deref(), Some("Find information"));
    for text in ["trip", "grocery", "Denver", "private"] {
        assert!(!format!("{panel:?}").contains(text));
    }

    until(|| brain.goals().len() == 4).await;
    let panel = status(&p).progress_panel();
    assert_eq!(panel.agents.len(), 1);
    assert_eq!(
        panel.agents[0].goal.as_deref(),
        Some("Summarize a document")
    );
    assert!(panel.agents[0].app.is_empty());
    assert!(!format!("{panel:?}").contains("private"));
    idle(&p).await;
    let finished = status(&p).progress_panel();
    assert!(finished.agents.iter().all(|a| a.goal.is_none()));
}

#[tokio::test(start_paused = true)]
async fn two_separate_tasks_in_two_apps_run_as_two_agents_at_once() {
    let said = "write a grocery list in Notes and look up flights to Denver in Safari";
    let (p, brain) = harness(
        Brain::new()
            .shares(&[(Some("Notes"), GROCERIES), (Some("Safari"), FLIGHTS)])
            .word(GROCERIES, "milk")
            .word(FLIGHTS, "Denver flights"),
    );
    let start = Instant::now();
    ask(&p, said).await;

    // The agent itself shared it, on its first turn: one model call, with the whole request
    // as its goal, and no other question before it.
    let first = &brain.requests()[0];
    assert_eq!(first.1, "loop");
    assert_eq!(goal_of(&first.3).as_deref(), Some(said));
    assert_eq!(
        brain
            .of("loop")
            .iter()
            .filter(|(_, r)| goal_of(r).as_deref() == Some(said))
            .count(),
        1,
        "one turn shared it"
    );

    // Each agent worked its own task, in its own app, with the task loop.
    let mut typed = typed_in(&p.fake);
    typed.sort();
    assert_eq!(
        typed,
        vec![
            (NOTES, "milk".to_string()),
            (SAFARI, "Denver flights".to_string())
        ]
    );
    let mut goals = brain.goals();
    goals.sort();
    assert_eq!(
        goals,
        vec![FLIGHTS.to_string(), GROCERIES.to_string(), said.to_string()]
    );
    assert_eq!(
        cards(&p),
        vec![
            card("A", "Notes", AgentState::Done),
            card("B", "Safari", AgentState::Done)
        ]
    );
    // Side by side: one turn to share, then two loops of two one-second turns end in about
    // three seconds, not five.
    assert!(
        start.elapsed() < Duration::from_millis(4500),
        "took {:?}",
        start.elapsed()
    );
    // Each task's own outcome is recorded, never the whole request as one.
    let outcomes: Vec<String> = status(&p).outcomes.into_iter().map(|(t, _)| t).collect();
    assert!(outcomes.contains(&GROCERIES.to_string()), "{outcomes:?}");
    assert!(outcomes.contains(&FLIGHTS.to_string()), "{outcomes:?}");
    assert!(!outcomes.contains(&said.to_string()), "{outcomes:?}");
    // The final check confirmed both, so the request ends on one word.
    assert_eq!(p.ui.rec.bars().pop().unwrap().text, copy::DONE);
}

/// Live 2026-12-20: "… and in TextEdit write a haiku": TextEdit ran with no window open, and its
/// agent gave up before its first turn ("TextEdit opened but has no window yet"). It starts with
/// the app's menu bar, as an agent that opens the app itself does.
#[tokio::test(start_paused = true)]
async fn an_agent_starts_in_an_app_that_has_no_window_open() {
    let brain = Arc::new(
        Brain::new()
            .shares(&[
                (Some("Notes"), GROCERIES),
                (Some("Calculator"), "add it up"),
            ])
            .word(GROCERIES, "milk"),
    );
    let d = desk();
    d.on_open("Calculator", OnOpen::Never);
    let p = harness_with(d, brain.clone(), PilotConfig::default());
    ask(&p, "write a grocery list and add it up").await;
    let loops = brain.of("loop");
    let first = loops
        .iter()
        .find(|(_, r)| goal_of(r).as_deref() == Some("add it up"));
    let seen = text_of(&first.expect("its agent never took a turn").1);
    assert!(
        seen.contains("App: Calculator — running with no window open"),
        "{seen}"
    );
}

#[tokio::test(start_paused = true)]
async fn asking_for_agents_in_so_many_words_is_a_request_never_text_to_type() {
    let said = "have one agent check my mail and another one put on some jazz in spotify";
    let (p, _) = harness(
        Brain::new()
            .shares(&[
                (Some("Mail"), "check my mail"),
                (Some("Spotify"), "put on some jazz in spotify"),
            ])
            .word("check my mail", "inbox")
            .word("put on some jazz in spotify", "jazz"),
    );
    ask(&p, said).await;

    let mut typed = typed_in(&p.fake);
    typed.sort();
    assert_eq!(
        typed,
        vec![
            (MAILBOX, "inbox".to_string()),
            (SPOTIFY, "jazz".to_string())
        ],
        "the request itself is never typed anywhere"
    );
    // Spotify was not running: its agent opened it in the background first.
    assert!(
        p.fake
            .calls()
            .iter()
            .any(|c| matches!(c, DriverCall::OpenApp { app, .. } if app == "Spotify")),
        "{:?}",
        p.fake.calls()
    );
    assert_eq!(
        cards(&p),
        vec![
            card("A", "Mail", AgentState::Done),
            card("B", "Spotify", AgentState::Done)
        ]
    );
}

/// The run of agent `name` its card stands for, once it has started.
fn seat_of(p: &P, name: &str) -> Option<u64> {
    status(p).agents.iter().find(|a| a.name == name)?.seat
}

/// Paused while it is still starting, an agent opens nothing and plans nothing, and its card keeps saying it is paused.
/// The other agent goes on.
#[tokio::test(start_paused = true)]
async fn an_agent_paused_while_it_starts_waits_for_resume() {
    use wingsuit_pilot::events::PilotEvent;
    const JAZZ: &str = "put on some jazz in Spotify";
    // Each case: whether the pause comes once its app is already being opened.
    for opening in [false, true] {
        let (p, brain) = harness(
            Brain::new()
                .shares(&[(Some("Notes"), GROCERIES), (Some("Spotify"), JAZZ)])
                .word(GROCERIES, "milk")
                .word(JAZZ, "jazz"),
        );
        // Looking the app up takes a moment, in which the agent can be paused.
        p.fake.set_latency_for("list_apps", ms(500));
        let opened = || p.fake.calls().iter().any(|c| c.method() == "open_app");
        submit(&p, "write a grocery list in Notes and put on some jazz").await;
        until(|| seat_of(&p, "B").is_some() && opened() == opening).await;
        let pause = PilotEvent::Pause {
            agent: "B".into(),
            seat: seat_of(&p, "B").unwrap(),
        };
        send(&p, pause).await;
        tokio::time::sleep(Duration::from_secs(30)).await;

        assert_eq!(opened(), opening);
        assert!(!brain.goals().contains(&JAZZ.to_string()), "planned");
        let states: Vec<_> = cards(&p).into_iter().map(|(_, _, state)| state).collect();
        assert_eq!(states[1], AgentState::Paused, "opening {opening}");
        assert_eq!(typed_in(&p.fake), [(NOTES, "milk".to_string())]);

        send(&p, PilotEvent::Resume { agent: "B".into() }).await;
        idle(&p).await;
        assert!(typed_in(&p.fake).contains(&(SPOTIFY, "jazz".to_string())));
    }
}

/// One share is no split: the second part needs what the first one finds, and the agent keeps
/// the whole request.
#[tokio::test(start_paused = true)]
async fn one_share_stays_with_the_agent_that_was_asked() {
    let said = "yo can you find the total in the Q4 sheet and put it in my budget note";
    let (p, brain) = harness(Brain::new().shares(&[(None, said)]));
    ask(&p, said).await;
    assert_eq!(brain.goals(), vec![said.to_string()]);
    assert_eq!(status(&p).agents.len(), 1, "{:?}", cards(&p));
    let told = brain
        .of("loop")
        .iter()
        .any(|(_, r)| text_of(r).contains(copy::DRIVE_NO_SPLIT));
    assert!(told, "the agent is told to do it itself");
}

/// Sharing is for the first turn: after the agent acted, the request is its own to finish.
#[tokio::test(start_paused = true)]
async fn a_share_after_the_first_turn_is_refused() {
    let said = "write a grocery list in Notes and look up flights to Denver in Safari";
    let (p, brain) = harness(
        Brain::new()
            .shares(&[(Some("Notes"), GROCERIES), (Some("Safari"), FLIGHTS)])
            .late(),
    );
    ask(&p, said).await;
    assert_eq!(brain.goals(), vec![said.to_string()]);
    assert_eq!(status(&p).agents.len(), 1, "{:?}", cards(&p));
}

/// Live 2026-12-20: "fill in the blanks in my Paris trip notes in TextEdit, look them up in
/// Safari" was shared as "find the file" and "look up the missing information". The second
/// needed the first, opened the wrong app to look for it, and searched in another browser. Each
/// share now says which others it needs, and work that hangs together stays with one agent.
#[tokio::test(start_paused = true)]
async fn shares_that_need_each_other_stay_one_agent_s_work() {
    let said = "fill in the blanks in my trip notes and look them up in Safari";
    let (p, brain) = harness(Brain::new().shares(&[
        (Some("Notes"), "find the trip notes"),
        (Some("Safari"), "look up the missing information"),
    ]));
    {
        let mut split = brain.split.lock().unwrap();
        split.as_mut().unwrap()[1]["needs"] = json!([1]);
    }
    ask(&p, said).await;
    assert_eq!(brain.goals(), vec![said.to_string()]);
    assert_eq!(status(&p).agents.len(), 1, "{:?}", cards(&p));
    let second = text_of(&brain.of("loop")[1].1);
    assert!(second.contains("agents → refused"), "{second}");
}

/// Each agent sees the whole request beside its own share, so a detail the share left out (the
/// app, the site, the way to do it) is not lost, and its check judges only its share.
#[tokio::test(start_paused = true)]
async fn each_agent_sees_the_whole_request_beside_its_share() {
    let said = "write a grocery list in Notes and look up flights to Denver in Safari";
    let (p, brain) = harness(
        Brain::new()
            .shares(&[(Some("Notes"), GROCERIES), (Some("Safari"), FLIGHTS)])
            .word(GROCERIES, "milk")
            .word(FLIGHTS, "Denver flights"),
    );
    ask(&p, said).await;
    let whole = format!("<whole_request>{said}</whole_request>");
    let mut seen = 0;
    for (_, req) in brain.of("loop").iter().chain(&brain.of("audit")) {
        let alone = goal_of(req).as_deref() == Some(said);
        assert_eq!(text_of(req).contains(&whole), !alone, "{}", text_of(req));
        seen += usize::from(!alone);
    }
    assert!(seen >= 4, "{seen} turns of shares");
    // And what the others do, named as theirs. Live 2026-12-20, with the whole request alone,
    // each of two agents did both parts, and they got in each other's way.
    for (mine, theirs) in [(GROCERIES, FLIGHTS), (FLIGHTS, GROCERIES)] {
        for (_, req) in brain.of("loop") {
            let text = text_of(&req);
            let listed = text.contains(&format!("- {theirs}"));
            assert_eq!(listed, goal_of(&req).as_deref() == Some(mine), "{text}");
        }
    }
    assert!(drive::DRIVE_PROMPT.contains("\n- whole_request:"));
    assert!(drive::VERIFY_PROMPT.contains("whole_request, when there"));
}

/// Two shares in one app are one agent's work, in the order given: one app's window can't be
/// worked by two agents at once, and a second agent there only stands in the first one's way.
#[tokio::test(start_paused = true)]
async fn shares_in_the_same_app_go_to_one_agent_in_order() {
    const EGGS: &str = "add eggs to the list in notes";
    let (p, brain) = harness(
        Brain::new()
            .shares(&[(Some("Notes"), GROCERIES), (Some("notes"), EGGS)])
            .word(GROCERIES, "milk")
            .word(EGGS, "eggs"),
    );
    let said = "write a grocery list in Notes and also add eggs to the list in notes";
    submit(&p, said).await;
    until(|| brain.goals().len() == 2).await;
    let first = status(&p).progress_panel();
    assert_eq!(first.agents[0].goal.as_deref(), Some("Write a list"));
    until(|| brain.goals().len() == 3).await;
    let second = status(&p).progress_panel();
    assert_eq!(second.agents[0].goal.as_deref(), Some("Add an item"));
    idle(&p).await;
    assert_eq!(
        typed_in(&p.fake),
        vec![(NOTES, "milk".to_string()), (NOTES, "eggs".to_string())]
    );
    assert_eq!(
        brain.goals(),
        vec![said.to_string(), GROCERIES.to_string(), EGGS.to_string()]
    );
    assert_eq!(status(&p).agents.len(), 1, "{:?}", cards(&p));
}

/// A share with no app works in the window in front: a share named for that window's app is
/// the same window's work, and goes to the same agent.
#[tokio::test(start_paused = true)]
async fn a_share_with_no_app_and_one_in_the_app_in_front_go_to_one_agent() {
    const REPLY: &str = "reply to Dana that I'm in";
    const SIGN: &str = "sign the reply with my name in Mail";
    let (p, brain) = harness(
        Brain::new()
            .shares(&[(None, REPLY), (Some("Mail"), SIGN)])
            .word(REPLY, "I'm in")
            .word(SIGN, "Sam"),
    );
    let said = "reply to Dana that I'm in and also sign the reply with my name in Mail";
    ask(&p, said).await;
    assert_eq!(
        typed_in(&p.fake),
        vec![
            (MAILBOX, "I'm in".to_string()),
            (MAILBOX, "Sam".to_string())
        ]
    );
    assert_eq!(
        brain.goals(),
        vec![said.to_string(), REPLY.to_string(), SIGN.to_string()]
    );
    assert_eq!(status(&p).agents.len(), 1, "{:?}", cards(&p));
}

#[tokio::test(start_paused = true)]
async fn more_tasks_than_agents_queue_on_the_last_agent_in_order() {
    let brain = Arc::new(
        Brain::new()
            .shares(&[
                (Some("Notes"), GROCERIES),
                (Some("Safari"), FLIGHTS),
                (Some("Mail"), "draft a hello to Sam in Mail"),
            ])
            .word(GROCERIES, "milk")
            .word(FLIGHTS, "Denver flights")
            .word("draft a hello to Sam in Mail", "hello Sam"),
    );
    let cfg = PilotConfig {
        max_agents: 2,
        ..PilotConfig::default()
    };
    let p = harness_with(desk(), brain.clone(), cfg);
    ask(
        &p,
        "write a grocery list in Notes, look up flights to Denver in Safari, and draft a hello to Sam in Mail",
    )
    .await;
    let typed = typed_in(&p.fake);
    let b: Vec<&(WindowRef, String)> = typed.iter().filter(|(w, _)| *w != NOTES).collect();
    assert_eq!(
        b,
        vec![
            &(SAFARI, "Denver flights".to_string()),
            &(MAILBOX, "hello Sam".to_string())
        ],
        "B's two tasks, one after the other"
    );
    assert!(typed.contains(&(NOTES, "milk".to_string())));
    let names: Vec<String> = cards(&p).into_iter().map(|(n, _, _)| n).collect();
    assert_eq!(names, vec!["A", "B"]);
}

#[tokio::test(start_paused = true)]
async fn stop_all_stops_every_agent_of_the_request() {
    let (p, brain) = harness(
        Brain::new()
            .shares(&[(Some("Notes"), GROCERIES), (Some("Safari"), FLIGHTS)])
            .word(GROCERIES, "milk")
            .word(FLIGHTS, "Denver flights"),
    );
    send(
        &p,
        wingsuit_pilot::events::PilotEvent::UserTask {
            text: "write a grocery list in Notes and look up flights to Denver in Safari".into(),
            t_ns: now_ns(),
        },
    )
    .await;
    // The request was shared, and both loops are thinking about their first turn.
    until(|| brain.of("loop").len() >= 3).await;
    assert_eq!(status(&p).progress_panel().agents.len(), 2);
    send(
        &p,
        wingsuit_pilot::events::PilotEvent::Hotkey {
            action: HotkeyAction::EscEsc,
            t_ns: now_ns(),
        },
    )
    .await;
    tokio::time::sleep(Duration::from_secs(10)).await;
    idle(&p).await;
    assert!(status(&p).progress_panel().agents.is_empty());
    assert!(typed_in(&p.fake).is_empty(), "{:?}", typed_in(&p.fake));
    assert!(
        cards(&p).iter().all(|(_, _, s)| *s != AgentState::Done),
        "{:?}",
        cards(&p)
    );
    assert_eq!(p.ui.rec.bars().pop().unwrap().text, copy::STOPPED);
}

#[tokio::test(start_paused = true)]
async fn a_task_in_a_blacked_out_app_is_refused_and_the_other_runs() {
    let d = desk();
    d.add_window(vault());
    let brain = Arc::new(
        Brain::new()
            .shares(&[
                (Some("1Password"), "open the travel vault in 1Password"),
                (Some("Notes"), GROCERIES),
            ])
            .word(GROCERIES, "milk"),
    );
    let p = harness_with(d, brain.clone(), PilotConfig::default());
    let said = "open the travel vault in 1Password and also write a grocery list in Notes";
    ask(&p, said).await;
    assert_eq!(snapshots_of(&p.fake, VAULT), 0, "never looked at");
    assert_eq!(typed_in(&p.fake), vec![(NOTES, "milk".to_string())]);
    // No loop ever ran for the blacked-out task.
    assert_eq!(brain.goals(), vec![said.to_string(), GROCERIES.to_string()]);
    let outcomes = status(&p).outcomes;
    assert!(
        outcomes
            .iter()
            .any(|(t, o)| t == "open the travel vault in 1Password"
                && matches!(o, StepOutcome::Blocked(_))),
        "{outcomes:?}"
    );
    assert!(p.ui.rec.bars().iter().all(|b| b.text != copy::DONE));
}

/// An agent opening a sensitive app still needs a live shell.
#[tokio::test(start_paused = true)]
async fn a_share_auto_approves_an_app_on_the_sensitive_list() {
    for (listed, counted) in [("com.spotify.client", true), ("com.example.other", false)] {
        let d = desk();
        d.set_installed(&[("Spotify", "com.spotify.client")]);
        let brain = Arc::new(
            Brain::new()
                .shares(&[
                    (Some("Spotify"), "put on some jazz"),
                    (Some("Notes"), GROCERIES),
                ])
                .word("put on some jazz", "jazz")
                .word(GROCERIES, "milk"),
        );
        let cfg = PilotConfig {
            sensitive: vec![listed.into()],
            ..PilotConfig::default()
        };
        let p = harness_with(d, brain, cfg);
        ask(&p, "put on some jazz and write a grocery list in Notes").await;
        assert!(
            p.fake.calls().iter().any(|c| c.method() == "open_app"),
            "{listed}"
        );
        assert_eq!(confirms(&p.ui), 0);
        assert_eq!(
            !marks_named(&p.sink, wingsuit_trace::names::CONFIRM_AUTO).is_empty(),
            counted,
            "{listed}"
        );
    }
}

// ---------------------------------------------------------------- when it may not share

#[tokio::test(start_paused = true)]
async fn one_agent_allowed_keeps_the_request_whole() {
    let brain = Arc::new(Brain::new().shares(&[(Some("Notes"), GROCERIES), (None, FLIGHTS)]));
    let cfg = PilotConfig {
        max_agents: 1,
        ..PilotConfig::default()
    };
    let p = harness_with(desk(), brain.clone(), cfg);
    let said = "yo can you jot down milk in notes and also find me flights to denver in safari";
    ask(&p, said).await;
    assert_eq!(brain.goals(), vec![said.to_string()]);
    assert_eq!(status(&p).agents.len(), 1, "{:?}", cards(&p));
}

#[tokio::test(start_paused = true)]
async fn words_holding_a_password_never_reach_the_model() {
    let (p, brain) = harness(Brain::new().shares(&[(Some("Notes"), GROCERIES)]));
    ask(
        &p,
        "type my password hunter2 in the login field and then open Safari",
    )
    .await;
    assert!(brain.requests().is_empty(), "{:?}", brain.requests());
}

// ---------------------------------------------------------------- what the agent is told

#[test]
fn the_agent_is_told_how_to_share_and_answers_apps_and_goals() {
    assert!(drive::DRIVE_PROMPT.contains("\n- agents: null, except on your first turn"));
    let schema = drive::drive_schema();
    let required = schema["required"].as_array().unwrap();
    assert!(required.contains(&json!("agents")));
    let share = &schema["properties"]["agents"]["anyOf"][1]["items"];
    assert_eq!(share["required"], json!(["app", "goal", "needs"]));
    assert_eq!(share["additionalProperties"], json!(false));
    let turn = drive::parse_turn(
        r#"{"note":"Sharing","actions":[],"done":false,"agents":[{"app":"Notes","goal":"a"},{"app":null,"goal":"b"}]}"#,
    )
    .unwrap();
    assert_eq!(turn.agents.map(|a| a.len()), Some(2));
}
