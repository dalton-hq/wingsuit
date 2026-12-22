//! The OpenAI-compatible client (OpenRouter, xAI, Gemini, OpenAI, Groq, Cerebras), against a
//! loopback mock. Hermetic: no real provider is reached.

use serde_json::{Value, json};
use tokio::sync::mpsc;
use url::Url;
use wingsuit_llm::compat::{CompatClient, account_provider, compat_model, list_models, provider};
use wingsuit_llm::{
    Effort, LlmClient, LlmError, LlmEvent, LlmMessage, LlmRequest, Part, Role, StopReason,
};
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn req(schema: Option<Value>) -> LlmRequest {
    LlmRequest {
        system: "You drive a Mac.".into(),
        messages: vec![LlmMessage {
            role: Role::User,
            parts: vec![Part::ImagePng(vec![1, 2, 3]), Part::Text("solve it".into())],
        }],
        max_tokens: 4096,
        effort: Some(Effort::Low),
        json_schema: schema,
    }
}

fn client(server: &MockServer, name: &str) -> CompatClient {
    CompatClient::new(
        provider(name).unwrap(),
        Url::parse(&format!("{}/v1", server.uri())).unwrap(),
        "sk-test".into(),
        false,
    )
}

async fn sent(server: &MockServer) -> Value {
    let r = server.received_requests().await.unwrap().pop().unwrap();
    serde_json::from_slice(&r.body).unwrap()
}

fn sse(chunks: &[Value]) -> String {
    let mut out = String::new();
    for c in chunks {
        out.push_str(&format!("data: {c}\n\n"));
    }
    out.push_str("data: [DONE]\n\n");
    out
}

#[test]
fn a_prefixed_model_id_names_its_provider() {
    let (p, model) = compat_model("openrouter:google/gemini-3.5-flash").unwrap();
    assert_eq!((p.name, model), ("openrouter", "google/gemini-3.5-flash"));
    let (p, model) = compat_model("cerebras:gpt-oss-120b@low").unwrap();
    assert_eq!((p.name, model), ("cerebras", "gpt-oss-120b@low"));
    for name in ["xai", "gemini", "openai", "groq"] {
        assert_eq!(compat_model(&format!("{name}:m")).unwrap().0.name, name);
    }
    // Claude ids and unknown prefixes are not compatible-provider models.
    assert!(compat_model("claude-haiku-5-5:no-thinking").is_none());
    assert!(compat_model("nowhere:model").is_none());
    assert!(compat_model("openrouter:").is_none());
}

/// Another account of a provider is `provider#<uuid>`: it names the same provider, and its model
/// comes without the account.
#[test]
fn an_account_id_names_its_provider() {
    let uuid = "3f2b8c1e-9a4d-4e6f-b2a1-0c9d8e7f6a5b";
    assert_eq!(account_provider("openrouter").unwrap().name, "openrouter");
    let account = format!("xai#{uuid}");
    assert_eq!(account_provider(&account).unwrap().name, "xai");
    let id = format!("openrouter#{uuid}:google/gemini-3.5-flash@low");
    let (p, model) = compat_model(&id).unwrap();
    assert_eq!(
        (p.name, model),
        ("openrouter", "google/gemini-3.5-flash@low")
    );
    // An empty or invalid account id, or an unknown provider, is no account.
    let bad_accounts = [
        "openrouter#",
        "openrouter#a b",
        "openrouter#a_b",
        "openrouter#é",
        "nowhere#abc",
        "#abc",
        "",
    ];
    for bad in bad_accounts {
        assert!(account_provider(bad).is_none(), "{bad}");
        assert!(compat_model(&format!("{bad}:m")).is_none(), "{bad}");
    }
    assert!(compat_model(&format!("openrouter#{uuid}:")).is_none());
    // Claude's own suffixes stay Claude's.
    assert!(compat_model("claude-haiku-5-5:no-thinking").is_none());
}

