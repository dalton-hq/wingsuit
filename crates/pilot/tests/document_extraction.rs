//! Ordered factual queries over synthetic sources. No desktop access.
mod common;

use common::*;
use serde_json::{Value, json};
use std::sync::Arc;
use wingsuit_hands::fake::DriverCall;
use wingsuit_llm::{fake::FakeLlm, router::LlmRouter};
use wingsuit_pilot::{config::PilotConfig, step::StepOutcome};
use wingsuit_proto::screen::WindowSnapshot;

const ASK: &str = "Look through the transit log. Which was the first shipment delivered somewhere other than its assigned address? Give me just the carrier, then the assigned city, then the delivery city.";
const LOG: &str = "Shipment history\nOsprey advertised Paris, but the order for Turin went to Turin.\nAlder was scheduled for Milan. The package arrived in Bremen.\nFlint was scheduled for Oslo and arrived in Riga.";

fn document(title: &str, text: &str) -> WindowSnapshot {
    let mut body = el(1, "AXTextArea", "Document", r(10., 40.));
    body.value = Some(text.to_owned());
    WindowSnapshot {
        info: info(VAULT, "TextEdit", "com.apple.TextEdit", title, false),
        elements: vec![body],
        t_ns: 1,
    }
}
fn harness(title: &str, body: &str, router: Arc<LlmRouter>) -> P {
    let fake = mail_driver();
    fake.add_window(document(title, body));
    let (_tx, rx) = tokio::sync::watch::channel(router);
    llm_pilot_harness(fake, picker(&[]), PilotConfig::default(), rx)
}

fn scripted(replies: &[Value]) -> (P, Arc<FakeLlm>) {
    let llm = Arc::new(FakeLlm::new(
        replies.iter().map(|r| end_turn(&r.to_string())).collect(),
    ));
    (
        harness(
            "transit-log.txt",
            LOG,
            llm_router(llm.clone(), llm.clone(), true),
        ),
        llm,
    )
}

fn table() -> Value {
    json!({
        "operator": "different", "positions": [2, 3],
        "records": [
            {"line":1,"state":"context","quote":"Shipment history","values":[]},
            {"line":2,"state":"candidate","quote":"Osprey advertised Paris, but the order for Turin went to Turin.","values":["Osprey","Turin","Turin"]},
            {"line":3,"state":"candidate","quote":"Alder was scheduled for Milan. The package arrived in Bremen.","values":["Alder","Milan","Bremen"]},
            {"line":4,"state":"candidate","quote":"Flint was scheduled for Oslo and arrived in Riga.","values":["Flint","Oslo","Riga"]},
        ]
    })
}

fn untouched(p: &P) {
    assert_eq!(snapshots_of(&p.fake, MAIL), 0);
    assert!(
        p.fake
            .calls()
            .iter()
            .all(|call| matches!(call, DriverCall::ListWindows | DriverCall::Snapshot { .. }))
    );
}

struct SlowReader(FakeLlm);

#[async_trait::async_trait]
impl wingsuit_llm::LlmClient for SlowReader {
    async fn complete(
        &self,
        model: &str,
        req: &wingsuit_llm::LlmRequest,
    ) -> Result<wingsuit_llm::LlmResponse, wingsuit_llm::LlmError> {
        let response = self.0.complete(model, req).await?;
        tokio::time::sleep(std::time::Duration::from_millis(90)).await;
        Ok(response)
    }

    async fn stream(
        &self,
        model: &str,
        req: &wingsuit_llm::LlmRequest,
        _: tokio::sync::mpsc::Sender<wingsuit_llm::LlmEvent>,
    ) -> Result<wingsuit_llm::LlmResponse, wingsuit_llm::LlmError> {
        self.complete(model, req).await
    }

    fn provider(&self) -> &'static str {
        "fake"
    }
}

