//! Timed modal with an embedded document. Its pixels can block the page but
//! never supply a click. A prior countdown binds one outer AX button only.
use super::{
    Anchor, Blocked, Element, Image, Probe, Rect, Target, WebRequest, WindowInfo, WindowSnapshot,
    document, encloses, outer,
};
mod obstruction;

const SECOND: u64 = 1_000_000_000;

#[derive(Clone, Copy, PartialEq)]
struct Panel {
    rim: Rect,
    content: Rect,
}

#[derive(Clone)]
struct Seen {
    window: WindowInfo,
    page: WebRequest,
    panel: Panel,
    heading: Anchor,
    underlay: Vec<Anchor>,
    status: String,
    observed: u64,
    deadline: u64,
}

#[derive(Clone)]
pub(crate) struct Timer {
    seen: Box<Seen>,
    remaining: u32,
}

impl Timer {
    pub(crate) fn seconds(&self) -> u32 {
        self.remaining
    }

    fn same(&self, snap: &WindowSnapshot, h: &Element) -> bool {
        let s = &self.seen;
        let original = &s.window;
        original.win == snap.info.win
            && original.title == snap.info.title
            && original.bundle_id == snap.info.bundle_id
            && original.frame == snap.info.frame
            && s.page.matches_exactly(snap, original)
            && document(snap).is_some_and(|r| {
                r.value.as_deref() == Some(&s.page.url) && binding(r, h) == s.heading
            })
            && (s.observed..=s.deadline.saturating_add(10 * SECOND)).contains(&snap.t_ns)
    }

    pub(super) fn button<'a>(&self, snap: &'a WindowSnapshot) -> Option<&'a Element> {
        let root = document(snap)?;
        let (heading, footer, underlay) = self.seen.panel.labels(snap, root)?;
        (self.same(snap, heading)
            && self.seen.underlay == underlay
            && snap.t_ns >= self.seen.deadline
            && button(snap, root, footer))
        .then_some(footer)
    }
}

fn binding(root: &Element, e: &Element) -> Anchor {
    Anchor {
        viewport: root.frame,
        frame: e.frame,
        path: e.path.clone(),
        label: e.label.clone(),
        value: e.value.clone(),
        native: None,
        covered: None,
    }
}

fn title(text: &str) -> bool {
    let lower = text.trim().trim_end_matches('.').to_ascii_lowercase();
    let words: Vec<_> = lower.split_whitespace().collect();
    let words = words.strip_prefix(&["please"]).unwrap_or(&words);
    matches!(
        words,
        ["ad" | "advert" | "advertisement"]
            | ["ad", "break"]
            | [
                "view" | "watch",
                "this" | "an" | "the",
                "ad" | "advert" | "advertisement",
                "to",
                "continue" | "resume"
            ]
    )
}

fn countdown(text: &str) -> Option<(u32, String)> {
    let lower = text.trim().trim_end_matches('.').to_ascii_lowercase();
    let words: Vec<_> = lower.split_whitespace().collect();
    let words = words.strip_suffix(&["remaining"]).unwrap_or(&words);
    let [intro @ .., number, "seconds" | "second" | "secs" | "sec"] = words else {
        return None;
    };
    if !matches!(
        intro,
        [] | ["please", "wait"]
            | ["wait"]
            | ["continue" | "resume", "in"]
            | ["ad" | "advertisement", "ends", "in"]
            | [
                "you",
                "will",
                "receive" | "get",
                "your" | "a",
                "reward",
                "in"
            ]
    ) || !number.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let seconds = number.parse().ok().filter(|n| (1..=30).contains(n))?;
    Some((seconds, intro.join(" ")))
}

