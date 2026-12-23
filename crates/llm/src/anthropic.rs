//! Claude Messages API over raw HTTPS (no SDK). Wire facts: `docs/reference/anthropic-http.md`.

use crate::credentials::Credential;
use crate::error::describe_api_error;
use crate::http::{Chunks, Timeouts, build_http, endpoint_url, map_reqwest, open_stream};
use crate::sse::{MessageAssembler, SseParser, prompt_tokens, stop_reason, tokens};
use crate::types::{cloud_image, refusal_to_error};
use crate::{
    LlmClient, LlmError, LlmEvent, LlmMessage, LlmRequest, LlmResponse, Part, Role, policy,
};
use async_trait::async_trait;
use reqwest::header::{HeaderName, HeaderValue};
use serde_json::{Map, Value, json};
use std::sync::{Arc, PoisonError, RwLock};
use tokio::sync::mpsc::Sender;
use url::Url;

pub const ANTHROPIC_VERSION: &str = "2026-10-21";
/// Needed whenever the body has `fallbacks`. Any other `server-side-fallback-*` value is a 400.
pub const FALLBACK_BETA: &str = "server-side-fallback-2026-07-01";

/// Where a fresh credential comes from after a 401. It may block, as `ant` does for up to 10 s.
pub type CredentialSource = Arc<dyn Fn() -> Option<Credential> + Send + Sync>;

pub struct AnthropicClient {
    http: reqwest::Client,
    endpoint: Url,
    cred: RwLock<Credential>,
    refresh: Option<CredentialSource>,
    /// Held during a lookup, so requests that expire together run `ant` once.
    refreshing: tokio::sync::Mutex<()>,
    local_only: bool,
    selected_only: bool,
    timeouts: Timeouts,
}

impl AnthropicClient {
    /// `base` is the API origin, e.g. `https://api.anthropic.com` (or a loopback mock in tests).
    /// With `local_only`, every request is checked against the loopback policy before any I/O.
    pub fn new(base: Url, cred: Credential, local_only: bool) -> Self {
        let timeouts = Timeouts::default();
        Self {
            http: build_http(local_only, &timeouts),
            endpoint: endpoint_url(&base, &["v1", "messages"]),
            cred: RwLock::new(cred),
            refresh: None,
            refreshing: tokio::sync::Mutex::new(()),
            local_only,
            selected_only: false,
            timeouts,
        }
    }

    /// Restrict model changes to the choices made by the router.
    pub fn retry_selected_only(mut self, selected_only: bool) -> Self {
        self.selected_only = selected_only;
        self
    }

    pub fn with_timeouts(mut self, timeouts: Timeouts) -> Self {
        self.http = build_http(self.local_only, &timeouts);
        self.timeouts = timeouts;
        self
    }

    /// An `ant` access token is short-lived: when a `Bearer` request gets a 401, `source` is
    /// asked (off the async threads) for a fresh credential and the request is sent once more.
    /// The fresh credential is kept. An API key is never retried: its 401 means it is wrong.
    pub fn with_refresh(mut self, source: CredentialSource) -> Self {
        self.refresh = Some(source);
        self
    }

