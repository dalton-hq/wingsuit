//! The risky-action rule floor: label and key patterns that always need a soft confirm,
//! whatever any model says of them. The model marks what it adds (`crate::drive::risky`).

use wingsuit_proto::screen::MenuCommand;

/// Words and phrases that make an action risky. Matched as whole words, case-insensitive.
pub const RISKY_WORDS: &[&str] = &[
    "send",
    "send now",
    "reply all",
    "forward",
    "delete",
    "delete forever",
    "remove",
    "move to trash",
    "trash",
    "empty trash",
    // The Trash, on a Mac set to British English.
    "move to bin",
    "bin",
    "erase",
    "pay",
    "pay now",
    "buy",
    "buy now",
    "purchase",
    "place order",
    "order",
    "checkout",
    "post",
    "publish",
    "tweet",
    "submit",
    "transfer",
    "unsubscribe",
    "sign out",
    "log out",
    "discard",
    "overwrite",
    "replace all",
    // Irreversible, in no category of their own: `Other`, which always confirms.
    "don't save",
    "decline",
    "quit",
    "leave",
    "block",
    "restart",
    "shut down",
    "turn off",
    "disable",
    "revert",
    "reset",
];

/// Shortcuts that are risky on their own. Matched as chords: modifier order, case and
/// spelling aliases (`command`, `⌘`, `backspace`…) do not matter. macOS gives ⌘W, ⌘Q and ⌘Z
/// the same meaning in every app and language: close, quit, undo.
pub const RISKY_KEYS: &[&str] = &[
    "cmd+delete",
    "cmd+backspace",
    "cmd+shift+d",
    "cmd+return",
    "cmd+enter",
    "shift+cmd+delete",
    "cmd+w",
    "cmd+q",
    "cmd+z",
];

/// Lowercased alphanumeric words of `s`; every other character separates words.
fn words(s: &str) -> Vec<String> {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// Canonical form of a chord: lowercased parts with aliases mapped, sorted so order is moot.
/// Symbol modifiers (`⌘⇧`) count as parts even without a `+` between them.
pub(crate) fn chord(keys: &str) -> Vec<String> {
    let spaced = keys
        .replace('⌘', "cmd+")
        .replace('⌥', "alt+")
        .replace('⌃', "ctrl+")
        .replace('⇧', "shift+");
    let mut parts: Vec<String> = spaced
        .split('+')
        .map(|p| match p.trim().to_lowercase().as_str() {
            "command" => "cmd".to_string(),
            "option" | "opt" => "alt".to_string(),
            "control" => "ctrl".to_string(),
            "backspace" | "del" | "forwarddelete" | "⌫" | "⌦" => "delete".to_string(),
            other => other.to_string(),
        })
        .filter(|p| !p.is_empty())
        .collect();
    parts.sort();
    parts
}

/// Modifiers a chord may add to ⌘Delete, ⌘W, ⌘Q or ⌘Z and still delete, close, quit or undo.
const MODIFIERS: &[&str] = &["alt", "cmd", "ctrl", "fn", "shift"];
const DELETE_KEY: &[&str] = &["delete"];
/// Close, quit and undo, whatever is added (⌥⌘W closes every window, ⇧⌘Q logs out).
const END_KEYS: &[&str] = &["w", "q", "z"];

/// True when `keys` is one of `list`, or ⌘ with one key of `with_any` and any more modifiers
/// (⌥⇧⌘Delete empties Finder's Trash with no dialog).
fn chord_in(keys: Option<&str>, list: &[&str], with_any: &[&str]) -> bool {
    let Some(k) = keys.map(chord).filter(|k| !k.is_empty()) else {
        return false;
    };
    let held = |p: &String| MODIFIERS.contains(&p.as_str());
    let any = || {
        let pressed: Vec<&String> = k.iter().filter(|p| !held(p)).collect();
        k.iter().any(|p| p == "cmd")
            && matches!(pressed.as_slice(), [one] if with_any.contains(&one.as_str()))
    };
    list.iter().any(|r| chord(r) == k) || any()
}

/// True when `label` contains a risky word or phrase as whole words, or `keys` is a risky shortcut.
pub fn rule_floor(label: &str, keys: Option<&str>) -> bool {
    if chord_in(keys, RISKY_KEYS, &[DELETE_KEY, END_KEYS].concat()) {
        return true;
    }
    let label_words = words(label);
    RISKY_WORDS.iter().any(|p| has_phrase(&label_words, p))
}

/// True when `phrase`'s words appear in a row in `label_words`.
fn has_phrase(label_words: &[String], phrase: &str) -> bool {
    let phrase_words = words(phrase);
    !label_words.is_empty()
        && label_words
            .windows(phrase_words.len())
            .any(|w| w == phrase_words.as_slice())
}

/// What kind of risky action a rule-floor match is. The user picks which kinds get the
/// countdown; `Other` always does.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum RiskCategory {
    Send,
    Delete,
    Pay,
    Post,
    Other,
}

