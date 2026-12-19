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
