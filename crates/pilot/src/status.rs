//! What the pilot is doing, for the panel, `wingsuit do` and the MCP `status` tool.

use wingsuit_proto::messages::{AgentCard, AgentState, PanelState, StepLine};
use wingsuit_proto::screen::WindowRef;

use crate::step::StepOutcome;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct PilotStatus {
    /// A turn is being handled, or an agent or a mid-sentence probe is running.
    pub busy: bool,
    /// What the user said (or typed) last.
    pub you_said: String,
    pub agents: Vec<AgentStatus>,
    /// `(task text, outcome)` for every step of the current request, in order.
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

impl PilotStatus {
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
        }
    }
}
