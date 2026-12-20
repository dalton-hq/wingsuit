//! Bind a dialog dismissal to a stable page. A detached glyph is never a
//! coordinate target. It requires a separately verified native AXPress.

use super::edit;
use crate::{
    agent::AgentCtx,
    verify,
    vision::{decode_rgba, png_size},
    web::WebRequest,
};
use wingsuit_hands::driver::WebButtonLayer;
use wingsuit_proto::screen::{Element, Rect, WindowInfo, WindowSnapshot};

mod edge;
mod floating;
mod layer;
mod seen;
mod timed;
pub(crate) use seen::{Cover, Evidence, cover, evidence};
pub(crate) use timed::Timer;

/// A panel occludes the page, and its close control cannot be safely bound.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Blocked;

pub(crate) enum Probe {
    Clear(Option<Rect>),
    Waiting(Timer),
    Ready(Box<Target>),
}

/// Fast AX-only veto for a cover that appeared after the last observation.
/// This never grants authority to act on any part of the page.
pub(crate) fn obstructed(snap: &WindowSnapshot) -> bool {
    document(snap).is_some_and(|r| timed::suspected(snap, r) || layer::suspected(snap, r))
}

pub(crate) fn probe(
    snap: &WindowSnapshot,
    png: &[u8],
    prior: Option<&Timer>,
) -> Result<Probe, Blocked> {
    match detect(snap, png, prior) {
        Some(Ok(result @ (Probe::Waiting(_) | Probe::Ready(_)))) => Ok(result),
        Some(Err(_)) => Err(Blocked),
        _ if prior.is_some() => Err(Blocked),
        None if document(snap).is_some_and(|r| layer::suspected(snap, r)) => Err(Blocked),
        _ if document(snap).is_some_and(|root| timed::suspected(snap, root)) => Err(Blocked),
        other => other.unwrap_or(Ok(Probe::Clear(None))),
    }
}

pub(crate) fn inspect(snap: &WindowSnapshot, png: &[u8]) -> Result<Option<Rect>, Blocked> {
    match probe(snap, png, None)? {
        Probe::Clear(icon) => Ok(icon),
        _ => Err(Blocked),
    }
}

/// The binding is local. Its contents are never serialized.
#[derive(Clone)]
pub(crate) struct Target {
    page: WebRequest,
    window: WindowInfo,
    icon: Rect,
    anchor: Option<Anchor>,
    timer: Option<Timer>,
}

#[derive(Clone, PartialEq)]
struct Anchor {
    viewport: Rect,
    frame: Rect,
    path: String,
    label: String,
    value: Option<String>,
    native: Option<Native>,
    // Only an edge panel is bound to the underlying form and controls.
    covered: Option<u64>,
}

#[derive(Clone, PartialEq)]
struct Native {
    content: Rect,
    layer: Option<WebButtonLayer>,
    underneath: Option<Rect>,
    covered: Option<Rect>,
}

fn document(snap: &WindowSnapshot) -> Option<&Element> {
    let mut roots = snap.elements.iter().filter(|e| {
        e.role == "AXWebArea" && e.path.split('/').filter(|p| *p == "AXWebArea").count() == 1
    });
    let root = roots.next()?;
    (roots.next().is_none() && snap.info.on_screen && root.frame.intersects(&snap.info.frame))
        .then_some(root)
}

fn captions<'a>(snap: &'a WindowSnapshot, root: &'a Element) -> impl Iterator<Item = &'a Element> {
    snap.elements.iter().filter(move |text| {
        matches!(text.role.as_str(), "AXStaticText" | "AXHeading")
            && !text.secure
            && text.path.starts_with(&root.path)
            && text.path.split('/').filter(|p| *p == "AXWebArea").count() == 1
            && !text
                .path
                .split('/')
                .any(|p| matches!(p, "AXLink" | "AXButton" | "AXToolbar"))
            && (36.0..=snap.info.frame.w).contains(&text.frame.w)
            && (9.0..=48.0).contains(&text.frame.h)
            && snap.info.frame.contains(text.frame.x, text.frame.y)
            && root.frame.contains(text.frame.x, text.frame.y)
    })
}

fn encloses(outer: Rect, inner: Rect) -> bool {
    inner.w > 0.
        && inner.h > 0.
        && outer.x <= inner.x
        && outer.y <= inner.y
        && inner.x + inner.w <= outer.x + outer.w
        && inner.y + inner.h <= outer.y + outer.h
}

fn dismiss_label(label: &str) -> bool {
    let lower = label.to_ascii_lowercase();
    matches!(
        lower.split_whitespace().collect::<Vec<_>>().as_slice(),
        [
            "close" | "dismiss",
            "ad" | "advert" | "advertisement" | "overlay" | "dialog" | "popup"
        ]
    )
}

/// Reject promoted controls, sheets and descendants of a link.
fn outer(root: &Element) -> bool {
    !root.secure
        && root.path.starts_with("AXWindow/")
        && root.path.split('/').all(|r| {
            matches!(
                r,
                "AXWindow"
                    | "AXGroup"
                    | "AXSplitGroup"
                    | "AXTabGroup"
                    | "AXScrollArea"
                    | "AXWebArea"
            )
        })
}

/// A small, named button belonging directly to the outer document. A token
/// is local to a snapshot and must be freshly resolved before dispatch.
fn control<'a>(snap: &'a WindowSnapshot, root: &Element) -> Option<&'a Element> {
    if !outer(root) {
        return None;
    }
    let mut matches = snap.elements.iter().filter(|e| {
        e.role == "AXButton"
            && e.path.strip_prefix(&root.path) == Some("/AXButton")
            && dismiss_label(&e.label)
            && e.frame.intersects(&snap.info.frame)
    });
    let b = matches.next()?;
    if matches.next().is_some()
        || !b.enabled
        || b.secure
        || b.token.is_empty()
        || b.value.as_ref().is_some_and(|s| !s.trim().is_empty())
        || !(18.0..=48.).contains(&b.frame.w)
        || (b.frame.w - b.frame.h).abs() > 1.
        || !encloses(root.frame, b.frame)
        || !encloses(snap.info.frame, b.frame)
        || snap
            .elements
            .iter()
            .any(|e| !std::ptr::eq(e, b) && e.token == b.token)
    {
        return None;
    }
    Some(b)
}

/// Require one framed content area directly below the control. A separate,
/// much larger embedded page can geometrically underlie the button. Its link
/// is never a dispatch recipient. Pin both frames and reject all other overlap.
fn native(snap: &WindowSnapshot, root: &Element, b: &Element) -> Option<Native> {
    let icon = b.frame;
    let direct_area = |e: &Element| {
        e.role == "AXWebArea" && e.path.strip_prefix(&root.path) == Some("/AXWebArea")
    };
    let mut contents = snap.elements.iter().filter(|e| {
        let f = e.frame;
        let gap = f.y - (icon.y + icon.h);
        direct_area(e)
            && !e.secure
            && gap >= icon.h * 0.1
            && gap <= icon.h * 1.5
            && (f.x + f.w - (icon.x + icon.w)).abs() <= icon.w * 0.5
            && f.w >= icon.w * 4.
            && f.h >= icon.h * 4.
            && encloses(root.frame, f)
            && encloses(snap.info.frame, f)
    });
    let content = contents.next()?.frame;
    if contents.next().is_some() {
        return None;
    }
    let mut underneath = None;
    let mut link = None;
    for e in &snap.elements {
        if std::ptr::eq(e, root) || std::ptr::eq(e, b) || !e.frame.intersects(&icon) {
            continue;
        }
        if e.secure || !encloses(e.frame, icon) {
            return None;
        }
        if root
            .path
            .strip_prefix(&e.path)
            .is_some_and(|tail| tail.starts_with('/'))
            && e.path.split('/').next_back() == Some(e.role.as_str())
        {
            continue;
        }
        // Never excuse a second control or a frame sized to the apparent X.
        if e.frame.w < icon.w * 3. || e.frame.h < icon.h * 3. {
            return None;
        }
        if direct_area(e) && underneath.is_none() {
            underneath = Some(e.frame);
        } else if e.role == "AXLink"
            && e.path.strip_prefix(&root.path) == Some("/AXWebArea/AXLink")
            && link.is_none()
        {
            link = Some(e.frame);
        } else {
            return None;
        }
    }
    if let Some(link) = link
        && !encloses(underneath?, link)
    {
        return None;
    }
    Some(Native {
        content,
        layer: None,
        underneath,
        covered: link,
    })
}

fn detached(snap: &WindowSnapshot, root: &Element, surface: floating::Surface) -> Option<Rect> {
    let button = control(snap, root)?;
    let layer = native(snap, root, button)?;
    let b = button.frame;
    let i = surface.icon;
    let rim = surface.panel;
    let c = layer.content;
    let border = b.w * 0.5;
    if [(b.x - i.x), (b.y - i.y), (b.w - i.w), (b.h - i.h)]
        .iter()
        .any(|d| d.abs() > 1.5)
        || !encloses(rim, c)
        || b.intersects(&rim)
        || [
            c.x - rim.x,
            c.y - rim.y,
            rim.x + rim.w - (c.x + c.w),
            rim.y + rim.h - (c.y + c.h),
        ]
        .iter()
        .any(|&d| d <= 0. || d > border)
    {
        return None;
    }
    Some(b)
}

