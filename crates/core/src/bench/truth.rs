//! Ground truth for a synthetic utterance: where each segment, pause and turn end sits in
//! the generated WAV.
//!
//! Layout of every WAV: [`LEAD_MS`] of silence, then each segment followed by its
//! `pause_after_ms` of silence, then [`TAIL_MS`] of trailing silence.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::path::Path;
use wingsuit_trace::names;
use wingsuit_trace::span::Span;

/// Silence before the first segment.
pub const LEAD_MS: u64 = 300;
/// Silence after the last segment and its pause.
pub const TAIL_MS: u64 = 800;

/// One segment of a spec row.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpecSegment {
    pub text: String,
    pub pause_after_ms: u32,
}

/// One row of `evals/audio/specs.jsonl`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Spec {
    pub id: String,
    pub voice: String,
    pub category: String,
    pub segments: Vec<SpecSegment>,
    /// Indices of the segments after which the speaker has finished their turn.
    pub turn_ends_after: Vec<usize>,
}

/// Reads a specs JSONL file (blank lines are skipped).
pub fn load_specs(path: &Path) -> Result<Vec<Spec>> {
    let text = std::fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    text.lines()
        .enumerate()
        .filter(|(_, l)| !l.trim().is_empty())
        .map(|(i, l)| {
            serde_json::from_str(l).with_context(|| format!("{}:{}", path.display(), i + 1))
        })
        .collect()
}

/// Where one segment's speech sits in the WAV.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SegTruth {
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
}

/// Ground truth for one WAV, written next to it as `{id}.truth.json`. All times are
/// milliseconds from the start of the WAV.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Truth {
    pub id: String,
    pub segments: Vec<SegTruth>,
    /// Where the speaker has really finished: the end of each segment that closes a turn.
    pub turn_ends_ms: Vec<u64>,
    /// Mid-turn pauses `(start, end)`: the speaker is silent but has not finished. A
    /// segment that does not close a turn is followed by one, and for the last segment it
    /// runs to the end of the audio (the speaker trailed off).
    pub pauses_ms: Vec<(u64, u64)>,
}

impl Truth {
    /// Lays the spec out given each segment's spoken duration in ms.
    ///
    /// # Panics
    /// If `seg_ms` does not have one entry per segment.
    pub fn from_durations(spec: &Spec, seg_ms: &[u64]) -> Truth {
        assert_eq!(
            seg_ms.len(),
            spec.segments.len(),
            "{}: one duration per segment",
            spec.id
        );
        let mut t = LEAD_MS;
        let mut segments = Vec::new();
        let mut turn_ends_ms = Vec::new();
        let mut pauses_ms = Vec::new();
        let last = spec.segments.len().saturating_sub(1);
        for (i, (seg, &dur)) in spec.segments.iter().zip(seg_ms).enumerate() {
            let (start, end) = (t, t + dur);
            segments.push(SegTruth {
                start_ms: start,
                end_ms: end,
                text: seg.text.clone(),
            });
            t = end + u64::from(seg.pause_after_ms);
            if spec.turn_ends_after.contains(&i) {
                turn_ends_ms.push(end);
            } else {
                let pause_end = if i == last { t + TAIL_MS } else { t };
                if pause_end > end {
                    pauses_ms.push((end, pause_end));
                }
            }
        }
        Truth {
            id: spec.id.clone(),
            segments,
            turn_ends_ms,
            pauses_ms,
        }
    }
}

/// The `truth.utterance_end` spans for one WAV whose first sample is at `base_ns`:
/// an instant `{final: true}` span at each turn end, and a `{final: false}` span covering
/// each mid-turn pause. Every span's attrs also carry `base_ns`, where the WAV starts, so
/// a `turn.end` before the first truth mark still lands in this WAV, and `base_ns` is what
/// ties one WAV's marks together.
///
/// `utterance` is left empty: elsewhere in the trace it is the speech model's utterance id
/// (metrics joins truth to actions by it), and a file index there would join the wrong WAV.
/// A caller that knows the speech model's id for this WAV's turn may set it.
pub fn truth_marks(truth: &Truth, run: &str, base_ns: u64) -> Vec<Span> {
    const NS_PER_MS: u64 = 1_000_000;
    let mark = |start_ms: u64, end_ms: u64, fin: bool| Span {
        run: run.to_string(),
        name: names::TRUTH_UTTERANCE_END.to_string(),
        start_ns: base_ns + start_ms * NS_PER_MS,
        end_ns: base_ns + end_ms * NS_PER_MS,
        utterance: None,
        agent: None,
        attrs: json!({ "final": fin, "base_ns": base_ns }),
    };
    let ends = truth.turn_ends_ms.iter().map(|&e| mark(e, e, true));
    let pauses = truth.pauses_ms.iter().map(|&(a, b)| mark(a, b, false));
    ends.chain(pauses).collect()
}
