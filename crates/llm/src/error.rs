//! The one error type every `LlmClient` returns.

use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LlmError {
    /// Local-only mode refused a non-loopback destination. Raised before any network I/O.
    #[error("blocked by local-only mode: {0}")]
    Blocked(String),
    /// Transport failure (connect, TLS, truncated stream, consumer gone).
    #[error("http error: {0}")]
    Http(String),
    /// The server answered with an error status, or an `error` event arrived mid-stream.
    #[error("status {0}: {1}")]
    Status(u16, String),
    /// The request could not be built, or the response was not what the API documents.
    #[error("parse error: {0}")]
    Parse(String),
    /// The model declined (`stop_reason: "refusal"`). Carries the explanation when there is one.
    #[error("model refused the request: {}", .0.as_deref().unwrap_or("no explanation given"))]
    Refused(Option<String>),
    /// Neither `ANTHROPIC_API_KEY` nor an `ant` profile token is available.
    #[error("no Anthropic credentials found (set ANTHROPIC_API_KEY or run `ant auth login`)")]
    NoCredentials,
    #[error("request timed out")]
    Timeout,
    #[error("status {0}, retry after {1:?}")]
    RetryAfter(u16, std::time::Duration),
    #[error("available models are busy, retry in {0:?}")]
    Unavailable(std::time::Duration),
    /// The local model needs more memory than this Mac can spare for it. Raised before any
    /// network I/O, so Ollama never loads it. Carries the message the user sees.
    #[error("{0}")]
    NotEnoughMemory(String),
}

/// HTTP status that corresponds to an Anthropic `error.type`, for errors that arrive inside a
/// 200 stream. `None` for types this code does not know.
pub(crate) fn status_for_error_type(ty: &str) -> Option<u16> {
    Some(match ty {
        "invalid_request_error" => 400,
        "authentication_error" => 401,
        "billing_error" => 402,
        "permission_error" => 403,
        "not_found_error" => 404,
        "request_too_large" => 413,
        "rate_limit_error" => 429,
        "api_error" => 500,
        "timeout_error" => 504,
        "overloaded_error" => 529,
        _ => return None,
    })
}

/// `"<type>: <message>"` from an Anthropic error object (`{"type": ..., "message": ...}`).
pub(crate) fn describe_api_error(err: &Value) -> String {
    let ty = err
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("unknown_error");
    match err.get("message").and_then(Value::as_str) {
        Some(m) => format!("{ty}: {m}"),
        None => ty.to_string(),
    }
}

/// Maps the `error` object of a mid-stream `error` event (HTTP was already 200).
pub(crate) fn from_stream_error(err: &Value) -> LlmError {
    let ty = err.get("type").and_then(Value::as_str).unwrap_or("");
    let msg = describe_api_error(err);
    match status_for_error_type(ty) {
        Some(code) => LlmError::Status(code, msg),
        None => LlmError::Http(format!("stream error: {msg}")),
    }
}
