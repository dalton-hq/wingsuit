use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tokio::sync::mpsc;
use url::Url;
use wingsuit_llm::anthropic::{AnthropicClient, CredentialSource};
use wingsuit_llm::credentials::{Credential, resolve_with};
use wingsuit_llm::http::Timeouts;
use wingsuit_llm::{
    Effort, LlmClient, LlmError, LlmEvent, LlmMessage, LlmRequest, Part, Role, StopReason,
};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

mod common;

const HAIKU: &str = "claude-haiku-5-5";
const OPUS: &str = "claude-opus-5-5";
const FABLE: &str = "claude-fable-5-2";

fn fixture(name: &str) -> Vec<u8> {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../docs/reference/llm-fixtures/anthropic-synthetic")
        .join(name);
    std::fs::read(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

fn json_fixture(name: &str) -> Value {
    serde_json::from_slice(&fixture(name)).unwrap()
}

fn user(text: &str) -> LlmMessage {
    LlmMessage {
        role: Role::User,
        parts: vec![Part::Text(text.into())],
    }
}

fn req() -> LlmRequest {
    LlmRequest {
        system: "You write text that Wingsuit types.".into(),
        messages: vec![user("reply that I'm in")],
        max_tokens: 2048,
        effort: Some(Effort::Low),
        json_schema: None,
    }
}

fn client(server: &MockServer) -> AnthropicClient {
    AnthropicClient::new(
        Url::parse(&server.uri()).unwrap(),
        Credential::ApiKey("sk-test-key".into()),
        true, // local_only: the mock is on loopback, so this also proves loopback is allowed
    )
}

async fn mount_json(server: &MockServer, body: Value) {
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(server)
        .await;
}

async fn mount_sse(server: &MockServer, file: &str) {
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(fixture(file), "text/event-stream"))
        .mount(server)
        .await;
}

async fn last_request(server: &MockServer) -> wiremock::Request {
    server
        .received_requests()
        .await
        .unwrap()
        .pop()
        .expect("a request")
}

fn body_of(r: &wiremock::Request) -> Value {
    serde_json::from_slice(&r.body).unwrap()
}

fn header<'a>(r: &'a wiremock::Request, name: &str) -> Option<&'a str> {
    r.headers.get(name).map(|v| v.to_str().unwrap())
}

/// A Claude API key lists models with its own header and skips retired ones.
#[tokio::test]
async fn console_catalog_uses_the_key_and_reports_names_and_vision() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": [{
                "id": HAIKU,
                "display_name": "Claude Haiku 5.5",
                "capabilities": {"image_input": {"supported": true}}
            }, {"id": "claude-retired", "lifecycle": "retired"}]
        })))
        .mount(&server)
        .await;
    let models = client(&server).models().await.unwrap();
    let got = last_request(&server).await;
    assert_eq!(header(&got, "x-api-key"), Some("sk-test-key"));
    assert_eq!(header(&got, "authorization"), None);
    assert_eq!(models.len(), 1);
    assert_eq!(models[0].id, HAIKU);
    assert_eq!(models[0].name, "Claude Haiku 5.5");
    assert!(models[0].vision);
}

#[tokio::test]
async fn request_body_matches_reference() {
    for (model, fixture_name, effort, fallbacks) in [
        (HAIKU, "msg-haiku-composed-text.json", Effort::Low, false),
        (OPUS, "msg-opus-plan-structured.json", Effort::Low, true),
        (FABLE, "msg-fable-click-point.json", Effort::High, true),
    ] {
        let server = MockServer::start().await;
        mount_json(&server, json_fixture(fixture_name)).await;
        let mut r = req();
        r.effort = Some(effort);
        client(&server).complete(model, &r).await.unwrap();

        let got = last_request(&server).await;
        assert_eq!(got.url.path(), "/v1/messages");
        assert_eq!(
            header(&got, "anthropic-version"),
            Some("2026-10-21"),
            "{model}"
        );
        assert_eq!(header(&got, "x-api-key"), Some("sk-test-key"), "{model}");
        assert_eq!(
            header(&got, "authorization"),
            None,
            "{model}: exactly one credential header"
        );
        assert!(
            header(&got, "content-type")
                .unwrap()
                .starts_with("application/json")
        );

        let b = body_of(&got);
        assert_eq!(b["model"], model);
        assert_eq!(b["max_tokens"], 2048);
        assert!(b.get("stream").is_none(), "complete() must not stream");
        assert_eq!(b["system"][0]["type"], "text");
        assert_eq!(
            b["system"][0]["text"],
            "You write text that Wingsuit types."
        );
        assert_eq!(
            b["system"][0]["cache_control"],
            json!({"type": "ephemeral"})
        );
        assert_eq!(
            b["output_config"]["effort"],
            match effort {
                Effort::Low => "low",
                Effort::Medium => "medium",
                Effort::High => "high",
            }
        );
        assert!(b["output_config"].get("format").is_none());
        // Adaptive thinking only: never `disabled`, never a budget.
        assert_eq!(b["thinking"], json!({"type": "adaptive"}), "{model}");
        // Sampling parameters are a 400 on this API version, on every model.
        for k in ["temperature", "top_p", "top_k", "tool_choice", "tools"] {
            assert!(b.get(k).is_none(), "{model} must not send {k}");
        }
        assert!(!String::from_utf8_lossy(&got.body).contains("budget_tokens"));
        // Single user turn.
        assert_eq!(
            b["messages"],
            json!([{"role": "user", "content": [{"type": "text", "text": "reply that I'm in"}]}])
        );

        if fallbacks {
            assert_eq!(b["fallbacks"], "default", "{model}");
            assert_eq!(
                header(&got, "anthropic-beta"),
                Some("server-side-fallback-2026-07-01"),
                "{model}"
            );
        } else {
            assert!(
                b.get("fallbacks").is_none(),
                "{model} (Haiku) must not send fallbacks"
            );
            assert_eq!(
                header(&got, "anthropic-beta"),
                None,
                "{model} (Haiku) must not send the beta header"
            );
        }
    }
}

