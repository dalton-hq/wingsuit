//! Quoted text in a request: kept whole wherever its words are read.

use std::ops::Range;

pub const COMMAND_VERBS: &[&str] = &[
    "open", "close", "click", "press", "send", "save", "delete", "update", "go", "find", "search",
    "scroll", "type", "write", "reply", "select", "choose", "switch", "show", "hide", "copy",
    "paste", "undo", "redo", "new", "create", "add", "remove", "move", "rename", "play", "pause",
    "stop", "quit", "export", "print", "fill", "set", "change", "turn", "archive", "forward",
];

/// Quoted text is an operand. Protect even an unfinished quotation in a partial
/// transcript. A contraction or a possessive apostrophe does not start a quote.
struct Quotation {
    range: Range<usize>,
}

fn quotations(text: &str) -> Vec<Quotation> {
    let mut quotes = Vec::new();
    let mut chars = text.char_indices().peekable();
    while let Some((start, delimiter)) = chars.next() {
        let close = match delimiter {
            '"' | '\'' => delimiter,
            '“' => '”',
            '‘' => '’',
            '«' => '»',
            _ => continue,
        };
        if text[..start].ends_with(|c: char| c.is_alphanumeric() || c == '\\') {
            continue;
        }
        let mut closed = None;
        while let Some((end, c)) = chars.next() {
            if c == '\\' {
                chars.next();
            } else if c == close
                && !(matches!(c, '\'' | '’')
                    && chars.peek().is_some_and(|(_, n)| n.is_alphanumeric()))
            {
                closed = Some(end + close.len_utf8());
                break;
            }
        }
        quotes.push(Quotation {
            range: start..closed.unwrap_or(text.len()),
        });
    }
    quotes
}

/// A value immediately after the verb in “open Notes then write ‘…’”.
/// “Write a story about ‘…’” still asks for composition.
pub(crate) fn quoted_after(text: &str, verb: &str) -> bool {
    quotations(text).first().is_some_and(|q| {
        text[..q.range.start]
            .split_whitespace()
            .next_back()
            .is_some_and(|w| w.eq_ignore_ascii_case(verb))
    })
}

/// Keep the shape of a command while testing its grammar. A button named
/// “Review and Send” is one operand, even if the name contains more verbs.
/// Collapse a quoted phrase into one word of the same byte length so the
/// caller can slice the original text at the boundaries it finds.
pub(crate) fn command_shape(text: &str) -> std::borrow::Cow<'_, str> {
    let quotes = quotations(text);
    if quotes.is_empty() {
        return text.into();
    }
    let mut result = String::with_capacity(text.len());
    let mut start = 0;
    for q in quotes {
        result.push_str(&text[start..q.range.start]);
        result.extend(std::iter::repeat_n('x', q.range.len()));
        start = q.range.end;
    }
    result.push_str(&text[start..]);
    result.into()
}
