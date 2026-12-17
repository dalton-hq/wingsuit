//! Minimum-cost set cover. Readers describe the problem and output contract,
//! never the winning subset. Parse every alternative from the same table and
//! solve locally with a bounded dynamic program over requirement masks.
use crate::{agent::AgentCtx, drive::destination, step::StepOutcome};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashSet};

const INVALID: &str = "I couldn't verify the constraints and output format against the sources.";
const AMBIGUOUS: &str = "Several choices tie for the minimum. How should I break the tie?";
const NO_SOLUTION: &str = "No available combination meets every requirement.";
const LIMIT: usize = 16;
const OPTIONS: usize = 64;

#[derive(Debug, Eq, PartialEq, Ord, PartialOrd, Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    evidence: usize,
    exclude: bool,
}

#[derive(Debug, Eq, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Layout {
    Lines,
    Commas,
    Tabs,
}

#[derive(Debug, Eq, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Total {
    Omit,
    Before,
    After,
}

#[derive(Debug, Eq, PartialEq, Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    Eligible,
    MissingEvidence,
    MixedCosts,
    Dependency,
    ExtraConstraint,
    Format,
}

#[derive(Debug, Eq, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
struct Contract {
    status: Status,
    document: usize,
    id_column: usize,
    cost_column: usize,
    required: Vec<String>,
    changes: Vec<Change>,
    layout: Layout,
    alphabetical: bool,
    total: Total,
    label: String,
    label_row: usize,
}

fn schema() -> Value {
    let num = json!({"type":"integer"});
    let boolean = json!({"type":"boolean"});
    json!({"type":"object","additionalProperties":false,"properties":{
        "status":{"type":"string","enum":["eligible","missing_evidence","mixed_costs","dependency","extra_constraint","format"]}, "document":num, "id_column":num, "cost_column":num,
        "required":{"type":"array","items":{"type":"string"}},
        "changes":{"type":"array","items":{"type":"object","properties":{
            "evidence":num,"exclude":boolean
        },"required":["evidence","exclude"],"additionalProperties":false}},
        "layout":{"type":"string","enum":["lines","commas","tabs"]},
        "alphabetical":boolean,"total":{"type":"string","enum":["omit","before","after"]},
        "label":{"type":"string"},"label_row":num
    },"required":["status","document","id_column","cost_column","required","changes","layout","alphabetical","total","label","label_row"]})
}

// The assembly ledger also numbers each *quantity*. A coverage contract
// cites whole rows. Giving two different indices for the same number made
// it possible to cite a quantity instead of its containing revision.
fn rows_only(input: &str) -> Option<String> {
    let mut data: Value = serde_json::from_str(input).ok()?;
    let root = data.as_object_mut()?;
    root.remove("question_quantities");
    for doc in root.get_mut("documents")?.as_array_mut()? {
        for row in doc.get_mut("rows")?.as_array_mut()? {
            row.as_object_mut()?.remove("quantities");
        }
    }
    Some(data.to_string())
}

fn reconcile(first: Contract, second: Contract, third: Option<Contract>) -> Option<Contract> {
    if first.status != Status::Eligible || second.status != Status::Eligible {
        return None;
    }
    if first == second {
        return Some(first);
    }
    // Compare the full normalized contracts, including the evidence IDs.
    // Two readers rendering the same output accidentally would not suffice.
    third.filter(|other| *other == first || *other == second)
}