#[tokio::test]
async fn effort_and_format_share_output_config_and_none_omits_it() {
    let schema = json!({
        "type": "object",
        "properties": {"pick": {"type": "integer"}, "user_message": {"type": "string"}},
        "required": ["pick", "user_message"],
        "additionalProperties": false
    });
    let server = MockServer::start().await;
    mount_json(&server, json_fixture("msg-opus-plan-structured.json")).await;
    let mut r = req();
    r.json_schema = Some(schema.clone());
    client(&server).complete(OPUS, &r).await.unwrap();
    let b = body_of(&last_request(&server).await);
    assert_eq!(b["output_config"]["effort"], "low");
    assert_eq!(
        b["output_config"]["format"],
        json!({"type": "json_schema", "schema": schema})
    );

    r.effort = None;
    r.json_schema = None;
    client(&server).complete(HAIKU, &r).await.unwrap();
    let b = body_of(&last_request(&server).await);
    assert!(b.get("output_config").is_none(), "{b}");
}

#[tokio::test]
async fn images_are_base64_png_blocks_with_oversized_error() {
    let server = MockServer::start().await;
    mount_json(&server, json_fixture("msg-fable-click-point.json")).await;
    let mut r = req();
    r.messages = vec![LlmMessage {
        role: Role::User,
        parts: vec![
            Part::ImagePng(vec![0x89, 0x50, 0x4e, 0x47]),
            Part::Text("<goal>Save</goal>".into()),
        ],
    }];
    client(&server).complete(FABLE, &r).await.unwrap();
    let b = body_of(&last_request(&server).await);
    let content = &b["messages"][0]["content"];
    assert_eq!(
        content[0],
        json!({
            "type": "image",
            "source": {"type": "base64", "media_type": "image/png", "data": "iVBORw=="},
            "transformations": {"oversized_image": "error"}
        })
    );
    assert_eq!(
        content[1],
        json!({"type": "text", "text": "<goal>Save</goal>"})
    );
}

#[tokio::test]
async fn base64_padding_cases() {
    let server = MockServer::start().await;
    mount_json(&server, json_fixture("msg-fable-click-point.json")).await;
    for (bytes, want) in [
        (vec![], ""),
        (vec![0xff], "/w=="),
        (vec![0xff, 0xff], "//8="),
        (vec![0xff, 0xff, 0xff], "////"),
        (b"Man".to_vec(), "TWFu"),
        (b"Ma".to_vec(), "TWE="),
        (b"M".to_vec(), "TQ=="),
    ] {
        let mut r = req();
        r.messages = vec![LlmMessage {
            role: Role::User,
            parts: vec![Part::ImagePng(bytes)],
        }];
        client(&server).complete(FABLE, &r).await.unwrap();
        let b = body_of(&last_request(&server).await);
        assert_eq!(b["messages"][0]["content"][0]["source"]["data"], want);
    }
}

