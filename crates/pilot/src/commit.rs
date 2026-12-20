//! Commit rules: how safe an action is, and whether to fire, confirm, ask or wait on it.

use serde::{Deserialize, Serialize};
use wingsuit_proto::screen::ActionKind;

use crate::risk::rule_floor;

/// Where the user is in their turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    MidSentence,
    EndOfTurn,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionClass {
    /// Reversible and non-destructive: open, focus, scroll, put the caret somewhere.
    Safe,
    /// Typing the user's own words.
    Dictation,
    StateChange,
    /// Rule-floor match or a high risk score: needs a soft confirm.
    Risky,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Thresholds {
    pub safe: f32,
    pub state: f32,
    pub ask: f32,
    pub risky_score: u8,
}

impl Default for Thresholds {
    fn default() -> Self {
        Self {
            safe: 0.8,
            state: 0.7,
            ask: 0.45,
            risky_score: 4,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Fire,
    /// Show the countdown, then fire unless cancelled.
    FireAfterConfirm,
    Ask,
    Wait,
}

/// A role reduced to lowercase letters and digits without its `AX` prefix, so "AXTextField",
/// "text_field" and "textfield" compare equal. The one place role spellings are normalised.
fn norm_role(role: &str) -> String {
    let norm: String = role
        .chars()
        .filter(|c| c.is_alphanumeric())
        .collect::<String>()
        .to_lowercase();
    match norm.strip_prefix("ax") {
        Some(rest) => rest.to_string(),
        None => norm,
    }
}

/// A field the user's words can be typed into.
pub(crate) fn is_text_role(role: &str) -> bool {
    matches!(
        norm_role(role).as_str(),
        "textfield" | "textarea" | "searchfield"
    )
}

/// Whether an element of `role` at `frame` is a document's body in a window at `window`: a
/// text area that fills much of the window (a text editor, a code editor, a mail's compose
/// body), in any app. A small text area is a composer, as in a chat.
pub(crate) fn is_document_body(
    window: wingsuit_proto::screen::Rect,
    role: &str,
    frame: wingsuit_proto::screen::Rect,
) -> bool {
    norm_role(role) == "textarea" && window.h > 0.0 && frame.h >= window.h * 0.4
}

/// Roles where a click only moves the caret or selection: text field, text area,
/// search field, tab and row. Accepts `AXTextField` and `text field` spellings.
fn is_selection_role(role: &str) -> bool {
    is_text_role(role) || matches!(norm_role(role).as_str(), "tab" | "row")
}

pub fn classify(
    action: ActionKind,
    target_role: &str,
    target_label: &str,
    keys: Option<&str>,
    risk_score: u8,
    dictation: bool,
    t: &Thresholds,
) -> ActionClass {
    if rule_floor(target_label, keys) || risk_score >= t.risky_score {
        return ActionClass::Risky;
    }
    if dictation && action == ActionKind::Type {
        return ActionClass::Dictation;
    }
    match action {
        ActionKind::Open | ActionKind::Focus | ActionKind::Scroll => ActionClass::Safe,
        ActionKind::Click | ActionKind::Select if is_selection_role(target_role) => {
            ActionClass::Safe
        }
        _ => ActionClass::StateChange,
    }
}

pub fn verdict(class: ActionClass, conf: f32, phase: Phase, t: &Thresholds) -> Verdict {
    match (class, phase) {
        (ActionClass::Safe, Phase::MidSentence) => {
            if conf >= t.safe {
                Verdict::Fire
            } else {
                Verdict::Wait
            }
        }
        (ActionClass::Safe, Phase::EndOfTurn) | (ActionClass::StateChange, Phase::EndOfTurn) => {
            if conf >= t.state {
                Verdict::Fire
            } else {
                Verdict::Ask
            }
        }
        (ActionClass::Dictation, Phase::MidSentence) => {
            if conf >= t.ask {
                Verdict::Fire
            } else {
                Verdict::Wait
            }
        }
        (ActionClass::Dictation, Phase::EndOfTurn) => {
            if conf >= t.ask {
                Verdict::Fire
            } else {
                Verdict::Ask
            }
        }
        (ActionClass::StateChange | ActionClass::Risky, Phase::MidSentence) => Verdict::Wait,
        (ActionClass::Risky, Phase::EndOfTurn) => {
            if conf >= t.state {
                Verdict::FireAfterConfirm
            } else {
                Verdict::Ask
            }
        }
    }
}
