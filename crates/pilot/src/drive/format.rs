//! One native formatting change and an explicit Save. The menu equivalents
//! act on the application's main document, which we check again at commit.
use super::{AgentCtx, Deadline, DriveEnd, DriveHost, Goal, WindowInfo, edit, said_words, unled};
use crate::{plan, risk::RiskCategory};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Command {
    SelectAll,
    Bigger,
    Smaller,
    Left,
    Right,
    Save,
}

impl Command {
    pub(crate) fn chord(self) -> (&'static str, &'static str) {
        match self {
            Self::SelectAll => ("Select all text", "cmd+a"),
            Self::Bigger => ("Increase font size", "cmd++"),
            Self::Smaller => ("Decrease font size", "cmd+-"),
            Self::Left => ("Rotate left", "cmd+l"),
            Self::Right => ("Rotate right", "cmd+r"),
            Self::Save => ("Save the document", "cmd+s"),
        }
    }

    pub(crate) fn needs_selection(self) -> bool {
        matches!(self, Self::Bigger | Self::Smaller)
    }

    pub(crate) fn matches_sizes(self, before: &[f64], after: &[f64]) -> bool {
        !before.is_empty()
            && before.len() == after.len()
            && before.iter().zip(after).all(|(old, new)| match self {
                Self::Bigger => old < new,
                Self::Smaller => old > new,
                _ => false,
            })
    }
}

struct Request<'a> {
    name: &'a [&'a str],
    change: Command,
    review: bool,
    /// An exact size in points for the whole document: reached by stepping `change` up or down.
    size: Option<u32>,
}

/// Sizes a person can mean; anything else is a slip of the tongue, not a request.
const SIZES: std::ops::RangeInclusive<u32> = 6..=96;
/// Steps Bigger or Smaller may take toward a size before the run gives up.
const MAX_SIZE_STEPS: usize = 24;

