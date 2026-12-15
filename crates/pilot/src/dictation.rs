//! Voice edits for dictated text: "make that a colon", "scratch that", "new line"…

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditOp {
    ReplaceLastWord(String),
    DeleteLastWord,
    DeleteLastSentence,
    NewLine,
    NewParagraph,
    InsertPunct(char),
    ReplaceLastPunct(char),
    CapitalizeLastWord,
}

/// Characters that count as trailing punctuation on a word.
const PUNCT: [char; 6] = ['.', ',', ';', ':', '!', '?'];

fn punct_named(name: &str) -> Option<char> {
    match name {
        "colon" => Some(':'),
        "comma" => Some(','),
        "period" => Some('.'),
        "question mark" => Some('?'),
        _ => None,
    }
}

/// Recognizes a spoken edit. Case, extra spaces and trailing `.,!?;` are ignored.
///
/// `"change X to Y"` yields `ReplaceLastWord(Y)` only when X is a single word. Whether X is
/// really the last word of the buffer is not knowable here (the buffer is not an input), so the
/// caller that holds the buffer decides whether to apply it.
pub fn parse_edit(text: &str) -> Option<EditOp> {
    let cleaned = text
        .trim()
        .trim_end_matches(['.', ',', '!', '?', ';'])
        .trim();
    let words: Vec<&str> = cleaned.split_whitespace().collect();
    let norm = words.join(" ").to_lowercase();

    if let Some(name) = norm.strip_prefix("make that a ") {
        return punct_named(name).map(EditOp::ReplaceLastPunct);
    }
    if let Some(name) = norm.strip_prefix("add a ") {
        return punct_named(name).map(EditOp::InsertPunct);
    }
    match norm.as_str() {
        "delete that" | "scratch that" => return Some(EditOp::DeleteLastSentence),
        "delete the last word" => return Some(EditOp::DeleteLastWord),
        "new line" => return Some(EditOp::NewLine),
        "new paragraph" => return Some(EditOp::NewParagraph),
        "capitalize that" => return Some(EditOp::CapitalizeLastWord),
        _ => {}
    }
    // "change X to Y": X is one word, Y is the rest (original case kept).
    if words.len() >= 4
        && words[0].eq_ignore_ascii_case("change")
        && words[2].eq_ignore_ascii_case("to")
    {
        return Some(EditOp::ReplaceLastWord(words[3..].join(" ")));
    }
    None
}

/// Splits `s` into (head, last whitespace-delimited token, trailing whitespace).
/// `head` keeps the whitespace that precedes the token.
fn split_last_token(s: &str) -> (&str, &str, &str) {
    let body = s.trim_end();
    let tail_ws = &s[body.len()..];
    match body.rfind(char::is_whitespace) {
        Some(i) => {
            let ws_len = body[i..].chars().next().map_or(1, char::len_utf8);
            (&body[..i + ws_len], &body[i + ws_len..], tail_ws)
        }
        None => ("", body, tail_ws),
    }
}

/// Byte offset just after the last sentence boundary in `s`: a `.`, `!` or `?` followed by
/// whitespace or the end, or a newline. 0 when there is none.
fn last_boundary(s: &str) -> usize {
    let mut boundary = 0;
    let mut chars = s.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        let end = i + c.len_utf8();
        match c {
            '\n' => boundary = end,
            '.' | '!' | '?' if chars.peek().is_none_or(|(_, n)| n.is_whitespace()) => {
                boundary = end;
            }
            _ => {}
        }
    }
    boundary
}

pub fn apply(buffer: &str, op: &EditOp) -> String {
    match op {
        EditOp::NewLine => format!("{}\n", buffer.trim_end_matches([' ', '\t'])),
        EditOp::NewParagraph => format!("{}\n\n", buffer.trim_end_matches([' ', '\t'])),
        EditOp::InsertPunct(c) => format!("{}{c}", buffer.trim_end()),
        EditOp::ReplaceLastPunct(c) => {
            format!("{}{c}", buffer.trim_end().trim_end_matches(PUNCT))
        }
        EditOp::DeleteLastWord => {
            let (head, _, _) = split_last_token(buffer);
            head.trim_end().to_string()
        }
        EditOp::DeleteLastSentence => {
            // Drop the last sentence's own terminator, then cut after the one before it.
            let body = buffer.trim_end().trim_end_matches(['.', '!', '?']);
            body[..last_boundary(body)].to_string()
        }
        EditOp::CapitalizeLastWord => {
            let (head, token, tail) = split_last_token(buffer);
            let mut done = false;
            let capped: String = token
                .chars()
                .flat_map(|c| {
                    if !done && c.is_alphabetic() {
                        done = true;
                        c.to_uppercase().collect::<Vec<_>>()
                    } else {
                        vec![c]
                    }
                })
                .collect();
            format!("{head}{capped}{tail}")
        }
        EditOp::ReplaceLastWord(new) => {
            let (head, token, tail) = split_last_token(buffer);
            if token.is_empty() {
                return buffer.to_string();
            }
            let core_len = token.trim_end_matches(PUNCT).len();
            format!("{head}{new}{}{tail}", &token[core_len..])
        }
    }
}
