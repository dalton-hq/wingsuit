//! Role router: picks the client and model for compose, plan and deep-think calls.

use crate::{Effort, LlmClient};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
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
    /// An OpenAI-compatible provider, named by the model id's prefix (`openrouter:…`).
    Compat,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelRef {
    pub provider: Provider,
    pub model: String,
}

impl ModelRef {
    /// A cloud slot's model: another provider's when the id has its prefix, else Claude's.
    pub fn cloud(id: &str) -> Self {
        Self {
            provider: if crate::compat::compat_model(id).is_some() {
                Provider::Compat
            } else {
                Provider::Anthropic
            },
            model: id.into(),
        }
    }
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
    /// Whether the reason role's cloud model sees images. One that reads only text never gets a
    /// picture: that turn goes to the deep (seeing) role. Claude's all see.
    #[serde(default = "sees")]
    pub reason_sees: bool,
    /// The cloud model a turn goes to when the role's own cloud model fails before it writes, or
    /// doesn't answer (see [`crate::backup`]). It should see, since it stands in for every role.
    #[serde(default)]
    pub backup: Option<ModelRef>,
}

fn sees() -> bool {
    true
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
            reason_sees: true,
            backup: None,
        }
    }
}

pub struct LlmRouter {
    cfg: LlmConfig,
    anthropic: Option<Arc<dyn LlmClient>>,
    /// OpenAI-compatible clients by provider name, one for each provider with a key.
    compat: HashMap<&'static str, Arc<dyn LlmClient>>,
    ollama: Arc<dyn LlmClient>,
    use_cloud: bool,
    /// The cloud models resting after a 429, shared by every turn's backup.
    rests: crate::backup::Rests,
}

impl LlmRouter {
    /// `use_cloud` is the user's cloud consent (and not local-only mode). Without it, or without
    /// a client for its provider, a role runs locally.
    pub fn new(
        cfg: LlmConfig,
        anthropic: Option<Arc<dyn LlmClient>>,
        ollama: Arc<dyn LlmClient>,
        use_cloud: bool,
    ) -> Self {
        Self {
            cfg,
            anthropic,
            compat: HashMap::new(),
            ollama,
            use_cloud,
            rests: crate::backup::Rests::default(),
        }
    }

    /// Adds the client for the OpenAI-compatible provider `name` (`openrouter`, `xai`, …).
    pub fn with_compat(mut self, name: &'static str, client: Arc<dyn LlmClient>) -> Self {
        self.compat.insert(name, client);
        self
    }

    /// Whether roles with a cloud model run in the cloud: consent given, local-only off, and a
    /// cloud client present.
    pub fn uses_cloud(&self) -> bool {
        self.use_cloud && (self.anthropic.is_some() || !self.compat.is_empty())
    }

    /// The cloud client and model id for `role`, when its provider has a client.
    fn cloud_for(&self, role: LlmRole) -> Option<(Arc<dyn LlmClient>, String)> {
        self.client_for(&self.choices(role).0)
    }

    /// The client and the model id it takes for a cloud model, when its provider has a client.
    fn client_for(&self, cloud: &ModelRef) -> Option<(Arc<dyn LlmClient>, String)> {
        match cloud.provider {
            Provider::Anthropic => self
                .anthropic
                .as_ref()
                .map(|c| (Arc::clone(c), cloud.model.clone())),
            Provider::Compat => {
                let (p, model) = crate::compat::compat_model(&cloud.model)?;
                self.compat
                    .get(p.name)
                    .map(|c| (Arc::clone(c), model.to_string()))
            }
            Provider::Ollama => None,
        }
    }

    fn choices(&self, role: LlmRole) -> &(ModelRef, ModelRef) {
        match role {
            LlmRole::Compose => &self.cfg.compose,
            LlmRole::Plan => &self.cfg.plan,
            LlmRole::Deep => &self.cfg.deep,
            LlmRole::Reason => &self.cfg.reason,
        }
    }

    /// Whether this particular role goes to the cloud. A user can keep the
    /// planner local even with cloud consent for other roles.
    pub fn uses_cloud_for(&self, role: LlmRole) -> bool {
        self.use_cloud && self.cloud_for(role).is_some()
    }

    /// Whether a picture may go to the reason role's model (see [`LlmConfig::reason_sees`]).
    pub fn reason_sees(&self) -> bool {
        self.cfg.reason_sees
    }

    /// The backup's client and model for `role`'s cloud turns: set, its provider has a client,
    /// and it isn't the role's own model.
    fn backup_for(&self, role: LlmRole) -> Option<(Arc<dyn LlmClient>, String)> {
        let backup = self.cfg.backup.as_ref()?;
        if backup.model == self.choices(role).0.model {
            return None;
        }
        self.client_for(backup)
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

    /// The local model unless `use_cloud` is true **and** the role's cloud provider has a client. The local
    /// pair always goes to the Ollama client, whatever its `provider` says, so declining cloud
    /// consent can never reach the cloud client.
    pub fn pick(&self, role: LlmRole) -> (Arc<dyn LlmClient>, String) {
        if self.use_cloud
            && let Some((client, model)) = self.cloud_for(role)
        {
            return match self.backup_for(role) {
                Some((backup, backup_model)) => (
                    Arc::new(
                        crate::backup::WithBackup::new(
                            client,
                            backup,
                            backup_model,
                            crate::backup::OPEN_WITHIN,
                        )
                        .sharing(self.rests.clone()),
                    ),
                    model,
                ),
                None => (client, model),
            };
        }
        (Arc::clone(&self.ollama), self.choices(role).1.model.clone())
    }
}
