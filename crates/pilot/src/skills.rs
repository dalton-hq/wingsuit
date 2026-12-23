//! Skills: requests that ran with every step checked, stored so the same request on the same
//! screen can run again without a model call.
//!
//! A skill is keyed by the app (bundle id, or name when there is none), the normalized intent
//! ([`intent_key`]) and a fingerprint of the window the request started in ([`fingerprint`]).
//! Its steps are selectors (role, label, path): replay finds each element again in a fresh
//! snapshot, and only when exactly one element matches. The pilot never records or looks up a
//! skill for an app on the blackout list.
//!
//! Known gap: the set of skills whose forget failed lives in this process only, so another core
//! on the same database (a headless `wingsuit mcp`) may still replay one until the delete lands.

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Deserializer, Serialize};
use tokio::sync::Notify;
use wingsuit_eyes::candidates::actionable;
use wingsuit_eyes::text::words;
use wingsuit_proto::clock::now_ns;
use wingsuit_proto::screen::{ActionKind, Element, WindowSnapshot};

use crate::commit::ActionClass;

/// How long a call waits on another process's lock on the database (the app core and a
/// headless `wingsuit mcp` core share it).
const BUSY_TIMEOUT: Duration = Duration::from_secs(2);

/// How many actionable elements the fingerprint reads (pinned).
const FINGERPRINT_ELEMENTS: usize = 30;
pub(crate) const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
pub(crate) const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;
/// Separates the role from the label, and one element from the next.
const FIELD_SEP: u8 = b'|';
const ELEMENT_SEP: u8 = 0x1e;

/// How an element is found again: what it is, what it says, where it sits in the tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Selector {
    pub role: String,
    pub label: String,
    pub path: String,
    /// Which of several look-alikes (a grid's identical cells) was chosen. Never stored with a
    /// skill: it holds only for the screen it was read from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub twin: Option<Twin>,
    /// It was a text field or area named by the text it held ([`named_by_its_text`]): emptied
    /// or typed into, the one at its place is still it. Never stored with a skill.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub by_text: bool,
}

/// One of several elements with the same role, label and path, seen at `at` (whole points). It
/// binds again only to the one look-alike still exactly there: a board that moved is read again,
/// never guessed. A twin that changed (an empty cell now holding a piece) is no longer a
/// look-alike, so the others keep their places through a batch of moves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Twin {
    pub at: [i64; 4],
}

/// A text field or area (never a password field) whose label is only the text it holds.
fn named_by_its_text(el: &Element) -> bool {
    !el.secure
        && crate::commit::is_text_role(&el.role)
        && !el.label.is_empty()
        && el.value.as_deref() == Some(el.label.as_str())
}

fn whole(el: &Element) -> [i64; 4] {
    let f = &el.frame;
    // Rounded to whole points: a frame read twice may differ in a fraction.
    #[allow(clippy::cast_possible_truncation)]
    [f.x, f.y, f.w, f.h].map(|v| v.round() as i64)
}

impl Selector {
    pub fn of(el: &Element) -> Self {
        Self {
            role: el.role.clone(),
            label: el.label.clone(),
            path: el.path.clone(),
            twin: None,
            by_text: named_by_its_text(el),
        }
    }

    /// `el` as read in `snap`: when look-alikes share its role, label and path, which of them
    /// it is and where it sat, so a planned click on one cell of a grid finds that cell again.
    pub fn within(snap: &WindowSnapshot, el: &Element) -> Self {
        let mut sel = Self::of(el);
        if snap
            .elements
            .iter()
            .filter(|e| sel.matches(e))
            .nth(1)
            .is_some()
        {
            sel.twin = Some(Twin { at: whole(el) });
        }
        sel
    }

    /// `el` has this role, label and place in the tree. A text field or area with no name of
    /// its own is labelled with what it holds, so typing renames it: one named by its own text
    /// is still the one at this place ("First Text View" reads "Shopping" once typed into), and
    /// so is the one this selector read named by its text, once emptied.
    pub fn matches(&self, el: &Element) -> bool {
        el.role == self.role
            && el.path == self.path
            && (el.label == self.label
                || named_by_its_text(el)
                || (self.by_text && !el.secure && crate::commit::is_text_role(&el.role)))
    }

    /// The one element of `snap` this selects. `None` when none or more than one match: a
    /// selector never guesses between look-alikes. A selector read with its twins takes back
    /// the one look-alike exactly where it was.
    pub fn find_unique<'a>(&self, snap: &'a WindowSnapshot) -> Option<&'a Element> {
        let mut it = snap
            .elements
            .iter()
            .filter(|e| self.matches(e) && self.twin.is_none_or(|twin| whole(e) == twin.at));
        let first = it.next()?;
        it.next().is_none().then_some(first)
    }
}

