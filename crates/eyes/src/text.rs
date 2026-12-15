//! Tokenising spoken and on-screen text.

/// Words that carry no meaning for matching a command to a label.
pub const STOPWORDS: &[&str] = &[
    "the", "a", "an", "to", "and", "then", "please", "on", "in", "of", "it", "that", "this", "my",
    "me", "for", "with", "now", "can", "you", "wingsuit", "hey", "ok", "okay", "um", "uh",
];

/// Lowercase `s`, split on non-alphanumerics (apostrophes stay inside words),
/// then drop [`STOPWORDS`].
pub fn words(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let flush = |cur: &mut String, out: &mut Vec<String>| {
        while cur.ends_with('\'') {
            cur.pop();
        }
        if !cur.is_empty() && !STOPWORDS.contains(&cur.as_str()) {
            out.push(std::mem::take(cur));
        } else {
            cur.clear();
        }
    };
    for ch in s.chars() {
        if ch.is_alphanumeric() {
            cur.extend(ch.to_lowercase());
        } else if (ch == '\'' || ch == '\u{2019}') && !cur.is_empty() {
            cur.push('\'');
        } else {
            flush(&mut cur, &mut out);
        }
    }
    flush(&mut cur, &mut out);
    out
}
