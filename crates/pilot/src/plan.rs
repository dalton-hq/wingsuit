//! From spans to tasks: each command with the words it types, in the order said, plus the
//! pinned keyboard shortcuts a command can mean.

use wingsuit_proto::secret;

use crate::spans::COMMAND_VERBS;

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

/// Whether the words hold a value for a secret field, or may: any part of them, cut at
/// punctuation and at "and" or "then", from its start or from a verb on, that
/// [`secret_task`] takes a value from or holds. Such words never go to a model. Words that only name a secret field
/// ("click the password field", "open the password manager") hold none.
pub fn holds_secret(text: &str) -> bool {
    if !names_secret(text) {
        return false;
    }
    let mut parts = vec![text.to_string()];
    for piece in text.split([',', ';', '!', '?']) {
        let mut clause: Vec<&str> = Vec::new();
        for word in piece.split_whitespace() {
            if CONNECTOR_WORDS.contains(&secret::word(word).as_str()) {
                parts.push(clause.join(" "));
                clause.clear();
            } else {
                clause.push(word);
            }
        }
        parts.push(clause.join(" "));
    }
    // A clause starts at a part's first word or at a verb that starts a command.
    let verb = |w: &str| {
        let w = secret::word(w);
        [COMMAND_VERBS, &MORE_VERBS, &ENTER_VERBS, &TYPE_LEADS]
            .iter()
            .any(|set| set.contains(&w.as_str()))
    };
    parts.iter().any(|part| {
        let said: Vec<&str> = part.split_whitespace().collect();
        (0..said.len())
            .filter(|&i| i == 0 || verb(said[i]))
            .any(|i| {
                let tail = said[i..].join(" ");
                names_secret(&tail) && secret_task(&tail).is_some()
            })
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

/// Words that join commands. Left at the end of a command, they only mean more is coming.
const CONNECTOR_WORDS: [&str; 2] = ["and", "then"];

// ---------------------------------------------------------------- the LLM split
