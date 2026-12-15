//! Server-sent events: a byte-level framing parser, and an assembler that turns Anthropic's
//! Messages stream events into text deltas and a final `LlmResponse`.

use crate::error::from_stream_error;
use crate::{LlmError, LlmResponse, StopReason};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq)]
pub struct SseEvent {
    /// The `event:` name, or `data.type` when the stream gave none.
    pub event: String,
    /// The parsed `data:` payload. A payload that is not valid JSON arrives as `Value::String`.
    pub data: Value,
}

/// Incremental SSE framing. Accepts `\n` and `\r\n` line ends, joins multi-line `data:` with `\n`,
/// skips `:` comments, and buffers bytes (not text) so a multi-byte character can be split across
/// chunks.
#[derive(Debug, Default)]
pub struct SseParser {
    buf: Vec<u8>,
    event: Option<String>,
    data: Vec<String>,
}

impl SseParser {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn feed(&mut self, chunk: &[u8]) -> Vec<SseEvent> {
        self.buf.extend_from_slice(chunk);
        let mut out = Vec::new();
        let mut start = 0;
        while let Some(rel) = self.buf[start..].iter().position(|&b| b == b'\n') {
            let end = start + rel;
            let mut line = &self.buf[start..end];
            if line.last() == Some(&b'\r') {
                line = &line[..line.len() - 1];
            }
            let line = String::from_utf8_lossy(line).into_owned();
            start = end + 1;
            self.line(&line, &mut out);
        }
        self.buf.drain(..start);
        out
    }

    /// Call when the connection ends: handles a last line without a newline and dispatches an
    /// event whose terminating blank line never arrived.
    pub fn finish(&mut self) -> Vec<SseEvent> {
        let mut out = Vec::new();
        if !self.buf.is_empty() {
            let rest = std::mem::take(&mut self.buf);
            let rest = String::from_utf8_lossy(&rest);
            self.line(rest.trim_end_matches('\r'), &mut out);
        }
        self.dispatch(&mut out);
        out
    }

    fn line(&mut self, line: &str, out: &mut Vec<SseEvent>) {
        if line.is_empty() {
            self.dispatch(out);
        } else if line.starts_with(':') {
            // comment
        } else {
            let (field, value) = line.split_once(':').unwrap_or((line, ""));
            let value = value.strip_prefix(' ').unwrap_or(value);
            match field {
                "event" => self.event = Some(value.to_string()),
                "data" => self.data.push(value.to_string()),
                _ => {} // id, retry, unknown fields
            }
        }
    }

    fn dispatch(&mut self, out: &mut Vec<SseEvent>) {
        let name = self.event.take();
        if self.data.is_empty() {
            return;
        }
        let raw = std::mem::take(&mut self.data).join("\n");
        let data = serde_json::from_str::<Value>(&raw).unwrap_or(Value::String(raw));
        let event = name
            .or_else(|| data.get("type").and_then(Value::as_str).map(str::to_string))
            .unwrap_or_default();
        out.push(SseEvent { event, data });
    }
}

/// Folds a Messages stream into text and a final response. Only `text_delta` text is collected:
/// thinking, signatures, fallback markers, pings and any unknown event or block type are skipped.
#[derive(Debug, Default)]
pub struct MessageAssembler {
    text: String,
    stop: Option<StopReason>,
    input_tokens: u32,
    output_tokens: u32,
}

impl MessageAssembler {
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the text delta carried by this event, if any. An `error` event is an `Err`, even
    /// though the HTTP status was 200.
    pub fn push(&mut self, ev: &SseEvent) -> Result<Option<String>, LlmError> {
        // Dispatch on `data.type`; it always equals the event name.
        let ty = ev
            .data
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or(&ev.event);
        match ty {
            "message_start" => {
                let usage = &ev.data["message"]["usage"];
                self.input_tokens = prompt_tokens(usage);
                self.output_tokens = tokens(usage, "output_tokens");
            }
            "content_block_delta" => {
                let delta = &ev.data["delta"];
                if delta["type"] == "text_delta"
                    && let Some(t) = delta["text"].as_str().filter(|t| !t.is_empty())
                {
                    self.text.push_str(t);
                    return Ok(Some(t.to_string()));
                }
            }
            "message_delta" => {
                if let Some(reason) = ev.data["delta"]["stop_reason"].as_str() {
                    self.stop = Some(stop_reason(reason, &ev.data["delta"]["stop_details"]));
                }
                // Cumulative, and optional.
                if let Some(n) = ev.data["usage"]["output_tokens"].as_u64() {
                    self.output_tokens = clamp_u32(n);
                }
            }
            "error" => return Err(from_stream_error(&ev.data["error"])),
            _ => {}
        }
        Ok(None)
    }

    /// Call when the stream has ended. A stream that never reported a stop reason was cut off.
    pub fn finish(self) -> Result<LlmResponse, LlmError> {
        let stop = self
            .stop
            .ok_or_else(|| LlmError::Http("stream ended before the message finished".into()))?;
        Ok(LlmResponse {
            text: self.text,
            stop,
            input_tokens: self.input_tokens,
            output_tokens: self.output_tokens,
        })
    }
}

fn clamp_u32(n: u64) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

fn tokens(usage: &Value, key: &str) -> u32 {
    usage.get(key).and_then(Value::as_u64).map_or(0, clamp_u32)
}

/// The whole prompt: uncached input plus cache writes plus cache reads.
pub(crate) fn prompt_tokens(usage: &Value) -> u32 {
    tokens(usage, "input_tokens")
        .saturating_add(tokens(usage, "cache_creation_input_tokens"))
        .saturating_add(tokens(usage, "cache_read_input_tokens"))
}

/// Branches on `stop_reason` only; `stop_details` just supplies the explanation to show.
pub(crate) fn stop_reason(reason: &str, details: &Value) -> StopReason {
    match reason {
        "end_turn" => StopReason::EndTurn,
        "max_tokens" => StopReason::MaxTokens,
        "refusal" => StopReason::Refusal(refusal_explanation(details)),
        other => StopReason::Other(other.to_string()),
    }
}

fn refusal_explanation(details: &Value) -> Option<String> {
    ["explanation", "category"]
        .iter()
        .find_map(|k| details.get(*k).and_then(Value::as_str))
        .map(str::to_string)
}