    fn credential(&self) -> Credential {
        self.cred
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// The credential to send the request with once more, after `sent` got `err`: only an
    /// expired bearer token has one.
    async fn retry_credential(&self, sent: &Credential, err: &LlmError) -> Option<Credential> {
        let (LlmError::Status(401, _), Credential::Bearer(_)) = (err, sent) else {
            return None;
        };
        let source = self.refresh.clone()?;
        let _one_lookup = self.refreshing.lock().await;
        let current = self.credential();
        if current != *sent {
            // Another request already replaced it.
            return Some(current);
        }
        let fresh = tokio::task::spawn_blocking(move || source())
            .await
            .ok()
            .flatten()?;
        *self.cred.write().unwrap_or_else(PoisonError::into_inner) = fresh.clone();
        Some(fresh)
    }

    fn request(
        &self,
        model: &str,
        req: &LlmRequest,
        stream: bool,
        cred: &Credential,
    ) -> Result<reqwest::RequestBuilder, LlmError> {
        policy::check_url(&self.endpoint, self.local_only)?;
        let body = build_body(model, req, stream, self.selected_only)?;
        let request = self.http.post(self.endpoint.clone()).json(&body);
        let mut rb = Self::authenticate(request, cred)?;
        // Server-side fallbacks are a beta feature and need their opt-in header.
        if body.get("fallbacks").is_some() {
            rb = rb.header("anthropic-beta", FALLBACK_BETA);
        }
        Ok(rb)
    }

    /// Adds the API version and one hidden credential header, shared by messages and the catalog.
    fn authenticate(
        request: reqwest::RequestBuilder,
        cred: &Credential,
    ) -> Result<reqwest::RequestBuilder, LlmError> {
        // Exactly one credential header.
        let (name, value) = match cred {
            Credential::ApiKey(k) => ("x-api-key", k.clone()),
            Credential::Bearer(t) => ("authorization", format!("Bearer {t}")),
        };
        let mut value = HeaderValue::from_str(&value)
            .map_err(|_| LlmError::Parse("credential is not a valid header value".into()))?;
        value.set_sensitive(true);
        Ok(request
            .header("anthropic-version", ANTHROPIC_VERSION)
            .header(HeaderName::from_static(name), value))
    }

    async fn complete_as(
        &self,
        model: &str,
        req: &LlmRequest,
        cred: &Credential,
    ) -> Result<LlmResponse, LlmError> {
        let rb = self
            .request(model, req, false, cred)?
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
        parse_message(&v)
    }

    /// A streaming response once its status is known to be good: none of its body is read yet.
    async fn open_as(
        &self,
        model: &str,
        req: &LlmRequest,
        cred: &Credential,
    ) -> Result<reqwest::Response, LlmError> {
        let rb = self.request(model, req, true, cred)?;
        open_stream(rb, &self.timeouts, status_error).await
    }
}

/// Fast mode has a rate limit of its own and isn't on for every account. A fast request turned
/// away before it started (rate limited, overloaded, or refused for its speed) goes once more to
/// the same model at standard speed: the plain model ID. Any other failure is the request's own.
fn standard_speed<'m>(model: &'m str, e: &LlmError) -> Option<&'m str> {
    let standard = model.strip_suffix(":fast")?;
    let turned_away = match e {
        LlmError::Status(429 | 529, _) => true,
        LlmError::Status(400 | 403, msg) => {
            let msg = msg.to_ascii_lowercase();
            msg.contains("speed") || msg.contains("fast mode")
        }
        _ => false,
    };
    turned_away.then_some(standard)
}

impl AnthropicClient {
    async fn complete_once(&self, model: &str, req: &LlmRequest) -> Result<LlmResponse, LlmError> {
        let cred = self.credential();
        match self.complete_as(model, req, &cred).await {
            Err(e) => match self.retry_credential(&cred, &e).await {
                Some(fresh) => self.complete_as(model, req, &fresh).await,
                None => Err(e),
            },
            ok => ok,
        }
    }

    async fn open(&self, model: &str, req: &LlmRequest) -> Result<reqwest::Response, LlmError> {
        let cred = self.credential();
        match self.open_as(model, req, &cred).await {
            Err(e) => match self.retry_credential(&cred, &e).await {
                Some(fresh) => self.open_as(model, req, &fresh).await,
                None => Err(e),
            },
            ok => ok,
        }
    }
}

#[async_trait]
impl LlmClient for AnthropicClient {
    /// List active Claude models available to this credential.
    async fn models(&self) -> Result<Vec<crate::compat::ListedModel>, LlmError> {
        let mut url = self.endpoint.clone();
        url.set_path("/v1/models");
        policy::check_url(&url, self.local_only)?;
        // A short timeout keeps Settings responsive when the catalog is slow.
        let response = Self::authenticate(self.http.get(url), &self.credential())?
            .timeout(std::time::Duration::from_secs(8))
            .send()
            .await
            .map_err(map_reqwest)?;
        if !response.status().is_success() {
            return Err(LlmError::Status(
                response.status().as_u16(),
                "catalog unavailable".into(),
            ));
        }
        let data: Value = response.json().await.map_err(map_reqwest)?;
        // Claude models from the key's catalog, sorted by id for a stable picker order.
        let mut models: Vec<_> = data["data"]
            .as_array()
            // Reject incomplete responses so Settings can report a failed lookup.
            .ok_or_else(|| LlmError::Parse("missing model list".into()))?
            .iter()
            // Retired models can no longer answer requests.
            .filter(|item| item["lifecycle"] != "retired")
            .filter_map(|item| {
                let id = item["id"].as_str()?.to_owned();
                let capabilities = &item["capabilities"];
                let images = capabilities["image_input"]["supported"].as_bool();
                Some(crate::compat::ListedModel {
                    // Show the readable name when the catalog gives one.
                    name: item["display_name"].as_str().unwrap_or(&id).to_owned(),
                    id,
                    vision: images == Some(true),
                    text_only: images == Some(false),
                    structured: capabilities["structured_outputs"]["supported"].as_bool(),
                    ..Default::default()
                })
            })
            .collect();
        models.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(models)
    }