#[tokio::test]
async fn complete_sends_a_chat_completion_with_the_key_image_and_schema() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .and(header("authorization", "Bearer sk-test"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{"message": {"role": "assistant", "content": "{\"done\":true}"}, "finish_reason": "stop"}],
            "usage": {"prompt_tokens": 120, "completion_tokens": 7}
        })))
        .mount(&server)
        .await;
    let schema = json!({"type": "object", "properties": {"done": {"type": "boolean"}}});
    let res = client(&server, "xai")
        .complete("grok-fast", &req(Some(schema.clone())))
        .await
        .unwrap();
    assert_eq!(res.text, "{\"done\":true}");
    assert_eq!(res.stop, StopReason::EndTurn);
    assert_eq!((res.input_tokens, res.output_tokens), (120, 7));
    let body = sent(&server).await;
    assert_eq!(body["model"], "grok-fast");
    assert_eq!(body["max_tokens"], 4096);
    assert_eq!(
        body["messages"][0],
        json!({"role": "system", "content": "You drive a Mac."})
    );
    assert_eq!(body["messages"][1]["role"], "user");
    assert_eq!(
        body["messages"][1]["content"][0]["image_url"]["url"],
        "data:image/png;base64,AQID"
    );
    assert_eq!(
        body["messages"][1]["content"][1],
        json!({"type": "text", "text": "solve it"})
    );
    assert_eq!(body["response_format"]["type"], "json_schema");
    assert_eq!(body["response_format"]["json_schema"]["schema"], schema);
    // Effort goes only where the model id asks for it: not every model takes it.
    assert!(body.get("reasoning_effort").is_none());
}

/// Claude gets one variant per kind of action, so it writes only the fields that kind takes.
/// Not every compatible provider takes such a union: they get it as one object with every field
/// required, null where a kind does not use it (the contract they always had).
#[tokio::test]
async fn strict_mode_gets_kinds_of_an_object_as_one_flat_object() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{"message": {"content": "{}"}, "finish_reason": "stop"}]
        })))
        .mount(&server)
        .await;
    let kind = |verbs: Value, fields: Value| {
        let mut props = json!({"do": {"type": "string", "enum": verbs}});
        let mut required = vec![json!("do")];
        for (k, v) in fields.as_object().unwrap() {
            props[k] = v.clone();
            required.push(json!(k));
        }
        json!({"type": "object", "properties": props, "required": required, "additionalProperties": false})
    };
    let nullable_int = json!({"anyOf": [{"type": "integer"}, {"type": "null"}]});
    let schema = json!({
        "type": "object",
        "properties": {"actions": {"type": "array", "items": {"anyOf": [
            kind(json!(["click", "select"]), json!({"n": {"type": "integer"}})),
            kind(json!(["click"]), json!({"at": {"type": "array", "items": {"type": "number"}}})),
            kind(json!(["type"]), json!({"n": nullable_int, "text": {"type": "string"}})),
            kind(json!(["wait", "look"]), json!({})),
        ]}}},
        "required": ["actions"],
        "additionalProperties": false
    });
    client(&server, "gemini")
        .complete("gemini-fast", &req(Some(schema)))
        .await
        .unwrap();
    let body = sent(&server).await;
    let item = &body["response_format"]["json_schema"]["schema"]["properties"]["actions"]["items"];
    assert_eq!(item["type"], "object", "{item}");
    assert_eq!(item["additionalProperties"], false);
    let mut required: Vec<&str> = item["required"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    required.sort_unstable();
    assert_eq!(required, ["at", "do", "n", "text"]);
    let mut verbs: Vec<&str> = item["properties"]["do"]["enum"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    verbs.sort_unstable();
    assert_eq!(verbs, ["click", "look", "select", "type", "wait"]);
    assert_eq!(item["properties"]["do"]["type"], "string");
    assert_eq!(
        item["properties"]["n"],
        json!({"anyOf": [{"type": "integer"}, {"type": "null"}]})
    );
    assert_eq!(
        item["properties"]["at"],
        json!({"anyOf": [{"type": "array", "items": {"type": "number"}}, {"type": "null"}]})
    );
    assert_eq!(
        item["properties"]["text"],
        json!({"anyOf": [{"type": "string"}, {"type": "null"}]})
    );
}

/// OpenAI's strict mode takes the union as it is, so its models write only the fields of the
/// kind they chose.
#[tokio::test]
async fn openai_gets_kinds_of_an_object_as_they_are() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{"message": {"content": "{}"}, "finish_reason": "stop"}]
        })))
        .mount(&server)
        .await;
    let kind = |verb: &str, field: &str| json!({"type": "object", "properties": {"do": {"type": "string", "enum": [verb]}, field: {"type": "string"}}, "required": ["do", field], "additionalProperties": false});
    let schema = json!({
        "type": "object",
        "properties": {"actions": {"type": "array", "items": {"anyOf": [kind("type", "text"), kind("key", "keys")]}}},
        "required": ["actions"],
        "additionalProperties": false
    });
    client(&server, "openai")
        .complete("gpt-6.2-sol@low", &req(Some(schema.clone())))
        .await
        .unwrap();
    let body = sent(&server).await;
    assert_eq!(body["response_format"]["json_schema"]["schema"], schema);
    assert!(body.get("service_tier").is_none());
}

