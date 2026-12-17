//! Bind an explicit launch to its app before the planner can observe a window.
//! A closed, minimized, or still-launching app never means "use the front app".
use super::*;

/// Keep an early launch when the final transcript only adds polite words.
/// Compare whole commands so an app correction or a new action still runs.
pub(super) fn same_open(fired: &Fired, text: &str) -> bool {
    matches!(
        fired.outcome,
        StepOutcome::Done {
            action: ActionKind::Open,
            ..
        }
    ) && command_key(&crate::text::unfilled(&fired.key))
        == command_key(&crate::text::unfilled(text))
}

/// "Open the blue swatch pic and save it as…" still describes a file.
pub(super) fn request(text: &str) -> Option<String> {
    drive::requested_app(text).filter(|name| files::explicit(&format!("open {name}")).is_none())
}

/// Keep the entire edit, including Save, together. Only the final independent
/// launch can be split off. A command inside dictated text is never a launch.
pub(super) fn after_edit(text: &str) -> Option<(drive::LocalDocument, drive::LaunchAfterSave)> {
    let job = drive::launch_after_save(text)?;
    let doc = drive::local_edit(&job.edit).filter(drive::LocalDocument::named)?;
    Some((doc, job))
}

/// Check known private names even with no running window. The user's configured
/// bundle list decides, including when they explicitly allow a sensitive app.
pub(super) fn blocked(name: &str, windows: &[WindowInfo], cfg: &PilotConfig) -> Option<String> {
    let blackout = cfg.blackout_list();
    let named = |app: &str| step::names_an_app(&[app.to_owned()], name);
    for w in windows {
        if !blackout.allows(&w.bundle_id) && named(&w.app_name) {
            return Some(copy::blackout(&w.app_name));
        }
    }
    for app in [
        "1Password",
        "1Password 7",
        "1Password 7 - Password Manager",
        "Passwords",
        "Bitwarden",
        "Keychain Access",
    ] {
        if (named(app) || (app == "Keychain Access" && named("keychain")))
            && files::bundle_id(app).is_some_and(|id| !blackout.allows(id))
        {
            return Some(copy::blackout(app));
        }
    }
    if files::bundle_id(name).is_some_and(|id| !blackout.allows(id)) {
        return Some(copy::blackout(name));
    }
    None
}

impl Turn {
    /// Record two independent results on the same task. Never let an app
    /// opening mask an uncertain edit or a failed Save in the first window.
    pub(super) async fn edit_then_launch(
        &mut self,
        doc: drive::LocalDocument,
        job: drive::LaunchAfterSave,
        windows: &[WindowInfo],
    ) {
        if let Some(text) = blocked(&job.name, windows, &self.cfg) {
            let out = self.drive_blocked(text);
            self.finish(Some(&out));
            return;
        }
        let start = self
            .named_document(&doc, windows)
            .await
            .filter(drive::edit::plain);
        self.text = job.edit;
        let out = self.drive_goal(self.text.clone(), start).await;
        if !matches!(out, StepOutcome::Done { .. } | StepOutcome::WouldDo { .. }) {
            self.finish(Some(&out));
            return;
        }
        self.text = job.launch;
        if job.background {
            self.open_mode = OpenMode::Background;
        }
        if self.open_mode == OpenMode::Visible {
            *lock(&self.requested_app) = Some(job.name.clone());
        }
        // The document work may have taken long enough for app windows to change.
        match list_windows(&self.shared, self.cancel()).await {
            Ok(now) => self.native_launch(&job.name, &now, None, false).await,
            Err(None) => {}
            Err(Some(err)) => {
                let out = self.drive_blocked(err.to_string());
                self.finish(Some(&out));
            }
        }
    }

