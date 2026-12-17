//! WindowServer reads against the real desktop, read-only. `#[ignore]`: run by hand with
//! `cargo test -p wingsuit-hands --test window_server_live -- --ignored --nocapture`.

#![cfg(target_os = "macos")]

/// The driver leaves windows nobody can see out of "on screen" only while WindowServer's list
/// reads. Unreadable, transparent helpers (Dia's 0x0 window, the title-bar strip of an app in
/// full screen) become an app's front window again, and the loop reads 0 elements.
#[test]
#[ignore = "reads WindowServer's window list"]
fn the_windows_nobody_can_see_are_readable() {
    let unseen =
        wingsuit_hands::ax::unseen_windows().expect("WindowServer's window list is unreadable");
    eprintln!("on screen but unseen: {unseen:?}");
}
