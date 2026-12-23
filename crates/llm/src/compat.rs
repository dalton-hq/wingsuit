//! OpenAI-compatible Chat Completions over raw HTTPS: one client for every provider that speaks
//! it (OpenRouter, xAI, Gemini, OpenAI, Groq, Cerebras, Mistral, DeepSeek and more: [`PROVIDERS`]). A cloud model id names its provider as
//! a prefix, `openrouter:google/gemini-3.5-flash`, and may end in `@low`, `@medium` or `@high`
//! to set the model's reasoning effort (sent only then: not every model takes it). A thinking
//! model known to take it (Gemini 2.5 and 3) gets the request's own effort when its id names none.

use crate::http::{
    Chunks, Timeouts, build_http, clamp_u32, endpoint_url, map_reqwest, open_stream,
};
use crate::sse::SseParser;
use crate::types::{cloud_image, refusal_to_error};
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

/// Resolve a primary or named account against the same provider directory.
pub fn account_provider(account: &str) -> Option<&'static CompatProvider> {
    provider(account_name(account)?)
}

/// The provider name of a primary or `name#<uuid>` account, or `None` for a malformed id.
fn account_name(account: &str) -> Option<&str> {
    // The primary account: the provider's own name.
    let Some((name, uuid)) = account.split_once('#') else {
        return Some(account);
    };
    // Another account: its id is a nonempty run of ASCII letters, digits or hyphens.
    if uuid.is_empty() || !uuid.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
        return None;
    }
    Some(name)
}

/// Saved keys share the account picker, even when they use different HTTP APIs.
#[derive(Clone, Copy)]
pub struct KeyProvider {
    /// Account id prefix saved with the key, such as `anthropic-api`.
    pub name: &'static str,
    /// Provider name shown in Settings.
    pub label: &'static str,
    /// Page where the user creates a key.
    pub keys_url: &'static str,
    /// HTTP API that the saved key calls.
    pub api: KeyApi,
}

/// Selects the wire protocol for a saved provider key.
#[derive(Clone, Copy)]
pub enum KeyApi {
    /// Claude Messages API with an `x-api-key` header.
    Anthropic,
    /// OpenAI Chat Completions API at this provider.
    Compat(&'static CompatProvider),
}

/// Claude API keys get their own account name, separate from the Claude sign-in.
const CONSOLE: KeyProvider = KeyProvider {
    name: "anthropic-api",
    label: "Claude API",
    keys_url: "https://platform.claude.com/settings/keys",
    api: KeyApi::Anthropic,
};

/// Every provider that accepts a saved key, with the Claude API first.
pub fn key_providers() -> impl Iterator<Item = KeyProvider> {
    std::iter::once(CONSOLE).chain(PROVIDERS.iter().map(|p| KeyProvider {
        name: p.name,
        label: p.label,
        keys_url: p.keys_url,
        api: KeyApi::Compat(p),
    }))
}

/// The key provider for a primary or named account id.
pub fn key_provider(account: &str) -> Option<KeyProvider> {
    let name = account_name(account)?;
    key_providers().find(|p| p.name == name)
}

/// Strip only the account prefix, keeping Claude speed presets intact.
pub fn console_model(id: &str) -> Option<(&str, &str)> {
    let (account, model) = id.split_once(':')?;
    // Only Claude ids on a valid Claude API account qualify, so other ids stay on their provider.
    (account_name(account)? == CONSOLE.name && model.starts_with("claude-"))
        .then_some((account, model))
}

/// `openrouter:google/gemini-3.5-flash` or `openrouter#<uuid>:google/gemini-3.5-flash` →
/// (OpenRouter, `google/gemini-3.5-flash`). `None` for a Claude id, an unknown or invalid account
/// or an empty model.
pub fn compat_model(id: &str) -> Option<(&'static CompatProvider, &str)> {
    let (account, model) = id.split_once(':')?;
    let p = account_provider(account)?;
    (!model.trim().is_empty()).then_some((p, model))
}

/// `model@low` → (`model`, Some("low")).
pub(crate) fn effort_suffix(model: &str) -> (&str, Option<&str>) {
    match model.rsplit_once('@') {
        Some((m, e @ ("low" | "medium" | "high"))) if !m.is_empty() => (m, Some(e)),
        _ => (model, None),
    }
}

/// Whether `provider`'s `model` thinks and takes `reasoning_effort` (Gemini 2.5 and 3: left
/// unsaid, Gemini 3 thinks at its highest level), so a request's own effort goes with it.
fn takes_effort(provider: &str, model: &str) -> bool {
    provider == "gemini" && (model.starts_with("gemini-2.5") || model.starts_with("gemini-3"))
}

/// A Gemini model that thinks least with its effort unsaid (Flash-Lite: 3.1 at `minimal`, 2.5
/// not at all), where "low" would make it think more.
fn least_unsaid(model: &str) -> bool {
    model.contains("flash-lite")
}

/// Whether `provider`'s `model` takes a marked cache breakpoint: OpenAI's GPT-5.6 and later.
/// A name without a readable version does not count, as an unsupported field can fail the request.
fn takes_breakpoint(provider: &str, model: &str) -> bool {
    // Only the GPT names carry a version to compare.
    let Some(name) = model.strip_prefix("gpt-") else {
        return false;
    };
    let version = name.split_once('-').map_or(name, |(version, _)| version);
    let (major, minor) = version.split_once('.').unwrap_or((version, "0"));
    // Anything but two numbers counts as unknown.
    let parsed = major.parse::<u32>().ok().zip(minor.parse::<u32>().ok());
    provider == "openai" && parsed.is_some_and(|version| version >= (5, 6))
}

pub struct CompatClient {
    provider: &'static CompatProvider,
    http: reqwest::Client,
    base: Url,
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
            base,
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
    async fn models(&self) -> Result<Vec<ListedModel>, LlmError> {
        list_models(self.provider, &self.base, &self.key, self.local_only).await
    }

