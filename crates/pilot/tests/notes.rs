//! App memory: what a finished task teaches, what later tasks are shown, and how a note goes.

mod common;

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use common::*;
use serde_json::{Value, json};
use tokio::sync::mpsc::Sender;
use wingsuit_hands::fake::FakeDriver;
use wingsuit_llm::{LlmClient, LlmError, LlmEvent, LlmRequest, LlmResponse, Part};
use wingsuit_pilot::config::PilotConfig;
use wingsuit_pilot::drive::memory::LEARN_PROMPT;
use wingsuit_pilot::notes::Evidence;
use wingsuit_pilot::skills::SkillStore;
use wingsuit_proto::screen::{WindowRef, WindowSnapshot};

const EDITOR: WindowRef = WindowRef {
    pid: 3,
    window_id: 30,
};
const APP: &str = "com.apple.Notes";
const BIGGER: &str = "m:0";
const SMALLER: &str = "m:1";
const HINT: &str = "The Smaller button does nothing, Bigger works.";
const GOAL: &str = "change the text size, I always want big text here";

/// Presses the button with this name.
fn press(label: &'static str) -> (&'static str, Option<&'static str>) {
    (label, None)
}

/// A local model: the loop gets the scripted steps and then "done", and the call that writes
/// notes gets `lesson`.
struct Model {
    /// The control of each turn, with the text to type into it.
    steps: Mutex<VecDeque<(&'static str, Option<&'static str>)>>,
    lesson: Value,
    /// What the loop was sent, turn by turn.
    turns: Mutex<Vec<String>>,
    /// What the calls that write notes were sent.
    learned: Mutex<Vec<String>>,
    /// What the calls that check an edit before it runs were sent.
    reviews: Mutex<Vec<String>>,
}

impl Model {
    fn new(steps: &[(&'static str, Option<&'static str>)], lesson: Value) -> Arc<Self> {
        Arc::new(Self {
            steps: Mutex::new(steps.iter().copied().collect()),
            lesson,
            turns: Mutex::default(),
            learned: Mutex::default(),
            reviews: Mutex::default(),
        })
    }

    fn first_turn(&self) -> String {
        self.turns.lock().unwrap()[0].clone()
    }

    fn learned(&self) -> Vec<String> {
        self.learned.lock().unwrap().clone()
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
        let text: String = req.messages[0]
            .parts
            .iter()
            .filter_map(|p| match p {
                Part::Text(t) => Some(t.as_str()),
                Part::ImagePng(_) => None,
            })
            .collect();
        if req.system == LEARN_PROMPT {
            self.learned.lock().unwrap().push(text);
            return end_turn(&self.lesson.to_string());
        }
        if text.contains("\"proposed\"") {
            self.reviews.lock().unwrap().push(text);
            return end_turn(
                r#"{"requested":"","evidence":"Note","expects_reply":false,"reason":"Asked for","decision":"proceed"}"#,
            );
        }
        if !req
            .system
            .starts_with(wingsuit_pilot::drive::LOCAL_DRIVE_PROMPT)
        {
            return end_turn("{}");
        }
        self.turns.lock().unwrap().push(text.clone());
        let step = self.steps.lock().unwrap().pop_front();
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

/// A window with a note and two buttons, of which Bigger always works.
fn desktop(smaller_works: bool) -> Arc<FakeDriver> {
    let mut body = el(2, "AXTextArea", "Note", r(200.0, 100.0));
    body.value = Some("Old note".into());
    let fake = mail_driver();
    fake.add_window(WindowSnapshot {
        info: info(EDITOR, "Notes", APP, "Notes", true),
        elements: vec![
            el(0, "AXButton", "Bigger", r(500.0, 10.0)),
            el(1, "AXButton", "Smaller", r(600.0, 10.0)),
            body,
            // A window with a heading has its edits checked before they run.
            el(3, "AXHeading", "Today", r(200.0, 60.0)),
        ],
        t_ns: 1,
    });
    let mut behind = mail();
    behind.info.focused = false;
    fake.add_window(behind);
    fake.on_click(BIGGER, |s| s.info.title = "Notes (bigger)".into());
    if smaller_works {
        fake.on_click(SMALLER, |s| s.info.title = "Notes (smaller)".into());
    }
    fake
}

/// Runs one task to its end in a pilot of its own, as after a restart.
async fn task(
    fake: Arc<FakeDriver>,
    model: &Arc<Model>,
    store: &Arc<SkillStore>,
    cfg: PilotConfig,
) {
    let router = llm_router(
        Arc::new(wingsuit_llm::fake::FakeLlm::new(vec![])),
        model.clone(),
        false,
    );
    let (_tx, rx) = tokio::sync::watch::channel(router);
    let p = llm_pilot_harness_with(
        fake.clone(),
        fake,
        picker(&[]),
        cfg,
        rx,
        Some(store.clone()),
    );
    type_in(&p, GOAL).await;
    idle(&p).await;
    // The notes are written beside the user's next work.
    tokio::time::sleep(ms(100)).await;
}

fn lesson(note: &str, step: Option<usize>, said: Option<&str>) -> Value {
    json!({"notes": [{"note": note, "step": step, "said": said}], "wrong": []})
}

/// A task in which Smaller did nothing and Bigger worked, and the note it leaves.
async fn learn(store: &Arc<SkillStore>) -> Arc<Model> {
    let model = Model::new(
        &[press("Smaller"), press("Bigger")],
        lesson(HINT, Some(1), None),
    );
    task(desktop(false), &model, store, PilotConfig::default()).await;
    model
}

fn texts(store: &SkillStore) -> Vec<String> {
    store.notes().unwrap().into_iter().map(|n| n.text).collect()
}

/// Breaks if a restart loses what a task taught, or a later task is not shown it.
#[tokio::test(start_paused = true)]
async fn a_note_from_one_task_is_shown_in_a_later_one_after_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let first = learn(&store(&dir)).await;
    assert!(!first.first_turn().contains("<app_notes>"));
    assert_eq!(first.learned().len(), 1);

    let reopened = store(&dir);
    assert_eq!(texts(&reopened), [HINT]);
    let later = Model::new(&[press("Bigger")], json!({}));
    task(desktop(false), &later, &reopened, PilotConfig::default()).await;
    assert!(later.first_turn().contains(HINT));
    assert_eq!(texts(&reopened), [HINT]);
}

/// Breaks if a wish the user states is lost because the task went well.
#[tokio::test(start_paused = true)]
async fn a_smooth_task_keeps_a_lasting_wish() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(&dir);
    let wish = "Big text is what they want.";
    let model = Model::new(
        &[press("Bigger")],
        lesson(wish, None, Some("I always want big text")),
    );
    task(desktop(false), &model, &store, PilotConfig::default()).await;
    assert_eq!(texts(&store), [wish]);

