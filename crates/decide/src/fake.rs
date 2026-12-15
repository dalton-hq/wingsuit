//! A scripted [`Decider`] for hermetic tests.

use crate::wire::{SystemOneRequest, SystemOneResponse};
use crate::{DecideError, Decider};
use async_trait::async_trait;
use std::sync::Mutex;
use std::time::Duration;

type Handler = dyn Fn(&SystemOneRequest) -> Result<SystemOneResponse, DecideError> + Send + Sync;

/// Answers every request with `f`, after an optional delay, and records what it was asked.
pub struct FakeDecider {
    f: Box<Handler>,
    delay: Duration,
    name: String,
    requests: Mutex<Vec<SystemOneRequest>>,
}

impl FakeDecider {
    pub fn new(
        f: impl Fn(&SystemOneRequest) -> Result<SystemOneResponse, DecideError> + Send + Sync + 'static,
    ) -> Self {
        Self {
            f: Box::new(f),
            delay: Duration::ZERO,
            name: "fake".into(),
            requests: Mutex::new(Vec::new()),
        }
    }

    /// Wait this long before answering, like a model would.
    pub fn with_delay(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }

    /// What [`Decider::name`] returns (default `"fake"`).
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    /// Every request asked so far, oldest first, including ones still waiting on the delay.
    pub fn requests(&self) -> Vec<SystemOneRequest> {
        self.requests
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
}

#[async_trait]
impl Decider for FakeDecider {
    async fn ask(&self, req: &SystemOneRequest) -> Result<SystemOneResponse, DecideError> {
        self.requests
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(req.clone());
        if !self.delay.is_zero() {
            tokio::time::sleep(self.delay).await;
        }
        (self.f)(req)
    }

    fn name(&self) -> &str {
        &self.name
    }
}
