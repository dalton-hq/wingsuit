//! Deterministic edits for a single, saved TextEdit plain-text document. A model can
//! neither request this action nor supply its output. A display string is never enough
//! to rewrite a field. We need the exact AX value before, at commit and on read-back.

use super::{
    AgentCtx, Aim, Deadline, DriveEnd, DriveHost, Goal, Intent, Phase, StepOutcome, copy, step,
    sysprompt,
};
use crate::{plan, risk::RiskCategory, sources, verify};
use serde_json::json;
use wingsuit_hands::DriverError;
use wingsuit_proto::screen::{ActionKind, Element, WindowInfo, WindowRef, WindowSnapshot};
use wingsuit_trace::names;

mod lists;
pub(crate) mod save;

pub(crate) const BODY: &str = "document text";
pub(crate) const CHANGED: &str = "The document changed. I stopped before the next step.";

pub(crate) fn plain(win: &WindowInfo) -> bool {
    win.bundle_id == "com.apple.TextEdit" && win.title.to_ascii_lowercase().ends_with(".txt")
}

/// Require the only text area, not a search box or a field on a sheet.
fn body(snap: &WindowSnapshot) -> Option<&Element> {
    if !plain(&snap.info)
        || !sysprompt::usable(&snap.info)
        || sysprompt::asks_to_allow(snap)
        || snap
            .elements
            .iter()
            .any(|e| matches!(e.role.as_str(), "AXSheet" | "AXDialog"))
    {
        return None;
    }
    let mut docs = snap.elements.iter().filter(|e| e.role == "AXTextArea");
    let el = docs.next()?;
    (docs.next().is_none()
        && el.enabled
        && !verify::is_secure(el)
        && !plan::names_secret(&el.label)
        && !el.token.is_empty()
        && el.frame.intersects(&snap.info.frame))
    .then_some(el)
}

pub(crate) async fn read(ctx: &AgentCtx, win: WindowRef) -> Result<WindowSnapshot, DriverError> {
    checked_read(ctx, win, None).await
}

/// Read a named source in the background without relaxing the main-window
/// requirement on edit, revalidation, rollback or save.
pub(crate) async fn read_source(
    ctx: &AgentCtx,
    expected: &WindowInfo,
) -> Result<WindowSnapshot, DriverError> {
    checked_read(ctx, expected.win, Some(expected)).await
}

/// A Save receipt or verified disk bytes still need the exact leased editor.
/// Its main window can change. Never accept a different same-named file or
/// authorize more input. Only a transient refusal gets one more read.
pub(crate) async fn saved(
    ctx: &AgentCtx,
    before: &WindowSnapshot,
    original_url: Option<&str>,
) -> Option<WindowSnapshot> {
    use std::time::Duration;
    let expected = body(before)?.value.as_deref()?;
    let held = save::guard(ctx, before.info.win)?;
    let read = async {
        for attempt in 0..2 {
            if !held() {
                return None;
            }
            match read_source(ctx, &before.info).await {
                Ok(after) => {
                    let text = body(&after)?.value.as_deref()?;
                    if text != expected || !held() {
                        return None;
                    }
                    // A transient metadata refusal can only lead to another
                    // complete editor read. A conflicting URL ends the proof.
                    match original_url {
                        None => return held().then_some(after),
                        Some(url) => match ctx.driver.document_url(&after.info).await {
                            Some(current) if current == url => return held().then_some(after),
                            None if attempt == 0 => {}
                            _ => return None,
                        },
                    }
                }
                Err(DriverError::NotFound(_) | DriverError::Timeout) if attempt == 0 => {}
                Err(_) => return None,
            }
            tokio::time::sleep(Duration::from_millis(75)).await;
        }
        None
    };
    tokio::select! {
        biased;
        () = ctx.cancel.cancelled() => None,
        result = tokio::time::timeout(Duration::from_millis(650), read) => result.ok().flatten(),
    }
}

