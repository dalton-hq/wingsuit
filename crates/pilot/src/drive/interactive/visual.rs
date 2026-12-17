//! A restricted image of the interaction area of a verified public page.
//! The caller owns the lease, URL check and separate permission to share an
//! image. Build a new opaque image. Never pass through the captured PNG.

use crate::vision::{decode_rgba, encode_rgba, png_size};
use wingsuit_proto::screen::{Element, Rect, WindowSnapshot};

fn valid(r: Rect) -> bool {
    [r.x, r.y, r.w, r.h].into_iter().all(f64::is_finite) && r.w > 0. && r.h > 0.
}

fn within(inner: Rect, outer: Rect) -> bool {
    inner.x >= outer.x
        && inner.y >= outer.y
        && inner.x + inner.w <= outer.x + outer.w
        && inner.y + inner.h <= outer.y + outer.h
}

fn clips_page(el: &Element, root: &Element) -> bool {
    el.role == "AXScrollArea"
        && valid(el.frame)
        && root
            .path
            .strip_prefix(&el.path)
            .is_some_and(|p| p.starts_with('/'))
        && el.frame.intersects(&root.frame)
}

/// Bounds and origin only. This does not grant access to a single pixel.
fn bounded(snap: &WindowSnapshot, root: &Element, cell: &Element) -> bool {
    let r = cell.frame;
    (3.0..=120.).contains(&r.w)
        && (6.0..=120.).contains(&r.h)
        && r.w <= 3. * r.h
        && cell.value.as_deref().is_none_or(|v| {
            let v = v.trim();
            v.is_empty() || (v.len() == 1 && v.as_bytes()[0].is_ascii_alphanumeric())
        })
        && inside(snap, root, cell)
}

fn inside(snap: &WindowSnapshot, root: &Element, cell: &Element) -> bool {
    valid(cell.frame)
        && within(cell.frame, root.frame)
        && within(cell.frame, snap.info.frame)
        && ancestor_of(root, cell)
        && !cell.path.split('/').any(|p| {
            matches!(
                p,
                "AXToolbar" | "AXOutline" | "AXLink" | "AXSecureTextField"
            ) || crate::commit::is_text_role(p)
        })
}

/// A positive allow-list for every rectangle, including its entire perimeter.
/// A field, frame, image, side panel or other unknown element that covers
/// even part of a cell disqualifies the whole cell.
pub(super) fn clear(snap: &WindowSnapshot, root: &Element, cell: &Element) -> bool {
    bounded(snap, root, cell) && uncovered(snap, root, cell)
}

/// A labelled action can be wider than a drawable glyph. Visibility alone
/// never grants permission to copy any part of the screen.
pub(super) fn button_visible(snap: &WindowSnapshot, root: &Element, button: &Element) -> bool {
    button.role == "AXButton" && inside(snap, root, button) && uncovered(snap, root, button)
}

fn uncovered(snap: &WindowSnapshot, root: &Element, cell: &Element) -> bool {
    let r = cell.frame;
    !snap.elements.iter().any(|e| {
        // A scrolled document can extend under the tab strip. Its clipping
        // ancestor, when present, is the actual boundary of the visible page.
        if clips_page(e, root) && !within(r, e.frame) {
            return true;
        }
        if std::ptr::eq(e, cell) || std::ptr::eq(e, root) || !r.intersects(&e.frame) {
            return false;
        }
        if e.secure || crate::sources::confidential(&e.label) {
            return true;
        }
        if structural(e) && ancestor_of(e, cell) {
            return false;
        }
        // An accessibility button can expose its own glyph as a child.
        !(cell.role == "AXButton"
            && e.role == "AXStaticText"
            && within(e.frame, r)
            && e.path.strip_prefix(&cell.path) == Some("/AXStaticText")
            && e.label.trim() == cell.label.trim())
    })
}

/// Exactly one connected cluster. Never combine unrelated widgets merely
/// because each contains individual letters or numbers.
pub(super) fn cluster(mut cells: Vec<Rect>, min: usize) -> Option<Vec<Rect>> {
    if cells.len() > 128 {
        return None;
    }
    let mut found = Vec::new();
    while let Some(first) = cells.pop() {
        let mut group = vec![first];
        let mut i = 0;
        while i < group.len() {
            let a = group[i];
            let (x, y) = a.center();
            cells.retain(|b| {
                let (bx, by) = b.center();
                let size = a.w.max(a.h).max(b.w).max(b.h);
                let near = (x - bx).abs() <= 2.5 * size && (y - by).abs() <= 2. * size;
                if near {
                    group.push(*b);
                }
                !near
            });
            i += 1;
        }
        if group.len() >= min {
            if !found.is_empty() {
                return None;
            }
            found = group;
        }
    }
    Some(found)
}

