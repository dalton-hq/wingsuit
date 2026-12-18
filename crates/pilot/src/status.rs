//! What the pilot is doing, for the panel, `wingsuit do` and the MCP `status` tool.

use std::collections::BTreeMap;

use wingsuit_proto::messages::{
    AgentCard, AgentState, PanelState, StepLine, StepStatus, TaskState,
};
use wingsuit_proto::screen::WindowRef;

use crate::step::StepOutcome;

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
}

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
    pub name: String,
    pub app: String,
    pub win: Option<WindowRef>,
    pub state: AgentState,
    /// The title of the window the agent works in.
    pub title: String,
    pub steps: Vec<StepLine>,
}

/// Local events, independent of the action descriptions supplied by a planner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Progress {
    ReadWindow,
    ReadPage,
    CheckPageControls,
    CheckPageKeys,
    CheckPageLocation,
    CheckPageCover,
    CheckPageInput,
    Plan,
    RetryPlan,
    CheckResult,
    CheckDestination,
    ReadDocument,
    CheckSources,
    WaitForSources,
    CheckCalculation,
    CheckSelection,
    CompareFields,
    WriteFile,
    FileSaved,
    /// No work remains for this agent, but the question was closed
    /// without an answer. This is not a completed user task.
    QuestionDismissed,
}

impl Progress {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::ReadWindow => "Reading the window",
            Self::ReadPage => "Reading the page",
            Self::CheckPageControls => "Checking the page controls",
            Self::CheckPageKeys => "Checking the on-screen keys",
            Self::CheckPageLocation => "Rechecking the page",
            Self::CheckPageCover => "Checking the pop-up",
            Self::CheckPageInput => "Checking the input on the page",
            Self::Plan => "Planning the next step",
            Self::RetryPlan => "Trying another approach",
            Self::CheckResult => "Checking the result",
            Self::CheckDestination => "Checking the destination",
            Self::ReadDocument => "Reading the document",
            Self::CheckSources => "Rechecking the documents",
            Self::WaitForSources => "Waiting for the original windows to reappear",
            Self::CheckCalculation => "Checking the calculation",
            Self::CheckSelection => "Checking the selected text",
            Self::CompareFields => "Comparing fields",
            Self::WriteFile => "Writing the new file",
            Self::FileSaved => "File saved",
            Self::QuestionDismissed => "Question dismissed",
        }
    }

    fn failure(self) -> &'static str {
        match self {
            Self::ReadWindow => "Couldn’t read the window",
            Self::ReadPage => "Couldn’t read the page controls",
            Self::CheckPageControls => "Couldn’t verify the controls needed to continue",
            Self::CheckPageKeys => "Couldn’t verify all the required on-screen keys",
            Self::CheckPageLocation => "Couldn’t verify the page after navigation",
            Self::CheckPageCover => "A pop-up blocked the page controls",
            Self::CheckPageInput => "Couldn’t verify the input, so I didn’t repeat it",
            Self::Plan | Self::RetryPlan => "Couldn’t plan the next step",
            Self::CheckResult => "Couldn’t verify the result",
            Self::CheckDestination => "Couldn’t verify the destination",
            Self::ReadDocument => "Couldn’t read the document",
            Self::CheckSources => "Couldn’t recheck the documents",
            Self::WaitForSources => "Couldn’t see the original windows. File not saved.",
            Self::CheckCalculation => "Couldn’t verify the calculation",
            Self::CheckSelection => "Couldn’t verify the selection",
            Self::CompareFields => "Couldn’t compare the fields",
            Self::WriteFile => "Couldn’t verify the save",
            Self::FileSaved => "File saved",
            Self::QuestionDismissed => "Question dismissed",
        }
    }
}

