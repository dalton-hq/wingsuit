//! Offers the tasks a crash or a restart cut off, and goes on with one only when the user
//! says so.

use super::*;
use wingsuit_proto::messages::PanelQuestion;

impl Shared {
    /// Shows the latest unfinished task on the panel, or nothing when there is none left.
    pub(super) fn offer(&self) {
        let offer = lock(&self.unfinished)
            .last()
            .map(|(id, saved)| PanelQuestion {
                id: id.unsigned_abs(),
                text: copy::unfinished(&saved.goal),
                options: [copy::CONTINUE_TASK, copy::DROP_TASK]
                    .map(String::from)
                    .to_vec(),
            });
        self.board(|b| b.status.unfinished = offer);
    }

    /// A checkpoint for a request of the user's own. Nothing is saved for a dry run or a core
    /// no one can answer.
    pub(super) fn checkpoint(&self, cfg: &PilotConfig) -> Option<Arc<Checkpoint>> {
        let store = self.store.clone()?;
        (!cfg.dry_run && !cfg.headless).then(|| Arc::new(Checkpoint::new(store)))
    }

    /// A request ended. However it ended, the user saw it, so nothing is left to go on with.
    /// Only a quit in the middle keeps the task, and a resumed one that never began is offered
    /// again.
    pub(super) fn settle_checkpoint(&self, checkpoint: &Checkpoint, cancelled: bool) {
        if cancelled && self.closing.load(Ordering::Relaxed) {
            return;
        }
        if let Some(task) = checkpoint.untouched().filter(|_| !cancelled) {
            lock(&self.unfinished).push(task);
            self.offer();
        } else {
            checkpoint.forget();
        }
    }
}

impl Controller {
    /// Asks on the bar too, when nothing else is going on.
    pub(super) fn ask_unfinished(&mut self) {
        let offer = lock(&self.shared.board).status.unfinished.clone();
        if let Some(offer) = offer.filter(|_| !self.user_turn_open()) {
            self.offered = true;
            self.shared.bar(bar_waiting(AGENT, &offer.text));
        }
    }

    /// Whether the offer's question is the one `question` answers. An agent's own question has
    /// an agent at work.
    pub(super) fn answers_offer(&self, question: u64) -> bool {
        let board = lock(&self.shared.board);
        let shown = board.status.unfinished.as_ref().map(|q| q.id);
        !self.agents_busy() && shown == Some(question)
    }

    /// What `text` answers to the offer just asked on the bar: go on, or drop it.
    pub(super) fn offer_reply(&self, text: &str) -> Option<bool> {
        let asked = lock(&self.shared.drive_ask)
            .as_ref()
            .is_some_and(DriveAsk::current);
        if !self.offered || asked || self.agents_busy() {
            return None;
        }
        match parse_answer(text) {
            Some(AskReply::Choice(1)) => Some(true),
            Some(AskReply::Choice(2) | AskReply::Skip) => Some(false),
            _ => is_resume(text).then_some(true),
        }
    }

    /// The user chose what happens to the task offered.
    pub(super) fn settle_offer(&mut self, go_on: bool) {
        self.offered = false;
        let Some((id, saved)) = lock(&self.shared.unfinished).pop() else {
            return;
        };
        self.shared.offer();
        let Some(store) = self.shared.store.clone() else {
            return;
        };
        if go_on {
            // The task is no answer to a question a finished request left open.
            *lock(&self.shared.drive_ask) = None;
            self.typed_seq += 1;
            let utterance = TYPED_UTTERANCES + self.typed_seq;
            let goal = saved.goal.clone();
            self.shared.new_request(&goal, true);
            self.ack(Some(utterance));
            self.resuming = Some(Arc::new(Checkpoint::resume(store, id, saved)));
            self.spawn_turn(utterance, goal, Source::Typed, None);
        } else {
            if let Err(e) = store.forget_checkpoint(id) {
                self.shared.bar(bar_problem(AGENT, &e.to_string()));
                return;
            }
            self.shared.bar(rest_bar(&self.cfg));
            self.ask_unfinished();
        }
    }
}

impl Turn {
    /// Goes on with a task from before a restart, in a window of the app it last worked in when
    /// there is one. The loop reads the window before it plans anything.
    pub(super) async fn go_on(&self, app: &str, windows: &[WindowInfo]) {
        let same: Vec<WindowInfo> = windows
            .iter()
            .filter(|w| w.bundle_id == app)
            .cloned()
            .collect();
        let start = usable_start(&same, &self.cfg).or_else(|| usable_start(windows, &self.cfg));
        let out = if start.is_some() {
            self.drive_goal(self.text.clone(), start).await
        } else {
            // Right after a login no window is open yet: the task is offered again.
            self.drive_blocked(copy::OPEN_A_WINDOW.into())
        };
        self.finish(Some(&out));
    }
}