pub(super) async fn solve(
    ctx: &AgentCtx,
    utterance: u64,
    input: &str,
    question: &str,
    bodies: &[String],
    secrets: &[String],
) -> Result<String, StepOutcome> {
    let bad = || StepOutcome::Failed(INVALID.to_owned());
    let data = rows_only(input).ok_or_else(bad)?;
    let input = data.as_str();
    let read = |phase, role: &str| {
        let instructions = format!("{role}\n{}", include_str!("../prompts/coverage.md"));
        async move {
            destination::decide::<Contract>(
                ctx,
                utterance,
                phase,
                &instructions,
                input.to_owned(),
                schema(),
                None,
            )
            .await
        }
    };
    let (mut plan, mut audit) = tokio::try_join!(
        biased;
        read("coverage", "Extract the current requirements, changes and output convention."),
        read("coverage.audit", "Independently read the requested objective, all active requirements, every change and the presentation rules.")
    )?;
    if ctx.cancel.is_cancelled() {
        return Err(StepOutcome::Cancelled);
    }
    plan.normalize();
    audit.normalize();
    if ctx.typed_secrets() != secrets {
        return Err(bad());
    }
    ctx.tracer.mark("team.coverage.review",Some(utterance),Some(&ctx.name),json!({
        "first":plan.status,"second":audit.status,"agree":plan==audit,
        "first_bound":plan.bind(question,bodies).is_some(),"second_bound":audit.bind(question,bodies).is_some()
    }));
    let check = if plan != audit
        && plan.status == Status::Eligible
        && audit.status == Status::Eligible
    {
        let mut fresh = read("coverage.check", "Read only the original sources. Trace each revision in order. Verify the complete active set, unavailable choices, replacement costs and requested format independently.").await?;
        if ctx.cancel.is_cancelled() {
            return Err(StepOutcome::Cancelled);
        }
        if ctx.typed_secrets() != secrets {
            return Err(bad());
        }
        fresh.normalize();
        Some(fresh)
    } else {
        None
    };
    let plan = reconcile(plan, audit, check).ok_or_else(bad)?;
    let problem = plan.bind(question, bodies).ok_or_else(bad)?;
    let optimum = match minimum(&problem.items, plan.required.len()) {
        Solution::Tied => return Err(StepOutcome::Question(AMBIGUOUS.to_owned())),
        Solution::Infeasible => return Err(StepOutcome::Failed(NO_SOLUTION.to_owned())),
        Solution::Unique(best) => best,
    };
    let rendered = plan.render(&problem, optimum).ok_or_else(bad)?;
    if ctx.cancel.is_cancelled() {
        return Err(StepOutcome::Cancelled);
    }
    if super::confidential(&rendered)
        || secrets
            .iter()
            .any(|s| !s.is_empty() && rendered.contains(s))
    {
        return Err(bad());
    }
    Ok(rendered)
}

#[derive(Debug)]
struct Item<'a> {
    id: &'a str,
    cost: u32,
    mask: usize,
}

struct Problem<'a> {
    items: Vec<Item<'a>>,
}

fn cells(line: &str) -> impl Iterator<Item = &str> {
    line.split(|c: char| c.is_whitespace() || matches!(c, ',' | '|' | ';'))
        .map(|s| s.trim_matches(['.', ':', '(', ')', '[', ']', '"', '\'']))
        .filter(|s| !s.is_empty())
}

