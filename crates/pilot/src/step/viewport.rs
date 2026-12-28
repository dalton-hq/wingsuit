//! Follow an explicit wheel event without clicking a stale coordinate.
use super::*;

pub(super) fn revision(ctx: &AgentCtx, win: &WindowInfo) -> u64 {
    ctx.leases
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .viewport(win.win)
}

/// The person's clicks and keys in `win` so far: unlike a scroll, each can put another page there.
pub(super) fn uses(ctx: &AgentCtx, win: &WindowInfo) -> u64 {
    ctx.leases
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .uses(win.win)
}

pub(super) async fn refresh(
    ctx: &AgentCtx,
    win: &WindowInfo,
    intent: &Intent,
    seen: Option<&WindowSnapshot>,
    prior: &Target,
) -> Option<(WindowSnapshot, Target)> {
    let before = seen?;
    let selector = prior.selector()?;
    let old = selector.find_unique(before)?;
    if old.label.trim().is_empty() || !edit::leased(ctx, win.win) {
        return None;
    }
    let next = read_snapshot(ctx, win.win, intent, false).await.ok()?;
    let el = selector.find_unique(&next)?;
    let (x, y) = el.frame.center();
    if next.info.win != win.win
        || next.info.bundle_id != before.info.bundle_id
        || next.info.title != before.info.title
        || !next.info.workable()
        || !edit::leased(ctx, win.win)
        || el.token.is_empty()
        || !el.enabled
        || verify::is_secure(el)
        || old.value != el.value
        || el.frame.area() <= 0.
        || !next.info.frame.contains(x, y)
        || (browser_window(ctx, win)
            && !crate::web::page_address(before, win)
                .is_some_and(|url| crate::web::page_address(&next, win) == Some(url)))
    {
        return None;
    }
    let updated = Target::element(win.win, el);
    Some((next, updated))
}
