use std::sync::Arc;
use tokio::sync::mpsc;
use wingsuit_llm::fake::FakeLlm;
use wingsuit_llm::router::{LlmConfig, LlmRole, LlmRouter, ModelRef, Provider};
use wingsuit_llm::{
    Effort, LlmClient, LlmError, LlmEvent, LlmMessage, LlmRequest, LlmResponse, Part, Role,
    StopReason,
};

const ROLES: [LlmRole; 3] = [LlmRole::Plan, LlmRole::Deep, LlmRole::Reason];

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
        (LlmRole::Plan, "claude-haiku-5-5"),
        (LlmRole::Deep, "claude-haiku-5-5"),
        (LlmRole::Reason, "claude-opus-5-5"),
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
        c.plan,
        (anthropic("claude-haiku-5-5"), ollama("qwen3.5:9b"))
    );
    assert_eq!(
        c.deep,
        (
            anthropic("claude-haiku-5-5"),
            ollama("hf.co/prithivMLmods/Holo-3.1-9B-GGUF:Q4_K_M")
        )
    );
}

#[test]
fn local_pair_never_routes_to_the_cloud_client() {
    // Even a config that names Anthropic as the "local" provider must not reach the cloud client
    // while consent is off.
    let mut cfg = LlmConfig::default();
    cfg.plan.1 = ModelRef {
        provider: Provider::Anthropic,
        model: "claude-haiku-5-5".into(),
    };
    let (cloud, local) = (fake(), fake());
    let r = LlmRouter::new(cfg, Some(cloud.clone()), local.clone(), false);
    assert!(same(&r.pick(LlmRole::Plan).0, &local));
}

#[test]
fn config_round_trips_through_serde() {
    let mut c = LlmConfig::default();
    c.deep.0.model = "claude-fable-5-2".into();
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
        cached_tokens: 0,
        output_tokens: 4,
        answered_by: None,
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
            cached_tokens: 0,
            output_tokens: 1,
            answered_by: None,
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
    let (client, model) = r.pick(LlmRole::Plan);
    client.complete(&model, &request("x")).await.unwrap();
    assert_eq!(f.requests()[0].0, "qwen3.5:9b");
}

#[test]
fn plan_format_follows_the_active_provider_for_each_role() {
    let mut cfg = LlmConfig::default();
    cfg.plan.0.provider = Provider::Ollama;
    let local = fake();
    let r = LlmRouter::new(cfg, Some(fake()), local.clone(), true);
    assert!(r.uses_cloud_for(LlmRole::Deep));
    assert!(!r.uses_cloud_for(LlmRole::Plan));
    assert!(same(&r.pick(LlmRole::Plan).0, &local));
}

#[test]
fn choosing_haiku_for_hard_screens_keeps_cloud_effort_low() {
    let mut config = LlmConfig::default();
    let router = LlmRouter::new(config.clone(), Some(fake()), fake(), true);
    assert_eq!(router.deep_effort(), Some(Effort::Low));
    let local = LlmRouter::new(config.clone(), Some(fake()), fake(), false);
    assert_eq!(local.deep_effort(), None);
    config.deep.0.model = "claude-fable-5-2".into();
    let router = LlmRouter::new(config, Some(fake()), fake(), true);
    assert_eq!(router.deep_effort(), Some(Effort::High));
}

#[test]
fn the_reason_role_escalates_to_opus_in_the_cloud_and_to_the_local_planner_offline() {
    let c = LlmConfig::default();
    assert_eq!(c.reason.0.provider, Provider::Anthropic);
    assert_eq!(c.reason.0.model, "claude-opus-5-5");
    assert_eq!(c.reason.1, c.plan.1);
    let (cloud, local) = (fake(), fake());
    let online = LlmRouter::new(c.clone(), Some(cloud.clone()), local.clone(), true);
    let (client, model) = online.pick(LlmRole::Reason);
    assert!(same(&client, &cloud));
    assert_eq!(model, "claude-opus-5-5");
    assert!(online.uses_cloud_for(LlmRole::Reason));
    let offline = LlmRouter::new(c, Some(cloud.clone()), local.clone(), false);
    let (client, model) = offline.pick(LlmRole::Reason);
    assert!(same(&client, &local));
    assert_eq!(model, "qwen3.5:9b");
}

/// Offline, the reason model sees pictures only when it is also the screen-reading model.
#[test]
fn a_local_thinker_only_handles_images_when_selected_for_screen_reading() {
    let mut cfg = LlmConfig::default();
    cfg.reason.1.model = "think:4b".into();
    let local = LlmRouter::new(cfg.clone(), Some(fake()), fake(), false);
    assert_eq!(local.pick(LlmRole::Reason).1, "think:4b");
    assert!(!local.reason_sees());
    assert!(LlmRouter::new(cfg.clone(), Some(fake()), fake(), true).reason_sees());
    // The same local model in both roles sees pictures, whatever the cloud setting says.
    cfg.deep.1 = cfg.reason.1.clone();
    cfg.reason_sees = false;
    assert!(LlmRouter::new(cfg, None, fake(), false).reason_sees());
}