#[tokio::test(start_paused = true)]
async fn a_record_correction_gets_its_own_read_budget_within_the_overall_deadline() {
    for (per_call, total, calls, succeeds) in [
        (120, 300, 2, true),
        (60, 300, 1, false),
        (120, 140, 2, false),
    ] {
        let mut incomplete = table();
        incomplete["records"].as_array_mut().unwrap().pop();
        let llm = Arc::new(SlowReader(FakeLlm::new(vec![
            end_turn(&incomplete.to_string()),
            end_turn(&table().to_string()),
        ])));
        let (_tx, rx) = tokio::sync::watch::channel(llm_router(llm.clone(), llm.clone(), true));
        let fake = mail_driver();
        fake.add_window(document("transit-log.txt", LOG));
        let mut cfg = PilotConfig::default();
        cfg.drive.cloud_ms = 125;
        cfg.drive.cloud_calculation_ms = per_call;
        cfg.drive.cloud_total_ms = total;
        let p = llm_pilot_harness(fake, picker(&[]), cfg, rx);
        type_in(&p, ASK).await;
        idle(&p).await;
        untouched(&p);
        assert_eq!(llm.0.requests().len(), calls);
        let status = status(&p);
        assert!(
            match status.outcomes.as_slice() {
                [(_, StepOutcome::Answered { text })] => succeeds && text == "Alder, Milan, Bremen",
                [(_, StepOutcome::Failed(reason))] => !succeeds && reason.contains("too long"),
                _ => false,
            },
            "{:?}",
            status.outcomes
        );
    }
}

async fn verify(p: &P, question: &str, expected: &str) {
    type_in(p, question).await;
    idle(p).await;
    untouched(p);
    assert!(
        matches!(status(p).outcomes.as_slice(), [(_, StepOutcome::Answered{text})] if text == expected),
        "{:?}",
        status(p).outcomes
    );
}

#[tokio::test(start_paused = true)]
async fn ordered_answers_come_from_verified_records_without_a_second_call_or_extra_text() {
    for (question, expected) in [
        (ASK.to_owned(), "Alder, Milan, Bremen"),
        (ASK.replace("first", "last"), "Flint, Oslo, Riga"),
    ] {
        let (p, llm) = scripted(&[table()]);
        verify(&p, &question, expected).await;
        let requests = llm.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].1.effort, Some(wingsuit_llm::Effort::Low));
        assert!(requests[0].1.json_schema.as_ref().unwrap()["properties"]["records"].is_object());
        assert!(!format!("{requests:?}").contains("Re: Thursday"));
    }
}

#[tokio::test(start_paused = true)]
async fn a_real_quote_under_a_false_answer_does_not_count_as_evidence() {
    let plausible = json!({"answer":"Osprey, Paris, Turin","evidence":["Osprey advertised Paris, but the order for Turin went to Turin."]});
    let (p, llm) = scripted(&[plausible, table()]);
    verify(&p, ASK, "Alder, Milan, Bremen").await;
    assert_eq!(llm.requests().len(), 2);
}

#[tokio::test(start_paused = true)]
async fn an_incidental_value_and_an_ambiguous_repeated_role_require_reexamination() {
    let mut wrong = table();
    wrong["records"][1]["values"] = json!(["Osprey", "Paris", "Turin"]);
    let (p, llm) = scripted(&[wrong, table()]);
    verify(&p, ASK, "Alder, Milan, Bremen").await;
    assert_eq!(llm.requests().len(), 2);
}

#[tokio::test(start_paused = true)]
async fn another_field_order_and_a_plain_factual_request_keep_their_requested_formats() {
    let mut result = table();
    result["positions"] = json!([1, 2]);
    for row in result["records"].as_array_mut().unwrap().iter_mut().skip(1) {
        row["values"].as_array_mut().unwrap().rotate_left(1);
    }
    let (p, _) = scripted(&[result]);
    verify(&p, "Review the transit log. Which delivery first differed from its order? Reply with the assigned city, delivery city and carrier, one per line.", "Milan\nBremen\nAlder").await;

    let mut result = table();
    result["operator"] = json!("filter");
    result["positions"] = json!([]);
    for row in result["records"].as_array_mut().unwrap().iter_mut().skip(1) {
        row["values"].as_array_mut().unwrap().truncate(1);
    }
    let (p, _) = scripted(&[result]);
    verify(
        &p,
        "Look through the transit log. Which carrier delivered first?",
        "Osprey",
    )
    .await;
}

