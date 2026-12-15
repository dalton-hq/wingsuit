use std::time::Duration;

use wingsuit_pilot::gate::PauseGate;

#[tokio::test(start_paused = true)]
async fn wait_blocks_until_resume() {
    let gate = PauseGate::new();
    gate.pause();
    assert!(gate.is_paused());
    let waiter = {
        let g = gate.clone();
        tokio::spawn(async move { g.wait().await })
    };
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert!(!waiter.is_finished(), "wait must block while paused");
    gate.resume();
    assert!(!gate.is_paused());
    tokio::time::timeout(Duration::from_secs(1), waiter)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test(start_paused = true)]
async fn wait_immediate_when_running() {
    let gate = PauseGate::new();
    assert!(!gate.is_paused());
    tokio::time::timeout(Duration::from_millis(1), gate.wait())
        .await
        .unwrap();
}

#[tokio::test(start_paused = true)]
async fn clones_share_state_and_release_every_waiter() {
    let gate = PauseGate::new();
    let other = gate.clone();
    other.pause();
    assert!(gate.is_paused());
    let waiters: Vec<_> = (0..3)
        .map(|_| {
            let g = gate.clone();
            tokio::spawn(async move { g.wait().await })
        })
        .collect();
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(waiters.iter().all(|w| !w.is_finished()));
    other.resume();
    for w in waiters {
        tokio::time::timeout(Duration::from_secs(1), w)
            .await
            .unwrap()
            .unwrap();
    }
}

#[tokio::test(start_paused = true)]
async fn pause_resume_pause_blocks_again() {
    let gate = PauseGate::new();
    gate.pause();
    gate.resume();
    gate.pause();
    assert!(
        tokio::time::timeout(Duration::from_secs(1), gate.wait())
            .await
            .is_err()
    );
}

#[tokio::test(start_paused = true)]
async fn wait_paused_returns_once_paused() {
    let gate = PauseGate::new();
    let waiter = {
        let g = gate.clone();
        tokio::spawn(async move { g.wait_paused().await })
    };
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert!(!waiter.is_finished(), "running: keeps waiting");
    gate.pause();
    tokio::time::timeout(Duration::from_millis(1), waiter)
        .await
        .unwrap()
        .unwrap();
    // Already paused: returns at once.
    tokio::time::timeout(Duration::from_millis(1), gate.wait_paused())
        .await
        .unwrap();
}
