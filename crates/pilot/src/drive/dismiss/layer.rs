//! A viewport cover contains a locally bound document. Its own close button
//! is eligible only outside the embedded material and only via native AXPress.
use super::{
    Element, Image, Native, Rect, WebButtonLayer, WebRequest, WindowSnapshot, encloses, outer,
};

pub(super) fn visible(window: Rect, root: Rect) -> Rect {
    let x = root.x.max(window.x);
    let y = root.y.max(window.y);
    Rect {
        x,
        y,
        w: (root.x + root.w).min(window.x + window.w) - x,
        h: (root.y + root.h).min(window.y + window.h) - y,
    }
}

fn covers(e: &Element, root: &Element, view: Rect) -> bool {
    let f = visible(view, e.frame);
    e.role == "AXWebArea" && !std::ptr::eq(e, root) && f.w >= view.w * 0.9 && f.h >= view.h * 0.9
}

pub(super) fn suspected(snap: &WindowSnapshot, root: &Element) -> bool {
    let view = visible(snap.info.frame, root.frame);
    snap.elements.iter().any(|e| {
        covers(e, root, view)
            // A partial refresh may drop just the layer, leaving its
            // exposed controls. This veto supplies no button authority.
            || closing(e)
                && child(e,root)==Some("AXWebArea/AXButton")
                && e.frame.intersects(&view)
                && snap.elements.iter().any(|material| {
                    let c=material.frame;
                    material.role=="AXWebArea" && child(material,root)==Some("AXWebArea/AXWebArea")
                        && encloses(view,c)
                        && (c.center().0-view.center().0).abs() <= 4.
                        && (c.center().1-view.center().1).abs() <= view.h*0.12
                        && c.y>=e.frame.y+e.frame.h
                        && c.w>=e.frame.w*4.
                })
    })
}

fn authority(url: &str) -> Option<&str> {
    if url
        .chars()
        .any(|c| c.is_control() || c.is_whitespace() || c == '\\')
    {
        return None;
    }
    let (netloc, _) = crate::web::https_parts(url)?;
    let host = match netloc.split_once(':') {
        Some((host, port)) if port.parse::<u16>().is_ok_and(|n| n > 0) => host,
        Some(_) => return None,
        None => netloc,
    };
    host.split('.')
        .all(|label| {
            !label.is_empty()
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
        .then_some(netloc)
}

fn closing(e: &Element) -> bool {
    e.role == "AXButton"
        && (e.label.eq_ignore_ascii_case("close ad")
            || e.label.eq_ignore_ascii_case("close advertisement"))
}

fn child<'a>(e: &'a Element, parent: &Element) -> Option<&'a str> {
    e.path.strip_prefix(&parent.path)?.strip_prefix('/')
}

