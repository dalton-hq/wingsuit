//! Task checkpoints: what a running task needs to go on after a crash or a restart, kept on
//! this Mac only.
//!
//! They share the skills database ([`SkillStore`]). A request has one row from its first look
//! until it ends, however it ends, so only a request the process never saw the end of is left.
//! A step is written down before it runs: one that was on its way when Wingsuit stopped reads
//! as [`Reached::Started`], and nobody can say whether it landed.
//! What is typed or read is never saved, only the names of the controls used.

use std::sync::{Arc, Mutex, MutexGuard};

use rusqlite::params;
use serde::{Deserialize, Serialize};

use crate::copy;
use crate::risk::RiskCategory;
use crate::skills::{SkillError, SkillStore};

/// How long an unfinished task is offered.
const KEEP_SECONDS: i64 = 7 * 24 * 60 * 60;
/// The most earlier steps the model is told of, the latest ones.
const TOLD_STEPS: usize = 60;
/// The last history line a resumed task starts with.
const RESTARTED: &str = "Wingsuit stopped in the middle of this task and started again. Never run a step from before the restart again. The window may have changed: check what it shows now, then do only what is left.";

/// The table, made when the database opens.
/// Dates are wall-clock seconds, because the uptime clock starts again with the Mac.
pub(crate) const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS checkpoints(
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    state TEXT NOT NULL,
    saved INTEGER NOT NULL DEFAULT (unixepoch())
);";

/// How far a step got.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reached {
    /// It was on its way to the app, and may have landed.
    Started,
    Done,
    /// Nothing reached the app.
    Nothing,
}

/// One step that can change something.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Step {
    /// What it did, and in which app, without any words typed.
    pub text: String,
    /// Set for a step that sends, deletes, pays, posts or can't be undone.
    pub risk: Option<RiskCategory>,
    pub reached: Reached,
}

/// What is saved of a task.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Saved {
    /// The request, with the user's corrections.
    pub goal: String,
    /// The model's own list of the parts, as it last wrote it.
    pub checklist: Option<String>,
    /// The bundle id of the app it last worked in.
    pub app: String,
    pub steps: Vec<Step>,
}

/// The checkpoint of one request, shared by the agents that work on it.
pub struct Checkpoint {
    store: Arc<SkillStore>,
    live: Mutex<Live>,
}

#[derive(Default)]
struct Live {
    /// The row, once there is one.
    id: Option<i64>,
    saved: Saved,
    /// It goes on with a task from before a restart.
    resumed: bool,
    /// How many of the steps are from before the restart.
    before: usize,
    /// The loop took the task on.
    started: bool,
}

impl Live {
    fn resume(id: Option<i64>, saved: Saved) -> Self {
        Self {
            id,
            resumed: true,
            before: saved.steps.len(),
            started: false,
            saved,
        }
    }
}

/// Whether words hold what must never be written down.
fn private(text: &str) -> bool {
    crate::secrets::holds_secret(text) || crate::sources::confidential(text)
}

impl Checkpoint {
    /// For a new request: nothing is saved before [`Self::start`].
    pub fn new(store: Arc<SkillStore>) -> Self {
        Self {
            store,
            live: Mutex::default(),
        }
    }

    /// For the task in the row `id`.
    pub fn resume(store: Arc<SkillStore>, id: i64, saved: Saved) -> Self {
        Self {
            store,
            live: Mutex::new(Live::resume(Some(id), saved)),
        }
    }

    /// The request answers the question of a resumed task: it goes on with what that one did.
    pub fn carry(&self, saved: Saved) {
        *self.live() = Live::resume(None, saved);
    }

    fn live(&self) -> MutexGuard<'_, Live> {
        self.live.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Writes the row. A checkpoint that can't be written costs the way back, never the task.
    fn write(&self, live: &mut Live) {
        if let Ok(id) = self.store.save_checkpoint(live.id, &live.saved) {
            live.id = Some(id);
        }
    }

    /// Changes what is known of the task, and its row when it has one.
    fn update(&self, change: impl FnOnce(&mut Saved)) {
        let mut live = self.live();
        change(&mut live.saved);
        if live.id.is_some() {
            self.write(&mut live);
        }
    }

    /// The task begins with `goal`. A goal with a private value in it is never saved.
    pub fn start(&self, goal: &str) {
        let mut live = self.live();
        live.started = true;
        if !private(goal) {
            // Another window may be in front when the task goes on.
            let goal = goal.replace(copy::FRONT_OFF_LIMITS, "");
            live.saved.goal = goal.trim_end().to_owned();
            self.write(&mut live);
        }
    }

    /// The user corrected the running task: `corrected` makes the goal with their words.
    pub fn correct(&self, words: &[String], corrected: impl FnOnce(&str) -> String) {
        if words.iter().any(|w| private(w)) {
            // Without these words a later run would do the wrong thing.
            self.forget();
        } else {
            self.update(|saved| saved.goal = corrected(&saved.goal));
        }
    }

    pub fn checklist(&self, list: &str) {
        if !private(list) {
            self.update(|saved| saved.checklist = Some(list.to_owned()));
        }
    }

