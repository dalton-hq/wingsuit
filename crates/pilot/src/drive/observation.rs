//! A plan belongs to the window and viewport the model was shown. A
//! pause may end before the reply arrives, even on an identical screen.
use super::{
    AgentCtx, DriveEnd, Observed, TurnAnswer, Verb, WindowInfo, WindowSnapshot, element,
    read_window, web,
};
use std::time::Duration;
use tokio::sync::watch;
use tokio::time::{Instant, sleep};
use wingsuit_proto::screen::WindowRef;

#[derive(Clone)]
pub(crate) struct Ticket {
    win: WindowRef,
    generation: Option<u64>,
    viewport: u64,
    /// The turn was shown nothing of the window: what moves in it changes nothing.
    unseen: bool,
    gate: watch::Receiver<bool>,
}

/// How a window stands to what the model was shown of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Standing {
    /// As it was shown.
    Current,
    /// The person scrolled or worked in it meanwhile: a plan that needs nothing of the window
    /// still stands.
    Moved,
    /// The agent is or was held: nothing planned before stands.
    Held,
}

/// How long a window must be left alone before a view that kept moving is read again, and the
/// longest the agent waits for that: a moment, or longer once it said it needs that window.
const QUIET: Duration = Duration::from_millis(800);
const QUIET_SOON: Duration = Duration::from_millis(1500);
const QUIET_CAP: Duration = Duration::from_secs(20);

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
            unseen: false,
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
        self.unseen = false;
        Ok(changed)
    }

    /// This turn is shown nothing of the window, so the person working in it spoils nothing.
    pub(super) fn unseen(&mut self) {
        self.unseen = true;
    }

    pub(crate) fn current(&self, ctx: &AgentCtx) -> Result<bool, DriveEnd> {
        Ok(self.standing(ctx)? == Standing::Current)
    }

    pub(crate) fn standing(&self, ctx: &AgentCtx) -> Result<Standing, DriveEnd> {
        let viewport = self.revision(ctx)?;
        let paused = self.gate.borrow();
        Ok(if self.generation.is_none() {
            Standing::Current
        } else if *paused || paused.has_changed() {
            Standing::Held
        } else if self.unseen || viewport == self.viewport {
            Standing::Current
        } else {
            Standing::Moved
        })
    }

    /// The plan needs nothing of the window: it goes on from the view as it is now.
    pub(super) fn rebase(&mut self, ctx: &AgentCtx) -> Result<(), DriveEnd> {
        self.viewport = self.revision(ctx)?;
        Ok(())
    }

    /// Takes the window as it is now for a plan that uses nothing of the view it was shown.
    /// One that `reads` the window goes on only while the page or document of `obs` is still in it.
    /// False when it is not, or can't be told.
    pub(super) async fn follow(
        &mut self,
        ctx: &AgentCtx,
        obs: &Observed,
        reads: bool,
    ) -> Result<bool, DriveEnd> {
        if !reads {
            self.rebase(ctx)?;
            return Ok(true);
        }
        let now = read_window(ctx, &obs.snap.info, obs.page);
        let same = |now: &Result<WindowSnapshot, _>| {
            now.as_ref()
                .is_ok_and(|now| same_document(&obs.snap, now, obs.page))
        };
        Ok(self.recheck(ctx, now, same).await?.is_some())
    }

    /// Reads the window again and takes that view as shown only when `holds` accepts the read.
    pub(super) async fn recheck<T>(
        &mut self,
        ctx: &AgentCtx,
        work: impl Future<Output = T>,
        holds: impl FnOnce(&T) -> bool,
    ) -> Result<Option<T>, DriveEnd> {
        let shown = self.viewport;
        self.viewport = self.revision(ctx)?;
        let value = self.read_only(ctx, work).await?.filter(holds);
        // A rejected read leaves the plan's original view in force.
        if value.is_none() {
            self.viewport = shown;
        }
        Ok(value)
    }

    /// Waits until the person leaves the window alone: `longer` when the agent needs it. False
    /// when they never did.
    pub(super) async fn quiet(&self, ctx: &AgentCtx, longer: bool) -> Result<bool, DriveEnd> {
        let until = Instant::now() + if longer { QUIET_CAP } else { QUIET_SOON };
        let mut last = self.revision(ctx)?;
        loop {
            tokio::select! {
                biased;
                () = ctx.cancel.cancelled() => return Err(DriveEnd::Cancelled),
                () = sleep(QUIET) => {}
            }
            let now = self.revision(ctx)?;
            if now == last {
                return Ok(true);
            }
            if Instant::now() >= until {
                return Ok(false);
            }
            last = now;
        }
    }

    /// Never drop a driver action after dispatch. This races only reads and
    /// planning, and checks again in case the reply itself invalidated us.
    pub(super) async fn read_only<T>(
        &self,
        ctx: &AgentCtx,
        work: impl Future<Output = T>,
    ) -> Result<Option<T>, DriveEnd> {
        let value = self.planning(ctx, work).await?;
        Ok(if self.current(ctx)? { value } else { None })
    }

    /// [`Ticket::read_only`] for a model's plan: one made while the view moved is kept, for the
    /// caller to ask whether it needs the window ([`Ticket::standing`]).
    pub(super) async fn planning<T>(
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
        Ok(if self.standing(ctx)? == Standing::Held {
            None
        } else {
            value
        })
    }
}

