use async_trait::async_trait;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;
use wingsuit_llm::compat::ListedModel;
use wingsuit_llm::fake::FakeLlm;
use wingsuit_llm::router::{LlmConfig, LlmRole, LlmRouter, ModelRef};
use wingsuit_llm::{
    LlmClient, LlmError, LlmEvent, LlmMessage, LlmRequest, LlmResponse, Part, Role, StopReason,
};
use wingsuit_trace::{MemorySink, Tracer};

struct Vendor {
    name: &'static str,
    models: Vec<ListedModel>,
    calls: FakeLlm,
}

#[async_trait]
impl LlmClient for Vendor {
    fn provider(&self) -> &'static str {
        self.name
    }

    async fn models(&self) -> Result<Vec<ListedModel>, LlmError> {
        Ok(self.models.clone())
    }

    async fn complete(&self, model: &str, req: &LlmRequest) -> Result<LlmResponse, LlmError> {
        self.calls.complete(model, req).await
    }

    async fn stream(
        &self,
        model: &str,
        req: &LlmRequest,
        tx: mpsc::Sender<LlmEvent>,
    ) -> Result<LlmResponse, LlmError> {
        self.calls.stream(model, req, tx).await
    }
}

fn vendor(
    name: &'static str,
    ids: &[&str],
    answers: Vec<Result<LlmResponse, LlmError>>,
) -> Arc<Vendor> {
    Arc::new(Vendor {
        name,
        models: ids
            .iter()
            .map(|id| ListedModel {
                id: id.to_string(),
                name: id.to_string(),
                vision: true,
                ..Default::default()
            })
            .collect(),
        calls: FakeLlm::new(answers),
    })
}

fn busy() -> Result<LlmResponse, LlmError> {
    Err(LlmError::Status(503, "secret server details".into()))
}

fn success() -> Result<LlmResponse, LlmError> {
    Ok(LlmResponse {
        text: "ok".into(),
        stop: StopReason::EndTurn,
        input_tokens: 1,
        output_tokens: 1,
        answered_by: None,
    })
}

fn request() -> LlmRequest {
    LlmRequest {
        system: "".into(),
        messages: vec![LlmMessage {
            role: Role::User,
            parts: vec![Part::ImagePng(vec![1])],
        }],
        max_tokens: 64,
        effort: None,
        json_schema: None,
    }
}

fn router(first: Arc<Vendor>, second: Arc<Vendor>, sink: Arc<MemorySink>) -> LlmRouter {
    let mut cfg = LlmConfig::default();
    cfg.deep.0 = ModelRef::cloud("gemini:first");
    cfg.backup = Some(ModelRef::cloud("gemini:backup"));
    LlmRouter::new(cfg, None, Arc::new(FakeLlm::new(vec![])), true)
        .with_compat(first.name, first)
        .with_compat(second.name, second)
        .with_failover(Tracer::new("run", sink))
}

#[tokio::test(start_paused = true)]
async fn tries_another_vendor_before_the_same_vendor_backup_and_traces_each_call() {
    for stream in [true, false] {
        let a = vendor("gemini", &["first", "backup"], vec![busy(), success()]);
        let b = vendor("openai", &["other"], vec![busy()]);
        let sink = Arc::new(MemorySink::new());
        let r = router(a, b, sink.clone());
        let (client, model) = r.pick_for(LlmRole::Deep, 7, "A");
        let (tx, _rx) = mpsc::channel(64);
        let result = if stream {
            client.stream(&model, &request(), tx).await
        } else {
            client.complete(&model, &request()).await
        };
        assert_eq!(result.unwrap().answered_by.as_deref(), Some("backup"));
        let spans = sink.spans();
        assert_eq!(spans.len(), 3);
        for (i, expected) in ["first", "other", "backup"].iter().enumerate() {
            let span = &spans[i];
            assert_eq!(span.name, "llm.attempt");
            assert_eq!(span.utterance, Some(7));
            assert_eq!(span.agent.as_deref(), Some("A"));
            assert_eq!(span.attrs["model"], *expected);
            assert_eq!(span.attrs["attempt"], i + 1);
            assert_eq!(span.attrs["request_id"], spans[0].attrs["request_id"]);
            assert!(!span.attrs.to_string().contains("secret"));
        }
        assert_eq!(spans[0].attrs["status"], 503);
        assert_eq!(spans[2].attrs["outcome"], "success");
    }
}

