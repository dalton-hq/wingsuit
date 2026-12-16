//! The core leaves with its parent: a shell that is killed takes its core (and so the driver
//! daemon) with it. The "parent alive?" probe is injected; no process is touched.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tokio::time::{Instant, timeout};
use wingsuit_core::parent::{self, PARENT_POLL};

#[tokio::test(start_paused = true)]
async fn waits_while_the_parent_lives_and_ends_within_a_second_of_its_exit() {
    let alive = Arc::new(AtomicBool::new(true));
    let probe = alive.clone();
    let mut gone = Box::pin(parent::gone(move || probe.load(Ordering::SeqCst)));
    assert!(timeout(Duration::from_secs(60), &mut gone).await.is_err());

    alive.store(false, Ordering::SeqCst);
    let left = Instant::now();
    timeout(Duration::from_secs(5), gone)
        .await
        .expect("the parent is gone");
    assert!(left.elapsed() <= PARENT_POLL, "{:?}", left.elapsed());
    assert!(PARENT_POLL <= Duration::from_secs(1));
}

#[test]
fn a_parent_that_exits_hands_the_process_to_someone_else() {
    assert!(parent::is_same_parent(500, 500));
    // Adopted by launchd, or by a subreaper.
    assert!(!parent::is_same_parent(500, 1));
    assert!(!parent::is_same_parent(500, 77));
    // Started by launchd itself: there is no parent to leave with.
    assert!(parent::is_same_parent(1, 1));
}
