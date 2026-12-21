//! The numbered list of things on screen the agent can act on, nearest the words first.

use std::cmp::Ordering;
use std::collections::HashMap;

use strsim::jaro_winkler;
use wingsuit_proto::screen::{Element, Rect, WindowRef, WindowSnapshot};
use wingsuit_proto::secret::names_secret;

use crate::roles::{ACTIONABLE_ROLES, short_role};
use crate::text::words;

const MAX_LABEL_CHARS: usize = 60;
const MAX_VALUE_CHARS: usize = 40;

/// What a hidden value or label reads as in every line a model or a log sees.
pub const HIDDEN: &str = "(hidden)";

#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    /// 1-based number the model and the user refer to.
    pub n: u32,
    /// `Element::idx` in the snapshot this came from.
    pub element_idx: u32,
    pub line: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CandidateList {
    pub win: WindowRef,
    pub items: Vec<Candidate>,
}

impl CandidateList {
    pub fn by_n(&self, n: u32) -> Option<&Candidate> {
        self.items.iter().find(|c| c.n == n)
    }
}

/// Where an element of a web page sits, when it is not the page's own: in another document the
/// page embeds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    /// In a document that lies over the whole page.
    Front,
    /// In a document beside the page's own content.
    Embedded,
}

/// Enabled, has area, and has a role worth offering.
pub fn actionable(el: &Element) -> bool {
    el.enabled && el.frame.area() > 0.0 && ACTIONABLE_ROLES.contains(&el.role.as_str())
}

/// A row or cell that says nothing about itself.
fn nameless(el: &Element) -> bool {
    matches!(el.role.as_str(), "AXRow" | "AXCell")
        && el.label.trim().is_empty()
        && el.value.as_deref().is_none_or(|v| v.trim().is_empty())
}

/// The elements worth offering of those the window shows: the actionable ones, but not a
/// nameless row or cell that only holds others of them.
pub fn offered(snap: &WindowSnapshot) -> Vec<&Element> {
    let here = |e: &Element| actionable(e) && e.frame.intersects(&snap.info.frame);
    let holds_more = |i: usize, e: &Element| {
        // The order tells what is inside: paths name roles, not nodes.
        let inside = format!("{}/", e.path);
        snap.elements[i + 1..]
            .iter()
            .take_while(|x| x.path.starts_with(&inside))
            .any(here)
    };
    snap.elements
        .iter()
        .enumerate()
        .filter(|(i, e)| here(e) && !(nameless(e) && holds_more(*i, e)))
        .map(|(_, e)| e)
        .collect()
}

/// How well one on-screen token matches the spoken words (best over words).
fn token_match(t: &str, said: &[String]) -> f32 {
    said.iter()
        .map(|w| {
            if t == w {
                1.0
            } else if t.chars().count() >= 3
                && w.chars().count() >= 3
                && (t.starts_with(w.as_str()) || w.starts_with(t))
            {
                0.8
            } else if jaro_winkler(t, w) >= 0.9 {
                0.6
            } else {
                0.0
            }
        })
        .fold(0.0, f32::max)
}

fn text_score_tokens(tokens: &[String], said: &[String]) -> f32 {
    let m: Vec<f32> = tokens.iter().map(|t| token_match(t, said)).collect();
    let best = m.iter().copied().fold(0.0, f32::max);
    let hits = m.iter().filter(|x| **x > 0.0).count();
    best + 0.25 * hits as f32 / tokens.len().max(1) as f32
}

fn element_tokens(el: &Element) -> Vec<String> {
    let mut t = words(&el.label);
    // A password field's value is never matched against (or sent with) anything.
    if let Some(v) = el.value.as_ref().filter(|_| !el.secure) {
        t.extend(words(v));
    }
    t
}

fn text_score(el: &Element, said: &[String]) -> f32 {
    text_score_tokens(&element_tokens(el), said)
}

/// A window's own buttons as the driver names them: macOS gives them only a subrole
/// (`wingsuit_hands::cua::WINDOW_BUTTONS`).
const WINDOW_BUTTONS: [&str; 4] = [
    "close window",
    "minimize window",
    "full screen",
    "zoom window",
];

pub fn window_button(el: &Element) -> bool {
    el.role == "AXButton" && WINDOW_BUTTONS.contains(&el.label.as_str())
}

fn reading_order(a: &Rect, b: &Rect) -> Ordering {
    a.y.total_cmp(&b.y).then(a.x.total_cmp(&b.x))
}

/// [`build_hiding`] with no secret typed earlier in the run.
pub fn build(snap: &WindowSnapshot, transcript: &str, max: usize) -> CandidateList {
    build_hiding(snap, transcript, max, &[])
}

/// The ranked, numbered list: at most `max` elements, those the words touch first, else in
/// reading order. The window's own buttons always follow them, on top of `max`: the model may
/// need them, and they never take a better element's place. The lines never show a value or
/// label that holds one of `typed`, the secrets the pilot typed earlier in this run
/// ([`line_hiding`]).
pub fn build_hiding(
    snap: &WindowSnapshot,
    transcript: &str,
    max: usize,
    typed: &[String],
) -> CandidateList {
    build_placed(snap, transcript, max, typed, &HashMap::new())
}

