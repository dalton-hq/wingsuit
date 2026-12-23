//! Ollama `/api/chat` client (NDJSON streaming). Wire facts: `docs/reference/ollama-http.md`.

use crate::http::{
    Chunks, LineBuffer, Timeouts, build_http, clamp_u32, endpoint_url, map_reqwest, open_stream,
};
use crate::types::base64_encode;
use crate::{
    LlmClient, LlmError, LlmEvent, LlmMessage, LlmRequest, LlmResponse, Part, Role, StopReason,
    compat::ListedModel, policy,
};
use async_trait::async_trait;
use serde_json::{Map, Value, json};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::Notify;
use tokio::sync::mpsc::Sender;
use url::Url;

/// The opt-in small download.
pub const COMPACT_MODEL: &str = "qwen3.5:2b-q4_K_M";
/// The standard writer and planner on smaller Macs.
pub const SMALL_MODEL: &str = "qwen3.5:4b";

/// Every request pins the same context size. A different `num_ctx` than the loaded instance
/// forces a full model reload (12.8 s measured), and 8K saves about 1.9 GB per model.
pub const NUM_CTX: u32 = 8192;
/// Models stay loaded this long after each request unless the caller says otherwise.
pub const DEFAULT_KEEP_ALIVE: &str = "5m";
/// What a 9B model gets on a Mac with less than [`SMALL_MAC_BYTES`] when the caller set no
/// keep-alive of its own. One unsure step can load qwen3.5:9b and then Holo-3.1-9B (about 6 GB
/// each), and a 24 GB Mac also holds the picker and the user's own apps: kept for the default 5
/// minutes, a 9B model pushes the Mac into swap long after the task is over. Two minutes still
/// covers the steps of one task and a quick follow-up, so a model is warm when the next unsure
/// step comes, and frees its memory soon after the user is done.
pub const SMALL_MAC_KEEP_ALIVE: &str = "2m";
/// Below this much memory a Mac is "small" for [`SMALL_MAC_KEEP_ALIVE`].
pub const SMALL_MAC_BYTES: u64 = 32 << 30;
/// Freeing memory is best effort, so the unload that precedes a model switch gets its own short
/// timeout instead of the (much longer) request timeout.
pub const UNLOAD_TIMEOUT: Duration = Duration::from_secs(10);
/// Listing the installed models only reads a local index, so a slow answer counts as none.
const LIST_TIMEOUT: Duration = Duration::from_secs(2);

pub struct OllamaClient {
    http: reqwest::Client,
    endpoint: Url,
    keep_alive: Value,
    /// The caller chose `keep_alive`: it applies to every model.
    keep_alive_chosen: bool,
    /// A Mac under [`SMALL_MAC_BYTES`] (or one whose memory is unknown): see [`Self::with_memory`].
    small_mac: bool,
    /// This Mac's memory in bytes, 0 when unknown: see [`model_fits`].
    memory: u64,
    timeouts: Timeouts,
    unload_timeout: Duration,
    /// Who may talk to Ollama about which model. See [`Leases`].
    leases: Arc<Leases>,
}

/// Wingsuit never keeps two local models resident together (a 16 GB Mac can't hold both), so
/// every request holds a *lease* on its model for as long as it runs, including the whole stream.
///
/// - A request for the model that is already loaded joins at once, so requests for the same model
///   run concurrently.
/// - A request for another model waits until every lease on the current model is released, then
///   unloads it and takes over.
/// - Waiting requests are served in arrival order. A request for the loaded model does not
///   overtake one that is already waiting for a different model, so neither model can starve.
struct Leases {
    state: Mutex<LeaseState>,
    /// Woken whenever the state changes. Waiters re-check under the lock, so a wake-up that finds
    /// nothing to do is harmless.
    changed: Notify,
}

#[derive(Default)]
struct LeaseState {
    /// The model this client last asked Ollama to run; set when a request starts.
    loaded: Option<String>,
    /// Leases held on `loaded`.
    active: usize,
    /// A waiter is unloading `loaded` right now. Nobody else is admitted meanwhile.
    switching: bool,
    /// Waiting requests, oldest first.
    queue: VecDeque<(u64, String)>,
    next_ticket: u64,
}

impl Leases {
    fn lock(&self) -> std::sync::MutexGuard<'_, LeaseState> {
        // The state is plain data and every update is a few assignments, so it is consistent even
        // if a holder panicked.
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Held for the life of one request. Dropping it (the request finished, failed, or its future was
/// dropped mid-stream) gives the model back.
struct Lease {
    leases: Arc<Leases>,
}

impl Drop for Lease {
    fn drop(&mut self) {
        let mut s = self.leases.lock();
        s.active = s.active.saturating_sub(1);
        drop(s);
        self.leases.changed.notify_waiters();
    }
}

/// A place in the queue. Dropped (admitted, or the waiting future was cancelled) it leaves the
/// queue, so a cancelled waiter never blocks the ones behind it.
struct Ticket<'a> {
    leases: &'a Leases,
    id: u64,
}

impl Drop for Ticket<'_> {
    fn drop(&mut self) {
        self.leases.lock().queue.retain(|(id, _)| *id != self.id);
        self.leases.changed.notify_waiters();
    }
}

