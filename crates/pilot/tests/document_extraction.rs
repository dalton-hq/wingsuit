//! Ordered factual queries over synthetic sources. No desktop access.
mod common;

use common::*;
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

fn untouched(p: &P) {
    assert_eq!(snapshots_of(&p.fake, MAIL), 0);
    assert!(
        p.fake
            .calls()
            .iter()
            .all(|call| matches!(call, DriverCall::ListWindows | DriverCall::Snapshot { .. }))
    );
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
