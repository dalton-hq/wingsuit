//! Ollama `/api/chat` client (NDJSON streaming). Wire facts: `docs/reference/ollama-http.md`.

use crate::anthropic::{Timeouts, build_http, endpoint_url, map_reqwest};
use crate::types::base64_encode;
use crate::{
    LlmClient, LlmError, LlmEvent, LlmMessage, LlmRequest, LlmResponse, Part, Role, StopReason,
    policy,
};
use async_trait::async_trait;
use futures::StreamExt;
use serde_json::{Map, Value, json};
use std::time::Duration;
use tokio::sync::mpsc::Sender;
use url::Url;

/// Every request pins the same context size. A different `num_ctx` than the loaded instance
/// forces a full model reload (12.8 s measured), and 8K saves about 1.9 GB per model.
pub const NUM_CTX: u32 = 8192;
/// Models stay loaded this long after each request unless the caller says otherwise.
pub const DEFAULT_KEEP_ALIVE: &str = "5m";

pub struct OllamaClient {
    http: reqwest::Client,
    endpoint: Url,
    keep_alive: Value,
    local_only: bool,
    timeouts: Timeouts,
}

impl OllamaClient {
    /// `base` is normally `http://127.0.0.1:11434` (Ollama listens on IPv4 only here).
    /// `keep_alive` is a duration string (`"5m"`) or a bare number of seconds; `None` means 5 m.
    ///
    /// Local-only is on by default: a non-loopback `base` is refused before any network I/O unless
    /// you opt out with [`with_local_only(false)`](Self::with_local_only).
    pub fn new(base: Url, keep_alive: Option<String>) -> Self {
        // Cold model loads take 10-30 s, so the first byte can be slow.
        let timeouts = Timeouts {
            connect: Duration::from_secs(5),
            idle: Duration::from_secs(120),
            total: Duration::from_secs(300),
        };
        Self {
            http: build_http(true, &timeouts),
            endpoint: endpoint_url(&base, &["api", "chat"]),
            keep_alive: keep_alive_value(keep_alive.as_deref().unwrap_or(DEFAULT_KEEP_ALIVE)),
            local_only: true,
            timeouts,
        }
    }

    pub fn with_local_only(mut self, local_only: bool) -> Self {
        self.local_only = local_only;
        self
    }

    pub fn with_timeouts(mut self, timeouts: Timeouts) -> Self {
        self.http = build_http(true, &timeouts);
        self.timeouts = timeouts;
        self
    }

    /// Unloads `model` now (`keep_alive: 0`). Wingsuit never keeps qwen and Holo resident together:
    /// call this for the other model before switching roles.
    pub async fn unload(&self, model: &str) -> Result<(), LlmError> {
        policy::check_url(&self.endpoint, self.local_only)?;
        let body = json!({"model": model, "messages": [], "keep_alive": 0});
        let resp = self
            .http
            .post(self.endpoint.clone())
            .json(&body)
            .timeout(self.timeouts.total)
            .send()
            .await
            .map_err(map_reqwest)?;
        let status = resp.status();
        let text = resp.text().await.map_err(map_reqwest)?;
        if status.is_success() {
            Ok(())
        } else {
            Err(status_error(status.as_u16(), &text))
        }
    }

    fn request(
        &self,
        model: &str,
        req: &LlmRequest,
        stream: bool,
    ) -> Result<reqwest::RequestBuilder, LlmError> {
        policy::check_url(&self.endpoint, self.local_only)?;
        let body = build_body(model, req, stream, &self.keep_alive)?;
        Ok(self.http.post(self.endpoint.clone()).json(&body))
    }
}