fn anchor(snap: &WindowSnapshot, icon: Rect) -> Option<Anchor> {
    let root = document(snap)?;
    let bound = if layer::suspected(snap, root) {
        Some(layer::candidate(snap, root)?)
    } else {
        control(snap, root)
            .filter(|b| b.frame == icon)
            .and_then(|b| native(snap, root, b).map(|n| (b, n)))
    };
    if let Some((b, proof)) = bound {
        if b.frame != icon {
            return None;
        }
        return Some(Anchor {
            viewport: root.frame,
            frame: b.frame,
            path: b.path.clone(),
            label: b.label.clone(),
            value: b.value.clone(),
            native: Some(proof),
            covered: None,
        });
    }
    if let Some(anchor) = edge::bind(snap, root, icon) {
        return Some(anchor);
    }
    // A link or frame can move under the cursor even after image capture.
    // A generic child can be the only surviving row for its actionable parent.
    // Repeat this ancestry check on the last AX read before committing.
    let structural = |role: &str| {
        matches!(
            role,
            "AXWindow" | "AXGroup" | "AXScrollArea" | "AXSplitGroup" | "AXApplication"
        )
    };
    if snap.elements.iter().any(|e| {
        !std::ptr::eq(e, root)
            && e.frame.intersects(&icon)
            && (e.secure
                || !structural(&e.role)
                || e.path
                    .split('/')
                    .any(|r| r != "AXWebArea" && !structural(r))
                || e.path.split('/').filter(|r| *r == "AXWebArea").count() > 1)
    }) {
        return None;
    }
    let mut titles = captions(snap, root).filter(|e| {
        e.frame.x + e.frame.w < icon.x && (e.frame.center().1 - icon.center().1).abs() <= 32.
    });
    let text = titles.next()?;
    if titles.next().is_some()
        || snap.elements.iter().any(|e| {
            e.role == "AXWebArea" && !std::ptr::eq(e, root) && e.frame.intersects(&text.frame)
        })
    {
        return None;
    }
    Some(Anchor {
        viewport: root.frame,
        frame: text.frame,
        path: text.path.clone(),
        label: text.label.clone(),
        value: text.value.clone(),
        native: None,
        covered: None,
    })
}

impl Target {
    pub(crate) fn collapse(&self) -> bool {
        self.anchor.as_ref().is_some_and(|a| a.covered.is_some())
    }

    pub(crate) fn label(&self) -> &'static str {
        if self.collapse() {
            "Collapse panel"
        } else {
            "Dismiss dialog"
        }
    }

    pub(crate) fn layer(&self) -> Option<WebButtonLayer> {
        self.anchor.as_ref()?.native.as_ref()?.layer.clone()
    }

    pub(crate) fn address(&self) -> &str {
        &self.page.url
    }

    pub(crate) fn requires_ax(&self) -> bool {
        self.timer.is_some() || self.anchor.as_ref().is_some_and(|a| a.native.is_some())
    }

    pub(crate) fn button<'a>(
        &self,
        snap: &'a WindowSnapshot,
        win: &WindowInfo,
    ) -> Option<&'a Element> {
        if !self.requires_ax() {
            return None;
        }
        self.target(snap, win)?;
        if let Some(timer) = &self.timer {
            return timer.button(snap);
        }
        if self.layer().is_some() {
            return Some(layer::candidate(snap, document(snap)?)?.0);
        }
        control(snap, document(snap)?)
    }

    pub(crate) fn new(page: WebRequest, snap: &WindowSnapshot, icon: Rect) -> Self {
        let anchor = if page.matches_exactly(snap, &snap.info) {
            anchor(snap, icon).filter(|a| {
                a.native.is_none()
                    || document(snap).and_then(|r| r.value.as_deref()) == Some(&page.url)
            })
        } else {
            None
        };
        Self {
            page,
            window: snap.info.clone(),
            icon,
            anchor,
            timer: None,
        }
    }

    pub(crate) fn target(&self, snap: &WindowSnapshot, win: &WindowInfo) -> Option<Rect> {
        let original = self.anchor.as_ref()?;
        if win.win != self.window.win
            || win.title != self.window.title
            || win.bundle_id != self.window.bundle_id
            || win.frame != self.window.frame
            || !win.on_screen
            || snap.info.frame != self.window.frame
            || !self.page.matches_exactly(snap, win)
            || self.requires_ax() && document(snap)?.value.as_deref() != Some(self.address())
        {
            return None;
        }
        if let Some(timer) = &self.timer {
            let button = timer.button(snap)?;
            if button.frame != self.icon || button.label != original.label {
                return None;
            }
        } else if &anchor(snap, self.icon)? != original {
            return None;
        }
        Some(self.icon)
    }

    /// Re-read pixels after the preview and review, while still holding the
    /// lease. Retain the actual pre-click image for the normal change check.
    pub(crate) async fn pixels(
        &self,
        ctx: &AgentCtx,
        win: &WindowInfo,
        snap: &WindowSnapshot,
    ) -> Option<Vec<u8>> {
        if ctx.cancel.is_cancelled() || !edit::leased(ctx, win.win) {
            return None;
        }
        let expected = self.target(snap, win)?;
        let native = self.requires_ax();
        let timer = self.timer.clone();
        let png = verify::capture(ctx, win).await?;
        let snap = snap.clone();
        let png = tokio::task::spawn_blocking(move || {
            let seen = if let Some(timer) = timer {
                match probe(&snap, &png, Some(&timer)) {
                    Ok(Probe::Ready(t)) => Some(t.icon),
                    _ => None,
                }
            } else if native {
                inspect(&snap, &png).ok().flatten()
            } else {
                close_icon(&snap, &png)
            };
            (seen == Some(expected)).then_some(png)
        })
        .await
        .ok()??;
        (!ctx.cancel.is_cancelled() && edit::leased(ctx, win.win)).then_some(png)
    }
}

/// Only the two locally bound, isolated glyphs are eligible for a point.
fn close_icon(snap: &WindowSnapshot, png: &[u8]) -> Option<Rect> {
    let icon = inspect(snap, png).ok()??;
    anchor(snap, icon)?.native.is_none().then_some(icon)
}

fn detect(
    snap: &WindowSnapshot,
    png: &[u8],
    prior: Option<&Timer>,
) -> Option<Result<Probe, Blocked>> {
    let frame = snap.info.frame;
    let root = document(snap)?;
    let (width, height) = png_size(png)?;
    let (sx, sy) = (f64::from(width) / frame.w, f64::from(height) / frame.h);
    if !(0.95..=3.0).contains(&sx)
        || (sx - sy).abs() > 0.01
        || !sy.is_finite()
        || width.checked_mul(height)? > 16_777_216
    {
        return None;
    }
    let rgba = decode_rgba(png)?;
    let image = Image {
        frame,
        page: root.frame,
        sx,
        sy,
        width: width as usize,
        pixels: rgba.as_chunks::<4>().0,
    };
    let clear = |icon| Probe::Clear(Some(icon));
    if layer::suspected(snap, root) {
        return Some(layer::scan(snap, root, &image).map(clear).ok_or(Blocked));
    }
    if let Some(result) = timed::scan(snap, root, &image, prior) {
        return Some(result);
    }
    match floating::scan(&image) {
        Err(e) => return Some(Err(e)),
        Ok(Some(surface)) => return Some(detached(snap, root, surface).map(clear).ok_or(Blocked)),
        // Rendering may lag or change. Do not send the ordinary control
        // picker through an overlay just because its earlier X disappeared.
        Ok(None)
            if control(snap, root)
                .and_then(|b| native(snap, root, b))
                .is_some() =>
        {
            return Some(Err(Blocked));
        }
        Ok(None) => {}
    }
    let mut result = None;
    for text in captions(snap, root) {
        let Some((icon, header)) = image.panel(text.frame) else {
            continue;
        };
        if snap
            .elements
            .iter()
            .any(|e| e.role == "AXWebArea" && !std::ptr::eq(e, root) && e.frame.intersects(&header))
        {
            return Some(Err(Blocked));
        }
        if result.replace(icon).is_some_and(|other| other != icon) {
            return Some(Err(Blocked));
        }
    }
    result
        .or_else(|| edge::scan(snap, root, &image))
        .map(|icon| {
            anchor(snap, icon)
                .filter(|a| a.native.is_none())
                .map(|_| clear(icon))
                .ok_or(Blocked)
        })
}

struct Image<'a> {
    frame: Rect,
    page: Rect,
    sx: f64,
    sy: f64,
    width: usize,
    pixels: &'a [[u8; 4]],
}

