//! In-place transformations of small, regular text tables. Keep a whole
//! source cell on each output line. The user supplies every operation.
use super::{Change, Request, handoff_title, sources};
use std::collections::HashSet;

#[derive(Debug, PartialEq)]
pub(super) struct Transform {
    pub(super) title: String,
    column: Option<String>,
    label: String,
    output: Output,
    order: Order,
    unique: bool,
}

#[derive(Debug, PartialEq)]
enum Output {
    Names,
    Values,
    Column(String),
}

#[derive(Debug, PartialEq)]
enum Order {
    Original,
    Alphabetic,
    First,
    Last,
    Column(String),
}

fn identifier(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_'))
        && !matches!(
            s,
            "and"
                | "or"
                | "if"
                | "then"
                | "except"
                | "unless"
                | "only"
                | "not"
                | "save"
                | "send"
                | "delete"
                | "share"
                | "email"
                | "write"
                | "upload"
                | "publish"
        )
}

fn source<'a>(words: &'a [&'a str]) -> Option<(String, &'a [&'a str])> {
    let rest = match words {
        ["clean" | "tidy", "up", tail @ ..]
        | [
            "in" | "clean" | "tidy" | "organize" | "organise" | "filter" | "format",
            tail @ ..,
        ] => tail,
        _ => return None,
    };
    let rest = match rest {
        ["the" | "that" | "my" | "our", tail @ ..] => tail,
        _ => rest,
    };
    let file = |s: &str| s.trim_end_matches(['"', '\'', '”', '’']).ends_with(".txt");
    let end = rest
        .iter()
        .position(|s| matches!(*s, "doc" | "document" | "file" | "list") || file(s))?;
    let explicit = file(rest[end]);
    let title = rest[..end + usize::from(explicit)].join(" ");
    let mut stem = title.as_str();
    for (open, close) in [('"', '"'), ('\'', '\''), ('“', '”'), ('‘', '’')] {
        if let Some(quoted) = stem.strip_prefix(open) {
            stem = quoted.strip_suffix(close)?;
            break;
        }
    }
    if explicit {
        stem = stem.strip_suffix(".txt")?;
    }
    if !(1..=6).contains(&stem.split_whitespace().count())
        || !stem.split_whitespace().all(identifier)
    {
        return None;
    }
    let title = handoff_title(stem);
    if title.is_empty() || sources::confidential(&title) {
        return None;
    }
    let mut ops = &rest[end + 1..];
    // A short audience noun phrase may precede the first instruction.
    // It never identifies a destination or authorizes communication.
    if let ["for", who @ ..] = ops {
        let at = who
            .iter()
            .position(|w| matches!(*w, "keep" | "include" | "select"))?;
        if !(1..=4).contains(&at)
            || !who[..at].iter().all(|s| {
                identifier(s)
                    && !matches!(
                        *s,
                        "doc"
                            | "file"
                            | "document"
                            | "column"
                            | "rows"
                            | "to"
                            | "from"
                            | "with"
                            | "before"
                            | "after"
                    )
            })
        {
            return None;
        }
        ops = &who[at..];
    }
    Some((title, ops))
}

/// A selector is an exact cell equality, never a substring or a guessed
/// status. Explicit field names are bound to the table header at read time.
fn selection<'a>(words: &'a [&'a str]) -> Option<(Option<String>, String, &'a [&'a str])> {
    let words = match words {
        ["keep" | "include" | "select", tail @ ..] => tail,
        _ => return None,
    };
    let (only, words) = match words {
        ["only", tail @ ..] => (true, tail),
        _ => (false, words),
    };
    let (key, label, rest) = match words {
        [
            "rows" | "records" | "entries",
            "where" | "with",
            key,
            "is" | "equals",
            label,
            rest @ ..,
        ] if identifier(key) => (Some(key.to_string()), label, rest),
        [label, noun, rest @ ..] if identifier(noun) && noun.ends_with('s') => (None, label, rest),
        [label, rest @ ..] => (None, label, rest),
        _ => return None,
    };
    let tail = match rest {
        ["only", tail @ ..] => tail,
        _ if only || key.is_some() => rest,
        _ => return None,
    };
    identifier(label).then(|| (key, label.to_string(), tail))
}

pub(super) fn parse(words: &[&str]) -> Option<Request> {
    let (title, rest) = source(words)?;
    let (column, label, mut rest) = selection(rest)?;
    let mut order = None;
    let mut output = None;
    let mut unique = false;
    let mut save = false;
    while !rest.is_empty() {
        rest = match rest {
            ["and" | "then", tail @ ..] if !tail.is_empty() => tail,
            ["once", "each", tail @ ..]
            | ["remove", "duplicates", tail @ ..]
            | ["deduplicate" | "dedupe", tail @ ..]
                if !unique =>
            {
                unique = true;
                tail
            }
            ["sort" | "sorted" | "order" | "ordered", tail @ ..] if order.is_none() => {
                let (by, tail) = match tail {
                    ["alphabetically", rest @ ..] => (Order::Alphabetic, rest),
                    ["by", "first" | "given", "name", rest @ ..] => (Order::First, rest),
                    ["by", "last" | "family", "name", rest @ ..] | ["by", "surname", rest @ ..] => {
                        (Order::Last, rest)
                    }
                    ["by", key, rest @ ..] if identifier(key) => {
                        (Order::Column(key.to_string()), rest)
                    }
                    _ => return None,
                };
                order = Some(by);
                tail
            }
            ["save", tail @ ..] if !save => {
                save = true;
                match tail {
                    [
                        "over",
                        "that" | "this" | "the",
                        "document" | "file" | "doc",
                        rest @ ..,
                    ]
                    | ["it", "in", "place", rest @ ..]
                    | ["in", "place", rest @ ..]
                    | ["it" | "that", rest @ ..] => rest,
                    _ => tail,
                }
            }
            ["output" | "keep" | "show" | "with" | "return", tail @ ..] if output.is_none() => {
                let fields = match tail {
                    ["only" | "just", tail @ ..] => tail,
                    _ => tail,
                };
                let fields = fields.strip_prefix(&["the"]).unwrap_or(fields);
                let (field, tail) = match fields {
                    ["full", "names", rest @ ..] | ["names", rest @ ..] => (Output::Names, rest),
                    ["values" | "items", rest @ ..] => (Output::Values, rest),
                    [key, "column" | "field", rest @ ..] if identifier(key) => {
                        (Output::Column(key.to_string()), rest)
                    }
                    _ => return None,
                };
                output = Some(field);
                let tail = tail.strip_prefix(&["only"]).unwrap_or(tail);
                tail.strip_prefix(&["one", "per", "line"])?
            }
            _ => return None,
        };
    }
    let name = wingsuit_eyes::text::words(&title);
    if !save || name.is_empty() {
        return None;
    }
    Some(Request {
        name,
        change: Change::Filter(Transform {
            title,
            column,
            label,
            output: output?,
            order: order.unwrap_or(Order::Original),
            unique,
        }),
    })
}

fn table<'a>(before: &'a str, selector: &str) -> Option<Vec<Vec<&'a str>>> {
    const SEPS: [&str; 7] = ["\t", "|", " - ", " – ", " — ", ":", ","];
    let mut lines = before
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .peekable();
    let first = *lines.peek()?;
    // An optional heading before the records is not a free pass to skip
    // a broken row, particularly one containing the requested label.
    if !SEPS.iter().any(|sep| first.contains(sep)) {
        if first
            .split_whitespace()
            .any(|s| s.to_lowercase() == selector)
            || !first.chars().all(|c| c.is_alphabetic() || c == ' ')
        {
            return None;
        }
        lines.next();
    }
    let start = *lines.peek()?;
    let sep = SEPS.into_iter().find(|sep| start.contains(sep))?;
    let width = start.split(sep).count();
    if !(2..=12).contains(&width) {
        return None;
    }
    lines
        .map(|line| {
            let row = line.split(sep).map(str::trim).collect::<Vec<_>>();
            (row.len() == width
                && row
                    .iter()
                    .all(|cell| !cell.is_empty() && !cell.contains(char::is_control)))
            .then_some(row)
        })
        .collect()
}

