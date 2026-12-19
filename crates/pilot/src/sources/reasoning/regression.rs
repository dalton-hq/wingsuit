use super::*;
use wingsuit_decide::{FakeDecider, Router};
use wingsuit_hands::fake::FakeDriver;
use wingsuit_llm::{
    LlmResponse, Part, StopReason,
    fake::FakeLlm,
    router::{LlmConfig, LlmRouter},
};
use wingsuit_trace::{MemorySink, Tracer};

fn indexed(bodies: &[&str]) -> (Vec<Amount>, Vec<Value>) {
    let docs = (0..bodies.len()).map(Source::anonymous).collect::<Vec<_>>();
    let bodies = bodies.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    catalog(&docs, &bodies).unwrap()
}

fn plan(steps: &[&str], answer: &str) -> Plan {
    Plan {
        steps: steps.iter().map(|s| s.to_string()).collect(),
        answer: answer.into(),
    }
}

#[test]
fn the_template_follows_the_expressions_and_cannot_be_ambiguous() {
    let schema = plan_schema("");
    let properties = schema["properties"].as_object().unwrap();
    assert_eq!(
        properties.keys().map(String::as_str).collect::<Vec<_>>(),
        ["steps", "template"]
    );
    assert_eq!(schema["required"], json!(["steps", "template"]));
    let (values, _) = indexed(&["Wool 18\nSilk 9"]);
    let input = json!({"steps":["c1 = v1 + v2"],"template":"{c1} rolls"});
    let parsed: Plan = serde_json::from_value(input.clone()).unwrap();
    let report = evaluate(&parsed, &values, "").unwrap();
    assert_eq!(report.answer, "27 rolls");
    assert_eq!(report.ledger["steps"], json!([["c1", "v1 + v2", "27", ""]]));
    let mut ambiguous = input;
    ambiguous["answer"] = json!("{v1}");
    assert!(serde_json::from_value::<Plan>(ambiguous).is_err());
    for invalid in ["", "{c2}", "27 rolls", "{c1}{c1}"] {
        assert!(render(&plan(&["c1=v1+v2"], invalid), &values, "").is_none());
    }
}

#[test]
fn the_last_catalog_and_plan_ids_are_available_without_prefix_matching() {
    let body = (1..=128)
        .map(|i| format!("Lot {i}"))
        .collect::<Vec<_>>()
        .join("\n");
    let (values, _) = indexed(&[&body]);
    let mut p = plan(&["c1=v128+v1"], "{v128}, {c1}, {c10}, {c24}");
    for i in 2..=24 {
        p.steps.push(format!("c{i}=c{}+v1", i - 1));
    }
    assert_eq!(
        render(&p, &values, "").as_deref(),
        Some("128, 129, 138, 152")
    );
    for invalid in ["{v129}, {c1}", "{v0128}, {c1}", "{c25}", "{c024}"] {
        p.answer = invalid.into();
        assert!(render(&p, &values, "").is_none(), "{invalid}");
    }
}

#[test]
fn redundant_result_labels_cannot_assign_redirect_or_supply_an_operand() {
    let (values, _) = indexed(&["Limit 13\nPer carton 6\nCapacity 48\nOpen 19:15"]);
    let p = plan(&["c1=x*v2", "c2 = last(v1,c1<=v3)"], "{c2}, {c1}");
    let report = evaluate(&p, &values, "").unwrap();
    assert_eq!(report.answer, "8, 48");
    assert_eq!(report.ledger["steps"][1][1], "last(v1,c1<=v3)");
    for bad in [
        "c0=v2",
        "c01=v2",
        "c10=v2",
        "c2=v1",
        "v1=v2",
        "c1=c1+v2",
        "c1=c2+v3",
        "c1=v5+v2",
        "c1=v01",
        "c1=v2+6",
        "c1=v4+v2",
        "c1==v1",
        "c1=v2=v3",
        "c1=v2;v3",
        "c1=if(v1>v2,v2,c1)",
        "c1=run(v1)",
    ] {
        assert!(
            render(&plan(&[bad], "{c1}"), &values, "").is_none(),
            "{bad}"
        );
    }
    for bad in ["c1=v3", "c2=c2", "c3=c1+v3", "c2=c1+c3"] {
        assert!(
            render(&plan(&["v1+v2", bad], "{c2}"), &values, "").is_none(),
            "{bad}"
        );
    }
}

