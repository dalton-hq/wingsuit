//! Seeing a window the accessibility tree does not describe: its text read by [`Ocr`], and
//! pictures of it sized and cut for a model.
//!
//! The pixels are taken only when they may be (`verify::may_capture`: never an app on the
//! blackout list, and with `capture_only_leased` only a window this agent leases).
//!
//! Every Claude call is a single turn: one user message, never a replayed history.

use std::io::Cursor;
use std::sync::Mutex;

use async_trait::async_trait;
use wingsuit_llm::{LlmMessage, Part, Role};
use wingsuit_proto::messages::TextBox;
use wingsuit_proto::screen::Rect;

/// Claude's high-resolution tier: at most this many pixels on the long edge…
pub const CLAUDE_MAX_EDGE: u32 = 2576;
/// …and at most this many visual tokens, one per 28 × 28 px tile.
const CLAUDE_MAX_TOKENS: u64 = 4784;
const CLAUDE_TILE: u64 = 28;

/// Reads the text in a window's pixels. `origin` is the window's frame in global screen
/// points; the boxes come back in global screen points too.
#[async_trait]
pub trait Ocr: Send + Sync {
    async fn recognize(&self, png: &[u8], origin: Rect) -> Result<Vec<TextBox>, String>;
}

/// Scripted OCR for tests: always the same boxes, and a count of the calls.
#[derive(Default)]
pub struct FakeOcr {
    boxes: Vec<TextBox>,
    calls: Mutex<usize>,
}

impl FakeOcr {
    pub fn new(boxes: Vec<TextBox>) -> Self {
        Self {
            boxes,
            calls: Mutex::new(0),
        }
    }

