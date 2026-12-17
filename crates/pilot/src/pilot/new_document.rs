//! A new document is a two-stage action. Resolve a user-named destination,
//! show the review on the pill, then publish exactly one verified plain file.
use super::*;
use crate::{
    confirm::{ConfirmOutcome, countdown},
    sources::{
        self,
        new_document::{Body, Request},
        year::Lookup,
    },
    ui::bar_confirm,
};

struct Original<'a> {
    origin: Origin<'a>,
    win: WindowInfo,
    text: String,
}

enum Origin<'a> {
    Document(&'a sources::Source),
    Article(&'a Lookup, String),
}

type ResultOf<T> = Result<T, StepOutcome>;

fn question(message: &str) -> StepOutcome {
    StepOutcome::Question(message.into())
}

fn review_lost() -> StepOutcome {
    StepOutcome::Blocked(
        "I couldn't verify the save review stayed visible. I left the file unsaved.".into(),
    )
}

fn source_changed() -> StepOutcome {
    StepOutcome::Blocked(
        "I couldn't confirm the source was unchanged. I didn't save the file.".into(),
    )
}

fn source_hidden() -> StepOutcome {
    StepOutcome::Blocked(
        "I couldn't see all the original windows on this desktop. I didn't save the file. Show the originals here and try again.".into(),
    )
}

fn action_items(body: &str) -> ResultOf<String> {
    let mut actions = vec![];
    for line in body.lines() {
        let task = line.trim().trim_start_matches(['-', '*', '•']).trim();
        if let Some((tag, item)) = task.split_once(':')
            && matches!(
                tag.trim().to_ascii_lowercase().as_str(),
                "action" | "action item" | "todo" | "to do"
            )
            && !item.trim().is_empty()
        {
            actions.push(item.trim());
        } else if let Some(item) = task.strip_prefix("[ ] ").filter(|s| !s.trim().is_empty()) {
            actions.push(item.trim());
        }
    }
    if actions.is_empty() {
        return Err(question(
            "I couldn't find any marked action items. Which lines should I take?",
        ));
    }
    Ok(actions.join("\n"))
}

impl Turn {
    pub(super) async fn new_document(&self, request: Result<Request, &'static str>) {
        lock(&self.shared.fired).remove(&self.utterance);
        self.ctx.undo.lock().await.begin_task();
        lock(&self.shared.last_agents).clear();
        self.ctx.tracer.mark(
            names::DECIDE_RULE,
            Some(self.utterance),
            Some(self.name()),
            json!({"rule":"new_text"}),
        );
        let line =
            self.shared
                .push_line(self.name(), "Preparing a new text file", StepStatus::Active);
        self.progress(Progress::CheckDestination);
        let out = match request {
            Ok(req) => self
                .create_document(&req, &line)
                .await
                .unwrap_or_else(|out| out),
            Err(note) => question(note),
        };
        let (status, text) = match &out {
            StepOutcome::Done { .. } => (StepStatus::Done, None), // Already recorded at publication.
            StepOutcome::WouldDo { label, .. } => {
                (StepStatus::Done, Some(format!("Would save {label}")))
            }
            StepOutcome::Question(note) | StepOutcome::Waiting(note) => {
                self.ui.send(CoreMsg::Bar(bar_waiting(self.name(), note)));
                (StepStatus::Question, Some(note.clone()))
            }
            StepOutcome::Blocked(note) => {
                self.ui.send(CoreMsg::Bar(bar_problem(self.name(), note)));
                (StepStatus::Failed, None)
            }
            _ => (StepStatus::Failed, None),
        };
        self.shared.set_line(&line, status, text, None);
        self.shared
            .push_outcome(self.task.as_deref(), &self.text, &out);
        self.finish(Some(&out));
    }

    async fn prepare_content<'a>(&self, body: &'a Body) -> ResultOf<(String, Vec<Original<'a>>)> {
        let text = match body {
            Body::Literal(value) | Body::Number(value) => value.clone(),
            Body::Year(query) => {
                let source = self.lookup_year(query).await?;
                return Ok((source.text.clone(), vec![source]));
            }
            Body::Version => {
                let missing = || StepOutcome::Failed("I couldn't read this Mac's version.".into());
                self.shared
                    .facts
                    .as_ref()
                    .ok_or_else(missing)?
                    .read()
                    .await
                    .os_version
                    .filter(|v| {
                        !v.is_empty() && v.split('.').all(|part| part.parse::<u32>().is_ok())
                    })
                    .ok_or_else(missing)?
            }
            Body::Copy(name) | Body::Actions(name) => {
                let docs = self
                    .source_documents(std::slice::from_ref(name), false)
                    .await?;
                let contents = if matches!(body, Body::Actions(_)) {
                    action_items(&docs[0].text)?
                } else {
                    docs[0].text.clone()
                };
                return Ok((contents, docs));
            }
            Body::Set(comparison) => {
                let docs = self.source_documents(&comparison.sources, false).await?;
                let text = comparison
                    .derive(&docs[0].text, &docs[1].text)
                    .map_err(question)?;
                return Ok((text, docs));
            }
            Body::Derived {
                sources,
                question,
                compute,
            } => {
                let fields = sources::fields::requested(question);
                let docs = self.source_documents(sources, fields).await?;
                let bodies = docs.iter().map(|d| d.text.clone()).collect::<Vec<_>>();
                if !self.checkpoint().await {
                    return Err(StepOutcome::Cancelled);
                }
                self.progress(if fields {
                    Progress::CompareFields
                } else if *compute {
                    Progress::CheckCalculation
                } else {
                    Progress::CheckSelection
                });
                let mut shell = self.ctx.shell.clone();
                let answer = tokio::select! {
                    biased;
                    ()=self.cancel().cancelled()=>return Err(StepOutcome::Cancelled),
                    ()=step::detached(&mut shell)=>return Err(review_lost()),
                    ()=self.ctx.gate.wait_paused()=>return Err(review_lost()),
                    result=async{
                        if fields {
                            sources::fields::compare(&self.ctx,self.utterance,question,sources,&bodies).await
                        } else if *compute {
                            sources::reasoning::solve(&self.ctx,self.utterance,question,sources,&bodies).await
                        }else{
                            sources::selection::select(&self.ctx,self.utterance,question,sources,&bodies).await
                        }
                    }=>result?,
                };
                return Ok((answer, docs));
            }
        };
        Ok((text, vec![]))
    }

    async fn source_documents<'a>(
        &self,
        names: &'a [sources::Source],
        index_only: bool,
    ) -> ResultOf<Vec<Original<'a>>> {
        // Resolve every requested source before reading any of them. A missing
        // or ambiguous title never falls back to the foreground window.
        let list = list_windows(&self.shared, self.cancel())
            .await
            .map_err(|_| StepOutcome::Cancelled)?;
        let mut docs = vec![];
        for name in names {
            let win = name
                .window(&list, &self.cfg)
                .filter(|w| drive::edit::plain(w))
                .ok_or_else(|| {
                    StepOutcome::Question(
                        name.off_screen_hint(&list, &self.cfg)
                            .unwrap_or_else(|| "Which open .txt document should I read?".into()),
                    )
                })?;
            if docs.iter().any(|doc: &Original| doc.win.win == win.win) {
                return Err(question("Which two different documents should I use?"));
            }
            docs.push(Original {
                origin: Origin::Document(name),
                win: win.clone(),
                text: String::new(),
            });
        }
        for doc in &mut docs {
            self.shared.card(self.name(), &doc.win, &self.cfg);
            self.progress(Progress::ReadDocument);
            doc.text = if index_only {
                self.read_for_index(&doc.win).await?
            } else {
                self.read_body(&doc.win).await?
            };
        }
        Ok(docs)
    }

    async fn lookup_year<'a>(&self, query: &'a Lookup) -> ResultOf<Original<'a>> {
        let missing = || question("Which browser should I use to check Wikipedia?");
        let mut page = query.page.clone();
        let browser = match page.browser {
            Some(b) => b,
            None => self
                .shared
                .opener
                .as_ref()
                .ok_or_else(missing)?
                .default_browser()
                .await
                .ok_or_else(missing)?,
        };
        if !self.cfg.blackout_list().allows(browser.bundle_id()) {
            return Err(StepOutcome::Blocked(copy::blackout(browser.name())));
        }
        if self.cfg.drive.max_actions < 2 {
            return Err(StepOutcome::Blocked(copy::DRIVE_BUDGET.into()));
        }
        page.browser = Some(browser);
        if self.cfg.dry_run {
            return Err(StepOutcome::WouldDo {
                action: ActionKind::Open,
                label: copy::web_label("Wikipedia", page.browser),
                n: 0,
            });
        }
        let windows = list_windows(&self.shared, self.cancel())
            .await
            .map_err(|_| StepOutcome::Failed(copy::DRIVE_PAGE_CHANGED.into()))?;
        let (win, _) = self.web_start(&page, &windows, Some(query)).await?;
        self.shared.card(self.name(), &win, &self.cfg);
        self.ui.send(CoreMsg::Bar(bar_driving(
            self.name(),
            "Checking the date on Wikipedia",
        )));
        let checked = tokio::select! {
            biased;
            () = self.cancel().cancelled() => return Err(StepOutcome::Cancelled),
            result = tokio::time::timeout(Duration::from_secs(3),self.article_year(query,&win)) =>
                result.ok().flatten(),
        };
        let (url, text) = checked.ok_or_else(|| {
            question("I couldn't verify one year in the article. I left the file unsaved.")
        })?;
        Ok(Original {
            origin: Origin::Article(query, url),
            win,
            text,
        })
    }

    async fn article_year(&self, query: &Lookup, win: &WindowInfo) -> Option<(String, String)> {
        let ctx = &self.ctx;
        if !drive::edit::leased(ctx, win.win)
            || ctx.gate.is_paused()
            || !self.cfg.blackout_list().allows(&win.bundle_id)
        {
            return None;
        }
        let span = ctx
            .tracer
            .start(names::DRIVER_SNAPSHOT)
            .utterance(self.utterance)
            .agent(self.name());
        let result = ctx.driver.article_snapshot(&ctx.session, win.win).await;
        span.attr("ok", json!(result.is_ok())).end();
        let snap = result.ok()?;
        Some((query.address(&snap, win)?.to_owned(), query.year(&snap)?))
    }

    /// The observed documents and folders remain under the same review.
    /// The caller revalidates their contents and owns the one commit.
    pub(super) async fn review_local_write(
        &self,
        line: &LineRef,
        description: &str,
        windows: &[WindowRef],
        copies: bool,
    ) -> ResultOf<u64> {
        let ctx = &self.ctx;
        let ms = self.cfg.countdown_ms;
        let (verb, object, action) = if copies {
            ("copy", "the selected files", "copy_subset")
        } else {
            ("save", "a new text file", "new_text")
        };
        let title = copy::confirm_title(verb, Some(description), ms);
        let mut shell = ctx.shell.clone();
        self.shared.set_line(
            line,
            StepStatus::Countdown,
            Some(title.clone()),
            Some(AgentState::Confirm),
        );
        // A review may be queued briefly. Check its delivery after the countdown.
        let epoch = ctx.ui.review_epoch().ok_or_else(review_lost)?;
        self.ui
            .send(CoreMsg::Bar(bar_confirm(self.name(), &title, ms)));
        ctx.tracer.mark(
            names::OVERLAY_SHOWN,
            Some(self.utterance),
            Some(self.name()),
            json!({"mark":"bar","action":action}),
        );
        ctx.tracer.mark(
            names::CONFIRM_START,
            Some(self.utterance),
            Some(self.name()),
            json!({"category":"other","countdown_ms":ms}),
        );
        if self.cfg.speak_confirms {
            self.ui.send(CoreMsg::Speak {
                text: copy::spoken_confirm(verb, Some(object)),
            });
        }
        let touched = async {
            if !windows.is_empty() {
                ctx.countdown.arm_windows(windows.iter().copied()).await;
            } else {
                std::future::pending::<()>().await;
            }
        };
        let proceed = tokio::select! {
            biased;
            ()=self.cancel().cancelled()=>false,
            ()=step::detached(&mut shell)=>false,
            ()=ctx.gate.wait_paused()=>false,
            ()=touched=>false,
            out=countdown(Duration::from_millis(u64::from(ms)),Duration::from_millis(100),self.cancel().child_token(),|_|{})=>out==ConfirmOutcome::Proceed,
        };
        ctx.countdown.disarm();
        if !proceed {
            return Err(StepOutcome::Blocked(
                if copies {
                    "Stopped before copying any files."
                } else {
                    "Stopped before saving the new file."
                }
                .into(),
            ));
        }
        if ctx.ui.review_epoch() != Some(epoch) {
            return Err(review_lost());
        }
        Ok(epoch)
    }

    // An offscreen row is evidence for a short wait only. A missing ID,
    // different title, or another candidate is a change, never a retry.
    async fn original_windows(
        &self,
        originals: &[Original<'_>],
    ) -> ResultOf<Option<Vec<WindowInfo>>> {
        let list = tokio::time::timeout(
            Duration::from_secs(2),
            list_windows(&self.shared, self.cancel()),
        )
        .await
        .ok()
        .and_then(Result::ok)
        .ok_or_else(source_changed)?;
        let mut ready = Vec::new();
        for doc in originals {
            let mut same = list.iter().filter(|w| w.win == doc.win.win);
            let win = same.next().ok_or_else(source_changed)?;
            if same.next().is_some()
                || win.title != doc.win.title
                || win.bundle_id != doc.win.bundle_id
                || win.app_name != doc.win.app_name
                || !self.cfg.blackout_list().allows(&win.bundle_id)
                || sysprompt::is_prompt(win)
                || sysprompt::is_chrome(win)
            {
                return Err(source_changed());
            }
            let unique = match doc.origin {
                Origin::Document(name) => {
                    drive::edit::plain(win)
                        && name.matches(win)
                        && !list
                            .iter()
                            .any(|other| other.win != win.win && name.matches(other))
                }
                Origin::Article(query, _) => {
                    query.title_matches(win)
                        && !list.iter().any(|other| {
                            other.win != win.win
                                && other.bundle_id == win.bundle_id
                                && query.title_matches(other)
                        })
                }
            };
            if !unique {
                return Err(source_changed());
            }
            if win.on_screen {
                ready.push(win.clone());
            }
        }
        Ok((ready.len() == originals.len()).then_some(ready))
    }

    async fn review_document(
        &self,
        line: &LineRef,
        description: &str,
        originals: &[Original<'_>],
        active: &impl Fn() -> ResultOf<()>,
    ) -> ResultOf<u64> {
        let ctx = &self.ctx;
        let mut shell = ctx.shell.clone();
        let targets = originals.iter().map(|doc| doc.win.win).collect::<Vec<_>>();
        let epoch = self
            .review_local_write(line, description, &targets, false)
            .await?;
        if originals.is_empty() {
            return Ok(epoch);
        }
        let check = || {
            active()?;
            if ctx.ui.review_epoch() != Some(epoch) {
                return Err(review_lost());
            }
            Ok(())
        };
        let verify = async {
            self.save_progress(line, Progress::CheckSources);
            let mut waited = false;
            let mut verified = false;
            loop {
                check()?;
                let windows = self.original_windows(originals).await?;
                check()?;
                let windows = match windows {
                    Some(windows) if !verified => windows,
                    Some(_) => return Ok(epoch),
                    None if waited => return Err(source_hidden()),
                    None => {
                        // One shared grace period for the whole set. A
                        // Space transition can affect several windows at once.
                        waited = true;
                        self.save_progress(line, Progress::WaitForSources);
                        let visible = async {
                            loop {
                                sleep(Duration::from_millis(100)).await;
                                check()?;
                                let windows = self.original_windows(originals).await?;
                                check()?;
                                if let Some(windows) = windows {
                                    return Ok::<_, StepOutcome>(windows);
                                }
                            }
                        };
                        let windows = tokio::time::timeout(Duration::from_millis(1500), visible)
                            .await
                            .map_err(|_| source_hidden())??;
                        self.save_progress(line, Progress::CheckSources);
                        windows
                    }
                };
                // Even if visibility changed during the final list read,
                // every original must be read again before publication.
                for (doc, win) in originals.iter().zip(&windows) {
                    check()?;
                    let current = async {
                        match doc.origin {
                            Origin::Document(_) => ctx.driver.read_only_document(win).await,
                            Origin::Article(query, ref address) => {
                                let (url, year) = self.article_year(query, win).await?;
                                (url == *address).then_some(year)
                            }
                        }
                    };
                    let text = tokio::time::timeout(Duration::from_secs(2), current).await;
                    check()?;
                    if text.ok().flatten().as_ref() != Some(&doc.text) {
                        return Err(source_changed());
                    }
                }
                verified = true;
            }
        };
        tokio::select! {
            biased;
            () = self.cancel().cancelled() => Err(StepOutcome::Cancelled),
            () = step::detached(&mut shell) => Err(review_lost()),
            () = ctx.gate.wait_paused() => Err(StepOutcome::Cancelled),
            result = verify => result,
        }
    }

    // The countdown elapsed. Keep the original review on the pill until
    // publication, including its epoch and Stop button. Only the separate
    // progress panel advances through revalidation and the guarded write.
    fn save_progress(&self, line: &LineRef, phase: Progress) {
        self.shared.board(|b| {
            if b.generation == line.generation
                && let Some(agent) = b.status.agents.iter_mut().find(|a| a.name == line.agent)
                && matches!(agent.state, AgentState::Working | AgentState::Confirm)
                && let Some(step) = agent.steps.get_mut(line.idx)
                && matches!(step.status, StepStatus::Active | StepStatus::Countdown)
            {
                agent.state = AgentState::Working;
                step.status = StepStatus::Active;
                step.text = phase.label().into();
                b.status.progress.insert(line.agent.clone(), phase);
            }
        });
    }

    async fn create_document(&self, req: &Request, line: &LineRef) -> ResultOf<StepOutcome> {
        if !self.cfg.blackout_list().allows("com.apple.TextEdit") {
            return Err(StepOutcome::Blocked(copy::blackout("TextEdit")));
        }
        if !self.cfg.dry_run
            && (self.cfg.headless || !self.shared.shell_attached() || self.cfg.countdown_ms == 0)
        {
            return Err(StepOutcome::Blocked(copy::HEADLESS_RISKY.into()));
        }
        if self.cfg.drive.max_actions == 0 {
            return Err(StepOutcome::Blocked(copy::DRIVE_BUDGET.into()));
        }
        let files = self
            .shared
            .files
            .as_ref()
            .ok_or_else(|| question("I need a local folder for the new file."))?;
        let prepared = files
            .prepare_text(&req.folder, &req.name)
            .await
            .map_err(|err| question(&err.to_string()))?;
        let path = files
            .home()
            .join(prepared.folder())
            .join(prepared.display_name());
        let label = format!("{}/{}", prepared.folder(), prepared.display_name());
        let (content, originals) = self.prepare_content(&req.body).await?;
        if sources::confidential(&content)
            || content.trim().is_empty()
            || content.len() > 16 * 1024
            || self
                .ctx
                .typed_secrets()
                .iter()
                .any(|secret| content.contains(secret))
        {
            return Err(StepOutcome::Blocked(
                "I couldn't verify this content for a new file.".into(),
            ));
        }
        if self.cfg.dry_run {
            return Ok(StepOutcome::WouldDo {
                action: ActionKind::Type,
                label,
                n: 0,
            });
        }
        let description = match (&req.body, originals.first()) {
            (Body::Derived { compute: true, .. }, _) => {
                format!("the verified calculation to {label}")
            }
            (Body::Derived { .. }, _) => {
                format!("{} selected lines to {label}", content.lines().count())
            }
            (Body::Set(job), _) => format!(
                "{} {} to {label}",
                content.lines().count(),
                job.description()
            ),
            (Body::Year(_), Some(_)) => format!("{content} from Wikipedia to {label}"),
            (Body::Number(_) | Body::Version, _) if self.task.is_none() => {
                format!("{content} to {label}")
            }
            (Body::Actions(_), Some(doc)) => format!(
                "{} action items from {} to {label}",
                content.lines().count(),
                doc.win.title
            ),
            (Body::Copy(_), Some(doc)) => format!("all of {} to {label}", doc.win.title),
            _ => label.clone(),
        };
        if !self.checkpoint().await {
            return Err(StepOutcome::Cancelled);
        }
        // Keep the same review valid through worker scheduling, staging and
        // reveal. Reconnecting or resuming cannot revive an interrupted save.
        let shell = self.shared.shell.subscribe();
        let paused = self.ctx.gate.watch();
        let cancel = self.cancel().clone();
        let ui = self.ctx.ui.clone();
        // Reacquiring the same window in a reused agent slot cannot
        // authorize a save reviewed by an earlier owner.
        let leases = self.ctx.leases.clone();
        let owner = self.name().to_owned();
        let held = {
            let leases = lock(&leases);
            originals
                .iter()
                .map(|doc| {
                    let id = doc.win.win;
                    let generation = leases.generation(id).ok_or_else(source_changed)?;
                    Ok((id, generation))
                })
                .collect::<ResultOf<Vec<_>>>()?
        };
        let active = move || {
            let attached = shell.borrow();
            let stopped = paused.borrow();
            if !*attached
                || attached.has_changed()
                || *stopped
                || stopped.has_changed()
                || cancel.is_cancelled()
            {
                return Err(StepOutcome::Cancelled);
            }
            let leases = lock(&leases);
            if held.iter().any(|&(id, generation)| {
                leases.holder(id).as_ref() != Some(&owner)
                    || leases.generation(id) != Some(generation)
            }) {
                return Err(source_changed());
            }
            Ok(())
        };
        let epoch = self
            .review_document(line, &description, &originals, &active)
            .await?;
        let interrupted = || active().err().unwrap_or_else(review_lost);
        let allowed = {
            let active = active.clone();
            move || active().is_ok() && ui.review_epoch() == Some(epoch)
        };
        if !allowed() {
            return Err(interrupted());
        }
        self.save_progress(line, Progress::WriteFile);
        // Commit once. A stop after the atomic publish can cancel the reveal, never trigger another write.
        let span = self
            .ctx
            .tracer
            .start(names::DRIVER_ACTION)
            .utterance(self.utterance)
            .agent(self.name());
        let result = prepared.create_guarded(&content, allowed.clone()).await;
        span.attr("action", json!("new_text"))
            .attr("ok", json!(result.is_ok()))
            .end();
        let saved = result.map_err(|err| match err {
            crate::files::TextFailure::Interrupted => interrupted(),
            _ => StepOutcome::Failed(err.to_string()),
        })?;
        // Retire the countdown and its source target together. Opening a path
        // gives us no window identity, and another file can have the same title.
        self.shared.board(|b| {
            if b.generation == line.generation
                && let Some(agent) = b.status.agents.iter_mut().find(|a| a.name == line.agent)
                && let Some(step) = agent.steps.get_mut(line.idx)
            {
                agent.win = None;
                agent.app.clear();
                agent.title.clear();
                if agent.state == AgentState::Confirm {
                    agent.state = AgentState::Working;
                }
                step.status = StepStatus::Done;
                step.text = format!("Saved {label}");
                b.status
                    .progress
                    .insert(line.agent.clone(), Progress::FileSaved);
            }
        });
        self.ctx.undo.lock().await.record_new_file();
        self.ctx.tracer.mark(
            names::VERIFY,
            Some(self.utterance),
            Some(self.name()),
            json!({"changed":true,"passed":true}),
        );
        if self.open_mode == OpenMode::Visible
            && self.cfg.drive.max_actions
                > if matches!(req.body, Body::Year(_)) {
                    2
                } else {
                    1
                }
            && allowed()
            && let Some(opener) = &self.shared.opener
            && step::preview_open(
                &self.ctx,
                self.utterance,
                &copy::file_label(&req.name, Some("TextEdit")),
            )
            .await
            && allowed()
        {
            let Some(_pinned) = saved.revalidate().await else {
                return Err(StepOutcome::Blocked(format!(
                    "I saved {label}, but couldn't verify it again. I left it closed."
                )));
            };
            if !allowed() {
                return Ok(StepOutcome::Done {
                    action: ActionKind::Type,
                    label,
                    n: 0,
                    changed: true,
                });
            }
            let span = self
                .ctx
                .tracer
                .start(names::DRIVER_ACTION)
                .utterance(self.utterance)
                .agent(self.name());
            let shown = opener
                .open_file(&path, Some("TextEdit"), OpenMode::Visible)
                .await
                .is_ok();
            span.attr("action", json!("open"))
                .attr("ok", json!(shown))
                .end();
            if !shown {
                *lock(&self.cant_tell) = Some(bar_problem(
                    self.name(),
                    &format!("Saved {label}. I couldn't show it in TextEdit."),
                ));
            }
        }
        // finish() restores idle/listening. The shell briefly retains the last
        // action there, without keeping a Stop button or replaying it next turn.
        if self.task.is_none() && allowed() && lock(&self.cant_tell).is_none() {
            self.ui.send(CoreMsg::Bar(BarState {
                button: None,
                ..bar_driving(self.name(), &format!("Saved {}", req.name))
            }));
        }
        Ok(StepOutcome::Done {
            action: ActionKind::Type,
            label,
            n: 0,
            changed: true,
        })
    }
}