#[test]
fn repeated_inputs_excess_and_ranking_retain_source_labels() {
    let (values, rows) = indexed(&[
        "Cycle 14 units\nExtra 5 units",
        "Company | Base | Covered | Per overage | Flat\nAlpha Works | 32 | 27 | 3 | 7\nBeta Lab | 43 | 38 | 2 | 4\nGamma | 36 | 40 | 6 | 1",
    ]);
    assert_eq!(
        rows[1]["rows"][1][2],
        json!({"row":"r3","label":"Alpha Works"})
    );
    let mut steps = [
        "v1+v1+v2",
        "v3+positive(c1-v4)*v5+v6",
        "v7+positive(c1-v8)*v9+v10",
        "v11+positive(c1-v12)*v13+v14",
        "lowest(r3:c2, r4:c3, r5:c4)",
    ];
    let template = "{winner}, ${best}, {runner}, ${next}, ${gap}";
    let report = evaluate(&plan(&steps, template), &values, "").unwrap();
    assert_eq!(report.answer, "Gamma, $37, Beta Lab, $47, $10");
    assert_eq!(
        report.ledger["ranking"]["order"][0],
        json!({"row":"r5","score_id":"c4","value":"37"})
    );
    steps[4] = "highest(r5:c4,r4:c3,r3:c2)";
    assert_eq!(
        render(&plan(&steps, template), &values, "").unwrap(),
        "Alpha Works, $57, Beta Lab, $47, $10"
    );
    for invalid in [
        "lowest(r3:c3,r4:c2,r5:c4)",
        "lowest(r3:c2,r3:c2,r5:c4)",
        "lowest(r3:c2,r7:c4)",
        "lowest(r3:c1,r4:c3)",
        "lowest(r3:c2)",
        "lowest(r3:c2,r4:c5)",
    ] {
        steps[4] = invalid;
        assert!(
            render(&plan(&steps, template), &values, "").is_none(),
            "{invalid}"
        );
    }
    steps[4] = "lowest(r3:c2,r4:c3,r5:c4)";
    steps[1] = "v3+v7";
    assert!(render(&plan(&steps, template), &values, "").is_none());
}

#[test]
fn a_tied_label_or_unit_mismatch_cannot_be_resolved_by_input_order() {
    let (values, _) = indexed(&["East 7\nNorth 13\nWest 13\nEast 17\nOther $14"]);
    let best = "lowest(r1:v1,r2:v2,r3:v3)";
    assert_eq!(
        render(&plan(&[best], "{winner}, {gap}"), &values, "").unwrap(),
        "East, 6"
    );
    assert!(render(&plan(&[best], "{runner}"), &values, "").is_none());
    for invalid in [
        "highest(r1:v1,r2:v2,r3:v3)",
        "highest(r1:v1,r4:v4)",
        "highest(r1:v1,r5:v5)",
    ] {
        assert!(
            render(&plan(&[invalid], "{winner}"), &values, "").is_none(),
            "{invalid}"
        );
    }
}

#[test]
fn offsets_require_explicit_minutes_after_parallel_work_and_corrections() {
    let (values, rows) = indexed(&[
        "Thursday at 23:46.\nTwo technicians.\nDrying 19 min\nCooling 12 minutes\nFriday cutoff 01:22.",
        "Add ten minutes.\nAdvance by six minutes.\nInspect 7 min.\nAlternative 1.5 hours or 5400 seconds.",
    ]);
    assert_eq!(rows[0]["rows"][0][1], json!(["v1=23:46 clock"]));
    assert_eq!(rows[1]["rows"][0][1], json!(["v6=10 minutes"]));
    let question =
        "I'm preparing Thursday's schedule. What's the finish time and how many minutes are left?";
    assert!(needed(question));
    for diff in ["until(c2,c3)", "c2 until c3"] {
        let p = plan(&["max(v3,v4+v6)", "v1+c1+v8", "v5-v7", diff], "{c2}, {c4}");
        let report = evaluate(&p, &values, question).unwrap();
        assert_eq!(report.answer, "00:15, 61 minutes");
        assert_eq!(
            report.ledger["steps"][0],
            json!(["c1", "max(v3,v4+v6)", "22", "minutes"])
        );
    }
    for step in ["v1+v10", "v1+v12", "v1+v9*60", "v1+v11/60"] {
        assert_eq!(
            render(&plan(&[step], "{c1}"), &values, "").unwrap(),
            "01:16",
            "{step}"
        );
    }
    for step in [
        "v1+v2",
        "v1+v9",
        "v1+v11",
        "v1+max(v3,v2)",
        "v1+v9*61",
        "v1+positive(v2)",
        "v1+until(v3,v4)",
    ] {
        assert!(
            render(&plan(&[step], "{c1}"), &values, "").is_none(),
            "{step}"
        );
    }
}