#[test]
fn a_saved_config_without_a_reason_role_still_loads() {
    let mut old = serde_json::to_value(LlmConfig::default()).unwrap();
    old.as_object_mut().unwrap().remove("reason");
    let loaded: LlmConfig = serde_json::from_value(old).unwrap();
    assert_eq!(loaded.reason, LlmConfig::default().reason);
}

/// A cloud slot may name another provider: `openrouter:…` goes to that provider's client,
/// without the prefix, and never to Anthropic's.
#[test]
fn a_prefixed_cloud_model_goes_to_its_providers_client() {
    let (claude, openrouter, local) = (fake(), fake(), fake());
    let mut cfg = LlmConfig::default();
    cfg.reason.0 = ModelRef::cloud("openrouter:google/gemini-3.5-flash");
    assert_eq!(cfg.reason.0.provider, Provider::Compat);
    assert_eq!(
        ModelRef::cloud("claude-opus-5-5").provider,
        Provider::Anthropic
    );
    let r = LlmRouter::new(cfg, Some(claude.clone()), local.clone(), true)
        .with_compat("openrouter", openrouter.clone());
    let (client, model) = r.pick(LlmRole::Reason);
    assert!(same(&client, &openrouter));
    assert_eq!(model, "google/gemini-3.5-flash");
    assert!(r.uses_cloud_for(LlmRole::Reason));
    // The other roles stay on Claude.
    let (client, _) = r.pick(LlmRole::Plan);
    assert!(same(&client, &claude));
}

/// Without that provider's key, or without consent, the role runs on this Mac.
#[test]
fn a_prefixed_cloud_model_without_its_client_or_consent_runs_locally() {
    let (claude, openrouter, local) = (fake(), fake(), fake());
    let mut cfg = LlmConfig::default();
    cfg.plan.0 = ModelRef::cloud("groq:openai/gpt-oss-120b");
    let r = LlmRouter::new(cfg.clone(), Some(claude.clone()), local.clone(), true)
        .with_compat("openrouter", openrouter.clone());
    let (client, model) = r.pick(LlmRole::Plan);
    assert!(same(&client, &local));
    assert_eq!(model, "qwen3.5:9b");
    assert!(!r.uses_cloud_for(LlmRole::Plan));
    let r = LlmRouter::new(cfg, Some(claude), local.clone(), false)
        .with_compat("groq", openrouter.clone());
    assert!(same(&r.pick(LlmRole::Plan).0, &local));
    assert!(!r.uses_cloud());
}

/// A provider other than Claude is enough for the cloud: no Claude sign-in needed.
#[test]
fn another_provider_alone_is_the_cloud() {
    let (grok, local) = (fake(), fake());
    let mut cfg = LlmConfig::default();
    for slot in [&mut cfg.plan, &mut cfg.deep, &mut cfg.reason] {
        slot.0 = ModelRef::cloud("xai:grok-fast");
    }
    let r = LlmRouter::new(cfg, None, local, true).with_compat("xai", grok.clone());
    assert!(r.uses_cloud());
    for role in [LlmRole::Plan, LlmRole::Deep, LlmRole::Reason] {
        assert!(same(&r.pick(role).0, &grok), "{role:?}");
    }
}

/// The account selects the client and stays out of the provider request.
#[test]
fn an_account_model_goes_to_that_accounts_client() {
    let (claude, primary, other, local) = (fake(), fake(), fake(), fake());
    let account = "openrouter#3f2b8c1e-9a4d-4e6f-b2a1-0c9d8e7f6a5b";
    let mut cfg = LlmConfig::default();
    cfg.plan.0 = ModelRef::cloud("openrouter:google/gemini-3.5-flash");
    cfg.reason.0 = ModelRef::cloud(&format!("{account}:google/gemini-3.5-flash"));
    assert_eq!(cfg.reason.0.provider, Provider::Compat);
    let r = LlmRouter::new(cfg, Some(claude.clone()), local, true)
        .with_compat("openrouter", primary.clone())
        .with_compat(account, other.clone());
    let (client, model) = r.pick(LlmRole::Plan);
    assert!(same(&client, &primary));
    assert_eq!(model, "google/gemini-3.5-flash");
    let (client, model) = r.pick(LlmRole::Reason);
    assert!(same(&client, &other));
    assert_eq!(model, "google/gemini-3.5-flash");
    // Without that account's client the role runs locally, never on the primary account.
    let mut cfg = LlmConfig::default();
    cfg.plan.0 = ModelRef::cloud("openrouter#0a1b:google/gemini-3.5-flash");
    let local = fake();
    let r =
        LlmRouter::new(cfg, Some(claude), local.clone(), true).with_compat("openrouter", primary);
    assert!(same(&r.pick(LlmRole::Plan).0, &local));
}

