use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use wingsuit_pilot::confirm::{ConfirmOutcome, countdown};

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

#[tokio::test(start_paused = true)]
async fn proceeds_after_total() {
    let start = Instant::now();
    let out = countdown(ms(3000), ms(100), CancellationToken::new(), |_| {}).await;
    assert_eq!(out, ConfirmOutcome::Proceed);
    assert_eq!(start.elapsed(), ms(3000));
}

#[tokio::test(start_paused = true)]
async fn cancel_at_2900ms_cancels() {
    let cancel = CancellationToken::new();
    let start = Instant::now();
    let task = tokio::spawn(countdown(ms(3000), ms(100), cancel.clone(), |_| {}));
    tokio::time::sleep(ms(2900)).await;
    cancel.cancel();
    assert_eq!(task.await.unwrap(), ConfirmOutcome::Cancelled);
    assert!(
        start.elapsed() < ms(2910),
        "cancel took effect at {:?}",
        start.elapsed()
    );
}

#[tokio::test(start_paused = true)]
async fn pre_cancelled_never_ticks_or_waits() {
    let cancel = CancellationToken::new();
    cancel.cancel();
    let start = Instant::now();
    let ticks = Arc::new(Mutex::new(Vec::new()));
    let t = ticks.clone();
    let out = countdown(ms(3000), ms(100), cancel, move |r| {
        t.lock().unwrap().push(r)
    })
    .await;
    assert_eq!(out, ConfirmOutcome::Cancelled);
    assert_eq!(start.elapsed(), ms(0));
    assert!(ticks.lock().unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn ticks_count_down() {
    let ticks = Arc::new(Mutex::new(Vec::new()));
    let t = ticks.clone();
    let out = countdown(ms(3000), ms(1000), CancellationToken::new(), move |r| {
        t.lock().unwrap().push(r)
    })
    .await;
    assert_eq!(out, ConfirmOutcome::Proceed);
    assert_eq!(*ticks.lock().unwrap(), vec![3000, 2000, 1000, 0]);
}

#[tokio::test(start_paused = true)]
async fn last_tick_is_shortened_to_fit() {
    let ticks = Arc::new(Mutex::new(Vec::new()));
    let t = ticks.clone();
    let start = Instant::now();
    countdown(ms(2500), ms(1000), CancellationToken::new(), move |r| {
        t.lock().unwrap().push(r)
    })
    .await;
    assert_eq!(*ticks.lock().unwrap(), vec![2500, 1500, 500, 0]);
    assert_eq!(start.elapsed(), ms(2500));
}

#[tokio::test(start_paused = true)]
async fn ticks_stop_after_cancel() {
    let cancel = CancellationToken::new();
    let ticks = Arc::new(Mutex::new(Vec::new()));
    let t = ticks.clone();
    let task = tokio::spawn(countdown(ms(3000), ms(1000), cancel.clone(), move |r| {
        t.lock().unwrap().push(r)
    }));
    tokio::time::sleep(ms(1500)).await;
    cancel.cancel();
    assert_eq!(task.await.unwrap(), ConfirmOutcome::Cancelled);
    assert_eq!(*ticks.lock().unwrap(), vec![3000, 2000]);
}

#[tokio::test(start_paused = true)]
async fn zero_tick_does_not_spin() {
    let out = countdown(ms(50), ms(0), CancellationToken::new(), |_| {}).await;
    assert_eq!(out, ConfirmOutcome::Proceed);
}
