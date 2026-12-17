//! Local invoice questions refer only to the named, visible Finder window.
//! They never enter the picker, document synthesis or the action loop.
use super::*;
use crate::{
    confirm::{ConfirmOutcome, countdown},
    files::invoice::{MAX_FILES, Scope as InvoiceScope, local_path},
    ui::bar_confirm,
};
use wingsuit_hands::driver::finder_window;

const PRIVATE: &str = "I need one named invoice folder open in Finder. I couldn't verify it.";
const UNCLEAR: &str = "Which vendor's invoice total should I check in which open folder?";
const CHANGED: &str = "That folder changed. I stopped before giving you an amount.";
const STOPPED: &str = "Stopped checking the invoices.";

pub(super) fn mentions_folder(text: &str) -> bool {
    let s = text.to_ascii_lowercase();
    s.contains("invoice") && s.contains("folder")
}

pub(super) struct Request {
    folder: String,
    vendor: String,
}

fn parse(query: &str) -> Option<Request> {
    if query.contains(['/', '\\', '~', ':'])
        || crate::sources::confidential(query)
        || query.len() > 300
    {
        return None;
    }
    let (left, right) = query.split_once(" folder")?;
    let (question, folder) = left
        .rsplit_once(" in ")
        .or_else(|| left.strip_prefix("in ").map(|s| ("", s)))?;
    let folder = folder
        .strip_prefix("the ")
        .or_else(|| folder.strip_prefix("my "))
        .unwrap_or(folder);
    let right = right.trim();
    let question = if matches!(question, "" | "somewhere") {
        right
    } else if right.is_empty() {
        question
    } else {
        return None;
    };
    let vendor = if let Some(subject) = question
        .strip_prefix("there's ")
        .or_else(|| question.strip_prefix("there is "))
    {
        let (subject, ask) = subject.split_once(" one ")?;
        if !matches!(
            ask,
            "what's the damage"
                | "what is the damage"
                | "what's the total"
                | "how much is it"
                | "what's the amount due"
        ) {
            return None;
        }
        subject.strip_prefix("the ").unwrap_or(subject)
    } else {
        let phrase = question
            .strip_prefix("what's ")
            .or_else(|| question.strip_prefix("what is "))
            .unwrap_or(question);
        let phrase = phrase.strip_prefix("the ").unwrap_or(phrase);
        [
            "amount due for ",
            "invoice total for ",
            "total for ",
            "total due for ",
            "how much do i owe ",
            "how much is the invoice from ",
        ]
        .into_iter()
        .find_map(|p| phrase.strip_prefix(p))?
    };
    if vendor.is_empty()
        || vendor.split_whitespace().count() > 5
        || folder.split_whitespace().count() > 4
        || !folder
            .split_whitespace()
            .any(|t| matches!(t, "invoice" | "invoices"))
        || [folder, vendor].iter().any(|part| {
            !part
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'))
                || part.split_whitespace().any(|s| {
                    matches!(
                        s,
                        "and"
                            | "then"
                            | "or"
                            | "pay"
                            | "send"
                            | "delete"
                            | "but"
                            | "not"
                            | "unless"
                            | "if"
                            | "instead"
                    )
                })
        })
    {
        return None;
    }
    Some(Request {
        folder: folder.into(),
        vendor: vendor.into(),
    })
}

pub(super) fn request(text: &str) -> Option<Option<Request>> {
    if !mentions_folder(text) || files::folder_request(text).is_some() {
        return None;
    }
    if text.contains(['/', '\\', '~', ':']) || text.split_whitespace().any(|s| s.starts_with('.')) {
        return Some(None);
    }
    let phrase = words(&crate::text::unfilled(text)).replace('’', "'");
    // Plain requests to show a folder still belong to the direct-open path.
    if !phrase.split_whitespace().any(|w| {
        matches!(
            w,
            "what" | "what's" | "how" | "total" | "owe" | "damage" | "due" | "amount"
        )
    }) {
        return None;
    }
    Some(parse(&phrase))
}

fn waiting(message: &str) -> StepOutcome {
    StepOutcome::Waiting(message.into())
}

