//! Resolve a new goal from the user's words alone. Explicit, local destinations keep their fast
//! paths. Model guesses never pick a foreground window: when the user's words point at what is
//! already in front of them, the task loop starts in the window it would start in anyway. Once
//! a found page is open and verified, the task loop works it, pinned to that page.
use super::*;
use crate::drive::destination::{self, Intent, Resolution};

const CONTEXT_TTL: Duration = Duration::from_secs(150);

struct Active {
    /// Direct address opens perform no desktop lookup. Only the currently
    /// focused, exactly matching browser page may claim the first follow-up.
    win: Option<WindowRef>,
    plan: destination::Plan,
    /// The page at its last verified address. A follow-up resumes only on it.
    page: web::WebRequest,
}

/// The user's goal survives a clarification, a recoverable failure, or
/// a request to keep working. Do not retain the previous model's page
/// description. Reobserve the exact document before any new decision.
pub(super) struct Recent {
    request: String,
    replies: Vec<String>,
    browser: web::Browser,
    active: Option<Active>,
    pending_count: Option<destination::Plan>,
    question: Option<String>,
    shell: watch::Receiver<bool>,
    pub(super) until: Instant,
}

fn repeat_answer(text: &str) -> Option<usize> {
    let text = words(text);
    match text.strip_suffix(" times").unwrap_or(&text) {
        "once" => Some(1),
        "twice" => Some(2),
        "ten" => Some(10),
        plain => match parse_answer(plain) {
            Some(AskReply::Choice(n @ 1..=10)) => Some(n as usize),
            _ => None,
        },
    }
}

impl Recent {
    fn live(&self) -> bool {
        Instant::now() < self.until
            && *self.shell.borrow()
            && !self.shell.has_changed().unwrap_or(true)
    }

    pub(super) fn hold_probe(&self, text: &str) -> bool {
        self.live() && (self.question.is_some() || self.accepts(text))
    }

    fn address_reply(&self, text: &str) -> bool {
        self.active.is_none()
            && self.pending_count.is_none()
            && self.question.is_some()
            && !text.contains(char::is_whitespace)
            && (text.contains("://") || text.trim_end_matches(['.', ',', '!']).contains('.'))
    }

    pub(super) fn accepts(&self, text: &str) -> bool {
        // Displaying a page completes an open-only request. It can be the
        // subject of a new instruction, but there are no steps to resume.
        if is_resume(text)
            && self
                .active
                .as_ref()
                .is_some_and(|a| a.plan.intent == Intent::Open)
        {
            return false;
        }
        if self.live()
            && self.question.is_some()
            && (self.address_reply(text)
                || (self.pending_count.is_some()
                    && text.split_whitespace().count() <= 3
                    && (repeat_answer(text).is_some() || text.chars().all(|c| c.is_ascii_digit())))
                || (text.len() <= 2 && text.chars().all(|c| c.is_ascii_digit())))
        {
            return true;
        }
        if !self.live()
            || text.len() > 220
            || crate::sources::confidential(text)
            || names_source(text)
            || crate::teach::is_how_to(text)
            || !text.chars().all(|ch| {
                ch.is_alphabetic()
                    || ch.is_whitespace()
                    || matches!(ch, '-' | ',' | '.' | '!' | '?' | '\'' | '’')
            })
        {
            return false;
        }
        let plain = words(text);
        let parts: Vec<_> = plain.split_whitespace().collect();
        let Some(&first) = parts.first() else {
            return false;
        };
        if parts.len() > 18
            || parts.iter().any(|s| {
                matches!(
                    *s,
                    "my" | "our"
                        | "password"
                        | "file"
                        | "document"
                        | "folder"
                        | "email"
                        | "clipboard"
                        | "address"
                        | "private"
                        | "send"
                        | "delete"
                        | "pay"
                        | "post"
                        | "type"
                        | "write"
                        | "paste"
                        | "don't"
                        | "stop"
                        | "no"
                        | "cancel"
                        | "never"
                        | "not"
                )
            })
        {
            return false;
        }
        let resume = matches!(
            plain.as_str(),
            "continue"
                | "go ahead"
                | "go on"
                | "keep going"
                | "resume"
                | "again"
                | "try again"
                | "do it"
                | "do that"
                | "one more"
                | "another one"
        );
        if resume
            || [
                "keep going ",
                "go on ",
                "continue ",
                "try again ",
                "carry on ",
            ]
            .iter()
            .any(|p| plain.starts_with(p))
        {
            return !parts.iter().any(|word| {
                matches!(
                    *word,
                    "open" | "launch" | "visit" | "navigate" | "switch" | "close"
                )
            });
        }
        // An imperative with its own destination ("play music in …") must
        // compete as a new request. A bare verb or a pronoun refers back.
        if matches!(
            first,
            "play"
                | "finish"
                | "complete"
                | "start"
                | "win"
                | "solve"
                | "beat"
                | "run"
                | "proceed"
                | "retry"
        ) {
            return matches!(
                &parts[1..],
                [] | ["it" | "that" | "this" | "again" | "please" | "now"]
                    | ["it", "again" | "please" | "now"]
                    | ["for", "me"]
            );
        }
        if crate::spans::COMMAND_VERBS.contains(&first)
            || destination::possible(text)
            || web::parse(text).is_some()
            || plain.contains('.')
        {
            return false;
        }
        if self.question.is_some() {
            return parts.len() <= 8;
        }
        // A short correction repeating a distinctive part of the requested
        // service can refine a failed lookup, even without a question.
        let previous = words(&self.request);
        self.active.is_none()
            && parts.len() <= 5
            && parts.iter().any(|s| {
                s.len() >= 5
                    && !crate::spans::COMMAND_VERBS.contains(s)
                    && previous.split_whitespace().any(|p| p == *s)
            })
    }

