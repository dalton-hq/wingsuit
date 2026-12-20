//! The soft-confirm countdown: "Sending to Dana in 3 s. Say stop to cancel."

use std::time::Duration;

use tokio::time::sleep;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfirmOutcome {
    Proceed,
    Cancelled,
}

/// Counts down `total`, calling `on_tick` with the remaining milliseconds: once at the start,
/// then after every `tick` (the last step is shortened to fit), ending with `0`. Cancelling the
/// token ends it at once with `Cancelled`; cancelling at the very end still wins, so a late
/// "stop" never lets the action through.
pub async fn countdown(
    total: Duration,
    tick: Duration,
    cancel: CancellationToken,
    mut on_tick: impl FnMut(u32) + Send,
) -> ConfirmOutcome {
    let tick = tick.max(Duration::from_millis(1));
    let mut remaining = total;
    loop {
        if cancel.is_cancelled() {
            return ConfirmOutcome::Cancelled;
        }
        on_tick(u32::try_from(remaining.as_millis()).unwrap_or(u32::MAX));
        if remaining.is_zero() {
            return ConfirmOutcome::Proceed;
        }
        let step = tick.min(remaining);
        tokio::select! {
            biased;
            () = cancel.cancelled() => return ConfirmOutcome::Cancelled,
            () = sleep(step) => {}
        }
        remaining -= step;
    }
}

// ---------------------------------------------------------------- files the agent creates

/// Said when a countdown for a new file ends without a yes: nothing was created.
pub const STOPPED_BEFORE_SAVING: &str = "Stopped before saving anything.";

/// The countdown before the agent's file tool creates a file (a new text file, copies, a
/// converted image): the bar counts down and Stop, a pause or a lost shell ends it. With nobody
/// there to see it (headless, the shell gone, no countdown) nothing is created. Returns the
/// review it ran under, for [`still_allowed`].
pub(crate) async fn local_write(
    ctx: &crate::agent::AgentCtx,
    utterance: u64,
    verb: &str,
    object: &str,
) -> Result<u64, crate::step::StepOutcome> {
    use crate::step::{self, StepOutcome};
    use wingsuit_proto::messages::CoreMsg;
    let ms = ctx.cfg.countdown_ms;
    if step::nobody_there(ctx) || ms == 0 {
        step::show_problem(ctx, crate::copy::HEADLESS_RISKY);
        return Err(StepOutcome::Blocked(crate::copy::HEADLESS_RISKY.into()));
    }
    let Some(epoch) = ctx.ui.review_epoch() else {
        step::show_problem(ctx, crate::copy::REVIEW_LOST);
        return Err(StepOutcome::Blocked(crate::copy::REVIEW_LOST.into()));
    };
    let title = crate::copy::confirm_title(verb, Some(object), ms);
    ctx.ui
        .send(CoreMsg::Bar(crate::ui::bar_confirm(&ctx.name, &title, ms)));
    ctx.tracer.mark(
        wingsuit_trace::names::CONFIRM_START,
        Some(utterance),
        Some(&ctx.name),
        serde_json::json!({"category": "other", "countdown_ms": ms}),
    );
    if ctx.cfg.speak_confirms {
        ctx.ui.send(CoreMsg::Speak {
            text: crate::copy::spoken_confirm(verb, Some(object)),
        });
    }
    // The countdown is the person's time to say stop, not the goal's.
    let _held = ctx.gate.hold();
    let mut shell = ctx.shell.clone();
    let proceed = tokio::select! {
        biased;
        () = ctx.cancel.cancelled() => return Err(StepOutcome::Cancelled),
        () = step::detached(&mut shell) => false,
        () = ctx.gate.wait_paused() => false,
        out = countdown(
            Duration::from_millis(u64::from(ms)),
            Duration::from_millis(100),
            ctx.cancel.child_token(),
            |_| {},
        ) => out == ConfirmOutcome::Proceed,
    };
    if ctx.cancel.is_cancelled() {
        return Err(StepOutcome::Cancelled);
    }
    if !proceed {
        step::show_problem(ctx, STOPPED_BEFORE_SAVING);
        return Err(StepOutcome::Blocked(STOPPED_BEFORE_SAVING.into()));
    }
    if ctx.ui.review_epoch() != Some(epoch) {
        step::show_problem(ctx, crate::copy::REVIEW_LOST);
        return Err(StepOutcome::Blocked(crate::copy::REVIEW_LOST.into()));
    }
    Ok(epoch)
}

/// Whether the yes [`local_write`] got still holds: nobody stopped or paused, the shell is
/// still there and the review is the same one. The file is published only while it does.
pub(crate) fn still_allowed(
    ctx: &crate::agent::AgentCtx,
    epoch: u64,
) -> impl Fn() -> bool + Send + Sync + Clone + 'static {
    let mut shell = ctx.shell.clone();
    if let Some(rx) = &mut shell {
        rx.borrow_and_update();
    }
    let paused = ctx.gate.watch();
    let cancel = ctx.cancel.clone();
    let ui = ctx.ui.clone();
    move || {
        let up = shell.as_ref().is_none_or(|rx| {
            let up = rx.borrow();
            *up && !up.has_changed()
        });
        let paused = {
            let p = paused.borrow();
            *p || p.has_changed()
        };
        up && !paused && !cancel.is_cancelled() && ui.review_epoch() == Some(epoch)
    }
}
