//! Reads the text of a page open in a real browser, without touching it:
//! `PAGE=<pid>,<window id>,<url> cargo test -p wingsuit-hands --test page_text_live -- --ignored --nocapture`.
#![cfg(target_os = "macos")]

use wingsuit_hands::ax;
use wingsuit_proto::screen::WindowRef;

#[test]
#[ignore = "reads a page open in a real browser, named in PAGE"]
fn a_page_is_read_whole_and_laid_out() {
    let page = std::env::var("PAGE").expect("PAGE=<pid>,<window id>,<url>");
    let mut parts = page.splitn(3, ',');
    let mut next = || parts.next().expect("PAGE=<pid>,<window id>,<url>");
    let win = WindowRef {
        pid: next().parse().unwrap(),
        window_id: next().parse().unwrap(),
    };
    let url = next();
    let kept = ax::LaidOut::default();
    for _ in 0..2 {
        let started = std::time::Instant::now();
        let text = ax::page_text(win, url, &kept).expect("the page's text");
        println!(
            "{} characters in {:?}",
            text.chars().count(),
            started.elapsed()
        );
        if std::env::var("SHOW").is_ok() {
            println!("{text}");
        }
    }
}