/// The driver exports a layer address only after checking actual parent
/// indices. Independently check its exact visible bounds and the contiguous
/// subtree in document order, never a similarly shaped sibling document.
pub(super) fn candidate<'a>(
    snap: &'a WindowSnapshot,
    root: &Element,
) -> Option<(&'a Element, Native)> {
    let view = visible(snap.info.frame, root.frame);
    let mut layers = snap
        .elements
        .iter()
        .enumerate()
        .filter(|(_, e)| covers(e, root, view));
    let (index, layer) = layers.next()?;
    let url = layer.value.as_ref()?;
    let page = WebRequest {
        url: root.value.clone()?,
        browser: None,
    };
    if layers.next().is_some()
        || !outer(root)
        || layer.secure
        || layer.frame != view
        || child(layer, root) != Some("AXWebArea")
        || url.contains(['?', '#'])
        || *url == page.url
        || !authority(url)?.eq_ignore_ascii_case(authority(&page.url)?)
        || !page.matches_exactly(snap, &snap.info)
    {
        return None;
    }

    let mut close = None;
    let mut content = None;
    for e in &snap.elements[index + 1..] {
        let Some(tail) = child(e, layer) else {
            break;
        };
        match tail {
            "AXButton" if closing(e) && close.is_none() => close = Some(e),
            "AXWebArea" if e.role == "AXWebArea" && !e.secure && content.is_none() => {
                content = Some(e.frame)
            }
            path if content.is_some() && path.starts_with("AXWebArea/") => (),
            _ => return None,
        }
    }
    let button = close?;
    let (b, c) = (button.frame, content?);
    let gap = c.y - b.y - b.h;
    let offset = b.x + b.w - c.x - c.w;
    if button.secure
        || !button.enabled
        || button.token.is_empty()
        || button.value.as_deref().is_some_and(|v| !v.is_empty())
        || !encloses(view, b)
        || !encloses(view, c)
        || b.intersects(&c)
        || !(14.0..=42.0).contains(&b.h)
        || !(1.2..=5.0).contains(&(b.w / b.h))
        || !(0.25..=1.5).contains(&(gap / b.h))
        || !(0.0..=0.55).contains(&(offset / b.h))
        || !(0.16..=0.9).contains(&(c.w / view.w))
        || !(0.12..=0.8).contains(&(c.h / view.h))
        || (c.center().0 - view.center().0).abs() > 2.
        || (c.center().1 - view.center().1).abs() > b.h
        || c.w < b.w * 4.
        || c.h < b.h * 3.
    {
        return None;
    }

    let mut clipped = None;
    for (i, e) in snap.elements.iter().enumerate() {
        if std::ptr::eq(e, button) {
            continue;
        }
        if e.token == button.token || closing(e) && e.frame.intersects(&view) {
            return None;
        }
        if !e.frame.intersects(&b) || std::ptr::eq(e, layer) || std::ptr::eq(e, root) {
            continue;
        }
        if e.secure {
            return None;
        }
        if child(root, e).is_some()
            && e.path.rsplit('/').next() == Some(e.role.as_str())
            && encloses(e.frame, b)
        {
            continue;
        }
        // A wider document may be clipped by a narrow, earlier sibling.
        // Require the actual clipping parent to miss the action entirely.
        if i >= index || e.role != "AXWebArea" || child(e, layer) != Some("AXWebArea") {
            return None;
        }
        let parent = snap.elements[..i].last()?;
        if parent.role != "AXWebArea"
            || child(parent, root) != Some("AXWebArea")
            || parent.secure
            || e.frame.x != parent.frame.x
            || e.frame.y != parent.frame.y
            || parent.frame.intersects(&b)
            || !encloses(e.frame, parent.frame)
            || clipped.replace((parent.frame, e.frame)).is_some()
        {
            return None;
        }
    }
    let web = WebButtonLayer {
        address: url.clone(),
        frame: view,
    };
    Some((
        button,
        Native {
            content: c,
            layer: Some(web),
            underneath: clipped.map(|p| p.0),
            covered: clipped.map(|p| p.1),
        },
    ))
}

pub(super) fn scan(snap: &WindowSnapshot, root: &Element, image: &Image<'_>) -> Option<Rect> {
    let (button, proof) = candidate(snap, root)?;
    let (b, c) = (button.frame, proof.content);
    if c.x.abs() > 1e6 || c.y.abs() > 1e6 {
        return None;
    }
    // Measure a closed, bright rim independently of the frame's contents.
    // Every edge must transition to the shaded page outside the card.
    let (x, y) = (c.x.round() as i32, c.y.round() as i32);
    let (r, bottom) = ((c.x + c.w).round() as i32, (c.y + c.h).round() as i32);
    let rim = |x: i32, y: i32, dx: i32, dy: i32| {
        let limit = (b.h * 0.7) as i32;
        for d in 2..=limit {
            let (mut paper, mut shade) = (0, 0);
            for i in 1..16 {
                let u = x + d * dx + dy.abs() * (c.w as i32 * i / 16);
                let v = y + d * dy + dx.abs() * (c.h as i32 * i / 16);
                match image.tone(u, v) {
                    Some(222..) => paper += 1,
                    Some(..=185) => shade += 1,
                    _ => (),
                }
            }
            if paper < 14 {
                // A narrow playback indicator can cap an otherwise
                // complete white rim. It must sit *outside* the content
                // with white padding below and a shaded page above.
                if dy == -1 && d >= 5 && shade == 0 {
                    let max = (limit - d).min(d - 1).min((b.h / 4.) as i32);
                    let height = progress_strip(image, x, y - d, c.w as i32, max)?;
                    return Some(d + height - 1);
                }
                return (shade >= 10 && d >= 3).then_some(d - 1);
            }
        }
        None
    };
    let left = rim(x, y, -1, 0)?;
    let right = rim(r - 1, y, 1, 0)?;
    let top = rim(x, y, 0, -1)?;
    let base = rim(x, bottom - 1, 0, 1)?;
    let gap = y as f64 - top as f64 - (b.y + b.h);
    if (left - right).abs() > 1
        || (top - base).abs() > 3
        || ((r + right) as f64 - (b.x + b.w)).abs() > 1.
        || !(2.0..=b.h).contains(&gap)
        || !caption(image, b)
    {
        return None;
    }
    Some(b)
}

