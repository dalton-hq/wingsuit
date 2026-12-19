//! Finish the task, don't ask: vision before any ask, sparse windows read with OCR, asking only
//! as the true last resort, "open X" that succeeds when X runs, and plans that go on past a
//! step that asked.
//!
//! Every test runs on paused tokio time with the fakes: no real app, mic, model or network.

mod common;

// ---------------------------------------------------------------- ruling 1: vision before an ask

// ---------------------------------------------------------------- ruling 2: sparse windows

#[test]
fn poor_accessibility_apps_are_listed_in_one_place() {
    use wingsuit_eyes::sparse::{SPARSE_BELOW, poor_ax};
    assert_eq!(SPARSE_BELOW, 25);
    for bundle in [
        "com.spotify.client",
        "com.tinyspeck.slackmacgap",
        "com.hnc.Discord",
        "com.microsoft.VSCode",
        "notion.id",
    ] {
        assert!(poor_ax(bundle), "{bundle}");
    }
    assert!(!poor_ax("com.apple.mail"));
}

// ---------------------------------------------------------------- ruling 4: open X

// ---------------------------------------------------------------- ruling 5: plans keep going
