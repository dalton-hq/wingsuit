//! A comparison of structured fields. Raw catalogs stay local. A planner
//! selects the comparison direction and cites revisions by opaque ID. The
//! multiset subtraction, ordering and output bytes are computed here.
mod index;

use super::Source;
use crate::{agent::AgentCtx, drive::destination, step::StepOutcome};
use index::Index;
use serde::Deserialize;
use serde_json::json;
use std::collections::HashSet;

pub(crate) fn requested(question: &str) -> bool {
    let words = crate::text::words(question);
    let has = |terms: &[&str]| words.split_whitespace().any(|w| terms.contains(&w));
    has(&[
        "placeholder",
        "placeholders",
        "variable",
        "variables",
        "fields",
        "parameters",
    ]) && has(&[
        "check",
        "compare",
        "match",
        "missing",
        "extra",
        "validate",
        "diff",
        "differences",
        "reconcile",
        "mismatches",
        "audit",
    ])
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    reference: usize,
    candidate: usize,
    changes: Vec<Change>,
    order: Order,
    repeats: bool,
    missing_first: bool,
    separator: Separator,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    document: usize,
    line: usize,
    key: usize,
    operation: Operation,
    fields: Vec<usize>,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Operation {
    Drop,
    Set,
    Rename,
    Add,
    Remove,
}
#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Order {
    Reference,
    Candidate,
    Alphabetical,
}
#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Separator {
    Space,
    Tab,
    Comma,
}

fn schema() -> serde_json::Value {
    json!({"type":"object","additionalProperties":false,"properties":{
        "reference":{"type":"integer"},"candidate":{"type":"integer"},
        "changes":{"type":"array","items":{
            "type":"object","additionalProperties":false,
            "properties":{"document":{"type":"integer"},"line":{"type":"integer"},
                "key":{"type":"integer"},"operation":{"type":"string","enum":["drop","set","rename","add","remove"]},
                "fields":{"type":"array","items":{"type":"integer"}}},
            "required":["document","line","key","operation","fields"]}},
        "order":{"type":"string","enum":["reference","candidate","alphabetical"]},
        "repeats":{"type":"boolean"},"missing_first":{"type":"boolean"},
        "separator":{"type":"string","enum":["space","tab","comma"]}
    },"required":["reference","candidate","changes","order","repeats","missing_first","separator"]})
}

type Catalog = Vec<(usize, Vec<usize>)>;

/// Agree on the actual revised inventory as well as the saved text. Two
/// different derivations of the same inventory are equivalent.
#[derive(PartialEq)]
struct Verified {
    reference: usize,
    candidate: usize,
    revised: Catalog,
    output: String,
}

fn get<T>(values: &[T], id: usize) -> Option<&T> {
    values.get(id.checked_sub(1)?)
}

fn ids(line: &str, prefix: char) -> Vec<usize> {
    line.split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter_map(|word| word.strip_prefix(prefix)?.parse().ok())
        .collect()
}

impl Index {
    fn input(&self, question: &str, docs: &[Source], secrets: &[String]) -> Option<String> {
        let catalogs = self.documents.iter().filter(|d| !d.is_empty()).count();
        if catalogs != 2
            || self.fields.is_empty()
            || self.keys.len() > 256
            || docs.len() != self.documents.len()
        {
            return None;
        }
        // Never serialize the dictionary, field names, row literals or raw notes.
        let mut documents = Vec::new();
        for (i, doc) in docs.iter().enumerate() {
            let catalog = &self.documents[i];
            let notes = &self.notes[i];
            if !catalog.is_empty() {
                documents
                    .push(json!({"id":i+1,"catalog":doc.full_name(),"row_count":catalog.len()}));
            } else {
                let rows = notes
                    .iter()
                    .enumerate()
                    .map(|(n, s)| (n + 1, s))
                    .collect::<Vec<_>>();
                documents.push(json!({"id":i+1,"notes":doc.full_name(),"lines":rows}));
            }
        }
        let payload = json!({"request":question,"documents":documents}).to_string();
        (!super::confidential(&payload)
            && !secrets.iter().any(|s| !s.is_empty() && payload.contains(s)))
        .then_some(payload)
    }