#[async_trait]
impl LlmClient for OllamaClient {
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
        if let Some(e) = v.get("error") {
            return Err(LlmError::Http(format!("ollama: {}", error_text(e))));
        }
        Ok(LlmResponse {
            text: v["message"]["content"]
                .as_str()
                .unwrap_or_default()
                .to_string(),
            stop: stop_reason(&v),
            input_tokens: count(&v, "prompt_eval_count"),
            output_tokens: count(&v, "eval_count"),
        })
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
        let mut lines = LineSplitter::default();
        let mut acc = Accumulator::default();
        'read: loop {
            let chunk = match tokio::time::timeout(self.timeouts.idle, bytes.next()).await {
                Err(_) => return Err(LlmError::Timeout),
                Ok(None) => break,
                Ok(Some(Err(e))) => return Err(map_reqwest(e)),
                Ok(Some(Ok(c))) => c,
            };
            for line in lines.feed(&chunk) {
                if acc.line(&line, &tx).await? {
                    break 'read;
                }
            }
        }
        if !acc.done
            && let Some(line) = lines.finish()
        {
            acc.line(&line, &tx).await?;
        }
        acc.finish()
    }

    fn provider(&self) -> &'static str {
        "ollama"
    }
}

// ---- request body --------------------------------------------------------------------------

fn keep_alive_value(s: &str) -> Value {
    match s.trim().parse::<i64>() {
        Ok(secs) => json!(secs), // 0 unloads now; a number is seconds
        Err(_) => json!(s.trim()),
    }
}

fn build_body(
    model: &str,
    req: &LlmRequest,
    stream: bool,
    keep_alive: &Value,
) -> Result<Value, LlmError> {
    if req.messages.is_empty() {
        return Err(LlmError::Parse("request has no messages".into()));
    }
    let mut messages = Vec::with_capacity(req.messages.len() + 1);
    if !req.system.is_empty() {
        messages.push(json!({"role": "system", "content": req.system}));
    }
    for m in &req.messages {
        messages.push(message_json(m)?);
    }

    let mut options = Map::new();
    options.insert("num_ctx".into(), json!(NUM_CTX));
    if req.max_tokens > 0 {
        options.insert("num_predict".into(), json!(req.max_tokens));
    }
    let mut body = Map::new();
    body.insert("model".into(), json!(model));
    body.insert("messages".into(), Value::Array(messages));
    body.insert("stream".into(), json!(stream));
    // qwen3.5 thinks by default: a yes/no question became 300 tokens and 12.8 s.
    body.insert("think".into(), json!(false));
    body.insert("keep_alive".into(), keep_alive.clone());
    body.insert("options".into(), Value::Object(options));
    if let Some(schema) = &req.json_schema {
        body.insert("format".into(), schema.clone());
    }
    Ok(Value::Object(body))
}

fn message_json(m: &LlmMessage) -> Result<Value, LlmError> {
    if m.parts.is_empty() {
        return Err(LlmError::Parse("message has no content".into()));
    }
    let text: Vec<&str> = m
        .parts
        .iter()
        .filter_map(|p| {
            if let Part::Text(t) = p {
                Some(t.as_str())
            } else {
                None
            }
        })
        .collect();
    let images: Vec<String> = m
        .parts
        .iter()
        .filter_map(|p| {
            if let Part::ImagePng(b) = p {
                Some(base64_encode(b))
            } else {
                None
            }
        })
        .collect();
    let mut out = Map::new();
    out.insert(
        "role".into(),
        json!(if m.role == Role::User {
            "user"
        } else {
            "assistant"
        }),
    );
    out.insert("content".into(), json!(text.join("\n")));
    if !images.is_empty() {
        // Raw base64, no `data:` prefix.
        out.insert("images".into(), json!(images));
    }
    Ok(Value::Object(out))
}

// ---- responses -----------------------------------------------------------------------------

fn error_text(e: &Value) -> String {
    e.as_str().map_or_else(|| e.to_string(), str::to_string)
}

fn status_error(code: u16, body: &str) -> LlmError {
    let msg = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| v.get("error").map(error_text))
        .unwrap_or_else(|| body.chars().take(500).collect());
    LlmError::Status(code, msg)
}

fn count(v: &Value, key: &str) -> u32 {
    v.get(key)
        .and_then(Value::as_u64)
        .map_or(0, |n| u32::try_from(n).unwrap_or(u32::MAX))
}

