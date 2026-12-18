//! Splits one utterance into command, dictation and edit spans.

use crate::dictation::{EditOp, parse_edit};
use std::ops::Range;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpanLabel {
    Command,
    Dictation,
    Edit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    pub label: SpanLabel,
    pub text: String,
}

pub const COMMAND_VERBS: &[&str] = &[
    "open", "close", "click", "press", "send", "save", "delete", "update", "go", "find", "search",
    "scroll", "type", "write", "reply", "select", "choose", "switch", "show", "hide", "copy",
    "paste", "undo", "redo", "new", "create", "add", "remove", "move", "rename", "play", "pause",
    "stop", "quit", "export", "print", "fill", "set", "change", "turn", "archive", "forward",
];

/// Words that introduce text to type, as in "write to Dana *that* I'm late".
pub const QUOTE_MARKERS: &[&str] = &[
    "that",
    "saying",
    "to say",
    "the message",
    "the text",
    "with the text",
];

/// Determiners and demonstratives. Straight after a command verb they begin the verb's object
/// ("delete *that* file"), so a marker that starts with one is not a quote introducer there.
const DETERMINERS: [&str; 9] = [
    "that", "this", "these", "those", "the", "it", "my", "a", "an",
];

/// Verbs that introduce text to type: a marker straight after them still splits
/// ("write *that* I'm late").
const DICTATION_VERBS: [&str; 4] = ["type", "write", "say", "reply"];

/// Clause separators that always split.
const CONNECTORS: [&str; 5] = [", and then ", " and then ", ", then ", " then ", "; "];
/// Separators that split only when a command verb follows.
const SOFT_SEPARATORS: [&str; 2] = [" and ", ", "];

fn starts_with_ci(s: &str, prefix: &str) -> bool {
    s.as_bytes()
        .get(..prefix.len())
        .is_some_and(|b| b.eq_ignore_ascii_case(prefix.as_bytes()))
}

fn first_word(s: &str) -> String {
    s.split_whitespace()
        .next()
        .unwrap_or("")
        .trim_matches(|c: char| !c.is_alphanumeric())
        .to_lowercase()
}

fn is_command_verb(word: &str) -> bool {
    COMMAND_VERBS.contains(&word)
}

/// Objects of a volume order's verb: "knock *it* down", "lower *the volume*".
const ORDER_OBJECTS: [&str; 3] = ["it", "that", "this"];
/// What the volume belongs to, after "the": "bump *the volume* up".
const SOUND_NOUNS: [&str; 3] = ["volume", "music", "sound"];
/// What "make X …" may end with.
const VOLUME_COMPARATIVES: [&str; 3] = ["quieter", "louder", "softer"];
/// Words after "flip" or "toggle" that make it no order: "flip side", "flip a coin".
const NOT_SWITCHES: [&str; 5] = ["side", "a", "of", "flop", "flops"];

/// Orders that start with no [`COMMAND_VERBS`] verb, taken only in these shapes so the same
/// words stay dictation elsewhere ("knock on wood", "bump into Dana", "make me a sandwich"):
/// "knock|bump|crank|nudge it|the volume up|down", "crank it", "lower it|the volume",
/// "make X [a bit] quieter|louder|softer", "flip|toggle X" and "flag this message".
fn is_control_order(s: &str) -> bool {
    let said = crate::text::unfilled(s);
    let w: Vec<String> = crate::text::words(&said)
        .split(' ')
        .map(str::to_string)
        .collect();
    let at = |i: usize| w.get(i).map_or("", String::as_str);
    // The object after the verb, and the index just past it.
    let object = if ORDER_OBJECTS.contains(&at(1)) {
        Some(2)
    } else if at(1) == "the" && SOUND_NOUNS.contains(&at(2)) {
        Some(3)
    } else {
        None
    };
    match at(0) {
        verb @ ("knock" | "bump" | "crank" | "nudge") => object.is_some_and(|past| {
            matches!(at(past), "up" | "down") || (verb == "crank" && past == w.len())
        }),
        "lower" => object.is_some(),
        // "make spotify quieter", "make it a bit louder": the comparative is the last word,
        // within a few of "make" ("make sure you speak louder" is not one).
        "make" => {
            (3..=6).contains(&w.len())
                && at(1) != "sure"
                && at(1) != "me"
                && VOLUME_COMPARATIVES.contains(&at(w.len() - 1))
        }
        "flip" | "toggle" => !at(1).is_empty() && !NOT_SWITCHES.contains(&at(1)),
        // A noun in "flag day" or "flag of…", an action when pointing at an object.
        "flag" => {
            ORDER_OBJECTS.contains(&at(1))
                || (matches!(at(1), "the" | "these" | "those") && !at(2).is_empty())
        }
        _ => false,
    }
}

