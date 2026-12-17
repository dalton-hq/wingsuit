//! Some requests give the operands as separate instructions instead of an
//! inventory. Consume every clause, assigning only explicitly named inputs.
//! A request to rebuild something cannot by itself authorize a write.
use super::{
    ACTION, INPUTS, Source, TARGET, counted, document, forbidden, possessive, preservation,
    qualified_save,
};

pub(super) fn rebuild(verb: &str) -> bool {
    matches!(
        verb,
        "redo" | "rebuild" | "remake" | "rewrite" | "recreate" | "regenerate"
    )
}

fn whole_object(words: &[&str]) -> bool {
    if words.is_empty() {
        return true;
    }
    let words = words.strip_prefix(&["the"]).unwrap_or(words);
    let words = match words {
        ["old" | "existing" | "current" | "entire", rest @ ..] => rest,
        _ => words,
    };
    matches!(
        words,
        [
            "draft"
                | "document"
                | "file"
                | "output"
                | "contents"
                | "text"
                | "copy"
                | "version"
                | "layout"
                | "list"
                | "report"
                | "summary",
            "in" | "of"
        ]
    )
}

fn guidance(words: &[&str]) -> bool {
    let words = words.strip_prefix(&["the"]).unwrap_or(words);
    let [
        owner @ ..,
        "changes" | "instructions" | "corrections" | "rules" | "guidelines" | "notes" | "edits"
        | "updates" | "requirements" | "format" | "layout" | "revisions",
        "from" | "in",
    ] = words
    else {
        return false;
    };
    matches!(owner, [] | [_])
        && owner.iter().all(|word| {
            possessive(word)
                .is_some_and(|name| name.chars().all(char::is_alphabetic) && !forbidden(name))
        })
}

// Allow a self-contained statement of need. Words that can also be commands
// occur here only as nouns, never as additional predicates or instructions.
fn context(sentence: &[&str]) -> bool {
    let ["my" | "the" | "our", words @ ..] = sentence else {
        return false;
    };
    let Some(at) = words
        .iter()
        .position(|w| matches!(*w, "needs" | "wants" | "requires"))
    else {
        return false;
    };
    let ["a" | "an" | "the", object @ ..] = &words[at + 1..] else {
        return false;
    };
    let noun = |part: &[&str]| {
        const STOP: &[&str] = &[
            "and",
            "no",
            "open",
            "save",
            "replace",
            "overwrite",
            "then",
            "to",
            "but",
            "instead",
            "before",
            "after",
            "also",
            "please",
            "for",
            "keep",
            "leave",
            "preserve",
            "unchanged",
            "unmodified",
            "untouched",
            "intact",
            "needs",
            "wants",
            "requires",
        ];
        const MODIFIERS: &[&str] = &[
            "new", "print", "copy", "press", "export", "run", "search", "update",
        ];
        (1..=4).contains(&part.len())
            && part.iter().enumerate().all(|(i, word)| {
                let word = possessive(word).unwrap_or(word);
                word.chars().all(char::is_alphabetic)
                    && !STOP.contains(&word)
                    && !rebuild(word)
                    && (!forbidden(word)
                        || (i + 1 < part.len() && MODIFIERS.contains(&word))
                        || (i + 1 == part.len()
                            && possessive(part[0]).is_some()
                            && matches!(word, "show" | "run" | "update" | "export")))
            })
    };
    let mut parts = object.split(|word| *word == "for");
    noun(&words[..at])
        && parts.next().is_some_and(noun)
        && parts.next().is_none_or(noun)
        && parts.next().is_none()
}

fn open_group(sentence: &[&str], total: usize) -> bool {
    let sentence = sentence
        .strip_suffix(&["in", "textedit"])
        .unwrap_or(sentence);
    let group = match sentence {
        ["all", group @ .., "are", "open"]
        | ["all", group @ .., "are", "currently" | "already", "open"] => group,
        _ => return false,
    };
    matches!(
        counted(group, total),
        [] | ["files" | "documents" | "notes" | "docs"]
    )
}

fn ancillary(sentence: &[&str]) -> bool {
    matches!(
        sentence,
        [
            "no",
            "need",
            "to",
            "print" | "export" | "share" | "email" | "send" | "publish" | "upload" | "download",
            "anything" | "this" | "it"
        ]
    )
}

pub(super) fn parse(words: &[&str], over: usize) -> Result<(Vec<Source>, Source), &'static str> {
    let target = words
        .get(over + 2)
        .and_then(|name| document(name))
        .ok_or(TARGET)?;
    if qualified_save(words) || words.iter().filter(|word| **word == "save").count() != 1 {
        return Err(ACTION);
    }
    let mut sources = Vec::new();
    let mut base = false;
    let mut output = false;
    let mut saved = false;
    let mut constraints = Vec::new();
    for sentence in words
        .split(|word| *word == ".")
        .filter(|sentence| !sentence.is_empty())
    {
        if context(sentence) || ancillary(sentence) {
            continue;
        }
        let sentence = match sentence {
            ["could" | "would" | "can" | "will", "you", rest @ ..] => rest,
            _ => sentence,
        };
        let mut pending = sentence.strip_prefix(&["please"]).unwrap_or(sentence);
        if matches!(pending, ["all" | "leave" | "keep", ..]) {
            constraints.push(pending);
            continue;
        }
        let mut listing = false;
        loop {
            let stop = pending
                .iter()
                .position(|word| matches!(*word, "," | "and" | "then"))
                .unwrap_or(pending.len());
            let (file, command) = pending[..stop].split_last().ok_or(ACTION)?;
            let doc = document(file).ok_or(ACTION)?;
            match command {
                ["save", "over"] if doc == target && !saved => {
                    saved = true;
                    listing = false;
                }
                [verb, object @ ..]
                    if rebuild(verb) && whole_object(object) && doc == target && !output =>
                {
                    output = true;
                    listing = false;
                }
                _ => {
                    let primary = matches!(
                        command,
                        ["take" | "use" | "consult" | "read" | "using" | "from" | "review"]
                            | ["start", "with" | "from"]
                    ) || (listing && command.is_empty());
                    if !(primary
                        || matches!(command, ["apply" | "incorporate" | "follow" | "use", object @ ..] if guidance(object)))
                    {
                        return Err(ACTION);
                    }
                    if doc == target {
                        return Err(INPUTS);
                    }
                    base |= primary;
                    listing = primary;
                    if !sources.contains(&doc) {
                        sources.push(doc);
                    }
                }
            }
            if stop == pending.len() {
                break;
            }
            pending = match &pending[stop..] {
                [",", "and", "then", rest @ ..]
                | ["," | "and", "then", rest @ ..]
                | [",", "and", rest @ ..]
                | [_, rest @ ..] => rest,
                _ => return Err(ACTION),
            };
        }
    }
    if !base || !(2..=4).contains(&sources.len()) {
        return Err(INPUTS);
    }
    if !saved
        || !output
        || constraints
            .iter()
            .any(|c| !preservation(c, sources.len()) && !open_group(c, sources.len() + 1))
    {
        return Err(ACTION);
    }
    Ok((sources, target))
}
