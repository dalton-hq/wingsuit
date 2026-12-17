//! A named local transformation has three separate authorities. The user
//! supplies the input names, the output name and the only permitted action.
//! A planner can only bind excerpts or propose an arithmetic expression.
use super::{Body, Intent, Source, clean, command_shape, destination, source, text, without};

/// A creation verb is authoritative only in a direct instruction bound to
/// an explicit input list. A narrative preamble can explain what to select,
/// but cannot furnish a second source or a different write instruction.
const DIRECT: &[&str] = &[" make a", " create a", " save a", " write a", " store a"];

/// A user can revise a selection criterion before naming the sources.
/// Never reinterpret a change of destination or a later reversal as a
/// presentation preference.
pub(super) fn revised_measure(prefix: &str) -> bool {
    let Some(parts) = clauses(prefix) else {
        return false;
    };
    let mut revised = parts.iter().filter(|c| c.contains(&"instead"));
    let Some(clause) = revised.next() else {
        return false;
    };
    let Some((before, after)) = prefix.split_once("instead") else {
        return false;
    };
    revised.next().is_none()
        && !before.contains(".txt")
        && after.contains(".txt")
        && matches!(
            clause.as_slice(),
            ["use" | "compare" | "rank" | "calculate", _, .., "instead"]
        )
        && super::super::reasoning::needed(&clause.join(" "))
        && !clause.iter().any(|word| {
            matches!(
                *word,
                "original"
                    | "file"
                    | "document"
                    | "folder"
                    | "filename"
                    | "directory"
                    | "instead-of"
                    | "open"
                    | "save"
                    | "copy"
                    | "except"
            )
        })
}

/// A short relation can bind all the operands of a derived answer without
/// an imperative list. Every source must be explicitly named within the
/// same factual clause, away from the separate command to create a file.
fn related_sources(before: &str, expected: &[Source]) -> bool {
    let Some(ending) = before.trim_end().chars().last() else {
        return false;
    };
    if !matches!(ending, '.' | '?' | '!' | ';')
        || expected.len() < 2
        || !super::super::reasoning::needed(before)
    {
        return false;
    }
    let Some(parts) = clauses(before) else {
        return false;
    };
    let mut inputs = parts
        .iter()
        .filter(|part| part.iter().any(|word| word.ends_with(".txt")));
    let Some(clause) = inputs.next() else {
        return false;
    };
    if inputs.next().is_some()
        || !clause.iter().any(|w| {
            matches!(
                *w,
                "include"
                    | "includes"
                    | "contain"
                    | "contains"
                    | "match"
                    | "matches"
                    | "correspond"
                    | "corresponds"
                    | "exclude"
                    | "excludes"
            )
        })
        || !matches!(
            clause.first(),
            Some(&("the" | "our" | "my" | "values" | "figures" | "data"))
        )
        || parts.iter().flatten().any(|w| {
            matches!(
                *w,
                "private"
                    | "other"
                    | "another"
                    | "additional"
                    | "file"
                    | "files"
                    | "documents"
                    | "document"
                    | "folder"
                    | "directory"
                    | "except"
                    | "skip"
                    | "open"
                    | "follow"
                    | "ask"
                    | "asked"
                    | "told"
                    | "says"
            )
        })
    {
        return false;
    }
    let mut docs = Vec::new();
    for (i, word) in clause
        .iter()
        .enumerate()
        .filter(|(_, word)| word.ends_with(".txt"))
    {
        if i == 0 || !matches!(clause[i - 1], "in" | "from" | "of" | "with" | "against") {
            return false;
        }
        let Some(doc) = source(word) else {
            return false;
        };
        docs.push(doc);
    }
    docs == expected
}

