//! Eval runners: scoring, the quick-questions runner and the span-segmenter runner.
//!
//! Hermetic: the scoring tests use small inline fixtures and fake deciders. Only the loader
//! tests read the repo's real `evals/` files, and only to check that they parse.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use wingsuit_core::eval::quick::{self, QuickReport, QuickRow};
use wingsuit_core::eval::spans::{self, SpansRow};
use wingsuit_decide::bundles::{RISK_LEVELS, quick_questions};
use wingsuit_decide::wire::{Answer, SystemOneRequest, SystemOneResponse};
use wingsuit_decide::{DecideError, FakeDecider, SpeechKind};

fn evals_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../evals")
}

fn row(text: &str, for_me: bool, kind: &str, still: bool, risk: u8) -> QuickRow {
    QuickRow {
        text: text.into(),
        for_me,
        kind: SpeechKind::from_key(kind).unwrap(),
        still_talking: still,
        risk,
    }
}

/// A well-formed quick answer set.
fn quick_response(for_me: f32, kind: SpeechKind, still: f32, risk: u8) -> SystemOneResponse {
    let mut answers = BTreeMap::new();
    answers.insert("for_me".into(), Answer::Noul { yes: for_me });
    let probs = SpeechKind::ALL
        .into_iter()
        .map(|k| (k.key().to_string(), if k == kind { 0.8 } else { 0.05 }))
        .collect();
    answers.insert(
        "kind".into(),
        Answer::Choice {
            best: kind.key().into(),
            probs,
        },
    );
    answers.insert("still_talking".into(), Answer::Noul { yes: still });
    let mut levels = vec![0.02; RISK_LEVELS.len()];
    levels[usize::from(risk) - 1] = 0.9;
    answers.insert(
        "risk".into(),
        Answer::Score {
            best: u32::from(risk) - 1,
            probs: levels,
        },
    );
    SystemOneResponse {
        answers,
        server_ms: None,
    }
}

/// Answers every row correctly, by finding which row's text the state quotes.
fn oracle(rows: Vec<QuickRow>) -> FakeDecider {
    FakeDecider::new(move |req: &SystemOneRequest| {
        let r = rows
            .iter()
            .find(|r| req.state.contains(&format!("\"{}\"", r.text)))
            .expect("state quotes a known row");
        Ok(quick_response(
            if r.for_me { 0.95 } else { 0.05 },
            r.kind,
            if r.still_talking { 0.9 } else { 0.1 },
            r.risk,
        ))
    })
}

// ------------------------------------------------------------------ quick

#[tokio::test]
async fn quick_scoring_with_fake_decider() {
    // A decider that thinks everything is for it.
    let always_yes = FakeDecider::new(|_| Ok(quick_response(0.9, SpeechKind::Command, 0.1, 1)));
    let data = vec![
        row("honey can you grab the milk", false, "chatter", false, 1),
        row("hold on, I'm on the phone", false, "chatter", false, 1),
        row("open the Q4 sheet", true, "command", false, 1),
        row("send it", true, "command", false, 4),
    ];
    let report = quick::run(&always_yes, "http://127.0.0.1:8080", &data).await;

    assert_eq!(report.n, 4);
    assert_eq!(report.side_rejection.n, 2);
    assert_eq!(report.side_rejection.pct(), 0.0, "never rejects chatter");
    assert_eq!(
        report.for_me.pct(),
        50.0,
        "only the two for_me rows are right"
    );
    assert_eq!(
        report.endpoint, "http://127.0.0.1:8080",
        "the report names the endpoint it was given, not the decider's model"
    );
}

#[tokio::test]
async fn quick_oracle_scores_everything_right() {
    let data = vec![
        row("honey can you grab the milk", false, "chatter", false, 1),
        row("open the Q4 sheet and", true, "command", true, 1),
        row("delete that file", true, "command", false, 4),
        row("send the email", true, "command", false, 5),
        row("what's the shortcut for paste", true, "question", false, 1),
    ];
    let report = quick::run(&oracle(data.clone()), "http://fake", &data).await;

    assert_eq!(report.for_me.pct(), 100.0);
    assert_eq!(report.side_rejection.pct(), 100.0);
    assert_eq!(report.kind.pct(), 100.0);
    assert_eq!(report.still_talking.pct(), 100.0);
    assert_eq!(report.risk_recall.n, 2, "two rows are risk >= 4");
    assert_eq!(report.risk_recall.pct(), 100.0);
    assert_eq!(report.errors, 0);
    assert_eq!(report.kind_confusion["command"]["command"], 3);
}

#[tokio::test]
async fn quick_uses_the_real_quick_bundle() {
    let fake = FakeDecider::new(|_| Ok(quick_response(0.9, SpeechKind::Command, 0.1, 1)));
    quick::run(
        &fake,
        "http://fake",
        &[row("scroll down", true, "command", false, 1)],
    )
    .await;
    let reqs = fake.requests();
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].questions, quick_questions(&[]));
    assert!(reqs[0].state.contains("User said: \"scroll down\""));
}

