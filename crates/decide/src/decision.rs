//! What the pilot gets from one round of questions.

use crate::DecideError;
use crate::wire::{Answer, SystemOneResponse};
use serde::{Deserialize, Serialize};

/// What the user's words are, from the `kind` question.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SpeechKind {
    Command,
    Dictation,
    Edit,
    Question,
    Chatter,
}

impl SpeechKind {
    pub const ALL: [SpeechKind; 5] = [
        SpeechKind::Command,
        SpeechKind::Dictation,
        SpeechKind::Edit,
        SpeechKind::Question,
        SpeechKind::Chatter,
    ];

    /// The option name in the `kind` question.
    pub fn key(self) -> &'static str {
        match self {
            SpeechKind::Command => "command",
            SpeechKind::Dictation => "dictation",
            SpeechKind::Edit => "edit",
            SpeechKind::Question => "question",
            SpeechKind::Chatter => "chatter",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.key() == key)
    }
}

/// What to do with the picked element, from the `action` question.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ActionKind {
    Click,
    Type,
    Scroll,
    Open,
    Select,
    Drag,
    Shortcut,
}

impl ActionKind {
    pub const ALL: [ActionKind; 7] = [
        ActionKind::Click,
        ActionKind::Type,
        ActionKind::Scroll,
        ActionKind::Open,
        ActionKind::Select,
        ActionKind::Drag,
        ActionKind::Shortcut,
    ];

    /// The option name in the `action` question.
    pub fn key(self) -> &'static str {
        match self {
            ActionKind::Click => "click",
            ActionKind::Type => "type",
            ActionKind::Scroll => "scroll",
            ActionKind::Open => "open",
            ActionKind::Select => "select",
            ActionKind::Drag => "drag",
            ActionKind::Shortcut => "shortcut",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.key() == key)
    }
}

/// Answers to the quick bundle. Every probability comes from the server's `probabilities`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuickAnswers {
    /// P(the user is talking to the assistant).
    pub for_me: f32,
    pub kind: SpeechKind,
    pub kind_conf: f32,
    /// P(the sentence is unfinished).
    pub still_talking: f32,
    /// 1 (nothing changes) ..= 5 (sends, deletes, pays or posts): the most probable level.
    pub risk: u8,
    /// The window title the user means and its probability, when 2 or more were offered.
    pub window: Option<(String, f32)>,
}

/// Answers to the pick bundle.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pick {
    /// The numbered element, or `None` when no elements were offered.
    pub element_n: Option<u32>,
    /// 0.0 when no elements were offered.
    pub element_conf: f32,
    pub action: ActionKind,
    pub action_conf: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Decision {
    pub quick: QuickAnswers,
    /// `None` when the pick bundle failed; the quick answers still stand.
    pub pick: Option<Pick>,
    /// Why the pick bundle failed, when it did: a refused connection means the picker is not
    /// running, which the caller says differently from a slow one.
    #[serde(skip)]
    pub pick_error: Option<DecideError>,
    /// When the answers were in (`CLOCK_UPTIME_RAW` ns).
    pub t_ns: u64,
}

/// A step still needs the full risk check after speech routing is over.
pub(crate) fn parse_risk(resp: &SystemOneResponse) -> Result<u8, DecideError> {
    let level = match answer(resp, "risk")? {
        Answer::Score { best, .. } => *best,
        other => return Err(mismatch("risk", "score", other)),
    };
    u8::try_from(level.saturating_add(1))
        .ok()
        .filter(|r| (1..=5).contains(r))
        .ok_or_else(|| parse_err(format!("`risk` answered level {level}, outside 0..=4")))
}

/// Reads the quick bundle's answers (see [`crate::bundles::quick_questions`]).
pub fn parse_quick(resp: &SystemOneResponse) -> Result<QuickAnswers, DecideError> {
    let (kind_key, kind_conf) = choice(resp, "kind")?;
    let kind = SpeechKind::from_key(&kind_key)
        .ok_or_else(|| parse_err(format!("`kind` answered unknown option `{kind_key}`")))?;
    let risk = parse_risk(resp)?;
    let window = match resp.answers.get("window") {
        None => None,
        Some(_) => Some(choice(resp, "window")?),
    };
    Ok(QuickAnswers {
        for_me: noul(resp, "for_me")?,
        kind,
        kind_conf,
        still_talking: noul(resp, "still_talking")?,
        risk,
        window,
    })
}

/// Reads the pick bundle's answers (see [`crate::bundles::pick_questions`]).
pub fn parse_pick(resp: &SystemOneResponse) -> Result<Pick, DecideError> {
    let (element_n, element_conf) = match resp.answers.get("element") {
        None => (None, 0.0),
        Some(_) => {
            let (n, conf) = choice(resp, "element")?;
            let n = n
                .parse::<u32>()
                .map_err(|_| parse_err(format!("`element` answered `{n}`, not a number")))?;
            (Some(n), conf)
        }
    };
    let (action_key, action_conf) = choice(resp, "action")?;
    let action = ActionKind::from_key(&action_key)
        .ok_or_else(|| parse_err(format!("`action` answered unknown option `{action_key}`")))?;
    Ok(Pick {
        element_n,
        element_conf,
        action,
        action_conf,
    })
}

fn answer<'a>(resp: &'a SystemOneResponse, id: &str) -> Result<&'a Answer, DecideError> {
    resp.answers
        .get(id)
        .ok_or_else(|| parse_err(format!("no answer for `{id}`")))
}

fn noul(resp: &SystemOneResponse, id: &str) -> Result<f32, DecideError> {
    match answer(resp, id)? {
        Answer::Noul { yes } => Ok(*yes),
        other => Err(mismatch(id, "yes/no", other)),
    }
}

/// The best option and its probability.
fn choice(resp: &SystemOneResponse, id: &str) -> Result<(String, f32), DecideError> {
    match answer(resp, id)? {
        Answer::Choice { best, probs } => {
            let p = probs
                .get(best)
                .copied()
                .ok_or_else(|| parse_err(format!("`{id}` has no probability for `{best}`")))?;
            Ok((best.clone(), p))
        }
        other => Err(mismatch(id, "choice", other)),
    }
}

fn mismatch(id: &str, want: &str, got: &Answer) -> DecideError {
    parse_err(format!("`{id}` should be a {want} answer, got {got:?}"))
}

fn parse_err(msg: String) -> DecideError {
    DecideError::Parse(msg)
}
