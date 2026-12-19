//! Shared pieces of every model call: a role's system prompt and its JSON answer.
//!
//! Each role's prompt is a stable prefix with the user's own instructions after it, so the
//! prefix stays byte-stable for the prompt cache.

use serde_json::Value;

/// A role's system prompt: the stable instructions first, then the user's own, if any.
/// Nothing variable goes here, so the prefix stays byte-stable for the prompt cache.
pub fn system_prompt(stable: &str, custom: &str) -> String {
    let custom = custom.trim();
    if custom.is_empty() {
        stable.to_string()
    } else {
        format!("{stable}\n\nThe user's own instructions:\n{custom}")
    }
}

/// A model's JSON answer. Tolerates whitespace and a trailing `;`.
pub(crate) fn parse_json(text: &str) -> Option<Value> {
    serde_json::from_str(text.trim().trim_end_matches(';').trim()).ok()
}
