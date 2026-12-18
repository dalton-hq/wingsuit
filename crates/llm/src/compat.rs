//! OpenAI-compatible Chat Completions over raw HTTPS: one client for every provider that speaks
//! it (OpenRouter, xAI, Gemini, OpenAI, Groq, Cerebras, Mistral, DeepSeek and more: [`PROVIDERS`]). A cloud model id names its provider as
//! a prefix, `openrouter:google/gemini-3.5-flash`, and may end in `@low`, `@medium` or `@high`
//! to set the model's reasoning effort (sent only then: not every model takes it).

use crate::http::{
    Chunks, Timeouts, build_http, clamp_u32, endpoint_url, map_reqwest, open_stream,
};
use crate::sse::SseParser;
use crate::types::{base64_encode, refusal_to_error};
use crate::{
    LlmClient, LlmError, LlmEvent, LlmRequest, LlmResponse, Part, Role, StopReason, policy,
};
use async_trait::async_trait;
use reqwest::header::HeaderValue;
use serde_json::{Map, Value, json};
use tokio::sync::mpsc::Sender;
use url::Url;

/// A provider that speaks the OpenAI Chat Completions API.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompatProvider {
    /// The model id prefix, and the provider's name in `keys.toml`.
    pub name: &'static str,
    /// The provider's name as Settings shows it.
    pub label: &'static str,
    /// The API origin with its version path; `chat/completions` and `models` are added to it.
    pub base: &'static str,
    /// The environment variable that may hold the key.
    pub key_env: &'static str,
    /// Where a person gets a key.
    pub keys_url: &'static str,
}

pub const PROVIDERS: [CompatProvider; 15] = [
    CompatProvider {
        name: "openrouter",
        label: "OpenRouter",
        base: "https://openrouter.ai/api/v1",
        key_env: "OPENROUTER_API_KEY",
        keys_url: "https://openrouter.ai/settings/keys",
    },
    CompatProvider {
        name: "xai",
        label: "xAI Grok",
        base: "https://api.x.ai/v1",
        key_env: "XAI_API_KEY",
        keys_url: "https://console.x.ai",
    },
    CompatProvider {
        name: "gemini",
        label: "Google Gemini",
        base: "https://generativelanguage.googleapis.com/v1beta/openai",
        key_env: "GEMINI_API_KEY",
        keys_url: "https://aistudio.google.com/apikey",
    },
    CompatProvider {
        name: "openai",
        label: "OpenAI",
        base: "https://api.openai.com/v1",
        key_env: "OPENAI_API_KEY",
        keys_url: "https://platform.openai.com/api-keys",
    },
    CompatProvider {
        name: "groq",
        label: "Groq",
        base: "https://api.groq.com/openai/v1",
        key_env: "GROQ_API_KEY",
        keys_url: "https://console.groq.com/keys",
    },
    CompatProvider {
        name: "cerebras",
        label: "Cerebras",
        base: "https://api.cerebras.ai/v1",
        key_env: "CEREBRAS_API_KEY",
        keys_url: "https://cloud.cerebras.ai",
    },
    CompatProvider {
        name: "mistral",
        label: "Mistral",
        base: "https://api.mistral.ai/v1",
        key_env: "MISTRAL_API_KEY",
        keys_url: "https://console.mistral.ai/api-keys",
    },
    CompatProvider {
        name: "deepseek",
        label: "DeepSeek",
        base: "https://api.deepseek.com/v1",
        key_env: "DEEPSEEK_API_KEY",
        keys_url: "https://platform.deepseek.com/api_keys",
    },
    CompatProvider {
        name: "together",
        label: "Together AI",
        base: "https://api.together.xyz/v1",
        key_env: "TOGETHER_API_KEY",
        keys_url: "https://api.together.ai/settings/api-keys",
    },
    CompatProvider {
        name: "fireworks",
        label: "Fireworks AI",
        base: "https://api.fireworks.ai/inference/v1",
        key_env: "FIREWORKS_API_KEY",
        keys_url: "https://fireworks.ai/account/api-keys",
    },
    CompatProvider {
        name: "deepinfra",
        label: "DeepInfra",
        base: "https://api.deepinfra.com/v1/openai",
        key_env: "DEEPINFRA_API_KEY",
        keys_url: "https://deepinfra.com/dash/api_keys",
    },
    CompatProvider {
        name: "sambanova",
        label: "SambaNova",
        base: "https://api.sambanova.ai/v1",
        key_env: "SAMBANOVA_API_KEY",
        keys_url: "https://cloud.sambanova.ai/apis",
    },
    CompatProvider {
        name: "moonshot",
        label: "Moonshot Kimi",
        base: "https://api.moonshot.ai/v1",
        key_env: "MOONSHOT_API_KEY",
        keys_url: "https://platform.moonshot.ai/console/api-keys",
    },
    CompatProvider {
        name: "zai",
        label: "Z.ai GLM",
        base: "https://api.z.ai/api/paas/v4",
        key_env: "ZAI_API_KEY",
        keys_url: "https://z.ai/manage-apikey/apikey-list",
    },
    CompatProvider {
        name: "hyperbolic",
        label: "Hyperbolic",
        base: "https://api.hyperbolic.xyz/v1",
        key_env: "HYPERBOLIC_API_KEY",
        keys_url: "https://app.hyperbolic.xyz/settings",
    },
];