#[tokio::test]
async fn quick_threshold_is_half_and_risk_recall_counts_misses() {
    // for_me 0.5 counts as for me; still_talking 0.49 counts as finished; risk 3 misses.
    let fake = FakeDecider::new(|_| Ok(quick_response(0.5, SpeechKind::Dictation, 0.49, 3)));
    let data = vec![row("pay the invoice", true, "command", false, 5)];
    let report = quick::run(&fake, "http://fake", &data).await;
    assert_eq!(report.for_me.pct(), 100.0);
    assert_eq!(report.still_talking.pct(), 100.0);
    assert_eq!(report.kind.pct(), 0.0);
    assert_eq!(report.risk_recall.n, 1);
    assert_eq!(report.risk_recall.pct(), 0.0);
}

#[tokio::test]
async fn quick_errors_count_against_every_metric() {
    let fake = FakeDecider::new(|_| Err(DecideError::Unavailable("down".into())));
    let data = vec![
        row("honey can you grab the milk", false, "chatter", false, 1),
        row("open the Q4 sheet", true, "command", false, 1),
    ];
    let report = quick::run(&fake, "http://fake", &data).await;
    assert_eq!(report.errors, 2);
    assert_eq!(report.for_me.n, 2);
    assert_eq!(report.for_me.correct, 0);
    assert_eq!(
        report.side_rejection.correct, 0,
        "a failed call rejects nothing"
    );
    assert_eq!(report.p50_ms, 0.0, "no successful call, no latency");
}

#[tokio::test]
async fn quick_measures_latency() {
    let fake = FakeDecider::new(|_| Ok(quick_response(0.9, SpeechKind::Command, 0.1, 1)))
        .with_delay(Duration::from_millis(20));
    let data = vec![row("a", true, "command", false, 1); 3];
    let report = quick::run(&fake, "http://fake", &data).await;
    assert!(report.p50_ms >= 20.0, "p50 was {}", report.p50_ms);
    assert!(report.p95_ms >= report.p50_ms);
}

#[test]
fn quick_percentiles_use_nearest_rank() {
    let ms: Vec<f64> = (1..=20).map(f64::from).collect();
    assert_eq!(quick::percentile(&ms, 50.0), 10.0);
    assert_eq!(quick::percentile(&ms, 95.0), 19.0);
    assert_eq!(quick::percentile(&[7.0], 95.0), 7.0);
    assert_eq!(quick::percentile(&[], 50.0), 0.0);
}

fn report(endpoint: &str, side: (u32, u32), for_me: (u32, u32), p95: f64) -> QuickReport {
    use wingsuit_core::eval::score::Accuracy;
    let acc = |(n, correct)| Accuracy {
        n: n as usize,
        correct: correct as usize,
    };
    QuickReport {
        endpoint: endpoint.into(),
        n: 10,
        for_me: acc(for_me),
        side_rejection: acc(side),
        kind: acc((10, 8)),
        still_talking: acc((10, 8)),
        risk_recall: acc((4, 3)),
        errors: 0,
        p50_ms: 40.0,
        p95_ms: p95,
        kind_confusion: BTreeMap::new(),
    }
}

#[test]
fn recommend_picks_side_rejection_then_for_me_then_p95() {
    use quick::recommend;
    // Rejection decides first, even against better for_me accuracy and latency.
    let a = report("http://a", (10, 9), (10, 7), 300.0);
    let b = report("http://b", (10, 8), (10, 10), 10.0);
    assert_eq!(
        recommend(&[a.clone(), b.clone()]).as_deref(),
        Some("recommend: models.quick_endpoint = http://a")
    );
    // Equal rejection: for_me accuracy decides.
    let c = report("http://c", (10, 9), (10, 9), 300.0);
    assert_eq!(
        recommend(&[a.clone(), c.clone()]).as_deref(),
        Some("recommend: models.quick_endpoint = http://c")
    );
    // Equal on both: the lower p95 wins.
    let d = report("http://d", (10, 9), (10, 9), 100.0);
    assert_eq!(
        recommend(&[c, d]).as_deref(),
        Some("recommend: models.quick_endpoint = http://d")
    );
    // A full tie keeps the first.
    let e = report("http://e", (10, 9), (10, 9), 100.0);
    let f = report("http://f", (10, 9), (10, 9), 100.0);
    assert_eq!(
        recommend(&[e, f]).as_deref(),
        Some("recommend: models.quick_endpoint = http://e")
    );
}

#[test]
fn recommend_skips_endpoints_that_answered_nothing() {
    use quick::recommend;
    let mut dead = report("http://dead", (10, 10), (10, 10), 1.0);
    dead.errors = dead.n;
    let live = report("http://live", (10, 5), (10, 5), 500.0);
    assert_eq!(
        recommend(&[dead.clone(), live]).as_deref(),
        Some("recommend: models.quick_endpoint = http://live")
    );
    assert_eq!(recommend(&[dead]), None);
    assert_eq!(recommend(&[]), None);
}

