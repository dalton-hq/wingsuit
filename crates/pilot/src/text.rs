//! Text matching shared by the controller, teach mode and the agent manager, so a stop word,
//! a how-to question and an app named in the words are all read the same way.

/// Lower case, no punctuation at either end of a word, single spaces. Quote marks at a word's
/// edges go too, straight or curly; an apostrophe inside a word stays.
/// "  Stop! " → "stop"; "How do I reply?" → "how do i reply"; "in 'Numbers'" → "in numbers";
/// "don't" → "don't".
pub(crate) fn words(text: &str) -> String {
    text.split_whitespace()
        .map(|w| {
            w.trim_matches(|c: char| !c.is_alphanumeric())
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

    /// Quote marks at a word's edges go, straight or curly; an apostrophe inside a word stays.
    #[test]
    fn words_trims_quote_marks_and_keeps_inner_apostrophes() {
        assert_eq!(words("in 'Numbers'"), "in numbers");
        assert_eq!(words("in \"Numbers\""), "in numbers");
        assert_eq!(words("in ‘Numbers’"), "in numbers");
        assert_eq!(words("in “Numbers”"), "in numbers");
        assert_eq!(words("'B'"), "b");
        assert_eq!(words("don't"), "don't");
        assert_eq!(words("‘don’t’"), "don’t");
    }
}
