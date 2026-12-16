//! Menu reads against real apps, read-only. `#[ignore]`: run by hand with
//! `cargo test -p wingsuit-hands --test menu_live -- --ignored --nocapture`.
//! Needs Accessibility for the process running the test; never prompts for it.

#![cfg(target_os = "macos")]

use std::process::Command;
use std::time::{Duration, Instant};

use wingsuit_hands::ax;
use wingsuit_hands::cua::{MENU_AX_TIMEOUT, MENU_BUDGET};

fn pid_of(name: &str) -> Option<i32> {
    let out = Command::new("pgrep").args(["-x", name]).output().ok()?;
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .next()?
        .trim()
        .parse()
        .ok()
}

fn front() -> String {
    let asn = Command::new("lsappinfo").arg("front").output().unwrap();
    let asn = String::from_utf8_lossy(&asn.stdout).trim().to_string();
    let name = Command::new("lsappinfo")
        .args(["info", "-only", "name", &asn])
        .output()
        .unwrap();
    String::from_utf8_lossy(&name.stdout).trim().to_string()
}

fn read(app: &str) -> Option<wingsuit_hands::menu::MenuRead> {
    let Some(pid) = pid_of(app) else {
        println!("{app} is not running: skipped");
        return None;
    };
    let before = front();
    let t = Instant::now();
    let read = ax::read_menus(pid, MENU_AX_TIMEOUT, MENU_BUDGET).expect("menu read");
    let took = t.elapsed();
    println!(
        "{app}: {} commands in {} ms (complete: {})",
        read.commands.len(),
        took.as_millis(),
        read.complete
    );
    for c in &read.commands {
        println!(
            "  {}{}{}",
            c.path.join(" › "),
            if c.enabled { "" } else { " (disabled)" },
            c.shortcut
                .as_deref()
                .map(|s| format!("  [{s}]"))
                .unwrap_or_default()
        );
    }
    for (t, f) in &read.titles {
        println!("  title {t:?} at ({}, {}) {}x{}", f.x, f.y, f.w, f.h);
    }
    assert_eq!(
        front(),
        before,
        "a menu read never changes the frontmost app"
    );
    assert!(took < MENU_BUDGET + Duration::from_millis(300));
    Some(read)
}

#[test]
#[ignore = "reads a real app's menus"]
fn finder_menus() {
    let read = read("Finder").unwrap();
    assert!(
        read.commands
            .iter()
            .any(|c| c.path == ["File", "New Finder Window"])
    );
}

#[test]
#[ignore = "reads a real app's menus"]
fn spotify_menus() {
    if let Some(read) = read("Spotify") {
        assert!(read.commands.iter().any(|c| c.path[0] == "Playback"));
    }
}
