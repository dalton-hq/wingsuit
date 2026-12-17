//! An app's menu-bar commands as candidates, and the window's own buttons.
//!
//! A step in a window also sees the app's enabled menu commands: CEF apps (Spotify) show
//! accessibility nothing of their web content, but their menu bar holds Play, Next and the
//! rest. Only commands the words touch are offered, at most [`MAX_MENU_CANDIDATES`], so the
//! list stays short. The window's traffic lights carry names ("close window", …) but are left
//! out unless the words name them: no model guesses a window closed.

use wingsuit_proto::screen::{ActionKind, Element, MenuCommand};

use crate::candidates::text_score_tokens;
use crate::text::words;

/// The role a menu command has as a candidate.
pub const MENU_ROLE: &str = "menu item";
/// How a menu command's line names its role.
const LINE_ROLE: &str = "menu";
/// At most this many menu commands join a step's candidates (pinned).
pub const MAX_MENU_CANDIDATES: usize = 10;
/// Between the parts of a menu path: "Playback › Play".
pub const PATH_SEP: &str = " › ";
/// Candidates that are menu commands carry an `element_idx` at or above this: no element of a
/// snapshot has one so high.
pub const MENU_IDX_BASE: u32 = u32::MAX - 4096;
/// The prior a menu command gets when the words ask for a click, as a menu item does.
const CLICK_PRIOR: f32 = 0.2;

/// The names Wingsuit gives a window's own buttons (`wingsuit_hands::cua::WINDOW_BUTTONS`).
pub const WINDOW_BUTTON_LABELS: [&str; 4] = [
    "close window",
    "minimize window",
    "full screen",
    "zoom window",
];

/// "Playback › Play".
pub fn path_text(path: &[String]) -> String {
    path.join(PATH_SEP)
}

/// `{n}. menu "Playback › Play"`.
pub fn line(n: u32, cmd: &MenuCommand) -> String {
    format!("{n}. {LINE_ROLE} \"{}\"", path_text(&cmd.path))
}

/// Whether a candidate's `element_idx` stands for a menu command.
pub fn is_menu_idx(idx: u32) -> bool {
    idx >= MENU_IDX_BASE
}

/// How well a menu command matches the words: its own title, with the menu it sits in only as
/// a tie-breaker. Zero when the title shares nothing with the words.
pub fn score(cmd: &MenuCommand, said: &[String], hint: Option<ActionKind>) -> f32 {
    let Some(title) = cmd.path.last() else {
        return 0.0;
    };
    let own = text_score_tokens(&words(title), said);
    if own <= 0.0 {
        return 0.0;
    }
    let within: Vec<String> = cmd.path[..cmd.path.len() - 1]
        .iter()
        .flat_map(|p| words(p))
        .collect();
    let menu_bonus = if text_score_tokens(&within, said) > 0.0 {
        0.05
    } else {
        0.0
    };
    let prior = if hint == Some(ActionKind::Click) {
        CLICK_PRIOR
    } else {
        0.0
    };
    own + menu_bonus + prior
}

/// Teammate words that ask for less volume (pinned). Volume only: not a thesaurus.
const QUIETER: [&str; 8] = [
    "quieter",
    "softer",
    "lower it",
    "turn it down",
    "down a notch",
    "knock it down",
    "too loud",
    "kinda loud",
];
/// Teammate words that ask for more volume (pinned).
const LOUDER: [&str; 7] = [
    "louder",
    "turn it up",
    "up a notch",
    "bump it up",
    "crank it",
    "too quiet",
    "can't hear",
];
/// With one of these said, "down a notch" and the like are about something else.
const NOT_VOLUME: [&str; 7] = [
    "scroll",
    "zoom",
    "brightness",
    "font",
    "text",
    "size",
    "page",
];
/// What a volume item's title may say for each way (pinned): "Volume Down", "Decrease Volume".
const DOWN_TITLES: [&str; 2] = ["down", "decrease"];
const UP_TITLES: [&str; 2] = ["up", "increase"];

#[derive(Clone, Copy)]
enum Volume {
    Down,
    Up,
}

impl Volume {
    fn titles(self) -> [&'static str; 2] {
        match self {
            Volume::Down => DOWN_TITLES,
            Volume::Up => UP_TITLES,
        }
    }

    fn other(self) -> Volume {
        match self {
            Volume::Down => Volume::Up,
            Volume::Up => Volume::Down,
        }
    }
}