    fn render(&self, plan: Plan) -> Option<Verified> {
        if plan.reference == plan.candidate {
            return None;
        }
        let mut revised = get(&self.documents, plan.reference)?.clone();
        let actual = get(&self.documents, plan.candidate)?;
        if revised.is_empty()
            || actual.is_empty()
            || revised.len() != actual.len()
            || !revised
                .iter()
                .all(|(k, _)| actual.iter().any(|(a, _)| k == a))
        {
            return None;
        }
        let mut changed = HashSet::new();
        for change in plan.changes {
            let line = get(get(&self.notes, change.document)?, change.line)?;
            let at = revised.iter().position(|(id, _)| *id == change.key)?;
            if !ids(line, 'K').contains(&change.key)
                || !changed.insert((change.document, change.line, change.key))
            {
                return None;
            }
            let mut cited = ids(line, 'F');
            for id in &change.fields {
                get(&self.fields, *id)?;
                let i = cited.iter().position(|x| x == id)?;
                cited.remove(i);
            }
            let before = &mut revised[at].1;
            match (change.operation, change.fields.as_slice()) {
                (Operation::Drop, []) => {
                    revised.remove(at);
                }
                (Operation::Set, _) if cited.is_empty() => *before = change.fields,
                (Operation::Rename, [old, new]) if old != new && before.contains(old) => {
                    for f in before.iter_mut().filter(|k| **k == *old) {
                        *f = *new;
                    }
                }
                (Operation::Remove, [id]) => {
                    before.remove(before.iter().position(|f| f == id)?);
                }
                (Operation::Add, [id]) => before.push(*id),
                _ => return None,
            }
        }
        // A note mentioning a key is material. Silently ignoring a change
        // can produce a plausible but stale report.
        for (d, lines) in self.notes.iter().enumerate() {
            for (n, line) in lines.iter().enumerate() {
                if ids(line, 'K')
                    .iter()
                    .any(|id| !changed.contains(&(d + 1, n + 1, *id)))
                {
                    return None;
                }
            }
        }
        let mut rows = revised.iter().collect::<Vec<_>>();
        match plan.order {
            Order::Reference => (),
            Order::Candidate => {
                rows.sort_by_key(|(key, _)| actual.iter().position(|(k, _)| k == key))
            }
            Order::Alphabetical => rows.sort_by_key(|(key, _)| self.keys[*key - 1].to_lowercase()),
        }
        let sep = match plan.separator {
            Separator::Space => " ",
            Separator::Tab => "\t",
            Separator::Comma => ",",
        };
        let mut lines = Vec::new();
        for (key, expected) in rows {
            let found = &actual.iter().find(|(k, _)| k == key)?.1;
            let mut plus = Vec::new();
            let mut minus = found.clone();
            let mut seen = HashSet::new();
            if !plan.repeats {
                minus.retain(|v| seen.insert(*v));
                seen.clear();
            }
            for id in expected {
                if !plan.repeats && !seen.insert(*id) {
                    continue;
                }
                if let Some(i) = minus.iter().position(|k| k == id) {
                    minus.remove(i);
                } else {
                    plus.push(*id);
                }
            }
            if plus.is_empty() && minus.is_empty() {
                continue;
            }
            let mut line = get(&self.keys, *key)?.clone();
            let mut groups = [('+', plus), ('-', minus)];
            if !plan.missing_first {
                groups.reverse();
            }
            for (sign, fields) in groups {
                for id in fields {
                    line.push_str(sep);
                    line.push(sign);
                    line.push_str(get(&self.fields, id)?);
                }
            }
            lines.push(line);
        }
        let output = lines.join("\n");
        if output.is_empty() || super::confidential(&output) {
            return None;
        }
        Some(Verified {
            reference: plan.reference,
            candidate: plan.candidate,
            revised,
            output,
        })
    }
}