/// Marks a switch in progress. If the switching request is cancelled mid-unload, the flag is
/// cleared (the loaded model is unchanged) and the next waiter retries the switch.
struct Switching<'a>(&'a Leases);

impl Drop for Switching<'_> {
    fn drop(&mut self) {
        self.0.lock().switching = false;
        self.0.changed.notify_waiters();
    }
}

enum Admission {
    /// The model is ours.
    Granted,
    /// Another model is loaded and idle: unload it, then the model is ours.
    Switch {
        prev: String,
    },
    Wait,
}

impl OllamaClient {
    /// `base` is normally `http://127.0.0.1:11434` (Ollama listens on IPv4 only here).
    /// `keep_alive` is a duration string (`"5m"`) or a bare number of seconds; `None` means 5 m.
    ///
    /// This client is always loopback-only: a non-loopback `base` is refused before any network I/O.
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
            keep_alive_chosen: keep_alive.is_some(),
            keep_alive: keep_alive_value(keep_alive.as_deref().unwrap_or(DEFAULT_KEEP_ALIVE)),
            small_mac: false,
            memory: 0,
            timeouts,
            unload_timeout: UNLOAD_TIMEOUT,
            leases: Arc::new(Leases {
                state: Mutex::default(),
                changed: Notify::new(),
            }),
        }
    }

    /// This Mac's memory in bytes (0 when it could not be read). Under [`SMALL_MAC_BYTES`], a 9B
    /// model gets [`SMALL_MAC_KEEP_ALIVE`] unless the caller chose a keep-alive. A model that does
    /// not fit (see [`model_fits`]) is refused before anything is sent.
    pub fn with_memory(mut self, bytes: u64) -> Self {
        self.small_mac = bytes < SMALL_MAC_BYTES;
        self.memory = bytes;
        self
    }

    /// The keep-alive sent with a request for `model`.
    fn keep_alive_for(&self, model: &str) -> Value {
        if self.small_mac && !self.keep_alive_chosen && is_9b(model) {
            json!(SMALL_MAC_KEEP_ALIVE)
        } else {
            self.keep_alive.clone()
        }
    }

    /// How long the unload before a model switch may take (default [`UNLOAD_TIMEOUT`]).
    pub fn with_unload_timeout(mut self, timeout: Duration) -> Self {
        self.unload_timeout = timeout;
        self
    }

    pub fn with_timeouts(mut self, timeouts: Timeouts) -> Self {
        self.http = build_http(true, &timeouts);
        self.timeouts = timeouts;
        self
    }

    /// Unloads `model` now (`keep_alive: 0`). Calls to `complete` and `stream` do this on their
    /// own for the previously used model when the model changes.
    pub async fn unload(&self, model: &str) -> Result<(), LlmError> {
        self.unload_within(model, self.timeouts.total).await
    }

    async fn unload_within(&self, model: &str, timeout: Duration) -> Result<(), LlmError> {
        policy::check_url(&self.endpoint, true)?;
        let body = json!({"model": model, "messages": [], "keep_alive": 0});
        let resp = self
            .http
            .post(self.endpoint.clone())
            .json(&body)
            .timeout(timeout)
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

    /// Takes a lease on `model` for one request; see [`Leases`]. The caller must keep the returned
    /// guard until the request, including its whole stream, is over.
    ///
    /// Cancel safe: dropping this future leaves the queue and any switch it had started.
    async fn lease(&self, model: &str) -> Lease {
        let leases = &self.leases;

        // Fast path: the model is loaded and nobody is waiting, so join at once.
        {
            let mut s = leases.lock();
            if s.queue.is_empty() && !s.switching && s.loaded.as_deref() == Some(model) {
                s.active += 1;
                return Lease {
                    leases: Arc::clone(leases),
                };
            }
        }

        let ticket = {
            let mut s = leases.lock();
            let id = s.next_ticket;
            s.next_ticket += 1;
            s.queue.push_back((id, model.to_string()));
            Ticket { leases, id }
        };

        loop {
            // Register for wake-ups before looking at the state, so a change between the check
            // and the `.await` is not lost.
            let changed = leases.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();

            let admission = Self::admit(&mut leases.lock(), ticket.id, model);
            match admission {
                Admission::Granted => {
                    drop(ticket); // leaves the queue and wakes the request behind us
                    return Lease {
                        leases: Arc::clone(leases),
                    };
                }
                Admission::Switch { prev } => {
                    let switching = Switching(leases);
                    // No lock is held across the unload. A failed or slow unload must not fail
                    // or block the request: Ollama keeps `prev` resident at worst.
                    if let Err(e) = self.unload_within(&prev, self.unload_timeout).await {
                        eprintln!("wingsuit-llm: unloading {prev} before {model} failed: {e}");
                    }
                    {
                        let mut s = leases.lock();
                        s.loaded = Some(model.to_string());
                        s.active = 1;
                    }
                    drop(switching); // clears the flag and wakes the queue
                    drop(ticket);
                    return Lease {
                        leases: Arc::clone(leases),
                    };
                }
                Admission::Wait => changed.await,
            }
        }
    }

    /// Decides what the request with this ticket may do now. Only the oldest waiter is admitted.
    fn admit(s: &mut LeaseState, ticket: u64, model: &str) -> Admission {
        if s.switching || s.queue.front().map(|(id, _)| *id) != Some(ticket) {
            return Admission::Wait;
        }
        match s.loaded.as_deref() {
            Some(loaded) if loaded == model => {
                s.active += 1;
                Admission::Granted
            }
            Some(_) if s.active > 0 => Admission::Wait,
            Some(prev) => {
                let prev = prev.to_string();
                s.switching = true;
                Admission::Switch { prev }
            }
            None => {
                s.loaded = Some(model.to_string());
                s.active = 1;
                Admission::Granted
            }
        }
    }

    /// Apply the same memory guard to streaming and single-response requests.
    fn request(
        &self,
        model: &str,
        req: &LlmRequest,
        stream: bool,
    ) -> Result<reqwest::RequestBuilder, LlmError> {
        policy::check_url(&self.endpoint, true)?;
        // Refuse a model known to be too big before Ollama starts loading it.
        if let Some(usage) = model_memory(model, self.memory)
            && !usage.fits()
        {
            return Err(LlmError::NotEnoughMemory(usage.message(model, self.memory)));
        }
        let body = build_body(model, req, stream, &self.keep_alive_for(model))?;
        Ok(self.http.post(self.endpoint.clone()).json(&body))
    }
}

