use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use url::Url;
use wingsuit_llm::http::Timeouts;
use wingsuit_llm::ollama::OllamaClient;
use wingsuit_llm::{LlmClient, LlmError, LlmEvent, LlmMessage, LlmRequest, Part, Role, StopReason};
use wiremock::matchers::{body_partial_json, method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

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

/// On a Mac under 32 GB (24 GB here: 16 GB cannot load a 9B at all) the 9B models leave memory
/// soon after the last call; anything else, an explicit keep-alive, or a big Mac keeps the default.
#[tokio::test]
async fn nine_b_models_get_a_short_keep_alive_on_small_macs() {
    const GIB: u64 = 1 << 30;
    let server = MockServer::start().await;
    mount(
        &server,
        200,
        fixture("chat-nonstream-qwen3.5-9b-nothink-cold.json"),
        "application/json",
    )
    .await;
    let url = || Url::parse(&server.uri()).unwrap();
    let small = OllamaClient::new(url(), None).with_memory(24 * GIB);
    for model in [QWEN, HOLO] {
        small.complete(model, &req()).await.unwrap();
        assert_eq!(sent(&server).await["keep_alive"], "2m", "{model}");
    }
    small.complete("qwen3.5:4b", &req()).await.unwrap();
    assert_eq!(sent(&server).await["keep_alive"], "5m");
    // Memory unknown (the read failed): a small Mac.
    let unknown = OllamaClient::new(url(), None).with_memory(0);
    unknown.complete(QWEN, &req()).await.unwrap();
    assert_eq!(sent(&server).await["keep_alive"], "2m");
    let big = OllamaClient::new(url(), None).with_memory(32 * GIB);
    big.complete(QWEN, &req()).await.unwrap();
    assert_eq!(sent(&server).await["keep_alive"], "5m");
    let chosen = OllamaClient::new(url(), Some("30m".into())).with_memory(24 * GIB);
    chosen.complete(QWEN, &req()).await.unwrap();
    assert_eq!(sent(&server).await["keep_alive"], "30m");
}

#[test]
fn nine_b_names() {
    use wingsuit_llm::ollama::is_9b;
    for m in [QWEN, HOLO, "qwen3.5:9B", "foo-9b"] {
        assert!(is_9b(m), "{m}");
    }
    for m in [
        "qwen3.5:4b",
        "llama-19b",
        "tiny-0.9b",
        "x:9bx",
        "qwen3.5:27b",
    ] {
        assert!(!is_9b(m), "{m}");
    }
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
            // Constrain structured results. Free-form writing keeps its model defaults.
            assert_eq!(
                b["options"].get("temperature"),
                r.json_schema.as_ref().map(|_| json!(0)).as_ref()
            );
            assert!(b.get("temperature").is_none());
            for k in ["top_p", "top_k"] {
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

// ---- model lease ---------------------------------------------------------------------------
//
// qwen and Holo are never resident together, even with several requests in flight. These tests
// record when each request reaches the mock, so they can prove the ordering without sleeping
// for a fixed time.

type Log = Arc<Mutex<Vec<(&'static str, Instant)>>>;

/// How long the mock holds back a "slow" reply. Any unload that arrives sooner than this after
/// the chat request it follows was sent while that chat was still in flight.
const SLOW: Duration = Duration::from_millis(600);
const LIMIT: Duration = Duration::from_secs(10);

fn labels(log: &Log) -> Vec<&'static str> {
    log.lock().unwrap().iter().map(|(l, _)| *l).collect()
}

fn when(log: &Log, label: &str) -> Instant {
    log.lock()
        .unwrap()
        .iter()
        .find(|(l, _)| *l == label)
        .unwrap_or_else(|| panic!("no `{label}` request in {:?}", labels(log)))
        .1
}

/// Waits (bounded) until the mock has seen `label`.
async fn seen(log: &Log, label: &str) {
    tokio::time::timeout(LIMIT, async {
        while !labels(log).contains(&label) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("mock never saw `{label}`: {:?}", labels(log)));
}

/// A mock route for `model`: a chat request (`think: false`) or an unload (`keep_alive: 0`).
async fn route(
    server: &MockServer,
    log: &Log,
    label: &'static str,
    matcher: Value,
    status: u16,
    body: Vec<u8>,
    delay: Duration,
) {
    let log = Arc::clone(log);
    Mock::given(method("POST"))
        .and(path("/api/chat"))
        .and(body_partial_json(matcher))
        .respond_with(move |_: &Request| {
            log.lock().unwrap().push((label, Instant::now()));
            ResponseTemplate::new(status)
                .set_body_raw(body.clone(), "application/x-ndjson")
                .set_delay(delay)
        })
        .mount(server)
        .await;
}

fn chat(model: &str) -> Value {
    json!({"model": model, "think": false})
}

fn unload(model: &str) -> Value {
    json!({"model": model, "keep_alive": 0})
}

fn stream_body() -> Vec<u8> {
    fixture("chat-stream-qwen3.5-9b-nothink-warm.ndjson")
}

/// Mounts chat and unload routes for qwen and Holo. `qwen_delay` slows qwen's chat reply.
async fn two_models(server: &MockServer, qwen_delay: Duration) -> Log {
    let log: Log = Arc::default();
    route(
        server,
        &log,
        "qwen chat",
        chat(QWEN),
        200,
        stream_body(),
        qwen_delay,
    )
    .await;
    route(
        server,
        &log,
        "qwen unload",
        unload(QWEN),
        200,
        fixture("chat-unload.json"),
        Duration::ZERO,
    )
    .await;
    route(
        server,
        &log,
        "holo chat",
        chat(HOLO),
        200,
        stream_body(),
        Duration::ZERO,
    )
    .await;
    route(
        server,
        &log,
        "holo unload",
        unload(HOLO),
        200,
        fixture("chat-unload-holo.json"),
        Duration::ZERO,
    )
    .await;
    log
}

fn run_stream(
    c: &Arc<OllamaClient>,
    model: &'static str,
) -> tokio::task::JoinHandle<Result<wingsuit_llm::LlmResponse, LlmError>> {
    let c = Arc::clone(c);
    tokio::spawn(async move {
        let (tx, _rx) = mpsc::channel(64);
        c.stream(model, &req(), tx).await
    })
}

async fn finish(h: tokio::task::JoinHandle<Result<wingsuit_llm::LlmResponse, LlmError>>) {
    tokio::time::timeout(LIMIT, h)
        .await
        .expect("request hung")
        .expect("task panicked")
        .expect("request failed");
}

#[tokio::test]
async fn concurrent_switch_never_overlaps() {
    let server = MockServer::start().await;
    let log = two_models(&server, SLOW).await;
    let c = Arc::new(client(&server));

    let qwen = run_stream(&c, QWEN);
    seen(&log, "qwen chat").await;
    // qwen is mid-flight now. Holo must wait for it.
    let holo = run_stream(&c, HOLO);
    finish(qwen).await;
    finish(holo).await;

    assert_eq!(labels(&log), ["qwen chat", "qwen unload", "holo chat"]);
    // qwen's reply is held back for SLOW, so an unload that follows it by less than SLOW was sent
    // while qwen was still streaming.
    let held = when(&log, "qwen unload") - when(&log, "qwen chat");
    assert!(
        held >= SLOW,
        "qwen was unloaded {held:?} into a {SLOW:?} stream"
    );
    assert!(when(&log, "holo chat") >= when(&log, "qwen unload"));
}

#[tokio::test]
async fn same_model_requests_run_concurrently() {
    let server = MockServer::start().await;
    let log = two_models(&server, SLOW).await;
    let c = Arc::new(client(&server));

    let a = run_stream(&c, QWEN);
    let b = run_stream(&c, QWEN);
    finish(a).await;
    finish(b).await;

    let l = log.lock().unwrap().clone();
    assert_eq!(l.len(), 2, "{l:?}");
    assert!(l.iter().all(|(label, _)| *label == "qwen chat"));
    // The second request reached the mock while the first was still being held back.
    let gap = l[1].1 - l[0].1;
    assert!(
        gap < SLOW,
        "requests were serialised: second arrived {gap:?} later"
    );
}

#[tokio::test]
async fn dropped_stream_releases_lease() {
    let server = MockServer::start().await;
    let log = two_models(&server, Duration::from_secs(30)).await;
    let c = Arc::new(client(&server));

    let qwen = run_stream(&c, QWEN);
    seen(&log, "qwen chat").await;
    qwen.abort();
    let _ = qwen.await;

    let holo = run_stream(&c, HOLO);
    finish(holo).await;
    assert_eq!(labels(&log), ["qwen chat", "qwen unload", "holo chat"]);
}

#[tokio::test]
async fn dropped_receiver_releases_lease() {
    let server = MockServer::start().await;
    let log = two_models(&server, Duration::ZERO).await;
    let c = Arc::new(client(&server));

    let (tx, rx) = mpsc::channel(1);
    drop(rx);
    let res = tokio::time::timeout(LIMIT, c.stream(QWEN, &req(), tx))
        .await
        .expect("stream hung");
    assert!(res.is_err(), "a dropped consumer ends the stream: {res:?}");

    finish(run_stream(&c, HOLO)).await;
    assert_eq!(labels(&log), ["qwen chat", "qwen unload", "holo chat"]);
}

#[tokio::test]
async fn unload_failure_still_switches() {
    let server = MockServer::start().await;
    let log: Log = Arc::default();
    route(
        &server,
        &log,
        "qwen chat",
        chat(QWEN),
        200,
        stream_body(),
        Duration::ZERO,
    )
    .await;
    route(
        &server,
        &log,
        "qwen unload",
        unload(QWEN),
        500,
        b"{\"error\":\"boom\"}".to_vec(),
        Duration::ZERO,
    )
    .await;
    route(
        &server,
        &log,
        "holo chat",
        chat(HOLO),
        200,
        stream_body(),
        Duration::ZERO,
    )
    .await;
    let c = Arc::new(client(&server));

    finish(run_stream(&c, QWEN)).await;
    finish(run_stream(&c, HOLO)).await;
    assert_eq!(labels(&log), ["qwen chat", "qwen unload", "holo chat"]);
}

#[tokio::test]
async fn hung_unload_times_out_and_still_switches() {
    let server = MockServer::start().await;
    let log: Log = Arc::default();
    route(
        &server,
        &log,
        "qwen chat",
        chat(QWEN),
        200,
        stream_body(),
        Duration::ZERO,
    )
    .await;
    route(
        &server,
        &log,
        "qwen unload",
        unload(QWEN),
        200,
        fixture("chat-unload.json"),
        Duration::from_secs(30),
    )
    .await;
    route(
        &server,
        &log,
        "holo chat",
        chat(HOLO),
        200,
        stream_body(),
        Duration::ZERO,
    )
    .await;
    let c = Arc::new(client(&server).with_unload_timeout(Duration::from_millis(200)));

    finish(run_stream(&c, QWEN)).await;
    let started = Instant::now();
    finish(run_stream(&c, HOLO)).await;
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "the unload's own timeout applies"
    );
    assert_eq!(labels(&log), ["qwen chat", "qwen unload", "holo chat"]);
}

#[tokio::test]
async fn waiting_requests_are_served_in_arrival_order() {
    let server = MockServer::start().await;
    let log = two_models(&server, SLOW).await;
    let c = Arc::new(client(&server));

    let a = run_stream(&c, QWEN);
    seen(&log, "qwen chat").await;
    let b = run_stream(&c, HOLO);
    tokio::time::sleep(Duration::from_millis(100)).await;
    // C wants the loaded model, but B is already waiting for it to be released: C may not
    // overtake B, or a steady stream of qwen requests would starve Holo for ever.
    let cc = run_stream(&c, QWEN);
    finish(a).await;
    finish(b).await;
    finish(cc).await;

    assert_eq!(
        labels(&log),
        [
            "qwen chat",
            "qwen unload",
            "holo chat",
            "holo unload",
            "qwen chat"
        ]
    );
    let held = when(&log, "qwen unload") - when(&log, "qwen chat");
    assert!(
        held >= SLOW,
        "qwen was unloaded {held:?} into a {SLOW:?} stream"
    );
}

/// A model too big for this Mac is refused before anything is sent, so Ollama never loads it.
#[tokio::test]
async fn a_model_too_big_for_this_mac_is_refused_before_any_request() {
    const GIB: u64 = 1 << 30;
    let server = MockServer::start().await;
    mount(
        &server,
        200,
        fixture("chat-nonstream-qwen3.5-9b-nothink-cold.json"),
        "application/json",
    )
    .await;
    let url = || Url::parse(&server.uri()).unwrap();
    let small = OllamaClient::new(url(), None).with_memory(16 * GIB);
    for model in [QWEN, HOLO] {
        let err = small.complete(model, &req()).await.unwrap_err();
        assert!(
            matches!(err, LlmError::NotEnoughMemory(_)),
            "{model}: {err:?}"
        );
        let text = err.to_string();
        assert!(text.contains(model) && text.contains("16 GB"), "{text}");
        // The message shows the estimate and the per-model limit.
        assert!(
            text.contains("6.4 GiB") && text.contains("5.6 GiB"),
            "{text}"
        );
        let (tx, _rx) = mpsc::channel(8);
        let err = small.stream(model, &req(), tx).await.unwrap_err();
        assert!(
            matches!(err, LlmError::NotEnoughMemory(_)),
            "{model}: {err:?}"
        );
    }
    assert!(server.received_requests().await.unwrap().is_empty());
    // A 4B model fits a 16 GB Mac; a 9B model fits from 24 GB; unknown memory never blocks.
    small.complete("qwen3.5:4b", &req()).await.unwrap();
    for ok in [
        OllamaClient::new(url(), None).with_memory(24 * GIB),
        OllamaClient::new(url(), None).with_memory(0),
        OllamaClient::new(url(), None),
    ] {
        ok.complete(QWEN, &req()).await.unwrap();
    }
}

#[test]
fn model_memory_fits() {
    use wingsuit_llm::ollama::{model_fits, param_billions};
    const GIB: u64 = 1 << 30;
    assert_eq!(param_billions(QWEN), Some(9.0));
    assert_eq!(param_billions(HOLO), Some(9.0));
    assert_eq!(param_billions("jaredpalmer/kev-0.8b"), Some(0.8));
    assert_eq!(param_billions("llama3.1:70b"), Some(70.0));
    assert_eq!(param_billions("llama3.1"), None);
    assert_eq!(param_billions("gemma3n:e4b"), None);
    assert!(model_fits("qwen3.5:4b", 8 * GIB));
    assert!(!model_fits(QWEN, 8 * GIB));
    assert!(!model_fits(QWEN, 16 * GIB));
    assert!(model_fits(QWEN, 24 * GIB));
    assert!(!model_fits("llama3.1:70b", 64 * GIB));
    assert!(model_fits("llama3.1", 8 * GIB), "unknown size is allowed");
    assert!(model_fits(QWEN, 0), "unknown memory is allowed");
}

// ---- loading early -------------------------------------------------------------------------

/// What Ollama says it has in memory.
async fn loaded(server: &MockServer, name: &str) {
    let list = ResponseTemplate::new(200).set_body_raw(fixture(name), "application/json");
    Mock::given(method("GET"))
        .and(path("/api/ps"))
        .respond_with(list)
        .mount(server)
        .await;
}

fn load(model: &str) -> Value {
    json!({"model": model, "stream": false})
}

#[tokio::test]
async fn a_preload_loads_the_model_and_asks_nothing() {
    let server = MockServer::start().await;
    loaded(&server, "ps-empty.json").await;
    mount(
        &server,
        200,
        fixture("chat-preload-load.json"),
        "application/json",
    )
    .await;
    assert_eq!(client(&server).preload(QWEN).await, Ok(true));
    assert_eq!(
        sent(&server).await,
        json!({
            "model": QWEN,
            "messages": [],
            "stream": false,
            "keep_alive": "5m",
            "options": {"num_ctx": 8192},
        })
    );
}

#[tokio::test]
async fn a_preload_never_pushes_another_model_out() {
    let server = MockServer::start().await;
    let log = two_models(&server, Duration::ZERO).await;
    loaded(&server, "ps-loaded.json").await;
    let c = client(&server);
    // qwen is in memory, whoever loaded it.
    assert_eq!(c.preload(HOLO).await, Ok(false));
    assert!(labels(&log).is_empty(), "{:?}", labels(&log));
}

#[tokio::test]
async fn a_preload_sends_nothing_on_a_small_mac_or_for_a_model_too_big() {
    let server = MockServer::start().await;
    for (gib, model) in [(0, QWEN), (16, QWEN), (24, QWEN), (32, "qwen3.5:70b")] {
        let c = client(&server).with_memory(gib << 30);
        assert_eq!(c.preload(model).await, Ok(false), "{gib} GiB, {model}");
    }
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_preload_stays_out_of_a_running_request() {
    let server = MockServer::start().await;
    let log = two_models(&server, SLOW).await;
    loaded(&server, "ps-empty.json").await;
    let c = Arc::new(client(&server));
    let running = run_stream(&c, QWEN);
    seen(&log, "qwen chat").await;
    assert_eq!(c.preload(HOLO).await, Ok(false));
    finish(running).await;
    assert_eq!(labels(&log), ["qwen chat"]);
}

#[tokio::test]
async fn a_preload_gives_way_to_a_request_for_another_model() {
    let server = MockServer::start().await;
    let log = two_models(&server, Duration::ZERO).await;
    loaded(&server, "ps-empty.json").await;
    route(
        &server,
        &log,
        "qwen load",
        load(QWEN),
        200,
        fixture("chat-preload-load.json"),
        Duration::from_secs(30),
    )
    .await;
    let c = Arc::new(client(&server));
    let early = {
        let c = Arc::clone(&c);
        tokio::spawn(async move { c.preload(QWEN).await })
    };
    seen(&log, "qwen load").await;
    // `finish` allows 10 s, so this request did not wait for the 30 s load.
    finish(run_stream(&c, HOLO)).await;
    assert_eq!(early.await.unwrap(), Ok(false));
    assert_eq!(labels(&log), ["qwen load", "qwen unload", "holo chat"]);
}