#[tokio::test]
async fn invalid_requests_are_rejected_before_the_network() {
    let server = MockServer::start().await;
    mount_json(&server, json_fixture("msg-haiku-composed-text.json")).await;
    let c = client(&server);

    // Assistant prefill is a 400 on every Wingsuit model.
    let mut r = req();
    r.messages.push(LlmMessage {
        role: Role::Assistant,
        parts: vec![Part::Text("{".into())],
    });
    assert!(matches!(
        c.complete(HAIKU, &r).await,
        Err(LlmError::Parse(_))
    ));

    // No messages at all.
    let mut r = req();
    r.messages.clear();
    assert!(matches!(
        c.complete(HAIKU, &r).await,
        Err(LlmError::Parse(_))
    ));

    // reasoning_extraction trap: reasoning-style fields in a schema, at any depth.
    for key in ["reasoning", "rationale", "thinking", "trace", "Reasoning"] {
        let mut r = req();
        r.json_schema = Some(json!({
            "type": "object",
            "properties": {"outer": {"type": "object", "properties": {key: {"type": "string"}}}},
            "additionalProperties": false
        }));
        assert!(
            matches!(c.complete(OPUS, &r).await, Err(LlmError::Parse(_))),
            "{key}"
        );
    }
    // `user_message` / `explanation` of the answer are fine.
    let mut r = req();
    r.json_schema = Some(
        json!({"type":"object","properties":{"explanation":{"type":"string"}},"additionalProperties":false}),
    );
    assert!(c.complete(OPUS, &r).await.is_ok());

    assert_eq!(
        server.received_requests().await.unwrap().len(),
        1,
        "only the valid request went out"
    );
}

#[tokio::test]
async fn complete_parses_text_blocks_by_type_and_usage() {
    let server = MockServer::start().await;
    mount_json(&server, json_fixture("msg-opus-plan-structured.json")).await;
    let res = client(&server).complete(OPUS, &req()).await.unwrap();
    // content[0] is an empty thinking block; the answer is read by type.
    assert!(
        res.text.starts_with(r#"{"subtasks":[{"id":"A""#),
        "{}",
        res.text
    );
    assert_eq!(res.stop, StopReason::EndTurn);
    assert_eq!(res.input_tokens, 204 + 1480);
    assert_eq!(res.cached_tokens, 1480);
    assert_eq!(res.output_tokens, 131);
    assert_eq!(client(&server).provider(), "anthropic");
}

#[tokio::test]
async fn stream_emits_deltas_and_final_text() {
    let server = MockServer::start().await;
    mount_sse(&server, "sse-haiku-composed-text.sse").await;
    let (tx, mut rx) = mpsc::channel(16);
    let res = client(&server).stream(HAIKU, &req(), tx).await.unwrap();

    let b = body_of(&last_request(&server).await);
    assert_eq!(b["stream"], true);
    assert_eq!(b["fallbacks"], Value::Null, "Haiku: no fallbacks");

    let mut events = Vec::new();
    while let Some(e) = rx.recv().await {
        events.push(e);
    }
    // The server is working before the first words: the response came, a thinking block, a ping.
    assert_eq!(events.first(), Some(&LlmEvent::Working));
    let deltas: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            LlmEvent::TextDelta(d) => Some(d.as_str()),
            LlmEvent::Working => None,
        })
        .collect();
    assert_eq!(deltas, vec!["Count me in", " for Friday", "!"]);
    assert_eq!(res.text, "Count me in for Friday!");
    assert_eq!(res.stop, StopReason::EndTurn);
    assert_eq!(res.output_tokens, 57);
}

#[tokio::test]
async fn stream_structured_output_for_opus_sends_fallback_header() {
    let server = MockServer::start().await;
    mount_sse(&server, "sse-opus-plan-structured-output.sse").await;
    let (tx, mut rx) = mpsc::channel(64);
    let res = client(&server).stream(OPUS, &req(), tx).await.unwrap();
    let got = last_request(&server).await;
    assert_eq!(
        header(&got, "anthropic-beta"),
        Some("server-side-fallback-2026-07-01")
    );
    rx.close();
    let v: Value = serde_json::from_str(&res.text).expect("concatenated deltas parse as JSON");
    assert_eq!(v["subtasks"][1]["depends_on"], json!(["A"]));
}

#[tokio::test]
async fn selected_only_disables_provider_fallback_on_both_transports() {
    for stream in [false, true] {
        let server = MockServer::start().await;
        let client = client(&server).retry_selected_only(true);
        if stream {
            mount_sse(&server, "sse-opus-plan-structured-output.sse").await;
            let (tx, _rx) = mpsc::channel(64);
            client.stream(OPUS, &req(), tx).await.unwrap();
        } else {
            mount_json(&server, json_fixture("msg-fable-click-point.json")).await;
            client.complete(FABLE, &req()).await.unwrap();
        }
        let got = last_request(&server).await;
        assert!(header(&got, "anthropic-beta").is_none());
        assert!(body_of(&got).get("fallbacks").is_none());
    }
}

