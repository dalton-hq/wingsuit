//! Detects an agent going in circles: the same action against the same screen state.

use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoopVerdict {
    Ok,
    /// `repeats` is how many times this exact (state, action) pair has now been seen (in a row,
    /// for [`LoopDetector::observe_in_a_row`]).
    Loop {
        repeats: usize,
    },
}

#[derive(Debug)]
pub struct LoopDetector {
    limit: usize,
    step: usize,
    /// (state digest, action key) -> (times seen, step it was last seen at).
    seen: HashMap<(u64, String), (usize, usize)>,
    /// The last pair seen and how many times in a row.
    last: Option<((u64, String), usize)>,
}

impl LoopDetector {
    pub fn new(limit: usize) -> Self {
        Self {
            limit,
            step: 0,
            seen: HashMap::new(),
            last: None,
        }
    }

    /// Records one step. Reports a loop when the pair has been seen `limit` times, or when it
    /// comes back after at least one other step in between (state A, B, then A again with the
    /// same action: a cycle).
    pub fn observe(&mut self, state_digest: u64, action_key: &str) -> LoopVerdict {
        let (seen, cycle, _) = self.record(state_digest, action_key);
        if seen >= self.limit || cycle {
            LoopVerdict::Loop { repeats: seen }
        } else {
            LoopVerdict::Ok
        }
    }

    /// Records one step of a model that sees its own history and decides what comes next.
    /// Reports a loop only when the same action meets the same screen `limit` times in a row:
    /// it changed nothing, and it was tried again anyway. A screen that comes back later
    /// (another round the person asked for, a step back to a list) is the model's to judge.
    pub fn observe_in_a_row(&mut self, state_digest: u64, action_key: &str) -> LoopVerdict {
        let (_, _, in_a_row) = self.record(state_digest, action_key);
        if in_a_row >= self.limit {
            LoopVerdict::Loop { repeats: in_a_row }
        } else {
            LoopVerdict::Ok
        }
    }

    /// Counts the step: (times this pair was seen, whether it came back after another step,
    /// times in a row).
    fn record(&mut self, state_digest: u64, action_key: &str) -> (usize, bool, usize) {
        self.step += 1;
        let pair = (state_digest, action_key.to_string());
        let in_a_row = match &self.last {
            Some((last, n)) if *last == pair => n + 1,
            _ => 1,
        };
        self.last = Some((pair.clone(), in_a_row));
        let entry = self.seen.entry(pair).or_insert((0, 0));
        let cycle = entry.0 > 0 && self.step - entry.1 >= 2;
        entry.0 += 1;
        entry.1 = self.step;
        (entry.0, cycle, in_a_row)
    }

    pub fn reset(&mut self) {
        self.step = 0;
        self.seen.clear();
        self.last = None;
    }
}