    /// How many times `recognize` ran.
    pub fn calls(&self) -> usize {
        *self.calls.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[async_trait]
impl Ocr for FakeOcr {
    async fn recognize(&self, _png: &[u8], _origin: Rect) -> Result<Vec<TextBox>, String> {
        *self.calls.lock().unwrap_or_else(|e| e.into_inner()) += 1;
        Ok(self.boxes.clone())
    }
}

// ---------------------------------------------------------------- images

/// Width and height from a PNG's header.
pub fn png_size(png: &[u8]) -> Option<(u32, u32)> {
    let reader = png::Decoder::new(Cursor::new(png)).read_info().ok()?;
    let info = reader.info();
    Some((info.width, info.height))
}

/// Visual tokens Claude spends on a `w` × `h` image.
fn claude_tokens(w: u32, h: u32) -> u64 {
    u64::from(w).div_ceil(CLAUDE_TILE) * u64::from(h).div_ceil(CLAUDE_TILE)
}

/// The size Claude takes an image at without downscaling it: ≤ 2576 px on the long edge and
/// ≤ 4784 visual tokens, keeping the aspect ratio.
pub fn claude_size(w: u32, h: u32) -> (u32, u32) {
    let long = w.max(h).max(1);
    let mut scale = (f64::from(CLAUDE_MAX_EDGE) / f64::from(long)).min(1.0);
    loop {
        let tw = ((f64::from(w) * scale).floor() as u32).max(1);
        let th = ((f64::from(h) * scale).floor() as u32).max(1);
        if claude_tokens(tw, th) <= CLAUDE_MAX_TOKENS || (tw == 1 && th == 1) {
            return (tw, th);
        }
        scale *= 0.99;
    }
}

/// The screenshot as Claude should get it (sized by [`claude_size`], so the API never
/// rescales it and its coordinates stay ours), with its size. `None` for an unreadable PNG.
pub fn fit_for_claude(png: &[u8]) -> Option<(Vec<u8>, (u32, u32))> {
    let (w, h) = png_size(png)?;
    let (tw, th) = claude_size(w, h);
    if (tw, th) == (w, h) {
        return Some((png.to_vec(), (w, h)));
    }
    let rgba = decode_rgba(png)?;
    let small = box_downscale(&rgba, w, h, tw, th);
    Some((encode_rgba(&small, tw, th)?, (tw, th)))
}

/// The long edge of a turn's picture, in pixels.
/// Models aimed at a full-screen window's rows and buttons as well at this size as at twice the pixels, and answered sooner.
const TURN_EDGE: u32 = 1600;

/// The picture of `area` a planner's turn or an audit gets, with its size: about a pixel per screen point, never more than [`claude_size`] and never blown up.
/// `None` for an unreadable PNG.
pub fn fit_for_turn(png: &[u8], area: Rect) -> Option<(Vec<u8>, (u32, u32))> {
    let (w, h) = png_size(png)?;
    // The window's longer side in screen points.
    let points = area.w.max(area.h).ceil() as u32;
    let edge = f64::from(points.max(TURN_EDGE));
    // Never above 1, so a small picture is not blown up.
    let scale = (edge / f64::from(w.max(h).max(1))).min(1.0);
    let small = |side: u32| ((f64::from(side) * scale).round() as u32).max(1);
    let size = claude_size(small(w), small(h));
    // It already has the right size.
    if size == (w, h) {
        return Some((png.to_vec(), size));
    }
    let rgba = box_downscale(&decode_rgba(png)?, w, h, size.0, size.1);
    Some((encode_rgba(&rgba, size.0, size.1)?, size))
}

pub(crate) fn decode_rgba(png: &[u8]) -> Option<Vec<u8>> {
    let mut dec = png::Decoder::new(Cursor::new(png));
    dec.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = dec.read_info().ok()?;
    let mut buf = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    buf.truncate(info.buffer_size());
    let data = &buf[..];
    let rgba = match info.color_type {
        png::ColorType::Rgba => return Some(buf),
        png::ColorType::Rgb => data
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|[r, g, b]| [*r, *g, *b, 255])
            .collect(),
        png::ColorType::Grayscale => data.iter().flat_map(|g| [*g, *g, *g, 255]).collect(),
        png::ColorType::GrayscaleAlpha => data
            .as_chunks::<2>()
            .0
            .iter()
            .flat_map(|[g, a]| [*g, *g, *g, *a])
            .collect(),
        png::ColorType::Indexed => return None,
    };
    Some(rgba)
}

/// Averages each target pixel's block of source pixels: text stays legible when shrunk.
fn box_downscale(src: &[u8], w: u32, h: u32, tw: u32, th: u32) -> Vec<u8> {
    let (w, h, tw, th) = (w as usize, h as usize, tw as usize, th as usize);
    let mut out = Vec::with_capacity(tw * th * 4);
    for ty in 0..th {
        let (y0, y1) = (ty * h / th, ((ty + 1) * h / th).max(ty * h / th + 1));
        for tx in 0..tw {
            let (x0, x1) = (tx * w / tw, ((tx + 1) * w / tw).max(tx * w / tw + 1));
            let mut sum = [0u64; 4];
            for y in y0..y1.min(h) {
                for x in x0..x1.min(w) {
                    let i = (y * w + x) * 4;
                    for (c, s) in sum.iter_mut().enumerate() {
                        *s += u64::from(src[i + c]);
                    }
                }
            }
            let n = ((y1.min(h) - y0) * (x1.min(w) - x0)).max(1) as u64;
            out.extend(sum.iter().map(|s| (s / n) as u8));
        }
    }
    out
}

pub(crate) fn encode_rgba(rgba: &[u8], w: u32, h: u32) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, w, h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        // On pictures of windows this takes under a quarter of the default's time for a file within a
        // few percent of its size (32 of them: 0.97 to 1.08 times).
        enc.set_deflate_compression(png::DeflateCompression::Level(3));
        enc.set_filter(png::Filter::Sub);
        let mut writer = enc.write_header().ok()?;
        writer.write_image_data(rgba).ok()?;
        writer.finish().ok()?;
    }
    Some(out)
}

/// The ring's inner and outer radius in pixels: wide enough to leave a small control inside it in view.
const RING: (f64, f64) = (16.0, 20.0);
/// A pink that few windows use.
const RING_COLOR: [u8; 4] = [255, 0, 170, 255];

/// `png` with a ring around the pixel `at`, cut at the picture's edges.
/// `None` for an unreadable PNG.
pub(crate) fn ring(png: &[u8], at: [u32; 2]) -> Option<Vec<u8>> {
    let (w, h) = png_size(png)?;
    let mut rgba = decode_rgba(png)?;
    let reach = RING.1 as u32;
    for y in at[1].saturating_sub(reach)..(at[1] + reach + 1).min(h) {
        for x in at[0].saturating_sub(reach)..(at[0] + reach + 1).min(w) {
            let from = f64::from(x.abs_diff(at[0])).hypot(f64::from(y.abs_diff(at[1])));
            if (RING.0..=RING.1).contains(&from) {
                let i = (y as usize * w as usize + x as usize) * 4;
                rgba[i..i + 4].copy_from_slice(&RING_COLOR);
            }
        }
    }
    encode_rgba(&rgba, w, h)
}

