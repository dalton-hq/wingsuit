//! Coordinate a read-only file choice and a single reviewed local publication.
//! Only the request can name the source, parent and destination. A model
//! proposes indices, never a path, an operation, or file contents.
mod request;
pub(super) use request::request;

use super::*;
use crate::sources;
use request::Request;
use serde::Deserialize;
use wingsuit_hands::driver::finder_window;

const UNCLEAR: &str =
    "I couldn't verify which files to copy. Specify the selection in the open brief.";
const CHANGED: &str = "The brief or the folder changed. I stopped before copying.";
const INPUTS: &str =
    "Open one copy of the named brief in TextEdit and its source folder in Finder.";
const FINDER: &str = "com.apple.finder";

fn question(reason: &str) -> StepOutcome {
    StepOutcome::Question(reason.into())
}

fn changed() -> StepOutcome {
    StepOutcome::Blocked(CHANGED.into())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Choice {
    copy: Vec<usize>,
    omit: Vec<usize>,
    evidence: Vec<usize>,
}

impl Choice {
    fn checked(mut self, count: usize, lines: usize) -> Option<Vec<usize>> {
        if self.copy.is_empty()
            || self.copy.len() + self.omit.len() != count
            || self.evidence.is_empty()
            || self.evidence.iter().any(|n| !(1..=lines).contains(n))
        {
            return None;
        }
        self.omit.extend(&self.copy);
        self.omit.sort_unstable();
        if !self.omit.into_iter().eq(1..=count) {
            return None;
        }
        self.copy.sort_unstable();
        Some(self.copy)
    }
}

impl Turn {
    pub(super) async fn copy_subset(&self, request: Result<Request, &'static str>) {
        let line = self.begin_open("copy_subset").await;
        let out = match request {
            Ok(req) => self
                .prepare_copies(req, &line)
                .await
                .unwrap_or_else(|out| out),
            Err(note) => question(note),
        };
        self.show_unresolved(&out);
        self.end_open(line, out);
    }

    async fn choose_files(&self, body: &str, names: &[String]) -> Result<Vec<String>, StepOutcome> {
        let fail = || question(UNCLEAR);
        let secrets = self.ctx.typed_secrets();
        if names.is_empty()
            || names
                .iter()
                .map(String::as_str)
                .chain([body, &self.text])
                .any(|value| {
                    sources::confidential(value)
                        || secrets.iter().any(|s| !s.is_empty() && value.contains(s))
                })
        {
            return Err(fail());
        }
        let brief = body
            .lines()
            .filter(|s| !s.trim().is_empty())
            .enumerate()
            .map(|(i, text)| json!({"line":i+1,"text":text}))
            .collect::<Vec<_>>();
        let files = names
            .iter()
            .enumerate()
            .map(|(i, name)| json!({"file":i+1,"name":name}))
            .collect::<Vec<_>>();
        let input = json!({"request":self.text, "brief":brief, "files":files}).to_string();
        let list = json!({"type":"array","items":{"type":"integer"}});
        let schema = json!({"type":"object","additionalProperties":false,
            "properties":{"copy":list,"omit":list,"evidence":list},"required":["copy","omit","evidence"]});
        let read = |phase, prompt| {
            drive::destination::decide::<Choice>(
                &self.ctx,
                self.utterance,
                phase,
                prompt,
                input.clone(),
                schema.clone(),
                None,
            )
        };
        let (a, b) = tokio::try_join!(
            biased;
            read("files.select",include_str!("../prompts/file-selection.md")),
            read("files.audit",include_str!("../prompts/file-audit.md"))
        )?;
        let first = a.checked(names.len(), brief.len());
        let second = b.checked(names.len(), brief.len());
        let disputed = first != second;
        self.ctx.tracer.mark(names::DECIDE_RULE,Some(self.utterance),Some(self.name()),
            json!({"rule":"files.agreement","first":first.is_some(),"second":second.is_some(),"disputed":disputed}));
        if self.ctx.typed_secrets() != secrets {
            return Err(fail());
        }
        // An independent read can recover a malformed partition or ambiguity.
        // It sees only the original evidence and must reproduce a complete set.
        let picks = if disputed {
            read("files.check", include_str!("../prompts/file-check.md"))
                .await?
                .checked(names.len(), brief.len())
                .filter(|c| Some(c) == first.as_ref() || Some(c) == second.as_ref())
                .ok_or_else(fail)?
        } else {
            first.ok_or_else(fail)?
        };
        if self.ctx.cancel.is_cancelled() {
            return Err(StepOutcome::Cancelled);
        }
        if self.ctx.typed_secrets() != secrets {
            return Err(fail());
        }
        Ok(picks.iter().map(|i| names[i - 1].clone()).collect())
    }

    async fn prepare_copies(
        &self,
        req: Request,
        line: &LineRef,
    ) -> Result<StepOutcome, StepOutcome> {
        for (bundle, app) in [(FINDER, "Finder"), ("com.apple.TextEdit", "TextEdit")] {
            if !self.cfg.blackout_list().allows(bundle) {
                return Err(StepOutcome::Blocked(copy::blackout(app)));
            }
        }
        if !self.cfg.dry_run
            && (self.cfg.headless || !self.shared.shell_attached() || self.cfg.countdown_ms == 0)
        {
            return Err(StepOutcome::Blocked(copy::HEADLESS_RISKY.into()));
        }
        let files = self.shared.files.as_ref().ok_or_else(|| question(INPUTS))?;
        if req.reveal && self.shared.opener.is_none() {
            return Err(StepOutcome::Blocked(
                "I need Finder to show the new folder.".into(),
            ));
        }
        let current = || async {
            let windows = list_windows(&self.shared, self.cancel()).await.ok()?;
            req.resolve(&windows)
        };
        let (doc, folder) = current().await.ok_or_else(|| question(INPUTS))?;
        let shell = self.shared.shell.subscribe();
        let gate = self.ctx.gate.watch();
        self.shared.card(self.name(), &doc, &self.cfg);
        self.ui.send(CoreMsg::Bar(bar_driving(
            self.name(),
            "Reading the brief and checking the source folder…",
        )));
        let source = self.saved_path(&doc).await.ok_or_else(changed)?;
        let body = self.read_body(&doc).await?;
        if !matches!(
            self.shared
                .agents
                .acquire(self.name(), folder.win, self.cancel(), |_| {})
                .await,
            Leased::Yes
        ) {
            return Err(StepOutcome::Cancelled);
        }
        let scope = self.finder_scope(&folder).await.ok_or_else(changed)?;
        let job = files
            .prepare_subset(&req.parent, &folder.title, &req.destination)
            .await
            .map_err(|err| question(&err.to_string()))?;
        let inventory = job.inventory();
        if scope.path != job.source_path()
            || scope.visible.as_ref().is_some_and(|visible| {
                visible.len() != inventory.len() || !inventory.iter().all(|s| visible.contains(s))
            })
            || self.saved_path(&doc).await.as_ref() != Some(&source)
            || !self.checkpoint().await
        {
            return Err(changed());
        }
        self.shared.card(self.name(), &folder, &self.cfg);
        self.ui.send(CoreMsg::Bar(bar_driving(
            self.name(),
            "Matching filenames to the brief…",
        )));
        let picks = self.choose_files(&body, inventory).await?;
        if picks.len() + usize::from(req.reveal) > self.cfg.drive.max_actions {
            return Err(StepOutcome::Blocked(copy::DRIVE_BUDGET.into()));
        }
        let description = format!(
            "{} {} to {}",
            picks.len(),
            if picks.len() == 1 { "file" } else { "files" },
            req.destination
        );
        if self.cfg.dry_run {
            return Ok(StepOutcome::WouldDo {
                action: ActionKind::Type,
                label: description,
                n: 0,
            });
        }
        if self.task.is_none() {
            self.shared
                .push_line(self.name(), &picks.join(", "), StepStatus::Done);
        }
        let ctx = &self.ctx;
        let epoch = self
            .review_local_write(line, &description, &[doc.win, folder.win], true)
            .await?;
        let ui = ctx.ui.clone();
        let cancel = self.cancel().clone();
        let allowed = move || {
            let up = shell.borrow();
            let paused = gate.borrow();
            *up && !up.has_changed()
                && !*paused
                && !paused.has_changed()
                && !cancel.is_cancelled()
                && ui.review_epoch() == Some(epoch)
        };
        let validate = async {
            let (a, b) = current().await?;
            if a.win != doc.win
                || b.win != folder.win
                || a.title != doc.title
                || b.title != folder.title
                || !drive::edit::leased(ctx, a.win)
                || !drive::edit::leased(ctx, b.win)
                || self.finder_scope(&b).await? != scope
                || self.saved_path(&a).await? != source
                || ctx.driver.read_only_document(&a).await? != body
            {
                return None;
            }
            Some(())
        };
        if !allowed()
            || tokio::time::timeout(Duration::from_secs(3), validate)
                .await
                .ok()
                .flatten()
                .is_none()
            || !allowed()
        {
            return Err(changed());
        }
        let span = ctx
            .tracer
            .start(names::DRIVER_ACTION)
            .utterance(self.utterance)
            .agent(self.name());
        let result = job.create_guarded(&picks, allowed.clone()).await;
        span.attr("action", json!("copy_subset"))
            .attr("count", json!(picks.len()))
            .attr("ok", json!(result.is_ok()))
            .end();
        let saved = result.map_err(|err| match err {
            files::TextFailure::Interrupted => StepOutcome::Cancelled,
            _ => StepOutcome::Failed(err.to_string()),
        })?;
        ctx.undo.lock().await.record_new_file();
        let message = format!("Copied {description}.");
        self.shared.set_line(
            line,
            StepStatus::Done,
            Some(message.clone()),
            Some(AgentState::Working),
        );
        if req.reveal {
            let incomplete = || {
                StepOutcome::Failed(format!(
                    "{message} I couldn't verify the new folder in Finder."
                ))
            };
            if !allowed()
                || !self
                    .preview_launch(&copy::file_label(&req.destination, Some("Finder")), || {
                        "Showing the copies in Finder".into()
                    })
                    .await
            {
                return Err(incomplete());
            }
            let saved = saved.revalidate().await.ok_or_else(incomplete)?;
            let path = saved.destination_path();
            let before = list_windows(&self.shared, self.cancel())
                .await
                .map_err(|_| incomplete())?;
            if !allowed()
                || before.iter().any(|w| {
                    w.bundle_id == FINDER && w.title.eq_ignore_ascii_case(&req.destination)
                })
            {
                return Err(incomplete());
            }
            let opener = self.shared.opener.as_ref().ok_or_else(incomplete)?;
            let span = ctx
                .tracer
                .start(names::DRIVER_ACTION)
                .utterance(self.utterance)
                .agent(self.name());
            let opened = opener
                .open_file(path, Some("Finder"), self.open_mode)
                .await
                .is_ok();
            span.attr("action", json!("open"))
                .attr("ok", json!(opened))
                .end();
            let verify = async {
                while allowed() {
                    let wins = list_windows(&self.shared, self.cancel()).await.ok()?;
                    let mut matching = wins.iter().filter(|w| {
                        w.bundle_id == FINDER && w.title.eq_ignore_ascii_case(&req.destination)
                    });
                    if let Some(win) = matching.next() {
                        if matching.next().is_some() || win.title != req.destination {
                            return None;
                        }
                        if finder_window(win)
                            && (self.open_mode == OpenMode::Background || win.focused)
                        {
                            let visible = self.finder_scope(win).await?;
                            if visible.path != path
                                || visible.visible.is_some_and(|names| {
                                    names.len() != picks.len()
                                        || !names.iter().all(|name| picks.contains(name))
                                })
                            {
                                return None;
                            }
                            return Some(());
                        }
                    }
                    sleep(Duration::from_millis(75)).await;
                }
                None
            };
            if !opened
                || tokio::time::timeout(Duration::from_secs(4), verify)
                    .await
                    .ok()
                    .flatten()
                    .is_none()
                || saved.revalidate().await.is_none()
            {
                return Err(incomplete());
            }
        }
        ctx.tracer.mark(
            names::VERIFY,
            Some(self.utterance),
            Some(self.name()),
            json!({"changed":true,"passed":true}),
        );
        Ok(StepOutcome::Answered { text: message })
    }
}