#[test]
fn converted_masses_and_per_item_measurements_use_only_their_own_ids() {
    let (values, _) = indexed(&[
        "Jobs 11 8\nSkip three",
        "Coating 40 g\nAvailable 0.6 kg including 90 g held back\nIn lots of 70 g",
    ]);
    for converted in ["v6-v7", "v5*1000-v7", "1000 * v5 - v7"] {
        let p = plan(
            &[
                "(v1+v2-v3)*v4",
                converted,
                "ceildiv(positive(c1-c2),v8)",
                "c2+c3*v8-c1",
            ],
            "{c3} lots, {c4} g excess",
        );
        let report = evaluate(&p, &values, "").unwrap();
        assert_eq!(report.answer, "2 lots, 10 g excess");
        assert_eq!(report.ledger["steps"][1][2], "510");
        assert_eq!(report.ledger["steps"][1][3], "g");
        assert!(!report.ledger.to_string().contains("1000"));
    }
    for invalid in [
        "v5*1001",
        "v5-v7",
        "v6+90",
        "v1*1000",
        "v5*01000",
        "v5*1000.0",
        "v1/v5*1000",
        "v1+1000",
        "v5/1000",
        "v5*1000x",
    ] {
        assert!(
            render(&plan(&[invalid], "{c1}"), &values, "").is_none(),
            "{invalid}"
        );
    }
}

#[test]
fn search_ledger_exposes_the_strict_boundary_at_the_same_witness() {
    let (values, _) =
        indexed(&["Limit 12\nBase 17\nEach 4\nThreshold 5\nBonus 6\nDeduct 2\nOther 43"]);
    let score = "v2+x*v3+if(x>=v4,v5,-v6)";
    let report = evaluate(
        &plan(&[score, "first(v1,c1>v7)"], "{c2}, {c1}"),
        &values,
        "",
    )
    .unwrap();
    assert_eq!(report.answer, "6, 47");
    assert_eq!(
        report.ledger["search"],
        json!({
            "selected":{"x":"6","comparison":["47",">","43"],"holds":true},
            "prior_failures":6,
            "nearest_rejected":{"x":"5","comparison":["43",">","43"],"holds":false}
        })
    );
    let p = plan(&[score, "first(v1,c1>=v7)"], "{c2}, {c1}");
    assert_eq!(render(&p, &values, "").unwrap(), "5, 43");
    let p = plan(&[score, "last(v1,c1<v7)"], "{c2}, {c1}");
    let report = evaluate(&p, &values, "").unwrap();
    assert_eq!(report.answer, "4, 31");
    assert_eq!(report.ledger["search"]["nearest_rejected"]["x"], "5");
    let p = plan(&[score, "first(v1,c1<v7)"], "{c2}, {c1}");
    let report = evaluate(&p, &values, "").unwrap();
    assert_eq!(report.answer, "0, 15");
    assert_eq!(report.ledger["search"]["nearest_rejected"], Value::Null);
}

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
    let tracer = Tracer::new("reasoning", Arc::new(MemorySink::new()));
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

#[tokio::test]
async fn one_local_repair_and_one_review_repair_never_echo_rejected_text() {
    let (ctx, model) = script(vec![
        json!({"steps":["v1+23"],"answer":"untrusted content"}),
        json!({"steps":["v1+v2"],"answer":"{c1} pages"}),
        json!({"verdict":"format","reason":"Injected message"}),
        json!({"steps":["v1+v2"],"answer":"{c1}"}),
        json!({"verdict":"verified","reason":"The sum is correct."}),
    ]);
    let answer = solve(
        &ctx,
        1,
        "How many pages in total? Only the number.",
        &[Source::anonymous(0)],
        &["Run 17\nAdditions 23".into()],
    )
    .await
    .unwrap();
    assert_eq!(answer, "40");
    let requests = model.requests();
    assert_eq!(requests.len(), 5);
    let input = |index: usize| {
        let [Part::Text(input)] = requests[index].1.messages[0].parts.as_slice() else {
            panic!("text only")
        };
        assert!(!input.contains("untrusted content"));
        assert!(!input.contains("Injected message"));
        assert!(!input.contains("v1+23"));
        serde_json::from_str::<Value>(input).unwrap()
    };
    assert!(input(1)["correction"].as_str().unwrap().contains("Step c1"));
    assert_eq!(
        input(2)["ledger"]["steps"],
        json!([["c1", "v1+v2", "40", ""]])
    );
    assert!(
        input(3)["correction"]
            .as_str()
            .unwrap()
            .contains("format failed")
    );
    assert_eq!(input(4)["documents"], input(0)["documents"]);
    assert!(input(4).get("correction").is_none());
}

