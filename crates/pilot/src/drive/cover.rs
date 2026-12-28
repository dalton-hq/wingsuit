//! Covers the password fields in a window's pixels before a model gets them, or words read from them.
//! When it can't tell where such a field is, there is no picture.
use super::{AgentCtx, WindowInfo, WindowSnapshot, verify};
use wingsuit_proto::screen::{Element, Rect};

/// A plain grey, like a field that is off.
const COVER: [u8; 4] = [96, 96, 96, 255];
/// How far the cover goes past the field, in points: a field found again is within two of its old place.
const MARGIN: f64 = 3.0;

/// `png`, a capture of `area` of `win`, with every password field that `snap` tells of covered.
/// `None` when one may show and its place is not certain.
pub(super) async fn covered(
    ctx: &AgentCtx,
    win: &WindowInfo,
    snap: &WindowSnapshot, // the read the picture belongs to
    png: Vec<u8>,
    area: Rect, // the part of the screen the capture shows
) -> Option<Vec<u8>> {
    let fields: Vec<&Element> = snap
        .elements
        .iter()
        .filter(|e| verify::is_secure(e))
        .collect();
    if fields.is_empty() {
        // The keyboard is in a password field that the read missed.
        return (ctx.driver.secure_focus(win.win).await != Some(true)).then_some(png);
    }
    // The whole window was captured, but the fields were read when it stood elsewhere.
    if area == win.frame && !near(win.frame, snap.info.frame) {
        return None;
    }
    let mut hide = Vec::new();
    for el in fields {
        if el.frame.w <= 0.0 || el.frame.h <= 0.0 {
            // A field without a size shows nothing, unless the person types in it.
            if el.focused {
                return None;
            }
            continue;
        }
        // The page or window may have moved since the read.
        if !ctx.driver.field_stands(win, el).await {
            return None;
        }
        hide.push(el.frame);
    }
    cover(png, area, &hide)
}

fn near(a: Rect, b: Rect) -> bool {
    [a.x - b.x, a.y - b.y, a.w - b.w, a.h - b.h]
        .iter()
        .all(|d| d.abs() < MARGIN)
}

/// `png`, an image of `area`, with the parts at `fields` painted over. All in screen points.
fn cover(png: Vec<u8>, area: Rect, fields: &[Rect]) -> Option<Vec<u8>> {
    let (w, h) = crate::vision::png_size(&png)?;
    // The pixels from one screen point to another along a side, cut to the image.
    let span = |from: f64, to: f64, side: f64, room: u32| {
        let scale = f64::from(room) / side;
        let pixel = |point: f64| (point * scale).clamp(0.0, f64::from(room));
        let first = pixel(from - MARGIN).floor() as usize;
        let last = pixel(to + MARGIN).ceil() as usize;
        (first < last).then_some(first..last)
    };
    let boxes: Vec<_> = fields
        .iter()
        .filter_map(|f| {
            let (x, y) = (f.x - area.x, f.y - area.y);
            Some((span(x, x + f.w, area.w, w)?, span(y, y + f.h, area.h, h)?))
        })
        .collect();
    // No field shows in this part.
    if boxes.is_empty() {
        return Some(png);
    }
    let mut rgba = crate::vision::decode_rgba(&png)?;
    for (across, down) in boxes {
        for y in down {
            for x in across.clone() {
                let at = (y * w as usize + x) * 4;
                rgba[at..at + 4].copy_from_slice(&COVER);
            }
        }
    }
    crate::vision::encode_rgba(&rgba, w, h)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f64, y: f64, w: f64, h: f64) -> Rect {
        Rect { x, y, w, h }
    }

    #[test]
    fn only_the_field_is_painted_over() {
        // A white window at (100, 50) of 200 × 100 points, captured at two pixels a point.
        let area = rect(100.0, 50.0, 200.0, 100.0);
        let white = crate::vision::encode_rgba(&vec![255; 400 * 200 * 4], 400, 200).unwrap();
        let field = rect(150.0, 80.0, 60.0, 20.0);
        let rgba = crate::vision::decode_rgba(&cover(white.clone(), area, &[field]).unwrap());
        let rgba = rgba.unwrap();
        let at = |x: usize, y: usize| rgba[(y * 400 + x) * 4];
        // The field's corners, (100, 60) and (220, 100) in pixels, then what is around it.
        assert_eq!([at(100, 60), at(219, 99)], [COVER[0]; 2]);
        assert_eq!([at(90, 60), at(230, 99), at(150, 50)], [255; 3]);
        // A field scrolled out of the picture, and one half in it.
        let above = rect(150.0, 0.0, 60.0, 20.0);
        assert_eq!(cover(white.clone(), area, &[above]), Some(white.clone()));
        let edge = rect(80.0, 40.0, 60.0, 20.0);
        assert_ne!(cover(white.clone(), area, &[edge]), Some(white));
        assert_eq!(cover(b"not a picture".to_vec(), area, &[field]), None);
    }
}
