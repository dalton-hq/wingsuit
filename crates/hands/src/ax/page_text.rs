//! A web page's words from its start to its end in one read, those beyond the window included.
//! An element tree is read node by node and stops at a cap, long before a long page ends. The
//! page's own text markers give all of it at once, in Safari and Chromium alike.

use super::viewport::Read;
use super::*;

/// The whole read. An unresponsive browser must not hold the turn.
const BUDGET: Duration = Duration::from_millis(600);
/// Elements visited while looking for the document, so browser chrome can't hold the worker.
const MAX_NODES: usize = 2000;

/// The web documents under `window`, outermost only: what a document holds is never visited.
fn documents<T>(window: T, children: impl Fn(&T) -> Vec<(String, T)>) -> Vec<T> {
    let mut found = Vec::new();
    let mut left = vec![window];
    for _ in 0..MAX_NODES {
        let Some(next) = left.pop() else {
            break;
        };
        for (role, child) in children(&next) {
            if role == "AXWebArea" {
                found.push(child);
            } else {
                left.push(child);
            }
        }
    }
    found
}

/// All the text of the page at `url` in window `win`. None when the window shows no such page,
/// or another one by the time its text is read. Nothing is activated, focused or moved.
pub(crate) fn read(win: WindowRef, url: &str) -> Option<String> {
    let deadline = Instant::now() + BUDGET;
    let read = Read(deadline);
    let app = AxMenus::new(win.pid, BUDGET).ok()?;
    let window = windows_of(|name| read.get(&app.app, name))
        .into_iter()
        .find(|w| window_id(w) == Some(win.window_id))?;
    let children = |el: &Cf| {
        let Some(list) = read.get(el, "AXChildren") else {
            return Vec::new();
        };
        array_items(list.0)
            .into_iter()
            .filter_map(|child| Some((read.text(&child, "AXRole")?, child)))
            .collect()
    };
    let shows = |page: &Cf| location::address(&read, page).as_deref() == Some(url);
    let mut pages = documents(window, children)
        .into_iter()
        .filter(|page| shows(page));
    let page = pages.next()?;
    if pages.next().is_some() {
        return None;
    }
    let text = whole(&page, deadline)?;
    shows(&page).then_some(text)
}

/// The text between a document's first and last text marker.
fn whole(page: &Cf, deadline: Instant) -> Option<String> {
    let left = || {
        let left = deadline.checked_duration_since(Instant::now())?;
        (left >= Duration::from_millis(1)).then(|| set_timeout(page, left))
    };
    left()?;
    let start = attr(page, "AXStartTextMarker").ok()??;
    let end = attr(page, "AXEndTextMarker").ok()??;
    let ends = [start.0, end.0];
    // SAFETY: both markers are live, and the array retains them.
    let ends = Cf::owned(unsafe {
        CFArrayCreate(
            std::ptr::null(),
            ends.as_ptr(),
            ends.len() as CFIndex,
            &kCFTypeArrayCallBacks,
        )
    })?;
    left()?;
    let range = asked(page, "AXTextMarkerRangeForUnorderedTextMarkers", &ends)?;
    left()?;
    borrowed_string(asked(page, "AXStringForTextMarkerRange", &range)?.0)
}

/// What `el` answers to parameterized attribute `name` for `about`.
fn asked(el: &Cf, name: &str, about: &Cf) -> Option<Cf> {
    let key = Cf::string(name);
    let mut out = std::ptr::null();
    // SAFETY: all argument handles are live. Copy returns a +1 reference.
    let code =
        unsafe { AXUIElementCopyParameterizedAttributeValue(el.0, key.0, about.0, &mut out) };
    (code == AX_SUCCESS).then(|| Cf::owned(out)).flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_windows_documents_and_never_looks_inside_one() {
        let found = documents(0, |i| match i {
            0 => vec![("AXToolbar".into(), 1), ("AXGroup".into(), 2)],
            1 => vec![("AXTextField".into(), 3)],
            2 => vec![("AXGroup".into(), 4), ("AXWebArea".into(), 5)],
            4 => vec![("AXWebArea".into(), 6)],
            3 => Vec::new(),
            _ => panic!("looked inside a document"),
        });
        assert_eq!(found, [5, 6]);
    }

    #[test]
    fn a_tree_without_end_stops() {
        assert!(documents(0, |i| vec![("AXGroup".into(), i + 1)]).is_empty());
    }
}