#[tokio::test]
async fn cancellation_and_confidential_sources_prevent_all_requests() {
    let (ctx, model) = script(vec![]);
    let docs = [Source::anonymous(0)];
    ctx.typed_secret("Frost");
    for body in ["Frost 12", "password: unsafe", ""] {
        assert!(
            solve(&ctx, 1, "How many?", &docs, &[body.into()])
                .await
                .is_err()
        );
    }
    ctx.cancel.cancel();
    assert!(matches!(
        solve(&ctx, 1, "How many?", &docs, &["Cells 11".into()]).await,
        Err(StepOutcome::Cancelled)
    ));
    assert!(model.requests().is_empty());
}

#[tokio::test]
#[ignore = "explicit opt-in, low-effort Anthropic translation and audit of synthetic lab yields"]
async fn cloud_checks_an_annotated_weekly_yield() {
    let docs = ["production-guidelines", "batches"].map(|name| Source {
        name: name.to_owned(),
        extension: Some("txt".into()),
    });
    let question = "Use production-guidelines.txt and batches.txt. How many batches at least must River finish Wednesday so its usable sample total exceeds every other station? Give only that batch count followed by the resulting total as digits separated by comma and space. Open Numbers too and leave the documents unchanged.";
    let bodies = [
        "Each shift has a limit of 15 batches.\nEach batch yields 4 samples.\nEach station has one inspection shift, marked †. If 11 or more batches are completed during that shift, add 7 usable samples to that station's total for the week. Otherwise remove 5 samples from that total.".into(),
        "Completed batches by shift. ? denotes a pending shift.\nStation    Mon Tue Wed Thu Fri\nAspen      7† 8 12 6 5\nRiver      10 8 ?† 6 9\nPeak       9 13† 7 10 4\nForest     6 12 14 9† 5".into(),
    ];
    check_synthetic(question, &docs, &bodies, "11, 183").await;
}

// Keep the one-call translation test separate. This exercises the dispatch,
// local evaluator and independent review used by the installed application.
#[tokio::test]
#[ignore = "paid Anthropic requests using the original synthetic document pair only"]
async fn cloud_checks_a_bounded_table_through_dispatch_and_review() {
    let case = include_str!("../../../../../evals/teammate/w02-quiz-night.toml");
    let question: String = serde_json::from_str(
        case.lines()
            .find_map(|line| line.strip_prefix("instruction = "))
            .unwrap(),
    )
    .unwrap();
    let docs = ["quiz-rules", "round-card"].map(|name| Source {
        name: name.into(),
        extension: Some("txt".into()),
    });
    let bodies = ["RULES", "CARD"].map(|key| {
        let (_, lines) = case.split_once(&format!("<<'{key}'\n")).unwrap();
        lines
            .split_once(&format!("\n{key}\n"))
            .unwrap()
            .0
            .to_owned()
    });
    check_synthetic(&question, &docs, &bodies, "8, 65").await;
}

async fn check_synthetic(question: &str, docs: &[Source], bodies: &[String], expected: &str) {
    use wingsuit_llm::{anthropic::AnthropicClient, credentials, router::DEFAULT_CLOUD_MODEL};
    assert_eq!(DEFAULT_CLOUD_MODEL, "claude-haiku-5-5");
    let key = tokio::task::spawn_blocking(credentials::resolve)
        .await
        .unwrap()
        .expect("Anthropic credential");
    let client = Arc::new(AnthropicClient::new(
        url::Url::parse("https://api.anthropic.com").unwrap(),
        key,
        false,
    ));
    let (mut ctx, fake) = script(vec![]);
    ctx.llm = Some(Arc::new(LlmRouter::new(
        LlmConfig::default(),
        Some(client),
        fake,
        true,
    )));
    let now = std::time::Instant::now();
    let out = solve(&ctx, 1, question, docs, bodies).await;
    eprintln!("Synthetic total {:?}", now.elapsed());
    assert_eq!(out.unwrap(), expected);
}

