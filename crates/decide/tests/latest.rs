//! LatestWins: newest submission wins, at most one future in flight.

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use wingsuit_decide::DecideError;
use wingsuit_decide::latest::LatestWins;

/// Tracks how many futures run at once and which ones ran.
#[derive(Default)]
struct Probe {
    now: AtomicUsize,
    max: AtomicUsize,
    ran: Mutex<Vec<u32>>,
}

impl Probe {
    fn job(self: &Arc<Self>, id: u32, ms: u64) -> impl Future<Output = u32> + Send + 'static {
        let probe = self.clone();
        async move {
            let n = probe.now.fetch_add(1, Ordering::SeqCst) + 1;
            probe.max.fetch_max(n, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(ms)).await;
            probe.now.fetch_sub(1, Ordering::SeqCst);
            probe.ran.lock().unwrap().push(id);
            id
        }
    }

    fn ran(&self) -> Vec<u32> {
        self.ran.lock().unwrap().clone()
    }
}

#[tokio::test]
async fn second_submit_supersedes_first() {
    let lw = LatestWins::new();
    let probe = Arc::new(Probe::default());
    let first = lw.submit(probe.job(1, 50));
    let second = lw.submit(probe.job(2, 10));
    assert!(first.await.is_err());
    assert_eq!(second.await, Ok(2));
    // The first was left to finish; its result was dropped.
    assert_eq!(probe.ran(), vec![1, 2]);
}

#[tokio::test]
async fn never_two_in_flight() {
    let lw = LatestWins::new();
    let probe = Arc::new(Probe::default());
    let r1 = lw.submit(probe.job(1, 50));
    let r2 = lw.submit(probe.job(2, 50));
    let r3 = lw.submit(probe.job(3, 50));
    assert!(r1.await.is_err());
    assert!(r2.await.is_err());
    assert_eq!(r3.await, Ok(3));
    assert_eq!(probe.max.load(Ordering::SeqCst), 1);
    assert_eq!(probe.ran(), vec![1, 3], "the second never runs");
}

#[tokio::test]
async fn superseded_receiver_errors_before_the_running_future_ends() {
    let lw = LatestWins::new();
    let probe = Arc::new(Probe::default());
    let first = lw.submit(probe.job(1, 300));
    let _second = lw.submit(probe.job(2, 10));
    let got = tokio::time::timeout(Duration::from_millis(100), first).await;
    assert!(matches!(got, Ok(Err(_))), "{got:?}");
}

#[tokio::test(start_paused = true)]
async fn cancel_drops_queued_and_errors_receivers() {
    let lw = LatestWins::new();
    let probe = Arc::new(Probe::default());
    let r1 = lw.submit(probe.job(1, 50));
    let r2 = lw.submit(probe.job(2, 10));
    lw.cancel();
    assert!(r1.await.is_err());
    assert!(r2.await.is_err());

    // The running future finishes (its 50 ms timer fires on the paused clock); the queued
    // one never runs.
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(probe.ran(), vec![1]);

    // Still usable afterwards.
    assert_eq!(lw.submit(probe.job(3, 10)).await, Ok(3));
    assert_eq!(probe.ran(), vec![1, 3]);
}

#[tokio::test]
async fn idle_submit_starts_at_once() {
    let lw = LatestWins::new();
    assert_eq!(lw.submit(async { 1 }).await, Ok(1));
    assert_eq!(lw.submit(async { 2 }).await, Ok(2));
}

#[tokio::test]
async fn panicking_future_does_not_wedge() {
    let lw = LatestWins::<u32>::new();
    let r = lw.submit(async { panic!("boom") });
    assert!(r.await.is_err());
    assert_eq!(lw.submit(async { 5 }).await, Ok(5));
}

#[tokio::test]
async fn superseded_maps_to_cancelled() {
    let lw = LatestWins::new();
    let probe = Arc::new(Probe::default());
    let first = lw.submit(probe.job(1, 20));
    let _second = lw.submit(probe.job(2, 10));
    let err: DecideError = first.await.unwrap_err().into();
    assert_eq!(err, DecideError::Cancelled);
}
