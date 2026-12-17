//! One-turn clarifications in the visible Ask field. A named file open
//! stays local. A planner goal must bind one window before any observation.
use super::*;

const WHICH_FOLDER: &str =
    "Which folder is the file in? Reply with its name directly under Home, such as Work.";
const WHICH_APP: &str = "Which app should I use? Reply with the exact name of an open app.";
const RESTATE: &str = "I need one visible window. Please repeat the task with the app's name.";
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
    /// A goal that asked which app to use.
    Goal {
        goal: String,
    },
    Open(files::PendingOpen),
}

impl Context {
    fn contains(&self, secret: &str) -> bool {
        match self {
            Self::Goal { goal } => goal.contains(secret),
            Self::Open(file) => file.contains(secret),
        }
    }
}

pub(super) struct Submission {
    generation: u64,
    reply: Option<Question>,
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
        && !(web::Browser::from_bundle_id(&win.bundle_id).is_some()
            && (web::private_window(&win.title)
                || matches!(
                    win.title.trim().to_ascii_lowercase().as_str(),
                    "private browsing" | "private window" | "incognito" | "inprivate"
                )))
}

enum Target<'a> {
    Window(&'a WindowInfo),
    Unspecified,
    Unavailable,
}

fn exact_app<'a>(
    name: &str,
    windows: &'a [WindowInfo],
    cfg: &PilotConfig,
) -> Option<&'a WindowInfo> {
    let mut named = windows
        .iter()
        .filter(|w| w.app_name.eq_ignore_ascii_case(name));
    let first = named.next()?;
    if named.any(|w| w.bundle_id != first.bundle_id) {
        return None;
    }
    let mut visible = windows
        .iter()
        .filter(|w| w.on_screen && w.app_name.eq_ignore_ascii_case(name));
    let win = visible.next()?;
    (visible.next().is_none() && eligible(win, cfg)).then_some(win)
}

fn current(word: &str) -> bool {
    matches!(
        word,
        "this" | "these" | "here" | "current" | "selected" | "focused" | "visible"
    )
}

fn app_prefix(tail: &[&str], app: &str) -> bool {
    let name = words(app);
    !name.is_empty()
        && (tail.first().is_some_and(|w| step::mentions_app(app, w))
            || tail.starts_with(&name.split_whitespace().collect::<Vec<_>>()))
}

/// An application name is sufficient only for one window. An instruction
/// about the current selection needs a focused window. Never fall through
/// to the first window behind a missing app, modal or private window.
fn target<'a>(text: &str, windows: &'a [WindowInfo], cfg: &PilotConfig) -> Target<'a> {
    let request = crate::spans::command_shape(text);
    let mut named = windows.iter().filter(|w| {
        !w.app_name.is_empty()
            && step::app_named_in(std::slice::from_ref(&w.app_name), &request).is_some()
    });
    let first = named.next();
    if let Some(first) = first
        && named.any(|w| w.app_name != first.app_name)
    {
        return Target::Unavailable;
    }
    let clean = words(&request);
    let tokens: Vec<_> = clean.split_whitespace().collect();
    for (i, word) in tokens.iter().enumerate() {
        let tail = &tokens[i + 1..];
        let tail = tail.strip_prefix(&["the"]).unwrap_or(tail);
        // "In App A and App B" does not repeat the preposition. A second
        // plausible place can veto the choice, never select one by itself.
        if matches!(*word, "and" | "or")
            && let Some(first) = first
            && windows
                .iter()
                .any(|w| w.bundle_id != first.bundle_id && app_prefix(tail, &w.app_name))
        {
            return Target::Unavailable;
        }
        if matches!(*word, "in" | "into" | "on" | "from" | "inside" | "within")
            && !tail.first().is_some_and(|s| current(s))
            && !first.is_some_and(|w| app_prefix(tail, &w.app_name))
        {
            return Target::Unavailable;
        }
    }
    if let Some(first) = first {
        return exact_app(&first.app_name, windows, cfg)
            .map_or(Target::Unavailable, Target::Window);
    }
    if !tokens.iter().any(|s| current(s)) {
        return Target::Unspecified;
    }
    let mut focused = windows.iter().filter(|w| w.on_screen && w.focused);
    match focused.next() {
        Some(win) if focused.next().is_none() && eligible(win, cfg) => Target::Window(win),
        _ => Target::Unavailable,
    }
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
        matches!(target(&self.text, &windows, &self.cfg), Target::Unspecified)
            && windows.iter().any(|w| {
                w.win == old.win
                    && w.bundle_id == old.bundle_id
                    && w.title == old.title
                    && eligible(w, &self.cfg)
            })
    }

    fn remember_question(&self, goal: &str, prompt: &str) {
        self.remember(
            prompt,
            Context::Goal {
                goal: goal.to_owned(),
            },
        );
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

    pub(super) async fn panel_goal(&self, windows: &[WindowInfo], spans: &[Span]) {
        let mut goal = self.text.clone();
        let mut place = target(&self.text, windows, &self.cfg);
        if let Some(Context::Goal { goal: prior }) = self.reply(spans)
            && windows
                .iter()
                .any(|w| w.app_name.eq_ignore_ascii_case(self.text.trim()))
        {
            goal = prior.clone();
            place = exact_app(self.text.trim(), windows, &self.cfg)
                .map_or(Target::Unavailable, Target::Window);
        }
        // Naming no app means the window in front, like a person at the desk
        // would read it. Never the window behind a private or blacked-out one.
        let mut blocked = None;
        if matches!(place, Target::Unspecified) {
            let mut focused = windows.iter().filter(|w| w.on_screen && w.focused);
            place = match (focused.next(), focused.next()) {
                (Some(win), None) if eligible(win, &self.cfg) => Target::Window(win),
                (Some(win), None) if !self.cfg.blackout_list().allows(&win.bundle_id) => {
                    blocked = Some(copy::blackout(&win.app_name));
                    Target::Unavailable
                }
                _ => Target::Unspecified,
            };
        }
        let out = match place {
            _ if blocked.is_some() => self.drive_blocked(blocked.unwrap_or_default()),
            Target::Window(win) if self.ctx.llm.is_some() => {
                self.drive_goal(goal, Some(win.clone())).await
            }
            Target::Window(_) => self.drive_blocked(copy::DRIVE_NO_MODEL.into()),
            Target::Unspecified | Target::Unavailable => {
                let ask = matches!(place, Target::Unspecified);
                let prompt = if ask { WHICH_APP } else { RESTATE };
                self.ui.send(CoreMsg::Bar(bar_waiting(self.name(), prompt)));
                if ask {
                    self.remember_question(&self.text, prompt);
                }
                let out = StepOutcome::Question(prompt.into());
                self.shared.push_outcome(None, &self.text, &out);
                out
            }
        };
        self.finish(Some(&out));
        // A model can finish asking after the panel has closed. Its
        // answer is not resumable and must not leave a stale reply prompt.
        if let StepOutcome::Question(prompt) = &out
            && let Some(submission) = &self.panel_task
            && submission.generation != lock(&self.shared.panel_questions).generation
        {
            self.shared
                .clear_panel_question(bar_waiting(self.name(), prompt), &self.cfg);
        }
    }
}
