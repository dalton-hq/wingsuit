//! Reading and pressing menu-bar commands: the walk over an app's menu bar (what is read, what
//! is skipped, the time budget), key equivalents as chords, live path resolution and the
//! per-app cache. Hermetic: the walk runs over a scripted tree, never the real AX API.

use std::time::{Duration, Instant};

use wingsuit_hands::error::DriverError;
use wingsuit_hands::menu::{self, ItemInfo, MenuCache, MenuSource};
use wingsuit_proto::screen::{MenuCommand, Rect};

/// One scripted menu item (or top-level menu-bar item).
#[derive(Clone, Default)]
struct Node {
    title: String,
    id: Option<String>,
    enabled: bool,
    cmd_char: Option<String>,
    glyph: Option<i64>,
    mods: Option<i64>,
    frame: Option<Rect>,
    kids: Option<Vec<Node>>,
}

fn item(title: &str) -> Node {
    Node {
        title: title.into(),
        enabled: true,
        ..Node::default()
    }
}

fn key(mut n: Node, c: &str, mods: i64) -> Node {
    n.cmd_char = Some(c.into());
    n.mods = Some(mods);
    n
}

/// An item with its identifier: AppKit names an item after the action it runs.
fn id(mut n: Node, action: &str) -> Node {
    n.id = Some(action.into());
    n
}

fn off(mut n: Node) -> Node {
    n.enabled = false;
    n
}

fn sub(mut n: Node, kids: Vec<Node>) -> Node {
    n.kids = Some(kids);
    n
}

fn sep() -> Node {
    Node {
        enabled: false,
        ..Node::default()
    }
}

fn top(title: &str, x: f64, kids: Vec<Node>) -> Node {
    Node {
        title: title.into(),
        enabled: true,
        frame: Some(Rect {
            x,
            y: 0.0,
            w: 60.0,
            h: 24.0,
        }),
        kids: Some(kids),
        ..Node::default()
    }
}

/// A scripted menu bar. Items are addressed by their index path; every read is counted.
struct Tree {
    bar: Vec<Node>,
    reads: Vec<String>,
    bar_error: Option<DriverError>,
    windows: Vec<String>,
}

impl Tree {
    fn new(bar: Vec<Node>) -> Self {
        Self {
            bar,
            reads: Vec::new(),
            bar_error: None,
            windows: vec!["Spotify Premium – Liked Songs".into()],
        }
    }

    fn node(&self, at: &[usize]) -> &Node {
        let mut n = &self.bar[at[0]];
        for i in &at[1..] {
            n = &n.kids.as_ref().unwrap()[*i];
        }
        n
    }
}

impl MenuSource for Tree {
    type Item = Vec<usize>;

    fn bar(&mut self) -> Result<Vec<Vec<usize>>, DriverError> {
        if let Some(e) = self.bar_error.clone() {
            return Err(e);
        }
        Ok((0..self.bar.len()).map(|i| vec![i]).collect())
    }

    fn info(&mut self, at: &Vec<usize>) -> Result<ItemInfo, DriverError> {
        let n = self.node(at).clone();
        self.reads.push(n.title.clone());
        Ok(ItemInfo {
            title: n.title,
            enabled: n.enabled,
            cmd_char: n.cmd_char,
            cmd_glyph: n.glyph,
            cmd_modifiers: n.mods,
            has_submenu: n.kids.is_some(),
            frame: n.frame,
            id: n.id,
        })
    }

    fn window_titles(&mut self) -> Vec<String> {
        self.windows.clone()
    }

    fn submenu(&mut self, at: &Vec<usize>) -> Result<Vec<Vec<usize>>, DriverError> {
        let n = self.node(at);
        let (title, count) = (n.title.clone(), n.kids.as_ref().map_or(0, Vec::len));
        self.reads.push(format!("open:{title}"));
        Ok((0..count)
            .map(|i| {
                let mut p = at.clone();
                p.push(i);
                p
            })
            .collect())
    }
}

fn path(p: &[&str]) -> Vec<String> {
    p.iter().map(|s| s.to_string()).collect()
}

fn cmd(p: &[&str], enabled: bool, shortcut: Option<&str>) -> MenuCommand {
    MenuCommand {
        path: path(p),
        enabled,
        shortcut: shortcut.map(Into::into),
    }
}

