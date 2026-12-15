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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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

/// Roles where a click only moves the caret or selection: text field, text area,
/// search field, tab and row. Accepts `AXTextField` and `text field` spellings.
fn is_selection_role(role: &str) -> bool {
    let norm: String = role
        .chars()
        .filter(|c| c.is_alphanumeric())
        .collect::<String>()
        .to_lowercase();
    let norm = norm.strip_prefix("ax").unwrap_or(&norm);
    matches!(
        norm,
        "textfield" | "textarea" | "searchfield" | "tab" | "row"
    )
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