    // The check of a later edit knows the wish too, or it would refuse to follow it.
    let later = Model::new(&[("Note", Some("Milk"))], json!({}));
    task(desktop(false), &later, &store, PilotConfig::default()).await;
    assert!(later.first_turn().contains(wish));
    assert!(later.reviews.lock().unwrap()[0].contains(wish));
}

/// Breaks if a note stays after its own step ended the other way.
#[tokio::test(start_paused = true)]
async fn a_step_that_ends_the_other_way_removes_its_note() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(&dir);
    learn(&store).await;
    assert_eq!(texts(&store), [HINT]);
    let model = Model::new(&[press("Smaller")], json!({}));
    task(desktop(true), &model, &store, PilotConfig::default()).await;
    assert!(texts(&store).is_empty());
}

/// Breaks if the model can't take back a note, or can delete one the task was never shown.
#[tokio::test(start_paused = true)]
async fn the_model_takes_back_only_notes_it_was_shown() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(&dir);
    learn(&store).await;
    let evidence = Evidence {
        key: 1,
        worked: None,
    };
    store
        .save_note("com.example.other ", evidence, "Another app.")
        .unwrap();
    let ids: Vec<i64> = store.notes().unwrap().iter().map(|n| n.id).collect();
    let model = Model::new(
        &[press("Smaller"), press("Bigger")],
        json!({"notes": [], "wrong": ids}),
    );
    task(desktop(false), &model, &store, PilotConfig::default()).await;
    assert_eq!(texts(&store), ["Another app."]);
}

/// Breaks if a note is saved with no evidence, or with typed words, a secret or a number in it.
#[tokio::test(start_paused = true)]
async fn only_a_note_with_evidence_and_nothing_private_is_saved() {
    let quote = Some("I always want big text");
    for (note, step, said, kept) in [
        ("Big text is what they want.", None, quote, true),
        ("Bigger is the button for it.", Some(3), None, true),
        ("They like small text.", None, Some("I like small"), false),
        ("There is a hidden menu.", Some(9), None, false),
        ("There is a hidden menu.", None, None, false),
        ("Write to see you at noon.", Some(3), None, false),
        ("The password is swordfish.", Some(3), None, false),
        ("Call 5551234 from here.", Some(3), None, false),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let store = store(&dir);
        let model = Model::new(
            &[
                ("Note", Some("See you at noon tomorrow")),
                press("Smaller"),
                press("Bigger"),
            ],
            lesson(note, step, said),
        );
        task(desktop(false), &model, &store, PilotConfig::default()).await;
        let asked = model.learned();
        assert_eq!(asked.len(), 1, "{note}");
        assert!(!asked[0].contains("noon"), "typed words left: {}", asked[0]);
        assert_eq!(texts(&store).len(), usize::from(kept), "{note}");
    }
}

/// Breaks if notes about an app outlive its place on the "Never look at" list.
#[tokio::test(start_paused = true)]
async fn an_app_that_must_not_be_looked_at_keeps_no_notes() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(&dir);
    learn(&store).await;
    let fake = mail_driver();
    fake.add_window(mail());
    let mut cfg = PilotConfig::default();
    cfg.blackout.push(APP.into());
    let model = Model::new(&[], json!({}));
    task(fake, &model, &store, cfg).await;
    assert!(!model.first_turn().contains(HINT));
    assert!(texts(&store).is_empty());
}

/// Breaks if a place keeps every note for ever, or the same evidence keeps two.
#[test]
fn a_place_keeps_its_latest_notes_and_old_ones_go() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(&dir);
    let save = |key: i64, text: &str| {
        let evidence = Evidence {
            key,
            worked: Some(true),
        };
        store.save_note("app ", evidence, text).unwrap();
    };
    for key in 0..7 {
        save(key, &format!("note {key}"));
    }
    save(6, "corrected");
    assert_eq!(
        texts(&store),
        ["note 2", "note 3", "note 4", "note 5", "corrected"]
    );

    let db = rusqlite::Connection::open(dir.path().join("skills.db")).unwrap();
    db.execute("UPDATE app_notes SET learned = 0 WHERE evidence < 6", [])
        .unwrap();
    assert_eq!(texts(&store), ["corrected"]);
    assert_eq!(store.forget_notes().unwrap(), 1);
    assert!(texts(&store).is_empty());
}
