use serde_json::json;
use std::sync::Arc;
use wingsuit_trace::sqlite::{self, SqliteSink};
use wingsuit_trace::{Span, SpanSink};

fn span(run: &str, name: &str, s: u64, e: u64, u: Option<u64>) -> Span {
    Span {
        run: run.into(),
        name: name.into(),
        start_ns: s,
        end_ns: e,
        utterance: u,
        agent: u.map(|_| "ag".to_string()),
        attrs: json!({"n": name}),
    }
}

#[test]
fn roundtrip_via_tempfile() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.db");
    let sink = SqliteSink::open(&path).unwrap();
    let spans = vec![
        span("r1", "a", 1, 1, Some(1)),
        span("r1", "b", 2, 5, None),
        span("r1", "c", 6, 6, Some(2)),
    ];
    for s in &spans {
        sink.record(s.clone());
    }
    sink.flush();
    let loaded = sqlite::load(&path, Some("r1")).unwrap();
    assert_eq!(loaded, spans);
}

#[test]
fn runs_lists_counts() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.db");
    let sink: Arc<SqliteSink> = Arc::new(SqliteSink::open(&path).unwrap());
    sink.record(span("r1", "a", 1, 1, None));
    sink.record(span("r1", "b", 2, 2, None));
    sink.record(span("r2", "a", 3, 3, None));
    sink.flush();
    let mut runs = sqlite::runs(&path).unwrap();
    runs.sort();
    assert_eq!(runs, vec![("r1".to_string(), 2), ("r2".to_string(), 1)]);
    assert_eq!(sqlite::load(&path, None).unwrap().len(), 3);
}

#[test]
fn open_bad_path_errors() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("no/such/dir/t.db");
    assert!(SqliteSink::open(&path).is_err());
}

#[test]
fn write_failures_are_counted_not_hidden() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.db");
    let sink = SqliteSink::open(&path).unwrap();
    assert_eq!(sink.dropped(), 0);
    assert_eq!(sink.last_error(), None);

    // Break the store underneath the writer: inserts now fail.
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch("DROP TABLE spans;")
        .unwrap();

    sink.record(span("r", "a", 1, 2, None));
    sink.record(span("r", "b", 3, 4, None));
    sink.flush();

    assert_eq!(sink.dropped(), 2);
    let err = sink.last_error().expect("an error is kept");
    assert!(err.contains("spans"), "error names the problem: {err}");
}

#[test]
fn only_model_attempts_reach_the_attempt_log() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("attempts.jsonl");
    let db = dir.path().join("traces.db");
    let sink = SqliteSink::open_with_attempt_log(&db, &log).unwrap();
    sink.record(span("r", "drive.turn", 1, 2, None));
    let attempt = span("r", wingsuit_trace::names::LLM_ATTEMPT, 2, 4, Some(1));
    sink.record(attempt.clone());
    sink.flush();
    let contents = std::fs::read_to_string(log).unwrap();
    assert_eq!(contents.lines().count(), 1);
    assert_eq!(serde_json::from_str::<Span>(&contents).unwrap(), attempt);
    assert_eq!(sqlite::load(&db, None).unwrap().len(), 2);
}
