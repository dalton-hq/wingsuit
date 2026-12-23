//! When the cloud models fail, the task goes on with a model on this Mac.
use super::*;

/// A cloud model back this soon is worth the wait: a turn on this Mac takes about as long.
const SHORT_WAIT: Duration = Duration::from_secs(10);

/// Moves the rest of the task to this Mac when the cloud gave `role`'s turn no answer. `last`: no
/// other cloud model is left to hand the turn to. False leaves the usual wait or stop in place.
pub(super) async fn take_over(
    ctx: &AgentCtx,
    llm: &LlmRouter,
    why: &NoPlan,
    role: LlmRole,
    pictured: bool,
    last: bool,
) -> bool {
    let failed = match why {
        NoPlan::Waiting(wait) => *wait >= SHORT_WAIT,
        NoPlan::Slow | NoPlan::Unreachable(_) => last,
        // A refusal is an answer: no other model is asked instead.
        NoPlan::Refused | NoPlan::Confused(_) | NoPlan::End(_) | NoPlan::Stale => false,
    };
    failed
        && llm
            .on_this_mac(role, pictured)
            .await
            .is_some_and(|local| ctx.local.set(std::sync::Arc::new(local)).is_ok())
}
