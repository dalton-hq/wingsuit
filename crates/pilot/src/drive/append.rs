//! A handoff is a typed result, never a command supplied by another agent.
//! Only the original utterance can authorize the requested change and Save.
use super::{
    ActionLog, AgentCtx, Aim, Deadline, DriveEnd, DriveHost, Goal, StepOutcome, WindowInfo, copy,
    edit,
};
use crate::{
    files::invoice::local_path,
    lease::LeaseTable,
    risk::RiskCategory,
    sources::{self, Source},
};
use std::{sync::Arc, time::Duration};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum WriteMode {
    Replace,
}

/// Keep the original lease and watch receiver through planning and both
/// commits. A pause/resume pair can be coalesced into one notification.
pub(crate) struct Binding {
    source: Source,
    window: WindowInfo,
    owner: String,
    generation: u64,
    gate: watch::Receiver<bool>,
    cancel: CancellationToken,
    url: Option<String>,
}

impl Binding {
    pub(crate) async fn pin(
        ctx: &AgentCtx,
        source: &Source,
        win: &WindowInfo,
        mode: WriteMode,
    ) -> Option<Self> {
        let gate = ctx.gate.watch();
        let generation = ctx.leases.lock().ok()?.generation(win.win)?;
        if *gate.borrow() || ctx.cancel.is_cancelled() || !edit::leased(ctx, win.win) {
            return None;
        }
        let url = ctx.driver.document_url(win).await;
        // Whole-file replacement requires a saved, local document. For
        // append, drivers without AXDocument still have to prove the same
        // window and exact body. A change in URL availability is a change.
        match url.as_deref() {
            Some(raw) => {
                if raw.ends_with('/') || local_path(raw)?.file_name()?.to_str()? != win.title {
                    return None;
                }
            }
            None if mode == WriteMode::Replace => return None,
            None => {}
        }
        let binding = Self {
            source: source.clone(),
            window: win.clone(),
            owner: ctx.name.clone(),
            generation,
            gate,
            cancel: ctx.cancel.clone(),
            url,
        };
        let leases = ctx.leases.lock().ok()?;
        binding.intact(&leases).then_some(binding)
    }

    fn intact(&self, leases: &LeaseTable) -> bool {
        let win = self.window.win;
        let paused = self.gate.borrow();
        !self.cancel.is_cancelled()
            && !*paused
            && !paused.has_changed()
            && leases.generation(win) == Some(self.generation)
            && leases.holder(win).as_ref() == Some(&self.owner)
    }

    fn same(&self, ctx: &AgentCtx, windows: &[WindowInfo]) -> bool {
        self.source.window(windows, &ctx.cfg).is_some_and(|win| {
            win.win == self.window.win
                && win.title == self.window.title
                && win.bundle_id == self.window.bundle_id
        })
    }

    pub(crate) fn saved_url(&self) -> Option<&str> {
        self.url.as_deref()
    }

    async fn same_file(&self, ctx: &AgentCtx) -> bool {
        ctx.driver.document_url(&self.window).await == self.url
    }

    pub(crate) async fn readable(&self, ctx: &AgentCtx, win: &WindowInfo) -> bool {
        self.owner == ctx.name
            && self.window == *win
            && self.same_file(ctx).await
            && ctx.leases.lock().is_ok_and(|leases| self.intact(&leases))
    }
}

pub(crate) struct Bindings {
    pub inputs: Vec<Binding>,
    pub destination: Binding,
    pub replacement_request: Option<String>,
}

impl Bindings {
    pub(crate) fn intact(&self, ctx: &AgentCtx) -> bool {
        ctx.leases.lock().is_ok_and(|leases| {
            self.destination.intact(&leases) && self.inputs.iter().all(|b| b.intact(&leases))
        })
    }

    fn same_windows(&self, ctx: &AgentCtx, windows: &[WindowInfo]) -> bool {
        // An additional "Lengths-42.txt" makes "the lengths" ambiguous,
        // even though the bound "Lengths42.txt" is still unique by filename.
        if let Some(request) = &self.replacement_request {
            let Ok((inputs, destination)) =
                sources::replacement::resolve(request, windows, &ctx.cfg)
            else {
                return false;
            };
            if destination != self.destination.source
                || !inputs
                    .iter()
                    .eq(self.inputs.iter().map(|input| &input.source))
            {
                return false;
            }
        }
        self.destination.same(ctx, windows)
            && self.inputs.iter().all(|input| {
                input.same(ctx, windows) && input.window.win != self.destination.window.win
            })
    }

    /// Check before sending any evidence to the planner, after it returns,
    /// and after the preview. Never adopt a new URL from a later read.
    pub(crate) async fn current(&self, ctx: &AgentCtx, originals: &[String]) -> bool {
        let verify = async {
            if self.inputs.len() != originals.len() || !self.intact(ctx) {
                return false;
            }
            let query = match &self.replacement_request {
                Some(request) => match sources::replacement::hidden_scope(request) {
                    Some(bundle) => ctx.driver.windows_including_hidden(bundle),
                    None => ctx.driver.list_windows(),
                },
                None => ctx.driver.visible_windows(),
            };
            let Ok(windows) = query.await else {
                return false;
            };
            if !self.same_windows(ctx, &windows) || !self.intact(ctx) {
                return false;
            }
            let checks = self
                .inputs
                .iter()
                .zip(originals)
                .map(|(input, before)| async move {
                    input.same_file(ctx).await
                        && self.intact(ctx)
                        && ctx.driver.read_only_document(&input.window).await.as_ref()
                            == Some(before)
                        && input.same_file(ctx).await
                });
            futures::future::join_all(checks)
                .await
                .into_iter()
                .all(|ok| ok)
                && self.destination.same_file(ctx).await
                && self.intact(ctx)
        };
        tokio::time::timeout(Duration::from_secs(3), verify)
            .await
            .unwrap_or(false)
    }
}

