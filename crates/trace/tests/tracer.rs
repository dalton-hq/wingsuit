use serde_json::json;
use std::sync::Arc;
use wingsuit_trace::{MemorySink, Tracer, names};

fn setup() -> (Tracer, Arc<MemorySink>) {
    let sink = Arc::new(MemorySink::new());
    (Tracer::new("run-1", sink.clone()), sink)
}

#[test]
fn mark_records_instant() {
    let (t, sink) = setup();
    t.mark(
        names::VAD_SPEECH_START,
        Some(7),
        Some("a1"),
        json!({"k": 1}),
    );
    let spans = sink.spans();
    assert_eq!(spans.len(), 1);
    let s = &spans[0];
    assert_eq!(s.start_ns, s.end_ns);
    assert_eq!(s.run, "run-1");
    assert_eq!(s.name, "vad.speech_start");
    assert_eq!(s.utterance, Some(7));
    assert_eq!(s.agent.as_deref(), Some("a1"));
    assert_eq!(s.attrs, json!({"k": 1}));
    assert_eq!(t.run_id(), "run-1");
}

#[test]
fn mark_at_uses_given_time() {
    let (t, sink) = setup();
    t.mark_at(names::TURN_END, 42, None, None, json!(null));
    let s = &sink.spans()[0];
    assert_eq!((s.start_ns, s.end_ns), (42, 42));
}

#[test]
fn guard_records_on_drop() {
    let (t, sink) = setup();
    {
        let _g = t
            .start(names::DECIDE)
            .utterance(3)
            .agent("x")
            .attr("q", json!(1));
        assert!(sink.spans().is_empty());
    }
    let spans = sink.spans();
    assert_eq!(spans.len(), 1);
    assert_eq!(spans[0].name, "decide");
    assert_eq!(spans[0].utterance, Some(3));
    assert_eq!(spans[0].agent.as_deref(), Some("x"));
    assert_eq!(spans[0].attrs["q"], json!(1));
}

#[test]
fn guard_end_sets_duration() {
    let (t, sink) = setup();
    let g = t.start(names::DECIDE);
    std::thread::sleep(std::time::Duration::from_millis(2));
    g.end();
    let spans = sink.spans();
    assert_eq!(
        spans.len(),
        1,
        "end must record exactly once (no double record on drop)"
    );
    assert!(spans[0].end_ns - spans[0].start_ns >= 2_000_000);
}

#[test]
fn noop_is_silent() {
    let t = Tracer::noop();
    t.mark("x", None, None, json!(null));
    t.start("y").end();
    let _ = t.run_id();
}
