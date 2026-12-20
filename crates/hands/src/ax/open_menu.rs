//! The menu an app has open on screen, such as a page's drop-down: it is a window of its own, in
//! no window's elements, and it closes when its app leaves the front.

use super::*;

/// How often to look for a menu that is still opening.
const POLL: Duration = Duration::from_millis(30);
/// The most titles read: a list of countries has about 250.
const MAX_TITLES: usize = 400;
/// How far above the item under a point its menu can be.
const MAX_CLIMB: usize = 3;

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXUIElementCopyElementAtPosition(
        app: CFTypeRef,
        x: f32,
        y: f32,
        out: *mut CFTypeRef,
    ) -> AXError;
}

/// The titles in the menu the app `pid` has open, waiting up to `wait` for one, which is then
/// closed. Empty when none opens, or when this process is not trusted for Accessibility.
pub fn take(pid: i32, wait: Duration, timeout: Duration) -> Vec<String> {
    let until = Instant::now() + wait;
    // SAFETY: a plain call with no pointers, and one that returns a +1 reference.
    let app = unsafe {
        if !AXIsProcessTrusted() {
            return Vec::new();
        }
        Cf::owned(AXUIElementCreateApplication(pid))
    };
    let Some(app) = app else { return Vec::new() };
    set_timeout(&app, timeout);
    loop {
        for frame in reveal::open_menus(pid) {
            let Some(menu) = menu_at(&app, frame.center()) else {
                continue;
            };
            let titles = titles(&menu);
            close(&menu);
            if !titles.is_empty() {
                return titles;
            }
        }
        if Instant::now() >= until {
            return Vec::new();
        }
        std::thread::sleep(POLL);
    }
}

/// The menu whose item is at `(x, y)`, a point on screen.
fn menu_at(app: &Cf, (x, y): (f64, f64)) -> Option<Cf> {
    let mut out: CFTypeRef = std::ptr::null();
    // SAFETY: a live element; `out` receives a +1 reference on success.
    let code = unsafe { AXUIElementCopyElementAtPosition(app.0, x as f32, y as f32, &mut out) };
    if code != AX_SUCCESS {
        return None;
    }
    let mut at = Cf::owned(out)?;
    for _ in 0..=MAX_CLIMB {
        if string_attr(&at, "AXRole").as_deref() == Some("AXMenu") {
            return Some(at);
        }
        at = attr(&at, "AXParent").ok()??;
    }
    None
}

/// What the items of `menu` say, separators left out.
fn titles(menu: &Cf) -> Vec<String> {
    let items = attr(menu, "AXChildren").ok().flatten();
    items
        .map(|items| array_items(items.0))
        .unwrap_or_default()
        .iter()
        .take(MAX_TITLES)
        .filter_map(|item| string_attr(item, "AXTitle"))
        .map(|title| title.trim().to_string())
        .filter(|title| !title.is_empty())
        .collect()
}

/// Closes `menu` with nothing chosen.
fn close(menu: &Cf) {
    let action = Cf::string("AXCancel");
    // SAFETY: live element and action name. A menu that closed meanwhile is closed.
    unsafe {
        AXUIElementPerformAction(menu.0, action.0);
    }
}
