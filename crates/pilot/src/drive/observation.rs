//! A plan belongs to the window and viewport the model was shown. A
//! takeover may end before the reply arrives, even on an identical screen.
use super::{AgentCtx, DriveEnd, WindowInfo};
use tokio::sync::watch;
use wingsuit_proto::screen::WindowRef;

#[derive(Clone)]
pub(crate) struct Ticket {
    win: WindowRef,
    generation: Option<u64>,
    viewport: u64,
    gate: watch::Receiver<bool>,
}

fn lost() -> DriveEnd {
    DriveEnd::Stopped("I lost access to the window, so I stopped.".into())
}

impl Ticket {
    /// Only a successful host handoff starts a new lease. A later read
    /// cannot adopt a replacement lease, even one held by the same agent.
    pub(super) fn new(ctx: &AgentCtx, win: &WindowInfo, required: bool) -> Result<Self, DriveEnd> {
        let gate = ctx.gate.watch();
        let leases = ctx.leases.lock().unwrap_or_else(|e| e.into_inner());
        let generation = leases.generation(win.win);
        if (required || generation.is_some())
            && leases.holder(win.win).as_deref() != Some(&ctx.name)
        {
            return Err(lost());
        }
        Ok(Self {
            win: win.win,
            generation,
            viewport: leases.viewport(win.win),
            gate,
        })
    }

    pub(crate) fn managed(&self) -> bool {
        self.generation.is_some()
    }

    fn revision(&self, ctx: &AgentCtx) -> Result<u64, DriveEnd> {
        if ctx.cancel.is_cancelled() {
            return Err(DriveEnd::Cancelled);
        }
        let leases = ctx.leases.lock().unwrap_or_else(|e| e.into_inner());
        if leases.generation(self.win) != self.generation {
            return Err(lost());
        }
        Ok(leases.viewport(self.win))
    }

    /// Only a fresh read may follow a pause or manual wheel event. The
    /// desktop host always has a lease. An unleased standalone caller can
    /// suspend execution but has no user-owned viewport to invalidate.
    pub(super) async fn begin(&mut self, ctx: &AgentCtx) -> Result<bool, DriveEnd> {
        tokio::select! {
            biased;
            () = ctx.cancel.cancelled() => return Err(DriveEnd::Cancelled),
            () = ctx.gate.wait() => {}
        }
        let next = ctx.gate.watch();
        let viewport = self.revision(ctx)?;
        let changed = self.generation.is_some()
            && (self.gate.has_changed().unwrap_or(true) || self.viewport != viewport);
        self.gate = next;
        self.viewport = viewport;
        Ok(changed)
    }

    pub(crate) fn current(&self, ctx: &AgentCtx) -> Result<bool, DriveEnd> {
        let viewport = self.revision(ctx)?;
        let paused = self.gate.borrow();
        Ok(self.generation.is_none()
            || (viewport == self.viewport && !*paused && !paused.has_changed()))
    }

    /// Never drop a driver action after dispatch. This races only reads and
    /// planning, and checks again in case the reply itself invalidated us.
    pub(super) async fn read_only<T>(
        &self,
        ctx: &AgentCtx,
        work: impl Future<Output = T>,
    ) -> Result<Option<T>, DriveEnd> {
        if !self.current(ctx)? {
            return Ok(None);
        }
        let mut gate = self.gate.clone();
        let value = tokio::select! {
            biased;
            () = ctx.cancel.cancelled() => return Err(DriveEnd::Cancelled),
            _ = gate.changed(), if self.generation.is_some() => None,
            result = work => Some(result),
        };
        Ok(if self.current(ctx)? { value } else { None })
    }
}

#[cfg(test)]
mod tests;
