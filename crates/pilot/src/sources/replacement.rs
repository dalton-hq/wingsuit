//! Bind the user's input list locally before a whole-document replacement.
//! Words elsewhere in the brief (including output fields) aren't source names.

use super::{PilotConfig, Source, WindowInfo, confidential, file_name};
use crate::{drive::edit, spans};

mod brief;
mod qualified;
pub(crate) use qualified::model_request;

const TARGET: &str = "Which existing .txt document should I replace in full and save?";
const INPUTS: &str =
    "Please name one to four separate, visible TextEdit source files by their full .txt names.";
const ACTION: &str =
    "Please ask for one unconditional replacement and save, without other actions.";

/// A "save over" description can refer to the title of any app, even
/// off screen. All other hidden-name checks are confined to TextEdit.
pub(crate) fn hidden_scope(request: &str) -> Option<&'static str> {
    let parsed = qualified::parse(request)?;
    let lower = parsed.text.to_lowercase();
    let words = tokens(&lower)?;
    save_over(&words).is_none().then_some("com.apple.TextEdit")
}

pub(crate) fn possible(text: &str) -> bool {
    let lower = text.to_lowercase();
    if !lower.contains(".txt") || crate::sources::is_how_to(text) {
        return false;
    }
    // Invalid quoted operands still require clarification if the surrounding
    // instruction targets a file. A command entirely in quotes is dictation.
    let shape;
    let words = match tokens(&lower) {
        Some(words) => words,
        None => {
            shape = spans::command_shape(&lower);
            tokens(&shape).unwrap_or_default()
        }
    };
    if save_over(&words).is_some() {
        return true;
    }
    // Leave ordinary find-and-replace edits, including named ones, to edit.
    let mut words = words.into_iter();
    words.any(|w| matches!(w, "replace" | "overwrite"))
        && words
            .take_while(|w| *w != "with")
            .any(|w| w.ends_with(".txt"))
}

fn save_over(words: &[&str]) -> Option<usize> {
    words.windows(2).position(|pair| pair == ["save", "over"])
}

/// Keep sentence and list boundaries. A quoted filename is a single operand,
/// and quoted instructions (including unfinished quotes) supply no authority.
fn tokens(raw: &str) -> Option<Vec<&str>> {
    let shape = spans::command_shape(raw);
    let mut words = Vec::new();
    let mut start = 0;
    for part in shape.split_inclusive(|c: char| c.is_whitespace() || ",;!?".contains(c)) {
        let token = part.trim_end_matches(|c: char| c.is_whitespace() || ",;!?.".contains(c));
        let word = &raw[start..start + token.len()];
        start += part.len();
        if token != word {
            let name = [('"', '"'), ('“', '”'), ('\'', '\''), ('‘', '’')]
                .into_iter()
                .find_map(|(a, b)| word.strip_prefix(a)?.strip_suffix(b))?;
            name.strip_suffix(".txt")?;
            words.push(name);
        } else if !word.is_empty() {
            words.push(word);
        }
        if part.ends_with(',') {
            words.push(",");
        } else if part.trim_end().ends_with([';', '!', '?', '.']) {
            words.push(".");
        }
    }
    Some(words)
}

fn forbidden(w: &str) -> bool {
    const OTHER: &[&str] = &[
        "if",
        "unless",
        "or",
        "instead",
        "except",
        "without",
        "never",
        "not",
        "don't",
        "don’t",
        "dont",
        "cannot",
        "maybe",
        "wait",
        "cancel",
        "ignore",
        "avoid",
        "skip",
        "launch",
        "run",
        "say",
        "dictate",
        "email",
        "upload",
        "download",
        "share",
        "post",
        "publish",
        "submit",
        "buy",
        "pay",
        "append",
        "insert",
        "put",
        "erase",
        "edit",
        "trash",
        "folder",
        "directory",
        "explain",
        "pretend",
        "discard",
        "disregard",
        "reject",
        "abort",
        "scratch",
        "hold",
    ];
    let w = w.trim_matches(|c: char| !c.is_alphanumeric());
    (spans::COMMAND_VERBS.contains(&w) && !matches!(w, "open" | "save")) || OTHER.contains(&w)
}

fn document(filename: &str) -> Option<Source> {
    let stem = filename.strip_suffix(".txt")?;
    (stem.starts_with(char::is_alphanumeric)
        && stem.ends_with(char::is_alphanumeric)
        && stem
            .chars()
            .all(|c| c.is_alphanumeric() || " -_.".contains(c))
        && !confidential(filename))
    .then(|| Source {
        name: stem.into(),
        extension: Some("txt".into()),
    })
}

struct Command<'a> {
    before: &'a [&'a str],
    target: Source,
    inputs: &'a [&'a str],
    after: &'a [&'a str],
    description: Option<&'a [&'a str]>,
    single_line: bool,
}