/// Two solid runs with a single moving boundary. Check every point on
/// each row so a multicolored edge, transparent gap or extra affordance
/// cannot count as a progress indicator. No pixels here identify a button.
fn progress_strip(image: &Image<'_>, x: i32, y: i32, width: i32, max: i32) -> Option<i32> {
    if !(2..=10).contains(&max) || !(80..=8192).contains(&width) {
        return None;
    }
    let color = |u, v| {
        let (px, py) = image.point(u, v)?;
        let &[r, g, b, a] = image.pixels.get(py * image.width + px)?;
        (a >= 245).then_some([r, g, b])
    };
    let fill = color(x, y)?;
    let track = color(x + width - 1, y)?;
    let [r, g, b] = fill;
    if r.max(g).max(b) < 185
        || r.max(g).max(b) - r.min(g).min(b) < 48
        || image.tone(x + width - 1, y)? < 222
    {
        return None;
    }
    let mut boundary = None;
    for h in 0..=max {
        let v = y - h;
        if h >= 2 && (1..16).all(|i| image.tone(x + width * i / 16, v).is_some_and(|t| t <= 185)) {
            return Some(h);
        }
        let (mut solid, mut blend, mut pale) = (0, 0, 0);
        for i in 0..width {
            let pixel = color(x + i, v)?;
            let same = |other: [u8; 3]| (0..3).all(|j| pixel[j].abs_diff(other[j]) <= 5);
            if same(fill) && blend == 0 && pale == 0 {
                solid += 1;
            } else if same(track) {
                pale += 1;
            } else if pale == 0
                && blend < 2
                && (0..3)
                    .all(|j| (fill[j].min(track[j])..=fill[j].max(track[j])).contains(&pixel[j]))
            {
                // A rounded end can antialias across two logical points.
                blend += 1;
            } else {
                return None;
            }
        }
        if solid < width / 24
            || pale < width / 24
            || (solid - *boundary.get_or_insert(solid)).abs() > 2
        {
            return None;
        }
    }
    None
}

/// Verify small light lettering on a neutral, shaded background. Ignore the
/// words in the pixels: semantics come only from the actual AX button label.
fn caption(image: &Image<'_>, b: Rect) -> bool {
    let (x, y) = (b.x.round() as i32, b.y.round() as i32);
    let (w, h) = (b.w.round() as i32, b.h.round() as i32);
    let (mut left, mut right, mut top, mut bottom) = (w, 0, h, 0);
    let (mut ink, mut detail) = (0, 0);
    for j in -2..h + 2 {
        let mut segments = 0;
        let mut prev = false;
        for i in -2..w + 2 {
            let Some(gray) = image.tone(x + i, y + j) else {
                return false;
            };
            let bright = gray >= 222;
            if i < 0 || i >= w || j < h / 10 || j >= h - h / 10 {
                if gray > 190 {
                    return false;
                }
            } else if bright {
                ink += 1;
                left = left.min(i);
                right = right.max(i);
                top = top.min(j);
                bottom = bottom.max(j);
                segments += i32::from(!prev);
            }
            prev = bright;
        }
        detail += i32::from(segments >= 3);
    }
    detail * 6 >= h
        && ink * 16 > w * h
        && ink * 2 < w * h
        && left * 6 < w
        && (w - right - 1) * 6 < w
        && (bottom - top + 1) * 3 >= h
        && (top + bottom - h).abs() * 4 <= h
}
