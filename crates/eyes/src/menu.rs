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

/// The enabled commands whose titles the words touch, best first, at most `max`. Ties keep the
/// menu bar's order.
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
    let said = words(transcript);
    let mut scored: Vec<(&MenuCommand, f32)> = cmds
        .iter()
        .filter(|c| c.enabled)
        .map(|c| (c, score(c, &said, hint)))
        .filter(|(_, s)| *s > 0.0)
        .collect();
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
