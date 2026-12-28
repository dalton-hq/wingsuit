//! Task checkpoints: what a restart leaves of a running task, and how the user goes on with it.

mod common;

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use common::*;
use serde_json::{Value, json};
use tokio::sync::mpsc::Sender;
use wingsuit_hands::fake::FakeDriver;
use wingsuit_llm::{LlmClient, LlmError, LlmEvent, LlmRequest, LlmResponse, Part};
use wingsuit_pilot::checkpoint::{Reached, Saved, Step};
use wingsuit_pilot::config::PilotConfig;
use wingsuit_pilot::events::PilotEvent;
use wingsuit_pilot::risk::RiskCategory;
use wingsuit_pilot::skills::SkillStore;
use wingsuit_proto::messages::AgentState;
use wingsuit_proto::screen::{WindowRef, WindowSnapshot};

const EDITOR: WindowRef = WindowRef {
    pid: 3,
    window_id: 30,
};
const APP: &str = "com.apple.Notes";
const BIGGER: &str = "m:0";
const GOAL: &str = "write the note and make the text bigger";

/// The control a turn uses, with the text to type into it.
type Move = (&'static str, Option<&'static str>);

/// A local model: the loop gets the scripted steps, one a turn.
struct Model {
    steps: Mutex<VecDeque<Move>>,
    /// After its steps it never answers, as when the Mac goes down in the middle.
    hangs: bool,
    /// What the loop was sent, turn by turn.
    turns: Mutex<Vec<String>>,
}

impl Model {
    fn new(steps: &[Move], hangs: bool) -> Arc<Self> {
        Arc::new(Self {
            steps: Mutex::new(steps.iter().copied().collect()),
            hangs,
            turns: Mutex::default(),
        })
    }

    fn turns(&self) -> Vec<String> {
        self.turns.lock().unwrap().clone()
    }
}

/// The number the turn gives the element labelled `label`.
fn n_of(seen: &str, label: &str) -> u64 {
    seen.lines()
        .filter(|l| l.contains(&format!("\"{label}\"")))
        .find_map(|l| l.split('.').next()?.trim().parse().ok())
        .unwrap_or_else(|| panic!("no {label} in:\n{seen}"))
}