/// [`build_hiding`] for a web page: `places` says which elements (by [`Element::idx`]) are in a
/// document the page embeds. What is in front of the page comes before everything else, and
/// each such line ends in ` · in front` or ` · embedded`.
pub fn build_placed(
    snap: &WindowSnapshot,
    transcript: &str,
    max: usize,
    typed: &[String],
    places: &HashMap<u32, Place>,
) -> CandidateList {
    let said = words(transcript);
    let (buttons, mut scored): (Vec<_>, Vec<_>) = offered(snap)
        .into_iter()
        .map(|e| (e, text_score(e, &said)))
        .partition(|(e, _)| window_button(e));
    let any_text = scored.iter().any(|(_, t)| *t > 0.0);
    let score = |e: &Element, text: f32| text + if e.focused { 0.05 } else { 0.0 };
    let front = |e: &Element| places.get(&e.idx) == Some(&Place::Front);
    let shows = |e: &Element| e.frame.shows_in(&snap.info.frame);
    scored.sort_by(|(a, at), (b, bt)| {
        let by_score = if any_text {
            score(b, *bt).total_cmp(&score(a, *at))
        } else {
            Ordering::Equal
        };
        // Of two that answer the words as well, the page's own comes before an advert's.
        let as_good = any_text && *at > 0.0 && *bt > 0.0;
        let own = if as_good {
            places
                .contains_key(&a.idx)
                .cmp(&places.contains_key(&b.idx))
        } else {
            Ordering::Equal
        };
        front(b)
            .cmp(&front(a))
            .then(by_score)
            .then(own)
            // An empty cell can be one to fill in, and says nothing about itself.
            .then_with(|| nameless(a).cmp(&nameless(b)))
            // What the window shows now before what a page holds above or below that.
            .then_with(|| shows(b).cmp(&shows(a)))
            .then_with(|| reading_order(&a.frame, &b.frame))
    });
    scored.truncate(max);
    // Ranking changes with focus and the request. Give the planner the actual
    // positions of editors in the same row, independent of their numbers.
    let editors: Vec<_> = scored
        .iter()
        .map(|(e, _)| *e)
        .filter(|e| {
            matches!(
                e.role.as_str(),
                "AXTextArea" | "AXTextField" | "AXSearchField"
            ) && shows(e)
        })
        .collect();
    let items = scored
        .into_iter()
        .chain(buttons)
        .enumerate()
        .map(|(i, (e, _))| {
            let n = i as u32 + 1;
            let mut line = line_hiding(n, e, typed);
            if editors.iter().any(|other| other.idx == e.idx) {
                let f = e.frame;
                let mut left = 0;
                let mut right = 0;
                for other in &editors {
                    let g = other.frame;
                    if other.role != e.role || g.y >= f.y + f.h || f.y >= g.y + g.h {
                        continue;
                    }
                    left += usize::from(g.x + g.w <= f.x);
                    right += usize::from(f.x + f.w <= g.x);
                }
                match (left, right) {
                    (0, 0) => {}
                    (0, _) => line.push_str(" · left editor"),
                    (_, 0) => line.push_str(" · right editor"),
                    _ => line.push_str(&format!(
                        " · editor {} of {} from left",
                        left + 1,
                        left + right + 1
                    )),
                }
            }
            match places.get(&e.idx) {
                Some(Place::Front) => line.push_str(" · in front"),
                Some(Place::Embedded) => line.push_str(" · embedded"),
                None => {}
            }
            Candidate {
                n,
                element_idx: e.idx,
                line,
            }
        })
        .collect();
    CandidateList {
        win: snap.info.win,
        items,
    }
}

/// Collapse whitespace runs, then cut to `max` chars, ending in `…` when cut.
fn clip(s: &str, max: usize) -> String {
    let flat = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max {
        flat
    } else {
        let mut cut: String = flat.chars().take(max - 1).collect();
        cut.push('…');
        cut
    }
}

/// [`line_hiding`] with no secret typed earlier in the run.
pub fn line(n: u32, el: &Element) -> String {
    line_hiding(n, el, &[])
}

/// Whether `text` holds one of `typed`, the secrets typed earlier in the run.
fn holds(text: &str, typed: &[String]) -> bool {
    typed
        .iter()
        .any(|t| !t.is_empty() && text.contains(t.as_str()))
}

/// `text` with every one of `typed`, the secrets typed earlier in the run, masked as
/// [`HIDDEN`]: for free text built from a snapshot (the focused field's name, a field's value).
pub fn hide(text: &str, typed: &[String]) -> String {
    let mut out = text.to_string();
    for t in typed.iter().filter(|t| !t.is_empty()) {
        out = out.replace(t.as_str(), HIDDEN);
    }
    out
}

/// `{n}. {role} "{label}"`, then ` = "{value}"`, ` · focused` and ` · selected` when they apply. The line goes
/// to the picker, to models and to the training log, so:
/// - a secure (password) field never shows its value;
/// - a field whose name names a secret ([`names_secret`]: a plain CVC or PIN box) shows its
///   value as [`HIDDEN`];
/// - a value or label that holds one of `typed`, the secrets the pilot typed earlier in this
///   run, shows as [`HIDDEN`].
pub fn line_hiding(n: u32, el: &Element, typed: &[String]) -> String {
    let label = if holds(&el.label, typed) {
        HIDDEN.to_string()
    } else {
        clip(&el.label, MAX_LABEL_CHARS)
    };
    let mut s = format!("{n}. {} \"{label}\"", short_role(&el.role));
    if let Some(v) = el
        .value
        .as_deref()
        .filter(|v| !el.secure && !v.trim().is_empty())
    {
        let v = if names_secret(&el.label) || holds(v, typed) {
            HIDDEN.to_string()
        } else {
            clip(v, MAX_VALUE_CHARS)
        };
        s.push_str(&format!(" = \"{v}\""));
    }
    if el.focused {
        s.push_str(" · focused");
    }
    if el.selected {
        s.push_str(" · selected");
    }
    s
}
