//! The short, ranked, numbered list of things a decision model can pick from.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use strsim::jaro_winkler;
use wingsuit_proto::screen::{ActionKind, Element, MenuCommand, Rect, WindowRef, WindowSnapshot};
use wingsuit_proto::secret::names_secret;

use crate::menu;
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
    pub score: f32,
    pub line: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CandidateList {
    pub win: WindowRef,
    pub items: Vec<Candidate>,
}

impl CandidateList {
    /// Newline-joined lines, cut only at whole lines so the result is at most
    /// `max_chars` characters.
    pub fn render(&self, max_chars: usize) -> String {
        let mut out = String::new();
        let mut used = 0usize;
        for (i, c) in self.items.iter().enumerate() {
            let len = c.line.chars().count() + usize::from(i > 0);
            if used + len > max_chars {
                break;
            }
            if i > 0 {
                out.push('\n');
            }
            out.push_str(&c.line);
            used += len;
        }
        out
    }

    pub fn by_n(&self, n: u32) -> Option<&Candidate> {
        self.items.iter().find(|c| c.n == n)
    }

    /// `"7"` → the line for candidate 7.
    pub fn options(&self) -> BTreeMap<String, String> {
        self.items
            .iter()
            .map(|c| (c.n.to_string(), c.line.clone()))
            .collect()
    }
}

