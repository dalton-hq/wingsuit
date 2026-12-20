//! The guards every action on a window shares: the window is still this agent's, and the words
//! a refusal gives when it changed.

use super::AgentCtx;
use wingsuit_proto::screen::WindowRef;

pub(crate) const CHANGED: &str = "The document changed. I stopped before the next step.";

pub(crate) fn leased(ctx: &AgentCtx, win: WindowRef) -> bool {
    ctx.leases
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .holder(win)
        .as_deref()
        == Some(&ctx.name)
}
