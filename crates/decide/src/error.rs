//! The one error type every [`Decider`](crate::Decider) returns.

use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DecideError {
    /// Transport failure after the connection was made (reset, truncated body, TLS).
    #[error("http error: {0}")]
    Http(String),
    /// The server answered with a non-2xx status. The message comes from the error body.
    #[error("status {0}: {1}")]
    Status(u16, String),
    #[error("request timed out")]
    Timeout,
    /// The response was not the documented `/v1/systemone` shape.
    #[error("parse error: {0}")]
    Parse(String),
    /// A newer request superseded this one, or the caller cancelled it.
    #[error("cancelled")]
    Cancelled,
    /// Nothing answers at the endpoint (connection refused, unknown host).
    #[error("decider unavailable: {0}")]
    Unavailable(String),
}

impl DecideError {
    /// Maps a non-2xx response to [`DecideError::Status`], with the message read the way
    /// `systemone.md` §4.5 says: Verdict's `error.message`, else Kev's `detail` (a string, or a
    /// list whose `msg` fields are joined), else the body text, else the reason phrase.
    pub fn from_status(code: u16, body: &str) -> Self {
        DecideError::Status(code, status_message(code, body))
    }
}

/// A [`LatestWins`](crate::latest::LatestWins) receiver errors when a newer submission
/// superseded it, or on `cancel`.
impl From<tokio::sync::oneshot::error::RecvError> for DecideError {
    fn from(_: tokio::sync::oneshot::error::RecvError) -> Self {
        DecideError::Cancelled
    }
}

fn status_message(code: u16, body: &str) -> String {
    if let Ok(v) = serde_json::from_str::<Value>(body) {
        if let Some(m) = v.pointer("/error/message").and_then(Value::as_str) {
            return m.to_string();
        }
        match v.get("detail") {
            Some(Value::String(s)) => return s.clone(),
            Some(Value::Array(items)) => {
                let msgs: Vec<&str> = items
                    .iter()
                    .filter_map(|i| i.get("msg").and_then(Value::as_str))
                    .collect();
                if !msgs.is_empty() {
                    return msgs.join("; ");
                }
            }
            _ => {}
        }
    }
    let text = body.trim();
    if !text.is_empty() {
        return text.chars().take(500).collect();
    }
    reqwest::StatusCode::from_u16(code)
        .ok()
        .and_then(|s| s.canonical_reason())
        .unwrap_or("no error message")
        .to_string()
}
