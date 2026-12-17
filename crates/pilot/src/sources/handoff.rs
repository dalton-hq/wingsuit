//! Read a named source set, append only the verified answer to one other
//! named document, and save it. A partial handoff is never a general goal.

use super::Source;

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Request {
    pub question: String,
    pub docs: Vec<Source>,
    pub destination: Source,
}

const SAVE: &str = "Which existing document should I append the answer to and save?";
const READ: &str = "What should I read first? Name each source and one separate destination.";
const ACTION: &str = "I can append the verified answer and save it. Which document should I use?";

/// Locate the instruction outside quotes, preserving byte offsets so neither
/// the case nor the punctuation of the original question needs reconstructing.
pub(crate) fn parse(text: &str) -> Option<Result<Request, &'static str>> {
    use crate::{spans::command_shape, text as speech};
    let shape = command_shape(text).to_ascii_lowercase();
    let head = speech::words(&speech::unfilled(&shape));
    let first = head.split_whitespace().next()?;
    const READ_STARTS: &[&str] = &[
        "summarize",
        "summarise",
        "compare",
        "sum",
        "total",
        "calculate",
        "add",
        "read",
        "extract",
        "list",
        "find",
        "show",
        "tell",
        "check",
        "what",
        "what’s",
        "what's",
        "whats",
        "which",
        "how",
        "who",
        "when",
        "where",
    ];
    let qualified = matches!(first, "never" | "if" | "don't" | "don’t" | "dont" | "do")
        && head
            .split_whitespace()
            .skip(1)
            .any(|w| READ_STARTS.contains(&w));
    if crate::teach::is_how_to(&head) || (!READ_STARTS.contains(&first) && !qualified) {
        return None;
    }

    let mut offset = 0;
    let mut words = Vec::new();
    let mut starts = Vec::new();
    let gap = |c: char| c.is_whitespace() || matches!(c, ',' | ';');
    for part in shape.split_inclusive(gap) {
        let word = part.trim_end_matches(gap).trim_end_matches(['.', '!', '?']);
        if !word.is_empty() {
            starts.push(offset);
            words.push(word);
        }
        offset += part.len();
    }
    let start = words.iter().position(|w| *w == first)?;
    let at = (start + 1..words.len()).find(|&i| {
        let next = &words[i + 1..];
        let follows = matches!(words[i - 1], "and" | "then")
            || shape[..starts[i]].trim_end().ends_with([',', ';']);
        let result = matches!(
            next,
            [
                "the",
                "result" | "summary" | "answer" | "difference" | "total" | "comparison",
                ..
            ]
        );
        match words[i] {
            "append" => follows || result,
            "add" => result || (follows && !next.starts_with(&["up"]) && next.contains(&"save")),
            "write" | "put" | "insert" | "copy" | "paste" | "overwrite" | "replace" | "send"
            | "share" | "email" | "post" | "save" => {
                follows
                    && (result
                        || next.contains(&"save")
                        || matches!(next, ["as" | "to" | "in" | "into", ..])
                        || (first != "add" && next.starts_with(&["it"])))
            }
            _ => false,
        }
    })?;
    // One existing command appends the sum to the very same expense sheet.
    if matches!(first, "add" | "sum" | "total") && crate::drive::local_document(text).is_some() {
        return None;
    }
    if super::confidential(text) || text.contains(['/', '\\', '\0']) || text.contains("..") {
        return Some(Err(READ));
    }
    let boundary = match &words[..at] {
        [.., "and", "then"] => at - 2,
        [.., "and" | "then"] => at - 1,
        _ if text[..starts[at]].trim_end().ends_with([',', ';']) => at,
        _ => return Some(Err(ACTION)),
    };
    let question = text[..starts[boundary]]
        .trim()
        .trim_end_matches([',', ';'])
        .trim_end();
    let clause = &words[at..];
    let clause = clause.strip_suffix(&["please"]).unwrap_or(clause);
    let before_save = match clause {
        [body @ .., "save"] | [body @ .., "save", "it"] => body,
        _ => return Some(Err(SAVE)),
    };
    let write = match before_save {
        [body @ .., "and", "then"] | [body @ .., "and" | "then"] => body,
        _ => return Some(Err(SAVE)),
    };
    let ["append" | "add", "the", result, "to", _, ..] = write else {
        return Some(Err(ACTION));
    };
    let dest = text[starts[at + 4]..starts[at + write.len()]]
        .trim()
        .trim_end_matches([',', ';']);
    Some(bind(question, result, dest))
}