/// Spotify's menu bar, as read on the user's Mac (Playback holds the transport).
fn spotify() -> Vec<Node> {
    vec![
        top("Apple", 0.0, vec![item("About This Mac"), item("Restart…")]),
        top(
            "Spotify",
            40.0,
            vec![
                item("About Spotify"),
                sep(),
                sub(
                    item("Services"),
                    vec![
                        item("Make Sticky"),
                        id(item("Services Settings…"), "_configureServicesMenu:"),
                    ],
                ),
                sep(),
                key(item("Quit Spotify"), "Q", 0),
            ],
        ),
        top(
            "File",
            100.0,
            vec![
                key(item("New Playlist"), "N", 0),
                sub(
                    item("Open Recent"),
                    vec![
                        id(item("Liked Songs"), "_openRecentDocument:"),
                        id(item("Clear Menu"), "clearRecentDocuments:"),
                    ],
                ),
            ],
        ),
        top(
            "Playback",
            160.0,
            vec![
                key(item("Play"), " ", 8),
                {
                    let mut n = item("Next");
                    n.glyph = Some(0x65);
                    n.mods = Some(0);
                    n
                },
                off(item("Previous")),
                sep(),
                key(item("Volume Up"), "\u{F700}", 0),
            ],
        ),
        top(
            "View",
            240.0,
            vec![sub(
                item("Appearance"),
                vec![sub(item("Theme"), vec![item("Dark")]), item("Compact")],
            )],
        ),
        top(
            "Window",
            300.0,
            vec![
                key(item("Minimize"), "M", 0),
                sep(),
                key(item("Spotify Premium – Liked Songs"), "1", 2),
                key(item("Spotify"), "1", 2),
                sep(),
                item("Bring All to Front"),
                id(item("Arrange in Front"), "alternateArrangeInFront:"),
            ],
        ),
    ]
}

fn read_all(tree: &mut Tree) -> menu::MenuRead {
    menu::read(tree, &mut || false).unwrap()
}

#[test]
fn reads_commands_down_to_depth_three_skipping_what_it_must() {
    let mut tree = Tree::new(spotify());
    let got = read_all(&mut tree);
    assert_eq!(
        got.commands,
        vec![
            cmd(&["Spotify", "About Spotify"], true, None),
            cmd(&["Spotify", "Quit Spotify"], true, Some("cmd+q")),
            cmd(&["File", "New Playlist"], true, Some("cmd+n")),
            cmd(&["Playback", "Play"], true, Some("space")),
            cmd(&["Playback", "Next"], true, Some("cmd+right")),
            cmd(&["Playback", "Previous"], false, None),
            cmd(&["Playback", "Volume Up"], true, Some("cmd+up")),
            // A submenu holds commands one level down; deeper ones are not read.
            cmd(&["View", "Appearance", "Compact"], true, None),
            cmd(&["Window", "Minimize"], true, Some("cmd+m")),
        ]
    );
    assert!(got.complete);
    // Never opened: the Apple menu and anything at depth 4.
    for never in ["About This Mac", "open:Theme"] {
        assert!(
            !tree.reads.iter().any(|r| r == never),
            "{never} was read: {:?}",
            tree.reads
        );
    }
    // The top-level titles carry their menu-bar frames, for the ghost cursor.
    assert_eq!(
        got.titles
            .iter()
            .find(|(t, _)| t == "Playback")
            .map(|t| t.1),
        Some(Rect {
            x: 160.0,
            y: 0.0,
            w: 60.0,
            h: 24.0
        })
    );
    assert!(!got.titles.iter().any(|(t, _)| t == "Apple"));
}

/// The Window menu's window list (and the app's own show-window item, titled as the app), and
/// the items that raise windows on purpose, would bring the app forward: never listed.
#[test]
fn the_window_menus_window_list_is_left_out() {
    let mut tree = Tree::new(spotify());
    let got = read_all(&mut tree);
    assert!(
        !got.commands
            .iter()
            .any(|c| c.path.last().unwrap().contains("Liked Songs")
                || c.path == ["Window", "Spotify"]
                || c.path.last().unwrap().ends_with("in Front")),
        "{:?}",
        got.commands
    );
}

