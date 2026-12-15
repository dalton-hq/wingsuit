//! What the conversation controller reacts to: speech, typing, hotkeys, the user's own activity
//! and answers from the shell.

use std::sync::Arc;

use wingsuit_proto::messages::{ActivityKind, HotkeyAction, StuckReply};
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
    /// Typed instead of said: a final and a turn end in one.
    Typed {
        text: String,
        t_ns: u64,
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
    Resume {
        agent: String,
    },
    Stuck {
        agent: String,
        reply: StuckReply,
    },
    /// New settings for the steps that start from now on.
    Config(Arc<PilotConfig>),
    Shutdown,
}
