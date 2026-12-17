//! Read a named field from a short document, without guessing its value or asking a model.
use super::{AgentCtx, DriveEnd, Goal, WindowInfo, edit, said_words, unled};
use crate::plan;

struct Question<'a> {
    file: &'a [&'a str],
    label: String,
    amount: bool,
}

/// Require the entire request to be a question about this file. Only the name of
/// the field varies, so "including tax" and additional commands can't be dropped.
fn question<'a>(words: &'a [&'a str]) -> Option<Question<'a>> {
    let at = words.iter().position(|w| matches!(*w, "in" | "from"))?;
    let file = match &words[at + 1..] {
        [file @ .., "that", "is", "open"]
        | [file @ .., "that's", "open"]
        | [file @ .., "i", "left", "up" | "open"]
        | [file @ .., "i've", "got", "up" | "open"] => file,
        file => file,
    };
    if !matches!(*file.last()?, "doc" | "document" | "file" | "note" | "list") {
        return None;
    }
    let mut q = &words[..at];
    if let [rest @ .., "it's" | "its"] = q {
        q = rest;
    }
    if let [rest @ .., "again"] = q {
        q = rest;
    }
    let (label, amount) = match q {
        ["what", "did", "we", "say", label @ .., "cost" | "costs"]
        | ["how", "much", "did", "we", "budget", "for", label @ ..]
        | ["how", "much", "did" | "does", label @ .., "cost"]
        | ["how", "much", "is" | "was", label @ ..] => (label, true),
        ["what", "is" | "was", label @ ..] | ["what's" | "whats", label @ ..] => (label, false),
        _ => return None,
    };
    let label = label.strip_prefix(&["the"]).unwrap_or(label);
    if !(1..=5).contains(&label.len()) || label.iter().any(|w| matches!(*w, "and" | "or" | "then"))
    {
        return None;
    }
    Some(Question {
        file,
        label: label.join(" "),
        amount,
    })
}

fn sensitive(text: &str) -> bool {
    plan::names_secret(text)
        || text.split(|c: char| !c.is_alphanumeric()).any(|w| {
            matches!(
                w.to_ascii_lowercase().as_str(),
                "pin" | "key" | "token" | "secret" | "password" | "credential"
            )
        })
}

pub(super) fn target<'a>(words: &'a [&'a str]) -> Option<&'a [&'a str]> {
    Some(question(words)?.file)
}

pub(super) async fn run(ctx: &AgentCtx, win: &WindowInfo, goal: &Goal) -> Option<DriveEnd> {
    if !edit::plain(win) {
        return None;
    }
    let said = said_words(&goal.text);
    let words: Vec<_> = unled(&said).iter().map(String::as_str).collect();
    let q = question(&words)?;
    let private = || DriveEnd::Stopped("I can't read out a private field.".into());
    if sensitive(&goal.text) {
        return Some(private());
    }
    if !edit::leased(ctx, win.win) {
        return Some(DriveEnd::Cancelled);
    }
    let windows = ctx.driver.visible_windows().await.ok()?;
    let mut docs = windows
        .iter()
        .filter(|w| super::sysprompt::usable(w) && edit::plain(w) && edit::named(&w.title, q.file));
    if docs.next()?.win != win.win || docs.next().is_some() {
        return None;
    }
    // Reuse the verified document path. It rejects prompts, secure fields,
    // truncated bodies, multiple text areas and secrets typed in this run.
    let snap = tokio::select! {
        biased;
        () = ctx.cancel.cancelled() => return Some(DriveEnd::Cancelled),
        result = edit::read_source(ctx, win) => match result {
            Ok(snap) if snap.info.title == win.title => snap,
            _ => return Some(DriveEnd::Stopped("I couldn't verify the document text.".into())),
        },
    };
    let body = snap
        .elements
        .iter()
        .find(|e| e.role == "AXTextArea")?
        .value
        .as_deref()?;
    let mut matches = body.lines().filter_map(|line| {
        let (label, value) = line.split_once(':')?;
        (label.trim().to_lowercase() == q.label).then_some((line.trim(), value.trim()))
    });
    let (line, value) = matches.next()?;
    if matches.next().is_some()
        || value.is_empty()
        || line.chars().count() > super::MAX_LINE_CHARS
        || line.contains(char::is_control)
        || line.ends_with('…')
    {
        return None;
    }
    if sensitive(line) {
        return Some(private());
    }
    if q.amount
        && !value
            .trim_start_matches(['$', '€', '£', '₪', '¥', ' '])
            .starts_with(|c: char| c.is_ascii_digit())
    {
        return None;
    }
    Some(DriveEnd::Done {
        answer: Some(line.into()),
    })
}
