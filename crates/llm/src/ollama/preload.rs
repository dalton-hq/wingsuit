//! Loads a model ahead of the first request. Nothing is asked and nothing is written.

use super::{Lease, NUM_CTX, OllamaClient, model_fits, status_error};
use crate::http::map_reqwest;
use crate::{LlmError, policy};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;

/// A load takes about 10 s. Past this it is stuck, and the next request reports why.
const PRELOAD_TIMEOUT: Duration = Duration::from_secs(60);
/// The list of loaded models answers at once or not at all.
const LOADED_TIMEOUT: Duration = Duration::from_secs(2);

impl OllamaClient {
    /// Loads `model` when that costs nobody anything, and returns whether it is loaded.
    ///
    /// It is left alone on a small Mac, when it does not fit, while another request runs, and
    /// when Ollama holds any other model, also one that another app loaded. A request for another
    /// model ends the load instead of waiting for it.
    pub(super) async fn preload_idle(&self, model: &str) -> Result<bool, LlmError> {
        policy::check_url(&self.endpoint, true)?;
        if self.small_mac || !model_fits(model, self.memory) || self.holds_other(model).await? {
            return Ok(false);
        }
        let Some(_lease) = self.idle_lease(model) else {
            return Ok(false);
        };
        let body = json!({
            "model": model,
            "messages": [],
            "stream": false,
            "keep_alive": self.keep_alive_for(model),
            // The same context size as every request: another one would load the model again.
            "options": {"num_ctx": NUM_CTX},
        });
        tokio::select! {
            biased;
            () = self.other_wanted() => Ok(false),
            sent = self.post_empty(&body, PRELOAD_TIMEOUT) => sent.map(|()| true),
        }
    }

    /// Whether Ollama has a model other than `model` in memory now.
    async fn holds_other(&self, model: &str) -> Result<bool, LlmError> {
        let url = self
            .endpoint
            .join("ps")
            .map_err(|e| LlmError::Http(e.to_string()))?;
        let resp = self
            .http
            .get(url)
            .timeout(LOADED_TIMEOUT)
            .send()
            .await
            .map_err(map_reqwest)?;
        let status = resp.status();
        let text = resp.text().await.map_err(map_reqwest)?;
        if !status.is_success() {
            return Err(status_error(status.as_u16(), &text));
        }
        let loaded: Value = serde_json::from_str(&text)
            .map_err(|e| LlmError::Parse(format!("the loaded models are not JSON: {e}")))?;
        let models = loaded["models"]
            .as_array()
            .ok_or_else(|| LlmError::Parse("no list of loaded models".into()))?;
        // Ollama lists a model saved without a tag as `:latest`.
        Ok(models.iter().any(|m| {
            m["name"]
                .as_str()
                .is_none_or(|name| name != model && name.strip_suffix(":latest") != Some(model))
        }))
    }

    /// A lease on `model` only while no request runs or waits.
    fn idle_lease(&self, model: &str) -> Option<Lease> {
        let mut s = self.leases.lock();
        if s.switching || s.active > 0 || !s.queue.is_empty() {
            return None;
        }
        s.loaded = Some(model.to_string());
        s.active = 1;
        Some(Lease {
            leases: Arc::clone(&self.leases),
        })
    }

    /// Returns once a request waits for another model and only the preload is in its way.
    async fn other_wanted(&self) {
        loop {
            let changed = self.leases.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            {
                let s = self.leases.lock();
                if s.active == 1 && !s.queue.is_empty() {
                    return;
                }
            }
            changed.await;
        }
    }
}