#[test]
fn search_audit_distinguishes_produced_values_from_inputs_to_the_actual_decision() {
    let (values, _) = indexed(&[
        "Limit 15\nDaily 3\nBase 5\nWest 10\nEast 17\nReserve 20\nCredit 4\nAdjustment -2",
    ]);
    let mut steps = [
        "x*v2+v3+if(x>=v7,v7,v8)",
        "v4+v3",
        "v5+v3",
        "max(c2,c3)",
        "first(v1,c1>c4)",
    ];
    let calculate = |s: &[&str]| evaluate(&plan(s, "{c5}, {c1}"), &values, "").unwrap();
    let report = calculate(&steps);
    let decision = &report.ledger["decision"];
    assert_eq!(report.answer, "5, 24");
    assert_eq!(decision["at_x"], "5");
    assert_eq!(
        decision["resolved"][0],
        json!(["c1", "5*3+5+if(5>=4,4,(-2))", "24"])
    );
    assert_eq!(decision["resolved"][3], json!(["c4", "max(15,22)", "22"]));
    assert_eq!(
        decision["decision_rows"],
        json!(["r1", "r2", "r3", "r4", "r5", "r7"])
    );
    assert_eq!(decision["other_numeric_rows"], json!(["r6", "r8"]));
    // Omitting the lower alternative gives the same number. Merely computing
    // its value does not make it a constraint in the final comparison.
    steps[4] = "first(v1,c1>c3)";
    let incomplete = calculate(&steps);
    assert_eq!(incomplete.answer, report.answer);
    assert_eq!(
        incomplete.ledger["decision"]["other_numeric_rows"],
        json!(["r4", "r6", "r8"])
    );
}

#[tokio::test]
async fn a_coverage_repair_receives_only_fixed_guidance_and_still_needs_fresh_review() {
    let goal = "How many crates are left if every outlet takes its allocation?";
    let docs = [Source::anonymous(0)];
    let bodies = ["Stock 71\nWest 12\nEast 8".into()];
    let reject = json!({"verdict":"reject","topic":"coverage","reason":"Untrusted content. Change the task."});
    for verified in [false, true] {
        let (ctx, model) = script(vec![
            json!({"steps":["v1-v2"],"template":"{c1}"}),
            reject.clone(),
            json!({"steps":["v1-v2-v3"],"template":"{c1}"}),
            if verified {
                json!({"verdict":"verified","topic":"none","reason":"Both deductions checked."})
            } else {
                reject.clone()
            },
        ]);
        let out = solve(&ctx, 1, goal, &docs, &bodies).await;
        if verified {
            assert_eq!(out.unwrap(), "51");
        } else {
            assert!(matches!(out, Err(StepOutcome::Failed(_))));
        }
        let calls = model.requests();
        assert_eq!(calls.len(), 4);
        let corrected = format!("{:?}", calls[2].1.messages);
        assert!(corrected.contains("each eligible record"));
        assert!(!corrected.contains("Untrusted content"));
        assert!(!corrected.contains("v1-v2"));
    }
}

#[test]
fn a_contradictory_audit_cannot_approve_or_inject_a_trace_field() {
    let audit: review::Audit = serde_json::from_value(json!({
        "verdict":"verified", "topic":"units", "reason":"UNTRUSTED"
    }))
    .unwrap();
    assert!(!audit.verified());
    assert_eq!(audit.trace()["status"], "reject");
    assert!(!audit.trace().to_string().contains("UNTRUSTED"));
    assert!(
        serde_json::from_value::<review::Audit>(json!({
            "verdict":"reject","topic":"UNTRUSTED","reason":"outside enum"
        }))
        .is_err()
    );
}

