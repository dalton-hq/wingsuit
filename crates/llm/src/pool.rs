//! Candidate selection and shared provider health for one router.
use crate::{LlmClient, LlmError, LlmRequest, Part, compat::ListedModel};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tokio::time::Instant;

pub const FIRST_REST: Duration = Duration::from_secs(30);
pub const LONGEST_REST: Duration = Duration::from_secs(30 * 60);
const CATALOG_TTL: Duration = Duration::from_secs(300);

pub(crate) type AccountClient = (String, Arc<dyn LlmClient>);

#[derive(Clone)]
pub(crate) struct Candidate {
    pub account: String,
    pub client: Arc<dyn LlmClient>,
    pub model: String,
    pub preferred: bool,
    pub text_only: bool,
    pub capabilities: Option<ListedModel>,
}

impl Candidate {
    pub fn new(client: Arc<dyn LlmClient>, model: String, account: String) -> Self {
        Self {
            account,
            client,
            model,
            preferred: true,
            text_only: false,
            capabilities: None,
        }
    }

    pub fn provider(&self) -> &'static str {
        self.client.provider()
    }

    fn id(&self) -> &str {
        let name = crate::compat::effort_suffix(&self.model).0;
        name.strip_suffix(":fast")
            .or_else(|| name.strip_suffix(":no-thinking"))
            .unwrap_or(name)
    }

    pub fn key(&self) -> String {
        format!("{}:{}", self.account, self.id())
    }

    fn canonical_key(&self) -> String {
        let id = self
            .capabilities
            .as_ref()
            .and_then(|m| m.canonical.as_deref())
            .unwrap_or_else(|| self.id());
        format!("{}:{id}", self.provider())
    }

    pub(crate) fn allowed_backup(&self) -> bool {
        !crate::compat::manual_only(self.id())
            && !self
                .capabilities
                .as_ref()
                .is_some_and(ListedModel::manual_only)
    }

    fn eligible(&self, image: bool, structured: bool) -> bool {
        !(image && self.text_only)
            && self.capabilities.as_ref().is_none_or(|m| {
                !(image && m.text_only || structured && m.structured == Some(false))
            })
    }
}

/// Rest state for one model, account or provider key.
#[derive(Default)]
struct History {
    /// End of the current rest, or `None` when the key may be used.
    until: Option<Instant>,
    /// Whether a manual retry may end the rest early.
    retryable: bool,
    /// Whether the rest must run out, as after a rate limit or a server delay.
    required: bool,
    /// Failures in a row, which grow the backoff.
    failures: u32,
    latency: Option<Duration>,
}

#[derive(Default, Clone)]
pub struct Rests(Arc<Mutex<HashMap<String, History>>>);

impl Rests {
    fn records(&self) -> MutexGuard<'_, HashMap<String, History>> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Update the retry delay for the account or model affected by this result.
    pub(crate) fn note(&self, candidate: &Candidate, elapsed: Duration, error: Option<&LlmError>) {
        let mut records = self.records();
        let Some(error) = error else {
            let record = records.entry(candidate.key()).or_default();
            record.latency = Some(record.latency.map_or(elapsed, |last| (last + elapsed) / 2));
            if !record.required || record.until.is_none_or(|until| until <= Instant::now()) {
                record.until = None;
                record.failures = 0;
            }
            return;
        };
        let (key, retryable, delay) = match error {
            LlmError::RetryAfter(_, delay) => (candidate.key(), true, Some(*delay)),
            LlmError::Status(408 | 429 | 500 | 503 | 529, _) | LlmError::Timeout => {
                (candidate.key(), true, None)
            }
            LlmError::Status(502 | 504, _) | LlmError::Http(_) => {
                (format!("provider/{}", candidate.provider()), true, None)
            }
            LlmError::Status(401 | 403, _) | LlmError::NoCredentials => {
                (candidate.account.clone(), false, Some(CATALOG_TTL))
            }
            LlmError::Status(400 | 404 | 422, _) | LlmError::Parse(_) => {
                (candidate.key(), false, Some(CATALOG_TTL))
            }
            _ => return,
        };
        let record = records.entry(key).or_default();
        let backoff = (FIRST_REST * (1 << record.failures.min(6))).min(LONGEST_REST);
        let wait = delay.unwrap_or(backoff).max(Duration::from_secs(1));
        let now = Instant::now();
        let until = now.checked_add(wait).unwrap_or(now + LONGEST_REST);
        let still_required = record.required && record.until.is_some_and(|previous| previous > now);
        record.until = Some(record.until.map_or(until, |previous| previous.max(until)));
        record.required =
            still_required || delay.is_some() || matches!(error, LlmError::Status(429, _));
        record.retryable = retryable;
        record.failures = record.failures.saturating_add(1);
    }

    pub(crate) fn retry_now(&self) {
        for record in self.records().values_mut() {
            if record.retryable && !record.required {
                record.until = None;
            }
        }
    }

