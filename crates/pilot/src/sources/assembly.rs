//! Assemble ordered records from already verified snapshots. Two independent
//! plans must agree on the source of every value as well as the presentation.
//! Neither reader can choose a destination, supply literals or perform actions.
use super::{Source, selection};
use crate::{agent::AgentCtx, drive::destination, step::StepOutcome};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::HashSet, ops::Range};

mod sequence;

const INVALID: &str = "I couldn't verify the values, order and formatting against the documents.";

pub(crate) async fn assemble(
    ctx: &AgentCtx,
    utterance: u64,
    request: &str,
    docs: &[Source],
    bodies: &[String],
) -> Result<String, StepOutcome> {
    if ctx.cancel.is_cancelled() {
        return Err(StepOutcome::Cancelled);
    }
    let fail = || StepOutcome::Failed(INVALID.into());
    let secrets = ctx.typed_secrets();
    let catalog = Catalog::new(request, docs, bodies, &secrets).ok_or_else(fail)?;
    let read = |phase, prompt| {
        destination::decide::<Plan>(
            ctx,
            utterance,
            phase,
            prompt,
            catalog.input.clone(),
            schema(),
            None,
        )
    };
    let (mut plan, mut audit) = tokio::try_join!(
        biased;
        read("assembly", include_str!("../prompts/assembly.md")),
        read("assembly.audit", include_str!("../prompts/assembly-audit.md"))
    )?;
    if ctx.cancel.is_cancelled() {
        return Err(StepOutcome::Cancelled);
    }
    plan.canonicalize();
    audit.canonicalize();
    if ctx.typed_secrets() != secrets {
        return Err(fail());
    }
    if plan != audit {
        // The third reader sees only original evidence, never either proposed
        // answer. Comparing identities, signs, order and spelling is stricter
        // than voting on the rendered value. Unsupported is an explicit veto.
        if plan.mode == Mode::Unsupported || audit.mode == Mode::Unsupported {
            return Err(fail());
        }
        let mut check = read(
            "assembly.check",
            concat!("Independently reconstruct the final state. Identify the relevant version, discarded or superseded entries, and the active order before choosing any quantities. Verify all original source references. Do not infer missing information.\n",
            include_str!("../prompts/assembly.md")),
        ).await?;
        check.canonicalize();
        if ctx.cancel.is_cancelled() {
            return Err(StepOutcome::Cancelled);
        }
        if ctx.typed_secrets() != secrets || (check != plan && check != audit) {
            return Err(fail());
        }
        plan = check;
    }
    if plan.items.is_empty() && plan.initial.is_empty() {
        match plan.mode {
            Mode::Exact => return selection::select(ctx, utterance, request, docs, bodies).await,
            Mode::Calculate => {
                return super::reasoning::for_document(ctx, utterance, request, docs, bodies).await;
            }
            Mode::Sequence => return sequence::assemble(ctx, utterance, &catalog, &secrets).await,
            Mode::Cover => {
                return super::coverage::solve(
                    ctx,
                    utterance,
                    &catalog.input,
                    request,
                    bodies,
                    &secrets,
                )
                .await;
            }
            _ => {}
        }
    }
    catalog
        .render(&plan)
        .filter(|s| !sensitive(s, &secrets))
        .ok_or_else(fail)
}

fn sensitive(text: &str, secrets: &[String]) -> bool {
    super::confidential(text) || secrets.iter().any(|s| !s.is_empty() && text.contains(s))
}

#[derive(Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Plan {
    mode: Mode,
    format: Format,
    initial: Vec<i64>,
    column: usize,
    separator: Separator,
    items: Vec<Item>,
}

impl Plan {
    fn canonicalize(&mut self) {
        // Addition is commutative. Record order, provenance and signs aren't.
        self.initial.sort_unstable();
        for item in &mut self.items {
            item.terms.sort_unstable();
        }
    }
}

#[derive(Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Item {
    terms: Vec<i64>,
    fields: Vec<Field>,
}

