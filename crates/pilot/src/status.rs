//! What the pilot is doing, for the panel, `wingsuit do` and the MCP `status` tool.

use std::collections::BTreeMap;

use wingsuit_proto::messages::{
    AgentCard, AgentState, PanelQuestion, PanelState, StepLine, StepStatus, TaskState,
};
use wingsuit_proto::screen::WindowRef;

use crate::step::StepOutcome;

mod goal;
pub(crate) use goal::PanelGoal;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct PilotStatus {
    /// A turn is being handled, or an agent or a mid-sentence probe is running.
    pub busy: bool,
    /// Only a fresh request from the person at the pill can expose app destinations.
    pub interactive: bool,
    /// What the user said (or typed) last.
    pub you_said: String,
    pub agents: Vec<AgentStatus>,
    /// Transient work between actions. This never adds steps to a task's
    /// action history or carries words from a request, document or model.
    pub progress: BTreeMap<String, Progress>,
    /// `(task text, outcome)` for every step of the current request, in order.
    pub outcomes: Vec<(String, StepOutcome)>,
    /// The id of the tagged task agent A is running now.
    pub task: Option<String>,
    /// The latest tagged tasks, oldest first: at most [`TASK_HISTORY`] once they are done.
    pub tasks: Vec<TaskRecord>,
    /// One task loop of the user's own runs, unstopped: text they type now changes it instead
    /// of queuing as another task.
    pub changes_task: bool,
    /// A task a crash or a restart cut off, until the user continues or drops it.
    pub unfinished: Option<PanelQuestion>,
}

/// The agent that asks about an unfinished task: the one that would go on with it.
const OFFERS: &str = "A";

/// Finished tasks kept in [`PilotStatus::tasks`] for their waiters.
pub const TASK_HISTORY: usize = 64;

/// One tagged task and the outcome of each of its steps.
#[derive(Debug, Clone, PartialEq)]
pub struct TaskRecord {
    pub id: String,
    pub state: TaskState,
    /// `(step text, outcome)`, in order. Only this task's steps.
    pub outcomes: Vec<(String, StepOutcome)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AgentStatus {
    pub name: String,                   // agent letter: A, B, …
    pub seat: Option<u64>,              // context the card stands for, none before it registers
    pub(crate) goal: Option<PanelGoal>, // short goal the card shows
    pub app: String,                    // name of the app it works in
    pub win: Option<WindowRef>,         // its window, when it may be shown
    pub state: AgentState,              // what it is doing now
    /// The title of the window the agent works in.
    pub title: String,
    pub steps: Vec<StepLine>, // what it did so far, oldest first
}

/// Local events, independent of the action descriptions supplied by a planner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Progress {
    ReadWindow,
    CheckPageControls,
    Plan,
    RetryPlan,
    /// Reviews where the planned actions would land before they run.
    CheckTarget,
    CheckResult,
    /// The final check confirmed the task.
    /// The end of the request reads it, and it keeps the words of the check it ends.
    Confirmed,
    /// Every model is cooling down after transient errors; the loop waits, then plans again.
    WaitModel,
    /// No work remains for this agent, but the question was closed
    /// without an answer. This is not a completed user task.
    QuestionDismissed,
}

impl Progress {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::ReadWindow => "Reading the window",
            Self::CheckPageControls => "Checking the page controls",
            Self::Plan => "Planning the next step",
            Self::RetryPlan => "Trying another approach",
            Self::CheckTarget => "Checking the target",
            Self::CheckResult | Self::Confirmed => "Checking the result",
            Self::WaitModel => "Models are busy. I’ll retry automatically.",
            Self::QuestionDismissed => "Question dismissed",
        }
    }

    fn failure(self) -> &'static str {
        match self {
            Self::ReadWindow => "Couldn’t read the window",
            Self::CheckPageControls => "Couldn’t verify the controls needed to continue",
            Self::Plan | Self::RetryPlan => "Couldn’t plan the next step",
            Self::CheckTarget => "Couldn’t check the target",
            Self::CheckResult | Self::Confirmed => "Couldn’t verify the result",
            Self::WaitModel => "Couldn’t reach the model",
            Self::QuestionDismissed => "Question dismissed",
        }
    }
}