fn starts_with_verb(s: &str) -> bool {
    !s.trim_start().starts_with(['"', '\'', '“', '‘', '«'])
        && (is_command_verb(&first_word(s)) || is_control_order(s))
}

/// The most words a reason before a command may have to join it (pinned).
const CONTEXT_WORDS: usize = 8;

/// Speech recognition sometimes puts a period between a volume complaint and its order.
/// A period alone never turns the next sentence into a command.
fn volume_sentences(reason: &str, order: &str) -> bool {
    let order = crate::text::words(order);
    let order = order.strip_suffix(" a notch").unwrap_or(&order);
    match reason.split_whitespace().last() {
        Some("loud") => matches!(order, "knock it down" | "turn it down" | "lower it"),
        Some("quiet") => matches!(order, "bump it up" | "turn it up" | "crank it"),
        _ => false,
    }
}

/// Where the command starts in "REASON, COMMAND": the reason names a running app
/// (`names_app`), holds no command verb, is short, and the words after its comma (or period
/// for volume) are a command. "spotify's kinda loud, knock it down a notch" is one command.
/// The app it names and the words said about it both reach the step.
fn context_end(clause: &str, names_app: &dyn Fn(&str) -> bool) -> Option<usize> {
    let quotes = quotations(clause);
    clause.match_indices([',', '.']).find_map(|(i, sep)| {
        if quotes.iter().any(|q| q.range.contains(&i)) {
            return None;
        }
        let (reason, at) = (&clause[..i], i + sep.len());
        let command = crate::text::unfilled(clause[at..].strip_prefix(' ')?);
        let said = crate::text::words(reason);
        let plain = (sep == "," || volume_sentences(&said, &command))
            && said.split(' ').count() <= CONTEXT_WORDS
            && !said.split(' ').any(is_command_verb)
            && !starts_with_verb(reason)
            && !wingsuit_proto::secret::names_secret(reason);
        // A change said for a named app ("in TextEdit, change milk to oat milk") is a command in
        // that app, not an edit of the last dictation: the app's name is never typed.
        (plain
            && (starts_with_verb(&command) || parse_edit(&command).is_some())
            && names_app(reason))
        .then_some(at + 1)
    })
}

/// Resolve "put it back up" only after a one-notch command in a named, running app.
/// The second command names the menu item so the ordinary planner keeps it in that app.
fn volume_reversal<'a>(
    clause: &'a str,
    names_app: &dyn Fn(&str) -> bool,
) -> Option<(&'a str, &'static str)> {
    if !starts_with_ci(clause, "turn ") {
        return None;
    }
    let ws = words(clause);
    let [_, app, way, a, notch, rest @ ..] = ws.as_slice() else {
        return None;
    };
    if a.norm != "a" || notch.norm != "notch" || rest.len() < 4 {
        return None;
    }
    let tail = crate::text::words(&clause[rest[0].start..]);
    let correction = ["nah wait ", "no wait ", "wait ", "actually ", "nah ", "no "]
        .iter()
        .find_map(|prefix| tail.strip_prefix(prefix))
        .unwrap_or(&tail);
    let title = match (way.norm.as_str(), correction) {
        ("down", "put it back up") => "Volume Up",
        ("up", "put it back down") => "Volume Down",
        _ => return None,
    };
    names_app(&app.norm).then(|| {
        let first = clause[..notch.end].trim_end_matches(|c: char| !c.is_alphanumeric());
        (first, title)
    })
}

