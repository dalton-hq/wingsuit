//! The loop shows what it means: a turn's `show` names elements by this turn's numbers, and
//! the core marks them on screen with a circle and, given a caption, an arrow-and-note.
//!
//! Marks are drawn only where the user can see them: over a window that is on screen and not
//! covered by another app's window.

use serde::{Deserialize, Deserializer};
use serde_json::{Value, json};
use wingsuit_proto::messages::{CoreMsg, Mark};
use wingsuit_proto::screen::{Element, Rect, WindowInfo, WindowRef, WindowSnapshot};
use wingsuit_trace::names;

use crate::agent::AgentCtx;
use crate::sysprompt;

/// At most this many element numbers in one `show`.
pub const MAX_SHOW_N: usize = 20;
/// A caption is cut to this many characters when drawn.
pub const MAX_CAPTION: usize = 40;
/// One window in front over at least this share of the mark hides it.
const COVERED_SHARE: f64 = 0.25;
/// An element at most this many points from where it was is still where the model read it.
const DRIFT: f64 = 4.0;

/// The turn's request to mark things on screen: elements by their numbers (`n`) and `<text>`
/// lines by their t-numbers (`t`, the `3` of `t3.`).
#[derive(Debug, Clone, PartialEq)]
pub struct Show {
    pub n: Vec<u32>,
    pub t: Vec<u32>,
    pub text: Option<String>,
}

/// Reads a turn's `show` leniently: marks are decoration, so a malformed one is cleaned or
/// dropped, never a reason to reject the turn. Numbers that are not whole and in range go;
/// anything but an object with a number list (`n` or `t`) is no `show`.
pub(crate) fn lenient<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Show>, D::Error> {
    let v = Value::deserialize(d)?;
    let numbers = |key: &str| {
        v.get(key).and_then(Value::as_array).map(|a| {
            a.iter()
                .filter_map(|n| u32::try_from(n.as_u64()?).ok())
                .collect::<Vec<_>>()
        })
    };
    let (n, t) = (numbers("n"), numbers("t"));
    if n.is_none() && t.is_none() {
        return Ok(None);
    }
    Ok(Some(Show {
        n: n.unwrap_or_default(),
        t: t.unwrap_or_default(),
        text: v.get("text").and_then(Value::as_str).map(str::to_string),
    }))
}

/// The bounding box of the frames with positive width and height.
pub fn union(frames: &[Rect]) -> Option<Rect> {
    let mut it = frames.iter().filter(|f| f.w > 0.0 && f.h > 0.0);
    let first = it.next()?;
    let (mut x0, mut y0) = (first.x, first.y);
    let (mut x1, mut y1) = (first.x + first.w, first.y + first.h);
    for f in it {
        x0 = x0.min(f.x);
        y0 = y0.min(f.y);
        x1 = x1.max(f.x + f.w);
        y1 = y1.max(f.y + f.h);
    }
    Some(Rect {
        x: x0,
        y: y0,
        w: x1 - x0,
        h: y1 - y0,
    })
}

/// Whether the user can see `rect` in `win`: the window is in the list and on screen, and no
/// single on-screen window in front of it (other than Wingsuit's own and system chrome, as
/// [`sysprompt::is_chrome`] knows them) covers a quarter of the rect or more. `front_to_back`
/// is the driver's window list, in z-order.
pub fn visible(front_to_back: &[WindowInfo], win: WindowRef, rect: &Rect) -> bool {
    let Some(at) = front_to_back.iter().position(|w| w.win == win) else {
        return false;
    };
    if !front_to_back[at].on_screen || rect.area() <= 0.0 {
        return false;
    }
    let limit = rect.area() * COVERED_SHARE;
    !front_to_back[..at].iter().any(|w| {
        w.on_screen
            && !sysprompt::is_chrome(w)
            && intersection(&w.frame, rect).is_some_and(|o| o.area() >= limit)
    })
}

