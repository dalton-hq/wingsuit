//! Repeated calculations over a complete set of aligned records.
use super::{
    Amount, Failure, Formula, Issue, Report, SCALE, Source, Unit, Value, confidential, json,
    magnitude,
};
mod index;
mod plan;
pub(super) use plan::{Plan, schema};

pub(super) fn quantitative_order(question: &str) -> bool {
    let text = crate::text::words(question);
    let mut ordered = false;
    let mut previous = "";
    let mut numeric = question.contains('%');
    let mut tokens = text.split_whitespace().peekable();
    while let Some(w) = tokens.next() {
        ordered |= previous != "at"
            && matches!(
                w,
                "highest"
                    | "lowest"
                    | "least"
                    | "smallest"
                    | "largest"
                    | "greatest"
                    | "most"
                    | "top"
                    | "bottom"
            );
        previous = w;
        numeric |= matches!(
            w,
            "percent"
                | "percentage"
                | "ratio"
                | "total"
                | "average"
                | "cost"
                | "amount"
                | "rate"
                | "count"
                | "difference"
        ) || (magnitude(w, tokens.peek().copied()).is_some()
            && Unit::read(w, tokens.peek().copied(), false) != Unit::Plain);
    }
    ordered && numeric
}

pub(super) const PROMPT: &str = include_str!("../../prompts/document-records.md");
pub(super) const AUDIT: &str = include_str!("../../prompts/document-records-audit.md");

struct Record {
    name: String,
    title: String,
    source: Option<String>,
    ids: Vec<usize>,
    values: Vec<Amount>,
}

impl Record {
    fn new(title: String, source: Option<String>) -> Self {
        Self {
            name: title.clone(),
            title,
            source,
            ids: vec![],
            values: vec![],
        }
    }

    fn push(&mut self, (id, value): (usize, Amount)) {
        self.ids.push(id);
        self.values.push(value);
    }
}

pub(super) struct Records {
    questions: Vec<Amount>,
    inputs: Vec<Value>,
    fields: Vec<Value>,
    rows: Vec<Record>,
}

impl Records {
    pub(super) fn prepare(
        question: &str,
        docs: &[Source],
        bodies: &[String],
        values: &[Amount],
    ) -> Result<Option<Self>, ()> {
        if docs.len() < 2 || !quantitative_order(question) {
            return Ok(None);
        }
        let structured = bodies.iter().all(|s| {
            let mut lines = s.lines().filter(|s| !s.trim().is_empty());
            lines.next().is_some_and(|header| {
                header.contains(['|', '\t'])
                    || (!header
                        .split_whitespace()
                        .any(|w| magnitude(w, None).is_some())
                        && lines.all(|s| {
                            s.trim().starts_with(char::is_alphabetic)
                                && s.split_whitespace().any(|w| magnitude(w, None).is_some())
                        }))
            })
        });
        if !structured {
            return Ok(None);
        }
        index::build(question, docs, bodies, values)
            .map(Some)
            .ok_or(())
    }

    pub(super) fn append(&self, input: &mut Value) {
        input["question_quantities"] = json!(self.inputs);
        input["fields"] = json!(self.fields);
        input["records"] = json!(
            self.rows
                .iter()
                .map(|row| {
                    let cells = row
                        .values
                        .iter()
                        .zip(&row.ids)
                        .enumerate()
                        .map(|(i, (v, id))| {
                            json!([
                                format!("f{}", i + 1),
                                format!("v{id}"),
                                v.display,
                                v.unit.label()
                            ])
                        })
                        .collect::<Vec<_>>();
                    json!({"name":row.name,"title":row.title,"source":row.source,"cells":cells})
                })
                .collect::<Vec<_>>()
        );
    }
}

pub(super) fn correction(failure: &Failure) -> String {
    let message = match failure.1 {
        Issue::Units => {
            "Keep like units together. Check each field and quantity. Use whole quotients for integer capacities."
        }
        Issue::Ranking => {
            "Use one supported eligibility test over the current record, one score ID and the requested number of uniquely ranked records."
        }
        Issue::Answer => {
            "Use only a name or title, a separator and a score. Use a percent sign only after percent()."
        }
        Issue::Arithmetic => {
            "Check denominators and exactness. Use percent(a,b) directly for percentage scores."
        }
        _ => {
            "Use only current f fields, listed q quantities and earlier c results. Write bare expressions. Repeat a quantity by adding its ID again."
        }
    };
    if failure.0 == 0 {
        message.into()
    } else {
        format!("Step c{} failed. {message}", failure.0)
    }
}

#[cfg(test)]
mod tests;