    pub(crate) fn blocked(&self, candidate: &Candidate) -> Option<(Duration, bool)> {
        let now = Instant::now();
        let records = self.records();
        [
            records.get(&format!("provider/{}", candidate.provider())),
            records.get(&candidate.account),
            records.get(&candidate.key()),
        ]
        .into_iter()
        .flatten()
        .filter_map(|record| {
            let until = record.until?;
            (until > now).then(|| (until - now, record.retryable))
        })
        .max_by_key(|(wait, _)| *wait)
    }

    pub(crate) fn choose(
        &self,
        choices: &[Candidate],
        previous: &str,
        tried: &HashSet<String>,
    ) -> Option<Candidate> {
        choices
            .iter()
            .filter(|choice| !tried.contains(&choice.key()) && self.blocked(choice).is_none())
            .min_by_key(|choice| {
                let latency = self.records().get(&choice.key()).and_then(|h| h.latency);
                let info = choice.capabilities.as_ref();
                (
                    choice.provider() == previous,
                    !choice.preferred,
                    latency.unwrap_or(Duration::MAX),
                    !info.is_some_and(|m| m.structured == Some(true)),
                    std::cmp::Reverse(info.map_or(0, |m| m.created)),
                    choice.model.len(),
                    choice.key(),
                )
            })
            .cloned()
    }
}

type CatalogSnapshot = (Instant, Vec<Candidate>);

#[derive(Clone, Default)]
pub(crate) struct Catalog {
    pub(crate) selected_only: bool,
    cache: Arc<tokio::sync::Mutex<Option<CatalogSnapshot>>>,
}

impl Catalog {
    pub async fn candidates(
        &self,
        providers: &[AccountClient],
        primary: &Candidate,
        mut selected: Vec<Candidate>,
        req: &LlmRequest,
    ) -> Vec<Candidate> {
        let mut cache = self.cache.lock().await;
        let cached = cache.get_or_insert_with(|| (Instant::now(), Vec::new()));
        if cached.0 <= Instant::now() {
            let catalogs =
                futures::future::join_all(providers.iter().map(|(account, client)| async move {
                    let result =
                        tokio::time::timeout(Duration::from_secs(2), client.models()).await;
                    (account, client, result)
                }))
                .await;
            let mut refreshed = Vec::new();
            let mut ttl = CATALOG_TTL;
            for (account, client, result) in catalogs {
                if let Ok(Ok(models)) = result {
                    for model in models {
                        refreshed.push(Candidate {
                            account: account.clone(),
                            client: client.clone(),
                            model: model.id.clone(),
                            preferred: false,
                            text_only: false,
                            capabilities: Some(model),
                        });
                    }
                } else {
                    ttl = FIRST_REST;
                    refreshed.extend(
                        cached
                            .1
                            .iter()
                            .filter(|item| &item.account == account)
                            .cloned(),
                    );
                }
            }
            refreshed.sort_by(|a, b| a.account.cmp(&b.account));
            *cached = (Instant::now() + ttl, refreshed);
        }
        let mut primary = primary.clone();
        for choice in std::iter::once(&mut primary).chain(&mut selected) {
            if let Some(found) = cached
                .1
                .iter()
                .find(|item| item.account == choice.account && item.id() == choice.id())
            {
                choice.capabilities = found.capabilities.clone();
            }
        }
        if !self.selected_only {
            selected.extend(cached.1.iter().cloned());
        }
        let image = req
            .messages
            .iter()
            .flat_map(|m| &m.parts)
            .any(|part| matches!(part, Part::ImagePng(_)));
        let mut distinct = HashSet::from([primary.canonical_key()]);
        selected.retain(|choice| {
            let different_backup_account = choice.preferred && choice.account != primary.account;
            (distinct.insert(choice.canonical_key()) || different_backup_account)
                && choice.eligible(image, req.json_schema.is_some())
        });
        selected
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::FakeLlm;

    /// Gemma 4 stays allowed, while Gemini 4 is caught by its canonical id or display name.
    #[test]
    fn retry_rules_cover_provider_aliases_and_distinguish_gemma() {
        let client = Arc::new(FakeLlm::new(vec![]));
        let mut model = Candidate::new(client, "gemma-4-26b-it".into(), "gemini".into());
        assert!(model.allowed_backup());
        model.model = "gemini-40".into();
        assert!(model.allowed_backup());
        model.model = "openai/gpt-6-astra".into();
        assert!(!model.allowed_backup());
        model.model = "alias".into();
        model.capabilities = Some(ListedModel {
            canonical: Some("google/gemini-4-carbon".into()),
            ..Default::default()
        });
        assert!(!model.allowed_backup());
        model.capabilities = Some(ListedModel {
            name: "Gemini 4 Neon".into(),
            ..Default::default()
        });
        assert!(!model.allowed_backup());
    }
}
