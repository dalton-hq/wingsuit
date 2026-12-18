//! Menu-bar commands as candidates, and the window's own buttons kept out of the way.

use wingsuit_eyes::candidates::{self, build_with_menus};
use wingsuit_eyes::menu::{self, MAX_MENU_CANDIDATES};
use wingsuit_proto::screen::{
    ActionKind, Element, MenuCommand, Rect, WindowInfo, WindowRef, WindowSnapshot,
};

fn cmd(path: &[&str], enabled: bool) -> MenuCommand {
    MenuCommand {
        path: path.iter().map(|s| s.to_string()).collect(),
        enabled,
        shortcut: None,
    }
}

fn spotify_menus() -> Vec<MenuCommand> {
    vec![
        cmd(&["Spotify", "Quit Spotify"], true),
        cmd(&["File", "New Playlist"], false),
        cmd(&["Edit", "Paste"], true),
        cmd(&["View", "Zoom In"], true),
        cmd(&["Playback", "Play"], true),
        cmd(&["Playback", "Next"], true),
        cmd(&["Playback", "Previous"], true),
        cmd(&["Playback", "Shuffle"], false),
        cmd(&["Playback", "Volume Up"], true),
        cmd(&["Playback", "Volume Down"], true),
    ]
}

fn el(idx: u32, role: &str, label: &str, x: f64) -> Element {
    Element {
        selected: false,
        idx,
        token: format!("s1:{idx}"),
        role: role.into(),
        label: label.into(),
        value: None,
        frame: Rect {
            x,
            y: 10.0,
            w: 16.0,
            h: 16.0,
        },
        enabled: true,
        focused: false,
        path: format!("AXWindow/{role}"),
        secure: false,
    }
}

fn snap(elements: Vec<Element>) -> WindowSnapshot {
    WindowSnapshot {
        info: WindowInfo {
            win: WindowRef {
                pid: 1,
                window_id: 2,
            },
            app_name: "Spotify".into(),
            bundle_id: "com.spotify.client".into(),
            title: "Spotify Premium".into(),
            frame: Rect {
                x: 0.0,
                y: 0.0,
                w: 800.0,
                h: 600.0,
            },
            on_screen: true,
            focused: false,
        },
        elements,
        t_ns: 1,
    }
}

/// Spotify's window as Wingsuit now names it: three traffic lights and a search field.
fn spotify_window() -> WindowSnapshot {
    snap(vec![
        el(0, "AXButton", "close window", 10.0),
        el(1, "AXButton", "full screen", 30.0),
        el(2, "AXButton", "minimize window", 50.0),
        el(3, "AXTextField", "What do you want to play?", 200.0),
    ])
}

#[test]
fn the_path_reads_top_to_item() {
    assert_eq!(
        menu::path_text(&cmd(&["Playback", "Play"], true).path),
        "Playback › Play"
    );
    assert_eq!(
        menu::line(7, &cmd(&["Playback", "Play"], true)),
        "7. menu \"Playback › Play\""
    );
}

#[test]
fn menu_commands_are_ranked_by_the_words_and_never_disabled() {
    let menus = spotify_menus();
    let ranked = menu::rank(&menus, "play", MAX_MENU_CANDIDATES);
    assert_eq!(ranked[0].0.path, ["Playback", "Play"]);
    // Only what the words touch is offered, and never a disabled item.
    let ranked = menu::rank(&menus, "shuffle", MAX_MENU_CANDIDATES);
    assert!(ranked.is_empty(), "{ranked:?}");
    let ranked = menu::rank(&menus, "volume", 1);
    assert_eq!(ranked.len(), 1, "capped");
    assert!(menu::rank(&menus, "", MAX_MENU_CANDIDATES).is_empty());
}

#[test]
fn the_list_holds_menu_commands_beside_elements() {
    let (list, menus) = build_with_menus(
        &spotify_window(),
        "play",
        Some(ActionKind::Click),
        40,
        &[],
        &spotify_menus(),
        MAX_MENU_CANDIDATES,
    );
    let (n, play) = &menus[0];
    assert_eq!(play.path, ["Playback", "Play"]);
    let line = &list.by_n(*n).unwrap().line;
    assert_eq!(line, &format!("{n}. menu \"Playback › Play\""));
    assert!(menu::is_menu_idx(list.by_n(*n).unwrap().element_idx));
    // The best match comes first, and numbers run 1.. with no gaps.
    assert_eq!(list.items[0].n, *n);
    let numbers: Vec<u32> = list.items.iter().map(|c| c.n).collect();
    assert_eq!(numbers, (1..=numbers.len() as u32).collect::<Vec<_>>());
    // The traffic lights are not offered for "play".
    for c in &list.items {
        assert!(
            !c.line.contains("window\"") && !c.line.contains("full screen"),
            "{}",
            c.line
        );
    }
}

