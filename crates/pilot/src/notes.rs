//! App memory: short notes the agent learned in one app or site, kept on this Mac only.
//!
//! They share the skills database ([`SkillStore`]).
//! A note rests on a step of a finished task or on the person's own words ([`Evidence`]).
//! What the run saves, shows and drops is decided in `drive/memory.rs`.

use rusqlite::params;

use crate::skills::{FNV_OFFSET, FNV_PRIME, SkillError, SkillStore};

/// How many notes one app or site keeps, the latest first: they go with every turn there.
const PER_PLACE: usize = 5;
/// How long a note lasts unless it is learned again, so a wrong one never stays for good.
const KEEP_SECONDS: i64 = 90 * 24 * 60 * 60;

/// The table, made when the database opens.
/// Dates are wall-clock seconds, because the uptime clock starts again with the Mac.
pub(crate) const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS app_notes(
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    place TEXT NOT NULL,
    evidence INTEGER NOT NULL,
    worked INTEGER,
    note TEXT NOT NULL,
    learned INTEGER NOT NULL DEFAULT (unixepoch()),
    UNIQUE(place, evidence)
);";

/// What a note rests on, without its words.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Evidence {
    /// A digest of the step or of the person's words ([`Evidence::digest`]).
    pub key: i64,
    /// Whether that step worked. `None` for the person's own words.
    pub worked: Option<bool>,
}

impl Evidence {
    /// The same words give the same number on every run, so a later step can be compared.
    pub fn digest(words: &str) -> i64 {
        words.bytes().fold(FNV_OFFSET, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(FNV_PRIME)
        }) as i64
    }
}

/// One saved note.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    pub id: i64,
    /// The app's bundle id, a space, then the site when it was learned on a web page.
    pub place: String,
    pub evidence: Evidence,
    pub text: String,
}

impl Note {
    /// The app it was learned in.
    pub fn app(&self) -> &str {
        self.place.split(' ').next().unwrap_or_default()
    }
}

impl SkillStore {
    /// Every note, the oldest first, once the ones past their time are gone.
    pub fn notes(&self) -> Result<Vec<Note>, SkillError> {
        let conn = self.conn();
        conn.execute(
            "DELETE FROM app_notes WHERE learned < unixepoch() - ?1",
            params![KEEP_SECONDS],
        )?;
        let mut stmt = conn.prepare(
            "SELECT id, place, evidence, worked, note FROM app_notes ORDER BY place, id",
        )?;
        let notes = stmt.query_map([], |r| {
            Ok(Note {
                id: r.get(0)?,
                place: r.get(1)?,
                evidence: Evidence {
                    key: r.get(2)?,
                    worked: r.get(3)?,
                },
                text: r.get(4)?,
            })
        })?;
        Ok(notes.collect::<Result<_, _>>()?)
    }

    /// Saves a note, in place of the one with the same evidence, and keeps the latest few there.
    pub fn save_note(&self, place: &str, evidence: Evidence, text: &str) -> Result<(), SkillError> {
        let conn = self.conn();
        conn.execute(
            "INSERT INTO app_notes(place, evidence, worked, note) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(place, evidence) DO UPDATE
             SET worked = excluded.worked, note = excluded.note, learned = unixepoch()",
            params![place, evidence.key, evidence.worked, text],
        )?;
        conn.execute(
            "DELETE FROM app_notes WHERE place = ?1 AND id NOT IN
             (SELECT id FROM app_notes WHERE place = ?1 ORDER BY learned DESC, id DESC LIMIT ?2)",
            params![place, PER_PLACE as i64],
        )?;
        Ok(())
    }

    /// Deletes one note. False when there is none with this id.
    pub fn forget_note(&self, id: i64) -> Result<bool, SkillError> {
        let gone = self
            .conn()
            .execute("DELETE FROM app_notes WHERE id = ?1", params![id])?;
        Ok(gone > 0)
    }

    /// Deletes every note, and says how many there were.
    pub fn forget_notes(&self) -> Result<usize, SkillError> {
        Ok(self.conn().execute("DELETE FROM app_notes", [])?)
    }
}