    /// A warm goal can start without a launch step. Give it the same
    /// cancellable preview and reveal only the window we are about to use.
    async fn present_existing(&self, win: &WindowInfo) -> Result<(), StepOutcome> {
        if self.open_mode != OpenMode::Visible || self.ui.group().is_some() {
            return Ok(());
        }
        let Some(opener) = self.shared.opener.as_ref() else {
            return Ok(());
        };
        if !self.take_requested_app(&win.app_name) {
            return Ok(());
        }
        if win.focused {
            return Ok(());
        }
        let missing = || StepOutcome::Waiting(copy::WHICH_WINDOW.into());
        if win.title.trim().is_empty() {
            return Err(missing());
        }
        if !matches!(
            self.shared
                .agents
                .acquire(self.name(), win.win, self.cancel(), |_| {})
                .await,
            Leased::Yes
        ) || !step::preview_open(&self.ctx, self.utterance, &win.app_name).await
        {
            return Err(StepOutcome::Cancelled);
        }
        let windows = list_windows(&self.shared, self.cancel())
            .await
            .map_err(|_| missing())?;
        if !drive::edit::leased(&self.ctx, win.win)
            || self.ctx.gate.is_paused()
            || !windows.iter().any(|w| {
                w.win == win.win
                    && w.title == win.title
                    && w.bundle_id == win.bundle_id
                    && w.app_name == win.app_name
                    && sysprompt::usable(w)
            })
        {
            return Err(missing());
        }
        let span = self
            .ctx
            .tracer
            .start(names::DRIVER_ACTION)
            .utterance(self.utterance)
            .agent(self.name());
        let result = tokio::select! {
            biased;
            () = self.cancel().cancelled() => return Err(StepOutcome::Cancelled),
            result = opener.show_window(win) => result,
        };
        span.attr("action", json!("open"))
            .attr("reused", json!(true))
            .attr("ok", json!(result.is_ok()))
            .end();
        result.map_err(|_| {
            StepOutcome::Failed(format!(
                "I couldn't bring that {} window forward, so I stopped.",
                win.app_name
            ))
        })
    }

    pub(super) async fn native_launch(
        &self,
        name: &str,
        windows: &[WindowInfo],
        fired: Option<&Fired>,
        goal: bool,
    ) {
        let out = match self.native_start(name, windows, fired, goal).await {
            Ok(win) if goal => self.drive_goal(self.text.clone(), Some(win)).await,
            result => {
                let out = match result {
                    Ok(win) => {
                        self.reveal_app(&win.app_name, Some(&win)).await;
                        StepOutcome::Done {
                            action: ActionKind::Open,
                            label: win.app_name,
                            n: 0,
                            changed: true,
                        }
                    }
                    Err(out) => out,
                };
                self.show_unresolved(&out);
                self.shared
                    .push_outcome(self.task.as_deref(), &self.text, &out);
                out
            }
        };
        self.finish(Some(&out));
    }