fn button(snap: &WindowSnapshot, root: &Element, b: &Element) -> bool {
    b.role == "AXButton"
        && b.path.strip_prefix(&root.path) == Some("/AXButton")
        && matches!(b.label.to_ascii_lowercase().as_str(), "continue" | "resume")
        && b.enabled
        && !b.secure
        && !b.token.is_empty()
        && b.value.as_deref().is_none_or(str::is_empty)
        && (20.0..=52.).contains(&b.frame.h)
        && (1.8..=6.).contains(&(b.frame.w / b.frame.h))
        && !snap
            .elements
            .iter()
            .any(|e| !std::ptr::eq(e, b) && e.token == b.token)
}

impl Panel {
    /// WebKit may keep the page's entire row of pressable text in AX
    /// behind a shaded sheet. Only recognize a regular row spanning both
    /// edges of the sheet. Never discount a native control or a link.
    /// Bind its contents and geometry across the timer, reveal and press.
    fn underlay<'a>(
        &self,
        snap: &'a WindowSnapshot,
        root: &Element,
        band: Rect,
    ) -> Vec<&'a Element> {
        let mut row = snap
            .elements
            .iter()
            .filter(|e| {
                let f = e.frame;
                e.role == "AXButton"
                    && e.path.strip_prefix(&root.path) == Some("/AXStaticText")
                    && !e.focused
                    && !e.secure
                    && e.enabled
                    && !e.token.is_empty()
                    && e.label.len() == 1
                    && e.label.as_bytes()[0].is_ascii_alphanumeric()
                    && e.value
                        .as_deref()
                        .is_none_or(|v| v.is_empty() || v == e.label)
                    && (3.0..=32.0).contains(&f.w)
                    && (9.0..=34.0).contains(&f.h)
                    && f.y < band.y + band.h
                    && f.y + f.h > band.y
                    && encloses(root.frame, f)
                    && encloses(snap.info.frame, f)
            })
            .collect::<Vec<_>>();
        if !(5..=36).contains(&row.len()) {
            return Vec::new();
        }
        row.sort_by(|a, b| a.frame.x.total_cmp(&b.frame.x));
        let first = row[0].frame;
        let last = row[row.len() - 1].frame;
        let pitch = (last.center().0 - first.center().0) / (row.len() - 1) as f64;
        let mut labels = [false; 128];
        if first.x + first.w >= self.rim.x
            || last.x <= self.rim.x + self.rim.w
            || !(16.0..=112.).contains(&pitch)
            || row.iter().enumerate().any(|(i, e)| {
                let f = e.frame;
                let ch = e.label.as_bytes()[0].to_ascii_lowercase() as usize;
                std::mem::replace(&mut labels[ch], true)
                    || f.w >= pitch * 0.8
                    || f.y != first.y
                    || f.h != first.h
                    || (f.center().0 - first.center().0 - i as f64 * pitch).abs() > 2.
            })
        {
            return Vec::new();
        }
        row
    }

    fn labels<'a>(
        &self,
        snap: &'a WindowSnapshot,
        root: &Element,
    ) -> Option<(&'a Element, &'a Element, Vec<Anchor>)> {
        if !outer(root) || !encloses(root.frame, self.rim) || !encloses(snap.info.frame, self.rim) {
            return None;
        }
        let c = self.content;
        let top = Rect {
            h: c.y - self.rim.y,
            ..self.rim
        };
        let bottom = Rect {
            y: c.y + c.h,
            h: self.rim.y + self.rim.h - (c.y + c.h),
            ..self.rim
        };
        let mut heading = None;
        let mut footer = None;
        let mut frame = None;
        let row = self.underlay(snap, root, bottom);
        for e in &snap.elements {
            let f = e.frame;
            if !f.intersects(&self.rim)
                || std::ptr::eq(e, root)
                || root
                    .path
                    .strip_prefix(&e.path)
                    .is_some_and(|tail| tail.starts_with('/'))
                    && e.path.rsplit('/').next() == Some(e.role.as_str())
                    && encloses(f, self.rim)
            {
                continue;
            }
            if e.secure {
                return None;
            }
            if e.role == "AXWebArea" {
                if f != c
                    || e.path.strip_prefix(&root.path) != Some("/AXWebArea")
                    || frame.replace(e).is_some()
                {
                    return None;
                }
                continue;
            }
            // Ignore the embedded content. Never let its descendants, or
            // any second control or text, supply or overlap the footer.
            if f.intersects(&bottom) {
                if row.iter().any(|key| std::ptr::eq(*key, e)) {
                    continue;
                }
                if !encloses(bottom, f) || !centered(bottom, f) || footer.replace(e).is_some() {
                    return None;
                }
            } else if encloses(top, f)
                && (!text(root, e)
                    || !title(&e.label)
                    || !centered(top, f)
                    || heading.replace(e).is_some())
            {
                return None;
            }
        }
        frame?;
        Some((
            heading?,
            footer?,
            row.iter().map(|e| binding(root, e)).collect(),
        ))
    }
}

