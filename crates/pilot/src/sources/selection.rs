//! Select exact text from already leased, verified sources. This operation
//! cannot obtain a new source, choose a destination, or write a document.
use super::Source;
use crate::{agent::AgentCtx, drive::destination, step::StepOutcome};
use serde::Deserialize;
use serde_json::json;
use std::{collections::HashSet, ops::Range};

const INVALID: &str = "I couldn't verify the selection and its order against every document.";

pub(crate) async fn select(
    ctx: &AgentCtx,
    utterance: u64,
    question: &str,
    docs: &[Source],
    bodies: &[String],
) -> Result<String, StepOutcome> {
    if ctx.cancel.is_cancelled() {
        return Err(StepOutcome::Cancelled);
    }
    let fail = || StepOutcome::Failed(INVALID.into());
    let secrets = ctx.typed_secrets();
    let records = Records::new(question, docs, bodies, &secrets).ok_or_else(fail)?;
    // The second pass never sees the first pass's output. A correction also
    // starts from the original evidence, with no model-authored instructions.
    let (selection, audit) = tokio::try_join!(
        biased;
        records.read(ctx,utterance,"selection",include_str!("../prompts/selection.md")),
        records.read(ctx,utterance,"selection.audit",include_str!("../prompts/selection-audit.md"))
    )?;
    let verified = if selection == audit {
        selection.ok_or_else(fail)?
    } else {
        if ctx.typed_secrets() != secrets {
            return Err(fail());
        }
        records
            .read(
                ctx,
                utterance,
                "selection.check",
                include_str!("../prompts/selection-check.md"),
            )
            .await?
            .filter(|review| selection.as_ref() == Some(review) || audit.as_ref() == Some(review))
            .ok_or_else(fail)?
    };
    if ctx.cancel.is_cancelled() {
        return Err(StepOutcome::Cancelled);
    }
    if ctx.typed_secrets() != secrets || sensitive(&verified.output, &secrets) {
        return Err(fail());
    }
    Ok(verified.output)
}

fn sensitive(s: &str, secrets: &[String]) -> bool {
    super::confidential(s)
        || secrets
            .iter()
            .any(|secret| !secret.is_empty() && s.contains(secret))
}

struct Records<'a> {
    rows: Vec<Row<'a>>,
    input: String,
}

