//! Vertical movement in a native text view, including when its contents and
//! the window digest remain identical. Only the scrollbar can supply AXValue.

use super::*;
use crate::ScrollPosition;

/// An unresponsive app must not hold the step or the AX worker indefinitely.
pub(crate) const BUDGET: Duration = Duration::from_millis(120);
const MESSAGE: Duration = Duration::from_millis(40);

pub(super) struct Read(pub(super) Instant);

impl Read {
    pub(super) fn prepare(&self, element: &Cf) -> Option<()> {
        // SAFETY: the CF object remains owned throughout the type check.
        if unsafe { CFGetTypeID(element.0) != AXUIElementGetTypeID() } {
            return None;
        }
        let left = self.0.checked_duration_since(Instant::now())?;
        if left < Duration::from_millis(1) {
            return None;
        }
        set_timeout(element, MESSAGE.min(left));
        Some(())
    }

    pub(super) fn get(&self, element: &Cf, key: &str) -> Option<Cf> {
        self.prepare(element)?;
        attr(element, key).ok()?
    }

    pub(super) fn text(&self, element: &Cf, key: &str) -> Option<String> {
        borrowed_string(self.get(element, key)?.0)
    }

    pub(super) fn elements(&self, element: &Cf, key: &str) -> Option<Vec<Cf>> {
        let list = self.get(element, key)?;
        // SAFETY: the array remains owned throughout. Bound the fan-out before
        // retaining any items, including when an app offers a large document tree.
        unsafe {
            if CFGetTypeID(list.0) != CFArrayGetTypeID() || CFArrayGetCount(list.0) > 32 {
                return None;
            }
        }
        Some(array_items(list.0))
    }

    pub(super) fn children(&self, element: &Cf) -> Option<Vec<(String, Cf)>> {
        self.elements(element, "AXChildren")?
            .into_iter()
            .map(|child| Some((self.text(&child, "AXRole")?, child)))
            .collect()
    }

    pub(super) fn frame(&self, element: &Cf) -> Option<Rect> {
        let p: CGPoint = borrowed_ax_value(self.get(element, "AXPosition")?.0, AX_VALUE_CGPOINT)?;
        let s: CGSize = borrowed_ax_value(self.get(element, "AXSize")?.0, AX_VALUE_CGSIZE)?;
        Some(Rect {
            x: p.x,
            y: p.y,
            w: s.w,
            h: s.h,
        })
    }

    fn vertical_bar(&self, scroll: &Cf) -> Option<f64> {
        let bar = self.get(scroll, "AXVerticalScrollBar")?;
        if self.text(&bar, "AXRole")? != "AXScrollBar" {
            return None;
        }
        let value = self.get(&bar, "AXValue")?;
        let mut fraction = 0.0_f64;
        // SAFETY: the CF number is owned and checked before copying into a double.
        unsafe {
            if CFGetTypeID(value.0) != CFNumberGetTypeID()
                || !CFNumberGetValue(value.0, NUMBER_DOUBLE, (&raw mut fraction).cast())
            {
                return None;
            }
        }
        (0.0..=1.0).contains(&fraction).then_some(fraction)
    }
}

fn first_visible(value: &Cf) -> Option<usize> {
    let r: CFRange = borrowed_ax_value(value.0, AX_VALUE_CF_RANGE)?;
    if r.length <= 0 {
        return None;
    }
    r.location.checked_add(r.length)?;
    usize::try_from(r.location).ok()
}

fn only<'a, T>(children: &'a [(String, T)], role: &str) -> Option<&'a T> {
    let mut found = None;
    for (name, child) in children {
        if matches!(name.as_str(), "AXSheet" | "AXDialog")
            || (role == "AXTextArea"
                && matches!(name.as_str(), "AXScrollArea" | "AXWebArea" | "AXGroup"))
        {
            return None;
        }
        if name == role && found.replace(child).is_some() {
            return None;
        }
    }
    found
}

/// The driver's text frame can be the entire document, extending above
/// and below the clipped viewport. Allow a small inset for the scrollbars.
fn covers(target: Rect, view: Rect) -> bool {
    for rect in [target, view] {
        if ![rect.x, rect.y, rect.w, rect.h]
            .into_iter()
            .all(f64::is_finite)
            || rect.w <= 0.0
            || rect.h <= 0.0
        {
            return false;
        }
    }
    let visible_height = (target.y + target.h).min(view.y + view.h) - target.y.max(view.y);
    (target.x - view.x).abs() <= 24.0
        && (target.x + target.w - view.x - view.w).abs() <= 24.0
        && visible_height >= view.h * 0.75
}