/// How far from a click its result most often shows, in points.
const NEAR: f64 = 24.0;

/// Whether a click at `(x, y)` (screen points) shows in two captures of `window`, taken before
/// and after it: something near the point changed, or much of the window did (the click opened
/// something elsewhere). A clock or a caret far from it is too little to count. `None` when the
/// two can't be compared.
pub(crate) fn click_shows(
    before: &[u8],
    after: &[u8],
    window: Rect,
    (x, y): (f64, f64),
) -> Option<bool> {
    let size = png_size(before)?;
    if png_size(after)? != size || window.w <= 0.0 || window.h <= 0.0 {
        return None;
    }
    if before == after {
        return Some(false);
    }
    let (a, b) = (decode_rgba(before)?, decode_rgba(after)?);
    let (w, h) = (size.0 as usize, size.1 as usize);
    let (sx, sy) = (w as f64 / window.w, h as f64 / window.h);
    let (cx, cy) = ((x - window.x) * sx, (y - window.y) * sy);
    let (rx, ry) = (NEAR * sx, NEAR * sy);
    let (mut near, mut near_all, mut far) = (0usize, 0usize, 0usize);
    for (i, (p, q)) in a
        .as_chunks::<4>()
        .0
        .iter()
        .zip(b.as_chunks::<4>().0)
        .enumerate()
    {
        let differs = differs(p, q);
        let (px, py) = ((i % w) as f64, (i / w) as f64);
        if (px - cx).abs() <= rx && (py - cy).abs() <= ry {
            near_all += 1;
            near += usize::from(differs);
        }
        far += usize::from(differs);
    }
    // A thin ring or a tick is about a hundredth of what is near.
    Some(near * 200 > near_all || far * 50 > w * h)
}

/// Whether `area` looks different in two captures of `window`, all in screen points: other text or another background, not a pixel of smoothing.
/// `None` when the two can't be compared.
pub(crate) fn redrawn(before: &[u8], after: &[u8], window: Rect, area: Rect) -> Option<bool> {
    // A resized window can't be compared pixel by pixel.
    if png_size(before)? != png_size(after)? {
        return None;
    }
    let (a, b) = (
        decode_rgba(&crop(before, window, area)?)?,
        decode_rgba(&crop(after, window, area)?)?,
    );
    let pixels = a.as_chunks::<4>().0.iter().zip(b.as_chunks::<4>().0);
    let changed = pixels.filter(|(p, q)| differs(p, q)).count();
    // One pixel in fifty is more than smoothing.
    Some(changed * 50 > a.len() / 4)
}

/// Whether two captures of a window look the same but for a caret, a clock or a progress bar.
/// False when they can't be compared.
pub(crate) fn looks_same(before: &[u8], after: &[u8]) -> bool {
    // The same bytes need no decoding.
    if before == after {
        return true;
    }
    // A resized window looks different.
    if png_size(before) != png_size(after) {
        return false;
    }
    decode_rgba(before)
        .zip(decode_rgba(after))
        .is_some_and(|(a, b)| {
            // One pixel in five hundred is still a caret or a clock.
            let pixels = a.as_chunks::<4>().0.iter().zip(b.as_chunks::<4>().0);
            pixels.filter(|(p, q)| differs(p, q)).count() * 500 <= a.len() / 4
        })
}

/// What a press on a control left in the window's pixels, for a press its text says nothing of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PressMark {
    Nothing,
    /// Something next to the control changed, or much of the window did: a ring around it (which
    /// keyboard focus alone draws too), a tick, a panel.
    Around,
    /// The control itself looks different: a new fill, a new picture.
    Inside,
}

impl PressMark {
    /// What the trace calls it.
    pub(crate) fn name(self) -> &'static str {
        match self {
            PressMark::Nothing => "nothing",
            PressMark::Around => "around",
            PressMark::Inside => "inside",
        }
    }
}

/// How far in from its edges a control's own look starts, in points: past a focus ring.
const EDGE: f64 = 4.0;

