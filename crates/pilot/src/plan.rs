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

/// What a task's words said about a secret field: a password, passcode, passphrase, PIN,
/// security code, CVV or CVC ([`names_secret`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Secret {
    /// No value was said for one.
    #[default]
    None,
    /// A value was said for one and taken out of the words by rule: it is the task's
    /// `dictation`, and the text only names the field ("type into the password field").
    Taken,
    /// The words may hold a value for one that no rule could take out. The task never runs,
    /// and its text only names the field.
    Held,
}

/// One thing to do, in one window.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TaskSpec {
    /// The command as said, without a dangling "and" or "then". Words said with no command
    /// before them are their own task: the words themselves.
    pub text: String,
    /// Words to type exactly as said.
    pub dictation: Option<String>,
    /// The app the command names: "open Notes", "launch Safari", "switch to Mail", "… in Mail".
    pub app_hint: Option<String>,
    /// What the words said about a secret field.
    pub secret: Secret,
}

/// Each Command span takes the Dictation span right after it as its text to type. A Dictation
/// span with no command before it is typed where the user is. Edits are not tasks: they change
/// text already typed.
///
/// A value said for a secret field ([`names_secret`]) is taken out of the words by rule
/// ([`Secret`]): "set my PIN to 4321" types "4321" into the PIN field, and no model, trace, log
/// or skill sees it. Such words are cut at "before you" or "after you" first, so a trailing
/// clause is its own task and never part of the value.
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
                if dictation.is_none() {
                    if let Some(cut) = cut_clause(&text) {
                        tasks.extend(cut);
                        continue;
                    }
                    if let Some(task) = secret_task(&text) {
                        tasks.push(task);
                        continue;
                    }
                }
                if dictation.is_none()
                    && let Some((command, words)) = type_words(&text)
                {
                    (text, dictation) = (command, Some(words));
                }
                // Words to type into a field the command names as secret: a secret too.
                let secret = if dictation.is_some() && names_secret(&text) {
                    Secret::Taken
                } else {
                    Secret::None
                };
                tasks.push(TaskSpec {
                    app_hint: app_hint(&text),
                    text,
                    dictation,
                    secret,
                });
            }
            SpanLabel::Dictation => {
                if let Some(cut) = cut_clause(&span.text) {
                    tasks.extend(cut);
                } else if let Some(task) = secret_task(&span.text) {
                    tasks.push(task);
                } else {
                    tasks.push(TaskSpec {
                        text: span.text.clone(),
                        dictation: Some(span.text.clone()),
                        app_hint: None,
                        secret: Secret::None,
                    });
                }
            }
        }
    }
    tasks
}

// ---------------------------------------------------------------- secret fields

/// Words before "pin" that make it the noun ("my PIN"), not the verb ("pin this tab").
const PIN_LEADS: [&str; 4] = ["the", "my", "your", "a"];
/// Words after "pin" that make it the noun ("PIN code").
const PIN_TAILS: [&str; 2] = ["code", "number"];
/// Determiners a rule allows before a secret field: "set *my* PIN to …".
const SECRET_DETS: [&str; 3] = ["the", "my", "your"];
/// Words after a secret field that still name it: "the password *field*".
const SECRET_PLACES: [&str; 2] = ["field", "box"];
/// "set|change|fill in|fill|enter|put|update [the|my|your] <secret> [field] to|as|with VALUE".
const SET_LEADS: [&[&str]; 7] = [
    &["set"],
    &["change"],
    &["fill", "in"],
    &["fill"],
    &["enter"],
    &["put"],
    &["update"],
];
/// "fill in|enter|type|input [the|my|your] <secret> [field] VALUE", with no binding word.
const DIRECT_LEADS: [&[&str]; 4] = [&["fill", "in"], &["enter"], &["type"], &["input"]];
/// "type|enter|put|input VALUE in|into [the|my|your] <secret> [field]".
const TYPE_LEADS: [&str; 4] = ["type", "enter", "put", "input"];
/// Words that, right after a secret field, bind a value to it: "password *to* …".
const BIND_AFTER: [&str; 4] = ["to", "as", "is", "with"];
/// Words that, right before a secret field, bind a value said before them: "hunter2 *as* the
/// password".
const BIND_BEFORE: [&str; 4] = ["in", "into", "as", "with"];
/// Words right after a secret field that are no value: "enter the password *and* continue".
const NOT_A_VALUE: [&str; 9] = [
    "and", "then", "before", "after", "please", "now", "here", "again", "so",
];
/// Words before a binding word that are no value: "log *in* with my password".
const NO_VALUE_WORDS: [&str; 9] = [
    "in", "on", "up", "down", "back", "out", "here", "there", "please",
];
/// Verbs a request may open with before a binding word, besides [`COMMAND_VERBS`]: "*use*
/// hunter2 as the password" holds a value, "*log* in with my password" does not.
const MORE_VERBS: [&str; 7] = ["enter", "put", "use", "log", "sign", "tap", "input"];

fn bare(word: &str) -> String {
    word.trim_matches(|c: char| !c.is_alphanumeric())
        .to_lowercase()
}

/// The end (exclusive) of a secret field's noun that starts at word `i`, if one does. The
/// nouns are password, passcode, passphrase, PIN, security code, CVV and CVC, as whole words in
/// any case. "pin" counts only as the noun: after "the", "my", "your" or "a", or before "code"
/// or "number".
fn secret_at(words: &[String], i: usize) -> Option<usize> {
    let next = words.get(i + 1).map(String::as_str);
    match words[i].as_str() {
        "password" | "passcode" | "passphrase" | "cvv" | "cvc" => Some(i + 1),
        "security" if next == Some("code") => Some(i + 2),
        "pin" if next.is_some_and(|n| PIN_TAILS.contains(&n)) => Some(i + 2),
        "pin" if i > 0 && PIN_LEADS.contains(&words[i - 1].as_str()) => Some(i + 1),
        _ => None,
    }
}