fn token(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.chars().any(char::is_alphanumeric)
        && s.chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

fn price(s: &str) -> Option<u32> {
    let digits = s.strip_prefix(['$', '€', '£']).unwrap_or(s);
    if !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n = digits.parse::<u32>().ok()?;
    (1..=1_000_000).contains(&n).then_some(n)
}

impl Contract {
    fn normalize(&mut self) {
        self.required
            .iter_mut()
            .for_each(|s| s.make_ascii_lowercase());
        self.required.sort();
        self.changes.sort();
    }

    fn bind<'a>(&self, question: &str, bodies: &'a [String]) -> Option<Problem<'a>> {
        let catalog = self.document.checked_sub(1)?;
        let source = bodies.get(catalog)?;
        let id = self.id_column.checked_sub(1)?;
        let cost = self.cost_column.checked_sub(1)?;
        let n = self.required.len();
        if self.status != Status::Eligible
            || id == cost
            || id.max(cost) > 8
            || !(1..=LIMIT).contains(&n)
            || self.required.windows(2).any(|w| w[0] == w[1])
            || self.changes.len() > OPTIONS
            || (self.total == Total::Omit && !self.label.is_empty())
        {
            return None;
        }
        let mut evidence = vec![(None, question)];
        for (doc, body) in bodies.iter().enumerate() {
            for row in body.lines().filter(|r| !r.trim().is_empty()) {
                evidence.push((Some(doc), row));
            }
        }
        let note = |row: usize| {
            let &(doc, text) = evidence.get(row)?;
            (doc != Some(catalog)).then_some(text)
        };
        // Output literals must be copied, even for an aggregate caption.
        if self.label.is_empty() {
            if self.label_row != 0 {
                return None;
            }
        } else if !token(&self.label) || !cells(note(self.label_row)?).any(|s| s == self.label) {
            return None;
        }
        let mentioned: HashSet<_> = evidence
            .iter()
            .filter(|(doc, _)| *doc != Some(catalog))
            .flat_map(|(_, line)| cells(line).map(str::to_ascii_lowercase))
            .collect();
        if self
            .required
            .iter()
            .any(|tag| !token(tag) || !mentioned.contains(tag))
        {
            return None;
        }
        let mut changes = BTreeSet::new();
        for update in &self.changes {
            if !changes.insert(update.evidence) {
                return None;
            }
        }
        let mut seen = HashSet::new();
        let mut items = Vec::new();
        let mut started = false;
        for line in source.lines().filter(|r| !r.trim().is_empty()) {
            let fields: Vec<_> = cells(line).collect();
            let Some(mut fee) = fields.get(cost).and_then(|s| price(s)) else {
                // A second section or malformed numeric row could hide a cheaper option.
                if started || fields.iter().any(|s| price(s).is_some()) {
                    return None;
                }
                continue;
            };
            started = true;
            let key = *fields.get(id)?;
            if !token(key)
                || !seen.insert(key.to_ascii_lowercase())
                || seen.len() > OPTIONS
                || fields.len() < 3
            {
                return None;
            }
            let mut mask = 0;
            for (i, word) in fields.iter().enumerate() {
                if i == id || i == cost {
                    continue;
                }
                if !token(word) || price(word).is_some() {
                    return None;
                }
                if let Some(k) = self
                    .required
                    .iter()
                    .position(|tag| tag.eq_ignore_ascii_case(word))
                {
                    mask |= 1 << k;
                }
            }
            // A note naming an item may retire it or change its price.
            // Do not silently optimize against an old row if either reader
            // omitted the note, or if the item has conflicting revisions.
            let mut mentions = evidence.iter().enumerate().filter_map(|(r, (doc, text))| {
                (*doc != Some(catalog) && cells(text).any(|word| word == key)).then_some(r)
            });
            if let Some(index) = mentions.next() {
                // Bind the ID from the source, never from a generated item
                // name. One revision row must name exactly one whole item.
                if mentions.next().is_some() || !changes.remove(&index) {
                    return None;
                }
                let change = self.changes.iter().find(|c| c.evidence == index)?;
                let row = note(index)?;
                if change.exclude {
                    continue;
                }
                let mut amounts = cells(row).filter(|s| *s != key).filter_map(price);
                fee = amounts.next()?;
                if amounts.next().is_some() {
                    return None;
                }
            }
            items.push(Item {
                id: key,
                cost: fee,
                mask,
            });
        }
        (started && changes.is_empty()).then_some(Problem { items })
    }

    fn render(&self, data: &Problem<'_>, winner: Best) -> Option<String> {
        let mut ids = Vec::new();
        let mut mask = 0;
        let mut total = 0u32;
        for (index, item) in data.items.iter().enumerate() {
            if winner.chosen & (1u64 << index) != 0 {
                ids.push(item.id);
                mask |= item.mask;
                total = total.checked_add(item.cost)?;
            }
        }
        if ids.is_empty()
            || total != winner.cost
            || mask != (1 << self.required.len()) - 1
            || winner.tied
        {
            return None;
        }
        if self.alphabetical {
            ids.sort_by_key(|s| s.to_ascii_lowercase());
        }
        let sep = match self.layout {
            Layout::Lines => "\n",
            Layout::Commas => ", ",
            Layout::Tabs => "\t",
        };
        let list = ids.join(sep);
        let summary = if self.label.is_empty() {
            total.to_string()
        } else {
            format!("{} {total}", self.label)
        };
        Some(match self.total {
            Total::Before => format!("{summary}\n{list}"),
            Total::After => format!("{list}\n{summary}"),
            Total::Omit => list,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Best {
    chosen: u64,
    cost: u32,
    tied: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum Solution {
    Infeasible,
    Tied,
    Unique(Best),
}

/// Each transition can only set additional bits. Descending iteration therefore
/// consumes each row once and allows us to keep a single table of 2^n states.
fn minimum(items: &[Item<'_>], width: usize) -> Solution {
    if !(1..=LIMIT).contains(&width) || items.len() > OPTIONS {
        return Solution::Infeasible;
    }
    let goal = (1usize << width) - 1;
    let mut best = vec![None; goal + 1];
    best[0] = Some(Best {
        chosen: 0,
        cost: 0,
        tied: false,
    });
    for (i, item) in items.iter().enumerate() {
        if item.mask == 0 {
            continue;
        }
        for before in (0..goal).rev() {
            let Some(last) = best[before] else {
                continue;
            };
            let after = before | item.mask;
            if before == after {
                continue;
            }
            let cost = last.cost + item.cost;
            match &mut best[after] {
                Some(current) if current.cost < cost => {}
                Some(current) if current.cost == cost => {
                    current.tied = true;
                }
                target => {
                    *target = Some(Best {
                        chosen: last.chosen | (1u64 << i),
                        cost,
                        tied: last.tied,
                    })
                }
            }
        }
    }
    match best[goal] {
        Some(plan) if plan.tied => Solution::Tied,
        Some(plan) => Solution::Unique(plan),
        None => Solution::Infeasible,
    }
}

#[cfg(test)]
mod tests;
