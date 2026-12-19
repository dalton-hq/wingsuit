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
        *lock(&self.shared.file_ask) = None;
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
    /// The whole request goes to the agent. It starts in the window in front, else the first
    /// one on screen it may use, and opens whatever else the goal needs. A window it may not
    /// use (on the blackout list, a private browsing window, a macOS prompt) is never the
    /// start: with one in front, the agent starts in the next and is told that the window in
    /// front is off limits, never which one it is.
    pub(super) async fn agent_goal(&mut self, windows: &[WindowInfo]) {
        // Its first turn may share the request among agents, when more than one may run and
        // no group is running already.
        if self.shared.agents.max_agents() > 1 && self.shared.group().is_none() {
            *lock(&self.split) = Split::Offered;
        }
        let refused = blackout_focus(windows, &self.cfg);
        let start = usable_start(windows, &self.cfg);
        let out = match (start, refused) {
            (Some(win), Some(_)) => {
                let goal = format!("{}\n{}", self.text, copy::FRONT_OFF_LIMITS);
                self.drive_goal(goal, Some(win)).await
            }
            (Some(win), None) => self.drive_goal(self.text.clone(), Some(win)).await,
            (None, Some(text)) => self.drive_blocked(text),
            (None, None) => self.drive_goal(self.text.clone(), None).await,
        };
        let split = std::mem::replace(&mut *lock(&self.split), Split::Off);
        if let Split::Handed(shares) = split {
            self.dispatch_crew(shares, windows).await;
            return;
        }
        self.finish(Some(&out));
    }
}
