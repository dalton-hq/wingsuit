//! Provider-neutral request and response types, and the `LlmClient` trait.

use crate::LlmError;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc::Sender;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    User,
    Assistant,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Part {
    Text(String),
    /// Raw PNG bytes; clients base64-encode them for the wire.
    /// Cloud clients send a JPEG of the same pixel size when that is smaller.
    ImagePng(Vec<u8>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LlmMessage {
    pub role: Role,
    pub parts: Vec<Part>,
}

/// Claude `output_config.effort`. Ollama ignores it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Effort {
    Low,
    Medium,
    High,
}

impl Effort {
    pub fn as_str(self) -> &'static str {
        match self {
            Effort::Low => "low",
            Effort::Medium => "medium",
            Effort::High => "high",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct LlmRequest {
    /// Stable per-role instructions. Keep it byte-stable so prompt caching works; put anything
    /// volatile in `messages`.
    pub system: String,
    pub messages: Vec<LlmMessage>,
    pub max_tokens: u32,
    pub effort: Option<Effort>,
    /// JSON Schema for a structured answer (`output_config.format` / Ollama `format`).
    pub json_schema: Option<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StopReason {
    EndTurn,
    MaxTokens,
    /// The model declined; carries the explanation when one was given.
    Refusal(Option<String>),
    Other(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LlmResponse {
    /// The whole answer.
    pub text: String,
    /// Why the model stopped.
    pub stop: StopReason,
    /// Whole prompt, including prompt-cache reads and writes.
    pub input_tokens: u32,
    /// The part of `input_tokens` the provider read from its prompt cache.
    pub cached_tokens: u32,
    /// Tokens the model wrote.
    pub output_tokens: u32,
    /// The model that wrote the answer, when it was not the one asked: a backup took the turn.
    pub answered_by: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LlmEvent {
    TextDelta(String),
    /// The server is working on the answer but has no text yet: it answered the request, sent a
    /// ping, or the model is thinking. Lets a caller tell a model that thinks from a dead stream.
    Working,
}

#[async_trait]
pub trait LlmClient: Send + Sync {
    async fn models(&self) -> Result<Vec<crate::compat::ListedModel>, LlmError> {
        Ok(Vec::new())
    }

    /// Gets a model on this Mac into memory before the first request, and returns whether it is
    /// there. Only a local client does anything: a cloud request would cost money.
    async fn preload(&self, _model: &str) -> Result<bool, LlmError> {
        Ok(false)
    }

    async fn complete(&self, model: &str, req: &LlmRequest) -> Result<LlmResponse, LlmError>;

    /// Sends each text delta on `tx` as it arrives, then returns the assembled response. A
    /// refusal is reported as `Err(LlmError::Refused)` after any deltas that already went out.
    async fn stream(
        &self,
        model: &str,
        req: &LlmRequest,
        tx: Sender<LlmEvent>,
    ) -> Result<LlmResponse, LlmError>;

    fn provider(&self) -> &'static str;
}

/// The one place that decides "a refusal is an error". A refusal stop becomes
/// `Err(LlmError::Refused)`; any text that streamed before it must be discarded by the caller.
/// Every client (and the fake, which mirrors them) maps its final response through this.
pub(crate) fn refusal_to_error(res: LlmResponse) -> Result<LlmResponse, LlmError> {
    match res.stop {
        StopReason::Refusal(why) => Err(LlmError::Refused(why)),
        _ => Ok(res),
    }
}

/// The media type and base64 of a screenshot for a cloud model, where a smaller upload is faster.
pub(crate) fn cloud_image(png: &[u8]) -> (&'static str, String) {
    #[cfg(target_os = "macos")]
    // A picture that can't be converted, or that would grow, goes as it is.
    if let Some(jpeg) = crate::jpeg::encode(png).filter(|jpeg| jpeg.len() < png.len()) {
        return ("image/jpeg", base64_encode(&jpeg));
    }
    ("image/png", base64_encode(png))
}

/// Standard base64 with padding. The workspace has no base64 crate and the encoder is tiny.
pub(crate) fn base64_encode(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        out.push(ALPHABET[(n >> 18) as usize & 63] as char);
        out.push(ALPHABET[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            ALPHABET[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            ALPHABET[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}
