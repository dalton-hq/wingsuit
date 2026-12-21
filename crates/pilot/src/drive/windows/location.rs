//! Physical screens have global geometry. For Spaces we know only whether a
//! window is on the current desktop or on a desktop that isn't showing.
use super::{Rect, WindowInfo, WindowQuestion};

pub(super) fn focused(windows: &[WindowInfo]) -> Option<&WindowInfo> {
    let mut focused = windows.iter().filter(|w| w.on_screen && w.focused);
    let first = focused.next()?;
    focused.next().is_none().then_some(first)
}

fn valid(r: Rect) -> bool {
    r.w > 0. && r.h > 0. && [r.x, r.y, r.w, r.h].into_iter().all(f64::is_finite)
}

/// A straddling window belongs to the display showing most of it, in global points.
/// A desktop that isn't visible cannot be located on a physical display.
pub(super) fn screen(frames: &[Rect], w: &WindowInfo) -> Option<usize> {
    if !w.on_screen || w.other_desktop || !valid(w.frame) {
        return None;
    }
    let r = w.frame;
    let mut area = 0.;
    let mut best = None;
    for (i, f) in frames.iter().enumerate() {
        if !valid(*f) {
            return None;
        }
        let width = (r.x + r.w).min(f.x + f.w) - r.x.max(f.x);
        let height = (r.y + r.h).min(f.y + f.h) - r.y.max(f.y);
        if width > 0. && height > 0. && width * height >= area {
            best = (width * height > area).then_some(i);
            area = width * height;
        }
    }
    best
}

pub(super) fn label(frames: &[Rect], i: usize) -> String {
    if i == 0 {
        return "screen 1 (main)".into();
    }
    let (x, y) = frames[i].center();
    let (mx, my) = frames[0].center();
    let side = if (x - mx).abs() >= (y - my).abs() {
        if x < mx { "left of" } else { "right of" }
    } else if y < my {
        "above"
    } else {
        "below"
    };
    format!("screen {} ({side} main)", i + 1)
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Place {
    Screen(usize, Rect),
    OtherDesktop,
    CurrentDesktop,
}

impl Place {
    pub(super) fn matches(self, w: &WindowInfo, frames: &[Rect]) -> bool {
        match self {
            Self::Screen(i, frame) => frames.get(i) == Some(&frame) && screen(frames, w) == Some(i),
            Self::OtherDesktop => !w.on_screen && w.other_desktop,
            Self::CurrentDesktop => w.on_screen,
        }
    }
}

pub(super) fn number(word: &str) -> Option<usize> {
    match word {
        "one" => Some(1),
        "two" => Some(2),
        "three" => Some(3),
        _ => word.parse().ok(),
    }
}

/// Only the user's words can supply a location. An unavailable display,
/// conflicting cues and an unknown Space number are different from no cue.
pub(super) fn location(
    frames: &[Rect],
    words: &[&str],
    windows: &[WindowInfo],
) -> Result<Option<Place>, WindowQuestion> {
    let mut place = None;
    for pair in words.windows(2) {
        let [before, after] = [pair[0], pair[1]];
        let display = |s: &str| matches!(s, "screen" | "display" | "monitor");
        let cue = if after == "desktop" {
            match before {
                "other" | "another" => Place::OtherDesktop,
                "this" | "current" => Place::CurrentDesktop,
                "first" | "second" | "third" => return Err(WindowQuestion::default()),
                _ => continue,
            }
        } else if before == "desktop" && number(after).is_some() {
            return Err(WindowQuestion::default());
        } else if display(before)
            && let Some(n) = number(after)
        {
            let i = n.checked_sub(1).ok_or_else(WindowQuestion::default)?;
            Place::Screen(i, *frames.get(i).ok_or_else(WindowQuestion::default)?)
        } else if display(after) {
            let index = match before {
                "main" | "first" | "primary" => 0,
                "second" => 1,
                "third" => 2,
                "this" | "other" | "current" => {
                    let here = focused(windows)
                        .and_then(|w| screen(frames, w))
                        .ok_or_else(WindowQuestion::default)?;
                    if before != "other" {
                        here
                    } else if frames.len() == 2 {
                        1 - here
                    } else {
                        return Err(WindowQuestion::default());
                    }
                }
                "left" | "right" | "upper" | "top" | "lower" | "bottom" => {
                    if frames.len() < 2 {
                        return Err(WindowQuestion::default());
                    }
                    // A taller display to the right is not also the upper display.
                    frames
                        .iter()
                        .enumerate()
                        .position(|(i, r)| {
                            frames.iter().enumerate().all(|(j, f)| {
                                i == j
                                    || match before {
                                        "left" => r.x + r.w <= f.x,
                                        "right" => r.x >= f.x + f.w,
                                        "upper" | "top" => r.y + r.h <= f.y,
                                        _ => r.y >= f.y + f.h,
                                    }
                            })
                        })
                        .ok_or_else(WindowQuestion::default)?
                }
                _ => continue,
            };
            Place::Screen(
                index,
                *frames.get(index).ok_or_else(WindowQuestion::default)?,
            )
        } else {
            continue;
        };
        if place.is_some_and(|p| p != cue) {
            return Err(WindowQuestion::default());
        }
        place = Some(cue);
    }
    Ok(place)
}

pub(super) fn wanted_screen(
    frames: &[Rect],
    request: &str,
    windows: &[WindowInfo],
) -> Option<usize> {
    match location(
        frames,
        &request.split_whitespace().collect::<Vec<_>>(),
        windows,
    ) {
        Ok(Some(Place::Screen(i, _))) => Some(i),
        _ => None,
    }
}
