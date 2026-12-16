//! The `menu_name` rule: words that name exactly one enabled menu command pick it with no model
//! call. Pinned as a table.

use wingsuit_pilot::menu::{menu_by_rule, menu_risky, normalize};
use wingsuit_proto::screen::MenuCommand;

fn cmd(path: &[&str], enabled: bool) -> MenuCommand {
    MenuCommand {
        path: path.iter().map(|s| s.to_string()).collect(),
        enabled,
        shortcut: None,
    }
}

/// A menu bar with a little of everything: Spotify's Playback, a notes app's File, Edit, View.
fn menus() -> Vec<MenuCommand> {
    vec![
        cmd(&["Spotify", "Quit Spotify"], true),
        cmd(&["File", "New Note"], true),
        cmd(&["File", "New Tab"], true),
        cmd(&["File", "Close"], true),
        cmd(&["Edit", "Undo"], true),
        cmd(&["Edit", "Redo"], false),
        cmd(&["Edit", "Find…"], true),
        cmd(&["View", "Zoom In"], true),
        cmd(&["View", "Zoom Out"], true),
        cmd(&["Playback", "Play"], true),
        cmd(&["Playback", "Next"], true),
        cmd(&["Playback", "Previous"], true),
        cmd(&["Playback", "Shuffle"], false),
        // The same title in two menus: never by rule.
        cmd(&["File", "Export"], true),
        cmd(&["Share", "Export"], true),
    ]
}

fn picked(said: &str) -> Option<Vec<String>> {
    menu_by_rule(&menus(), said).map(|c| c.path.clone())
}

fn p(path: &[&str]) -> Option<Vec<String>> {
    Some(path.iter().map(|s| s.to_string()).collect())
}

#[test]
fn words_that_name_one_enabled_command_pick_it() {
    let table: &[(&str, Option<Vec<String>>)] = &[
        ("play", p(&["Playback", "Play"])),
        ("Play.", p(&["Playback", "Play"])),
        ("please play", p(&["Playback", "Play"])),
        ("can you play for me", p(&["Playback", "Play"])),
        ("hey, just play now", p(&["Playback", "Play"])),
        ("go ahead and play", p(&["Playback", "Play"])),
        ("next", p(&["Playback", "Next"])),
        ("next song", p(&["Playback", "Next"])),
        ("next track", p(&["Playback", "Next"])),
        ("skip this song", p(&["Playback", "Next"])),
        ("skip", p(&["Playback", "Next"])),
        ("previous song", p(&["Playback", "Previous"])),
        ("new note", p(&["File", "New Note"])),
        ("a new note please", p(&["File", "New Note"])),
        ("new tab", p(&["File", "New Tab"])),
        ("undo", p(&["Edit", "Undo"])),
        ("undo that", p(&["Edit", "Undo"])),
        ("find", p(&["Edit", "Find…"])),
        ("zoom in", p(&["View", "Zoom In"])),
        ("zoom out", p(&["View", "Zoom Out"])),
        // Disabled: never.
        ("redo", None),
        ("shuffle", None),
        // Two menus hold it: the models decide.
        ("export", None),
        // Not a whole title, or more than one: no rule.
        ("zoom", None),
        ("new", None),
        ("play the next song", None),
        ("play despacito", None),
        ("", None),
        ("please", None),
    ];
    for (said, want) in table {
        assert_eq!(&picked(said), want, "{said:?}");
    }
}

/// QA 2026-12-16 (s12): volume said like a teammate names the volume item, so no model is
/// asked. Live, the picker timed out choosing among the screen's 41 texts.
#[test]
fn volume_words_pick_the_volume_item_by_rule() {
    let mut m = menus();
    m.push(cmd(&["Playback", "Volume Up"], true));
    m.push(cmd(&["Playback", "Volume Down"], true));
    let got = |said: &str| menu_by_rule(&m, said).map(|c| c.path.clone());
    let down = p(&["Playback", "Volume Down"]);
    let up = p(&["Playback", "Volume Up"]);
    assert_eq!(got("spotify's kinda loud, knock it down a notch"), down);
    assert_eq!(got("make it quieter"), down);
    assert_eq!(got("turn it down"), down);
    assert_eq!(got("volume down"), down);
    assert_eq!(got("turn it up"), up);
    assert_eq!(got("bump it up a notch"), up);
    assert_eq!(got("spotify's too quiet, bump it up"), up);
    // Not about the volume, or both ways at once: no rule.
    assert_eq!(got("scroll down a notch"), None);
    assert_eq!(got("zoom in a notch"), None);
    assert_eq!(got("too loud then too quiet"), None);
}

#[test]
fn volume_words_need_one_enabled_volume_item() {
    let mut greyed = menus();
    greyed.push(cmd(&["Playback", "Volume Down"], false));
    assert_eq!(menu_by_rule(&greyed, "knock it down a notch"), None);
    // No volume item at all (a notes app): no rule.
    assert_eq!(menu_by_rule(&menus(), "turn it down"), None);
    // Two items that lower the volume: the models decide.
    let mut two = menus();
    two.push(cmd(&["Playback", "Volume Down"], true));
    two.push(cmd(&["Controls", "Decrease Volume"], true));
    assert_eq!(menu_by_rule(&two, "make it quieter"), None);
}

#[test]
fn pause_it_takes_pause_when_the_item_says_pause() {
    let mut m = menus();
    for c in &mut m {
        if c.path == ["Playback", "Play"] {
            c.path[1] = "Pause".into();
        }
    }
    let got = menu_by_rule(&m, "pause it").map(|c| c.path.clone());
    assert_eq!(got, p(&["Playback", "Pause"]));
    assert_eq!(menu_by_rule(&m, "play").map(|c| c.path.clone()), None);
}

#[test]
fn normalize_drops_filler_and_punctuation() {
    assert_eq!(normalize("Hey, can you PAUSE it?"), vec!["pause"]);
    assert_eq!(normalize("Go ahead and zoom in."), vec!["zoom", "in"]);
    assert_eq!(normalize("Find…"), vec!["find"]);
    // "go" alone is a word ("go back"); only "go ahead and" is filler.
    assert_eq!(normalize("go back"), vec!["go", "back"]);
}

#[test]
fn menu_titles_that_end_or_lose_things_are_risky() {
    for t in [
        "Quit Spotify",
        "Quit and Keep Windows",
        "Close",
        "Close All",
        "Close Window",
        "Delete",
        "Move to Trash",
        "Empty Trash…",
        "Log Out",
        "Log Out Itamar…",
        "Restart…",
        "Shut Down…",
        "Don't Save",
        "Revert to Saved",
        "Force Quit…",
        "Disable Hardware Acceleration and Restart",
        "Reset App Data and Restart",
    ] {
        assert!(menu_risky(t), "{t}");
    }
    for t in [
        "Play",
        "Next",
        "New Note",
        "Zoom In",
        "Undo",
        "Find…",
        "Closed Captions",
    ] {
        assert!(!menu_risky(t), "{t}");
    }
}
