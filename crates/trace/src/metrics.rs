//! Latency metrics (p50/p95 per stage) computed from spans.
//!
//! Metrics pair per utterance id and use instant times (`start_ns`), except
//! `decision`, which uses span durations. "Speech end" means the last
//! `vad.speech_end` at or before the event being measured.

use crate::names;
use crate::span::Span;
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MetricRow {
    pub metric: String,
    pub n: usize,
    pub p50_ms: f64,
    pub p95_ms: f64,
    pub target_ms: Option<f64>,
}

/// Nearest-rank percentile on a sorted copy. `p` is in 0..=100; NaN if empty.
pub fn percentile(values: &[f64], p: f64) -> f64 {
    if values.is_empty() {
        return f64::NAN;
    }
    let mut v = values.to_vec();
    v.sort_by(|a, b| a.total_cmp(b));
    let rank = ((p / 100.0) * v.len() as f64).ceil() as usize;
    v[rank.clamp(1, v.len()) - 1]
}

fn ms(from_ns: u64, to_ns: u64) -> f64 {
    (to_ns as i128 - from_ns as i128) as f64 / 1_000_000.0
}

/// Spans of one utterance, each name's instant times sorted ascending.
type Times = BTreeMap<String, Vec<u64>>;

fn first(t: &Times, name: &str) -> Option<u64> {
    t.get(name).and_then(|v| v.first().copied())
}

/// Last `vad.speech_end` at or before `at`.
fn speech_end_before(t: &Times, at: u64) -> Option<u64> {
    t.get(names::VAD_SPEECH_END)
        .and_then(|v| v.iter().copied().filter(|&x| x <= at).max())
}

/// First time of `name` at or after `at`.
fn first_after(t: &Times, name: &str, at: u64) -> Option<u64> {
    t.get(name)
        .and_then(|v| v.iter().copied().find(|&x| x >= at))
}

fn per_utterance(spans: &[Span]) -> BTreeMap<u64, Times> {
    let mut out: BTreeMap<u64, Times> = BTreeMap::new();
    for s in spans {
        if let Some(u) = s.utterance {
            out.entry(u)
                .or_default()
                .entry(s.name.clone())
                .or_default()
                .push(s.start_ns);
        }
    }
    for t in out.values_mut() {
        for v in t.values_mut() {
            v.sort_unstable();
        }
    }
    out
}

fn is_final(s: &Span) -> bool {
    s.attrs.get("final") != Some(&Value::Bool(false))
}

/// Match each live first word to the latest unused onset in its run.
/// VAD can confirm speech after a fast partial and backdate the onset.
/// The segment known at receipt is therefore a lower bound. A null value
/// means no detector was running. Older traces and bench fixtures have
/// no such field, so only accept them when the original IDs still agree.
fn first_partials(ordered: &[&Span]) -> Vec<f64> {
    let mut active = BTreeMap::new();
    let mut delays = Vec::new();
    for s in ordered {
        let run = s.run.as_str();
        if s.name == names::VAD_SPEECH_START {
            active.insert(run, (s.utterance, s.start_ns));
        } else if s.name == names::STT_FIRST_PARTIAL {
            let Some(&(Some(id), start)) = active.get(run) else {
                continue;
            };
            let matched = match s.attrs.get("vad_at_receipt") {
                Some(v) => v.as_u64().is_some_and(|last| id >= last),
                None => s.utterance == Some(id),
            };
            if matched {
                delays.push(ms(start, s.start_ns));
                active.remove(run);
            }
        }
    }
    delays
}

fn row(metric: &str, values: Vec<f64>, target_ms: Option<f64>) -> Option<MetricRow> {
    if values.is_empty() {
        return None;
    }
    Some(MetricRow {
        metric: metric.to_string(),
        n: values.len(),
        p50_ms: percentile(&values, 50.0),
        p95_ms: percentile(&values, 95.0),
        target_ms,
    })
}

