//! Set operations on two explicitly named, locally verified text documents.
//! Only the user's request determines the projection, operation and destination.
use super::{Body, Intent, Source, clean, command_shape, destination, source, text};
use std::collections::HashSet;

const UNCLEAR: &str =
    "Which entries should I compare? Please name two open .txt files and the field to use.";
const FIELD: &str =
    "I couldn't tell which columns to match. Please use a unique column heading in each file.";
const NONE: &str = "I found no matching entries. I left the file unsaved.";

#[derive(Clone, Copy, PartialEq)]
enum Operation {
    Intersection,
    Union,
}

pub(crate) struct Comparison {
    pub sources: [Source; 2],
    operation: Operation,
    field: String,
    full_name: bool,
}

// Replace names before looking for commands. A document called “shared.txt”
// provides neither evidence of the requested operation nor a column name.
fn inputs(prefix: &str) -> Option<([Source; 2], String)> {
    let mut docs = vec![];
    let mut command = vec![];
    let shape = command_shape(prefix);
    let mut start = 0;
    for token in shape.split_inclusive(' ') {
        let part = prefix[start..start + token.len()].trim_end_matches([' ', '.', ',', ';']);
        start += token.len();
        if part
            .trim_end_matches(['"', '”', '\'', '’'])
            .ends_with(".txt")
        {
            docs.push(source(part)?);
            command.push("document");
        } else if part.contains(['.', '/', '\\', '"', '“', '”']) {
            return None;
        } else {
            command.push(part);
        }
    }
    let pair: [Source; 2] = docs.try_into().ok()?;
    (pair[0] != pair[1]).then(|| (pair, text::words(&command.join(" "))))
}

// Allow presentation constraints after a complete destination. Never discard a
// trailing instruction, an alternate path or a request to change either source.
fn presentation(qualifiers: &str) -> bool {
    qualifiers.split(['.', ',', ';']).all(|part| {
        let words = text::words(part);
        let words = words.strip_prefix("and ").unwrap_or(&words);
        match words.split_whitespace().collect::<Vec<_>>().as_slice() {
            [] | ["one", "per", "line"] | ["one", "full", "name", "per", "line"] => true,
            ["one", _, "per", "line"] => true,
            ["no" | "without", rest @ ..] => rest.iter().all(|v| {
                matches!(
                    *v,
                    "repeats" | "duplicates" | "headings" | "headers" | "or" | "and" | "no"
                )
            }),
            [
                "keep" | "leave",
                rest @ ..,
                "intact" | "unchanged" | "untouched" | "alone",
            ] => {
                !rest.is_empty()
                    && rest.len() <= 4
                    && rest.iter().all(|w| w.chars().all(char::is_alphabetic))
            }
            _ => false,
        }
    })
}

fn key(name: &str) -> &str {
    match name {
        "people" | "person" | "everyone" | "who" | "names" | "full name" => "name",
        "items" | "values" | "entries" | "lines" | "entry" | "line" | "item" => "value",
        _ => name
            .strip_suffix('s')
            .filter(|s| s.len() > 1)
            .unwrap_or(name),
    }
}

/// Consume the entire comparison clause. A trailing predicate, exception,
/// sort, or second output cannot silently become an unfiltered export.
fn instruction(command: &str) -> Option<(Operation, String)> {
    let command = [" in a", " into a", " to a"]
        .into_iter()
        .find_map(|s| command.strip_suffix(s))?;
    let (before, after) = ["document with document", "document and document"]
        .into_iter()
        .find_map(|s| command.split_once(s))?;
    let (merge, directive) = match before.trim() {
        "compare" | "cross-check" | "from" | "using" => (false, after.trim()),
        "merge" | "combine" => (true, after.trim()),
        _ if after.is_empty() => (false, before.trim()),
        _ => return None,
    };
    let directive = super::without(directive, &["and then ", "and ", "then "]).unwrap_or(directive);
    let phrase = super::without(directive, &["put ", "save ", "write ", "list "])?;
    let phrase = super::without(phrase, &["the ", "all ", "only "]).unwrap_or(phrase);
    let phrase = [
        " from",
        " between",
        " across",
        " to",
        " by",
        " files",
        " lists",
        " documents",
    ]
    .into_iter()
    .find_map(|p| phrase.strip_suffix(p))
    .unwrap_or(phrase);
    let phrase = phrase
        .replace("full names", "names")
        .replace("full name", "name");
    let parts = phrase.split_whitespace().collect::<Vec<_>>();
    let field = match parts.as_slice() {
        ["unique" | "distinct" | "deduplicated", field] if merge => *field,
        _ if merge => return None,
        ["shared" | "common" | "matching" | "overlapping", field] => *field,
        ["intersection" | "overlap"] | ["intersection" | "overlap", "of"] => "value",
        [field, "in", "common" | "both"] | [field, "on", "both"] => *field,
        [
            field,
            "found" | "present" | "appearing" | "listed",
            "in" | "on",
            "both",
        ] => *field,
        // An affirmative relative clause refers to membership of both lists.
        ["everyone" | "people" | "anyone", "who", verb, "both", noun]
            if verb.chars().all(char::is_alphabetic)
                && !matches!(
                    *verb,
                    "missed" | "skipped" | "left" | "declined" | "avoided"
                )
                && noun.ends_with('s') =>
        {
            "name"
        }
        _ => return None,
    };
    Some((
        if merge {
            Operation::Union
        } else {
            Operation::Intersection
        },
        key(field).to_owned(),
    ))
}

