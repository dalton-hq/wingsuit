//! Timed approvals are automatic in this build. They still require an attached shell.
//! Questions, foreground loans and consent have their own explicit answers.

use crate::agent::AgentCtx;
use crate::copy;
use crate::risk::RiskCategory;
use crate::step::{self, StepOutcome};

/// Keep the original review channel across the preview and any pause.
pub(crate) fn begin(ctx: &AgentCtx) -> Result<u64, StepOutcome> {
    if ctx.cancel.is_cancelled() {
        return Err(StepOutcome::Cancelled);
    }
    if step::nobody_there(ctx) {
        step::show_problem(ctx, copy::HEADLESS_RISKY);
        return Err(StepOutcome::Blocked(copy::HEADLESS_RISKY.into()));
    }
    ctx.ui
        .review_epoch()
        .ok_or_else(|| step::review_lost(ctx, &[]))
}

/// Record only the category, never the contents of the target or file.
pub(crate) fn auto_approve(ctx: &AgentCtx, utterance: u64, category: RiskCategory) {
    if ctx.cfg.needs_confirm(category) {
        ctx.tracer.mark(
            wingsuit_trace::names::CONFIRM_AUTO,
            Some(utterance),
            Some(&ctx.name),
            serde_json::json!({"category": category}),
        );
    }
}

/// Actions outside the step pipeline still wait for Resume, and Stop wins a tie.
pub(crate) async fn direct(
    ctx: &AgentCtx,
    utterance: u64,
    category: RiskCategory,
) -> Result<(), StepOutcome> {
    let epoch = begin(ctx)?;
    tokio::select! {
        biased;
        () = ctx.cancel.cancelled() => return Err(StepOutcome::Cancelled),
        () = ctx.gate.wait() => {}
    }
    if ctx.cancel.is_cancelled() {
        return Err(StepOutcome::Cancelled);
    }
    if !step::review_intact(ctx, epoch) {
        return Err(step::review_lost(ctx, &[]));
    }
    auto_approve(ctx, utterance, category);
    Ok(())
}

pub const STOPPED_BEFORE_SAVING: &str = "Stopped before saving anything.";

/// Watch from approval through conversion and atomic publication on the blocking worker.
/// Even a quick pause/resume or disconnect/reconnect invalidates a pending write.
pub(crate) fn local_write(
    ctx: &AgentCtx,
    utterance: u64,
) -> Result<impl Fn() -> bool + Send + Sync + Clone + 'static + use<>, StepOutcome> {
    let paused = ctx.gate.watch();
    let epoch = begin(ctx)?;
    let shell = ctx.shell.clone();
    let cancel = ctx.cancel.clone();
    let ui = ctx.ui.clone();
    let allowed = move || {
        let up = shell.as_ref().is_none_or(|rx| {
            let up = rx.borrow();
            *up && !up.has_changed()
        });
        let paused = {
            let p = paused.borrow();
            *p || p.has_changed()
        };
        up && !paused && !cancel.is_cancelled() && ui.review_epoch() == Some(epoch)
    };
    if !allowed() {
        if ctx.cancel.is_cancelled() {
            return Err(StepOutcome::Cancelled);
        }
        step::show_problem(ctx, STOPPED_BEFORE_SAVING);
        return Err(StepOutcome::Blocked(STOPPED_BEFORE_SAVING.into()));
    }
    auto_approve(ctx, utterance, RiskCategory::Other);
    Ok(allowed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use tokio::sync::watch;
    use wingsuit_decide::{FakeDecider, Router};
    use wingsuit_hands::fake::FakeDriver;
    use wingsuit_trace::{MemorySink, Tracer};

    fn agent() -> AgentCtx {
        let tracer = Tracer::new("test", Arc::new(MemorySink::new()));
        let fake = Arc::new(FakeDecider::new(|_| panic!("unexpected decision")));
        AgentCtx::new(
            "A",
            Arc::new(FakeDriver::default()),
            Arc::new(Router::new(fake.clone(), fake, tracer.clone())),
            Arc::new(crate::ui::RecordingUi::default()),
            tracer,
            Arc::new(Default::default()),
        )
        .0
    }

    #[tokio::test(start_paused = true)]
    async fn automatic_approval_takes_no_time_and_still_respects_stop_and_pause() {
        let ctx = agent();
        let start = tokio::time::Instant::now();
        for kind in RiskCategory::ALL {
            direct(&ctx, 1, kind).await.unwrap();
        }
        let allowed = local_write(&ctx, 1).unwrap();
        assert!(allowed());
        assert!(start.elapsed().is_zero());

        ctx.gate.pause();
        assert!(local_write(&ctx, 1).is_err());
        let approval = direct(&ctx, 1, RiskCategory::Other);
        tokio::pin!(approval);
        assert!(futures::poll!(&mut approval).is_pending());
        ctx.cancel.cancel();
        ctx.gate.resume();
        assert_eq!(approval.await, Err(StepOutcome::Cancelled));
        assert!(!allowed());
        assert!(matches!(local_write(&ctx, 1), Err(StepOutcome::Cancelled)));
    }

    #[tokio::test]
    async fn a_reconnected_shell_cannot_inherit_an_approval() {
        let mut ctx = agent();
        let (tx, rx) = watch::channel(true);
        ctx.shell = Some(rx);
        let allowed = local_write(&ctx, 1).unwrap();
        tx.send_replace(false);
        tx.send_replace(true);
        assert!(!allowed());
        assert!(local_write(&ctx, 1).is_err());
        assert!(matches!(
            direct(&ctx, 1, RiskCategory::Send).await,
            Err(StepOutcome::Blocked(_))
        ));
    }

    #[test]
    fn a_quick_pause_and_resume_invalidates_a_pending_write() {
        let ctx = agent();
        let allowed = local_write(&ctx, 1).unwrap();
        ctx.gate.pause();
        ctx.gate.resume();
        assert!(!allowed());
    }
}
