//! The visible Ask field: a one-turn folder question for a named file, and
//! the agent goal for words the phrase rules could not account for.
use super::*;

const WHICH_FOLDER: &str =
    "Which folder is the file in? Reply with its name directly under Home, such as Work.";
const REPLY_TTL: Duration = Duration::from_secs(30);

/// Only a question already displayed *before* submission may get this reply.
/// A dismissal or client change invalidates even a late planner response.
#[derive(Default)]
pub(super) struct Questions {
    generation: u64,
    pending: Option<Question>,
}

struct Question {
    asked_at: u64,
    until: Instant,
    prompt: BarState,
    context: Context,
}

enum Context {
    Open(files::PendingOpen),
}

impl Context {
    fn contains(&self, secret: &str) -> bool {
        match self {
            Self::Open(file) => file.contains(secret),
        }
    }
}

pub(super) struct Submission {
    generation: u64,
    reply: Option<Question>,
    /// When the words were sent ([`wingsuit_proto::clock::now_ns`]).
    t_ns: u64,
}

impl Submission {
    /// Whether the words were sent after `t_ns`.
    pub(super) fn after(&self, t_ns: u64) -> bool {
        self.t_ns > t_ns
    }
}

impl Questions {
    pub(super) fn deadline(&self) -> Option<Instant> {
        self.pending.as_ref().map(|q| q.until)
    }

    fn reset(&mut self) -> Option<Question> {
        self.generation = self.generation.wrapping_add(1);
        self.pending.take()
    }
}

impl Controller {
    pub(super) fn submit_panel_task(&self, source: Source) -> Option<Submission> {
        let mut state = lock(&self.shared.panel_questions);
        let previous = state.reset();
        let Source::UserTask(t_ns) = source else {
            return None;
        };
        let reply = previous.filter(|q| {
            q.asked_at < t_ns
                && Instant::now() < q.until
                && self.shared.shell_attached()
                && lock(&self.shared.last_bar).as_ref() == Some(&q.prompt)
        });
        Some(Submission {
            generation: state.generation,
            reply,
            t_ns,
        })
    }

    pub(super) fn dismiss_panel_question(&self) {
        let pending = lock(&self.shared.panel_questions).reset();
        if let Some(q) = pending
            && !self.user_turn_open()
        {
            self.shared.clear_panel_question(q.prompt, &self.cfg);
        }
    }

    /// Dismissing an idle question also retires its one-turn reply context.
    /// A close during live work only invalidates speculative panel replies.
    /// It cannot answer, cancel, or hide an agent waiting for consent.
    pub(super) fn dismiss_idle_question(&self) {
        self.dismiss_panel_question();
        if self.user_turn_open()
            || self.stopping > 0
            || self.shared.asks.latest().is_some()
            || self.shared.group().is_some()
            || lock(&self.shared.lesson).is_some()
            || !lock(&self.shared.board).status.interactive
        {
            return;
        }
        let Some(prompt) = lock(&self.shared.last_bar).take_if(|bar| {
            bar.kind == BarKind::Waiting
                && bar.button.is_none()
                && bar.countdown_ms.is_none()
                && bar.borrow_id.is_none()
                && bar.text != copy::SCREEN_CONSENT
        }) else {
            return;
        };
        *lock(&self.shared.file_ask) = None;
        *lock(&self.shared.recent_web) = None;
        *lock(&self.shared.missing_source_until) = None;
        *lock(&self.shared.drive_ask) = None;
        *lock(&self.shared.undo_ask) = None;
        // Closing a receipt retires the words, never the outcome of a failed action.
        self.shared.retire_question(&prompt);
        self.shared.bar(rest_bar(&self.cfg));
    }
}

impl Shared {
    fn retire_question(&self, prompt: &BarState) {
        if prompt.feedback == Some(BarFeedback::Question)
            && let [owner] = prompt.agents.as_slice()
        {
            self.board(|board| {
                if let Some(card) = board
                    .status
                    .agents
                    .iter_mut()
                    .find(|a| a.name == owner.agent)
                    && card.state == AgentState::Waiting
                {
                    card.state = AgentState::Done;
                    board
                        .status
                        .progress
                        .insert(card.name.clone(), Progress::QuestionDismissed);
                }
            });
        }
    }