impl PilotStatus {
    /// The shell shares this board with CLI and MCP tasks. Their words can be
    /// present before `task` is set and after it clears. Never project free text.
    /// Only a person at the pill can jump to the app their agent is working in.
    pub fn progress_panel(&self) -> PanelState {
        let agents = self
            .agents
            .iter()
            // Stop-all cancels the agents before their cards can be updated.
            .filter(|a| self.busy || matches!(a.state, AgentState::Done | AgentState::Failed))
            .filter(|a| {
                a.state != AgentState::Done
                    || self.progress.get(&a.name) != Some(&Progress::QuestionDismissed)
            })
            .map(|a| AgentCard {
                agent: a.name.clone(),
                app: if self.interactive && a.win.is_some() {
                    a.app.clone()
                } else {
                    String::new()
                },
                win: a.win.filter(|_| self.interactive),
                title: String::new(),
                state: a.state,
                steps: progress_steps(a, self.progress.get(&a.name).copied()),
                question: None,
            })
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

    /// The panel: "You said", one card per agent, and the footer the caller knows (speech,
    /// picker and LLM names).
    pub fn to_panel(&self, footer: &str) -> PanelState {
        PanelState {
            you_said: self.you_said.clone(),
            agents: self
                .agents
                .iter()
                .map(|a| AgentCard {
                    agent: a.name.clone(),
                    app: a.app.clone(),
                    win: a.win,
                    title: a.title.clone(),
                    state: a.state,
                    steps: a.steps.clone(),
                    question: None,
                })
                .collect(),
            footer: footer.to_string(),
            changes_task: self.changes_task,
        }
    }
}

/// Both the initial command and the later action description are free text.
/// Never copy the target, a quoted value, or an unknown verb to the shell.
fn progress_steps(agent: &AgentStatus, progress: Option<Progress>) -> Vec<StepLine> {
    let last = agent.steps.last();
    let current = match (agent.state, progress) {
        (AgentState::Paused, _) => Some(("Paused while you’re in control", StepStatus::Question)),
        (AgentState::Confirm, _) => Some(("Confirming", StepStatus::Countdown)),
        (AgentState::Waiting, _) => Some(("Waiting for you", StepStatus::Question)),
        (AgentState::Working | AgentState::Done, Some(Progress::FileSaved)) => {
            Some((Progress::FileSaved.label(), StepStatus::Done))
        }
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

/// The same bounded vocabulary is used by the pill and the history panel.
/// Treat even action labels from the planner as untrusted free text.
pub(crate) fn progress_label(line: &str, status: StepStatus) -> &'static str {
    // Web actions come from the selected action and role. A delivered click
    // says nothing about whether the page ultimately reached the user's goal.
    if status == StepStatus::Done {
        match line {
            "Check the web page" => return "Verified the page",
            "Click a link" => return "Clicked a link",
            "Click a page control" => return "Clicked a page control",
            "Type into the page" => return "Entered text on the page",
            "Press on-screen keys" => return "Pressed on-screen keys",
            "Scroll the page" | "Reveal the covered controls" => return "Scrolled the page",
            "Wait for the page" => return "Waited for the page",
            "Close the pop-up" => return "Closed the pop-up",
            _ => {}
        }
    }
    let verb = line
        .split_whitespace()
        .next()
        .filter(|v| v.len() <= 12)
        .unwrap_or_default();
    match status {
        StepStatus::Question => "Waiting for you",
        StepStatus::Countdown => "Confirming",
        StepStatus::Failed if line == "Checking the browser" => {
            "Couldn’t verify the requested page"
        }
        StepStatus::Failed if line == "Press on-screen keys" => {
            "Couldn’t verify the on-screen keys"
        }
        StepStatus::Failed
            if line == "Scroll the page" || line == "Reveal the covered controls" =>
        {
            "Couldn’t verify the scroll"
        }
        StepStatus::Failed => match verb.to_ascii_lowercase().as_str() {
            "open" | "opening" => "Couldn’t open the destination",
            "read" | "reading" => "Couldn’t read the document",
            "compare" | "comparing" => "Couldn’t compare the documents",
            "check" | "checking" | "verify" => "Couldn’t verify the result",
            "save" | "saving" => "Couldn’t verify the save",
            "close" | "closing" => "Couldn’t verify the close",
            "write" | "writing" | "edit" | "replace" | "update" | "append" => {
                "Couldn’t verify the edit"
            }
            "click" | "clicking" | "double-click" | "right-click" | "cmd-click" | "shift-click" => {
                "Couldn’t verify the click"
            }
            "drag" | "dragging" => "Couldn’t verify the drag",
            "type" | "typing" => "Couldn’t verify the text",
            "set" | "setting" => "Couldn’t verify the value",
            "find" | "finding" | "search" | "searching" => "Couldn’t find a match",
            _ => "Couldn’t finish this step",
        },
        _ if line == "Add the expense total" => "Adding the total",
        _ if line == "Add a line" => "Adding a line",
        _ if line == "Append the result" => "Appending the result",
        _ if line == "Replace the draft" => "Replacing the draft",
        _ if line == "Select all text" => "Selecting all text",
        _ if line == "Increase font size" => "Increasing font size",
        _ if line == "Decrease font size" => "Decreasing font size",
        _ if line == "Rotate left" => "Rotating left",
        _ if line == "Rotate right" => "Rotating right",
        _ if line == "Filter the list" => "Filtering the list",
        _ if line == "Update the text" => "Editing the document",
        _ if line == "Checking the file" => "Checking the file",
        _ if line == "Checking the browser" => "Checking the browser",
        _ if line == "Click a link" => "Clicking a link",
        _ if line == "Click a page control" => "Clicking a page control",
        _ if line == "Press on-screen keys" => "Pressing on-screen keys",
        _ if line == "Reveal the covered controls" => "Revealing the controls",
        _ if line == "Checking the destination" => "Checking the destination",
        _ if line == "Checking the document" => "Checking the document",
        _ if line == "Checking the calculation" => "Checking the calculation",
        _ if line == "Checking the revised order and values" => "Checking order and values",
        _ if line == "Adding the verified amounts" => "Adding the amounts",
        _ if line == "Preparing a new text file" => "Preparing a new file",
        _ if line == "Open the app" => "Opening an app",
        _ if line == "Close the window" => "Closing the window",
        _ if line == "Close the document" => "Closing the document",
        _ if line == "Close the tab" => "Closing the tab",
        _ if line == "Close the pop-up" => "Closing the pop-up",
        _ if line == "Would save" || line.starts_with("Would save ") => "Save preview",
        _ => match verb.to_ascii_lowercase().as_str() {
            "open" | "opening" => "Opening the destination",
            "read" | "reading" => "Reading the document",
            "compare" | "comparing" => "Comparing the documents",
            "write" | "writing" => "Writing the text",
            "close" | "closing" => "Closing the window",
            "quit" | "quitting" => "Quitting the app",
            "undo" | "undoing" => "Undoing the change",
            "plan" | "planning" => "Planning the next step",
            "retry" | "retrying" => "Trying another approach",
            "add" | "adding" => "Adding",
            "look" | "looking" => "Reading the window",
            "check" | "checking" | "verify" | "verifying" => "Checking the result",
            "choose" => "Choosing a menu item",
            "save" | "saving" => "Saving",
            "update" | "correct" | "edit" | "replace" | "append" => "Editing the document",
            "wait" | "waiting" => "Waiting",
            "click" | "clicking" | "double-click" | "right-click" | "cmd-click" | "shift-click" => {
                "Clicking"
            }
            "type" | "typing" => "Typing",
            "set" | "setting" => "Setting a value",
            "scroll" | "scrolling" => "Scrolling",
            "select" | "selecting" => "Selecting",
            "drag" | "dragging" => "Dragging",
            "press" | "pressing" => "Pressing keys",
            "search" | "searching" | "find" | "finding" => "Searching",
            _ => match status {
                StepStatus::Done => "Step complete",
                _ => "Preparing the next step",
            },
        },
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
            Some(Progress::CheckPageLocation),
            Some(Progress::CheckPageCover),
            Some(Progress::CheckPageKeys),
            Some(Progress::CheckPageInput),
            Some(Progress::ReadPage),
        ] {
            let steps = progress_steps(&state.agents[0], phase);
            assert_eq!(steps.len(), 2);
            assert_eq!(steps[0].text, "Clicked a link");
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
            (
                AgentState::Paused,
                StepStatus::Question,
                "Paused while you’re in control",
            ),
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
            let steps = &panel.agents[0].steps;
            assert_eq!(steps[0].text, "Typing");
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
    fn progress_distinguishes_writing_from_an_actual_publication() {
        let mut state = board();
        state.agents[0].steps[0].text = "Saved confidential-name.txt".into();
        for status in [StepStatus::Active, StepStatus::Done, StepStatus::Failed] {
            state.agents[0].steps[0].status = status;
            let panel = state.progress_panel();
            assert_ne!(panel.agents[0].steps[0].text, "File saved");
            assert!(!format!("{panel:?}").contains("confidential-name"));
        }
        state.agents[0].steps[0].status = StepStatus::Active;
        state.progress.insert("A".into(), Progress::WriteFile);
        let panel = state.progress_panel();
        assert_eq!(panel.agents[0].steps[0].text, "Writing the new file");
        assert_eq!(panel.agents[0].steps[0].status, StepStatus::Active);
        state.progress.insert("A".into(), Progress::FileSaved);
        state.agents[0].steps[0].status = StepStatus::Done;
        let panel = state.progress_panel();
        assert_eq!(panel.agents[0].steps[0].text, "File saved");
        assert_eq!(panel.agents[0].steps[0].status, StepStatus::Done);
    }

    #[test]
    fn progress_never_includes_an_operand_or_unknown_verb() {
        for (line, expected) in [
            ("Close the document", "Closing the document"),
            ("Close the tab", "Closing the tab"),
            ("Open the app", "Opening an app"),
            ("Reading private-name.txt", "Reading the document"),
            ("Write private words", "Writing the text"),
            ("Press private shortcut", "Pressing keys"),
            ("private-verb credentials", "Preparing the next step"),
            ("✓ private-name.txt", "Preparing the next step"),
        ] {
            assert_eq!(progress_label(line, StepStatus::Active), expected);
            assert!(!progress_label(line, StepStatus::Failed).contains("private"));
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
            "Couldn’t verify the value"
        );
    }

    #[test]
    fn double_right_cmd_and_shift_clicks_are_clicks() {
        for line in [
            "Double-click private-label",
            "Right-click private-label",
            "Cmd-click private-label",
            "Shift-click private-label",
        ] {
            assert_eq!(progress_label(line, StepStatus::Active), "Clicking");
            assert_eq!(
                progress_label(line, StepStatus::Failed),
                "Couldn’t verify the click"
            );
        }
    }

    /// A drag line ("Drag Report.pdf onto Archive") names neither end.
    #[test]
    fn a_drag_names_no_operand() {
        let line = "Drag private-label onto private-folder";
        assert_eq!(progress_label(line, StepStatus::Active), "Dragging");
        assert_eq!(
            progress_label(line, StepStatus::Failed),
            "Couldn’t verify the drag"
        );
    }

    #[test]
    fn closing_a_pop_up_has_its_own_words() {
        assert_eq!(
            progress_label("Close the pop-up", StepStatus::Active),
            "Closing the pop-up"
        );
        assert_eq!(
            progress_label("Close the pop-up", StepStatus::Done),
            "Closed the pop-up"
        );
        assert_eq!(
            progress_label("Close the pop-up", StepStatus::Failed),
            "Couldn’t verify the close"
        );
    }
}