#[tokio::test]
async fn refusal_maps_to_refused() {
    // Non-streaming, before any output.
    let server = MockServer::start().await;
    mount_json(&server, json_fixture("msg-refusal.json")).await;
    let err = client(&server).complete(FABLE, &req()).await.unwrap_err();
    assert_eq!(
        err,
        LlmError::Refused(Some(
            "This request was declined because it could enable cyber harm.".into()
        ))
    );

    // Streaming, mid-stream: the partial text was already delivered, then Refused.
    let server = MockServer::start().await;
    mount_sse(&server, "sse-refusal-mid-stream.sse").await;
    let (tx, mut rx) = mpsc::channel(16);
    let err = client(&server).stream(HAIKU, &req(), tx).await.unwrap_err();
    assert_eq!(err, LlmError::Refused(None));
    assert_eq!(
        next_text(&mut rx).await,
        Some(LlmEvent::TextDelta("Sure, here is the".into()))
    );
    assert_eq!(next_text(&mut rx).await, None);

    // Streaming, before output.
    let server = MockServer::start().await;
    mount_sse(&server, "sse-refusal-before-output.sse").await;
    let (tx, mut rx) = mpsc::channel(16);
    let err = client(&server).stream(FABLE, &req(), tx).await.unwrap_err();
    assert!(matches!(err, LlmError::Refused(Some(_))));
    assert_eq!(next_text(&mut rx).await, None);
}

#[tokio::test]
async fn error_event_after_http_200_is_an_error() {
    let server = MockServer::start().await;
    mount_sse(&server, "sse-error-overloaded-mid-stream.sse").await;
    let (tx, mut rx) = mpsc::channel(16);
    let err = client(&server).stream(HAIKU, &req(), tx).await.unwrap_err();
    assert!(matches!(err, LlmError::Status(529, _)), "{err:?}");
    assert_eq!(
        next_text(&mut rx).await,
        Some(LlmEvent::TextDelta("Running about ten".into()))
    );
}

#[tokio::test]
async fn max_tokens_is_a_response_not_an_error() {
    let server = MockServer::start().await;
    mount_sse(&server, "sse-max-tokens-after-thinking.sse").await;
    let (tx, _rx) = mpsc::channel(16);
    let res = client(&server).stream(HAIKU, &req(), tx).await.unwrap();
    assert_eq!(res.stop, StopReason::MaxTokens);
    assert_eq!(res.text, "");
}

#[tokio::test]
async fn http_errors_map_to_status_with_error_type() {
    for (file, code, needle) in [
        (
            "errors/401-authentication.json",
            401u16,
            "authentication_error",
        ),
        ("errors/429-rate-limit.json", 429, "rate_limit_error"),
        ("errors/529-overloaded.json", 529, "overloaded_error"),
        ("errors/400-prefill.json", 400, "invalid_request_error"),
    ] {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(
                ResponseTemplate::new(code).set_body_raw(fixture(file), "application/json"),
            )
            .mount(&server)
            .await;
        let err = client(&server).complete(HAIKU, &req()).await.unwrap_err();
        match err {
            LlmError::Status(c, msg) => {
                assert_eq!(c, code);
                assert!(msg.contains(needle), "{msg}");
            }
            other => panic!("{file}: {other:?}"),
        }
    }
    // A non-JSON error body still maps to Status.
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(502).set_body_string("bad gateway"))
        .mount(&server)
        .await;
    let err = client(&server).complete(HAIKU, &req()).await.unwrap_err();
    assert_eq!(err, LlmError::Status(502, "bad gateway".into()));
}

#[tokio::test]
async fn invalid_success_body_is_parse_error() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_string("not json"))
        .mount(&server)
        .await;
    assert!(matches!(
        client(&server).complete(HAIKU, &req()).await,
        Err(LlmError::Parse(_))
    ));
}

#[tokio::test]
async fn local_only_client_refuses_before_network() {
    let server = MockServer::start().await;
    mount_json(&server, json_fixture("msg-haiku-composed-text.json")).await;
    // 0.0.0.0 is not loopback, but connecting to it reaches the mock on this machine, so the policy
    // check is the only thing standing between this client and the server.
    let port = server.address().port();
    let base = Url::parse(&format!("http://0.0.0.0:{port}")).unwrap();

    let local = AnthropicClient::new(base.clone(), Credential::ApiKey("k".into()), true);
    let err = local.complete(HAIKU, &req()).await.unwrap_err();
    assert!(matches!(err, LlmError::Blocked(_)), "{err:?}");
    let (tx, _rx) = mpsc::channel(4);
    let err = local.stream(HAIKU, &req(), tx).await.unwrap_err();
    assert!(matches!(err, LlmError::Blocked(_)), "{err:?}");
    assert_eq!(
        server.received_requests().await.unwrap().len(),
        0,
        "zero requests reached the mock"
    );

    // Control: the same URL is reachable when cloud is allowed.
    let cloud = AnthropicClient::new(base, Credential::ApiKey("k".into()), false);
    cloud.complete(HAIKU, &req()).await.unwrap();
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn local_only_does_not_follow_redirects_off_loopback() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(307)
                .insert_header("location", "https://api.anthropic.com/v1/messages"),
        )
        .mount(&server)
        .await;
    let err = client(&server).complete(HAIKU, &req()).await.unwrap_err();
    assert!(matches!(err, LlmError::Status(307, _)), "{err:?}");
}

