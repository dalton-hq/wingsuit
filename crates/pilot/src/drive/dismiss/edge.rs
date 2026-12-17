//! A docked panel can hide otherwise enabled controls. The only point we
//! consider is an isolated collapse handle *outside* the embedded content.
//! A label, an arrow or the presence of an iframe alone is insufficient.
use super::*;

pub(in crate::drive) fn docked<'a>(
    snap: &'a WindowSnapshot,
    root: &Element,
) -> Option<&'a Element> {
    let win = snap.info.frame;
    if !outer(root) || !win.intersects(&root.frame) || !snap.info.on_screen {
        return None;
    }
    let mut frames = snap.elements.iter().filter(|e| {
        let f = e.frame;
        e.role == "AXWebArea"
            && e.path.strip_prefix(&root.path) == Some("/AXWebArea")
            && !e.secure
            && matches!(
                e.label.trim().to_ascii_lowercase().as_str(),
                "advertisement" | "advert" | "ad" | "banner" | "overlay"
            )
            && encloses(win, f)
            && encloses(root.frame, f)
            && (win.y + win.h - f.y - f.h).abs() <= 10.
            && (f.center().0 - win.center().0).abs() <= 12.
            && f.w >= win.w * 0.25
            && f.w >= f.h * 2.
            && (36.0..=win.h * 0.42).contains(&f.h)
    });
    let frame = frames.next()?;
    frames.next().is_none().then_some(frame)
}

fn panel<'a>(snap: &'a WindowSnapshot, root: &Element) -> Option<&'a Element> {
    let frame = docked(snap, root)?;
    if !snap.elements.iter().any(|e| {
        e.enabled
            && !e.secure
            && e.role == "AXButton"
            && e.path.strip_prefix(&root.path) == Some("/AXButton")
            && encloses(frame.frame, e.frame)
    }) {
        return None;
    }
    Some(frame)
}

pub(super) fn bind(snap: &WindowSnapshot, root: &Element, icon: Rect) -> Option<Anchor> {
    let element = panel(snap, root)?;
    let f = element.frame;
    let (x, y) = icon.center();
    // Recheck an exclusion zone larger than the proposed hit area. Never
    // click inside a child frame, on a labelled action or through a second layer.
    let guard = Rect {
        x: x - 14.,
        y: y - 8.,
        w: 28.,
        h: 16.,
    };
    if (x - f.center().0).abs() > 6.
        || !(11.0..=38.).contains(&(f.y - y))
        || !encloses(guard, icon)
        || !encloses(root.frame, guard)
        || !encloses(snap.info.frame, guard)
        || snap.elements.iter().any(|other| {
            !std::ptr::eq(other, root)
                && guard.intersects(&other.frame)
                && (other.secure
                    || !matches!(other.role.as_str(), "AXWindow" | "AXScrollArea" | "AXGroup")
                    || !root
                        .path
                        .strip_prefix(&other.path)
                        .is_some_and(|p| p.starts_with('/')))
        })
    {
        return None;
    }
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hash = DefaultHasher::new();
    super::super::interactive::control_state(snap).hash(&mut hash);
    for button in snap.elements.iter().filter(|e| {
        super::super::link::in_document(e) && e.role == "AXButton" && e.frame.intersects(&f)
    }) {
        let r = button.frame;
        (
            &button.path,
            &button.label,
            &button.value,
            button.enabled,
            button.secure,
            [r.x, r.y, r.w, r.h].map(f64::to_bits),
        )
            .hash(&mut hash);
    }
    Some(Anchor {
        viewport: root.frame,
        frame: f,
        path: element.path.clone(),
        label: element.label.clone(),
        value: element.value.clone(),
        native: None,
        covered: Some(hash.finish()),
    })
}

/// A centered, monochrome, downward chevron on a protruding tab. Measure
/// the rim, background and tab from the current image on both sides. No
/// matching against screenshot templates or page-specific coordinates.
pub(super) fn scan(snap: &WindowSnapshot, root: &Element, image: &Image<'_>) -> Option<Rect> {
    let f = panel(snap, root)?.frame;
    let mid = f.center().0.round() as i32;
    let bottom = f.y.round() as i32;
    if mid.unsigned_abs() > 1_000_000 || bottom.unsigned_abs() > 1_000_000 {
        return None;
    }
    let tone = |x, y| image.tone(mid + x, bottom - y);
    let bg = tone(0, 3)?;
    let flat = |x, y| tone(x, y).map(|v| v.abs_diff(bg) <= 15);
    // First find the horizontal join between the panel and the handle.
    let join = (3..=15).find(|&y| flat(-58, y) == Some(false) && flat(58, y) == Some(false))?;
    for y in 2..join {
        for x in (-58..=58).step_by(3) {
            if !flat(x, y)? {
                return None;
            }
        }
    }
    let wing = |sign: i32| (12..=55).find(|&x| flat(sign * x, join + 4) == Some(false));
    let (left, right) = (wing(-1)?, wing(1)?);
    let center = (right - left) / 2;
    let half = (left + right) / 2;
    if center.abs() > 5 || !(19..=49).contains(&half) {
        return None;
    }
    let top = (join + 8..=join + 42).find(|&y| flat(center + half / 2, y) == Some(false))?;
    if top - join < 18 || top - join > half * 3 / 2 {
        return None;
    }
    // A button must protrude into a contrasting backdrop. A V printed
    // anywhere in the panel, or floating over a link, is ineligible.
    for y in join + 2..top - 2 {
        for sign in [-1, 1] {
            if !flat(center + sign * (half - 5), y)?
                || tone(center + sign * (half + 6), y)?.abs_diff(bg) < 44
            {
                return None;
            }
        }
    }
    for x in -half..=half {
        if tone(center + x, top + 4)?.abs_diff(bg) < 44 {
            return None;
        }
    }
    let mut ink = vec![];
    for y in join + 2..top - 2 {
        for x in (-half + 6)..=(half - 6) {
            if tone(center + x, y)?.abs_diff(bg) > 54 {
                ink.push((x, y));
            }
        }
    }
    let lo = ink.iter().map(|v| v.1).min()?;
    let hi = ink.iter().map(|v| v.1).max()?;
    let span = ink.iter().map(|v| v.0.abs()).max()?;
    if !(5..=13).contains(&span)
        || !(4..=14).contains(&(hi - lo))
        || (span - (hi - lo)).abs() > 3
        || lo - join < 4
        || top - hi < 4
        || ((lo + hi) - (join + top)).abs() > 6
    {
        return None;
    }
    // Each stroke ascends away from the center with near-unit slope.
    for x in -span + 1..span {
        if !ink.iter().any(|&(a, _)| a == x) {
            return None;
        }
    }
    for &(x, y) in &ink {
        if ((y - lo) - x.abs()).abs() > 2 {
            return None;
        }
    }
    let icon = Rect {
        x: f64::from(mid + center) - 7.,
        y: f64::from(bottom) - f64::from(hi + lo) * 0.5 - 5.,
        w: 14.,
        h: 10.,
    };
    bind(snap, root, icon)?;
    Some(icon)
}