    fn goal(&self) -> String {
        let mut text = self.request.clone();
        for response in &self.replies {
            text.push('\n');
            text.push_str(response);
        }
        text
    }

    /// Keeps a reply or a correction for the next run, with the first clarification and the
    /// latest four.
    fn remember(&mut self, reply: String) {
        if self.replies.len() >= 5 {
            self.replies.remove(1);
        }
        self.replies.push(reply);
    }

    /// Words the user said over the task loop stay part of the goal for the next run.
    fn keep_added(&mut self, added: Vec<String>) {
        for said in added {
            self.remember(format!("They added: {said}"));
        }
    }
}

impl Turn {
    pub(super) fn remember_open(&self, page: &web::WebRequest, browser: Option<web::Browser>) {
        let Some(browser) = browser else {
            return;
        };
        if self.task.is_some()
            || self.open_mode != OpenMode::Visible
            || self.ctx.llm.is_none()
            || self.cancel().is_cancelled()
            || !self.cfg.blackout_list().allows(browser.bundle_id())
            || !page.url.starts_with("https://")
            || crate::sources::confidential(&page.url)
            || self
                .ctx
                .typed_secrets()
                .iter()
                .any(|s| !s.is_empty() && page.url.contains(s))
        {
            return;
        }
        // The original URL is used solely for identity, never model input.
        let request = "Use the website I opened.";
        let Some(Resolution::Ready(mut plan)) =
            destination::at_address(request, browser, &page.url)
        else {
            return;
        };
        plan.intent = Intent::Open;
        let Some(page) = plan.pages.pop() else {
            return;
        };
        *lock(&self.shared.recent_web) = Some(Recent {
            request: request.into(),
            browser,
            active: Some(Active {
                win: None,
                plan,
                page,
            }),
            replies: Vec::new(),
            question: None,
            pending_count: None,
            shell: self.shared.shell.subscribe(),
            until: Instant::now() + CONTEXT_TTL,
        });
    }