#[tokio::test]
async fn bearer_credential_uses_authorization_header() {
    let server = MockServer::start().await;
    mount_json(&server, json_fixture("msg-haiku-composed-text.json")).await;
    let c = AnthropicClient::new(
        Url::parse(&server.uri()).unwrap(),
        Credential::Bearer("tok-123".into()),
        true,
    );
    c.complete(HAIKU, &req()).await.unwrap();
    let got = last_request(&server).await;
    assert_eq!(header(&got, "authorization"), Some("Bearer tok-123"));
    assert_eq!(header(&got, "x-api-key"), None);
    assert_eq!(header(&got, "anthropic-version"), Some("2026-10-21"));
}

#[tokio::test]
async fn base_url_path_prefix_is_kept() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/proxy/v1/messages"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json_fixture("msg-haiku-composed-text.json")),
        )
        .mount(&server)
        .await;
    let base = Url::parse(&format!("{}/proxy", server.uri())).unwrap();
    let c = AnthropicClient::new(base, Credential::ApiKey("k".into()), true);
    assert!(c.complete(HAIKU, &req()).await.is_ok());
}

#[tokio::test]
async fn slow_server_maps_to_timeout() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json_fixture("msg-haiku-composed-text.json"))
                .set_delay(Duration::from_millis(1500)),
        )
        .mount(&server)
        .await;
    let c = client(&server).with_timeouts(Timeouts {
        connect: Duration::from_secs(5),
        idle: Duration::from_millis(200),
        total: Duration::from_millis(300),
    });
    assert_eq!(
        c.complete(HAIKU, &req()).await.unwrap_err(),
        LlmError::Timeout
    );
    let (tx, _rx) = mpsc::channel(4);
    assert_eq!(
        c.stream(HAIKU, &req(), tx).await.unwrap_err(),
        LlmError::Timeout
    );
}

#[tokio::test]
async fn stalled_error_body_cannot_hang_stream() {
    // Headers say 529 and promise 4 KB, send 8 bytes, then go quiet for 30 s.
    let base = common::stalled_body_server(529, Duration::from_secs(30)).await;
    let c =
        AnthropicClient::new(base, Credential::ApiKey("k".into()), true).with_timeouts(Timeouts {
            connect: Duration::from_secs(5),
            idle: Duration::from_millis(300),
            total: Duration::from_secs(5),
        });
    let (tx, _rx) = mpsc::channel(4);
    let res = tokio::time::timeout(Duration::from_secs(5), c.stream(HAIKU, &req(), tx))
        .await
        .expect("stream() must not wait for a stalled error body");
    // The status code survives: callers apply the retry table to it.
    assert!(matches!(res, Err(LlmError::Status(529, _))), "{res:?}");
}

#[tokio::test]
async fn dropped_receiver_stops_the_stream() {
    let server = MockServer::start().await;
    mount_sse(&server, "sse-haiku-composed-text.sse").await;
    let (tx, rx) = mpsc::channel(1);
    drop(rx);
    let err = client(&server).stream(HAIKU, &req(), tx).await.unwrap_err();
    assert!(matches!(err, LlmError::Http(_)), "{err:?}");
}

// ---- an expired bearer token -------------------------------------------------------------

/// Answers `Bearer <token>` with a 401 `authentication_error`, after `delay`.
async fn mount_expired(server: &MockServer, token: &str, delay: Duration) {
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .and(wiremock::matchers::header(
            "authorization",
            format!("Bearer {token}").as_str(),
        ))
        .respond_with(expired().set_delay(delay))
        .mount(server)
        .await;
}

fn expired() -> ResponseTemplate {
    ResponseTemplate::new(401).set_body_json(serde_json::json!({
        "type": "error",
        "error": {"type": "authentication_error", "message": "OAuth token has expired"}
    }))
}