    async fn complete(&self, model: &str, req: &LlmRequest) -> Result<LlmResponse, LlmError> {
        match self.complete_once(model, req).await {
            Err(e) => match standard_speed(model, &e) {
                Some(standard) => {
                    tracing::warn!(error = %e, "fast mode turned the request away; asking at standard speed");
                    self.complete_once(standard, req).await
                }
                None => Err(e),
            },
            ok => ok,
        }
    }

    async fn stream(
        &self,
        model: &str,
        req: &LlmRequest,
        tx: Sender<LlmEvent>,
    ) -> Result<LlmResponse, LlmError> {
        // Only the opening is ever retried: once the body is being read, deltas may be out.
        let resp = match self.open(model, req).await {
            Err(e) => match standard_speed(model, &e) {
                Some(standard) => {
                    tracing::warn!(error = %e, "fast mode turned the request away; asking at standard speed");
                    self.open(standard, req).await?
                }
                None => return Err(e),
            },
            Ok(resp) => resp,
        };
        // The request was taken: the model is working, though it may think before it writes.
        send(&tx, LlmEvent::Working).await?;
        let mut chunks = Chunks::new(resp, &self.timeouts);
        let mut parser = SseParser::new();
        let mut asm = MessageAssembler::new();
        while let Some(chunk) = chunks.next().await? {
            for ev in parser.feed(&chunk) {
                forward(&mut asm, &ev, &tx).await?;
            }
        }
        for ev in parser.finish() {
            forward(&mut asm, &ev, &tx).await?;
        }
        refusal_to_error(asm.finish()?)
    }

    fn provider(&self) -> &'static str {
        "anthropic"
    }
}

async fn forward(
    asm: &mut MessageAssembler,
    ev: &crate::sse::SseEvent,
    tx: &Sender<LlmEvent>,
) -> Result<(), LlmError> {
    // Text goes out as it comes; anything else (a ping, thinking, a signature) says the server is
    // still working.
    match asm.push(ev)? {
        Some(delta) => send(tx, LlmEvent::TextDelta(delta)).await,
        None => send(tx, LlmEvent::Working).await,
    }
}

/// A dropped receiver means nobody wants the answer: stop (and stop paying for it).
pub(crate) async fn send(tx: &Sender<LlmEvent>, ev: LlmEvent) -> Result<(), LlmError> {
    tx.send(ev)
        .await
        .map_err(|_| LlmError::Http("stream consumer dropped".into()))
}

fn status_error(code: u16, body: &str) -> LlmError {
    let msg = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| v.get("error").map(describe_api_error))
        .unwrap_or_else(|| body.chars().take(500).collect());
    LlmError::Status(code, msg)
}

// ---- request body --------------------------------------------------------------------------

#[derive(PartialEq)]
enum Family {
    Haiku,
    Opus,
    Fable,
    Other,
}

impl Family {
    fn of(model: &str) -> Self {
        let m = model.to_ascii_lowercase();
        if m.contains("haiku") {
            Family::Haiku
        } else if m.contains("opus") {
            Family::Opus
        } else if m.contains("fable") {
            Family::Fable
        } else {
            Family::Other
        }
    }
}

fn build_body(
    model: &str,
    req: &LlmRequest,
    stream: bool,
    selected_only: bool,
) -> Result<Value, LlmError> {
    // Assistant prefill is a 400 on every Wingsuit model, and every call is single-turn anyway.
    match req.messages.last() {
        None => return Err(LlmError::Parse("request has no messages".into())),
        Some(m) if m.role != Role::User => {
            return Err(LlmError::Parse(
                "last message must be a user turn (no assistant prefill)".into(),
            ));
        }
        Some(_) => {}
    }
    if let Some(schema) = &req.json_schema
        && let Some(name) = find_reasoning_field(schema)
    {
        return Err(LlmError::Parse(format!(
            "schema field `{name}` can trigger a reasoning_extraction refusal"
        )));
    }

    // These two opt-in planner choices are Wingsuit presets. The Messages API
    // expects a plain model ID and a separate speed or thinking control.
    let (model, fast, skip_thinking) = match model {
        "claude-opus-5-5:fast" => ("claude-opus-5-5", true, false),
        "claude-haiku-5-5:no-thinking" => ("claude-haiku-5-5", false, true),
        s if s.ends_with(":fast") || s.ends_with(":no-thinking") => {
            return Err(LlmError::Parse("unsupported Claude speed preset".into()));
        }
        _ => (model, false, false),
    };
    let family = Family::of(model);
    let mut body = Map::new();
    if fast {
        body.insert("speed".into(), json!("fast"));
    }
    body.insert("model".into(), json!(model));
    body.insert("max_tokens".into(), json!(req.max_tokens));
    if stream {
        body.insert("stream".into(), json!(true));
    }
    if !req.system.is_empty() {
        body.insert(
            "system".into(),
            json!([{"type": "text", "text": req.system, "cache_control": {"type": "ephemeral"}}]),
        );
    }
    let messages = req
        .messages
        .iter()
        .map(message_json)
        .collect::<Result<Vec<_>, _>>()?;
    body.insert("messages".into(), Value::Array(messages));

    // Only Haiku supports disabling thinking. On short Sonnet turns the
    // equivalent is between_tools. Keep deeper requests adaptive.
    if skip_thinking {
        body.insert("thinking".into(), json!({"type": "disabled"}));
    } else if model == "claude-sonnet-5-5" && matches!(req.effort, Some(crate::Effort::Low)) {
        body.insert("thinking".into(), json!({"type": "between_tools"}));
    } else if family != Family::Other {
        body.insert("thinking".into(), json!({"type": "adaptive"}));
    }
    let mut output = Map::new();
    if let Some(effort) = req.effort {
        output.insert("effort".into(), json!(effort.as_str()));
    }
    if let Some(schema) = &req.json_schema {
        output.insert(
            "format".into(),
            json!({"type": "json_schema", "schema": schema}),
        );
    }
    if !output.is_empty() {
        body.insert("output_config".into(), Value::Object(output));
    }
    // Haiku has no server-side fallback: `"default"` would be a silent no-op.
    if !selected_only && matches!(family, Family::Opus | Family::Fable) {
        body.insert("fallbacks".into(), json!("default"));
    }
    Ok(Value::Object(body))
}

