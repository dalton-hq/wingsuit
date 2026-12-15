//! Early cut-in rate: how often the turn model declared the turn over while the ground
//! truth says the speaker was still going.

use wingsuit_trace::names;
use wingsuit_trace::span::Span;

/// A `turn.end` this close to (or after) the true end is on time. 100 ms.
pub const TOLERANCE_NS: u64 = 100_000_000;

/// `(early, total)` over the utterances that have ground truth.
///
/// An utterance is one WAV's `truth.utterance_end` marks (see
/// [`truth_marks`](super::truth::truth_marks)): instant `{final: true}` spans at the true
/// turn ends and `{final: false}` spans covering mid-turn pauses. A `turn.end` belongs to
/// the utterance whose WAV started last before it (`base_ns` in the marks' attrs, else
/// the first mark), so a WAV that produces several
/// `turn.end` spans (the speech model's own utterance numbers do not matter) is judged as
/// one. `total` is the number of such utterances; `early` counts those with at least one
/// early `turn.end`. A `turn.end` is early if it:
/// - lies inside a mid-turn pause, or
/// - is more than 100 ms before the next true turn end.
///
/// A `turn.end` before every utterance's start is ignored.
pub fn early_cut_in_rate(spans: &[Span]) -> (usize, usize) {
    #[derive(Default)]
    struct Group {
        first_ns: u64,
        finals: Vec<u64>,
        pauses: Vec<(u64, u64)>,
    }
    let mut groups: Vec<(u64, Group)> = Vec::new(); // (utterance key, marks)
    for s in spans
        .iter()
        .filter(|s| s.name == names::TRUTH_UTTERANCE_END)
    {
        let key = s.utterance.unwrap_or(0);
        let idx = match groups.iter().position(|(k, _)| *k == key) {
            Some(i) => i,
            None => {
                groups.push((
                    key,
                    Group {
                        first_ns: s.start_ns,
                        ..Group::default()
                    },
                ));
                groups.len() - 1
            }
        };
        let g = &mut groups[idx].1;
        // the WAV's own start when the mark says so, else the mark itself
        let base = s.attrs["base_ns"].as_u64().unwrap_or(s.start_ns);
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
        let t = end.start_ns;
        // the utterance that started last at or before this turn end
        let Some(i) = groups.iter().rposition(|(_, g)| g.first_ns <= t) else {
            continue;
        };
        let g = &groups[i].1;
        let in_pause = g.pauses.iter().any(|&(a, b)| a <= t && t < b);
        let next_final = g.finals.iter().copied().filter(|&f| f >= t).min();
        let too_soon = next_final.is_some_and(|f| f - t > TOLERANCE_NS);
        if in_pause || too_soon {
            early[i] = true;
        }
    }
    (early.iter().filter(|&&e| e).count(), groups.len())
}
