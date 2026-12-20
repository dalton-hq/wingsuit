//! Reads this Mac's own list of browsers from LaunchServices: no app is launched or asked.
//! `cargo test -p wingsuit-hands --test web_apps_live -- --ignored --nocapture`.
#![cfg(target_os = "macos")]

#[test]
#[ignore = "reads this Mac's LaunchServices database"]
fn this_mac_lists_its_browsers_and_its_default_one() {
    let handlers = wingsuit_hands::ax::web_handlers();
    let default = wingsuit_hands::web_apps::default_app();
    println!(
        "{} apps open web links; default: {default:?}",
        handlers.len()
    );
    assert!(!handlers.is_empty());
    assert!(default.is_some());
}
