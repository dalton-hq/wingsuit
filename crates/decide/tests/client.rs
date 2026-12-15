//! `HttpDecider` against a wiremock server serving recorded fixtures, and `FakeDecider`.

use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use url::Url;
use wingsuit_decide::wire::{Answer, Question, SystemOneRequest, SystemOneResponse};
use wingsuit_decide::{DecideError, Decider, FakeDecider, HttpDecider};
use wiremock::matchers::{body_json, header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/reference/systemone-fixtures")
}

fn load(rel: &str) -> Value {
    let p = fixtures_dir().join(rel);
    let text = std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
    serde_json::from_str(&text).unwrap()
}

fn endpoint(server: &MockServer) -> Url {
    Url::parse(&format!("{}/v1/systemone", server.uri())).unwrap()
}

fn decider(server: &MockServer, key: Option<&str>) -> HttpDecider {
    HttpDecider::new(
        endpoint(server),
        "kev-latest".into(),
        Duration::from_secs(5),
        key.map(str::to_string),
    )
}

fn one_noul() -> SystemOneRequest {
    SystemOneRequest {
        state: "hi".into(),
        model: "kev-latest".into(),
        questions: BTreeMap::from([(
            "for_me".to_string(),
            Question::Noul {
                instructions: "Is this addressed to the assistant?".into(),
                criteria: None,
            },
        )]),
    }
}

async fn mount_ok(server: &MockServer, body: Value) {
    Mock::given(method("POST"))
        .and(path("/v1/systemone"))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(server)
        .await;
}

#[tokio::test]
async fn posts_json_and_parses() {
    let server = MockServer::start().await;
    let sent = load("kev-0.8b/bundle-5.request.json");
    let req: SystemOneRequest = serde_json::from_value(sent.clone()).unwrap();
    Mock::given(method("POST"))
        .and(path("/v1/systemone"))
        .and(header("content-type", "application/json"))
        .and(body_json(sent))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(load("kev-0.8b/bundle-5.response.json")["body"].clone()),
        )
        .expect(1)
        .mount(&server)
        .await;

    let resp = decider(&server, None).ask(&req).await.unwrap();
    assert_eq!(resp.answers.len(), 5);
    assert_eq!(resp.server_ms, Some(226.5));
    match &resp.answers["kind"] {
        Answer::Choice { best, probs } => {
            assert_eq!(best, "command");
            assert_eq!(probs["command"], 0.6234);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(resp.answers["for_me"], Answer::Noul { yes: 0.5013 });
}

#[tokio::test]
async fn choice_options_reach_the_wire_in_the_order_sent() {
    // Read the raw bytes: `body_json` compares `Value`s, which ignore key order.
    let server = MockServer::start().await;
    let names: Vec<String> = (1..=12).map(|n| n.to_string()).collect();
    let probs: serde_json::Map<String, Value> = names
        .iter()
        .map(|n| (n.clone(), json!(1.0 / 12.0)))
        .collect();
    mount_ok(
        &server,
        json!({"answers": {"pick": {"type": "choice", "choice": "1", "probabilities": probs}}}),
    )
    .await;
    let req = SystemOneRequest {
        state: "s".into(),
        model: "kev-latest".into(),
        questions: BTreeMap::from([(
            "pick".to_string(),
            Question::Choice {
                instructions: "Which one?".into(),
                criteria: names
                    .iter()
                    .map(|n| (n.clone(), format!("opt {n}")))
                    .collect(),
            },
        )]),
    };
    decider(&server, None).ask(&req).await.unwrap();
    let got = server.received_requests().await.unwrap().pop().unwrap();
    let text = String::from_utf8(got.body).unwrap();
    let pos: Vec<usize> = names
        .iter()
        .map(|k| {
            text.find(&format!("\"{k}\":\"opt {k}\""))
                .unwrap_or_else(|| panic!("{k}: {text}"))
        })
        .collect();
    assert!(pos.windows(2).all(|w| w[0] < w[1]), "{text}");
}

#[tokio::test]
async fn empty_model_is_filled_from_the_decider() {
    let server = MockServer::start().await;
    mount_ok(
        &server,
        load("kev-0.8b/edge/ok-auth.json")["response"]["body"].clone(),
    )
    .await;
    let mut req = one_noul();
    req.model = String::new();
    decider(&server, None).ask(&req).await.unwrap();
    let got = server.received_requests().await.unwrap().pop().unwrap();
    let body: Value = serde_json::from_slice(&got.body).unwrap();
    assert_eq!(body["model"], json!("kev-latest"));
}

#[tokio::test]
async fn bearer_header_when_key() {
    let server = MockServer::start().await;
    mount_ok(
        &server,
        load("kev-0.8b/edge/ok-auth.json")["response"]["body"].clone(),
    )
    .await;

    decider(&server, Some("wingsuit-test-key"))
        .ask(&one_noul())
        .await
        .unwrap();
    decider(&server, None).ask(&one_noul()).await.unwrap();

    let reqs = server.received_requests().await.unwrap();
    assert_eq!(reqs.len(), 2);
    assert_eq!(
        reqs[0]
            .headers
            .get("authorization")
            .unwrap()
            .to_str()
            .unwrap(),
        "Bearer wingsuit-test-key"
    );
    assert!(reqs[1].headers.get("authorization").is_none());
}

#[tokio::test]
async fn timeout_maps_to_timeout() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/systemone"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(load("kev-0.8b/edge/ok-auth.json")["response"]["body"].clone())
                .set_delay(Duration::from_millis(500)),
        )
        .mount(&server)
        .await;
    let d = HttpDecider::new(
        endpoint(&server),
        "kev-latest".into(),
        Duration::from_millis(100),
        None,
    );
    let t0 = Instant::now();
    assert_eq!(d.ask(&one_noul()).await, Err(DecideError::Timeout));
    assert!(
        t0.elapsed() < Duration::from_millis(400),
        "{:?}",
        t0.elapsed()
    );
}