pub(super) fn page_root<'a>(snap: &'a WindowSnapshot, secrets: &[String]) -> Option<&'a Element> {
    checked_root(snap, secrets, false)
}

/// This is only a geometry check for dispatch to named AX buttons. A link
/// fully behind a dock can contain sensitive-sounding words. Its caption
/// may veto all images but cannot occlude the uncovered keys above it.
/// Actual secure inputs anywhere in the visible document always win.
pub(super) fn control_root<'a>(
    snap: &'a WindowSnapshot,
    secrets: &[String],
) -> Option<&'a Element> {
    checked_root(snap, secrets, true)
}

fn checked_root<'a>(
    snap: &'a WindowSnapshot,
    secrets: &[String],
    controls_only: bool,
) -> Option<&'a Element> {
    let win = &snap.info;
    if !win.on_screen
        || !valid(win.frame)
        || win.win.pid <= 0
        || win.win.window_id == 0
        || secrets.iter().any(|s| !s.is_empty())
    {
        return None;
    }
    // A scrolling document's center often lies below the visible window.
    let mut roots = snap
        .elements
        .iter()
        .filter(|el| el.role == "AXWebArea" && super::link::in_document(el));
    let root = roots.next()?;
    if roots.next().is_some()
        || !valid(root.frame)
        || root.secure
        || !root.path.starts_with("AXWindow/")
        || !root.frame.intersects(&win.frame)
        || ((root.frame.y < win.frame.y || root.frame.x < win.frame.x)
            && !snap.elements.iter().any(|e| clips_page(e, root)))
        || snap.elements.iter().any(|el| {
            super::link::in_document(el)
                && el.frame.intersects(&win.frame)
                && (crate::verify::is_secure(el)
                    || (crate::sources::confidential(&el.label)
                        && !(controls_only
                            && matches!(el.role.as_str(), "AXLink" | "AXStaticText")
                            && el.path.split('/').any(|part| part == "AXLink")
                            && !el.focused
                            && valid(el.frame)
                            && super::dismiss::docked(snap, root)
                                .is_some_and(|panel| within(el.frame, panel.frame)))))
        })
    {
        return None;
    }
    Some(root)
}

fn regions(snap: &WindowSnapshot, secrets: &[String]) -> Option<Vec<Rect>> {
    let root = page_root(snap, secrets)?;
    let buttons = super::controls(snap, secrets)
        .into_iter()
        .filter(|e| {
            e.role == "AXButton"
                && e.label.trim().len() == 1
                && e.label.trim().as_bytes()[0].is_ascii_alphanumeric()
                && clear(snap, root, e)
        })
        .map(|e| e.frame)
        .collect();
    let mut keys = cluster(buttons, 3)?;
    if keys.is_empty() {
        return None;
    }
    let left = keys.iter().map(|r| r.x).reduce(f64::min)?;
    let right = keys.iter().map(|r| r.x + r.w).reduce(f64::max)?;
    let output = super::visible(snap)
        .filter(|e| {
            let x = e.frame.center().0;
            x >= left && x <= right && super::glyph(e).is_some() && clear(snap, root, e)
        })
        .map(|e| e.frame)
        .collect();
    keys.extend(cluster(output, 2)?);
    Some(keys)
}

fn ancestor_of(parent: &Element, child: &Element) -> bool {
    child
        .path
        .strip_prefix(&parent.path)
        .is_some_and(|p| p.starts_with('/'))
}

fn structural(e: &Element) -> bool {
    matches!(
        e.role.as_str(),
        "AXApplication" | "AXWindow" | "AXScrollArea" | "AXGroup" | "AXSplitGroup" | "AXLayoutArea"
    )
}