async fn checked_read(
    ctx: &AgentCtx,
    win: WindowRef,
    source: Option<&WindowInfo>,
) -> Result<WindowSnapshot, DriverError> {
    let mut snap = ctx.driver.snapshot(&ctx.session, win).await?;
    let unavailable = || DriverError::NotFound("complete document".into());
    // A different or unsafe source must not be mistaken for a transient AX refusal.
    let lost = || match source {
        Some(_) => DriverError::StaleElement(BODY.into()),
        None => unavailable(),
    };
    if snap.info.win != win || !ctx.cfg.blackout_list().allows(&snap.info.bundle_id) {
        return Err(lost());
    }
    let el = body(&snap).ok_or_else(lost)?;
    let exact = if let Some(source) = source {
        if source.title != snap.info.title || source.bundle_id != snap.info.bundle_id {
            return Err(lost());
        }
        ctx.driver.read_only_document(&snap.info).await
    } else {
        ctx.driver.document_text(&snap.info).await
    }
    .ok_or_else(unavailable)?;
    if exact.trim().is_empty()
        || exact.encode_utf16().count() > 4096
        || plan::names_secret(&exact)
        || exact.contains(['\0', '\u{fffc}'])
        || exact.trim_end().ends_with('…')
        || el.value.as_deref().map(str::trim) != Some(exact.trim())
        || ctx.typed_secrets().iter().any(|s| exact.contains(s))
    {
        return Err(lost());
    }
    let idx = el.idx;
    let el = snap
        .elements
        .iter_mut()
        .find(|e| e.idx == idx)
        .ok_or_else(lost)?;
    // TextEdit can use the text itself as the AX label. Never display it on the
    // cursor or log it, and keep a stable selector across this edit and undo.
    el.label = BODY.into();
    el.value = Some(exact);
    Ok(snap)
}

pub(crate) struct Document {
    pub title: String,
    pub expected: String,
    pub(crate) handoff: Option<std::sync::Arc<super::append::Handoff>>,
}

impl Document {
    pub(crate) fn field<'a>(&self, snap: &'a WindowSnapshot) -> Option<&'a Element> {
        let el = body(snap)?;
        (self.title == snap.info.title
            && el.label == BODY
            && el.value.as_ref() == Some(&self.expected))
        .then_some(el)
    }
}

#[derive(Debug, PartialEq)]
enum Change {
    Filter(lists::Transform),
    Swap(String, String),
    Handoff {
        outgoing: String,
        incoming: String,
        title: String,
    },
    Append(String),
    Typo(String),
    Total,
}

struct Request {
    change: Change,
    name: Vec<String>,
}

/// Match whole words of the title, e.g. "team doc" for team-plan.txt.
pub(super) fn named(title: &str, mut words: &[&str]) -> bool {
    if let ["this" | "the" | "that" | "my", rest @ ..] = words {
        words = rest;
    }
    if let [rest @ .., "document" | "doc" | "file" | "note" | "list"] = words {
        words = rest;
    }
    let stem = title.rsplit_once('.').map_or(title, |(stem, _)| stem);
    let parts = wingsuit_eyes::text::words(stem);
    !words.is_empty() && parts.len() >= words.len() && parts.iter().zip(words).all(|(a, b)| a == b)
}

#[derive(Debug, PartialEq)]
enum ParseError {
    Other,
    UnsupportedLiteral,
    UnclearHandoff,
}

/// Recognize the intent more broadly than the accepted grammar. A partial
/// handoff, conditional or missing save must ask rather than let a planner
/// infer the direction, the file, or authority to write.
fn handoff_intent(words: &[&str]) -> bool {
    !matches!(words.first(), Some(&("type" | "write" | "dictate" | "say")))
        && words.iter().any(|w| {
            matches!(
                *w,
                "name" | "names" | "save" | "swap" | "replace" | "change" | "switch" | "update"
            )
        })
        && words.windows(2).any(|pair| {
            matches!(
                pair,
                ["takes" | "take" | "took" | "taking", "over"]
                    | ["hands" | "handed" | "handing", "over" | "off"]
                    | ["replaced", "by"]
                    | ["is", "replacing"]
            )
        })
}