impl PilotStatus {
    /// The shell shares this board with CLI and MCP tasks. Their words can be
    /// present before `task` is set and after it clears. Never project free text.
    /// Only a person at the pill can jump to the app their agent is working in.
    pub fn progress_panel(&self) -> PanelState {
        let offer = self.unfinished.as_ref().filter(|_| !self.busy);
        let offer = offer.map(|question| AgentCard {
            agent: OFFERS.into(),
            // Nobody works on it yet, so there is nothing to pause.
            seat: None,
            app: String::new(),
            win: None,
            title: String::new(),
            goal: None,
            state: AgentState::Waiting,
            steps: Vec::new(),
            question: Some(question.clone()),
            retryable: false,
        });
        let agents = self
            .agents
            .iter()
            // One card per agent.
            .filter(|a| offer.is_none() || a.name != OFFERS)
            // Stop-all cancels the agents before their cards can be updated.
            .filter(|a| self.busy || matches!(a.state, AgentState::Done | AgentState::Failed))
            .filter(|a| {
                a.state != AgentState::Done
                    || self.progress.get(&a.name) != Some(&Progress::QuestionDismissed)
            })
            .map(|a| AgentCard {
                agent: a.name.clone(),
                seat: a.seat,
                app: if self.interactive && a.win.is_some() {
                    a.app.clone()
                } else {
                    String::new()
                },
                win: a.win.filter(|_| self.interactive),
                title: String::new(),
                goal: match a.state {
                    AgentState::Done | AgentState::Failed => None,
                    _ => a.goal.map(PanelGoal::label),
                },
                state: a.state,
                steps: progress_steps(a, self.progress.get(&a.name).copied()),
                question: None,
                retryable: a.state == AgentState::Working
                    && self.progress.get(&a.name) == Some(&Progress::WaitModel),
            })
            .chain(offer.clone())
            .collect();
        // The pill belongs to whoever is currently acting or reviewing.
        // Count waiting clients in Activity without exposing their payloads.
        let queued = self
            .tasks
            .iter()
            .filter(|task| task.state == TaskState::Queued)
            .count();
        PanelState {
            you_said: String::new(),
            agents,
            footer: match queued {
                0 => String::new(),
                1 => "1 request queued".to_owned(),
                n => format!("{n} requests queued"),
            },
            changes_task: self.changes_task,
        }
    }
}

/// Both the initial command and the later action description are free text.
/// Never copy the target, a quoted value, or an unknown verb to the shell.
fn progress_steps(agent: &AgentStatus, progress: Option<Progress>) -> Vec<StepLine> {
    let last = agent.steps.last();
    let current = match (agent.state, progress) {
        (AgentState::Paused, _) => Some(("Paused", StepStatus::Question)),
        (AgentState::Confirm, _) => Some(("Confirming", StepStatus::Countdown)),
        (AgentState::Waiting, _) => Some(("Waiting for you", StepStatus::Question)),
        (AgentState::Working, Some(phase)) => Some((phase.label(), StepStatus::Active)),
        (AgentState::Failed, Some(phase)) => Some((phase.failure(), StepStatus::Failed)),
        (AgentState::Failed, None) if last.is_some_and(|line| line.status == StepStatus::Done) => {
            Some(("Couldn’t finish this request", StepStatus::Failed))
        }
        _ => None,
    };
    // A check can fail after an action succeeded. Keep the action's status
    // and show the failed check separately. A transient phase is never a
    // completed action in history.
    let history = if current.is_some_and(|(_, status)| status != StepStatus::Done)
        && last.is_some_and(|line| matches!(line.status, StepStatus::Done | StepStatus::Failed))
        && !(agent.state == AgentState::Failed
            && last.is_some_and(|l| l.status == StepStatus::Failed))
    {
        agent.steps.as_slice()
    } else {
        &agent.steps[..agent.steps.len().saturating_sub(1)]
    };
    let mut steps = history
        .iter()
        .rev()
        .filter(|l| matches!(l.status, StepStatus::Done | StepStatus::Failed))
        .take(2)
        .map(|l| progress_step(l, l.status))
        .collect::<Vec<_>>();
    steps.reverse();
    if let Some((text, status)) = current {
        steps.push(StepLine {
            text: text.into(),
            status,
        });
        return steps;
    }
    let Some(line) = last else {
        return steps;
    };
    // Cancellation and completion can leave an old spinner or countdown behind.
    let status = match agent.state {
        AgentState::Failed => StepStatus::Failed,
        AgentState::Done if line.status != StepStatus::Done => return steps,
        _ => line.status,
    };
    steps.push(progress_step(line, status));
    steps
}