    async fn complete(&self, model: &str, req: &LlmRequest) -> Result<LlmResponse, LlmError> {
        let rb = self
            .request(model, req, false)?
            .timeout(self.timeouts.total);
        let resp = rb.send().await.map_err(map_reqwest)?;
        if let Some(error) = crate::http::retry_after(&resp) {
            return Err(error);
        }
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
    let effort = effort.or_else(|| {
        req.effort
            .filter(|_| takes_effort(p.name, model))
            .filter(|e| !(*e == crate::Effort::Low && least_unsaid(model)))
            .map(crate::Effort::as_str)
    });
    let system = if takes_breakpoint(p.name, model) {
        // The automatic breakpoint ends at the latest message, which changes every turn.
        json!([{"type": "text", "text": req.system, "prompt_cache_breakpoint": {"mode": "explicit"}}])
    } else {
        // Every other model takes plain text.
        json!(req.system)
    };
    let mut messages = vec![json!({"role": "system", "content": system})];
    for m in &req.messages {
        let content: Vec<Value> = m
            .parts
            .iter()
            .map(|part| match part {
                Part::Text(t) => json!({"type": "text", "text": t}),
                Part::ImagePng(png) => {
                    let (media_type, data) = cloud_image(png);
                    json!({
                        "type": "image_url",
                        "image_url": {"url": format!("data:{media_type};base64,{data}")}
                    })
                }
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
        // The others need the kinds as one flat object.
        let schema = if takes_kinds(p.name) {
            schema.clone()
        } else {
            flat_kinds(schema)
        };
        body.insert(
            "response_format".into(),
            json!({"type": "json_schema", "json_schema": {"name": "answer", "strict": true, "schema": schema}}),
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

/// Whether `provider` takes a union of closed objects in strict mode.
/// OpenAI's GPT-5.4 to GPT-6.2 models were checked live.
fn takes_kinds(provider: &str) -> bool {
    provider == "openai"
}

/// Claude and OpenAI get one closed object per kind of thing (an `anyOf` of them), so they write only the fields that kind takes.
/// Not every compatible provider takes such a union in strict mode, so the others get it as one closed object: the kinds' string enums merged, every other field required and nullable.
fn flat_kinds(schema: &Value) -> Value {
    match schema {
        Value::Object(map) => {
            let map: Map<String, Value> = map
                .iter()
                .map(|(k, v)| (k.clone(), flat_kinds(v)))
                .collect();
            match map.get("anyOf").and_then(Value::as_array) {
                Some(kinds) if map.len() == 1 && kinds.len() > 1 && kinds.iter().all(closed) => {
                    one_object(kinds)
                }
                _ => Value::Object(map),
            }
        }
        Value::Array(items) => Value::Array(items.iter().map(flat_kinds).collect()),
        other => other.clone(),
    }
}

/// A closed object with properties: what one kind looks like.
fn closed(v: &Value) -> bool {
    v.get("type") == Some(&json!("object"))
        && v.get("additionalProperties") == Some(&Value::Bool(false))
        && v.get("properties").is_some_and(Value::is_object)
}

fn one_object(kinds: &[Value]) -> Value {
    let mut fields: Map<String, Value> = Map::new();
    // A field every kind has as a string enum (the kind's name) stays a non-null enum.
    let mut every: Map<String, Value> = Map::new();
    for (i, kind) in kinds.iter().enumerate() {
        for (name, field) in kind["properties"].as_object().into_iter().flatten() {
            if !fields.contains_key(name) {
                fields.insert(name.clone(), field.clone());
            }
            let enum_of = |f: &Value| {
                (f.get("type") == Some(&json!("string")))
                    .then(|| f.get("enum").and_then(Value::as_array).cloned())
                    .flatten()
            };
            match (i, every.get_mut(name), enum_of(field)) {
                (0, _, Some(values)) => {
                    every.insert(name.clone(), Value::Array(values));
                }
                (_, Some(Value::Array(merged)), Some(values)) => {
                    for v in values {
                        if !merged.contains(&v) {
                            merged.push(v);
                        }
                    }
                }
                _ => {}
            }
        }
    }
    every.retain(|name, _| kinds.iter().all(|k| k["properties"].get(name).is_some()));
    let mut props = Map::new();
    for (name, field) in fields {
        let field = match every.remove(&name) {
            Some(values) => json!({"type": "string", "enum": values}),
            None if nullable(&field) => field,
            None => json!({"anyOf": [field, {"type": "null"}]}),
        };
        props.insert(name, field);
    }
    let required: Vec<Value> = props.keys().map(|k| json!(k)).collect();
    json!({"type": "object", "properties": props, "required": required, "additionalProperties": false})
}

/// Whether a field's schema already takes null.
fn nullable(field: &Value) -> bool {
    let null = json!("null");
    field.get("type") == Some(&null)
        || field
            .get("type")
            .and_then(Value::as_array)
            .is_some_and(|t| t.contains(&null))
        || field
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

/// The prompt tokens read from the cache; 0 from a provider that does not say.
fn cached(v: &Value) -> u32 {
    v["usage"]["prompt_tokens_details"]["cached_tokens"]
        .as_u64()
        .map_or(0, clamp_u32)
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
        cached_tokens: cached(v),
        output_tokens: usage(v, "completion_tokens"),
        answered_by: None,
    })
}

/// Folds `chat.completion.chunk`s into text and a final response. Reasoning deltas are skipped.
#[derive(Default)]
struct Assembler {
    /// The answer so far.
    text: String,
    /// The model's words when it declines.
    refusal: String,
    /// The provider's reason for stopping, once it says so.
    finish: Option<String>,
    /// Whole prompt, cache included.
    input_tokens: u32,
    /// Prompt tokens read from the provider's cache.
    cached_tokens: u32,
    /// Tokens the model wrote.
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
            self.cached_tokens = cached(data);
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
            cached_tokens: self.cached_tokens,
            output_tokens: self.output_tokens,
            answered_by: None,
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
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ListedModel {
    /// The id chat takes, without the provider's prefix.
    pub id: String,
    /// A readable name when the provider gives one, else the id.
    pub name: String,
    /// The provider says the model takes images. False when it doesn't say.
    pub vision: bool,
    pub text_only: bool,
    pub structured: Option<bool>,
    pub created: u64,
    pub canonical: Option<String>,
}

/// Automatic choices exclude families reserved for explicit primary selection.
pub fn manual_only(name: &str) -> bool {
    let normalized = name.to_ascii_lowercase().replace([' ', '-', '_'], "");
    ["gemini4", "gpt6astra"].iter().any(|family| {
        normalized
            .match_indices(*family)
            .any(|(i, _)| !normalized[i + family.len()..].starts_with(|c: char| c.is_ascii_digit()))
    })
}

impl ListedModel {
    /// Provider aliases must have the same policy as their canonical model.
    pub fn manual_only(&self) -> bool {
        manual_only(&self.id)
            || manual_only(&self.name)
            || self.canonical.as_deref().is_some_and(manual_only)
    }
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
            let inputs = m["architecture"]["input_modalities"]
                .as_array()
                .or_else(|| m["input_modalities"].as_array());
            let vision = inputs.map_or(vision, |values| values.iter().any(|v| v == "image"));
            let text_only = inputs.is_some() && !vision;
            let structured = m["supported_parameters"]
                .as_array()
                .map(|params| {
                    params
                        .iter()
                        .any(|v| v == "response_format" || v == "structured_outputs")
                })
                .or_else(|| m["capabilities"]["structured_outputs"].as_bool());
            if let Some(endpoints) = m["supported_endpoints"].as_array()
                && !endpoints
                    .iter()
                    .filter_map(Value::as_str)
                    .any(|e| e.ends_with("chat/completions"))
            {
                return None;
            }
            Some(ListedModel {
                id,
                name,
                vision,
                text_only,
                structured,
                created: m["created"].as_u64().unwrap_or_default(),
                canonical: m["canonical_slug"].as_str().map(str::to_owned),
            })
        })
        .collect();
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out.dedup_by(|a, b| a.id == b.id);
    Ok(out)
}
