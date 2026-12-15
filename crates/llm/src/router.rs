//! Role router: picks the client and model for compose, plan and deep-think calls.

use crate::LlmClient;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LlmRole {
    /// Text typed into a field.
    Compose,
    /// Splitting a request into subtasks, and pickers that are unsure.
    Plan,
    /// Recovery with a screenshot ("where do I click").
    Deep,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    Anthropic,
    Ollama,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelRef {
    pub provider: Provider,
    pub model: String,
}

impl ModelRef {
    fn anthropic(model: &str) -> Self {
        Self {
            provider: Provider::Anthropic,
            model: model.into(),
        }
    }
    fn ollama(model: &str) -> Self {
        Self {
            provider: Provider::Ollama,
            model: model.into(),
        }
    }
}

/// Each role is a `(cloud, local)` pair.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LlmConfig {
    pub compose: (ModelRef, ModelRef),
    pub plan: (ModelRef, ModelRef),
    pub deep: (ModelRef, ModelRef),
}

impl Default for LlmConfig {
    fn default() -> Self {
        Self {
            compose: (
                ModelRef::anthropic("claude-haiku-5-5"),
                ModelRef::ollama("qwen3.5:9b"),
            ),
            plan: (
                ModelRef::anthropic("claude-opus-5-5"),
                ModelRef::ollama("qwen3.5:9b"),
            ),
            deep: (
                ModelRef::anthropic("claude-fable-5-2"),
                ModelRef::ollama("hf.co/prithivMLmods/Holo-3.1-9B-GGUF:Q4_K_M"),
            ),
        }
    }
}

pub struct LlmRouter {
    cfg: LlmConfig,
    anthropic: Option<Arc<dyn LlmClient>>,
    ollama: Arc<dyn LlmClient>,
    use_cloud: bool,
}

impl LlmRouter {
    /// `use_cloud` is the user's cloud consent (and not local-only mode). Without it, or without
    /// an Anthropic client, every role runs locally.
    pub fn new(
        cfg: LlmConfig,
        anthropic: Option<Arc<dyn LlmClient>>,
        ollama: Arc<dyn LlmClient>,
        use_cloud: bool,
    ) -> Self {
        Self {
            cfg,
            anthropic,
            ollama,
            use_cloud,
        }
    }

    /// Whether roles with a cloud model run in the cloud: consent given, local-only off, and an
    /// Anthropic client present.
    pub fn uses_cloud(&self) -> bool {
        self.use_cloud && self.anthropic.is_some()
    }

    /// The local model unless `use_cloud` is true **and** an Anthropic client exists. The local
    /// pair always goes to the Ollama client, whatever its `provider` says, so declining cloud
    /// consent can never reach the cloud client.
    pub fn pick(&self, role: LlmRole) -> (Arc<dyn LlmClient>, String) {
        let (cloud, local) = match role {
            LlmRole::Compose => &self.cfg.compose,
            LlmRole::Plan => &self.cfg.plan,
            LlmRole::Deep => &self.cfg.deep,
        };
        if self.use_cloud
            && cloud.provider == Provider::Anthropic
            && let Some(client) = &self.anthropic
        {
            return (Arc::clone(client), cloud.model.clone());
        }
        (Arc::clone(&self.ollama), local.model.clone())
    }
}
