//! The drive schema compiles on the cloud models that plan with it. Live: calls Anthropic with
//! the signed-in credential, a few tokens a model. Run with `cargo test -- --ignored`.
//!
//! Live 2026-12-18: two drag kinds took the union to 16, and every reasoning turn failed with
//! "400: The compiled grammar is too large". The hermetic tests count variants; only the API
//! knows what it will compile.

use wingsuit_llm::anthropic::AnthropicClient;
use wingsuit_llm::{Effort, LlmClient, LlmMessage, LlmRequest, Part, Role, credentials};

async fn client() -> AnthropicClient {
    let credential = tokio::task::spawn_blocking(credentials::resolve)
        .await
        .ok()
        .flatten()
        .expect("signed in to Anthropic (ant auth login, or ANTHROPIC_API_KEY)");
    AnthropicClient::new(
        url::Url::parse("https://api.anthropic.com").unwrap(),
        credential,
        false,
    )
}

/// Whether `model` takes `schema` as its output format. `Err` carries the API's refusal.
async fn compiles(
    client: &AnthropicClient,
    model: &str,
    schema: serde_json::Value,
) -> Result<(), String> {
    let req = LlmRequest {
        system: "Answer with one turn: no actions, done true.".into(),
        messages: vec![LlmMessage {
            role: Role::User,
            parts: vec![Part::Text("Nothing to do.".into())],
        }],
        max_tokens: 256,
        effort: Some(Effort::Low),
        json_schema: Some(schema),
    };
    client
        .complete(model, &req)
        .await
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[tokio::test]
#[ignore = "live: calls Anthropic"]
async fn the_drive_schema_compiles_on_the_claude_models() {
    let client = client().await;
    for model in ["claude-opus-5-5", "claude-sonnet-5-5", "claude-haiku-5-5"] {
        let got = compiles(&client, model, wingsuit_pilot::drive::drive_schema()).await;
        assert!(got.is_ok(), "{model}: {got:?}");
    }
}