impl Turn {
    pub(super) async fn invoice_question(&self, request: Option<Request>) {
        lock(&self.shared.fired).remove(&self.utterance);
        self.ctx.undo.lock().await.begin_task();
        lock(&self.shared.last_agents).clear();
        self.ctx.tracer.mark(
            names::DECIDE_RULE,
            Some(self.utterance),
            Some(self.name()),
            json!({"rule":"invoice_folder"}),
        );
        let title = "Checking the invoice folder in Finder";
        let line = self
            .shared
            .push_line(self.name(), title, StepStatus::Active);
        self.ui.send(CoreMsg::Bar(bar_driving(self.name(), title)));
        let out = match request {
            None => waiting(UNCLEAR),
            Some(request) => self
                .invoice_amount(request, &line)
                .await
                .unwrap_or_else(|o| o),
        };
        let answered = matches!(out, StepOutcome::Answered { .. });
        let (status, note) = match &out {
            StepOutcome::Answered { .. } => (StepStatus::Done, "Checked the invoice total"),
            StepOutcome::Waiting(note) | StepOutcome::Blocked(note) => {
                self.show_unresolved(&out);
                (StepStatus::Question, note.as_str())
            }
            _ => (StepStatus::Failed, STOPPED),
        };
        self.shared
            .set_line(&line, status, Some(note.to_string()), None);
        self.shared
            .push_outcome(self.task.as_deref(), "Check invoice total", &out);
        self.finish((!answered || self.task.is_none()).then_some(&out));
    }

    async fn invoice_window(&self, name: &str) -> Option<WindowInfo> {
        let windows = list_windows(&self.shared, self.cancel()).await.ok()?;
        let mut matches = windows.into_iter().filter(|w| {
            (w.app_name.eq_ignore_ascii_case("Finder")
                || w.bundle_id.eq_ignore_ascii_case("com.apple.finder"))
                && w.title.eq_ignore_ascii_case(name)
        });
        let win = matches.next()?;
        (matches.next().is_none() && finder_window(&win)).then_some(win)
    }

    pub(super) async fn finder_scope(&self, win: &WindowInfo) -> Option<InvoiceScope> {
        let scope = match self.ctx.driver.finder_document(win).await.ok()? {
            Some(url) => InvoiceScope {
                path: local_path(&url)?,
                visible: None,
            },
            None => InvoiceScope::from_rows(self.ctx.driver.finder_visible_files(win).await?)?,
        };
        (scope.path.file_name()?.to_str()? == win.title).then_some(scope)
    }

