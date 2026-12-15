//! Detects an agent going in circles: the same action against the same screen state.

use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoopVerdict {
    Ok,
    /// `repeats` is how many times this exact (state, action) pair has now been seen.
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
}

impl LoopDetector {
    pub fn new(limit: usize) -> Self {
        Self {
            limit,
            step: 0,
            seen: HashMap::new(),
        }
    }

    /// Records one step. Reports a loop when the pair has been seen `limit` times, or when it
    /// comes back after at least one other step in between (state A, B, then A again with the
    /// same action: a cycle).
    pub fn observe(&mut self, state_digest: u64, action_key: &str) -> LoopVerdict {
        self.step += 1;
        let entry = self
            .seen
            .entry((state_digest, action_key.to_string()))
            .or_insert((0, 0));
        let cycle = entry.0 > 0 && self.step - entry.1 >= 2;
        entry.0 += 1;
        entry.1 = self.step;
        if entry.0 >= self.limit || cycle {
            LoopVerdict::Loop { repeats: entry.0 }
        } else {
            LoopVerdict::Ok
        }
    }

    pub fn reset(&mut self) {
        self.step = 0;
        self.seen.clear();
    }
}