fn creation_sources(before: &str) -> Option<Vec<super::Source>> {
    let separator = [" to", " and", " then", ".", ";", ",", "?", "!"]
        .iter()
        .find(|end| before.ends_with(**end))?;
    let before = before.strip_suffix(separator)?.trim_end_matches([',', ' ']);
    let shape = command_shape(before);
    // Locate the directive that owns the first source. A request may
    // explain the transformation between this list and the output clause.
    let head = &shape[..before.find(".txt")?];
    let from = [". ", "? ", "! ", "; "]
        .iter()
        .filter_map(|s| head.rfind(s).map(|i| i + s.len()))
        .max()
        .unwrap_or(0);
    let clause = text::unfilled(&before[from..]);
    let list = without(
        &clause,
        &[
            "use ",
            "using ",
            "from ",
            "given ",
            "read ",
            "check ",
            "review ",
            "compare ",
            "based on ",
        ],
    )?;
    let mut docs = Vec::new();
    let mut pending = true;
    // Split outside quotes but pass original spelling to the filename
    // validator. Speech normalization would drop leading dots or wildcards.
    let mut raw = list;
    for token in command_shape(list).split_whitespace() {
        let word = raw.get(..token.len())?;
        if word == "and" && !pending {
            pending = true;
        } else if let Some(doc) = source(word.strip_suffix(',').unwrap_or(word))
            && doc.extension.as_deref() == Some("txt")
        {
            docs.push(doc);
            pending = false;
        } else {
            // A qualifier on the whole list is separate from a new input.
            // The complete set of named files is cross-checked by parse.
            let rest = text::words(raw);
            let words = rest.split_whitespace().collect::<Vec<_>>();
            let purpose = words.strip_prefix(&["in", "textedit"]).unwrap_or(&words);
            // "Use a.txt to create …" binds directly. If there is a
            // purpose too, the save needs its own imperative clause.
            // "Use a.txt to check … Pat asked to save …" grants no write.
            if !purpose.is_empty()
                && (!matches!(purpose, ["to" | "for", _, ..])
                    || *separator == " to"
                    || command_shape(raw).contains(['.', ';', '?', '!']))
            {
                return None;
            }
            break;
        }
        raw = raw.get(token.len()..)?.trim_start();
    }
    (!pending).then_some(docs)
}

/// “Make me a schedule?” describes the intended result. Only a later,
/// independently scoped instruction can authorize a save. An additional
/// file, folder or action in the introduction makes it ambiguous.
fn descriptive_lead(command: &str) -> bool {
    let Some((lead, _)) = command.split_once(['?', '.', ';', '!']) else {
        return false;
    };
    let text = text::words(lead);
    let words = text.split_whitespace().collect::<Vec<_>>();
    let ["make" | "create", rest @ ..] = words.as_slice() else {
        return false;
    };
    let subject = match rest {
        ["me" | "us", description @ ..] => description,
        _ => rest,
    };
    matches!(subject, ["a" | "an", _, ..])
        && !subject.iter().any(|w| {
            matches!(
                *w,
                "file"
                    | "document"
                    | "doc"
                    | "folder"
                    | "directory"
                    | "copy"
                    | "new"
                    | "named"
                    | "called"
            )
        })
}

/// "Leave the originals open" describes their state. An instruction to
/// open another document or app must never be folded into the export.
fn preserve_sources(words: &[&str], at: usize) -> bool {
    let Some(verb) = words[..at]
        .iter()
        .rposition(|w| matches!(*w, "leave" | "keep"))
    else {
        return false;
    };
    super::super::preserve_subject(&words[verb + 1..at])
        && matches!(
            &words[at + 1..],
            [] | ["and", "intact" | "unchanged" | "untouched" | "unmodified"]
        )
}

/// Keep the spelling of every operand, including quoted titles and leading
/// punctuation. A filename's internal dot never ends a sentence.
fn clauses(raw: &str) -> Option<Vec<Vec<&str>>> {
    let shape = command_shape(raw);
    let mut parts = Vec::new();
    let mut clause = Vec::new();
    let mut start = 0;
    for part in shape.split_inclusive(|c: char| c.is_whitespace() || ",;!?".contains(c)) {
        let token = part.trim_end_matches(|c: char| c.is_whitespace() || ",;!?.".contains(c));
        let word = &raw[start..start + token.len()];
        start += part.len();
        if word != token && !word.contains(".txt") {
            return None;
        }
        if !word.is_empty() {
            clause.push(word);
        }
        if part.ends_with(',') && !clause.is_empty() {
            clause.push(",");
        } else if part.trim_end().ends_with(['.', ';', '!', '?']) && !clause.is_empty() {
            parts.push(std::mem::take(&mut clause));
        }
    }
    if !clause.is_empty() {
        parts.push(clause);
    }
    Some(parts)
}