    async fn invoice_amount(
        &self,
        request: Request,
        line: &LineRef,
    ) -> Result<StepOutcome, StepOutcome> {
        if !self.cfg.blackout_list().allows("com.apple.finder") {
            return Err(StepOutcome::Blocked(copy::blackout("Finder")));
        }
        if self.cfg.dry_run
            || self.cfg.headless
            || self.cfg.countdown_ms == 0
            || !self.shared.shell_attached()
        {
            return Err(StepOutcome::Blocked(
                "I need a visible review before reading local invoice files.".into(),
            ));
        }
        let files = self.shared.files.as_ref().ok_or_else(|| waiting(PRIVATE))?;
        let prepare = async {
            let win = self.invoice_window(&request.folder).await?;
            if !matches!(
                self.shared
                    .agents
                    .acquire(self.name(), win.win, self.cancel(), |_| {})
                    .await,
                Leased::Yes
            ) {
                return None;
            }
            let scope = self.finder_scope(&win).await?;
            let folder = files
                .invoice_folder(&scope.path)
                .await?
                .restrict(scope.visible.clone())
                .await?;
            Some((win, scope, folder))
        };
        let ctx = &self.ctx;
        let held = ctx.gate.held_for();
        let mut shell = ctx.shell.clone();
        let (win, scope, folder) = tokio::select! {
            biased;
            () = self.cancel().cancelled() => return Err(StepOutcome::Cancelled),
            () = step::detached(&mut shell) => return Err(StepOutcome::Blocked(STOPPED.into())),
            () = ctx.gate.wait_paused() => return Err(StepOutcome::Cancelled),
            ready = tokio::time::timeout(Duration::from_secs(3), prepare) => {
                ready.ok().flatten().ok_or_else(|| waiting(PRIVATE))?
            },
        };
        let verify = || async {
            let current = self.invoice_window(&request.folder).await?;
            if current.win != win.win
                || current.title != win.title
                || !drive::edit::leased(ctx, win.win)
                || ctx.gate.held_for() != held
                || self.finder_scope(&current).await? != scope
            {
                return None;
            }
            Some(())
        };
        let ms = self.cfg.countdown_ms;
        let description = match scope.visible.as_deref() {
            None => format!("up to {MAX_FILES} text files in “{}”", win.title),
            Some([_]) => format!("1 visible invoice in “{}”", win.title),
            Some(names) => format!("{} visible invoices in “{}”", names.len(), win.title),
        };
        let title = copy::confirm_title("read", Some(&description), ms);
        let lost = || StepOutcome::Blocked(STOPPED.into());
        let epoch = ctx.ui.review_epoch().ok_or_else(lost)?;
        let touched = ctx.countdown.arm(win.win);
        self.shared.set_line(
            line,
            StepStatus::Countdown,
            Some(title.clone()),
            Some(AgentState::Confirm),
        );
        self.ui
            .send(CoreMsg::Bar(bar_confirm(self.name(), &title, ms)));
        ctx.tracer.mark(
            names::OVERLAY_SHOWN,
            Some(self.utterance),
            Some(self.name()),
            json!({"mark":"bar","action":"read_local"}),
        );
        ctx.tracer.mark(
            names::CONFIRM_START,
            Some(self.utterance),
            Some(self.name()),
            json!({"category":"other","countdown_ms":ms}),
        );
        if self.cfg.speak_confirms {
            self.ui.send(CoreMsg::Speak {
                text: copy::spoken_confirm("read", Some("local files")),
            });
        }
        let proceed = tokio::select! {
            biased;
            () = self.cancel().cancelled() => false,
            () = step::detached(&mut shell) => false,
            () = ctx.gate.wait_paused() => false,
            () = touched => false,
            result = countdown(
                Duration::from_millis(u64::from(ms)),
                Duration::from_millis(100),
                self.cancel().child_token(),
                |_| {},
            ) => result == ConfirmOutcome::Proceed,
        };
        ctx.countdown.disarm();
        if !proceed || !step::review_intact(ctx, epoch) {
            return Err(lost());
        }
        let read = async {
            verify().await.ok_or_else(|| waiting(CHANGED))?;
            if !step::review_intact(ctx, epoch) {
                return Err(lost());
            }
            let ui = ctx.ui.clone();
            let (cancel, gate, leases, shell, name, window) = (
                self.cancel().clone(),
                ctx.gate.clone(),
                ctx.leases.clone(),
                ctx.shell.clone(),
                self.name().to_owned(),
                win.win,
            );
            let still_authorized = move || {
                !cancel.is_cancelled()
                    && !gate.is_paused()
                    && gate.held_for() == held
                    && ui.review_epoch() == Some(epoch)
                    && shell.as_ref().is_none_or(|s| {
                        let attached = s.borrow();
                        *attached && !attached.has_changed()
                    })
                    && lock(&leases).holder(window).as_deref() == Some(&name)
            };
            let span = ctx
                .tracer
                .start(names::DRIVER_ACTION)
                .utterance(self.utterance)
                .agent(self.name())
                .attr("action", json!("read_local"));
            let amount = folder.total(request.vendor, still_authorized).await;
            span.attr("ok", json!(amount.is_some())).end();
            let verified =
                amount.is_some() && verify().await.is_some() && step::review_intact(ctx, epoch);
            ctx.tracer.mark(
                names::VERIFY,
                Some(self.utterance),
                Some(self.name()),
                json!({"changed":false,"passed":verified}),
            );
            let amount = amount.ok_or_else(|| {
                waiting("I couldn't verify one matching total in a small folder of plain-text invoices.")
            })?;
            if !verified {
                return Err(waiting(CHANGED));
            }
            Ok(StepOutcome::Answered {
                text: if scope.visible.is_some() {
                    format!("The visible invoice total is {amount}.")
                } else {
                    format!("The invoice total is {amount}.")
                },
            })
        };
        tokio::select! {
            biased;
            () = self.cancel().cancelled() => Err(StepOutcome::Cancelled),
            () = step::detached(&mut shell) => Err(StepOutcome::Blocked(STOPPED.into())),
            () = ctx.gate.wait_paused() => Err(StepOutcome::Cancelled),
            result = tokio::time::timeout(Duration::from_secs(4), read) => {
                result.unwrap_or_else(|_| Err(waiting(PRIVATE)))
            },
        }
    }
}