    fn clear_panel_question(&self, prompt: BarState, cfg: &PilotConfig) {
        if lock(&self.last_bar).take_if(|b| *b == prompt).is_some() {
            self.retire_question(&prompt);
            self.bar(rest_bar(cfg));
        }
    }
}

pub(super) fn eligible(win: &WindowInfo, cfg: &PilotConfig) -> bool {
    sysprompt::usable(win)
        && cfg.blackout_list().allows(&win.bundle_id)
        && !win.bundle_id.is_empty()
        && !win.app_name.trim().is_empty()
        && !crate::sources::confidential(&win.title)
        && !web::private_browser_window(win)
}

fn current(word: &str) -> bool {
    matches!(
        word,
        "this" | "these" | "here" | "current" | "selected" | "focused" | "visible"
    )
}

/// Whether short words name no place: no open app, no "in …" and no current
/// selection. Only such words can be a reply to the loop's question rather
/// than a new request for somewhere else.
fn unplaced(text: &str, windows: &[WindowInfo]) -> bool {
    let request = crate::spans::command_shape(text);
    let named = windows.iter().any(|w| {
        !w.app_name.is_empty()
            && step::app_named_in(std::slice::from_ref(&w.app_name), &request).is_some()
    });
    !named
        && !words(&request)
            .split_whitespace()
            .any(|w| current(w) || matches!(w, "in" | "into" | "on" | "from" | "inside" | "within"))
}

/// Whether the words name an open app on the blackout list, even bare
/// ("1Password"). Such words never go to the loop as an answer.
fn names_blackout(text: &str, windows: &[WindowInfo], cfg: &PilotConfig) -> bool {
    let said = format!(" {} ", words(text));
    let blackout = cfg.blackout_list();
    windows.iter().any(|w| {
        let app = words(&w.app_name);
        !blackout.allows(&w.bundle_id) && !app.is_empty() && said.contains(&format!(" {app} "))
    })
}

impl Turn {
    pub(super) async fn plausible_drive_reply(&self, old: &WindowInfo) -> bool {
        if self.text.split_whitespace().count() > 6
            || self.text.contains('?')
            || drive::joined_clauses(&self.text).is_some()
        {
            return false;
        }
        let Ok(windows) = list_windows(&self.shared, self.cancel()).await else {
            return false;
        };
        unplaced(&self.text, &windows)
            && !names_blackout(&self.text, &windows, &self.cfg)
            && windows.iter().any(|w| {
                w.win == old.win
                    && w.bundle_id == old.bundle_id
                    && w.title == old.title
                    && eligible(w, &self.cfg)
            })
    }

    fn remember(&self, prompt: &str, context: Context) {
        let Some(submitted) = &self.panel_task else {
            return;
        };
        let mut state = lock(&self.shared.panel_questions);
        if submitted.generation == state.generation
            && self.shared.shell_attached()
            && !self.cancel().is_cancelled()
        {
            state.pending = Some(Question {
                asked_at: wingsuit_proto::clock::now_ns(),
                until: Instant::now() + REPLY_TTL,
                prompt: bar_waiting(self.name(), prompt),
                context,
            });
        }
    }

    fn reply(&self, spans: &[Span]) -> Option<&Context> {
        let submission = self.panel_task.as_ref()?;
        let ask = submission.reply.as_ref()?;
        let current = lock(&self.shared.panel_questions).generation;
        (submission.generation == current && self.shared.shell_attached()
            && Instant::now() < ask.until
            && matches!(spans, [s] if s.label == SpanLabel::Dictation && s.text.trim() == self.text.trim())
            && !self.text.contains(char::is_control)
            && plan::shortcut_for(&self.text).is_none()
            && !self.ctx.typed_secrets().iter().any(|s| !s.is_empty() && ask.context.contains(s)))
            .then_some(&ask.context)
    }

    fn visible_file_question(&self) -> bool {
        self.open_mode == OpenMode::Visible
            && self.task.is_none()
            && !self.cfg.headless
            && !self.cfg.dry_run
            && self.shared.shell_attached()
            && !self.cancel().is_cancelled()
            && self.panel_task.as_ref().is_some_and(|submission| {
                submission.generation == lock(&self.shared.panel_questions).generation
            })
    }