/// What is left out is told by AppKit's own action names and the menu's shape, never by English
/// titles: the same menus in German. Other submenus (Teilen, which an English list used to skip)
/// are commands like any other.
#[test]
fn the_same_menus_are_left_out_in_any_language() {
    let bar = vec![
        top("Apple", 0.0, vec![item("Über diesen Mac")]),
        top(
            "TextEdit",
            40.0,
            vec![
                sub(
                    item("Dienste"),
                    vec![
                        item("Im Web suchen"),
                        id(item("Dienste-Einstellungen …"), "_configureServicesMenu:"),
                    ],
                ),
                key(item("TextEdit beenden"), "Q", 0),
            ],
        ),
        top(
            "Ablage",
            100.0,
            vec![
                key(item("Neu"), "N", 0),
                sub(
                    item("Benutzte Dokumente"),
                    vec![
                        id(item("Steuer 2026.rtf"), "_openRecentDocument:"),
                        id(item("Einträge löschen"), "clearRecentDocuments:"),
                    ],
                ),
                sub(item("Teilen"), vec![item("Notizen")]),
            ],
        ),
        top(
            "Fenster",
            160.0,
            vec![
                key(item("Im Dock ablegen"), "M", 0),
                key(item("Spotify Premium – Liked Songs"), "1", 2),
                item("Alle nach vorne bringen"),
                id(item("Vorne anordnen"), "alternateArrangeInFront:"),
            ],
        ),
    ];
    let mut tree = Tree::new(bar);
    let got = read_all(&mut tree);
    assert_eq!(
        got.commands,
        vec![
            cmd(&["TextEdit", "TextEdit beenden"], true, Some("cmd+q")),
            cmd(&["Ablage", "Neu"], true, Some("cmd+n")),
            cmd(&["Ablage", "Teilen", "Notizen"], true, None),
            cmd(&["Fenster", "Im Dock ablegen"], true, Some("cmd+m")),
        ]
    );
    for p in [
        &["TextEdit", "Dienste", "Im Web suchen"][..],
        &["Ablage", "Benutzte Dokumente", "Steuer 2026.rtf"],
        &["Fenster", "Alle nach vorne bringen"],
        &["Fenster", "Vorne anordnen"],
    ] {
        assert!(
            matches!(
                menu::resolve(&mut tree, &path(p)),
                Err(DriverError::NotFound(_))
            ),
            "{p:?}"
        );
    }
    assert!(menu::resolve(&mut tree, &path(&["Ablage", "Teilen", "Notizen"])).is_ok());
}

#[test]
fn out_of_time_returns_what_was_read() {
    let mut tree = Tree::new(spotify());
    let mut left = 6;
    let got = menu::read(&mut tree, &mut || {
        left -= 1;
        left < 0
    })
    .unwrap();
    assert!(!got.complete);
    assert!(!got.commands.is_empty());
    assert!(got.commands.len() < 10, "{:?}", got.commands);
}

#[test]
fn a_permission_failure_is_reported_as_such() {
    let mut tree = Tree::new(spotify());
    tree.bar_error = Some(DriverError::Permission("accessibility".into()));
    assert!(matches!(
        menu::read(&mut tree, &mut || false),
        Err(DriverError::Permission(_))
    ));
}

#[test]
fn chords_from_key_equivalents() {
    use menu::chord;
    // Modifiers: 0 = cmd, 1 shift, 2 option, 4 control, 8 no cmd.
    assert_eq!(chord(Some("N"), None, Some(0)).as_deref(), Some("cmd+n"));
    assert_eq!(
        chord(Some("N"), None, Some(1)).as_deref(),
        Some("cmd+shift+n")
    );
    assert_eq!(
        chord(Some("w"), None, Some(2 | 4)).as_deref(),
        Some("cmd+alt+ctrl+w")
    );
    assert_eq!(chord(Some(" "), None, Some(8)).as_deref(), Some("space"));
    assert_eq!(chord(Some("+"), None, Some(0)).as_deref(), Some("cmd++"));
    assert_eq!(
        chord(Some("\u{F703}"), None, Some(0)).as_deref(),
        Some("cmd+right")
    );
    assert_eq!(
        chord(None, Some(0x64), Some(0)).as_deref(),
        Some("cmd+left")
    );
    assert_eq!(
        chord(None, Some(0x6A), Some(1)).as_deref(),
        Some("cmd+shift+down")
    );
    // Bit 16 is fn (the globe key).
    assert_eq!(
        chord(Some("F"), None, Some(8 | 16)).as_deref(),
        Some("fn+f")
    );
    assert_eq!(
        chord(Some("F"), None, Some(4 | 8 | 16)).as_deref(),
        Some("ctrl+fn+f")
    );
    // A key no chord can name (the dictation key's 🎤) is no shortcut.
    assert_eq!(chord(Some("🎤"), Some(150), Some(8)), None);
    assert_eq!(chord(None, None, Some(0)), None);
    assert_eq!(chord(Some(""), None, Some(0)), None);
    // A modifier mask with no key is no shortcut; a key with no mask is a plain cmd chord.
    assert_eq!(chord(Some("z"), None, None).as_deref(), Some("cmd+z"));
}

#[test]
fn resolve_finds_an_enabled_item_live_and_refuses_the_rest() {
    let mut tree = Tree::new(spotify());
    let at = menu::resolve(&mut tree, &path(&["Playback", "Play"])).unwrap();
    assert_eq!(at, vec![3, 0]);
    let at = menu::resolve(&mut tree, &path(&["View", "Appearance", "Compact"])).unwrap();
    assert_eq!(at, vec![4, 0, 1]);
    // Disabled, missing, or only a submenu: not pressable.
    for p in [
        &["Playback", "Previous"][..],
        &["Playback", "Rewind"],
        &["View", "Appearance"],
        &["Nope", "Play"],
        &["Window", "Bring All to Front"],
        &[],
    ] {
        assert!(
            matches!(
                menu::resolve(&mut tree, &path(p)),
                Err(DriverError::NotFound(_))
            ),
            "{p:?}"
        );
    }
}

