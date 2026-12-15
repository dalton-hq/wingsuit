//! The quick-questions eval: how well a `/v1/systemone` endpoint answers the quick bundle.
//!
//! Each row of `evals/quick/quick.jsonl` goes out as the real quick bundle
//! ([`quick_questions`]) about `state_text(text, "")`, one request at a time so the latency is
//! the endpoint's own. The answers are parsed with [`parse_quick`], like the pilot does.
//!
//! Scoring:
//! - `for_me` and `still_talking` are read as yes at probability 0.5 or more.
//! - `risk` is risky at level 4 or more, the pilot's cutoff.
//! - A failed request (transport or parse) counts as wrong on every metric and is tallied in
//!   `errors`. It adds no latency sample.

use super::score::{Accuracy, Confusion, recall_at};
use super::{load_jsonl, parse_jsonl};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use wingsuit_decide::bundles::{quick_questions, state_text};
use wingsuit_decide::decision::parse_quick;
use wingsuit_decide::{Decider, SpeechKind, SystemOneRequest};
use wingsuit_proto::clock::now_ns;

/// Probability at or above which a yes/no answer counts as yes.
pub const YES_AT: f32 = 0.5;
/// Risk level at or above which a request counts as risky: the pilot's own cutoff, so the
/// eval measures what production confirms on.
pub fn risky_at() -> u8 {
    wingsuit_pilot::commit::Thresholds::default().risky_score
}