    pub(super) async fn external_goal(&self) -> bool {
        if self.shared.opener.is_none()
            || !destination::possible(&self.text)
            || lock(&self.shared.fired)
                .get(&self.utterance)
                .is_some_and(|fired| native_launch::same_open(fired, &self.text))
        {
            return false;
        }
        let browser = web::browser_goal(&self.text);
        let request = browser
            .as_ref()
            .map_or(self.text.as_str(), |(_, words)| words);
        let explicit = destination::needs_plan(request);
        if (!explicit && !destination::unresolved_name(&self.text))
            || names_source(request)
            || (self.shared.needs_source() && follows_missing_source(request))
            || (browser.is_some()
                && (web::parse(&self.text).is_some() || drive::web_target(&self.text).is_some()))
        {
            return false;
        }
        if let Some(name) = native_launch::request(request) {
            // A running application can be absent from the installed-app
            // catalog. Match names locally, without reading a window's contents.
            let (apps, windows) = tokio::select! {
                biased;
                ()=self.cancel().cancelled()=>return true,
                metadata=async { tokio::join!(self.ctx.driver.list_apps(), self.ctx.driver.list_windows()) }=>metadata,
            };
            let (mut apps, windows) = match (apps, windows) {
                (Ok(apps), Ok(windows)) => (apps, windows),
                (Err(e), _) | (_, Err(e)) => {
                    if !self.gated {
                        let out = StepOutcome::Failed(e.to_string());
                        self.shared
                            .push_outcome(self.task.as_deref(), &self.text, &out);
                        self.finish(Some(&out));
                    }
                    return true;
                }
            };
            apps.extend(windows.iter().map(|w| w.app_name.clone()));
            if step::names_an_app(&apps, &name)
                || native_launch::blocked(&name, &windows, &self.cfg).is_some()
            {
                return false;
            }
            if !explicit {
                let first =
                    drive::joined_clauses(&self.text).map_or(self.text.as_str(), |(head, _)| head);
                let local = tokio::select! {
                    biased;
                    ()=self.cancel().cancelled()=>return true,
                    plan=self.shared.file_to_open(first, &self.cfg)=>plan,
                };
                if local.is_some() {
                    return false;
                }
            }
        }
        if self.gated && !self.addressed_by_voice(&[]).await {
            return true;
        }
        self.run_goal(Recent {
            request: self.text.clone(),
            replies: Vec::new(),
            browser: browser.map_or(web::Browser::Safari, |(browser, _)| browser),
            active: None,
            pending_count: None,
            question: None,
            shell: self.shared.shell.subscribe(),
            until: Instant::now(),
        })
        .await
    }

    pub(super) async fn resume_web(&self, recent: Option<Recent>) -> bool {
        let Some(mut recent) = recent.filter(|r| r.accepts(&self.text)) else {
            return false;
        };
        if self.open_mode != OpenMode::Visible
            || self.ctx.llm.is_none()
            || self
                .ctx
                .typed_secrets()
                .iter()
                .any(|s| !s.is_empty() && (self.text.contains(s) || recent.goal().contains(s)))
        {
            return false;
        }
        if self.gated && !self.for_me().await {
            *lock(&self.shared.recent_web) = Some(recent);
            return true;
        }
        // An address or a count still has to be read against its question, before any page.
        let question = if recent.address_reply(&self.text) || recent.pending_count.is_some() {
            recent.question.clone()
        } else {
            recent.question.take()
        };
        // The goal reads the way the task loop's own replies and corrections read.
        let reply = match question {
            Some(question) => format!("You asked: {question}\nThey answered: {}", self.text),
            None => format!("They added: {}", self.text),
        };
        recent.remember(reply);
        if let Some(bound) = &mut recent.active
            && bound.plan.intent == Intent::Open
        {
            // The page alone was the request. These words are the work to do on it.
            bound.plan.intent = Intent::Act;
        }
        self.run_goal(recent).await
    }

    async fn run_goal(&self, recent: Recent) -> bool {
        self.run_bound_goal(recent, None).await
    }