fn progress_step(line: &StepLine, status: StepStatus) -> StepLine {
    StepLine {
        text: progress_label(&line.text, status).into(),
        status,
    }
}

/// A wait step's words. They name the app themselves, so no app name follows them.
pub(crate) const WAITING: &str = "Waiting for the app";

/// The same bounded vocabulary is used by the pill and the history panel: what kind of step it
/// is, never what it was on. Treat even action labels from the planner as untrusted free text.
pub(crate) fn progress_label(line: &str, status: StepStatus) -> &'static str {
    match status {
        StepStatus::Question => return "Waiting for you",
        StepStatus::Countdown => return "Confirming",
        StepStatus::Active | StepStatus::Done | StepStatus::Failed => {}
    }
    let verb = line.split_whitespace().next().unwrap_or_default();
    // One row per kind of step: while it runs, once it is done, and when it failed.
    let (active, done, failed) = match verb.to_ascii_lowercase().as_str() {
        "click" | "double-click" | "cmd-click" | "shift-click" => {
            ("Clicking", "Clicked", "Couldn’t click that")
        }
        "right-click" => ("Right-clicking", "Right-clicked", "Couldn’t click that"),
        "type" => ("Typing", "Typed", "Couldn’t type there"),
        "press" => ("Pressing keys", "Pressed keys", "Couldn’t press those keys"),
        "choose" => (
            "Choosing a menu item",
            "Chose a menu item",
            "Couldn’t use that menu item",
        ),
        "select" => ("Selecting", "Selected", "Couldn’t select that"),
        "set" => ("Setting a value", "Set a value", "Couldn’t set that value"),
        "scroll" => ("Scrolling", "Scrolled", "Couldn’t scroll there"),
        "drag" => ("Dragging", "Dragged", "Couldn’t drag that"),
        "open" => ("Opening", "Opened", "Couldn’t open that"),
        "save" => ("Saving", "Saved", "Couldn’t save"),
        "close" => ("Closing", "Closed", "Couldn’t close that"),
        "quit" => ("Quitting the app", "Quit the app", "Couldn’t quit the app"),
        "file" => (
            "Working with your files",
            "Worked with your files",
            "Couldn’t finish with your files",
        ),
        "wait" => (WAITING, "Waited", "It didn’t show up in time"),
        "look" => (
            "Looking at the window",
            "Looked at the window",
            "Couldn’t see the window",
        ),
        "find" => (
            "Searching the window",
            "Searched the window",
            "Couldn’t search the window",
        ),
        "think" => (
            "Thinking it through",
            "Thought it through",
            "Couldn’t think it through",
        ),
        "leave" => (
            "Leaving the page",
            "Left the page",
            "Couldn’t leave the page",
        ),
        _ => ("Working", "Step done", "Couldn’t finish this step"),
    };
    match status {
        StepStatus::Done => done,
        StepStatus::Failed => failed,
        _ => active,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn board() -> PilotStatus {
        PilotStatus {
            busy: true,
            you_said: "transcript payload".into(),
            agents: vec![AgentStatus {
                name: "A".into(),
                seat: Some(4),
                goal: Some(PanelGoal::new("Type private payload")),
                app: "private application".into(),
                win: Some(WindowRef {
                    pid: 55,
                    window_id: 101,
                }),
                state: AgentState::Working,
                title: "private window".into(),
                steps: vec![StepLine {
                    text: "Type private payload".into(),
                    status: StepStatus::Done,
                }],
            }],
            ..Default::default()
        }
    }

    #[test]
    fn a_failed_request_cannot_relabel_a_completed_web_action() {
        let mut state = board();
        state.agents[0].steps[0].text = "Click a link".into();
        state.agents[0].state = AgentState::Failed;
        for phase in [
            None,
            Some(Progress::CheckPageControls),
            Some(Progress::ReadWindow),
            Some(Progress::CheckTarget),
            Some(Progress::CheckResult),
            Some(Progress::Confirmed),
        ] {
            let steps = progress_steps(&state.agents[0], phase);
            assert_eq!(steps.len(), 2);
            assert_eq!(steps[0].text, "Clicked");
            assert_eq!(steps[0].status, StepStatus::Done);
            assert_eq!(steps[1].status, StepStatus::Failed);
            assert_eq!(
                steps[1].text,
                phase.map_or("Couldn’t finish this request", Progress::failure)
            );
        }
    }

    #[test]
    fn progress_priority_preserves_the_last_action_and_redacts_every_surface() {
        let mut state = board();
        state.progress.insert("A".into(), Progress::CheckResult);
        for (agent, status, text) in [
            (
                AgentState::Working,
                StepStatus::Active,
                "Checking the result",
            ),
            (AgentState::Paused, StepStatus::Question, "Paused"),
            (AgentState::Confirm, StepStatus::Countdown, "Confirming"),
            (AgentState::Waiting, StepStatus::Question, "Waiting for you"),
            (
                AgentState::Failed,
                StepStatus::Failed,
                "Couldn’t verify the result",
            ),
        ] {
            state.agents[0].state = agent;
            let panel = state.progress_panel();
            let goal = (agent != AgentState::Failed).then_some("Enter text");
            assert_eq!(panel.agents[0].goal.as_deref(), goal);
            let steps = &panel.agents[0].steps;
            assert_eq!(steps[0].text, "Typed");
            assert_eq!(steps[0].status, StepStatus::Done);
            assert_eq!(steps[1].text, text);
            assert_eq!(steps[1].status, status);
            for private in ["private", "payload", "transcript", "101"] {
                assert!(!format!("{panel:?}").contains(private));
            }
        }
        state.agents[0].state = AgentState::Done;
        assert_eq!(state.progress_panel().agents[0].steps.len(), 1);
        state.agents[0].state = AgentState::Working;
        state.busy = false;
        assert!(state.progress_panel().agents.is_empty());
    }

    #[test]
    fn progress_never_includes_an_operand_or_unknown_verb() {
        for (line, expected) in [
            ("Close the window", "Closing"),
            ("Open private-name.example", "Opening"),
            ("File read private-name.txt", "Working with your files"),
            ("Press private shortcut", "Pressing keys"),
            ("Choose Private › Menu", "Choosing a menu item"),
            ("private-verb credentials", "Working"),
            ("✓ private-name.txt", "Working"),
        ] {
            assert_eq!(progress_label(line, StepStatus::Active), expected);
            for status in [StepStatus::Done, StepStatus::Failed] {
                assert!(!progress_label(line, status).contains("private"), "{line}");
            }
        }
    }
    /// A `set` line ("Set Sort by to \"Date\"") shows only that a value is being set: never
    /// the control's label or the value.
    #[test]
    fn setting_a_value_names_no_operand() {
        let line = "Set private-label to \"private value\"";
        assert_eq!(progress_label(line, StepStatus::Active), "Setting a value");
        assert_eq!(
            progress_label(line, StepStatus::Failed),
            "Couldn’t set that value"
        );
    }

    #[test]
    fn double_cmd_and_shift_clicks_are_clicks() {
        for line in [
            "Double-click private-label",
            "Cmd-click private-label",
            "Shift-click private-label",
        ] {
            assert_eq!(progress_label(line, StepStatus::Active), "Clicking");
            assert_eq!(
                progress_label(line, StepStatus::Failed),
                "Couldn’t click that"
            );
        }
    }

    #[test]
    fn a_right_click_and_a_wait_have_their_own_words() {
        for (line, active, done, failed) in [
            (
                "Right-click private-label",
                "Right-clicking",
                "Right-clicked",
                "Couldn’t click that",
            ),
            (
                "Wait for private-label",
                "Waiting for the app",
                "Waited",
                "It didn’t show up in time",
            ),
        ] {
            assert_eq!(progress_label(line, StepStatus::Active), active);
            assert_eq!(progress_label(line, StepStatus::Done), done);
            assert_eq!(progress_label(line, StepStatus::Failed), failed);
        }
    }

    /// The words change once per phase: the confirmed end adds none of its own.
    #[test]
    fn the_target_check_has_its_own_words_and_a_confirmed_check_keeps_them() {
        assert_eq!(Progress::CheckTarget.label(), "Checking the target");
        assert_eq!(Progress::CheckTarget.failure(), "Couldn’t check the target");
        assert_eq!(Progress::Confirmed.label(), Progress::CheckResult.label());
    }

    /// A drag line ("Drag Report.pdf onto Archive") names neither end.
    #[test]
    fn a_drag_names_no_operand() {
        let line = "Drag private-label onto private-folder";
        assert_eq!(progress_label(line, StepStatus::Active), "Dragging");
        assert_eq!(
            progress_label(line, StepStatus::Failed),
            "Couldn’t drag that"
        );
    }
}