fn text(root: &Element, e: &Element) -> bool {
    e.role == "AXStaticText"
        && e.path.strip_prefix(&root.path) == Some("/AXStaticText")
        && e.value
            .as_ref()
            .is_none_or(|s| s.is_empty() || s == &e.label)
        && (9.0..=34.).contains(&e.frame.h)
}

fn centered(band: Rect, item: Rect) -> bool {
    (band.center().0 - item.center().0).abs() <= 2.
        && (band.center().1 - item.center().1).abs() <= band.h * 0.16
        && (32.0..=band.w * 0.92).contains(&item.w)
        && item.h <= band.h * 0.78
}

/// If the capture is missing or lags the accessibility tree, a centered
/// embedded frame under an ad heading can veto input, never authorize it.
pub(super) fn suspected(snap: &WindowSnapshot, root: &Element) -> bool {
    if obstruction::suspected(snap, root) {
        return true;
    }
    let (v, p) = (snap.info.frame, root.frame);
    let x = (v.x.max(p.x) + (v.x + v.w).min(p.x + p.w)) / 2.;
    let y = v.y.max(p.y);
    let height = (v.y + v.h).min(p.y + p.h) - y;
    snap.elements.iter().any(|e| {
        let f = e.frame;
        e.role == "AXWebArea"
            && e.path.strip_prefix(&root.path) == Some("/AXWebArea")
            && (f.center().0 - x).abs() <= 4.
            && (f.center().1 - y - height / 2.).abs() <= height * 0.12
            && encloses(v, f)
            && encloses(p, f)
            && snap.elements.iter().any(|h| {
                let gap = f.y - (h.frame.y + h.frame.h);
                (0.0..=80.).contains(&gap)
                    && (h.frame.center().0 - x).abs() <= 4.
                    && text(root, h)
                    && title(&h.label)
            })
    })
}

pub(super) fn scan(
    snap: &WindowSnapshot,
    root: &Element,
    image: &Image<'_>,
    prior: Option<&Timer>,
) -> Option<Result<Probe, Blocked>> {
    let mut panels = snap
        .elements
        .iter()
        .filter(|e| e.role == "AXWebArea" && !std::ptr::eq(*e, root))
        .filter_map(|e| panel(image, e.frame));
    let Some(p) = panels.next() else {
        // A partial accessibility refresh can omit the embedded document.
        // Its visible header on a shaded sheet still blocks ordinary work.
        return snap
            .elements
            .iter()
            .any(|e| {
                let f = e.frame;
                if !text(root, e)
                    || !title(&e.label)
                    || !encloses(image.frame, f)
                    || !encloses(root.frame, f)
                    || (f.center().0 - image.frame.center().0).abs() > 4.
                    || f.x.abs() > 1e6
                    || f.y.abs() > 1e6
                    || !print(image, f)
                {
                    return false;
                }
                let y = f.y.floor() as i32 - 4;
                let x = f.center().0.round() as i32;
                let white = |u| image.tone(u, y).is_some_and(|n| n >= 218);
                [-1, 1].into_iter().all(|sign| {
                    let dist = (1..image.width as i32 / 2).find(|d| !white(x + sign * d));
                    dist.is_some_and(|d| {
                        d as f64 > f.w / 2.
                            && image.tone(x + sign * (d + 3), y).is_some_and(|n| n <= 145)
                    })
                })
            })
            .then_some(Err(Blocked));
    };
    if panels.next().is_some() {
        return Some(Err(Blocked));
    }
    Some(authorize(snap, root, image, prior, p).ok_or(Blocked))
}

