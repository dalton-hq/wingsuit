//! From spans to tasks: each command with the words it types, in the order said, plus the
//! pinned keyboard shortcuts a command can mean.

use serde_json::{Value, json};
use wingsuit_llm::router::{LlmRole, LlmRouter};
use wingsuit_llm::{Effort, LlmRequest, Part, StopReason};
use wingsuit_proto::screen::ActionKind;

use crate::fallback::{parse_json, system_prompt};
use crate::spans::{COMMAND_VERBS, Span, SpanLabel, segment};
use crate::vision::user;

/// The Plan role's stable instructions for splitting a request (≥ 512 tokens, so the prompt
/// cache applies).
pub const PLAN_PROMPT: &str = include_str!("prompts/plan.md");
/// Output budget of a split.
const SPLIT_MAX_TOKENS: u32 = 2048;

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

/// The app a command names, if it names one: what follows the last "in" or "on", or else the
/// object of "open", "launch" or "switch to". "open the File menu in Numbers" names Numbers.
fn app_hint(text: &str) -> Option<String> {
    let words: Vec<&str> = text
        .split_whitespace()
        .map(|w| w.trim_end_matches(['.', ',', '!', '?', ';', ':']))
        .filter(|w| !w.is_empty())
        .collect();
    let lower: Vec<String> = words.iter().map(|w| w.to_lowercase()).collect();
    let rest = |from: usize| (from < words.len()).then(|| words[from..].join(" "));
    let object = match lower.as_slice() {
        [first, ..] if first == "open" || first == "launch" => 1,
        [first, second, ..] if first == "switch" && second == "to" => 2,
        _ => 0,
    };
    match lower.iter().rposition(|w| w == "in" || w == "on") {
        Some(at) if at > object => rest(at + 1),
        _ if object > 0 => rest(object),
        _ => None,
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

// ---------------------------------------------------------------- the LLM split

/// Words after which a command verb names a thing ("click the reply button"), not a command.
const OBJECT_LEADS: &[&str] = &["the", "a", "an", "this", "that", "my", "its"];

/// Secret fields, as whole words. A request that names one may hold the secret itself, so it
/// is never sent whole to a model for a split: the rule split stands.
const SECRET_FIELDS: [&str; 7] = [
    "password",
    "passcode",
    "passphrase",
    "pin",
    "security code",
    "cvv",
    "cvc",
];

/// Whether a request needs the LLM to split it: the rule split found one task, yet the words
/// hold two or more command verbs ("save the draft before you send it"). A verb right after
/// another verb or after an article is the first one's object ("click reply", "press the send
/// button"), so it does not count. A request that names a secret field ([`SECRET_FIELDS`])
/// never does.
pub fn needs_llm_split(tasks: &[TaskSpec], text: &str) -> bool {
    if tasks.len() != 1 {
        return false;
    }
    let words: Vec<String> = text
        .split_whitespace()
        .map(|w| {
            w.trim_matches(|c: char| !c.is_alphanumeric())
                .to_lowercase()
        })
        .collect();
    let padded = format!(" {} ", words.join(" "));
    if SECRET_FIELDS
        .iter()
        .any(|f| padded.contains(&format!(" {f} ")))
    {
        return false;
    }
    let is_verb = |w: &str| COMMAND_VERBS.contains(&w);
    let verbs = words
        .iter()
        .enumerate()
        .filter(|(i, w)| {
            is_verb(w)
                && !i.checked_sub(1).is_some_and(|p| {
                    is_verb(&words[p]) || OBJECT_LEADS.contains(&words[p].as_str())
                })
        })
        .count();
    verbs >= 2
}

/// `{steps: [{app: string | null, instruction: string}]}`, with no reasoning fields.
pub fn split_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "steps": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "app": {"anyOf": [{"type": "string"}, {"type": "null"}]},
                        "instruction": {"type": "string"}
                    },
                    "required": ["app", "instruction"],
                    "additionalProperties": false
                }
            }
        },
        "required": ["steps"],
        "additionalProperties": false
    })
}

/// The Plan role's split of `text` into tasks, in order. Each instruction goes through the rule
/// split again, so words to type keep their exact form; the LLM's app, when it names one, is
/// the task's app. Empty when the call fails or the answer does not parse: the rule split
/// stands then.
pub async fn split_with_llm(llm: &LlmRouter, text: &str) -> Vec<TaskSpec> {
    split_with_llm_and(llm, text, "").await
}

/// [`split_with_llm`] with the user's own instructions after the stable prompt.
pub(crate) async fn split_with_llm_and(llm: &LlmRouter, text: &str, custom: &str) -> Vec<TaskSpec> {
    let (client, model) = llm.pick(LlmRole::Plan);
    let req = LlmRequest {
        system: system_prompt(PLAN_PROMPT, custom),
        messages: user(vec![Part::Text(format!("<transcript>{text}</transcript>"))]),
        max_tokens: SPLIT_MAX_TOKENS,
        effort: Some(Effort::Low),
        json_schema: Some(split_schema()),
    };
    let Ok(res) = client.complete(&model, &req).await else {
        return Vec::new();
    };
    if res.stop != StopReason::EndTurn {
        return Vec::new();
    }
    let Some(steps) =
        parse_json(&res.text).and_then(|v| v.get("steps").and_then(Value::as_array).cloned())
    else {
        return Vec::new();
    };
    let mut tasks = Vec::new();
    for step in steps {
        let Some(instruction) = step.get("instruction").and_then(Value::as_str) else {
            return Vec::new();
        };
        let app = step
            .get("app")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|a| !a.is_empty())
            .map(str::to_string);
        for mut task in split(&segment(instruction.trim())) {
            if app.is_some() {
                task.app_hint = app.clone();
            }
            tasks.push(task);
        }
    }
    tasks
}