#[tokio::test(start_paused = true)]
async fn selected_only_never_retries_unselected_models_even_after_exhaustion() {
    for stream in [true, false] {
        let a = vendor(
            "gemini",
            &["first", "backup", "extra"],
            vec![busy(), success(), busy(), success()],
        );
        let b = vendor("openai", &["other"], vec![success()]);
        let r = router(a.clone(), b.clone(), Arc::new(MemorySink::new())).retry_selected_only(true);
        let (client, model) = r.pick(LlmRole::Deep);
        let call = || async {
            let (tx, _rx) = mpsc::channel(64);
            if stream {
                client.stream(&model, &request(), tx).await
            } else {
                client.complete(&model, &request()).await
            }
        };
        assert_eq!(call().await.unwrap().answered_by.as_deref(), Some("backup"));
        assert!(matches!(call().await, Err(LlmError::Unavailable(_))));
        assert_eq!(a.calls.requests().len(), 3);
        assert!(b.calls.requests().is_empty());
    }
}

/// Keep the screenshot when the named backup is the busy vision model itself.
#[tokio::test(start_paused = true)]
async fn a_busy_vision_model_hands_the_picture_to_another_provider() {
    // Both overload and rate limits should keep the original image.
    for status in [503, 429] {
        let error = LlmError::Status(status, "busy".into());
        let first = vendor("gemini", &["first"], vec![Err(error)]);
        let other = vendor("openai", &["other"], vec![success()]);
        // Only the connected provider has a different vision model.
        let mut cfg = LlmConfig::default();
        cfg.deep.0 = ModelRef::cloud("gemini:first");
        cfg.backup = Some(cfg.deep.0.clone());
        let router = LlmRouter::new(cfg, None, Arc::new(FakeLlm::new(vec![])), true)
            .with_compat(first.name, first.clone())
            .with_compat(other.name, other.clone())
            .with_failover(Tracer::new("run", Arc::new(MemorySink::new())));

        let (client, model) = router.pick(LlmRole::Deep);
        client.complete(&model, &request()).await.unwrap();
        assert_eq!(first.calls.requests().len(), 1);
        let calls = other.calls.requests();
        assert_eq!(calls.len(), 1);
        assert!(matches!(
            calls[0].1.messages[0].parts.as_slice(),
            [Part::ImagePng(bytes)] if bytes.as_slice() == [1]
        ));
    }
}

#[tokio::test(start_paused = true)]
async fn stops_at_five_distinct_models_and_avoids_busy_models() {
    let a = vendor(
        "gemini",
        &["first", "backup", "third", "fourth"],
        vec![busy(); 5],
    );
    let b = vendor("openai", &["one", "two", "three"], vec![busy(); 5]);
    let sink = Arc::new(MemorySink::new());
    let r = router(a, b, sink.clone());
    let (client, model) = r.pick(LlmRole::Deep);
    assert!(matches!(
        client.complete(&model, &request()).await,
        Err(LlmError::Unavailable(_))
    ));
    let spans = sink.spans();
    assert_eq!(spans.len(), 5);
    let distinct: std::collections::HashSet<_> = spans
        .iter()
        .map(|s| s.attrs["model"].as_str().unwrap())
        .collect();
    assert_eq!(distinct.len(), 5);
    let _ = client.complete(&model, &request()).await;
    assert_eq!(sink.spans().len(), 7);
    tokio::time::advance(Duration::from_secs(31)).await;
    let _ = client.complete(&model, &request()).await;
    assert_eq!(sink.spans()[7].attrs["model"], "first");
}

/// Gemini 4 runs as the selected model, but retries skip it by id and by canonical alias.
#[tokio::test]
async fn gemini_four_is_only_used_when_selected_as_the_primary() {
    // Streaming and plain calls share the same retry path.
    for stream in [true, false] {
        let mut a = vendor(
            "gemini",
            &[
                "gemini-4-neon",
                "alias",
                "gemini-4-live",
                "gemini-3.1-flash-lite",
            ],
            vec![busy(), success()],
        );
        // `alias` hides Gemini 4 behind its canonical id.
        Arc::get_mut(&mut a).unwrap().models[1].canonical = Some("google/gemini-4-carbon".into());
        let mut cfg = LlmConfig::default();
        cfg.deep.0 = ModelRef::cloud("gemini:gemini-4-neon");
        cfg.plan.0 = ModelRef::cloud("gemini:gemini-4-live");
        cfg.backup = Some(ModelRef::cloud("gemini:gemini-4-hydrogen"));
        let sink = Arc::new(MemorySink::new());
        let router = LlmRouter::new(cfg, None, Arc::new(FakeLlm::new(vec![])), true)
            .with_compat("gemini", a)
            .with_failover(Tracer::new("run", sink.clone()));
        let (client, model) = router.pick(LlmRole::Deep);
        let (tx, _rx) = mpsc::channel(64);
        if stream {
            client.stream(&model, &request(), tx).await.unwrap();
        } else {
            client.complete(&model, &request()).await.unwrap();
        }
        let spans = sink.spans();
        assert_eq!(spans.len(), 2);
        assert_eq!(spans[0].attrs["model"], "gemini-4-neon");
        // Only the retry records the selected group’s weight.
        assert!(spans[0].attrs.get("retry_weight").is_none());
        assert_eq!(spans[1].attrs["model"], "gemini-3.1-flash-lite");
        assert_eq!(spans[1].attrs["retry_weight"], 8);
    }
}