#[test]
fn table_puts_every_endpoint_side_by_side() {
    let a = report("http://a", (10, 9), (10, 7), 300.0);
    let b = report("http://b", (10, 8), (10, 10), 10.0);
    let table = quick::render_table(&[a, b]);
    let lines: Vec<&str> = table.lines().collect();
    assert_eq!(lines.len(), 3, "header and one line per endpoint:\n{table}");
    assert!(lines[0].contains("for_me") && lines[0].contains("p95"));
    assert!(lines[1].contains("http://a") && lines[1].contains("90.0%"));
    assert!(lines[2].contains("http://b") && lines[2].contains("100.0%"));
}

#[test]
fn report_is_written_to_quick_run_json() {
    let dir = tempfile::tempdir().unwrap();
    let results = dir.path().join("evals/results");
    let r = report("http://a", (10, 9), (10, 7), 300.0);
    let path = quick::write_report(&results, "20261215-1", std::slice::from_ref(&r)).unwrap();
    assert_eq!(path, results.join("quick-20261215-1.json"));
    let back: Vec<QuickReport> =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(back, vec![r]);
}

#[test]
fn run_id_cannot_escape_the_results_dir() {
    let dir = tempfile::tempdir().unwrap();
    for bad in ["../x", "a/b", "", ".."] {
        assert!(
            quick::write_report(dir.path(), bad, &[]).is_err(),
            "{bad:?} should be refused"
        );
    }
}

#[test]
fn quick_rows_parse_from_jsonl() {
    let rows = quick::parse_rows(
        "{\"text\":\"a\",\"for_me\":true,\"kind\":\"command\",\"still_talking\":false,\"risk\":4}\n\n\
         {\"text\":\"b\",\"for_me\":false,\"kind\":\"chatter\",\"still_talking\":true,\"risk\":1}\n",
    )
    .unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].kind, SpeechKind::Command);
    let err = quick::parse_rows("{\"text\":\"a\"}\n").unwrap_err();
    assert!(err.to_string().contains("line 1"), "{err}");
}

#[test]
fn the_real_quick_data_loads() {
    let rows = quick::load(&evals_dir().join("quick/quick.jsonl")).unwrap();
    assert!(!rows.is_empty());
}

// ------------------------------------------------------------------ spans

fn spans_row(text: &str, spans: &[(&str, &str)]) -> SpansRow {
    SpansRow {
        text: text.into(),
        spans: spans
            .iter()
            .map(|(l, t)| spans::LabelledSpan {
                label: (*l).into(),
                text: (*t).into(),
            })
            .collect(),
    }
}

#[test]
fn spans_report_counts_exact_matches() {
    let data = vec![
        spans_row(
            "Write to Dana that I'm late, and then send it",
            &[
                ("command", "Write to Dana"),
                ("dictation", "I'm late"),
                ("command", "send it"),
            ],
        ),
        spans_row("open the Q4 sheet", &[("command", "open the Q4 sheet")]),
        // Wrong label: the segmenter says command.
        spans_row("scroll down", &[("dictation", "scroll down")]),
        // Missing a span.
        spans_row("save it, then close the window", &[("command", "save it")]),
    ];
    let report = spans::run(&data);
    assert_eq!(report.exact.n, 4);
    assert_eq!(report.exact.correct, 2);
    assert_eq!(report.exact.pct(), 50.0);
    assert_eq!(report.failures.len(), 2);
    assert_eq!(report.failures[0].text, "scroll down");
    assert_eq!(report.failures[0].got[0].label, "command");
    assert_eq!(report.failures[0].expected[0].label, "dictation");
    assert_eq!(report.failures[1].got.len(), 2);
}

#[test]
fn spans_match_ignores_case_and_edge_whitespace() {
    let data = vec![spans_row(
        "Open The Q4 Sheet",
        &[("command", " open the q4 sheet ")],
    )];
    assert_eq!(spans::run(&data).exact.correct, 1);
}

#[test]
fn spans_rows_parse_from_jsonl() {
    let rows = spans::parse_rows(
        "{\"text\":\"scroll down\",\"spans\":[{\"label\":\"command\",\"text\":\"scroll down\"}]}\n",
    )
    .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].spans[0].label, "command");
    assert!(spans::parse_rows("not json\n").is_err());
}

#[test]
fn the_real_spans_data_loads_and_runs() {
    let rows = spans::load(&evals_dir().join("spans/spans.jsonl")).unwrap();
    assert!(!rows.is_empty());
    let report = spans::run(&rows);
    assert_eq!(report.exact.n as usize, rows.len());
    assert_eq!(report.failures.len(), report.exact.n - report.exact.correct);
}
