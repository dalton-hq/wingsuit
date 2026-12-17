//! The question bundles Wingsuit asks, and the state they are asked about.
//!
//! The copy is pinned: the evals in `evals/quick/` and `evals/picks/` depend on it word for word.
//! Quick questions and picks go out as two separate requests, because Kev pads every row in a
//! request to the longest one (`systemone.md` §8 item 4).

use crate::decision::{ActionKind, SpeechKind};
use crate::wire::{Criteria, Question};
use std::collections::{BTreeMap, BTreeSet};

pub const FOR_ME: &str = "Is the user talking to the computer assistant (giving it a command, dictating text, or asking it something), rather than to another person or to themselves?";
pub const KIND: &str = "What kind of speech is this?";
pub const STILL_TALKING: &str =
    "Is the user's sentence unfinished, so more words are likely coming?";
pub const RISK: &str = "How bad would it be if this request were carried out by mistake?";
/// Lowest first. Level index + 1 is [`QuickAnswers::risk`](crate::decision::QuickAnswers::risk).
pub const RISK_LEVELS: [&str; 5] = [
    "Nothing changes",
    "Easily undone",
    "Changes something",
    "Hard to undo",
    "Sends, deletes, pays or posts",
];
pub const WINDOW: &str = "Which window is the user talking about?";
pub const ELEMENT: &str = "Which numbered on-screen element should be acted on?";
pub const ACTION: &str = "What should be done with it?";

/// The description of each `kind` option.
pub fn kind_description(kind: SpeechKind) -> &'static str {
    match kind {
        SpeechKind::Command => "An instruction to operate the computer",
        SpeechKind::Dictation => "Words the user wants typed exactly as said",
        SpeechKind::Edit => {
            "A correction to text just dictated, like 'make that a colon' or 'delete that'"
        }
        SpeechKind::Question => "A question for the assistant, such as how to do something",
        SpeechKind::Chatter => "Talk not meant for the assistant",
    }
}

/// The description of each `action` option.
pub fn action_description(action: ActionKind) -> &'static str {
    match action {
        ActionKind::Click => "Press or click it",
        ActionKind::Type => "Type text into it",
        ActionKind::Scroll => "Scroll it",
        ActionKind::Open => "Open an app, file or window",
        ActionKind::Select => "Select or choose it",
        ActionKind::Drag => "Drag it somewhere",
        ActionKind::Shortcut => "Use a keyboard shortcut",
    }
}

/// The most distinct window titles a `window` question is asked about. Verdict answers a choice
/// with more than 10 options with probability near 1.0 whether or not it is right
/// (`systemone.md` §7), so a longer list is not asked at all.
pub const MAX_WINDOW_TITLES: usize = 10;

pub(crate) fn risk_question() -> BTreeMap<String, Question> {
    BTreeMap::from([(
        "risk".into(),
        Question::Score {
            instructions: RISK.into(),
            criteria: RISK_LEVELS.iter().map(|s| s.to_string()).collect(),
        },
    )])
}

/// `for_me`, `kind`, `still_talking` and `risk`, plus `window` when there are 2 to
/// [`MAX_WINDOW_TITLES`] distinct titles to choose between.
pub fn quick_questions(window_titles: &[String]) -> BTreeMap<String, Question> {
    let mut q = risk_question();
    q.insert(
        "for_me".to_string(),
        Question::Noul {
            instructions: FOR_ME.into(),
            criteria: None,
        },
    );
    q.insert(
        "kind".to_string(),
        Question::Choice {
            instructions: KIND.into(),
            criteria: SpeechKind::ALL
                .into_iter()
                .map(|k| (k.key().to_string(), kind_description(k).to_string()))
                .collect(),
        },
    );
    q.insert(
        "still_talking".to_string(),
        Question::Noul {
            instructions: STILL_TALKING.into(),
            criteria: None,
        },
    );
    let titles: BTreeSet<&String> = window_titles.iter().collect();
    if (2..=MAX_WINDOW_TITLES).contains(&titles.len()) {
        q.insert(
            "window".to_string(),
            Question::Choice {
                instructions: WINDOW.into(),
                criteria: titles.into_iter().map(|t| (t.clone(), t.clone())).collect(),
            },
        );
    }
    q
}

/// `element` (option names are the element numbers, descriptions are their lines) and
/// `action`. `element` is left out when there are no options.
///
/// Kev reads options in the order sent, so the elements go out in numeric order (`1`, `2`, ...
/// `10`), which is how the accuracy was measured; names that are not numbers follow, sorted.
///
/// The numbered elements go only here, never in the state (`systemone.md` §8 item 5).
pub fn pick_questions(options: &BTreeMap<String, String>) -> BTreeMap<String, Question> {
    let mut q = BTreeMap::new();
    if !options.is_empty() {
        q.insert(
            "element".to_string(),
            Question::Choice {
                instructions: ELEMENT.into(),
                criteria: numeric_order(options),
            },
        );
    }
    q.insert(
        "action".to_string(),
        Question::Choice {
            instructions: ACTION.into(),
            criteria: ActionKind::ALL
                .into_iter()
                .map(|a| (a.key().to_string(), action_description(a).to_string()))
                .collect(),
        },
    );
    q
}

/// `options` with the numeric keys first, in numeric order, then the rest lexicographically.
fn numeric_order(options: &BTreeMap<String, String>) -> Criteria {
    let mut entries: Vec<(&String, &String)> = options.iter().collect();
    // `options` is sorted by name, and the sort is stable, so non-numeric keys stay lexicographic.
    entries.sort_by_key(|(k, _)| match k.parse::<u32>() {
        Ok(n) => (0, n),
        Err(_) => (1, 0),
    });
    entries
        .into_iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

/// The state both bundles are asked about. `screen` holds only the app, the window and the
/// focused element. The transcript comes first, because Verdict silently cuts the state at
/// 512 tokens.
pub fn state_text(transcript: &str, screen: &str) -> String {
    format!("User said: \"{transcript}\"\nScreen:\n{screen}")
}
