//! Early cut-in rate: how often the turn model declared the turn over while the ground
//! truth says the speaker was still going.

use wingsuit_ears::TurnConfig;
use wingsuit_trace::names;
use wingsuit_trace::span::Span;

/// A `turn.end` this close to (or after) the true end is on time. 100 ms.
pub const TOLERANCE_NS: u64 = 100_000_000;

/// The ears' `max_silence_ms` (the runtime always runs [`TurnConfig::default`]), in ns.
pub fn default_max_silence_ns() -> u64 {
    u64::from(TurnConfig::default().max_silence_ms) * 1_000_000
}

/// [`early_cut_in_rate_with`] at the ears' default `max_silence_ms`.
pub fn early_cut_in_rate(spans: &[Span]) -> (usize, usize) {
    early_cut_in_rate_with(spans, default_max_silence_ns())
}

/// `(early, total)` over the utterances that have ground truth.
///
/// An utterance is one WAV's `truth.utterance_end` marks (see
/// [`truth_marks`](super::truth::truth_marks)), grouped by the WAV start `base_ns` in their
/// attrs (else the mark's own start): instant `{final: true}` spans at the true turn ends
/// and `{final: false}` spans covering mid-turn pauses. The spans' `utterance` field is
/// ignored. A `turn.end` belongs to the utterance whose WAV started last before it, so a WAV
/// that produces several `turn.end` spans is judged as one. `total` is the number of such
/// utterances; `early` counts those with at least one early `turn.end`.
///
/// A `turn.end` is early only when both hold:
/// - the turn model ended the turn: it is not a forced end (`attrs.forced`), and it came
///   less than `max_silence_ns` of silence after the last voiced audio in the truth (a span
///   without the attr that waited that long is taken as forced);
/// - the truth says the speaker is still going: it lies inside a mid-turn pause, or more
///   than 100 ms before the next true turn end.
///
/// So a filler that trails off is early only when Smart Turn ends it before the forced end.
///
/// A `turn.end` is placed at the audio it decided on (`attrs.audio_t_ns`, which the ears
/// record), not at the decision time (that adds the turn model's inference time); spans
/// without the attr fall back to their start. A `turn.end` before every utterance's start is
/// ignored.
pub fn early_cut_in_rate_with(spans: &[Span], max_silence_ns: u64) -> (usize, usize) {
    #[derive(Default)]
    struct Group {
        first_ns: u64,
        finals: Vec<u64>,
        pauses: Vec<(u64, u64)>,
    }
    impl Group {
        /// Silence in the truth at `t`: since the last voiced audio, or 0 mid-speech.
        fn silence_at(&self, t: u64) -> u64 {
            // Speech stops at a pause's start or a turn end, and resumes at a pause's end.
            let stopped = self
                .pauses
                .iter()
                .map(|&(a, _)| a)
                .chain(self.finals.iter().copied())
                .filter(|&x| x <= t)
                .max();
            let resumed = self
                .pauses
                .iter()
                .map(|&(_, b)| b)
                .filter(|&x| x <= t)
                .max();
            match (stopped, resumed) {
                (Some(s), r) if r.is_none_or(|r| r <= s) => t - s,
                _ => 0,
            }
        }
    }
    let mut groups: Vec<(u64, Group)> = Vec::new(); // (WAV base_ns, marks)
    for s in spans
        .iter()
        .filter(|s| s.name == names::TRUTH_UTTERANCE_END)
    {
        // the WAV's own start when the mark says so, else the mark itself
        let base = s.attrs["base_ns"].as_u64().unwrap_or(s.start_ns);
        let idx = match groups.iter().position(|(k, _)| *k == base) {
            Some(i) => i,
            None => {
                groups.push((
                    base,
                    Group {
                        first_ns: s.start_ns,
                        ..Group::default()
                    },
                ));
                groups.len() - 1
            }
        };
        let g = &mut groups[idx].1;
        g.first_ns = g.first_ns.min(base).min(s.start_ns);
        if s.attrs["final"].as_bool().unwrap_or(false) {
            g.finals.push(s.start_ns);
        } else {
            g.pauses.push((s.start_ns, s.end_ns));
        }
    }
    groups.sort_by_key(|(_, g)| g.first_ns);

    let mut early = vec![false; groups.len()];
    for end in spans.iter().filter(|s| s.name == names::TURN_END) {
        let t = audio_time(end);
        // the utterance that started last at or before this turn end
        let Some(i) = groups.iter().rposition(|(_, g)| g.first_ns <= t) else {
            continue;
        };
        let g = &groups[i].1;
        let forced =
            end.attrs["forced"].as_bool() == Some(true) || g.silence_at(t) >= max_silence_ns;
        if forced {
            continue;
        }
        let in_pause = g.pauses.iter().any(|&(a, b)| a <= t && t < b);
        let next_final = g.finals.iter().copied().filter(|&f| f >= t).min();
        let too_soon = next_final.is_some_and(|f| f - t > TOLERANCE_NS);
        if in_pause || too_soon {
            early[i] = true;
        }
    }
    (early.iter().filter(|&&e| e).count(), groups.len())
}

/// Where in the audio a `turn.end` decided: `attrs.audio_t_ns`, else the span's start.
fn audio_time(end: &Span) -> u64 {
    end.attrs
        .get("audio_t_ns")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(end.start_ns)
}