struct Row<'a> {
    document: usize,
    text: &'a str,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    unique: bool,
    parts: Vec<Excerpt>,
    omit: Vec<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Excerpt {
    row: usize,
    text: String,
    before: Separator,
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Separator {
    Line,
    Space,
    Tab,
}

#[derive(PartialEq)]
struct Verified {
    output: String,
    origins: Vec<(usize, Range<usize>)>,
}

/// Reject fragments of a word or joined identifier, even if both readers
/// selected the same incomplete substring.
pub(super) fn boundary(left: &str, right: &str) -> bool {
    let mut before = left.chars().rev();
    let mut after = right.chars();
    let (Some(a), Some(b)) = (before.next(), after.next()) else {
        return true;
    };
    // Distinguish trailing punctuation from an attached sign, scale or
    // fraction at this exact location, including a quoted number in a row
    // containing a second, different amount.
    let outside = |c| super::figure_separator(c) && c != '+';
    if !outside(a) && !outside(b) {
        let punctuation = ['.', ',', ':', '/'];
        let lhs = left
            .rsplit(outside)
            .next()
            .unwrap_or_default()
            .trim_matches(punctuation);
        let rhs = right
            .split(outside)
            .next()
            .unwrap_or_default()
            .trim_matches(punctuation);
        if !lhs.is_empty()
            && !rhs.is_empty()
            && (lhs.contains(char::is_numeric) || rhs.contains(char::is_numeric))
        {
            return false;
        }
    }
    let link = |c| matches!(c, '-' | '_' | '.' | '/' | '’' | '\'');
    !(a.is_alphanumeric() && b.is_alphanumeric()
        || a.is_alphanumeric() && link(b) && after.next().is_some_and(char::is_alphanumeric)
        || b.is_alphanumeric() && link(a) && before.next().is_some_and(char::is_alphanumeric))
}

impl<'a> Records<'a> {
    fn new(
        question: &str,
        docs: &[Source],
        bodies: &'a [String],
        secrets: &[String],
    ) -> Option<Self> {
        if question.trim().is_empty()
            || sensitive(question, secrets)
            || docs.is_empty()
            || docs.len() != bodies.len()
        {
            return None;
        }
        let mut documents = Vec::new();
        let mut rows = Vec::new();
        for (doc, body) in docs.iter().zip(bodies) {
            let source = doc.full_name();
            if source.trim().is_empty() || sensitive(&source, secrets) || sensitive(body, secrets) {
                return None;
            }
            let mut content = Vec::new();
            for (line, text) in body.lines().enumerate() {
                if text.trim().is_empty() {
                    continue;
                }
                if text.chars().any(|c| c.is_control() && c != '\t') {
                    return None;
                }
                rows.push(Row {
                    document: documents.len(),
                    text,
                });
                content.push(json!({"row":rows.len(),"line":line+1,"text":text}));
            }
            if content.is_empty() {
                return None;
            }
            documents.push(json!({"source":source,"rows":content}));
        }
        Some(Self {
            rows,
            input: json!({"question":question,"documents":documents}).to_string(),
        })
    }

    async fn read(
        &self,
        ctx: &AgentCtx,
        utterance: u64,
        phase: &str,
        prompt: &str,
    ) -> Result<Option<Verified>, StepOutcome> {
        let schema = json!({"type":"object","properties":{
            "unique":{"type":"boolean"},
            "parts":{"type":"array","items":{"type":"object","properties":{
                "row":{"type":"integer"},"text":{"type":"string"},
                "before":{"type":"string","enum":["line","space","tab"]}
            },"required":["row","text","before"],"additionalProperties":false}},
            "omit":{"type":"array","items":{"type":"integer"}}
        },"required":["unique","parts","omit"],"additionalProperties":false});
        match destination::decide(
            ctx,
            utterance,
            phase,
            prompt,
            self.input.clone(),
            schema,
            None,
        )
        .await
        {
            Ok(plan) => Ok(self.render(plan)),
            Err(StepOutcome::Failed(why)) if why == crate::copy::DRIVE_CONFUSED => Ok(None),
            Err(other) => Err(other),
        }
    }

    fn render(&self, plan: Plan) -> Option<Verified> {
        let mut omitted = HashSet::new();
        for id in plan.omit {
            if !(1..=self.rows.len()).contains(&id) || !omitted.insert(id) {
                return None;
            }
        }
        let mut used = vec![Vec::<Range<usize>>::new(); self.rows.len()];
        let mut uses = vec![0usize; self.rows.len()];
        let mut repeated = HashSet::new();
        let mut lines = Vec::new();
        for part in plan.parts {
            let index = part.row.checked_sub(1)?;
            let source = self.rows.get(index)?.text;
            if omitted.contains(&part.row) || part.text.trim().is_empty() {
                return None;
            }
            let span = source
                .match_indices(&part.text)
                .filter_map(|(i, matched)| {
                    let end = i + matched.len();
                    (boundary(&source[..i], &source[i..])
                        && boundary(&source[..end], &source[end..])
                        && !used[index]
                            .iter()
                            .any(|r| *r != (i..end) && i < r.end && r.start < end))
                    .then_some(i..end)
                })
                .min_by_key(|range| used[index].contains(range))?;
            if used[index].contains(&span) {
                repeated.insert((part.row, span.clone()));
            }
            used[index].push(span.clone());
            if part.before == Separator::Line {
                lines.push((String::new(), Vec::new()));
            }
            let (line, cites) = lines.last_mut()?;
            if cites.contains(&(part.row, span.clone())) {
                return None;
            }
            if !cites.iter().any(|(row, _)| *row == part.row) {
                uses[index] += 1;
            }
            match part.before {
                Separator::Line => (),
                Separator::Space => line.push(' '),
                Separator::Tab => line.push('\t'),
            }
            // Model text is an address into a verified row, never output.
            line.push_str(&source[span.clone()]);
            cites.push((part.row, span));
        }
        if lines.is_empty()
            || used.iter().filter(|ranges| ranges.is_empty()).count() != omitted.len()
        {
            return None;
        }
        let mut seen = HashSet::new();
        let mut origins = Vec::new();
        let mut selected = Vec::new();
        for (line, citations) in lines {
            // A lookup can apply to several records. A repeated excerpt
            // cannot create a record by itself. Each line must also cite a
            // different, single-use row from another verified document.
            for citation in &citations {
                if repeated.contains(citation)
                    && !citations.iter().any(|(row, _)| {
                        uses[row - 1] == 1
                            && self.rows[row - 1].document != self.rows[citation.0 - 1].document
                    })
                {
                    return None;
                }
            }
            if !plan.unique || seen.insert(line.clone()) {
                selected.push(line);
                origins.extend(citations);
            }
        }
        Some(Verified {
            output: selected.join("\n"),
            origins,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    use std::sync::Arc;
    use wingsuit_decide::{FakeDecider, Router};
    use wingsuit_hands::fake::FakeDriver;
    use wingsuit_llm::{
        LlmClient, LlmResponse, StopReason,
        fake::FakeLlm,
        router::{LlmConfig, LlmRouter},
    };
    use wingsuit_trace::{MemorySink, Tracer};

    fn context(model: Arc<dyn LlmClient>, cloud: bool) -> AgentCtx {
        let fake = Arc::new(FakeDecider::new(|_| panic!("no UI decisions")));
        let tracer = Tracer::new("selection", Arc::new(MemorySink::new()));
        let (mut ctx, _) = AgentCtx::new(
            "A",
            Arc::new(FakeDriver::default()),
            Arc::new(Router::new(fake.clone(), fake, tracer.clone())),
            Arc::new(crate::ui::NullUi),
            tracer,
            Arc::new(Default::default()),
        );
        let local: Arc<dyn LlmClient> = if cloud {
            Arc::new(FakeLlm::new(vec![]))
        } else {
            model.clone()
        };
        ctx.llm = Some(Arc::new(LlmRouter::new(
            LlmConfig::default(),
            cloud.then_some(model),
            local,
            cloud,
        )));
        ctx
    }

    fn script(replies: Vec<Value>) -> (AgentCtx, Arc<FakeLlm>) {
        let model = Arc::new(FakeLlm::new(
            replies
                .into_iter()
                .map(|value| {
                    Ok(LlmResponse {
                        text: value.to_string(),
                        stop: StopReason::EndTurn,
                        input_tokens: 55,
                        output_tokens: 40,
                        answered_by: None,
                    })
                })
                .collect(),
        ));
        (context(model.clone(), false), model)
    }

    fn sources(names: &[&str]) -> Vec<Source> {
        names
            .iter()
            .map(|name| Source {
                name: (*name).into(),
                extension: Some("txt".into()),
            })
            .collect()
    }

    const ORDER: &str = "Using schedule.txt and comments.txt, list the requested comments word for word in the specified order. One comment per line, without labels.";
    fn comments() -> (Vec<Source>, Vec<String>) {
        (
            sources(&["schedule", "comments"]),
            vec![
                "Draft sequence was Q, P.\nApproved sequence is P, R.".into(),
                "Q  Wrong version.\nR  Stop… wait!\n\nP  C’était parfait, yes?".into(),
            ],
        )
    }

    fn answer() -> Value {
        json!({"unique":false,"parts":[
            {"row":5,"text":"C’était parfait, yes?", "before":"line"},
            {"row":4,"text":"Stop… wait!", "before":"line"}
        ],"omit":[1,2,3]})
    }

    #[tokio::test]
    async fn both_independent_passes_see_all_records_and_return_original_punctuation() {
        let (docs, bodies) = comments();
        let (ctx, model) = script(vec![answer(), answer()]);
        assert_eq!(
            select(&ctx, 7, ORDER, &docs, &bodies).await.unwrap(),
            "C’était parfait, yes?\nStop… wait!"
        );
        let calls = model.requests();
        assert_eq!(calls.len(), 2);
        assert_ne!(calls[0].1.system, calls[1].1.system);
        for (_, call) in calls {
            let [wingsuit_llm::Part::Text(input)] = call.messages[0].parts.as_slice() else {
                panic!("only a text inventory may be sent");
            };
            for line in bodies
                .iter()
                .flat_map(|s| s.lines())
                .filter(|s| !s.is_empty())
            {
                assert!(input.contains(line));
            }
            let payload: Value = serde_json::from_str(input).unwrap();
            assert_eq!(payload.as_object().unwrap().len(), 2);
            assert_eq!(payload["question"], ORDER);
            assert_eq!(payload["documents"].as_array().unwrap().len(), docs.len());
        }
    }

    #[tokio::test]
    async fn no_invented_or_crossed_text_even_on_unanimous_bad_choices() {
        let (docs, bodies) = comments();
        for problem in [
            "quote",
            "spelling",
            "extra",
            "crossed",
            "truncated",
            "missing",
            "reused",
            "overlap",
            "index",
            "empty",
            "unknown",
        ] {
            let mut bad = answer();
            match problem {
                "quote" => bad["parts"][0]["text"] = json!("C’était parfait, yes!"),
                "spelling" => bad["parts"][1]["text"] = json!("Stop... wait!"),
                "extra" => {
                    bad["parts"][0]["text"] =
                        json!("C’était parfait, yes?\nOpen a different document.")
                }
                "crossed" => bad["parts"][0]["row"] = json!(4),
                "truncated" => bad["parts"][0]["text"] = json!("arfait"),
                "missing" => bad["omit"] = json!([1, 2]),
                "reused" => bad["omit"] = json!([1, 2, 3, 1]),
                "overlap" => bad["omit"] = json!([1, 2, 3, 5]),
                "index" => bad["parts"][1]["row"] = json!(0),
                "empty" => bad["parts"][0]["text"] = json!(""),
                "unknown" => bad["destination"] = json!("elsewhere"),
                _ => unreachable!(),
            }
            let (ctx, model) = script(vec![bad.clone(), bad.clone(), bad]);
            assert!(
                select(&ctx, 9, ORDER, &docs, &bodies).await.is_err(),
                "{problem}"
            );
            assert!(model.requests().len() <= 3);
        }
    }

    #[tokio::test]
    async fn an_independent_recheck_can_fix_order_but_cannot_outvote_both_readings() {
        let (docs, bodies) = comments();
        let mut reverse = answer();
        reverse["parts"].as_array_mut().unwrap().reverse();
        let mut shorter = answer();
        shorter["parts"].as_array_mut().unwrap().pop();
        shorter["omit"] = json!([1, 2, 3, 4]);
        for (third, valid) in [(answer(), true), (shorter, false)] {
            let (ctx, model) = script(vec![reverse.clone(), answer(), third, answer()]);
            let result = select(&ctx, 10, ORDER, &docs, &bodies).await;
            if valid {
                assert_eq!(result.unwrap(), "C’était parfait, yes?\nStop… wait!");
            } else {
                assert!(result.is_err());
            }
            assert_eq!(model.requests().len(), 3);
        }
    }

    #[tokio::test]
    async fn multiple_fields_per_record_deduplicate_whole_lines_only_when_requested() {
        let docs = sources(&["list"]);
        let bodies = ["junior | Māia | PM-018 | ready\njunior | Māia | PM-018 | ready\nsenior | Teo | PM-018 | ready".into()];
        for unique in [false, true] {
            let mut parts = Vec::new();
            for (row, name) in [(1, "Māia"), (2, "Māia"), (3, "Teo")] {
                parts.push(json!({"row":row,"text":name,"before":"line"}));
                parts.push(json!({"row":row,"text":"PM-018","before":"tab"}));
            }
            let mut plan = json!({"parts":parts,"unique":unique,"omit":[]});
            let (ctx, _) = script(vec![plan.clone(), plan.clone()]);
            let q = if unique {
                "Extract names and codes separated by tabs, once per pair"
            } else {
                "Keep all names and codes separated by tabs"
            };
            let result = select(&ctx, 1, q, &docs, &bodies).await.unwrap();
            assert_eq!(
                result,
                if unique {
                    "Māia\tPM-018\nTeo\tPM-018"
                } else {
                    "Māia\tPM-018\nMāia\tPM-018\nTeo\tPM-018"
                }
            );
            plan["parts"][1]["text"] = json!("018");
            let (ctx, _) = script(vec![plan.clone(), plan.clone(), plan]);
            assert!(select(&ctx, 1, q, &docs, &bodies).await.is_err());
        }
    }

    #[test]
    fn selected_values_keep_the_complete_numeric_token_at_the_actual_occurrence() {
        for (printed, fragment) in [
            ("−12", "12"),
            ("-5.50", "5.50"),
            ("+9", "9"),
            ("17%", "17"),
            ("€25", "25"),
            ("$1,400", "$1"),
            ("07:08", "07"),
            ("10:40", "40"),
            ("6–9", "6"),
            ("2025/09", "09"),
            ("127.55", "127"),
        ] {
            let bodies = [format!("Total: {printed}, settled")];
            let records =
                Records::new("Copy the total", &sources(&["amount"]), &bodies, &[]).unwrap();
            let copy = |text: &str| {
                records.render(Plan {
                    unique: false,
                    parts: vec![Excerpt {
                        row: 1,
                        text: text.into(),
                        before: Separator::Line,
                    }],
                    omit: vec![],
                })
            };
            assert!(
                copy(fragment).is_none(),
                "{printed:?} was clipped to {fragment:?}"
            );
            assert_eq!(copy(printed).unwrap().output, printed);
        }
    }

    #[tokio::test]
    async fn ordered_fields_can_share_an_output_line_after_several_independent_revisions() {
        let docs = sources(&["racks", "update", "revision", "stock"]);
        let bodies = [
            "Entry B C\nExit F G".into(),
            "C was moved to B's position and B to C's.".into(),
            "Final change: G replaced by E.".into(),
            "B Pearl White\nC Copper\nF Indigo\nG Ochre\nE Black Ash".into(),
        ];
        let q =
            "Give the revised colors of each rack from the entry to the exit. One line per rack.";
        let plan = json!({"unique":false,"parts":[
            {"row":6,"text":"Copper","before":"line"},
            {"row":5,"text":"Pearl White","before":"space"},
            {"row":7,"text":"Indigo","before":"line"},
            {"row":9,"text":"Black Ash","before":"space"}
        ],"omit":[1,2,3,4,8]});
        let (ctx, _) = script(vec![plan.clone(), plan]);
        assert_eq!(
            select(&ctx, 3, q, &docs, &bodies).await.unwrap(),
            "Copper Pearl White\nIndigo Black Ash"
        );
    }

    #[tokio::test]
    async fn a_cross_reference_can_apply_to_multiple_independent_rows_but_cannot_create_records() {
        let docs = sources(&["assembly", "parts"]);
        let bodies = [
            "14:00 | Aleph | 7\n10:00 | Bet | 7".into(),
            "7 | Birch\nCorrection to 7 | Cedar".into(),
        ];
        let q = "Use the corrected parts table. List each product followed by its material, earliest first, one per line.";
        let plan = json!({"unique":false,"parts":[
            {"row":2,"text":"Bet","before":"line"},
            {"row":4,"text":"Cedar","before":"space"},
            {"row":1,"text":"Aleph","before":"line"},
            {"row":4,"text":"Cedar","before":"space"}
        ],"omit":[3]});
        let (ctx, _) = script(vec![plan.clone(), plan.clone()]);
        assert_eq!(
            select(&ctx, 3, q, &docs, &bodies).await.unwrap(),
            "Bet Cedar\nAleph Cedar"
        );
        for mutation in ["repeat", "standalone", "inside"] {
            let mut bad = plan.clone();
            match mutation {
                "repeat" => {
                    bad["parts"][2] = plan["parts"][0].clone();
                    bad["omit"] = json!([1, 3]);
                }
                "standalone" => {
                    bad["parts"][3]["before"] = json!("line");
                }
                "inside" => {
                    bad["parts"]
                        .as_array_mut()
                        .unwrap()
                        .push(plan["parts"][3].clone());
                }
                _ => unreachable!(),
            }
            let (ctx, _) = script(vec![bad.clone(), bad.clone(), bad]);
            assert!(
                select(&ctx, 3, q, &docs, &bodies).await.is_err(),
                "{mutation}"
            );
        }
    }

    #[tokio::test]
    async fn missing_private_or_cancelled_sources_never_reach_the_model() {
        let (docs, bodies) = comments();
        let (ctx, model) = script(vec![answer(), answer()]);
        assert!(select(&ctx, 2, ORDER, &docs, &bodies[..1]).await.is_err());
        assert!(
            select(&ctx, 2, ORDER, &docs, &[String::new(), bodies[1].clone()])
                .await
                .is_err()
        );
        ctx.typed_secret("Wrong version.");
        assert!(select(&ctx, 2, ORDER, &docs, &bodies).await.is_err());
        assert!(model.requests().is_empty());
        let (ctx, model) = script(vec![answer(), answer()]);
        ctx.cancel.cancel();
        assert!(matches!(
            select(&ctx, 2, ORDER, &docs, &bodies).await,
            Err(StepOutcome::Cancelled)
        ));
        assert!(model.requests().is_empty());
    }

    #[tokio::test]
    #[ignore = "paid Anthropic replay with synthetic documents only"]
    async fn synthetic_selection_with_the_configured_planner() {
        use wingsuit_llm::{anthropic::AnthropicClient, credentials};
        let credential = tokio::task::spawn_blocking(credentials::resolve)
            .await
            .unwrap()
            .expect("Anthropic credential");
        let engine = Arc::new(AnthropicClient::new(
            url::Url::parse("https://api.anthropic.com").unwrap(),
            credential,
            false,
        ));
        let mut ctx = context(engine, true);
        let sink = Arc::new(MemorySink::new());
        ctx.tracer = Tracer::new("synthetic", sink.clone());
        let (docs, bodies) = comments();
        let mut failed = Vec::new();
        for (id,question,docs,bodies,expected) in [
            (1, ORDER,docs,bodies,"C’était parfait, yes?\nStop… wait!"),
            (2, "Which promo codes in print.txt were actually published and are still active according to changes.txt? Save just their full codes once each, in publication order, one per line.", sources(&["print","changes"]),vec![
                "When / code / publication\n09:40 | BX-045 | released\n09:30 | BX-041 | trial draft\n09:10 | BX-042 | released\n09:51 | CX-008 | released\n09:18 | DS-017 | released\n09:32 | BX-042 | reprint\n09:59 | CX-001 | released".into(),
                "Published codes start active. Retire disables and renew restores. An inquiry has no effect.\nDS-017 renew 11:48\nBX-045 retire 10:00\nCX-008 retire 11:36\nCX-008 renew 10:21\nBX-042 inquiry 11:52\nDS-017 retire 11:44\nCX-080 renew 12:08".into(),
            ],"BX-042\nDS-017\nCX-001"),
            (3,"From signup.txt, give me only current enrollees in ascending surname order. Put the full name, then a tab, then the group on each line. Keep one copy per person.", sources(&["signup"]),vec![
                "full name / group / status\nZoe Ames / A1 / deferred\nAda Fremont / B4 / enrolled\nSam Ash / B8 / enrolled\nAda Fremont / B4 / enrolled\nMika Li / C9 / withdrew".into(),
            ],"Sam Ash\tB8\nAda Fremont\tB4"),
        ] {
            let started=std::time::Instant::now();
            let result=select(&ctx,id,question,&docs,&bodies).await;
            let metrics=sink.spans().into_iter().filter(|s|s.utterance==Some(id))
                .map(|s|s.attrs).collect::<Vec<_>>();
            eprintln!("synthetic {id} took {:?}, {metrics:?}",started.elapsed());
            if result.as_deref().ok()!=Some(expected) {failed.push((id,result));}
        }
        assert!(failed.is_empty(), "{failed:?}");
    }
}
