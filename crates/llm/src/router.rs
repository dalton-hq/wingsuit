//! Role router: picks the client and model for plan, deep-think and reason calls.

use crate::backup::{Routing, WithBackup};
use crate::compat::console_model;
use crate::pool::{Candidate, Catalog};
use crate::{Effort, LlmClient};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;
use wingsuit_trace::Tracer;

/// Cloud is opt-in. Keep all freshly configured roles on the same standard
/// low-effort model, including recovery, unless the user chooses another.
pub const DEFAULT_CLOUD_MODEL: &str = "claude-haiku-5-5";

/// The model a stuck or uncertain task escalates to: the strongest standard
/// reasoner, used only for the turns that need it.
pub const DEFAULT_REASON_MODEL: &str = "claude-opus-5-5";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LlmRole {
    /// The task loop's usual turn: Settings' Fast model.
    Plan,
    /// A turn with a picture of the window: Settings' Sees the screen model.
    Deep,
    /// A task loop turn that needs harder thinking: after a failure, before
    /// asking the person, or when the planner asks for it. Settings' Think model.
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
    /// Only explicit Claude ids can reach the Anthropic client.
    pub fn cloud(id: &str) -> Self {
        Self {
            provider: if id.starts_with("claude-") || console_model(id).is_some() {
                Provider::Anthropic
            } else {
                Provider::Compat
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

/// A local model's name without Ollama's default tag, which its list adds to a bare name.
fn untagged(model: &str) -> &str {
    model.strip_suffix(":latest").unwrap_or(model)
}

pub struct LlmRouter {
    cfg: LlmConfig,
    anthropic: Option<Arc<dyn LlmClient>>,
    /// Each saved account has its own client, independent of the Claude login.
    accounts: HashMap<String, Arc<dyn LlmClient>>,
    ollama: Arc<dyn LlmClient>,
    use_cloud: bool,
    tracer: Option<Tracer>,
    catalog: Catalog,
    /// Shared by every turn using these credentials.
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
            accounts: HashMap::new(),
            ollama,
            use_cloud,
            tracer: None,
            catalog: Catalog::default(),
            rests: crate::backup::Rests::default(),
        }
    }

    pub fn retry_selected_only(mut self, enabled: bool) -> Self {
        self.catalog.selected_only = enabled;
        self
    }

    pub fn with_failover(mut self, tracer: Tracer) -> Self {
        self.tracer = Some(tracer);
        self
    }

    /// Adds the client for an OpenAI-compatible account (`openrouter`, `xai#<uuid>`, …).
    pub fn with_compat(self, account: &str, client: Arc<dyn LlmClient>) -> Self {
        self.with_account(account, client)
    }

    /// Adds the client for any saved key account, including `anthropic-api` Claude API keys.
    pub fn with_account(mut self, account: &str, client: Arc<dyn LlmClient>) -> Self {
        self.accounts.insert(account.to_string(), client);
        self
    }

    /// Whether roles with a cloud model run in the cloud: consent given, local-only off, and a
    /// cloud client present.
    pub fn uses_cloud(&self) -> bool {
        self.use_cloud && (self.anthropic.is_some() || !self.accounts.is_empty())
    }

    /// The cloud client, model id and account for `role`, when its account has a client.
    fn cloud_for(&self, role: LlmRole) -> Option<(Arc<dyn LlmClient>, String, String)> {
        self.client_for(&self.choices(role).0)
    }

    /// The client, the model id it takes and the account for a cloud model, when its account has
    /// a client.
    fn client_for(&self, cloud: &ModelRef) -> Option<(Arc<dyn LlmClient>, String, String)> {
        match cloud.provider {
            // A missing Console account must never fall through to the external login.
            Provider::Anthropic if cloud.model.starts_with("claude-") => self
                .anthropic
                .as_ref()
                .map(|c| (Arc::clone(c), cloud.model.clone(), c.provider().to_string())),
            // Routed by the full account; the provider gets the model without it.
            Provider::Anthropic | Provider::Compat => {
                // Preserve model suffixes such as the Claude speed preset.
                let (account, model) = if cloud.provider == Provider::Anthropic {
                    console_model(&cloud.model)?
                } else {
                    crate::compat::compat_model(&cloud.model)?;
                    cloud.model.split_once(':')?
                };
                self.accounts
                    .get(account)
                    .map(|c| (Arc::clone(c), model.to_string(), account.to_string()))
            }
            Provider::Ollama => None,
        }
    }

    fn choices(&self, role: LlmRole) -> &(ModelRef, ModelRef) {
        match role {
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

    /// The router for the rest of a task whose cloud models all failed on a `role` turn: only the
    /// local models the user chose, of those installed that fit this Mac. It holds no cloud client,
    /// so the task never goes back. `None` when `role` already runs here or no such model can take
    /// the turn: a `pictured` one needs a model that reads images.
    pub async fn on_this_mac(&self, role: LlmRole, pictured: bool) -> Option<Self> {
        if !self.uses_cloud_for(role) {
            return None;
        }
        let installed = self.ollama.models().await.ok()?;
        let first = |roles: [LlmRole; 3], sees: bool| {
            roles
                .into_iter()
                .map(|role| &self.choices(role).1)
                .find(|choice| {
                    let name = untagged(&choice.model);
                    installed
                        .iter()
                        .any(|m| untagged(&m.id) == name && (m.vision || !sees))
                })
                .cloned()
        };
        let writes = first([LlmRole::Plan, LlmRole::Reason, LlmRole::Deep], false)?;
        let sees = first([LlmRole::Deep, LlmRole::Plan, LlmRole::Reason], true);
        if pictured && sees.is_none() {
            return None;
        }
        let mut cfg = self.cfg.clone();
        cfg.deep.1 = sees.unwrap_or_else(|| writes.clone());
        cfg.reason.1 = writes.clone();
        cfg.plan.1 = writes;
        let mut local = Self::new(cfg, None, self.ollama.clone(), false);
        local.tracer.clone_from(&self.tracer);
        Some(local)
    }

    /// Whether a picture may go to the reason role's model (see [`LlmConfig::reason_sees`]).
    pub fn reason_sees(&self) -> bool {
        // Only the cloud catalog supplies the saved vision flag.
        if self.uses_cloud_for(LlmRole::Reason) {
            self.cfg.reason_sees
        } else {
            // Offline, pictures go only to the local model that is also the screen reader.
            self.cfg.reason.1 == self.cfg.deep.1
        }
    }

    /// The backup's client and model for `role`'s cloud turns: set, its account has a client,
    /// and it isn't the role's own model on the same account.
    fn backup_for(&self, role: LlmRole) -> Option<(Arc<dyn LlmClient>, String, String)> {
        let backup = self.cfg.backup.as_ref()?;
        // The full id names the account, so the same model on another account still backs up.
        if backup.model == self.choices(role).0.model {
            return None;
        }
        self.client_for(backup)
    }

    /// Haiku is the low-effort option even when selected for recovery or vision.
    /// Local image models have their own format and take no Claude controls.
    pub fn deep_effort(&self) -> Option<Effort> {
        let id = self.cfg.deep.0.model.as_str();
        // A Claude API account prefix must not hide Haiku from the effort check.
        let model = console_model(id).map_or(id, |(_, model)| model);
        self.uses_cloud_for(LlmRole::Deep).then_some(match model {
            "claude-haiku-5-5" | "claude-haiku-5-5:no-thinking" => Effort::Low,
            _ => Effort::High,
        })
    }

    /// The local model unless `use_cloud` is true **and** the role's cloud provider has a client. The local
    /// pair always goes to the Ollama client, whatever its `provider` says, so declining cloud
    /// consent can never reach the cloud client.
    pub fn pick(&self, role: LlmRole) -> (Arc<dyn LlmClient>, String) {
        self.pick_with_context(role, None, None)
    }

    pub fn retry_now(&self) {
        self.rests.retry_now();
    }

    pub fn pick_for(
        &self,
        role: LlmRole,
        utterance: u64,
        agent: &str,
    ) -> (Arc<dyn LlmClient>, String) {
        self.pick_with_context(role, Some(utterance), Some(agent.to_owned()))
    }

    fn pick_with_context(
        &self,
        role: LlmRole,
        utterance: Option<u64>,
        agent: Option<String>,
    ) -> (Arc<dyn LlmClient>, String) {
        if let Some(tracer) = &self.tracer {
            let cloud = self.uses_cloud_for(role);
            let (main, model, account) = if cloud {
                self.cloud_for(role).expect("cloud client available")
            } else {
                (
                    self.ollama.clone(),
                    self.choices(role).1.model.clone(),
                    self.ollama.provider().to_string(),
                )
            };
            let mut alternatives = Vec::new();
            let mut providers = Vec::new();
            if cloud {
                providers.extend(
                    self.anthropic
                        .iter()
                        .map(|client| (client.provider().to_string(), client.clone())),
                );
                providers.extend(
                    self.accounts
                        .iter()
                        .map(|(id, client)| (id.clone(), client.clone())),
                );
                if let Some((client, id, account)) = self.backup_for(role) {
                    alternatives.push(Candidate::new(client, id, account));
                }
                for other in [LlmRole::Deep, LlmRole::Reason, LlmRole::Plan] {
                    if other != role
                        && let Some((client, id, account)) = self.cloud_for(other)
                    {
                        let mut candidate = Candidate::new(client, id, account);
                        candidate.preferred = false;
                        candidate.text_only = other == LlmRole::Reason && !self.reason_sees();
                        alternatives.push(candidate);
                    }
                }
            }
            let routing = Routing {
                tracer: tracer.clone(),
                catalog: self.catalog.clone(),
                providers,
                utterance,
                agent,
                role: match role {
                    LlmRole::Plan => "fast",
                    LlmRole::Deep => "vision",
                    LlmRole::Reason => "think",
                },
            };
            return (
                Arc::new(WithBackup::routed(
                    main,
                    account,
                    alternatives,
                    routing,
                    self.rests.clone(),
                )),
                model,
            );
        }
        if self.use_cloud
            && let Some((client, model, account)) = self.cloud_for(role)
        {
            return match self.backup_for(role) {
                Some((backup, backup_model, backup_account)) => (
                    Arc::new(
                        crate::backup::WithBackup::new(
                            client,
                            backup,
                            backup_model,
                            crate::backup::OPEN_WITHIN,
                        )
                        .sharing(self.rests.clone())
                        .for_account(account)
                        .for_backup_account(backup_account),
                    ),
                    model,
                ),
                None => (client, model),
            };
        }
        (Arc::clone(&self.ollama), self.choices(role).1.model.clone())
    }
}