    /// The question to ask in place of `step`, when it could repeat a send, a payment or a
    /// delete from before the restart.
    pub fn question(&self, step: &Step) -> Option<String> {
        let mut live = self.live();
        let before = live.before;
        let repeats = |old: &Step| {
            old.risk.is_some()
                && old.reached != Reached::Nothing
                && (old.text == step.text
                    || old.reached == Reached::Started
                        && old.risk == step.risk
                        && old.risk != Some(RiskCategory::Other))
        };
        let mut question = None;
        let earlier = &mut live.saved.steps[..before];
        for old in earlier.iter_mut().filter(|s| repeats(s)) {
            question = Some(match old.reached {
                Reached::Started => copy::may_have_landed(&old.text),
                _ => copy::done_before(&old.text),
            });
            // Asked once: the user's answer decides from here on.
            old.risk = None;
        }
        question
    }

    /// A step is about to run in `app`: its number, or the question to ask in its place.
    pub fn begin(&self, step: Step, app: &str) -> Result<usize, String> {
        if let Some(question) = self.question(&step) {
            return Err(question);
        }
        let mut live = self.live();
        live.saved.app = app.to_owned();
        live.saved.steps.push(step);
        if live.id.is_some() {
            self.write(&mut live);
        }
        Ok(live.saved.steps.len() - 1)
    }

    pub fn end(&self, step: usize, reached: Reached) {
        self.update(|saved| saved.steps[step].reached = reached);
    }

    /// What the task had done before the restart, for the next plan's history.
    pub fn told(&self) -> Vec<String> {
        let live = self.live();
        if !live.resumed {
            return Vec::new();
        }
        let steps: Vec<&Step> = live.saved.steps[..live.before]
            .iter()
            .filter(|s| s.reached != Reached::Nothing)
            .collect();
        let mut told: Vec<String> = steps[steps.len().saturating_sub(TOLD_STEPS)..]
            .iter()
            .map(|s| {
                let end = match s.reached {
                    Reached::Started => "it may or may not have landed, check the window",
                    _ => "done",
                };
                format!("Before the restart: {} → {end}", s.text)
            })
            .collect();
        if let Some(list) = &live.saved.checklist {
            told.push(format!("Your checklist before the restart:\n{list}"));
        }
        told.push(RESTARTED.into());
        told
    }

    /// The steps before the restart that sent, deleted, paid or posted, or may have.
    pub fn submissions(&self) -> Vec<String> {
        let live = self.live();
        live.saved.steps[..live.before]
            .iter()
            .filter(|s| s.risk.is_some() && s.reached != Reached::Nothing)
            .map(|s| format!("Before the restart: {}", s.text))
            .collect()
    }

    /// Whether the task already did something before the restart.
    pub fn worked(&self) -> bool {
        let live = self.live();
        live.saved.steps[..live.before]
            .iter()
            .any(|s| s.reached != Reached::Nothing)
    }

    /// The app a task that goes on last worked in. `None` for a new request.
    pub fn resumed_app(&self) -> Option<String> {
        let live = self.live();
        live.resumed.then(|| live.saved.app.clone())
    }

    /// What a resumed task hands to the request that answers its question.
    pub fn carried(&self) -> Option<Saved> {
        let live = self.live();
        live.resumed.then(|| live.saved.clone())
    }

    /// The row and the task in it, when the loop never took a resumed task on.
    pub fn untouched(&self) -> Option<(i64, Saved)> {
        let live = self.live();
        let id = live.id.filter(|_| live.resumed && !live.started)?;
        Some((id, live.saved.clone()))
    }

    /// Deletes the row: nothing is left to go on with.
    pub fn forget(&self) {
        if let Some(id) = self.live().id.take() {
            let _ = self.store.forget_checkpoint(id);
        }
    }
}

impl SkillStore {
    /// Writes a task's row, a new one when `id` is `None`, and gives its id.
    pub fn save_checkpoint(&self, id: Option<i64>, saved: &Saved) -> Result<i64, SkillError> {
        let state = serde_json::to_string(saved).unwrap_or_default();
        let conn = self.conn();
        conn.execute(
            "INSERT INTO checkpoints(id, state) VALUES (?1, ?2)
             ON CONFLICT(id) DO UPDATE SET state = excluded.state, saved = unixepoch()",
            params![id, state],
        )?;
        Ok(id.unwrap_or_else(|| conn.last_insert_rowid()))
    }

    /// The tasks that never ended, the latest last, once the ones past their time are gone.
    pub fn checkpoints(&self) -> Result<Vec<(i64, Saved)>, SkillError> {
        let conn = self.conn();
        conn.execute(
            "DELETE FROM checkpoints WHERE saved < unixepoch() - ?1",
            params![KEEP_SECONDS],
        )?;
        let mut stmt = conn.prepare("SELECT id, state FROM checkpoints ORDER BY id")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get::<_, String>(1)?)))?;
        let rows: Vec<(i64, String)> = rows.collect::<Result<_, _>>()?;
        // A row another version wrote may not read here: it is no task to go on with.
        let read = |(id, state): (i64, String)| {
            let saved: Saved = serde_json::from_str(&state).ok()?;
            Some((id, saved))
        };
        Ok(rows.into_iter().filter_map(read).collect())
    }

    pub fn forget_checkpoint(&self, id: i64) -> Result<(), SkillError> {
        self.conn()
            .execute("DELETE FROM checkpoints WHERE id = ?1", params![id])?;
        Ok(())
    }
}
