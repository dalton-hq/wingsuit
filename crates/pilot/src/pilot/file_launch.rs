//! File follow-ups use one verified document window. An app name, a tab
//! title, or the window that happened to be in front cannot identify a file.
use super::*;
use crate::files::FileRequest;
use crate::ui::bar_driving;

fn unclear() -> StepOutcome {
    StepOutcome::Waiting(
        "Which file should I use? Open one copy or give me the full filename.".into(),
    )
}

fn target<'a>(
    windows: &'a [WindowInfo],
    file: &FileRequest,
    viewer: Option<&str>,
    filename: Option<&str>,
    cfg: &PilotConfig,
) -> Result<Option<&'a WindowInfo>, StepOutcome> {
    let mut found = None;
    for w in windows {
        // Only a recognized document viewer with the expected bundle ID can
        // prove ownership. A browser or chat can show the exact same title.
        let Some(app) = files::known_app(&w.app_name.to_ascii_lowercase()) else {
            continue;
        };
        if viewer.is_some_and(|v| v != app)
            || !files::bundle_id(app).is_some_and(|id| id.eq_ignore_ascii_case(&w.bundle_id))
        {
            continue;
        }
        let name = w.title.split(" — ").next().unwrap_or("").trim();
        if filename.is_some_and(|n| n != name) || !files::exact_name(name, file) {
            continue;
        }
        if !cfg.blackout_list().allows(&w.bundle_id) {
            return Err(StepOutcome::Blocked(copy::blackout(app)));
        }
        if !sysprompt::usable(w) || found.replace(w).is_some() {
            return Err(unclear());
        }
    }
    Ok(found)
}

impl Turn {
    pub(super) async fn file_goal(&self, file: &FileRequest) {
        if self.gated && !self.for_me().await {
            return;
        }
        // The file open or the exact window raise owns presentation.
        lock(&self.requested_app).take();
        let line = self.begin_open(files::RULE).await;
        match self.file_start(file).await {
            Ok(win) => {
                self.shared.set_line(
                    &line,
                    StepStatus::Done,
                    Some(copy::step_text(ActionKind::Open, &win.title)),
                    None,
                );
                let out = self.drive_goal(self.text.clone(), Some(win)).await;
                self.finish(Some(&out));
            }
            Err(out) => {
                self.show_unresolved(&out);
                self.end_open(line, out);
            }
        }
    }

    async fn file_start(&self, file: &FileRequest) -> Result<WindowInfo, StepOutcome> {
        let viewer = match &file.app {
            Some(said) => {
                let app = files::known_app(said).ok_or_else(unclear)?;
                if files::bundle_id(app).is_some_and(|id| !self.cfg.blackout_list().allows(id)) {
                    return Err(StepOutcome::Blocked(copy::blackout(app)));
                }
                Some(app)
            }
            None => None,
        };
        let current = || async {
            list_windows(&self.shared, self.cancel())
                .await
                .map_err(|e| match e {
                    Some(err) => StepOutcome::Failed(err.to_string()),
                    None => StepOutcome::Cancelled,
                })
        };
        let before = current().await?;
        let existing = target(&before, file, viewer, None, &self.cfg)?;
        if self.cfg.dry_run {
            return Err(StepOutcome::WouldDo {
                action: ActionKind::Open,
                label: copy::file_label(&file.said, viewer),
                n: 0,
            });
        }
        if self.ctx.llm.is_none() && drive::local_document(&self.text).is_none() {
            return Err(StepOutcome::Failed(copy::DRIVE_NO_MODEL.into()));
        }
        if let Some(win) = existing {
            // The title doesn't prove the folder. A second open can return
            // before a different document with the same basename appears.
            if file.folder.is_some() {
                return Err(StepOutcome::Waiting(
                    "A file with that name is already open. Close it so I can open the copy in that folder.".into(),
                ));
            }
            if self.open_mode == OpenMode::Visible {
                if !matches!(
                    self.shared
                        .agents
                        .acquire(self.name(), win.win, self.cancel(), |_| {})
                        .await,
                    Leased::Yes
                ) || !self.checkpoint().await
                {
                    return Err(StepOutcome::Cancelled);
                }
                let text = copy::step_text(ActionKind::Open, &win.title);
                self.ui.send(CoreMsg::Bar(bar_driving(self.name(), &text)));
                self.shared
                    .opener
                    .as_ref()
                    .ok_or_else(unclear)?
                    .show_window(win)
                    .await
                    .map_err(|_| StepOutcome::Failed(copy::file_failed(&file.said)))?;
            }
            let list = current().await?;
            return target(&list, file, viewer, None, &self.cfg)?
                .filter(|w| {
                    w.win == win.win && w.bundle_id == win.bundle_id && w.title == win.title
                })
                .cloned()
                .ok_or_else(unclear);
        }

        // Opening a path authorizes exactly that file. Never substitute the newest
        // result or search another folder if the requested folder was unavailable.
        let files = self.shared.files.as_deref().ok_or_else(unclear)?;
        let opener = self.shared.opener.as_ref().ok_or_else(unclear)?;
        let selection = tokio::select! {
            biased;
            () = self.cancel().cancelled() => return Err(StepOutcome::Cancelled),
            result = files::follow_up_target(files, file) => result.map_err(|msg| StepOutcome::Waiting(msg.into()))?,
        };
        let name = selection
            .path
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(unclear)?;
        if !self
            .preview_launch(&copy::file_label(name, viewer), || {
                copy::file_label("a file", viewer)
            })
            .await
        {
            return Err(StepOutcome::Cancelled);
        }
        let ready = tokio::select! {
            biased;
            () = self.cancel().cancelled() => return Err(StepOutcome::Cancelled),
            ready = selection.ready() => ready,
        };
        if self.cancel().is_cancelled() || self.ctx.gate.is_paused() {
            return Err(StepOutcome::Cancelled);
        }
        if !ready {
            return Err(StepOutcome::Waiting(files::FILE_CHANGED.into()));
        }
        let span = self
            .ctx
            .tracer
            .start(names::DRIVER_ACTION)
            .utterance(self.utterance)
            .agent(self.name());
        let result = opener
            .open_file(&selection.path, viewer, self.open_mode)
            .await;
        span.attr("action", json!("open"))
            .attr("ok", json!(result.is_ok()))
            .end();
        result.map_err(|_| StepOutcome::Failed(copy::file_failed(name)))?;
        *lock(&self.shared.dictated) = None;
        let deadline = drive::Deadline::new(&self.ctx.gate, OPEN_WAIT);
        let mut delay = 40;
        loop {
            if !self.checkpoint().await {
                return Err(StepOutcome::Cancelled);
            }
            let list = current().await?;
            if let Some(win) = target(&list, file, viewer, Some(name), &self.cfg)? {
                return Ok(win.clone());
            }
            if deadline.passed() {
                return Err(unclear());
            }
            tokio::select! {
                biased;
                () = self.cancel().cancelled() => return Err(StepOutcome::Cancelled),
                () = sleep(Duration::from_millis(delay)) => {}
            }
            delay = (delay * 2).min(350);
        }
    }
}
