//! A detached circular close glyph on a shaded backdrop is only a visual hint.
//! A page can draw the same pixels on top of a link.

use super::{Blocked, Image, Rect};

pub(super) struct Surface {
    pub(super) icon: Rect,
    pub(super) panel: Rect,
}

/// Scan only the clipped document, in source pixels so a thin diagonal
/// survives Retina sampling. These bounds are evidence, never click points.
pub(super) fn scan(image: &Image<'_>) -> Result<Option<Surface>, Blocked> {
    let Some(view) = View::new(image) else {
        return Ok(None);
    };
    if !view.shaded() {
        return Ok(None);
    }
    let mid = (view.left + view.right) / 2;
    let height = view.bottom - view.top;
    let mut result = None;
    for y in (view.top + height / 10..view.bottom - height / 4)
        .filter(|&y| view.bright(mid, y) && view.dim(mid, y - 1))
        .take(32)
    {
        if let Some(surface) = view.panel(mid, y)
            && result.replace(surface).is_some()
        {
            return Err(Blocked);
        }
    }
    Ok(result)
}

struct View<'a> {
    image: &'a Image<'a>,
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

impl<'a> View<'a> {
    fn new(image: &'a Image<'a>) -> Option<Self> {
        let page = image.page;
        let frame = image.frame;
        let x = |p| (p - frame.x) * image.sx;
        let y = |p| (p - frame.y) * image.sy;
        let left = x(page.x).ceil().max(0.) as i32;
        let top = y(page.y).ceil().max(0.) as i32;
        let right = (x(page.x + page.w).floor() as i32).min(image.width as i32);
        let bottom =
            (y(page.y + page.h).floor() as i32).min((image.pixels.len() / image.width) as i32);
        (left < right && top < bottom).then_some(Self {
            image,
            left,
            top,
            right,
            bottom,
        })
    }

    fn tone(&self, x: i32, y: i32) -> Option<u8> {
        if x < self.left || y < self.top || x >= self.right || y >= self.bottom {
            return None;
        }
        self.image.neutral(x as usize, y as usize)
    }

    fn dim(&self, x: i32, y: i32) -> bool {
        self.tone(x, y).is_some_and(|g| g <= 145)
    }

    fn bright(&self, x: i32, y: i32) -> bool {
        self.tone(x, y).is_some_and(|g| g >= 210)
    }

    /// Both margins must be dim over most of their height. A local dark
    /// heading beside a white card is insufficient.
    fn shaded(&self) -> bool {
        let dx = (self.right - self.left) / 12;
        [self.left + dx, self.right - dx - 1].into_iter().all(|x| {
            (1..16)
                .filter(|&i| self.dim(x, self.top + (self.bottom - self.top) * i / 16))
                .count()
                >= 12
        })
    }

    fn panel(&self, mid: i32, top: i32) -> Option<Surface> {
        // Trace a closed pale rim. The contents may be multicolored.
        let mut l = mid;
        let mut r = mid;
        while self.bright(l - 1, top) {
            l -= 1;
        }
        while self.bright(r + 1, top) {
            r += 1;
        }
        let w = r - l + 1;
        let span = self.right - self.left;
        if w * 10 < span || w * 5 > span * 4 || (l + r - 2 * mid).abs() > span / 4 {
            return None;
        }
        let mut b = top;
        while self.bright(l, b + 1) && self.bright(r, b + 1) {
            b += 1;
        }
        let h = b - top + 1;
        if h * 4 < w
            || h > w * 2
            || h * 8 < self.bottom - self.top
            || (top + b - self.top - self.bottom).abs() > (self.bottom - self.top) / 2
            || !(l..=r).all(|x| self.bright(x, b))
        {
            return None;
        }
        // A complete gutter separates the panel from the floating control.
        if !(1..16).all(|i| {
            let x = l + (w - 1) * i / 16;
            let y = top + (h - 1) * i / 16;
            self.dim(x, top - 1) && self.dim(x, b + 1) && self.dim(l - 1, y) && self.dim(r + 1, y)
        }) {
            return None;
        }
        let cross = self.detached_cross(r, top, w.min(h))?;
        let bounds = |l: i32, t: i32, r: i32, b: i32| Rect {
            x: self.image.frame.x + f64::from(l) / self.image.sx,
            y: self.image.frame.y + f64::from(t) / self.image.sy,
            w: f64::from(r - l + 1) / self.image.sx,
            h: f64::from(b - t + 1) / self.image.sy,
        };
        Some(Surface {
            icon: bounds(cross.left, cross.top, cross.right, cross.bottom),
            panel: bounds(l, top, r, b),
        })
    }

    fn detached_cross(&self, right: i32, top: i32, side: i32) -> Option<Bounds> {
        let mut bounds = Bounds::empty();
        for y in top - side / 3..top {
            for x in right - side / 4..=right + side / 12 {
                if self.bright(x, y) {
                    bounds.add(x, y);
                }
            }
        }
        let (w, h) = bounds.dimensions()?;
        let gap = top - bounds.bottom - 1;
        if w * 25 < side
            || w * 4 > side
            || (w - h).abs() * 10 > w
            || (right - bounds.right).abs() * 3 > w
            || gap * 10 < w
            || gap > w
        {
            return None;
        }

        // Validate a bright annulus, shaded corners and a centered dark X.
        // The uncertain perimeter is antialiased and carries no positive evidence.
        let mut ink = Bounds::empty();
        for y in bounds.top..=bounds.bottom {
            for x in bounds.left..=bounds.right {
                let dx = f64::from(2 * x - bounds.left - bounds.right) / f64::from(w);
                let dy = f64::from(2 * y - bounds.top - bounds.bottom) / f64::from(h);
                let d2 = dx * dx + dy * dy;
                if d2 > 1.2 {
                    if !self.dim(x, y) {
                        return None;
                    }
                } else if d2 < 0.81 {
                    if d2 <= 0.36 && self.dim(x, y) {
                        ink.add(x, y);
                    } else if d2 > 0.36 && !self.bright(x, y) {
                        return None;
                    }
                }
            }
        }
        let (iw, ih) = ink.dimensions()?;
        if iw < 5
            || iw * 6 < w
            || iw * 2 > w
            || (iw - ih).abs() > 1
            || (bounds.left + bounds.right - ink.left - ink.right).abs() * 5 > w
            || (bounds.top + bounds.bottom - ink.top - ink.bottom).abs() * 5 > h
        {
            return None;
        }
        super::diagonals(iw, ih, (iw + 5) / 6, |x, y| {
            self.tone(ink.left + x, ink.top + y).map(|tone| tone <= 145)
        })?;
        Some(bounds)
    }
}

struct Bounds {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

impl Bounds {
    fn empty() -> Self {
        Self {
            left: i32::MAX,
            top: i32::MAX,
            right: -1,
            bottom: -1,
        }
    }

    fn add(&mut self, x: i32, y: i32) {
        self.left = self.left.min(x);
        self.top = self.top.min(y);
        self.right = self.right.max(x);
        self.bottom = self.bottom.max(y);
    }

    fn dimensions(&self) -> Option<(i32, i32)> {
        (self.right >= self.left).then(|| (self.right - self.left + 1, self.bottom - self.top + 1))
    }
}
