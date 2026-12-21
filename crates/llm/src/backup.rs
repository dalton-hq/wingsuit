//! The backup model. A turn the main model can't start (an error before it wrote anything, or
//! no answer at all within the opening wait) goes to the backup, on the same channel, so the
//! caller sees one answer.

use crate::{LlmClient, LlmError, LlmEvent, LlmRequest, LlmResponse};
use async_trait::async_trait;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc::{self, Sender};
use tokio::time::Instant;

/// How long the main model's server may take to answer the request before the backup takes the
/// turn. Once it has answered, a model that thinks is left to think: the caller's deadlines
/// judge that.
pub const OPEN_WITHIN: Duration = Duration::from_secs(8);

/// How long a model turned away for its rate or its quota (429) rests at first: its turns go
/// straight to the backup meanwhile. Each time it is still turned away the rest doubles, up to
/// `LONGEST_REST`, so a quota for the day costs a call every half hour instead of one a turn.
pub const FIRST_REST: Duration = Duration::from_secs(30);
pub const LONGEST_REST: Duration = Duration::from_secs(30 * 60);

/// The models resting after a 429, by account and model. The router shares one among the
/// clients it hands out, so a rest outlasts the turn that began it.
#[derive(Clone, Default)]
pub struct Rests(Arc<Mutex<HashMap<String, Rest>>>);

struct Rest {
    until: Instant,
    next: Duration,
}

impl Rests {
    fn resting(&self, key: &str) -> bool {
        lock(&self.0)
            .get(key)
            .is_some_and(|rest| Instant::now() < rest.until)
    }

    /// Turned away again: rests the rest it was due, and the next is twice as long.
    fn turned_away(&self, key: String) {
        let mut rests = lock(&self.0);
        let rest = rests.entry(key).or_insert(Rest {
            until: Instant::now(),
            next: FIRST_REST,
        });
        rest.until = Instant::now() + rest.next;
        rest.next = (rest.next * 2).min(LONGEST_REST);
    }

    fn answered(&self, key: &str) {
        lock(&self.0).remove(key);
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// `main`, with `backup` (and its model) for the turns `main` can't start.
pub struct WithBackup {
    main: Arc<dyn LlmClient>,
    backup: Arc<dyn LlmClient>,
    backup_model: String,
    open_within: Duration,
    rests: Rests,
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
        Self {
            account: main.provider().to_string(),
            main,
            backup,
            backup_model,
            open_within,
            rests: Rests::default(),
        }
    }

    /// Keeps the rests in `rests`, shared with the other clients made from it.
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

    /// A quota error on one account must not pause another.
    fn rest_key(&self, model: &str) -> String {
        format!("{}:{model}", self.account)
    }

    /// The backup's answer, naming the model that wrote it (its own backup's, when it had one).
    fn by_backup(&self, res: Result<LlmResponse, LlmError>) -> Result<LlmResponse, LlmError> {
        res.map(|mut answer| {
            answer
                .answered_by
                .get_or_insert_with(|| self.backup_model.clone());
            answer
        })
    }

    /// A 429 rests the main model; an answer ends its rest.
    fn note(&self, key: String, res: &Result<LlmResponse, LlmError>) {
        match res {
            Err(LlmError::Status(429, _)) => self.rests.turned_away(key),
            Ok(_) => self.rests.answered(&key),
            Err(_) => {}
        }
    }
}

/// Whether another model might answer where this one failed. A refusal is the model's answer,
/// and local-only mode must block the backup as well, so neither is retried.
fn worth_a_backup(e: &LlmError) -> bool {
    !matches!(e, LlmError::Refused(_) | LlmError::Blocked(_))
}

#[async_trait]
impl LlmClient for WithBackup {
    async fn complete(&self, model: &str, req: &LlmRequest) -> Result<LlmResponse, LlmError> {
        let key = self.rest_key(model);
        if self.rests.resting(&key) {
            return self.by_backup(self.backup.complete(&self.backup_model, req).await);
        }
        let res = self.main.complete(model, req).await;
        self.note(key, &res);
        match res {
            Err(e) if worth_a_backup(&e) => {
                tracing::warn!(error = %e, backup = %self.backup_model, "main model failed; asking the backup");
                self.by_backup(self.backup.complete(&self.backup_model, req).await)
            }
            res => res,
        }
    }

    async fn stream(
        &self,
        model: &str,
        req: &LlmRequest,
        tx: Sender<LlmEvent>,
    ) -> Result<LlmResponse, LlmError> {
        let key = self.rest_key(model);
        if self.rests.resting(&key) {
            tracing::debug!(backup = %self.backup_model, "main model resting; asking the backup");
            return self.by_backup(self.backup.stream(&self.backup_model, req, tx).await);
        }
        let (itx, mut irx) = mpsc::channel(256);
        let mut call = Box::pin(self.main.stream(model, req, itx));
        let opening = tokio::time::sleep(self.open_within);
        tokio::pin!(opening);
        let mut heard = false;
        let mut wrote = false;
        let mut open = true;
        let res = loop {
            tokio::select! {
                biased;
                got = irx.recv(), if open => match got {
                    Some(ev) => {
                        heard = true;
                        wrote |= matches!(ev, LlmEvent::TextDelta(_));
                        send(&tx, ev).await?;
                    }
                    None => open = false,
                },
                res = &mut call => break res,
                () = &mut opening, if !heard => {
                    tracing::warn!(backup = %self.backup_model, "main model didn't answer; asking the backup");
                    break Err(LlmError::Timeout);
                }
            }
        };
        // A main model given up on stops here, before the backup starts.
        drop(call);
        // What the main model sent before it returned.
        while let Ok(ev) = irx.try_recv() {
            wrote |= matches!(ev, LlmEvent::TextDelta(_));
            send(&tx, ev).await?;
        }
        self.note(key, &res);
        match res {
            Err(e) if !wrote && worth_a_backup(&e) => {
                tracing::warn!(error = %e, backup = %self.backup_model, "main model failed; asking the backup");
                send(&tx, LlmEvent::Working).await?;
                self.by_backup(self.backup.stream(&self.backup_model, req, tx).await)
            }
            res => res,
        }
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
