use serde_json::json;
use wingsuit_trace::metrics::{MetricRow, compute, percentile};
use wingsuit_trace::{Span, names};

const MS: u64 = 1_000_000;

fn at(name: &str, t: u64, u: Option<u64>) -> Span {
    Span {
        run: "r".into(),
        name: name.into(),
        start_ns: t,
        end_ns: t,
        utterance: u,
        agent: None,
        attrs: json!(null),
    }
}

fn find<'a>(rows: &'a [MetricRow], m: &str) -> &'a MetricRow {
    rows.iter()
        .find(|r| r.metric == m)
        .unwrap_or_else(|| panic!("no row {m}"))
}

#[test]
fn percentile_nearest_rank() {
    let v = [50.0, 10.0, 30.0, 20.0, 40.0];
    assert_eq!(percentile(&v, 50.0), 30.0);
    assert_eq!(percentile(&v, 95.0), 50.0);
    assert_eq!(percentile(&v, 0.0), 10.0);
    assert_eq!(percentile(&v, 100.0), 50.0);
    assert!(percentile(&[], 50.0).is_nan());
}

#[test]
fn first_partial_pairs_by_utterance() {
    let spans = vec![
        at(names::VAD_SPEECH_START, 1_000 * MS, Some(1)),
        at(names::STT_FIRST_PARTIAL, 1_250 * MS, Some(1)),
        at(names::VAD_SPEECH_START, 5_000 * MS, Some(2)),
        at(names::STT_FIRST_PARTIAL, 5_400 * MS, Some(2)),
    ];
    let rows = compute(&spans);
    let r = find(&rows, "first_partial");
    assert_eq!(r.n, 2);
    assert_eq!(r.p50_ms, 250.0);
    assert_eq!(r.p95_ms, 400.0);
    assert_eq!(r.target_ms, Some(300.0));
}

#[test]
fn end_of_turn_uses_last_speech_end() {
    let spans = vec![
        at(names::VAD_SPEECH_END, 1_000 * MS, Some(1)),
        at(names::VAD_SPEECH_END, 2_000 * MS, Some(1)),
        at(names::TURN_END, 2_300 * MS, Some(1)),
    ];
    let rows = compute(&spans);
    let r = find(&rows, "end_of_turn");
    assert_eq!(r.n, 1);
    assert_eq!(r.p50_ms, 300.0);
    assert_eq!(r.target_ms, Some(500.0));
}

#[test]
fn ack_and_reply_gap() {
    let spans = vec![
        at(names::VAD_SPEECH_END, 1_000 * MS, Some(1)),
        at(names::ACK_SHOWN, 1_200 * MS, Some(1)),
        at(names::DRIVER_ACTION, 1_100 * MS, Some(1)),
    ];
    let rows = compute(&spans);
    assert_eq!(find(&rows, "ack").p50_ms, 200.0);
    assert_eq!(find(&rows, "ack").target_ms, Some(300.0));
    assert_eq!(find(&rows, "reply_gap").p50_ms, 100.0);
    assert_eq!(find(&rows, "reply_gap").target_ms, Some(500.0));
}

#[test]
fn decision_uses_durations_and_click_after_turn_end() {
    let mut d = at(names::DECIDE, 1_000 * MS, Some(1));
    d.end_ns = 1_180 * MS;
    let spans = vec![
        d,
        at(names::TURN_END, 1_000 * MS, Some(1)),
        at(names::DRIVER_ACTION, 1_400 * MS, Some(1)),
    ];
    let rows = compute(&spans);
    assert_eq!(find(&rows, "decision").p50_ms, 180.0);
    assert_eq!(find(&rows, "decision").target_ms, None);
    assert_eq!(find(&rows, "click").p50_ms, 400.0);
    assert_eq!(find(&rows, "click").target_ms, None);
}

#[test]
fn first_action_negative_when_mid_sentence() {
    let spans = vec![
        at(names::TRUTH_UTTERANCE_END, 3_000 * MS, Some(1)),
        at(names::DRIVER_ACTION, 2_500 * MS, Some(1)),
    ];
    let rows = compute(&spans);
    let r = find(&rows, "first_action_rel");
    assert_eq!(r.p50_ms, -500.0);
    assert_eq!(r.target_ms, Some(0.0));
}

#[test]
fn first_action_ignores_non_final_truth_and_falls_back() {
    let mut partial = at(names::TRUTH_UTTERANCE_END, 1_000 * MS, Some(1));
    partial.attrs = json!({"final": false});
    let mut fin = at(names::TRUTH_UTTERANCE_END, 3_000 * MS, Some(1));
    fin.attrs = json!({"final": true});
    let spans = vec![
        partial,
        fin,
        at(names::DRIVER_ACTION, 3_200 * MS, Some(1)),
        // utterance 2: only a non-final truth -> fallback to last vad.speech_end
        {
            let mut p = at(names::TRUTH_UTTERANCE_END, 9_000 * MS, Some(2));
            p.attrs = json!({"final": false});
            p
        },
        at(names::VAD_SPEECH_END, 10_000 * MS, Some(2)),
        at(names::DRIVER_ACTION, 10_100 * MS, Some(2)),
    ];
    let rows = compute(&spans);
    let r = find(&rows, "first_action_rel");
    assert_eq!(r.n, 2);
    assert_eq!(r.p50_ms, 100.0);
    assert_eq!(r.p95_ms, 200.0);
}

