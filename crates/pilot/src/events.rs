//! What the conversation controller reacts to: speech, typing, hotkeys, the user's own activity
//! and answers from the shell.

use std::sync::Arc;

use wingsuit_proto::messages::{ActivityKind, HotkeyAction, TaskOverrides};
use wingsuit_proto::screen::WindowRef;

use crate::config::PilotConfig;

#[derive(Debug, Clone, PartialEq)]
pub enum PilotEvent {
    /// A volatile transcript of the utterance so far.
    Partial {
        utterance: u64,
        text: String,
        t_ns: u64,
    },
    /// The utterance's final transcript.
    Final {
        utterance: u64,
        text: String,
        t_ns: u64,
    },
    SpeechStart {
        t_ns: u64,
    },
    /// The user finished their turn. `forced` when a hotkey ended it rather than silence.
    TurnEnd {
        t_ns: u64,
        forced: bool,
    },
    /// The user started talking while agents were working.
    BargeIn {
        t_ns: u64,
    },
    /// Typed instead of said: a final and a turn end in one. `task` names it and carries its
    /// own settings, which apply to it only (`wingsuit do`, `wingsuit mcp`).
    Typed {
        text: String,
        t_ns: u64,
        task: Option<TaskTag>,
    },
    /// The shell's Ask field. Only explicit requests can dictate text here.
    UserTask {
        text: String,
        t_ns: u64,
    },
    /// The Ask panel closed. Forget its clarification, without stopping work.
    UserDismiss,
    /// Cancels one tagged task, and nothing else: it stops at its next check when it is
    /// running, and is dropped when it is still queued. Never a stop-all. An unknown or
    /// finished task is nothing to cancel.
    CancelTask {
        task: String,
        t_ns: u64,
    },
    /// Whether a shell is attached to show the overlay and take a Stop. Without one, a tagged
    /// task's risky steps are refused (see [`PilotConfig::headless`]). Assumed attached until
    /// told otherwise.
    Shell {
        attached: bool,
    },
    Hotkey {
        action: HotkeyAction,
        t_ns: u64,
    },
    /// The user's own mouse or keyboard, in some window.
    Activity {
        win: WindowRef,
        kind: ActivityKind,
        x: f64,
        y: f64,
        t_ns: u64,
    },
    /// A numbered choice from the badges or the panel.
    Answer {
        agent: String,
        question: u64,
        choice: u32,
    },
    /// The Stop button: one agent, or all of them.
    Stop {
        agent: Option<String>,
        t_ns: u64,
    },
    RetryModel {
        agent: String,
    },
    /// The panel's Pause: this agent waits until resumed, and the others go on.
    Pause {
        agent: String, // agent letter, as on its card
        seat: u64,     // the card's seat: another run of the agent goes on
    },
    /// Resume a pause only, even if an ask to borrow the screen has since arrived.
    Resume {
        agent: String,
    },
    /// A one-time grant, bound to the request that was actually displayed.
    AllowForeground {
        agent: String,
        borrow_id: u64,
    },
    /// New settings for the steps that start from now on.
    Config(Arc<PilotConfig>),
    Shutdown,
}

/// A visible task cannot fall back to unattended execution.
pub const SHOW_NEEDS_APP: &str = "Open Wingsuit.app and connect its pill before using --show.";

/// A typed task's id and its own settings.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TaskTag {
    pub id: String,
    pub overrides: TaskOverrides,
}

impl TaskTag {
    /// `cfg` with this task's overrides applied.
    pub fn apply(&self, cfg: &Arc<PilotConfig>) -> Arc<PilotConfig> {
        match self.overrides.dry_run {
            Some(dry_run) if dry_run != cfg.dry_run => Arc::new(PilotConfig {
                dry_run,
                ..(**cfg).clone()
            }),
            _ => cfg.clone(),
        }
    }
}
