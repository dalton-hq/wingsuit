//! One request, several separate tasks: the planner says how to share the request among agents
//! (`crew`), and each agent runs its own task with the task loop, in its own app, at the same
//! time as the others. Parts that depend on each other stay with one agent. Requests are worded
//! the way a teammate would say them, not as clean commands.
//!
//! Paused tokio time and fakes only: no real app, mic or network.
mod common;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use common::*;
use serde_json::json;
use tokio::sync::mpsc::Sender;
use tokio::time::Instant;
use wingsuit_hands::fake::{DriverCall, FakeDriver, OnOpen};
use wingsuit_llm::{Effort, LlmClient, LlmError, LlmEvent, LlmRequest, LlmResponse, Part};
use wingsuit_pilot::{
    config::PilotConfig,
    crew::{self, Share},
    drive, plan, spans,
    step::StepOutcome,
};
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
    if req.system.starts_with(crew::CREW_PROMPT) {
        "crew"
    } else if req.system.starts_with("You are the hands of Wingsuit") {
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
    Some(text[start..end].to_string())
}

/// A model that answers by what it is asked: the crew question with the scripted shares (or
/// an error), a loop goal by typing that goal's word into the Body and then saying done, and
/// the done audit by agreeing. Every loop turn takes `think`.
struct Brain {
    crew: Mutex<Option<Result<String, String>>>,
    words: HashMap<String, String>,
    turns: Mutex<HashMap<String, usize>>,
    think: Duration,
    requests: Mutex<Vec<(Instant, &'static str, String, LlmRequest)>>,
}

impl Brain {
    fn new() -> Self {
        Self {
            crew: Mutex::new(None),
            words: HashMap::new(),
            turns: Mutex::new(HashMap::new()),
            think: ms(1000),
            requests: Mutex::new(Vec::new()),
        }
    }

    /// The planner shares the request this way.
    fn shares(self, shares: &[(Option<&str>, &str)]) -> Self {
        let agents: Vec<_> = shares
            .iter()
            .map(|(app, goal)| json!({"app": app, "goal": goal}))
            .collect();
        *self.crew.lock().unwrap() = Some(Ok(json!({ "agents": agents }).to_string()));
        self
    }

    /// The planner's answer is this text.
    fn crew_text(self, text: &str) -> Self {
        *self.crew.lock().unwrap() = Some(Ok(text.into()));
        self
    }