/// Require a concrete filename or an explicit document noun. The whole
/// operand must be the name, never just a surviving token of a longer clause.
fn destination(raw: &str) -> Option<Source> {
    let name = raw.to_lowercase();
    let name = name
        .strip_prefix("the ")
        .or_else(|| name.strip_prefix("my "))
        .unwrap_or(&name)
        .trim();
    let quoted = [('"', '"'), ('\'', '\''), ('“', '”'), ('‘', '’')]
        .into_iter()
        .find_map(|(open, close)| name.strip_prefix(open)?.strip_suffix(close));
    let (name, extension) = if let Some(file) = quoted.unwrap_or(name).strip_suffix(".txt") {
        (file, Some("txt".to_string()))
    } else {
        (
            [" doc", " file", " document"]
                .iter()
                .find_map(|suffix| name.strip_suffix(suffix))?,
            None,
        )
    };
    let words: Vec<_> = name.split_whitespace().collect();
    if !(1..=6).contains(&words.len())
        || !name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'))
        || words.iter().any(|w| !super::name_part(w) || forbidden(w))
    {
        return None;
    }
    Some(Source {
        name: words.join(" "),
        extension,
    })
}

fn forbidden(word: &str) -> bool {
    const OTHER: &[&str] = &[
        "append",
        "overwrite",
        "replace",
        "put",
        "insert",
        "pay",
        "buy",
        "post",
        "publish",
        "share",
        "then",
        "or",
        "unless",
        "if",
        "not",
        "never",
        "don't",
        "don’t",
        "dont",
    ];
    crate::spans::COMMAND_VERBS.contains(&word) || OTHER.contains(&word)
}