#[test]
fn the_cache_keeps_an_apps_commands_for_a_few_seconds_and_drops_them_on_any_action() {
    let t0 = Instant::now();
    let mut cache = MenuCache::new(Duration::from_secs(3));
    let read = menu::MenuRead {
        commands: vec![cmd(&["File", "New"], true, Some("cmd+n"))],
        titles: vec![],
        complete: true,
    };
    assert!(cache.get(42, t0).is_none());
    cache.put(42, read.clone(), t0);
    assert_eq!(
        cache.get(42, t0 + Duration::from_secs(2)),
        Some(read.clone())
    );
    assert!(cache.get(42, t0 + Duration::from_secs(4)).is_none());
    cache.put(42, read.clone(), t0);
    assert!(cache.get(7, t0).is_none(), "per pid");
    cache.forget(42);
    assert!(cache.get(42, t0).is_none());
}

// ---------------------------------------------------------------- after a primed press

/// Live 2026-12-18: cua made TextEdit, in the background, believe it was active to press
/// Format > Font > Bold (1.2 s), then told it otherwise. AppKit kept the font items reading
/// enabled for a few seconds, so cua's next press, Italic, skipped that step and landed nowhere
/// in 55 ms. A menu shortcut soon after a primed one waits for its item to read disabled again.
fn format_bar() -> Tree {
    Tree::new(vec![top(
        "Format",
        0.0,
        vec![sub(
            item("Font"),
            vec![key(item("Bold"), "b", 0), key(item("Italic"), "i", 0)],
        )],
    )])
}

#[test]
fn a_menu_item_is_waited_on_until_it_reads_disabled() {
    let italic = path(&["Format", "Font", "Italic"]);
    let mut tree = format_bar();
    let mut ticks = 0;
    let settled = menu::wait_disabled(&mut tree, &italic, |t: &mut Tree| {
        ticks += 1;
        if ticks == 2 {
            t.bar[0].kids.as_mut().unwrap()[0].kids.as_mut().unwrap()[1].enabled = false;
        }
        true
    });
    assert!(settled);
    assert_eq!(ticks, 2);
    // Already disabled: no wait at all.
    let mut ticks = 0;
    assert!(menu::wait_disabled(&mut tree, &italic, |_: &mut Tree| {
        ticks += 1;
        true
    }));
    assert_eq!(ticks, 0);
    // Out of time while it still reads enabled, or no such item: not settled.
    let mut tree = format_bar();
    let mut ticks = 0;
    assert!(!menu::wait_disabled(&mut tree, &italic, |_: &mut Tree| {
        ticks += 1;
        ticks < 3
    }));
    assert_eq!(ticks, 3);
    assert!(!menu::wait_disabled(
        &mut tree,
        &path(&["Format", "Font", "Outline"]),
        |_: &mut Tree| true
    ));
}

#[test]
fn a_chord_is_the_same_whatever_the_order_or_names_of_its_modifiers() {
    assert!(menu::same_chord("cmd+b", "cmd+b"));
    assert!(menu::same_chord("cmd+shift+n", "shift+cmd+n"));
    assert!(menu::same_chord("Command+B", "cmd+b"));
    assert!(menu::same_chord("option+cmd+t", "alt+cmd+t"));
    assert!(menu::same_chord("control+a", "ctrl+a"));
    assert!(menu::same_chord("cmd++", "cmd++"));
    assert!(!menu::same_chord("cmd+b", "cmd+i"));
    assert!(!menu::same_chord("cmd+b", "b"));
    assert!(!menu::same_chord("cmd+shift+b", "cmd+b"));
}

#[test]
fn only_a_slow_shortcut_to_an_app_in_the_background_holds_the_next_one() {
    let t0 = Instant::now();
    let mut primed = menu::PrimedMenus::default();
    // Fast (a plain press), or to the front app: nothing to wait for.
    primed.note(7, Duration::from_millis(60), true, t0);
    primed.note(8, Duration::from_millis(1200), false, t0);
    assert_eq!(primed.settle_until(7, t0), None);
    assert_eq!(primed.settle_until(8, t0), None);
    // Primed in the background: the next shortcut to that app waits, for a while only.
    primed.note(7, Duration::from_millis(1200), true, t0);
    let until = primed.settle_until(7, t0 + Duration::from_millis(500));
    assert_eq!(until, Some(t0 + menu::STALE_MENUS));
    assert_eq!(primed.settle_until(7, t0 + menu::STALE_MENUS), None);
    assert_eq!(primed.settle_until(9, t0), None);
}
