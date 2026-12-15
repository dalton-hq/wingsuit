//! Latency spans, SQLite trace store and p50/p95 reports.
//!
//! Every crate records spans through a [`Tracer`]; all timestamps come from
//! the single monotonic clock `wingsuit_proto::clock::now_ns()`.

pub mod metrics;
pub mod names;
pub mod report;
pub mod span;
pub mod sqlite;

pub use span::{MemorySink, Span, SpanGuard, SpanSink, Tracer};
pub use sqlite::SqliteSink;

/// Errors from the trace store.
#[derive(Debug, thiserror::Error)]
pub enum TraceError {
    #[error("sqlite: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
}