/// Whether the plan only acts: it says, asks and shares nothing that was judged from the old view.
pub(super) fn only_acts(plan: &TurnAnswer) -> bool {
    !plan.actions.is_empty() && plan.answer.is_none() && plan.ask.is_none() && plan.agents.is_none()
}

/// Whether a fresh read can prove that the plan still fits.
/// Words about the view and explicit targets need no guess about where input would land.
pub(super) fn checkable(plan: &TurnAnswer) -> bool {
    plan.actions.is_empty()
        || only_acts(plan)
            && plan.actions.iter().all(|act| {
                matches!(
                    act.verb,
                    Verb::Click | Verb::Set | Verb::Select | Verb::Type
                ) && act.at.is_none()
                    && act.n.is_some()
            })
}

/// Whether a fresh read is of the same page, or of the same document in an app's own window.
pub(super) fn same_document(before: &WindowSnapshot, after: &WindowSnapshot, page: bool) -> bool {
    if before.info.win != after.info.win {
        return false;
    }
    // An app's window names its document in the title.
    if !page {
        return before.info.title == after.info.title;
    }
    let url = web::page_address(before, &before.info);
    // Two missing addresses cannot establish that this is the same page.
    url.is_some() && url == web::page_address(after, &after.info)
}

/// Whether a fresh read shows the same window and page, saying the same.
pub(super) fn same_view(shown: &Observed, now: &Observed) -> bool {
    let before = &shown.snap;
    let after = &now.snap;
    // An unchanged Send button can belong to a different message or recipient.
    same_document(before, after, shown.page)
        && before.info.other_desktop == after.info.other_desktop
        && before.info.on_screen == after.info.on_screen
        && before.digest() == after.digest()
        && shown.carets == now.carets
        && shown.hidden == now.hidden
        && shown.fronts == now.fronts
}

/// Whether a fresh read shows the same window, page and numbered targets the plan used.
pub(super) fn same_targets(plan: &TurnAnswer, shown: &Observed, now: &Observed) -> bool {
    if !same_view(shown, now) {
        return false;
    }
    // An answer can be about anything in view, so nothing may have moved.
    if plan.actions.is_empty() {
        // Where each element of a read is.
        let places =
            |obs: &Observed| -> Vec<_> { obs.snap.elements.iter().map(|e| e.frame).collect() };
        return places(shown) == places(now);
    }
    plan.actions.iter().all(|act| {
        // Coordinates and focus alone cannot identify a control after a view change.
        let Some(n) = act.n else { return false };
        // Both snapshots must contain the requested control.
        let (Some(was), Some(fresh)) = (element(shown, n), element(now, n)) else {
            return false;
        };
        // Each snapshot issues fresh driver tokens.
        let mut expected = was.clone();
        expected.token.clone_from(&fresh.token);
        expected == *fresh
    })
}

#[cfg(test)]
mod tests;