fn field(header: &[&str], name: &str) -> Option<usize> {
    let mut cols = header
        .iter()
        .enumerate()
        .filter(|(_, col)| col.to_lowercase() == name);
    let (i, _) = cols.next()?;
    cols.next().is_none().then_some(i)
}

fn full_name(value: &str) -> bool {
    let mut words = value.split_whitespace();
    words.clone().count() >= 2
        && words.all(|part| {
            !matches!(part.to_ascii_lowercase().as_str(), "and" | "or")
                && part.starts_with(char::is_alphabetic)
                && part.ends_with(char::is_alphabetic)
                && part
                    .chars()
                    .all(|c| c.is_alphabetic() || matches!(c, '-' | '\'' | '’'))
        })
}

impl Transform {
    /// Resolve columns once. Every row must parse before any output may be
    /// committed. Sorting and deduplication work on complete original cells.
    pub(super) fn apply(&self, before: &str) -> Option<String> {
        if sources::confidential(before) {
            return None;
        }
        let rows = table(before, &self.label)?;
        let header = rows.first()?;
        let (filter, data) = if let Some(key) = &self.column {
            (field(header, key)?, &rows[1..])
        } else {
            if header.len() != 2 {
                return None;
            }
            let mut possible =
                (0..2).filter(|&i| rows.iter().any(|row| row[i].to_lowercase() == self.label));
            let i = possible.next()?;
            if possible.next().is_some() {
                return None;
            }
            (i, &rows[..])
        };
        let project = match &self.output {
            Output::Column(key) if self.column.is_some() => field(header, key)?,
            Output::Names | Output::Values if header.len() == 2 => 1 - filter,
            _ => return None,
        };
        if project == filter {
            return None;
        }
        let by = match &self.order {
            Order::Column(key) if self.column.is_some() => Some(field(header, key)?),
            Order::Column(_) => return None,
            _ => None,
        };
        let names = matches!(self.output, Output::Names)
            || matches!(self.order, Order::First | Order::Last);
        let excluded: HashSet<_> = data
            .iter()
            .filter(|row| names && row[filter].to_lowercase() != self.label)
            .map(|row| row[project].to_lowercase())
            .collect();
        let mut selected = Vec::new();
        for row in data {
            let value = row[project];
            if row[filter].to_lowercase() != self.label {
                continue;
            }
            // Opposing labels for the same person need a decision. A filter
            // must not silently choose a side or drop part of a name.
            if names && (!full_name(value) || excluded.contains(&value.to_lowercase())) {
                return None;
            }
            let sort = match self.order {
                Order::Original => "",
                Order::First => value.split_whitespace().next()?,
                Order::Last => value.split_whitespace().next_back()?,
                Order::Alphabetic => value,
                Order::Column(_) => row[by?],
            };
            selected.push((sort, value));
        }
        if selected.is_empty() {
            return None;
        }
        if by.is_some()
            && selected
                .iter()
                .any(|(key, _)| key.contains(char::is_numeric))
        {
            // A mixed currency, an identifier or an incomplete number does not
            // establish a safe numeric order. Never use floating-point prices.
            let unit = sources::decimal(selected.first()?.0)?.0;
            if !selected
                .iter()
                .all(|(key, _)| sources::decimal(key).is_some_and(|(u, _)| u == unit))
            {
                return None;
            }
            selected.sort_by_cached_key(|(key, _)| sources::decimal(key).map(|(_, n)| n));
        } else if self.order != Order::Original {
            selected.sort_by_cached_key(|(key, _)| key.to_lowercase());
        }
        if self.unique {
            // The projection is the identity. The sort column may be different.
            let mut seen = HashSet::new();
            selected.retain(|(_, value)| seen.insert(*value));
        }
        let ending = if before.contains("\r\n") {
            "\r\n"
        } else {
            "\n"
        };
        let mut result = selected
            .into_iter()
            .map(|(_, v)| v)
            .collect::<Vec<_>>()
            .join(ending);
        if before.ends_with('\n') {
            result.push_str(ending);
        }
        (result != before).then_some(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_quoted_title_binds_as_a_whole_without_accepting_partial_path_or_title() {
        for destination in ["\"open tasks.txt\"", "“open tasks” doc", "'open tasks.txt'"] {
            let text = format!(
                "filter {destination} keep open items only output values one per line and save"
            );
            let task = parse(&text.split_whitespace().collect::<Vec<_>>()).expect(&text);
            assert_eq!(task.name, ["open", "tasks"]);
        }
        for destination in [
            "'tasks.txt",
            "“open tasks.txt\"",
            "\"../tasks.txt\"",
            "\"secret.txt\"",
        ] {
            let text = format!(
                "filter {destination} keep open items only output values one per line and save"
            );
            assert!(
                parse(&text.split_whitespace().collect::<Vec<_>>()).is_none(),
                "{text}"
            );
        }
    }

    #[test]
    fn sort_numeric_fields_by_value_and_reject_ambiguous_units() {
        let request = "filter lots.txt keep rows where availability is ready sort by price output the item column one per line and save";
        let parsed = parse(&request.split_whitespace().collect::<Vec<_>>()).unwrap();
        let Change::Filter(view) = parsed.change else {
            panic!()
        };
        for (high, low) in [("12.50", "2.50"), ("$16", "$2"), ("USD 16", "USD 3")] {
            let src = format!("Item|Price|Availability\nA|{high}|Ready\nB|{low}|Ready");
            assert_eq!(view.apply(&src).as_deref(), Some("B\nA"), "{src}");
        }
        for invalid in ["€16", "Pending", "-21"] {
            let src = format!("Item|Price|Availability\nA|{invalid}|Ready\nB|$2|Ready");
            assert!(view.apply(&src).is_none(), "{src}");
        }
    }

    #[test]
    fn a_complete_filter_is_required_before_routing_a_named_overwrite() {
        for text in [
            "clean up the stock doc",
            "clean up the stock doc keep only shipped items output the values one per line",
            "clean up the stock doc keep only shipped items save as new.txt with the values one per line",
            "clean up my stock doc and the inventory doc keep only shipped items with values one per line and save",
            "clean up the stock doc keep only shipped items except glass output the values one per line and save",
            "send the stock doc keep shipped only with values one per line and save",
            "in that doc keep shipped only with values one per line and save",
            "filter the a doc keep only shipped items with values one per line and save",
            "clean up /tmp/stock.txt keep shipped only with values one per line and save",
            "filter stock.txt keep shipped only with values one per line and save then share",
            "summarize stock.txt and save it",
            "filter stock.txt keep only shipped items output the values one per line and save if complete",
            "format stock.txt keep only shipped items output the values one per line and save over another file",
            "filter stock.txt keep only shipped items output the values one per line and save it twice",
        ] {
            assert!(
                parse(&text.split_whitespace().collect::<Vec<_>>()).is_none(),
                "{text}"
            );
        }
    }
}
