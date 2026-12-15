//! From spans to tasks: each command with the words it types, in the order said, plus the
//! pinned keyboard shortcuts a command can mean.

use wingsuit_proto::screen::ActionKind;

use crate::spans::{Span, SpanLabel};

/// One thing to do, in one window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskSpec {
    /// The command as said, without a dangling "and" or "then". Words said with no command
    /// before them are their own task: the words themselves.
    pub text: String,
    /// Words to type exactly as said.
    pub dictation: Option<String>,
    /// The app the command names: "open Notes", "launch Safari", "switch to Mail", "… in Mail".
    pub app_hint: Option<String>,
}

/// Each Command span takes the Dictation span right after it as its text to type. A Dictation
/// span with no command before it is typed where the user is. Edits are not tasks: they change
/// text already typed.
pub fn split(spans: &[Span]) -> Vec<TaskSpec> {
    let mut tasks = Vec::new();
    let mut spans = spans.iter().peekable();
    while let Some(span) = spans.next() {
        match span.label {
            SpanLabel::Edit => {}
            SpanLabel::Command => {
                let mut text = trim_connector(&span.text);
                let mut dictation = spans
                    .next_if(|next| next.label == SpanLabel::Dictation)
                    .map(|d| d.text.clone());
                if dictation.is_none()
                    && let Some((command, words)) = type_words(&text)
                {
                    (text, dictation) = (command, Some(words));
                }
                tasks.push(TaskSpec {
                    app_hint: app_hint(&text),
                    text,
                    dictation,
                });
            }
            SpanLabel::Dictation => tasks.push(TaskSpec {
                text: span.text.clone(),
                dictation: Some(span.text.clone()),
                app_hint: None,
            }),
        }
    }
    tasks
}

/// Last words of a place to type into: "in the name *box*", "into the *body*".
const FIELD_NOUNS: [&str; 22] = [
    "box", "field", "body", "note", "subject", "title", "bar", "form", "message", "document",
    "doc", "letter", "cell", "line", "area", "input", "editor", "email", "comment", "address",
    "url", "search",
];

/// "type hello world" → ("type", "hello world"); "type Dana in the name box" →
/// ("type in the name box", "Dana"). A trailing "in …"/"into …" stays with the command only
/// when it ends in a field noun, so "type see you in the morning" keeps all its words.
/// `None` when the command is not "type" followed by words.
fn type_words(text: &str) -> Option<(String, String)> {
    let words: Vec<&str> = text.split_whitespace().collect();
    if words.len() < 2 || !words[0].eq_ignore_ascii_case("type") {
        return None;
    }
    let bare = |w: &str| {
        w.trim_matches(|c: char| !c.is_alphanumeric())
            .to_lowercase()
    };
    let place = (1..words.len()).rev().find(|&i| {
        let prep = bare(words[i]);
        (prep == "in" || prep == "into")
            && words.len() - i <= 5
            && words.len() - i >= 2
            && FIELD_NOUNS.contains(&bare(words[words.len() - 1]).as_str())
    });
    let end = place.unwrap_or(words.len());
    let typed = words[1..end].join(" ");
    if typed.is_empty() {
        return None;
    }
    let command = match place {
        Some(i) => format!("{} {}", words[0], words[i..].join(" ")),
        None => words[0].to_string(),
    };
    Some((command, typed))
}

/// Words that join commands. Left at the end of a command, they only mean more is coming.
const CONNECTOR_WORDS: [&str; 2] = ["and", "then"];

/// "open notes and" → "open notes". Never trims a command down to nothing.
fn trim_connector(text: &str) -> String {
    let mut words: Vec<&str> = text.split_whitespace().collect();
    while let Some(last) = words.last() {
        let bare = last.trim_matches(|c: char| !c.is_alphanumeric());
        let dangling = bare.is_empty() || CONNECTOR_WORDS.contains(&bare.to_lowercase().as_str());
        if !dangling || words.len() == 1 {
            break;
        }
        words.pop();
    }
    words
        .join(" ")
        .trim_end_matches([',', ';'])
        .trim_end()
        .to_string()
}

/// Trailing punctuation a command key ignores: finals are punctuated, partials often not.
const KEY_PUNCT: [char; 6] = ['.', '?', '!', ',', ';', ':'];

