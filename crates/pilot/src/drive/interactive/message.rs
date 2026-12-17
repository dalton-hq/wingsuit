//! Keep explanations short enough for the status panel without cutting a
//! word or dropping a final question. This is only for user-facing blockers.
const LIMIT: usize = 240;
const QUESTION: &str = "Which page or control should I use to continue?";
const BLOCKED: &str = "I couldn't verify the next step on this page. Tell me which control to use or give me a direct link.";

pub(super) fn explain(text: &str, asking: bool, secrets: &[String]) -> String {
    let fallback = if asking { QUESTION } else { BLOCKED };
    let clean = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if clean.is_empty()
        || crate::sources::confidential(&clean)
        || secrets
            .iter()
            .any(|s| !s.is_empty() && (text.contains(s) || clean.contains(s)))
    {
        return fallback.into();
    }
    if clean.chars().count() <= LIMIT {
        return clean;
    }
    let mut start = 0;
    let mut sentences = vec![];
    for (i, c) in clean.char_indices() {
        let end = i + c.len_utf8();
        if matches!(c, '.' | '!' | '?' | '。' | '！' | '？')
            && (end == clean.len() || clean[end..].starts_with(' '))
        {
            let sentence = clean[start..end].trim();
            if sentence.chars().count() <= LIMIT && !sentence.ends_with("...") {
                sentences.push(sentence);
            }
            start = end;
        }
    }
    let Some(&last) = sentences.last() else {
        return fallback.into();
    };
    if asking && !last.ends_with(['?', '？']) {
        return QUESTION.into();
    }
    let first = sentences[0];
    if first != last && first.chars().count() + last.chars().count() < LIMIT {
        format!("{first} {last}")
    } else {
        last.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_blockers_keep_the_cause_and_the_final_next_step() {
        let explanation = format!(
            "The document is read-only. {}. Can you open an editable copy?",
            "More context ".repeat(38)
        );
        assert_eq!(
            explain(&explanation, true, &[]),
            "The document is read-only. Can you open an editable copy?"
        );
        let single = "長".repeat(400);
        assert_eq!(explain(&single, false, &[]), BLOCKED);
        assert_eq!(explain(&single, true, &[]), QUESTION);
        assert_eq!(explain("No matches", false, &[]), "No matches");
        assert_eq!(
            explain(
                "Choose another option. Keep violet hidden.",
                false,
                &["violet".into()]
            ),
            BLOCKED
        );
        assert_eq!(explain("What is the password?", true, &[]), QUESTION);
    }
}
