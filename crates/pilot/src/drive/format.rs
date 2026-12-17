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
    /// The whole selection at one exact size, in points, through the app's scripting.
    Size(u32),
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
            // No key does this: the driver sets it through the app's scripting interface.
            Self::Size(_) => ("Set the font size", ""),
        }
    }

    pub(crate) fn needs_selection(self) -> bool {
        matches!(self, Self::Bigger | Self::Smaller | Self::Size(_))
    }

    pub(crate) fn matches_sizes(self, before: &[f64], after: &[f64]) -> bool {
        !before.is_empty()
            && before.len() == after.len()
            && before.iter().zip(after).all(|(old, new)| match self {
                Self::Bigger => old < new,
                Self::Smaller => old > new,
                Self::Size(points) => {
                    (new - f64::from(points)).abs() < 0.01 && (old - new).abs() >= 0.01
                }
                _ => false,
            })
    }
}

struct Request<'a> {
    name: &'a [&'a str],
    change: Command,
    review: bool,
}

/// Sizes a person can mean; anything else is a slip of the tongue, not a request.
const SIZES: std::ops::RangeInclusive<u32> = 6..=96;
/// Steps Bigger or Smaller may take toward a size before the run gives up.
const MAX_SIZE_STEPS: usize = 24;

/// Consume the whole request so a qualifier like “the heading only” or
/// “don't save” never becomes a whole-document change.
fn parse<'a>(words: &'a [&'a str]) -> Option<Request<'a>> {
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
    })
}

pub(super) fn target<'a>(words: &'a [&'a str]) -> Option<(&'static str, &'a [&'a str])> {
    let request = parse(words)?;
    Some((request.app(), request.name))
}

/// The one app whose font commands the pilot drives.
const RICH_TEXT: &str = "com.apple.TextEdit";

impl Request<'_> {
    fn app(&self) -> &'static str {
        if self.change.needs_selection() {
            RICH_TEXT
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
        keys: (!keys.is_empty()).then_some(keys),
        text: None,
        count: 0,
        risk: None,
    }
}

/// The loop's `size` tool: the whole document at one exact size, in points. It selects
/// everything, then sets the size through the app's scripting interface when the driver can
/// (TextEdit's Bigger and Smaller only work while it is the active app). Otherwise, or when
/// that is refused or does not land, it presses Bigger or Smaller and reads the size back after
/// each press, until it lands. The font panel's steps are not a fixed ladder, so nothing is
/// counted in advance. It never saves: Save stays the loop's own next action. A refusal is
/// `Stopped(why)` with nothing changed, or changed no further than the select-all.
pub(super) async fn set_size(
    ctx: &AgentCtx,
    win: &WindowInfo,
    goal: &Goal,
    host: &dyn DriveHost,
    actions: &mut super::ActionLog,
    ends: &Deadline<'_>,
    size: Option<u32>,
) -> DriveEnd {
    let Some(size) = size.filter(|s| SIZES.contains(s)) else {
        return DriveEnd::Stopped(format!(
            "A font size is a whole number from {} to {} points.",
            SIZES.start(),
            SIZES.end()
        ));
    };
    if plan::names_secret(&goal.text) || !edit::leased(ctx, win.win) {
        return DriveEnd::Stopped(edit::CHANGED.into());
    }
    if win.bundle_id != RICH_TEXT || !ctx.driver.format_target(win, false).await {
        return DriveEnd::Stopped("This window has no rich text document to resize.".into());
    }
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
    // One press that changed nothing is tried again; a second is a real failure.
    let mut retry = true;
    // The scripting route is tried once, before any press.
    let mut script = true;
    let mut changed = false;
    for _ in 0..=MAX_SIZE_STEPS {
        let sizes = match ctx.driver.font_sizes(win).await {
            Some(sizes) if !sizes.is_empty() => sizes,
            _ => {
                return DriveEnd::Stopped(
                    "I couldn't read the font size, so I left the document as it was.".into(),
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
            return DriveEnd::Done {
                answer: Some(if last.is_none() && !changed {
                    format!("It's already {size} pt.")
                } else {
                    format!("The text is now {size} pt.")
                }),
            };
        }
        if let Some(before) = last {
            if (before - now).abs() < 0.01 {
                return DriveEnd::Stopped(format!(
                    "The size stayed at {now} pt instead of reaching {size}."
                ));
            }
            if (before < target) != (now < target) {
                return DriveEnd::Stopped(format!(
                    "The size went from {before} to {now} pt and skipped {size}."
                ));
            }
        }
        if std::mem::take(&mut script) && ctx.driver.scripted_font_size(win).await {
            let end = edit::execute(
                ctx,
                win,
                goal,
                host,
                actions,
                ends,
                vec![step(Command::Size(size))],
            )
            .await;
            match end {
                DriveEnd::Done { .. } => changed = true,
                // Refused, or it did not land: the size is read again and pressed toward.
                DriveEnd::Stopped(_) if edit::leased(ctx, win.win) => {}
                other => return other,
            }
            continue;
        }
        let before = last.replace(now);
        let command = if now < target {
            Command::Bigger
        } else {
            Command::Smaller
        };
        let end = edit::execute(ctx, win, goal, host, actions, ends, vec![step(command)]).await;
        if !matches!(end, DriveEnd::Done { .. }) {
            // A press the step could not verify is never repeated blind. This tool reads the
            // size back, so it can tell: unchanged means nothing landed, once more is safe;
            // anything else is read again at the top of the loop.
            if retry && matches!(end, DriveEnd::Stopped(_)) && edit::leased(ctx, win.win) {
                retry = false;
                last = before;
                continue;
            }
            return end;
        }
    }
    DriveEnd::Stopped(format!(
        "I couldn't reach {size} pt in {MAX_SIZE_STEPS} steps."
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_exact_size_is_never_read_from_the_sentence() {
        // The loop's model chooses the size tool; no rule claims these words first.
        for text in [
            "set the font in that memo doc to 14 pt and save it",
            "set the font size to 12 and save",
            "make the font size in the memo document 14 and save",
            "change the font in memo to 11pt and save",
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
