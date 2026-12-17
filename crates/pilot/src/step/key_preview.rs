//! A verified insertion can double as the observation for the next ghost
//! cursor. It never replaces the independent read after the cursor glide.
use super::*;

/// Owned by one group of key presses. The caller constructs this only
/// after checking the exact insertion and consumes it on the next attempt.
pub(crate) struct KeyPreview {
    snap: WindowSnapshot,
    session: String,
    revision: u64,
    gate: tokio::sync::watch::Receiver<bool>,
    received: Instant,
}

impl KeyPreview {
    pub(crate) fn new(ctx: &AgentCtx, win: &WindowInfo, snap: &WindowSnapshot) -> Self {
        Self {
            snap: snap.clone(),
            session: ctx.session.clone(),
            revision: viewport::revision(ctx, win),
            gate: ctx.gate.watch(),
            received: Instant::now(),
        }
    }

    /// A delayed or mismatched receipt gets the normal preview read.
    /// Bind the same unique one-character button, URL, frame and input
    /// state required by the final check. Never shortcut a submit or text.
    pub(super) fn into_snapshot(
        self,
        ctx: &AgentCtx,
        win: &WindowInfo,
        intent: &Intent,
        forced: &Forced,
        revision: u64,
    ) -> Option<WindowSnapshot> {
        let Aim::Link(request @ link::Request::Bound { siblings, .. }) = &forced.aim else {
            return None;
        };
        let key = intent.text.trim();
        if !forced.drive
            || forced.action != ActionKind::Click
            || forced.risk.is_some()
            || intent.phase != Phase::EndOfTurn
            || intent.dictation.is_some()
            || intent.keys.is_some()
            || key.len() != 1
            || !key.as_bytes()[0].is_ascii_alphanumeric()
            || siblings.len() != 1
            || self.session != ctx.session
            || self.snap.info != *win
            || self.revision != revision
            || self.received.elapsed() >= Duration::from_millis(100)
            || self.gate.has_changed().ok()?
            || *self.gate.borrow()
            || !edit::leased(ctx, win.win)
            || !ctx.typed_secrets().is_empty()
        {
            return None;
        }
        let button = request.target(&self.snap, win)?;
        (button.role == "AXButton"
            && button.label.trim() == key
            && !verify::is_secure(button)
            && !risk::rule_floor(&button.label, None))
        .then_some(self.snap)
    }
}