fn open_list(words: &[&str]) -> Option<Vec<Source>> {
    let words = words.strip_suffix(&["in", "textedit"]).unwrap_or(words);
    let mut list = match words {
        [list @ .., "are", "open"]
        | [list @ .., "are", "already" | "currently", "open"]
        | ["i", "have", list @ .., "open"] => list,
        _ => return None,
    };
    list = list.strip_prefix(&["the", "files"]).unwrap_or(list);
    let mut docs = Vec::new();
    while let [name, tail @ ..] = list {
        let doc = source(name)?;
        if doc.extension.as_deref() != Some("txt") || docs.contains(&doc) {
            return None;
        }
        docs.push(doc);
        list = match tail {
            [] => break,
            [",", "and", rest @ ..] | ["," | "and", rest @ ..] if !rest.is_empty() => rest,
            _ => return None,
        };
    }
    (2..=4).contains(&docs.len()).then_some(docs)
}

/// Subsequent mentions describe how to use a source. They cannot supply
/// another source, authorize editing one or choose an alternate destination.
fn reference(words: &[&str], docs: &[Source]) -> Option<bool> {
    if words.iter().any(|w| {
        matches!(
            *w,
            "close"
                | "change"
                | "alter"
                | "modify"
                | "overwrite"
                | "print"
                | "export"
                | "archive"
                | "folder"
                | "directory"
                | "wait"
                | "undo"
                | "trash"
                | "clear"
        )
    }) || words.windows(2).any(|pair| {
        matches!(pair, ["hold", "off"] | ["second", "thought"])
            || (matches!(pair[0], "another" | "other" | "additional")
                && (super::super::kind(pair[1]) || pair[1] == "notes"))
    }) {
        return None;
    }
    let mut mentioned = false;
    for (index, word) in words.iter().enumerate().filter(|(_, w)| w.contains('.')) {
        let before = &words[..index];
        if !docs.contains(&source(word)?)
            || before.ends_with(&["format"])
            || before.ends_with(&["format", "the"])
            || (before.contains(&"apply") && before.ends_with(&["to"]))
        {
            return None;
        }
        mentioned = true;
    }
    if mentioned
        && !words.iter().any(|w| {
            matches!(
                *w,
                "format"
                    | "formatting"
                    | "layout"
                    | "template"
                    | "pattern"
                    | "order"
                    | "style"
                    | "rules"
                    | "compare"
                    | "comparing"
                    | "comparison"
                    | "against"
                    | "match"
                    | "reconcile"
                    | "check"
                    | "differences"
                    | "contrast"
            )
        })
    {
        return None;
    }
    Some(mentioned)
}

fn declared_sources(prefix: &str, constraints: &str) -> Option<(Vec<Source>, bool)> {
    let parts = clauses(prefix)?;
    let (save, before) = parts.split_last()?;
    // Requiring a separate imperative keeps reported speech and subordinate
    // clauses from turning an observation about open files into a write.
    let save = save.strip_prefix(&["please"]).unwrap_or(save);
    let save = save.strip_prefix(&["then"]).unwrap_or(save);
    if !matches!(
        save,
        ["save" | "write" | "store" | "make" | "create", "a"]
            | [
                "save" | "write" | "put" | "store",
                _,
                ..,
                "as" | "in" | "into" | "to",
                "a"
            ]
    ) || super::super::requests_change(&save[1..])
        || save.iter().any(|w| {
            w.contains('.')
                || matches!(
                    *w,
                    "open"
                        | "close"
                        | "and"
                        | ","
                        | "folder"
                        | "directory"
                        | "file"
                        | "files"
                        | "original"
                        | "originals"
                )
        })
    {
        return None;
    }
    let at = before.iter().position(|clause| clause.contains(&"open"))?;
    let docs = open_list(&before[at])?;
    let mut referenced = false;
    for (i, clause) in before.iter().enumerate() {
        if i == at {
            continue;
        }
        if clause.contains(&"open") {
            return None;
        }
        if reference(clause, &docs)? {
            if i < at {
                return None;
            }
            referenced = true;
        }
    }
    for clause in clauses(constraints)? {
        referenced |= reference(&clause, &docs)?;
    }
    Some((docs, referenced))
}