/// ":fast" asks OpenAI for its faster, dearer tier, as it does for Claude.
#[tokio::test]
async fn a_fast_suffix_asks_openai_for_the_faster_tier() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{"message": {"content": "hi"}, "finish_reason": "stop"}]
        })))
        .mount(&server)
        .await;
    client(&server, "openai")
        .complete("gpt-6.2-sol:fast@low", &req(None))
        .await
        .unwrap();
    let body = sent(&server).await;
    assert_eq!(body["model"], "gpt-6.2-sol");
    assert_eq!(body["reasoning_effort"], "low");
    assert_eq!(body["service_tier"], "priority");
}

#[tokio::test]
async fn an_effort_suffix_is_sent_as_reasoning_effort() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{"message": {"content": "ok"}, "finish_reason": "stop"}]
        })))
        .mount(&server)
        .await;
    client(&server, "cerebras")
        .complete("gpt-oss-120b@low", &req(None))
        .await
        .unwrap();
    let body = sent(&server).await;
    assert_eq!(body["model"], "gpt-oss-120b");
    assert_eq!(body["reasoning_effort"], "low");
    // OpenRouter takes it as `reasoning.effort`, and routes only to endpoints that honour
    // every parameter sent.
    client(&server, "openrouter")
        .complete(
            "openai/gpt-oss-120b@high",
            &req(Some(json!({"type": "object"}))),
        )
        .await
        .unwrap();
    let body = sent(&server).await;
    assert_eq!(body["model"], "openai/gpt-oss-120b");
    assert_eq!(body["reasoning"], json!({"effort": "high"}));
    assert_eq!(body["provider"]["require_parameters"], true);
}

#[tokio::test]
async fn openai_gets_max_completion_tokens() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{"message": {"content": "ok"}, "finish_reason": "stop"}]
        })))
        .mount(&server)
        .await;
    client(&server, "openai")
        .complete("gpt-5-mini", &req(None))
        .await
        .unwrap();
    let body = sent(&server).await;
    assert_eq!(body["max_completion_tokens"], 4096);
    assert!(body.get("max_tokens").is_none());
}

/// The marked part ends a cached prefix at the fixed instructions.
/// Only OpenAI's GPT-5.6 and later take the field: every other model gets the plain string.
#[tokio::test]
async fn only_openai_models_from_5_6_get_a_marked_cache_breakpoint() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{"message": {"content": "ok"}, "finish_reason": "stop"}]
        })))
        .mount(&server)
        .await;
    let marked = json!([{
        "type": "text",
        "text": "You drive a Mac.",
        "prompt_cache_breakpoint": {"mode": "explicit"}
    }]);
    let plain = json!("You drive a Mac.");
    for (name, model, want) in [
        ("openai", "gpt-5.6", &marked),
        ("openai", "gpt-5.10-mini", &marked),
        ("openai", "gpt-6-luna", &marked),
        ("openai", "gpt-6.1-terra@low", &marked),
        ("openai", "gpt-5.4-mini", &plain),
        ("openai", "gpt-5", &plain),
        ("openai", "gpt-4.1", &plain),
        ("openai", "gpt-4o", &plain),
        ("openai", "gpt-oss-120b", &plain),
        ("openai", "gpt-6.x", &plain),
        ("openai", "o3", &plain),
        ("openrouter", "openai/gpt-6-luna", &plain),
        ("groq", "gpt-6-luna", &plain),
    ] {
        client(&server, name)
            .complete(model, &req(None))
            .await
            .unwrap();
        let body = sent(&server).await;
        assert_eq!(body["messages"][0]["role"], "system", "{name}:{model}");
        assert_eq!(&body["messages"][0]["content"], want, "{name}:{model}");
        // Automatic caching stays on beside the marker.
        assert!(body.get("prompt_cache_options").is_none(), "{model}");
    }
}