#[async_trait]
impl LlmClient for OllamaClient {
    /// The installed models that fit this Mac's memory. Nothing is loaded or downloaded.
    async fn models(&self) -> Result<Vec<ListedModel>, LlmError> {
        policy::check_url(&self.endpoint, true)?;
        let url = self
            .endpoint
            .join("tags")
            .map_err(|e| LlmError::Parse(e.to_string()))?;
        let resp = self
            .http
            .get(url)
            .timeout(LIST_TIMEOUT)
            .send()
            .await
            .map_err(map_reqwest)?;
        let status = resp.status();
        let text = resp.text().await.map_err(map_reqwest)?;
        if !status.is_success() {
            return Err(status_error(status.as_u16(), &text));
        }
        let v: Value = serde_json::from_str(&text)
            .map_err(|e| LlmError::Parse(format!("response is not JSON: {e}")))?;
        Ok(v["models"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|m| {
                let id = m["name"].as_str().or_else(|| m["model"].as_str())?;
                model_fits(id, self.memory).then(|| ListedModel {
                    id: id.into(),
                    name: id.into(),
                    // Older Ollama versions list no capabilities, so their models count as text only.
                    vision: m["capabilities"]
                        .as_array()
                        .is_some_and(|caps| caps.iter().any(|c| c == "vision")),
                    ..Default::default()
                })
            })
            .collect())
    }