/// Whether the words name a secret field: a password, passcode, passphrase, PIN, security
/// code, CVV or CVC, as whole words in any case ("pin" only as the noun).
pub fn names_secret(text: &str) -> bool {
    let words: Vec<String> = text.split_whitespace().map(bare).collect();
    (0..words.len()).any(|i| secret_at(&words, i).is_some())
}

/// Words that name a secret field, cut at "before you" or "after you" into their two tasks,
/// in the order they are to be done. `None` for words that name no secret field (the LLM split
/// orders those) or have no such clause.
fn cut_clause(text: &str) -> Option<Vec<TaskSpec>> {
    if !names_secret(text) {
        return None;
    }
    let lower = text.to_lowercase();
    let (at, sep, tail_first) = [(" before you ", false), (" after you ", true)]
        .into_iter()
        .filter_map(|(sep, tail_first)| lower.find(sep).map(|at| (at, sep, tail_first)))
        .min_by_key(|(at, ..)| *at)?;
    let head = split(&segment(text[..at].trim()));
    let tail = split(&segment(text[at + sep.len()..].trim()));
    Some(if tail_first {
        tail.into_iter().chain(head).collect()
    } else {
        head.into_iter().chain(tail).collect()
    })
}

/// The task for words that may say a value for a secret field: the value taken out
/// ([`Secret::Taken`]), or the task held when no rule can take it out ([`Secret::Held`]).
/// Either way the text only names the field. `None` when they say no value for one: "click the
/// password field", "show password", "forgot password".
///
/// The rules, matched on the whole task:
/// - "set|change|fill in|fill|enter|put|update [the|my|your] <secret> [field] to|as|with VALUE";
/// - "fill in|enter|type|input [the|my|your] <secret> [field] VALUE";
/// - "type|enter|put|input VALUE in|into [the|my|your] <secret> [field]";
/// - "[the|my|your] <secret> [field] is VALUE".
///
/// VALUE runs to the end of the task, without a final period, comma or semicolon. A binding
/// word ("to", "as", "is", "with" right after the field, or "in", "into", "as", "with" right
/// before it after a value) that no rule matches holds the task.
fn secret_task(text: &str) -> Option<TaskSpec> {
    let said: Vec<&str> = text.split_whitespace().collect();
    let words: Vec<String> = said.iter().map(|w| bare(w)).collect();
    let n = words.len();
    let (start, end) = (0..n).find_map(|i| secret_at(&words, i).map(|e| (i, e)))?;
    let noun = said[start..end]
        .iter()
        .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()))
        .collect::<Vec<_>>()
        .join(" ");
    // The field's phrase: [det] noun [field].
    let head = if start > 0 && SECRET_DETS.contains(&words[start - 1].as_str()) {
        start - 1
    } else {
        start
    };
    let after = if end < n && SECRET_PLACES.contains(&words[end].as_str()) {
        end + 1
    } else {
        end
    };
    let is = |i: usize, set: &[&str]| i < n && set.contains(&words[i].as_str());
    let led = |leads: &[&[&str]]| leads.iter().any(|lead| words[..head] == **lead);
    let value = |words: &[&str]| {
        let v = words.join(" ");
        let v = v.trim_end_matches(['.', ',', ';']).trim();
        (!v.is_empty()).then(|| v.to_string())
    };
    let taken = if led(&SET_LEADS) && is(after, &["to", "as", "with"]) {
        value(&said[after + 1..])
    } else if led(&DIRECT_LEADS) && after < n && !is(after, &NOT_A_VALUE) && !is(after, &BIND_AFTER)
    {
        value(&said[after..])
    } else if head == 0 && is(after, &["is"]) {
        value(&said[after + 1..])
    } else if after == n && head >= 3 && is(head - 1, &["in", "into"]) && is(0, &TYPE_LEADS) {
        value(&said[1..head - 1])
    } else {
        None
    };
    let field = format!("type into the {noun} field");
    if let Some(value) = taken {
        return Some(TaskSpec {
            text: field,
            dictation: Some(value),
            app_hint: None,
            secret: Secret::Taken,
        });
    }
    // A binding word right after the field, or one right before it with a value before that.
    let bound_after = is(after, &BIND_AFTER);
    let bound_before = head >= 1
        && is(head - 1, &BIND_BEFORE)
        && words[..head - 1].iter().enumerate().any(|(i, w)| {
            let verb =
                i == 0 && (COMMAND_VERBS.contains(&w.as_str()) || MORE_VERBS.contains(&w.as_str()));
            !verb && !NO_VALUE_WORDS.contains(&w.as_str())
        });
    (bound_after || bound_before).then_some(TaskSpec {
        text: field,
        dictation: None,
        app_hint: None,
        secret: Secret::Held,
    })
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

/// Whether a request needs the LLM to split it: the rule split found one task, yet the words
/// hold two or more command verbs ("save the draft before you send it"). A verb right after
/// another verb or after an article is the first one's object ("click reply", "press the send
/// button"), so it does not count. A request that names a secret field ([`names_secret`])
/// never does: it may hold the secret itself, so it is never sent whole to a model.
pub fn needs_llm_split(tasks: &[TaskSpec], text: &str) -> bool {
    if tasks.len() != 1 {
        return false;
    }
    if names_secret(text) {
        return false;
    }
    let words: Vec<String> = text.split_whitespace().map(bare).collect();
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