/// Quoted text is an operand. Protect even an unfinished quotation in a partial
/// transcript. A contraction or a possessive apostrophe does not start a quote.
struct Quotation {
    range: Range<usize>,
    value: Option<Range<usize>>,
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
        let mut value = None;
        while let Some((end, c)) = chars.next() {
            if c == '\\' {
                chars.next();
            } else if c == close
                && !(matches!(c, '\'' | '’')
                    && chars.peek().is_some_and(|(_, n)| n.is_alphanumeric()))
            {
                value = Some(start + delimiter.len_utf8()..end);
                break;
            }
        }
        let end = value
            .as_ref()
            .map_or(text.len(), |v| v.end + close.len_utf8());
        quotes.push(Quotation {
            range: start..end,
            value,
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

/// Splits `s` at every separator in `seps` (case-insensitive) whose following text satisfies
/// `follows`. Separators are dropped, and a comma or semicolon left dangling on the piece
/// before a split is trimmed.
fn split_at_separators(s: &str, seps: &[&str], follows: impl Fn(&str) -> bool) -> Vec<String> {
    let mut parts = Vec::new();
    let mut quotes = quotations(s).into_iter().peekable();
    let (mut start, mut i) = (0, 0);
    while i < s.len() {
        if let Some(quote) = quotes.next_if(|q| q.range.start == i) {
            i = quote.range.end;
            continue;
        }
        if s.is_char_boundary(i)
            && let Some(sep) = seps
                .iter()
                .find(|sep| starts_with_ci(&s[i..], sep) && follows(&s[i + sep.len()..]))
        {
            parts.push(trim_dangling(&s[start..i]));
            i += sep.len();
            start = i;
        } else {
            i += 1;
        }
    }
    parts.push(s[start..].to_string());
    parts
}

fn trim_dangling(s: &str) -> String {
    s.trim().trim_end_matches([',', ';']).trim_end().to_string()
}

/// Finds the earliest quote marker (longest on a tie) that is a whole phrase and has at least
/// one word after it. Returns (byte start, byte end) in `clause`.
///
/// A marker that begins with a determiner and sits right after a command verb is the verb's
/// object, not a quote introducer, unless the verb introduces dictation itself.
fn find_marker(clause: &str) -> Option<(usize, usize)> {
    let quotes = quotations(clause);
    let object_start = match clause.find(char::is_whitespace) {
        Some(i) if !DICTATION_VERBS.contains(&first_word(clause).as_str()) => {
            Some(i + clause[i..].len() - clause[i..].trim_start().len())
        }
        _ => None,
    };
    let lower = clause.to_ascii_lowercase();
    let mut best: Option<(usize, usize)> = None;
    for marker in QUOTE_MARKERS {
        let mut from = 0;
        while let Some(rel) = lower[from..].find(marker) {
            let start = from + rel;
            let end = start + marker.len();
            from = start + 1;
            let is_object = object_start == Some(start)
                && DETERMINERS.contains(&first_word(&lower[start..]).as_str());
            if is_object || quotes.iter().any(|q| q.range.contains(&start)) {
                continue;
            }
            let before_ok = start > 0 && lower[..start].ends_with(char::is_whitespace);
            let after = &lower[end..];
            let after_ok = after.starts_with(char::is_whitespace) && !after.trim().is_empty();
            if before_ok && after_ok {
                let better = match best {
                    None => true,
                    Some((bs, be)) => start < bs || (start == bs && end > be),
                };
                if better {
                    best = Some((start, end));
                }
                break;
            }
        }
    }
    best
}

/// "Write ‘call and then send it’ in Notes" has one text value and one
/// destination. A quote within a longer body stays in the body, punctuation
/// and all. Keep secret fields on their dedicated extraction path.
fn quoted_command(clause: &str) -> Option<(String, &str)> {
    let quotes = quotations(clause);
    let [q] = quotes.as_slice() else { return None };
    let value = &clause[q.value.clone()?];
    if value.is_empty() || wingsuit_proto::secret::names_secret(clause) {
        return None;
    }
    let mut prefix = &clause[..q.range.start];
    if let Some((start, end)) = find_marker(clause) {
        if end > q.range.start || !clause[end..q.range.start].trim().is_empty() {
            return None;
        }
        prefix = &clause[..start];
    }
    let command = crate::text::unfilled(prefix);
    let words = crate::text::words(&command);
    if !matches!(words.as_str(), "type" | "write" | "reply")
        && !words.starts_with("reply to ")
        && !words.starts_with("write to ")
    {
        return None;
    }
    let suffix = clause[q.range.end..]
        .trim()
        .trim_end_matches(['.', ',', '!', '?']);
    if suffix.is_empty() {
        return Some((command, value));
    }
    let destination = matches!(first_word(suffix).as_str(), "in" | "into" | "on")
        && suffix.split_whitespace().count() >= 2;
    destination.then(|| (format!("{command} {suffix}"), value))
}

/// Words that, straight before an edit phrase, make the phrase part of the sentence:
/// "you should *delete that*", "I told her to *scratch that*".
const SENTENCE_LEADS: [&str; 30] = [
    "to", "should", "could", "would", "can", "can't", "cannot", "will", "won't", "must", "might",
    "may", "shall", "i", "you", "we", "they", "he", "she", "it", "not", "don't", "didn't",
    "doesn't", "never", "i'll", "we'll", "you'll", "they'll", "let's",
];

/// Words that, straight before "new line" or "new paragraph", make it a noun phrase:
/// "we need *a* new line of products".
const NOUN_LEADS: [&str; 13] = [
    "a", "an", "the", "this", "that", "our", "my", "your", "their", "his", "her", "its", "another",
];

/// One word of a dictation span: its byte range and its normalised form.
struct Word {
    start: usize,
    end: usize,
    norm: String,
}

fn words(text: &str) -> Vec<Word> {
    let mut out = Vec::new();
    let mut start = None;
    for (i, c) in text
        .char_indices()
        .chain(std::iter::once((text.len(), ' ')))
    {
        match (c.is_whitespace(), start) {
            (false, None) => start = Some(i),
            (true, Some(s)) => {
                let norm = text[s..i]
                    .trim_matches(|c: char| !c.is_alphanumeric() && c != '\'')
                    .to_lowercase();
                out.push(Word {
                    start: s,
                    end: i,
                    norm,
                });
                start = None;
            }
            _ => {}
        }
    }
    out
}

/// An edit that can only close a stretch of dictation ("…thanks for dinner *scratch that*").
fn is_closing_edit(op: &EditOp) -> bool {
    matches!(
        op,
        EditOp::DeleteLastSentence
            | EditOp::DeleteLastWord
            | EditOp::CapitalizeLastWord
            | EditOp::ReplaceLastPunct(_)
            | EditOp::ReplaceLastWord { .. }
    )
}

/// An edit that can sit between two stretches of dictation ("late *new line* please start").
fn is_inline_edit(op: &EditOp) -> bool {
    matches!(
        op,
        EditOp::NewLine | EditOp::NewParagraph | EditOp::InsertPunct(_)
    )
}

/// Finds a spoken edit that starts at word `w` of `text` and returns the word index just past
/// it. The word before it decides whether the phrase is an edit or part of the sentence.
fn edit_at(text: &str, ws: &[Word], w: usize) -> Option<usize> {
    let prev = w.checked_sub(1).map(|p| ws[p].norm.as_str());
    let leads_sentence = prev.is_some_and(|p| SENTENCE_LEADS.contains(&p));
    // A closing edit runs to the end of the text.
    if let Some(op) = parse_edit(&text[ws[w].start..])
        && is_closing_edit(&op)
        && !leads_sentence
    {
        let fits = match &op {
            // "change X to Y" only edits the word just said.
            EditOp::ReplaceLastWord { from, .. } => prev.is_some_and(|p| {
                p == from
                    .to_lowercase()
                    .trim_matches(|c: char| !c.is_alphanumeric())
            }),
            _ => true,
        };
        if fits {
            return Some(ws.len());
        }
    }
    // An inline edit is two to four words: "new line", "add a question mark".
    for len in 2..=4 {
        let end = w + len;
        if end > ws.len() {
            break;
        }
        let Some(op) = parse_edit(&text[ws[w].start..ws[end - 1].end]) else {
            continue;
        };
        let scratch = op == EditOp::DeleteLastSentence && ws[w].norm == "scratch";
        if !(is_inline_edit(&op) || scratch) || leads_sentence {
            continue;
        }
        let noun = matches!(op, EditOp::NewLine | EditOp::NewParagraph)
            && prev.is_some_and(|p| NOUN_LEADS.contains(&p));
        if !noun {
            return Some(end);
        }
    }
    None
}

/// Pushes a stretch of dictation, splitting out the spoken edits inside it.
fn push_dictation(spans: &mut Vec<Span>, text: &str) {
    let ws = words(text);
    let quotes = quotations(text);
    let (mut from, mut w) = (0, 0);
    while w < ws.len() {
        if quotes.iter().any(|q| q.range.contains(&ws[w].start)) {
            w += 1;
            continue;
        }
        match edit_at(text, &ws, w) {
            Some(end) => {
                push(
                    spans,
                    SpanLabel::Dictation,
                    &trim_dangling(&text[from..ws[w].start]),
                );
                let edit = &text[ws[w].start..ws[end - 1].end];
                push(
                    spans,
                    SpanLabel::Edit,
                    edit.trim_end_matches([',', ';', '.']),
                );
                from = ws.get(end).map_or(text.len(), |n| n.start);
                w = end;
            }
            None => w += 1,
        }
    }
    push(spans, SpanLabel::Dictation, &text[from..]);
}

fn push(spans: &mut Vec<Span>, label: SpanLabel, text: &str) {
    let text = text.trim();
    if !text.is_empty() {
        spans.push(Span {
            label,
            text: text.to_string(),
        });
    }
}

/// [`segment_in`] with no app running: no reason joins a command.
pub fn segment(utterance: &str) -> Vec<Span> {
    segment_in(utterance, |_| false)
}

/// The spans of `utterance`, in the order said. `names_app` says whether words name a
/// running app: a short reason that does, before a command, is part of that command
/// ([`context_end`]).
pub fn segment_in(utterance: &str, names_app: impl Fn(&str) -> bool) -> Vec<Span> {
    segment_request(utterance, names_app).0
}

/// Keep track of text that starts a clause without a recognized command.
/// After segmentation, a stand-alone clause following "then" can look just
/// like a literal supplied to the preceding command. The Ask field must be
/// able to keep that instruction whole without changing speech dictation.
pub(crate) fn segment_request(
    utterance: &str,
    names_app: impl Fn(&str) -> bool,
) -> (Vec<Span>, bool) {
    let mut spans = Vec::new();
    let mut unresolved = false;
    for part in split_at_separators(utterance, &CONNECTORS, |_| true) {
        let reason = context_end(&part, &names_app);
        let commands = &part[reason.unwrap_or(0)..];
        let clauses = split_at_separators(commands, &SOFT_SEPARATORS, starts_with_verb);
        for (i, clause) in clauses.iter().enumerate() {
            let clause = clause.trim();
            // The reason goes back in front of the command it was said for.
            let reason = reason.filter(|_| i == 0).map_or("", |at| &part[..at]);
            if reason.is_empty()
                && let Some((command, value)) = quoted_command(clause)
            {
                push(&mut spans, SpanLabel::Command, &command);
                spans.push(Span {
                    label: SpanLabel::Dictation,
                    text: value.to_string(),
                });
            } else if reason.is_empty() && parse_edit(clause).is_some() {
                push(&mut spans, SpanLabel::Edit, clause);
            } else if !reason.is_empty() || starts_with_verb(clause) {
                match find_marker(clause) {
                    Some((start, end)) => {
                        let command = format!("{reason}{}", &clause[..start]);
                        push(&mut spans, SpanLabel::Command, &command);
                        push_dictation(&mut spans, &clause[end..]);
                    }
                    None => {
                        let command = format!("{reason}{clause}");
                        if let Some((first, back)) = volume_reversal(&command, &names_app) {
                            push(&mut spans, SpanLabel::Command, first);
                            push(&mut spans, SpanLabel::Command, back);
                        } else {
                            push(&mut spans, SpanLabel::Command, &command);
                        }
                    }
                }
            } else {
                unresolved |= !clause.is_empty();
                push_dictation(&mut spans, clause);
            }
        }
    }
    (spans, unresolved)
}