    async fn run_bound_goal(&self, mut recent: Recent, bound_window: Option<WindowInfo>) -> bool {
        let resumed = !recent.replies.is_empty();
        let bound = recent.active.is_some();
        lock(&self.shared.fired).remove(&self.utterance);
        if self.task.is_none() {
            *lock(&self.shared.drive_ask) = None;
        }
        lock(&self.requested_app).take();
        let mut opening = Some(self.begin_open(web::RULE).await);
        let result = tokio::select! {
            biased;
            ()=self.cancel().cancelled()=>StepOutcome::Cancelled,
            out=self.resolve_and_drive(&mut recent, &mut opening, bound_window)=>out,
        };
        let end = match &result {
            StepOutcome::Answered { .. } => "answered",
            StepOutcome::Done { .. } => "done",
            StepOutcome::Question(_) => "question",
            StepOutcome::Waiting(_) => "waiting",
            StepOutcome::Cancelled => "cancelled",
            StepOutcome::Blocked(_) => "blocked",
            StepOutcome::WouldDo { .. } => "preview",
            _ => "failed",
        };
        self.ctx.tracer.mark(names::DECIDE_RULE,Some(self.utterance),Some(self.name()),
            json!({"rule":"web.end","status":end,"resumed":resumed,"bound":bound,"client":self.task.is_some()}));
        if self.task.is_none()
            && self.open_mode == OpenMode::Visible
            && !self.cancel().is_cancelled()
            && !recent.shell.has_changed().unwrap_or(true)
            && matches!(
                &result,
                StepOutcome::Question(_)
                    | StepOutcome::Answered { .. }
                    | StepOutcome::Done { .. }
                    | StepOutcome::Failed(_)
            )
        {
            if let StepOutcome::Question(text) = &result {
                recent.question = Some(text.chars().take(260).collect());
            }
            recent.until = Instant::now() + CONTEXT_TTL;
            *lock(&self.shared.recent_web) = Some(recent);
        }
        let status = match &result {
            StepOutcome::Question(text) | StepOutcome::Waiting(text) => {
                self.ui.send(CoreMsg::Bar(bar_waiting(self.name(), text)));
                StepStatus::Question
            }
            StepOutcome::Answered { text } => {
                *lock(&self.cant_tell) = Some(bar_answer(self.name(), text));
                StepStatus::Done
            }
            StepOutcome::WouldDo { .. } | StepOutcome::Done { .. } => StepStatus::Done,
            StepOutcome::Failed(text) | StepOutcome::Blocked(text) => {
                self.ui.send(CoreMsg::Bar(bar_problem(self.name(), text)));
                StepStatus::Failed
            }
            _ => StepStatus::Failed,
        };
        // Once the page has been verified, a later blocker belongs to a
        // different step. Keep the full explanation in the transient bar.
        if let Some(line) = opening {
            self.shared.set_line(&line, status, None, None);
        }
        self.shared
            .push_outcome(self.task.as_deref(), &self.text, &result);
        self.finish(Some(&result));
        true
    }

    /// The window the user's words pointed at ("the game on the screen"): the one in front, if a
    /// task may work there. Only on the user's own request, and never a window on the blackout
    /// list, a prompt, Wingsuit's own, a confidential one or a private one.
    /// The window the words mean when they point at something already open: the app or
    /// document they name, wherever it sits, else the focused window. A blackout app in front
    /// with no app named still means nothing here.
    async fn window_for_here(&self, words: &str) -> Option<WindowInfo> {
        if self.task.is_some() {
            return None;
        }
        let windows = tokio::select! {
            biased;
            () = self.cancel().cancelled() => return None,
            windows = self.ctx.driver.visible_windows() => windows.ok()?,
        };
        start_window(&windows, &[as_command(words)], &self.cfg)
            .or_else(|| front_usable(&windows, &self.cfg))
            .filter(|win| task_input::eligible(win, &self.cfg))
    }

    /// The user's words point at what the window in front already shows: the task loop works it
    /// there, as it would a request with no destination.
    async fn drive_here(
        &self,
        goal: &drive::Goal,
        win: &WindowInfo,
        opening: &mut Option<LineRef>,
    ) -> StepOutcome {
        self.ctx.tracer.mark(
            names::DECIDE_RULE,
            Some(self.utterance),
            Some(self.name()),
            json!({"rule": "web.here"}),
        );
        if let Some(line) = opening.take() {
            self.shared.set_line(
                &line,
                StepStatus::Done,
                Some(format!("Use {}", win.app_name)),
                None,
            );
        }
        self.drive_in(goal, win).await
    }

