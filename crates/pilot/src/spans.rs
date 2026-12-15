//! Splits one utterance into command, dictation and edit spans.

use crate::dictation::parse_edit;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpanLabel {
    Command,
    Dictation,
    Edit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    pub label: SpanLabel,
    pub text: String,
}

pub const COMMAND_VERBS: &[&str] = &[
    "open", "close", "click", "press", "send", "save", "delete", "update", "go", "find", "search",
    "scroll", "type", "write", "reply", "select", "choose", "switch", "show", "hide", "copy",
    "paste", "undo", "redo", "new", "create", "add", "remove", "move", "rename", "play", "pause",
    "stop", "quit", "export", "print", "fill", "set", "change", "turn",
];

/// Words that introduce text to type, as in "write to Dana *that* I'm late".
pub const QUOTE_MARKERS: &[&str] = &[
    "that",
    "saying",
    "to say",
    "the message",
    "the text",
    "with the text",
];

/// Determiners and demonstratives. Straight after a command verb they begin the verb's object
/// ("delete *that* file"), so a marker that starts with one is not a quote introducer there.
const DETERMINERS: [&str; 9] = [
    "that", "this", "these", "those", "the", "it", "my", "a", "an",
];

/// Verbs that introduce text to type: a marker straight after them still splits
/// ("write *that* I'm late").
const DICTATION_VERBS: [&str; 4] = ["type", "write", "say", "reply"];

/// Clause separators that always split.
const CONNECTORS: [&str; 5] = [", and then ", " and then ", ", then ", " then ", "; "];
/// Separators that split only when a command verb follows.
const SOFT_SEPARATORS: [&str; 2] = [" and ", ", "];

fn starts_with_ci(s: &str, prefix: &str) -> bool {
    s.as_bytes()
        .get(..prefix.len())
        .is_some_and(|b| b.eq_ignore_ascii_case(prefix.as_bytes()))
}

fn first_word(s: &str) -> String {
    s.split_whitespace()
        .next()
        .unwrap_or("")
        .trim_matches(|c: char| !c.is_alphanumeric())
        .to_lowercase()
}

fn is_command_verb(word: &str) -> bool {
    COMMAND_VERBS.contains(&word)
}

fn starts_with_verb(s: &str) -> bool {
    is_command_verb(&first_word(s))
}

/// Splits `s` at every separator in `seps` (case-insensitive) whose following text satisfies
/// `follows`. Separators are dropped, and a comma or semicolon left dangling on the piece
/// before a split is trimmed.
fn split_at_separators(s: &str, seps: &[&str], follows: impl Fn(&str) -> bool) -> Vec<String> {
    let mut parts = Vec::new();
    let (mut start, mut i) = (0, 0);
    while i < s.len() {
        if s.is_char_boundary(i)
            && let Some(sep) = seps
                .iter()
                .find(|sep| starts_with_ci(&s[i..], sep) && follows(&s[i + sep.len()..]))
        {
            parts.push(trim_dangling(&s[start..i]));
            i += sep.len();
            start = i;
        } else {
            i += 1;
        }
    }
    parts.push(s[start..].to_string());
    parts
}

fn trim_dangling(s: &str) -> String {
    s.trim().trim_end_matches([',', ';']).trim_end().to_string()
}

/// Finds the earliest quote marker (longest on a tie) that is a whole phrase and has at least
/// one word after it. Returns (byte start, byte end) in `clause`.
///
/// A marker that begins with a determiner and sits right after a command verb is the verb's
/// object, not a quote introducer, unless the verb introduces dictation itself.
fn find_marker(clause: &str) -> Option<(usize, usize)> {
    let object_start = match clause.find(char::is_whitespace) {
        Some(i) if !DICTATION_VERBS.contains(&first_word(clause).as_str()) => {
            Some(i + clause[i..].len() - clause[i..].trim_start().len())
        }
        _ => None,
    };
    let lower = clause.to_ascii_lowercase();
    let mut best: Option<(usize, usize)> = None;
    for marker in QUOTE_MARKERS {
        let mut from = 0;
        while let Some(rel) = lower[from..].find(marker) {
            let start = from + rel;
            let end = start + marker.len();
            from = start + 1;
            let is_object = object_start == Some(start)
                && DETERMINERS.contains(&first_word(&lower[start..]).as_str());
            if is_object {
                continue;
            }
            let before_ok = start > 0 && lower[..start].ends_with(char::is_whitespace);
            let after = &lower[end..];
            let after_ok = after.starts_with(char::is_whitespace) && !after.trim().is_empty();
            if before_ok && after_ok {
                let better = match best {
                    None => true,
                    Some((bs, be)) => start < bs || (start == bs && end > be),
                };
                if better {
                    best = Some((start, end));
                }
                break;
            }
        }
    }
    best
}

fn push(spans: &mut Vec<Span>, label: SpanLabel, text: &str) {
    let text = text.trim();
    if !text.is_empty() {
        spans.push(Span {
            label,
            text: text.to_string(),
        });
    }
}

pub fn segment(utterance: &str) -> Vec<Span> {
    let mut spans = Vec::new();
    let clauses = split_at_separators(utterance, &CONNECTORS, |_| true)
        .into_iter()
        .flat_map(|c| split_at_separators(&c, &SOFT_SEPARATORS, starts_with_verb));
    for clause in clauses {
        let clause = clause.trim();
        if parse_edit(clause).is_some() {
            push(&mut spans, SpanLabel::Edit, clause);
        } else if starts_with_verb(clause) {
            match find_marker(clause) {
                Some((start, end)) => {
                    push(&mut spans, SpanLabel::Command, &clause[..start]);
                    push(&mut spans, SpanLabel::Dictation, &clause[end..]);
                }
                None => push(&mut spans, SpanLabel::Command, clause),
            }
        } else {
            push(&mut spans, SpanLabel::Dictation, clause);
        }
    }
    spans
}
