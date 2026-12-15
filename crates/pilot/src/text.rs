//! Text matching shared by the controller, teach mode and the agent manager, so a stop word,
//! a how-to question and an app named in the words are all read the same way.

/// Lower case, no punctuation at either end of a word (an apostrophe is kept), single spaces.
/// "  Stop! " → "stop"; "How do I reply?" → "how do i reply".
pub(crate) fn words(text: &str) -> String {
    text.split_whitespace()
        .map(|w| {
            w.trim_matches(|c: char| !c.is_alphanumeric() && c != '\'')
                .to_lowercase()
        })
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::words;

    #[test]
    fn words_normalises_case_punctuation_and_spaces() {
        assert_eq!(words("  Stop! "), "stop");
        assert_eq!(words("How do I reply?"), "how do i reply");
        assert_eq!(words("Don't, please."), "don't please");
        assert_eq!(
            words("update totals in Numbers"),
            "update totals in numbers"
        );
        assert_eq!(words("— …"), "");
    }
}
