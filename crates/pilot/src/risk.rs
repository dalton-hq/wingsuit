//! The risky-action rule floor: label and key patterns that always need a soft confirm,
//! whatever any model scored them.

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
];

/// Shortcuts that are risky on their own. Matched as chords: modifier order, case and
/// spelling aliases (`command`, `⌘`, `backspace`…) do not matter.
pub const RISKY_KEYS: &[&str] = &[
    "cmd+delete",
    "cmd+backspace",
    "cmd+shift+d",
    "cmd+return",
    "cmd+enter",
    "shift+cmd+delete",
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
fn chord(keys: &str) -> Vec<String> {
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
            "backspace" => "delete".to_string(),
            other => other.to_string(),
        })
        .filter(|p| !p.is_empty())
        .collect();
    parts.sort();
    parts
}

/// True when `label` contains a risky word or phrase as whole words, or `keys` is a risky shortcut.
pub fn rule_floor(label: &str, keys: Option<&str>) -> bool {
    if keys.is_some_and(|k| {
        let k = chord(k);
        !k.is_empty() && RISKY_KEYS.iter().any(|r| chord(r) == k)
    }) {
        return true;
    }
    let label_words = words(label);
    if label_words.is_empty() {
        return false;
    }
    RISKY_WORDS.iter().any(|phrase| {
        let phrase_words = words(phrase);
        label_words
            .windows(phrase_words.len())
            .any(|w| w == phrase_words.as_slice())
    })
}