/// Enabled, has area, and has a role worth offering.
pub fn actionable(el: &Element) -> bool {
    el.enabled && el.frame.area() > 0.0 && ACTIONABLE_ROLES.contains(&el.role.as_str())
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

pub(crate) fn text_score_tokens(tokens: &[String], said: &[String]) -> f32 {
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

fn prior(el: &Element, hint: Option<ActionKind>) -> f32 {
    match (hint, el.role.as_str()) {
        (Some(ActionKind::Type), "AXTextField" | "AXTextArea") => 0.3,
        (Some(ActionKind::Click), "AXButton" | "AXMenuItem" | "AXLink") => 0.2,
        (Some(ActionKind::Scroll), "AXScrollArea") => 0.3,
        _ => 0.0,
    }
}

/// Text match + action prior (+0.05 when focused).
pub fn score(el: &Element, said: &[String], hint: Option<ActionKind>) -> f32 {
    text_score(el, said) + prior(el, hint) + if el.focused { 0.05 } else { 0.0 }
}

fn reading_order(a: &Rect, b: &Rect) -> Ordering {
    a.y.total_cmp(&b.y).then(a.x.total_cmp(&b.x))
}

/// Elements the picker may choose. A scroll area is only offered when the
/// hint says the user wants to scroll. OCR text is always offered.
fn eligible(el: &Element, hint: Option<ActionKind>) -> bool {
    actionable(el)
        // Text the OCR read in a sparse window ([`crate::sparse::merge_ocr`]) is clicked too.
        || (crate::ocr::is_ocr(el) && el.frame.area() > 0.0 && !el.label.trim().is_empty())
        || (hint == Some(ActionKind::Scroll)
            && el.role == "AXScrollArea"
            && el.enabled
            && el.frame.area() > 0.0)
}

/// Whether the words touch the label or value of anything in the window the picker could
/// choose (the window's own buttons aside).
pub fn any_match(snap: &WindowSnapshot, transcript: &str) -> bool {
    let said = words(transcript);
    snap.elements
        .iter()
        .filter(|e| eligible(e, None) && !menu::window_button(e))
        .any(|e| text_score(e, &said) > 0.0)
}

/// [`build_hiding`] with no secret typed earlier in the run.
pub fn build(
    snap: &WindowSnapshot,
    transcript: &str,
    hint: Option<ActionKind>,
    max: usize,
) -> CandidateList {
    build_hiding(snap, transcript, hint, max, &[])
}

/// The ranked, numbered list. Its lines never show a value or label that holds one of `typed`,
/// the secrets the pilot typed earlier in this run ([`line_hiding`]).
pub fn build_hiding(
    snap: &WindowSnapshot,
    transcript: &str,
    hint: Option<ActionKind>,
    max: usize,
    typed: &[String],
) -> CandidateList {
    let said = words(transcript);
    let mut scored: Vec<(&Element, f32, f32)> = snap
        .elements
        .iter()
        .filter(|e| eligible(e, hint) && e.frame.intersects(&snap.info.frame))
        // The window's own buttons only when the words name them: never a guess.
        .filter(|e| !menu::window_button(e) || menu::names_window_button(transcript, &e.label))
        .map(|e| (e, score(e, &said, hint), text_score(e, &said)))
        .collect();
    let any_text = scored.iter().any(|(_, _, t)| *t > 0.0);
    scored.sort_by(|a, b| {
        let by_score = if any_text {
            b.1.total_cmp(&a.1)
        } else {
            Ordering::Equal
        };
        by_score.then_with(|| reading_order(&a.0.frame, &b.0.frame))
    });
    let items = scored
        .into_iter()
        .take(max)
        .enumerate()
        .map(|(i, (e, s, _))| {
            let n = i as u32 + 1;
            Candidate {
                n,
                element_idx: e.idx,
                score: s,
                line: line_hiding(n, e, typed),
            }
        })
        .collect();
    CandidateList {
        win: snap.info.win,
        items,
    }
}

/// [`build_hiding`], with the app's menu-bar commands the words touch (at most `max_menus`,
/// enabled only) merged in by score and numbered with the elements. Returns the list and, for
/// each menu command in it, its number.
pub fn build_with_menus(
    snap: &WindowSnapshot,
    transcript: &str,
    hint: Option<ActionKind>,
    max: usize,
    typed: &[String],
    menus: &[MenuCommand],
    max_menus: usize,
) -> (CandidateList, Vec<(u32, MenuCommand)>) {
    let list = build_hiding(snap, transcript, hint, max, typed);
    let ranked = menu::rank_hinted(menus, transcript, hint, max_menus);
    if ranked.is_empty() {
        return (list, Vec::new());
    }
    enum Item<'a> {
        El(&'a Element),
        Menu(&'a MenuCommand),
    }
    let mut merged: Vec<(Item, f32)> = list
        .items
        .iter()
        .filter_map(|c| {
            let e = snap.elements.iter().find(|e| e.idx == c.element_idx)?;
            Some((Item::El(e), c.score))
        })
        .collect();
    // Stable: on a tie the element stays ahead; menus join in their own rank order.
    for (m, s) in ranked {
        let at = merged
            .iter()
            .position(|(_, t)| s > *t)
            .unwrap_or(merged.len());
        merged.insert(at, (Item::Menu(m), s));
    }
    let mut items = Vec::new();
    let mut menus_out = Vec::new();
    for (i, (item, s)) in merged.into_iter().enumerate() {
        let n = i as u32 + 1;
        match item {
            Item::El(e) => items.push(Candidate {
                n,
                element_idx: e.idx,
                score: s,
                line: line_hiding(n, e, typed),
            }),
            Item::Menu(m) => {
                items.push(Candidate {
                    n,
                    element_idx: menu::MENU_IDX_BASE + menus_out.len() as u32,
                    score: s,
                    line: menu::line(n, m),
                });
                menus_out.push((n, m.clone()));
            }
        }
    }
    (
        CandidateList {
            win: snap.info.win,
            items,
        },
        menus_out,
    )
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

/// Numbered app names for "open X", ranked like on-screen elements; ties keep
/// the input order.
pub fn app_candidates(apps: &[String], transcript: &str, max: usize) -> Vec<(u32, String)> {
    let said = words(transcript);
    let mut scored: Vec<(usize, f32)> = apps
        .iter()
        .enumerate()
        .map(|(i, a)| (i, text_score_tokens(&words(a), &said)))
        .collect();
    scored.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    scored
        .into_iter()
        .take(max)
        .enumerate()
        .map(|(i, (idx, _))| (i as u32 + 1, apps[idx].clone()))
        .collect()
}
