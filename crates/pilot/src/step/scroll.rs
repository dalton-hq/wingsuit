//! Local, single-step wheel commands. No guessing a direction, app or pane.
use super::{AgentCtx, Target, browser_window, sysprompt, verify};
use wingsuit_proto::screen::{Element, WindowInfo, WindowSnapshot};

/// Direction alone cannot attribute a movement to a wheel with a lost
/// receipt. Keep the same native view, lease and uninterrupted interval from
/// before sampling the initial position through the final read.
pub(super) struct ReceiptGuard {
    gate: tokio::sync::watch::Receiver<bool>,
    lease: u64,
    revision: u64,
}

impl ReceiptGuard {
    pub(super) fn watch(ctx: &AgentCtx, win: &WindowInfo) -> Option<Self> {
        if browser_window(ctx, win) || win.title.is_empty() || !sysprompt::usable(win) {
            return None;
        }
        let gate = ctx.gate.watch();
        if *gate.borrow() {
            return None;
        }
        let leases = ctx.leases.lock().unwrap_or_else(|e| e.into_inner());
        if leases.holder(win.win).as_deref() != Some(ctx.name.as_str()) {
            return None;
        }
        Some(Self {
            gate,
            lease: leases.generation(win.win)?,
            revision: leases.viewport(win.win),
        })
    }

    pub(super) fn intact(&self, ctx: &AgentCtx, win: &WindowInfo) -> bool {
        let leases = ctx.leases.lock().unwrap_or_else(|e| e.into_inner());
        let paused = self.gate.borrow();
        !ctx.cancel.is_cancelled()
            && !*paused
            && !paused.has_changed()
            && leases.holder(win.win).as_deref() == Some(ctx.name.as_str())
            && leases.generation(win.win) == Some(self.lease)
            && leases.viewport(win.win) == self.revision
    }
}

/// A fresh session changes element tokens, and a tall text body can slide
/// vertically when scrolled. Rebind locally without using a token for input.
pub(super) fn same_view(
    win: &WindowInfo,
    before: &WindowSnapshot,
    after: &WindowSnapshot,
    sent: &Target,
) -> bool {
    fn view<'a>(win: &WindowInfo, snap: &'a WindowSnapshot) -> Option<&'a Element> {
        let picked = target(win, snap)?.element?;
        let mut matches = snap.elements.iter().filter(|e| e.token == picked.token);
        let el = matches.next()?;
        (matches.next().is_none()
            && matches!(el.role.as_str(), "AXTextArea" | "AXScrollArea")
            && !el.path.split('/').any(|part| part == "AXWebArea"))
        .then_some(el)
    }
    let (Some(old), Some(new), Some(sent)) =
        (view(win, before), view(win, after), sent.element.as_ref())
    else {
        return false;
    };
    old.token == sent.token
        && before.t_ns < after.t_ns
        && before.info.frame == after.info.frame
        && old.role == new.role
        && old.path == new.path
        && old.label == new.label
        && old.value == new.value
        && old.frame.x == new.frame.x
        && old.frame.w == new.frame.w
        && old.frame.h == new.frame.h
        && (old.role == "AXTextArea" || old.frame.y == new.frame.y)
}

/// Scrollable content only. A toolbar, nested web frame or arbitrary button is
/// never a substitute for the document, even if it is the only visible control.
pub(super) fn target(win: &WindowInfo, snap: &WindowSnapshot) -> Option<Target> {
    if win.win != snap.info.win
        || win.bundle_id != snap.info.bundle_id
        || win.title != snap.info.title
        || !sysprompt::usable(&snap.info)
    {
        return None;
    }
    let usable = |el: &&Element| {
        // A long AXTextArea's centre can be many screens away. Only the visible
        // intersection needs room for a preview. The action uses its AX token.
        let f = el.frame;
        let w = snap.info.frame;
        let width = (f.x + f.w).min(w.x + w.w) - f.x.max(w.x);
        let height = (f.y + f.h).min(w.y + w.h) - f.y.max(w.y);
        matches!(
            el.role.as_str(),
            "AXScrollArea" | "AXWebArea" | "AXTextArea" | "AXList" | "AXTable" | "AXOutline"
        ) && el.enabled
            && !verify::is_secure(el)
            && !el.token.is_empty()
            && [f.x, f.y, f.w, f.h].into_iter().all(f64::is_finite)
            && width >= 8.
            && height >= 8.
            && !el
                .path
                .split('/')
                .any(|p| matches!(p, "AXToolbar" | "AXMenuBar"))
            && el.path.split('/').filter(|p| *p == "AXWebArea").count() <= 1
    };
    let mut candidates: Vec<_> = snap.elements.iter().filter(usable).collect();
    // A browser's sidebar may be a scroll area too. Prefer an explicit document
    // and its own controls over unrelated browser chrome.
    if candidates.iter().any(|el| el.role == "AXWebArea") {
        candidates
            .retain(|el| el.role == "AXWebArea" || el.path.split('/').any(|p| p == "AXWebArea"));
    }
    let focused: Vec<_> = candidates.iter().copied().filter(|el| el.focused).collect();
    let areas: Vec<_> = candidates
        .iter()
        .copied()
        .filter(|el| el.role == "AXScrollArea")
        .collect();
    let picked = match (focused.as_slice(), areas.as_slice(), candidates.as_slice()) {
        ([el], _, _) | ([], [el], _) | ([], [], [el]) => *el,
        _ => return None,
    };
    Some(Target::element(win.win, picked))
}