/// One step of a skill.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillStep {
    pub action: ActionKind,
    pub role: String,
    pub label: String,
    pub path: String,
    /// A `Type` step typed the user's words. The words themselves are never stored. Older
    /// rows kept them (or `null`) here; any words read as `true`.
    #[serde(default, deserialize_with = "typed_flag")]
    pub text: bool,
    /// The commit class the step landed with. A replay never classifies it lower: a step
    /// recorded Risky replays Risky and counts down, though no model scores it. `None` in
    /// older rows.
    #[serde(default)]
    pub class: Option<ActionClass>,
    /// The step showed a confirm before it landed. Replays as Risky too.
    #[serde(default)]
    pub confirmed: bool,
}

/// `text` as stored: a flag now, the words (or `null`) in older rows.
fn typed_flag<'de, D: Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Stored {
        Flag(bool),
        Words(#[allow(dead_code)] String),
    }
    Ok(match Option::<Stored>::deserialize(d)? {
        Some(Stored::Flag(b)) => b,
        Some(Stored::Words(_)) => true,
        None => false,
    })
}

impl SkillStep {
    pub fn selector(&self) -> Selector {
        Selector {
            role: self.role.clone(),
            label: self.label.clone(),
            path: self.path.clone(),
            twin: None,
            by_text: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skill {
    pub id: i64,
    pub app: String,
    pub intent: String,
    pub fingerprint: u64,
    pub steps: Vec<SkillStep>,
    /// Times it was replayed in full.
    pub uses: u32,
    /// When it was recorded or last replayed (`CLOCK_UPTIME_RAW` ns).
    pub last_used: u64,
}

#[derive(Debug, thiserror::Error)]
pub enum SkillError {
    #[error("skills database: {0}")]
    Db(#[from] rusqlite::Error),
    #[error("skill steps: {0}")]
    Json(#[from] serde_json::Error),
}

/// The skills database. Calls are short; one connection behind a lock serves every agent.
///
/// A skill whose forget failed (the database was locked by another core, say) is never
/// replayed: its id stays in memory and the forget is tried again at the start of every later
/// call, once and without waiting on the lock, until it goes through.
pub struct SkillStore {
    conn: Mutex<Connection>,
    /// Skills to forget whose delete has not gone through yet. Never replayed.
    unforgotten: Mutex<BTreeSet<i64>>,
    /// How long an ordinary call waits on another process's lock.
    busy: Mutex<Duration>,
    /// Ends a call that learns notes on this Mac's own model, when a turn needs the model.
    pub(crate) learning: Notify,
}

impl SkillStore {
    /// Opens (or creates) the database at `path`.
    pub fn open(path: &Path) -> Result<Self, SkillError> {
        let conn = Connection::open(path)?;
        conn.busy_timeout(BUSY_TIMEOUT)?;
        // What is deleted is overwritten too, not only unlinked.
        conn.execute_batch("PRAGMA secure_delete = ON;")?;
        conn.execute_batch(crate::notes::SCHEMA)?;
        conn.execute_batch(crate::checkpoint::SCHEMA)?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS skills(
                id INTEGER PRIMARY KEY,
                app TEXT NOT NULL,
                intent TEXT NOT NULL,
                fingerprint INTEGER NOT NULL,
                steps TEXT NOT NULL,
                uses INTEGER NOT NULL DEFAULT 0,
                last_used INTEGER NOT NULL DEFAULT 0
            );
            CREATE INDEX IF NOT EXISTS skills_key ON skills(app, intent, fingerprint);",
        )?;
        Ok(Self {
            conn: Mutex::new(conn),
            unforgotten: Mutex::default(),
            busy: Mutex::new(BUSY_TIMEOUT),
            learning: Notify::new(),
        })
    }

    /// How long a call waits on another process's lock before it fails (2 s from `open`).
    pub fn set_busy_timeout(&self, timeout: Duration) -> Result<(), SkillError> {
        let conn = self.conn();
        conn.busy_timeout(timeout)?;
        *self.busy.lock().unwrap_or_else(|e| e.into_inner()) = timeout;
        Ok(())
    }

    pub(crate) fn conn(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn unforgotten(&self) -> MutexGuard<'_, BTreeSet<i64>> {
        self.unforgotten.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The connection, after one more try at every forget that failed before. Each try is made
    /// once and never waits on another process's lock (the connection is held meanwhile): one
    /// that fails is left for the next call.
    fn ready(&self) -> MutexGuard<'_, Connection> {
        let conn = self.conn();
        let mut pending = self.unforgotten();
        if !pending.is_empty() && conn.busy_timeout(Duration::ZERO).is_ok() {
            pending.retain(|id| {
                conn.execute("DELETE FROM skills WHERE id = ?1", params![id])
                    .is_err()
            });
            let busy = *self.busy.lock().unwrap_or_else(|e| e.into_inner());
            // A failure here leaves calls failing fast on a lock: still correct.
            let _ = conn.busy_timeout(busy);
        }
        conn
    }

    /// Whether a skill's forget has not gone through yet (it must not be replayed).
    pub fn is_unforgotten(&self, id: i64) -> bool {
        self.unforgotten().contains(&id)
    }

    /// Stores the steps of a fully checked request, replacing any skill with the same app,
    /// intent and fingerprint. Returns the new skill's id.
    pub fn record(
        &self,
        app: &str,
        intent: &str,
        fingerprint: u64,
        steps: &[SkillStep],
    ) -> Result<i64, SkillError> {
        let steps = serde_json::to_string(steps)?;
        let intent = intent_key(intent);
        let conn = self.ready();
        conn.execute(
            "DELETE FROM skills WHERE app = ?1 AND intent = ?2 AND fingerprint = ?3",
            params![app, intent, fingerprint as i64],
        )?;
        conn.execute(
            "INSERT INTO skills(app, intent, fingerprint, steps, uses, last_used)
             VALUES (?1, ?2, ?3, ?4, 0, ?5)",
            params![app, intent, fingerprint as i64, steps, now_ns() as i64],
        )?;
        Ok(conn.last_insert_rowid())
    }

    /// The skill for this app, intent and starting screen.
    pub fn find(
        &self,
        app: &str,
        intent: &str,
        fingerprint: u64,
    ) -> Result<Option<Skill>, SkillError> {
        let row = self
            .ready()
            .query_row(
                "SELECT id, app, intent, fingerprint, steps, uses, last_used FROM skills
                 WHERE app = ?1 AND intent = ?2 AND fingerprint = ?3
                 ORDER BY id DESC LIMIT 1",
                params![app, intent_key(intent), fingerprint as i64],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, i64>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, i64>(5)?,
                        r.get::<_, i64>(6)?,
                    ))
                },
            )
            .optional()?;
        let Some((id, app, intent, fp, steps, uses, last_used)) = row else {
            return Ok(None);
        };
        if self.is_unforgotten(id) {
            return Ok(None);
        }
        Ok(Some(Skill {
            id,
            app,
            intent,
            fingerprint: fp as u64,
            steps: serde_json::from_str(&steps)?,
            uses: u32::try_from(uses).unwrap_or(u32::MAX),
            last_used: last_used as u64,
        }))
    }

    /// Whether any skill exists for this app and intent, whatever the screen: a cheap test
    /// before the pilot takes a snapshot to fingerprint.
    pub fn has(&self, app: &str, intent: &str) -> Result<bool, SkillError> {
        let conn = self.ready();
        let mut stmt = conn.prepare("SELECT id FROM skills WHERE app = ?1 AND intent = ?2")?;
        let ids = stmt.query_map(params![app, intent_key(intent)], |r| r.get::<_, i64>(0))?;
        for id in ids {
            if !self.is_unforgotten(id?) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// One more full replay.
    pub fn touch(&self, id: i64) -> Result<(), SkillError> {
        self.ready().execute(
            "UPDATE skills SET uses = uses + 1, last_used = ?2 WHERE id = ?1",
            params![id, now_ns() as i64],
        )?;
        Ok(())
    }

    /// Drops a skill (its task was rolled back). When the delete fails, the skill is still
    /// never replayed: it is kept aside and the delete tried again on the next call.
    pub fn forget(&self, id: i64) -> Result<(), SkillError> {
        let res = self
            .ready()
            .execute("DELETE FROM skills WHERE id = ?1", params![id]);
        match res {
            Ok(_) => {
                self.unforgotten().remove(&id);
                Ok(())
            }
            Err(e) => {
                self.unforgotten().insert(id);
                Err(e.into())
            }
        }
    }
}

/// FNV-1a over the window title and the first 30 actionable elements' `role|label`. Values,
/// frames and static text are left out: the same screen with other text typed in it is the
/// same starting point.
pub fn fingerprint(snap: &WindowSnapshot) -> u64 {
    let mut h = FNV_OFFSET;
    let mut eat = |bytes: &[u8]| {
        for b in bytes {
            h ^= u64::from(*b);
            h = h.wrapping_mul(FNV_PRIME);
        }
    };
    eat(snap.info.title.as_bytes());
    for e in snap
        .elements
        .iter()
        .filter(|e| actionable(e))
        .take(FINGERPRINT_ELEMENTS)
    {
        eat(&[ELEMENT_SEP]);
        eat(e.role.as_bytes());
        eat(&[FIELD_SEP]);
        eat(e.label.as_bytes());
    }
    h
}

/// The normalized intent: the meaningful words ([`words`]) joined by spaces.
pub fn intent_key(text: &str) -> String {
    words(text).join(" ")
}