#[derive(Debug, Clone, Deserialize)]
pub struct QuickRow {
    pub text: String,
    pub for_me: bool,
    pub kind: SpeechKind,
    pub still_talking: bool,
    /// 1 to 5.
    pub risk: u8,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuickReport {
    /// What the run was against: the label the caller passed to [`run`], normally the
    /// endpoint URL that would go into `models.quick_endpoint`.
    pub endpoint: String,
    pub n: usize,
    /// Did it tell whether the line is for the assistant?
    pub for_me: Accuracy,
    /// Of the lines that are not for the assistant (`n`), how many it ignored.
    pub side_rejection: Accuracy,
    pub kind: Accuracy,
    pub still_talking: Accuracy,
    /// Of the risky lines (`n`, risk at or above [`risky_at`]), how many it also put there.
    pub risk_recall: Accuracy,
    /// Requests that failed.
    pub errors: usize,
    /// Latency of the successful requests, in milliseconds. 0.0 when there were none.
    pub p50_ms: f64,
    pub p95_ms: f64,
    /// Actual kind, then predicted kind, then rows.
    pub kind_confusion: BTreeMap<String, BTreeMap<String, usize>>,
}

pub fn parse_rows(text: &str) -> anyhow::Result<Vec<QuickRow>> {
    parse_jsonl(text)
}

pub fn load(path: &Path) -> anyhow::Result<Vec<QuickRow>> {
    load_jsonl(path)
}

/// Nearest-rank percentile (`p` in 0..=100) of `ms`, in any order. Empty is 0.0.
pub fn percentile(ms: &[f64], p: f64) -> f64 {
    if ms.is_empty() {
        return 0.0;
    }
    let mut sorted = ms.to_vec();
    sorted.sort_by(f64::total_cmp);
    let rank = ((p / 100.0) * sorted.len() as f64).ceil().max(1.0) as usize;
    sorted[rank.min(sorted.len()) - 1]
}

/// Asks `decider` the quick bundle about every row, in order, and scores the answers.
/// `endpoint` labels the report (the URL that goes into `models.quick_endpoint`); the
/// decider's own `name()` is a model name, so two endpoints serving one model would collide.
pub async fn run(decider: &dyn Decider, endpoint: &str, data: &[QuickRow]) -> QuickReport {
    let questions = quick_questions(&[]);
    let mut for_me = Accuracy::default();
    let mut side_rejection = Accuracy::default();
    let mut kind = Accuracy::default();
    let mut still_talking = Accuracy::default();
    let mut confusion = Confusion::<String>::new();
    let mut risks = Vec::with_capacity(data.len());
    let mut latencies = Vec::with_capacity(data.len());
    let mut errors = 0;

    for row in data {
        let req = SystemOneRequest {
            state: state_text(&row.text, ""),
            // Empty means the decider's own model.
            model: String::new(),
            questions: questions.clone(),
        };
        let t0 = now_ns();
        let resp = decider.ask(&req).await;
        let ms = now_ns().saturating_sub(t0) as f64 / 1e6;
        let answers = resp.and_then(|r| parse_quick(&r));

        match answers {
            Ok(a) => {
                latencies.push(ms);
                let said_for_me = a.for_me >= YES_AT;
                for_me.record(said_for_me == row.for_me);
                if !row.for_me {
                    side_rejection.record(!said_for_me);
                }
                kind.record(a.kind == row.kind);
                confusion.record(row.kind.key().into(), a.kind.key().into());
                still_talking.record((a.still_talking >= YES_AT) == row.still_talking);
                risks.push((row.risk, a.risk));
            }
            Err(_) => {
                errors += 1;
                for_me.record(false);
                if !row.for_me {
                    side_rejection.record(false);
                }
                kind.record(false);
                still_talking.record(false);
                // Level 0 is below every threshold: a miss.
                risks.push((row.risk, 0));
            }
        }
    }

    QuickReport {
        endpoint: endpoint.to_string(),
        n: data.len(),
        for_me,
        side_rejection,
        kind,
        still_talking,
        risk_recall: recall_at(risks, risky_at()),
        errors,
        p50_ms: percentile(&latencies, 50.0),
        p95_ms: percentile(&latencies, 95.0),
        kind_confusion: confusion.to_nested(String::clone),
    }
}

/// One header line and one line per report, columns aligned.
pub fn render_table(reports: &[QuickReport]) -> String {
    let header = [
        "endpoint",
        "n",
        "for_me",
        "side_reject",
        "kind",
        "still_talking",
        "risk>=4",
        "p50",
        "p95",
        "errors",
    ];
    let pct = |a: &Accuracy| format!("{:.1}%", a.pct());
    let mut rows: Vec<Vec<String>> = vec![header.iter().map(|s| s.to_string()).collect()];
    for r in reports {
        rows.push(vec![
            r.endpoint.clone(),
            r.n.to_string(),
            pct(&r.for_me),
            pct(&r.side_rejection),
            pct(&r.kind),
            pct(&r.still_talking),
            pct(&r.risk_recall),
            format!("{:.0} ms", r.p50_ms),
            format!("{:.0} ms", r.p95_ms),
            r.errors.to_string(),
        ]);
    }
    let widths: Vec<usize> = (0..header.len())
        .map(|c| rows.iter().map(|r| r[c].chars().count()).max().unwrap_or(0))
        .collect();
    rows.iter()
        .map(|r| {
            let cells: Vec<String> = r
                .iter()
                .zip(&widths)
                .enumerate()
                // The endpoint is text, so it is left-aligned; the numbers are right-aligned.
                .map(|(i, (cell, w))| {
                    if i == 0 {
                        format!("{cell:<w$}")
                    } else {
                        format!("{cell:>w$}")
                    }
                })
                .collect();
            cells.join("  ").trim_end().to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Writes `reports` (one per endpoint) to `{dir}/quick-{run}.json`, creating `dir`, and
/// returns the path. `run` is a file-name fragment, such as a timestamp; it may not contain a
/// path separator.
pub fn write_report(dir: &Path, run: &str, reports: &[QuickReport]) -> io::Result<PathBuf> {
    if run.is_empty() || run == ".." || run.contains(['/', '\\']) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("run id {run:?} must be a plain file-name fragment"),
        ));
    }
    std::fs::create_dir_all(dir)?;
    let path = dir.join(format!("quick-{run}.json"));
    let json = serde_json::to_string_pretty(reports).map_err(io::Error::other)?;
    std::fs::write(&path, json + "\n")?;
    Ok(path)
}

/// The report to prefer, for `models.quick_endpoint`: the best of those that answered at all.
///
/// The rule, in order:
/// 1. the highest side-conversation rejection rate (a missed side conversation makes the
///    pilot act on something never said to it, so it matters most),
/// 2. then the highest `for_me` accuracy,
/// 3. then the lowest p95 latency.
///
/// A full tie keeps the earlier report. A report where every request failed is never picked.
pub fn winner(reports: &[QuickReport]) -> Option<&QuickReport> {
    use std::cmp::Ordering;
    reports
        .iter()
        .filter(|r| r.n > 0 && r.errors < r.n)
        .reduce(|best, r| {
            let better = r
                .side_rejection
                .pct()
                .total_cmp(&best.side_rejection.pct())
                .then(r.for_me.pct().total_cmp(&best.for_me.pct()))
                .then(best.p95_ms.total_cmp(&r.p95_ms));
            if better == Ordering::Greater { r } else { best }
        })
}

/// `recommend: models.quick_endpoint = <winner>` ([`winner`]'s rule), or `None` when no
/// endpoint answered.
pub fn recommend(reports: &[QuickReport]) -> Option<String> {
    winner(reports).map(|w| format!("recommend: models.quick_endpoint = {}", w.endpoint))
}
