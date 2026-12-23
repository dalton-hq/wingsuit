//! Writes each step that can change something into the task's checkpoint, before and after it
//! runs (`crate::checkpoint`).

use wingsuit_eyes::roles::ACTIONABLE_ROLES;

use super::*;
use crate::checkpoint::{Reached, Step};

/// Roles whose name is what a window holds, such as a message or a file, more than a control.
const CONTENT_ROLES: [&str; 3] = ["AXLink", "AXCell", "AXRow"];

/// The question about a repeat, before a model reviews the plan: a review that fails or objects
/// would end the run without it.
pub(super) fn ask_first(
    ctx: &AgentCtx,
    win: &WindowInfo,
    obs: &Observed,
    plan: &TurnAnswer,
    picture: Option<Picture>,
) -> Option<DriveEnd> {
    let checkpoint = ctx.checkpoint.as_ref()?;
    let planned = plan.actions.iter().enumerate();
    let question = planned
        .filter_map(|(i, act)| {
            let marked = risky::of_turn(&plan.risky, i, plan.actions.len());
            step(ctx, win, obs, act, marked, picture)
        })
        .find_map(|step| checkpoint.question(&step));
    question.map(DriveEnd::Asked)
}

/// Notes that `act` is about to run: its number in the checkpoint, when it has one.
/// Ends the run with a question when it could repeat a step from before a restart.
pub(super) fn begin(
    ctx: &AgentCtx,
    win: &WindowInfo,
    obs: &Observed,
    act: &Act,
    marked: Option<RiskCategory>,
    picture: Option<Picture>,
) -> Result<Option<usize>, DriveEnd> {
    let Some(checkpoint) = &ctx.checkpoint else {
        return Ok(None);
    };
    let Some(step) = step(ctx, win, obs, act, marked, picture) else {
        return Ok(None);
    };
    checkpoint
        .begin(step, &win.bundle_id)
        .map(Some)
        .map_err(DriveEnd::Asked)
}

/// Notes how the step `begin` numbered ended.
pub(super) fn end(ctx: &AgentCtx, step: Option<usize>, ok: bool, sent: Sent) {
    if let (Some(checkpoint), Some(step)) = (&ctx.checkpoint, step) {
        let reached = match sent {
            _ if ok => Reached::Done,
            Sent::Maybe => Reached::Started,
            Sent::Nothing | Sent::Refused => Reached::Nothing,
        };
        checkpoint.end(step, reached);
    }
}

/// What is saved of `act`. `None` when it changes nothing.
fn step(
    ctx: &AgentCtx,
    win: &WindowInfo,
    obs: &Observed,
    act: &Act,
    marked: Option<RiskCategory>,
    picture: Option<Picture>,
) -> Option<Step> {
    (act.makes() || act.verb == Verb::Select).then(|| Step {
        text: named(ctx, win, obs, act),
        risk: risk(obs, act, marked, picture),
        reached: Reached::Started,
    })
}

/// The step in a few words, without what it types or the content it touches.
fn named(ctx: &AgentCtx, win: &WindowInfo, obs: &Observed, act: &Act) -> String {
    let control = |n: &u32| {
        element(obs, *n).is_some_and(|e| {
            let role = e.role.as_str();
            ACTIONABLE_ROLES.contains(&role)
                && !CONTENT_ROLES.contains(&role)
                && e.value.as_deref() != Some(e.label.as_str())
        })
    };
    let bare = Act {
        text: None,
        n: act.n.filter(control),
        to: act.to.filter(control),
        // One key alone could be a typed character.
        keys: act.keys.clone().filter(|k| k.chars().count() > 1),
        ..act.clone()
    };
    let (line, _) = describe(&bare, obs, &ctx.typed_secrets());
    format!("{} in {}", line.trim(), win.app_name)
}

/// The kind of risk of a step: the model's mark, or what its control says it does.
fn risk(
    obs: &Observed,
    act: &Act,
    marked: Option<RiskCategory>,
    picture: Option<Picture>,
) -> Option<RiskCategory> {
    if marked.is_some() {
        return marked;
    }
    if destination::submission(obs, act, None, destination::focused(obs), picture) {
        return Some(RiskCategory::Send);
    }
    let label = |n: Option<u32>| {
        n.and_then(|n| element(obs, n))
            .filter(|e| !commit::is_text_role(&e.role))
            .map(|e| e.label.as_str())
    };
    let words = match act.verb {
        Verb::Click | Verb::Select => label(act.n).or_else(|| item_words(act)),
        Verb::Menu => act.path.as_ref()?.last().map(String::as_str),
        // What it is dropped on: the Trash is a delete.
        Verb::Drag => label(act.to),
        Verb::Key => return crate::risk::category("", act.keys.as_deref()),
        _ => None,
    };
    crate::risk::category(words?, None)
}
