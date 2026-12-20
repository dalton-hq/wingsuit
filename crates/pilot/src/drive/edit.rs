//! Native document commands (a format change, an exact size, Save) run one at a time on
//! the guarded action path, each checked before the next.

use super::{
    AgentCtx, Aim, Deadline, DriveEnd, DriveHost, Goal, Intent, Phase, StepOutcome, copy, step,
};
use crate::risk::RiskCategory;
use serde_json::json;
use wingsuit_proto::screen::{ActionKind, WindowInfo, WindowRef};
use wingsuit_trace::names;

pub(crate) const CHANGED: &str = "The document changed. I stopped before the next step.";

pub(crate) fn leased(ctx: &AgentCtx, win: WindowRef) -> bool {
    ctx.leases
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .holder(win)
        .as_deref()
        == Some(&ctx.name)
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
            text: if count > 1 {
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