    pub(super) fn ask_file_folder(&self, line: LineRef, file: files::PendingOpen) {
        let interactive = self.visible_file_question()
            && !self
                .ctx
                .typed_secrets()
                .iter()
                .any(|s| !s.is_empty() && (self.text.contains(s) || file.contains(s)));
        let out = if interactive {
            StepOutcome::Question(WHICH_FOLDER.into())
        } else {
            StepOutcome::Waiting(files::NEED_FOLDER.into())
        };
        self.show_unresolved(&out);
        if interactive {
            self.remember(WHICH_FOLDER, Context::Open(file));
        }
        self.end_open(line, out);
        if interactive && !self.visible_file_question() {
            self.shared
                .clear_panel_question(bar_waiting(self.name(), WHICH_FOLDER), &self.cfg);
        }
    }

    pub(super) fn file_reply_current(&self) -> bool {
        self.visible_file_question()
            && self
                .panel_task
                .as_ref()
                .and_then(|s| s.reply.as_ref())
                .is_some_and(|ask| {
                    matches!(ask.context, Context::Open(_)) && Instant::now() < ask.until
                })
    }

    /// Only a fresh, unambiguous folder answer enters this path. Neither
    /// the stored filename nor the reply is reparsed as a new command.
    pub(super) async fn resume_file_open(&self, spans: &[Span]) -> bool {
        let Some(Context::Open(file)) = self.reply(spans) else {
            return false;
        };
        let Some(folder) = files::PendingOpen::folder_name(&self.text) else {
            return false;
        };
        if !self.file_reply_current() {
            return false;
        }
        let Some(provider) = self.shared.files.as_deref() else {
            return false;
        };
        let request = async {
            if self.text.split_whitespace().count() == 1 {
                let driver = self.ctx.driver.as_ref();
                let (apps, windows) = tokio::join!(driver.list_apps(), driver.list_windows());
                if files::bundle_id(&folder).is_some()
                    || !apps.is_ok_and(|apps| !apps.iter().any(|a| a.eq_ignore_ascii_case(&folder)))
                    || !windows.is_ok_and(|wins| {
                        !wins
                            .iter()
                            .any(|w| w.app_name.eq_ignore_ascii_case(&folder))
                    })
                {
                    return FilePlan::Waiting(
                        "That could be an app. Repeat the request with the filename and folder.",
                    );
                }
            }
            file.resolve(
                &folder,
                provider,
                self.ctx.driver.as_ref(),
                &self.cfg.blackout_list(),
            )
            .await
        };
        let plan = tokio::select! {
            biased;
            () = self.cancel().cancelled() => return true,
            plan = request => plan,
        };
        if self.file_reply_current() {
            self.present_file_plan(plan, true).await;
        } else {
            self.finish(Some(&StepOutcome::Cancelled));
        }
        true
    }

    /// Words the phrase rules could not account for: the whole request goes
    /// to the planning loop. It starts in the window the request names, else
    /// the one in front, and opens whatever else the goal needs. Only privacy
    /// stops it here: a focused blackout app, private window or macOS prompt
    /// when the request names no other app.
    pub(super) async fn agent_goal(&self, windows: &[WindowInfo]) {
        let mut spec = TaskSpec {
            text: self.text.clone(),
            dictation: None,
            app_hint: None,
            secret: plan::Secret::None,
        };
        spec.app_hint = meant_app(windows, &spec);
        let tasks = std::slice::from_ref(&spec);
        let out = if let Some(text) = blackout_focus(windows, tasks, &self.cfg) {
            self.drive_blocked(text)
        } else if self.ctx.llm.is_none() {
            self.drive_blocked(copy::DRIVE_NO_MODEL.into())
        } else {
            // A goal about named files starts in the first of their windows that is open.
            let start = crate::sources::references(&self.text)
                .iter()
                .find_map(|source| source.window(windows, &self.cfg).cloned())
                .or_else(|| start_window(windows, tasks, &self.cfg));
            self.drive_goal(self.text.clone(), start).await
        };
        self.finish(Some(&out));
    }
}