#[tokio::test]
async fn refuses_without_sending_the_request_elsewhere() {
    let a = vendor("gemini", &["first"], vec![Err(LlmError::Refused(None))]);
    let b = vendor("openai", &["other"], vec![success()]);
    let sink = Arc::new(MemorySink::new());
    let r = router(a, b.clone(), sink.clone());
    let (client, model) = r.pick(LlmRole::Deep);
    assert_eq!(
        client.complete(&model, &request()).await,
        Err(LlmError::Refused(None))
    );
    assert!(b.calls.requests().is_empty());
    assert_eq!(sink.spans().len(), 1);
}

#[tokio::test]
async fn skips_aliases_and_incompatible_models_even_when_rediscovered() {
    let mut a = vendor(
        "gemini",
        &["first", "alias", "compatible"],
        vec![busy(), success()],
    );
    let models = &mut Arc::get_mut(&mut a).unwrap().models;
    models[0].canonical = Some("original".into());
    models[1].canonical = Some("original".into());
    let mut b = vendor("openai", &["think", "text", "plain"], vec![]);
    let models = &mut Arc::get_mut(&mut b).unwrap().models;
    models[0].vision = false;
    models[1].text_only = true;
    models[2].structured = Some(false);
    let mut cfg = LlmConfig::default();
    cfg.deep.0 = ModelRef::cloud("gemini:first");
    cfg.reason.0 = ModelRef::cloud("openai:think@low");
    cfg.reason_sees = false;
    let router = LlmRouter::new(cfg, None, Arc::new(FakeLlm::new(vec![])), true)
        .with_compat(a.name, a)
        .with_compat(b.name, b.clone())
        .with_failover(Tracer::new("run", Arc::new(MemorySink::new())));
    let (client, model) = router.pick(LlmRole::Deep);
    let mut req = request();
    req.json_schema = Some(serde_json::json!({"type": "object"}));
    let answer = client.complete(&model, &req).await.unwrap();
    assert!(b.calls.requests().is_empty());
    assert_eq!(answer.answered_by.as_deref(), Some("compatible"));
}

#[tokio::test(start_paused = true)]
async fn manual_retry_keeps_provider_waits_and_reopens_other_models() {
    let wait = Duration::from_secs(80);
    let a = vendor(
        "gemini",
        &["first", "backup"],
        vec![Err(LlmError::RetryAfter(503, wait)), busy(), success()],
    );
    let b = vendor(
        "openai",
        &["other"],
        vec![Err(LlmError::Status(429, String::new()))],
    );
    let sink = Arc::new(MemorySink::new());
    let r = router(a, b, sink.clone());
    let (client, model) = r.pick(LlmRole::Deep);
    assert!(matches!(
        client.complete(&model, &request()).await,
        Err(LlmError::Unavailable(_))
    ));
    r.retry_now();
    let answer = client.complete(&model, &request()).await.unwrap();
    assert_eq!(answer.answered_by.as_deref(), Some("backup"));
    let spans = sink.spans();
    assert_eq!(spans.len(), 4);
    assert_eq!(spans[0].attrs["retry_after_ms"], 80_000);
    assert!(spans[0].attrs["started_unix_ms"].is_u64());
    assert_eq!(spans[3].attrs["reason"], "cooldown");
}

#[tokio::test(start_paused = true)]
async fn a_selected_backup_account_survives_primary_quota_and_auth_errors() {
    for status in [429, 401] {
        let primary = vendor(
            "openai",
            &["shared"],
            vec![Err(LlmError::Status(status, String::new()))],
        );
        let backup = vendor("openai", &["shared"], vec![success(), success()]);
        let sink = Arc::new(MemorySink::new());
        let mut cfg = LlmConfig::default();
        cfg.deep.0 = ModelRef::cloud("openai:shared");
        cfg.backup = Some(ModelRef::cloud("openai#work:shared"));
        let router = LlmRouter::new(cfg, None, Arc::new(FakeLlm::new(vec![])), true)
            .with_compat("openai", primary.clone())
            .with_compat("openai#work", backup.clone())
            .with_failover(Tracer::new("run", sink.clone()));
        let (client, model) = router.pick(LlmRole::Deep);
        for _ in 0..2 {
            client.complete(&model, &request()).await.unwrap();
        }
        assert_eq!(primary.calls.requests().len(), 1);
        assert_eq!(backup.calls.requests().len(), 2);
        let spans = sink.spans();
        assert_eq!(spans[0].attrs["account"], "openai");
        assert_eq!(spans[1].attrs["account"], "openai#work");
        assert_eq!(spans[2].attrs["model"], "shared");
    }
}