#[test]
fn stop_all_pairs_without_utterance() {
    let spans = vec![
        at(names::STOP_ALL_REQUESTED, 1_000 * MS, None),
        at(names::STOP_ALL_DONE, 1_040 * MS, None),
        at(names::STOP_ALL_REQUESTED, 5_000 * MS, None),
        at(names::STOP_ALL_DONE, 5_090 * MS, None),
    ];
    let rows = compute(&spans);
    let r = find(&rows, "stop_all");
    assert_eq!(r.n, 2);
    assert_eq!(r.p50_ms, 40.0);
    assert_eq!(r.p95_ms, 90.0);
    assert_eq!(r.target_ms, Some(100.0));
}

#[test]
fn task_time_pairs_by_task_attr() {
    let mut s1 = at(names::TASK_START, 1_000 * MS, None);
    s1.attrs = json!({"task": "a"});
    let mut s2 = at(names::TASK_START, 2_000 * MS, None);
    s2.attrs = json!({"task": "b"});
    let mut d2 = at(names::TASK_DONE, 5_000 * MS, None);
    d2.attrs = json!({"task": "b"});
    let mut d1 = at(names::TASK_DONE, 11_000 * MS, None);
    d1.attrs = json!({"task": "a"});
    let rows = compute(&[s1, s2, d2, d1]);
    let r = find(&rows, "task_time");
    assert_eq!(r.n, 2);
    assert_eq!(r.p50_ms, 3_000.0);
    assert_eq!(r.p95_ms, 10_000.0);
    assert_eq!(r.target_ms, Some(120_000.0));
}

#[test]
fn rows_only_when_present_and_in_table_order() {
    assert!(compute(&[]).is_empty());
    let spans = vec![
        at(names::STOP_ALL_REQUESTED, 0, None),
        at(names::STOP_ALL_DONE, 10 * MS, None),
        at(names::VAD_SPEECH_START, 100 * MS, Some(1)),
        at(names::STT_FIRST_PARTIAL, 200 * MS, Some(1)),
    ];
    let names_: Vec<_> = compute(&spans).into_iter().map(|r| r.metric).collect();
    assert_eq!(names_, vec!["first_partial", "stop_all"]);
}

#[test]
fn utterances_do_not_cross_pair() {
    let spans = vec![
        at(names::VAD_SPEECH_START, 1_000 * MS, Some(1)),
        at(names::STT_FIRST_PARTIAL, 1_100 * MS, Some(2)),
    ];
    assert!(compute(&spans).is_empty());
}

#[test]
fn reply_gap_ignores_events_before_the_final_speech_end() {
    // A pause at 1.0 s, a mid-sentence action at 2.5 s, the final speech end at
    // 3.0 s, then the ack at 3.2 s. The reply after speech end is the ack: 200 ms.
    let spans = vec![
        at(names::VAD_SPEECH_END, 1_000 * MS, Some(1)),
        at(names::DRIVER_ACTION, 2_500 * MS, Some(1)),
        at(names::VAD_SPEECH_END, 3_000 * MS, Some(1)),
        at(names::ACK_SHOWN, 3_200 * MS, Some(1)),
    ];
    let rows = compute(&spans);
    let r = find(&rows, "reply_gap");
    assert_eq!(r.n, 1);
    assert_eq!(r.p50_ms, 200.0);
}

#[test]
fn reply_gap_counts_an_utterance_whose_only_action_was_mid_sentence() {
    // No earlier pause: the action at 2.5 s precedes the only speech end. The
    // ack after speech end still yields a sample instead of dropping out of n.
    let spans = vec![
        at(names::DRIVER_ACTION, 2_500 * MS, Some(1)),
        at(names::VAD_SPEECH_END, 3_000 * MS, Some(1)),
        at(names::ACK_SHOWN, 3_150 * MS, Some(1)),
    ];
    let rows = compute(&spans);
    let r = find(&rows, "reply_gap");
    assert_eq!(r.n, 1);
    assert_eq!(r.p50_ms, 150.0);
}

#[test]
fn first_partial_uses_the_explicit_voice_segment_after_a_wordless_turn() {
    let mut partial = at(names::STT_FIRST_PARTIAL, 5_320 * MS, Some(1));
    partial.attrs = json!({"vad_at_receipt":2});
    let rows = compute(&[
        at(names::VAD_SPEECH_START, 1_000 * MS, Some(1)),
        partial,
        at(names::VAD_SPEECH_START, 5_000 * MS, Some(2)),
    ]);
    let r = find(&rows, "first_partial");
    assert_eq!(r.n, 1);
    assert_eq!(r.p50_ms, 320.0);
}

#[test]
fn first_partial_omits_conflicting_or_unpaired_onsets() {
    let mut other_run = at(names::STT_FIRST_PARTIAL, 1_500 * MS, Some(1));
    other_run.run = "another run".into();
    let mut missing = at(names::STT_FIRST_PARTIAL, 5_320 * MS, Some(2));
    missing.attrs = json!({"vad_at_receipt":null});
    let mut stale = at(names::STT_FIRST_PARTIAL, 4_990 * MS, Some(1));
    stale.attrs = json!({"vad_at_receipt":2});
    for partial in [
        stale,
        other_run,
        missing,
        at(names::STT_FIRST_PARTIAL, 5_320 * MS, Some(1)),
        at(names::STT_FIRST_PARTIAL, 500 * MS, Some(1)),
    ] {
        let rows = compute(&[
            at(names::VAD_SPEECH_START, 1_000 * MS, Some(1)),
            at(names::VAD_SPEECH_START, 5_000 * MS, Some(2)),
            partial,
        ]);
        assert!(rows.is_empty(), "{rows:?}");
    }
}