/// A Claude API model uses only its own key account, and runs locally when that account is missing.
#[test]
fn a_console_model_never_borrows_the_login_or_another_key() {
    let (login, key, local) = (fake(), fake(), fake());
    let mut cfg = LlmConfig::default();
    cfg.deep.0 = ModelRef::cloud("anthropic-api:claude-haiku-5-5");
    cfg.reason.0 = ModelRef::cloud("anthropic-api#missing:claude-haiku-5-5");
    let router = LlmRouter::new(cfg, Some(login.clone()), local.clone(), true)
        .with_account("anthropic-api", key.clone());
    assert!(same(&router.pick(LlmRole::Plan).0, &login));
    assert!(same(&router.pick(LlmRole::Deep).0, &key));
    assert!(same(&router.pick(LlmRole::Reason).0, &local));
}

/// An empty or invalid cloud slot never reaches Claude: it runs locally.
#[test]
fn an_empty_or_invalid_cloud_slot_never_goes_to_claude() {
    let slots = [
        "",
        " ",
        "openrouter#",
        "openrouter#a b:m",
        // An empty account id and a non-Claude model on the Claude API account.
        "anthropic-api#:claude-haiku-5-5",
        "anthropic-api:gpt",
        "nowhere:m",
        "openrouter:",
    ];
    for id in slots {
        let (claude, openrouter, local) = (fake(), fake(), fake());
        let mut cfg = LlmConfig::default();
        cfg.plan.0 = ModelRef::cloud(id);
        assert_eq!(cfg.plan.0.provider, Provider::Compat, "{id:?}");
        let r = LlmRouter::new(cfg, Some(claude.clone()), local.clone(), true)
            .with_compat("openrouter", openrouter);
        let (client, model) = r.pick(LlmRole::Plan);
        assert!(same(&client, &local), "{id:?}");
        assert_eq!(model, "qwen3.5:9b");
        assert!(!r.uses_cloud_for(LlmRole::Plan), "{id:?}");
    }
    // Claude's own suffixes stay Claude's.
    assert_eq!(
        ModelRef::cloud("claude-haiku-5-5:no-thinking").provider,
        Provider::Anthropic
    );
}

/// A local model server that lists `models` as `(name, reads images)`.
struct Listed(Vec<(&'static str, bool)>);

#[async_trait::async_trait]
impl LlmClient for Listed {
    async fn models(&self) -> Result<Vec<wingsuit_llm::compat::ListedModel>, LlmError> {
        let model = |(id, vision): &(&str, bool)| wingsuit_llm::compat::ListedModel {
            id: (*id).into(),
            vision: *vision,
            ..Default::default()
        };
        Ok(self.0.iter().map(model).collect())
    }

    async fn complete(&self, _: &str, _: &LlmRequest) -> Result<LlmResponse, LlmError> {
        Err(LlmError::NoCredentials)
    }

    async fn stream(
        &self,
        _: &str,
        _: &LlmRequest,
        _: mpsc::Sender<LlmEvent>,
    ) -> Result<LlmResponse, LlmError> {
        Err(LlmError::NoCredentials)
    }

    fn provider(&self) -> &'static str {
        "ollama"
    }
}

/// The models `on_this_mac` gives each of `ROLES` when `installed` is what Ollama lists.
async fn taken_over(installed: &[(&'static str, bool)], pictured: bool) -> Option<Vec<String>> {
    let mut cfg = LlmConfig::default();
    cfg.plan.1.model = "writer:4b".into();
    cfg.deep.1.model = "eyes".into();
    cfg.reason.1.model = "thinker:4b".into();
    let local = Arc::new(Listed(installed.to_vec()));
    let r = LlmRouter::new(cfg, Some(fake()), local, true);
    let here = r.on_this_mac(LlmRole::Plan, pictured).await?;
    assert!(!here.uses_cloud());
    Some(ROLES.map(|role| here.pick(role).1).to_vec())
}

#[tokio::test]
async fn a_takeover_uses_only_chosen_models_that_are_installed() {
    let both = [("eyes:latest", true), ("writer:4b", false)];
    let expect = ["writer:4b", "eyes", "writer:4b"].map(String::from);
    assert_eq!(taken_over(&both, true).await.unwrap(), expect);
    // One model that is installed takes every job.
    let one = [("thinker:4b", true)];
    assert_eq!(taken_over(&one, true).await.unwrap(), ["thinker:4b"; 3]);
    // A model the user never chose is not used.
    assert_eq!(taken_over(&[("other:4b", true)], false).await, None);
}

#[tokio::test]
async fn a_pictured_turn_needs_a_local_model_that_reads_images() {
    let blind = [("writer:4b", false)];
    assert_eq!(taken_over(&blind, true).await, None);
    assert_eq!(taken_over(&blind, false).await.unwrap(), ["writer:4b"; 3]);
}

#[tokio::test]
async fn a_role_already_on_this_mac_has_nothing_to_take_over() {
    let local = Arc::new(Listed(vec![("qwen3.5:9b", true)]));
    let r = LlmRouter::new(LlmConfig::default(), Some(fake()), local, false);
    assert!(r.on_this_mac(LlmRole::Plan, false).await.is_none());
}