    pub(super) async fn native_start(
        &self,
        name: &str,
        windows: &[WindowInfo],
        fired: Option<&Fired>,
        goal: bool,
    ) -> Result<WindowInfo, StepOutcome> {
        if goal && self.ctx.llm.is_none() {
            return Err(StepOutcome::Failed(copy::DRIVE_NO_MODEL.into()));
        }
        let missing = || StepOutcome::Waiting(copy::WHICH_WINDOW.into());
        let probe = fired.and_then(|f| match &f.outcome {
            StepOutcome::Done {
                action: ActionKind::Open,
                label,
                ..
            } if step::names_an_app(std::slice::from_ref(label), name) => {
                Some(OpenedApp::from_step(label, f.opened.clone()))
            }
            _ => None,
        });
        let app = if let Some(probe) = &probe {
            probe.app.clone()
        } else if let Some(w) = windows
            .iter()
            .find(|w| w.app_name.eq_ignore_ascii_case(name))
        {
            w.app_name.clone()
        } else {
            let mut apps = tokio::select! {
                biased;
                () = self.cancel().cancelled() => return Err(StepOutcome::Cancelled),
                apps = self.ctx.driver.list_apps() => apps.unwrap_or_default(),
            };
            apps.extend(windows.iter().map(|w| w.app_name.clone()));
            apps.sort_unstable();
            apps.dedup();
            step::app_by_rule(&apps, name)
                .filter(|app| step::names_an_app(std::slice::from_ref(app), name))
                .ok_or_else(missing)?
        };
        if let Some(text) = blocked(&app, windows, &self.cfg) {
            return Err(StepOutcome::Blocked(text));
        }
        if sysprompt::PROMPT_APPS
            .iter()
            .chain(&sysprompt::CHROME_APPS)
            .any(|n| n.eq_ignore_ascii_case(&app))
        {
            return Err(missing());
        }
        let opened = if let Some(probe) = probe {
            // A partial can land seconds before the final. Its window ID is
            // evidence of a launch, never evidence that the same app owns it now.
            if let Some(old) = probe.win.as_ref().filter(|w| w.on_screen) {
                return windows
                    .iter()
                    .find(|w| {
                        w.win == old.win
                            && w.bundle_id == old.bundle_id
                            && probe.is_named(&w.app_name)
                            && sysprompt::usable(w)
                    })
                    .cloned()
                    .ok_or_else(missing);
            }
            probe
        } else if let Some(front) = front_window(windows, &app) {
            if !sysprompt::usable(front) {
                return Err(missing());
            }
            self.present_existing(front).await?;
            return Ok(front.clone());
        } else if self.cfg.dry_run {
            return Err(StepOutcome::WouldDo {
                action: ActionKind::Open,
                label: app,
                n: 0,
            });
        } else if let Some(hidden) = windows
            .iter()
            .find(|w| w.app_name.eq_ignore_ascii_case(&app))
        {
            if self.open_mode != OpenMode::Visible
                || sysprompt::is_prompt(hidden)
                || sysprompt::is_chrome(hidden)
            {
                return Err(StepOutcome::Waiting(copy::no_window(&app)));
            }
            if !step::preview_open(&self.ctx, self.utterance, &app).await {
                return Err(StepOutcome::Cancelled);
            }
            self.reveal_app(&app, Some(hidden)).await;
            OpenedApp::from_step(&app, Some(hidden.clone()))
        } else {
            let text = copy::step_text(ActionKind::Open, &app);
            let line = self
                .shared
                .push_line(self.name(), &text, StepStatus::Active);
            if !step::preview_open(&self.ctx, self.utterance, &app).await {
                self.shared.set_line(&line, StepStatus::Failed, None, None);
                return Err(StepOutcome::Cancelled);
            }
            // An app launch has no target element or window. As for open_file, show
            // it on the bar without leasing or drawing on an unrelated window.
            let span = self
                .ctx
                .tracer
                .start(names::DRIVER_ACTION)
                .utterance(self.utterance)
                .agent(self.name());
            let result = self.ctx.driver.open_app(&self.ctx.session, &app).await;
            span.attr("action", json!("open"))
                .attr("ok", json!(result.is_ok()))
                .end();
            let status = if result.is_ok() {
                StepStatus::Done
            } else {
                StepStatus::Failed
            };
            self.shared.set_line(&line, status, None, None);
            let win = result.map_err(|_| StepOutcome::Failed(copy::didnt_open(&app)))?;
            *lock(&self.shared.dictated) = None;
            OpenedApp::from_step(&app, Some(win))
        };
        let win = if let Some(win) = opened.win.as_ref().filter(|w| w.on_screen) {
            win.clone()
        } else {
            self.opened_window(&opened).await?
        };
        if !self.cfg.blackout_list().allows(&win.bundle_id) {
            return Err(StepOutcome::Blocked(copy::blackout(&app)));
        }
        if !sysprompt::usable(&win)
            || !opened.is_named(&win.app_name)
            || opened
                .win
                .as_ref()
                .is_some_and(|w| w.win.pid > 0 && w.win.pid != win.win.pid)
        {
            return Err(missing());
        }
        Ok(win)
    }
}