#[derive(Deserialize, PartialEq, Clone, Debug)]
#[serde(deny_unknown_fields)]
struct Field {
    row: usize,
    text: String,
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Mode {
    Before,
    After,
    Item,
    Exact,
    Cover,
    Sequence,
    Calculate,
    Unsupported,
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Separator {
    Space,
    Tab,
    Comma,
    Pipe,
}

#[derive(Deserialize, PartialEq, Clone, Copy)]
#[serde(rename_all = "lowercase")]
enum Format {
    Number,
    Seconds,
    Minutes,
    #[serde(rename = "mm:ss")]
    MinutesSeconds,
    #[serde(rename = "hh:mm")]
    HoursMinutes,
    #[serde(rename = "hh:mm:ss")]
    HoursMinutesSeconds,
}

fn schema() -> Value {
    let fields = json!({"type":"array","items":{"type":"object","properties":{
        "row":{"type":"integer"},"text":{"type":"string"}
    },"required":["row","text"],"additionalProperties":false}});
    json!({"type":"object","properties":{
        "mode":{"type":"string",
            "description":"Positions on one timeline or ledger accumulate. Choose before for each start or opening value, after for each end or closing value. Use item only for standalone changes or durations.",
            "enum":["before","after","item","exact","cover","sequence","calculate","unsupported"]},
        "format":{"type":"string","enum":["number","seconds","minutes","mm:ss","hh:mm","hh:mm:ss"]},
        "initial":{"type":"array","items":{"type":"integer"},
            "description":"Opening balance only. Use [] for zero. This is separate from the first item's contribution."},
        "column":{"type":"integer"},
        "separator":{"type":"string","enum":["space","tab","comma","pipe"]},
        "items":{"type":"array","items":{"type":"object","properties":{
            "terms":{"type":"array","items":{"type":"integer"},
                "description":"Nonempty signed quantity IDs belonging to THIS record, including its own changes. Always include the first and last records' contributions. The renderer accumulates them."},
            "fields":fields
        },"required":["terms","fields"],"additionalProperties":false}}
    },"required":["mode","format","initial","column","separator","items"],"additionalProperties":false})
}

// Decimal values use hundredths throughout. Convert durations to seconds at
// the source, before either reader chooses an output representation.
#[derive(PartialEq, Clone, Copy)]
enum Unit {
    Scalar,
    Seconds,
    Unresolved,
}

struct Quantity {
    value: i128,
    unit: Unit,
}

fn seconds_per_unit(unit: &str) -> Option<i128> {
    match unit
        .trim_end_matches(['.', ',', ';', '!', '?'])
        .to_ascii_lowercase()
        .as_str()
    {
        "s" | "sec" | "secs" | "second" | "seconds" => Some(1),
        "min" | "mins" | "minute" | "minutes" => Some(60),
        "h" | "hr" | "hrs" | "hour" | "hours" => Some(3600),
        _ => None,
    }
}

#[derive(PartialEq, Clone, Copy)]
enum Pair {
    Unspecified,
    MinutesSeconds,
    HoursMinutes,
    Ambiguous,
}

impl Pair {
    /// Look for complete format declarations. A three-part pattern must
    /// never supply a two-part convention through a substring match.
    fn convention(text: &str) -> Self {
        let unit = |word: &str| match word {
            "hh" => Some(3600),
            "m" | "mm" => Some(60),
            "ss" => Some(1),
            _ => seconds_per_unit(word),
        };
        let lower = text.to_ascii_lowercase();
        let mut convention = Self::Unspecified;
        let mut triple = false;
        let mut words = lower
            .split(|c: char| !c.is_alphanumeric() && c != ':')
            .filter(|s| !s.is_empty())
            .peekable();
        while let Some(word) = words.next() {
            let pair = if let Some((left, right)) = word.trim_matches(':').split_once(':') {
                if let Some((middle, last)) = right.split_once(':') {
                    triple |=
                        (unit(left), unit(middle), unit(last)) == (Some(3600), Some(60), Some(1));
                    continue;
                }
                (unit(left), unit(right))
            } else if matches!(word, "hour" | "hours" | "minute" | "minutes")
                && words.peek() == Some(&"and")
            {
                words.next();
                (unit(word), words.next().and_then(unit))
            } else {
                continue;
            };
            let found = match pair {
                (Some(60), Some(1)) => Self::MinutesSeconds,
                (Some(3600), Some(60)) => Self::HoursMinutes,
                _ => continue,
            };
            if convention != Self::Unspecified && convention != found {
                return Self::Ambiguous;
            }
            convention = found;
        }
        if triple && convention == Self::Unspecified {
            Self::Ambiguous
        } else {
            convention
        }
    }
}

fn quantity(raw: &str, next: Option<&str>, pair: Pair) -> Option<Quantity> {
    let text = raw.trim_end_matches(['.', ',', ';', '!', '?']);
    let sign = if text.starts_with(['-', '−']) {
        -1
    } else {
        1
    };
    let text = text.strip_prefix(['-', '−', '+']).unwrap_or(text);
    if !text.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    if text.contains(':') {
        let mut parts = text.split(':');
        let first = parts.next()?;
        if !first.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        let mut value = first.parse::<u64>().ok()? as i128;
        let mut count = 1;
        for part in parts {
            if count >= 3 || part.len() != 2 || !part.bytes().all(|c| c.is_ascii_digit()) {
                return None;
            }
            let sub = part.parse::<u8>().ok()?;
            if sub >= 60 {
                return None;
            }
            value = value * 60 + i128::from(sub);
            count += 1;
        }
        let unit = match (count, pair) {
            (3, _) | (2, Pair::MinutesSeconds) => Unit::Seconds,
            (2, Pair::HoursMinutes) => {
                value = value.checked_mul(60)?;
                Unit::Seconds
            }
            _ => Unit::Unresolved,
        };
        return Some(Quantity {
            value: sign * value * 100,
            unit,
        });
    }
    let (number, factor) = if let Some(at) = text.find(char::is_alphabetic) {
        (&text[..at], Some(seconds_per_unit(&text[at..])?))
    } else {
        (text, next.and_then(seconds_per_unit))
    };
    let (_, value) = super::decimal(number)?;
    Some(Quantity {
        value: sign * i128::from(value) * factor.unwrap_or(1),
        unit: if factor.is_some() {
            Unit::Seconds
        } else {
            Unit::Scalar
        },
    })
}

impl Format {
    fn value(self, quantity: &Quantity) -> Option<i128> {
        match (self, quantity.unit) {
            (Self::Number, Unit::Scalar) => Some(quantity.value),
            (Self::Number, _) | (_, Unit::Scalar | Unit::Unresolved) => None,
            (_, Unit::Seconds) => Some(quantity.value),
        }
    }

    fn display(self, value: i128) -> Option<String> {
        let decimal = |value: i128| {
            let sign = if value < 0 { "-" } else { "" };
            let n = value.unsigned_abs();
            let text = format!("{sign}{}.{:02}", n / 100, n % 100);
            text.trim_end_matches('0').trim_end_matches('.').to_owned()
        };
        if self == Self::Number {
            return Some(decimal(value));
        }
        if value < 0 {
            return None;
        }
        let s = value / 100;
        Some(match self {
            Self::Seconds => decimal(value),
            Self::Minutes if value % 60 == 0 => decimal(value / 60),
            Self::MinutesSeconds if value % 100 == 0 => format!("{:02}:{:02}", s / 60, s % 60),
            Self::HoursMinutes if value % 6000 == 0 => {
                format!("{:02}:{:02}", s / 3600, s / 60 % 60)
            }
            Self::HoursMinutesSeconds if value % 100 == 0 => {
                format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
            }
            _ => return None,
        })
    }
}

struct Catalog<'a> {
    rows: Vec<&'a str>,
    quantities: Vec<Quantity>,
    input: String,
}

impl<'a> Catalog<'a> {
    fn new(
        request: &str,
        docs: &[Source],
        bodies: &'a [String],
        secrets: &[String],
    ) -> Option<Self> {
        let valid = |s: &str| {
            !s.trim().is_empty()
                && !sensitive(s, secrets)
                && !s
                    .chars()
                    .any(|c| c.is_control() && !matches!(c, '\n' | '\t' | '\r'))
        };
        if docs.is_empty() || docs.len() != bodies.len() || !valid(request) {
            return None;
        }
        let mut quantities = Vec::new();
        let request_pair = Pair::convention(request);
        let mut index = |line: &str, pair: Pair| {
            let mut tokens = line.split_whitespace().peekable();
            let mut ids = Vec::new();
            while let Some(token) = tokens.next() {
                if let Some(q) = quantity(token, tokens.peek().copied(), pair) {
                    let mut entry = json!({"id":quantities.len()+1,"token":token});
                    if token.matches(':').count() == 1 {
                        entry["input_format"] = json!(match pair {
                            Pair::MinutesSeconds => "mm:ss",
                            Pair::HoursMinutes => "hh:mm",
                            _ => "unresolved",
                        });
                    }
                    quantities.push(q);
                    ids.push(entry);
                }
            }
            ids
        };
        let mut rows = Vec::new();
        let mut documents = Vec::new();
        for (doc, body) in docs.iter().zip(bodies) {
            let source = doc.full_name();
            if !valid(&source) || !valid(body) {
                return None;
            }
            // Never borrow a sibling document's convention. Only a single
            // unambiguous user convention can fill an absent declaration.
            let pair = match Pair::convention(body) {
                Pair::Unspecified => request_pair,
                declared => declared,
            };
            let mut content = Vec::new();
            for text in body.lines().filter(|s| !s.trim().is_empty()) {
                if text.contains('\r') {
                    return None;
                }
                rows.push(text);
                content.push(json!({"row":rows.len(),"text":text,"quantities":index(text,pair)}));
            }
            documents.push(json!({"source":source,"rows":content}));
        }
        let input =
            json!({"question":request,"question_quantities":index(request,request_pair),"documents":documents})
                .to_string();
        Some(Self {
            rows,
            quantities,
            input,
        })
    }

