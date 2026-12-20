//! An app's menu-bar commands, read and pressed without opening a menu or activating the app.
//!
//! cua-driver 0.76.3 does not read closed menus, and its `invoke_menu` activates the target
//! window, so Wingsuit reads and presses menus itself through the AX API (`crate::ax`). This
//! module holds what does not touch the API: the walk over a [`MenuSource`] (what is read, what
//! is skipped, the time budget), key equivalents as chords, live path resolution and a short
//! per-app cache.
//!
//! The walk reads `AXMenuBar` → top-level `AXMenuBarItem`s → their menu's items, down to depth
//! 3 (top › item › sub-item). It skips the Apple menu, separators (empty titles), the Window
//! menu's window list and the items that raise windows, the Services menu and the list of recent
//! documents. All of them are told by their place and by the action an item runs, which AppKit
//! gives as its identifier: the same in every language and every app.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use wingsuit_proto::screen::{MenuCommand, Rect};

use crate::error::DriverError;

/// The deepest command read: top › item › sub-item.
pub const MAX_DEPTH: usize = 3;
/// Actions only the Services menu's own items run: what it lists hands the selection to other
/// apps.
const SERVICES_ACTIONS: [&str; 2] = ["_configureServicesMenu:", "_noServicesApplyAction:"];
/// Actions only a list of recent documents holds: names, not commands.
const RECENT_ACTIONS: [&str; 2] = ["_openRecentDocument:", "clearRecentDocuments:"];
/// The actions that bring an app's windows forward: pressed, they would steal the user's focus.
/// AppKit adds the second to the app's Window menu as the ⌥ alternate of the item before it.
const ARRANGE_IN_FRONT: &str = "arrangeInFront:";
const ALTERNATE_ARRANGE_IN_FRONT: &str = "alternateArrangeInFront:";

/// `AXMenuItemCmdModifiers` bits. With none set the chord is ⌘ + key.
const MOD_SHIFT: i64 = 1 << 0;
const MOD_OPTION: i64 = 1 << 1;
const MOD_CONTROL: i64 = 1 << 2;
const MOD_NO_COMMAND: i64 = 1 << 3;
/// The fn (globe) key: not in the AX headers, but set on fn-chords (`fn+f` for full screen).
const MOD_FUNCTION: i64 = 1 << 4;

/// What one menu item says about itself, in one read.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ItemInfo {
    pub title: String,
    pub enabled: bool,
    /// `AXMenuItemCmdChar`.
    pub cmd_char: Option<String>,
    /// `AXMenuItemCmdGlyph`, for keys with no character (arrows, return, delete).
    pub cmd_glyph: Option<i64>,
    /// `AXMenuItemCmdModifiers`.
    pub cmd_modifiers: Option<i64>,
    /// The item opens a submenu.
    pub has_submenu: bool,
    /// Its frame in global screen points (a menu-bar title has one; items in closed menus
    /// usually do not).
    pub frame: Option<Rect>,
    /// `AXIdentifier`: for a menu item, most often the name of the action it runs.
    pub id: Option<String>,
}

impl ItemInfo {
    fn runs(&self, actions: &[&str]) -> bool {
        self.id.as_deref().is_some_and(|id| actions.contains(&id))
    }
}

/// One menu's items, each with what it says about itself.
type Level<I> = Vec<(I, ItemInfo)>;

/// Reads what each of `items` says. False with what was read by then when time ran out.
fn level<S: MenuSource>(
    src: &mut S,
    items: Vec<S::Item>,
    out_of_time: &mut dyn FnMut() -> bool,
) -> (Level<S::Item>, bool) {
    let mut rows = Vec::with_capacity(items.len());
    for item in items {
        if out_of_time() {
            return (rows, false);
        }
        if let Ok(info) = src.info(&item) {
            rows.push((item, info));
        }
    }
    (rows, true)
}

/// The Services menu or a list of recent documents: never listed, never pressed.
fn left_out<I>(rows: &Level<I>) -> bool {
    rows.iter()
        .any(|(_, i)| i.runs(&SERVICES_ACTIONS) || i.runs(&RECENT_ACTIONS))
}

