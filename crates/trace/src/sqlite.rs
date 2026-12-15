//! SQLite span store: a background writer thread fed through a channel.

use crate::TraceError;
use crate::span::{Span, SpanSink};
use rusqlite::{Connection, params};
use std::path::Path;
use std::sync::Mutex;
use std::sync::mpsc::{Sender, channel};
use std::thread::JoinHandle;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS spans(
    run TEXT NOT NULL,
    name TEXT NOT NULL,
    start_ns INTEGER NOT NULL,
    end_ns INTEGER NOT NULL,
    utterance INTEGER,
    agent TEXT,
    attrs TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS spans_run_name ON spans(run, name);
";

enum Msg {
    Span(Span),
    Flush(Sender<()>),
    Shutdown,
}

/// Writes spans to SQLite from a background thread. `record` never blocks on I/O.
pub struct SqliteSink {
    tx: Mutex<Sender<Msg>>,
    handle: Mutex<Option<JoinHandle<()>>>,
}

impl SqliteSink {
    pub fn open(path: &Path) -> Result<Self, TraceError> {
        let conn = Connection::open(path)?;
        // journal_mode returns a row, so read it rather than execute it.
        let _: String = conn.query_row("PRAGMA journal_mode=WAL", [], |r| r.get(0))?;
        conn.execute_batch(SCHEMA)?;
        let (tx, rx) = channel::<Msg>();
        let handle = std::thread::Builder::new()
            .name("wingsuit-trace-sqlite".into())
            .spawn(move || writer_loop(conn, rx))
            .map_err(|e| {
                TraceError::Sqlite(rusqlite::Error::ToSqlConversionFailure(Box::new(e)))
            })?;
        Ok(Self {
            tx: Mutex::new(tx),
            handle: Mutex::new(Some(handle)),
        })
    }

    fn send(&self, msg: Msg) -> bool {
        self.tx
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .send(msg)
            .is_ok()
    }
}

fn writer_loop(mut conn: Connection, rx: std::sync::mpsc::Receiver<Msg>) {
    loop {
        let Ok(first) = rx.recv() else { return };
        let mut batch = vec![first];
        batch.extend(rx.try_iter());

        if let Ok(tx) = conn.transaction() {
            for msg in &batch {
                if let Msg::Span(s) = msg {
                    let _ = insert(&tx, s);
                }
            }
            let _ = tx.commit();
        }

        let mut shutdown = false;
        for msg in batch {
            match msg {
                Msg::Flush(ack) => {
                    let _ = ack.send(());
                }
                Msg::Shutdown => shutdown = true,
                Msg::Span(_) => {}
            }
        }
        if shutdown {
            return;
        }
    }
}

fn insert(conn: &Connection, s: &Span) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO spans(run, name, start_ns, end_ns, utterance, agent, attrs)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            s.run,
            s.name,
            s.start_ns as i64,
            s.end_ns as i64,
            s.utterance.map(|u| u as i64),
            s.agent,
            s.attrs.to_string(),
        ],
    )?;
    Ok(())
}

impl SpanSink for SqliteSink {
    fn record(&self, span: Span) {
        self.send(Msg::Span(span));
    }

    fn flush(&self) {
        let (ack_tx, ack_rx) = channel();
        if self.send(Msg::Flush(ack_tx)) {
            let _ = ack_rx.recv();
        }
    }
}

impl Drop for SqliteSink {
    fn drop(&mut self) {
        self.send(Msg::Shutdown);
        if let Some(h) = self.handle.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = h.join();
        }
    }
}

/// Load spans (optionally for one run), ordered by start time then insertion.
pub fn load(path: &Path, run: Option<&str>) -> Result<Vec<Span>, TraceError> {
    let conn = Connection::open(path)?;
    let mut stmt = conn.prepare(
        "SELECT run, name, start_ns, end_ns, utterance, agent, attrs FROM spans
         WHERE (?1 IS NULL OR run = ?1) ORDER BY start_ns, rowid",
    )?;
    let rows = stmt.query_map(params![run], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, i64>(2)?,
            r.get::<_, i64>(3)?,
            r.get::<_, Option<i64>>(4)?,
            r.get::<_, Option<String>>(5)?,
            r.get::<_, String>(6)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (run, name, start, end, utt, agent, attrs) = row?;
        out.push(Span {
            run,
            name,
            start_ns: start as u64,
            end_ns: end as u64,
            utterance: utt.map(|u| u as u64),
            agent,
            attrs: serde_json::from_str(&attrs)?,
        });
    }
    Ok(out)
}

/// `(run, span count)` for every run in the store.
pub fn runs(path: &Path) -> Result<Vec<(String, i64)>, TraceError> {
    let conn = Connection::open(path)?;
    let mut stmt =
        conn.prepare("SELECT run, COUNT(*) FROM spans GROUP BY run ORDER BY MIN(rowid)")?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}