#[test]
fn window_buttons_come_in_only_when_the_words_name_them() {
    let w = spotify_window();
    let has = |said: &str, label: &str| {
        candidates::build(&w, said, None, 40)
            .items
            .iter()
            .any(|c| c.line.contains(&format!("\"{label}\"")))
    };
    assert!(!has("play", "close window"));
    assert!(!has("play", "full screen"));
    assert!(has("close the window", "close window"));
    assert!(!has("close the window", "minimize window"));
    assert!(has("minimize it", "minimize window"));
    assert!(has("make it full screen", "full screen"));
    assert!(has("go fullscreen", "full screen"));
    // "zoom in" is the View menu's, not the window's zoom button.
    let z = snap(vec![el(0, "AXButton", "zoom window", 10.0)]);
    let zoom = |said: &str| !candidates::build(&z, said, None, 40).items.is_empty();
    assert!(zoom("zoom the window"));
    assert!(!zoom("zoom in"));
    assert!(!zoom("zoom out"));
}

fn playback() -> Vec<MenuCommand> {
    [
        "Play",
        "Next",
        "Previous",
        "Seek Forward",
        "Seek Backward",
        "Volume Up",
        "Volume Down",
    ]
    .iter()
    .map(|t| cmd(&["Playback", t], true))
    .collect()
}

fn titles(said: &str, menus: &[MenuCommand]) -> Vec<String> {
    menu::rank(menus, said, MAX_MENU_CANDIDATES)
        .iter()
        .map(|(c, _)| c.path.last().unwrap().clone())
        .collect()
}

/// QA 2026-12-16 (s12): teammate words for volume rank the right item first, and never the
/// opposite one.
#[test]
fn volume_words_rank_the_right_volume_item_first() {
    for said in [
        "spotify's kinda loud, knock it down a notch",
        "make spotify quieter",
        "a bit softer",
        "lower it",
        "turn it down",
        "down a notch",
        "knock it down",
        "way too loud",
        "spotify is kinda loud",
    ] {
        let got = titles(said, &playback());
        assert_eq!(
            got.first().map(String::as_str),
            Some("Volume Down"),
            "{said}"
        );
        assert!(!got.iter().any(|t| t == "Volume Up"), "{said}: {got:?}");
    }
    for said in [
        "louder",
        "turn it up",
        "up a notch",
        "bump it up",
        "crank it",
        "spotify's too quiet",
        "i can't hear it",
        "i can\u{2019}t hear a thing",
    ] {
        let got = titles(said, &playback());
        assert_eq!(got.first().map(String::as_str), Some("Volume Up"), "{said}");
        assert!(!got.iter().any(|t| t == "Volume Down"), "{said}: {got:?}");
    }
}

#[test]
fn volume_words_know_increase_and_decrease() {
    let menus = vec![
        cmd(&["Controls", "Increase Volume"], true),
        cmd(&["Controls", "Decrease Volume"], true),
    ];
    assert_eq!(titles("quieter please", &menus), ["Decrease Volume"]);
    assert_eq!(titles("louder", &menus), ["Increase Volume"]);
}

/// Only volume: the same words about something else add nothing.
#[test]
fn down_a_notch_about_something_else_is_not_volume() {
    let menus = vec![
        cmd(&["Controls", "Increase Volume"], true),
        cmd(&["Controls", "Decrease Volume"], true),
    ];
    for said in [
        "scroll down a notch",
        "turn the brightness down a notch",
        "zoom down a notch",
        "bump the font up a notch",
    ] {
        assert!(titles(said, &menus).is_empty(), "{said}");
    }
}

/// The app's own name never puts "Quit Spotify" beside the volume item.
#[test]
fn a_volume_ask_offers_only_the_volume_item() {
    let mut menus = playback();
    menus.insert(0, cmd(&["Spotify", "About Spotify"], true));
    menus.insert(1, cmd(&["Spotify", "Quit Spotify"], true));
    assert_eq!(titles("make spotify quieter", &menus), ["Volume Down"]);
    assert_eq!(
        titles("spotify's too quiet, bump it up", &menus),
        ["Volume Up"]
    );
    // With no volume item, the words are matched as before.
    let plain = vec![cmd(&["Spotify", "Quit Spotify"], true)];
    assert_eq!(titles("make spotify quieter", &plain), ["Quit Spotify"]);
}

/// A greyed-out command is named when every word of its title is said.
#[test]
fn a_disabled_command_is_named_by_its_whole_title() {
    let menus = vec![
        cmd(&["Playback", "Shuffle"], false),
        cmd(&["File", "Export Playlist\u{2026}"], false),
        cmd(&["Playback", "Play"], true),
    ];
    let named =
        |said: &str| menu::greyed_out(&menus, said).map(|c| c.path.last().unwrap().as_str());
    assert_eq!(named("flip shuffle will ya"), Some("Shuffle"));
    assert_eq!(named("export playlist"), Some("Export Playlist\u{2026}"));
    assert_eq!(named("export it"), None);
    assert_eq!(named("play"), None);
}