#[tokio::test]
async fn cached_prompt_tokens_are_read_and_zero_when_unsaid() {
    let details = json!({"prompt_tokens": 9000, "completion_tokens": 7, "prompt_tokens_details": {"cached_tokens": 7168}});
    let silent = json!({"prompt_tokens": 9000, "completion_tokens": 7});
    for (usage, cached) in [(details, 7168), (silent, 0)] {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(wiremock::matchers::body_partial_json(
                json!({"stream": true}),
            ))
            .respond_with(ResponseTemplate::new(200).set_body_raw(
                sse(&[
                    json!({"choices": [{"delta": {"content": "ok"}, "finish_reason": "stop"}]}),
                    json!({"choices": [], "usage": usage}),
                ]),
                "text/event-stream",
            ))
            .with_priority(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "choices": [{"message": {"content": "ok"}, "finish_reason": "stop"}],
                "usage": usage
            })))
            .mount(&server)
            .await;
        let c = client(&server, "openai");
        let whole = c.complete("gpt-6-luna", &req(None)).await.unwrap();
        let (tx, _rx) = mpsc::channel(16);
        let streamed = c.stream("gpt-6-luna", &req(None), tx).await.unwrap();
        for res in [whole, streamed] {
            assert_eq!((res.input_tokens, res.cached_tokens), (9000, cached));
        }
    }
}

#[tokio::test]
async fn stream_forwards_deltas_and_reads_the_usage_chunk() {
    let server = MockServer::start().await;
    let body = sse(&[
        json!({"choices": [{"delta": {"role": "assistant"}}]}),
        json!({"choices": [{"delta": {"reasoning": "thinking about it"}}]}),
        json!({"choices": [{"delta": {"content": "{\"done\":"}}]}),
        json!({"choices": [{"delta": {"content": "true}"}, "finish_reason": "stop"}]}),
        json!({"choices": [], "usage": {"prompt_tokens": 50, "completion_tokens": 9}}),
    ]);
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(body, "text/event-stream"))
        .mount(&server)
        .await;
    let (tx, mut rx) = mpsc::channel(16);
    let res = client(&server, "groq")
        .stream("m", &req(None), tx)
        .await
        .unwrap();
    let mut events = Vec::new();
    while let Some(e) = rx.recv().await {
        events.push(e);
    }
    // Working once the server answers, and again while it reasons: a thinking model isn't dead.
    assert_eq!(events.first(), Some(&LlmEvent::Working));
    let text_at = events
        .iter()
        .position(|e| matches!(e, LlmEvent::TextDelta(_)));
    assert!(text_at.is_some_and(|i| i >= 2), "{events:?}");
    let deltas: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            LlmEvent::TextDelta(d) => Some(d.as_str()),
            LlmEvent::Working => None,
        })
        .collect();
    assert_eq!(deltas, vec!["{\"done\":", "true}"]);
    assert_eq!(res.text, "{\"done\":true}");
    assert_eq!(res.stop, StopReason::EndTurn);
    assert_eq!((res.input_tokens, res.output_tokens), (50, 9));
    let sent = sent(&server).await;
    assert_eq!(sent["stream"], true);
    assert_eq!(sent["stream_options"]["include_usage"], true);
}

#[tokio::test]
async fn a_length_stop_is_max_tokens_and_a_cut_stream_is_an_error() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(
            sse(&[
                json!({"choices": [{"delta": {"content": "{\"no"}, "finish_reason": "length"}]}),
            ]),
            "text/event-stream",
        ))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(
            "data: {\"choices\":[{\"delta\":{\"content\":\"half\"}}]}\n\n",
            "text/event-stream",
        ))
        .mount(&server)
        .await;
    let c = client(&server, "gemini");
    let (tx, _rx) = mpsc::channel(16);
    let res = c.stream("m", &req(None), tx).await.unwrap();
    assert_eq!(res.stop, StopReason::MaxTokens);
    let (tx, _rx) = mpsc::channel(16);
    assert!(matches!(
        c.stream("m", &req(None), tx).await,
        Err(LlmError::Http(_))
    ));
}

#[tokio::test]
async fn errors_carry_the_status_and_message_but_never_the_key() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(401).set_body_json(json!({
            "error": {"message": "Invalid API key", "code": 401}
        })))
        .mount(&server)
        .await;
    let err = client(&server, "openrouter")
        .complete("m", &req(None))
        .await
        .unwrap_err();
    assert_eq!(err, LlmError::Status(401, "Invalid API key".into()));
    assert!(!err.to_string().contains("sk-test"));
}

