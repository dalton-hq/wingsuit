use wingsuit_trace::metrics::MetricRow;
use wingsuit_trace::report;

fn rows() -> Vec<MetricRow> {
    vec![
        MetricRow {
            metric: "first_partial".into(),
            n: 2,
            p50_ms: 250.0,
            p95_ms: 400.0,
            target_ms: Some(300.0),
        },
        MetricRow {
            metric: "ack".into(),
            n: 3,
            p50_ms: 100.0,
            p95_ms: 200.0,
            target_ms: Some(300.0),
        },
        MetricRow {
            metric: "decision".into(),
            n: 1,
            p50_ms: 180.0,
            p95_ms: 180.0,
            target_ms: None,
        },
    ]
}

#[test]
fn table_has_header_and_rows() {
    let t = report::table(&rows());
    for w in [
        "metric",
        "p50",
        "p95",
        "target",
        "first_partial",
        "ack",
        "decision",
    ] {
        assert!(t.contains(w), "missing {w} in:\n{t}");
    }
}

#[test]
fn json_shape() {
    let v = report::to_json(&rows());
    let a = v.as_array().unwrap();
    assert_eq!(a.len(), 3);
    assert_eq!(a[0]["metric"], "first_partial");
    assert_eq!(a[0]["n"], 2);
    assert_eq!(a[0]["p95_ms"], 400.0);
    assert_eq!(a[0]["target_ms"], 300.0);
    assert!(a[2]["target_ms"].is_null());
}

#[test]
fn html_is_self_contained() {
    let h = report::dashboard_html("My <Latency> Report", &rows(), "2026-12-15 10:00");
    assert!(h.contains("<table"));
    assert!(!h.contains("<script src="));
    assert!(!h.contains("http://") && !h.contains("https://"));
    assert!(
        h.contains("My &lt;Latency&gt; Report"),
        "title must be escaped"
    );
    assert!(h.contains("2026-12-15 10:00"));
    assert!(h.contains("first_partial"));
}

#[test]
fn html_colors_by_target() {
    let h = report::dashboard_html("t", &rows(), "now");
    // first_partial p95 400 > 300 -> red; ack p95 200 <= 300 -> green
    assert!(h.contains("class=\"bad\""));
    assert!(h.contains("class=\"good\""));
}
