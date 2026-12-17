//! A request for bare numbers still has descriptive field names in its
//! instructions. Keep those words out of the answer without choosing,
//! changing, reordering, rounding or discarding any calculated value.

use crate::text::words;

fn bare_directive(text: &str) -> bool {
    let tokens = text.split_whitespace().collect::<Vec<_>>();
    for (i, word) in tokens.iter().enumerate() {
        if !matches!(*word, "only" | "just" | "solely") {
            continue;
        }
        if *word == "only"
            && i > 0
            && matches!(tokens[i - 1], "numbers" | "digits" | "numeric" | "numerals")
        {
            return true;
        }
        let mut rest = &tokens[i + 1..];
        if let [
            "give" | "tell" | "print" | "return" | "list" | "provide" | "show" | "report",
            tail @ ..,
        ] = rest
        {
            rest = tail;
        }
        if let ["me" | "us", tail @ ..] = rest {
            rest = tail;
        }
        if let ["the" | "these" | "those" | "both", tail @ ..] = rest {
            rest = tail;
        }
        if let [count, tail @ ..] = rest
            && (count.bytes().all(|b| b.is_ascii_digit())
                || matches!(
                    *count,
                    "one"
                        | "two"
                        | "three"
                        | "four"
                        | "five"
                        | "six"
                        | "seven"
                        | "eight"
                        | "nine"
                        | "ten"
                ))
        {
            rest = tail;
        }
        if matches!(rest, ["numbers" | "digits" | "numerals", ..]) {
            return true;
        }
    }
    false
}

/// Specialize only an unambiguous request. Explicit formatting beyond a
/// comma-separated numeric list remains subject to ordinary translation.
pub(super) fn bare_numbers(question: &str) -> bool {
    let text = words(question);
    if question.contains(['$', '£', '€', '%', '|', '/'])
        || text.split_whitespace().any(|w| {
            matches!(
                w,
                "precision"
                    | "decimal"
                    | "decimals"
                    | "semicolon"
                    | "pipe"
                    | "slash"
                    | "rounded"
                    | "rounding"
                    | "newline"
                    | "lines"
            )
        })
        || [
            "with units",
            "include units",
            "with labels",
            "include labels",
            "currency symbol",
            "with names",
            "including units",
            "include the word",
            "do not",
            "don't",
            "not just",
            "not only",
            "instead of",
            "in words",
            "space separated",
            "separated by spaces",
        ]
        .iter()
        .any(|phrase| text.contains(phrase))
    {
        return false;
    }
    question
        .split(['.', '?', '!', ';', '\n'])
        .any(|s| bare_directive(&words(s)))
}