#[tokio::test]
async fn an_error_inside_a_200_stream_is_an_error() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(
            sse(&[json!({"error": {"message": "Provider returned error", "code": 502}})]),
            "text/event-stream",
        ))
        .mount(&server)
        .await;
    let (tx, _rx) = mpsc::channel(16);
    let err = client(&server, "openrouter")
        .stream("m", &req(None), tx)
        .await
        .unwrap_err();
    assert_eq!(err, LlmError::Status(502, "Provider returned error".into()));
}

#[tokio::test]
async fn a_refusal_is_refused() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{"message": {"content": null, "refusal": "I can't help with that."}, "finish_reason": "stop"}]
        })))
        .mount(&server)
        .await;
    let err = client(&server, "openai")
        .complete("m", &req(None))
        .await
        .unwrap_err();
    assert_eq!(
        err,
        LlmError::Refused(Some("I can't help with that.".into()))
    );
}

#[tokio::test]
async fn local_only_blocks_every_provider_before_any_io() {
    for p in wingsuit_llm::compat::PROVIDERS {
        let c = CompatClient::new(&p, Url::parse(p.base).unwrap(), "sk-test".into(), true);
        assert!(matches!(
            c.complete("m", &req(None)).await,
            Err(LlmError::Blocked(_))
        ));
    }
}

#[test]
fn every_provider_has_an_https_base_and_a_key_variable() {
    for p in wingsuit_llm::compat::PROVIDERS {
        assert!(p.base.starts_with("https://"), "{}", p.name);
        assert!(p.key_env.ends_with("_API_KEY"), "{}", p.name);
    }
}

#[test]
fn every_provider_has_a_label_and_a_place_to_get_a_key() {
    let names: Vec<_> = wingsuit_llm::compat::PROVIDERS
        .iter()
        .map(|p| p.name)
        .collect();
    for name in [
        "openrouter",
        "xai",
        "gemini",
        "openai",
        "groq",
        "cerebras",
        "mistral",
        "deepseek",
        "together",
        "fireworks",
        "deepinfra",
        "sambanova",
        "moonshot",
        "zai",
        "hyperbolic",
    ] {
        assert!(names.contains(&name), "{name}");
    }
    let mut seen = std::collections::HashSet::new();
    for p in wingsuit_llm::compat::PROVIDERS {
        assert!(seen.insert(p.name), "{} twice", p.name);
        assert!(
            !p.label.is_empty() && p.keys_url.starts_with("https://"),
            "{}",
            p.name
        );
        assert!(
            !p.name.contains(':') && !p.name.starts_with("claude"),
            "{}",
            p.name
        );
    }
}

#[tokio::test]
async fn a_providers_models_are_listed_with_its_key() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .and(header("authorization", "Bearer sk-test"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "object": "list",
            "data": [{"id": "grok-b"}, {"id": "grok-a"}, {"id": "grok-a"}]
        })))
        .mount(&server)
        .await;
    let models = list_models(provider("xai").unwrap(), &base(&server), "sk-test", false)
        .await
        .unwrap();
    let ids: Vec<_> = models.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, vec!["grok-a", "grok-b"]);
}

/// OpenRouter lists every model it has; only those that take a JSON schema can drive a Mac.
/// It says which take images.
#[tokio::test]
async fn openrouter_lists_only_models_that_take_a_schema() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": [
            {"id": "google/gemini-3.5-flash", "name": "Google: Gemini 3.5 Flash",
             "architecture": {"input_modalities": ["text", "image"]},
             "supported_parameters": ["max_tokens", "response_format", "structured_outputs"]},
            {"id": "old/no-schema", "name": "Old", "supported_parameters": ["max_tokens"]},
            {"id": "openai/gpt-oss-120b", "name": "OpenAI: gpt-oss-120b",
             "architecture": {"input_modalities": ["text"]},
             "supported_parameters": ["structured_outputs", "reasoning"]}
        ]})))
        .mount(&server)
        .await;
    let models = list_models(provider("openrouter").unwrap(), &base(&server), "k", false)
        .await
        .unwrap();
    assert_eq!(models.len(), 2);
    assert_eq!(models[0].id, "google/gemini-3.5-flash");
    assert_eq!(models[0].name, "Google: Gemini 3.5 Flash");
    assert!(models[0].vision);
    assert_eq!(models[1].id, "openai/gpt-oss-120b");
    assert!(!models[1].vision);
}