/// "set the font in that memo doc to 14 pt and save it": the whole document at one exact size.
fn parse_size<'a>(words: &'a [&'a str]) -> Option<Request<'a>> {
    let words = words.strip_suffix(&["it"]).unwrap_or(words);
    let w = words.strip_suffix(&["and", "save"])?;
    let (w, number, unit) = match w {
        [rest @ .., n, "pt" | "pts" | "point" | "points"] => (rest, *n, true),
        [rest @ .., n] => (rest, *n, false),
        _ => return None,
    };
    let size: u32 = number.trim_end_matches("pt").parse().ok()?;
    let unit = unit || number.ends_with("pt");
    let size = SIZES.contains(&size).then_some(size)?;
    let (w, to) = match w.strip_suffix(&["to"]) {
        Some(rest) => (rest, true),
        None => (w, false),
    };
    let ["set" | "change" | "make", "the", "font", rest @ ..] = w else {
        return None;
    };
    let (rest, sized) = match rest.strip_prefix(&["size"]) {
        Some(rest) => (rest, true),
        None => (rest, false),
    };
    // A bare number could be part of a name: it needs “to”, a unit or “size” beside it.
    if !(to || unit || sized) {
        return None;
    }
    let name = match rest {
        [] => rest,
        // Only “in”: “on the title” or “of the heading” is a part of the document, not a name.
        ["in", name @ ..] => name.strip_suffix(&["in", "textedit"]).unwrap_or(name),
        _ => return None,
    };
    Some(Request {
        name,
        change: Command::Bigger,
        review: false,
        size: Some(size),
    })
}

/// Consume the whole request so a qualifier like “the heading only” or
/// “don't save” never becomes a whole-document change.
fn parse<'a>(words: &'a [&'a str]) -> Option<Request<'a>> {
    if let Some(sized) = parse_size(words) {
        return Some(sized);
    }
    let words = words.strip_suffix(&["it"]).unwrap_or(words);
    let w = words.strip_suffix(&["and", "save"])?;
    let w = w.strip_suffix(&["a", "bit"]).unwrap_or(w);
    let (name, change, review) = match w {
        [name @ .., "turn" | "rotate", "it", "upright"] => {
            (name.strip_suffix(&["is", "sideways"])?, Command::Left, true)
        }
        ["rotate" | "turn", name @ .., "left" | "counterclockwise"] => (name, Command::Left, false),
        ["rotate" | "turn", name @ .., "right" | "clockwise"] => (name, Command::Right, false),
        _ => {
            let (intro, change) = match w {
                [a @ .., "bump", "the", "font", "up"]
                | [a @ .., "increase", "the", "font", "size"]
                | [a @ .., "make", "the", "font", "bigger" | "larger"] => (a, Command::Bigger),
                [a @ .., "decrease", "the", "font", "size"]
                | [a @ .., "make", "the", "font", "smaller"] => (a, Command::Smaller),
                _ => return None,
            };
            let name = match intro {
                ["i", "can", "barely" | "hardly", "read", name @ ..] | ["in", name @ ..] => {
                    name.strip_suffix(&["in", "textedit"]).unwrap_or(name)
                }
                [] => intro,
                _ => return None,
            };
            (name, change, false)
        }
    };
    let name = match name {
        [n @ .., "image" | "picture" | "photo" | "pic"] => n,
        ["it"] => &[],
        other => other,
    };
    Some(Request {
        name,
        change,
        review,
        size: None,
    })
}

pub(super) fn target<'a>(words: &'a [&'a str]) -> Option<(&'static str, &'a [&'a str])> {
    let request = parse(words)?;
    Some((request.app(), request.name))
}

impl Request<'_> {
    fn app(&self) -> &'static str {
        if self.change.needs_selection() {
            "com.apple.TextEdit"
        } else {
            "com.apple.Preview"
        }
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
    use Command::{Save, SelectAll};
    let said = said_words(&goal.text);
    let words: Vec<_> = unled(&said).iter().map(String::as_str).collect();
    let request = parse(&words)?;
    let font = request.change.needs_selection();
    let ask = || {
        DriveEnd::Asked(if font {
            "Which rich text document should I format?".into()
        } else {
            "Which picture should I rotate?".into()
        })
    };
    if win.bundle_id != request.app() {
        return None;
    }
    if plan::names_secret(&goal.text) || !edit::leased(ctx, win.win) {
        return Some(DriveEnd::Stopped(edit::CHANGED.into()));
    }
    let windows = ctx.driver.visible_windows().await.unwrap_or_default();
    let mut matches = windows.iter().filter(|w| {
        w.win.pid == win.win.pid
            && w.on_screen
            && !w.title.is_empty()
            && (request.name.is_empty() || edit::named(&w.title, request.name))
    });
    if !matches
        .next()
        .is_some_and(|w| w.win == win.win && w.title == win.title)
        || matches.next().is_some()
        || !ctx.driver.format_target(win, false).await
    {
        return Some(ask());
    }
    if let Some(size) = request.size {
        return Some(set_size(ctx, win, goal, host, actions, ends, size).await);
    }
    let commands = font
        .then_some(SelectAll)
        .into_iter()
        .chain([request.change, Save]);
    let steps = commands.map(|command| {
        let (title, keys) = command.chord();
        edit::Step {
            title,
            aim: super::Aim::Format(command),
            keys: Some(keys),
            text: None,
            count: 0,
            risk: (request.review && command == request.change).then_some(RiskCategory::Other),
        }
    });
    Some(edit::execute(ctx, win, goal, host, actions, ends, steps.collect()).await)
}

fn step(command: Command) -> edit::Step {
    let (title, keys) = command.chord();
    edit::Step {
        title,
        aim: super::Aim::Format(command),
        keys: Some(keys),
        text: None,
        count: 0,
        risk: None,
    }
}

