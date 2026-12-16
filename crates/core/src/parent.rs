//! Leaving with the parent. The shell starts the core, and a shell that is killed cannot stop
//! it: the core notices for itself and shuts down as for `SIGTERM`, which stops the driver.

use std::time::Duration;

use tokio::time::sleep;

/// How often the parent is looked for.
pub const PARENT_POLL: Duration = Duration::from_millis(500);

/// Whether the process that started this one (`started_under`) is still its parent (`now`).
/// A process launchd started itself (parent 1) has none to leave with.
pub fn is_same_parent(started_under: u32, now: u32) -> bool {
    started_under <= 1 || now == started_under
}

/// The real probe. Make it early: a parent that has already exited is not seen afterwards.
pub fn alive_probe() -> impl FnMut() -> bool {
    let started_under = std::os::unix::process::parent_id();
    move || is_same_parent(started_under, std::os::unix::process::parent_id())
}

/// Resolves once `alive` says the parent is gone.
pub async fn gone(mut alive: impl FnMut() -> bool) {
    while alive() {
        sleep(PARENT_POLL).await;
    }
}