/// Gemini lists its models as `models/…`; chat takes them without that.
#[tokio::test]
async fn gemini_model_ids_lose_their_models_prefix() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": [
            {"id": "models/gemini-3.5-flash"}
        ]})))
        .mount(&server)
        .await;
    let models = list_models(provider("gemini").unwrap(), &base(&server), "k", false)
        .await
        .unwrap();
    assert_eq!(models[0].id, "gemini-3.5-flash");
}

/// Only models that can chat are offered. Gemini lists speech, image, embedding and music
/// models, and its 2.x models answer 404 ("no longer available to new users"); its Gemini chat
/// models all take images.
#[tokio::test]
async fn only_models_that_can_chat_are_listed() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": [
            {"id": "models/gemini-3.5-flash"},
            {"id": "models/gemini-3.5-flash-lite"},
            {"id": "models/gemini-2.5-flash-lite"},
            {"id": "models/gemini-2.5-pro"},
            {"id": "models/gemini-3.8-flash-tts"},
            {"id": "models/gemini-3.1-flash-image"},
            {"id": "models/gemini-embedding-2"},
            {"id": "models/lyria-4"},
            {"id": "models/gemini-3.5-transcribe"},
            {"id": "models/gemini-2.5-flash-native-audio-latest"},
            {"id": "models/gemini-robotics-er-2-preview"},
            {"id": "models/nano-banana-pro-preview"},
            {"id": "models/aqa"},
            {"id": "models/gemma-4-31b-it"}
        ]})))
        .mount(&server)
        .await;
    let models = list_models(provider("gemini").unwrap(), &base(&server), "k", false)
        .await
        .unwrap();
    let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "gemini-3.5-flash",
            "gemini-3.5-flash-lite",
            "gemma-4-31b-it"
        ]
    );
    assert!(models[0].vision && models[1].vision, "Gemini sees");
    assert!(!models[2].vision, "Gemma is not said to");
}

#[tokio::test]
async fn a_refused_list_is_an_error_and_local_only_lists_nothing() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(
            ResponseTemplate::new(401).set_body_json(json!({"error": {"message": "bad key"}})),
        )
        .mount(&server)
        .await;
    let p = provider("groq").unwrap();
    assert_eq!(
        list_models(p, &base(&server), "k", false)
            .await
            .unwrap_err(),
        LlmError::Status(401, "bad key".into())
    );
    assert!(matches!(
        list_models(p, &Url::parse(p.base).unwrap(), "k", true).await,
        Err(LlmError::Blocked(_))
    ));
}

fn base(server: &MockServer) -> Url {
    Url::parse(&format!("{}/v1", server.uri())).unwrap()
}

/// Gemini's thinking models take the request's own effort when the id names none. Unsaid,
/// Gemini 3 thinks at its highest level: live 2026-12-18 a Tango turn spent 30 s and its whole
/// 4096-token answer thinking, and an audit's 800 tokens ran out before its verdict.
#[tokio::test]
async fn a_gemini_thinking_model_takes_the_requests_effort() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{"message": {"content": "ok"}, "finish_reason": "stop"}]
        })))
        .mount(&server)
        .await;
    let medium = LlmRequest {
        effort: Some(Effort::Medium),
        ..req(None)
    };
    for model in [
        "gemini-3-flash-preview",
        "gemini-3.1-flash-lite",
        "gemini-2.5-pro",
    ] {
        client(&server, "gemini")
            .complete(model, &medium)
            .await
            .unwrap();
        let body = sent(&server).await;
        assert_eq!(body["reasoning_effort"], "medium", "{model}");
    }
    // The id's own effort wins.
    client(&server, "gemini")
        .complete("gemini-3-flash-preview@high", &medium)
        .await
        .unwrap();
    assert_eq!(sent(&server).await["reasoning_effort"], "high");
    // A model that does not think, and a request that names no effort, send none.
    client(&server, "gemini")
        .complete("gemini-2.0-flash", &medium)
        .await
        .unwrap();
    assert!(sent(&server).await.get("reasoning_effort").is_none());
    let unsaid = LlmRequest {
        effort: None,
        ..req(None)
    };
    client(&server, "gemini")
        .complete("gemini-3-flash-preview", &unsaid)
        .await
        .unwrap();
    assert!(sent(&server).await.get("reasoning_effort").is_none());
    // Elsewhere only the id's suffix sends it: not every model takes it.
    client(&server, "cerebras")
        .complete("gpt-oss-120b", &medium)
        .await
        .unwrap();
    assert!(sent(&server).await.get("reasoning_effort").is_none());
}