/// The normal window search drops short words. Keep them for permission to
/// edit so "shift" cannot authorize a write to "shift-a.txt".
fn handoff_title(stem: &str) -> String {
    stem.split([' ', '-', '_'])
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// A role change authorizes only a whole-name substitution, never a rewrite.
/// Require a named document and an explicit global scope in addition to Save.
fn handoff(raw: &[&str], words: &[&str]) -> Option<Request> {
    let verb = words
        .iter()
        .rposition(|w| matches!(*w, "swap" | "replace" | "change" | "update" | "switch"))?;
    let ["the", "name", "everywhere" | "throughout", rest @ ..] = &words[verb + 1..] else {
        return None;
    };
    let rest = rest.strip_prefix(&["and"]).unwrap_or(rest);
    if !matches!(
        rest,
        [] | ["leave", "the", "rest"]
            | ["leave", "the", "rest", "alone" | "unchanged"]
            | ["keep" | "leave", "everything", "else", "unchanged"]
            | ["keep", "the", "rest", "as", "is"]
    ) {
        return None;
    }
    let mut head = &words[..verb];
    while let [first @ .., "and" | "then"] = head {
        head = first;
    }
    let kind = |w: &str| matches!(w, "doc" | "document" | "file" | "note" | "list");
    let (doc, role, start) = if let ["on" | "in", rest @ ..] = head {
        let end = rest.iter().position(|w| kind(w) || w.ends_with(".txt"))? + 1;
        (&rest[..end], &rest[end..], end + 1)
    } else {
        let at = head.iter().position(|w| matches!(*w, "on" | "in"))?;
        (&head[at + 1..], &head[..at], 0)
    };
    let doc = match doc {
        ["the" | "my" | "our" | "that" | "this", tail @ ..] => tail,
        _ => doc,
    };
    let title = match doc {
        [stem @ .., suffix] if kind(suffix) => stem.join(" "),
        [file] => file.strip_suffix(".txt")?.to_owned(),
        _ => return None,
    };
    if !title
        .chars()
        .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'))
    {
        return None;
    }
    let name = wingsuit_eyes::text::words(&title);
    if name.is_empty() || sources::confidential(&title) {
        return None;
    }
    let subject = *raw.get(start)?;
    let contracted = subject
        .strip_suffix("'s")
        .or_else(|| subject.strip_suffix("’s"));
    let (subject, incoming_first) = match role {
        [_, "is", "taking", "over", "from", _]
        | [_, "will", "take", "over", "from", _]
        | [_, "took" | "takes", "over", "from", _]
        | [_, "is", "replacing", _] => (subject, true),
        [_, "taking", "over", "from", _] => (contracted?, true),
        [_, "is", "handing", "over" | "off", "to", _]
        | [_, "hands" | "handed", "over" | "off", "to", _]
        | [_, "is", "being", "replaced", "by", _]
        | [_, "was", "replaced", "by", _] => (subject, false),
        [_, "handing", "over" | "off", "to", _] => (contracted?, false),
        _ => return None,
    };
    let object = raw[start + role.len() - 1].trim_end_matches([',', '.', '…']);
    let person = |s: &str| {
        (2..=64).contains(&s.chars().count())
            && s.chars().all(char::is_alphabetic)
            && !matches!(
                s.to_lowercase().as_str(),
                "he" | "she"
                    | "we"
                    | "they"
                    | "it"
                    | "you"
                    | "me"
                    | "him"
                    | "her"
                    | "them"
                    | "us"
                    | "someone"
                    | "somebody"
                    | "anyone"
                    | "nobody"
                    | "this"
                    | "that"
                    | "the"
                    | "owner"
                    | "manager"
                    | "lead"
                    | "who"
                    | "whoever"
                    | "everyone"
                    | "and"
                    | "or"
            )
    };
    if !person(subject) || !person(object) || subject.to_lowercase() == object.to_lowercase() {
        return None;
    }
    let (outgoing, incoming) = if incoming_first {
        (object, subject)
    } else {
        (subject, object)
    };
    Some(Request {
        change: Change::Handoff {
            outgoing: outgoing.into(),
            incoming: incoming.into(),
            title: handoff_title(&title),
        },
        name,
    })
}

/// An explicit calculation, an instruction to append the result and (checked
/// by the caller) Save. Asking for a total alone must never modify a file.
fn total_request<'a>(words: &'a [&'a str]) -> Option<&'a [&'a str]> {
    let words = match words {
        ["add" | "sum", "up", rest @ ..] | ["sum" | "total", rest @ ..] => rest,
        _ => return None,
    };
    let split = words
        .iter()
        .position(|w| matches!(*w, "and" | "then" | "n"))?;
    let (source, write) = words.split_at(split);
    let write = write[1..].strip_prefix(&["then"]).unwrap_or(&write[1..]);
    let result = match write {
        [
            "write" | "append" | "add" | "put",
            result @ ..,
            "at" | "to",
            "the",
            "bottom" | "end",
        ]
        | ["append", result @ ..] => result,
        _ => return None,
    };
    if !matches!(
        result,
        ["the", "total" | "sum" | "result"]
            | ["total" | "total:" | "it"]
            | ["total" | "total:", "whatever", "it", "comes", "to"]
    ) {
        return None;
    }
    let source = source.strip_prefix(&["the"]).unwrap_or(source);
    let name = match source {
        [
            "amounts" | "numbers" | "expenses" | "costs" | "items",
            "in" | "from" | "on",
            name @ ..,
        ] => name,
        [
            ..,
            "expenses" | "costs" | "doc" | "document" | "file" | "list",
        ] => source,
        _ => return None,
    };
    (!name.is_empty()).then_some(name)
}

/// Accept only complete commands, including an explicit request to save.
/// Keep the spelling of the user's operands and reject extra clauses.
fn parse(text: &str) -> Result<Request, ParseError> {
    let text = crate::text::unfilled(text);
    let raw: Vec<_> = text.split_whitespace().collect();
    let norm: Vec<_> = raw
        .iter()
        .map(|w| w.trim_end_matches(['.', ',', '!', '…']).to_lowercase())
        .collect();
    let w: Vec<_> = norm.iter().map(String::as_str).collect();
    let is_handoff = handoff_intent(&w);
    let incomplete = if is_handoff {
        ParseError::UnclearHandoff
    } else {
        ParseError::Other
    };
    if w.iter()
        .any(|word| matches!(*word, "no" | "not" | "never" | "dont" | "don't" | "don’t"))
    {
        return Err(incomplete);
    }
    if let Some(request) = lists::parse(&w) {
        return Ok(request);
    }
    let mut w = match w.as_slice() {
        [rest @ .., "save", "it" | "that"] | [rest @ .., "save"] => rest,
        _ => return Err(incomplete),
    };
    while let [rest @ .., "and" | "n" | "then"] = w {
        w = rest;
    }
    if is_handoff {
        return handoff(&raw, w).ok_or(ParseError::UnclearHandoff);
    }
    let literal = |i: usize| {
        // A comma or pause can end a phrase. Inside paired quotes punctuation
        // is part of the operand, as is a leading period (e.g. .NET).
        let token = raw[i].trim_end_matches([',', '…']);
        let word = [('\'', '\''), ('"', '"'), ('‘', '’'), ('“', '”')]
            .into_iter()
            .find_map(|(open, close)| token.strip_prefix(open)?.strip_suffix(close))
            .unwrap_or(token);
        if word.is_empty() || word.len() > 64 || !word.chars().all(char::is_alphabetic) {
            return Err(ParseError::UnsupportedLiteral);
        }
        Ok(word.to_string())
    };
    let (change, name) = match w {
        _ if let Some(name) = total_request(w) => (Change::Total, name),
        [
            "oh",
            "and",
            _,
            "stick" | "put" | "add",
            "it",
            "at" | "to",
            "the",
            "bottom" | "end",
            "of",
            name @ ..,
        ] => (Change::Append(literal(2)?), name),
        [
            "add" | "append" | "put",
            _,
            "to" | "at",
            "the",
            "bottom" | "end",
            "of",
            name @ ..,
        ]
        | ["append", _, "to", name @ ..] => (Change::Append(literal(1)?), name),
        [
            "theres" | "there's",
            "a",
            "typo",
            "in",
            name @ ..,
            _,
            "fix" | "correct",
            "it",
        ]
        | ["typo", "in", name @ .., _, "fix" | "correct", "it"] => {
            (Change::Typo(literal(w.len() - 3)?), name)
        }
        ["fix" | "correct", "the", "typo", _, "in", name @ ..] => (Change::Typo(literal(3)?), name),
        [prefix @ .., "replace", _, "with", _]
        | [prefix @ .., "swap", _, "for", _]
        | [prefix @ .., "change", _, "to", _] => {
            let name = match prefix {
                [] => prefix,
                ["in", name @ ..] => name,
                _ => return Err(ParseError::Other),
            };
            (
                Change::Swap(literal(w.len() - 3)?, literal(w.len() - 1)?),
                name,
            )
        }
        _ => return Err(ParseError::Other),
    };
    Ok(Request {
        change,
        name: name.iter().map(|s| s.to_string()).collect(),
    })
}

/// Only an unknown word with one unambiguous adjacent transposition is a typo
/// we can correct locally. No document text is sent to a spelling service.
fn correction(word: &str, dictionary: &str) -> Option<String> {
    if !word.bytes().all(|c| c.is_ascii_alphabetic()) || word.len() < 4 {
        return None;
    }
    let word = word.to_ascii_lowercase();
    let mut candidates = Vec::new();
    for i in 1..word.len() {
        let mut bytes = word.as_bytes().to_vec();
        bytes.swap(i - 1, i);
        candidates.push(String::from_utf8(bytes).ok()?);
    }
    let mut found = None;
    for entry in dictionary.lines().filter(|entry| entry.len() == word.len()) {
        if entry.eq_ignore_ascii_case(&word) {
            return None;
        }
        if candidates.iter().any(|s| s == entry) {
            if found.is_some() {
                return None;
            }
            found = Some(entry.to_string());
        }
    }
    found
}

/// One nonnegative amount per row. Take every character from the first
/// digit onward so an earlier quantity or a second number cannot be skipped.
fn item_amount(row: &str) -> Option<(&str, u64)> {
    let first = row.find(|c: char| c.is_ascii_digit())?;
    let prefix = &row[..first];
    let head = prefix.trim_end();
    let last = head
        .rsplit(|c: char| c.is_whitespace() || c == ':')
        .next()?;
    let amount = &row[head.len() - last.len()..];
    let (label, parsed) = if let Some(value) = sources::decimal(amount) {
        (&head[..head.len() - last.len()], value)
    } else {
        if !prefix.is_empty() && !prefix.ends_with(|c: char| c.is_whitespace() || c == ':') {
            return None;
        }
        (head, sources::decimal(&row[first..])?)
    };
    let label = label.trim_end().trim_end_matches(':').trim_end();
    // Prior totals, adjustments and reference numbers are not line items.
    // Never interpret an unparsed currency code as part of the description.
    const AMBIGUOUS: &[&str] = &[
        "total", "totals", "sum", "subtotal", "balance", "refund", "credit", "discount", "rebate",
        "due", "paid", "minus", "id", "invoice", "date", "qty", "quantity", "ref", "usd", "eur",
        "ils", "gbp", "cad", "aud", "chf", "jpy", "inr",
    ];
    if !label.is_empty()
        && (!label.ends_with(char::is_alphabetic)
            || !label.chars().all(|c| {
                c.is_alphabetic() || c.is_whitespace() || matches!(c, '-' | '&' | '\'' | '’')
            })
            || label
                .split_whitespace()
                .next_back()
                .is_some_and(|s| s.len() == 3 && s.bytes().all(|b| b.is_ascii_uppercase()))
            || wingsuit_eyes::text::words(label)
                .iter()
                .any(|s| AMBIGUOUS.contains(&s.as_str())))
    {
        return None;
    }
    Some(parsed)
}

fn expense_total(before: &str) -> Option<String> {
    let mut rows = before.lines().map(str::trim).filter(|s| !s.is_empty());
    let (unit, mut total) = item_amount(rows.next()?)?;
    for row in rows {
        let (next, amount) = item_amount(row)?;
        if next != unit {
            return None;
        }
        total = total.checked_add(amount)?;
    }
    let mut amount = sources::money(unit, total);
    if total.is_multiple_of(100) && before.contains('.') {
        amount.push_str(".00");
    }
    Some(format!("Total: {amount}"))
}

pub(super) fn append_line(before: &str, item: &str) -> String {
    let end = if before.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    if before.ends_with('\n') {
        format!("{before}{item}{end}")
    } else {
        format!("{before}{end}{item}")
    }
}

impl Change {
    async fn apply(self, before: &str) -> Option<(String, usize)> {
        let handoff = matches!(self, Change::Handoff { .. });
        let (old, new) = match self {
            Change::Filter(transform) => return Some((transform.apply(before)?, 0)),
            Change::Append(item) => {
                if before.lines().last()?.trim().eq_ignore_ascii_case(&item) {
                    return None;
                }
                return Some((append_line(before, &item), 0));
            }
            Change::Total => return Some((append_line(before, &expense_total(before)?), 0)),
            Change::Swap(old, new) => (old, new),
            Change::Handoff {
                outgoing, incoming, ..
            } => (outgoing, incoming),
            Change::Typo(old) => {
                let word = old.clone();
                let new = tokio::task::spawn_blocking(move || {
                    correction(
                        &word,
                        &std::fs::read_to_string("/usr/share/dict/words").ok()?,
                    )
                })
                .await
                .ok()??;
                (old, new)
            }
        };
        let mut after = String::new();
        let mut n = 0;
        let word = |c: char| c.is_alphanumeric() || c == '_';
        let mut start = 0;
        for part in before.split_inclusive(|c| !word(c)) {
            let token = part.trim_end_matches(|c| !word(c));
            let left = &before[..start];
            let right = &before[start + token.len()..];
            start += part.len();
            // A period may end a sentence, and quotes may enclose a word.
            // Skip interior boundaries in contractions, dotted terms and addresses.
            // A possessive still refers to the person. A hyphenated name,
            // email alias, handle, path or dotted identifier is a different literal.
            let possessive = handoff
                && right
                    .strip_prefix(['\'', '’'])
                    .and_then(|r| r.strip_prefix(['s', 'S']))
                    .is_some_and(|r| !r.starts_with(word));
            let embedded = left.ends_with(['.', '@'])
                || right.starts_with('@')
                || (handoff
                    && (left.ends_with(['-', '+', '/', '#'])
                        || right.starts_with(['-', '+', '/'])))
                || left
                    .strip_suffix(['\'', '’'])
                    .is_some_and(|s| s.ends_with(word))
                || (!possessive
                    && right
                        .strip_prefix(['.', '\'', '’'])
                        .is_some_and(|s| s.starts_with(word)));
            if !embedded
                && (token.eq_ignore_ascii_case(&old)
                    || (handoff && !token.is_ascii() && token.to_lowercase() == old.to_lowercase()))
            {
                n += 1;
                let replacement = if token.chars().all(char::is_uppercase)
                    && (handoff || !new.chars().any(char::is_uppercase))
                {
                    new.to_uppercase()
                } else if new.chars().any(char::is_uppercase) {
                    new.clone()
                } else if token.starts_with(char::is_uppercase) {
                    copy::capitalize(&new)
                } else {
                    new.clone()
                };
                after.push_str(&replacement);
                after.push_str(&part[token.len()..]);
            } else {
                after.push_str(part);
            }
        }
        (after != before).then_some((after, n))
    }
}

pub(crate) fn leased(ctx: &AgentCtx, win: WindowRef) -> bool {
    ctx.leases
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .holder(win)
        .as_deref()
        == Some(&ctx.name)
}

pub(super) fn target(text: &str) -> Option<Vec<String>> {
    match parse(text) {
        Ok(request) => Some(request.name),
        Err(ParseError::UnsupportedLiteral | ParseError::UnclearHandoff) => Some(Vec::new()),
        Err(ParseError::Other) => None,
    }
}

pub(super) async fn run(
    ctx: &AgentCtx,
    win: &WindowInfo,
    goal: &Goal,
    host: &dyn DriveHost,
    actions: &mut super::ActionLog,
    ends: &Deadline<'_>,
) -> Option<DriveEnd> {
    let parsed = parse(&goal.text);
    if !plain(win) {
        if matches!(
            &parsed,
            Ok(Request {
                change: Change::Handoff { .. } | Change::Filter(_),
                ..
            }) | Err(ParseError::UnclearHandoff)
        ) {
            return Some(DriveEnd::Asked(
                "Which plain text document should I update?".into(),
            ));
        }
        return None;
    }
    if plan::names_secret(&goal.text) {
        return Some(DriveEnd::Stopped(copy::DRIVE_NO_PASSWORDS.into()));
    }
    let request = match parsed {
        Ok(r) => r,
        Err(ParseError::Other) => return None,
        Err(ParseError::UnclearHandoff) => return Some(DriveEnd::Asked(
            "Which name should replace which? Name the document and say whether to change every occurrence and save.".into(),
        )),
        Err(ParseError::UnsupportedLiteral) => {
            return Some(DriveEnd::Asked(
                "I can edit single words here. Which word should I use?".into(),
            ));
        }
    };
    if super::said_words(&goal.text).iter().any(|s| s == "pin") {
        return Some(DriveEnd::Stopped(copy::DRIVE_NO_PASSWORDS.into()));
    }
    if !leased(ctx, win.win) {
        return Some(DriveEnd::Stopped(CHANGED.into()));
    }
    // A prefix alone cannot distinguish two matching files. Never fall through
    // to a model that might guess which document to overwrite.
    let windows = ctx.driver.visible_windows().await.unwrap_or_default();
    let name: Vec<_> = request.name.iter().map(String::as_str).collect();
    if let Change::Handoff { title, .. } | Change::Filter(lists::Transform { title, .. }) =
        &request.change
        && !win
            .title
            .rsplit_once('.')
            .is_some_and(|(stem, _)| handoff_title(stem) == *title)
    {
        return Some(DriveEnd::Asked("Which text document should I edit?".into()));
    }
    let mut matches = windows.iter().filter(|w| {
        sysprompt::usable(w) && plain(w) && (name.is_empty() || named(&w.title, &name))
    });
    if !matches
        .next()
        .is_some_and(|w| w.win == win.win && w.title == win.title)
        || matches.next().is_some()
    {
        return Some(DriveEnd::Asked("Which text document should I edit?".into()));
    }
    let change = request.change;
    let total = change == Change::Total;
    let filtering = matches!(change, Change::Filter(_));
    if ctx.cfg.drive.max_actions < 2 {
        return Some(DriveEnd::Stopped(copy::DRIVE_BUDGET.into()));
    }
    let snap = match read(ctx, win.win).await {
        Ok(s) if s.info.title == win.title => s,
        _ => {
            return Some(DriveEnd::Stopped(
                "I couldn't verify the whole document, so I left it alone.".into(),
            ));
        }
    };
    let before = body(&snap)?.value.clone()?;
    let Some((after, count)) = change
        .apply(&before)
        .await
        .filter(|(value, _)| value.encode_utf16().count() <= 4096)
    else {
        return Some(DriveEnd::Asked(if filtering {
            "I couldn't verify every row. Which column should I filter, and which one should I keep?".into()
        } else if total {
            "I couldn't verify one amount per item in a single currency. Which amounts should I add?".into()
        } else {
            "What exactly should I change in this document?".into()
        }));
    };
    let document = |expected: String| {
        Aim::Document(Document {
            title: win.title.clone(),
            expected,
            handoff: None,
        })
    };
    let on_save = if ctx.cfg.dry_run {
        before.clone()
    } else {
        after.clone()
    };
    let steps = vec![
        Step {
            title: if filtering {
                "Filter the list"
            } else if total {
                "Add the expense total"
            } else if count == 0 {
                "Add a line"
            } else {
                "Update the text"
            },
            aim: document(before),
            text: Some(after),
            keys: None,
            count,
            risk: (filtering || count > 1).then_some(RiskCategory::Delete),
        },
        Step {
            title: "Save the document",
            aim: document(on_save),
            keys: Some("cmd+s"),
            text: None,
            count: 0,
            risk: None,
        },
    ];
    Some(execute(ctx, win, goal, host, actions, ends, steps).await)
}

pub(super) struct Step {
    pub title: &'static str,
    pub aim: Aim,
    pub keys: Option<&'static str>,
    pub text: Option<String>,
    pub count: usize,
    pub risk: Option<RiskCategory>,
}

/// Keep native formatting and plain-text changes on the same guarded action
/// path. A failed check ends the sequence before the next shortcut.
pub(super) async fn execute(
    ctx: &AgentCtx,
    win: &WindowInfo,
    goal: &Goal,
    host: &dyn DriveHost,
    actions: &mut super::ActionLog,
    ends: &Deadline<'_>,
    steps: Vec<Step>,
) -> DriveEnd {
    if ctx.cfg.drive.max_actions.saturating_sub(actions.attempts) < steps.len() {
        return DriveEnd::Stopped(copy::DRIVE_BUDGET.into());
    }
    for Step {
        title,
        aim,
        keys,
        text,
        count,
        risk,
    } in steps
    {
        if ctx.cancel.is_cancelled() {
            return DriveEnd::Cancelled;
        }
        if ends.passed() {
            return DriveEnd::Stopped(copy::DRIVE_TOO_LONG.into());
        }
        let line = host.line(title);
        // A format command is a shortcut even when no key does it (an exact size).
        let shortcut = keys.is_some() || matches!(aim, Aim::Format(_));
        let span = ctx
            .tracer
            .start(names::DRIVE_ACTION)
            .utterance(goal.utterance)
            .agent(&ctx.name)
            .attr("do", json!(if shortcut { "key" } else { "edit" }));
        actions.attempts += 1;
        let intent = Intent {
            utterance: goal.utterance,
            phase: Phase::EndOfTurn,
            text: if keys.is_none()
                && let Aim::Document(doc) = &aim
                && let Some(transfer) = &doc.handoff
            {
                transfer.preview.clone()
            } else if count == 0
                && risk == Some(RiskCategory::Delete)
                && let (Aim::Document(doc), Some(new)) = (&aim, &text)
            {
                format!(
                    "{} lines with {} selected rows",
                    doc.expected.lines().count(),
                    new.lines().count()
                )
            } else if count > 1 {
                format!("{count} matches")
            } else {
                title.into()
            },
            dictation: text,
            hint: None,
            keys: keys.map(str::to_owned),
        };
        let kind = if shortcut {
            ActionKind::Shortcut
        } else {
            ActionKind::Type
        };
        // A native menu may expose no diff for font or orientation. We can
        // proceed to Save on delivery, but only a verified Save finishes.
        let intermediate = matches!(aim, Aim::Format(_)) && keys != Some("cmd+s");
        let mut result = step::drive_action(ctx, win, &intent, kind, aim, risk).await;
        // Keep the document selector stable through readback. A new AX
        // snapshot may issue a fresh token for the very same field.
        if keys == Some("cmd+s")
            && let StepOutcome::Done { label, .. } | StepOutcome::WouldDo { label, .. } =
                &mut result.stepped.out
        {
            *label = title.into();
        }
        actions.record(&result.stepped.out);
        let failed = match result.stepped.out {
            StepOutcome::Done { .. } if result.stepped.verified || intermediate => None,
            StepOutcome::WouldDo { .. } => None,
            StepOutcome::Cancelled => Some(DriveEnd::Cancelled),
            StepOutcome::Failed(reason) => Some(DriveEnd::Stopped(reason)),
            StepOutcome::Done { .. } => Some(DriveEnd::Stopped(
                "I couldn't verify the change. Please check the document.".into(),
            )),
            _ if result.lost => Some(DriveEnd::Stopped(CHANGED.into())),
            other => Some(DriveEnd::Ended(other)),
        };
        host.line_end(line, failed.is_none());
        span.attr(
            "outcome",
            json!(if failed.is_none() { "done" } else { "stopped" }),
        )
        .end();
        if let Some(end) = failed {
            return end;
        }
    }
    DriveEnd::Done { answer: None }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typo_only_when_one_known_word_fits() {
        assert_eq!(
            parse("theres a typo in the launch note, 'recieve'… fix it n save pls")
                .map(|r| r.change),
            Ok(Change::Typo("recieve".into()))
        );
        assert_eq!(
            correction("recieve", "receive\nother"),
            Some("receive".into())
        );
        assert_eq!(correction("beat", "beat\nbeta"), None);
        assert_eq!(correction("abdc", "abcd\nbadc"), None);
        assert_eq!(correction("mistkae", "other"), None);
    }

    #[test]
    fn reject_extra_clauses_negation_and_money() {
        for text in [
            "swap milk for water if cheap and save",
            "change red to orange but don't save",
            "don't replace red with blue and save",
            "never put it at the bottom of my list and save",
            "replace $10 with $20 and save",
        ] {
            assert!(parse(text).is_err());
        }
    }
}