    async fn resolve_and_drive(
        &self,
        recent: &mut Recent,
        opening: &mut Option<LineRef>,
        bound_window: Option<WindowInfo>,
    ) -> StepOutcome {
        let mut verified_page = || {
            if let Some(line) = opening.take() {
                self.shared.set_line(
                    &line,
                    StepStatus::Done,
                    Some("Check the web page".into()),
                    None,
                );
            }
        };
        let browser = recent.browser;
        if !self.cfg.blackout_list().allows(browser.bundle_id()) {
            return StepOutcome::Blocked(copy::blackout(browser.name()));
        }
        let note = |s: &str| {
            self.ui
                .send(CoreMsg::Bar(crate::ui::bar_driving(self.name(), s)))
        };
        let mut goal = drive::Goal {
            utterance: self.utterance,
            text: recent.goal(),
        };
        if let Some(active) = &mut recent.active {
            note("Checking the same page…");
            let win = match bound_window {
                Some(win) => win,
                None => match self.resume_window(active, browser).await {
                    Ok(win) => win,
                    Err(out) => return out,
                },
            };
            verified_page();
            active.win = Some(win.win);
            let (driven, added) = self.drive_on_page(&goal, &win, active.page.clone()).await;
            if let Some(page) = driven.page.clone()
                && driven.win.win == win.win
            {
                active.page = page;
            }
            recent.keep_added(added);
            return driven.outcome(&goal);
        }
        let resolution = if recent.pending_count.is_some() {
            let Some(n) = repeat_answer(&self.text) else {
                return StepOutcome::Question(destination::COUNT_ASK.into());
            };
            let mut plan = recent.pending_count.take().expect("pending count");
            plan.count = n;
            Resolution::Ready(plan)
        } else if recent.address_reply(&self.text) {
            let Some(plan) = destination::at_address(&recent.request, browser, &self.text) else {
                return StepOutcome::Question(destination::SITE_ASK.into());
            };
            plan
        } else {
            note("Finding a site for that…");
            match destination::resolve(
                &self.ctx,
                self.utterance,
                &goal.text,
                &recent.request,
                browser,
            )
            .await
            {
                Ok(plan) => plan,
                Err(out) => return out,
            }
        };
        recent.question = None;
        let plan = match resolution {
            Resolution::Ready(plan) => plan,
            Resolution::Count(plan) => {
                recent.pending_count = Some(plan);
                return StepOutcome::Question(destination::COUNT_ASK.into());
            }
            Resolution::Here => {
                let Some(win) = self.window_for_here(&recent.request).await else {
                    return StepOutcome::Question(copy::NO_MATCH.into());
                };
                return self.drive_here(&goal, &win, opening).await;
            }
        };
        let mut reason = None;
        let mut remaining = plan.pages.clone().into_iter();
        let mut tried = Vec::new();
        let mut retry = recent.replies.is_empty()
            && plan.intent == Intent::Act
            && destination::flexible(&recent.request);
        // At most one extra planning pass. Never switch providers after
        // input, a user question, a mismatched page or an interruption.
        while tried.len() < 4 {
            if !self.checkpoint().await {
                return StepOutcome::Cancelled;
            }
            if remaining.len() == 0 && retry {
                retry = false;
                note("Looking for another way…");
                remaining = match destination::alternatives(
                    &self.ctx,
                    self.utterance,
                    &recent.request,
                    &tried,
                    browser,
                )
                .await
                {
                    Ok(pages) => pages.into_iter(),
                    Err(StepOutcome::Cancelled) => return StepOutcome::Cancelled,
                    Err(_) => break,
                };
            }
            let Some(mut page) = remaining.next() else {
                break;
            };
            if tried.contains(&page) {
                continue;
            }
            if !tried.is_empty()
                && recent.replies.is_empty()
                && plan.choose_method
                && plan.count > 1
                && destination::flexible(&recent.request)
            {
                note("Checking whether the next site supports repeated use…");
                match destination::incompatible_alternative(
                    &self.ctx,
                    self.utterance,
                    &recent.request,
                    &page,
                )
                .await
                {
                    Ok(true) => {
                        self.ctx.tracer.mark(
                            names::DECIDE_RULE,
                            Some(self.utterance),
                            Some(self.name()),
                            json!({"rule":"web.provider_skipped"}),
                        );
                        tried.push(page);
                        reason = Some(
                            "I couldn't find another site that supports that many attempts.".into(),
                        );
                        continue;
                    }
                    Err(StepOutcome::Cancelled) => return StepOutcome::Cancelled,
                    _ => {}
                }
            }
            if !tried.is_empty() {
                note(&format!("Trying {} instead", page.host()));
            }
            tried.push(page.clone());
            let before = match windows_for(
                &self.shared,
                self.cancel(),
                page.browser.map(web::Browser::bundle_id),
            )
            .await
            {
                Ok(w) => w,
                Err(Some(e)) => return StepOutcome::Failed(e.to_string()),
                Err(None) => return StepOutcome::Cancelled,
            };
            let win = match self
                .try_web_start(&page, &before, None, plan.intent == Intent::Act)
                .await
            {
                Ok(Some((win, address))) => {
                    page.url = address;
                    win
                }
                Ok(None) => {
                    reason = Some(copy::DRIVE_PAGE_CHANGED.into());
                    continue;
                }
                Err(out) => return out,
            };
            verified_page();
            if plan.intent == Intent::Open {
                let label = copy::web_label(page.host(), page.browser);
                recent.active = Some(Active {
                    win: Some(win.win),
                    plan,
                    page,
                });
                return StepOutcome::Done {
                    action: ActionKind::Open,
                    label,
                    n: 0,
                    changed: true,
                };
            }
            // The verified page goes to the task loop, pinned: it plans, batches, looks and
            // thinks on it like on any window, and every action checks the address first.
            let (driven, added) = self.drive_on_page(&goal, &win, page.clone()).await;
            // The site cannot do it, and nothing ran on it: the next candidate gets the goal,
            // with what the user added meanwhile. The page's words stay out of the next pick.
            if let drive::DriveEnd::Unsuitable(why) = &driven.end
                && driven.last_action.is_none()
            {
                self.ctx.tracer.mark(
                    names::DECIDE_RULE,
                    Some(self.utterance),
                    Some(self.name()),
                    json!({"rule":"web.unsuitable"}),
                );
                reason = Some(why.clone());
                goal = goal.adding(&added);
                recent.keep_added(added);
                continue;
            }
            let page = driven
                .page
                .clone()
                .filter(|_| driven.win.win == win.win)
                .unwrap_or(page);
            recent.active = Some(Active {
                win: Some(win.win),
                plan,
                page,
            });
            recent.keep_added(added);
            return driven.outcome(&goal);
        }
        StepOutcome::Failed(reason.unwrap_or_else(|| copy::DRIVE_INCOMPLETE.into()))
    }

