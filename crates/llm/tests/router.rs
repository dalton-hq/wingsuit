use std::sync::Arc;
use tokio::sync::mpsc;
use wingsuit_llm::fake::FakeLlm;
use wingsuit_llm::router::{LlmConfig, LlmRole, LlmRouter, ModelRef, Provider};
use wingsuit_llm::{
    Effort, LlmClient, LlmError, LlmEvent, LlmMessage, LlmRequest, LlmResponse, Part, Role,
    StopReason,
};

const ROLES: [LlmRole; 3] = [LlmRole::Compose, LlmRole::Plan, LlmRole::Deep];

fn fake() -> Arc<dyn LlmClient> {
    Arc::new(FakeLlm::new(vec![]))
}

fn same(a: &Arc<dyn LlmClient>, b: &Arc<dyn LlmClient>) -> bool {
    Arc::ptr_eq(a, b)
}

#[test]
fn local_when_no_consent() {
    let (cloud, local) = (fake(), fake());
    let r = LlmRouter::new(
        LlmConfig::default(),
        Some(cloud.clone()),
        local.clone(),
        false,
    );
    for role in ROLES {
        let (client, model) = r.pick(role);
        assert!(same(&client, &local), "{role:?}");
        assert!(!same(&client, &cloud));
        assert!(
            model == "qwen3.5:9b" || model.starts_with("hf.co/"),
            "{model}"
        );
    }
}

#[test]
fn cloud_when_consented_and_client() {
    let (cloud, local) = (fake(), fake());
    let r = LlmRouter::new(
        LlmConfig::default(),
        Some(cloud.clone()),
        local.clone(),
        true,
    );
    let expect = [
        (LlmRole::Compose, "claude-haiku-5-5"),
        (LlmRole::Plan, "claude-opus-5-5"),
        (LlmRole::Deep, "claude-fable-5-2"),
    ];
    for (role, model) in expect {
        let (client, m) = r.pick(role);
        assert!(same(&client, &cloud), "{role:?}");
        assert_eq!(m, model);
    }
}

#[test]
fn local_when_consented_but_no_client() {
    let local = fake();
    let r = LlmRouter::new(LlmConfig::default(), None, local.clone(), true);
    for role in ROLES {
        let (client, model) = r.pick(role);
        assert!(same(&client, &local), "{role:?}");
        assert!(!model.starts_with("claude-"), "{model}");
    }
}

#[test]
fn defaults_match_constraints() {
    let c = LlmConfig::default();
    let anthropic = |m: &str| ModelRef {
        provider: Provider::Anthropic,
        model: m.into(),
    };
    let ollama = |m: &str| ModelRef {
        provider: Provider::Ollama,
        model: m.into(),
    };
    assert_eq!(
        c.compose,
        (anthropic("claude-haiku-5-5"), ollama("qwen3.5:9b"))
    );
    assert_eq!(c.plan, (anthropic("claude-opus-5-5"), ollama("qwen3.5:9b")));
    assert_eq!(
        c.deep,
        (
            anthropic("claude-fable-5-2"),
            ollama("hf.co/prithivMLmods/Holo-3.1-9B-GGUF:Q4_K_M")
        )
    );
}

#[test]
fn local_pair_never_routes_to_the_cloud_client() {
    // Even a config that names Anthropic as the "local" provider must not reach the cloud client
    // while consent is off.
    let mut cfg = LlmConfig::default();
    cfg.compose.1 = ModelRef {
        provider: Provider::Anthropic,
        model: "claude-haiku-5-5".into(),
    };
    let (cloud, local) = (fake(), fake());
    let r = LlmRouter::new(cfg, Some(cloud.clone()), local.clone(), false);
    assert!(same(&r.pick(LlmRole::Compose).0, &local));
}