    async fn complete(&self, model: &str, req: &LlmRequest) -> Result<LlmResponse, LlmError> {
        let rb = self
            .request(model, req, false)?
            .timeout(self.timeouts.total);
        let _lease = self.lease(model).await;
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
            cached_tokens: 0,
            output_tokens: count(&v, "eval_count"),
            answered_by: None,
        })
    }

    async fn stream(
        &self,
        model: &str,
        req: &LlmRequest,
        tx: Sender<LlmEvent>,
    ) -> Result<LlmResponse, LlmError> {
        let rb = self.request(model, req, true)?;
        let _lease = self.lease(model).await;
        let resp = open_stream(rb, &self.timeouts, status_error).await?;
        let mut chunks = Chunks::new(resp, &self.timeouts);
        let mut lines = LineBuffer::default();
        let mut acc = Accumulator::default();
        'read: while let Some(chunk) = chunks.next().await? {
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

// ---- memory guard ------------------------------------------------------------------------

const GIB: f64 = (1u64 << 30) as f64;
/// Memory a 4-bit model takes per billion parameters, in GiB, plus the 8K context and runtime.
const GIB_PER_BILLION: f64 = 0.6;
const OVERHEAD_GIB: f64 = 1.0;
/// One model may take this share of the Mac's memory: the rest is for macOS, the picker,
/// cua-driver and the user's own apps. Loading more pushes the Mac into heavy swap.
const MODEL_SHARE: f64 = 0.35;
/// Every Mac may load a model of up to this much, so an 8 GB Mac can still run a 4B writer.
const FLOOR_GIB: f64 = 3.5;

/// The parameter count a model tag names, in billions: `qwen3.5:9b` is 9, `kev-0.8b` is 0.8.
/// `None` when the name gives no size (`llama3.1`, `gemma3n:e4b`).
pub fn param_billions(model: &str) -> Option<f64> {
    let m = model.to_lowercase();
    let b = m.as_bytes();
    let mut best: Option<f64> = None;
    for (i, _) in m.match_indices('b') {
        let after = b.get(i + 1).copied();
        if after.is_some_and(|c| c.is_ascii_alphanumeric()) {
            continue;
        }
        let start = m[..i]
            .rfind(|c: char| !(c.is_ascii_digit() || c == '.'))
            .map_or(0, |j| j + 1);
        if start == i
            || start
                .checked_sub(1)
                .is_some_and(|j| b[j].is_ascii_alphabetic())
        {
            continue;
        }
        if let Ok(n) = m[start..i].parse::<f64>() {
            best = Some(best.map_or(n, |x: f64| x.max(n)));
        }
    }
    best
}

/// Estimated memory for one local model against the share Wingsuit allows on this Mac.
pub struct ModelMemory {
    /// Weights plus runtime overhead, in GiB.
    pub estimate_gib: f64,
    /// Per-model share of this Mac's RAM, never below the floor, in GiB.
    pub limit_gib: f64,
}

impl ModelMemory {
    /// Whether the estimate stays within the per-model limit.
    pub fn fits(&self) -> bool {
        self.estimate_gib <= self.limit_gib
    }

    /// Error text that shows both numbers, so the user can pick a model that fits.
    fn message(&self, model: &str, memory: u64) -> String {
        format!(
            "{model} needs about {:.1} GiB. Wingsuit allows {:.1} GiB per model on this {:.0} GB Mac. Choose a smaller model in Settings › Models.",
            self.estimate_gib,
            self.limit_gib,
            memory as f64 / GIB
        )
    }
}

/// Unknown RAM or model size leaves the estimate unavailable.
pub fn model_memory(model: &str, memory: u64) -> Option<ModelMemory> {
    // Zero means the RAM size could not be read.
    if memory == 0 {
        return None;
    }
    Some(ModelMemory {
        estimate_gib: param_billions(model)? * GIB_PER_BILLION + OVERHEAD_GIB,
        limit_gib: (memory as f64 / GIB * MODEL_SHARE).max(FLOOR_GIB),
    })
}

/// Whether `model` fits a Mac with `memory` bytes. An unknown size or unknown memory (0) fits:
/// only a model we know is too big is refused. A 4B model fits every Mac, a 9B one from 24 GB.
pub fn model_fits(model: &str, memory: u64) -> bool {
    model_memory(model, memory).is_none_or(|usage| usage.fits())
}

// ---- request body --------------------------------------------------------------------------

/// Whether `model` names a 9B model: "9b" as its own size, as in `qwen3.5:9b` or
/// `Holo-3.1-9B-GGUF`, never `19b` or `0.9b`.
pub fn is_9b(model: &str) -> bool {
    let m = model.to_lowercase();
    let b = m.as_bytes();
    m.match_indices("9b").any(|(i, _)| {
        let before = i.checked_sub(1).map(|j| b[j]);
        let after = b.get(i + 2).copied();
        !before.is_some_and(|c| c.is_ascii_digit() || c == b'.')
            && !after.is_some_and(|c| c.is_ascii_alphanumeric())
    })
}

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
    // Structured decisions need repeatable targets. Keep the model's own
    // sampling for free-form composition.
    if req.json_schema.is_some() {
        options.insert("temperature".into(), json!(0));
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
    v.get(key).and_then(Value::as_u64).map_or(0, clamp_u32)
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
        let line = line.trim();
        if line.is_empty() {
            return Ok(false);
        }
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
            cached_tokens: 0,
            output_tokens: count(&self.last, "eval_count"),
            answered_by: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keep_alive_numbers_and_durations() {
        assert_eq!(keep_alive_value("5m"), json!("5m"));
        assert_eq!(keep_alive_value("0"), json!(0));
        assert_eq!(keep_alive_value(" 300 "), json!(300));
        assert_eq!(keep_alive_value("-1"), json!(-1));
    }
}
