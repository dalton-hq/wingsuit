//! From spans to tasks: each command with the words it types, in the order said, plus the
//! pinned keyboard shortcuts a command can mean.

use serde_json::{Value, json};
use wingsuit_llm::router::{LlmRole, LlmRouter};
use wingsuit_llm::{Effort, LlmRequest, Part, StopReason};
use wingsuit_proto::screen::ActionKind;
use wingsuit_proto::secret;

use crate::fallback::{parse_json, system_prompt};
use crate::spans::{COMMAND_VERBS, Span, SpanLabel, segment};
use crate::vision::user;

/// The Plan role's stable instructions for splitting a request (≥ 512 tokens, so the prompt
/// cache applies).
pub const PLAN_PROMPT: &str = include_str!("prompts/plan.md");
/// Output budget of a split.
const SPLIT_MAX_TOKENS: u32 = 2048;

/// What a task's words said about a secret field: a password, passcode, passphrase, PIN,
/// security code, CVV, OTP, … ([`names_secret`]).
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

/// Determiners a rule allows before a secret field: "set *my* PIN to …".
const SECRET_DETS: [&str; 3] = ["the", "my", "your"];
/// Words after a secret noun that still name its field: "the password *field*".
const SECRET_PLACES: [&str; 3] = ["field", "box", "input"];
/// Verbs of entering or changing. With one before a secret noun, the words after the noun are
/// its value ("fill in" is "fill").
const ENTER_VERBS: [&str; 11] = [
    "set", "fill", "type", "enter", "input", "put", "use", "update", "change", "paste", "write",
];
/// Words that, right after a secret field, bind the value after them to it: "password *to* …".
const BINDERS: [&str; 4] = ["to", "is", "as", "with"];
/// Binders said as a sign: "password *:* …", "password *=* …".
const BINDER_SIGNS: [&str; 2] = [":", "="];
/// "type|enter|put|input VALUE in|into [the|my|your] <secret> [field]".
const TYPE_LEADS: [&str; 4] = ["type", "enter", "put", "input"];
/// Words that, right before a secret field, bind a value said before them: "hunter2 *as* the
/// password".
const BIND_BEFORE: [&str; 4] = ["in", "into", "as", "with"];
/// First words after a secret field (and its binder) that are no value: connectors, words
/// about the field ("wrong", "reveal"), times, and the nouns of compounds ("password
/// manager", "password reset page").
const NOT_A_VALUE: [&str; 52] = [
    "and",
    "then",
    "before",
    "after",
    "now",
    "here",
    "again",
    "so",
    "or",
    "but",
    "if",
    "when",
    "too",
    "also",
    "wrong",
    "incorrect",
    "invalid",
    "expired",
    "reveal",
    "show",
    "hide",
    "see",
    "visible",
    "hidden",
    "today",
    "tomorrow",
    "later",
    "soon",
    "manager",
    "reset",
    "settings",
    "preferences",
    "requirements",
    "rules",
    "hint",
    "strength",
    "link",
    "page",
    "screen",
    "form",
    "menu",
    "prompt",
    "dialog",
    "window",
    "tab",
    "button",
    "option",
    "options",
    "label",
    "section",
    "panel",
    "recovery",
];
/// First words after a secret field that start a place or an owner, not a value: "the password
/// *for* my bank", "the password field *in* the login form".
const PLACE_WORDS: [&str; 13] = [
    "for", "from", "on", "at", "of", "in", "into", "under", "below", "above", "by", "inside",
    "within",
];
/// Trailing politeness, never part of a value: "… hunter2, *please*".
const POLITE_TAILS: [&[&str]; 3] = [&["please"], &["thanks"], &["thank", "you"]];
/// Punctuation at a value's end, never part of it.
const VALUE_PUNCT: [char; 6] = ['.', ',', ';', '!', '?', ':'];
/// Words before a binding word that are no value: "log *in* with my password".
const NO_VALUE_WORDS: [&str; 9] = [
    "in", "on", "up", "down", "back", "out", "here", "there", "please",
];
/// Verbs a request may open with before a binding word, besides [`COMMAND_VERBS`]: "*use*
/// hunter2 as the password" holds a value, "*log* in with my password" does not.
const MORE_VERBS: [&str; 7] = ["enter", "put", "use", "log", "sign", "tap", "input"];

/// Whether the words name a secret field: a password, passcode, passphrase, PIN, security
/// code, verification code, one-time code, OTP, 2FA code, CVV, CVC or SSN, as whole words in
/// any case ("pin" only as the noun).
pub fn names_secret(text: &str) -> bool {
    secret::names_secret(text)
}

