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
