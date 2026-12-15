use serde_json::{Value, json};
use std::path::PathBuf;
use std::time::Duration;
use tokio::sync::mpsc;
use url::Url;
use wingsuit_llm::http::Timeouts;
use wingsuit_llm::ollama::OllamaClient;
use wingsuit_llm::{LlmClient, LlmError, LlmEvent, LlmMessage, LlmRequest, Part, Role, StopReason};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

mod common;

const QWEN: &str = "qwen3.5:9b";
const HOLO: &str = "hf.co/prithivMLmods/Holo-3.1-9B-GGUF:Q4_K_M";

fn fixture(name: &str) -> Vec<u8> {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../docs/reference/llm-fixtures/ollama-captured")
        .join(name);
    std::fs::read(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

fn req() -> LlmRequest {
    LlmRequest {
        system: "You write text that Wingsuit types.".into(),
        messages: vec![LlmMessage {
            role: Role::User,
            parts: vec![Part::Text("say I am in".into())],
        }],
        max_tokens: 400,
        effort: Some(wingsuit_llm::Effort::Low),
        json_schema: None,
    }
}

fn client(server: &MockServer) -> OllamaClient {
    OllamaClient::new(Url::parse(&server.uri()).unwrap(), None)
}

async fn mount(server: &MockServer, status: u16, body: Vec<u8>, ct: &str) {
    Mock::given(method("POST"))
        .and(path("/api/chat"))
        .respond_with(ResponseTemplate::new(status).set_body_raw(body, ct))
        .mount(server)
        .await;
}

async fn sent(server: &MockServer) -> Value {
    let r = server
        .received_requests()
        .await
        .unwrap()
        .pop()
        .expect("a request");
    serde_json::from_slice(&r.body).unwrap()
}

#[tokio::test]
async fn streams_ndjson_deltas() {
    let server = MockServer::start().await;
    mount(
        &server,
        200,
        fixture("chat-stream-qwen3.5-9b-nothink-warm.ndjson"),
        "application/x-ndjson",
    )
    .await;
    let (tx, mut rx) = mpsc::channel(16);
    let res = client(&server).stream(QWEN, &req(), tx).await.unwrap();

    let mut deltas = Vec::new();
    while let Some(LlmEvent::TextDelta(d)) = rx.recv().await {
        deltas.push(d);
    }
    assert_eq!(
        deltas,
        vec!["You", " are", " confirmed", " for", " Friday", "."]
    );
    assert_eq!(res.text, "You are confirmed for Friday.");
    assert_eq!(res.stop, StopReason::EndTurn);
    assert_eq!((res.input_tokens, res.output_tokens), (26, 7));
    assert_eq!(sent(&server).await["stream"], true);
}

#[tokio::test]
async fn complete_parses_non_streaming_reply() {
    let server = MockServer::start().await;
    mount(
        &server,
        200,
        fixture("chat-nonstream-qwen3.5-9b-nothink-cold.json"),
        "application/json",
    )
    .await;
    let res = client(&server).complete(QWEN, &req()).await.unwrap();
    assert_eq!(res.text, "You are confirmed to be in for this Friday.");
    assert_eq!(res.stop, StopReason::EndTurn);
    assert_eq!((res.input_tokens, res.output_tokens), (26, 11));
    assert_eq!(sent(&server).await["stream"], false);
    assert_eq!(client(&server).provider(), "ollama");
}

#[tokio::test]
async fn thinking_text_is_not_emitted_and_length_maps_to_max_tokens() {
    let server = MockServer::start().await;
    mount(
        &server,
        200,
        fixture("chat-stream-qwen3.5-9b-think-true-truncated.ndjson"),
        "application/x-ndjson",
    )
    .await;
    let (tx, mut rx) = mpsc::channel(512);
    let res = client(&server).stream(QWEN, &req(), tx).await.unwrap();
    assert_eq!(res.text, "Yes");
    assert_eq!(res.stop, StopReason::MaxTokens);
    assert_eq!(rx.recv().await, Some(LlmEvent::TextDelta("Yes".into())));
    assert_eq!(rx.recv().await, None);
}

#[tokio::test]
async fn sends_images_base64() {
    let server = MockServer::start().await;
    mount(
        &server,
        200,
        fixture("holo-airdrop-800x600-format-schema.json"),
        "application/json",
    )
    .await;
    let mut r = req();
    r.messages = vec![LlmMessage {
        role: Role::User,
        parts: vec![
            Part::ImagePng(vec![0x89, 0x50, 0x4e, 0x47]),
            Part::Text("Where should I click to open AirDrop?".into()),
        ],
    }];
    client(&server).complete(HOLO, &r).await.unwrap();
    let b = sent(&server).await;
    let msgs = b["messages"].as_array().unwrap();
    assert_eq!(
        msgs[0],
        json!({"role": "system", "content": "You write text that Wingsuit types."})
    );
    assert_eq!(msgs[1]["role"], "user");
    assert_eq!(msgs[1]["content"], "Where should I click to open AirDrop?");
    // Raw base64, no `data:` prefix.
    assert_eq!(msgs[1]["images"], json!(["iVBORw=="]));
}

#[tokio::test]
async fn json_format_passthrough() {
    let schema = json!({
        "type": "object",
        "properties": {"point_2d": {"type": "array", "items": {"type": "integer"}, "minItems": 2, "maxItems": 2}},
        "required": ["point_2d"]
    });
    let server = MockServer::start().await;
    mount(
        &server,
        200,
        fixture("holo-airdrop-800x600-format-schema.json"),
        "application/json",
    )
    .await;
    let mut r = req();
    r.json_schema = Some(schema.clone());
    let res = client(&server).complete(HOLO, &r).await.unwrap();
    assert_eq!(sent(&server).await["format"], schema);
    // The structured answer comes back as text for the caller to parse (Holo: 0-1000 points).
    let v: Value = serde_json::from_str(&res.text).unwrap();
    assert_eq!(v["point_2d"], json!([433, 805]));

    // Without a schema, no `format` key at all.
    r.json_schema = None;
    client(&server).complete(HOLO, &r).await.unwrap();
    assert!(sent(&server).await.get("format").is_none());
}

#[tokio::test]
async fn keep_alive_sent() {
    let server = MockServer::start().await;
    mount(
        &server,
        200,
        fixture("chat-nonstream-qwen3.5-9b-nothink-cold.json"),
        "application/json",
    )
    .await;
    // Default is 5m.
    client(&server).complete(QWEN, &req()).await.unwrap();
    assert_eq!(sent(&server).await["keep_alive"], "5m");
    // Explicit duration string.
    let c = OllamaClient::new(Url::parse(&server.uri()).unwrap(), Some("30m".into()));
    c.complete(QWEN, &req()).await.unwrap();
    assert_eq!(sent(&server).await["keep_alive"], "30m");
    // A bare number of seconds goes out as a number (0 means "unload now").
    let c = OllamaClient::new(Url::parse(&server.uri()).unwrap(), Some("0".into()));
    c.complete(QWEN, &req()).await.unwrap();
    assert_eq!(sent(&server).await["keep_alive"], json!(0));
}

#[tokio::test]
async fn think_false_and_num_ctx_always_sent() {
    let json_server = MockServer::start().await;
    mount(
        &json_server,
        200,
        fixture("chat-nonstream-qwen3.5-9b-nothink-cold.json"),
        "application/json",
    )
    .await;
    let nd_server = MockServer::start().await;
    mount(
        &nd_server,
        200,
        fixture("chat-stream-qwen3.5-9b-nothink-warm.ndjson"),
        "application/x-ndjson",
    )
    .await;

    let mut with_everything = req();
    with_everything.json_schema = Some(json!({"type": "object"}));
    with_everything.messages[0]
        .parts
        .push(Part::ImagePng(vec![1, 2, 3]));
    for r in [req(), with_everything] {
        for stream in [false, true] {
            let b = if stream {
                let (tx, _rx) = mpsc::channel(16);
                client(&nd_server).stream(QWEN, &r, tx).await.unwrap();
                sent(&nd_server).await
            } else {
                client(&json_server).complete(QWEN, &r).await.unwrap();
                sent(&json_server).await
            };
            // The server defaults to thinking ON and a 64K context; never leave either to chance.
            assert_eq!(b["think"], json!(false), "stream={stream}");
            assert_eq!(b["options"]["num_ctx"], json!(8192), "stream={stream}");
            assert_eq!(b["options"]["num_predict"], json!(400));
            assert_eq!(b["model"], QWEN);
            for k in ["temperature", "top_p", "top_k"] {
                assert!(b.get(k).is_none() && b["options"].get(k).is_none(), "{k}");
            }
        }
    }
}

#[tokio::test]
async fn model_not_found_maps_to_status() {
    let server = MockServer::start().await;
    mount(
        &server,
        404,
        fixture("error-404-model-not-found.json"),
        "application/json",
    )
    .await;
    let err = client(&server)
        .complete("no-such-model:1b", &req())
        .await
        .unwrap_err();
    assert_eq!(
        err,
        LlmError::Status(404, "model 'no-such-model:1b' not found".into())
    );
    let (tx, _rx) = mpsc::channel(4);
    let err = client(&server)
        .stream("no-such-model:1b", &req(), tx)
        .await
        .unwrap_err();
    assert!(matches!(err, LlmError::Status(404, _)), "{err:?}");
}

#[tokio::test]
async fn error_line_mid_stream_is_terminal() {
    let server = MockServer::start().await;
    let body = concat!(
        r#"{"model":"m","message":{"role":"assistant","content":"Hel"},"done":false}"#,
        "\n",
        r#"{"error":"llama runner process has terminated"}"#,
        "\n",
    );
    mount(&server, 200, body.into(), "application/x-ndjson").await;
    let (tx, mut rx) = mpsc::channel(4);
    let err = client(&server).stream(QWEN, &req(), tx).await.unwrap_err();
    assert!(
        matches!(&err, LlmError::Http(m) if m.contains("llama runner")),
        "{err:?}"
    );
    assert_eq!(rx.recv().await, Some(LlmEvent::TextDelta("Hel".into())));
}

#[tokio::test]
async fn truncated_stream_without_done_is_an_error() {
    let server = MockServer::start().await;
    let body = r#"{"model":"m","message":{"role":"assistant","content":"Hel"},"done":false}"#;
    mount(&server, 200, body.into(), "application/x-ndjson").await; // no trailing newline either
    let (tx, mut rx) = mpsc::channel(4);
    let err = client(&server).stream(QWEN, &req(), tx).await.unwrap_err();
    assert!(matches!(err, LlmError::Http(_)), "{err:?}");
    assert_eq!(rx.recv().await, Some(LlmEvent::TextDelta("Hel".into())));
}

#[tokio::test]
async fn local_only_by_default_refuses_before_network() {
    let server = MockServer::start().await;
    mount(
        &server,
        200,
        fixture("chat-nonstream-qwen3.5-9b-nothink-cold.json"),
        "application/json",
    )
    .await;
    // 0.0.0.0 is not loopback but reaches the mock, so only the policy can stop the request.
    let base = Url::parse(&format!("http://0.0.0.0:{}", server.address().port())).unwrap();
    let c = OllamaClient::new(base.clone(), None);
    assert!(matches!(
        c.complete(QWEN, &req()).await,
        Err(LlmError::Blocked(_))
    ));
    let (tx, _rx) = mpsc::channel(4);
    assert!(matches!(
        c.stream(QWEN, &req(), tx).await,
        Err(LlmError::Blocked(_))
    ));
    assert_eq!(server.received_requests().await.unwrap().len(), 0);

    // Control: the same URL does reach the mock when nothing blocks it, so the 0 above is the
    // policy's doing. (There is no opt-out on the client; use a plain HTTP client.)
    let status = reqwest::Client::new()
        .post(format!("{base}api/chat"))
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .status();
    assert!(status.is_success());
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn unload_sends_keep_alive_zero_and_no_messages() {
    let server = MockServer::start().await;
    mount(
        &server,
        200,
        fixture("chat-unload.json"),
        "application/json",
    )
    .await;
    client(&server).unload(HOLO).await.unwrap();
    let b = sent(&server).await;
    assert_eq!(b["model"], HOLO);
    assert_eq!(b["messages"], json!([]));
    assert_eq!(b["keep_alive"], json!(0));
}

#[tokio::test]
async fn invalid_requests_are_rejected_before_the_network() {
    let server = MockServer::start().await;
    mount(
        &server,
        200,
        fixture("chat-nonstream-qwen3.5-9b-nothink-cold.json"),
        "application/json",
    )
    .await;
    let mut r = req();
    r.messages.clear();
    assert!(matches!(
        client(&server).complete(QWEN, &r).await,
        Err(LlmError::Parse(_))
    ));
    assert_eq!(server.received_requests().await.unwrap().len(), 0);
}

async fn bodies(server: &MockServer) -> Vec<Value> {
    server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .map(|r| serde_json::from_slice(&r.body).unwrap())
        .collect()
}

#[tokio::test]
async fn switching_models_unloads_the_previous_one_first() {
    let server = MockServer::start().await;
    mount(
        &server,
        200,
        fixture("chat-nonstream-qwen3.5-9b-nothink-cold.json"),
        "application/json",
    )
    .await;
    let c = client(&server);
    c.complete(QWEN, &req()).await.unwrap();
    c.complete(HOLO, &req()).await.unwrap();

    let b = bodies(&server).await;
    assert_eq!(b.len(), 3, "{b:#?}");
    assert_eq!(b[0]["model"], QWEN);
    assert!(!b[0]["messages"].as_array().unwrap().is_empty());
    // The unload for qwen arrives before Holo's chat request.
    assert_eq!(b[1]["model"], QWEN);
    assert_eq!(b[1]["messages"], json!([]));
    assert_eq!(b[1]["keep_alive"], json!(0));
    assert_eq!(b[2]["model"], HOLO);
    assert!(!b[2]["messages"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn streaming_switch_unloads_too_and_same_model_does_not() {
    let server = MockServer::start().await;
    mount(
        &server,
        200,
        fixture("chat-stream-qwen3.5-9b-nothink-warm.ndjson"),
        "application/x-ndjson",
    )
    .await;
    let c = client(&server);
    let (tx, _rx) = mpsc::channel(64);
    c.stream(QWEN, &req(), tx).await.unwrap();
    let (tx, _rx) = mpsc::channel(64);
    c.stream(QWEN, &req(), tx).await.unwrap();
    assert_eq!(server.received_requests().await.unwrap().len(), 2);

    let (tx, _rx) = mpsc::channel(64);
    c.stream(HOLO, &req(), tx).await.unwrap();
    let b = bodies(&server).await;
    assert_eq!(b.len(), 4, "{b:#?}");
    assert_eq!(b[2]["model"], QWEN);
    assert_eq!(b[2]["keep_alive"], json!(0));
    assert_eq!(b[3]["model"], HOLO);
}

#[tokio::test]
async fn invalid_request_does_not_unload_anything() {
    let server = MockServer::start().await;
    mount(
        &server,
        200,
        fixture("chat-nonstream-qwen3.5-9b-nothink-cold.json"),
        "application/json",
    )
    .await;
    let c = client(&server);
    c.complete(QWEN, &req()).await.unwrap();
    let mut bad = req();
    bad.messages.clear();
    assert!(c.complete(HOLO, &bad).await.is_err());
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn stalled_error_body_cannot_hang_stream() {
    let base = common::stalled_body_server(503, Duration::from_secs(30)).await;
    let c = OllamaClient::new(base, None).with_timeouts(Timeouts {
        connect: Duration::from_secs(5),
        idle: Duration::from_millis(300),
        total: Duration::from_secs(5),
    });
    let (tx, _rx) = mpsc::channel(4);
    let res = tokio::time::timeout(Duration::from_secs(5), c.stream(QWEN, &req(), tx))
        .await
        .expect("stream() must not wait for a stalled error body");
    assert!(matches!(res, Err(LlmError::Status(503, _))), "{res:?}");
}