#[tokio::test(start_paused = true)]
async fn missing_or_unsupported_ordered_facts_cannot_succeed_or_retry_forever() {
    for failure in 0..7 {
        let mut bad = table();
        match failure {
            0 => {
                bad["records"].as_array_mut().unwrap().remove(1);
            }
            1 => bad["records"][2]["values"][2] = json!("Riga"),
            2 => bad["records"][1]["state"] = json!("unknown"),
            3 => bad["records"][2]["values"][0] = json!("Ald"),
            4 => bad["records"][1]["quote"] = json!("Unrelated note"),
            5 => bad["records"][2]["values"] = json!(["Alder", "Milan"]),
            6 => bad["records"][2]["line"] = json!(2),
            _ => unreachable!(),
        };
        let (p, llm) = scripted(&[bad.clone(), bad, table()]);
        type_in(&p, ASK).await;
        idle(&p).await;
        untouched(&p);
        assert_eq!(llm.requests().len(), 2, "case {failure}");
        assert!(
            matches!(
                status(&p).outcomes.as_slice(),
                [(_, StepOutcome::Failed(_))]
            ),
            "{failure}: {:?}",
            status(&p).outcomes
        );
    }
}

#[tokio::test(start_paused = true)]
async fn no_frontmost_substitution_for_missing_logs_or_reports() {
    for question in [
        ASK.to_string(),
        ASK.replace("transit log", "transit report"),
        ASK.replace("transit log", "transit journal"),
    ] {
        let model = Arc::new(FakeLlm::new(vec![]));
        let p = harness(
            "transit.txt",
            LOG,
            llm_router(model.clone(), model.clone(), true),
        );
        type_in(&p, &question).await;
        idle(&p).await;
        untouched(&p);
        assert_eq!(snapshots_of(&p.fake, VAULT), 0);
        assert!(model.requests().is_empty());
    }
}

/// The two inputs are fixed synthetic records, always served by the fake driver.
#[tokio::test]
#[ignore = "calls Anthropic with synthetic source text only"]
async fn cloud_extracts_ordered_facts_from_synthetic_records() {
    use wingsuit_llm::{
        LlmClient, LlmError, LlmEvent, LlmRequest, LlmResponse, anthropic::AnthropicClient,
        credentials, router::LlmConfig,
    };
    struct Synthetic(AnthropicClient);
    #[async_trait::async_trait]
    impl LlmClient for Synthetic {
        async fn complete(&self, model: &str, req: &LlmRequest) -> Result<LlmResponse, LlmError> {
            assert!(req.json_schema.as_ref().unwrap()["properties"]["records"].is_object());
            let reply = self.0.complete(model, req).await?;
            println!(
                "{model} {:?} {} tokens: {}",
                reply.stop,
                reply.output_tokens,
                reply.text.chars().take(2500).collect::<String>()
            );
            Ok(reply)
        }
        async fn stream(
            &self,
            model: &str,
            req: &LlmRequest,
            _: tokio::sync::mpsc::Sender<LlmEvent>,
        ) -> Result<LlmResponse, LlmError> {
            self.complete(model, req).await
        }
        fn provider(&self) -> &'static str {
            self.0.provider()
        }
    }
    let credential = tokio::task::spawn_blocking(credentials::resolve)
        .await
        .unwrap()
        .expect("Anthropic credential");
    let client = AnthropicClient::new(
        url::Url::parse("https://api.anthropic.com").unwrap(),
        credential,
        false,
    );
    let router = Arc::new(LlmRouter::new(
        LlmConfig::default(),
        Some(Arc::new(Synthetic(client))),
        Arc::new(FakeLlm::new(vec![])),
        true,
    ));
    let mut failed = vec![];
    for (file, question, src, expected) in [
        (
            "playtest-log.txt",
            "Look through the playtest log. Where did I first land at the wrong checkpoint after a reload? Give me just the level name, then the expected checkpoint, then the checkpoint I landed at.",
            "Playtest notes, in session order\nDrift Bay was fine. Saved at the Jetty and reloaded there.\nStone Mill flashed Cellar on the map, but the Loft save put me right back in the Loft.\nIn Glass Marsh I made a save at Reed Gate. I reloaded and found myself over at Old Ferry.\nLater in Cloud Pass the Bell Tower save dropped me at Wind Farm on reload.\n",
            "Glass Marsh, Reed Gate, Old Ferry",
        ),
        ("transit-log.txt", ASK, LOG, "Alder, Milan, Bremen"),
    ] {
        let p = harness(file, src, router.clone());
        type_in(&p, question).await;
        idle(&p).await;
        untouched(&p);
        if !matches!(status(&p).outcomes.as_slice(), [(_, StepOutcome::Answered{text})] if text == expected)
        {
            failed.push(status(&p).outcomes);
        }
    }
    assert!(failed.is_empty(), "{failed:?}");
}