    /// The planner can't be reached.
    fn crew_down(self) -> Self {
        *self.crew.lock().unwrap() = Some(Err("down".into()));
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
            "crew" => match self.crew.lock().unwrap().clone() {
                Some(Ok(text)) => text,
                Some(Err(e)) => return Err(LlmError::Http(e)),
                None => return Err(LlmError::Http("no crew answer scripted".into())),
            },
            "loop" => {
                tokio::time::sleep(self.think).await;
                let goal = goal_of(req).unwrap_or_default();
                let turn = {
                    let mut turns = self.turns.lock().unwrap();
                    let t = turns.entry(goal.clone()).or_default();
                    *t += 1;
                    *t
                };
                match (turn, self.words.get(&goal)) {
                    (1, Some(word)) => json!({
                        "note": "Writing",
                        "actions": [{"do": "type", "n": 2, "text": word}],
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

/// Asks in the panel's Ask field and waits for every agent to finish.
async fn ask(p: &P, text: &str) {
    send(
        p,
        wingsuit_pilot::events::PilotEvent::UserTask {
            text: text.into(),
            t_ns: now_ns(),
        },
    )
    .await;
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

// ---------------------------------------------------------------- separate tasks, separate agents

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

    // The planner was asked once, with the words and the apps that are open.
    let crew = brain.of("crew");
    assert_eq!(crew.len(), 1, "{:?}", brain.requests());
    let (model, req) = &crew[0];
    assert_eq!(model, PLAN_MODEL);
    let text = text_of(req);
    assert!(
        text.contains(&format!("<transcript>{said}</transcript>")),
        "{text}"
    );
    for app in ["Mail", "Notes", "Safari"] {
        assert!(text.contains(app), "{app} missing from {text}");
    }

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
    assert_eq!(goals, vec![FLIGHTS.to_string(), GROCERIES.to_string()]);
    assert_eq!(
        cards(&p),
        vec![
            card("A", "Notes", AgentState::Done),
            card("B", "Safari", AgentState::Done)
        ]
    );
    // Side by side: two loops of two one-second turns end in about two seconds, not four.
    assert!(
        start.elapsed() < Duration::from_millis(3500),
        "took {:?}",
        start.elapsed()
    );
    // Each task's own outcome is recorded, never the whole request as one.
    let outcomes: Vec<String> = status(&p).outcomes.into_iter().map(|(t, _)| t).collect();
    assert!(outcomes.contains(&GROCERIES.to_string()), "{outcomes:?}");
    assert!(outcomes.contains(&FLIGHTS.to_string()), "{outcomes:?}");
    assert!(!outcomes.contains(&said.to_string()), "{outcomes:?}");
}

#[tokio::test(start_paused = true)]
async fn asking_for_agents_in_so_many_words_is_a_request_never_text_to_type() {
    let said = "have one agent check my mail and another one put on some jazz in spotify";
    let (p, brain) = harness(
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
    let mut goals = brain.goals();
    goals.sort();
    assert_eq!(goals, ["check my mail", "put on some jazz in spotify"]);
}

#[tokio::test(start_paused = true)]
async fn the_rules_heard_dictation_but_the_planner_hears_one_task() {
    // Read word by word this is text to type ("have…" is no command verb). The planner hears
    // a request for one agent: it runs, and nothing of it is typed into the window in front.
    let said = "have an agent jot down milk and eggs in notes";
    let goal = "jot down milk and eggs in notes";
    let (p, brain) = harness(
        Brain::new()
            .shares(&[(Some("Notes"), goal)])
            .word(goal, "milk, eggs"),
    );
    ask(&p, said).await;
    assert_eq!(typed_in(&p.fake), vec![(NOTES, "milk, eggs".to_string())]);
    assert_eq!(brain.goals(), vec![goal.to_string()]);
    assert_eq!(cards(&p), vec![card("A", "Notes", AgentState::Done)]);
}

#[tokio::test(start_paused = true)]
async fn parts_that_depend_on_each_other_stay_with_one_agent() {
    // The second part needs what the first one finds: the planner keeps it whole, and the
    // request takes the road it always took, with the user's own words as the goal.
    let said = "yo can you find the total in the Q4 sheet and put it in my budget note";
    let (p, brain) = harness(Brain::new().shares(&[(None, said)]));
    ask(&p, said).await;
    assert_eq!(brain.of("crew").len(), 1);
    assert_eq!(brain.goals(), vec![said.to_string()]);
    assert_eq!(status(&p).agents.len(), 1, "{:?}", cards(&p));
}

#[tokio::test(start_paused = true)]
async fn a_planner_that_fails_leaves_the_request_to_one_agent() {
    let said = "yo can you jot down milk in notes and also find me flights to denver in safari";
    for brain in [
        Brain::new().crew_down(),
        Brain::new().crew_text("Sure! Two agents."),
        Brain::new().crew_text(r#"{"agents": []}"#),
        Brain::new().crew_text(r#"{"agents": [{"app": "Notes", "goal": "  "}]}"#),
    ] {
        let (p, brain) = harness(brain);
        ask(&p, said).await;
        assert_eq!(brain.of("crew").len(), 1);
        assert_eq!(
            brain.goals(),
            vec![said.to_string()],
            "the whole request, as said"
        );
        assert_eq!(status(&p).agents.len(), 1, "{:?}", cards(&p));
    }
}

/// Two shares in one app are one agent's work, in the order said: one app's window can't be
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
    ask(
        &p,
        "write a grocery list in Notes and also add eggs to the list in notes",
    )
    .await;
    assert_eq!(brain.of("crew").len(), 1);
    assert_eq!(
        typed_in(&p.fake),
        vec![(NOTES, "milk".to_string()), (NOTES, "eggs".to_string())]
    );
    assert_eq!(brain.goals(), vec![GROCERIES.to_string(), EGGS.to_string()]);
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
    ask(
        &p,
        "reply to Dana that I'm in and also sign the reply with my name in Mail",
    )
    .await;
    assert_eq!(
        typed_in(&p.fake),
        vec![
            (MAILBOX, "I'm in".to_string()),
            (MAILBOX, "Sam".to_string())
        ]
    );
    assert_eq!(brain.goals(), vec![REPLY.to_string(), SIGN.to_string()]);
    assert_eq!(status(&p).agents.len(), 1, "{:?}", cards(&p));
}

/// A request that names a document open in its app starts in that document, whichever app the
/// work goes on to, and whichever road it takes (one loop, or the planner's share in Safari).
/// Live 2026-12-19: "in the bot-chat document in TextEdit, open each link the bot sent in Safari
/// and tell me the title of each page" started in Safari's front tab (an unrelated page), and
/// the agent answered with that page's title.
#[tokio::test(start_paused = true)]
async fn a_share_that_names_an_open_document_starts_in_it() {
    const BOT_CHAT: WindowRef = WindowRef {
        pid: 35,
        window_id: 350,
    };
    const LINKS: &str = "in the bot-chat document in TextEdit, open each link the bot sent in Safari and tell me the title of each page";
    let d = desk();
    let mut doc = window(BOT_CHAT, "TextEdit", "com.apple.TextEdit", false);
    doc.info.title = "bot-chat.txt".into();
    d.add_window(doc);
    let brain = Arc::new(
        Brain::new()
            .shares(&[(Some("Safari"), LINKS)])
            .word(LINKS, "links"),
    );
    let p = harness_with(d, brain.clone(), PilotConfig::default());
    ask(&p, LINKS).await;
    assert_eq!(typed_in(&p.fake), vec![(BOT_CHAT, "links".to_string())]);
}

/// A share the planner names an app for, whose own words name a document open in another app,
/// starts in the document: the app is where its work goes on to.
#[tokio::test(start_paused = true)]
async fn a_share_in_one_app_that_names_a_document_in_another_starts_in_the_document() {
    const BOT_CHAT: WindowRef = WindowRef {
        pid: 35,
        window_id: 350,
    };
    const LINKS: &str = "in the bot-chat document in TextEdit, open each link in Safari";
    let d = desk();
    let mut doc = window(BOT_CHAT, "TextEdit", "com.apple.TextEdit", false);
    doc.info.title = "bot-chat.txt".into();
    d.add_window(doc);
    let brain = Arc::new(
        Brain::new()
            .shares(&[(Some("Notes"), GROCERIES), (Some("Safari"), LINKS)])
            .word(GROCERIES, "milk")
            .word(LINKS, "links"),
    );
    let p = harness_with(d, brain.clone(), PilotConfig::default());
    ask(
        &p,
        "write a grocery list in Notes and look up flights to Denver in Safari",
    )
    .await;
    assert_eq!(brain.of("crew").len(), 1);
    let mut typed = typed_in(&p.fake);
    typed.sort();
    assert_eq!(
        typed,
        vec![(NOTES, "milk".to_string()), (BOT_CHAT, "links".to_string())]
    );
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
    // Both loops are thinking about their first turn.
    until(|| brain.of("loop").len() >= 2).await;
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
    assert!(typed_in(&p.fake).is_empty(), "{:?}", typed_in(&p.fake));
    assert!(
        cards(&p).iter().all(|(_, _, s)| *s != AgentState::Done),
        "{:?}",
        cards(&p)
    );
}

#[tokio::test(start_paused = true)]
async fn a_task_in_a_blacked_out_app_is_refused_and_the_other_runs() {
    let d = desk();
    d.add_window(vault());
    let brain = Arc::new(
        Brain::new()
            .shares(&[
                (Some("1Password"), "copy the wifi password"),
                (Some("Notes"), GROCERIES),
            ])
            .word(GROCERIES, "milk"),
    );
    let p = harness_with(d, brain.clone(), PilotConfig::default());
    ask(
        &p,
        "copy the wifi password and also write a grocery list in Notes",
    )
    .await;
    assert_eq!(snapshots_of(&p.fake, VAULT), 0, "never looked at");
    assert_eq!(typed_in(&p.fake), vec![(NOTES, "milk".to_string())]);
    // The planner never hears that a blacked-out app is open.
    let (_, req) = &brain.of("crew")[0];
    assert!(!text_of(req).contains("1Password"), "{}", text_of(req));
    // No loop ever ran for the blacked-out task.
    assert_eq!(brain.goals(), vec![GROCERIES.to_string()]);
    let outcomes = status(&p).outcomes;
    assert!(
        outcomes
            .iter()
            .any(|(t, o)| t == "copy the wifi password" && matches!(o, StepOutcome::Blocked(_))),
        "{outcomes:?}"
    );
}

// ---------------------------------------------------------------- when the planner is not asked

#[tokio::test(start_paused = true)]
async fn one_task_never_asks_the_planner_how_to_share_it() {
    let (p, brain) = harness(Brain::new().word(GROCERIES, "milk"));
    ask(&p, GROCERIES).await;
    assert!(brain.of("crew").is_empty(), "{:?}", brain.requests());
    assert_eq!(typed_in(&p.fake), vec![(NOTES, "milk".to_string())]);
}

#[tokio::test(start_paused = true)]
async fn one_agent_allowed_never_asks_how_to_share() {
    let brain = Arc::new(Brain::new().shares(&[(Some("Notes"), GROCERIES)]));
    let cfg = PilotConfig {
        max_agents: 1,
        ..PilotConfig::default()
    };
    let p = harness_with(desk(), brain.clone(), cfg);
    ask(
        &p,
        "yo can you jot down milk in notes and also find me flights to denver in safari",
    )
    .await;
    assert!(brain.of("crew").is_empty(), "{:?}", brain.requests());
}

#[tokio::test(start_paused = true)]
async fn words_holding_a_password_never_reach_the_planner() {
    let (p, brain) = harness(Brain::new().shares(&[(Some("Notes"), GROCERIES)]));
    ask(
        &p,
        "type my password hunter2 in the login field and then open Safari",
    )
    .await;
    assert!(brain.requests().is_empty(), "{:?}", brain.requests());
}

// ---------------------------------------------------------------- when it is worth asking

fn worth_asking(said: &str) -> bool {
    let tasks = plan::split(&spans::segment(said));
    let to_loop = drive::wants_loop(said, &tasks);
    crew::may_share(said, &tasks, to_loop)
}

#[test]
fn separate_tasks_however_they_are_said_are_worth_asking_about() {
    let missed: Vec<&str> = [
        "write a grocery list in Notes and look up flights to Denver in Safari",
        "yo can you jot down milk and eggs in notes and also find me flights to denver in safari",
        "in Safari search for pizza near me while you make a new note called groceries",
        "have one agent check my mail and another one play music on spotify",
        "use two agents: one opens notes and types hello, the other opens safari and goes to nytimes.com",
        "message Sam on Slack that I'm late and add lunch with Dana to my calendar on Friday",
        "reply to Dana in Mail, then update totals in Numbers",
        "at the same time, open spotify and play some jazz, and in notes start a todo list",
        "do these in parallel: search flights to denver in safari, write a grocery list in notes",
        "open notes and type hello, and open safari and go to nytimes.com",
        "search flights to denver in safari and in notes write a packing list",
        "play some lofi on spotify plus start a packing list in notes",
        "check the weather in safari; also add call mom to my reminders",
        "meanwhile get the Q4 numbers from the sheet",
        "get two agents on it: book the flight and draft the trip email",
        "have an agent jot down milk and eggs in notes",
    ]
    .into_iter()
    .filter(|s| !worth_asking(s))
    .collect();
    assert!(missed.is_empty(), "{missed:#?}");
}

#[test]
fn one_task_or_words_to_type_are_not_worth_asking_about() {
    let asked: Vec<&str> = [
        "write a grocery list in Notes",
        "open Calculator",
        "click Add",
        "reply to Dana",
        "Annotate these swatches",
        "finish the wordle",
        "scroll down",
        "copy the address at the top",
        "find the invoice from March",
        // Words the rules type as said, "and"s and commas included.
        "Hi Dana, thanks for sending the report over this morning, and let's meet Thursday",
        "Dear Sam, I updated the spreadsheet, and the totals look right",
    ]
    .into_iter()
    .filter(|s| worth_asking(s))
    .collect();
    assert!(asked.is_empty(), "{asked:#?}");
}

// ---------------------------------------------------------------- the planner's question

#[tokio::test(start_paused = true)]
async fn the_planner_is_asked_with_the_words_and_the_open_apps_and_answers_shares() {
    let brain =
        Arc::new(Brain::new().shares(&[(Some("Notes"), GROCERIES), (Some("Safari"), FLIGHTS)]));
    let router = llm_router(brain.clone(), brain.clone(), true);
    let apps = vec!["Notes".to_string(), "Safari".to_string()];
    let got = crew::shares(
        &router,
        "groceries in notes and flights in safari",
        &apps,
        "Be brief.",
    )
    .await;
    assert_eq!(
        got,
        vec![
            Share {
                app: Some("Notes".into()),
                goal: GROCERIES.into()
            },
            Share {
                app: Some("Safari".into()),
                goal: FLIGHTS.into()
            },
        ]
    );
    let (model, req) = &brain.of("crew")[0];
    assert_eq!(model, PLAN_MODEL);
    assert_eq!(req.effort, Some(Effort::Low));
    assert_eq!(req.json_schema, Some(crew::schema()));
    assert!(req.system.starts_with(crew::CREW_PROMPT));
    assert!(
        req.system.ends_with("Be brief."),
        "the user's own instructions come last"
    );
    let text = text_of(req);
    assert!(text.contains("<transcript>groceries in notes and flights in safari</transcript>"));
    assert!(text.contains("<apps>Notes, Safari</apps>"), "{text}");
}

#[tokio::test(start_paused = true)]
async fn an_answer_out_of_shape_is_no_share() {
    for answer in [
        "not json",
        r#"{"agents": "two"}"#,
        r#"{"agents": [{"app": "Notes"}]}"#,
        r#"{"steps": []}"#,
    ] {
        let brain = Arc::new(Brain::new().crew_text(answer));
        let router = llm_router(brain.clone(), brain.clone(), true);
        assert!(
            crew::shares(&router, "x and y", &[], "").await.is_empty(),
            "{answer}"
        );
    }
    // Blank goals are dropped; an app that is only spaces is no app.
    let brain = Arc::new(Brain::new().crew_text(
        r#"{"agents": [{"app": " ", "goal": "write a grocery list"}, {"app": "Safari", "goal": " "}]}"#,
    ));
    let router = llm_router(brain.clone(), brain.clone(), true);
    assert_eq!(
        crew::shares(&router, "x and y", &[], "").await,
        vec![Share {
            app: None,
            goal: "write a grocery list".into()
        }]
    );
}

#[test]
fn the_crew_prompt_is_long_and_stable_enough_to_cache() {
    // ≥ 512 tokens to be cached: about 4 characters a token in English prose.
    assert!(
        crew::CREW_PROMPT.len() >= 2600,
        "{}",
        crew::CREW_PROMPT.len()
    );
    assert!(crew::CREW_PROMPT.split_whitespace().count() >= 400);
}

#[test]
fn the_schema_asks_for_apps_and_goals_only() {
    assert_eq!(
        crew::schema(),
        json!({
            "type": "object",
            "properties": {
                "agents": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "app": {"anyOf": [{"type": "string"}, {"type": "null"}]},
                            "goal": {"type": "string"}
                        },
                        "required": ["app", "goal"],
                        "additionalProperties": false
                    }
                }
            },
            "required": ["agents"],
            "additionalProperties": false
        })
    );
}