/// Which way the words ask the volume to go. `None` when they say neither, or both.
fn volume_asked(transcript: &str) -> Option<Volume> {
    // Stopwords stay: "turn it down" is not "turn down".
    let said: Vec<String> = transcript
        .replace('\u{2019}', "'")
        .split(|c: char| !(c.is_alphanumeric() || c == '\''))
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect();
    if said.iter().any(|w| NOT_VOLUME.contains(&w.as_str())) {
        return None;
    }
    // A literal menu title also excludes the opposite item if this one is disabled.
    if let [what, way] = said.as_slice()
        && what == "volume"
    {
        return match way.as_str() {
            "down" => Some(Volume::Down),
            "up" => Some(Volume::Up),
            _ => None,
        };
    }
    let says = |phrase: &&str| {
        let p: Vec<&str> = phrase.split(' ').collect();
        said.windows(p.len())
            .any(|w| w.iter().zip(&p).all(|(a, b)| a == b))
    };
    match (QUIETER.iter().any(says), LOUDER.iter().any(says)) {
        (true, false) => Some(Volume::Down),
        (false, true) => Some(Volume::Up),
        _ => None,
    }
}

/// Whether `cmd` is the item that moves the volume `way`: "Volume Down", "Decrease Volume".
fn moves(cmd: &MenuCommand, way: Volume) -> bool {
    cmd.path.last().is_some_and(|title| {
        let t = words(title);
        t.iter().any(|w| w == "volume") && t.iter().any(|w| way.titles().contains(&w.as_str()))
    })
}

/// The one enabled command that moves the volume the way the words ask ("knock it down a
/// notch" → Volume Down), if exactly one does. The `menu_name` rule takes it with no model.
pub fn volume_item<'a>(cmds: &'a [MenuCommand], transcript: &str) -> Option<&'a MenuCommand> {
    let way = volume_asked(transcript)?;
    let mut hits = cmds.iter().filter(|c| c.enabled && moves(c, way));
    let first = hits.next()?;
    hits.next().is_none().then_some(first)
}

/// The first greyed-out command whose whole title the words say ("flip shuffle" says
/// "Shuffle"). A volume request also names the item that moves it that way.
pub fn greyed_out<'a>(cmds: &'a [MenuCommand], transcript: &str) -> Option<&'a MenuCommand> {
    let said = words(transcript);
    let volume = volume_asked(transcript);
    cmds.iter().filter(|c| !c.enabled).find(|c| {
        volume.is_some_and(|way| moves(c, way))
            || c.path.last().is_some_and(|title| {
                let title = words(title);
                !title.is_empty() && title.iter().all(|t| said.contains(t))
            })
    })
}

/// The enabled commands whose titles the words touch, best first, at most `max`. Ties keep the
/// menu bar's order. Volume words ([`QUIETER`], [`LOUDER`]) count as the volume item's title:
/// the item that goes the other way is left out, and where the app has the asked one it is the
/// only command offered.
pub fn rank<'a>(
    cmds: &'a [MenuCommand],
    transcript: &str,
    max: usize,
) -> Vec<(&'a MenuCommand, f32)> {
    rank_hinted(cmds, transcript, None, max)
}

pub(crate) fn rank_hinted<'a>(
    cmds: &'a [MenuCommand],
    transcript: &str,
    hint: Option<ActionKind>,
    max: usize,
) -> Vec<(&'a MenuCommand, f32)> {
    let mut said = words(transcript);
    let asked = volume_asked(transcript);
    if let Some(asked) = asked {
        said.extend(
            ["volume"]
                .into_iter()
                .chain(asked.titles())
                .map(str::to_string),
        );
    }
    let mut scored: Vec<(&MenuCommand, f32)> = cmds
        .iter()
        .filter(|c| c.enabled && !asked.is_some_and(|a| moves(c, a.other())))
        .map(|c| (c, score(c, &said, hint)))
        .filter(|(_, s)| *s > 0.0)
        .collect();
    // Asked for volume, and the app has the item: offer that alone. The app's own name in the
    // words must not put "Quit Spotify" beside it.
    if let Some(asked) = asked
        && scored.iter().any(|(c, _)| moves(c, asked))
    {
        scored.retain(|(c, _)| moves(c, asked));
    }
    scored.sort_by(|a, b| b.1.total_cmp(&a.1));
    scored.truncate(max);
    scored
}

/// One of the window's own buttons, as Wingsuit names them.
pub fn window_button(el: &Element) -> bool {
    el.role == "AXButton" && WINDOW_BUTTON_LABELS.contains(&el.label.as_str())
}

/// Whether `transcript` names the window button labelled `label`: "close", "minimize",
/// "full screen", "zoom" (but not "zoom in" or "zoom out", which are the View menu's).
pub fn names_window_button(transcript: &str, label: &str) -> bool {
    let w: Vec<String> = transcript
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect();
    let has = |x: &str| w.iter().any(|v| v == x);
    match label {
        "close window" => has("close"),
        "minimize window" => has("minimize") || has("minimise"),
        "full screen" => {
            has("fullscreen") || w.windows(2).any(|p| p[0] == "full" && p[1] == "screen")
        }
        "zoom window" => w.iter().enumerate().any(|(i, v)| {
            v == "zoom" && !matches!(w.get(i + 1).map(String::as_str), Some("in" | "out"))
        }),
        _ => false,
    }
}
