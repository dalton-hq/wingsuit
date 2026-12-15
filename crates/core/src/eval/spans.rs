//! The span-segmenter eval: how often [`segment`] splits an utterance exactly as labelled.
//!
//! Data: `evals/spans/spans.jsonl`, one `{"text", "spans": [{"label", "text"}]}` per line.

use super::parse_jsonl;
use super::score::Accuracy;
use serde::{Deserialize, Serialize};
use std::path::Path;
use wingsuit_pilot::spans::{SpanLabel, segment};

/// A span with its label (`command`, `dictation` or `edit`): expected, or produced.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LabelledSpan {
    pub label: String,
    pub text: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SpansRow {
    pub text: String,
    pub spans: Vec<LabelledSpan>,
}

/// A row the segmenter got wrong, for tuning.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpansFailure {
    pub text: String,
    pub expected: Vec<LabelledSpan>,
    pub got: Vec<LabelledSpan>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpansReport {
    /// Rows whose whole span sequence matched.
    pub exact: Accuracy,
    /// Every row that did not match, in file order.
    pub failures: Vec<SpansFailure>,
}

pub fn parse_rows(text: &str) -> anyhow::Result<Vec<SpansRow>> {
    parse_jsonl(text)
}

pub fn load(path: &Path) -> anyhow::Result<Vec<SpansRow>> {
    super::load_jsonl(path)
}

fn label_key(label: SpanLabel) -> &'static str {
    match label {
        SpanLabel::Command => "command",
        SpanLabel::Dictation => "dictation",
        SpanLabel::Edit => "edit",
    }
}

/// A sequence matches when it has the same number of spans, and every span has the same label
/// and the same text, ignoring case and spaces at the edges.
fn same_sequence(expected: &[LabelledSpan], got: &[LabelledSpan]) -> bool {
    expected.len() == got.len()
        && expected.iter().zip(got).all(|(e, g)| {
            e.label.trim().eq_ignore_ascii_case(g.label.trim())
                && e.text.trim().to_lowercase() == g.text.trim().to_lowercase()
        })
}

/// Segments every row's text and compares the spans with the labelled ones.
pub fn run(data: &[SpansRow]) -> SpansReport {
    let mut exact = Accuracy::default();
    let mut failures = Vec::new();
    for row in data {
        let got: Vec<LabelledSpan> = segment(&row.text)
            .into_iter()
            .map(|s| LabelledSpan {
                label: label_key(s.label).into(),
                text: s.text,
            })
            .collect();
        let ok = same_sequence(&row.spans, &got);
        exact.record(ok);
        if !ok {
            failures.push(SpansFailure {
                text: row.text.clone(),
                expected: row.spans.clone(),
                got,
            });
        }
    }
    SpansReport { exact, failures }
}