#[async_trait]
impl LlmClient for Model {
    async fn complete(&self, _model: &str, req: &LlmRequest) -> Result<LlmResponse, LlmError> {
        if !req
            .system
            .starts_with(wingsuit_pilot::drive::LOCAL_DRIVE_PROMPT)
        {
            return end_turn("{}");
        }
        let text: String = req.messages[0]
            .parts
            .iter()
            .filter_map(|p| match p {
                Part::Text(t) => Some(t.as_str()),
                Part::ImagePng(_) => None,
            })
            .collect();
        self.turns.lock().unwrap().push(text.clone());
        let step = self.steps.lock().unwrap().pop_front();
        if step.is_none() && self.hangs {
            std::future::pending::<()>().await;
        }
        let actions: Vec<Value> = step
            .iter()
            .map(|(label, typed)| {
                let verb = if typed.is_some() { "type" } else { "click" };
                json!({"do": verb, "n": n_of(&text, label), "text": typed})
            })
            .collect();
        let done = actions.is_empty();
        let turn = json!({"note": "Working", "actions": actions, "done": done});
        end_turn(&turn.to_string())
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

/// A window with a note and two buttons.
fn desktop() -> Arc<FakeDriver> {
    let mut body = el(2, "AXTextArea", "Note", r(200.0, 100.0));
    body.value = Some("Old note".into());
    let fake = mail_driver();
    fake.add_window(WindowSnapshot {
        info: info(EDITOR, "Notes", APP, "Notes", true),
        elements: vec![
            el(0, "AXButton", "Bigger", r(500.0, 10.0)),
            el(1, "AXButton", "Send", r(600.0, 10.0)),
            body,
        ],
        t_ns: 1,
    });
    let mut behind = mail();
    behind.info.focused = false;
    fake.add_window(behind);
    fake.on_click(BIGGER, |s| s.info.title = "Notes (bigger)".into());
    fake
}

/// A pilot over `store`, as after a start of Wingsuit.
fn start(fake: Arc<FakeDriver>, model: &Arc<Model>, store: &Arc<SkillStore>) -> P {
    let router = llm_router(
        Arc::new(wingsuit_llm::fake::FakeLlm::new(vec![])),
        model.clone(),
        false,
    );
    let (_tx, rx) = tokio::sync::watch::channel(router);
    llm_pilot_harness_with(
        fake.clone(),
        fake,
        picker(&[]),
        PilotConfig::default(),
        rx,
        Some(store.clone()),
    )
}

/// Chooses an option of the unfinished task on the panel, from one.
async fn choose(p: &P, choice: u32) {
    let panel = status(p).progress_panel();
    let [card] = panel.agents.as_slice() else {
        panic!("no single card in {panel:?}");
    };
    assert_eq!(card.state, AgentState::Waiting);
    let question = card.question.as_ref().unwrap();
    assert_eq!(question.options, ["Continue", "Drop"]);
    let answer = PilotEvent::Answer {
        agent: card.agent.clone(),
        question: question.id,
        choice,
    };
    send(p, answer).await;
    idle(p).await;
}

/// A task cut off after one step.
fn cut_off(text: &str, risk: Option<RiskCategory>, reached: Reached) -> Saved {
    Saved {
        goal: GOAL.into(),
        checklist: None,
        app: APP.into(),
        steps: vec![Step {
            text: text.into(),
            risk,
            reached,
        }],
    }
}

/// Breaks if a restart loses the task, if it goes on without a yes, or if it runs a finished
/// step again.
#[tokio::test(start_paused = true)]
async fn a_task_cut_off_by_a_restart_goes_on_from_its_saved_steps() {
    let dir = tempfile::tempdir().unwrap();
    let before = Model::new(
        &[("Note", Some("See you at noon tomorrow")), ("Bigger", None)],
        true,
    );
    let p = start(desktop(), &before, &store(&dir));
    type_in(&p, GOAL).await;
    until(|| before.turns().len() == 3).await;
    send(&p, PilotEvent::Shutdown).await;
    until(|| !status(&p).busy).await;
    drop(p);

    let reopened = store(&dir);
    let rows = reopened.checkpoints().unwrap();
    let [(_, saved)] = rows.as_slice() else {
        panic!("not one row: {rows:?}");
    };
    assert_eq!((saved.goal.as_str(), saved.app.as_str()), (GOAL, APP));
    assert_eq!(saved.steps.len(), 2);
    assert_eq!(saved.steps[1].text, "Click Bigger in Notes");
    assert_eq!(saved.steps[1].reached, Reached::Done);
    // Neither what was typed nor what the window held is saved.
    assert!(!format!("{rows:?}").contains("noon"));
    assert!(!format!("{rows:?}").contains("Old note"));

    let fake = desktop();
    let after = Model::new(&[], false);
    let p = start(fake.clone(), &after, &reopened);
    tokio::time::sleep(ms(5_000)).await;
    assert!(after.turns().is_empty(), "it went on without a yes");
    choose(&p, 1).await;
    let first = after.turns()[0].clone();
    assert!(first.contains(GOAL));
    assert!(first.contains("Before the restart: Click Bigger in Notes → done"));
    assert!(clicks(&fake).is_empty());
    assert!(reopened.checkpoints().unwrap().is_empty());
    assert_eq!(status(&p).unfinished, None);
}

/// Breaks if a send from before the restart, or one that may have landed, is made again without
/// a question.
#[tokio::test(start_paused = true)]
async fn a_send_from_before_the_restart_is_not_repeated_unasked() {
    for (text, reached) in [
        ("Click Send in Notes", Reached::Done),
        ("Press ⌘↩ in Mail", Reached::Started),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let store = store(&dir);
        let saved = cut_off(text, Some(RiskCategory::Send), reached);
        store.save_checkpoint(None, &saved).unwrap();
        let fake = desktop();
        let model = Model::new(&[("Send", None)], false);
        let p = start(fake.clone(), &model, &store);
        choose(&p, 1).await;
        assert_eq!(model.turns().len(), 1, "{text}");
        assert!(clicks(&fake).is_empty(), "{text}");
        let asked = bars(&p.ui).iter().any(|b| b.text.contains(text));
        assert!(asked, "no question about: {text}");
    }
}

/// Breaks if a task that ended, or that the user stopped, is offered after a restart.
#[tokio::test(start_paused = true)]
async fn a_finished_or_stopped_task_leaves_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(&dir);
    let p = start(desktop(), &Model::new(&[("Bigger", None)], false), &store);
    type_in(&p, GOAL).await;
    idle(&p).await;
    assert!(store.checkpoints().unwrap().is_empty());

    let model = Model::new(&[("Bigger", None)], true);
    let p = start(desktop(), &model, &store);
    type_in(&p, GOAL).await;
    until(|| model.turns().len() == 2).await;
    assert_eq!(store.checkpoints().unwrap().len(), 1);
    type_in(&p, "stop").await;
    idle(&p).await;
    assert!(store.checkpoints().unwrap().is_empty());
}

/// Breaks if a dropped task comes back, or if words said to the question on the bar start a
/// request of their own.
#[tokio::test(start_paused = true)]
async fn the_user_drops_a_task_on_the_panel_or_in_words() {
    for in_words in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let store = store(&dir);
        let saved = cut_off("Click Bigger in Notes", None, Reached::Done);
        store.save_checkpoint(None, &saved).unwrap();
        let model = Model::new(&[], false);
        let p = start(desktop(), &model, &store);
        if in_words {
            for attached in [false, true] {
                send(&p, PilotEvent::Shell { attached }).await;
            }
            idle(&p).await;
            assert!(bars(&p.ui).iter().any(|b| b.text.contains("unfinished")));
            type_in(&p, "skip").await;
            idle(&p).await;
        } else {
            choose(&p, 2).await;
        }
        assert!(model.turns().is_empty());
        assert_eq!(status(&p).unfinished, None);
        assert!(store.checkpoints().unwrap().is_empty());
    }
}

/// Breaks if a task is lost because no window was open yet when the user chose to go on.
#[tokio::test(start_paused = true)]
async fn a_task_with_no_window_to_go_on_in_is_offered_again() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(&dir);
    let saved = cut_off("Click Bigger in Notes", None, Reached::Done);
    store.save_checkpoint(None, &saved).unwrap();
    let model = Model::new(&[], false);
    let p = start(Arc::new(FakeDriver::default()), &model, &store);
    choose(&p, 1).await;
    assert!(model.turns().is_empty());
    assert!(status(&p).unfinished.is_some());
    assert_eq!(store.checkpoints().unwrap().len(), 1);
}

/// Breaks if an unfinished task is offered for ever.
#[test]
fn an_old_task_is_not_offered() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(&dir);
    let saved = cut_off("Click Bigger in Notes", None, Reached::Done);
    store.save_checkpoint(None, &saved).unwrap();
    assert_eq!(store.checkpoints().unwrap().len(), 1);
    let db = rusqlite::Connection::open(dir.path().join("skills.db")).unwrap();
    db.execute("UPDATE checkpoints SET saved = 0", []).unwrap();
    assert!(store.checkpoints().unwrap().is_empty());
}