pub(crate) async fn compare(
    ctx: &AgentCtx,
    utterance: u64,
    question: &str,
    docs: &[Source],
    bodies: &[String],
) -> Result<String, StepOutcome> {
    let failed = || {
        StepOutcome::Failed(
            "I couldn't verify which fields differed. I left the files unchanged.".into(),
        )
    };
    let secrets = ctx.typed_secrets();
    let index = index::build(bodies, &secrets).ok_or_else(failed)?;
    let input = index.input(question, docs, &secrets).ok_or_else(failed)?;
    let read = |phase: &'static str, role: &'static str| {
        let input = input.clone();
        let index = &index;
        let secrets = &secrets;
        async move {
            if ctx.cancel.is_cancelled() {
                return Err(StepOutcome::Cancelled);
            }
            if ctx.typed_secrets() != *secrets {
                return Err(failed());
            }
            let prompt = format!("{role}\n{}", include_str!("../prompts/fields.md"));
            match destination::decide::<Plan>(ctx, utterance, phase, &prompt, input, schema(), None)
                .await
            {
                Ok(answer) => Ok(index.render(answer)),
                Err(StepOutcome::Failed(why)) if why == crate::copy::DRIVE_CONFUSED => Ok(None),
                Err(e) => Err(e),
            }
        }
    };
    let (a, b) = tokio::try_join!(
        read(
            "fields",
            "Interpret the requested comparison and its output format."
        ),
        read(
            "fields.audit",
            "Audit the source of truth, revisions and direction. Work independently from the request."
        )
    )?;
    let verified = if a == b {
        a
    } else {
        read(
            "fields.check",
            "Resolve the comparison from first principles. Check each referenced key.",
        )
        .await?
        .filter(|r| a.as_ref() == Some(r) || b.as_ref() == Some(r))
    }
    .ok_or_else(failed)?;
    if ctx.cancel.is_cancelled() {
        return Err(StepOutcome::Cancelled);
    }
    if ctx.typed_secrets() != secrets
        || secrets
            .iter()
            .any(|s| !s.is_empty() && verified.output.contains(s))
    {
        return Err(failed());
    }
    Ok(verified.output)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn samples() -> (Index, Plan) {
        let index = index::build(&[
            "Ready = Parcel {code} to {zip} for {name} and {name}.\nCarrier = delivery {company}\nStopped = after {time}\nExtra = static".into(),
            "Stopped = after {hour}\nExtra = static {city}\nCarrier = delivered\nReady = {zip} pour {name}, colis {code}".into(),
            "Remove Carrier entirely.\nFor Stopped rename {time} to {day}.\nExtra is now: deliver to {city}".into(),
        ], &[]).unwrap();
        let plan = Plan {
            reference: 1,
            candidate: 2,
            order: Order::Candidate,
            repeats: true,
            missing_first: true,
            separator: Separator::Tab,
            changes: vec![
                Change {
                    document: 3,
                    line: 1,
                    key: 2,
                    operation: Operation::Drop,
                    fields: vec![],
                },
                Change {
                    document: 3,
                    line: 2,
                    key: 3,
                    operation: Operation::Rename,
                    fields: vec![5, 8],
                },
                Change {
                    document: 3,
                    line: 3,
                    key: 4,
                    operation: Operation::Set,
                    fields: vec![7],
                },
            ],
        };
        (index, plan)
    }

    #[test]
    fn differences_preserve_multiplicity_and_the_right_catalog_order() {
        let (index, plan) = samples();
        assert_eq!(
            index.render(plan).unwrap().output,
            "Stopped\t+{day}\t-{hour}\nReady\t+{name}"
        );
        let (index, mut plan) = samples();
        plan.repeats = false;
        plan.missing_first = false;
        plan.separator = Separator::Space;
        assert_eq!(index.render(plan).unwrap().output, "Stopped -{hour} +{day}");
        let (index, mut plan) = samples();
        plan.order = Order::Reference;
        assert_eq!(
            index.render(plan).unwrap().output,
            "Ready\t+{name}\nStopped\t+{day}\t-{hour}"
        );
    }

    #[test]
    fn each_revision_requires_the_right_source_key_and_field() {
        for case in 0..9 {
            let (index, mut plan) = samples();
            match case {
                0 => plan.candidate = 1,
                1 => plan.reference = 0,
                2 => plan.changes[1].line = 1,
                3 => plan.changes[1].key = 4,
                4 => plan.changes[1].fields.reverse(),
                5 => plan.changes[1].fields[1] = 7,
                6 => plan.changes[0].document = 2,
                7 => plan.changes.clear(),
                _ => plan.changes[2].fields.push(7),
            }
            assert!(index.render(plan).is_none(), "{case}");
        }
    }

    #[test]
    fn planner_only_receives_checked_notes_and_catalog_metadata() {
        let (index, _) = samples();
        let docs = (0..3).map(Source::anonymous).collect::<Vec<_>>();
        let input = index.input("Compare placeholders", &docs, &[]).unwrap();
        assert!(input.contains("K3") && input.contains("F8"));
        for literal in [
            "Parcel", "Carrier", "Ready", "Stopped", "Extra", "{name}", "pour", "{city}",
        ] {
            assert!(!input.contains(literal), "{literal}");
        }
        assert!(
            index
                .input("compare variables", &docs, &["variables".into()])
                .is_none()
        );
    }
}
