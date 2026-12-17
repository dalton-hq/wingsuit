//! Role router: picks the client and model for compose, plan and deep-think calls.

use crate::{Effort, LlmClient};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// Cloud is opt-in. Keep all freshly configured roles on the same standard
/// low-effort model, including recovery, unless the user chooses another.
pub const DEFAULT_CLOUD_MODEL: &str = "claude-haiku-5-5";

/// The model a stuck or uncertain task escalates to: the strongest standard
/// reasoner, used only for the turns that need it.
pub const DEFAULT_REASON_MODEL: &str = "claude-opus-5-5";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LlmRole {
    /// Text typed into a field.
    Compose,
    /// Splitting a request into subtasks, and pickers that are unsure.
    Plan,
    /// Recovery with a screenshot ("where do I click").
    Deep,
    /// A task loop turn that needs harder thinking: after a failure, before
    /// asking the person, or when the planner asks for it.
    Reason,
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
    /// Older saved configs have no reason role: they get the default.
    #[serde(default = "default_reason")]
    pub reason: (ModelRef, ModelRef),
}

fn default_reason() -> (ModelRef, ModelRef) {
    (
        ModelRef::anthropic(DEFAULT_REASON_MODEL),
        ModelRef::ollama("qwen3.5:9b"),
    )
}

impl Default for LlmConfig {
    fn default() -> Self {
        Self {
            compose: (
                ModelRef::anthropic(DEFAULT_CLOUD_MODEL),
                ModelRef::ollama("qwen3.5:9b"),
            ),
            plan: (
                ModelRef::anthropic(DEFAULT_CLOUD_MODEL),
                ModelRef::ollama("qwen3.5:9b"),
            ),
            deep: (
                ModelRef::anthropic(DEFAULT_CLOUD_MODEL),
                ModelRef::ollama("hf.co/prithivMLmods/Holo-3.1-9B-GGUF:Q4_K_M"),
            ),
            reason: default_reason(),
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

    fn choices(&self, role: LlmRole) -> &(ModelRef, ModelRef) {
        match role {
            LlmRole::Compose => &self.cfg.compose,
            LlmRole::Plan => &self.cfg.plan,
            LlmRole::Deep => &self.cfg.deep,
            LlmRole::Reason => &self.cfg.reason,
        }
    }

    /// Whether this particular role goes to Anthropic. A user can keep the
    /// planner local even with cloud consent for other roles.
    pub fn uses_cloud_for(&self, role: LlmRole) -> bool {
        self.uses_cloud() && self.choices(role).0.provider == Provider::Anthropic
    }

    /// Haiku is the low-effort option even when selected for recovery or vision.
    /// Local image models have their own format and take no Claude controls.
    pub fn deep_effort(&self) -> Option<Effort> {
        self.uses_cloud_for(LlmRole::Deep)
            .then_some(match self.cfg.deep.0.model.as_str() {
                "claude-haiku-5-5" | "claude-haiku-5-5:no-thinking" => Effort::Low,
                _ => Effort::High,
            })
    }

    /// The local model unless `use_cloud` is true **and** an Anthropic client exists. The local
    /// pair always goes to the Ollama client, whatever its `provider` says, so declining cloud
    /// consent can never reach the cloud client.
    pub fn pick(&self, role: LlmRole) -> (Arc<dyn LlmClient>, String) {
        let (cloud, local) = self.choices(role);
        if self.uses_cloud_for(role)
            && let Some(client) = &self.anthropic
        {
            return (Arc::clone(client), cloud.model.clone());
        }
        (Arc::clone(&self.ollama), local.model.clone())
    }
}