/// Words that name a secret field, cut at "before you" or "after you" into their two tasks,
/// in the order they are to be done. `None` for words that name no secret field (the LLM split
/// orders those) or have no such clause.
fn cut_clause(text: &str) -> Option<Vec<TaskSpec>> {
    if !names_secret(text) {
        return None;
    }
    // Only split on a connector outside the quoted value. Both operations
    // preserve byte offsets even in a value with non-ASCII characters.
    let lower = crate::spans::command_shape(text).to_ascii_lowercase();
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

/// The value in the words said after a secret field: without trailing punctuation or
/// politeness ("hunter2, please" is "hunter2"). `None` when nothing is left.
fn value_of(said: &[&str]) -> Option<String> {
    let mut words: Vec<&str> = said.to_vec();
    while let Some(last) = words.last_mut() {
        let cut = last.trim_end_matches(VALUE_PUNCT);
        if cut.is_empty() {
            words.pop();
            continue;
        }
        *last = cut;
        let tail = POLITE_TAILS.iter().find(|polite| {
            words.len() >= polite.len()
                && words[words.len() - polite.len()..]
                    .iter()
                    .zip(polite.iter())
                    .all(|(w, p)| secret::word(w) == *p)
        });
        match tail {
            Some(polite) => words.truncate(words.len() - polite.len()),
            None => break,
        }
    }
    let v = words.join(" ");
    (!v.is_empty()).then_some(v)
}

/// The task for words that may say a value for a secret field: the value taken out
/// ([`Secret::Taken`]), or the task held when no rule can take it out ([`Secret::Held`]).
/// Either way the text only names the field. `None` when they say no value for one: "click the
/// password field", "show password", "open the password manager".
///
/// The value is decided by the secret noun ([`names_secret`]), not by the verb: the words after
/// `[the|my|your] <noun> [field|box|input] [to|is|as|with|:|=]` are its value. It is taken out
/// when a verb of entering or changing ([`ENTER_VERBS`]) comes before the noun, or when the
/// words are "[the|my|your] <noun> is VALUE" alone; otherwise the task is held. Words after the
/// field that are no value ([`NOT_A_VALUE`]) leave the task as said, except after "is" ("the
/// password is wrong" is held: it is never typed). A place word after it ([`PLACE_WORDS`])
/// holds the task when it enters something or has no verb at all. Also taken: "type|enter|
/// put|input VALUE in|into [the|my|your] <noun> [field]". A value said before the field with a
/// binding word ("hunter2 as the password") is otherwise held.
fn secret_task(text: &str) -> Option<TaskSpec> {
    let said: Vec<&str> = text.split_whitespace().collect();
    let words: Vec<String> = said.iter().map(|w| secret::word(w)).collect();
    let n = words.len();
    let (start, end) = (0..n).find_map(|i| secret::secret_at(&words, i).map(|e| (i, e)))?;
    let noun = said[start..end]
        .iter()
        .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()))
        .collect::<Vec<_>>()
        .join(" ");
    // The field's phrase: [det] noun [field words].
    let head = if start > 0 && SECRET_DETS.contains(&words[start - 1].as_str()) {
        start - 1
    } else {
        start
    };
    let mut after = end;
    while after < n && SECRET_PLACES.contains(&words[after].as_str()) {
        after += 1;
    }
    let is = |i: usize, set: &[&str]| i < n && set.contains(&words[i].as_str());
    let before = &words[..head];
    let enters = before.iter().any(|w| ENTER_VERBS.contains(&w.as_str()));
    let commands = enters
        || before
            .iter()
            .any(|w| COMMAND_VERBS.contains(&w.as_str()) || MORE_VERBS.contains(&w.as_str()));
    let field = format!("type into the {noun} field");
    let taken = |value: String| TaskSpec {
        text: field.clone(),
        dictation: Some(value),
        app_hint: None,
        secret: Secret::Taken,
    };
    let held = TaskSpec {
        text: field.clone(),
        dictation: None,
        app_hint: None,
        secret: Secret::Held,
    };

    // "type hunter2 into the password field".
    if after == n && head >= 3 && is(head - 1, &["in", "into"]) && is(0, &TYPE_LEADS) {
        return Some(value_of(&said[1..head - 1]).map_or(held, taken));
    }
    // A binding word right before the field, with a value before it: "use hunter2 as the PIN".
    let bound_before = head >= 1
        && is(head - 1, &BIND_BEFORE)
        && words[..head - 1].iter().enumerate().any(|(i, w)| {
            let verb =
                i == 0 && (COMMAND_VERBS.contains(&w.as_str()) || MORE_VERBS.contains(&w.as_str()));
            !verb && !NO_VALUE_WORDS.contains(&w.as_str())
        });
    if bound_before {
        return Some(held);
    }
    // [to|is|as|with|:|=] right after the field.
    let binder = (after < n
        && (BINDERS.contains(&words[after].as_str()) || BINDER_SIGNS.contains(&said[after])))
    .then(|| words[after].clone());
    let from = after + usize::from(binder.is_some());
    let stated = binder.as_deref() == Some("is");
    if from < n && NOT_A_VALUE.contains(&words[from].as_str()) {
        return stated.then_some(held);
    }
    if from < n && PLACE_WORDS.contains(&words[from].as_str()) {
        return (enters || !commands).then_some(held);
    }
    let Some(value) = value_of(&said[from..]) else {
        return binder.is_some().then_some(held);
    };
    Some(if enters || (head == 0 && stated) {
        taken(value)
    } else {
        held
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
/// Filler at either end ("uhh …", "… will ya") is not part of it ([`crate::text::unfilled`]).
fn app_hint(text: &str) -> Option<String> {
    let text = crate::text::unfilled(text);
    // unfilled normalizes separators to one space. Keep a label such as
    // “Open in Finder” together, while preserving the actual app spelling.
    let shape = crate::spans::command_shape(&text);
    let words: Vec<&str> = shape
        .split(' ')
        .scan(0, |start, word| {
            let end = *start + word.len();
            let original = &text[*start..end];
            *start = end + 1;
            Some(original)
        })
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
    let lower = crate::text::unfilled(text).to_lowercase();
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
        "click" | "press" | "tap" | "choose" | "select" | "flip" | "toggle" => {
            Some(ActionKind::Click)
        }
        "turn" if lower.starts_with("turn on ") || lower.starts_with("turn off ") => {
            Some(ActionKind::Click)
        }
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
    // Verbs inside text the user supplied verbatim are content, even if
    // they happen to read like a sequence of commands.
    if tasks.len() != 1 || tasks[0].dictation.is_some() {
        return false;
    }
    if names_secret(text) {
        return false;
    }
    let words: Vec<String> = crate::spans::command_shape(text)
        .split_whitespace()
        .map(secret::word)
        .collect();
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