impl Image<'_> {
    fn neutral(&self, px: usize, py: usize) -> Option<u8> {
        if px >= self.width {
            return None;
        }
        let &[r, g, b, a] = self.pixels.get(py * self.width + px)?;
        (a >= 245 && r.max(g).max(b) - r.min(g).min(b) <= 28).then_some(g)
    }

    // Sample at logical point centers, always within the clipped document.
    fn point(&self, x: i32, y: i32) -> Option<(usize, usize)> {
        let (x, y) = (f64::from(x) + 0.5, f64::from(y) + 0.5);
        if !self.page.contains(x, y) || !self.frame.contains(x, y) {
            return None;
        }
        let px = ((x - self.frame.x) * self.sx) as usize;
        let py = ((y - self.frame.y) * self.sy) as usize;
        (px < self.width).then_some((px, py))
    }

    // Reject transparent or colorful pixels instead of interpreting a
    // photo, gradient or badge as a monochrome icon.
    fn tone(&self, x: i32, y: i32) -> Option<u8> {
        let (px, py) = self.point(x, y)?;
        self.neutral(px, py)
    }

    /// Measure the top and both side boundaries starting in the padding
    /// above a line of text. The same backdrop must surround all three.
    fn panel(&self, text: Rect) -> Option<(Rect, Rect)> {
        if text.x.abs() > 1e6 || text.y.abs() > 1e6 {
            return None;
        }
        let x = text.x.round() as i32 + 8;
        let y = text.y.round() as i32 - 3;
        let bg = self.tone(x, y)?;
        let edge = |x, y, dx, dy, limit| {
            for step in 1..=limit {
                if self.tone(x + step * dx, y + step * dy)?.abs_diff(bg) > 4 {
                    return Some(step);
                }
            }
            None
        };
        let top = y - edge(x, y, 0, -1, 68)?;
        if y - top < 9 {
            return None;
        }
        let left = x - edge(x, top + 6, -1, 0, self.frame.w as i32)?;
        let right = x + edge(x, top + 6, 1, 0, self.frame.w as i32)?;
        let width = right - left;
        let mid = f64::from(left + right) / 2.;
        if width < 160
            || f64::from(width) > 0.94 * self.page.w
            || (mid - self.page.center().0).abs() > 0.1 * self.page.w
            || text.x + text.w > f64::from(right - 5)
        {
            return None;
        }
        let outside = self.tone(x, top - 4)?;
        if outside.abs_diff(bg) < 7 {
            return None;
        }
        for step in 1..8 {
            let col = left + width * step / 8;
            if self.tone(col, top - 4)?.abs_diff(outside) > 5
                || self.tone(col, top + 5)?.abs_diff(bg) > 4
            {
                return None;
            }
        }
        for line in [top + 18, top + 46, top + 76] {
            for (inside, outer) in [(left + 5, left - 4), (right - 5, right + 4)] {
                if self.tone(inside, line)?.abs_diff(bg) > 4
                    || self.tone(outer, line)?.abs_diff(outside) > 5
                {
                    return None;
                }
            }
        }
        let header = Rect {
            x: left.into(),
            y: top.into(),
            w: width.into(),
            h: 76.,
        };
        let icon = self.cross(right, top, bg)?;
        // An AX row left behind while the dialog is disappearing cannot
        // identify a new panel. Its text must still be visible in the image.
        let start = text.x.round() as i32;
        if text.x + text.w >= icon.x
            || (text.center().1 - icon.center().1).abs() > 32.
            || !(y + 3..y + 3 + text.h as i32).any(|row| {
                (start..start + text.w.min(96.) as i32)
                    .filter(|&col| self.tone(col, row).is_some_and(|p| p.abs_diff(bg) >= 30))
                    .take(5)
                    .count()
                    == 5
            })
        {
            return None;
        }
        Some((icon, header))
    }

    /// Fit two crossing 45° strokes, with ink on each arm on every row.
    /// The whole corner is checked, so neighboring letters also fail.
    fn cross(&self, right: i32, top: i32, bg: u8) -> Option<Rect> {
        let (mut x0, mut y0, mut x1, mut y1) = (right, top + 50, right - 50, top);
        let ink = |x, y| self.tone(x, y).map(|p| p.abs_diff(bg) >= 28);
        for y in top + 5..top + 50 {
            for x in right - 50..right - 5 {
                if ink(x, y)? {
                    x0 = x0.min(x);
                    x1 = x1.max(x);
                    y0 = y0.min(y);
                    y1 = y1.max(y);
                }
            }
        }
        let (w, h) = (x1 - x0 + 1, y1 - y0 + 1);
        if !(10..=23).contains(&w)
            || w.abs_diff(h) > 1
            || x1 > right - 9
            || y0 < top + 9
            || x0 < right - 46
            || y1 > top + 46
            || (right - x1).abs_diff(y0 - top) > 6
        {
            return None;
        }
        diagonals(w, h, 1 + w / 14, |x, y| ink(x0 + x, y0 + y))?;
        Some(Rect {
            x: x0.into(),
            y: y0.into(),
            w: w.into(),
            h: h.into(),
        })
    }
}