/// Some pressable labels expose only the ink, so the ordinary rectangle
/// cluster can miss every neighbor. Require a single set of regular rows.
/// Font metrics establish adjacency only. Keep the original bounds for
/// the scan and never use this inference for masks or actions.
fn glyph_rows(snap: &WindowSnapshot, root: &Element, keys: &[&Element]) -> Option<f64> {
    let first = keys.first()?;
    let h = first.frame.h;
    if !(6..=128).contains(&keys.len())
        || !(12.0..=30.).contains(&h)
        || !(first.path.ends_with("/AXStaticText") || first.path.ends_with("/AXButton"))
        || keys.iter().any(|key| {
            key.path != first.path
                || (key.frame.h - h).abs() > 2.
                || key.frame.w > key.frame.h
                || key
                    .value
                    .as_deref()
                    .is_some_and(|v| !v.is_empty() && v != key.label)
                || !clear(snap, root, key)
        })
    {
        return None;
    }
    let mut points: Vec<_> = keys.iter().map(|key| key.frame.center()).collect();
    points.sort_unstable_by(|a, b| a.1.total_cmp(&b.1));
    let mut remaining = points.as_mut_slice();
    let mut previous = None::<(f64, f64)>;
    let mut rows = 0;
    while let Some(&(_, y)) = remaining.first() {
        let n = remaining.partition_point(|p| p.1 - y <= 2.);
        if n < 3 {
            return None;
        }
        let (row, rest) = remaining.split_at_mut(n);
        row.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
        let middle = (row[0].0 + row[n - 1].0) / 2.;
        let pitch = (row[n - 1].0 - row[0].0) / (n - 1) as f64;
        if !(h..=(3.75 * h).min(90.)).contains(&pitch)
            || row
                .windows(2)
                .any(|pair| (pair[1].0 - pair[0].0 - pitch).abs() > h / 4.)
            || previous.is_some_and(|(x, last)| {
                (middle - x).abs() > pitch || !(h..=(3. * h).min(72.)).contains(&(y - last))
            })
        {
            return None;
        }
        previous = Some((middle, y));
        remaining = rest;
        rows += 1;
    }
    (rows >= 2).then_some(h)
}

/// Limit local structure detection to the empty space above one verified
/// group of keys. No pixels are returned or added to the image allow-list.
pub(super) fn input_area(snap: &WindowSnapshot, secrets: &[String]) -> Option<Rect> {
    let root = page_root(snap, secrets)?;
    let viewports: Vec<_> = snap
        .elements
        .iter()
        .filter(|e| clips_page(e, root))
        .map(|e| e.frame)
        .collect();
    let in_frame = |e: &Element| {
        !super::link::in_document(e)
            || e.path
                .split('/')
                .any(|part| matches!(part, "AXFrame" | "AXIFrame"))
    };
    let excluded = |e: &Element| {
        e.path.split('/').any(|part| {
            matches!(
                part,
                "AXToolbar"
                    | "AXSheet"
                    | "AXDialog"
                    | "AXPopover"
                    | "AXOutline"
                    | "AXComboBox"
                    | "AXSecureTextField"
            ) || crate::commit::is_text_role(part)
        })
    };
    // Covered buttons are useful only as geometric anchors. They never
    // become click targets or contribute to the mask returned by regions.
    let mut anchors: Vec<_> = super::controls(snap, secrets)
        .into_iter()
        .filter(|e| {
            super::key_button(e)
                && !in_frame(e)
                && !excluded(e)
                && bounded(snap, root, e)
                && viewports.iter().all(|v| within(e.frame, *v))
        })
        .collect();
    let glyph_height = glyph_rows(snap, root, &anchors);
    let frames = anchors.iter().map(|e| e.frame).collect();
    let keys = if glyph_height.is_some() {
        frames
    } else {
        cluster(frames, 3)?
    };
    if keys.len() < 6
        || keys
            .iter()
            .enumerate()
            .any(|(i, r)| keys[..i].iter().any(|s| r.intersects(s)))
    {
        return None;
    }
    anchors.retain(|e| keys.contains(&e.frame));
    let left = keys.iter().map(|r| r.x).reduce(f64::min)?;
    let right = keys.iter().map(|r| r.x + r.w).reduce(f64::max)?;
    let bottom = keys.iter().map(|r| r.y).reduce(f64::min)?;
    let view_top = viewports
        .iter()
        .map(|r| r.y)
        .fold(root.frame.y.max(snap.info.frame.y), f64::max);
    let top = view_top.max(bottom - 720.);
    let mut area = Rect {
        x: left,
        y: top,
        w: right - left,
        h: bottom - top,
    };
    let mut blocked = vec![];
    for el in snap.elements.iter().filter(|el| el.frame.intersects(&area)) {
        if std::ptr::eq(el, root) {
            continue;
        }
        if !valid(el.frame) || el.secure || excluded(el) || crate::commit::is_text_role(&el.role) {
            return None;
        }
        if structural(el)
            && (ancestor_of(el, root) || anchors.iter().any(|key| ancestor_of(el, key)))
        {
            continue;
        }
        if !ancestor_of(root, el) {
            return None;
        }
        if in_frame(el) || super::glyph(el).is_none() {
            blocked.push(el);
        }
    }
    // A compact header can leave small gaps between rows. Only connected
    // outer-page controls near the actual viewport edge can advance this
    // boundary. A frame or overlay cannot extend the header into the page.
    if let Some(h) = glyph_height.filter(|_| top == view_top) {
        let limit = top + (area.h / 4.).min(5. * h);
        blocked.sort_unstable_by(|a, b| a.frame.y.total_cmp(&b.frame.y));
        for el in &blocked {
            let end = el.frame.y + el.frame.h;
            if el.frame.y > area.y + h * 0.75 {
                break;
            }
            if !in_frame(el)
                && matches!(
                    el.role.as_str(),
                    "AXButton" | "AXLink" | "AXStaticText" | "AXImage" | "AXHeading"
                )
                && el.frame.h <= 2. * h
                && end <= limit
            {
                area.y = area.y.max(end);
            }
        }
        blocked.retain(|el| el.frame.y + el.frame.h > area.y);
    }
    // A bottom overlay and its attached handle can extend just above the
    // first row. Trim only a connected edge. An interior layer is ambiguous.
    blocked.sort_unstable_by(|a, b| (b.frame.y + b.frame.h).total_cmp(&(a.frame.y + a.frame.h)));
    let mut edge = bottom;
    for el in blocked {
        let frame = el.frame;
        if frame.y + frame.h < edge {
            return None;
        }
        edge = edge.min(frame.y);
    }
    area.h = edge - area.y;
    valid(area).then_some(area)
}

