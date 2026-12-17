//! A background Save can be delivered without an actionable driver receipt.
//! Only an exact persisted file and a fresh read of the leased editor can
//! prove it in that case. Never repeat the shortcut or log a file URL.

use super::{AgentCtx, WindowRef, WindowSnapshot, body, saved};
use crate::files::{InvoiceFolder, invoice::local_path};
use std::time::Duration;
use tokio::time::{sleep, timeout};

/// Pin the original lease and pause generation through asynchronous reads,
/// including work on the file thread. The same agent can regain a window
/// after an interruption, but that does not restore this verification.
pub(super) fn guard(
    ctx: &AgentCtx,
    win: WindowRef,
) -> Option<impl Fn() -> bool + Clone + Send + 'static> {
    let (cancel, gate) = (ctx.cancel.clone(), ctx.gate.watch());
    let (leases, owner) = (ctx.leases.clone(), ctx.name.clone());
    let generation = leases.lock().ok()?.generation(win)?;
    let held = move || {
        leases.lock().is_ok_and(|book| {
            let paused = gate.borrow();
            !cancel.is_cancelled()
                && !*paused
                && !paused.has_changed()
                && book.generation(win) == Some(generation)
                && book.holder(win).as_ref() == Some(&owner)
        })
    };
    held().then_some(held)
}

pub(crate) async fn persisted(
    ctx: &AgentCtx,
    before: &WindowSnapshot,
    url: &str,
) -> Option<WindowSnapshot> {
    let path = local_path(url)?;
    let win = &before.info;
    if url.ends_with('/')
        || path.file_name()?.to_str()? != win.title
        || !ctx.cfg.blackout_list().allows(&win.bundle_id)
    {
        return None;
    }
    let expected = body(before)?.value.as_ref()?;
    let allowed = guard(ctx, win.win)?;
    let prove = async {
        // A Save may be acknowledged while TextEdit is still replacing
        // the file. Reject an observed change immediately. Missing metadata
        // never authorizes a disk read, even for a same-named document.
        let observed = ctx.driver.document_url(win).await;
        if observed.as_deref().is_some_and(|current| current != url) || !allowed() {
            return None;
        }
        // Let publication settle before the first file lookup. The file
        // checker still fails closed on an unsafe path or unstable identity.
        // Only stable, different bytes can trigger a later file comparison.
        for delay in [60, 100, 200] {
            sleep(Duration::from_millis(delay)).await;
            if !allowed() || ctx.driver.document_url(win).await? != url || !allowed() {
                return None;
            }
            if InvoiceFolder::saved_text(path.clone(), expected.clone(), allowed.clone()).await? {
                if !allowed() {
                    return None;
                }
                let after = saved(ctx, before, Some(url)).await?;
                return allowed().then_some(after);
            }
        }
        None
    };
    tokio::select! {
        biased;
        () = ctx.cancel.cancelled() => None,
        result = timeout(Duration::from_millis(850), prove) => result.ok().flatten(),
    }
}
