//! A scripted `LlmClient` for hermetic tests of everything that calls an LLM.

use crate::types::refusal_to_error;
use crate::{LlmClient, LlmError, LlmEvent, LlmRequest, LlmResponse};
use async_trait::async_trait;
use std::collections::VecDeque;
use std::sync::Mutex;
use tokio::sync::mpsc::Sender;

/// Returns the scripted responses in order, one per call (`complete` or `stream`), and records
/// every `(model, request)`. It behaves like the real clients: `stream` sends the text in 4-char
/// deltas first, and a `Refusal` stop becomes `Err(LlmError::Refused)`.
pub struct FakeLlm {
    responses: Mutex<VecDeque<Result<LlmResponse, LlmError>>>,
    requests: Mutex<Vec<(String, LlmRequest)>>,
    preloads: Mutex<Vec<String>>,
}

const DELTA_CHARS: usize = 4;

impl FakeLlm {
    pub fn new(responses: Vec<Result<LlmResponse, LlmError>>) -> Self {
        Self {
            responses: Mutex::new(responses.into()),
            requests: Mutex::new(Vec::new()),
            preloads: Mutex::new(Vec::new()),
        }
    }

    pub fn requests(&self) -> Vec<(String, LlmRequest)> {
        self.requests.lock().unwrap().clone()
    }

    /// The models asked to load early, in order.
    pub fn preloads(&self) -> Vec<String> {
        self.preloads.lock().unwrap().clone()
    }

    fn next(&self, model: &str, req: &LlmRequest) -> Result<LlmResponse, LlmError> {
        self.requests
            .lock()
            .unwrap()
            .push((model.to_string(), req.clone()));
        self.responses
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| Err(LlmError::Http("FakeLlm: no scripted response left".into())))
    }
}

#[async_trait]
impl LlmClient for FakeLlm {
    async fn preload(&self, model: &str) -> Result<bool, LlmError> {
        self.preloads.lock().unwrap().push(model.to_string());
        Ok(true)
    }

    async fn complete(&self, model: &str, req: &LlmRequest) -> Result<LlmResponse, LlmError> {
        refusal_to_error(self.next(model, req)?)
    }

    async fn stream(
        &self,
        model: &str,
        req: &LlmRequest,
        tx: Sender<LlmEvent>,
    ) -> Result<LlmResponse, LlmError> {
        let res = self.next(model, req)?;
        let chars: Vec<char> = res.text.chars().collect();
        for piece in chars.chunks(DELTA_CHARS) {
            tx.send(LlmEvent::TextDelta(piece.iter().collect()))
                .await
                .map_err(|_| LlmError::Http("stream consumer dropped".into()))?;
        }
        refusal_to_error(res)
    }

    fn provider(&self) -> &'static str {
        "fake"
    }
}