/// Check a single direct native viewport by process, exact window, title and
/// geometry. No focus, main-window or first-child fallback on ambiguous views.
pub(crate) fn position(win: &WindowInfo, frame: Rect, deadline: Instant) -> Option<ScrollPosition> {
    let read = Read(deadline);
    if !win.workable()
        || win.win.pid <= 0
        || win.win.window_id == 0
        || win.title.is_empty()
        || !win.frame.intersects(&frame)
        || Instant::now() >= deadline
    {
        return None;
    }
    let app = AxMenus::new(win.win.pid, MESSAGE).ok()?;
    let windows = windows_of(|name| read.get(&app.app, name));
    let window = unique_window(&windows, win.win.window_id, |w| {
        read.prepare(w)?;
        window_id(w)
    })?;
    if read.text(window, "AXRole")? != "AXWindow"
        || read.text(window, "AXTitle")? != win.title
        || borrowed_bool(read.get(window, "AXMinimized")?.0)?
    {
        return None;
    }
    let children = read.children(window)?;
    let scroll = only(&children, "AXScrollArea")?;
    if !covers(frame, read.frame(scroll)?) {
        return None;
    }
    let contents = read.children(scroll)?;
    let area = only(&contents, "AXTextArea")?;
    let start = read
        .get(area, "AXVisibleCharacterRange")
        .as_ref()
        .and_then(first_visible);
    let bar = read.vertical_bar(scroll);
    if (start.is_none() && bar.is_none())
        || read.text(window, "AXTitle")? != win.title
        || window_id(window)? != win.win.window_id
        || Instant::now() >= deadline
    {
        return None;
    }
    Some(ScrollPosition { start, bar })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_one_direct_text_view_can_prove_movement() {
        let select = |roles: &[&str]| {
            let children: Vec<_> = roles
                .iter()
                .enumerate()
                .map(|(i, r)| (r.to_string(), i))
                .collect();
            only(&children, "AXTextArea").copied()
        };
        assert_eq!(select(&["AXScrollBar", "AXTextArea"]), Some(1));
        assert_eq!(select(&["AXGroup", "AXScrollBar"]), None);
        assert_eq!(select(&["AXTextArea", "AXTextArea"]), None);
        assert_eq!(select(&["AXTextArea", "AXScrollArea"]), None);
        assert_eq!(select(&["AXTextArea", "AXSheet"]), None);
    }

    #[test]
    fn a_tall_text_body_covers_the_viewport_but_other_targets_do_not() {
        let view = Rect {
            x: -700.0,
            y: 0.0,
            w: 656.0,
            h: 384.0,
        };
        assert!(covers(view, view));
        assert!(covers(
            Rect {
                y: -800.0,
                h: 6000.0,
                w: 640.0,
                ..view
            },
            view
        ));
        assert!(!covers(
            Rect {
                y: -32.0,
                h: 32.0,
                ..view
            },
            view
        ));
        assert!(!covers(Rect { x: 5.0, ..view }, view));
        assert!(!covers(Rect { w: 100.0, ..view }, view));
        assert!(!covers(
            Rect {
                h: f64::INFINITY,
                ..view
            },
            view
        ));
        assert!(!covers(Rect::default(), view));
        assert!(!covers(view, Rect::default()));
    }

    #[test]
    fn validates_the_visible_range_without_reading_the_document() {
        let read = |location, length| {
            let range = CFRange { location, length };
            // SAFETY: a live CFRange, with its matching AX kind.
            let value =
                Cf::owned(unsafe { AXValueCreate(AX_VALUE_CF_RANGE, (&raw const range).cast()) })
                    .unwrap();
            first_visible(&value)
        };
        assert_eq!(read(0, 50), Some(0));
        assert_eq!(read(23, 4), Some(23));
        assert_eq!(read(-1, 1), None);
        assert_eq!(read(2, 0), None);
        assert_eq!(read(isize::MAX, 1), None);
        assert_eq!(first_visible(&Cf::string("wrong type")), None);
    }
}