/// The positions of the items that bring the app's windows forward. Any makes this its Window
/// menu. An app may give the item before AppKit's alternate an identifier of its own.
fn raising<I>(rows: &Level<I>) -> Vec<usize> {
    let mut found = Vec::new();
    for (i, (_, info)) in rows.iter().enumerate() {
        if info.runs(&[ARRANGE_IN_FRONT, ALTERNATE_ARRANGE_IN_FRONT]) {
            found.push(i);
        }
        if info.runs(&[ALTERNATE_ARRANGE_IN_FRONT]) && i > 0 && !rows[i - 1].1.has_submenu {
            let before = &rows[i - 1].1;
            if chord(
                before.cmd_char.as_deref(),
                before.cmd_glyph,
                before.cmd_modifiers,
            )
            .is_none()
            {
                found.push(i - 1);
            }
        }
    }
    found
}

/// Where menu items come from: the AX API for real, a scripted tree in tests.
pub trait MenuSource {
    type Item;
    /// The menu bar's top-level items, in order.
    fn bar(&mut self) -> Result<Vec<Self::Item>, DriverError>;
    fn info(&mut self, item: &Self::Item) -> Result<ItemInfo, DriverError>;
    /// The items of the menu `item` opens.
    fn submenu(&mut self, item: &Self::Item) -> Result<Vec<Self::Item>, DriverError>;
    /// The titles of the app's windows: the Window menu lists them, and they are left out.
    fn window_titles(&mut self) -> Vec<String> {
        Vec::new()
    }
}

/// One read of an app's menu bar.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MenuRead {
    pub commands: Vec<MenuCommand>,
    /// Each top-level menu's title and its frame in the menu bar.
    pub titles: Vec<(String, Rect)>,
    /// False when the time budget ran out first: `commands` is what was read by then.
    pub complete: bool,
}

/// Reads every command of the menu bar. `out_of_time` is asked before each read; once it says
/// yes, the walk stops and returns what it has. Only a failure to reach the menu bar at all is
/// an error; an item that cannot be read is left out.
pub fn read<S: MenuSource>(
    src: &mut S,
    out_of_time: &mut dyn FnMut() -> bool,
) -> Result<MenuRead, DriverError> {
    let mut out = MenuRead {
        complete: true,
        ..MenuRead::default()
    };
    let bar = src.bar()?;
    // The first menu after the Apple menu is the app's own, titled with its name.
    let mut app_menu: Option<String> = None;
    for (i, top) in bar.iter().enumerate() {
        if out_of_time() {
            out.complete = false;
            return Ok(out);
        }
        // The first menu-bar item is the system's, in every app.
        if i == 0 {
            continue;
        }
        let Ok(info) = src.info(top) else { continue };
        if info.title.is_empty() {
            continue;
        }
        if let Some(frame) = info.frame {
            out.titles.push((info.title.clone(), frame));
        }
        let Ok(items) = src.submenu(top) else {
            continue;
        };
        let (mut rows, done) = level(src, items, out_of_time);
        // The Window menu lists the app's windows, and often an item titled as the app (the
        // app menu's title) that shows its main window: both raise a window.
        let raise = raising(&rows);
        if !raise.is_empty() {
            let mut windows = src.window_titles();
            windows.extend(app_menu.clone());
            let mut at = 0;
            rows.retain(|(_, item)| {
                at += 1;
                !raise.contains(&(at - 1)) && !windows.contains(&item.title)
            });
        }
        if app_menu.is_none() {
            app_menu = Some(info.title.clone());
        }
        if !walk(src, rows, &[info.title], out_of_time, &mut out) || !done {
            out.complete = false;
            return Ok(out);
        }
    }
    Ok(out)
}

/// Lists the commands of `rows`, the menu under `at`, and of the menus they open. False when
/// time ran out.
fn walk<S: MenuSource>(
    src: &mut S,
    rows: Level<S::Item>,
    at: &[String],
    out_of_time: &mut dyn FnMut() -> bool,
    out: &mut MenuRead,
) -> bool {
    for (item, info) in rows {
        // Separators have no title.
        if info.title.is_empty() {
            continue;
        }
        let mut path = at.to_vec();
        path.push(info.title.clone());
        if info.has_submenu {
            if path.len() >= MAX_DEPTH {
                continue;
            }
            if out_of_time() {
                return false;
            }
            let Ok(kids) = src.submenu(&item) else {
                continue;
            };
            let (kids, done) = level(src, kids, out_of_time);
            if !left_out(&kids) && !walk(src, kids, &path, out_of_time, out) {
                return false;
            }
            if !done {
                return false;
            }
            continue;
        }
        out.commands.push(MenuCommand {
            path,
            enabled: info.enabled,
            shortcut: chord(info.cmd_char.as_deref(), info.cmd_glyph, info.cmd_modifiers),
        });
    }
    true
}