/// What a press on the control at `control` left in two captures of `window`, taken before and
/// after it. `None` when the two can't be compared.
pub(crate) fn press_mark(
    before: &[u8],
    after: &[u8],
    window: Rect,
    control: Rect,
) -> Option<PressMark> {
    let near = click_shows(before, after, window, control.center())?;
    let edge = |side: f64| EDGE.min(side / 4.0);
    let own = Rect {
        x: control.x + edge(control.w),
        y: control.y + edge(control.h),
        w: control.w - 2.0 * edge(control.w),
        h: control.h - 2.0 * edge(control.h),
    };
    let inside = crop(before, window, own)
        .zip(crop(after, window, own))
        .and_then(|(a, b)| Some((decode_rgba(&a)?, decode_rgba(&b)?)))
        .is_some_and(|(a, b)| {
            let pairs = a.as_chunks::<4>().0.iter().zip(b.as_chunks::<4>().0);
            let moved = pairs.filter(|(p, q)| differs(p, q)).count();
            moved * 10 > a.len() / 4
        });
    Some(if inside {
        PressMark::Inside
    } else if near {
        PressMark::Around
    } else {
        PressMark::Nothing
    })
}

/// How one control looks in a capture of its window, to find the others that look the same.
pub(crate) struct Look {
    rgba: Vec<u8>,
    w: usize,
    h: usize,
}

impl Look {
    /// The look of `area` in `png`, a capture of `window` (both in screen points).
    pub(crate) fn of(png: &[u8], window: Rect, area: Rect) -> Option<Self> {
        let cut = crop(png, window, area)?;
        let (w, h) = png_size(&cut)?;
        Some(Self {
            rgba: decode_rgba(&cut)?,
            w: w as usize,
            h: h as usize,
        })
    }

    /// Which of `areas` show the same in `png`. `None` when the capture can't be read.
    pub(crate) fn among(&self, png: &[u8], window: Rect, areas: &[Rect]) -> Option<Vec<bool>> {
        let (w, h) = png_size(png)?;
        let rgba = decode_rgba(png)?;
        let (sx, sy) = (f64::from(w) / window.w, f64::from(h) / window.h);
        let (w, h) = (w as usize, h as usize);
        if rgba.len() != w * h * 4 || !(sx.is_finite() && sy.is_finite()) {
            return None;
        }
        // The same control drawn at another place can start a pixel off.
        const OFF: [i64; 3] = [0, -1, 1];
        let shows = |area: &Rect| {
            let x = ((area.x - window.x) * sx).floor() as i64;
            let y = ((area.y - window.y) * sy).floor() as i64;
            OFF.iter().any(|dy| {
                OFF.iter()
                    .any(|dx| self.is_at(&rgba, (w, h), (x + dx, y + dy)))
            })
        };
        Some(areas.iter().map(shows).collect())
    }

    /// Whether the picture `rgba` shows it with its top left corner at `x`, `y`.
    fn is_at(&self, rgba: &[u8], (w, h): (usize, usize), (x, y): (i64, i64)) -> bool {
        let (Ok(x), Ok(y)) = (usize::try_from(x), usize::try_from(y)) else {
            return false;
        };
        if x + self.w > w || y + self.h > h {
            return false;
        }
        let changed: usize = (0..self.h)
            .map(|row| {
                let own = &self.rgba[row * self.w * 4..][..self.w * 4];
                let there = &rgba[((y + row) * w + x) * 4..][..self.w * 4];
                let pixels = own.as_chunks::<4>().0.iter().zip(there.as_chunks::<4>().0);
                pixels.filter(|(p, q)| differs(p, q)).count()
            })
            .sum();
        // A thin tick in a control with a label is about one pixel in seventy.
        changed * 100 <= self.w * self.h
    }
}

/// Whether two pixels look different, past what compression and blending do.
fn differs(p: &[u8; 4], q: &[u8; 4]) -> bool {
    p[..3].iter().zip(&q[..3]).any(|(p, q)| p.abs_diff(*q) > 16)
}