/// Marks `frames` in `win`: a circle around them, cut to the window, and, with a caption, an
/// arrow-and-note pointing at it. Draws nothing after a stop, without a usable frame, or when
/// the user cannot see the spot (the window list fails, the window is off screen or covered,
/// or the spot lies outside it). True when drawn.
pub async fn draw(
    ctx: &AgentCtx,
    win: &WindowInfo,
    frames: &[Rect],
    text: Option<&str>,
    utterance: u64,
) -> bool {
    if ctx.cancel.is_cancelled() {
        return false;
    }
    let Some(rect) = union(frames) else {
        return false;
    };
    // On screen is all that matters here, and the on-screen listing is the cheap one.
    let Ok(windows) = ctx.driver.visible_windows().await else {
        return false;
    };
    // An element's frame can run past its window (a long text view): mark only what shows.
    let Some(rect) = windows
        .iter()
        .find(|w| w.win == win.win)
        .and_then(|w| intersection(&rect, &w.frame))
    else {
        return false;
    };
    if ctx.cancel.is_cancelled() || !visible(&windows, win.win, &rect) {
        return false;
    }
    let n = frames.len();
    let send = |mark: Mark, kind: &str| {
        ctx.ui.send(CoreMsg::OverlayDraw {
            id: ctx.ids.next(),
            mark,
            ttl_ms: Some(ctx.cfg.mark_ttl_ms),
        });
        ctx.tracer.mark(
            names::OVERLAY_SHOWN,
            Some(utterance),
            Some(&ctx.name),
            json!({"mark": kind, "n": n}),
        );
    };
    send(Mark::Circle { rect }, "circle");
    if let Some(text) = text.map(caption).filter(|t| !t.is_empty()) {
        send(Mark::ArrowNote { target: rect, text }, "arrow_note");
    }
    true
}

/// The caption on one line, cut to [`MAX_CAPTION`] characters with an ellipsis.
fn caption(text: &str) -> String {
    let one = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() > MAX_CAPTION {
        let cut: String = one.chars().take(MAX_CAPTION - 1).collect();
        format!("{}…", cut.trim_end())
    } else {
        one
    }
}

/// Whether `after` shows over `rect` what `before` showed there: the same elements, with the
/// same words, where they were give or take a few points. A dialog that opened over the mark,
/// a page that scrolled or words that changed under it mean the mark could be wrong.
pub fn unchanged(before: &WindowSnapshot, after: &WindowSnapshot, rect: &Rect) -> bool {
    let (mut was, now) = (under(before, rect), under(after, rect));
    was.len() == now.len()
        && now
            .iter()
            .all(|e| match was.iter().position(|w| same(w, e)) {
                Some(i) => {
                    was.swap_remove(i);
                    true
                }
                None => false,
            })
}

/// The elements of `snap` that reach into `rect`.
fn under<'a>(snap: &'a WindowSnapshot, rect: &Rect) -> Vec<&'a Element> {
    snap.elements
        .iter()
        .filter(|e| intersection(&e.frame, rect).is_some())
        .collect()
}

/// The same element, give or take a few points of drift.
fn same(a: &Element, b: &Element) -> bool {
    let near = |p: f64, q: f64| (p - q).abs() <= DRIFT;
    a.role == b.role
        && a.label == b.label
        && a.value == b.value
        && near(a.frame.x, b.frame.x)
        && near(a.frame.y, b.frame.y)
        && near(a.frame.w, b.frame.w)
        && near(a.frame.h, b.frame.h)
}

/// The rect two rects share, when it has an area.
fn intersection(a: &Rect, b: &Rect) -> Option<Rect> {
    let x = a.x.max(b.x);
    let y = a.y.max(b.y);
    let w = (a.x + a.w).min(b.x + b.w) - x;
    let h = (a.y + a.h).min(b.y + b.h) - y;
    (w > 0.0 && h > 0.0).then_some(Rect { x, y, w, h })
}