fn stop_reason(v: &Value) -> StopReason {
    match v["done_reason"].as_str() {
        None | Some("stop") => StopReason::EndTurn,
        Some("length") => StopReason::MaxTokens,
        Some(other) => StopReason::Other(other.to_string()),
    }
}

/// Folds NDJSON chunks into text and the final stats. `message.thinking` is never emitted.
#[derive(Default)]
struct Accumulator {
    text: String,
    done: bool,
    last: Value,
}

impl Accumulator {
    /// Handles one line; returns true once the `done: true` line has been seen.
    async fn line(&mut self, line: &str, tx: &Sender<LlmEvent>) -> Result<bool, LlmError> {
        let v: Value = serde_json::from_str(line)
            .map_err(|e| LlmError::Parse(format!("bad NDJSON line: {e}")))?;
        // After streaming has started, errors arrive as a line with an `error` key. Terminal.
        if let Some(e) = v.get("error") {
            return Err(LlmError::Http(format!("ollama: {}", error_text(e))));
        }
        if let Some(delta) = v["message"]["content"].as_str().filter(|d| !d.is_empty()) {
            self.text.push_str(delta);
            // A dropped receiver means nobody wants the answer any more.
            tx.send(LlmEvent::TextDelta(delta.to_string()))
                .await
                .map_err(|_| LlmError::Http("stream consumer dropped".into()))?;
        }
        if v["done"].as_bool() == Some(true) {
            self.done = true;
            self.last = v;
        }
        Ok(self.done)
    }

    fn finish(self) -> Result<LlmResponse, LlmError> {
        if !self.done {
            return Err(LlmError::Http(
                "stream ended before the final `done` line".into(),
            ));
        }
        Ok(LlmResponse {
            text: self.text,
            stop: stop_reason(&self.last),
            input_tokens: count(&self.last, "prompt_eval_count"),
            output_tokens: count(&self.last, "eval_count"),
        })
    }
}

/// Splits a byte stream into non-empty lines, buffering bytes so a multi-byte character can span
/// chunks.
#[derive(Default)]
struct LineSplitter {
    buf: Vec<u8>,
}

impl LineSplitter {
    fn feed(&mut self, chunk: &[u8]) -> Vec<String> {
        self.buf.extend_from_slice(chunk);
        let mut out = Vec::new();
        let mut start = 0;
        while let Some(rel) = self.buf[start..].iter().position(|&b| b == b'\n') {
            let end = start + rel;
            let line = String::from_utf8_lossy(&self.buf[start..end])
                .trim()
                .to_string();
            if !line.is_empty() {
                out.push(line);
            }
            start = end + 1;
        }
        self.buf.drain(..start);
        out
    }

    /// A last line that had no newline.
    fn finish(&mut self) -> Option<String> {
        let rest = String::from_utf8_lossy(&std::mem::take(&mut self.buf))
            .trim()
            .to_string();
        (!rest.is_empty()).then_some(rest)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_splitter_handles_split_lines_and_multibyte() {
        let mut s = LineSplitter::default();
        let raw = "{\"a\":\"é\"}\n\n{\"b\":2}\n{\"c\":3}";
        let mut lines = Vec::new();
        for b in raw.as_bytes().chunks(1) {
            lines.extend(s.feed(b));
        }
        assert_eq!(lines, vec![r#"{"a":"é"}"#, r#"{"b":2}"#]);
        assert_eq!(s.finish().as_deref(), Some(r#"{"c":3}"#));
        assert_eq!(s.finish(), None);
    }

    #[test]
    fn keep_alive_numbers_and_durations() {
        assert_eq!(keep_alive_value("5m"), json!("5m"));
        assert_eq!(keep_alive_value("0"), json!(0));
        assert_eq!(keep_alive_value(" 300 "), json!(300));
        assert_eq!(keep_alive_value("-1"), json!(-1));
    }
}