fn authorize(
    snap: &WindowSnapshot,
    root: &Element,
    image: &Image<'_>,
    prior: Option<&Timer>,
    panel: Panel,
) -> Option<Probe> {
    let (h, f, underlay) = panel.labels(snap, root)?;
    if !print(image, h.frame)
        || prior.is_some_and(|t| {
            t.seen.panel != panel || t.seen.underlay != underlay || !t.same(snap, h)
        })
    {
        return None;
    }
    if text(root, f) && print(image, f.frame) {
        let (remaining, status) = countdown(&f.label)?;
        if let Some(t) = prior {
            if remaining > t.seconds() || status != t.seen.status {
                return None;
            }
            let mut t = t.clone();
            t.remaining = remaining;
            t.seen.observed = snap.t_ns;
            return Some(Probe::Waiting(t));
        }
        let page = WebRequest {
            url: root.value.clone()?,
            browser: None,
        };
        if !page.matches_exactly(snap, &snap.info) {
            return None;
        }
        let seen = Box::new(Seen {
            window: snap.info.clone(),
            page,
            panel,
            heading: binding(root, h),
            underlay,
            status,
            observed: snap.t_ns,
            deadline: snap.t_ns.checked_add(u64::from(remaining) * SECOND)?,
        });
        return Some(Probe::Waiting(Timer { seen, remaining }));
    }
    let t = prior?;
    if !button(snap, root, f) || !filled_button(image, f.frame) {
        return None;
    }
    if snap.t_ns < t.seen.deadline {
        let mut t = t.clone();
        t.remaining = (t.seen.deadline - snap.t_ns).div_ceil(SECOND) as u32;
        t.seen.observed = snap.t_ns;
        return Some(Probe::Waiting(t));
    }
    Some(Probe::Ready(Box::new(Target {
        page: t.seen.page.clone(),
        window: t.seen.window.clone(),
        icon: f.frame,
        anchor: Some(binding(root, f)),
        timer: Some(t.clone()),
    })))
}

// Walk out from the embedded frame through a continuous light margin.
// The contents of the embedded document are never read for a decision.
fn panel(img: &Image<'_>, c: Rect) -> Option<Panel> {
    let (v, p) = (img.frame, img.page);
    let (l, t) = (v.x.max(p.x), v.y.max(p.y));
    let (w, h) = (
        (v.x + v.w).min(p.x + p.w) - l,
        (v.y + v.h).min(p.y + p.h) - t,
    );
    if !encloses(v, c)
        || !encloses(p, c)
        || c.x.abs() > 1e6
        || c.y.abs() > 1e6
        || !(96.0..=w * 0.8).contains(&c.w)
        || !(64.0..=h * 0.75).contains(&c.h)
        || (c.center().0 - l - w / 2.).abs() > w * 0.06
        || (c.center().1 - t - h / 2.).abs() > h * 0.12
    {
        return None;
    }
    let (x, y) = (c.x.round() as i32, c.y.round() as i32);
    let (r, b) = ((c.x + c.w).round() as i32, (c.y + c.h).round() as i32);
    let white = |x, y| img.tone(x, y).is_some_and(|n| n >= 218);
    let dark = |x, y| img.tone(x, y).is_some_and(|n| n <= 145);
    let run = |x, y, dx, dy| (2..=148).find(|&d| !white(x + dx * d, y + dy * d));
    let mid = (y + b) / 2;
    let left = x - run(x, mid, -1, 0)? + 1;
    let right = r + run(r, mid, 1, 0)?;
    if !(6..=(r - x) / 4).contains(&(x - left)) || ((x - left) - (right - r)).abs() > 2 {
        return None;
    }
    let a = (x + left) / 2;
    let z = (r + right) / 2;
    let top = y - run(a, y, 0, -1)? + 1;
    let bottom = b + run(a, b, 0, 1)?;
    if y - top < 22
        || bottom - b < 22
        || ((left + right) as f64 / 2. - (l + w / 2.)).abs() > 4.
        || ((top + bottom) as f64 / 2. - (t + h / 2.)).abs() > h * 0.065
    {
        return None;
    }
    let mut shade = [0; 4];
    for i in 1..16 {
        let u = left + (right - left) * i / 16;
        let v = top + (bottom - top) * i / 16;
        if !white(a, v) || !white(z, v) || !white(u, top + 3) || !white(u, bottom - 4) {
            return None;
        }
        for (score, ok) in shade.iter_mut().zip([
            dark(u, top - 3),
            dark(u, bottom + 3),
            dark(left - 3, v),
            dark(right + 3, v),
        ]) {
            *score += i32::from(ok);
        }
    }
    if shade.into_iter().any(|n| n < 8) {
        return None;
    }
    let rim = Rect {
        x: left.into(),
        y: top.into(),
        w: (right - left).into(),
        h: (bottom - top).into(),
    };
    Some(Panel { rim, content: c })
}

