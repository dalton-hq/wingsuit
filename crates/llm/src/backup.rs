//! Ordered failover before an answer reaches the caller.
use crate::pool::{AccountClient, Candidate, Catalog};
pub use crate::pool::{FIRST_REST, LONGEST_REST, Rests};
use crate::{LlmClient, LlmError, LlmEvent, LlmRequest, LlmResponse};
use async_trait::async_trait;
use serde_json::json;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::sync::mpsc::{self, Sender};
use tokio::time::Instant;
use wingsuit_trace::{Tracer, names};

pub const OPEN_WITHIN: Duration = Duration::from_secs(5);
const MAX_MODELS: usize = 5;
const SEARCH_TIME: Duration = Duration::from_secs(20);
static NEXT_REQUEST: AtomicU64 = AtomicU64::new(1);

#[derive(Clone)]
pub(crate) struct Routing {
    pub tracer: Tracer,
    pub catalog: Catalog,
    pub providers: Vec<AccountClient>,
    pub role: &'static str,
    pub utterance: Option<u64>,
    pub agent: Option<String>,
}

pub struct WithBackup {
    main: Arc<dyn LlmClient>,
    alternatives: Vec<Candidate>,
    open_within: Duration,
    rests: Rests,
    routing: Option<Routing>,
    /// The main model's account, the first half of its rest key: its provider unless told.
    account: String,
}

impl WithBackup {
    /// Use the provider as the default rate limit group for callers without named accounts.
    pub fn new(
        main: Arc<dyn LlmClient>,
        backup: Arc<dyn LlmClient>,
        backup_model: String,
        open_within: Duration,
    ) -> Self {
        let backup_account = backup.provider().to_string();
        Self {
            account: main.provider().to_string(),
            main,
            alternatives: vec![Candidate::new(backup, backup_model, backup_account)],
            open_within,
            rests: Rests::default(),
            routing: None,
        }
    }

    #[must_use]
    pub fn sharing(mut self, rests: Rests) -> Self {
        self.rests = rests;
        self
    }

    /// Rests the main model on `account` (`openrouter#<uuid>`) apart from the same model elsewhere.
    #[must_use]
    pub fn for_account(mut self, account: String) -> Self {
        self.account = account;
        self
    }

    pub(crate) fn for_backup_account(mut self, account: String) -> Self {
        if let Some(backup) = self.alternatives.first_mut() {
            backup.account = account;
        }
        self
    }

    pub(crate) fn routed(
        main: Arc<dyn LlmClient>,
        account: String,
        alternatives: Vec<Candidate>,
        routing: Routing,
        rests: Rests,
    ) -> Self {
        Self {
            main,
            account,
            alternatives,
            open_within: OPEN_WITHIN,
            rests,
            routing: Some(routing),
        }
    }

    /// Record the account and retry decision without including request content.
    fn attempt(
        &self,
        choice: &Candidate,
        request_id: u64,
        number: usize,
        reason: &str,
        stream: bool,
    ) -> Option<wingsuit_trace::SpanGuard> {
        let route = self.routing.as_ref()?;
        let started = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        let mut span = route
            .tracer
            .start(names::LLM_ATTEMPT)
            .attr("request_id", json!(request_id))
            .attr("started_unix_ms", json!(started.as_millis()))
            .attr("attempt", json!(number))
            .attr("role", json!(route.role))
            .attr("provider", json!(choice.provider()))
            .attr("account", json!(choice.account))
            .attr("model", json!(choice.model))
            .attr("reason", json!(reason))
            .attr("stream", json!(stream))
            .attr("outcome", json!("cancelled"));
        // Only a randomly selected retry has a group weight.
        if reason != "preferred" {
            span = span.attr("retry_weight", json!(choice.retry_weight()));
        }
        if let Some(id) = route.utterance {
            span = span.utterance(id);
        }
        if let Some(agent) = &route.agent {
            span = span.agent(agent);
        }
        Some(span)
    }

