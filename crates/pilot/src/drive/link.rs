//! A link the loop clicks on a verified HTTPS page. The browser's own address field must prove
//! the page again at the commit point.
use crate::{skills::Selector, web::WebRequest};
use std::hash::{DefaultHasher, Hash, Hasher};
use wingsuit_proto::screen::{Element, WindowInfo, WindowSnapshot};

pub(crate) const UNVERIFIED: &str = "I couldn't verify the page and target, so I didn't click.";

/// The top-level document and its controls only. A nested web area may
/// point at another origin even when the address in the toolbar matches.
pub(super) fn in_document(e: &Element) -> bool {
    e.path
        .split('/')
        .filter(|part| *part == "AXWebArea")
        .count()
        == 1
}

pub(super) fn current_link(el: &Element) -> bool {
    el.role == "AXLink" && el.value.as_deref() == Some("current")
}

/// The document can switch workspaces without changing its address. Keep
/// visible headings, active choices and short labels stable through a
/// preview, independent of button order, reflow, focus and token churn.
pub(super) fn active_context(snap: &WindowSnapshot) -> u64 {
    let mut markers = super::page_controls::visible(snap)
        .filter(|e| {
            current_link(e)
                || e.role == "AXHeading"
                || (matches!(e.role.as_str(), "AXButton" | "AXRadioButton" | "AXCheckBox")
                    && matches!(e.value.as_deref(), Some("1" | "true")))
                || (e.role == "AXPopUpButton" && e.value.is_some())
        })
        .map(|e| (&e.role, &e.path, &e.label, &e.value))
        .collect::<Vec<_>>();
    markers.sort_unstable();
    let mut hash = DefaultHasher::new();
    markers.hash(&mut hash);
    super::workspace::text_context(snap).hash(&mut hash);
    hash.finish()
}

fn usable(el: &Element, win: &WindowInfo) -> bool {
    let (x, y) = el.frame.center();
    in_document(el)
        && el.enabled
        && !el.secure
        && !el.token.is_empty()
        && el.frame.w > 0.
        && el.frame.h > 0.
        && win.frame.contains(x, y)
}

pub(crate) enum Request {
    OnPage {
        page: WebRequest,
        selector: Selector,
        /// The cover the tree reported when the page was read, which its
        /// pixels showed was not on screen. A click may pass that cover only.
        unseen: Option<super::dismiss::Evidence>,
    },
}

impl Request {
    pub(crate) fn target<'a>(
        &self,
        snap: &'a WindowSnapshot,
        win: &WindowInfo,
    ) -> Option<&'a Element> {
        // A cover can arrive during inference or the preview. Underlying
        // controls may still be enabled and clickable through Accessibility.
        // Only a separately verified dismissal can act on a covered page, or
        // a click on a page whose pixels showed the reported cover was not
        // there, while the tree still reports that same cover.
        if let Some(now) = super::dismiss::evidence(snap) {
            match self {
                Self::OnPage {
                    unseen: Some(seen), ..
                } if *seen == now => {}
                _ => return None,
            }
        }
        let el = match self {
            Self::OnPage { page, selector, .. } => {
                if !page.matches_exactly(snap, win) {
                    return None;
                }
                selector.find_unique(snap)?
            }
        };
        usable(el, win).then_some(el)
    }
}