pub(super) fn parse(prefix: &str, tail: &str) -> Option<Result<Intent, &'static str>> {
    let lower = prefix.to_ascii_lowercase();
    // This local operation has exactly two operands. A longer list of
    // filenames alone is not evidence of a pairwise comparison.
    if lower.matches(".txt").count() != 2 {
        return None;
    }
    let Some((sources, command)) = inputs(&lower) else {
        return Some(Err(UNCLEAR));
    };
    let tail = clean(tail);
    let shape = command_shape(tail);
    let cut = [". ", "; ", ", "]
        .iter()
        .filter_map(|sep| shape.find(sep))
        .min()
        .unwrap_or(tail.len());
    let (target, constraints) = tail.split_at(cut);
    if !presentation(constraints) {
        return Some(Err(super::REPEAT));
    }
    let Some((operation, field)) = instruction(&command) else {
        return Some(Err(UNCLEAR));
    };
    let constraints = text::words(constraints);
    if constraints
        .split_whitespace()
        .collect::<Vec<_>>()
        .windows(2)
        .any(|pair| pair[1] == "per" && pair[0] != "one" && key(pair[0]) != field)
    {
        return Some(Err(UNCLEAR));
    }
    let full_name = command.contains("full name") || constraints.contains("full name");
    let comparison = Comparison {
        sources,
        operation,
        field,
        full_name,
    };
    Some(destination(target, Body::Set(comparison)).ok_or(super::REPEAT))
}