/// Compute every metric that has at least one sample, in the pinned order.
pub fn compute(spans: &[Span]) -> Vec<MetricRow> {
    let utts = per_utterance(spans);

    let mut end_of_turn = vec![];
    let mut ack = vec![];
    let mut reply_gap = vec![];
    let mut click = vec![];

    for t in utts.values() {
        if let Some(turn) = first(t, names::TURN_END) {
            if let Some(se) = speech_end_before(t, turn) {
                end_of_turn.push(ms(se, turn));
            }
            if let Some(action) = first_after(t, names::DRIVER_ACTION, turn) {
                click.push(ms(turn, action));
            }
        }
        let ack_t = first(t, names::ACK_SHOWN);
        if let Some(a) = ack_t
            && let Some(se) = speech_end_before(t, a)
        {
            ack.push(ms(se, a));
        }
        // First reply (ack or action) at or after the utterance's final speech
        // end, measured from that speech end. Mid-sentence actions don't count.
        if let Some(se) = t.get(names::VAD_SPEECH_END).and_then(|v| v.last().copied())
            && let Some(r) = [
                first_after(t, names::ACK_SHOWN, se),
                first_after(t, names::DRIVER_ACTION, se),
            ]
            .into_iter()
            .flatten()
            .min()
        {
            reply_gap.push(ms(se, r));
        }
    }

    // decision: every decide span, utterance or not.
    let decision: Vec<f64> = spans
        .iter()
        .filter(|s| s.name == names::DECIDE)
        .map(|s| ms(s.start_ns, s.end_ns))
        .collect();

    // first_action_rel: first action vs the final truth utterance end
    // (fallback: last vad.speech_end of the utterance).
    let mut truth: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
    for s in spans {
        if s.name == names::TRUTH_UTTERANCE_END
            && is_final(s)
            && let Some(u) = s.utterance
        {
            truth.entry(u).or_default().push(s.start_ns);
        }
    }
    let mut first_action_rel = vec![];
    for (u, t) in &utts {
        let Some(action) = first(t, names::DRIVER_ACTION) else {
            continue;
        };
        let end = truth
            .get(u)
            .and_then(|v| v.iter().copied().max())
            .or_else(|| t.get(names::VAD_SPEECH_END).and_then(|v| v.last().copied()));
        if let Some(end) = end {
            first_action_rel.push(ms(end, action));
        }
    }

    // stop_all: pair each done with the earliest unpaired earlier request.
    let mut ordered: Vec<&Span> = spans.iter().collect();
    ordered.sort_by_key(|s| s.start_ns);
    let mut pending = std::collections::VecDeque::new();
    let mut stop_all = vec![];
    for s in &ordered {
        if s.name == names::STOP_ALL_REQUESTED {
            pending.push_back(s.start_ns);
        } else if s.name == names::STOP_ALL_DONE
            && let Some(req) = pending.pop_front()
        {
            stop_all.push(ms(req, s.start_ns));
        }
    }

    // task_time: pair task.start / task.done by attrs.task.
    let mut starts: BTreeMap<String, std::collections::VecDeque<u64>> = BTreeMap::new();
    let mut task_time = vec![];
    for s in &ordered {
        let key = s.attrs.get("task").map(|v| v.to_string());
        let Some(key) = key else { continue };
        if s.name == names::TASK_START {
            starts.entry(key).or_default().push_back(s.start_ns);
        } else if s.name == names::TASK_DONE
            && let Some(st) = starts.get_mut(&key).and_then(|q| q.pop_front())
        {
            task_time.push(ms(st, s.start_ns));
        }
    }

    [
        row("first_partial", first_partials(&ordered), Some(300.0)),
        row("end_of_turn", end_of_turn, Some(500.0)),
        row("ack", ack, Some(300.0)),
        row("reply_gap", reply_gap, Some(500.0)),
        row("decision", decision, None),
        row("click", click, None),
        row("first_action_rel", first_action_rel, Some(0.0)),
        row("stop_all", stop_all, Some(100.0)),
        row("task_time", task_time, Some(120_000.0)),
    ]
    .into_iter()
    .flatten()
    .collect()
}