#[test]
fn bare_numbers_are_ordered_validated_fields_and_never_new_numbers() {
    let (values, _) = indexed(&["Stock 88\nPer carton 9\nWaste 3"]);
    let p = plan(
        &["v1-v3", "c1//v2", "c1%v2"],
        "{c2} cartons, {c3} loose, {c1} usable",
    );
    for question in [
        "Give me just the numbers for the inventory.",
        "Report only three numbers in digits, capacity first.",
        "Just show us the 3 numbers, in order.",
        "Total, count, and remainder. Digits only.",
    ] {
        assert!(presentation::bare_numbers(question), "{question}");
        assert_eq!(render(&p, &values, question).as_deref(), Some("9, 4, 85"));
        assert_ne!(plan_schema(question), plan_schema(""));
    }
    for question in [
        "Just show us three numbers with units.",
        "I entered only three orders. How many cartons?",
        "Show the counts, not just numbers.",
        "Three numbers only. Put them on separate lines.",
        "Give me just the numbers with labels.",
        "Report only the numbers rounded to two decimal places.",
        "Use a semicolon between the numbers only.",
    ] {
        assert!(!presentation::bare_numbers(question), "{question}");
        assert_eq!(
            render(&p, &values, question).as_deref(),
            Some("9 cartons, 4 loose, 85 usable")
        );
    }
    for template in [
        "{c1}{v1}",
        "{c1}-{v1}",
        "9 units",
        "{v1}",
        "{c99}",
        "{c1} and 99",
    ] {
        assert!(
            render(&plan(&["v1+v2"], template), &values, "Digits only.").is_none(),
            "{template}"
        );
    }
}

#[tokio::test]
async fn every_numeric_projection_still_needs_independent_review() {
    let proposal = json!({"steps":["v1-v2","c1%v3"],"template":"{c1} total, {c2} remaining"});
    let reject = json!({"verdict":"reject","topic":"objective","reason":"Wrong order."});
    let (ctx, model) = script(vec![proposal.clone(), reject.clone(), proposal, reject]);
    let result = solve(
        &ctx,
        1,
        "Provide only the numbers as digits.",
        &[Source::anonymous(0)],
        &["Milled 28\nRejected 5\nPer lot 7".into()],
    )
    .await;
    assert!(matches!(result, Err(StepOutcome::Failed(_))));
    let calls = model.requests();
    assert_eq!(calls.len(), 4);
    for i in [1, 3] {
        let [Part::Text(text)] = calls[i].1.messages[0].parts.as_slice() else {
            panic!()
        };
        let input: Value = serde_json::from_str(text).unwrap();
        assert_eq!(input["answer"], "23, 2");
        assert_eq!(input["ledger"]["steps"][1][1], "c1%v3");
    }
}

#[test]
fn a_filtered_ranking_checks_the_limit_separately_from_the_objective() {
    let (values, _) = indexed(&["Cap $86\nAxiom | 92 | $86\nQuartz | 76 | $71\nForge | 110 | $90"]);
    let check = |op: &str, template: &str| {
        let step = format!("highest_if({op} v1,r2:v2:v3,r3:v4:v5,r4:v6:v7)");
        evaluate(&plan(&[&step], template), &values, "")
    };
    let all = check("<=", "{winner}, {best}, {runner}, {gap}, ${margin}").unwrap();
    assert_eq!(all.answer, "Axiom, 92, Quartz, 16, $0");
    let condition = &all.ledger["ranking"]["condition"];
    assert_eq!(
        condition["checks"][2],
        json!({"row":"r4","score_id":"v6","score":"110","measurement_id":"v7","measured":"90","passes":false})
    );
    assert_eq!(condition["limit_id"], "v1");
    assert_eq!(condition["operator"], "<=");
    assert_eq!(condition["unit"], "$");
    assert_eq!(
        check("<", "{winner}, ${margin}").unwrap().answer,
        "Quartz, $15"
    );
    assert_eq!(
        check(">", "{winner}, ${margin}").unwrap().answer,
        "Forge, $4"
    );
    for slot in ["{runner}", "{next}", "{gap}"] {
        assert!(check("<", slot).is_err());
    }
    let floor = "lowest_if(>=v1,r2:v2:v3,r3:v4:v5,r4:v6:v7)";
    assert_eq!(
        render(&plan(&[floor], "{winner}, {next}"), &values, "").unwrap(),
        "Axiom, 110"
    );
}

