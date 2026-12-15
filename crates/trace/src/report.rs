//! Plain-text, JSON and self-contained HTML reports over [`MetricRow`]s.

use crate::metrics::MetricRow;
use serde_json::Value;
use std::fmt::Write;

fn fmt_ms(v: f64) -> String {
    format!("{v:.1}")
}

/// Fixed-width table: `metric n p50_ms p95_ms target_ms`.
pub fn table(rows: &[MetricRow]) -> String {
    let width = rows
        .iter()
        .map(|r| r.metric.len())
        .max()
        .unwrap_or(0)
        .max("metric".len());
    let mut out = String::new();
    let _ = writeln!(
        out,
        "{:<width$}  {:>5}  {:>10}  {:>10}  {:>10}",
        "metric", "n", "p50_ms", "p95_ms", "target_ms"
    );
    for r in rows {
        let target = r.target_ms.map(fmt_ms).unwrap_or_else(|| "-".into());
        let _ = writeln!(
            out,
            "{:<width$}  {:>5}  {:>10}  {:>10}  {:>10}",
            r.metric,
            r.n,
            fmt_ms(r.p50_ms),
            fmt_ms(r.p95_ms),
            target
        );
    }
    out
}

/// JSON array of rows.
pub fn to_json(rows: &[MetricRow]) -> Value {
    serde_json::to_value(rows).unwrap_or(Value::Null)
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// One self-contained HTML file (inline CSS, no scripts, no external links).
/// A metric with a target is red when p95 > target and green otherwise.
pub fn dashboard_html(title: &str, rows: &[MetricRow], generated_at: &str) -> String {
    let mut body = String::new();
    for r in rows {
        let (class, target) = match r.target_ms {
            Some(t) if r.p95_ms > t => ("bad", fmt_ms(t)),
            Some(t) => ("good", fmt_ms(t)),
            None => ("", "-".to_string()),
        };
        let cls = if class.is_empty() {
            String::new()
        } else {
            format!(" class=\"{class}\"")
        };
        let _ = writeln!(
            body,
            "<tr><td>{}</td><td>{}</td><td>{}</td><td{cls}>{}</td><td>{}</td></tr>",
            esc(&r.metric),
            r.n,
            fmt_ms(r.p50_ms),
            fmt_ms(r.p95_ms),
            target
        );
    }
    let title = esc(title);
    format!(
        "<!doctype html>\n<html lang=\"en\"><head><meta charset=\"utf-8\">\
    <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
    <title>{title}</title>\n<style>\
    body{{font:14px -apple-system,system-ui,sans-serif;margin:2rem;color:#1c1c1e;background:#fff}}\
    h1{{font-size:1.25rem;margin:0 0 .25rem}}\
    p.meta{{color:#6e6e73;margin:0 0 1rem}}\
    table{{border-collapse:collapse;min-width:32rem}}\
    th,td{{padding:.4rem .9rem;text-align:right;border-bottom:1px solid #e5e5ea}}\
    th:first-child,td:first-child{{text-align:left}}\
    th{{font-weight:600;color:#6e6e73}}\
    td.good{{color:#1a7f37;font-weight:600}}\
    td.bad{{color:#cf222e;font-weight:600}}\
    @media (prefers-color-scheme:dark){{body{{background:#1c1c1e;color:#f2f2f7}}\
    th,td{{border-color:#3a3a3c}}td.good{{color:#3fb950}}td.bad{{color:#ff7b72}}}}\
    </style></head>\n<body>\n<h1>{title}</h1>\n<p class=\"meta\">Generated {gen}</p>\n\
    <table>\n<thead><tr><th>metric</th><th>n</th><th>p50 (ms)</th><th>p95 (ms)</th><th>target (ms)</th></tr></thead>\n\
    <tbody>\n{body}</tbody>\n</table>\n</body></html>\n",
        gen = esc(generated_at),
    )
}