/// Every row must contribute to both arms, with no stray ink.
fn diagonals(w: i32, h: i32, tolerance: i32, ink: impl Fn(i32, i32) -> Option<bool>) -> Option<()> {
    for row in 0..h {
        let mut arms = [false; 2];
        for col in 0..w {
            if !ink(col, row)? {
                continue;
            }
            let a = (col - row).abs() <= tolerance;
            let b = (w - 1 - col - row).abs() <= tolerance;
            if !a && !b {
                return None;
            }
            arms[0] |= a;
            arms[1] |= b;
        }
        if arms != [true, true] {
            return None;
        }
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use wingsuit_proto::screen::{Element, WindowInfo, WindowRef};
    mod edge;
    mod layer;
    mod seen;

    fn rect(x: f64, y: f64, w: f64, h: f64) -> Rect {
        Rect { x, y, w, h }
    }

    fn row(path: &str, frame: Rect) -> Element {
        Element {
            selected: false,
            idx: 0,
            token: String::new(),
            role: path.rsplit('/').next().unwrap().into(),
            label: "About this page".into(),
            value: None,
            frame,
            enabled: true,
            focused: false,
            secure: false,
            path: path.into(),
        }
    }

    fn page(frame: Rect, content: Rect) -> WindowSnapshot {
        WindowSnapshot {
            info: WindowInfo {
                win: WindowRef {
                    pid: 21,
                    window_id: 14,
                },
                frame,
                on_screen: true,
                focused: true,
                app_name: String::new(),
                bundle_id: String::new(),
                title: String::new(),
            },
            elements: vec![row("AXWindow/AXWebArea", content)],
            t_ns: 0,
        }
    }

    const TITLE: &str = "AXWindow/AXWebArea/AXGroup/AXStaticText";
    const FRAME: Rect = Rect {
        x: -400.,
        y: 72.,
        w: 640.,
        h: 500.,
    };

    fn sample(scale: usize, dark: bool, cards: &[usize], cross: bool) -> (WindowSnapshot, Vec<u8>) {
        let mut snap = page(FRAME, rect(-400., 122., 640., 450.));
        let (back, paper, ink) = if dark { (9, 22, 95) } else { (138, 244, 45) };
        let (w, h) = (640 * scale, 500 * scale);
        let mut pixels = vec![back; w * h];
        let mut dot = |x: usize, y: usize, value: u8| {
            for j in 0..scale {
                for i in 0..scale {
                    pixels[(y * scale + j) * w + x * scale + i] = value;
                }
            }
        };
        for &top in cards {
            for y in top..top + 132 {
                for x in 157..483 {
                    dot(x, y, paper);
                }
            }
            snap.elements
                .push(row(TITLE, rect(-222., 72. + top as f64 + 24., 115., 16.)));
            for x in 180..290 {
                dot(x, top + 33, ink);
            }
            for i in 0..15 {
                dot(451 + i, top + 17 + i, ink);
                if cross {
                    dot(465 - i, top + 17 + i, ink);
                }
            }
        }
        let mut png = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut png, w as u32, h as u32);
            enc.set_color(png::ColorType::Grayscale);
            enc.set_depth(png::BitDepth::Eight);
            enc.write_header()
                .unwrap()
                .write_image_data(&pixels)
                .unwrap();
        }
        (snap, png)
    }

    #[test]
    #[ignore = "requires an explicitly supplied local screenshot of a test window"]
    fn a_local_floating_panel_is_blocked_without_a_proven_hit_target() {
        let Some(path) = std::env::var_os("WINGSUIT_TEST_DIALOG_PNG") else {
            eprintln!("Skipped. Supply a local test capture with WINGSUIT_TEST_DIALOG_PNG.");
            return;
        };
        let png = std::fs::read(path).unwrap();
        let (w, h) = png_size(&png).unwrap();
        for scale in [1., 2.] {
            let frame = rect(-1300., -18., w as f64 / scale, h as f64 / scale);
            let snap = page(frame, frame);
            assert_eq!(inspect(&snap, &png), Err(Blocked));
        }
    }

    #[test]
    #[ignore = "requires the matching local test window PNG and a sanitized snapshot"]
    fn a_local_panel_must_resolve_to_the_outer_pressable_row() {
        let (Ok(path), Ok(json)) = (
            std::env::var("WINGSUIT_TEST_DIALOG_PNG"),
            std::env::var("WINGSUIT_TEST_DIALOG_AX"),
        ) else {
            return;
        };
        let snap: WindowSnapshot = serde_json::from_str(&json).unwrap();
        let png = std::fs::read(path).unwrap();
        let icon = inspect(&snap, &png).unwrap().unwrap();
        let page = WebRequest {
            url: document(&snap).unwrap().value.clone().unwrap(),
            browser: None,
        };
        let target = Target::new(page, &snap, icon);
        assert!(target.requires_ax());
        let button = target.button(&snap, &snap.info).unwrap();
        assert_eq!(button.role, "AXButton");
        assert_eq!(button.frame, icon);
        let mut removed = snap.clone();
        removed.elements.retain(|e| e != button);
        assert_eq!(inspect(&removed, &png), Err(Blocked));
        assert!(target.button(&removed, &removed.info).is_none());
    }

    fn detached(scale: i32, case: &str) -> (WindowSnapshot, Vec<u8>) {
        let mut snap = page(FRAME, rect(-400., 122., 640., 450.));
        if case == "outside viewport" {
            snap.elements[0].frame.y = 242.;
        }
        let (width, height) = (640 * scale, 500 * scale);
        let (x0, y0) = (
            if case == "off corner" { 360 } else { 440 },
            if case == "inside" { 202 } else { 149 },
        );
        let mut data = Vec::with_capacity((width * height) as usize);
        for y in 0..height {
            for x in 0..width {
                let mut shade = if case == "no shade" { 189 } else { 66 };
                let dx = x - x0 * scale;
                let dy = y - y0 * scale;
                if case != "no panel"
                    && (186..454).contains(&(x / scale))
                    && (175..375).contains(&(y / scale))
                {
                    shade =
                        if (194..446).contains(&(x / scale)) && (183..367).contains(&(y / scale)) {
                            196
                        } else {
                            250
                        };
                }
                let radius = 14 * scale;
                let inside = if case == "square" {
                    dx.abs().max(dy.abs()) <= radius
                } else {
                    dx * dx + dy * dy <= radius * radius
                };
                if inside {
                    let mark = match case {
                        "plus" => dx == 0 || dy == 0,
                        "single stroke" => dx == dy,
                        "blank" => false,
                        _ => dx.abs() == dy.abs(),
                    };
                    shade = if mark && dx.abs().max(dy.abs()) <= 4 * scale {
                        34
                    } else {
                        248
                    };
                }
                data.push(shade);
            }
        }
        let mut png = vec![];
        let mut enc = png::Encoder::new(&mut png, width as u32, height as u32);
        enc.set_color(png::ColorType::Grayscale);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header().unwrap().write_image_data(&data).unwrap();
        (snap, png)
    }

    #[test]
    fn a_detached_cross_can_block_but_never_authorize_page_input() {
        for scale in [1, 2] {
            let (snap, png) = detached(scale, "normal");
            assert_eq!(inspect(&snap, &png), Err(Blocked));
            for path in [
                "AXWindow/AXWebArea/AXWebArea",
                "AXWindow/AXWebArea/AXLink",
                "AXWindow/AXWebArea/AXButton",
                "AXWindow/AXToolbar/AXButton",
            ] {
                let mut blocked = snap.clone();
                let mut overlap = row(path, rect(24., 205., 32., 32.));
                overlap.label = "Close".into();
                blocked.elements.push(overlap);
                assert_eq!(inspect(&blocked, &png), Err(Blocked), "{path}");
                assert_eq!(close_icon(&blocked, &png), None);
            }
        }
    }

    fn advertised(scale: i32, behind: bool) -> (WindowSnapshot, Vec<u8>, WebRequest) {
        let (base, _, _, page) = named_page();
        let (mut snap, png) = detached(scale, "normal");
        snap.info = base.info;
        snap.elements[0].value = Some(page.url.clone());
        snap.elements.push(base.elements.last().unwrap().clone());
        let mut button = row("AXWindow/AXWebArea/AXButton", rect(26., 207., 28., 28.));
        button.label = "Close advertisement".into();
        button.token = "outer".into();
        button.idx = 2;
        snap.elements.push(button);
        snap.elements.push(row(
            "AXWindow/AXWebArea/AXWebArea",
            rect(-206., 255., 252., 184.),
        ));
        if behind {
            snap.elements.push(row(
                "AXWindow/AXWebArea/AXWebArea",
                rect(-68., 137., 190., 120.),
            ));
            snap.elements.push(row(
                "AXWindow/AXWebArea/AXWebArea/AXLink",
                rect(-68., 137., 178., 120.),
            ));
        }
        (snap, png, page)
    }

    #[test]
    fn a_structural_tab_container_is_valid_only_outside_the_document() {
        let (mut snap, png, page) = advertised(2, true);
        let wrapper = "AXWindow/AXSplitGroup/AXTabGroup/AXGroup/AXScrollArea";
        for el in &mut snap.elements {
            el.path = el
                .path
                .replace("AXWindow/AXWebArea", &format!("{wrapper}/AXWebArea"));
        }
        snap.elements.push(row(wrapper, snap.elements[0].frame));
        let icon = inspect(&snap, &png).unwrap().unwrap();
        let target = Target::new(page, &snap, icon);
        assert!(target.button(&snap, &snap.info).is_some());
        snap.elements[2].path = format!("{wrapper}/AXWebArea/AXTabGroup/AXButton");
        assert_eq!(inspect(&snap, &png), Err(Blocked));
        assert!(target.button(&snap, &snap.info).is_none());
    }

    #[test]
    fn a_detached_control_is_exclusively_an_outer_button_even_above_a_foreign_link() {
        for (scale, behind) in [(1, false), (2, true)] {
            let (mut snap, png, page) = advertised(scale, behind);
            let icon = inspect(&snap, &png).unwrap().unwrap();
            assert_eq!(icon, snap.elements[2].frame);
            let target = Target::new(page, &snap, icon);
            assert!(target.requires_ax());
            snap.elements[2].token = "fresh".into();
            let current = target.button(&snap, &snap.info).unwrap();
            assert_eq!(current.token, "fresh");
            assert_eq!(current.role, "AXButton");
            assert_eq!(current.path, "AXWindow/AXWebArea/AXButton");
            assert_eq!(target.target(&snap, &snap.info), Some(icon));
        }
    }

    #[test]
    fn native_controls_cannot_become_a_point_or_rely_on_a_toolbar_or_stale_glyph() {
        let (mut snap, png, page) = advertised(1, true);
        let icon = inspect(&snap, &png).unwrap().unwrap();
        assert_eq!(close_icon(&snap, &png), None);
        let bound = Target::new(page.clone(), &snap, icon);
        for case in ["blank", "plus", "no shade", "inside", "off corner"] {
            assert_eq!(inspect(&snap, &detached(1, case).1), Err(Blocked), "{case}");
        }
        snap.elements[1].value = Some(page.url.clone());
        snap.elements[0].value = None;
        assert!(bound.button(&snap, &snap.info).is_none());
        snap.elements[0].value = Some(format!("{}/", page.url));
        assert!(bound.button(&snap, &snap.info).is_none());
    }

    #[test]
    fn untrusted_overlay_geometry_actions_and_replacements_cannot_supply_a_button() {
        let (snap, png, page) = advertised(1, true);
        let icon = snap.elements[2].frame;
        let target = Target::new(page, &snap, icon);
        assert!(target.requires_ax());
        for i in 0..19 {
            let mut changed = snap.clone();
            match i {
                0 => changed.elements[2].secure = true,
                1 => changed.elements[2].enabled = false,
                2 => changed.elements[2].token.clear(),
                3 => changed.elements[2].label = "Close advertisement and visit".into(),
                4 => changed.elements[2].path = "AXWindow/AXWebArea/AXWebArea/AXButton".into(),
                5 => changed.elements[2].path = "AXWindow/AXWebArea/AXStaticText".into(),
                6 => changed.elements[2].frame.x += 7.,
                7 => changed.elements[2].frame.h += 12.,
                8 => changed.elements[2].role = "AXLink".into(),
                9 => changed.elements[3].frame.y -= 24.,
                10 => changed.elements[3].frame.w /= 2.,
                11 => changed.elements.push(snap.elements[2].clone()),
                12 => changed
                    .elements
                    .push(row("AXWindow/AXWebArea/AXLink", icon)),
                13 => changed
                    .elements
                    .push(row("AXWindow/AXToolbar/AXButton", icon)),
                14 => changed
                    .elements
                    .push(row("AXWindow/AXWebArea/AXWebArea/AXButton", icon)),
                15 => changed.elements[5].frame = icon,
                16 => {
                    changed.elements.remove(4);
                }
                17 => changed.elements[2].value = Some("https://example.org/".into()),
                _ => changed.elements[3].token = "outer".into(),
            }
            assert_eq!(inspect(&changed, &png), Err(Blocked), "case {i}");
            assert_eq!(target.button(&changed, &changed.info), None, "case {i}");
        }
        for i in 0..4 {
            let mut changed = snap.clone();
            match i {
                0 => changed.info.win.window_id += 1,
                1 => changed.elements[0].value = Some("https://example.org/other".into()),
                2 => changed.elements[2].label = "Dismiss ad".into(),
                _ => changed.elements[3].frame.y += 1.,
            }
            assert_eq!(target.button(&changed, &changed.info), None, "case {i}");
        }
    }

    #[test]
    fn ordinary_cards_and_lookalikes_do_not_block() {
        for case in [
            "plus",
            "single stroke",
            "square",
            "blank",
            "inside",
            "no shade",
            "off corner",
            "no panel",
            "outside viewport",
        ] {
            let (snap, png) = detached(1, case);
            assert_eq!(inspect(&snap, &png), Ok(None), "{case}");
        }
    }

    #[test]
    fn a_dialog_glyph_is_in_global_points_at_either_scale() {
        for (scale, dark) in [(1, true), (2, false)] {
            let (mut snap, png) = sample(scale, dark, &[170], true);
            snap.elements.push(row(
                "AXWindow/AXWebArea/AXWebArea",
                rect(-400., 480., 200., 30.),
            ));
            let icon = close_icon(&snap, &png).unwrap();
            assert_eq!(icon.center(), (58.5, 266.5));
        }
    }

    #[test]
    fn ambiguous_or_untrusted_targets_have_no_candidate() {
        for (tops, cross) in [(&[170][..], false), (&[125, 288][..], true)] {
            let (snap, png) = sample(1, false, tops, cross);
            assert_eq!(close_icon(&snap, &png), None);
        }
        let (snap, png) = sample(1, true, &[170], true);
        for path in [
            TITLE,
            "AXWindow/AXWebArea/AXLink",
            "AXWindow/AXWebArea/AXButton",
            "AXWindow/AXWebArea/AXWebArea",
            "AXWindow/AXToolbar/AXButton",
        ] {
            let mut blocked = snap.clone();
            blocked.elements.push(row(path, rect(42., 250., 36., 38.)));
            assert_eq!(close_icon(&blocked, &png), None, "{path}");
        }
        assert_eq!(close_icon(&snap, &png[..32]), None);
        let mut no_caption = snap.clone();
        no_caption.elements.truncate(1);
        assert_eq!(close_icon(&no_caption, &png), None);
        let mut stale_caption = snap.clone();
        stale_caption.elements[1].frame.x += 130.;
        assert_eq!(close_icon(&stale_caption, &png), None);
        let mut hidden = snap.clone();
        hidden.info.on_screen = false;
        assert_eq!(close_icon(&hidden, &png), None);
        let mut outside = snap.clone();
        outside.elements[0].frame.y = 300.;
        assert_eq!(close_icon(&outside, &png), None);
    }

    #[test]
    fn a_structural_descendant_cannot_mask_an_overlapping_action_or_frame() {
        let (snap, png, icon, page) = named_page();
        let target = Target::new(page, &snap, icon);
        for path in [
            "AXWindow/AXWebArea/AXLink/AXGroup",
            "AXWindow/AXWebArea/AXButton/AXGroup",
            "AXWindow/AXWebArea/AXWebArea/AXGroup",
            "AXWindow/AXToolbar/AXGroup",
        ] {
            let mut over = snap.clone();
            over.elements.push(row(path, icon));
            assert_eq!(target.target(&over, &over.info), None, "{path}");
            assert_eq!(inspect(&over, &png), Err(Blocked));
        }
        let mut nested = snap;
        nested.elements.push(row(
            "AXWindow/AXWebArea/AXWebArea",
            nested.elements[1].frame,
        ));
        assert_eq!(inspect(&nested, &png), Err(Blocked));
    }

    fn named_page() -> (WindowSnapshot, Vec<u8>, Rect, crate::web::WebRequest) {
        let (mut snap, png) = sample(1, true, &[170], true);
        let page = crate::web::WebRequest {
            url: "https://example.org/help".into(),
            browser: Some(crate::web::Browser {
                bundle_id: "com.apple.Safari".into(),
                name: "Safari".into(),
            }),
        };
        snap.info.app_name = "Safari".into();
        snap.info.bundle_id = "com.apple.Safari".into();
        snap.info.title = "An example".into();
        snap.elements[0].value = Some(page.url.clone());
        let mut bar = row(
            "AXWindow/AXToolbar/AXTextField",
            rect(-280., 74., 320., 30.),
        );
        bar.label = "Smart Search Field".into();
        snap.elements.push(bar);
        let icon = close_icon(&snap, &png).unwrap();
        (snap, png, icon, page)
    }

    fn embedded(ready: bool) -> (WindowSnapshot, Vec<u8>) {
        let (s, _, _, page) = named_page();
        let mut snap = self::page(FRAME, rect(-400., 122., 640., 960.));
        snap.info = s.info;
        snap.t_ns = if ready { 15_000_000_000 } else { 5_000_000_000 };
        snap.elements[0].value = Some(page.url.clone());
        snap.elements.push(s.elements.last().unwrap().clone());
        let mut footer = if ready {
            row("AXWindow/AXWebArea/AXButton", rect(-134., 445., 108., 32.))
        } else {
            row(
                "AXWindow/AXWebArea/AXStaticText",
                rect(-164., 453., 168., 16.),
            )
        };
        footer.label = if ready {
            "Continue"
        } else {
            "Ad ends in 10 seconds"
        }
        .into();
        footer.token = "footer".into();
        footer.idx = 2;
        let mut heading = row(
            "AXWindow/AXWebArea/AXStaticText",
            rect(-134., 217., 108., 16.),
        );
        heading.label = "Advertisement".into();
        snap.elements.extend([
            footer,
            heading,
            row(
                "AXWindow/AXWebArea/AXWebArea",
                rect(-208., 252., 256., 180.),
            ),
        ]);
        let mut data = vec![65; 640 * 500];
        let mut paint = |x: usize, y: usize, w: usize, h: usize, shade| {
            for line in y..y + h {
                data[line * 640 + x..line * 640 + x + w].fill(shade);
            }
        };
        paint(176, 128, 288, 288, 250);
        paint(192, 180, 256, 180, 85);
        for i in 0..13 {
            paint(269 + i * 8, 149, 4, 8, 32);
        }
        if ready {
            paint(266, 373, 108, 32, 87);
            for i in 0..8 {
                paint(291 + i * 8, 385, 4, 8, 246);
            }
        } else {
            for i in 0..21 {
                paint(238 + i * 8, 385, 4, 8, 30);
            }
        }
        let mut png = vec![];
        let mut enc = png::Encoder::new(&mut png, 640, 500);
        enc.set_color(png::ColorType::Grayscale);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header().unwrap().write_image_data(&data).unwrap();
        (snap, png)
    }

    #[test]
    fn a_timed_panel_blocks_underlying_work_even_if_the_footer_is_missing() {
        for ready in [false, true] {
            let (mut snap, png) = embedded(ready);
            assert_eq!(inspect(&snap, &png), Err(Blocked));
            assert_eq!(inspect(&snap, &[]), Err(Blocked));
            assert_eq!(
                inspect(&snap, &sample(1, false, &[], false).1),
                Err(Blocked)
            );
            let mut no_frame = snap.clone();
            no_frame.elements.pop();
            assert_eq!(inspect(&no_frame, &png), Err(Blocked));
            snap.elements.remove(2);
            assert_eq!(inspect(&snap, &png), Err(Blocked));
            snap.elements.remove(2);
            assert_eq!(inspect(&snap, &png), Err(Blocked));
        }
    }

    #[test]
    fn an_ordinary_embedded_banner_far_from_the_center_does_not_block_work() {
        let (mut snap, _) = embedded(false);
        snap.elements.remove(2);
        snap.elements[2].frame.x -= 146.;
        snap.elements[3].frame.x -= 146.;
        assert_eq!(inspect(&snap, &[]), Ok(None));
        assert_eq!(inspect(&snap, &sample(1, false, &[], false).1), Ok(None));
    }

    fn observed(snap: &WindowSnapshot, png: &[u8]) -> Timer {
        let Ok(Probe::Waiting(timer)) = probe(snap, png, None) else {
            panic!("expected a bound countdown");
        };
        timer
    }

    #[test]
    fn a_prior_visible_countdown_only_authorizes_the_same_pages_outer_action() {
        let (waiting, first) = embedded(false);
        let timer = observed(&waiting, &first);
        assert_eq!(timer.seconds(), 10);
        let (mut now, done) = embedded(true);
        let Ok(Probe::Ready(target)) = probe(&now, &done, Some(&timer)) else {
            panic!("expected the same panel's outer action");
        };
        assert!(target.requires_ax());
        assert_eq!(target.button(&now, &now.info), Some(&now.elements[2]));
        assert!(close_icon(&now, &done).is_none());
        assert!(probe(&now, &first, Some(&timer)).is_err());
        assert!(probe(&waiting, &done, None).is_err());
        now.t_ns = waiting.t_ns + 1;
        assert!(!matches!(
            probe(&now, &done, Some(&timer)),
            Ok(Probe::Ready(_))
        ));
        assert!(target.target(&now, &now.info).is_none());
        let mut next = waiting.clone();
        next.t_ns += 3_000_000_000;
        next.elements[2].label = "Ad ends in 7 seconds".into();
        let Ok(Probe::Waiting(later)) = probe(&next, &first, Some(&timer)) else {
            panic!("expected a continuing countdown");
        };
        assert_eq!(later.seconds(), 7);
        next.t_ns -= 1;
        assert!(probe(&next, &first, Some(&later)).is_err());
        next.t_ns += 2;
        next.elements[2].label = "Ad ends in 9 seconds".into();
        assert!(probe(&next, &first, Some(&later)).is_err());
        next.elements[2].label = "Resume in 7 seconds".into();
        assert!(probe(&next, &first, Some(&later)).is_err());
    }

    #[test]
    fn a_stable_row_behind_the_timer_does_not_mask_its_only_native_button() {
        fn layered(done: bool) -> (WindowSnapshot, Vec<u8>) {
            let (mut snap, png) = embedded(done);
            for (i, c) in "083652149".chars().enumerate() {
                let mut key = row(
                    "AXWindow/AXWebArea/AXStaticText",
                    rect(-286. + i as f64 * 50., 453., 12., 16.),
                );
                key.role = "AXButton".into();
                key.token = format!("key-{i}");
                key.label = c.to_string();
                snap.elements.push(key);
            }
            (snap, png)
        }
        let (waiting, first) = layered(false);
        let timer = observed(&waiting, &first);
        let (done, png) = layered(true);
        let Ok(Probe::Ready(target)) = probe(&done, &png, Some(&timer)) else {
            panic!("expected the stable page behind a timed sheet");
        };
        assert_eq!(target.button(&done, &done.info), Some(&done.elements[2]));
        for i in 0..8 {
            let mut changed = done.clone();
            match i {
                0 => changed.elements[9].secure = true,
                1 => changed.elements[9].focused = true,
                2 => changed.elements[9].path = "AXWindow/AXWebArea/AXButton".into(),
                3 => changed.elements[9].label = "Z".into(),
                4 => changed.elements[9].frame.x += 1.,
                5 => changed.elements[9].value = Some("confirm".into()),
                6 => changed.elements.truncate(12),
                _ => changed
                    .elements
                    .push(row("AXWindow/AXWebArea/AXLink", done.elements[2].frame)),
            }
            assert!(probe(&changed, &png, Some(&timer)).is_err(), "case {i}");
            assert!(target.button(&changed, &changed.info).is_none(), "case {i}");
        }
    }

    #[test]
    fn no_substituted_page_panel_or_risky_control_can_continue() {
        let (waiting, first) = embedded(false);
        let timer = observed(&waiting, &first);
        let (done, png) = embedded(true);
        let Ok(Probe::Ready(target)) = probe(&done, &png, Some(&timer)) else {
            panic!("expected a ready control");
        };
        for i in 0..23 {
            let mut changed = done.clone();
            let cover = changed.elements[2].frame;
            match i {
                0 => changed.info.win.window_id += 1,
                1 => changed.info.title.push('x'),
                2 => changed.elements[0].value = Some("https://example.org/another".into()),
                3 => changed.elements[1].focused = true,
                4 => changed.elements[2].secure = true,
                5 => changed.elements[2].enabled = false,
                6 => changed.elements[2].path = "AXWindow/AXWebArea/AXWebArea/AXButton".into(),
                7 => changed.elements[2].role = "AXLink".into(),
                8 => changed.elements[2].frame.x += 6.,
                9 => changed.elements[2].value = Some("Accept all".into()),
                10 => changed.elements[2].token.clear(),
                11 => changed.elements[2].frame = changed.elements[4].frame,
                12 => changed.elements[2].label = "Continue and sign up".into(),
                13 => changed.elements[3].label = "Continue and pay".into(),
                14 => changed.elements[4].frame.w -= 1.,
                15 => changed.elements[4].frame.y -= 1.,
                16 => changed
                    .elements
                    .push(row("AXWindow/AXWebArea/AXLink", cover)),
                17 => changed
                    .elements
                    .push(row("AXWindow/AXWebArea/AXCheckBox", cover)),
                18 => changed.elements.push(done.elements[2].clone()),
                19 => changed.elements.push(done.elements[4].clone()),
                20 => changed.t_ns += 100_000_000_000,
                21 => changed.elements[3].label = "Advertisement and cookies".into(),
                _ => changed.elements[3].path.push_str("/AXLink"),
            }
            assert!(probe(&changed, &png, Some(&timer)).is_err(), "case {i}");
            assert!(target.button(&changed, &changed.info).is_none(), "case {i}");
        }
        for label in [
            "Consent in 10 seconds",
            "Click now",
            "Pay in 15 seconds",
            "0 seconds",
            "33 seconds",
            "10 seconds for 5 dollars",
        ] {
            let mut invalid = waiting.clone();
            invalid.elements[2].label = label.into();
            assert!(probe(&invalid, &first, None).is_err(), "{label}");
        }
    }

    #[test]
    #[ignore = "requires two explicitly provided local test-window captures and sanitized AX snapshots"]
    fn a_local_countdown_can_only_resolve_after_its_own_footer_changes() {
        if std::env::var_os("WINGSUIT_TEST_TIMER_PNG").is_none() {
            eprintln!("Skipped. Supply the local TIMER and READY PNG and AX test pairs.");
            return;
        }
        let load = |stage: &str| -> (WindowSnapshot, Vec<u8>) {
            let env = |part| std::env::var(format!("WINGSUIT_TEST_{stage}_{part}")).unwrap();
            (
                serde_json::from_str(&env("AX")).unwrap(),
                std::fs::read(env("PNG")).unwrap(),
            )
        };
        let (initial, first) = load("TIMER");
        let (now, done) = load("READY");
        assert_eq!(inspect(&now, &done), Err(Blocked));
        let timer = observed(&initial, &first);
        let Ok(Probe::Ready(target)) = probe(&now, &done, Some(&timer)) else {
            panic!("expected a ready control");
        };
        assert_eq!(target.button(&now, &now.info).unwrap().role, "AXButton");
        assert!(probe(&now, &first, Some(&timer)).is_err());
    }

    #[test]
    fn the_same_address_binds_the_same_window_caption_and_geometry() {
        let (snap, _, icon, page) = named_page();
        let bound = Target::new(page, &snap, icon);
        let mut now = snap.clone();
        now.elements[1].token = "fresh".into();
        assert_eq!(bound.target(&now, &snap.info), Some(icon));
        for n in 0..8 {
            let mut changed = snap.clone();
            match n {
                0 => changed.elements[0].value = Some("https://example.org/another".into()),
                1 => changed.elements[1].label = "Other dialog".into(),
                2 => changed.elements[1].frame.x += 1.,
                3 => changed.info.frame.w += 1.,
                4 => changed.elements[0].frame.y += 1.,
                5 => changed
                    .elements
                    .push(row("AXWindow/AXWebArea/AXLink", icon)),
                6 => changed
                    .elements
                    .push(row("AXWindow/AXWebArea/AXWebArea", icon)),
                _ => changed.info.win.window_id += 1,
            }
            assert_eq!(bound.target(&changed, &changed.info), None, "{n}");
        }
    }

    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    use wingsuit_hands::{
        ActionOutcome, Driver, DriverError, ElementRef,
        fake::{DriverCall, FakeDriver},
    };

    // FakeDriver's normal capture is a one-pixel placeholder. Give this
    // window a real local image and optionally navigate during its capture.
    struct PageDriver {
        fake: Arc<FakeDriver>,
        image: std::sync::Mutex<Vec<u8>>,
        navigate: bool,
        stop: Option<tokio_util::sync::CancellationToken>,
        change: Option<&'static str>,
        refuse: bool,
        presses: AtomicUsize,
        /// Stamp snapshots on the test's paused clock, from this start, so a countdown that
        /// the task loop waits out also ends in the snapshots' own timestamps.
        clock: Option<(tokio::time::Instant, u64)>,
    }
    #[async_trait::async_trait]
    impl Driver for PageDriver {
        async fn list_windows(&self) -> Result<Vec<WindowInfo>, DriverError> {
            self.fake.list_windows().await
        }
        async fn list_apps(&self) -> Result<Vec<String>, DriverError> {
            self.fake.list_apps().await
        }
        async fn apps(&self) -> Result<Vec<wingsuit_hands::driver::App>, DriverError> {
            self.fake.apps().await
        }
        fn opens_web(&self, bundle: &str) -> bool {
            self.fake.opens_web(bundle)
        }
        async fn snapshot(
            &self,
            session: &str,
            win: WindowRef,
        ) -> Result<WindowSnapshot, DriverError> {
            let mut snap = self.fake.snapshot(session, win).await?;
            if let Some((start, base)) = self.clock {
                snap.t_ns = base + start.elapsed().as_nanos() as u64;
            }
            Ok(snap)
        }
        async fn click_point(
            &self,
            session: &str,
            win: WindowRef,
            x: f64,
            y: f64,
        ) -> Result<ActionOutcome, DriverError> {
            let result = self.fake.click_point(session, win, x, y).await?;
            let mut next = self.fake.snapshot_of(win).unwrap();
            next.elements.remove(1);
            self.fake.add_window(next);
            Ok(result)
        }
        async fn press_web_button(
            &self,
            win: &WindowInfo,
            address: &str,
            label: &str,
            frame: Rect,
            current: Arc<dyn Fn() -> bool + Send + Sync>,
        ) -> Result<ActionOutcome, DriverError> {
            let mut snap = self.fake.snapshot_of(win.win).unwrap();
            assert_eq!(snap.info, *win);
            assert!(current());
            assert_eq!(address, document(&snap).unwrap().value.as_deref().unwrap());
            assert_eq!(label, snap.elements[2].label);
            assert_eq!(frame, snap.elements[2].frame);
            assert_eq!(self.presses.fetch_add(1, Ordering::SeqCst), 0);
            if self.refuse {
                return Err(DriverError::BackgroundUnsupported("web button".into()));
            }
            snap.elements.truncate(2);
            self.fake.add_window(snap);
            Ok(ActionOutcome {
                ok: true,
                background: true,
                effect: wingsuit_hands::Effect::Unverifiable,
                detail: String::new(),
            })
        }
        async fn press_web_layer_button(
            &self,
            win: &WindowInfo,
            address: &str,
            layer: &WebButtonLayer,
            label: &str,
            frame: Rect,
            current: Arc<dyn Fn() -> bool + Send + Sync>,
        ) -> Result<ActionOutcome, DriverError> {
            let mut snap = self.fake.snapshot_of(win.win).unwrap();
            assert_eq!(snap.info, *win);
            assert!(current());
            assert_eq!(address, document(&snap).unwrap().value.as_deref().unwrap());
            assert_eq!(layer.address, snap.elements[2].value.as_deref().unwrap());
            assert_eq!(layer.frame, snap.elements[2].frame);
            assert_eq!(label, snap.elements[3].label);
            assert_eq!(frame, snap.elements[3].frame);
            assert_eq!(self.presses.fetch_add(1, Ordering::SeqCst), 0);
            if self.refuse {
                return Err(DriverError::BackgroundUnsupported(
                    "web layer button".into(),
                ));
            }
            snap.elements.truncate(2);
            self.fake.add_window(snap);
            Ok(ActionOutcome {
                ok: true,
                background: true,
                effect: wingsuit_hands::Effect::Unverifiable,
                detail: String::new(),
            })
        }
        async fn capture_png(&self, session: &str, win: WindowRef) -> Result<Vec<u8>, DriverError> {
            self.fake.capture_png(session, win).await?;
            if let Some(stop) = &self.stop {
                stop.cancel();
            }
            if self.navigate {
                let mut next = self.fake.snapshot_of(win).unwrap();
                next.elements[0].value = Some("https://example.org/other".into());
                self.fake.add_window(next);
            }
            if let Some(change) = self.change {
                let mut next = self.fake.snapshot_of(win).unwrap();
                match change {
                    "geometry" => next.elements[2].frame.x += 1.,
                    "layer address" => {
                        next.elements[2].value = Some("https://example.org/alternate".into())
                    }
                    "material" => next.elements[4].frame.w += 1.,
                    "label" => next.elements[2].label = "Dismiss dialog".into(),
                    _ => unreachable!(),
                }
                self.fake.add_window(next);
            }
            Ok(self.image.lock().unwrap().clone())
        }
        async fn click(&self, _: &str, _: &ElementRef) -> Result<ActionOutcome, DriverError> {
            unreachable!()
        }
        async fn type_text(
            &self,
            _: &str,
            _: &ElementRef,
            _: &str,
        ) -> Result<ActionOutcome, DriverError> {
            unreachable!()
        }
        async fn press_keys(
            &self,
            _: &str,
            _: WindowRef,
            _: &str,
        ) -> Result<ActionOutcome, DriverError> {
            unreachable!()
        }
        async fn scroll(
            &self,
            _: &str,
            _: &ElementRef,
            _: i32,
        ) -> Result<ActionOutcome, DriverError> {
            unreachable!()
        }
        async fn set_value(
            &self,
            _: &str,
            _: &ElementRef,
            _: &str,
        ) -> Result<ActionOutcome, DriverError> {
            unreachable!()
        }
        async fn open_app(&self, _: &str, _: &str) -> Result<WindowInfo, DriverError> {
            unreachable!()
        }
        async fn end_session(&self, _: &str) -> Result<(), DriverError> {
            Ok(())
        }
    }

    #[tokio::test(start_paused = true)]
    async fn an_unread_icon_requires_review_and_fresh_pixels_before_the_click() {
        use crate::{
            agent::AgentCtx,
            commit::Phase,
            config::PilotConfig,
            step::{self, Aim, Intent, StepOutcome},
            ui::RecordingUi,
        };
        use wingsuit_decide::{FakeDecider, Router};
        use wingsuit_proto::screen::ActionKind;
        use wingsuit_trace::{MemorySink, Tracer};

        for scenario in [
            "headless",
            "changed pixels",
            "new obstruction",
            "stable",
            "redirect",
            "lost lease",
            "stop",
            "native stable",
            "native moved during capture",
            "native relabeled during capture",
            "native changed pixels",
            "native unsupported",
            "native redirect",
            "native timer stable",
            "native timer unsupported",
            "native timer moved during capture",
            "native timer changed pixels",
            "native timer redirect",
            "native layer stable",
            "native layer playback stable",
            "native layer playback lost caption",
            "native layer unsupported",
            "native layer changed pixels",
            "native layer changed address",
            "native layer changed material",
            "native layer redirect",
        ] {
            let native = scenario.starts_with("native");
            let (snap, png, target) = if scenario.starts_with("native timer") {
                let (mut initial, first) = embedded(false);
                let (mut now, done) = embedded(true);
                now.t_ns = wingsuit_proto::clock::now_ns();
                initial.t_ns = now.t_ns - 10_000_000_000;
                let Ok(Probe::Ready(target)) =
                    probe(&now, &done, Some(&observed(&initial, &first)))
                else {
                    panic!("expected a timer-bound button");
                };
                (now, done, target)
            } else if native {
                let (snap, png, page) = if scenario.starts_with("native layer playback") {
                    let (snap, _, page) = layer::sample("normal");
                    (snap, layer::playback("normal"), page)
                } else if scenario.starts_with("native layer") {
                    layer::sample("normal")
                } else {
                    advertised(1, true)
                };
                let icon = inspect(&snap, &png).unwrap().unwrap();
                let target = Box::new(Target::new(page, &snap, icon));
                (snap, png, target)
            } else {
                let (snap, png, icon, page) = named_page();
                let target = Box::new(Target::new(page, &snap, icon));
                (snap, png, target)
            };
            let icon = target.icon;
            let headless = scenario == "headless";
            let fake = Arc::new(FakeDriver::default());
            fake.add_window(snap.clone());
            let tracer = Tracer::new("test", Arc::new(MemorySink::new()));
            let d = Arc::new(FakeDecider::new(|_| panic!("no picker")));
            let router = Arc::new(Router::new(d.clone(), d, tracer.clone()));
            let ui = Arc::new(RecordingUi::default());
            let cfg = PilotConfig {
                headless,
                ..PilotConfig::default()
            };
            let stop = tokio_util::sync::CancellationToken::new();
            let driver = Arc::new(PageDriver {
                fake: fake.clone(),
                image: std::sync::Mutex::new(if scenario == "changed pixels" {
                    sample(1, true, &[175], true).1
                } else if scenario == "native changed pixels" {
                    detached(1, "single stroke").1
                } else if scenario == "native timer changed pixels" {
                    embedded(false).1
                } else if scenario == "native layer changed pixels" {
                    layer::sample("blank").1
                } else if scenario == "native layer playback stable" {
                    layer::playback("later")
                } else if scenario == "native layer playback lost caption" {
                    layer::playback("blank")
                } else if scenario == "new obstruction" {
                    detached(1, "normal").1
                } else {
                    png.clone()
                }),
                navigate: scenario.ends_with("redirect"),
                stop: (scenario == "stop").then(|| stop.clone()),
                change: match scenario {
                    "native moved during capture" | "native timer moved during capture" => {
                        Some("geometry")
                    }
                    "native relabeled during capture" => Some("label"),
                    "native layer changed address" => Some("layer address"),
                    "native layer changed material" => Some("material"),
                    _ => None,
                },
                refuse: scenario.ends_with("unsupported"),
                presses: AtomicUsize::new(0),
                clock: None,
            });
            let (mut ctx, _input) = AgentCtx::new(
                "A",
                driver.clone(),
                router,
                ui.clone(),
                tracer,
                Arc::new(cfg),
            );
            ctx.cancel = stop;
            if scenario != "lost lease" {
                ctx.leases
                    .lock()
                    .unwrap()
                    .acquire("A", snap.info.win)
                    .unwrap();
            }
            let intent = Intent {
                utterance: 1,
                text: "Dismiss dialog".into(),
                hint: Some(ActionKind::Click),
                dictation: None,
                keys: None,
                phase: Phase::EndOfTurn,
            };
            let aim = Aim::Dismiss(target);
            let result =
                step::drive_action(&ctx, &snap.info, &intent, ActionKind::Click, aim, None).await;
            let calls = fake.calls();
            let clicks: Vec<_> = calls
                .iter()
                .filter_map(|c| match c {
                    DriverCall::ClickPoint { x, y, .. } => Some((*x, *y)),
                    _ => None,
                })
                .collect();
            if scenario == "lost lease" {
                assert!(calls.is_empty(), "{calls:?}");
                assert!(ui.marks().is_empty());
                continue;
            }
            if !headless {
                assert!(
                    ui.marks().iter().any(|m| if native {
                        matches!(m, wingsuit_proto::messages::Mark::GhostCursor { .. })
                    } else {
                        matches!(m, wingsuit_proto::messages::Mark::Confirm { .. })
                    }),
                    "{scenario}: {:?}",
                    result.stepped.out
                );
                assert!(
                    calls
                        .iter()
                        .any(|c| matches!(c, DriverCall::CapturePng { .. }))
                );
            }
            let out = result.stepped.out;
            if native {
                assert!(clicks.is_empty(), "{scenario} sent coordinate input");
                assert_eq!(
                    driver.presses.load(Ordering::SeqCst),
                    usize::from(scenario.ends_with("stable") || scenario.ends_with("unsupported")),
                    "{scenario}: {out:?}"
                );
                if scenario.ends_with("stable") {
                    assert!(
                        matches!(out, StepOutcome::Done { .. }) && result.stepped.verified,
                        "{out:?}"
                    );
                } else {
                    assert!(
                        !matches!(out, StepOutcome::Done { .. }),
                        "{scenario}: {out:?}"
                    );
                }
                continue;
            }
            match scenario {
                "stable" => {
                    assert_eq!(clicks, [icon.center()]);
                    assert!(matches!(out, StepOutcome::Done { .. }), "{out:?}");
                    assert!(result.stepped.verified);
                }
                "headless" => assert!(matches!(out, StepOutcome::Blocked(_)) && clicks.is_empty()),
                "stop" => assert!(matches!(out, StepOutcome::Cancelled) && clicks.is_empty()),
                _ => assert!(
                    matches!(out, StepOutcome::Failed(_)) && clicks.is_empty(),
                    "{scenario}: {out:?}, {clicks:?}"
                ),
            }
        }
    }

    /// The task loop's `close` tool: the model sees that something covers the page and decides
    /// to close it. The tool finds, binds and presses the verified close control, waits out a
    /// countdown first, and says so when nothing covers the page.
    mod task_loop {
        use super::*;
        use crate::{
            config::PilotConfig,
            drive::{DriveEnd, DriveHost, Goal, drive, drive_page},
            ui::RecordingUi,
        };
        use std::time::Duration;
        use wingsuit_decide::{FakeDecider, Router};
        use wingsuit_llm::{LlmResponse, Part, StopReason, fake::FakeLlm, router::LlmRouter};
        use wingsuit_trace::{MemorySink, Tracer};

        const CLOSE: &str = r#"{"note":"Something covers the article","actions":[{"do":"close"}]}"#;
        const DONE: &str = r#"{"done":true,"answer":"The article is open."}"#;
        const COVERED: &str = "covers this page";

        struct Host;
        #[async_trait::async_trait]
        impl DriveHost for Host {
            fn manages_leases(&self) -> bool {
                true
            }
            async fn enter(&self, _: &WindowInfo) -> bool {
                true
            }
            fn line(&self, _: &str) -> usize {
                0
            }
            fn line_end(&self, _: usize, _: bool) {}
        }

        /// The same Safari page as the other fixtures, with nothing over it.
        fn plain_page() -> (WindowSnapshot, Vec<u8>, WebRequest) {
            let (base, _, _, page) = named_page();
            let (mut snap, png) = sample(1, true, &[], false);
            snap.info = base.info;
            snap.elements[0].value = Some(page.url.clone());
            snap.elements.push(base.elements.last().unwrap().clone());
            (snap, png, page)
        }

        /// A local task loop on `snap`, whose pixels are `png`, answering with `replies`.
        fn setup(
            snap: &WindowSnapshot,
            png: Vec<u8>,
            replies: &[&str],
        ) -> (AgentCtx, Arc<PageDriver>, Arc<FakeLlm>) {
            let fake = Arc::new(FakeDriver::default());
            fake.add_window(snap.clone());
            fake.set_web_apps(&[(&snap.info.app_name, &snap.info.bundle_id)]);
            let driver = Arc::new(PageDriver {
                fake,
                image: std::sync::Mutex::new(png),
                navigate: false,
                stop: None,
                change: None,
                refuse: false,
                presses: AtomicUsize::new(0),
                clock: Some((tokio::time::Instant::now(), wingsuit_proto::clock::now_ns())),
            });
            let tracer = Tracer::new("close", Arc::new(MemorySink::new()));
            let d = Arc::new(FakeDecider::new(|_| panic!("no picker")));
            let (mut ctx, _input) = AgentCtx::new(
                "A",
                driver.clone(),
                Arc::new(Router::new(d.clone(), d, tracer.clone())),
                Arc::new(RecordingUi::default()),
                tracer,
                Arc::new(PilotConfig::default()),
            );
            Arc::make_mut(&mut ctx.cfg).cursor_speed_ms = 100;
            ctx.leases
                .lock()
                .unwrap()
                .acquire("A", snap.info.win)
                .unwrap();
            let llm = Arc::new(FakeLlm::new(
                replies
                    .iter()
                    .map(|text| {
                        Ok(LlmResponse {
                            text: (*text).into(),
                            stop: StopReason::EndTurn,
                            input_tokens: 1,
                            output_tokens: 1,
                            answered_by: None,
                        })
                    })
                    .collect(),
            ));
            ctx.llm = Some(Arc::new(LlmRouter::new(
                Default::default(),
                None,
                llm.clone(),
                false,
            )));
            (ctx, driver, llm)
        }

        fn goal() -> Goal {
            Goal {
                utterance: 7,
                text: "read the help article".into(),
            }
        }

        fn observation(llm: &FakeLlm, i: usize) -> String {
            match llm.requests()[i]
                .1
                .messages
                .first()
                .and_then(|m| m.parts.first())
            {
                Some(Part::Text(text)) => text.clone(),
                _ => String::new(),
            }
        }

        fn clicked(driver: &PageDriver) -> bool {
            driver
                .fake
                .calls()
                .iter()
                .any(|c| matches!(c, DriverCall::ClickPoint { .. } | DriverCall::Click { .. }))
        }

        #[tokio::test(start_paused = true)]
        async fn a_covering_pop_up_is_noted_and_closed_by_its_own_button() {
            let (snap, png, page) = layer::sample("normal");
            let (ctx, driver, llm) = setup(&snap, png, &[CLOSE, DONE]);
            let end = drive_page(&ctx, &snap.info, &goal(), &Host, page).await.end;
            let first = observation(&llm, 0);
            assert!(first.contains(COVERED), "{first}");
            assert_eq!(driver.presses.load(Ordering::SeqCst), 1, "{end:?}");
            assert!(!clicked(&driver), "a cover is never pressed by coordinates");
            let second = observation(&llm, 1);
            assert!(second.contains("close → done"), "{second}");
            assert!(!second.contains(COVERED), "{second}");
            assert!(matches!(end, DriveEnd::Done { .. }), "{end:?}");
        }

        #[tokio::test(start_paused = true)]
        async fn the_model_may_close_an_ad_that_does_not_block_the_page() {
            let (snap, png, page) = advertised(1, true);
            let (ctx, driver, llm) = setup(&snap, png, &[CLOSE, DONE]);
            let end = drive_page(&ctx, &snap.info, &goal(), &Host, page).await.end;
            assert!(!observation(&llm, 0).contains(COVERED));
            assert_eq!(driver.presses.load(Ordering::SeqCst), 1, "{end:?}");
            let second = observation(&llm, 1);
            assert!(second.contains("close → done"), "{second}");
            assert!(matches!(end, DriveEnd::Done { .. }), "{end:?}");
        }

        #[tokio::test(start_paused = true)]
        async fn a_countdown_is_waited_out_before_its_button_is_pressed() {
            let (waiting, first) = embedded(false);
            let (ready, done) = embedded(true);
            let page = WebRequest {
                url: waiting.elements[0].value.clone().unwrap(),
                browser: Some(crate::web::Browser {
                    bundle_id: "com.apple.Safari".into(),
                    name: "Safari".into(),
                }),
            };
            let (ctx, driver, llm) = setup(&waiting, first, &[CLOSE, DONE]);
            // The ad's own countdown ends on its own: its footer becomes a Continue button.
            let ends = {
                let driver = driver.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(9_500)).await;
                    driver.fake.add_window(ready);
                    *driver.image.lock().unwrap() = done;
                })
            };
            let started = tokio::time::Instant::now();
            let end = drive_page(&ctx, &waiting.info, &goal(), &Host, page)
                .await
                .end;
            ends.await.unwrap();
            assert!(observation(&llm, 0).contains(COVERED));
            assert!(
                started.elapsed() >= Duration::from_secs(10),
                "{:?}",
                started.elapsed()
            );
            assert_eq!(driver.presses.load(Ordering::SeqCst), 1, "{end:?}");
            let second = observation(&llm, 1);
            assert!(second.contains("close → done"), "{second}");
            assert!(matches!(end, DriveEnd::Done { .. }), "{end:?}");
        }

        #[tokio::test(start_paused = true)]
        async fn closing_a_page_nothing_covers_presses_nothing_and_says_so() {
            let (snap, png, page) = plain_page();
            let (ctx, driver, llm) = setup(&snap, png, &[CLOSE, DONE]);
            drive_page(&ctx, &snap.info, &goal(), &Host, page).await;
            assert!(!observation(&llm, 0).contains(COVERED));
            assert_eq!(driver.presses.load(Ordering::SeqCst), 0);
            assert!(!clicked(&driver));
            let second = observation(&llm, 1);
            assert!(
                second.contains("close → failed: nothing covers the page"),
                "{second}"
            );
        }

        #[tokio::test(start_paused = true)]
        async fn close_is_only_for_a_web_page() {
            let (mut snap, png, _) = advertised(1, true);
            snap.info.app_name = "Reader".into();
            snap.info.bundle_id = "org.example.reader".into();
            let (ctx, driver, llm) = setup(&snap, png, &[CLOSE, DONE]);
            // The app shows web content and opens no web links: no browser.
            driver.fake.set_web_apps(&[]);
            drive(&ctx, &snap.info, &goal(), &Host).await;
            assert_eq!(driver.presses.load(Ordering::SeqCst), 0);
            assert!(!clicked(&driver));
            let second = observation(&llm, 1);
            assert!(
                second.contains("close → failed: close is for a pop-up on a web page"),
                "{second}"
            );
        }
    }
}