#[tokio::test]
async fn status_500_maps_to_status() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/systemone"))
        .respond_with(ResponseTemplate::new(500).set_body_string("Internal Server Error"))
        .mount(&server)
        .await;
    assert_eq!(
        decider(&server, None).ask(&one_noul()).await,
        Err(DecideError::Status(500, "Internal Server Error".into()))
    );
}

#[tokio::test]
async fn error_fixtures_map_to_status() {
    for (rel, code, msg) in [
        (
            "kev-0.8b/edge/err-auth-wrong.json",
            401,
            "missing or invalid API key; send Authorization: Bearer <KEV_API_KEY>",
        ),
        (
            "kev-0.8b/edge/err-empty-questions.json",
            422,
            "Dictionary should have at least 1 item after validation, not 0",
        ),
        (
            "laya-verdict/edge/err-empty-questions.json",
            400,
            "questions must contain at least one question",
        ),
    ] {
        let server = MockServer::start().await;
        let case = load(rel);
        Mock::given(method("POST"))
            .and(path("/v1/systemone"))
            .respond_with(
                ResponseTemplate::new(code).set_body_json(case["response"]["body"].clone()),
            )
            .mount(&server)
            .await;
        assert_eq!(
            decider(&server, None).ask(&one_noul()).await,
            Err(DecideError::Status(code, msg.into())),
            "{rel}"
        );
    }
}

#[tokio::test]
async fn non_json_success_is_parse_error() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/systemone"))
        .respond_with(ResponseTemplate::new(200).set_body_string("not json"))
        .mount(&server)
        .await;
    match decider(&server, None).ask(&one_noul()).await {
        Err(DecideError::Parse(_)) => {}
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn refused_maps_to_unavailable() {
    let d = HttpDecider::new(
        Url::parse("http://127.0.0.1:1/v1/systemone").unwrap(),
        "kev-latest".into(),
        Duration::from_secs(2),
        None,
    );
    match d.ask(&one_noul()).await {
        Err(DecideError::Unavailable(_)) => {}
        other => panic!("{other:?}"),
    }
    match d.health().await {
        Err(DecideError::Unavailable(_)) => {}
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn health_uses_v1_models() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .and(header("authorization", "Bearer k"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(load("kev-0.8b/models.response.json")),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/health"))
        .respond_with(ResponseTemplate::new(200))
        .expect(0)
        .mount(&server)
        .await;
    decider(&server, Some("k")).health().await.unwrap();
}

#[tokio::test]
async fn health_falls_back_to_health_on_404() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(
            ResponseTemplate::new(404)
                .set_body_json(json!({"error": {"type": "not_found", "message": "not found"}})),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/health"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(load("laya-verdict/models.response.json")["health"].clone()),
        )
        .expect(1)
        .mount(&server)
        .await;
    decider(&server, None).health().await.unwrap();
}

#[tokio::test]
async fn health_reports_auth_failure() {
    let server = MockServer::start().await;
    let case = load("kev-0.8b/edge/err-auth-models.json");
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(401).set_body_json(case["response"]["body"].clone()))
        .mount(&server)
        .await;
    assert_eq!(
        decider(&server, None).health().await,
        Err(DecideError::Status(
            401,
            "missing or invalid API key; send Authorization: Bearer <KEV_API_KEY>".into()
        ))
    );
}

#[tokio::test]
async fn name_is_the_model() {
    let server = MockServer::start().await;
    assert_eq!(decider(&server, None).name(), "kev-latest");
}

#[tokio::test]
async fn fake_records_requests() {
    let fake = FakeDecider::new(|req: &SystemOneRequest| {
        Ok(SystemOneResponse {
            answers: req
                .questions
                .keys()
                .map(|k| (k.clone(), Answer::Noul { yes: 0.9 }))
                .collect(),
            server_ms: None,
        })
    })
    .with_delay(Duration::from_millis(30));
    assert_eq!(fake.name(), "fake");

    let mut second = one_noul();
    second.state = "bye".into();
    let t0 = Instant::now();
    let a = fake.ask(&one_noul()).await.unwrap();
    fake.ask(&second).await.unwrap();
    assert!(
        t0.elapsed() >= Duration::from_millis(60),
        "{:?}",
        t0.elapsed()
    );
    assert_eq!(a.answers["for_me"], Answer::Noul { yes: 0.9 });
    assert_eq!(fake.requests(), vec![one_noul(), second]);

    let failing = FakeDecider::new(|_| Err(DecideError::Unavailable("down".into())));
    assert_eq!(
        failing.ask(&one_noul()).await,
        Err(DecideError::Unavailable("down".into()))
    );
    assert_eq!(failing.requests().len(), 1);
}

/// Live smoke test against the Kev on this Mac. Run with `cargo test -- --ignored`.
#[tokio::test]
#[ignore]
async fn live_kev_answers() {
    let d = HttpDecider::new(
        Url::parse("http://127.0.0.1:8080/v1/systemone").unwrap(),
        "kev-latest".into(),
        Duration::from_secs(10),
        std::env::var("KEV_API_KEY").ok(),
    );
    d.health().await.unwrap();
    let resp = d.ask(&one_noul()).await.unwrap();
    assert!(matches!(resp.answers["for_me"], Answer::Noul { .. }));
}