#[test]
fn config_round_trips_through_serde() {
    let c = LlmConfig::default();
    let json = serde_json::to_string(&c).unwrap();
    assert!(
        json.contains("claude-fable-5-2") && json.contains(r#""provider":"anthropic""#),
        "{json}"
    );
    assert_eq!(serde_json::from_str::<LlmConfig>(&json).unwrap(), c);
}

// ---- FakeLlm -------------------------------------------------------------------------------

fn ok(text: &str) -> Result<LlmResponse, LlmError> {
    Ok(LlmResponse {
        text: text.into(),
        stop: StopReason::EndTurn,
        input_tokens: 3,
        output_tokens: 4,
    })
}

fn request(text: &str) -> LlmRequest {
    LlmRequest {
        system: "sys".into(),
        messages: vec![LlmMessage {
            role: Role::User,
            parts: vec![Part::Text(text.into())],
        }],
        max_tokens: 64,
        effort: Some(Effort::Low),
        json_schema: None,
    }
}

#[tokio::test]
async fn fake_returns_scripted_responses_in_order_and_records_requests() {
    let f = FakeLlm::new(vec![ok("one"), Err(LlmError::Timeout), ok("three")]);
    assert_eq!(f.complete("m1", &request("a")).await.unwrap().text, "one");
    assert_eq!(
        f.complete("m2", &request("b")).await.unwrap_err(),
        LlmError::Timeout
    );
    let (tx, _rx) = mpsc::channel(8);
    assert_eq!(
        f.stream("m3", &request("c"), tx).await.unwrap().text,
        "three"
    );

    let reqs = f.requests();
    assert_eq!(
        reqs.iter().map(|(m, _)| m.as_str()).collect::<Vec<_>>(),
        ["m1", "m2", "m3"]
    );
    assert_eq!(reqs[2].1, request("c"));
    assert_eq!(f.provider(), "fake");
    // Exhausted script is an error, not a panic.
    assert!(matches!(
        f.complete("m4", &request("d")).await,
        Err(LlmError::Http(_))
    ));
    assert_eq!(f.requests().len(), 4);
}

#[tokio::test]
async fn fake_streams_in_four_char_deltas() {
    let f = FakeLlm::new(vec![ok("Count me in for Friday!")]);
    let (tx, mut rx) = mpsc::channel(16);
    let res = f.stream("m", &request("x"), tx).await.unwrap();
    let mut deltas = Vec::new();
    while let Some(LlmEvent::TextDelta(d)) = rx.recv().await {
        deltas.push(d);
    }
    assert_eq!(deltas, ["Coun", "t me", " in ", "for ", "Frid", "ay!"]);
    assert_eq!(res.text, "Count me in for Friday!");
    assert_eq!((res.input_tokens, res.output_tokens), (3, 4));
}

#[tokio::test]
async fn fake_chunks_by_characters_not_bytes() {
    let f = FakeLlm::new(vec![ok("héllo wörld 日本語")]);
    let (tx, mut rx) = mpsc::channel(16);
    f.stream("m", &request("x"), tx).await.unwrap();
    let mut deltas = Vec::new();
    while let Some(LlmEvent::TextDelta(d)) = rx.recv().await {
        deltas.push(d);
    }
    assert_eq!(deltas, ["héll", "o wö", "rld ", "日本語"]);
}

#[tokio::test]
async fn fake_mimics_real_clients_on_refusal() {
    let refusal = || {
        Ok(LlmResponse {
            text: "Sure, here is".into(),
            stop: StopReason::Refusal(Some("no".into())),
            input_tokens: 1,
            output_tokens: 1,
        })
    };
    let f = FakeLlm::new(vec![refusal(), refusal()]);
    assert_eq!(
        f.complete("m", &request("x")).await.unwrap_err(),
        LlmError::Refused(Some("no".into()))
    );
    // Streaming: the deltas go out first, then the error, like the Anthropic client.
    let (tx, mut rx) = mpsc::channel(16);
    let err = f.stream("m", &request("x"), tx).await.unwrap_err();
    assert_eq!(err, LlmError::Refused(Some("no".into())));
    assert_eq!(rx.recv().await, Some(LlmEvent::TextDelta("Sure".into())));
}

#[tokio::test]
async fn fake_is_usable_as_a_trait_object_through_the_router() {
    let f = Arc::new(FakeLlm::new(vec![ok("hi")]));
    let r = LlmRouter::new(LlmConfig::default(), None, f.clone(), false);
    let (client, model) = r.pick(LlmRole::Compose);
    client.complete(&model, &request("x")).await.unwrap();
    assert_eq!(f.requests()[0].0, "qwen3.5:9b");
}
