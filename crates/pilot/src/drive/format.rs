//! One native formatting change and an explicit Save. The menu equivalents
//! act on the application's main document, which we check again at commit.
use super::{AgentCtx, Deadline, DriveEnd, DriveHost, Goal, WindowInfo, edit};
use crate::plan;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Command {
    SelectAll,
    Bigger,
    Smaller,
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

/// Sizes a person can mean; anything else is a slip of the tongue, not a request.
const SIZES: std::ops::RangeInclusive<u32> = 6..=96;
/// Steps Bigger or Smaller may take toward a size before the run gives up.
const MAX_SIZE_STEPS: usize = 24;

/// The one app whose font commands the pilot drives.
const RICH_TEXT: &str = "com.apple.TextEdit";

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
