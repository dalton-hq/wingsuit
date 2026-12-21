//! SQLite span store: a background writer thread fed through a channel.

use crate::TraceError;
use crate::span::{Span, SpanSink};
use rusqlite::{Connection, params};
use std::fs::OpenOptions;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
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

/// Write failures, shared between the sink and its writer thread.
#[derive(Default)]
struct Stats {
    dropped: AtomicU64,
    last_error: Mutex<Option<String>>,
}

impl Stats {
    /// Count `n` lost spans and keep the error. The first failure is logged.
    fn fail(&self, n: u64, err: impl std::fmt::Display) {
        if n == 0 {
            return;
        }
        let before = self.dropped.fetch_add(n, Ordering::Relaxed);
        let msg = err.to_string();
        if before == 0 {
            eprintln!("wingsuit-trace: dropping spans, sqlite write failed: {msg}");
        }
        *self.last_error.lock().unwrap_or_else(|e| e.into_inner()) = Some(msg);
    }
}

/// Writes spans to SQLite from a background thread. `record` never blocks on I/O.
///
/// Tracing never fails the pipeline: a span that cannot be written is dropped,
/// but never silently. It is counted in [`SqliteSink::dropped`], the error is
/// kept in [`SqliteSink::last_error`], and the first failure is logged to stderr.
pub struct SqliteSink {
    tx: Mutex<Sender<Msg>>,
    handle: Mutex<Option<JoinHandle<()>>>,
    stats: Arc<Stats>,
}

impl SqliteSink {
    pub fn open(path: &Path) -> Result<Self, TraceError> {
        Self::open_inner(path, None)
    }

    pub fn open_with_attempt_log(path: &Path, log: &Path) -> Result<Self, TraceError> {
        Self::open_inner(path, Some(log.to_owned()))
    }

    fn open_inner(path: &Path, log: Option<PathBuf>) -> Result<Self, TraceError> {
        let conn = Connection::open(path)?;
        // journal_mode returns a row, so read it rather than execute it.
        let _: String = conn.query_row("PRAGMA journal_mode=WAL", [], |r| r.get(0))?;
        conn.execute_batch(SCHEMA)?;
        let (tx, rx) = channel::<Msg>();
        let stats = Arc::new(Stats::default());
        let writer_stats = stats.clone();
        let handle = std::thread::Builder::new()
            .name("wingsuit-trace-sqlite".into())
            .spawn(move || writer_loop(conn, rx, &writer_stats, log.as_deref()))
            .map_err(|e| {
                TraceError::Sqlite(rusqlite::Error::ToSqlConversionFailure(Box::new(e)))
            })?;
        Ok(Self {
            tx: Mutex::new(tx),
            handle: Mutex::new(Some(handle)),
            stats,
        })
    }

    /// Spans recorded but never written (write errors or a dead writer).
    pub fn dropped(&self) -> u64 {
        self.stats.dropped.load(Ordering::Relaxed)
    }

    /// The most recent write error, if any span was dropped.
    pub fn last_error(&self) -> Option<String> {
        self.stats
            .last_error
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn send(&self, msg: Msg) -> bool {
        self.tx
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .send(msg)
            .is_ok()
    }
}

fn append_attempt(path: &Path, span: &Span) -> std::io::Result<()> {
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(path)?;
    let mut line = serde_json::to_vec(span)?;
    line.push(b'\n');
    file.write_all(&line)
}

fn writer_loop(
    mut conn: Connection,
    rx: std::sync::mpsc::Receiver<Msg>,
    stats: &Stats,
    log: Option<&Path>,
) {
    loop {
        let Ok(first) = rx.recv() else { return };
        let mut batch = vec![first];
        batch.extend(rx.try_iter());
        let spans = batch.iter().filter(|m| matches!(m, Msg::Span(_))).count() as u64;

        if let Some(path) = log {
            for msg in &batch {
                if let Msg::Span(span) = msg
                    && span.name == crate::names::LLM_ATTEMPT
                    && let Err(error) = append_attempt(path, span)
                {
                    eprintln!("wingsuit-trace: failed to log model attempt: {error}");
                }
            }
        }
        if spans > 0 {
            match conn.transaction() {
                Ok(tx) => {
                    let mut written = 0;
                    for msg in &batch {
                        if let Msg::Span(s) = msg {
                            match insert(&tx, s) {
                                Ok(()) => written += 1,
                                Err(e) => stats.fail(1, e),
                            }
                        }
                    }
                    if let Err(e) = tx.commit() {
                        stats.fail(written, e);
                    }
                }
                Err(e) => stats.fail(spans, e),
            }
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
        if !self.send(Msg::Span(span)) {
            self.stats.fail(1, "writer thread is gone");
        }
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
