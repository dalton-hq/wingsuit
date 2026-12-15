//! Spans, sinks and the [`Tracer`] handle.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::{Arc, Mutex};
use wingsuit_proto::clock::now_ns;

/// One timed event. Instant events have `start_ns == end_ns`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Span {
    pub run: String,
    pub name: String,
    pub start_ns: u64,
    pub end_ns: u64,
    pub utterance: Option<u64>,
    pub agent: Option<String>,
    pub attrs: Value,
}

/// Destination for finished spans.
pub trait SpanSink: Send + Sync {
    fn record(&self, span: Span);
    /// Block until everything recorded so far has been written, or counted as
    /// dropped by sinks that report write failures (see `SqliteSink::dropped`).
    fn flush(&self) {}
}

/// Keeps spans in memory (tests, live dashboards).
#[derive(Default)]
pub struct MemorySink {
    spans: Mutex<Vec<Span>>,
}

impl MemorySink {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn spans(&self) -> Vec<Span> {
        self.spans.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

impl SpanSink for MemorySink {
    fn record(&self, span: Span) {
        self.spans
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(span);
    }
}

struct NoopSink;

impl SpanSink for NoopSink {
    fn record(&self, _span: Span) {}
}

struct Inner {
    run: String,
    sink: Arc<dyn SpanSink>,
}

/// Cheap, cloneable handle that stamps spans with the run id and the shared clock.
#[derive(Clone)]
pub struct Tracer {
    inner: Arc<Inner>,
}

impl Tracer {
    pub fn new(run: impl Into<String>, sink: Arc<dyn SpanSink>) -> Self {
        Self {
            inner: Arc::new(Inner {
                run: run.into(),
                sink,
            }),
        }
    }

    /// A tracer that drops everything.
    pub fn noop() -> Self {
        Self::new("noop", Arc::new(NoopSink))
    }

    pub fn run_id(&self) -> &str {
        &self.inner.run
    }

    /// Record an instant span at `now_ns()`.
    pub fn mark(&self, name: &str, utterance: Option<u64>, agent: Option<&str>, attrs: Value) {
        self.mark_at(name, now_ns(), utterance, agent, attrs);
    }

    /// Record an instant span at an explicit time (same clock).
    pub fn mark_at(
        &self,
        name: &str,
        t_ns: u64,
        utterance: Option<u64>,
        agent: Option<&str>,
        attrs: Value,
    ) {
        self.record(Span {
            run: self.inner.run.clone(),
            name: name.to_string(),
            start_ns: t_ns,
            end_ns: t_ns,
            utterance,
            agent: agent.map(str::to_string),
            attrs,
        });
    }

    /// Start a duration span; it is recorded on `end()` or on drop.
    pub fn start(&self, name: &str) -> SpanGuard {
        SpanGuard {
            tracer: self.clone(),
            name: name.to_string(),
            start_ns: now_ns(),
            utterance: None,
            agent: None,
            attrs: serde_json::Map::new(),
            done: false,
        }
    }

    /// Flush the underlying sink.
    pub fn flush(&self) {
        self.inner.sink.flush();
    }

    fn record(&self, span: Span) {
        self.inner.sink.record(span);
    }
}

/// A running duration span.
pub struct SpanGuard {
    tracer: Tracer,
    name: String,
    start_ns: u64,
    utterance: Option<u64>,
    agent: Option<String>,
    attrs: serde_json::Map<String, Value>,
    done: bool,
}

impl SpanGuard {
    pub fn utterance(mut self, utterance: u64) -> Self {
        self.utterance = Some(utterance);
        self
    }

    pub fn agent(mut self, agent: &str) -> Self {
        self.agent = Some(agent.to_string());
        self
    }

    pub fn attr(mut self, key: &str, value: Value) -> Self {
        self.attrs.insert(key.to_string(), value);
        self
    }

    /// Finish the span now.
    pub fn end(mut self) {
        self.finish();
    }

    fn finish(&mut self) {
        if self.done {
            return;
        }
        self.done = true;
        let attrs = if self.attrs.is_empty() {
            Value::Null
        } else {
            Value::Object(std::mem::take(&mut self.attrs))
        };
        self.tracer.record(Span {
            run: self.tracer.inner.run.clone(),
            name: std::mem::take(&mut self.name),
            start_ns: self.start_ns,
            end_ns: now_ns().max(self.start_ns),
            utterance: self.utterance,
            agent: self.agent.take(),
            attrs,
        });
    }
}

impl Drop for SpanGuard {
    fn drop(&mut self) {
        self.finish();
    }
}
