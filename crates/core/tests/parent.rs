//! The core leaves with its parent: a shell that is killed takes its core (and so the driver
//! daemon) with it. The kernel reports the exit, so the core never wakes up to look.

use std::process::{Command, Stdio};
use std::time::Duration;

use tokio::time::timeout;
use wingsuit_core::parent;

/// A process that stays until it is killed.
fn stand_in() -> std::process::Child {
    Command::new("/bin/cat")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap()
}

#[tokio::test]
async fn waits_while_the_parent_lives_and_ends_when_it_exits() {
    let mut shell = stand_in();
    let mut gone = Box::pin(parent::exited(shell.id()));
    assert!(
        timeout(Duration::from_millis(200), &mut gone)
            .await
            .is_err(),
        "still running"
    );
    shell.kill().unwrap();
    timeout(Duration::from_secs(5), gone)
        .await
        .expect("the exit is reported, even before anyone reaps the process");
    shell.wait().unwrap();
}

#[tokio::test]
async fn a_parent_that_already_exited_is_noticed() {
    let mut shell = stand_in();
    let pid = shell.id();
    shell.kill().unwrap();
    shell.wait().unwrap();
    timeout(Duration::from_secs(5), parent::exited(pid))
        .await
        .expect("it is gone");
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
