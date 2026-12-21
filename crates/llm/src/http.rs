//! Transport plumbing shared by the Anthropic and Ollama clients: timeouts, the locked-down HTTP
//! client, endpoint building, the streaming read loop pieces, and byte-level line splitting.

use crate::LlmError;
use bytes::Bytes;
use futures::{Stream, StreamExt};
use std::pin::Pin;
use std::time::Duration;
use url::Url;

#[derive(Debug, Clone, Copy)]
pub struct Timeouts {
    pub connect: Duration,
    /// Longest silence tolerated while streaming (pings keep a healthy stream alive), how long a
    /// streaming request may wait for its response headers, and how long an error body may take.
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

pub(crate) fn clamp_u32(n: u64) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

pub(crate) fn retry_after(resp: &reqwest::Response) -> Option<LlmError> {
    let status = resp.status().as_u16();
    if !matches!(status, 429 | 503 | 529) {
        return None;
    }
    let value = resp
        .headers()
        .get(reqwest::header::RETRY_AFTER)?
        .to_str()
        .ok()?;
    let delay = match value.trim().parse::<u64>() {
        Ok(seconds) => Duration::from_secs(seconds),
        Err(_) => httpdate::parse_http_date(value)
            .ok()?
            .duration_since(std::time::SystemTime::now())
            .unwrap_or_default(),
    };
    Some(LlmError::RetryAfter(status, delay))
}

/// Sends a streaming request. The response headers must arrive within `idle`. A non-2xx status
/// becomes `status_error(code, body)`; the body read is bounded by `idle` too, so a server that
/// sends a status line and then stalls cannot hang the call (the status code is still reported).
pub(crate) async fn open_stream(
    rb: reqwest::RequestBuilder,
    t: &Timeouts,
    status_error: fn(u16, &str) -> LlmError,
) -> Result<reqwest::Response, LlmError> {
    let resp = tokio::time::timeout(t.idle, rb.send())
        .await
        .map_err(|_| LlmError::Timeout)?
        .map_err(map_reqwest)?;
    let status = resp.status();
    if status.is_success() {
        return Ok(resp);
    }
    if let Some(error) = retry_after(&resp) {
        return Err(error);
    }
    let body = match tokio::time::timeout(t.idle, resp.text()).await {
        Ok(Ok(text)) => text,
        _ => String::new(),
    };
    Err(status_error(status.as_u16(), &body))
}

/// A response body read chunk by chunk, with the idle timeout applied to every chunk.
pub(crate) struct Chunks {
    inner: Pin<Box<dyn Stream<Item = reqwest::Result<Bytes>> + Send>>,
    idle: Duration,
}

impl Chunks {
    pub(crate) fn new(resp: reqwest::Response, t: &Timeouts) -> Self {
        Self {
            inner: Box::pin(resp.bytes_stream()),
            idle: t.idle,
        }
    }

    /// `Ok(None)` is a clean end of stream.
    pub(crate) async fn next(&mut self) -> Result<Option<Bytes>, LlmError> {
        match tokio::time::timeout(self.idle, self.inner.next()).await {
            Err(_) => Err(LlmError::Timeout),
            Ok(None) => Ok(None),
            Ok(Some(Err(e))) => Err(map_reqwest(e)),
            Ok(Some(Ok(c))) => Ok(Some(c)),
        }
    }
}

/// Splits a byte stream into lines (without the `\n` and a trailing `\r`). It buffers bytes, not
/// text, so a multi-byte character can span chunks. Empty lines are returned too.
#[derive(Debug, Default)]
pub(crate) struct LineBuffer {
    buf: Vec<u8>,
}

impl LineBuffer {
    pub(crate) fn feed(&mut self, chunk: &[u8]) -> Vec<String> {
        self.buf.extend_from_slice(chunk);
        let mut out = Vec::new();
        let mut start = 0;
        while let Some(rel) = self.buf[start..].iter().position(|&b| b == b'\n') {
            let end = start + rel;
            let mut line = &self.buf[start..end];
            if line.last() == Some(&b'\r') {
                line = &line[..line.len() - 1];
            }
            out.push(String::from_utf8_lossy(line).into_owned());
            start = end + 1;
        }
        self.buf.drain(..start);
        out
    }

    /// A last line that had no newline (`None` when nothing is buffered).
    pub(crate) fn finish(&mut self) -> Option<String> {
        if self.buf.is_empty() {
            return None;
        }
        let rest = std::mem::take(&mut self.buf);
        Some(
            String::from_utf8_lossy(&rest)
                .trim_end_matches('\r')
                .to_string(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_buffer_handles_split_lines_crlf_and_multibyte() {
        let mut s = LineBuffer::default();
        let raw = "{\"a\":\"é\"}\r\n\n{\"b\":2}\n{\"c\":3}";
        let mut lines = Vec::new();
        for b in raw.as_bytes().chunks(1) {
            lines.extend(s.feed(b));
        }
        assert_eq!(lines, vec![r#"{"a":"é"}"#, "", r#"{"b":2}"#]);
        assert_eq!(s.finish().as_deref(), Some(r#"{"c":3}"#));
        assert_eq!(s.finish(), None);
    }
}