/// How a command is compared with another: no dangling connector, no trailing punctuation,
/// single spaces, lower case. "Open  Notes." and "open notes and" are both "open notes".
pub fn command_key(text: &str) -> String {
    trim_connector(text)
        .trim_end_matches(KEY_PUNCT)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// The app a command names, if it names one: the object of "open", "launch" or "switch to",
/// or what follows the last "in" or "on".
fn app_hint(text: &str) -> Option<String> {
    let words: Vec<&str> = text
        .split_whitespace()
        .map(|w| w.trim_end_matches(['.', ',', '!', '?', ';', ':']))
        .filter(|w| !w.is_empty())
        .collect();
    let lower: Vec<String> = words.iter().map(|w| w.to_lowercase()).collect();
    let rest = |from: usize| (from < words.len()).then(|| words[from..].join(" "));
    match lower.as_slice() {
        [first, ..] if first == "open" || first == "launch" => rest(1),
        [first, second, ..] if first == "switch" && second == "to" => rest(2),
        _ => {
            let at = lower.iter().rposition(|w| w == "in" || w == "on")?;
            if at == 0 { None } else { rest(at + 1) }
        }
    }
}

/// What the words suggest doing. It ranks the candidates; the picker still decides.
pub fn hint_for(text: &str, has_dictation: bool) -> Option<ActionKind> {
    if has_dictation {
        return Some(ActionKind::Type);
    }
    if shortcut_for(text).is_some() {
        return Some(ActionKind::Shortcut);
    }
    let lower = text.trim().to_lowercase();
    let first = lower
        .split_whitespace()
        .next()
        .unwrap_or("")
        .trim_matches(|c: char| !c.is_alphanumeric());
    match first {
        "open" | "launch" => Some(ActionKind::Open),
        "switch" if lower.starts_with("switch to ") => Some(ActionKind::Open),
        "type" | "write" | "reply" | "fill" => Some(ActionKind::Type),
        "scroll" => Some(ActionKind::Scroll),
        "click" | "press" | "tap" | "choose" | "select" => Some(ActionKind::Click),
        _ => None,
    }
}

/// The pinned shortcut table, matched on the command's verb phrase.
const SHORTCUTS: [(&str, &str); 21] = [
    ("save", "cmd+s"),
    ("copy", "cmd+c"),
    ("paste", "cmd+v"),
    ("cut", "cmd+x"),
    ("select all", "cmd+a"),
    ("undo", "cmd+z"),
    ("redo", "cmd+shift+z"),
    ("find", "cmd+f"),
    ("print", "cmd+p"),
    ("new tab", "cmd+t"),
    ("close tab", "cmd+w"),
    ("new window", "cmd+n"),
    ("bold", "cmd+b"),
    ("italic", "cmd+i"),
    ("underline", "cmd+u"),
    ("zoom in", "cmd+="),
    ("zoom out", "cmd+-"),
    ("minimize", "cmd+m"),
    ("full screen", "ctrl+cmd+f"),
    ("reload", "cmd+r"),
    ("refresh", "cmd+r"),
];

/// Words before the verb phrase that do not change it: "press save", "hit undo".
const KEY_FILLERS: [&str; 3] = ["press", "hit", "please"];

/// The keys for a command whose verb phrase is in the pinned table: the command starts with
/// the phrase, whole words, case and punctuation ignored ("Save the file." → `cmd+s`). The
/// longest phrase wins.
pub fn shortcut_for(text: &str) -> Option<&'static str> {
    let words: Vec<String> = text
        .split_whitespace()
        .map(|w| {
            w.trim_matches(|c: char| !c.is_alphanumeric())
                .to_lowercase()
        })
        .filter(|w| !w.is_empty())
        .collect();
    let skip = words
        .iter()
        .take_while(|w| KEY_FILLERS.contains(&w.as_str()))
        .count();
    let words = &words[skip..];
    SHORTCUTS
        .iter()
        .filter(|(phrase, _)| {
            let phrase: Vec<&str> = phrase.split(' ').collect();
            words.len() >= phrase.len() && words.iter().zip(&phrase).all(|(w, p)| w == p)
        })
        .max_by_key(|(phrase, _)| phrase.len())
        .map(|(_, keys)| *keys)
}