    /// Keep streaming and single-response requests on the same retry policy.
    async fn run(
        &self,
        model: &str,
        req: &LlmRequest,
        tx: Option<Sender<LlmEvent>>,
    ) -> Result<LlmResponse, LlmError> {
        let primary = Candidate::new(self.main.clone(), model.to_owned(), self.account.clone());
        let request_id = NEXT_REQUEST.fetch_add(1, Ordering::Relaxed);
        let mut tried = HashSet::new();
        let mut previous = primary.provider();
        let mut choices: Option<Vec<Candidate>> = None;
        let mut reason = "preferred";
        let mut last = None;
        let deadline = Instant::now() + SEARCH_TIME;
        let mut count = 0;
        let local = self
            .routing
            .as_ref()
            .is_some_and(|r| r.providers.is_empty());
        loop {
            let pick = if count == 0 && (local || self.rests.blocked(&primary).is_none()) {
                Some(primary.clone())
            } else {
                if choices.is_none() {
                    let mut options = match &self.routing {
                        Some(r) => {
                            r.catalog
                                .candidates(&r.providers, &primary, self.alternatives.clone(), req)
                                .await
                        }
                        None => self.alternatives.clone(),
                    };
                    // Some models are never retry targets, even as a fixed backup.
                    options.retain(Candidate::allowed_backup);
                    choices = Some(options);
                }
                if count == 0 {
                    reason = "cooldown";
                }
                self.rests
                    .choose(choices.as_deref().unwrap_or_default(), previous, &tried)
            };
            let Some(choice) = pick else { break };
            let remaining = deadline.saturating_duration_since(Instant::now());
            if count == MAX_MODELS || remaining.is_zero() {
                break;
            }
            if let Some(sender) = &tx {
                if sender.is_closed() {
                    return Err(LlmError::Http("stream consumer dropped".into()));
                }
                if count > 0 {
                    send(sender, LlmEvent::Working).await?;
                }
            }
            count += 1;
            previous = choice.provider();
            tried.insert(choice.key());
            let span = self.attempt(&choice, request_id, count, reason, tx.is_some());
            let start = Instant::now();
            let mut wrote = false;
            let result = match &tx {
                Some(sender) if local => {
                    choice
                        .client
                        .stream(&choice.model, req, sender.clone())
                        .await
                }
                Some(sender) => {
                    stream_once(
                        &choice,
                        req,
                        sender,
                        self.open_within.min(remaining),
                        &mut wrote,
                    )
                    .await
                }
                None if local || self.routing.is_none() => {
                    choice.client.complete(&choice.model, req).await
                }
                None => tokio::time::timeout(
                    remaining.min(self.open_within),
                    choice.client.complete(&choice.model, req),
                )
                .await
                .unwrap_or(Err(LlmError::Timeout)),
            };
            let elapsed = start.elapsed();
            if tx.as_ref().is_some_and(Sender::is_closed) && result.is_err() {
                return result;
            }
            let (outcome, status) = outcome(result.as_ref().err());
            if let Some(mut span) = span {
                if let Err(LlmError::RetryAfter(_, wait)) = &result {
                    span = span.attr(
                        "retry_after_ms",
                        json!(u64::try_from(wait.as_millis()).unwrap_or(u64::MAX)),
                    );
                }
                span.attr("outcome", json!(outcome))
                    .attr("status", json!(status))
                    .attr("ms", json!(elapsed.as_millis()))
                    .end();
            }
            tracing::info!(
                request_id, attempt = count, provider = choice.provider(),
                model = %choice.model, ms = ?elapsed.as_millis(), outcome, ?status, "model attempt"
            );
            if local {
                return result;
            }
            self.rests.note(&choice, result.as_ref().err());
            match result {
                Ok(mut answer) => {
                    if choice.key() != primary.key() {
                        answer.answered_by.get_or_insert(choice.model);
                    }
                    return Ok(answer);
                }
                Err(error) if !wrote && worth_a_backup(&error) => {
                    reason = outcome;
                    last = Some(error);
                }
                Err(error) => return Err(error),
            }
        }
        if self.routing.is_some() {
            let next = std::iter::once(&primary)
                .chain(choices.iter().flatten())
                .filter_map(|c| self.rests.blocked(c))
                .filter_map(|(delay, retryable)| retryable.then_some(delay))
                .min();
            if let Some(delay) = next {
                return Err(LlmError::Unavailable(delay));
            }
        }
        Err(last.unwrap_or(LlmError::NoCredentials))
    }
}

