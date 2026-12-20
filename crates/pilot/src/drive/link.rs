//! A control the loop presses on a verified HTTPS page. The browser's own address field must
//! prove the page again at the commit point.
use super::embedded;
use crate::{skills::Selector, web::WebRequest};
use wingsuit_proto::screen::{Element, Rect, WindowInfo, WindowSnapshot};

pub(crate) const UNVERIFIED: &str = "I couldn't verify the page and target, so I didn't click.";

fn usable(el: &Element, win: &WindowInfo, scrolls: bool) -> bool {
    let (x, y) = el.frame.center();
    let reached = win.frame.contains(x, y) || (scrolls && win.frame.intersects(&el.frame));
    embedded::on_page(el)
        && el.enabled
        && !el.secure
        && !el.token.is_empty()
        && el.frame.w > 0.
        && el.frame.h > 0.
        && reached
}

/// One control of the page as a turn read it.
pub(crate) struct Request {
    pub(super) page: WebRequest,
    pub(super) selector: Selector,
    /// It is scrolled, not pressed: a page can have its whole length for a frame (Safari's do),
    /// so its middle need not show, only some of it.
    pub(super) scrolls: bool,
    /// The documents that lay over the page when it was read. One that came since was not what
    /// the plan was made on, so nothing is pressed.
    pub(super) fronts: Vec<Rect>,
    /// Those of them the pixels showed nobody sees.
    pub(super) hidden: Vec<Rect>,
    /// The embedded documents the run works in: what changes there can be the press.
    pub(super) worked: Vec<Rect>,
}

impl Request {
    pub(crate) fn target<'a>(
        &self,
        snap: &'a WindowSnapshot,
        win: &WindowInfo,
    ) -> Option<&'a Element> {
        // A cover can arrive while the model plans or a countdown runs. What is under it may
        // still be enabled and take a press through Accessibility.
        let arrived = embedded::fronts(snap)
            .iter()
            .any(|now| !self.fronts.iter().any(|was| embedded::same_place(was, now)));
        if arrived || !self.page.matches_exactly(snap, win) {
            return None;
        }
        let el = self.selector.find_unique(snap)?;
        usable(el, win, self.scrolls).then_some(el)
    }

    /// Whether another document lies over `el` in `snap`, so that a click at its place would
    /// land on that instead.
    pub(super) fn covered(&self, snap: &WindowSnapshot, el: &Element) -> bool {
        embedded::covered(snap, el, &self.hidden)
    }

    /// The page in `snap` as this press could change it.
    pub(super) fn state(&self, snap: &WindowSnapshot) -> u64 {
        super::steady(&embedded::state(snap, &self.worked))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wingsuit_proto::screen::WindowRef;

    const URL: &str = "https://example.org/game";
    const PAGE: Rect = Rect {
        x: 0.,
        y: 80.,
        w: 800.,
        h: 520.,
    };

    fn el(idx: u32, path: &str, label: &str, frame: Rect) -> Element {
        Element {
            selected: false,
            idx,
            token: format!("t{idx}"),
            role: path.rsplit('/').next().unwrap().into(),
            label: label.into(),
            value: None,
            frame,
            enabled: true,
            focused: false,
            path: path.into(),
            secure: false,
        }
    }

    fn page(cover: bool) -> WindowSnapshot {
        let mut root = el(0, "AXWindow/AXWebArea", "Spiel", PAGE);
        root.value = Some(URL.into());
        let button = Rect {
            x: 40.,
            y: 200.,
            w: 80.,
            h: 24.,
        };
        let mut elements = vec![root, el(1, "AXWindow/AXWebArea/AXButton", "Weiter", button)];
        if cover {
            elements.push(el(2, "AXWindow/AXWebArea/AXWebArea", "", PAGE));
            let close = Rect { x: 700., ..button };
            let path = "AXWindow/AXWebArea/AXWebArea/AXButton";
            elements.push(el(3, path, "Schließen", close));
        }
        WindowSnapshot {
            info: WindowInfo {
                win: WindowRef {
                    pid: 1,
                    window_id: 2,
                },
                app_name: "Safari".into(),
                bundle_id: "com.apple.Safari".into(),
                title: "Spiel".into(),
                frame: Rect {
                    x: 0.,
                    y: 0.,
                    w: 800.,
                    h: 600.,
                },
                on_screen: true,
                other_desktop: false,
                focused: true,
            },
            elements,
            t_ns: 1,
        }
    }

    /// A press on `el` as the turn that read `snap` planned it.
    fn planned(snap: &WindowSnapshot, el: usize) -> Request {
        Request {
            page: WebRequest {
                url: URL.into(),
                browser: None,
            },
            selector: Selector::of(&snap.elements[el]),
            scrolls: false,
            fronts: embedded::fronts(snap),
            hidden: Vec::new(),
            worked: Vec::new(),
        }
    }

    /// A press lands on the page it was planned on: not on one that a document came over since,
    /// and still on one whose cover went.
    #[test]
    fn a_document_that_came_over_the_page_since_stops_the_press() {
        let (open, covered) = (page(false), page(true));
        let target = |request: &Request, now: &WindowSnapshot| {
            request.target(now, &now.info).map(|el| el.label.clone())
        };
        let button = planned(&open, 1);
        assert_eq!(target(&button, &open).as_deref(), Some("Weiter"));
        assert_eq!(target(&button, &covered), None);
        let under = planned(&covered, 1);
        assert_eq!(target(&under, &covered).as_deref(), Some("Weiter"));
        assert!(under.covered(&covered, &covered.elements[1]));
        assert_eq!(target(&under, &open).as_deref(), Some("Weiter"));
        let close = planned(&covered, 3);
        assert_eq!(target(&close, &covered).as_deref(), Some("Schließen"));
        assert!(!close.covered(&covered, &covered.elements[3]));
    }
}