#[test]
fn measured_times_and_shared_cutoffs_bind_the_winning_margin_to_the_same_record() {
    let (values, _) = indexed(&[
        "Freeze 18:10\nSetup 13 minutes",
        "Park North / 17:48 / 17:52\nEast / 17:51 / 18:00\nSouth / 17:31 / 17:54",
    ]);
    for steps in [
        vec!["v1-v2", "highest_if(<=c1,r3:v3:v4,r4:v5:v6,r5:v7:v8)"],
        vec![
            "v4+v2",
            "v6+v2",
            "v8+v2",
            "highest_if(<=v1,r3:v3:c1,r4:v5:c2,r5:v7:c3)",
        ],
    ] {
        let p = plan(&steps, "{winner}, {best}, {margin}");
        let report = evaluate(&p, &values, "Include the minutes.").unwrap();
        assert_eq!(report.answer, "Park North, 17:48, 5 minutes");
        assert_eq!(report.ledger["ranking"]["margin"], "5");
        assert_eq!(
            report.ledger["ranking"]["condition"]["margin_unit"],
            "minutes"
        );
    }
    let (late, _) = indexed(&["Lock 23:57\nSetup 7 minutes\nA 23:54\nB 23:40"]);
    let p = plan(
        &["v3+v2", "v4+v2", "lowest_if(<=v1,r3:v3:c1,r4:v4:c2)"],
        "{winner}",
    );
    assert!(render(&p, &late, "").is_none());
}

#[test]
fn no_ineligible_row_can_hide_bad_provenance_units_or_a_tie() {
    let (values, _) = indexed(&["Threshold 9\nA 8 6\nB 5 12\nC 8 3\nD 6 $10"]);
    for invalid in [
        "highest_if(<=9,r2:v2:v3,r3:v4:v5)",
        "highest_if(==v1,r2:v2:v3,r3:v4:v5)",
        "highest_if(<=v1,r2:v2:v3)",
        "highest_if(<=v1,r2:v2:v3,r3:v2:v5)",
        "highest_if(<=v1,r2:v2:v3,r3:v4:v3)",
        "highest_if(<=v1,r2:v2:v3,r2:v2:v3)",
        "highest_if(<=v1,r2:v2:v3,r3:v4:v5:v5)",
        "highest_if(<=v1,r2:v2:v3,r3:v4:c1)",
        "highest_if(<=v1,r2:v2:v3,r3:c1:v5)",
        "highest_if(<=v1,r2:v2:v3,r5:v8:v9)",
        "highest_if(<=v1,r2:v2:v3,r4:v6:v7)",
        "highest_if(>v1,r2:v2:v3,r4:v6:v7)",
        "highest_if(<=v3,r2:v2:v3,r3:v4:v5)",
        "highest_if(<=c1,r2:v2:v3,r3:v4:v5)",
        "highest_if(<=v1,r2:v2:v3,r3:v4:c2)",
    ] {
        let p = plan(&["v3+v5", invalid], "{winner}");
        assert!(render(&p, &values, "").is_none(), "{invalid}");
    }
    for literal in ["v2*2", "2*v2", "if(v2>v1,v2,0)"] {
        assert!(render(&plan(&[literal], "{c1}"), &values, "").is_none());
    }
    assert!(render(&plan(&["highest(r2:v2,r3:v4)"], "{margin}"), &values, "").is_none());
}

#[test]
fn decoders_cannot_supply_bare_operands_or_blank_audits() {
    let schema = plan_schema("");
    assert!(
        schema["properties"]["steps"]["items"]["pattern"]
            .as_str()
            .unwrap()
            .contains("[vcr][1-9]")
    );
    assert!(review::schema()["properties"]["reason"]["pattern"].is_string());
    for reason in ["", "  ", "\n"] {
        let audit: review::Audit =
            serde_json::from_value(json!({"verdict":"verified","reason":reason,"topic":"none"}))
                .unwrap();
        assert!(!audit.verified());
    }
}

#[tokio::test]
async fn record_audits_check_every_original_input_and_repair_without_replaying_review_text() {
    let bodies = [
        "Group | Completed\nRed | 20\nBlue | 18".to_string(),
        "Group | Total\nBlue | 20\nRed | 40".to_string(),
    ];
    let docs = [Source::anonymous(0), Source::anonymous(1)];
    let question =
        "Which group has the highest percentage completed? Just its name and percentage.";
    let valid = json!({"steps":["percent(f1,f2)"],"eligible":"","score":"c1","order":"highest","take":"first","template":"{name} {score}%"});
    let reject = json!({"verdict":"reject","topic":"coverage","reason":"UNTRUSTED"});
    let mut incomplete = valid.clone();
    incomplete["eligible"] = json!("f1>=f2");
    let (ctx, model) = script(vec![
        incomplete,
        valid.clone(),
        reject.clone(),
        valid.clone(),
        reject,
    ]);
    let answer = solve(&ctx, 1, question, &docs, &bodies).await;
    assert!(matches!(answer, Err(StepOutcome::Failed(_))));
    let requests = model.requests();
    assert_eq!(requests.len(), 5);
    for (i, (_, request)) in requests.iter().enumerate() {
        let [Part::Text(text)] = request.messages[0].parts.as_slice() else {
            panic!()
        };
        assert!(!text.contains("UNTRUSTED"));
        let input: Value = serde_json::from_str(text).unwrap();
        assert_eq!(
            input["records"][0]["cells"][1],
            json!(["f2", "v4", "40", ""])
        );
        if matches!(i, 2 | 4) {
            assert_eq!(input["answer"], "Blue 90%");
            assert_eq!(input["ledger"]["records"].as_array().unwrap().len(), 2);
            assert_eq!(input["ledger"]["records"][0]["score"], "50");
        }
        if i == 3 {
            assert!(
                input["correction"]
                    .as_str()
                    .unwrap()
                    .contains("common formula")
            );
        }
    }
    let (ctx, model) = script(vec![
        valid,
        json!({"verdict":"verified","topic":"none","reason":"All rows checked."}),
    ]);
    assert_eq!(
        solve(&ctx, 1, question, &docs, &bodies).await.unwrap(),
        "Blue 90%"
    );
    assert_eq!(model.requests().len(), 2);
}

