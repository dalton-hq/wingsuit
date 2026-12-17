//! Seeing a window the accessibility tree does not describe: OCR, and the Deep role's points.
//!
//! The step falls back to vision when a snapshot has fewer than three actionable elements. It
//! takes the window's pixels only when it may (`verify::may_capture`: never an app on the
//! blackout list, and with `capture_only_leased` only a window this agent leases), reads them
//! with [`Ocr`], and clicks the centre of the text the picker chooses. With no text match, the
//! Deep role points: Holo locally (normalised 0–1000, [`holo_point`]) or Claude in the cloud
//! (pixels of the image as sent, [`claude_point`]). Either way the point goes through the same
//! commit rules, ghost cursor and countdown as any other action.
//!
//! Every Claude call is a single turn: one user message, never a replayed history.

use std::io::Cursor;
use std::sync::Mutex;

use async_trait::async_trait;
use serde_json::{Value, json};
use wingsuit_llm::router::{LlmRole, LlmRouter};
use wingsuit_llm::{LlmMessage, LlmRequest, Part, Role, StopReason};
use wingsuit_proto::messages::TextBox;
use wingsuit_proto::screen::Rect;

use crate::agent::AgentCtx;
use crate::fallback::{parse_json, system_prompt};

/// The Deep role's stable instructions (≥ 512 tokens, so the prompt cache applies).
pub const DEEP_PROMPT: &str = include_str!("prompts/deep.md");

/// Claude's high-resolution tier: at most this many pixels on the long edge…
pub const CLAUDE_MAX_EDGE: u32 = 2576;
/// …and at most this many visual tokens, one per 28 × 28 px tile.
const CLAUDE_MAX_TOKENS: u64 = 4784;
const CLAUDE_TILE: u64 = 28;
/// Holo answers in thousandths of the image on each axis.
const HOLO_SCALE: f64 = 1000.0;
/// Output budget of a Holo point (it takes 14–17 tokens, `ollama-http.md` §6).
const HOLO_MAX_TOKENS: u32 = 400;
/// Output budget of a Claude deep call: room for adaptive thinking.
const CLAUDE_MAX_TOKENS_OUT: u32 = 16000;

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

// ---------------------------------------------------------------- points

/// Holo's answer as a point in `frame`. Accepts `[x, y]`, `{"point": [x, y]}` or
/// `{"point_2d": [x, y]}`, with an optional trailing `;`. Values are 0–1000 on each axis and
/// map to `frame.x + x / 1000 × frame.w` (and the same for y). Anything else is `None`.
pub fn holo_point(json: &str, frame: Rect) -> Option<(f64, f64)> {
    let text = json.trim().trim_end_matches(';').trim();
    let value: Value = serde_json::from_str(text).ok()?;
    let pair = match &value {
        Value::Array(_) => &value,
        Value::Object(map) => map.get("point_2d").or_else(|| map.get("point"))?,
        _ => return None,
    };
    let [x, y] = pair.as_array()?.as_slice() else {
        return None;
    };
    let (x, y) = (x.as_f64()?, y.as_f64()?);
    let range = 0.0..=HOLO_SCALE;
    if !range.contains(&x) || !range.contains(&y) {
        return None;
    }
    Some((
        frame.x + x / HOLO_SCALE * frame.w,
        frame.y + y / HOLO_SCALE * frame.h,
    ))
}

/// A Claude point (pixels of the image as sent, origin top-left) as a point in `frame`, the
/// window the image shows.
pub fn claude_point(px: (f64, f64), image_size: (u32, u32), frame: Rect) -> (f64, f64) {
    let (w, h) = (
        f64::from(image_size.0.max(1)),
        f64::from(image_size.1.max(1)),
    );
    (frame.x + px.0 / w * frame.w, frame.y + px.1 / h * frame.h)
}

/// Holo's `format`: pins the answer to `{"point_2d": [x, y]}` (`ollama-http.md` §6).
pub fn holo_schema() -> Value {
    json!({
        "type": "object",
        "properties": {"point_2d": {
            "type": "array",
            "items": {"type": "integer"},
            "minItems": 2,
            "maxItems": 2
        }},
        "required": ["point_2d"]
    })
}

/// Claude's structured answer for a point: absolute pixels, or nulls for "not found".
fn claude_xy_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "x": {"anyOf": [{"type": "integer"}, {"type": "null"}]},
            "y": {"anyOf": [{"type": "integer"}, {"type": "null"}]}
        },
        "required": ["x", "y"],
        "additionalProperties": false
    })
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

pub(crate) fn decode_rgba(png: &[u8]) -> Option<Vec<u8>> {
    let mut dec = png::Decoder::new(Cursor::new(png));
    dec.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = dec.read_info().ok()?;
    let mut buf = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    let data = &buf[..info.buffer_size()];
    let rgba = match info.color_type {
        png::ColorType::Rgba => data.to_vec(),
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
        let mut writer = enc.write_header().ok()?;
        writer.write_image_data(rgba).ok()?;
        writer.finish().ok()?;
    }
    Some(out)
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

/// Where in `frame` (the window `png` shows) to click for `goal`, from the Deep role: Claude
/// in the cloud (the screenshot fitted to its limits, absolute pixels back), Holo otherwise
/// (`format` pinned to `point_2d`, 0–1000 back). `None` when the model finds nothing, fails,
/// or answers something else. The caller has checked that this window may be captured.
pub(crate) async fn deep_point(
    ctx: &AgentCtx,
    llm: &LlmRouter,
    frame: Rect,
    goal: &str,
    png: &[u8],
) -> Option<(f64, f64)> {
    let (client, model) = llm.pick(LlmRole::Deep);
    let system = system_prompt(DEEP_PROMPT, &ctx.cfg.instructions);
    if let Some(effort) = llm.deep_effort() {
        let (image, (w, h)) = fit_for_claude(png)?;
        let req = LlmRequest {
            system,
            messages: user(vec![
                Part::ImagePng(image),
                Part::Text(format!(
                    "<goal>{goal}</goal>\n<image_size>{w}x{h} px</image_size>"
                )),
            ]),
            max_tokens: CLAUDE_MAX_TOKENS_OUT,
            effort: Some(effort),
            json_schema: Some(claude_xy_schema()),
        };
        let res = client.complete(&model, &req).await.ok()?;
        if res.stop != StopReason::EndTurn {
            return None;
        }
        let v = parse_json(&res.text)?;
        let (x, y) = (v.get("x")?.as_f64()?, v.get("y")?.as_f64()?);
        Some(claude_point((x, y), (w, h), frame))
    } else {
        let req = LlmRequest {
            system,
            messages: user(vec![
                Part::ImagePng(png.to_vec()),
                Part::Text(format!(
                    "<goal>{goal}</goal>\nGive the click point as point_2d, 0-1000 on each axis."
                )),
            ]),
            max_tokens: HOLO_MAX_TOKENS,
            effort: None,
            json_schema: Some(holo_schema()),
        };
        let res = client.complete(&model, &req).await.ok()?;
        holo_point(&res.text, frame)
    }
}