/// The caller separately checks the page identity, text and known secrets.
/// If a control moved or new content covered a previously approved cell
/// during capture, discard the image even if the text did not change.
pub(super) fn same_mask(before: &WindowSnapshot, after: &WindowSnapshot) -> bool {
    before.info.win == after.info.win
        && before.info.bundle_id == after.info.bundle_id
        && before.info.frame == after.info.frame
        && regions(before, &[]).is_some_and(|mask| regions(after, &[]).as_ref() == Some(&mask))
}

/// Inward rounding and point sampling keep adjacent pixels, including any
/// sensitive pixels in the gaps, out of both the crop and the downscale.
pub(super) fn crop(snap: &WindowSnapshot, png: &[u8], secrets: &[String]) -> Option<Vec<u8>> {
    let cells = regions(snap, secrets)?;
    let win = snap.info.frame;
    let (w, h) = png_size(png)?;
    let (sx, sy) = (f64::from(w) / win.w, f64::from(h) / win.h);
    if !(0.95..=3.).contains(&sx)
        || (sx / sy - 1.).abs() > 0.01
        || u64::from(w) * u64::from(h) > 24_000_000
    {
        return None;
    }
    let pixels: Vec<_> = cells
        .into_iter()
        .map(|r| {
            (
                ((r.x - win.x) * sx).ceil() as usize,
                ((r.y - win.y) * sy).ceil() as usize,
                ((r.x + r.w - win.x) * sx).floor() as usize,
                ((r.y + r.h - win.y) * sy).floor() as usize,
            )
        })
        .collect();
    let left = pixels.iter().map(|r| r.0).min()?;
    let top = pixels.iter().map(|r| r.1).min()?;
    let right = pixels.iter().map(|r| r.2).max()?;
    let bottom = pixels.iter().map(|r| r.3).max()?;
    if right > w as usize || bottom > h as usize || right <= left || bottom <= top {
        return None;
    }
    let step = (right - left).max(bottom - top).div_ceil(1024);
    let width = (right - left).div_ceil(step);
    let height = (bottom - top).div_ceil(step);
    let rgba = decode_rgba(png)?;
    if rgba.len() != 4 * w as usize * h as usize {
        return None;
    }
    let mut out = [32u8, 32, 32, 255].repeat(width * height);
    let mut copied = false;
    for (x0, y0, x1, y1) in pixels {
        for y in (y0 - top).div_ceil(step)..(y1 - top).div_ceil(step) {
            for x in (x0 - left).div_ceil(step)..(x1 - left).div_ceil(step) {
                let src = 4 * ((top + y * step) * w as usize + left + x * step);
                let dst = 4 * (y * width + x);
                let pixel = rgba.get(src..src + 4)?;
                if pixel[3] == 255 {
                    out[dst..dst + 4].copy_from_slice(pixel);
                    copied = true;
                }
            }
        }
    }
    if !copied {
        return None;
    }
    encode_rgba(&out, width as u32, height as u32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vision::{decode_rgba, encode_rgba, png_size};
    use wingsuit_proto::screen::{Element, Rect, WindowInfo, WindowRef};

    const PRIVATE: [u8; 4] = [231, 92, 54, 255];
    const MARK: [u8; 4] = [23, 162, 104, 255];
    const KEY: [u8; 4] = [168, 166, 181, 255];

    fn page(scale: u32) -> (WindowSnapshot, Vec<u8>) {
        let win = Rect {
            x: -1100.,
            y: -180.,
            w: 360.,
            h: 240.,
        };
        let root = Element {
            idx: 0,
            token: String::new(),
            role: "AXWebArea".into(),
            path: "AXWindow/AXScrollArea/AXWebArea".into(),
            frame: Rect {
                x: win.x + 40.,
                y: win.y + 40.,
                w: 320.,
                h: 4600.,
            },
            secure: false,
            enabled: true,
            focused: false,
            label: String::new(),
            value: None,
        };
        let mut snap = WindowSnapshot {
            info: WindowInfo {
                win: WindowRef {
                    pid: 17,
                    window_id: 20,
                },
                app_name: "Browser".into(),
                bundle_id: "browser".into(),
                title: "Tool".into(),
                frame: win,
                on_screen: true,
                focused: false,
            },
            elements: vec![root.clone()],
            t_ns: 0,
        };
        let width = 360 * scale;
        let height = 240 * scale;
        let mut rgba = PRIVATE.repeat((width * height) as usize);
        for (y, names, role, color) in [
            (70, "ABB", "AXStaticText", MARK),
            (168, "1234", "AXButton", KEY),
        ] {
            for (k, c) in names.chars().enumerate() {
                let x = 86 + 40 * k as u32;
                let idx = snap.elements.len() as u32;
                snap.elements.push(Element {
                    role: role.into(),
                    idx,
                    token: format!("el{idx}"),
                    label: c.to_string(),
                    frame: Rect {
                        x: win.x + f64::from(x),
                        y: win.y + f64::from(y),
                        w: 32.,
                        h: 32.,
                    },
                    path: format!("{}/{role}", root.path),
                    ..root.clone()
                });
                for j in y * scale..(y + 32) * scale {
                    for i in x * scale..(x + 32) * scale {
                        let pos = ((j * width + i) * 4) as usize;
                        rgba[pos..pos + 4].copy_from_slice(&color);
                    }
                }
            }
        }
        (snap, encode_rgba(&rgba, width, height).unwrap())
    }

    fn keypad() -> WindowSnapshot {
        let (mut snap, _) = page(1);
        for n in 4..8 {
            let mut key = snap.elements[n].clone();
            key.idx += 4;
            key.token = format!("el{}", key.idx);
            key.label = (n + 1).to_string();
            key.frame.y += 36.;
            snap.elements.push(key);
        }
        snap
    }

    fn layer(snap: &mut WindowSnapshot, role: &str, path: &str, y: f64, h: f64) {
        let mut layer = snap.elements[0].clone();
        layer.role = role.into();
        layer.path = path.into();
        layer.frame.y = snap.info.frame.y + y;
        layer.frame.h = h;
        snap.elements.push(layer);
    }

    fn narrow_labels() -> WindowSnapshot {
        let mut snap = keypad();
        let win = snap.info.frame;
        snap.elements.retain(|e| e.role != "AXStaticText");
        for (i, key) in snap.elements[1..].iter_mut().enumerate() {
            // AXPress turns the role into AXButton but leaves the original
            // path, value and text-sized rectangle in place.
            key.path = "AXWindow/AXScrollArea/AXWebArea/AXStaticText".into();
            key.value = Some(key.label.clone());
            let w = 6. + (i % 4) as f64;
            key.frame = Rect {
                x: win.x + 90. + (i % 4) as f64 * 53. - w / 2.,
                y: win.y + 166. + (i / 4) as f64 * 45.,
                w,
                h: 16.,
            };
        }
        for (role, y, h) in [("AXLink", 43., 11.), ("AXStaticText", 59., 11.)] {
            layer(
                &mut snap,
                role,
                &format!("AXWindow/AXScrollArea/AXWebArea/{role}"),
                y,
                h,
            );
            snap.elements.last_mut().unwrap().label = "Status".into();
        }
        snap
    }

    #[test]
    fn spaced_pressable_labels_bound_a_local_grid_without_growing_the_mask() {
        let mut snap = narrow_labels();
        layer(
            &mut snap,
            "AXWebArea",
            "AXWindow/AXScrollArea/AXWebArea/AXWebArea",
            57.,
            6.,
        );
        let area = input_area(&snap, &[]).unwrap();
        assert_eq!(area.x, snap.elements[1].frame.x);
        assert_eq!(area.y, snap.info.frame.y + 70.);
        assert_eq!(area.y + area.h, snap.elements[1].frame.y);
        assert!(regions(&snap, &[]).is_none());
        for scale in [1usize, 2] {
            let mut pixels = PRIVATE.repeat(360 * 240 * scale * scale);
            for y in 0..2 {
                for x in 0..4 {
                    for j in 0..24 * scale {
                        let left = (107 + x * 32) * scale;
                        let row = (87 + y * 32) * scale + j;
                        let start = 4 * (row * 360 * scale + left);
                        pixels[start..start + 4 * 24 * scale]
                            .copy_from_slice(&MARK.repeat(24 * scale));
                    }
                }
            }
            let png = encode_rgba(&pixels, 360 * scale as u32, 240 * scale as u32).unwrap();
            let image = crate::drive::layout::Image::read(&png, snap.info.frame).unwrap();
            assert_eq!(image.blank_pattern(area), Some((4, 2)));
            assert!(crop(&snap, &png, &[]).is_none());
        }
    }

    #[test]
    fn sparse_labels_must_be_regular_controls_in_one_widget() {
        for case in ["text", "value", "path", "pitch", "height", "gap", "one row"] {
            let mut snap = narrow_labels();
            let keys = &mut snap.elements[1..9];
            match case {
                "text" => keys.iter_mut().for_each(|e| e.role = "AXStaticText".into()),
                "value" => keys[0].value = Some("X".into()),
                "path" => {
                    keys[5].path = "AXWindow/AXScrollArea/AXWebArea/AXGroup/AXStaticText".into()
                }
                "pitch" => keys[1].frame.x += 10.,
                "height" => keys[1].frame.h += 4.,
                "gap" => keys[4..].iter_mut().for_each(|e| e.frame.y += 7.),
                "one row" => {
                    for (i, key) in keys.iter_mut().enumerate() {
                        key.frame.x = snap.info.frame.x + 43. + 43. * i as f64;
                        key.frame.y = snap.info.frame.y + 166.;
                    }
                }
                _ => unreachable!(),
            }
            assert!(input_area(&snap, &[]).is_none(), "{case}");
        }
    }

    #[test]
    fn header_trimming_cannot_cross_a_field_or_skip_an_interior_layer() {
        let pad = narrow_labels();
        assert!(input_area(&pad, &["secret".into()]).is_none());
        for (role, y, h) in [
            ("AXTextField", 41., 10.),
            ("AXTextArea", 60., 8.),
            ("AXSheet", 40., 12.),
            ("AXLink", 94., 13.),
            ("AXImage", 104., 16.),
            ("AXWebArea", 76., 14.),
            ("AXButton", 67., 20.),
        ] {
            let mut snap = pad.clone();
            layer(
                &mut snap,
                role,
                &format!("AXWindow/AXScrollArea/AXWebArea/{role}"),
                y,
                h,
            );
            assert!(input_area(&snap, &[]).is_none(), "{role}");
        }
    }

    #[test]
    fn covered_rows_still_bound_local_geometry_but_never_authorize_pixels() {
        let clean = keypad();
        let area = input_area(&clean, &[]).unwrap();
        assert_eq!(area.y + area.h, clean.elements[4].frame.y);
        let mut snap = clean.clone();
        layer(
            &mut snap,
            "AXImage",
            "AXWindow/AXScrollArea/AXWebArea/AXImage",
            201.,
            39.,
        );
        // Fewer than six keys remain clear. Local geometry still has all eight.
        assert_eq!(input_area(&snap, &[]), Some(area));
        assert!(!same_mask(&clean, &snap));
        let (_, png) = page(1);
        let pixels = decode_rgba(&crop(&snap, &png, &[]).unwrap()).unwrap();
        assert!(!pixels.as_chunks::<4>().0.contains(&PRIVATE));
        layer(
            &mut snap,
            "AXButton",
            "AXWindow/AXScrollArea/AXWebArea/AXButton",
            152.,
            10.,
        );
        layer(
            &mut snap,
            "AXWebArea",
            "AXWindow/AXScrollArea/AXWebArea/AXGroup/AXWebArea",
            160.,
            80.,
        );
        let clipped = input_area(&snap, &[]).unwrap();
        assert_eq!(clipped, Rect { h: 112., ..area });
        assert!(regions(&snap, &[]).is_none());
        // Independently verify the local detector at normal and Retina scale.
        for scale in [1usize, 2] {
            let mut pixels = PRIVATE.repeat(360 * 240 * scale * scale);
            for x in 0..4 {
                for y in 0..3 {
                    for i in 0..(24 * scale) {
                        for j in 0..(24 * scale) {
                            let u = (99 + x * 30) * scale + i;
                            let v = (52 + y * 30) * scale + j;
                            let start = 4 * (v * 360 * scale + u);
                            pixels[start..start + 4].copy_from_slice(&MARK);
                        }
                    }
                }
            }
            let png = encode_rgba(&pixels, 360 * scale as u32, 240 * scale as u32).unwrap();
            let image = crate::drive::layout::Image::read(&png, snap.info.frame).unwrap();
            assert_eq!(image.blank_pattern(clipped), Some((4, 3)));
            assert!(crop(&snap, &png, &[]).is_none());
        }
    }

    #[test]
    fn anchors_in_frames_fields_or_stacked_widgets_are_not_a_keypad() {
        for role in [
            "AXFrame",
            "AXIFrame",
            "AXWebArea",
            "AXToolbar",
            "AXSheet",
            "AXComboBox",
            "AXTextArea",
            "AXLink",
        ] {
            let mut snap = keypad();
            for el in &mut snap.elements[4..] {
                el.path = format!("AXWindow/AXScrollArea/AXWebArea/{role}/AXButton");
            }
            assert!(input_area(&snap, &[]).is_none(), "{role}");
        }
        let mut snap = keypad();
        snap.elements[5].frame = snap.elements[4].frame;
        assert!(input_area(&snap, &[]).is_none());
        let mut snap = keypad();
        let mut duplicate = snap.elements[4..7].to_vec();
        for (i, el) in duplicate.iter_mut().enumerate() {
            el.frame.y -= 120.;
            el.label = char::from(b'a' + i as u8).to_string();
            el.idx += 32;
            el.token = format!("other{}", el.idx);
        }
        snap.elements.extend(duplicate);
        assert!(input_area(&snap, &[]).is_none());
    }

    #[test]
    fn local_geometry_excludes_fields_frames_overlays_and_clipped_chrome() {
        let mut snap = keypad();
        assert!(input_area(&snap, &["private".into()]).is_none());
        for (role, path) in [
            ("AXImage", "AXWindow/AXScrollArea/AXWebArea/AXImage"),
            ("AXLink", "AXWindow/AXScrollArea/AXWebArea/AXLink"),
            ("AXTextArea", "AXWindow/AXScrollArea/AXWebArea/AXTextArea"),
            ("AXWebArea", "AXWindow/AXScrollArea/AXWebArea/AXWebArea"),
            ("AXGroup", "AXWindow/AXGroup"),
            (
                "AXStaticText",
                "AXWindow/AXScrollArea/AXWebArea/AXTextField/AXStaticText",
            ),
            (
                "AXStaticText",
                "AXWindow/AXScrollArea/AXWebArea/AXWebArea/AXStaticText",
            ),
        ] {
            let mut covered = snap.clone();
            layer(&mut covered, role, path, 84., 32.);
            assert!(input_area(&covered, &[]).is_none(), "{path}");
        }
        snap.elements[0].frame.y -= 100.;
        assert!(input_area(&snap, &[]).is_none());
        layer(
            &mut snap,
            "AXScrollArea",
            "AXWindow/AXScrollArea",
            64.,
            176.,
        );
        assert_eq!(input_area(&snap, &[]).unwrap().y, snap.info.frame.y + 64.);
    }

    #[test]
    fn only_approved_cell_pixels_survive_on_a_long_page_at_either_scale() {
        for scale in [1, 2] {
            let (snap, png) = page(scale);
            let image = crop(&snap, &png, &[]).unwrap();
            let (w, h) = png_size(&image).unwrap();
            assert!(w <= 152 * scale && h <= 130 * scale);
            let rgba = decode_rgba(&image).unwrap();
            let pixels = rgba.as_chunks::<4>().0;
            assert!(pixels.contains(&MARK) && pixels.contains(&KEY));
            assert!(!pixels.contains(&PRIVATE));
            assert!(pixels.iter().all(|p| p[3] == 255));
        }
    }

    #[test]
    fn browser_ui_frames_links_and_editable_content_are_never_copied() {
        let (snap, png) = page(1);
        for (role, path) in [
            ("AXToolbar", "AXWindow/AXToolbar"),
            ("AXOutline", "AXWindow/AXGroup/AXOutline"),
            ("AXWebArea", "AXWindow/AXScrollArea/AXWebArea/AXWebArea"),
            ("AXTextField", "AXWindow/AXScrollArea/AXWebArea/AXTextField"),
            ("AXLink", "AXWindow/AXScrollArea/AXWebArea/AXLink"),
            ("AXImage", "AXWindow/AXScrollArea/AXWebArea/AXImage"),
        ] {
            let mut obstructed = snap.clone();
            let mut layer = snap.elements[1].clone();
            layer.role = role.into();
            layer.path = path.into();
            layer.frame.w = 118.;
            layer.label.clear();
            obstructed.elements.push(layer);
            if let Some(redacted) = crop(&obstructed, &png, &[]) {
                assert!(
                    !decode_rgba(&redacted)
                        .unwrap()
                        .as_chunks::<4>()
                        .0
                        .contains(&MARK),
                    "{role}"
                );
            }
        }
    }

    #[test]
    fn refuse_unbounded_and_ambiguous_captures_or_a_split_known_secret() {
        let (mut snap, png) = page(1);
        assert!(crop(&snap, b"bad", &[]).is_none());
        assert!(crop(&snap, &png, &["ABB".into()]).is_none());
        snap.info.on_screen = false;
        assert!(crop(&snap, &png, &[]).is_none());
        snap.info.on_screen = true;
        snap.info.frame.h = 400.;
        assert!(crop(&snap, &png, &[]).is_none());
        snap.info.frame.h = 240.;
        snap.elements.push(snap.elements[0].clone());
        assert!(crop(&snap, &png, &[]).is_none());
        snap.elements.truncate(4);
        assert!(crop(&snap, &png, &[]).is_none());
    }

    #[test]
    fn scrolled_off_page_content_must_not_capture_the_chrome_in_front_of_it() {
        let (mut snap, png) = page(1);
        let mut viewport = snap.elements[0].clone();
        viewport.role = "AXScrollArea".into();
        viewport.path = "AXWindow/AXScrollArea".into();
        viewport.frame.y = snap.info.frame.y + 116.;
        viewport.frame.h = 124.;
        snap.elements[0].frame.y -= 300.;
        snap.elements.push(viewport);
        let image = crop(&snap, &png, &[]).unwrap();
        let rgba = decode_rgba(&image).unwrap();
        let pixels = rgba.as_chunks::<4>().0;
        assert!(!pixels.contains(&MARK));
        assert!(pixels.contains(&KEY));
    }

    #[test]
    fn never_share_screen_cells_on_a_page_with_an_active_secure_input() {
        let (mut snap, png) = page(1);
        let mut password = snap.elements[1].clone();
        password.role = "AXSecureTextField".into();
        password.path = "AXWindow/AXScrollArea/AXWebArea/AXSecureTextField".into();
        password.secure = true;
        password.frame.y += 50.;
        snap.elements.push(password);
        assert!(crop(&snap, &png, &[]).is_none());
    }

    #[test]
    fn a_scrolled_page_without_viewport_boundaries_and_a_transparent_capture_are_unsafe() {
        let (mut snap, png) = page(1);
        let hidden = encode_rgba(&[231, 92, 54, 0].repeat(360 * 240), 360, 240).unwrap();
        assert!(crop(&snap, &hidden, &[]).is_none());
        snap.elements[0].frame.y -= 200.;
        assert!(crop(&snap, &png, &[]).is_none());
    }

    #[test]
    fn two_independent_key_clusters_are_ambiguous() {
        let (mut snap, png) = page(1);
        for i in 4..=6 {
            let mut cell = snap.elements[i].clone();
            cell.frame.y -= 125.;
            cell.frame.x += 10.;
            cell.frame.h = 18.;
            cell.label = format!("{}", char::from(b'A' + i as u8));
            cell.idx += 20;
            snap.elements.push(cell);
        }
        assert!(crop(&snap, &png, &[]).is_none());
    }

    #[test]
    fn recheck_allows_fresh_tokens_but_rejects_movement_and_new_overlays() {
        let (before, _) = page(1);
        let mut after = before.clone();
        after.elements[1].token = "different".to_string();
        assert!(same_mask(&before, &after));
        after.elements[1].frame.x += 1.;
        assert_eq!(super::super::state(&before), super::super::state(&after));
        assert!(!same_mask(&before, &after));
        let mut after = before.clone();
        let mut cover = before.elements[1].clone();
        cover.role = "AXImage".into();
        cover.path = "AXWindow/AXScrollArea/AXWebArea/AXImage".into();
        after.elements.push(cover);
        assert_eq!(super::super::state(&before), super::super::state(&after));
        assert!(!same_mask(&before, &after));
        let image = after.elements.last_mut().unwrap();
        image.frame.x += 200.;
        assert!(same_mask(&before, &after));
        after.elements.last_mut().unwrap().secure = true;
        assert!(!same_mask(&before, &after));
        assert!(!same_mask(&after, &after));
    }

    #[test]
    fn the_same_shape_in_another_window_or_a_resized_capture_must_not_match() {
        let (before, _) = page(1);
        let mut other = before.clone();
        other.info.win.window_id += 1;
        assert!(!same_mask(&before, &other));
        other = before.clone();
        other.info.frame.w += 1.;
        assert!(!same_mask(&before, &other));
    }
}
