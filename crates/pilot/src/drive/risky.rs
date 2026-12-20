//! The actions of a turn the model marks as risky: they send, delete, pay, post or can't be
//! undone. Each counts down before it lands, so the person can stop it. The model reads the
//! screen in whatever language it is in; the rule floor (`crate::risk`) still counts down what
//! the model misses, and a mark never lowers it.

use serde::{Deserialize, Deserializer};
use serde_json::Value;

use crate::risk::RiskCategory;

/// One mark: the action's place in its turn (1 is the first) and what it would do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Marked {
    pub action: u32,
    pub kind: RiskCategory,
}

/// Reads the marks, dropping none: a bare number, or a kind Wingsuit does not know, is still a
/// mark ([`RiskCategory::Other`], which always counts down), and one that names no action reads
/// as 0, which [`of_turn`] takes for the whole turn.
pub(crate) fn lenient<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<Marked>, D::Error> {
    let number = |v: &Value| {
        v.as_u64()
            .or_else(|| v.as_str()?.trim().parse().ok())
            .and_then(|n| u32::try_from(n).ok())
    };
    let one = |v: &Value| Marked {
        action: number(v.get("action").unwrap_or(v)).unwrap_or(0),
        kind: v
            .get("kind")
            .and_then(Value::as_str)
            .and_then(|k| RiskCategory::ALL.into_iter().find(|c| c.is(k)))
            .unwrap_or(RiskCategory::Other),
    };
    Ok(match Value::deserialize(d)? {
        Value::Array(marks) => marks.iter().map(one).collect(),
        _ => Vec::new(),
    })
}

/// What the marks say about action `i` (from 0) of a turn of `len`: its kind, or
/// [`RiskCategory::Other`] when marks of two kinds name it. A mark that names no action of the
/// turn covers them all: it was meant for one of them.
pub(crate) fn of_turn(marks: &[Marked], i: usize, len: usize) -> Option<RiskCategory> {
    marks
        .iter()
        .filter(|m| {
            let at = m.action as usize;
            at == i + 1 || at == 0 || at > len
        })
        .map(|m| m.kind)
        .reduce(RiskCategory::with)
}
