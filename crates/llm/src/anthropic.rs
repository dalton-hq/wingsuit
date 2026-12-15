//! Claude Messages API over raw HTTPS (no SDK). Wire facts: `docs/reference/anthropic-http.md`.

use crate::credentials::Credential;
use crate::error::describe_api_error;
use crate::sse::{MessageAssembler, SseParser, prompt_tokens, stop_reason};
use crate::types::base64_encode;
use crate::{
    LlmClient, LlmError, LlmEvent, LlmMessage, LlmRequest, LlmResponse, Part, Role, StopReason,
    policy,
};
use async_trait::async_trait;
use futures::StreamExt;
use reqwest::header::{HeaderName, HeaderValue};
use serde_json::{Map, Value, json};
use std::time::Duration;
use tokio::sync::mpsc::Sender;
use url::Url;

pub const ANTHROPIC_VERSION: &str = "2026-10-21";
/// Needed whenever the body has `fallbacks`. Any other `server-side-fallback-*` value is a 400.
pub const FALLBACK_BETA: &str = "server-side-fallback-2026-07-01";

#[derive(Debug, Clone, Copy)]
pub struct Timeouts {
    pub connect: Duration,
    /// Longest silence tolerated while streaming (pings keep a healthy stream alive), and how long
    /// a streaming request may wait for its response headers.
    pub idle: Duration,
    /// Overall limit for a non-streaming `complete` call.
    pub total: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            connect: Duration::from_secs(10),
            idle: Duration::from_secs(90),
            total: Duration::from_secs(300),
        }
    }
}

pub struct AnthropicClient {
    http: reqwest::Client,
    endpoint: Url,
    cred: Credential,
    local_only: bool,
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
            cred,
            local_only,
            timeouts,
        }
    }

    pub fn with_timeouts(mut self, timeouts: Timeouts) -> Self {
        self.http = build_http(self.local_only, &timeouts);
        self.timeouts = timeouts;
        self
    }

    fn request(
        &self,
        model: &str,
        req: &LlmRequest,
        stream: bool,
    ) -> Result<reqwest::RequestBuilder, LlmError> {
        policy::check_url(&self.endpoint, self.local_only)?;
        let body = build_body(model, req, stream)?;
        let mut rb = self
            .http
            .post(self.endpoint.clone())
            .header("anthropic-version", ANTHROPIC_VERSION)
            .json(&body);
        // Exactly one credential header.
        let (name, value) = match &self.cred {
            Credential::ApiKey(k) => ("x-api-key", k.clone()),
            Credential::Bearer(t) => ("authorization", format!("Bearer {t}")),
        };
        let mut value = HeaderValue::from_str(&value)
            .map_err(|_| LlmError::Parse("credential is not a valid header value".into()))?;
        value.set_sensitive(true);
        rb = rb.header(HeaderName::from_static(name), value);
        if body.get("fallbacks").is_some() {
            rb = rb.header("anthropic-beta", FALLBACK_BETA);
        }
        Ok(rb)
    }
}

#[async_trait]
impl LlmClient for AnthropicClient {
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
        parse_message(&v)
    }

    async fn stream(
        &self,
        model: &str,
        req: &LlmRequest,
        tx: Sender<LlmEvent>,
    ) -> Result<LlmResponse, LlmError> {
        let rb = self.request(model, req, true)?;
        let resp = tokio::time::timeout(self.timeouts.idle, rb.send())
            .await
            .map_err(|_| LlmError::Timeout)?
            .map_err(map_reqwest)?;
        let status = resp.status();
        if !status.is_success() {
            let text = resp.text().await.map_err(map_reqwest)?;
            return Err(status_error(status.as_u16(), &text));
        }

        let mut bytes = resp.bytes_stream();
        let mut parser = SseParser::new();
        let mut asm = MessageAssembler::new();
        loop {
            let chunk = match tokio::time::timeout(self.timeouts.idle, bytes.next()).await {
                Err(_) => return Err(LlmError::Timeout),
                Ok(None) => break,
                Ok(Some(Err(e))) => return Err(map_reqwest(e)),
                Ok(Some(Ok(c))) => c,
            };
            for ev in parser.feed(&chunk) {
                forward(&mut asm, &ev, &tx).await?;
            }
        }
        for ev in parser.finish() {
            forward(&mut asm, &ev, &tx).await?;
        }
        finish(asm.finish()?)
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
    if let Some(delta) = asm.push(ev)? {
        // A dropped receiver means nobody wants the answer: stop (and stop paying for it).
        tx.send(LlmEvent::TextDelta(delta))
            .await
            .map_err(|_| LlmError::Http("stream consumer dropped".into()))?;
    }
    Ok(())
}

/// A refusal is an error. Any text that streamed before it must be discarded by the caller.
fn finish(res: LlmResponse) -> Result<LlmResponse, LlmError> {
    match res.stop {
        StopReason::Refusal(why) => Err(LlmError::Refused(why)),
        _ => Ok(res),
    }
}

/// `base` plus path segments, keeping any path prefix on `base` and dropping its query/fragment.
pub(crate) fn endpoint_url(base: &Url, segments: &[&str]) -> Url {
    let mut url = base.clone();
    url.set_query(None);
    url.set_fragment(None);
    if let Ok(mut segs) = url.path_segments_mut() {
        segs.pop_if_empty().extend(segments);
    }
    url
}

pub(crate) fn build_http(local_only: bool, t: &Timeouts) -> reqwest::Client {
    let mut b = reqwest::Client::builder()
        .connect_timeout(t.connect)
        // A redirect could leave loopback after the policy check passed.
        .redirect(reqwest::redirect::Policy::none());
    if local_only {
        // An environment proxy would carry loopback traffic off the machine.
        b = b.no_proxy();
    }
    b.build().expect("TLS backend initialises")
}

pub(crate) fn map_reqwest(e: reqwest::Error) -> LlmError {
    if e.is_timeout() {
        LlmError::Timeout
    } else {
        LlmError::Http(e.without_url().to_string())
    }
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

fn build_body(model: &str, req: &LlmRequest, stream: bool) -> Result<Value, LlmError> {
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

    let family = Family::of(model);
    let mut body = Map::new();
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

    // Adaptive thinking only. `disabled` is a 400 on Opus and Fable; `enabled` is a 400 everywhere.
    if family != Family::Other {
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
    if matches!(family, Family::Opus | Family::Fable) {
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
            Part::ImagePng(png) => json!({
                "type": "image",
                "source": {"type": "base64", "media_type": "image/png", "data": base64_encode(png)},
                // Fail loudly instead of silently downscaling, which would shift coordinates.
                "transformations": {"oversized_image": "error"}
            }),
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
    finish(LlmResponse {
        text,
        stop,
        input_tokens: prompt_tokens(usage),
        output_tokens: usage["output_tokens"]
            .as_u64()
            .map_or(0, |n| u32::try_from(n).unwrap_or(u32::MAX)),
    })
}
