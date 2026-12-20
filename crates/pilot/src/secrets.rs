//! Whether a request says a password, a code or another secret aloud. Such words go to no model.
//!
//! This is the one place that reads a request by rule, because it must run before any model
//! sees the words. It only refuses; what a request asks for is the agent's to read.

use wingsuit_proto::secret;

pub use wingsuit_proto::secret::names_secret;

/// Verbs a request may open with, so the words after one are not taken for a value.
const VERBS: &[&str] = &[
    "open", "close", "click", "press", "send", "save", "delete", "update", "go", "find", "search",
    "scroll", "type", "write", "reply", "select", "choose", "switch", "show", "hide", "copy",
    "paste", "undo", "redo", "new", "create", "add", "remove", "move", "rename", "play", "pause",
    "stop", "quit", "export", "print", "fill", "set", "change", "turn", "archive", "forward",
    // "*use* hunter2 as the password" holds a value, "*log* in with my password" does not.
    "enter", "put", "use", "log", "sign", "tap", "input",
];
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
/// Whether the words hold a value for a secret field, or may: any part of them, cut at
/// punctuation and at "and" or "then", from its start or from a verb on, that
/// [`says_value`]. Words that only name a secret field ("click the password field", "open the
/// password manager") hold none.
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
        VERBS.contains(&w.as_str())
    };
    parts.iter().any(|part| {
        let said: Vec<&str> = part.split_whitespace().collect();
        (0..said.len())
            .filter(|&i| i == 0 || verb(said[i]))
            .any(|i| {
                let tail = said[i..].join(" ");
                says_value(&tail)
            })
    })
}

/// Whether anything is left of the words after a secret field once trailing punctuation and
/// politeness are gone ("hunter2, please" is "hunter2", ", please" is nothing).
fn is_value(said: &[&str]) -> bool {
    let words: Vec<String> = said
        .iter()
        .map(|w| w.trim_end_matches(VALUE_PUNCT))
        .filter(|w| !w.is_empty())
        .map(secret::word)
        .collect();
    let mut left = words.as_slice();
    while let Some(polite) = POLITE_TAILS
        .iter()
        .find(|p| left.len() >= p.len() && left[left.len() - p.len()..].iter().eq(p.iter()))
    {
        left = &left[..left.len() - polite.len()];
    }
    !left.is_empty()
}

/// Whether the words say a value for the first secret field they name, or may.
///
/// The value is decided by the secret noun ([`names_secret`]), not by the verb: the words after
/// `[the|my|your] <noun> [field|box|input] [to|is|as|with|:|=]` are one. So are the words before
/// the field with a binding word between ("hunter2 as the password", "type hunter2 into the
/// password field"). Words after the field that are no value ([`NOT_A_VALUE`]) don't count,
/// except after "is" ("the password is wrong"), nor does a place ([`PLACE_WORDS`]), unless the
/// words enter something or have no verb at all.
fn says_value(text: &str) -> bool {
    let said: Vec<&str> = text.split_whitespace().collect();
    let words: Vec<String> = said.iter().map(|w| secret::word(w)).collect();
    let n = words.len();
    let Some((start, end)) = (0..n).find_map(|i| secret::secret_at(&words, i).map(|e| (i, e)))
    else {
        return false;
    };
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
    // "type hunter2 into the password field".
    if after == n && head >= 3 && is(head - 1, &["in", "into"]) && is(0, &TYPE_LEADS) {
        return true;
    }
    // A binding word right before the field, with a value before it: "use hunter2 as the PIN".
    let bound_before = head >= 1
        && is(head - 1, &BIND_BEFORE)
        && words[..head - 1].iter().enumerate().any(|(i, w)| {
            let verb = i == 0 && VERBS.contains(&w.as_str());
            !verb && !NO_VALUE_WORDS.contains(&w.as_str())
        });
    if bound_before {
        return true;
    }
    // [to|is|as|with|:|=] right after the field.
    let binder = after < n
        && (BINDERS.contains(&words[after].as_str()) || BINDER_SIGNS.contains(&said[after]));
    let from = after + usize::from(binder);
    if is(from, &NOT_A_VALUE) {
        return binder && words[after] == "is";
    }
    if is(from, &PLACE_WORDS) {
        let before = &words[..head];
        let enters = before.iter().any(|w| ENTER_VERBS.contains(&w.as_str()));
        return enters || !before.iter().any(|w| VERBS.contains(&w.as_str()));
    }
    binder || is_value(&said[from..])
}

/// Words that join commands. Left at the end of a command, they only mean more is coming.
const CONNECTOR_WORDS: [&str; 2] = ["and", "then"];