/// The part of a screenshot of `window` that shows `area` (both in screen points), cut to the
/// window. `None` when the area is not inside the window, when the image's shape no longer
/// matches the window's (it moved or resized between the read and the shot, so no pixel can be
/// placed exactly), or when the bytes are not a PNG.
pub fn crop(png: &[u8], window: Rect, area: Rect) -> Option<Vec<u8>> {
    let finite = |r: Rect| [r.x, r.y, r.w, r.h].into_iter().all(f64::is_finite);
    if !finite(window) || !finite(area) || window.w <= 0.0 || window.h <= 0.0 {
        return None;
    }
    let (w, h) = png_size(png)?;
    let (sx, sy) = (f64::from(w) / window.w, f64::from(h) / window.h);
    if (sx - sy).abs() > 0.02 * sx.max(sy) {
        return None;
    }
    let x0 = ((area.x - window.x) * sx).floor().max(0.0);
    let y0 = ((area.y - window.y) * sy).floor().max(0.0);
    let x1 = ((area.x + area.w - window.x) * sx).ceil().min(f64::from(w));
    let y1 = ((area.y + area.h - window.y) * sy).ceil().min(f64::from(h));
    if x1 - x0 < 1.0 || y1 - y0 < 1.0 {
        return None;
    }
    let (x0, y0, x1, y1) = (x0 as usize, y0 as usize, x1 as usize, y1 as usize);
    let rgba = decode_rgba(png)?;
    let stride = w as usize * 4;
    if rgba.len() != stride * h as usize {
        return None;
    }
    let mut out = Vec::with_capacity((x1 - x0) * (y1 - y0) * 4);
    for row in rgba.chunks_exact(stride).take(y1).skip(y0) {
        out.extend_from_slice(&row[x0 * 4..x1 * 4]);
    }
    encode_rgba(&out, (x1 - x0) as u32, (y1 - y0) as u32)
}

// ---------------------------------------------------------------- the Deep role

