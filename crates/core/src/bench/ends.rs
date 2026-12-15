//! End-of-turn latency at the real turn ends only.
//!
//! `end_of_turn` (in the trace metrics) times every utterance from its last voiced frame,
//! fillers included. A filler never finishes, so it waits for the forced end by design, and
//! enough of them pin that row's p95 to `max_silence_ms`. This times only the turn ends the
//! ground truth has, so its p95 shows real misses.

use wingsuit_trace::names;
use wingsuit_trace::span::Span;

use super::cutin::TOLERANCE_NS;

/// How one real turn end was decided.
#[derive(Debug, Clone, PartialEq)]
pub struct TrueEnd {
    /// From the true end to the `turn.end` span's start (when the decision was available).
    /// Negative when the decision came inside the tolerance before the end.
    pub latency_ms: f64,
    /// The decision was the forced end at `max_silence_ms`.
    pub forced: bool,
}

/// For each true turn end (a `{final: true}` `truth.utterance_end` mark), the first
/// `turn.end` that decided it: the first one whose audio time (`attrs.audio_t_ns`, else its
/// start) is no more than 100 ms before the end and that falls before the next WAV starts.
/// Ends that no `turn.end` decided are left out. In time order.
pub fn true_ends(spans: &[Span]) -> Vec<TrueEnd> {
    // (WAV base, true end) per final mark, and every WAV's start
    let mut finals: Vec<(u64, u64)> = Vec::new();
    let mut bases: Vec<u64> = Vec::new();
    for s in spans
        .iter()
        .filter(|s| s.name == names::TRUTH_UTTERANCE_END)
    {
        let base = s.attrs["base_ns"].as_u64().unwrap_or(s.start_ns);
        bases.push(base);
        if s.attrs["final"].as_bool().unwrap_or(false) {
            finals.push((base, s.start_ns));
        }
    }
    bases.sort_unstable();
    bases.dedup();
    finals.sort_unstable_by_key(|&(_, t)| t);

    let mut ends: Vec<(u64, &Span)> = spans
        .iter()
        .filter(|s| s.name == names::TURN_END)
        .map(|s| (audio_time(s), s))
        .collect();
    ends.sort_by_key(|&(t, _)| t);

    finals
        .iter()
        .filter_map(|&(base, f)| {
            let next_wav = bases
                .iter()
                .copied()
                .find(|&b| b > base)
                .unwrap_or(u64::MAX);
            let (_, s) = ends
                .iter()
                .find(|&&(t, _)| t + TOLERANCE_NS >= f && t < next_wav)?;
            Some(TrueEnd {
                latency_ms: (s.start_ns as i128 - f as i128) as f64 / 1e6,
                forced: s.attrs["forced"].as_bool() == Some(true),
            })
        })
        .collect()
}

/// Where in the audio a `turn.end` decided: `attrs.audio_t_ns`, else the span's start.
fn audio_time(end: &Span) -> u64 {
    end.attrs
        .get("audio_t_ns")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(end.start_ns)
}