/// An exact size: select everything, then press Bigger or Smaller, reading the size back after
/// each press, until it lands. The font panel's steps are not a fixed ladder, so nothing is
/// counted in advance, and a size the steps skip over stops the run before Save.
async fn set_size(
    ctx: &AgentCtx,
    win: &WindowInfo,
    goal: &Goal,
    host: &dyn DriveHost,
    actions: &mut super::ActionLog,
    ends: &Deadline<'_>,
    size: u32,
) -> DriveEnd {
    let target = f64::from(size);
    let end = edit::execute(
        ctx,
        win,
        goal,
        host,
        actions,
        ends,
        vec![step(Command::SelectAll)],
    )
    .await;
    if !matches!(end, DriveEnd::Done { .. }) {
        return end;
    }
    let mut last: Option<f64> = None;
    for _ in 0..=MAX_SIZE_STEPS {
        let sizes = match ctx.driver.font_sizes(win).await {
            Some(sizes) if !sizes.is_empty() => sizes,
            _ => {
                return DriveEnd::Stopped(
                    "I couldn't read the font size, so I left the document unsaved.".into(),
                );
            }
        };
        let now = sizes[0];
        if sizes.iter().any(|s| (s - now).abs() > 0.01) {
            return DriveEnd::Stopped(
                "The text is in more than one size, so I left it alone.".into(),
            );
        }
        if (now - target).abs() < 0.01 {
            if last.is_none() {
                return DriveEnd::Done {
                    answer: Some(format!("It's already {size} pt, so I left it as it was.")),
                };
            }
            break;
        }
        if let Some(before) = last {
            if (before - now).abs() < 0.01 {
                return DriveEnd::Stopped(format!(
                    "The size stayed at {now} pt instead of reaching {size}, so I stopped before saving."
                ));
            }
            if (before < target) != (now < target) {
                return DriveEnd::Stopped(format!(
                    "The size went from {before} to {now} pt and skipped {size}, so I stopped before saving."
                ));
            }
        }
        last = Some(now);
        let command = if now < target {
            Command::Bigger
        } else {
            Command::Smaller
        };
        let end = edit::execute(ctx, win, goal, host, actions, ends, vec![step(command)]).await;
        if !matches!(end, DriveEnd::Done { .. }) {
            return end;
        }
    }
    edit::execute(
        ctx,
        win,
        goal,
        host,
        actions,
        ends,
        vec![step(Command::Save)],
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_exact_size_needs_a_whole_document_and_a_sensible_number() {
        for (text, name, size) in [
            (
                "set the font in that memo doc to 14 pt and save it",
                "that memo doc",
                14,
            ),
            ("set the font size to 12 and save", "", 12),
            (
                "make the font size in the memo document 14 and save",
                "the memo document",
                14,
            ),
            ("change the font in memo to 11pt and save", "memo", 11),
        ] {
            let words: Vec<_> = text.split_whitespace().collect();
            let r = parse(&words).unwrap_or_else(|| panic!("{text}"));
            assert_eq!(r.size, Some(size), "{text}");
            assert_eq!(r.name.join(" "), name, "{text}");
        }
        for text in [
            "set the font to 400 pt and save",
            "set the font to 2 pt and save",
            "set the font in report 14 and save",
            "set the font on the title to 14 pt and save",
            "set the font to 14 pt and don't save",
            "don't set the font to 14 pt and save",
            "set the font to 14 pt",
        ] {
            let words: Vec<_> = text.split_whitespace().collect();
            assert!(parse(&words).is_none(), "{text}");
        }
    }
    #[test]
    fn partial_instructions_do_not_expand_to_a_whole_document_edit() {
        for text in [
            "make the font bigger on the title and save",
            "don't increase the font size and save",
            "make the font bigger and don't save",
            "rotate it clockwise and close it",
            "turn it upright and save",
        ] {
            let words: Vec<_> = text.split_whitespace().collect();
            assert!(parse(&words).is_none(), "{text}");
        }
    }
}