pub(super) fn parse(prefix: &str, tail: &str) -> Option<Intent> {
    let lower = prefix.to_ascii_lowercase();
    let command = command_shape(&lower);
    let trimmed = command.trim_end();
    let actions = text::words(&command);
    let all = actions.split_whitespace().collect::<Vec<_>>();
    let declared = all.contains(&"open");
    let creating = DIRECT
        .iter()
        .find_map(|ending| trimmed.strip_suffix(ending));
    if creating.is_none()
        && !(declared && trimmed.ends_with(" as a"))
        && ![" in a", " into a", " to a"]
            .iter()
            .any(|s| trimmed.ends_with(s))
    {
        return None;
    }
    let words = &all[usize::from(creating.is_some() && descriptive_lead(&command))..];
    let mut writes = words
        .iter()
        .enumerate()
        .filter(|(_, w)| matches!(**w, "save" | "write" | "put" | "store" | "make" | "create"));
    let (at, _) = writes.next()?;
    if writes.next().is_some()
        || at == 0
        || super::super::requests_change(&words[..at])
        || words.iter().any(|w| {
            matches!(
                *w,
                "ignore"
                    | "discard"
                    | "dictate"
                    | "paste"
                    | "cancel"
                    | "reply"
                    | "launch"
                    | "move"
                    | "rename"
                    | "copy"
                    | "edit"
                    | "type"
                    | "email"
                    | "upload"
                    | "download"
                    | "skip"
                    | "or"
                    | "maybe"
                    | "replace"
                    | "erase"
                    | "stop"
            )
        })
    {
        return None;
    }
    if lower.contains(['/', '\\', '~']) {
        return None;
    }
    let tail = clean(tail);
    let shape = command_shape(tail).to_ascii_lowercase();
    let cut = [
        ". ",
        "; ",
        ", ",
        " using ",
        " formatted ",
        " with the format ",
        " as a ",
    ]
    .iter()
    .filter_map(|s| shape.find(s))
    .min()
    .unwrap_or(tail.len());
    let (target, constraints) = tail.split_at(cut);
    let presentation = text::words(constraints);
    let extra = presentation.split_whitespace().collect::<Vec<_>>();
    if extra.iter().enumerate().any(|(i, word)| {
        super::super::requests_change(&[*word])
            && !(*word == "put"
                && matches!(&extra[..i], [.., "on", "each" | "every", "line" | "row"])
                && !extra[i + 1..]
                    .iter()
                    .any(|w| matches!(*w, "into" | "in" | "to" | "at" | "file" | "document")))
    }) || extra.iter().enumerate().any(|(i, w)| {
        if *w == "open" {
            return !preserve_sources(&extra, i);
        }
        if *w == "then" {
            return !(matches!(
                &extra[..i],
                [.., "space" | "comma" | "colon" | "tab" | "dash"]
            ) && matches!(extra.get(i + 1), Some(&("its" | "their" | "the" | "each"))));
        }
        matches!(
            *w,
            "instead"
                | "overwrite"
                | "if"
                | "unless"
                | "maybe"
                | "never"
                | "launch"
                | "ignore"
                | "discard"
                | "copy"
                | "upload"
                | "download"
                | "reply"
                | "erase"
                | "stop"
                | "close"
                | "move"
                | "create"
                | "make"
                | "read"
                | "email"
                | "skip"
                | "except"
                | "edit"
                | "also"
                | "run"
                | "rename"
                | "cancel"
                | "wait"
                | "undo"
                | "forget"
                | "scratch"
                | "revert"
                | "don't"
                | "don’t"
                | "dont"
                | "not"
                | "folder"
                | "directory"
        )
    }) || constraints.contains(['/', '\\', '~'])
        || !declared && extra.iter().any(|w| super::super::file_name(w).is_some())
    {
        return None;
    }
    let (docs, referenced) = if declared {
        declared_sources(&lower, &constraints.to_ascii_lowercase())?
    } else {
        let mut docs = vec![];
        for spec in super::super::source_words(&lower) {
            if spec.ends_with(".txt") {
                let doc = source(&spec)?;
                if docs.contains(&doc) {
                    return None;
                }
                docs.push(doc);
            } else if super::super::file_name(&spec).is_some() {
                return None;
            }
        }
        if docs.is_empty() || docs.len() > 4 || lower.matches(".txt").count() != docs.len() {
            return None;
        }
        if let Some(before) = creating
            && creation_sources(&lower[..before.len()]).as_deref() != Some(docs.as_slice())
            && !related_sources(&lower[..before.len()], &docs)
        {
            return None;
        }
        (docs, false)
    };
    let question = format!("{} [new text file]{}", prefix.trim_end(), constraints);
    let compute = super::super::reasoning::needed(&question);
    let selection = text::words(&question);
    let sorted = selection
        .split_whitespace()
        .any(|w| matches!(w, "list" | "show" | "include"))
        && ["sorted by ", "ordered by ", "in order of "]
            .iter()
            .any(|s| selection.contains(s));
    // Generic unstructured composition is a different capability. Accept
    // requests for computed content or source selections with explicit shape.
    let rows = selection
        .split_whitespace()
        .collect::<Vec<_>>()
        .windows(2)
        .any(|pair| matches!(pair, ["per" | "each" | "one", "line" | "row" | "column"]));
    if !compute
        && !sorted
        && !rows
        && !referenced
        && !["verbatim", "exactly as", "extract", "reconcile", "one per"]
            .iter()
            .any(|cue| selection.contains(cue))
    {
        return None;
    }
    let intent = destination(
        target,
        Body::Derived {
            sources: docs,
            question,
            compute,
        },
    )?;
    let Intent::Save(ref job) = intent else {
        return None;
    };
    if let Body::Derived { sources, .. } = &job.body
        && sources
            .iter()
            .any(|s| s.full_name().eq_ignore_ascii_case(&job.name))
    {
        return None;
    }
    Some(intent)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(request: &str) -> Option<super::super::Request> {
        let Intent::Save(job) = super::super::parse(request)?.ok()? else {
            return None;
        };
        Some(job)
    }

    #[test]
    fn a_read_only_declaration_keeps_its_order_and_all_references_outside_the_destination() {
        for (lead, task, save, after, names) in [
            (
                "Check our staffing gaps. Alpha.txt, Bravo.txt and Shifts.txt are open in TextEdit.",
                "Apply the latest rules when comparing Alpha.txt with Bravo.txt. Follow the layout in SHIFTS.txt and check Shifts.txt again.",
                "Save the differences as a",
                "Leave the three originals open and unchanged.",
                vec!["alpha.txt", "bravo.txt", "shifts.txt"],
            ),
            (
                "north.txt and south.txt are open.",
                "Compare north.txt against south.txt.",
                "Write the findings into a",
                "Use the format from north.txt. Keep both sources intact.",
                vec!["north.txt", "south.txt"],
            ),
            (
                "Can you audit the event? I have “Day one.txt”, two.txt, three.txt, and fourth.txt open in TextEdit.",
                "Compare them in order.",
                "Create a",
                "Use the template in “Day one.txt”.",
                vec!["day one.txt", "two.txt", "three.txt", "fourth.txt"],
            ),
        ] {
            let request = format!(
                "{lead} {task} {save} new plain text file named Gaps.txt in ~/Reports. {after}"
            );
            let job = parsed(&request).unwrap_or_else(|| panic!("{request}"));
            assert_eq!(job.name, "Gaps.txt");
            assert_eq!(job.folder, "reports");
            let Body::Derived {
                sources,
                question,
                compute: false,
            } = job.body
            else {
                panic!("{request}")
            };
            assert_eq!(
                sources.iter().map(Source::full_name).collect::<Vec<_>>(),
                names
            );
            assert!(question.contains(task));
            assert!(question.contains(after.trim_end_matches('.')));
            assert!(!question.contains("Gaps.txt") && !question.contains("Reports"));
        }
    }

    const REQUEST: &str = "Please check the shipment. Bins.txt and Counts.txt are open in TextEdit. Compare Counts.txt against Bins.txt. Save the results as a new text document called Balance.txt in Workshop.";

    #[test]
    fn an_open_declaration_grants_no_additional_file_or_command_authority() {
        assert!(parsed(REQUEST).is_some());
        for (from, to) in [
            (
                "Bins.txt and Counts.txt are",
                "Bins.txt, bins.txt and Counts.txt are",
            ),
            (
                "Bins.txt and Counts.txt are",
                "Bins.txt, Counts.txt, A.txt, B.txt and C.txt are",
            ),
            ("Bins.txt and Counts.txt are", "Counts.txt is"),
            (
                "Bins.txt and Counts.txt are",
                "Bins.txt plus Counts.txt are",
            ),
            (
                "Bins.txt and Counts.txt are",
                "Bins.txt and Counts.txt or Log.txt are",
            ),
            (
                "Bins.txt and Counts.txt are",
                "Bins.txt and *Counts.txt are",
            ),
            (
                "Bins.txt and Counts.txt are",
                "Bins.txt and .Counts.txt are",
            ),
            ("in TextEdit", "in another app"),
            ("check the shipment", "check unseen.csv"),
            ("check the shipment", "compare Bins.txt"),
            ("against Bins.txt", "against private.txt"),
            ("against Bins.txt", "against ../Bins.txt"),
            ("against Bins.txt", "against Bins.txt and “New Notes.txt”"),
            ("against Bins.txt", "against Bins.txt and extra.csv"),
            ("Compare", "Open Notes. Compare"),
            ("Compare", "Edit Bins.txt. Compare"),
            ("Compare", "Format Bins.txt. Compare"),
            ("Compare", "Apply corrections to Counts.txt and compare"),
            ("Compare", "Use another file and compare"),
            ("Save the results", "Save the results and close them"),
            ("Save the results", "Jo said to save the results"),
            ("Save the results", "Only when approved, save the results"),
            ("Save the results", "Don't save the results"),
            (
                "Save the results",
                "Replace the originals and save the results",
            ),
            ("Balance.txt", "COUNTS.txt"),
            ("in Workshop", "in ../Workshop"),
            (" in Workshop", ""),
        ] {
            let input = REQUEST.replacen(from, to, 1);
            assert!(parsed(&input).is_none(), "{input}");
        }
    }

    #[test]
    fn a_complete_destination_does_not_override_later_reversals_or_additional_inputs() {
        for extra in [
            "Actually don't do that.",
            "No, scratch that.",
            "On second thought, hold off.",
            "Forget it.",
            "Stop.",
            "Wait until the team approves.",
            "Cancel that save.",
            "Never mind.",
            "Ignore that request.",
            "Save another file in Work.",
            "Use the format in Previous.txt.",
            "Follow the layout in Counts.txt and Other.txt.",
            "Follow the layout in Counts.txt and then open it.",
            "Format Counts.txt.",
            "Leave them open and delete the draft.",
            "Use a template in Third.rtf.",
            "Use the format in *Counts.txt.",
            "Use the format in .Counts.txt.",
            "Write it into Bins.txt instead.",
            "Open the folder.",
        ] {
            let input = format!("{REQUEST} {extra}");
            assert!(parsed(&input).is_none(), "{input}");
        }
    }
}