    async fn resume_window(
        &self,
        active: &Active,
        browser: web::Browser,
    ) -> Result<WindowInfo, StepOutcome> {
        let changed = || {
            StepOutcome::Failed(
                "The original page is no longer in that window. I left the current page alone."
                    .into(),
            )
        };
        let windows = tokio::select! {
            biased;
            () = self.cancel().cancelled() => return Err(StepOutcome::Cancelled),
            result = self.shared.driver.visible_windows() => result,
        }
        .map_err(|err| StepOutcome::Failed(err.to_string()))?;
        let mut matches = windows.into_iter().filter(|w| {
            w.bundle_id == browser.bundle_id()
                && sysprompt::usable(w)
                && active.win.map_or(w.focused, |target| target == w.win)
        });
        let win = matches.next().ok_or_else(changed)?;
        if matches.next().is_some() || web::private_window(&win.title) {
            return Err(changed());
        }
        if !matches!(
            self.shared
                .agents
                .acquire(self.name(), win.win, self.cancel(), |_| {})
                .await,
            Leased::Yes
        ) {
            return Err(changed());
        }
        let snap = self
            .ctx
            .driver
            .page_snapshot(&self.ctx.session, win.win)
            .await
            .map_err(|_| changed())?;
        let page = &active.page;
        if (active.win.is_none() && !snap.info.focused) || !page.matches_exactly(&snap, &win) {
            return Err(changed());
        }
        let opener = self.shared.opener.as_ref().ok_or_else(changed)?;
        let url = web::https_address(&snap, &win).ok_or_else(changed)?;
        let label = copy::web_label(page.host(), Some(browser));
        web::reveal_page(
            &self.ctx,
            opener.as_ref(),
            &win,
            url,
            self.utterance,
            &label,
        )
        .await?;
        Ok(win)
    }
}
