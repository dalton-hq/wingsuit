//! Words typed in the Ask field, a dismissed question, and the agent goal every request
//! becomes.
use super::*;

/// Words typed in the pill's Ask field.
pub(super) struct Submission {
    /// When the words were sent ([`wingsuit_proto::clock::now_ns`]).
    t_ns: u64,
}

impl Submission {
    /// Whether the words were sent after `t_ns`.
    pub(super) fn after(&self, t_ns: u64) -> bool {
        self.t_ns > t_ns
    }
}

impl Controller {
    pub(super) fn submit_panel_task(&self, source: Source) -> Option<Submission> {
        let Source::UserTask(t_ns) = source else {
            return None;
        };
        Some(Submission { t_ns })
    }

    /// Dismissing an idle question also retires its one-turn reply context.
    /// It cannot answer, cancel, or hide an agent waiting for consent.
    pub(super) fn dismiss_idle_question(&self) {
        if self.user_turn_open()
            || self.stopping > 0
            || self.shared.asks.latest().is_some()
            || self.shared.group().is_some()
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
        *lock(&self.shared.drive_ask) = None;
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
}

impl Turn {
    /// The whole request goes to the agent. A clearly named app gets the first look across
    /// all displays. Otherwise prefer the frontmost usable window. If the front window
    /// is private, the agent learns only that it is off limits.
    pub(super) async fn agent_goal(&mut self, windows: &[WindowInfo]) {
        // Its first turn may share the request among agents, when more than one may run and
        // no group is running already.
        if self.shared.agents.max_agents() > 1 && self.shared.group().is_none() {
            *lock(&self.split) = Split::Offered;
        }
        let refused = blackout_focus(windows, &self.cfg);
        let start =
            drive::windows::requested(&self.ctx, windows, &self.text, &self.text).map(|choice| {
                choice.or_else(|| {
                    usable_start(windows, &self.cfg).map(drive::windows::Target::document)
                })
            });
        let out = match (start, refused) {
            (Ok(None), Some(text)) => self.drive_blocked(text),
            (start, Some(_)) => {
                let goal = format!("{}\n{}", self.text, copy::FRONT_OFF_LIMITS);
                self.drive_goal_on(goal, start).await
            }
            (start, None) => self.drive_goal_on(self.text.clone(), start).await,
        };
        let split = std::mem::replace(&mut *lock(&self.split), Split::Off);
        if let Split::Handed(shares) = split {
            self.dispatch_crew(shares, windows).await;
            return;
        }
        self.finish(Some(&out));
    }
}
