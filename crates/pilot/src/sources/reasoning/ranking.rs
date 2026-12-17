//! Only an existing, uniquely identified row can supply a ranked label.
//! Eligibility is independently checked by the reviewer against every row.
use super::{Amount, Arc, Unit, Value, combine, confidential, json, resolve};
use std::collections::HashSet;

pub(super) fn label(row: &str) -> Option<Arc<str>> {
    let row = row.trim().trim_start_matches('|').trim_start();
    let candidate = ["\t", "|", "  ", " / "]
        .iter()
        .filter_map(|sep| row.find(sep))
        .min()
        .map(|end| row[..end].trim())
        .unwrap_or_else(|| row.split_whitespace().next().unwrap_or(""));
    (candidate.starts_with(char::is_alphabetic)
        && candidate.chars().count() <= 100
        && !candidate.contains(['{', '}'])
        && !candidate.contains(char::is_control)
        && !confidential(candidate))
    .then(|| Arc::from(candidate))
}

struct Entry {
    label: Arc<str>,
    row: u128,
    score: Amount,
    via: String,
    margin: Option<Amount>,
}

/// A common threshold is distinct from the objective. Compute a signed
/// margin directly, so an ineligible row never needs a synthetic score.
struct Bound<'a> {
    op: &'static str,
    id: &'a str,
    limit: &'a Amount,
}

impl<'a> Bound<'a> {
    fn parse(arg: &'a str, values: &'a [Amount], results: &'a [Amount]) -> Option<Self> {
        let arg = arg.trim();
        let op = ["<=", ">=", "<", ">"]
            .into_iter()
            .find(|op| arg.starts_with(op))?;
        let id = arg.strip_prefix(op)?.trim();
        Some(Self {
            op,
            id,
            limit: resolve(id, values, results)?,
        })
    }

    fn margin(&self, measured: &Amount) -> Option<Amount> {
        if self.limit.unit != measured.unit || self.limit.wrapped || measured.wrapped {
            return None;
        }
        if self.op.starts_with('<') {
            combine(self.limit, "-", measured)
        } else {
            combine(measured, "-", self.limit)
        }
    }
}

pub(super) struct Ranking {
    entries: Vec<Entry>,
    gap: Option<Amount>,
    condition: Option<Value>,
}

impl Ranking {
    pub(super) fn build(
        args: &str,
        descending: bool,
        filtered: bool,
        values: &[Amount],
        results: &[Amount],
    ) -> Option<Self> {
        let mut pairs = args.split(',');
        let bound = if filtered {
            Some(Bound::parse(pairs.next()?, values, results)?)
        } else {
            None
        };
        let mut entries = Vec::new();
        let mut mask = 0;
        let mut shared = bound.as_ref().map_or(0, |b| b.limit.rows);
        let mut names = HashSet::new();
        let mut checks = Vec::new();
        for pair in pairs {
            let (row, fields) = pair.split_once(':')?;
            let row = row.trim().strip_prefix('r')?;
            let n = row.parse::<u32>().ok()?;
            if n.to_string() != row {
                return None;
            }
            let bit = 1u128.checked_shl(n.checked_sub(1)?)?;
            let label = values.iter().find(|v| v.rows == bit)?.label.clone()?;
            let mut fields = fields.split(':').map(str::trim);
            let id = fields.next()?;
            let score = resolve(id, values, results)?.clone();
            if mask & bit != 0 || score.rows & bit == 0 || !names.insert(label.to_lowercase()) {
                return None;
            }
            let margin = if let Some(bound) = &bound {
                let via = fields.next()?;
                let measured = resolve(via, values, results)?;
                if score.wrapped || measured.rows & bit == 0 {
                    return None;
                }
                shared |= measured.rows & !bit;
                let margin = bound.margin(measured)?;
                let passes = margin.scaled > 0 || (margin.scaled == 0 && bound.op.ends_with('='));
                checks.push(json!({
                    "row":format!("r{n}"), "score_id":id, "score":score.display,
                    "measurement_id":via, "measured":measured.display, "passes":passes,
                }));
                passes.then_some(margin)
            } else {
                None
            };
            if fields.next().is_some() {
                return None;
            }
            shared |= score.rows & !bit;
            mask |= bit;
            entries.push(Entry {
                label,
                row: bit,
                score,
                via: id.to_owned(),
                margin,
            });
        }
        // Shared inputs may contribute to many scores. A competing row's
        // own figures may not silently be charged to another candidate.
        if entries.len() < 2
            || shared & mask != 0
            || entries
                .iter()
                .any(|e| e.score.unit != entries[0].score.unit)
        {
            return None;
        }
        let condition = if let Some(bound) = bound {
            entries.retain(|e| e.margin.is_some());
            let margin = entries.first()?.margin.as_ref()?;
            Some(json!({
                "limit_id":bound.id, "limit":bound.limit.display, "operator":bound.op,
                "unit":bound.limit.unit.label(), "checks":checks, "margin_unit":margin.unit.label()
            }))
        } else {
            None
        };
        entries.sort_by_key(|e| e.score.scaled);
        if descending {
            entries.reverse()
        }
        let first = &entries[0].score;
        let gap = if let Some(second) = entries.get(1).map(|entry| &entry.score) {
            if first.scaled == second.scaled {
                return None;
            }
            Some(if descending {
                combine(first, "-", second)?
            } else {
                combine(second, "-", first)?
            })
        } else {
            None
        };
        Some(Self {
            entries,
            gap,
            condition,
        })
    }

    pub(super) fn best(&self) -> &Amount {
        &self.entries[0].score
    }

    pub(super) fn slot(&self, id: &str) -> Option<(&str, Unit)> {
        let first = &self.entries[0];
        match id {
            "winner" => Some((&first.label, Unit::Plain)),
            "runner" => {
                let second = self.entries.get(1)?;
                self.entries
                    .get(2)
                    .is_none_or(|e| e.score.scaled != second.score.scaled)
                    .then_some((&second.label, Unit::Plain))
            }
            "best" => Some((&first.score.display, first.score.unit)),
            "next" | "gap" | "margin" => {
                let value = match id {
                    "next" => &self.entries.get(1)?.score,
                    "gap" => self.gap.as_ref()?,
                    _ => first.margin.as_ref()?,
                };
                Some((&value.display, value.unit))
            }
            _ => None,
        }
    }

    pub(super) fn ledger(&self) -> Value {
        let ordered = self
            .entries
            .iter()
            .map(|e| {
                json!({
                    "row": format!("r{}",e.row.trailing_zeros()+1),
                    "score_id": e.via,
                    "value":e.score.display,
                })
            })
            .collect::<Vec<_>>();
        let mut out = json!({"order":ordered,"gap":self.gap.as_ref().map(|a| &a.display)});
        if let Some(condition) = &self.condition {
            out["condition"] = condition.clone();
            out["margin"] = json!(self.entries[0].margin.as_ref().map(|a| &a.display));
        }
        out
    }
}
