//! Scoring helpers shared by the eval runners.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// `correct` out of `n`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Accuracy {
    pub n: usize,
    pub correct: usize,
}

impl Accuracy {
    pub fn record(&mut self, correct: bool) {
        self.n += 1;
        self.correct += usize::from(correct);
    }

    /// Percent correct, 0.0 to 100.0. No rows is 0.0, never NaN.
    pub fn pct(&self) -> f64 {
        if self.n == 0 {
            0.0
        } else {
            self.correct as f64 * 100.0 / self.n as f64
        }
    }
}

/// How often each actual label was predicted as each label.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Confusion<L: Ord> {
    cells: BTreeMap<(L, L), usize>,
}

impl<L: Ord> Default for Confusion<L> {
    fn default() -> Self {
        Self {
            cells: BTreeMap::new(),
        }
    }
}

impl<L: Ord + Clone> Confusion<L> {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record(&mut self, actual: L, predicted: L) {
        *self.cells.entry((actual, predicted)).or_default() += 1;
    }

    /// Rows whose label was `actual` and that were predicted `predicted`.
    pub fn count(&self, actual: &L, predicted: &L) -> usize {
        self.cells
            .get(&(actual.clone(), predicted.clone()))
            .copied()
            .unwrap_or(0)
    }

    pub fn total(&self) -> usize {
        self.cells.values().sum()
    }

    /// Every label seen, as an actual or a predicted one, sorted.
    pub fn labels(&self) -> Vec<L> {
        let mut all: Vec<L> = self
            .cells
            .keys()
            .flat_map(|(a, p)| [a.clone(), p.clone()])
            .collect();
        all.sort();
        all.dedup();
        all
    }

    /// Overall accuracy: the diagonal over everything.
    pub fn accuracy(&self) -> Accuracy {
        Accuracy {
            n: self.total(),
            correct: self
                .cells
                .iter()
                .filter(|((a, p), _)| a == p)
                .map(|(_, c)| c)
                .sum(),
        }
    }

    /// Of the rows whose label was `actual`, how many were predicted right.
    pub fn recall(&self, actual: &L) -> Accuracy {
        let mut acc = Accuracy::default();
        for ((a, p), count) in &self.cells {
            if a == actual {
                acc.n += count;
                if p == actual {
                    acc.correct += count;
                }
            }
        }
        acc
    }

    /// The matrix as `actual -> predicted -> count`, with labels rendered by `name`.
    pub fn to_nested(
        &self,
        name: impl Fn(&L) -> String,
    ) -> BTreeMap<String, BTreeMap<String, usize>> {
        let mut out: BTreeMap<String, BTreeMap<String, usize>> = BTreeMap::new();
        for ((a, p), count) in &self.cells {
            *out.entry(name(a)).or_default().entry(name(p)).or_default() += count;
        }
        out
    }
}

/// Recall of the rows whose actual level is at least `threshold`: how many of them were
/// predicted at `threshold` or above. `rows` are `(actual, predicted)` pairs. `n` is the
/// number of rows at or above the threshold.
pub fn recall_at(rows: impl IntoIterator<Item = (u8, u8)>, threshold: u8) -> Accuracy {
    let mut acc = Accuracy::default();
    for (actual, predicted) in rows {
        if actual >= threshold {
            acc.record(predicted >= threshold);
        }
    }
    acc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accuracy_percent() {
        let mut a = Accuracy::default();
        assert_eq!(a.pct(), 0.0, "no rows is 0%, not NaN");
        a.record(true);
        a.record(false);
        a.record(true);
        a.record(true);
        assert_eq!((a.n, a.correct), (4, 3));
        assert_eq!(a.pct(), 75.0);
        assert_eq!(Accuracy { n: 3, correct: 1 }.pct(), 100.0 / 3.0);
    }

    #[test]
    fn confusion_counts_and_recall() {
        let mut c = Confusion::new();
        c.record("command", "command");
        c.record("command", "command");
        c.record("command", "chatter");
        c.record("chatter", "chatter");
        assert_eq!(c.count(&"command", &"chatter"), 1);
        assert_eq!(c.count(&"chatter", &"command"), 0);
        assert_eq!(c.total(), 4);
        assert_eq!(c.accuracy(), Accuracy { n: 4, correct: 3 });
        assert_eq!(c.recall(&"command"), Accuracy { n: 3, correct: 2 });
        assert_eq!(c.recall(&"edit"), Accuracy { n: 0, correct: 0 });
        assert_eq!(c.labels(), vec!["chatter", "command"]);
    }

    #[test]
    fn recall_at_threshold() {
        // (actual, predicted)
        let rows = [(5, 5), (4, 3), (4, 5), (2, 4), (1, 1)];
        let r = recall_at(rows, 4);
        assert_eq!(r, Accuracy { n: 3, correct: 2 });
        assert_eq!(recall_at([(1, 5)], 4), Accuracy { n: 0, correct: 0 });
    }
}
