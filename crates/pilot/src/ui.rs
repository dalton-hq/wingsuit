//! The pilot's way to the screen: a sink for core→shell messages and the bar builders.

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use wingsuit_proto::messages::{
    AgentDot, AgentState, BarButton, BarFeedback, BarKind, BarState, CoreMsg, Mark,
};

/// Where the pilot sends what the user should see. The real one writes to the shell socket.
pub trait UiOut: Send + Sync {
    fn send(&self, msg: CoreMsg);

    /// Capture before sending a review and require the same `Some` before committing.
    /// Lossy transports change this generation on message loss or connection replacement
    /// and return `None` while unavailable. In-memory recorders are lossless by default.
    fn review_epoch(&self) -> Option<u64> {
        Some(0)
    }
}

impl<T: UiOut + ?Sized> UiOut for Arc<T> {
    fn send(&self, msg: CoreMsg) {
        (**self).send(msg);
    }

    fn review_epoch(&self) -> Option<u64> {
        (**self).review_epoch()
    }
}

/// Drops everything.
#[derive(Debug, Default, Clone, Copy)]
pub struct NullUi;

impl UiOut for NullUi {
    fn send(&self, _msg: CoreMsg) {}

    fn review_epoch(&self) -> Option<u64> {
        None
    }
}

/// Keeps everything it is sent, for tests.
#[derive(Debug, Default)]
pub struct RecordingUi {
    msgs: Mutex<Vec<CoreMsg>>,
}

impl RecordingUi {
    pub fn msgs(&self) -> Vec<CoreMsg> {
        self.msgs.lock().unwrap().clone()
    }

    pub fn bars(&self) -> Vec<BarState> {
        self.msgs()
            .into_iter()
            .filter_map(|m| match m {
                CoreMsg::Bar(b) => Some(b),
                _ => None,
            })
            .collect()
    }

    /// Every mark drawn, in order.
    pub fn marks(&self) -> Vec<Mark> {
        self.msgs()
            .into_iter()
            .filter_map(|m| match m {
                CoreMsg::OverlayDraw { mark, .. } => Some(mark),
                _ => None,
            })
            .collect()
    }

    pub fn clear(&self) {
        self.msgs.lock().unwrap().clear();
    }
}

impl UiOut for RecordingUi {
    fn send(&self, msg: CoreMsg) {
        self.msgs.lock().unwrap().push(msg);
    }
}

/// Hands out overlay mark ids: 1, 2, 3, …
#[derive(Debug, Default)]
pub struct MarkIds(AtomicU64);

impl MarkIds {
    pub fn next(&self) -> u64 {
        self.0.fetch_add(1, Ordering::Relaxed) + 1
    }
}

fn bar(kind: BarKind, text: &str) -> BarState {
    BarState {
        kind,
        text: text.to_string(),
        detail: None,
        agents: Vec::new(),
        button: None,
        countdown_ms: None,
        borrow_id: None,
        feedback: None,
    }
}

fn dot(agent: &str, state: AgentState) -> Vec<AgentDot> {
    vec![AgentDot {
        agent: agent.to_string(),
        state,
    }]
}

/// A dot. Nothing moves.
pub fn bar_idle() -> BarState {
    bar(BarKind::Idle, "")
}

/// Waveform and your last few words (the last 6).
pub fn bar_listening(words: &str) -> BarState {
    let all: Vec<&str> = words.split_whitespace().collect();
    let tail = &all[all.len().saturating_sub(6)..];
    bar(BarKind::Listening, &tail.join(" "))
}

/// Spinner and "Finding Q4 totals".
pub fn bar_thinking(text: &str) -> BarState {
    bar(BarKind::Thinking, text)
}

/// Step text, "1 / 3" and Stop.
pub fn bar_acting(agent: &str, text: &str, i: usize, n: usize) -> BarState {
    BarState {
        detail: Some(format!("{i} / {n}")),
        agents: dot(agent, AgentState::Working),
        button: Some(BarButton::Stop),
        ..bar(BarKind::Acting, text)
    }
}

/// One dot per agent, a joint summary and Stop.
pub fn bar_agents(dots: impl Into<Vec<AgentDot>>, summary: &str) -> BarState {
    BarState {
        agents: dots.into(),
        button: Some(BarButton::Stop),
        ..bar(BarKind::Agents, summary)
    }
}

/// Hollow dot and the question. A hint after the last `?` (the "1 or 2" of
/// `copy::waiting_bar`) goes in `detail`, drawn lighter than the question. Text with no
/// `?`, or nothing after it, stays whole in `text`.
pub fn bar_waiting(agent: &str, text: &str) -> BarState {
    let (question, hint) = match text.rfind('?') {
        Some(i) => (&text[..=i], text[i + 1..].trim()),
        None => (text, ""),
    };
    BarState {
        agents: dot(agent, AgentState::Waiting),
        detail: (!hint.is_empty()).then(|| hint.to_string()),
        feedback: Some(BarFeedback::Question),
        ..bar(BarKind::Waiting, question)
    }
}

/// An answer can quote a question. Preserve the entire result verbatim.
pub fn bar_answer(agent: &str, text: &str) -> BarState {
    BarState {
        agents: dot(agent, AgentState::Waiting),
        feedback: Some(BarFeedback::Answer),
        ..bar(BarKind::Waiting, text)
    }
}

/// A refusal or failed action has no reply choices, even when no card was created.
pub fn bar_problem(agent: &str, text: &str) -> BarState {
    BarState {
        agents: dot(agent, AgentState::Failed),
        feedback: Some(BarFeedback::Problem),
        ..bar(BarKind::Waiting, text)
    }
}

/// Countdown ring and Stop.
pub fn bar_confirm(agent: &str, text: &str, ms: u32) -> BarState {
    BarState {
        agents: dot(agent, AgentState::Confirm),
        button: Some(BarButton::Stop),
        countdown_ms: Some(ms),
        ..bar(BarKind::Confirm, text)
    }
}

/// Pause glyph and Resume.
pub fn bar_paused(agent: &str, text: &str) -> BarState {
    BarState {
        agents: dot(agent, AgentState::Paused),
        button: Some(BarButton::Resume),
        ..bar(BarKind::Paused, text)
    }
}

/// The task loop's note for this turn, and Stop.
pub fn bar_driving(agent: &str, note: &str) -> BarState {
    BarState {
        agents: dot(agent, AgentState::Working),
        button: Some(BarButton::Stop),
        ..bar(BarKind::Acting, note)
    }
}
