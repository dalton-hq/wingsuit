//! The backup model. A turn the main model can't start (an error before it wrote anything, or
//! no answer at all within the opening wait) goes to the backup, on the same channel, so the
//! caller sees one answer.

use crate::{LlmClient, LlmError, LlmEvent, LlmRequest, LlmResponse};
use async_trait::async_trait;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc::{self, Sender};

/// How long the main model's server may take to answer the request before the backup takes the
/// turn. Once it has answered, a model that thinks is left to think: the caller's deadlines
/// judge that.
pub const OPEN_WITHIN: Duration = Duration::from_secs(8);

/// `main`, with `backup` (and its model) for the turns `main` can't start.
pub struct WithBackup {
    main: Arc<dyn LlmClient>,
    backup: Arc<dyn LlmClient>,
    backup_model: String,
    open_within: Duration,
}

impl WithBackup {
    pub fn new(
        main: Arc<dyn LlmClient>,
        backup: Arc<dyn LlmClient>,
        backup_model: String,
        open_within: Duration,
    ) -> Self {
        Self {
            main,
            backup,
            backup_model,
            open_within,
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
        match self.main.complete(model, req).await {
            Err(e) if worth_a_backup(&e) => {
                tracing::warn!(error = %e, backup = %self.backup_model, "main model failed; asking the backup");
                self.backup.complete(&self.backup_model, req).await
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
        match res {
            Err(e) if !wrote && worth_a_backup(&e) => {
                tracing::warn!(error = %e, backup = %self.backup_model, "main model failed; asking the backup");
                send(&tx, LlmEvent::Working).await?;
                self.backup.stream(&self.backup_model, req, tx).await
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