impl RiskCategory {
    pub const ALL: [RiskCategory; 5] = [
        RiskCategory::Send,
        RiskCategory::Delete,
        RiskCategory::Pay,
        RiskCategory::Post,
        RiskCategory::Other,
    ];

    /// Whether `word` is this category's name, in any case.
    pub(crate) fn is(self, word: &str) -> bool {
        let name = match self {
            RiskCategory::Send => "send",
            RiskCategory::Delete => "delete",
            RiskCategory::Pay => "pay",
            RiskCategory::Post => "post",
            RiskCategory::Other => "other",
        };
        word.trim().eq_ignore_ascii_case(name)
    }

    /// The category of an action judged twice: the one both say, else `Other`, so it is always
    /// confirmed whichever categories the user turned off.
    pub(crate) fn with(self, other: RiskCategory) -> RiskCategory {
        if self == other {
            self
        } else {
            RiskCategory::Other
        }
    }
}

const SEND_WORDS: &[&str] = &[
    "send",
    "send now",
    "reply all",
    "forward",
    "submit",
    "transfer",
];
const SEND_KEYS: &[&str] = &["cmd+return", "cmd+enter", "cmd+shift+d"];
const DELETE_WORDS: &[&str] = &[
    "delete",
    "delete forever",
    "remove",
    "move to trash",
    "trash",
    "empty trash",
    "move to bin",
    "bin",
    "erase",
    "discard",
    "overwrite",
    "replace all",
];
const DELETE_KEYS: &[&str] = &["cmd+delete", "cmd+backspace", "shift+cmd+delete"];
const PAY_WORDS: &[&str] = &[
    "pay",
    "pay now",
    "buy",
    "buy now",
    "purchase",
    "place order",
    "order",
    "checkout",
];
const POST_WORDS: &[&str] = &["post", "publish", "tweet"];

/// The category of a rule-floor match, or `None` when `label` and `keys` are not risky.
///
/// A match with words or keys from two categories ("Submit order") is `Other`, so it is always
/// confirmed whichever categories the user turned off.
pub fn category(label: &str, keys: Option<&str>) -> Option<RiskCategory> {
    if !rule_floor(label, keys) {
        return None;
    }
    let label_words = words(label);
    let words_in = |list: &[&str]| list.iter().any(|p| has_phrase(&label_words, p));
    let found: Vec<RiskCategory> = [
        (
            RiskCategory::Send,
            words_in(SEND_WORDS) || chord_in(keys, SEND_KEYS, &[]),
        ),
        (
            RiskCategory::Delete,
            words_in(DELETE_WORDS) || chord_in(keys, DELETE_KEYS, DELETE_KEY),
        ),
        (RiskCategory::Pay, words_in(PAY_WORDS)),
        (RiskCategory::Post, words_in(POST_WORDS)),
    ]
    .into_iter()
    .filter_map(|(cat, hit)| hit.then_some(cat))
    .collect();
    match found.as_slice() {
        [one] => Some(*one),
        _ => Some(RiskCategory::Other),
    }
}

/// The floor's category for a menu command, by its title and its own shortcut, which says what
/// it does in every language. A menu's Close ends what is open; a dialog's Close button only
/// puts the dialog away, so the word alone is no risk elsewhere.
pub(crate) fn command(m: &MenuCommand) -> Option<RiskCategory> {
    let title = m.path.last().map_or("", String::as_str);
    category(title, m.shortcut.as_deref())
        .or_else(|| has_phrase(&words(title), "close").then_some(RiskCategory::Other))
}

/// What two judgements of one action come to: a missing one adds nothing.
pub(crate) fn both(a: Option<RiskCategory>, b: Option<RiskCategory>) -> Option<RiskCategory> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.with(b)),
        (a, b) => a.or(b),
    }
}