/// A Flash-Lite model thinks least when its effort is left unsaid (3.1 at `minimal`, 2.5 not
/// at all), so a request's low effort leaves it there: "low" would make the fast planner think
/// longer on every turn. More than low is still asked for, and Gemini 3 Flash, whose own default
/// is high, still gets low.
#[tokio::test]
async fn a_low_effort_leaves_a_flash_lite_model_at_its_least_thinking() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{"message": {"content": "ok"}, "finish_reason": "stop"}]
        })))
        .mount(&server)
        .await;
    let low = LlmRequest {
        effort: Some(Effort::Low),
        ..req(None)
    };
    for model in ["gemini-3.1-flash-lite", "gemini-2.5-flash-lite"] {
        client(&server, "gemini")
            .complete(model, &low)
            .await
            .unwrap();
        let body = sent(&server).await;
        assert!(body.get("reasoning_effort").is_none(), "{model}: {body}");
    }
    let medium = LlmRequest {
        effort: Some(Effort::Medium),
        ..req(None)
    };
    client(&server, "gemini")
        .complete("gemini-2.5-flash-lite", &medium)
        .await
        .unwrap();
    assert_eq!(sent(&server).await["reasoning_effort"], "medium");
    client(&server, "gemini")
        .complete("gemini-3-flash-preview", &low)
        .await
        .unwrap();
    assert_eq!(sent(&server).await["reasoning_effort"], "low");
}

#[tokio::test]
async fn overloaded_stream_discovers_a_compatible_model_on_a_different_provider() {
    use std::sync::Arc;
    use wingsuit_llm::fake::FakeLlm;
    use wingsuit_llm::router::{LlmConfig, LlmRole, LlmRouter, ModelRef};
    use wingsuit_trace::{MemorySink, Tracer};

    let first = MockServer::start().await;
    let next = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(503).insert_header("retry-after", "45"))
        .expect(1)
        .mount(&first)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": [
            {"id":"text", "input_modalities":["text"]},
            {"id":"plain", "supported_parameters":["temperature"]},
            {"id":"other", "supported_endpoints":["/v1/responses"]},
            {"id":"available", "input_modalities":["text","image"], "supported_parameters":["response_format"]}
        ]})))
        .expect(1)
        .mount(&next)
        .await;
    let body = sse(&[json!({"choices":[{"delta":{"content":"{}"},"finish_reason":"stop"}]})]);
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .and(wiremock::matchers::body_partial_json(
            json!({"model":"available"}),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_raw(body, "text/event-stream"))
        .expect(2)
        .mount(&next)
        .await;
    let mut cfg = LlmConfig::default();
    cfg.deep.0 = ModelRef::cloud("gemini:preferred");
    let sink = Arc::new(MemorySink::new());
    let router = LlmRouter::new(cfg, None, Arc::new(FakeLlm::new(vec![])), true)
        .with_compat("gemini", Arc::new(client(&first, "gemini")))
        .with_compat("openai", Arc::new(client(&next, "openai")))
        .with_failover(Tracer::new("run", sink.clone()));
    let (api, model) = router.pick_for(LlmRole::Deep, 9, "A");
    for _ in 0..2 {
        let (tx, _rx) = mpsc::channel(16);
        let answer = api
            .stream(&model, &req(Some(json!({"type":"object"}))), tx)
            .await
            .unwrap();
        assert_eq!(answer.answered_by.as_deref(), Some("available"));
        router.retry_now();
    }
    let spans = sink.spans();
    assert_eq!(spans.len(), 3);
    assert_eq!(spans[0].attrs["status"], 503);
    assert_eq!(spans[0].attrs["retry_after_ms"], 45_000);
    assert_eq!(spans[1].attrs["provider"], "openai");
    assert_eq!(spans[2].attrs["reason"], "cooldown");
}