    fn sum(&self, ids: &[i64], format: Format) -> Option<i128> {
        let mut seen = HashSet::new();
        ids.iter().try_fold(0_i128, |total, id| {
            let id_abs = usize::try_from(id.unsigned_abs()).ok()?;
            if !seen.insert(id_abs) {
                return None;
            }
            let quantity = self.quantities.get(id_abs.checked_sub(1)?)?;
            let value = format.value(quantity)?;
            total.checked_add(value.checked_mul(i128::from(id.signum()))?)
        })
    }

    fn span(&self, field: &Field) -> Option<Range<usize>> {
        let row = self.rows.get(field.row.checked_sub(1)?)?;
        if field.text.trim().is_empty() || field.text.trim() != field.text {
            return None;
        }
        let mut spans = row.match_indices(&field.text).filter_map(|(i, text)| {
            let end = i + text.len();
            (selection::boundary(&row[..i], &row[i..])
                && selection::boundary(&row[..end], &row[end..]))
            .then_some(i..end)
        });
        let span = spans.next()?;
        spans.next().is_none().then_some(span)
    }

    fn render(&self, plan: &Plan) -> Option<String> {
        if matches!(
            plan.mode,
            Mode::Exact | Mode::Cover | Mode::Sequence | Mode::Calculate | Mode::Unsupported
        ) || (plan.mode == Mode::Item && !plan.initial.is_empty())
        {
            return None;
        }
        let sep = match plan.separator {
            Separator::Space => " ",
            Separator::Tab => "\t",
            Separator::Comma => ", ",
            Separator::Pipe => " | ",
        };
        let mut total = self.sum(&plan.initial, plan.format)?;
        let mut lines = Vec::new();
        let mut seen = HashSet::new();
        let width = plan.items.first()?.fields.len();
        for item in &plan.items {
            if item.terms.is_empty() || item.fields.len() != width || plan.column > width {
                return None;
            }
            let delta = self.sum(&item.terms, plan.format)?;
            if plan.format != Format::Number && (delta < 0 || total < 0) {
                return None;
            }
            let before = total;
            let value = match plan.mode {
                Mode::Item => delta,
                Mode::Before | Mode::After => {
                    total = total.checked_add(delta)?;
                    if plan.mode == Mode::Before {
                        before
                    } else {
                        total
                    }
                }
                _ => return None,
            };
            let number = plan.format.display(value)?;
            let mut fields = Vec::new();
            let mut spans = Vec::new();
            for field in &item.fields {
                let span = self.span(field)?;
                if spans.iter().any(|(row, other): &(usize, Range<usize>)| {
                    *row == field.row && span.start < other.end && other.start < span.end
                }) {
                    return None;
                }
                fields.push(&self.rows[field.row - 1][span.clone()]);
                spans.push((field.row, span));
            }
            if !seen.insert((&item.terms, spans)) {
                return None;
            }
            fields.insert(plan.column, &number);
            lines.push(fields.join(sep));
        }
        Some(lines.join("\n"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use wingsuit_decide::{FakeDecider, Router};
    use wingsuit_hands::fake::FakeDriver;
    use wingsuit_llm::{
        LlmResponse, Part, StopReason,
        fake::FakeLlm,
        router::{LlmConfig, LlmRouter},
    };
    use wingsuit_trace::{MemorySink, Tracer};

    fn script(replies: Vec<Value>) -> (AgentCtx, Arc<FakeLlm>) {
        let model = Arc::new(FakeLlm::new(
            replies
                .into_iter()
                .map(|reply| {
                    Ok(LlmResponse {
                        text: reply.to_string(),
                        stop: StopReason::EndTurn,
                        input_tokens: 20,
                        output_tokens: 40,
                        answered_by: None,
                    })
                })
                .collect(),
        ));
        let decider = Arc::new(FakeDecider::new(|_| panic!("unexpected UI decision")));
        let tracer = Tracer::new("assembly", Arc::new(MemorySink::new()));
        let (mut ctx, _) = AgentCtx::new(
            "A",
            Arc::new(FakeDriver::default()),
            Arc::new(Router::new(decider.clone(), decider, tracer.clone())),
            Arc::new(crate::ui::NullUi),
            tracer,
            Arc::new(Default::default()),
        );
        ctx.llm = Some(Arc::new(LlmRouter::new(
            LlmConfig::default(),
            None,
            model.clone(),
            false,
        )));
        (ctx, model)
    }

    fn source(id: &str) -> Source {
        Source {
            name: id.into(),
            extension: None,
        }
    }

    const REQUEST: &str = "For the relay, use the latest rotation and give each swimmer's entry time from 00:00 followed by a space and their full name, one per line. Use mm:ss.";
    const EXPECTED: &str = "00:00 Ana María\n01:12 Ray Ng\n02:23 Léa Fern";

    fn relay() -> ([Source; 3], [String; 3]) {
        (["D1","D2","D3"].map(source),[
            "Relay legs in order (mm:ss)\nJ 01:18\nK 01:05\nL 01:01\nM 01:09".into(),
            "L = Léa Fern\nK = Ray Ng\nM = Una Lee\nJ = Ana María".into(),
            "Latest rotation\nM withdrew. J is 6 seconds faster. Allow an additional 6 seconds on K's leg.".into(),
        ])
    }

    fn plan() -> Value {
        json!({"mode":"before","format":"mm:ss","column":0,"separator":"space","initial":[],
        "items":[
            {"terms":[1,-5],"fields":[{"row":9,"text":"Ana María"}]},
            {"terms":[2,6],"fields":[{"row":7,"text":"Ray Ng"}]},
            {"terms":[3],"fields":[{"row":6,"text":"Léa Fern"}]}
        ]})
    }

    #[tokio::test]
    async fn readers_receive_the_same_evidence_and_agree_on_each_field_and_operand() {
        let (docs, bodies) = relay();
        let mut audit = plan();
        audit["items"][0]["terms"] = json!([-5, 1]);
        let (ctx, model) = script(vec![plan(), audit]);
        assert_eq!(
            assemble(&ctx, 1, REQUEST, &docs, &bodies).await.unwrap(),
            EXPECTED
        );
        let requests = model.requests();
        assert_eq!(requests.len(), 2);
        assert_ne!(requests[0].1.system, requests[1].1.system);
        let input = |index: usize| {
            let [Part::Text(input)] = requests[index].1.messages[0].parts.as_slice() else {
                panic!("text only")
            };
            serde_json::from_str::<Value>(input).unwrap()
        };
        assert_eq!(input(0), input(1));
        assert_eq!(input(0)["question"], REQUEST);
        assert_eq!(
            input(0)["documents"][2]["rows"][1]["quantities"][1]["id"],
            6
        );
        for bad in [
            "sign",
            "source",
            "order",
            "spelling",
            "separator",
            "position",
            "missing",
        ] {
            let mut audit = plan();
            match bad {
                "sign" => audit["items"][1]["terms"] = json!([2, -6]),
                "source" => audit["items"][0]["terms"] = json!([1, -6]), // same magnitude, wrong source
                "order" => audit["items"].as_array_mut().unwrap().reverse(),
                "spelling" => audit["items"][0]["fields"][0]["text"] = json!("Ana"),
                "separator" => audit["separator"] = json!("tab"),
                "position" => audit["mode"] = json!("after"),
                "missing" => {
                    audit["items"].as_array_mut().unwrap().pop();
                }
                _ => unreachable!(),
            }
            let (ctx, _) = script(vec![plan(), audit]);
            assert!(
                assemble(&ctx, 1, REQUEST, &docs, &bodies).await.is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn no_unsupported_fragments_or_unbacked_values_even_with_agreement() {
        let (docs, bodies) = relay();
        let catalog = Catalog::new(REQUEST, &docs, &bodies, &[]).unwrap();
        let valid = |raw: Value| {
            serde_json::from_value::<Plan>(raw)
                .ok()
                .and_then(|p| catalog.render(&p))
        };
        assert_eq!(valid(plan()).as_deref(), Some(EXPECTED));
        for terms in [
            json!([]),
            json!([0]),
            json!([88]),
            json!([-1]),
            json!([1, -1]),
            json!([1, 1]),
            json!([i64::MIN]),
            json!([1.01]),
        ] {
            let mut invalid = plan();
            invalid["items"][0]["terms"] = terms;
            assert!(valid(invalid).is_none());
        }
        for field in [
            json!({"row":0,"text":"Ana María"}),
            json!({"row":8,"text":"Ana María"}),
            json!({"row":9,"text":"Ana Mar"}),
            json!({"row":9,"text":"Ana Maria"}),
            json!({"row":9,"text":"Ana María\nMore"}),
            json!({"row":9,"text":"Ana María","command":"go"}),
        ] {
            let mut invalid = plan();
            invalid["items"][0]["fields"][0] = field;
            assert!(valid(invalid).is_none());
        }
        let mut duplicate = plan();
        duplicate["items"][2] = plan()["items"][0].clone();
        assert!(valid(duplicate).is_none());
        let mut overlap = plan();
        overlap["items"][0]["fields"]
            .as_array_mut()
            .unwrap()
            .push(json!({"row":9,"text":"Ana"}));
        assert!(valid(overlap).is_none());
    }

    #[test]
    fn signed_decimal_balances_and_unit_conversion_are_exact() {
        let docs = [source("records")];
        let rows =
            ["Café 1,234.52\nŠuma -3.27\nX 1h 2.5 minutes 45s 32:00 (mm:ss) 03:08:09".into()];
        let catalog = Catalog::new("begin at 8.75", &docs, &rows, &[]).unwrap();
        let mut raw = json!({"mode":"after","format":"number","initial":[8],"separator":"tab","column":1,
            "items":[{"terms":[1],"fields":[{"row":1,"text":"Café"}]},
                     {"terms":[2],"fields":[{"row":2,"text":"Šuma"}]}]});
        let render = |v: &Value| catalog.render(&serde_json::from_value(v.clone()).unwrap());
        assert_eq!(render(&raw).as_deref(), Some("Café\t1243.27\nŠuma\t1240"));
        raw["mode"] = json!("item");
        assert!(render(&raw).is_none());
        raw["initial"] = json!([]);
        assert_eq!(render(&raw).as_deref(), Some("Café\t1234.52\nŠuma\t-3.27"));
        raw["format"] = json!("hh:mm:ss");
        raw["items"] = json!([{"terms":[3,4,-5,6,7],"fields":[]}]);
        raw["column"] = json!(0);
        assert_eq!(render(&raw).as_deref(), Some("04:41:54"));
        raw["format"] = json!("mm:ss");
        assert_eq!(render(&raw).as_deref(), Some("281:54"));
        raw["format"] = json!("hh:mm");
        assert!(render(&raw).is_none());
        raw["items"][0]["terms"] = json!([6, 3]);
        assert_eq!(render(&raw).as_deref(), Some("01:32"));
        raw["items"][0]["terms"] = json!([1, 3]);
        assert!(render(&raw).is_none());
        for invalid in [
            "1:60",
            "3:00:65",
            "4:5",
            "1:00:00:00",
            "5a",
            "-2.3.0",
            "22%",
            "1e2",
            "2/3",
            "03:45x",
            "18−22",
            "7,16",
            "--12",
        ] {
            assert!(
                quantity(invalid, None, Pair::MinutesSeconds).is_none(),
                "{invalid}"
            );
        }
    }

    #[test]
    fn input_units_stay_bound_to_each_source_when_the_display_changes() {
        let docs = [source("long"), source("short")];
        let bodies = [
            "Duration (HH:MM)\nIntro 01:30".into(),
            "Lengths in minutes:seconds\nRun 01:30\nRest 12:00".into(),
        ];
        let catalog = Catalog::new("List the durations in seconds", &docs, &bodies, &[]).unwrap();
        let input: Value = serde_json::from_str(&catalog.input).unwrap();
        assert_eq!(
            input["documents"][0]["rows"][1]["quantities"][0]["input_format"],
            "hh:mm"
        );
        assert_eq!(
            input["documents"][1]["rows"][1]["quantities"][0]["input_format"],
            "mm:ss"
        );
        let render = |format: &str, terms: Vec<i64>| {
            let raw = json!({"mode":"item","format":format,"initial":[],"separator":"space","column":0,
                "items":[{"terms":terms,"fields":[]}]});
            catalog.render(&serde_json::from_value(raw).unwrap())
        };
        assert_eq!(render("seconds", vec![1]).as_deref(), Some("5400"));
        assert_eq!(render("hh:mm:ss", vec![1]).as_deref(), Some("01:30:00"));
        assert_eq!(render("mm:ss", vec![1]).as_deref(), Some("90:00"));
        assert_eq!(render("seconds", vec![2]).as_deref(), Some("90"));
        assert_eq!(render("hh:mm:ss", vec![2]).as_deref(), Some("00:01:30"));
        assert_eq!(render("hh:mm", vec![3]).as_deref(), Some("00:12"));
        assert!(render("hh:mm", vec![2]).is_none()); // would silently discard seconds
        assert_eq!(render("hh:mm:ss", vec![1, -2]).as_deref(), Some("01:28:30"));
    }

    #[test]
    fn missing_or_conflicting_conventions_cannot_be_resolved_by_the_output_format() {
        let docs = [source("A"), source("B")];
        for (request, heading, expected) in [
            ("Give the time in seconds", "Duration", None),
            ("Give the time in hh:mm:ss", "Duration", None),
            ("Give the time in mm:ss", "Duration (hh:mm:ss)", None),
            ("Give the time in mm:ss", "Duration (mm:ss or hh:mm)", None),
            (
                "Give the time in mm:ss",
                "Duration (hours and minutes)",
                Some(5400),
            ),
            ("Give the time in hh:mm", "Duration (min:sec)", Some(90)),
            ("Give the time in mm:ss", "Duration", Some(90)),
        ] {
            let bodies = [
                "Time (hh:mm)\nOther 02:25".into(),
                format!("{heading}\nRun 01:30"),
            ];
            let catalog = Catalog::new(request, &docs, &bodies, &[]).unwrap();
            for output in [
                Format::Seconds,
                Format::MinutesSeconds,
                Format::HoursMinutes,
                Format::HoursMinutesSeconds,
            ] {
                assert_eq!(
                    catalog.sum(&[2], output),
                    expected.map(|n| n * 100),
                    "{request} / {heading}"
                );
            }
        }
    }

    #[tokio::test]
    async fn only_an_independent_exact_decision_defers_to_verified_selection() {
        let docs = [source("D1")];
        let bodies = ["AX-076  unopened".into()];
        let exact = json!({"mode":"exact","format":"number","column":0,"separator":"space","initial":[],"items":[]});
        let part =
            json!({"parts":[{"row":1,"text":"AX-076","before":"line"}],"unique":false,"omit":[]});
        let (ctx, model) = script(vec![exact.clone(), exact, part.clone(), part]);
        assert_eq!(
            assemble(&ctx, 3, "Give only the code", &docs, &bodies)
                .await
                .unwrap(),
            "AX-076"
        );
        assert_eq!(model.requests().len(), 4);
    }

    #[tokio::test]
    async fn independent_reread_must_match_an_entire_plan_not_just_the_rendered_total() {
        let (docs, bodies) = relay();
        let mut swapped = plan();
        swapped["items"].as_array_mut().unwrap().swap(0, 1);
        let mut equal_value = plan();
        equal_value["items"][0]["terms"] = json!([1, -6]);
        let (ctx, model) = script(vec![swapped.clone(), plan(), plan()]);
        assert_eq!(
            assemble(&ctx, 2, REQUEST, &docs, &bodies).await.unwrap(),
            EXPECTED
        );
        let requests = model.requests();
        assert_eq!(requests.len(), 3);
        assert_eq!(requests[0].1.messages, requests[2].1.messages);
        let (ctx, _) = script(vec![swapped, plan(), equal_value]);
        assert!(assemble(&ctx, 2, REQUEST, &docs, &bodies).await.is_err());
        let mut refusal = plan();
        refusal["mode"] = json!("unsupported");
        let (ctx, model) = script(vec![refusal, plan(), plan()]);
        assert!(assemble(&ctx, 2, REQUEST, &docs, &bodies).await.is_err());
        assert_eq!(model.requests().len(), 2);
    }

    #[tokio::test]
    async fn incomplete_reader_gets_one_fresh_attempt_but_no_access_to_a_siblings_plan() {
        let (docs, bodies) = relay();
        let (ctx, model) = script(vec![plan(), json!({"partial":1}), plan()]);
        assert_eq!(
            assemble(&ctx, 2, REQUEST, &docs, &bodies).await.unwrap(),
            EXPECTED
        );
        let requests = model.requests();
        assert_eq!(requests.len(), 3);
        assert!(requests[2].1.system.starts_with(&requests[1].1.system));
        assert!(requests.iter().all(|(_, req)| req.max_tokens == 4096));
        assert_eq!(requests[2].1.messages, requests[1].1.messages);
        let (ctx, model) = script(vec![plan(), json!({}), json!({}), plan()]);
        assert!(assemble(&ctx, 2, REQUEST, &docs, &bodies).await.is_err());
        assert_eq!(model.requests().len(), 3);
    }

    #[tokio::test]
    async fn invalid_evidence_is_never_sent_to_the_planner() {
        let (docs, bodies) = relay();
        let (ctx, model) = script(vec![]);
        ctx.typed_secret("Ana María");
        assert!(assemble(&ctx, 2, REQUEST, &docs, &bodies).await.is_err());
        assert!(
            assemble(&ctx, 2, REQUEST, &docs, &bodies[..1])
                .await
                .is_err()
        );
        assert!(
            assemble(&ctx, 2, REQUEST, &docs[..1], &["password: red".into()])
                .await
                .is_err()
        );
        ctx.cancel.cancel();
        assert!(matches!(
            assemble(&ctx, 2, REQUEST, &docs, &bodies).await,
            Err(StepOutcome::Cancelled)
        ));
        assert!(model.requests().is_empty());
    }

    #[tokio::test]
    #[ignore = "paid Anthropic requests using synthetic ledger entries only"]
    async fn cloud_checks_corrected_inventory_through_dispatch_and_review() {
        use wingsuit_llm::{anthropic::AnthropicClient, credentials};
        let token = tokio::task::spawn_blocking(credentials::resolve)
            .await
            .unwrap()
            .expect("Anthropic credential");
        let client = Arc::new(AnthropicClient::new(
            url::Url::parse("https://api.anthropic.com").unwrap(),
            token,
            false,
        ));
        let (mut ctx, fake) = script(vec![]);
        ctx.llm = Some(Arc::new(LlmRouter::new(
            LlmConfig::default(),
            Some(client),
            fake,
            true,
        )));
        let docs = ["movements", "corrections"].map(source);
        let bodies = [
            "Stock at opening: 84\nTransactions in time order\nNorth received 16\nLake shipped 15\nWest received 27\nPier shipped 40".into(),
            "West was cancelled. The shipment at Lake was 17 instead. Pier was shipped before Lake and after North.".into(),
        ];
        let request = "Update my inventory log using the corrections. Give me each location and the stock remaining immediately after its transaction, separated by a space. One line per actual transaction in order.";
        let result = assemble(&ctx, 1, request, &docs, &bodies).await.unwrap();
        assert_eq!(result, "North 100\nPier 60\nLake 43");
    }

    #[tokio::test]
    #[ignore = "explicit opt-in only, two Anthropic calls with synthetic relay data"]
    async fn synthetic_relay_uses_independent_reference_plans() {
        use wingsuit_llm::{
            Effort, LlmClient, LlmMessage, LlmRequest, Role, anthropic::AnthropicClient,
            credentials, router::DEFAULT_CLOUD_MODEL,
        };
        let credential = tokio::task::spawn_blocking(credentials::resolve)
            .await
            .unwrap()
            .expect("Anthropic credential");
        let client = AnthropicClient::new(
            url::Url::parse("https://api.anthropic.com").unwrap(),
            credential,
            false,
        );
        let (docs, bodies) = relay();
        let catalog = Catalog::new(REQUEST, &docs, &bodies, &[]).unwrap();
        let read = |prompt: &'static str| async {
            let req = LlmRequest {
                system: prompt.into(),
                messages: vec![LlmMessage {
                    role: Role::User,
                    parts: vec![Part::Text(catalog.input.clone())],
                }],
                max_tokens: 4096,
                effort: Some(Effort::Low),
                json_schema: Some(schema()),
            };
            let result = client.complete(DEFAULT_CLOUD_MODEL, &req).await.unwrap();
            assert_eq!(result.stop, StopReason::EndTurn);
            eprintln!("Synthetic plan: {}", result.text);
            let mut plan: Plan = serde_json::from_str(&result.text).unwrap();
            plan.canonicalize();
            plan
        };
        let (plan, audit) = tokio::join!(
            read(include_str!("../prompts/assembly.md")),
            read(include_str!("../prompts/assembly-audit.md"))
        );
        assert!(plan == audit);
        assert_eq!(catalog.render(&plan).as_deref(), Some(EXPECTED));
    }
}