/// A source that answers `fresh` and counts how often it is asked.
fn source(fresh: Option<&'static str>) -> (CredentialSource, Arc<AtomicUsize>) {
    let asked = Arc::new(AtomicUsize::new(0));
    let n = asked.clone();
    let source: CredentialSource = Arc::new(move || {
        n.fetch_add(1, Ordering::SeqCst);
        fresh.map(|t| Credential::Bearer(t.into()))
    });
    (source, asked)
}

fn refreshing(server: &MockServer, cred: Credential, source: CredentialSource) -> AnthropicClient {
    AnthropicClient::new(Url::parse(&server.uri()).unwrap(), cred, true).with_refresh(source)
}

fn old() -> Credential {
    Credential::Bearer("old".into())
}

async fn sent_tokens(server: &MockServer) -> Vec<String> {
    let requests = server.received_requests().await.unwrap();
    requests
        .iter()
        .map(|r| header(r, "authorization").unwrap_or("none").to_string())
        .collect()
}

fn assert_expired(err: LlmError) {
    assert!(
        matches!(&err, LlmError::Status(401, m) if m.starts_with("authentication_error")),
        "{err:?}"
    );
}

#[tokio::test]
async fn a_401_on_a_bearer_token_is_retried_once_with_a_fresh_one() {
    let server = MockServer::start().await;
    mount_expired(&server, "old", Duration::ZERO).await;
    mount_json(&server, json_fixture("msg-haiku-composed-text.json")).await;
    let (source, asked) = source(Some("new"));
    let c = refreshing(&server, old(), source);

    c.complete(HAIKU, &req()).await.unwrap();
    assert_eq!(sent_tokens(&server).await, ["Bearer old", "Bearer new"]);
    assert_eq!(asked.load(Ordering::SeqCst), 1);
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests[0].body, requests[1].body, "the same request");

    // The fresh token is kept for the next call.
    c.complete(HAIKU, &req()).await.unwrap();
    assert_eq!(sent_tokens(&server).await[2..], ["Bearer new"]);
    assert_eq!(asked.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_second_401_is_the_error_and_nothing_loops() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(expired())
        .mount(&server)
        .await;
    let (source, asked) = source(Some("new"));
    let c = refreshing(&server, old(), source);

    assert_expired(c.complete(HAIKU, &req()).await.unwrap_err());
    assert_eq!(sent_tokens(&server).await, ["Bearer old", "Bearer new"]);
    assert_eq!(asked.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_401_on_an_api_key_is_never_retried() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(expired())
        .mount(&server)
        .await;
    let (source, asked) = source(Some("new"));
    let c = refreshing(&server, Credential::ApiKey("wrong".into()), source);

    assert_expired(c.complete(HAIKU, &req()).await.unwrap_err());
    let (tx, _rx) = mpsc::channel(4);
    assert_expired(c.stream(HAIKU, &req(), tx).await.unwrap_err());
    assert_eq!(server.received_requests().await.unwrap().len(), 2);
    assert_eq!(asked.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn with_no_fresh_token_the_401_stands() {
    let server = MockServer::start().await;
    mount_expired(&server, "old", Duration::ZERO).await;
    let (source, asked) = source(None);
    let c = refreshing(&server, old(), source);

    assert_expired(c.complete(HAIKU, &req()).await.unwrap_err());
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
    assert_eq!(asked.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn only_a_401_asks_for_a_fresh_token() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(403))
        .mount(&server)
        .await;
    let (source, asked) = source(Some("new"));
    let c = refreshing(&server, old(), source);

    let err = c.complete(HAIKU, &req()).await.unwrap_err();
    assert!(matches!(err, LlmError::Status(403, _)), "{err:?}");
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
    assert_eq!(asked.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_streaming_401_is_retried_the_same_way() {
    let server = MockServer::start().await;
    mount_expired(&server, "old", Duration::ZERO).await;
    mount_sse(&server, "sse-haiku-composed-text.sse").await;
    let (source, asked) = source(Some("new"));
    let c = refreshing(&server, old(), source);

    let (tx, mut rx) = mpsc::channel(64);
    let resp = c.stream(HAIKU, &req(), tx).await.unwrap();
    let mut deltas = String::new();
    while let Some(LlmEvent::TextDelta(d)) = next_text(&mut rx).await {
        deltas.push_str(&d);
    }
    assert!(!resp.text.is_empty());
    assert_eq!(deltas, resp.text, "each delta once");
    assert_eq!(sent_tokens(&server).await, ["Bearer old", "Bearer new"]);
    assert_eq!(asked.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_stream_that_started_is_never_retried() {
    let server = MockServer::start().await;
    // A 200 whose stream then carries the 401's error type.
    let body = "event: error\ndata: {\"type\":\"error\",\"error\":{\"type\":\"authentication_error\",\"message\":\"expired\"}}\n\n";
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(body, "text/event-stream"))
        .mount(&server)
        .await;
    let (source, asked) = source(Some("new"));
    let c = refreshing(&server, old(), source);

    let (tx, _rx) = mpsc::channel(4);
    assert_expired(c.stream(HAIKU, &req(), tx).await.unwrap_err());
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
    assert_eq!(asked.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn requests_that_expire_together_look_up_once() {
    let server = MockServer::start().await;
    // Slow 401s, so both requests are out with the old token before either hears back.
    mount_expired(&server, "old", Duration::from_millis(200)).await;
    mount_json(&server, json_fixture("msg-haiku-composed-text.json")).await;
    let (source, asked) = source(Some("new"));
    let c = refreshing(&server, old(), source);

    let r = req();
    let (a, b) = tokio::join!(c.complete(HAIKU, &r), c.complete(HAIKU, &r));
    a.unwrap();
    b.unwrap();
    assert_eq!(asked.load(Ordering::SeqCst), 1);
    assert_eq!(server.received_requests().await.unwrap().len(), 4);
}

/// `ant` can block for 10 s, so the source never runs on an async worker.
#[tokio::test]
async fn the_source_runs_off_the_async_thread() {
    let server = MockServer::start().await;
    mount_expired(&server, "old", Duration::ZERO).await;
    mount_json(&server, json_fixture("msg-haiku-composed-text.json")).await;
    // `tokio::test` runs this task on the test's own thread.
    let here = std::thread::current().id();
    let c = refreshing(
        &server,
        old(),
        Arc::new(move || {
            assert_ne!(std::thread::current().id(), here);
            Some(Credential::Bearer("new".into()))
        }),
    );
    c.complete(HAIKU, &req()).await.unwrap();
}

/// Local-only mode refuses before any I/O, `ant` included.
#[tokio::test]
async fn a_blocked_request_never_asks_for_a_token() {
    let (source, asked) = source(Some("new"));
    let base = Url::parse("http://0.0.0.0:1").unwrap();
    let c = AnthropicClient::new(base, old(), true).with_refresh(source);
    let err = c.complete(HAIKU, &req()).await.unwrap_err();
    assert!(matches!(err, LlmError::Blocked(_)), "{err:?}");
    assert_eq!(asked.load(Ordering::SeqCst), 0);
}

// ---- credentials -------------------------------------------------------------------------

fn env_with(key: Option<&'static str>) -> impl Fn(&str) -> Option<String> {
    move |name| match name {
        "ANTHROPIC_API_KEY" => key.map(String::from),
        "ANTHROPIC_AUTH_TOKEN" => None,
        other => panic!("only the two credential variables are consulted, not {other}"),
    }
}

#[test]
fn api_key_wins_and_ant_is_not_run() {
    let calls = AtomicUsize::new(0);
    let run = |_: &str, _: &[&str]| {
        calls.fetch_add(1, Ordering::SeqCst);
        Some("profile-token".to_string())
    };
    let cred = resolve_with(env_with(Some("sk-abc")), run);
    assert_eq!(cred, Some(Credential::ApiKey("sk-abc".into())));
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "ant must not run when a key is set"
    );
}

#[test]
fn falls_back_to_ant_access_token() {
    let seen = std::sync::Mutex::new(Vec::new());
    let run = |prog: &str, args: &[&str]| {
        seen.lock().unwrap().push((
            prog.to_string(),
            args.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
        ));
        Some("  tok-xyz\n".to_string())
    };
    let cred = resolve_with(env_with(None), run);
    assert_eq!(cred, Some(Credential::Bearer("tok-xyz".into())));
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].0, "ant");
    assert_eq!(
        seen[0].1,
        vec!["auth", "print-credentials", "--access-token"]
    );
}

#[test]
fn blank_key_is_ignored_and_missing_everything_is_none() {
    let run_none = |_: &str, _: &[&str]| None;
    assert_eq!(
        resolve_with(env_with(Some("   ")), |_: &str, _: &[&str]| Some(
            "t".to_string()
        )),
        Some(Credential::Bearer("t".into()))
    );
    assert_eq!(resolve_with(env_with(None), run_none), None);
    assert_eq!(
        resolve_with(env_with(None), |_: &str, _: &[&str]| Some("\n".to_string())),
        None
    );
}

#[test]
fn credential_debug_never_prints_the_secret() {
    for c in [
        Credential::ApiKey("sk-super-secret".into()),
        Credential::Bearer("tok-super-secret".into()),
    ] {
        let s = format!("{c:?}");
        assert!(!s.contains("secret"), "{s}");
    }
}

#[tokio::test]
async fn no_credentials_error_is_distinct() {
    // Callers map `resolve() == None` to this error; make sure it renders usefully.
    let e = LlmError::NoCredentials;
    assert!(e.to_string().to_lowercase().contains("credential"));
}

#[tokio::test]
async fn low_effort_only_skips_up_front_thinking_on_supported_models() {
    let server = MockServer::start().await;
    mount_json(&server, json_fixture("msg-opus-plan-structured.json")).await;
    let api = client(&server);
    for (model, effort, thinking) in [
        (HAIKU, Effort::Low, "adaptive"),
        ("claude-haiku-5-5:no-thinking", Effort::Low, "disabled"),
        (HAIKU, Effort::Medium, "adaptive"),
        ("claude-sonnet-5-5", Effort::Low, "between_tools"),
        (OPUS, Effort::Low, "adaptive"),
        (FABLE, Effort::High, "adaptive"),
    ] {
        let mut request = req();
        request.effort = Some(effort);
        api.complete(model, &request).await.unwrap();
        let body = body_of(&last_request(&server).await);
        assert_eq!(body["model"], model.split(':').next().unwrap());
        assert_eq!(body["thinking"]["type"], thinking, "{model}");
        assert_eq!(body["output_config"]["effort"], effort.as_str());
        assert!(body.get("speed").is_none(), "{model}");
    }
}

#[tokio::test]
async fn premium_speed_is_explicit_and_is_never_part_of_the_api_model_id() {
    let server = MockServer::start().await;
    mount_json(&server, json_fixture("msg-opus-plan-structured.json")).await;
    let api = client(&server);
    api.complete("claude-opus-5-5:fast", &req()).await.unwrap();
    let body = body_of(&last_request(&server).await);
    assert_eq!(body["model"], OPUS);
    assert_eq!(body["speed"], "fast");
    assert_eq!(body["output_config"]["effort"], "low");
    assert!(api.complete("claude-haiku-5-5:fast", &req()).await.is_err());
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

/// Fast mode has a rate limit of its own and isn't on for every account: a fast request turned
/// away before it started goes once more to the same model at standard speed, never to a
/// lesser model.
#[tokio::test]
async fn a_fast_request_turned_away_goes_again_at_standard_speed() {
    let turned_away = [
        (
            429,
            json!({"type":"error","error":{"type":"rate_limit_error","message":"Fast mode rate limit exceeded"}}),
        ),
        (
            529,
            json!({"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}),
        ),
        (
            400,
            json!({"type":"error","error":{"type":"invalid_request_error","message":"speed: fast mode is not available for this organization"}}),
        ),
    ];
    for (status, error) in turned_away {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/messages"))
            .and(wiremock::matchers::body_partial_json(
                json!({"speed": "fast"}),
            ))
            .respond_with(ResponseTemplate::new(status).set_body_json(error.clone()))
            .with_priority(1)
            .mount(&server)
            .await;
        mount_json(&server, json_fixture("msg-opus-plan-structured.json")).await;
        let api = client(&server);
        api.complete("claude-opus-5-5:fast", &req()).await.unwrap();
        let sent = server.received_requests().await.unwrap();
        assert_eq!(sent.len(), 2, "{status}");
        let again = body_of(&sent[1]);
        assert_eq!(again["model"], OPUS, "{status}");
        assert!(again.get("speed").is_none(), "{status}");

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/messages"))
            .and(wiremock::matchers::body_partial_json(
                json!({"speed": "fast"}),
            ))
            .respond_with(ResponseTemplate::new(status).set_body_json(error))
            .with_priority(1)
            .mount(&server)
            .await;
        mount_sse(&server, "sse-opus-plan-structured-output.sse").await;
        let (tx, rx) = mpsc::channel(64);
        client(&server)
            .stream("claude-opus-5-5:fast", &req(), tx)
            .await
            .unwrap();
        drop(rx);
        let sent = server.received_requests().await.unwrap();
        assert_eq!(sent.len(), 2, "stream {status}");
        assert!(body_of(&sent[1]).get("speed").is_none(), "stream {status}");
    }
}

/// Any other failure of a fast request is its own: it isn't sent again.
#[tokio::test]
async fn a_fast_request_that_failed_otherwise_is_not_sent_again() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({"type":"error","error":{"type":"invalid_request_error","message":"messages: at least one message is required"}})))
        .mount(&server)
        .await;
    let api = client(&server);
    assert!(api.complete("claude-opus-5-5:fast", &req()).await.is_err());
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

/// The next text delta, past the signs that the server is working.
async fn next_text(rx: &mut mpsc::Receiver<LlmEvent>) -> Option<LlmEvent> {
    loop {
        match rx.recv().await {
            Some(LlmEvent::Working) => continue,
            other => return other,
        }
    }
}