/// The enabled, pressable item at `path`, found live. Anything else (missing, disabled, or a
/// submenu rather than a command) is `NotFound`.
pub fn resolve<S: MenuSource>(src: &mut S, path: &[String]) -> Result<S::Item, DriverError> {
    let missing = || DriverError::NotFound(format!("menu item {}", path.join(" › ")));
    if path.len() < 2 || path.len() > MAX_DEPTH {
        return Err(missing());
    }
    let mut items = src.bar()?;
    for (depth, want) in path.iter().enumerate() {
        let last = depth + 1 == path.len();
        let (rows, _) = level(src, items, &mut || false);
        // Never listed, so never pressed: the system's menu, the Services menu, recent
        // documents, and the items that bring the app forward.
        if left_out(&rows) {
            return Err(missing());
        }
        let hidden = match depth {
            0 => vec![0],
            1 => raising(&rows),
            _ => Vec::new(),
        };
        let (item, info) = rows
            .into_iter()
            .enumerate()
            .find(|(i, (_, info))| !hidden.contains(i) && info.title == *want)
            .map(|(_, row)| row)
            .ok_or_else(missing)?;
        if last {
            if !info.enabled || info.has_submenu {
                return Err(missing());
            }
            return Ok(item);
        }
        items = src.submenu(&item)?;
    }
    Err(missing())
}

/// A menu shortcut that took this long to an app in the background went through cua's
/// priming: the app was made to believe it was active, then told otherwise. A plain press of an
/// item that already reads enabled takes about 50 ms.
pub const PRIMED_MIN: Duration = Duration::from_millis(400);
/// For how long after a primed press AppKit may keep the app's menu items reading enabled
/// while it is in the background (live, TextEdit: under 4 s). cua presses an item that reads
/// enabled as it is, and in the background that press lands nowhere.
pub const STALE_MENUS: Duration = Duration::from_secs(4);

/// When each app last took a menu shortcut through cua's priming.
#[derive(Debug, Default)]
pub struct PrimedMenus {
    at: HashMap<i32, Instant>,
}

impl PrimedMenus {
    /// A menu shortcut to `pid` took `took`. Only a slow one to an app in the background was
    /// primed.
    pub fn note(&mut self, pid: i32, took: Duration, background: bool, now: Instant) {
        if background && took >= PRIMED_MIN {
            self.at.insert(pid, now);
        }
    }

    /// Until when the next menu shortcut to `pid` waits for its item to read disabled again:
    /// `None` when nothing primed it lately.
    pub fn settle_until(&self, pid: i32, now: Instant) -> Option<Instant> {
        self.at
            .get(&pid)
            .map(|at| *at + STALE_MENUS)
            .filter(|until| *until > now)
    }
}

/// Waits until the item at `path` reads disabled: `tick` waits a moment between reads and
/// says false once time is up. True when it reads disabled; false when time ran out first or
/// there is no such item.
pub fn wait_disabled<S: MenuSource>(
    src: &mut S,
    path: &[String],
    mut tick: impl FnMut(&mut S) -> bool,
) -> bool {
    let Some(item) = find_item(src, path) else {
        return false;
    };
    loop {
        match src.info(&item) {
            Ok(info) if !info.enabled => return true,
            Ok(_) => {}
            Err(_) => return false,
        }
        if !tick(src) {
            return false;
        }
    }
}

/// The item at `path`, enabled or not (only to read it; [`resolve`] finds one to press).
fn find_item<S: MenuSource>(src: &mut S, path: &[String]) -> Option<S::Item> {
    if path.len() < 2 || path.len() > MAX_DEPTH {
        return None;
    }
    let mut level = src.bar().ok()?;
    for (depth, want) in path.iter().enumerate() {
        let item = level
            .into_iter()
            .find(|item| src.info(item).is_ok_and(|info| info.title == *want))?;
        if depth + 1 == path.len() {
            return Some(item);
        }
        level = src.submenu(&item).ok()?;
    }
    None
}