fn message_json(m: &LlmMessage) -> Result<Value, LlmError> {
    if m.parts.is_empty() {
        return Err(LlmError::Parse("message has no content".into()));
    }
    let content: Vec<Value> = m
        .parts
        .iter()
        .map(|p| match p {
            Part::Text(t) => json!({"type": "text", "text": t}),
            Part::ImagePng(png) => {
                let (media_type, data) = cloud_image(png);
                json!({
                    "type": "image",
                    "source": {"type": "base64", "media_type": media_type, "data": data},
                    // Fail loudly instead of silently downscaling, which would shift coordinates.
                    "transformations": {"oversized_image": "error"}
                })
            }
        })
        .collect();
    let role = match m.role {
        Role::User => "user",
        Role::Assistant => "assistant",
    };
    Ok(json!({"role": role, "content": content}))
}

const REASONING_WORDS: [&str; 4] = ["reasoning", "rationale", "thinking", "trace"];

fn is_reasoning_name(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    REASONING_WORDS
        .iter()
        .any(|w| n == *w || n.starts_with(&format!("{w}_")) || n.ends_with(&format!("_{w}")))
}

/// A property named like `reasoning` or `rationale`, anywhere in the schema.
fn find_reasoning_field(schema: &Value) -> Option<String> {
    match schema {
        Value::Object(map) => {
            if let Some(Value::Object(props)) = map.get("properties")
                && let Some(bad) = props.keys().find(|k| is_reasoning_name(k))
            {
                return Some(bad.clone());
            }
            map.values().find_map(find_reasoning_field)
        }
        Value::Array(items) => items.iter().find_map(find_reasoning_field),
        _ => None,
    }
}

// ---- non-streaming response ----------------------------------------------------------------

/// Reads content blocks by `type` (never by position: `content[0]` is often an empty thinking
/// block) and checks `stop_reason` before the text is used.
fn parse_message(v: &Value) -> Result<LlmResponse, LlmError> {
    if v.get("type").and_then(Value::as_str) == Some("error") {
        return Err(LlmError::Parse(format!(
            "error body on a success status: {}",
            describe_api_error(&v["error"])
        )));
    }
    let blocks = v
        .get("content")
        .and_then(Value::as_array)
        .ok_or_else(|| LlmError::Parse("response has no content array".into()))?;
    let text: String = blocks
        .iter()
        .filter(|b| b["type"] == "text")
        .filter_map(|b| b["text"].as_str())
        .collect();
    let reason = v
        .get("stop_reason")
        .and_then(Value::as_str)
        .ok_or_else(|| LlmError::Parse("response has no stop_reason".into()))?;
    let stop = stop_reason(reason, &v["stop_details"]);
    let usage = &v["usage"];
    refusal_to_error(LlmResponse {
        text,
        stop,
        input_tokens: prompt_tokens(usage),
        cached_tokens: tokens(usage, "cache_read_input_tokens"),
        output_tokens: usage["output_tokens"]
            .as_u64()
            .map_or(0, |n| u32::try_from(n).unwrap_or(u32::MAX)),
        answered_by: None,
    })
}