/// One user message: the single turn every Claude call is.
pub(crate) fn user(parts: Vec<Part>) -> Vec<LlmMessage> {
    vec![LlmMessage {
        role: Role::User,
        parts,
    }]
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: usize = 400;
    const H: usize = 300;
    /// A window at (100, 50) of 200 × 150 points, captured at two pixels a point.
    const WINDOW: Rect = Rect {
        x: 100.0,
        y: 50.0,
        w: 200.0,
        h: 150.0,
    };

    fn shot(dark: &[(usize, usize, usize, usize)]) -> Vec<u8> {
        let mut rgba = vec![240u8; W * H * 4];
        for &(x0, y0, w, h) in dark {
            for y in y0..y0 + h {
                for x in x0..x0 + w {
                    rgba[(y * W + x) * 4..][..3].fill(10);
                }
            }
        }
        encode_rgba(&rgba, W as u32, H as u32).unwrap()
    }

    /// The encoder is set for speed. That must not change a pixel, or make every upload bigger.
    #[test]
    fn a_picture_for_claude_keeps_its_pixels_and_stays_small() {
        let shot = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../docs/media/settings-voice-light.png"
        );
        let shot = std::fs::read(shot).unwrap();
        let ((w, h), rgba) = (png_size(&shot).unwrap(), decode_rgba(&shot).unwrap());
        let ours = encode_rgba(&rgba, w, h).unwrap();
        assert_eq!(decode_rgba(&ours).unwrap(), rgba);

        let mut usual = Vec::new();
        let mut enc = png::Encoder::new(&mut usual, w, h);
        enc.set_color(png::ColorType::Rgba);
        let mut writer = enc.write_header().unwrap();
        writer.write_image_data(&rgba).unwrap();
        writer.finish().unwrap();
        assert!(
            ours.len() <= usual.len() * 11 / 10,
            "{} bytes, against {} at the default",
            ours.len(),
            usual.len()
        );
    }

    #[test]
    fn a_click_shows_when_something_near_it_or_much_of_the_window_changed() {
        let plain = shot(&[]);
        // (150, 100) on screen is (100, 100) in the window's pixels.
        let at = (150.0, 100.0);
        let shows = |after: &[u8]| click_shows(&plain, after, WINDOW, at);
        assert_eq!(shows(&plain), Some(false), "the same picture");
        assert_eq!(shows(&shot(&[(95, 95, 10, 10)])), Some(true), "a dot there");
        assert_eq!(shows(&shot(&[(350, 10, 20, 12)])), Some(false), "a clock");
        assert_eq!(shows(&shot(&[(250, 150, 120, 120)])), Some(true), "a panel");
        let other = encode_rgba(&[0; 4 * 4 * 4], 4, 4).unwrap();
        assert_eq!(shows(&other), None, "another size can't be compared");
        assert_eq!(shows(b"not a picture"), None);
    }

    #[test]
    fn a_ring_leaves_what_was_clicked_in_view_and_stops_at_the_edge() {
        let plain = shot(&[]);
        let pixel = |png: &[u8], x: usize, y: usize| {
            let rgba = decode_rgba(png).unwrap();
            <[u8; 4]>::try_from(&rgba[(y * W + x) * 4..][..4]).unwrap()
        };
        let ringed = ring(&plain, [100, 80]).unwrap();
        assert_eq!(pixel(&ringed, 118, 80), RING_COLOR);
        assert_eq!(pixel(&ringed, 100, 98), RING_COLOR);
        for (x, y) in [(100, 80), (110, 80), (125, 80)] {
            assert_eq!(pixel(&ringed, x, y), pixel(&plain, x, y));
        }
        let corner = ring(&plain, [W as u32 - 1, 0]).unwrap();
        assert_eq!(png_size(&corner), Some((W as u32, H as u32)));
        assert_eq!(pixel(&corner, W - 19, 0), RING_COLOR);
        assert!(ring(b"not a picture", [1, 1]).is_none());
    }

    #[test]
    fn a_turns_picture_keeps_about_a_pixel_per_point_and_is_never_blown_up() {
        let area = |w: f64, h: f64| Rect {
            x: 0.0,
            y: 0.0,
            w,
            h,
        };
        let size = |w: u32, h: u32, area| {
            let png = encode_rgba(&vec![9; (w * h * 4) as usize], w, h).unwrap();
            let (out, size) = fit_for_turn(&png, area).unwrap();
            assert_eq!(png_size(&out), Some(size));
            size
        };
        assert_eq!(size(2400, 1500, area(1200.0, 750.0)), (1600, 1000));
        assert_eq!(size(800, 600, area(400.0, 300.0)), (800, 600));
        assert!(size(3600, 2000, area(1800.0, 1000.0)).0 <= 1800);
        assert!(fit_for_turn(b"not a picture", area(10.0, 10.0)).is_none());
    }

    #[test]
    fn an_item_that_came_up_is_redrawn_and_one_that_was_there_is_not() {
        let (plain, menu) = (shot(&[]), shot(&[(80, 90, 80, 40)]));
        let item = Rect {
            x: 140.0,
            y: 95.0,
            w: 40.0,
            h: 20.0,
        };
        let redrawn = |after: &[u8]| redrawn(&plain, after, WINDOW, item);
        assert_eq!(redrawn(&menu), Some(true));
        assert_eq!(redrawn(&plain), Some(false));
        assert_eq!(redrawn(&shot(&[(350, 10, 20, 12)])), Some(false));
        assert_eq!(redrawn(b"not a picture"), None);
        assert!(looks_same(&plain, &plain));
        assert!(!looks_same(&plain, &menu));
        assert!(!looks_same(&plain, b"not a picture"));
    }

    #[test]
    fn a_look_is_found_where_the_same_control_shows_and_not_where_it_is_ticked() {
        let box_at = |x: f64| Rect {
            x,
            y: 95.0,
            w: 13.0,
            h: 13.0,
        };
        // Three boxes with a dark edge: the second is a pixel off, and the third has a tick.
        let edge = |x: usize| (x, 90, 26, 2);
        let png = shot(&[edge(80), edge(121), edge(160), (168, 98, 10, 4)]);
        let look = Look::of(&png, WINDOW, box_at(140.0)).unwrap();
        let areas = [140.0, 160.0, 180.0, 295.0].map(box_at);
        assert_eq!(
            look.among(&png, WINDOW, &areas),
            Some(vec![true, true, false, false])
        );
        assert_eq!(look.among(b"not a picture", WINDOW, &areas), None);
    }

    /// Live 2026-12-20: a sign-up form's "L" button turned blue and its text said nothing, so it
    /// was pressed a second time and the person was asked for their mouse. A control that looks
    /// different took the press; a ring around it may be only the keyboard's focus.
    #[test]
    fn a_press_shows_inside_its_control_or_only_around_it() {
        let plain = shot(&[]);
        // 40×20 points on screen, (80, 90) to (160, 130) in the window's pixels.
        let button = Rect {
            x: 140.0,
            y: 95.0,
            w: 40.0,
            h: 20.0,
        };
        let mark = |after: &[u8]| press_mark(&plain, after, WINDOW, button);
        assert_eq!(mark(&plain), Some(PressMark::Nothing));
        let filled = shot(&[(80, 90, 80, 40)]);
        assert_eq!(mark(&filled), Some(PressMark::Inside), "a new fill");
        let ring = shot(&[
            (78, 88, 84, 4),
            (78, 128, 84, 4),
            (78, 88, 4, 44),
            (158, 88, 4, 44),
        ]);
        assert_eq!(mark(&ring), Some(PressMark::Around), "a ring");
        let clock = shot(&[(350, 10, 20, 12)]);
        assert_eq!(mark(&clock), Some(PressMark::Nothing), "a clock");
        assert_eq!(mark(b"not a picture"), None);
    }
}