pub fn provider(name: &str) -> Option<&'static CompatProvider> {
    PROVIDERS.iter().find(|p| p.name == name)
}

/// `openrouter:google/gemini-3.5-flash` → (OpenRouter, `google/gemini-3.5-flash`). `None` for a
/// Claude id, an unknown prefix or an empty model.
pub fn compat_model(id: &str) -> Option<(&'static CompatProvider, &str)> {
    let (name, model) = id.split_once(':')?;
    let p = provider(name)?;
    (!model.trim().is_empty()).then_some((p, model))
}

/// `model@low` → (`model`, Some("low")).
fn effort_suffix(model: &str) -> (&str, Option<&str>) {
    match model.rsplit_once('@') {
        Some((m, e @ ("low" | "medium" | "high"))) if !m.is_empty() => (m, Some(e)),
        _ => (model, None),
    }
}

pub struct CompatClient {
    provider: &'static CompatProvider,
    http: reqwest::Client,
    endpoint: Url,
    key: String,
    local_only: bool,
    timeouts: Timeouts,
}

impl CompatClient {
    /// `base` is the API origin with its version path (the provider's own, or a loopback mock in
    /// tests). With `local_only`, every request is refused before any I/O unless it is loopback.
    pub fn new(provider: &CompatProvider, base: Url, key: String, local_only: bool) -> Self {
        let timeouts = Timeouts::default();
        Self {
            provider: crate::compat::provider(provider.name).expect("a known provider"),
            http: build_http(local_only, &timeouts),
            endpoint: endpoint_url(&base, &["chat", "completions"]),
            key,
            local_only,
            timeouts,
        }
    }

    fn request(
        &self,
        model: &str,
        req: &LlmRequest,
        stream: bool,
    ) -> Result<reqwest::RequestBuilder, LlmError> {
        policy::check_url(&self.endpoint, self.local_only)?;
        let body = build_body(self.provider, model, req, stream)?;
        let mut auth = HeaderValue::from_str(&format!("Bearer {}", self.key))
            .map_err(|_| LlmError::Parse("the API key is not a valid header value".into()))?;
        auth.set_sensitive(true);
        Ok(self
            .http
            .post(self.endpoint.clone())
            .header("authorization", auth)
            .json(&body))
    }
}

#[async_trait]
impl LlmClient for CompatClient {
    async fn complete(&self, model: &str, req: &LlmRequest) -> Result<LlmResponse, LlmError> {
        let rb = self
            .request(model, req, false)?
            .timeout(self.timeouts.total);
        let resp = rb.send().await.map_err(map_reqwest)?;
        let status = resp.status();
        let text = resp.text().await.map_err(map_reqwest)?;
        if !status.is_success() {
            return Err(status_error(status.as_u16(), &text));
        }
        let v: Value = serde_json::from_str(&text)
            .map_err(|e| LlmError::Parse(format!("response is not JSON: {e}")))?;
        if let Some(err) = v.get("error") {
            return Err(body_error(err, status.as_u16()));
        }
        refusal_to_error(parse_completion(&v)?)
    }

