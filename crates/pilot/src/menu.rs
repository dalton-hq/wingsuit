//! Menu-bar commands in a step: the risk floor for menu titles.

/// A title as words: lowercased, punctuation and ellipses stripped, nothing dropped.
fn normalize_title(title: &str) -> Vec<String> {
    title
        .split(|c: char| !(c.is_alphanumeric() || c == '\'' || c == '\u{2019}'))
        .map(|w| {
            w.trim_matches(|c: char| !c.is_alphanumeric())
                .to_lowercase()
                .replace('\u{2019}', "'")
        })
        .filter(|w| !w.is_empty())
        .collect()
}

/// Menu words that end, close or lose something (pinned): a menu command with one is Risky and
/// counts down, as a button with a risky word does (`risk::RISKY_WORDS` covers the rest).
const MENU_RISKY: [&[&str]; 9] = [
    &["quit"],
    &["close"],
    &["restart"],
    &["shut", "down"],
    &["log", "out"],
    &["don't", "save"],
    &["revert"],
    &["reset"],
    &["empty", "trash"],
];

/// Whether a menu title (or a window button's name) ends, closes or loses something, beyond
/// what the shared rule floor catches.
pub fn menu_risky(title: &str) -> bool {
    let words = normalize_title(title);
    crate::risk::rule_floor(title, None)
        || MENU_RISKY.iter().any(|p| {
            words
                .windows(p.len())
                .any(|w| w.iter().zip(p.iter()).all(|(a, b)| a == b))
        })
}