fn canonical(value: &str) -> String {
    value
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

type Column<'a> = Vec<&'a str>;

impl Comparison {
    pub(crate) fn description(&self) -> &'static str {
        match self.operation {
            Operation::Intersection => "matching entries",
            Operation::Union => "distinct entries",
        }
    }

    fn columns<'a>(&self, input: &'a str) -> Result<Vec<Column<'a>>, &'static str> {
        let lines = input
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>();
        let delimiter = ["\t", "|", " - ", " – ", " — ", ": ", ","]
            .into_iter()
            .find(|sep| lines.iter().any(|s| s.contains(sep)));
        let mut rows = lines
            .iter()
            .map(|s| match delimiter {
                Some(sep) => s.split(sep).map(str::trim).collect::<Vec<_>>(),
                None => vec![super::without(s, &["- ", "• ", "* "]).unwrap_or(s)],
            })
            .collect::<Vec<_>>();
        if delimiter.is_some() && rows.len() >= 3 && rows[0].len() == 1 {
            rows.remove(0); // A standalone title above a consistently delimited table.
        }
        let first = rows.first().ok_or(FIELD)?;
        let width = first.len();
        if width > 12
            || rows.iter().any(|row| {
                row.len() != width || row.iter().any(|v| v.is_empty() || v.contains('"'))
            })
        {
            return Err(FIELD);
        }
        let headings = first
            .iter()
            .enumerate()
            .filter_map(|(i, v)| (key(&canonical(v)) == self.field).then_some(i))
            .collect::<Vec<_>>();
        let indices: Vec<_> = match headings.as_slice() {
            [i] => vec![*i],
            [] if width == 1 || self.field == "name" => (0..width).collect(),
            _ => return Err(FIELD),
        };
        let mut columns = vec![];
        for i in indices {
            let values = rows
                .iter()
                .skip(usize::from(!headings.is_empty()))
                .map(|row| row[i])
                .collect::<Vec<_>>();
            let infer_name = self.field == "name" && width > 1 && headings.is_empty();
            if !values.is_empty()
                && (!(self.full_name || infer_name)
                    || values.iter().all(|s| s.split_whitespace().count() >= 2))
            {
                columns.push(values);
            }
        }
        if columns.is_empty() {
            return Err(FIELD);
        }
        Ok(columns)
    }

    pub(crate) fn derive(&self, left: &str, right: &str) -> Result<String, &'static str> {
        let left = self.columns(left)?;
        let right = self.columns(right)?;
        let mut answer = None;
        // Match the entire normalized field. Never pick a column by the number
        // of hits or equate people who happen to share a first or last name.
        for b in &right {
            let keys = b.iter().map(|v| canonical(v)).collect::<HashSet<_>>();
            for a in &left {
                let mut seen = HashSet::new();
                let extra = if self.operation == Operation::Union {
                    b.as_slice()
                } else {
                    &[]
                };
                let values = a
                    .iter()
                    .chain(extra)
                    .copied()
                    .filter(|v| {
                        let k = canonical(v);
                        seen.insert(k.clone())
                            && (self.operation == Operation::Union || keys.contains(&k))
                    })
                    .collect::<Vec<_>>();
                if !values.is_empty() && answer.replace(values.join("\n")).is_some() {
                    return Err(FIELD);
                }
            }
        }
        answer.ok_or(NONE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn comparison(sentence: &str) -> Option<Comparison> {
        let request = format!("{sentence} in a new file called Both.txt in Work");
        match super::super::parse(&request)? {
            Ok(Intent::Save(req)) if req.name == "Both.txt" && req.folder == "work" => {
                if let Body::Set(job) = req.body {
                    Some(job)
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    #[test]
    fn set_membership_and_deduplication_preserve_first_spelling_and_order() {
        let job = comparison("Write the intersection of “North region.txt” and South.txt").unwrap();
        assert_eq!(job.sources[0].name, "north region");
        assert_eq!(
            job.derive("• Caffè\n• Tea\n• caffè", "tea\nCaffè\nMilk")
                .unwrap(),
            "Caffè\nTea"
        );
        let merged =
            comparison("Combine alpha.txt and beta.txt and save the unique entries").unwrap();
        assert_eq!(
            merged.derive("Blue\nGreen", "green\nBlack\nBlack").unwrap(),
            "Blue\nGreen\nBlack"
        );
        let codes = comparison("Put the shared SKUs from left.txt and right.txt").unwrap();
        assert_eq!(
            codes
                .derive(
                    "Zone: SKU\nNorth: Q-1\nWest: A-01",
                    "SKU|Shelf\nQ-10|North\nA-01|West"
                )
                .unwrap(),
            "A-01"
        );
        let names = comparison("Write the names found in both left.txt and right.txt").unwrap();
        assert_eq!(
            names
                .derive(
                    "Name | Topic\nRae Doe | Lev\nJean Yu | Day\nZoë O'Brien | Workshop",
                    "Name\nZOË O'BRIEN\nJean Yu\nRae Lee"
                )
                .unwrap(),
            "Jean Yu\nZoë O'Brien"
        );
    }

    #[test]
    fn unsupported_conditions_missing_anchors_and_unsafe_remainders_are_never_dropped() {
        for sentence in [
            "Put the shared names over 18 from alpha.txt and beta.txt",
            "Save the common names from a.txt and b.txt that signed up yesterday",
            "Put the IDs from both a.txt and b.txt starting with Q",
            "Write the shared names from a.txt and b.txt after excluding Sam",
            "Put everyone who missed both events from a.txt and b.txt",
            "Save the shared names from ../a.txt and b.txt",
            "Put the shared names from a.txt and a.txt",
            "Save the overlap between a.txt and b.txt and c.txt",
            "Write the shared entries from a.txt and b.txt and users.csv",
            "Compare a.txt with b.txt and put the common names and their totals",
            "Write everything from both a.txt and b.txt",
            "Save the common names from a.txt or b.txt",
            "Write the unique entries shared by a.txt and b.txt with at least three matches",
        ] {
            assert!(comparison(sentence).is_none(), "{sentence}");
        }
        for suffix in [
            ". Send a copy",
            ". Keep the names sorted",
            ". Also create copy.txt",
            ", skip Kim",
        ] {
            let request = format!(
                "Put the common names from a.txt and b.txt in a new file named c.txt in Work{suffix}"
            );
            assert!(
                matches!(super::super::parse(&request), Some(Err(_))),
                "{suffix}"
            );
        }
    }

    #[test]
    fn avoid_partial_joins_missing_columns_or_malformed_rows() {
        let names = comparison("Put the shared names from aa.txt and bb.txt").unwrap();
        for (left, right) in [
            ("Ren Lee", "Ren Yu\nAnh Lee"),
            ("Name|Name\nLio Moss|Ren Sao", "Lio Moss"),
            ("Name|Code\nRen Lee|A\nNo code", "Ren Lee"),
            ("Name|Code\nRen Lee|A", "Region|Role\nRen Lee|Other"),
            ("Ren Lee|Li Moss\nPoe Ray|Ren Lee", "Ren Lee"),
        ] {
            assert!(names.derive(left, right).is_err(), "{left:?} and {right:?}");
        }
    }
}
