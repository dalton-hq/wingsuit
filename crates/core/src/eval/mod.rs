//! Eval runners: score the decision models and the segmenter against the data in `evals/`.
//!
//! The runners are library functions. The `wingsuit eval` subcommand and `make eval` call them.
//! Nothing here opens a mic or drives an app; the quick runner sends text to whatever
//! [`Decider`](wingsuit_decide::Decider) it is given.

pub mod quick;
pub mod score;
pub mod spans;

use anyhow::{Context, anyhow};
use serde::de::DeserializeOwned;
use std::path::Path;

/// Parses JSON Lines. Blank lines are skipped; an error names the 1-based line.
pub(crate) fn parse_jsonl<T: DeserializeOwned>(text: &str) -> anyhow::Result<Vec<T>> {
    text.lines()
        .enumerate()
        .filter(|(_, line)| !line.trim().is_empty())
        .map(|(i, line)| serde_json::from_str(line).map_err(|e| anyhow!("line {}: {e}", i + 1)))
        .collect()
}

/// Reads and parses a JSON Lines file.
pub(crate) fn load_jsonl<T: DeserializeOwned>(path: &Path) -> anyhow::Result<Vec<T>> {
    let text = std::fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    parse_jsonl(&text).with_context(|| format!("parse {}", path.display()))
}
