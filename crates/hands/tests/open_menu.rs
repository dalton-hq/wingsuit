//! Reads a real menu open on screen. It shows one of its own for a moment, in no app of the
//! person's: `cargo test -p wingsuit-hands --test open_menu -- --ignored`.
#![cfg(target_os = "macos")]

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Opens a menu of three options with a separator, and leaves when it closes.
const MENU: &str = r#"
ObjC.import('AppKit');
$.NSApplication.sharedApplication.setActivationPolicy($.NSApplicationActivationPolicyAccessory);
$.NSApplication.sharedApplication.finishLaunching;
const menu = $.NSMenu.alloc.initWithTitle('');
for (const t of ['Morning', 'Afternoon', '', 'Evening'])
  menu.addItem(t ? $.NSMenuItem.alloc.initWithTitleActionKeyEquivalent(t, null, '')
                 : $.NSMenuItem.separatorItem);
menu.popUpMenuPositioningItemAtLocationInView($(), $.NSMakePoint(40, 200), $());
"#;

#[test]
#[ignore = "shows a menu on the real screen for a moment"]
fn an_open_menu_is_read_and_closed() {
    let mut app = Command::new("/usr/bin/osascript")
        .args(["-l", "JavaScript", "-e", MENU])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let take = |wait| {
        wingsuit_hands::ax::open_menu::take(app.id() as i32, wait, Duration::from_millis(250))
    };
    let titles = take(Duration::from_secs(5));
    let started = Instant::now();
    while app.try_wait().unwrap().is_none() && started.elapsed() < Duration::from_secs(3) {
        std::thread::sleep(Duration::from_millis(20));
    }
    let closed = app.try_wait().unwrap().is_some();
    let _ = app.kill();
    assert_eq!(titles, ["Morning", "Afternoon", "Evening"]);
    assert!(closed, "reading the menu left it open");
}