/// Whether two chords are the same keys: modifiers in any order, by any of their names.
pub fn same_chord(a: &str, b: &str) -> bool {
    fn parts(keys: &str) -> Option<(Vec<String>, String)> {
        let keys = keys.trim().to_lowercase();
        let (mods, key) = match keys.strip_suffix("++") {
            Some(mods) => (mods.to_string(), "+".to_string()),
            None => {
                let (mods, key) = keys.rsplit_once('+')?;
                (mods.to_string(), key.to_string())
            }
        };
        let mut mods: Vec<String> = mods
            .split('+')
            .map(|m| {
                match m.trim() {
                    "command" | "⌘" => "cmd",
                    "option" | "opt" | "⌥" => "alt",
                    "control" | "⌃" => "ctrl",
                    "⇧" => "shift",
                    other => other,
                }
                .to_string()
            })
            .collect();
        mods.sort();
        Some((mods, key))
    }
    matches!((parts(a), parts(b)), (Some(x), Some(y)) if x == y)
}

/// A key equivalent as a chord: `cmd+shift+n`, `cmd+right`, `space`. The key comes from the
/// character, else the glyph; with neither there is no shortcut. No modifier mask means ⌘.
pub fn chord(cmd_char: Option<&str>, glyph: Option<i64>, modifiers: Option<i64>) -> Option<String> {
    let key = cmd_char
        .filter(|c| !c.is_empty())
        .and_then(char_key)
        .or_else(|| glyph.and_then(glyph_key))?;
    let m = modifiers.unwrap_or(0);
    let mut parts: Vec<&str> = Vec::new();
    if m & MOD_NO_COMMAND == 0 {
        parts.push("cmd");
    }
    if m & MOD_SHIFT != 0 {
        parts.push("shift");
    }
    if m & MOD_OPTION != 0 {
        parts.push("alt");
    }
    if m & MOD_CONTROL != 0 {
        parts.push("ctrl");
    }
    if m & MOD_FUNCTION != 0 {
        parts.push("fn");
    }
    parts.push(&key);
    Some(parts.join("+"))
}

fn char_key(c: &str) -> Option<String> {
    let named = match c {
        " " => "space",
        "\r" | "\n" | "\u{3}" => "return",
        "\t" => "tab",
        "\u{8}" | "\u{7f}" => "delete",
        "\u{1b}" => "escape",
        "\u{F700}" => "up",
        "\u{F701}" => "down",
        "\u{F702}" => "left",
        "\u{F703}" => "right",
        "\u{F728}" => "forwarddelete",
        "\u{F729}" => "home",
        "\u{F72B}" => "end",
        "\u{F72C}" => "pageup",
        "\u{F72D}" => "pagedown",
        other => {
            let mut chars = other.chars();
            let first = chars.next()?;
            // Only a plain printable key; anything else (🎤, private-use keys) names no chord.
            if chars.next().is_some() || !first.is_ascii_graphic() {
                return None;
            }
            return Some(first.to_lowercase().collect());
        }
    };
    Some(named.to_string())
}

/// `AXMenuItemCmdGlyph` codes (Carbon's `kMenu…Glyph`) for keys with no character.
fn glyph_key(glyph: i64) -> Option<String> {
    let named = match glyph {
        0x02 => "tab",
        0x04 | 0x0B => "return",
        0x09 => "space",
        0x0A => "forwarddelete",
        0x17 => "delete",
        0x1B => "escape",
        0x64 => "left",
        0x65 => "right",
        0x68 => "up",
        0x6A => "down",
        0x62 => "pageup",
        0x6B => "pagedown",
        _ => return None,
    };
    Some(named.to_string())
}

/// Each app's last menu read, kept for a short while (reading costs tens of milliseconds and
/// every step in a window asks). Any action on the app drops its entry: a press can change
/// what its menus say (Play → Pause).
#[derive(Debug)]
pub struct MenuCache {
    ttl: Duration,
    by_pid: HashMap<i32, (Instant, MenuRead)>,
}

impl MenuCache {
    pub fn new(ttl: Duration) -> Self {
        Self {
            ttl,
            by_pid: HashMap::new(),
        }
    }

    pub fn get(&self, pid: i32, now: Instant) -> Option<MenuRead> {
        self.by_pid
            .get(&pid)
            .filter(|(at, _)| now.saturating_duration_since(*at) < self.ttl)
            .map(|(_, r)| r.clone())
    }

    pub fn put(&mut self, pid: i32, read: MenuRead, now: Instant) {
        self.by_pid.insert(pid, (now, read));
    }

    pub fn forget(&mut self, pid: i32) {
        self.by_pid.remove(&pid);
    }
}
