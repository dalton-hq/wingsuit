//! Return the requested facts from one verified document, in the user's
//! order. The model labels records. Rust checks the evidence and selects the
//! result, without accepting a prose answer or a model-chosen line number.
use crate::agent::AgentCtx;
use serde::Deserialize;
use serde_json::json;
use tokio::time::{Duration, Instant, timeout_at};
use wingsuit_llm::{
    Effort, LlmMessage, LlmRequest, Part, Role, StopReason,
    router::{LlmRole, LlmRouter},
};

const UNVERIFIED: &str = "I couldn't verify the requested facts in the document.";
const TOO_LONG: &str = "Checking the document took too long.";

#[derive(Clone, Copy)]
enum Order {
    First,
    Last,
    Unique,
}

pub(super) struct Extraction {
    fields: Vec<String>,
    order: Order,
    separator: &'static str,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Relation {
    Filter,
    Equal,
    Different,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum State {
    Context,
    Excluded,
    Unknown,
    Candidate,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    line: usize,
    state: State,
    quote: String,
    values: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Table {
    #[serde(rename = "operator")]
    relation: Relation,
    #[serde(rename = "positions")]
    compare: Vec<usize>,
    records: Vec<Record>,
}

/// Require a complete literal span on word and numeric boundaries. A quote
/// containing a mention of a different or longer name is not sufficient.
fn literal(source: &str, value: &str) -> bool {
    !value.is_empty()
        && value.trim() == value
        && !value.contains(char::is_control)
        && super::exact_quote(source, value)
        && occurrences(source, value) > 0
}

fn occurrences(source: &str, value: &str) -> usize {
    let word = |c: char| c.is_alphanumeric() || matches!(c, '_' | '-' | '\'' | '’');
    source
        .match_indices(value)
        .filter(|&(i, _)| {
            !source[..i].ends_with(word) && !source[i + value.len()..].starts_with(word)
        })
        .count()
}

impl Extraction {
    pub(super) fn parse(request: &str) -> Option<Self> {
        let q = request.to_lowercase();
        let (prompt, format) = [
            " just ",
            " only ",
            " answer with ",
            " reply with ",
            " return ",
            " output ",
        ]
        .into_iter()
        .filter_map(|m| q.rsplit_once(m))
        .max_by_key(|(lead, _)| lead.len())
        .or_else(|| {
            let ask = q
                .trim_end_matches(['?', '.', '!'])
                .rsplit(['?', '.', '!'])
                .next()?
                .trim();
            ["who ", "where ", "which ", "when ", "what is ", "what was "]
                .iter()
                .any(|prefix| ask.starts_with(prefix))
                .then_some((ask, ask))
        })?;
        let separator = if format.contains("one per line") || format.contains("separate lines") {
            "\n"
        } else {
            ", "
        };
        let fields = format
            .replace(" and then ", ",")
            .replace(" then ", ",")
            .replace(" and ", ",")
            .split(',')
            .map(crate::text::words)
            .filter(|s| {
                !s.is_empty()
                    && !matches!(
                        s.as_str(),
                        "one per line" | "on separate lines" | "in that order"
                    )
            })
            .map(|s| s.strip_prefix("the ").unwrap_or(&s).to_owned())
            .collect::<Vec<_>>();
        if !(1..=8).contains(&fields.len()) {
            return None;
        }
        let prefix = crate::text::words(prompt);
        let order = prefix
            .split_whitespace()
            .find_map(|word| match word {
                "first" | "earliest" | "initial" => Some(Order::First),
                "last" | "latest" | "final" => Some(Order::Last),
                _ => None,
            })
            .unwrap_or(Order::Unique);
        Some(Self {
            fields,
            order,
            separator,
        })
    }

    fn check(&self, lines: &[&str], response: &str) -> Result<String, &'static str> {
        let table: Table = crate::fallback::parse_json(response)
            .and_then(|json| serde_json::from_value(json).ok())
            .ok_or("Use the full record schema.")?;
        if table.records.len() != lines.len() {
            return Err("Cover each supplied line exactly once in source order.");
        }
        let comparison = match (&table.relation, table.compare.as_slice()) {
            (Relation::Filter, []) => None,
            (Relation::Equal | Relation::Different, [a, b])
                if a != b
                    && *a > 0
                    && *b > 0
                    && *a <= self.fields.len()
                    && *b <= self.fields.len() =>
            {
                Some((a - 1, b - 1))
            }
            _ => return Err("Use two distinct one-based field positions for a comparison only."),
        };
        let mut found = None;
        for (i, (line, row)) in lines.iter().zip(table.records).enumerate() {
            if row.line != i + 1 || !literal(line, &row.quote) {
                return Err("Every quote must be literal, from exactly its numbered source line.");
            }
            match row.state {
                State::Context | State::Excluded if row.values.is_empty() => continue,
                State::Candidate => {}
                _ => return Err("Resolve unclear evidence without guessing or omitting an entry."),
            }
            if row.values.len() != self.fields.len()
                || row.values.iter().any(|value| !literal(&row.quote, value))
            {
                return Err(
                    "Copy each complete requested field from that record's exact quote in the specified order.",
                );
            }
            if let Some((a, b)) = comparison {
                let same = row.values[a].to_lowercase() == row.values[b].to_lowercase();
                if same != matches!(table.relation, Relation::Equal) {
                    continue;
                }
                // If either value fills more than one possible role, a
                // difference may be an incidental mention. A bare mention
                // cannot tell us which occurrence the model compared.
                if !same
                    && [a, b]
                        .iter()
                        .any(|&i| occurrences(line, &row.values[i]) != 1)
                {
                    return Err(
                        "An unequal pair reuses a value mentioned in multiple roles. Verify which values actually fill the two roles.",
                    );
                }
            }
            let answer = row.values.join(self.separator);
            match (&found, self.order) {
                (Some(_), Order::First) => (),
                (Some(old), Order::Unique) if old != &answer => {
                    return Err("More than one record fits. Check every condition.");
                }
                _ => found = Some(answer),
            }
        }
        found.ok_or(
            "No qualifying record was verified. Check the requested roles and the actual events.",
        )
    }

    pub(super) async fn run(
        &self,
        ctx: &AgentCtx,
        llm: &LlmRouter,
        question: &str,
        body: &str,
    ) -> Result<String, &'static str> {
        // A corrected extraction is another structured read. Bound each call
        // separately under one deadline, including local model warm-up.
        let (client, model) = llm.pick(LlmRole::Plan);
        let limits = ctx.cfg.drive;
        let (budgets, total) = if llm.uses_cloud_for(LlmRole::Plan) {
            ([limits.cloud_calculation_ms; 2], limits.cloud_total_ms)
        } else {
            (
                [limits.local_first_ms.max(limits.local_ms), limits.local_ms],
                limits.local_total_ms,
            )
        };
        let deadline = Instant::now() + Duration::from_millis(total.into());
        let lines = body
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>();
        if !(1..=32).contains(&lines.len()) {
            return Err("Please narrow the document to a shorter set of records.");
        }
        let numbered = lines
            .iter()
            .enumerate()
            .map(|(i, s)| json!({"line":i+1, "text":s}))
            .collect::<Vec<_>>();
        let mut request = LlmRequest {
            system: include_str!("../prompts/documents-extract.md").into(),
            messages: vec![LlmMessage {
                role: Role::User,
                parts: vec![Part::Text(
                    json!({"question":question,"fields":self.fields,"required_records":lines.len(),"lines":numbered}).to_string(),
                )],
            }],
            max_tokens: (1800 + 100 * lines.len()) as u32,
            effort: Some(Effort::Low),
            json_schema: Some(json!({
                "type":"object","additionalProperties":false,"required":["operator","positions","records"],
                "properties":{
                    "operator":{"type":"string","enum":["equal","different","filter"]},
                    "positions":{"type":"array","items":{"type":"integer"}},
                    "records":{"type":"array","description":"One record per source line in order, including all headings.","items":{
                        "type":"object","additionalProperties":false,"required":["line","state","quote","values"],
                        "properties":{
                            "line":{"type":"integer"},
                            "state":{"type":"string","enum":["context","excluded","unknown","candidate"]},
                            "quote":{"type":"string","pattern":r"^[^ \t\n\r].*$","description":"A nonempty verbatim quote, including for context and excluded lines."},
                            "values":{"type":"array","items":{"type":"string"}}
                        }
                    }}
                }
            })),
        };
        for (attempt, budget) in budgets.into_iter().enumerate() {
            if ctx.cancel.is_cancelled() {
                return Err(UNVERIFIED);
            }
            let now = Instant::now();
            if now >= deadline || budget == 0 {
                return Err(TOO_LONG);
            }
            let span = ctx
                .tracer
                .start("team.extract")
                .attr("model", json!(model))
                .attr("retry", json!(attempt != 0))
                .attr("lines", json!(lines.len()));
            let until = deadline.min(now + Duration::from_millis(budget.into()));
            let result = timeout_at(until, client.complete(&model, &request)).await;
            span.attr("timeout", json!(result.is_err())).end();
            let report = result
                .map_err(|_| TOO_LONG)?
                .map_err(|_| "I couldn't reach the planner.")?;
            if report.stop != StopReason::EndTurn {
                return Err(UNVERIFIED);
            }
            match self.check(&lines, &report.text) {
                Ok(answer)
                    if answer.chars().count() <= 400
                        && !super::confidential(&answer)
                        && !ctx.typed_secrets().iter().any(|s| answer.contains(s)) =>
                {
                    return Ok(answer);
                }
                Err(correction) if attempt == 0 => {
                    // Include only a local correction. A model's rejected
                    // output is never a fresh instruction or evidence.
                    request.messages[0]
                        .parts
                        .push(Part::Text(correction.to_owned()));
                }
                _ => return Err(UNVERIFIED),
            }
        }
        Err(UNVERIFIED)
    }
}