pub(crate) struct Handoff {
    pub bindings: Bindings,
    pub originals: Vec<String>,
    pub preview: String,
    pub mode: WriteMode,
}

impl Handoff {
    pub(crate) fn intact(&self, ctx: &AgentCtx, win: &WindowInfo) -> bool {
        let dest = &self.bindings.destination;
        dest.owner == ctx.name && dest.window == *win && self.bindings.intact(ctx)
    }

    pub(crate) fn same_url(&self, url: Option<&str>) -> bool {
        self.bindings.destination.url.as_deref() == url
    }

    /// The final main-window read can itself yield. Bracket that read with
    /// the same file identity before allowing either the edit or Save.
    pub(crate) async fn destination_current(&self, ctx: &AgentCtx, win: &WindowInfo) -> bool {
        self.intact(ctx, win)
            && tokio::time::timeout(
                Duration::from_millis(500),
                self.bindings.destination.same_file(ctx),
            )
            .await
            .unwrap_or(false)
            && self.intact(ctx, win)
    }

    pub(crate) async fn current(&self, ctx: &AgentCtx, win: &WindowInfo) -> bool {
        self.intact(ctx, win) && self.bindings.current(ctx, &self.originals).await
    }

    pub(crate) async fn write(
        self,
        ctx: &AgentCtx,
        goal: &Goal,
        host: &dyn DriveHost,
        win: &WindowInfo,
        before: String,
        answer: &str,
    ) -> StepOutcome {
        if ctx.cfg.drive.max_actions < 2 {
            return StepOutcome::Failed(copy::DRIVE_BUDGET.into());
        }
        let replace = self.mode == WriteMode::Replace;
        let answer = if replace { answer } else { answer.trim() };
        if answer.is_empty()
            || answer.trim().is_empty()
            || answer
                .chars()
                // The replacement is a single AX value, never simulated
                // keystrokes. Tabs delimit columns and LF separates rows.
                .any(|ch| ch.is_control() && !(replace && matches!(ch, '\n' | '\t')))
            || sources::confidential(answer)
            || ctx
                .typed_secrets()
                .iter()
                .any(|s| !s.is_empty() && answer.contains(s))
            || (!replace && answer.encode_utf16().count() > 600)
        {
            return StepOutcome::Blocked("I couldn't verify the text to save.".into());
        }
        if !replace
            && before
                .lines()
                .any(|line| line.trim().eq_ignore_ascii_case(answer))
        {
            return StepOutcome::Waiting(
                "That result is already in the document. I didn't add a duplicate.".into(),
            );
        }
        let after = if replace {
            answer.to_owned()
        } else {
            edit::append_line(&before, answer)
        };
        if before == after {
            return StepOutcome::Waiting(
                "The document already contains that text. I left it unchanged.".into(),
            );
        }
        if after.encode_utf16().count() > 4096 {
            return StepOutcome::Waiting(
                "The result won't fit in the document I can verify.".into(),
            );
        }
        // The first editor snapshot also reads a full AX value. Check its
        // binding before starting the preview, even on a local calculation.
        if !self.destination_current(ctx, win).await {
            return StepOutcome::Waiting(edit::CHANGED.into());
        }
        let evidence = Arc::new(self);
        let document = |expected: String| {
            Aim::Document(edit::Document {
                title: win.title.clone(),
                expected,
                handoff: Some(evidence.clone()),
            })
        };
        let steps = vec![
            edit::Step {
                title: if replace {
                    "Replace the draft"
                } else {
                    "Append the result"
                },
                aim: document(before.clone()),
                text: Some(after.clone()),
                keys: None,
                count: 0,
                risk: Some(if replace {
                    RiskCategory::Delete
                } else {
                    RiskCategory::Other
                }),
            },
            edit::Step {
                title: "Save the document",
                aim: document(if ctx.cfg.dry_run { before } else { after }),
                text: None,
                keys: Some("cmd+s"),
                count: 0,
                risk: None,
            },
        ];
        let mut log = ActionLog::default();
        let deadline = Deadline::new(
            &ctx.gate,
            Duration::from_millis(ctx.cfg.drive.local_total_ms.into()),
        );
        match edit::execute(ctx, win, goal, host, &mut log, &deadline, steps).await {
            DriveEnd::Done { .. } => log
                .last
                .unwrap_or_else(|| StepOutcome::Failed(copy::DRIVE_INCOMPLETE.into())),
            DriveEnd::Cancelled => StepOutcome::Cancelled,
            DriveEnd::Ended(out) => out,
            DriveEnd::Asked(q) => StepOutcome::Question(q),
            // The edit tool never offers the file tools, nor shares the work.
            DriveEnd::Handoff | DriveEnd::Split(_) => {
                StepOutcome::Failed(copy::DRIVE_INCOMPLETE.into())
            }
            DriveEnd::Stopped(_) if log.last.is_some() => StepOutcome::Failed(
                "The text changed, but I couldn't verify Save. Please check the document.".into(),
            ),
            DriveEnd::Stopped(message) | DriveEnd::Unsuitable(message) => {
                StepOutcome::Failed(message)
            }
        }
    }
}