/// Only an imperative that targets the entire named document may authorize
/// replacement. "Replace the first line in ..." is a different operation.
fn command<'a>(words: &'a [&'a str], over: Option<usize>) -> Option<Command<'a>> {
    let at = over.or_else(|| {
        words
            .iter()
            .position(|w| matches!(*w, "replace" | "overwrite"))
    })?;
    let before = words[..at]
        .strip_suffix(&["please"])
        .unwrap_or(&words[..at]);
    let before = match before {
        [rest @ .., "and", "then"] | [rest @ .., "could" | "would" | "can" | "will", "you"] => rest,
        [rest @ .., "and" | "then" | "to"] => rest,
        [] | [.., "." | ","] => before,
        _ => return None,
    };
    let before = before.strip_suffix(&[","]).unwrap_or(before);
    // An instruction embedded in reported speech or a question isn't an
    // imperative. A same-sentence lead must itself be a source instruction.
    let lead = before.rsplit(|w| *w == ".").next()?;
    if !lead.is_empty()
        && input_list(lead).is_none()
        && !(over.is_some() && format_owner(lead).is_some())
    {
        return None;
    }
    let body = &words[at + 1..];
    if over.is_some() {
        let ["over", filename, tail @ ..] = body else {
            return None;
        };
        let after = tail.strip_prefix(&["please"]).unwrap_or(tail);
        return matches!(after, [] | ["." | ",", ..]).then_some(Command {
            before,
            target: document(filename)?,
            inputs: &[],
            after,
            description: None,
            single_line: false,
        });
    }
    let body = body.strip_prefix(&["the"]).unwrap_or(body);
    let body = match body {
        ["existing" | "current" | "old" | "entire", rest @ ..] => rest,
        _ => body,
    };
    let (body, single_line) = match body {
        ["single", "line", "in" | "of", rest @ ..] | ["line", "in" | "of", rest @ ..] => {
            (rest, true)
        }
        [
            "contents" | "content" | "draft" | "text" | "body",
            "of" | "in",
            rest @ ..,
        ]
        | ["file" | "document", rest @ ..] => (rest, false),
        _ => (body, false),
    };
    let [filename, tail @ ..] = body else {
        return None;
    };
    let target = document(filename)?;
    let tail = tail.strip_prefix(&[","]).unwrap_or(tail);
    let save = tail.iter().position(|w| *w == "save")?;
    let inputs = match &tail[..save] {
        [inputs @ .., "and", "then"] | [inputs @ .., "and" | "then" | "."] => inputs,
        _ => return None,
    };
    let inputs = inputs.strip_suffix(&[","]).unwrap_or(inputs);
    let description = inputs.strip_prefix(&["with"]);
    if description.is_none()
        && (single_line || !matches!(inputs, [] | ["using" | "from", ..] | ["based", "on", ..]))
    {
        return None;
    }
    let saved = &tail[save + 1..];
    let saved = saved.strip_prefix(&["it"]).unwrap_or(saved);
    let after = saved.strip_prefix(&["please"]).unwrap_or(saved);
    let after = match after {
        ["and", "leave" | "keep", ..] if description.is_some() => &after[1..],
        [] | ["." | ",", ..] => after,
        _ => return None,
    };
    Some(Command {
        before,
        target,
        inputs: if description.is_some() { &[] } else { inputs },
        after,
        description,
        single_line,
    })
}

/// A request for one line authorizes a full-value edit only when the bound
/// document and its proposed replacement each have one nonblank logical line.
/// A single terminal newline is a line terminator, not another record.
pub(crate) fn allows_content(request: &str, body: &str) -> bool {
    let lower = request.to_lowercase();
    let Some(words) = tokens(&lower) else {
        return false;
    };
    if save_over(&words).is_some() {
        return true;
    }
    let Some(cmd) = command(&words, None) else {
        return false;
    };
    if !cmd.single_line {
        return true;
    }
    let line = body
        .strip_suffix("\r\n")
        .or_else(|| body.strip_suffix('\n'))
        .unwrap_or(body);
    !line.trim().is_empty()
        && !line
            .chars()
            .any(|c| (c.is_control() && c != '\t') || matches!(c, '\u{2028}' | '\u{2029}'))
}

/// A formatting exclusion can join several *presentation* nouns with "or".
/// An alternative target, action or instruction is never such an exclusion.
fn format_exclusion(words: &[&str]) -> bool {
    let Some(rest) = words.strip_prefix(&["no"]) else {
        return false;
    };
    rest.split(|w| matches!(*w, "," | "and" | "or"))
        .all(|group| {
            let Some((noun, modifiers)) = group.split_last() else {
                return false;
            };
            (matches!(
                *noun,
                "heading"
                    | "headings"
                    | "header"
                    | "headers"
                    | "ids"
                    | "codes"
                    | "label"
                    | "labels"
                    | "unit"
                    | "units"
                    | "sign"
                    | "symbol"
                    | "symbols"
                    | "text"
                    | "words"
                    | "punctuation"
                    | "commentary"
                    | "explanation"
                    | "decimals"
                    | "prefix"
                    | "suffix"
            ) || matches!(group, ["blank" | "empty", "lines" | "rows"]))
                && modifiers.len() <= 1
                && modifiers.iter().all(|word| {
                    word.chars().all(char::is_alphabetic)
                        && !forbidden(word)
                        && !matches!(
                            *word,
                            "open"
                                | "no"
                                | "leave"
                                | "keep"
                                | "then"
                                | "save"
                                | "saving"
                                | "edits"
                                | "changes"
                        )
                })
        })
}

/// Keep a requested result separate from operands. Only a noun phrase and
/// optional formatting exclusions may stand between "with" and the save.
fn result_description(words: &[&str]) -> bool {
    let mut parts = words.split(|w| *w == ".");
    let fields = parts.next().unwrap_or_default();
    // A conjunction may introduce another field. A new verb phrase
    // cannot be consumed as part of a field just because it precedes Save.
    let noun_phrase = |part: &[&str]| {
        matches!(
            part,
            [
                "the"
                    | "a"
                    | "an"
                    | "each"
                    | "how"
                    | "what"
                    | "which"
                    | "who"
                    | "whoever"
                    | "their"
                    | "its",
                _,
                ..
            ]
        )
    };
    let mut groups = fields.split(|word| matches!(*word, "," | "and"));
    groups.next().is_some_and(noun_phrase)
        && groups.all(|part| {
            matches!(part, [word] if word.chars().all(char::is_alphabetic)) || noun_phrase(part)
        })
        && fields.iter().enumerate().all(|(i, word)| {
            let noun = matches!(*word, "share" | "copy" | "pay" | "change" | "update")
                && matches!(
                    fields[..i].last(),
                    Some(&("their" | "his" | "her" | "its" | "our" | "my" | "your"))
                )
                && matches!(fields.get(i + 1), None | Some(&("," | "and")));
            (noun || !forbidden(word))
                && !word.contains('.')
                && !matches!(
                    *word,
                    "open"
                        | "keep"
                        | "leave"
                        | "preserve"
                        | "then"
                        | "also"
                        | "no"
                        | "use"
                        | "using"
                        | "read"
                        | "consult"
                        | "review"
                        | "please"
                        | "another"
                        | "unchanged"
                        | "untouched"
                        | "intact"
                        | "unmodified"
                )
        })
        && parts.all(|part| format_exclusion(part) || record_layout(part))
}

/// A layout can have its own sentence. Keep fields separate from the action
/// grammar. Only a list of plain column descriptions can follow "with".
fn record_layout(words: &[&str]) -> bool {
    let [
        "one" | "a",
        "line" | "row" | "record",
        "per",
        key,
        "with",
        columns @ ..,
    ] = words
    else {
        return false;
    };
    let field = |word: &&str| {
        word.chars().all(char::is_alphabetic)
            && !forbidden(word)
            && !matches!(
                *word,
                "open"
                    | "save"
                    | "keep"
                    | "leave"
                    | "preserve"
                    | "then"
                    | "also"
                    | "no"
                    | "use"
                    | "using"
                    | "read"
                    | "consult"
                    | "review"
                    | "please"
                    | "another"
                    | "from"
                    | "to"
                    | "notify"
                    | "apply"
                    | "replace"
                    | "overwrite"
                    | "unchanged"
                    | "untouched"
                    | "intact"
                    | "unmodified"
            )
    };
    field(key)
        && columns.split(|w| matches!(*w, "," | "and")).all(|part| {
            let part = part.strip_prefix(&["then"]).unwrap_or(part);
            (1..=8).contains(&part.len()) && part.iter().all(field)
        })
}

/// A filter on *records* is distinct from withholding permission to save.
/// Only consume the complete sentence, never a prefix of a later instruction.
fn data_rule(words: &[&str]) -> bool {
    match words {
        [subject @ .., "don't" | "don’t" | "dont", "count"] => {
            matches!(
                subject.last(),
                Some(&("entries" | "rows" | "records" | "requests" | "changes" | "items"))
            ) && subject
                .iter()
                .all(|w| !forbidden(w) && !matches!(*w, "open" | "save"))
        }
        [
            "apply",
            "each" | "every" | "all",
            modifier,
            "change" | "changes" | "update" | "updates",
            rest @ ..,
        ] => {
            let condition = match rest {
                [] => return !forbidden(modifier) && modifier.chars().all(char::is_alphabetic),
                [",", "even", "if" | "when", condition @ ..] => condition,
                _ => return false,
            };
            matches!(
                condition,
                ["there", "are", ..] | ["a" | "an" | "one", _, "has", ..]
            ) && condition.iter().chain([modifier]).all(|word| {
                word.chars().all(char::is_alphabetic)
                    && !forbidden(word)
                    && !matches!(*word, "open" | "save" | "then" | "and" | "only")
            })
        }
        _ => false,
    }
}

fn input_list<'a>(sentence: &'a [&'a str]) -> Option<(&'a [&'a str], bool)> {
    let sentence = match sentence {
        ["could" | "would" | "can" | "will", "you", rest @ ..] => rest,
        _ => sentence,
    };
    let sentence = sentence.strip_prefix(&["please"]).unwrap_or(sentence);
    let phrase = sentence
        .strip_suffix(&["in", "textedit"])
        .unwrap_or(sentence);
    match phrase {
        [names @ .., "is" | "are", "open"]
        | [names @ .., "is" | "are", "already" | "currently", "open"] => Some((names, true)),
        [
            "use" | "read" | "using" | "from" | "review" | "consult",
            names @ ..,
        ]
        | ["based", "on", names @ ..] => {
            let end = names
                .iter()
                .position(|w| {
                    matches!(
                        *w,
                        "where" | "when" | "wherever" | "whenever" | "to" | "for" | "as"
                    )
                })
                .unwrap_or(names.len());
            if names[end..].iter().any(|w| {
                matches!(*w, "and" | "," | "open" | "from" | "using" | "use")
                    || file_name(w).is_some()
            }) {
                return None;
            }
            Some((&names[..end], false))
        }
        _ => None,
    }
}

fn labels<'a>(list: &'a [&'a str], result: &mut Vec<&'a [&'a str]>) -> Option<()> {
    let mut pending = list;
    while !pending.is_empty() {
        let end = pending
            .iter()
            .position(|w| matches!(*w, "," | "and" | "&"))
            .unwrap_or(pending.len());
        let name = &pending[..end];
        let name = match name {
            ["the" | "my", rest @ ..] => rest,
            _ => name,
        };
        let name = name.strip_prefix(&["open"]).unwrap_or(name);
        let name = match name {
            [rest @ .., "file" | "document" | "doc"] => rest,
            _ => name,
        };
        if name.is_empty()
            || name.iter().any(|w| {
                matches!(
                    *w,
                    "open" | "use" | "read" | "using" | "only" | "plus" | "from" | "also" | "with"
                ) || (file_name(w).is_some() && (name.len() != 1 || !w.ends_with(".txt")))
            })
        {
            return None;
        }
        result.push(name);
        if end == pending.len() {
            break;
        }
        pending = match &pending[end..] {
            [",", "and" | "&", rest @ ..] | [_, rest @ ..] if !rest.is_empty() => rest,
            _ => return None,
        };
    }
    (!list.is_empty()).then_some(())
}

fn key(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).collect()
}

fn edition_number(name: &str) -> &str {
    let base = name.trim_end_matches(|c: char| c.is_ascii_digit());
    &name[base.len()..]
}

/// An open-document inventory can include a description of the output.
/// It never adds a source or chooses the target. A title that could refer
/// to another open document makes even a generic description ambiguous.
fn output_description(
    label: &[&str],
    target: &Source,
    declared: &[&[&str]],
    windows: &[WindowInfo],
) -> bool {
    let label = match label {
        ["an" | "a", rest @ ..] => rest,
        _ => label,
    };
    let noun = match label {
        [noun @ ("draft" | "output")] => *noun,
        ["old" | "current" | "existing", noun] => *noun,
        _ => return false,
    };
    let generic = matches!(noun, "draft" | "output" | "copy" | "version");
    if !generic
        && (noun.len() < 3
            || !noun.chars().all(char::is_alphabetic)
            || !series_name(&target.name, noun, declared, target))
    {
        return false;
    }
    let destination = target.full_name();
    !windows.iter().any(|win| {
        let title = win.title.split(" — ").next().unwrap_or("").to_lowercase();
        let name = file_name(&title).map_or(title.as_str(), |(name, _)| name);
        title != destination
            && key(name.trim_end_matches(|c: char| c.is_ascii_digit())).ends_with(noun)
    })
}

/// A shortened name can omit a project prefix only if it is common to
/// the explicitly named destination and every source in the inventory.
fn series_name(name: &str, short: &str, declared: &[&[&str]], target: &Source) -> bool {
    let stem = key(name.trim_end_matches(|c: char| c.is_ascii_digit()));
    let Some(prefix) = stem.strip_suffix(short) else {
        return false;
    };
    let member = |name: &str| {
        key(name)
            .strip_prefix(prefix)
            .is_some_and(|suffix| suffix.chars().any(char::is_alphabetic))
    };
    prefix.is_empty()
        || (prefix.len() >= 2
            && member(&target.name)
            && !declared.is_empty()
            && declared.iter().all(
                |label| matches!(label, [file] if file.strip_suffix(".txt").is_some_and(member)),
            ))
}

fn possessive(word: &str) -> Option<&str> {
    word.strip_suffix("'s").or_else(|| word.strip_suffix("’s"))
}

/// "Follow the guide's report format" is formatting guidance only when
/// the owner is a uniquely identified member of the declared input list.
fn format_owner<'a>(sentence: &'a [&'a str]) -> Option<&'a [&'a str]> {
    let sentence = sentence.strip_prefix(&["please"]).unwrap_or(sentence);
    let [
        "follow" | "use",
        body @ ..,
        "format" | "layout" | "template" | "note" | "notes",
    ] = sentence
    else {
        return None;
    };
    let body = body.strip_prefix(&["the"]).unwrap_or(body);
    let at = body.iter().position(|word| possessive(word).is_some())?;
    let (owner, description) = body.split_at(at + 1);
    (owner.len() <= 3
        && description.len() <= 2
        && description.iter().all(|word| {
            word.chars().all(char::is_alphabetic)
                && !matches!(*word, "and" | "open" | "use" | "read")
        }))
    .then_some(owner)
}

fn named_owner(owner: &[&str], declared: &[&[&str]], target: &Source) -> bool {
    let Some((last, prefix)) = owner.split_last() else {
        return false;
    };
    let Some(name) = possessive(last) else {
        return false;
    };
    let prefix = key(&prefix.join(""));
    let short = format!("{prefix}{}", key(name));
    declared
        .iter()
        .filter(|label| {
            let [file] = **label else {
                return false;
            };
            let Some(stem) = file.strip_suffix(".txt") else {
                return false;
            };
            let matches = |s: &str| s.len() >= 3 && series_name(stem, s, declared, target);
            (owner.len() == 1 && (name == *file || name == stem))
                || (!name.contains('.') && matches(&short))
                || (name == "note" && matches(&prefix))
        })
        .count()
        == 1
}

/// A leading analytical question can ask to find an answer. A search
/// for another file or a follow-up search is a separate action.
fn analytical_find(words: &[&str], index: usize) -> bool {
    let lead = &words[..index];
    let body = words[index + 1..]
        .split(|w| *w == ".")
        .next()
        .unwrap_or_default();
    !lead
        .iter()
        .any(|w| matches!(*w, "find" | "save") || file_name(w).is_some())
        && matches!(
            lead.rsplit(|w| *w == ".").next(),
            Some(
                ["can" | "could" | "would" | "will", "you"]
                    | ["can" | "could" | "would" | "will", "you", "please"]
            )
        )
        && matches!(body, ["the" | "a" | "an", _, ..])
        && !body.iter().any(|w| {
            matches!(*w, "file" | "files" | "document" | "documents" | "draft")
                || file_name(w).is_some()
        })
}

/// A request to analyze "the latest update" or "a long run" describes
/// an object. It does not grant permission to update or run anything.
/// Only accept a bounded noun phrase inside its own analysis clause. The
/// independently parsed, unconditional whole-file save is still required.
fn analytical_object(words: &[&str], at: usize) -> bool {
    if !matches!(
        words[at],
        "run" | "update" | "change" | "copy" | "print" | "export" | "search" | "draft"
    ) {
        return false;
    }
    let start = words[..at]
        .iter()
        .rposition(|w| matches!(*w, "." | ","))
        .map_or(0, |i| i + 1);
    let lead = &words[start..at];
    let Some(det) = lead.iter().rposition(|w| matches!(*w, "the" | "a" | "an")) else {
        return false;
    };
    let modifier = &lead[det + 1..];
    if !matches!(modifier, [] | [_] | [_, _])
        || modifier.iter().any(|s| {
            !s.chars().all(char::is_alphabetic)
                || forbidden(s)
                || matches!(
                    *s,
                    "and" | "then" | "please" | "to" | "now" | "before" | "after" | "also"
                )
        })
    {
        return false;
    }
    let intent = &lead[..det];
    let analytic = matches!(
        intent,
        ["plan" | "estimate" | "compare" | "calculate" | "describe" | "evaluate"]
            | [
                "please" | "just",
                "plan" | "estimate" | "compare" | "calculate" | "describe" | "evaluate"
            ]
    ) || (intent.last() == Some(&"find") && analytical_find(words, start + det - 1));
    analytic
        && words.get(at + 1).is_none_or(|w| {
            matches!(
                *w,
                "." | ","
                    | "in"
                    | "of"
                    | "for"
                    | "from"
                    | "with"
                    | "by"
                    | "that"
                    | "which"
                    | "among"
            )
        })
}

fn qualified_save(words: &[&str]) -> bool {
    words.iter().any(|word| {
        matches!(
            *word,
            "perhaps"
                | "possibly"
                | "optionally"
                | "might"
                | "whether"
                | "consider"
                | "unsure"
                | "uncertain"
                | "partially"
                | "partial"
                | "backup"
                | "back-up"
        )
    }) || words.windows(2).any(|pair| {
        matches!(
            pair,
            [
                "first" | "last" | "second" | "third" | "selected" | "only",
                "paragraph" | "section" | "line" | "word" | "sentence"
            ] | ["back", "up"]
                | ["do", "nothing"]
                | ["no", "changes" | "edits" | "saving" | "overwriting"]
                | ["rather", "than"]
        )
    })
}

fn counted<'a>(words: &'a [&'a str], n: usize) -> &'a [&'a str] {
    const NUMBER: [&str; 6] = ["zero", "one", "two", "three", "four", "five"];
    match words {
        [word, rest @ ..] if *word == NUMBER[n] || word.parse::<usize>() == Ok(n) => rest,
        _ => words,
    }
}

/// Keeping the documents open is compatible with a save. A request to
/// keep their contents unchanged must apply only to the named inputs.
fn preservation(sentence: &[&str], sources: usize) -> bool {
    let sentence = sentence.strip_prefix(&["please"]).unwrap_or(sentence);
    let ["leave" | "keep", body @ ..] = sentence else {
        return false;
    };
    let mut body = body;
    if let Some(i) = body.iter().position(|w| *w == "open") {
        let Some(all) = body[..i].strip_prefix(&["all"]) else {
            return false;
        };
        if !matches!(
            counted(all, sources + 1),
            [] | ["files" | "documents" | "docs"]
        ) {
            return false;
        }
        let rest = &body[i + 1..];
        let rest = rest.strip_prefix(&[","]).unwrap_or(rest);
        body = match rest {
            [] => return true,
            ["and", "leave" | "keep", rest @ ..] | ["and" | "with", rest @ ..] => rest,
            _ => return false,
        };
    }
    let body = body.strip_prefix(&["only"]).unwrap_or(body);
    let body = body.strip_prefix(&["the"]).unwrap_or(body);
    let [
        subject @ ..,
        "alone" | "untouched" | "unchanged" | "unmodified" | "intact",
    ] = counted(body, sources)
    else {
        return false;
    };
    matches!(
        subject,
        ["sources" | "inputs"]
            | [
                "input" | "source" | "other",
                "files" | "documents" | "docs" | "notes"
            ]
    )
}

/// A number in the filename or an unrelated quantity in the brief cannot
/// establish which edition the user is describing.
fn names_edition(words: &[&str], edition: &str) -> bool {
    if edition.is_empty() {
        return false;
    }
    let mut references = words.windows(2).filter_map(|pair| match pair {
        [
            "edition" | "issue" | "episode" | "volume" | "version" | "revision" | "batch" | "round",
            n,
        ] if n.bytes().all(|b| b.is_ascii_digit()) => Some(*n),
        _ => None,
    });
    references.next() == Some(edition) && references.all(|n| n == edition)
}

/// The instruction can be withdrawn after the save clause. A formatting
/// exclusion and explicit protection of the other files are compatible.
fn reversal(words: &[&str]) -> bool {
    words.split(|w| matches!(*w, "." | ",")).any(|clause| {
        if matches!(
            clause,
            ["no"] | ["no", "thanks" | "actually" | "please", ..]
        ) {
            return true;
        }
        let Some(i) = clause
            .iter()
            .position(|w| matches!(*w, "keep" | "leave" | "preserve"))
        else {
            return false;
        };
        let body = &clause[i + 1..];
        let body = body.strip_prefix(&["the"]).unwrap_or(body);
        if matches!(
            body,
            [
                "other" | "input" | "source",
                "files" | "documents" | "docs",
                "alone" | "unchanged" | "untouched" | "intact" | "unmodified"
            ] | [
                "sources" | "inputs",
                "alone" | "unchanged" | "untouched" | "intact" | "unmodified"
            ]
        ) {
            return false;
        }
        body.iter().any(|w| {
            matches!(
                *w,
                "alone" | "unchanged" | "untouched" | "intact" | "unmodified"
            )
        }) || body.ends_with(&["as", "is"])
            || matches!(
                body,
                ["it" | "that" | "original" | "draft" | "file" | "document"]
                    | [
                        "old" | "original" | "existing" | "current",
                        "draft" | "file" | "document" | "copy" | "version" | "output"
                    ]
                    | ["it", "be"]
            )
    })
}

/// A source can share the destination's edition number. Never strip an
/// arbitrary suffix or accept a partial word from the window title.
fn bind(
    label: &[&str],
    edition: &str,
    windows: &[WindowInfo],
    refinement: Option<&[&str]>,
    shorthand: bool,
) -> Option<(Source, bool)> {
    if let [file] = label
        && file.ends_with(".txt")
    {
        return Some((document(file)?, false));
    }
    let mut keys = vec![key(&label.join(""))];
    if shorthand
        && let [modifier, noun] = label
        && !modifier.contains(char::is_numeric)
    {
        keys.push(key(noun));
    }
    // A specific reference has to match on its own. Either an unresolved
    // qualifier or a different match for the earlier description is unsafe.
    let mut specific = Vec::new();
    if let Some(name) = refinement {
        specific.push(key(&name.join("")));
        if shorthand {
            specific.push(key(&name[..name.len() - 1].join("")));
        }
    }
    let mut found = None;
    for win in windows.iter().filter(|w| edit::plain(w)) {
        let Some(source) = document(&win.title.to_lowercase()) else {
            continue;
        };
        let stem = key(&source.name);
        let matches = |k: &String| {
            k.chars().count() >= 3
                && k.chars().any(char::is_alphabetic)
                && super::title_word(k)
                && (stem == *k
                    || (!k.ends_with(char::is_numeric)
                        && stem.strip_suffix(edition) == Some(k.as_str())))
        };
        let qualified = specific.iter().any(matches);
        if qualified || keys.iter().any(matches) {
            if found.is_some() || (refinement.is_some() && !qualified) {
                return None;
            }
            let shortened = !matches(specific.first().unwrap_or(&keys[0]));
            found = Some((source, shortened));
        }
    }
    found
}

pub(crate) fn resolve(
    text: &str,
    windows: &[WindowInfo],
    cfg: &PilotConfig,
) -> Result<(Vec<Source>, Source), &'static str> {
    if crate::sources::is_how_to(text)
        || confidential(text)
        || !cfg.blackout_list().allows("com.apple.TextEdit")
    {
        return Err(ACTION);
    }
    let request = qualified::parse(text).ok_or(ACTION)?;
    let raw = request.text.to_lowercase();
    let words = tokens(&raw).ok_or(ACTION)?;
    let over = save_over(&words);
    if let Some(at) = over
        && words.iter().any(|word| brief::rebuild(word))
    {
        let (sources, target) = brief::parse(&words, at)?;
        return verify(sources, target, windows, cfg);
    }
    let parsed = command(&words, over);
    let unsafe_action = if let Some(Command {
        before,
        after,
        description: Some(description),
        ..
    }) = &parsed
    {
        before
            .split(|w| *w == ".")
            .any(|s| !data_rule(s) && s.iter().any(|w| forbidden(w)))
            || after.iter().any(|w| forbidden(w))
            || qualified_save(&words)
            || !result_description(description)
    } else {
        words.iter().enumerate().any(|(i, w)| {
            forbidden(w)
                && !(over.is_some()
                    && ((*w == "find" && analytical_find(&words, i))
                        || analytical_object(&words, i)))
        })
    };
    if unsafe_action
        || words
            .iter()
            .filter(|w| matches!(**w, "replace" | "overwrite"))
            .count()
            + usize::from(over.is_some())
            != 1
        || words.iter().filter(|w| **w == "save").count() != 1
    {
        return Err(ACTION);
    }
    let Command {
        before,
        target,
        inputs,
        after,
        description,
        ..
    } = parsed.ok_or(TARGET)?;
    if before.contains(&"no") || (over.is_some() && qualified_save(&words)) {
        return Err(ACTION);
    }
    let mut declared = Vec::new();
    let mut requested = Vec::new();
    let mut declarations = 0;
    let mut protections = Vec::new();
    let mut guidance = Vec::new();
    let after = if description.is_some() {
        // Once the independent save is complete only preservation is allowed.
        protections.extend(after.split(|w| *w == ".").filter(|s| !s.is_empty()));
        &[][..]
    } else {
        after
    };
    for sentence in before
        .split(|w| *w == ".")
        .chain([inputs])
        .chain(after.split(|w| *w == "."))
    {
        if over.is_some() {
            if let Some(owner) = format_owner(sentence) {
                guidance.push(owner);
                continue;
            }
            if matches!(
                sentence.strip_prefix(&["please"]).unwrap_or(sentence),
                ["leave" | "keep", ..]
            ) && sentence
                .iter()
                .any(|word| matches!(*word, "open" | "source" | "input" | "sources" | "inputs"))
            {
                protections.push(sentence);
                continue;
            }
            if sentence.contains(&"follow") {
                return Err(INPUTS);
            }
        }
        if reversal(sentence) {
            return Err(ACTION);
        }
        if let Some((list, declaration)) = input_list(sentence) {
            labels(
                list,
                if declaration {
                    declarations += 1;
                    &mut declared
                } else {
                    &mut requested
                },
            )
            .ok_or(INPUTS)?;
        } else if sentence.iter().any(|w| {
            matches!(*w, "open" | "use" | "using" | "read" | "consult" | "review")
                || file_name(w).is_some()
        }) {
            return Err(INPUTS);
        }
    }
    // "A, B and C are open" is an inventory. An independent whole-document
    // replacement can name one of those files as output. Never erase an
    // explicit *read* obligation or silently collapse duplicate references.
    if description.is_some() && declarations == 1 {
        let output = target.full_name();
        if let Some(index) = declared
            .iter()
            .position(|label| *label == [output.as_str()])
        {
            declared.remove(index);
        }
    }
    if over.is_some() {
        if declared
            .split_last()
            .is_some_and(|(label, rest)| output_description(label, &target, rest, windows))
        {
            declared.pop();
        }
        if declarations > 1
            || (declarations == 1 && declared.is_empty())
            || guidance
                .into_iter()
                .any(|owner| !named_owner(owner, &declared, &target))
            || declared
                .iter()
                .chain(&requested)
                .any(|label| !matches!(label, [file] if file.ends_with(".txt")))
            || words.iter().filter_map(|w| possessive(w)).any(|owner| {
                file_name(owner).is_some() && !declared.iter().any(|label| *label == [owner])
            })
        {
            return Err(INPUTS);
        }
    }
    // Two descriptions in one list are separate obligations. Only a later
    // directive can qualify a noun in an earlier list of open documents.
    let edition = edition_number(&target.name);
    let group_size = declared.len();
    let descriptive_group = declarations == 1
        && group_size >= 2
        && target.name.contains(char::is_alphabetic)
        && names_edition(before, edition);
    let mut names = Vec::new();
    for label in declared {
        let mut references = requested.iter().enumerate().filter(|(_, other)| {
            label == **other || (label.len() > 1 && other.len() > 1 && label.last() == other.last())
        });
        let index = references.next().map(|(i, _)| i);
        if references.next().is_some() {
            return Err(INPUTS);
        }
        let directive = index.map(|i| requested.remove(i));
        names.push((
            label,
            directive.filter(|r| *r != label),
            descriptive_group && directive != Some(label),
        ));
    }
    names.extend(requested.into_iter().map(|name| (name, None, false)));
    if !(1..=4).contains(&names.len())
        || (description.is_some()
            && (names.len() < 2
                || names
                    .iter()
                    .any(|(label, _, _)| !matches!(*label, [file] if document(file).is_some()))))
    {
        return Err(INPUTS);
    }
    if protections
        .into_iter()
        .any(|sentence| !preservation(sentence, names.len()))
    {
        return Err(ACTION);
    }

    let mut sources = Vec::new();
    let mut shortened = 0;
    for (label, refinement, shorthand) in names {
        let (source, partial) =
            bind(label, edition, windows, refinement, shorthand).ok_or(INPUTS)?;
        shortened += usize::from(partial);
        sources.push(source);
    }
    // At least one full label must independently identify the edition. A
    // collection of partial matches cannot establish its own authority.
    if shortened > 0
        && (shortened == group_size
            || sources[..group_size]
                .iter()
                .any(|s| edition_number(&s.name) != edition))
    {
        return Err(INPUTS);
    }
    verify(sources, target, windows, cfg)
}

fn verify(
    sources: Vec<Source>,
    target: Source,
    windows: &[WindowInfo],
    cfg: &PilotConfig,
) -> Result<(Vec<Source>, Source), &'static str> {
    let unique = |source: &Source| {
        let win = source.window(windows, cfg)?;
        (edit::plain(win)
            && win.title.to_lowercase() == source.full_name()
            && windows
                .iter()
                .filter(|w| w.bundle_id == "com.apple.TextEdit" && source.matches(w))
                .count()
                == 1)
            .then_some(win.win)
    };
    let mut seen = vec![unique(&target).ok_or(TARGET)?];
    for source in &sources {
        let win = unique(source).ok_or(INPUTS)?;
        if seen.contains(&win) {
            return Err(INPUTS);
        }
        seen.push(win);
    }
    Ok((sources, target))
}

#[cfg(test)]
mod tests {
    use super::*;
    use wingsuit_proto::screen::WindowRef;

    fn windows(names: &[&str]) -> Vec<WindowInfo> {
        names
            .iter()
            .enumerate()
            .map(|(id, title)| WindowInfo {
                win: WindowRef {
                    pid: 9,
                    window_id: id as u32 + 1,
                },
                app_name: "TextEdit".into(),
                bundle_id: "com.apple.TextEdit".into(),
                title: (*title).into(),
                on_screen: true,
                focused: id == 0,
                frame: Default::default(),
            })
            .collect()
    }

    #[test]
    fn open_inventory_can_include_the_explicit_output_in_any_position() {
        let windows = windows(&["Base.txt", "Delta.txt", "Rollup.txt", "Unused.txt"]);
        let cfg = PilotConfig::default();
        for files in [
            "Base.txt, Rollup.txt and Delta.txt",
            "Rollup.txt, Base.txt, and Delta.txt",
            "Base.txt, Delta.txt and Rollup.txt",
        ] {
            for task in [
                "Replace the draft in Rollup.txt with the final balances. Save it.",
                "Match the tables by account. Apply each approved change. Rejected records don't count. Replace Rollup.txt with the final balances. One row per account with the name, one tab, then the balance in digits. No header, IDs, blank rows or extra text. Save it and keep all three documents open, with the two sources unchanged.",
                "Apply every confirmed change, even if there are several. Unapproved changes don’t count. Replace the contents of Rollup.txt with the result. One line per person with the full name, one tab, then the amount. No header, codes, blank lines or other text. Save it.",
            ] {
                let request = format!("{files} are open in TextEdit. {task}");
                let (sources, target) = resolve(&request, &windows, &cfg)
                    .unwrap_or_else(|why| panic!("{request}: {why}"));
                assert_eq!(
                    sources.iter().map(Source::full_name).collect::<Vec<_>>(),
                    ["base.txt", "delta.txt"]
                );
                assert_eq!(target.full_name(), "rollup.txt");
            }
        }
    }

    #[test]
    fn inventory_and_formatting_cannot_hide_a_conflicting_instruction() {
        let windows = windows(&["Base.txt", "Delta.txt", "Rollup.txt", "Unused.txt"]);
        let cfg = PilotConfig::default();
        let request = "Base.txt, Rollup.txt and Delta.txt are open. Apply each confirmed change. Pending entries don't count. Replace Rollup.txt with the totals. One line per account with name and amount. No labels or blank lines. Save it.";
        for (from, to) in [
            ("are open", "are open. Read Rollup.txt"),
            ("Rollup.txt and", "Rollup.txt, Rollup.txt and"),
            (
                "Base.txt, Rollup.txt and Delta.txt are open",
                "Use Base.txt, Rollup.txt and Delta.txt",
            ),
            ("confirmed change", "change and delete the original"),
            ("don't count", "don't count. Don't replace anything"),
            ("don't count", "don't count if you save it"),
            ("Apply", "If you can, apply"),
            ("name and amount", "name then print it"),
            ("name and amount", "name from Unused.txt"),
            ("name and amount", "name and keep the original untouched"),
            ("blank lines", "saving"),
            ("Save it", "Save it as Unused.txt"),
        ] {
            let invalid = request.replace(from, to);
            assert!(resolve(&invalid, &windows, &cfg).is_err(), "{invalid}");
        }
    }

    #[test]
    fn source_names_and_result_descriptions_have_distinct_scopes() {
        let windows = windows(&["Spots.txt", "Badges.txt", "Award.txt", "Spare.txt"]);
        let cfg = PilotConfig::default();
        for request in [
            "Can you fix our annual prize table? The totals were equal, but now teams earn 25% for attendance and 75% for scores. Use Spots.txt and Badges.txt in TextEdit. Leave out absent contestants and subtract only recorded penalties from each score. Replace the old line in Award.txt with the name of whoever earned more than their share, a space and how many points they won. No percent sign or extra text. Save it and leave all three documents open with the two source notes unchanged.",
            "Read Spots.txt and Badges.txt. Replace the single line in AWARD.TXT with the top score and the name of the winner and save. Keep all three open and the two inputs intact.",
            "Spots.txt and Badges.txt are open. Please overwrite the contents of Award.txt with the points for each team. No heading or labels. Save it.",
        ] {
            assert!(possible(request));
            let (sources, target) =
                resolve(request, &windows, &cfg).unwrap_or_else(|err| panic!("{err} {request}"));
            assert_eq!(
                sources.iter().map(Source::full_name).collect::<Vec<_>>(),
                ["spots.txt", "badges.txt"]
            );
            assert_eq!(target.full_name(), "award.txt");
        }
    }

    #[test]
    fn a_described_result_cannot_authorize_an_extra_action_or_partial_edit() {
        let files = windows(&["Spots.txt", "Badges.txt", "Award.txt", "Spare.txt"]);
        let request = "Use Spots.txt and Badges.txt. Replace the existing line in Award.txt with the highest score. No heading or labels. Save it and keep the two source files unchanged.";
        let cfg = PilotConfig::default();
        assert!(resolve(request, &files, &cfg).is_ok());
        for (from, to) in [
            ("Replace", "If it adds up, replace"),
            ("Replace", "Don't replace"),
            ("Replace", "Possibly replace"),
            ("Replace", "She said to replace"),
            ("existing line", "first line"),
            ("existing line", "selected paragraph"),
            ("Award.txt", "Spots.txt"),
            ("Award.txt", "Award.txt or Spare.txt"),
            ("Spots.txt and Badges.txt", "Spots.txt"),
            ("Spots.txt", "Spots"),
            ("Badges.txt", "Missing.txt"),
            ("highest score", "highest score from Spare.txt"),
            ("highest score", "highest score or the average"),
            ("highest score", "highest score and share it"),
            ("highest score", "highest score and notify the coach"),
            ("highest score", "highest score, then email the winner"),
            ("highest score", "highest score. Open Calendar"),
            (
                "highest score",
                "highest score and keep the draft unchanged",
            ),
            ("No heading or labels", "No changes or edits"),
            ("No heading or labels", "No saving"),
            ("No heading or labels", "No heading or erase it"),
            ("No heading or labels", "No heading or Spare.txt"),
            ("Save it", "Save it as Spare.txt"),
            (
                "keep the two source files unchanged",
                "leave the original draft untouched",
            ),
            (
                "keep the two source files unchanged",
                "keep all three unchanged",
            ),
            ("keep the two source files unchanged", "open another file"),
        ] {
            let invalid = request.replace(from, to);
            assert!(resolve(&invalid, &files, &cfg).is_err(), "{invalid}");
        }
        for extra in [
            "No, leave it alone.",
            "Maybe later.",
            "Send it.",
            "Leave the old version intact.",
        ] {
            assert!(
                resolve(&format!("{request} {extra}"), &files, &cfg).is_err(),
                "{extra}"
            );
        }
    }

    #[test]
    fn a_single_line_allows_one_optional_terminator_but_no_other_records() {
        let request = "Use Spots.txt and Badges.txt. Replace the line in Award.txt with the highest score. Save it.";
        for line in ["Old", "Old\n", "Old\r\n", "Old\t3"] {
            assert!(allows_content(request, line), "{line:?}");
        }
        for body in [
            "",
            " ",
            "\n",
            "\nOld",
            "Old\n\n",
            "Old\rExtra",
            "Old\r\nExtra",
            "Old\u{2028}Extra",
            "Old\u{2029}Extra",
            "Old\u{0085}Extra",
        ] {
            assert!(!allows_content(request, body), "{body:?}");
        }
        let full = "Use Spots.txt and Badges.txt. Replace the draft in Award.txt and save. One line per team.";
        assert!(allows_content(full, "A\nB\n"));
    }

    #[test]
    fn rebuilds_one_explicit_output_from_separate_named_clauses() {
        let visible = windows(&["Entries.txt", "Rules.txt", "Roster.txt", "Extra.txt"]);
        for request in [
            "Our copy team needs the roster for Tuesday’s talent show. Would you take Entries.TXT, incorporate the corrections from Rules.txt and rebuild the current draft in Roster.txt? All 3 notes are already open in TextEdit. Follow the coordinator's guidelines in RULES.txt and save over ROSTER.TXT in ~/Work/Review. Keep all three open and the two source notes intact. No need to export anything.",
            "Save over ~/Review/Roster.txt. Start with Entries.txt and apply the changes in Rules.txt. Redo the layout in Roster.txt. Follow the teacher’s instructions in Rules.txt.",
            "Leave all three open. Please rewrite Roster.txt. Use Entries.txt and Rules.txt, then save over Roster.txt.",
            "Read Entries.txt, Rules.txt and then regenerate Roster.txt. Save over Roster.txt. No need to print anything.",
        ] {
            assert!(possible(request));
            let (docs, target) = resolve(request, &visible, &PilotConfig::default())
                .unwrap_or_else(|why| panic!("{request}: {why}"));
            assert_eq!(
                docs.iter().map(Source::full_name).collect::<Vec<_>>(),
                ["entries.txt", "rules.txt"]
            );
            assert_eq!(target.full_name(), "roster.txt");
        }
    }

    #[test]
    fn explicit_clauses_never_drop_a_conflict_or_an_unparsed_action() {
        let visible = windows(&["Entries.txt", "Rules.txt", "Roster.txt", "Extra.txt"]);
        let request = "Take Entries.txt. Apply corrections from Rules.txt. Rebuild the draft in Roster.txt. Save over Roster.txt in ~/Work.";
        let cfg = PilotConfig::default();
        assert!(resolve(request, &visible, &cfg).is_ok());
        for (from, to) in [
            ("Take", "Don't take"),
            ("Take", "She asked you to take"),
            ("Entries.txt", "Missing.txt"),
            ("Rules.txt", "Roster.txt"),
            ("Rules.txt", "Entries.txt"),
            ("Rules.txt", "Rules.txt or Extra.txt"),
            ("draft", "last paragraph"),
            ("draft", "tables"),
            ("draft in Roster.txt", "draft in Extra.txt"),
            ("Save over", "Maybe save over"),
            ("Save over", "If you can, save over"),
            ("Save over", "Save over Extra.txt and save over"),
            ("Save over", "Overwrite Extra.txt and save over"),
            ("Save over", "Print the draft and save over"),
            ("Save over", "Save over the summary in"),
            ("~/Work.", "~/Work and close it."),
        ] {
            let invalid = request.replace(from, to);
            assert!(resolve(&invalid, &visible, &cfg).is_err(), "{invalid}");
        }
        for extra in [
            "Keep the draft unchanged.",
            "Leave all three open and unchanged.",
            "Leave the three sources alone.",
            "All four are open.",
            "No, leave it alone.",
            "No need to save anything.",
            "No need to export anything, but print it.",
            "Please print this.",
            "Our team needs the list and print another.",
            "Email it.",
            "Use the password.",
            "Redo Roster.txt.",
            "Open Extra.txt.",
        ] {
            assert!(
                resolve(&format!("{request} {extra}"), &visible, &cfg).is_err(),
                "{extra}"
            );
        }
        for i in 0..3 {
            let mut duplicate = visible.clone();
            let mut hidden = duplicate[i].clone();
            hidden.on_screen = false;
            duplicate.push(hidden);
            assert!(resolve(request, &duplicate, &cfg).is_err());
            let mut missing = visible.clone();
            missing.remove(i);
            assert!(resolve(request, &missing, &cfg).is_err());
        }
    }

    #[test]
    fn scopes_labels_to_the_source_list_and_a_later_qualification() {
        let request = "Could you finish the winter catalog for issue 18? The inventory, wholesale prices and revised estimates are open in TextEdit. Use the warehouse estimates wherever quantities differ. Replace the draft in Catalog-18.TXT and save it. Just a line per item with a description and quantity, no heading. Leave the other files alone.";
        let visible = windows(&[
            "Description18.txt",
            "Catalog-18.txt",
            "Warehouse_18.txt",
            "Inventory18.txt",
            "Prices.18.txt",
            "Inventory81.txt",
            "Winter18.txt",
            "Estimate18.txt",
            "Line18.txt",
            "Heading18.txt",
        ]);
        let (docs, destination) = resolve(request, &visible, &PilotConfig::default()).unwrap();
        assert_eq!(destination.full_name(), "catalog-18.txt");
        assert_eq!(
            docs.iter().map(Source::full_name).collect::<Vec<_>>(),
            ["inventory18.txt", "prices.18.txt", "warehouse_18.txt"]
        );
    }

    #[test]
    fn an_explicit_source_qualifier_cannot_be_discarded() {
        let cfg = PilotConfig::default();
        let files = windows(&["Figures9.txt", "List9.txt", "Ledger9.txt"]);
        for request in [
            "Use the west figures. Replace List9.txt and save.",
            "Replace List9.txt using the west figures and save.",
            "Use the ledger and west figures for issue 9. Replace List9.txt and save.",
            "Finish edition 9. The ledger and west figures are open. Use the west figures. Replace List9.txt and save.",
        ] {
            assert!(resolve(request, &files, &cfg).is_err(), "{request}");
        }
        let files = windows(&["Figures9.txt", "List9.txt", "West_Figures9.txt"]);
        let (sources, _) = resolve(
            "Use the west figures. Replace List9.txt and save.",
            &files,
            &cfg,
        )
        .unwrap();
        assert_eq!(sources[0].full_name(), "west_figures9.txt");
    }

    #[test]
    fn a_short_description_needs_a_group_anchored_to_the_requested_edition() {
        let cfg = PilotConfig::default();
        let files = windows(&["Figures9.txt", "List9.txt", "Ledger9.txt"]);
        let request = |lead: &str| format!("{lead} Replace List9.txt and save.");
        let qualified = request("Finish version 9. The ledger and revised figures are open.");
        let (sources, _) = resolve(&qualified, &files, &cfg).unwrap();
        assert_eq!(
            sources.iter().map(Source::full_name).collect::<Vec<_>>(),
            ["ledger9.txt", "figures9.txt"]
        );
        for lead in [
            "The ledger and revised figures are open.",
            "I have 9 rows. The ledger and revised figures are open.",
            "Finish version 19. The ledger and revised figures are open.",
            "Finish version 9. The revised figures are open.",
            "Finish version 9. The ledger is open. The revised figures are open.",
            "Finish version 9. The old ledger and revised figures are open.",
        ] {
            assert!(resolve(&request(lead), &files, &cfg).is_err(), "{lead}");
        }
        for mismatched in [
            ["List9.txt", "Figures.txt", "Ledger9.txt"],
            ["List9.txt", "Figures9.txt", "Ledger.txt"],
        ] {
            assert!(resolve(&qualified, &windows(&mismatched), &cfg).is_err());
        }
        let episode = "Could you finish the notes for episode 36? The cast, recording dates and revised credits are open in TextEdit. Use the studio credits wherever they differ. Replace the draft in Notes36.txt and save it. One line per person, no heading. Leave the other files alone.";
        let files = windows(&[
            "Notes36.txt",
            "Cast36.txt",
            "Dates36.txt",
            "Studio36.txt",
            "Radio36.txt",
        ]);
        let (sources, _) = resolve(episode, &files, &cfg).unwrap();
        assert_eq!(
            sources.iter().map(Source::full_name).collect::<Vec<_>>(),
            ["cast36.txt", "dates36.txt", "studio36.txt"]
        );
    }

    #[test]
    fn a_reversal_protects_the_draft_but_formatting_and_source_protection_are_allowed() {
        let cfg = PilotConfig::default();
        let files = windows(&["Sales.txt", "Memo.txt"]);
        let request = |tail: &str| format!("Use sales. Replace Memo.txt and save it. {tail}");
        for tail in [
            "No, leave it alone.",
            "No.",
            "Keep the original draft unchanged.",
            "Please leave it as is.",
            "Actually, keep the original.",
            "Leave the other files alone and keep the draft intact.",
        ] {
            assert_eq!(
                resolve(&request(tail), &files, &cfg).unwrap_err(),
                ACTION,
                "{tail}"
            );
        }
        for tail in [
            "No heading. Leave the other files alone.",
            "Only the amount, no labels. Keep the source files unchanged.",
            "Keep the original order. Leave the inputs untouched.",
        ] {
            assert!(resolve(&request(tail), &files, &cfg).is_ok(), "{tail}");
        }
    }

    #[test]
    fn direct_and_quoted_names_bind_one_to_four_visible_files_in_order() {
        let visible = windows(&[
            "Green.TXT",
            "June Rates.txt",
            "blue_sky.txt",
            "Yellow.txt",
            "North-Map.txt",
            "Rose.txt",
        ]);
        for (request, names) in [
            (
                "Use green to overwrite “June Rates.txt” and save it.",
                vec!["green"],
            ),
            (
                "The blue sky and yellow are open in TextEdit. Replace the contents of 'June Rates.txt' and then save.",
                vec!["blue_sky", "yellow"],
            ),
            (
                "Using green.txt, \"North-Map.txt\", yellow, and Rose, replace “June Rates.txt” then save.",
                vec!["green", "north-map", "yellow", "rose"],
            ),
        ] {
            let (docs, destination) = resolve(request, &visible, &PilotConfig::default()).unwrap();
            assert_eq!(destination.name, "june rates", "{request}");
            assert_eq!(
                docs.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(),
                names,
                "{request}"
            );
        }
    }

    #[test]
    fn inline_sources_preserve_order_and_cannot_extend_a_partial_edit() {
        let visible = windows(&["Rates9.txt", "Count9.txt", "List9.txt"]);
        let request =
            "Please replace the contents of List9.txt using the count and rates, then save it.";
        let (docs, _) = resolve(request, &visible, &PilotConfig::default()).unwrap();
        assert_eq!(
            docs.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(),
            ["count9", "rates9"]
        );
        for invalid in [
            "Use rates. Replace List9.txt and Count9.txt then save.",
            "Use rates. Replace the draft in List9.txt with Count9.txt and save.",
            "Use rates. Replace List9.txt using missing and save.",
            "Use rates. Replace List9.txt from Count9.txt and save it as another file.",
        ] {
            assert!(
                resolve(invalid, &visible, &PilotConfig::default()).is_err(),
                "{invalid}"
            );
        }
    }

    #[test]
    fn ambiguous_or_incomplete_names_never_shrink_the_input_list() {
        for (files, lead) in [
            (
                vec!["List9.txt", "Invoices9.txt", "Invoices-9.txt"],
                "Use invoices.",
            ),
            (
                vec!["List9.txt", "East9.txt"],
                "Use the west figures and the east figures.",
            ),
            (
                vec!["List9.txt", "Figures9.txt"],
                "The updated figures are open. Use the west figures.",
            ),
            (
                vec!["List9.txt", "Figures9.txt", "West9.txt"],
                "The updated figures are open. Use the west figures.",
            ),
            (vec!["List9.txt", "Grant19.txt"], "Use grant."),
            (vec!["List9.txt", "Grant19.txt"], "Use grant1."),
            (
                vec!["List9.txt", "East9.txt"],
                "Use the east and missing figures.",
            ),
            (vec!["List9.txt", "Investor9.txt"], "Use invest."),
            (vec!["List9.txt", "What.txt"], "Use what."),
        ] {
            let request = format!("{lead} Replace List9.txt and save it.");
            let error = resolve(&request, &windows(&files), &PilotConfig::default()).unwrap_err();
            assert_eq!(error, INPUTS, "{request}");
        }
    }

    #[test]
    fn requires_each_window_visible_unique_and_allowed() {
        let request = "Use the census and permits. Replace the text in Results.txt and save it.";
        let normal = windows(&["Results.txt", "Census.txt", "Permits.txt"]);
        let mut cfg = PilotConfig::default();
        assert!(resolve(request, &normal, &cfg).is_ok());
        for i in 0..normal.len() {
            let mut hidden = normal.clone();
            hidden[i].on_screen = false;
            let mut duplicate = normal.clone();
            duplicate.push(hidden[i].clone());
            let mut other_app = normal.clone();
            other_app[i].bundle_id = "com.apple.Preview".into();
            let mut decorated = normal.clone();
            decorated[i].title.push_str(" — Unknown.txt");
            let mut missing = normal.clone();
            missing.remove(i);
            for suspect in [hidden, duplicate, decorated, other_app, missing] {
                assert!(resolve(request, &suspect, &cfg).is_err(), "{suspect:?}");
            }
        }
        cfg.blackout.push("com.apple.TextEdit".into());
        assert!(resolve(request, &normal, &cfg).is_err());
    }

    #[test]
    fn incomplete_mixed_or_private_instructions_do_not_authorize_a_write() {
        let visible = windows(&[
            "Memo.txt",
            "Sales.txt",
            "Rates.txt",
            "Jane.txt",
            "Ben.txt",
            "Ada.txt",
            "Letter.txt",
        ]);
        for request in [
            "Use sales. Replace the memo and save it.",
            "Use sales. Replace Memo.txt.",
            "Use sales. Replace Memo.txt and save as Letter.txt.",
            "Use sales. Replace Memo.txt and save both.",
            "Use sales. Replace the first paragraph in Memo.txt and save.",
            "Use sales. Replace Memo.txt and Letter.txt and save.",
            "Use sales. Bob said to replace Memo.txt and save.",
            "Use sales. Don't replace Memo.txt and save.",
            "Use sales. If it is empty, replace Memo.txt and save.",
            "Use sales. Replace Memo.txt and save. Share the result.",
            "Use sales. Replace Memo.txt and save. Open Calculator.",
            "Use sales. Replace ../Memo.txt and save.",
            "Use sales. Replace Memo.txt and save. Include the password.",
            "Use sales or rates. Replace Memo.txt and save.",
            "Use sales and missing. Replace Memo.txt and save.",
            "Use sales and rates.pdf. Replace Memo.txt and save.",
            "Use sales and. Replace Memo.txt and save.",
            "Use sales and Sales.txt. Replace Memo.txt and save.",
            "Use sales, Jane, Ben, Ada and rates. Replace Memo.txt and save.",
            "Use Memo.txt. Replace Memo.txt and save.",
            "Replace Memo.txt and save.",
            "The total should go on the sales line. Replace Memo.txt and save.",
        ] {
            assert!(
                resolve(request, &visible, &PilotConfig::default()).is_err(),
                "{request}"
            );
        }
    }

    #[test]
    fn save_over_binds_all_declared_inputs_and_only_the_named_destination() {
        let visible = windows(&[
            "MarketGuide.txt",
            "MarketStock.txt",
            "MarketRule.txt",
            "Hours.txt",
        ]);
        let cfg = PilotConfig::default();
        for request in [
            "We're preparing two stands. Can you find the cheapest mix for version 7? MarketStock.txt, MarketRule.txt and the old guide are open in TextEdit. Follow the rule's guide format and save over MarketGuide.txt. Leave all three open and the two source files unchanged. Just plan the mix.",
            "Leave all three open and only the two sources untouched. MarketStock.txt, MarketRule.txt, and the old draft are open. Follow the rule’s format and save over MarketGuide.txt.",
            "MarketStock.txt and MarketRule.txt are open. Use MarketRule.txt’s note. Please save over MarketGuide.txt. No heading. Keep the other files unchanged.",
            "MarketStock.txt, MarketRule.txt and the old guide are open. Follow the rule note’s layout and save over MarketGuide.txt. Leave all three open and only the two inputs untouched.",
            "MarketStock.txt, MarketRule.txt and an existing output are currently open. Follow the stock's layout and save over MarketGuide.txt.",
            "Use MarketStock.txt and MarketRule.txt to save over MarketGuide.txt.",
        ] {
            assert!(possible(request), "{request}");
            let (sources, target) =
                resolve(request, &visible, &cfg).unwrap_or_else(|err| panic!("{request}: {err}"));
            assert_eq!(target.full_name(), "marketguide.txt");
            assert_eq!(
                sources.iter().map(Source::full_name).collect::<Vec<_>>(),
                ["marketstock.txt", "marketrule.txt"]
            );
        }
        let visible = windows(&["May Notes.txt", "Prices.txt", "June List.txt"]);
        let request = "Using “May Notes.txt” and Prices.txt, save over 'June List.txt'. Leave all 3 files open and keep the 2 inputs intact.";
        let (sources, target) = resolve(request, &visible, &cfg).unwrap();
        assert_eq!(sources.len(), 2);
        assert_eq!(target.full_name(), "june list.txt");
    }

    #[test]
    fn named_objects_in_analysis_do_not_authorize_executing_a_verb() {
        let visible = windows(&["FleetBoard.txt", "FleetRates.txt", "FleetRules.txt"]);
        let cfg = PilotConfig::default();
        let save = "FleetRates.txt, FleetRules.txt and the old board are open in TextEdit. Follow the rules note's board format and save over FleetBoard.txt. Leave all three open and the two source files unchanged.";
        for input in [
            format!("Could you find the latest update in the region? {save}"),
            format!("Can you find the lowest cost run for next week? {save} Just plan the run."),
            format!("Compare the search with yesterday. {save}"),
        ] {
            assert!(
                resolve(&input, &visible, &cfg).is_ok(),
                "{input}: {:?}",
                resolve(&input, &visible, &cfg).err()
            );
        }
        for input in [
            format!("Can you find a vehicle and run the script? {save}"),
            format!("Describe the trip then update my settings. {save}"),
            format!("{save} Run the changes."),
            format!("Can you find the new shipment? {save} Cancel the run."),
            format!("Compare the export to another file and publish it. {save}"),
        ] {
            assert!(resolve(&input, &visible, &cfg).is_err(), "{input}");
        }
    }

    #[test]
    fn save_over_refuses_ambiguous_output_references_and_undeclared_guidance() {
        let cfg = PilotConfig::default();
        let visible = windows(&["CampMeals.txt", "CampMap.txt", "CampGuide.txt", "Other.txt"]);
        for request in [
            "CampMeals.txt, CampMap.txt and the old list are open. Save over CampGuide.txt.",
            "CampMeals.txt, CampMap.txt and the old guide are open. Save over Other.txt.",
            "CampMeals.txt and the old guide and the draft are open. Save over CampGuide.txt.",
            "Use CampMeals.txt and the old guide. Save over CampGuide.txt.",
            "CampMeals.txt and CampGuide.txt are open. Save over CampGuide.txt.",
            "CampMeals.txt and CampMap.txt are open. Follow the other’s format and save over CampGuide.txt.",
            "CampMeals.txt and CampMap.txt are open. Use Other.txt's note. Save over CampGuide.txt.",
            "CampMeals.txt and CampMap.txt are open. Leave all four open. Save over CampGuide.txt.",
            "CampMeals.txt and CampMap.txt are open. Save over CampGuide.txt. Leave all three open and unchanged.",
            "CampMeals.txt and CampMap.txt are open. Save over CampGuide.txt. Keep the three source files unchanged.",
        ] {
            assert!(resolve(request, &visible, &cfg).is_err(), "{request}");
        }
        for extra in ["Guide.txt", "Old_Guide.txt", "CampGuide3.txt"] {
            let visible = windows(&["CampMeals.txt", "CampMap.txt", "CampGuide.txt", extra]);
            let request =
                "CampMeals.txt, CampMap.txt and the old guide are open. Save over CampGuide.txt.";
            assert!(resolve(request, &visible, &cfg).is_err(), "{extra}");
        }
        let visible = windows(&["CampMap.txt", "CampMapNote.txt", "CampGuide.txt"]);
        let request = "CampMap.txt and CampMapNote.txt are open. Follow the map note's format and save over CampGuide.txt.";
        assert!(resolve(request, &visible, &cfg).is_err());
        let request = "Can you find the other file? CampMap.txt is open. Save over CampGuide.txt.";
        assert!(resolve(request, &visible, &cfg).is_err());
    }

    #[test]
    fn save_over_needs_unconditional_whole_file_authority() {
        let visible = windows(&["Items.txt", "Summary.txt", "Another.txt"]);
        let cfg = PilotConfig::default();
        for instruction in [
            "Maybe save over Summary.txt.",
            "Save over Summary.txt. Perhaps later.",
            "If it looks right, save over Summary.txt.",
            "Save over Summary.txt or Another.txt.",
            "Save over Summary.txt. No, leave it alone.",
            "Save over Summary.txt. Keep the original draft unchanged.",
            "Save over Summary.txt. Actually, keep the old draft.",
            "Save over Summary.txt. Do nothing.",
            "Save over Summary.txt. Could you find the other file?",
            "Save over ../Summary.txt.",
            "Save over Summary.txt and save as Another.txt.",
            "Save over Summary.txt. Share the result.",
            "Save over Summary.txt. Include the password.",
            "Save over the first paragraph of Summary.txt.",
            "Only the first line. Save over Summary.txt.",
            "Save over Summary.txt. Just the selected section.",
            "Save over Summary.txt. Append the total.",
            "Save over Items.txt.",
            "Save over Summary.txt. Open Another.txt.",
        ] {
            let request = format!("Items.txt is open in TextEdit. {instruction}");
            assert!(possible(&request), "{request}");
            assert!(resolve(&request, &visible, &cfg).is_err(), "{request}");
        }
        for request in [
            "How do I save over Summary.txt?",
            "Type “Use Items.txt and save over Summary.txt.”",
            "Use Items.txt and save as Summary.txt.",
        ] {
            assert!(!possible(request), "{request}");
        }
    }

    #[test]
    fn unrelated_commands_and_dictation_keep_their_existing_route() {
        for request in [
            "In costs.txt replace red with blue and save.",
            "In costs.txt replace “red” with “blue” and save.",
            "How do I replace the draft in Costs.txt and save it?",
            "Type “Use rates. Replace Costs.txt and save it.”",
            "Use rates, then append the total to Costs.txt and save.",
            "Overwrite a field in the current tab.",
        ] {
            assert!(!possible(request), "{request}");
        }
    }
}
