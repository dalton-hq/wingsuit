//! Synthetic, named documents with unrelated content in front.
use super::*;

const TIMINGS: &str = "How did cold start time change between the baseline doc and the candidate doc? Give me the old and new times in milliseconds.";
const POLICY: &str = "Read the mandate doc and the projections doc. Which hiring scenario clears the board's runway floor using existing cash? Give me just the winning name, its runway and the board minimum in months.";

fn documents(question: &str) -> Arc<FakeDriver> {
    let f = mail_driver();
    let (first, second) = if question == TIMINGS {
        (
            doc(
                EAST,
                "baseline-benchmark.txt",
                "Build 820\nCold start 187 ms\nWarm start 72 ms\nFirst render 121 ms\n",
            ),
            doc(
                WEST,
                "candidate-benchmark.txt",
                "Build 821\nFirst render 119 ms\nWarm start 65 ms\nCold start 346 ms\n",
            ),
        )
    } else {
        (
            doc(
                EAST,
                "mandate.txt",
                "Board hiring mandate\nA qualifying scenario must retain at least 18 months of runway using existing cash alone.\nExclude uncommitted bridge financing.\n",
            ),
            doc(
                WEST,
                "projections.txt",
                "Hiring projections\nAspen retains 27 months with bridge financing and 14 months on existing cash.\nCypress retains 21 months on existing cash.\nBirch retains 16 months on existing cash.\n",
            ),
        )
    };
    f.add_window(first);
    f.add_window(second);
    f
}

#[tokio::test(start_paused = true)]
async fn a_change_question_is_a_read_even_when_the_metric_is_called_times() {
    let (p, model) = task_model_driver(
        documents(TIMINGS),
        r#"{"answer":"Cold start increased from 187 ms to 346 ms.","evidence":["Cold start 187 ms","Cold start 346 ms"]}"#,
    );
    type_in(&p, TIMINGS).await;
    idle(&p).await;
    assert!(answer(&p).contains("187 ms to 346 ms"));
    assert_eq!(model.requests().len(), 1);
    untouched(&p);
}

#[tokio::test(start_paused = true)]
async fn attributive_units_in_a_grounded_answer_keep_the_number() {
    let (p, model) = task_model_driver(
        documents(POLICY),
        r#"{"answer":"Cypress has 21 months of runway, above the 18-month minimum.","evidence":["at least 18 months","Cypress retains 21 months on existing cash."]}"#,
    );
    type_in(&p, POLICY).await;
    idle(&p).await;
    assert!(answer(&p).contains("18-month minimum"));
    assert_eq!(model.requests().len(), 1);
    untouched(&p);
}

#[tokio::test(start_paused = true)]
async fn attributive_units_never_license_a_different_number_or_measure() {
    for report in [
        "Cypress meets the 18-year minimum.",
        "Cypress meets the -18-month minimum.",
        "Cypress meets the 8-month minimum.",
        "Cypress meets the 18-21 month target.",
        "Cypress meets the 18-month minimum with 24 months of runway.",
    ] {
        let response = serde_json::json!({"answer":report, "evidence":["at least 18 months","Cypress retains 21 months"]});
        let (p, _) = task_model_driver(documents(POLICY), &response.to_string());
        type_in(&p, POLICY).await;
        idle(&p).await;
        no_answer(&p);
    }
}

// Opt in explicitly. Only the two constant questions and synthetic file
// contents above are given to this client. The desktop is always fake.
#[tokio::test]
#[ignore = "makes paid Anthropic requests with synthetic document text"]
async fn cloud_model_compares_synthetic_reports() {
    use wingsuit_llm::{
        LlmClient, LlmError, LlmEvent, LlmRequest, LlmResponse,
        anthropic::AnthropicClient,
        credentials,
        router::{LlmConfig, LlmRouter},
    };
    struct Synthetic(AnthropicClient);
    #[async_trait::async_trait]
    impl LlmClient for Synthetic {
        async fn complete(&self, model: &str, req: &LlmRequest) -> Result<LlmResponse, LlmError> {
            let result = self.0.complete(model, req).await?;
            println!(
                "Synthetic report ({model}): {}",
                result.text.chars().take(900).collect::<String>()
            );
            Ok(result)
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
    for prompt in [POLICY, TIMINGS] {
        let (_tx, rx) = tokio::sync::watch::channel(router.clone());
        let p = llm_pilot_harness(documents(prompt), picker(&[]), PilotConfig::default(), rx);
        type_in(&p, prompt).await;
        idle(&p).await;
        untouched(&p);
        let ok = match status(&p).outcomes.as_slice() {
            [(_, StepOutcome::Answered { text })] if prompt == POLICY => {
                text.to_lowercase().contains("cypress")
                    && text.contains("21")
                    && text.contains("18")
            }
            [(_, StepOutcome::Answered { text })] => text
                .split_once("187")
                .is_some_and(|(_, rest)| rest.contains("346")),
            _ => false,
        };
        if !ok {
            failed.push(status(&p).outcomes);
        }
    }
    assert!(failed.is_empty(), "{failed:?}");
}
