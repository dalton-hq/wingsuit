//! Candidate selection and shared provider health for one router.
use crate::{LlmClient, LlmError, LlmRequest, Part, compat::ListedModel};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{BuildHasher, RandomState};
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

    /// Id, canonical id and display name in one lowercase, hyphenated form for name rules.
    fn names(&self) -> impl Iterator<Item = String> {
        let info = self.capabilities.as_ref();
        [
            Some(self.id()),
            info.and_then(|m| m.canonical.as_deref()),
            info.map(|m| m.name.as_str()),
        ]
        .into_iter()
        .flatten()
        .map(|name| name.to_ascii_lowercase().replace([' ', '_'], "-"))
    }

    /// Exclude Gemini 4 from retries without excluding versions like Gemini 40.
    pub(crate) fn allowed_backup(&self) -> bool {
        !self.names().any(|name| {
            name.replace('-', "")
                .split_once("gemini4")
                .is_some_and(|(_, tail)| !tail.starts_with(|c: char| c.is_ascii_digit()))
        })
    }

    /// Use name-based price groups without requiring live pricing data.
    pub(crate) fn retry_weight(&self) -> u64 {
        let mut weight = 1;
        // Any of the model's names can place it in a cheaper tier.
        for name in self.names() {
            // The cheapest tier wins at once.
            if name.ends_with(":free")
                || name.contains("gemma-4-")
                || name.contains("flash-lite")
                || name.contains("-nano")
                || name.ends_with("gpt-6-luna")
            {
                return 8;
            }
            // Keep looking, since another name may still match the cheapest tier.
            if ["-flash", "-mini", "claude-haiku-"]
                .into_iter()
                .any(|part| name.contains(part))
            {
                weight = 3;
            }
        }
        weight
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
    pub(crate) fn note(&self, candidate: &Candidate, error: Option<&LlmError>) {
        let mut records = self.records();
        let Some(error) = error else {
            let record = records.entry(candidate.key()).or_default();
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

    /// Choose an eligible retry group before ranking its models.
    pub(crate) fn choose(
        &self,
        choices: &[Candidate],
        previous: &str,
        tried: &HashSet<String>,
    ) -> Option<Candidate> {
        // Draw a group first so a large catalog cannot drown out a few cheap models.
        let mut groups = BTreeMap::<u64, Vec<&Candidate>>::new();
        for choice in choices {
            // Skip models already tried in this request and models still resting.
            if !tried.contains(&choice.key()) && self.blocked(choice).is_none() {
                groups
                    .entry(choice.retry_weight())
                    .or_default()
                    .push(choice);
            }
        }
        // Use one random seed for the group draw and tie breaks.
        let random = RandomState::new();
        draw_group(groups, random.hash_one(()))?
            .into_iter()
            .min_by_key(|choice| {
                let info = choice.capabilities.as_ref();
                (
                    choice.provider() == previous,
                    !choice.preferred,
                    !info.is_some_and(|m| m.structured == Some(true)),
                    // Random last key spreads retries across equal models.
                    random.hash_one(choice.key()),
                )
            })
            .cloned()
    }
}

/// Choose among available groups in proportion to their weights.
fn draw_group(groups: BTreeMap<u64, Vec<&Candidate>>, draw: u64) -> Option<Vec<&Candidate>> {
    let mut ticket = draw.checked_rem(groups.keys().sum())?;
    // Walk the groups until the ticket lands inside one weight range.
    for (weight, group) in groups {
        // The remaining ticket is relative to the start of this group.
        if ticket < weight {
            return Some(group);
        }
        ticket -= weight;
    }
    None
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

    /// A group of 100 regular models still gets only one of twelve tickets.
    #[test]
    fn a_large_catalog_does_not_change_the_odds_for_flash_lite() {
        let client = Arc::new(FakeLlm::new(vec![]));
        let model = |id: &str| Candidate::new(client.clone(), id.into(), "gemini".into());
        let lite = model("gemini-3.1-flash-lite");
        let flash = model("google/gemini-3.8-flash@low");
        let other = model("unknown");
        let groups = BTreeMap::from([
            (lite.retry_weight(), vec![&lite]),
            (flash.retry_weight(), vec![&flash]),
            (other.retry_weight(), vec![&other; 100]),
        ]);
        let mut counts = HashMap::new();
        // 12 is the total weight 8 + 3 + 1, so each ticket is drawn once.
        for ticket in 0..12 {
            let group = draw_group(groups.clone(), ticket).unwrap();
            *counts.entry(group[0].id()).or_insert(0) += 1;
        }
        assert_eq!(counts[lite.id()], 8);
        assert_eq!(counts[flash.id()], 3);
        assert_eq!(counts[other.id()], 1);
        assert!(draw_group(BTreeMap::new(), 0).is_none());
    }

    /// Gemma 4 stays allowed, while Gemini 4 is caught by its canonical id or display name.
    #[test]
    fn retry_rules_cover_provider_aliases_and_distinguish_gemma() {
        let client = Arc::new(FakeLlm::new(vec![]));
        let mut model = Candidate::new(client, "gemma-4-26b-it".into(), "gemini".into());
        assert!(model.allowed_backup());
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