fn bind(question: &str, result: &str, dest: &str) -> Result<Request, &'static str> {
    let destination = destination(dest).ok_or(SAVE)?;
    let said = question.to_lowercase().replace("what’s", "what's");
    let docs = super::references(&said);
    if !(1..=4).contains(&docs.len())
        || super::unfinished_list(&said)
        || docs.iter().enumerate().any(|(i, d)| {
            d.name == destination.name
                || docs[..i].iter().any(|old| old.name == d.name)
                || d.extension.as_deref().is_some_and(|ext| ext != "txt")
        })
    {
        return Err(READ);
    }
    let plain = crate::text::words(&crate::text::unfilled(&said));
    let mut words = plain.split_whitespace();
    let verb = words.next().ok_or(READ)?;
    if words.clone().any(forbidden) {
        return Err(READ);
    }
    match super::Query::parse(&said, &docs)? {
        super::Query::Sum(_)
            if docs.len() >= 2 && matches!(result, "total" | "sum" | "result" | "answer") => {}
        super::Query::Compare(_)
            if docs.len() >= 2
                && matches!(result, "difference" | "comparison" | "result" | "answer") => {}
        super::Query::Synthesize => {
            let fits = match verb {
                "summarize" | "summarise" => matches!(result, "summary" | "result" | "answer"),
                "read" => matches!(result, "result" | "answer"),
                "compare" => {
                    docs.len() >= 2 && matches!(result, "comparison" | "result" | "answer")
                }
                _ => false,
            };
            let names = docs
                .iter()
                .map(Source::full_name)
                .collect::<Vec<_>>()
                .join(" ");
            let name = |w: &&str| {
                !super::kind(w)
                    && !matches!(
                        *w,
                        "the" | "my" | "and" | "with" | "vs" | "versus" | "called" | "named"
                    )
            };
            if !fits || !words.filter(name).eq(names.split_whitespace().filter(name)) {
                return Err(READ);
            }
        }
        _ => return Err(READ),
    }
    Ok(Request {
        question: question.to_string(),
        docs,
        destination,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_question_and_source_order_separate_from_the_destination() {
        for (question, tail, docs, destination) in [
            (
                "add up the totals in the east doc and the west doc",
                ", then append the result to the summary doc and save it",
                vec!["east", "west"],
                "summary",
            ),
            (
                "compare the original and revised documents",
                ", and add the answer to the briefing document and save",
                vec!["original", "revised"],
                "briefing",
            ),
            (
                "summarize agenda.txt",
                " then append the summary to notes.txt and save",
                vec!["agenda.txt"],
                "notes.txt",
            ),
            (
                "Please compare shipping in the East doc and the West doc",
                ", and then add the difference to my briefing file and save it.",
                vec!["east", "west"],
                "briefing",
            ),
            (
                "Summarise “Team  Agenda.txt”",
                "; append the summary to “Project Notes.txt” then save it",
                vec!["team agenda.txt"],
                "project notes.txt",
            ),
            (
                "What’s the combined total in west.txt and east.txt?",
                " Then append the total to totals.txt and save it!",
                vec!["west.txt", "east.txt"],
                "totals.txt",
            ),
        ] {
            let text = format!("{question}{tail}");
            let Some(Ok(req)) = parse(&text) else {
                panic!("{text}: {:?}", parse(&text))
            };
            assert_eq!(req.question, question, "{text}");
            assert_eq!(
                req.docs.iter().map(Source::full_name).collect::<Vec<_>>(),
                docs,
                "{text}"
            );
            assert_eq!(req.destination.full_name(), destination, "{text}");
        }
    }

    #[test]
    fn a_handoff_must_contain_one_explicit_append_one_named_destination_and_save() {
        for tail in [
            "then append the summary to notes.txt",
            "then append the summary and save",
            "then append the answer to it and save",
            "then append it to my current file and save",
            "then append the answer to a new document and save",
            "then append the answer to the document and save",
            "then append the answer to notes.txt and other.txt and save",
            "then append the answer to notes.txt or notes2.txt and save",
            "then append the summary to agenda.txt and save",
            "then append the summary to the agenda doc and save",
            "then append the summary to ../notes.txt and save",
            "then append the summary to a.pdf and save",
            "then append the summary to https://example.org/notes.txt and save",
            "then append the answer to notes.txt and save as backup.txt",
            "then append the summary to notes.txt and don't save",
            "then append the summary to notes.txt and save if it's right",
            "then append the summary to notes.txt and save and send it",
            "then append the summary to notes.txt and open Mail and save",
            "then append the summary to notes.txt then append it again and save",
            "then append the summary to the notes doc and delete it and save",
            "then append the summary to notes.txt and “save”",
            "then append “the answer” to notes.txt and save",
            "then append the summary to “notes.txt and save",
            "then append buy milk to notes.txt and save",
            "then put the result in notes.txt and save",
            "then write the summary to notes.txt and save",
            "then save the summary as notes.txt",
            "then save as notes.txt",
            "then write to notes.txt and save",
            "then append the summary to notes.txt and save instead of asking",
            "then overwrite notes.txt with the summary and save",
            "then append the summary to passwords.txt and save",
        ] {
            let text = format!("summarize agenda.txt {tail}");
            assert!(
                matches!(parse(&text), Some(Err(_))),
                "{text}: {:?}",
                parse(&text)
            );
        }
    }

    #[test]
    fn no_private_mixed_or_ambiguous_source_can_authorize_an_append() {
        for q in [
            "summarize this",
            "don't summarize agenda.txt",
            "never summarize agenda.txt",
            "if ready, summarize agenda.txt",
            "summarize my passwords.txt",
            "summarize the API key document",
            "summarize agenda.txt and send it",
            "summarize agenda.txt and click Delete",
            "summarize agenda.txt and north",
            "summarize agenda.txt if it's paid",
            "summarize north.txt or south.txt",
            "compare east.txt and east.txt",
            "compare east.txt",
            "compare east.txt and west.txt and then open Mail",
            "add up the totals in east.txt and west.txt excluding shipping",
            "add up the totals in east.txt and west.txt and double it",
            "summarize a.txt and b.txt and c.txt and d.txt and e.txt",
        ] {
            let text = format!("{q}, then append the result to notes.txt and save");
            assert!(
                matches!(parse(&text), Some(Err(_))),
                "{text}: {:?}",
                parse(&text)
            );
        }
    }

    #[test]
    fn leaves_ordinary_questions_dictation_edits_and_in_place_totals_alone() {
        for text in [
            "summarize agenda.txt",
            "compare the original and revised documents and tell me the differences",
            "add up the totals in the east doc and the west doc",
            "read the shopping list to me",
            "how do I summarize agenda.txt then append the summary to notes.txt and save?",
            "what does append mean in the backup file?",
            "compare the east doc and west doc and add up their totals",
            "summarize agenda.txt and explain how to append a row",
            "add eggs to my list and save it",
            "summarize the east doc then compare it with the west doc",
            "what does “append the summary to notes.txt and save” mean?",
            "type “summarize agenda.txt then append the result to notes.txt and save”",
            "write to Dana that she should append the answer to notes.txt and save",
            "append milk to the shopping list and save",
            "add eggs to my list",
            "sum the amounts in my travel expenses document and append the total, then save it",
            "please add up the expenses in the trip file and put the total at the end and save",
            "total the numbers in the costs list and write the sum at the bottom and save",
            "sum the numbers in the supplies doc then append the total and save it please",
        ] {
            assert!(parse(text).is_none(), "{text}: {:?}", parse(text));
        }
    }
}