    async fn stream(
        &self,
        model: &str,
        req: &LlmRequest,
        tx: Sender<LlmEvent>,
    ) -> Result<LlmResponse, LlmError> {
        let rb = self.request(model, req, true)?;
        let resp = open_stream(rb, &self.timeouts, status_error).await?;
        // The request was taken: the model is working, though it may reason before it writes.
        crate::anthropic::send(&tx, LlmEvent::Working).await?;
        let mut chunks = Chunks::new(resp, &self.timeouts);
        let mut parser = SseParser::new();
        let mut asm = Assembler::default();
        while let Some(chunk) = chunks.next().await? {
            for ev in parser.feed(&chunk) {
                asm.push(&ev.data, &tx).await?;
            }
        }
        for ev in parser.finish() {
            asm.push(&ev.data, &tx).await?;
        }
        refusal_to_error(asm.finish()?)
    }

    fn provider(&self) -> &'static str {
        self.provider.name
    }
}

fn build_body(
    p: &CompatProvider,
    model: &str,
    req: &LlmRequest,
    stream: bool,
) -> Result<Value, LlmError> {
    if req.messages.last().is_none_or(|m| m.role != Role::User) {
        return Err(LlmError::Parse("last message must be a user turn".into()));
    }
    let (model, effort) = effort_suffix(model);
    let mut messages = vec![json!({"role": "system", "content": req.system})];
    for m in &req.messages {
        let content: Vec<Value> = m
            .parts
            .iter()
            .map(|part| match part {
                Part::Text(t) => json!({"type": "text", "text": t}),
                Part::ImagePng(png) => json!({
                    "type": "image_url",
                    "image_url": {"url": format!("data:image/png;base64,{}", base64_encode(png))}
                }),
            })
            .collect();
        messages.push(match m.role {
            Role::User => json!({"role": "user", "content": content}),
            // Assistant turns are plain text everywhere.
            Role::Assistant => {
                json!({"role": "assistant", "content": m.parts.iter().filter_map(|p| match p {
                Part::Text(t) => Some(t.as_str()),
                Part::ImagePng(_) => None,
            }).collect::<String>()})
            }
        });
    }
    let mut body = Map::new();
    body.insert("model".into(), json!(model));
    body.insert("messages".into(), Value::Array(messages));
    // OpenAI's reasoning models take only the newer name; everyone else takes the older one.
    let cap = if p.name == "openai" {
        "max_completion_tokens"
    } else {
        "max_tokens"
    };
    body.insert(cap.into(), json!(req.max_tokens));
    if stream {
        body.insert("stream".into(), json!(true));
        body.insert("stream_options".into(), json!({"include_usage": true}));
    }
    if let Some(schema) = &req.json_schema {
        body.insert(
            "response_format".into(),
            json!({"type": "json_schema", "json_schema": {"name": "answer", "strict": true, "schema": strict_schema(schema)}}),
        );
    }
    if p.name == "openrouter" {
        if let Some(e) = effort {
            body.insert("reasoning".into(), json!({"effort": e}));
        }
        // Never routed to an endpoint that would drop the schema or the effort.
        body.insert("provider".into(), json!({"require_parameters": true}));
    } else if let Some(e) = effort {
        body.insert("reasoning_effort".into(), json!(e));
    }
    Ok(Value::Object(body))
}