fn outcome(error: Option<&LlmError>) -> (&'static str, Option<u16>) {
    match error {
        None => ("success", None),
        Some(LlmError::Status(code, _) | LlmError::RetryAfter(code, _)) => {
            let kind = match code {
                503 | 529 => "overloaded",
                429 => "rate_limited",
                401 | 403 => "access_denied",
                404 => "missing_model",
                400 | 422 => "invalid_request",
                _ => "http_error",
            };
            (kind, Some(*code))
        }
        Some(LlmError::Refused(_)) => ("refused", None),
        Some(LlmError::Blocked(_)) => ("blocked", None),
        Some(LlmError::Timeout) => ("timeout", None),
        Some(LlmError::Parse(_)) => ("parse_error", None),
        Some(LlmError::NoCredentials) => ("no_credentials", None),
        Some(LlmError::Http(_)) => ("transport_error", None),
        Some(LlmError::Unavailable(_)) => ("unavailable", None),
        Some(LlmError::NotEnoughMemory(_)) => ("memory", None),
    }
}

fn worth_a_backup(error: &LlmError) -> bool {
    !matches!(
        error,
        LlmError::Refused(_) | LlmError::Blocked(_) | LlmError::NotEnoughMemory(_)
    )
}

async fn stream_once(
    choice: &Candidate,
    req: &LlmRequest,
    tx: &Sender<LlmEvent>,
    wait: Duration,
    wrote: &mut bool,
) -> Result<LlmResponse, LlmError> {
    let (itx, mut irx) = mpsc::channel(256);
    let mut call = Box::pin(choice.client.stream(&choice.model, req, itx));
    let opening = tokio::time::sleep(wait);
    tokio::pin!(opening);
    let mut heard = false;
    let mut open = true;
    let res = loop {
        tokio::select! {
            biased;
            () = tx.closed() => return Err(LlmError::Http("stream consumer dropped".into())),
            got = irx.recv(), if open => match got {
                Some(ev) => {
                    heard = true;
                    *wrote |= matches!(ev, LlmEvent::TextDelta(_));
                    send(tx, ev).await?;
                }
                None => open = false,
            },
            res = &mut call => break res,
            () = &mut opening, if !heard => break Err(LlmError::Timeout),
        }
    };
    // A main model given up on stops here, before the backup starts.
    drop(call);
    // What the main model sent before it returned.
    while let Ok(ev) = irx.try_recv() {
        *wrote |= matches!(ev, LlmEvent::TextDelta(_));
        send(tx, ev).await?;
    }
    res
}

#[async_trait]
impl LlmClient for WithBackup {
    async fn complete(&self, model: &str, req: &LlmRequest) -> Result<LlmResponse, LlmError> {
        self.run(model, req, None).await
    }
    async fn stream(
        &self,
        model: &str,
        req: &LlmRequest,
        tx: Sender<LlmEvent>,
    ) -> Result<LlmResponse, LlmError> {
        self.run(model, req, Some(tx)).await
    }
    fn provider(&self) -> &'static str {
        self.main.provider()
    }
}

async fn send(tx: &Sender<LlmEvent>, ev: LlmEvent) -> Result<(), LlmError> {
    tx.send(ev)
        .await
        .map_err(|_| LlmError::Http("stream consumer dropped".into()))
}
