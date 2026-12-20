//! Follow an explicit wheel event without clicking a stale coordinate.
use super::*;

pub(super) fn revision(ctx: &AgentCtx, win: &WindowInfo) -> u64 {
    ctx.leases
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .viewport(win.win)
}

pub(super) async fn refresh(
    ctx: &AgentCtx,
    win: &WindowInfo,
    intent: &Intent,
    seen: &Seen,
    prior: &Target,
) -> Option<(Seen, Target)> {
    let before = seen.snapshot()?;
    let selector = prior.selector()?;
    let old = selector.find_unique(before)?;
    if old.label.trim().is_empty() || !edit::leased(ctx, win.win) {
        return None;
    }
    let next = snapshot(ctx, win.win, intent).await.ok()?;
    let el = selector.find_unique(&next)?;
    let (x, y) = el.frame.center();
    if next.info.win != win.win
        || next.info.bundle_id != before.info.bundle_id
        || next.info.title != before.info.title
        || !next.info.on_screen
        || sysprompt::asks_to_allow(&next)
        || !edit::leased(ctx, win.win)
        || el.token.is_empty()
        || !el.enabled
        || verify::is_secure(el)
        || old.value != el.value
        || el.frame.area() <= 0.
        || !next.info.frame.contains(x, y)
        || (browser_window(ctx, win)
            && !crate::web::https_address(before, win)
                .is_some_and(|url| crate::web::https_address(&next, win) == Some(url)))
    {
        return None;
    }
    let updated = Target::element(prior.n, win.win, el);
    let current = Seen::Window {
        list: build_list(ctx, &next, intent),
        snap: next,
        menus: Menus::default(),
    };
    Some((current, updated))
}