/// Strict mode wants every property of a closed object required. A field the schema leaves
/// out of `required` (one Claude may skip) is sent required and nullable instead, at every depth.
fn strict_schema(schema: &Value) -> Value {
    match schema {
        Value::Object(map) => {
            let mut out: Map<String, Value> = map
                .iter()
                .map(|(k, v)| (k.clone(), strict_schema(v)))
                .collect();
            let closed = map.get("additionalProperties") == Some(&Value::Bool(false));
            if let (true, Some(Value::Object(props))) = (closed, out.get_mut("properties")) {
                let mut required: Vec<Value> = map
                    .get("required")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                for (name, prop) in props.iter_mut() {
                    let key = Value::String(name.clone());
                    if required.contains(&key) {
                        continue;
                    }
                    required.push(key);
                    if !nullable(prop) {
                        *prop = json!({"anyOf": [prop.clone(), {"type": "null"}]});
                    }
                }
                out.insert("required".into(), Value::Array(required));
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(strict_schema).collect()),
        other => other.clone(),
    }
}

/// Whether a property schema already takes null.
fn nullable(prop: &Value) -> bool {
    let null = Value::String("null".into());
    prop.get("type") == Some(&null)
        || prop
            .get("type")
            .and_then(Value::as_array)
            .is_some_and(|t| t.contains(&null))
        || prop
            .get("anyOf")
            .and_then(Value::as_array)
            .is_some_and(|branches| branches.iter().any(nullable))
}

fn stop_of(finish: &str, refusal: Option<String>) -> StopReason {
    if refusal.is_some() {
        return StopReason::Refusal(refusal);
    }
    match finish {
        "stop" => StopReason::EndTurn,
        "length" => StopReason::MaxTokens,
        "content_filter" => StopReason::Refusal(None),
        other => StopReason::Other(other.to_string()),
    }
}

fn usage(v: &Value, key: &str) -> u32 {
    v["usage"][key].as_u64().map_or(0, clamp_u32)
}

fn parse_completion(v: &Value) -> Result<LlmResponse, LlmError> {
    let choice = v["choices"]
        .get(0)
        .ok_or_else(|| LlmError::Parse("response has no choices".into()))?;
    let msg = &choice["message"];
    let refusal = msg["refusal"]
        .as_str()
        .filter(|r| !r.is_empty())
        .map(str::to_string);
    Ok(LlmResponse {
        text: msg["content"].as_str().unwrap_or("").to_string(),
        stop: stop_of(choice["finish_reason"].as_str().unwrap_or("stop"), refusal),
        input_tokens: usage(v, "prompt_tokens"),
        output_tokens: usage(v, "completion_tokens"),
    })
}

/// Folds `chat.completion.chunk`s into text and a final response. Reasoning deltas are skipped.
#[derive(Default)]
struct Assembler {
    text: String,
    refusal: String,
    finish: Option<String>,
    input_tokens: u32,
    output_tokens: u32,
}

impl Assembler {
    async fn push(&mut self, data: &Value, tx: &Sender<LlmEvent>) -> Result<(), LlmError> {
        if data.as_str() == Some("[DONE]") {
            return Ok(());
        }
        if let Some(err) = data.get("error") {
            return Err(body_error(err, 500));
        }
        if data.get("usage").is_some_and(Value::is_object) {
            self.input_tokens = usage(data, "prompt_tokens");
            self.output_tokens = usage(data, "completion_tokens");
        }
        let Some(choice) = data["choices"].get(0) else {
            return Ok(());
        };
        if let Some(f) = choice["finish_reason"].as_str() {
            self.finish = Some(f.to_string());
        }
        let delta = &choice["delta"];
        if let Some(r) = delta["refusal"].as_str() {
            self.refusal.push_str(r);
        }
        match delta["content"].as_str().filter(|t| !t.is_empty()) {
            Some(t) => {
                self.text.push_str(t);
                crate::anthropic::send(tx, LlmEvent::TextDelta(t.to_string())).await
            }
            // Reasoning, a role, a refusal so far: still working.
            None => crate::anthropic::send(tx, LlmEvent::Working).await,
        }
    }

    fn finish(self) -> Result<LlmResponse, LlmError> {
        let finish = self
            .finish
            .ok_or_else(|| LlmError::Http("stream ended before the message finished".into()))?;
        let refusal = (!self.refusal.is_empty()).then_some(self.refusal);
        Ok(LlmResponse {
            text: self.text,
            stop: stop_of(&finish, refusal),
            input_tokens: self.input_tokens,
            output_tokens: self.output_tokens,
        })
    }
}

/// `{"message": …, "code": …}`, with the code when it is an HTTP status.
fn body_error(err: &Value, fallback: u16) -> LlmError {
    let code = err["code"]
        .as_u64()
        .and_then(|c| u16::try_from(c).ok())
        .filter(|c| (400..600).contains(c))
        .unwrap_or(fallback);
    let msg = err["message"]
        .as_str()
        .map_or_else(|| err.to_string(), str::to_string);
    LlmError::Status(code, msg.chars().take(500).collect())
}

fn status_error(code: u16, body: &str) -> LlmError {
    let msg = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| {
            let err = v.get("error")?;
            Some(
                err.get("message")
                    .and_then(Value::as_str)
                    .map_or_else(|| err.to_string(), str::to_string),
            )
        })
        .unwrap_or_else(|| body.chars().take(500).collect());
    LlmError::Status(code, msg)
}