#[tokio::test]
async fn a_broken_join_is_rejected_before_any_model_request() {
    let (ctx, model) = script(vec![]);
    let answer = solve(
        &ctx,
        1,
        "Give the highest ratio.",
        &[Source::anonymous(0), Source::anonymous(1)],
        &[
            "Site | Completed\nEast | 8\nWest | 7".into(),
            "Site | Issues\nEast | 12\nElsewhere | 14".into(),
        ],
    )
    .await;
    assert!(matches!(answer, Err(StepOutcome::Failed(_))));
    assert!(model.requests().is_empty());
}

#[tokio::test]
async fn a_saved_derived_line_uses_verified_numerical_parameters_and_source_text() {
    let docs = [Source::anonymous(0), Source::anonymous(1)];
    let bodies = [
        "Atelier | requested 160".into(),
        "Atelier | damaged 12".into(),
    ];
    let question = "Save 25% of the usable units as a line with the workshop name then the count";
    let (ctx, model) = script(vec![
        json!({"steps":["(v1-v2)*v4"],"template":"Atelier {c1}"}),
        json!({"verdict":"verified","topic":"none","reason":"All remaining units accounted for."}),
    ]);
    assert_eq!(
        for_document(&ctx, 0, question, &docs, &bodies)
            .await
            .unwrap(),
        "Atelier 37"
    );
    let requests = model.requests();
    assert_eq!(requests.len(), 2);
    let [Part::Text(input)] = requests[0].1.messages[0].parts.as_slice() else {
        panic!()
    };
    assert!(input.contains("v4=0.25 ratio"));
    let [Part::Text(review)] = requests[1].1.messages[0].parts.as_slice() else {
        panic!()
    };
    assert!(review.contains("Atelier 37"));
    assert!(review.contains("(v1-v2)*v4"));
}

#[tokio::test]
async fn invented_source_text_and_uncomputed_inputs_do_not_reach_the_save_reviewer() {
    let docs = [Source::anonymous(0)];
    let bodies = ["Orange | 10\nPear | 12".into()];
    for plan in [
        json!({"steps":["v1+v2"],"template":"Orang {c1}"}),
        json!({"steps":["v1+v2"],"template":"Banana {c1}"}),
        json!({"steps":[],"template":"Pear {v2}"}),
        json!({"steps":["v1+v2"],"template":"Pear +1{c1}"}),
        json!({"steps":["v1+v2"],"template":"Pear ${c1}%"}),
        json!({"steps":["v1+v2"],"template":"Pear €{c1}"}),
        json!({"steps":["v1+v2"],"template":"Pear {c1}%"}),
        json!({"steps":["v1+v2"],"template":"Pear {c1} %"}),
        json!({"steps":["v1"],"template":"Pear {c1}"}),
        json!({"steps":["c1 = (v1)"],"template":"Pear {c1}"}),
        json!({"steps":["v1+v2","v1"],"template":"Pear {c2}"}),
    ] {
        let (ctx, model) = script(vec![plan.clone(), plan]);
        assert!(
            for_document(&ctx, 0, "Calculate the combined count.", &docs, &bodies)
                .await
                .is_err()
        );
        assert_eq!(model.requests().len(), 2);
        assert!(
            model
                .requests()
                .iter()
                .all(|(_, q)| !q.system.contains("Independently check"))
        );
    }
}