// Visible, single-line dark text on white paper, not an absent caption or a
// filled button which arrived one render ahead of the accessibility tree.
fn print(img: &Image<'_>, f: Rect) -> bool {
    let (x, y) = (f.x.round() as i32, f.y.round() as i32);
    let (w, h) = (f.w.round() as i32, f.h.round() as i32);
    let mut paper = 0;
    let mut ink = [0; 2];
    for i in 0..w {
        for j in 0..h {
            match img.tone(x + i, y + j) {
                Some(215..) => paper += 1,
                Some(..=165) => ink[usize::from(i >= w / 2)] += 1,
                _ => (),
            }
        }
    }
    paper * 2 > w * h && ink.iter().all(|n| n * 150 > w * h)
}

// A filled control must visibly match the proposed AX bounds, down to the
// surrounding whitespace and central contrasting text. No palette assumption.
fn filled_button(img: &Image<'_>, f: Rect) -> bool {
    let pixel = |u: f64, v: f64| {
        let (x, y) = (f.x + f.w * u, f.y + f.h * v);
        let x = ((x - img.frame.x) * img.sx) as usize;
        let y = ((y - img.frame.y) * img.sy) as usize;
        img.pixels.get(y * img.width + x).filter(|p| p[3] >= 245)
    };
    let Some(fill) = pixel(0.5, 0.15) else {
        return false;
    };
    let diff =
        |u, v| pixel(u, v).map(|p| (0..3).map(|i| p[i].abs_diff(fill[i])).max().unwrap_or(0));
    for (u, v) in [
        (0.5, 0.85),
        (0.2, 0.15),
        (0.8, 0.15),
        (0.2, 0.85),
        (0.8, 0.85),
        (0.06, 0.5),
        (0.94, 0.5),
    ] {
        if diff(u, v).is_none_or(|d| d >= 24) {
            return false;
        }
    }
    for (u, v) in [(0.5, -0.08), (0.5, 1.08), (-0.03, 0.5), (1.03, 0.5)] {
        if diff(u, v).is_none_or(|d| d <= 60)
            || !pixel(u, v).is_some_and(|p| p[..3].iter().all(|n| *n >= 218))
        {
            return false;
        }
    }
    let mut ink = [0; 2];
    for i in 20..80 {
        for j in 32..68 {
            if diff(i as f64 / 100., j as f64 / 100.).is_some_and(|d| d > 64) {
                ink[usize::from(i >= 50)] += 1;
            }
        }
    }
    ink.into_iter().all(|n| (24..=680).contains(&n))
}