/// One model a provider lists (`GET {base}/models`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListedModel {
    /// The id chat takes, without the provider's prefix.
    pub id: String,
    /// A readable name when the provider gives one, else the id.
    pub name: String,
    /// The provider says the model takes images. False when it doesn't say.
    pub vision: bool,
}

/// Words in the ids of models that don't chat: speech, pictures, embeddings, music and the like.
const NOT_CHAT: [&str; 18] = [
    "tts",
    "image",
    "embedding",
    "lyria",
    "transcribe",
    "native-audio",
    "robotics",
    "nano-banana",
    "aqa",
    "imagen",
    "veo",
    "whisper",
    "dall-e",
    "moderation",
    "computer-use",
    "deep-research",
    "audio",
    "realtime",
];

/// Whether `id` is a chat model `p` serves: none of [`NOT_CHAT`], and for Gemini not a 1.x or
/// 2.x model, which it lists but answers 404 ("no longer available to new users").
fn can_chat(p: &CompatProvider, id: &str) -> bool {
    let id = id.to_ascii_lowercase();
    if NOT_CHAT.iter().any(|w| id.contains(w)) {
        return false;
    }
    !(p.name == "gemini" && (id.starts_with("gemini-1") || id.starts_with("gemini-2")))
}

/// The chat models `p` lists for `key` ([`can_chat`]), sorted by id, without repeats.
/// OpenRouter's list is cut to the models that take a JSON schema: the others cannot answer the
/// task loop.
pub async fn list_models(
    p: &CompatProvider,
    base: &Url,
    key: &str,
    local_only: bool,
) -> Result<Vec<ListedModel>, LlmError> {
    let url = endpoint_url(base, &["models"]);
    policy::check_url(&url, local_only)?;
    let timeouts = Timeouts::default();
    let mut auth = HeaderValue::from_str(&format!("Bearer {key}"))
        .map_err(|_| LlmError::Parse("the API key is not a valid header value".into()))?;
    auth.set_sensitive(true);
    let resp = build_http(local_only, &timeouts)
        .get(url)
        .header("authorization", auth)
        .timeout(std::time::Duration::from_secs(8))
        .send()
        .await
        .map_err(map_reqwest)?;
    let status = resp.status();
    let text = resp.text().await.map_err(map_reqwest)?;
    if !status.is_success() {
        return Err(status_error(status.as_u16(), &text));
    }
    let v: Value = serde_json::from_str(&text)
        .map_err(|e| LlmError::Parse(format!("model list is not JSON: {e}")))?;
    let mut out: Vec<ListedModel> = v["data"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter(|m| {
            p.name != "openrouter"
                || m["supported_parameters"].as_array().is_some_and(|ps| {
                    ps.iter()
                        .any(|x| x == "response_format" || x == "structured_outputs")
                })
        })
        .filter_map(|m| {
            let raw = m["id"].as_str()?;
            let id = raw.strip_prefix("models/").unwrap_or(raw).to_string();
            let name = m["name"]
                .as_str()
                .filter(|n| !n.is_empty())
                .map_or_else(|| id.clone(), str::to_string);
            if !can_chat(p, &id) {
                return None;
            }
            let vision = m["architecture"]["input_modalities"]
                .as_array()
                .is_some_and(|ms| ms.iter().any(|x| x == "image"))
                || (p.name == "gemini" && id.starts_with("gemini-"));
            Some(ListedModel { id, name, vision })
        })
        .collect();
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out.dedup_by(|a, b| a.id == b.id);
    Ok(out)
}
